//! The address saved by a computer or a machine to reach its server.

use std::{
    fmt,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6},
    str::FromStr,
};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use zeroize::Zeroizing;

use crate::{bytes::random, keys::secret, pairing::CodeKind};

/// A short form of the server's public key.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ServerKey([u8; 16]);

impl ServerKey {
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub fn to_bytes(self) -> [u8; 16] {
        self.0
    }
}

#[derive(Clone)]
pub struct DoorKey(Zeroizing<[u8; 16]>);

secret!(DoorKey);

impl DoorKey {
    pub fn random() -> Self {
        Self(random())
    }

    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    pub fn to_secret_bytes(&self) -> Zeroizing<[u8; 16]> {
        self.0.clone()
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Endpoint {
    Socket(SocketAddr),
    Name { host: String, port: u16 },
}

/// Display and Debug show the endpoint. Serializing saves the full line.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerAddress {
    endpoint: Endpoint,
    keys: Option<(ServerKey, DoorKey)>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ParseError {
    #[error("use a host name, IPv4 address or IPv6 address in brackets")]
    Host,
    #[error("give the server port after a colon")]
    MissingPort,
    #[error("the server port must be a number from 1 to 65535")]
    Port,
    #[error("only a link-local IPv6 address may have a numeric scope ID")]
    Scope,
    #[error("give both a server key and a door key after the address")]
    Keys,
    #[error("check the 28 letters and numbers of the server key")]
    ServerKey,
    #[error("check the 28 letters and numbers of the door key")]
    DoorKey,
    #[error("the server address is too long")]
    Length,
}

#[derive(Debug, thiserror::Error)]
#[error("This server address needs its keys. Get the full line once with essorun-server address.")]
pub struct KeysRequired;

impl ServerAddress {
    /// Old numeric records use all the socket forms accepted by previous versions.
    pub fn from_saved(line: &str) -> Result<Self, ParseError> {
        Self::read(line, true)
    }

    pub fn socket(&self) -> Option<SocketAddr> {
        match self.endpoint {
            Endpoint::Socket(address) => Some(address),
            Endpoint::Name { .. } => None,
        }
    }

    pub fn host_name(&self) -> Option<(&str, u16)> {
        match &self.endpoint {
            Endpoint::Socket(_) => None,
            Endpoint::Name { host, port } => Some((host, *port)),
        }
    }

    pub fn keys(&self) -> Option<&(ServerKey, DoorKey)> {
        self.keys.as_ref()
    }

    /// Two locked lines identify the same server when their pins match.
    pub fn same_server(&self, other: &Self) -> bool {
        matches!((self.keys(), other.keys()), (Some((left, _)), Some((right, _))) if left == right)
    }

    pub fn with_keys(mut self, server: ServerKey, door: DoorKey) -> Self {
        self.keys = Some((server, door));
        self
    }

    pub fn without_keys(&self) -> Self {
        Self {
            endpoint: self.endpoint.clone(),
            keys: None,
        }
    }

    pub fn require_keys(&self) -> Result<&(ServerKey, DoorKey), KeysRequired> {
        self.keys.as_ref().ok_or(KeysRequired)
    }

    pub fn to_secret_text(&self) -> Zeroizing<String> {
        let endpoint = self.to_string();
        let Some((server, door)) = self.keys() else {
            return Zeroizing::new(endpoint);
        };
        let server = CodeKind::Server.write(&server.0);
        let door = CodeKind::Door.write(&door.0);
        let mut line = Zeroizing::new(String::with_capacity(
            endpoint.len() + server.len() + door.len() + 2,
        ));
        line.push_str(&endpoint);
        line.push('/');
        line.push_str(&server);
        line.push('/');
        line.push_str(&door);
        line
    }

    pub(crate) fn serialize_endpoint<S: Serializer>(
        &self,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }

    pub(crate) fn deserialize_endpoint<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Self, D::Error> {
        Ok(Self::deserialize(deserializer)?.without_keys())
    }
}

impl From<SocketAddr> for ServerAddress {
    fn from(address: SocketAddr) -> Self {
        Self {
            endpoint: Endpoint::Socket(address),
            keys: None,
        }
    }
}

impl From<&ServerAddress> for ServerAddress {
    fn from(address: &ServerAddress) -> Self {
        address.clone()
    }
}

impl fmt::Display for ServerAddress {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.endpoint {
            Endpoint::Socket(address) => address.fmt(out),
            Endpoint::Name { host, port } => write!(out, "{host}:{port}"),
        }
    }
}

impl fmt::Debug for ServerAddress {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, out)
    }
}

impl FromStr for ServerAddress {
    type Err = ParseError;

    fn from_str(line: &str) -> Result<Self, Self::Err> {
        Self::read(line, false)
    }
}

impl ServerAddress {
    // (name | IPv4 | '[' IPv6 ['%' numeric-link-local-scope] ']')
    // [':' port] ['/' server-key '/' door-key]. A missing port defaults to
    // 443 when both keys are present and is an error otherwise.
    fn read(line: &str, saved: bool) -> Result<Self, ParseError> {
        if line.len() > 384 {
            return Err(ParseError::Length);
        }
        let mut parts = line.split('/');
        let address = parts.next().unwrap_or_default();
        let keys = match (parts.next(), parts.next(), parts.next()) {
            (None, None, None) => None,
            (Some(server), Some(door), None) => Some((server, door)),
            _ => return Err(ParseError::Keys),
        };
        let endpoint = if saved && let Ok(socket) = address.parse::<SocketAddr>() {
            Endpoint::Socket(socket)
        } else {
            Self::read_endpoint(address, keys.is_some())?
        };
        let mut address = Self {
            endpoint,
            keys: None,
        };
        if let Some((server, door)) = keys {
            let server = CodeKind::Server
                .read(server)
                .map_err(|_| ParseError::ServerKey)?;
            let door = CodeKind::Door.read(door).map_err(|_| ParseError::DoorKey)?;
            address = address.with_keys(ServerKey(*server), DoorKey(door));
        }
        Ok(address)
    }

    fn read_endpoint(address: &str, keyed: bool) -> Result<Endpoint, ParseError> {
        let (host, port, ipv6) = if let Some(ipv6) = address.strip_prefix('[') {
            let (host, tail) = ipv6.split_once(']').ok_or(ParseError::Host)?;
            let port = if tail.is_empty() {
                None
            } else {
                Some(tail.strip_prefix(':').ok_or(ParseError::Port)?)
            };
            (host, port, true)
        } else {
            let (host, port) = address
                .split_once(':')
                .map_or((address, None), |(host, port)| (host, Some(port)));
            if port.is_some_and(|port| port.contains(':')) {
                return Err(ParseError::Host);
            }
            (host, port, false)
        };
        let port = match port {
            Some(port) if port.bytes().all(|byte| byte.is_ascii_digit()) => port
                .parse::<u16>()
                .ok()
                .filter(|port| *port != 0)
                .ok_or(ParseError::Port)?,
            Some(_) => return Err(ParseError::Port),
            None if keyed => 443,
            None => return Err(ParseError::MissingPort),
        };
        Ok(if ipv6 {
            Endpoint::Socket(read_ipv6(host, port)?)
        } else {
            match host.parse::<Ipv4Addr>() {
                Ok(ip) => Endpoint::Socket(SocketAddr::from((ip, port))),
                Err(_) if valid_name(host) => Endpoint::Name {
                    host: host.to_ascii_lowercase(),
                    port,
                },
                Err(_) => return Err(ParseError::Host),
            }
        })
    }
}

fn read_ipv6(host: &str, port: u16) -> Result<SocketAddr, ParseError> {
    let (ip, scope) = host
        .split_once('%')
        .map_or((host, None), |(ip, scope)| (ip, Some(scope)));
    let ip: Ipv6Addr = ip.parse().map_err(|_| ParseError::Host)?;
    let scope = match scope {
        None => 0,
        Some(scope)
            if ip.is_unicast_link_local() && scope.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            scope
                .parse::<u32>()
                .ok()
                .filter(|id| *id != 0)
                .ok_or(ParseError::Scope)?
        }
        Some(_) => return Err(ParseError::Scope),
    };
    Ok(SocketAddrV6::new(ip, port, 0, scope).into())
}

fn valid_name(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    let alpha_numeric = |byte: &u8| byte.is_ascii_alphanumeric();
    host.len() <= 253
        && host.split('.').all(|label| {
            let bytes = label.as_bytes();
            bytes.len() <= 63
                && bytes.first().is_some_and(alpha_numeric)
                && bytes.last().is_some_and(alpha_numeric)
                && bytes
                    .iter()
                    .all(|byte| alpha_numeric(byte) || *byte == b'-')
        })
        // The resolver can treat old numeric IP spellings as addresses.
        && !host.split('.').all(|label| {
            label.bytes().all(|byte| byte.is_ascii_digit())
                || label
                    .split_at_checked(2)
                    .is_some_and(|(prefix, hex)| {
                        prefix.eq_ignore_ascii_case("0x") && !hex.is_empty() && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
                    })
        })
}

impl Serialize for ServerAddress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_secret_text())
    }
}

impl<'de> Deserialize<'de> for ServerAddress {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let line = Zeroizing::new(String::deserialize(deserializer)?);
        Self::from_saved(&line).map_err(de::Error::custom)
    }
}
