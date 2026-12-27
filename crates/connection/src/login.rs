//! Proof of who is calling, bound to this challenge and the endpoint they called.

use std::net::{IpAddr, SocketAddr};

use bip39::Language;
use essorun_core::{
    keys::{Signer, SigningKey},
    sign::{Label, Signature},
};
use sha2::{Digest, Sha256};

use crate::{Error, Fields};

pub const VERSION: u16 = 1;
const LABEL: Label = Label::new("essorun/server-login/1");

pub fn challenge() -> std::io::Result<[u8; 32]> {
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(std::io::Error::other)?;
    Ok(random)
}

fn signed(challenge: &[u8; 32], version: u16, called: SocketAddr) -> Vec<u8> {
    let mut out = challenge.to_vec();
    out.extend_from_slice(&version.to_be_bytes());
    match called.ip() {
        IpAddr::V4(ip) => {
            out.push(4);
            out.extend_from_slice(&ip.octets());
        }
        IpAddr::V6(ip) => {
            out.push(6);
            out.extend_from_slice(&ip.octets());
        }
    }
    out.extend_from_slice(&called.port().to_be_bytes());
    out
}

pub fn prove(key: &SigningKey, challenge: &[u8; 32], version: u16, called: SocketAddr) -> Vec<u8> {
    let mut out = key.signer().to_bytes().to_vec();
    out.extend_from_slice(
        &key.sign(LABEL, &signed(challenge, version, called))
            .to_bytes(),
    );
    out
}

pub fn signer(proof: &[u8]) -> Result<Signer, Error> {
    let mut fields = Fields::new(proof);
    Signer::from_bytes(fields.array()?).map_err(|_| Error::Invalid)
}

pub fn check(
    proof: &[u8],
    challenge: &[u8; 32],
    version: u16,
    called: SocketAddr,
) -> Result<Signer, Error> {
    let signer = signer(proof)?;
    let signature = Signature::from_bytes(
        proof
            .get(32..)
            .ok_or(Error::Invalid)?
            .try_into()
            .map_err(|_| Error::Invalid)?,
    );
    signer
        .check(LABEL, &signed(challenge, version, called), &signature)
        .map_err(|_| Error::Invalid)?;
    Ok(signer)
}

pub fn check_version(version: u16) -> Result<(), Error> {
    match version.cmp(&VERSION) {
        std::cmp::Ordering::Less => Err(Error::OlderServer),
        std::cmp::Ordering::Greater => Err(Error::OlderClient),
        std::cmp::Ordering::Equal => Ok(()),
    }
}

/// Both terminals can compare these six public words for a proposed link.
pub fn approval_words(link: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"essorun/start-words/1");
    hash.update(link);
    let digest = hash.finalize();
    let mut bits = u128::from_be_bytes(digest[..16].try_into().unwrap());
    let list = Language::English.word_list();
    (0..6)
        .map(|_| {
            let word = list[(bits >> 117) as usize];
            bits <<= 11;
            word
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Three distinct positions to ask for after the person saves the recovery words.
pub struct WordCheck([usize; 3]);

impl WordCheck {
    pub fn new() -> std::io::Result<Self> {
        let random = challenge()?;
        let mut positions: [usize; 24] = std::array::from_fn(|index| index + 1);
        for (index, byte) in random[..3].iter().enumerate() {
            let other = index + usize::from(*byte) % (positions.len() - index);
            positions.swap(index, other);
        }
        let mut chosen: [usize; 3] = positions[..3].try_into().unwrap();
        chosen.sort_unstable();
        Ok(Self(chosen))
    }

    pub fn positions(&self) -> [usize; 3] {
        self.0
    }

    pub fn matches(&self, key: &essorun_core::recovery::RecoveryKey, answers: [&str; 3]) -> bool {
        let words = key.to_secret_words();
        self.0.iter().zip(answers).all(|(&position, answer)| {
            words.split_ascii_whitespace().nth(position - 1) == Some(answer.trim())
        })
    }
}
