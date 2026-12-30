//! A short-lived admission token carried in a single DNS label.

use std::{
    fmt::Write as _,
    io,
    time::{SystemTime, UNIX_EPOCH},
};

use essorun_core::address::{DoorKey, ServerAddress};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

pub const WINDOW: u32 = 120;
const NONCE: usize = 10;
const PAYLOAD: usize = NONCE + 4;
const TAG: usize = 16;
const SIZE: usize = PAYLOAD + TAG;

#[derive(Clone)]
pub struct DoorUpdate {
    pub revision: u64,
    pub key: DoorKey,
}

impl DoorUpdate {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, crate::Error> {
        let mut fields = crate::Fields::new(bytes);
        let revision = fields.number()?;
        let key = DoorKey::from_bytes(fields.array()?);
        fields.end()?;
        Ok(Self { revision, key })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = self.revision.to_be_bytes().to_vec();
        bytes.extend_from_slice(&*self.key.to_secret_bytes());
        bytes
    }

    pub fn apply(&self, address: &ServerAddress) -> Result<ServerAddress, crate::Error> {
        let (pin, _) = address.require_keys()?;
        Ok(address.clone().with_keys(*pin, self.key.clone()))
    }
}

pub fn seconds() -> io::Result<u32> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    u32::try_from(seconds.as_secs()).map_err(io::Error::other)
}

pub fn new_token(key: &DoorKey) -> io::Result<String> {
    let mut nonce = [0; NONCE];
    getrandom::fill(&mut nonce).map_err(io::Error::other)?;
    Ok(token(key, seconds()?, nonce))
}

fn token(key: &DoorKey, timestamp: u32, nonce: [u8; NONCE]) -> String {
    let mut bytes = [0; SIZE];
    bytes[..NONCE].copy_from_slice(&nonce);
    bytes[NONCE..PAYLOAD].copy_from_slice(&timestamp.to_be_bytes());
    let tag = mac(key, &bytes[..PAYLOAD]);
    bytes[PAYLOAD..].copy_from_slice(&tag);
    let mut label = String::with_capacity(1 + SIZE * 2);
    label.push('d');
    for byte in bytes {
        write!(&mut label, "{byte:02x}").expect("writing to a String");
    }
    label
}

fn mac(key: &DoorKey, payload: &[u8]) -> [u8; TAG] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.to_secret_bytes().as_slice())
        .expect("HMAC accepts any key length");
    mac.update(b"essorun/door/1\0");
    mac.update(payload);
    mac.finalize().into_bytes()[..TAG].try_into().unwrap()
}

/// Returns a fixed-size replay identifier and its last valid second.
pub fn verify(label: &str, key: &DoorKey, now: u32) -> Option<([u8; TAG], u32)> {
    let label = label.as_bytes();
    if label.len() != 1 + SIZE * 2 || !label[0].eq_ignore_ascii_case(&b'd') {
        return None;
    }
    let mut bytes = [0; SIZE];
    let (pairs, _) = label[1..].as_chunks::<2>();
    for (byte, pair) in bytes.iter_mut().zip(pairs) {
        let high = char::from(pair[0]).to_digit(16)?;
        let low = char::from(pair[1]).to_digit(16)?;
        *byte = ((high << 4) | low) as u8;
    }
    let timestamp = u32::from_be_bytes(bytes[NONCE..PAYLOAD].try_into().unwrap());
    let tag = mac(key, &bytes[..PAYLOAD]);
    (bool::from(tag.as_slice().ct_eq(&bytes[PAYLOAD..])) && timestamp.abs_diff(now) <= WINDOW)
        .then(|| (tag, timestamp.saturating_add(WINDOW)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn door_token_authenticates_the_time_in_both_directions() {
        let key = DoorKey::random();
        let label = token(&key, 1_000, [7; NONCE]);
        assert!(label.len() <= 63);
        assert!(verify(&label, &key, 1_000 - WINDOW).is_some());
        assert!(verify(&label, &key, 1_000 + WINDOW).is_some());
        assert!(verify(&label, &key, 999 - WINDOW).is_none());
        assert!(verify(&label, &key, 1_001 + WINDOW).is_none());
        assert!(verify(&label, &DoorKey::random(), 1_000).is_none());
        assert!(verify("", &key, 1_000).is_none());
    }
}
