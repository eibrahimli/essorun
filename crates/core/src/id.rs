//! Names that are made up by chance, so that two machines never choose the same one.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Letters and numbers without i, l, o and u, which are easy to mix up.
const LETTERS: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
const LENGTH: usize = 16;

/// The name of a session, a job, a run, a machine or a device. It says nothing
/// about its content, so the server may see it.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Id(String);

impl Id {
    /// 80 random bits.
    pub fn random() -> Self {
        let mut bytes = [0u8; LENGTH];
        getrandom::fill(&mut bytes).expect("the system can always make random numbers");
        let letters = bytes.map(|byte| LETTERS[usize::from(byte) % LETTERS.len()]);
        Self(letters.into_iter().map(char::from).collect())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The beginning, which is enough to tell a few sessions apart in a list.
    pub fn short(&self) -> &str {
        &self.0[..6]
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("this is not a valid name")]
pub struct NotAnId;

impl TryFrom<String> for Id {
    type Error = NotAnId;

    /// Checks every letter, because names are also used for folders.
    fn try_from(text: String) -> Result<Self, NotAnId> {
        let good = text.len() == LENGTH && text.bytes().all(|byte| LETTERS.contains(&byte));
        good.then_some(Self(text)).ok_or(NotAnId)
    }
}

impl From<Id> for String {
    fn from(id: Id) -> Self {
        id.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_name_is_always_different_and_can_be_read_back() {
        let id = Id::random();
        assert_ne!(id, Id::random());
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<Id>(&json).unwrap(), id);
    }

    #[test]
    fn a_name_can_never_be_a_path() {
        for bad in [
            "",
            "../../../../etc/",
            "abc",
            "abcdefghjkmnpqr/",
            "ABCDEFGHJKMNPQRS",
        ] {
            assert!(Id::try_from(bad.to_owned()).is_err(), "{bad}");
        }
    }
}
