//! TLS 1.3 with a pinned RFC 7250 Ed25519 public key.

use std::{
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use essorun_core::address::{DoorKey, ServerKey};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme,
    client::{
        Resumption,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::{self, CryptoProvider},
    pki_types::{
        CertificateDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime,
    },
    server::{AlwaysResolvesServerRawPublicKeys, NoServerSessionStorage},
    sign::CertifiedKey,
    version::TLS13,
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf},
    net::TcpStream,
};
use tokio_rustls::TlsConnector;
use zeroize::Zeroizing;

use crate::{Error, door};

pub const EXPORTER: &[u8] = b"EXPORTER-essorun-login/2";
const SCHEME: SignatureScheme = SignatureScheme::ED25519;
// Header, kind, and version of the old cleartext greeting. This is only
// recognized after TLS has already failed. No login can follow it.
const OLD_GREETING: [u8; 7] = [0, 0, 0, 35, 1, 0, 1];

pub fn fingerprint(spki: &[u8]) -> ServerKey {
    let mut hash = Sha256::new();
    hash.update(b"essorun/server-public-key/1\0");
    hash.update(spki);
    ServerKey::from_bytes(hash.finalize()[..16].try_into().unwrap())
}

pub fn generate_private_key() -> io::Result<Zeroizing<Vec<u8>>> {
    let key = ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
        .map_err(|_| io::Error::other("Could not make the server key."))?;
    Ok(Zeroizing::new(key.as_ref().to_vec()))
}

// Use the requested ring provider with rustls's standard cipher suites.
// rustls marks it deprecated because ring lacks post-quantum algorithms.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(crypto::ring::default_provider())
}

pub fn server_config(private: &[u8]) -> io::Result<(Arc<ServerConfig>, Vec<u8>)> {
    let provider = provider();
    // Load the PKCS#8 key with the provider. Use the SPKI it produces for both
    // the pin and TLS, so there is no second encoding of the public key.
    let key = crypto::ring::sign::any_eddsa_type(&PrivatePkcs8KeyDer::from(private))
        .map_err(io::Error::other)?;
    let public = key
        .public_key()
        .ok_or_else(|| io::Error::other("The server key has no public part."))?
        .to_vec();
    let resolved = CertifiedKey::new(vec![CertificateDer::from(public.clone())], key);
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])
        .map_err(io::Error::other)?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(Arc::new(
            resolved,
        ))));
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.send_tls13_tickets = 0;
    config.max_tls13_tickets = 0;
    config.max_early_data_size = 0;
    Ok((Arc::new(config), public))
}

struct PinKey {
    expected: ServerKey,
    provider: Arc<CryptoProvider>,
}

impl std::fmt::Debug for PinKey {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("PinKey")
    }
}

impl ServerCertVerifier for PinKey {
    fn requires_raw_public_keys(&self) -> bool {
        true
    }

    fn verify_server_cert(
        &self,
        key: &CertificateDer<'_>,
        others: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fingerprint = fingerprint(key.as_ref());
        if others.is_empty() && bool::from(fingerprint.to_bytes().ct_eq(&self.expected.to_bytes()))
        {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(CertificateError::ApplicationVerificationFailure.into())
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _key: &CertificateDer<'_>,
        _signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("Essorun requires TLS 1.3.".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        if signature.scheme != SCHEME {
            return Err(CertificateError::BadSignature.into());
        }
        crypto::verify_tls13_signature_with_raw_key(
            message,
            &SubjectPublicKeyInfoDer::from(key.as_ref()),
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SCHEME]
    }
}

pub fn client_config(expected: ServerKey) -> Result<Arc<ClientConfig>, rustls::Error> {
    let provider = provider();
    let mut config = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinKey { expected, provider }))
        .with_no_client_auth();
    config.resumption = Resumption::disabled();
    config.enable_early_data = false;
    Ok(Arc::new(config))
}

pub(crate) type ClientStream = tokio_rustls::client::TlsStream<Greeting>;

pub(crate) async fn connect(
    stream: TcpStream,
    expected: ServerKey,
    door: &DoorKey,
) -> Result<ClientStream, Error> {
    let token = door::new_token(door)?;
    let name = ServerName::try_from(token).map_err(|_| Error::Invalid)?;
    let config = client_config(expected).map_err(io::Error::other)?;
    let stream = Greeting {
        stream,
        first: [0; OLD_GREETING.len()],
        received: 0,
    };
    match TlsConnector::from(config)
        .connect(name, stream)
        .into_fallible()
        .await
    {
        Ok(stream) => Ok(stream),
        Err((error, _)) if pin_failed(&error) => Err(Error::ServerKeyMismatch),
        Err((error, mut stream)) => {
            if stream.is_old_server().await {
                Err(Error::OlderServer)
            } else {
                Err(error.into())
            }
        }
    }
}

fn pin_failed(error: &io::Error) -> bool {
    matches!(
        error
            .get_ref()
            .and_then(|error| error.downcast_ref::<rustls::Error>()),
        Some(rustls::Error::InvalidCertificate(
            CertificateError::ApplicationVerificationFailure
        ))
    )
}

// Keep only enough of the first reply to explain a legacy peer. All bytes
// still go through rustls, including the bytes used for this diagnosis.
pub(crate) struct Greeting {
    stream: TcpStream,
    first: [u8; OLD_GREETING.len()],
    received: usize,
}

impl Greeting {
    async fn is_old_server(&mut self) -> bool {
        if self.received == 0 || self.first[..self.received] != OLD_GREETING[..self.received] {
            return false;
        }
        // A TCP read can split the old greeting after its frame header.
        if self.received < self.first.len()
            && self
                .stream
                .read_exact(&mut self.first[self.received..])
                .await
                .is_err()
        {
            return false;
        }
        self.first == OLD_GREETING
    }
}

impl AsyncRead for Greeting {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buffer.filled().len();
        let result = Pin::new(&mut this.stream).poll_read(cx, buffer);
        let bytes = &buffer.filled()[before..];
        let n = bytes.len().min(this.first.len() - this.received);
        this.first[this.received..this.received + n].copy_from_slice(&bytes[..n]);
        this.received += n;
        result
    }
}

impl AsyncWrite for Greeting {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write(cx, bytes)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use essorun_core::{address::ServerAddress, keys::SigningKey};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn review_a_second_tls_handshake_still_proves_the_key() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (server, public) = server_config(&generate_private_key().unwrap()).unwrap();
        let client = client_config(fingerprint(&public)).unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(server.clone());
        let connector = TlsConnector::from(client.clone());
        let peer = tokio::spawn(async move {
            for _ in 0..2 {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = acceptor.accept(stream).await.unwrap();
                assert_ne!(
                    stream.get_ref().1.handshake_kind(),
                    Some(rustls::HandshakeKind::Resumed)
                );
                stream.write_u8(1).await.unwrap();
                stream.flush().await.unwrap();
            }
        });
        for attempt in 0..2 {
            let start = std::time::Instant::now();
            let stream = TcpStream::connect(address).await.unwrap();
            let name = ServerName::try_from("relay.example").unwrap();
            let mut stream = connector.connect(name, stream).await.unwrap();
            if attempt == 0 {
                eprintln!(
                    "First TLS handshake including TCP connect: {} µs",
                    start.elapsed().as_micros()
                );
            }
            assert_ne!(
                stream.get_ref().1.handshake_kind(),
                Some(rustls::HandshakeKind::Resumed)
            );
            assert_eq!(stream.read_u8().await.unwrap(), 1);
        }
        peer.await.unwrap();
        assert_eq!(server.send_tls13_tickets, 0);
        assert_eq!(server.max_tls13_tickets, 0);
        assert_eq!(server.max_early_data_size, 0);
        assert!(!server.session_storage.can_cache());
        assert!(!client.enable_early_data);
    }

    #[tokio::test]
    async fn review_two_client_disables_resumption_even_if_the_server_offers_it() {
        use rustls::HandshakeKind;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (mut server, public) = server_config(&generate_private_key().unwrap()).unwrap();
        let config = Arc::get_mut(&mut server).unwrap();
        config.session_storage = rustls::server::ServerSessionMemoryCache::new(32);
        config.send_tls13_tickets = 2;
        config.max_tls13_tickets = 2;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let peer = tokio::spawn(async move {
            let acceptor = tokio_rustls::TlsAcceptor::from(server);
            for _ in 0..4 {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = acceptor.accept(stream).await.unwrap();
                stream.write_u8(1).await.unwrap();
                stream.flush().await.unwrap();
            }
        });
        for enabled in [true, false] {
            let mut client = client_config(fingerprint(&public)).unwrap();
            if enabled {
                Arc::get_mut(&mut client).unwrap().resumption = Resumption::in_memory_sessions(32);
            }
            let connector = TlsConnector::from(client);
            for second in [false, true] {
                let stream = TcpStream::connect(address).await.unwrap();
                let name = ServerName::try_from("relay.example").unwrap();
                let mut stream = connector.connect(name, stream).await.unwrap();
                assert_eq!(stream.read_u8().await.unwrap(), 1);
                assert_eq!(
                    stream.get_ref().1.handshake_kind() == Some(HandshakeKind::Resumed),
                    enabled && second
                );
            }
        }
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn a_matching_key_with_a_false_signature_is_refused() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (_, pinned) = server_config(&generate_private_key().unwrap()).unwrap();
        let wrong = generate_private_key().unwrap();
        let (mut config, _) = server_config(&wrong).unwrap();
        let signer =
            crypto::ring::sign::any_eddsa_type(&PrivatePkcs8KeyDer::from(wrong.as_slice()))
                .unwrap();
        let key = CertifiedKey::new(vec![CertificateDer::from(pinned.clone())], signer);
        Arc::get_mut(&mut config).unwrap().cert_resolver =
            Arc::new(AlwaysResolvesServerRawPublicKeys::new(Arc::new(key)));
        let address = ServerAddress::from(listener.local_addr().unwrap())
            .with_keys(fingerprint(&pinned), DoorKey::random());
        let peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let error = tokio_rustls::TlsAcceptor::from(config).accept(stream).await;
            assert!(error.is_err());
        });
        let result = crate::Client::connect(address, &SigningKey::random()).await;
        assert!(matches!(result, Err(Error::Io(_))));
        peer.await.unwrap();
    }
}
