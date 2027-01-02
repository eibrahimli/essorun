//! Fault fixtures for the real server. Both TLS endpoints and the login
//! binding are unchanged. Only a test listener can add this local frame hook.

use std::{
    fs, io,
    net::SocketAddr,
    path::{Path, PathBuf},
};

use tokio::{
    io::copy_bidirectional,
    net::{TcpStream, UnixListener, UnixStream},
};

/// What a hostile device has to fill in a test.
pub use crate::limits::{OUTGOING_BODY_BYTES, OUTGOING_BYTES_PER_SIGNER, OWN_OUTGOING_BYTES};

fn socket(folder: &Path, port: u16) -> PathBuf {
    folder.join(format!("frame-{port}.sock"))
}

pub(crate) async fn local_pair(
    folder: &Path,
    peer: SocketAddr,
) -> Option<(UnixStream, UnixStream)> {
    if !peer.ip().is_loopback() {
        return None;
    }
    let path = socket(folder, peer.port());
    let transport = UnixStream::connect(&path).await.ok()?;
    let application = UnixStream::connect(path).await.ok()?;
    Some((transport, application))
}

/// Forward TCP unchanged while a local fixture can inspect or withhold frames
/// inside the server endpoint. The socket exists only for this TCP source port.
pub async fn relay(
    folder: &Path,
    mut client: TcpStream,
    backend: SocketAddr,
    filter: impl AsyncFnOnce(UnixStream, UnixStream),
) -> io::Result<()> {
    assert!(backend.ip().is_loopback() && client.peer_addr()?.ip().is_loopback());
    let mut server = TcpStream::connect(backend).await?;
    client.set_nodelay(true)?;
    server.set_nodelay(true)?;
    let path = socket(folder, server.local_addr()?.port());
    let listener = UnixListener::bind(&path)?;
    let _remove = RemoveSocket(path);
    tokio::select! {
        result = copy_bidirectional(&mut client, &mut server) => { result?; }
        result = async {
            let (transport, _) = listener.accept().await?;
            let (application, _) = listener.accept().await?;
            filter(transport, application).await;
            Ok::<_, io::Error>(())
        } => result?,
    }
    Ok(())
}

struct RemoveSocket(PathBuf);

impl Drop for RemoveSocket {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
