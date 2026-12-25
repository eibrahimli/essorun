//! Writes and reads the fields of a message, one after the other.
//!
//! Numbers have a fixed size and start with the largest part (big endian). An
//! [`Id`] is its 16 letters. Reading never trusts a length that it reads.

use zeroize::Zeroizing;

use crate::{Refused, id::Id, name::Name};

/// The letters of [`Id`]. Each one stands for 5 bits.
const LETTERS: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
pub(crate) const ID: usize = 16;

pub(crate) fn random<const N: usize>() -> Zeroizing<[u8; N]> {
    let mut bytes = Zeroizing::new([0; N]);
    getrandom::fill(bytes.as_mut_slice()).expect("the system can always make random numbers");
    bytes
}

/// Collects fields, and wipes them when it is dropped.
pub(crate) struct Writer(Zeroizing<Vec<u8>>);

impl Writer {
    /// With enough space, nothing is copied to a larger place later. Such a
    /// copy would leave the old one in memory.
    pub fn with_space(bytes: usize) -> Self {
        Self(Zeroizing::new(Vec::with_capacity(bytes)))
    }

    pub fn add(mut self, bytes: &[u8]) -> Self {
        self.0.extend_from_slice(bytes);
        self
    }

    pub fn id(self, id: &Id) -> Self {
        self.add(id.as_str().as_bytes())
    }

    /// At most 255 bytes, with the length in front.
    pub fn short_text(self, text: &str) -> Self {
        let length = u8::try_from(text.len()).expect("the caller checked the length");
        self.add(&[length]).add(text.as_bytes())
    }

    /// With its length in bytes (2) in front.
    pub fn name(self, name: &Name) -> Self {
        let bytes = name.as_str().as_bytes();
        let length = u16::try_from(bytes.len()).expect("100 letters have at most 400 bytes");
        self.add(&length.to_be_bytes()).add(bytes)
    }

    /// Any part, with its length (4) in front.
    pub fn part(self, part: &[u8]) -> Self {
        let length = u32::try_from(part.len()).expect("the caller checked the length");
        self.add(&length.to_be_bytes()).add(part)
    }

    pub fn finish(self) -> Zeroizing<Vec<u8>> {
        self.0
    }

    /// For something that is no secret.
    pub fn finish_public(mut self) -> Vec<u8> {
        std::mem::take(&mut *self.0)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    /// The first byte of every format. All of them are at version 1 now.
    pub fn version(&mut self) -> Result<(), Refused> {
        match self.array()? {
            [VERSION] => Ok(()),
            _ => Err(Refused::UnknownVersion),
        }
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], Refused> {
        let (first, rest) = self.0.split_first_chunk().ok_or(Refused::NotReadable)?;
        self.0 = rest;
        Ok(*first)
    }

    pub fn secret<const N: usize>(&mut self) -> Result<Zeroizing<[u8; N]>, Refused> {
        self.array().map(Zeroizing::new)
    }

    pub fn slice(&mut self, length: usize) -> Result<&'a [u8], Refused> {
        let (first, rest) = self
            .0
            .split_at_checked(length)
            .ok_or(Refused::NotReadable)?;
        self.0 = rest;
        Ok(first)
    }

    pub fn id(&mut self) -> Result<Id, Refused> {
        let letters = str::from_utf8(self.slice(ID)?).map_err(|_| Refused::NotReadable)?;
        Id::try_from(letters.to_owned()).map_err(|_| Refused::NotReadable)
    }

    pub fn short_text(&mut self) -> Result<&'a str, Refused> {
        let [length] = self.array()?;
        str::from_utf8(self.slice(length.into())?).map_err(|_| Refused::NotReadable)
    }

    /// Only in the form that [`Name::new`] gives.
    pub fn name(&mut self) -> Result<Name, Refused> {
        let length = u16::from_be_bytes(self.array()?);
        let text = str::from_utf8(self.slice(length.into())?).map_err(|_| Refused::NotReadable)?;
        Name::new(text)
            .ok()
            .filter(|name| name.as_str() == text)
            .ok_or(Refused::NotReadable)
    }

    pub fn part(&mut self) -> Result<&'a [u8], Refused> {
        let length = u32::from_be_bytes(self.array()?);
        self.slice(usize::try_from(length).map_err(|_| Refused::NotReadable)?)
    }

    pub fn remaining(&self) -> usize {
        self.0.len()
    }

    pub fn rest(self) -> &'a [u8] {
        self.0
    }

    /// Nothing may follow.
    pub fn end(self) -> Result<(), Refused> {
        self.0.is_empty().then_some(()).ok_or(Refused::NotReadable)
    }
}

pub(crate) const VERSION: u8 = 1;

/// 5 bits for each letter, the largest first. The last letter is filled up with
/// zeros.
pub(crate) fn to_letters(bytes: &[u8]) -> Zeroizing<String> {
    let mut text = Zeroizing::new(String::with_capacity(bytes.len() * 8 / 5 + 1));
    let (mut waiting, mut bits) = (0u32, 0);
    for byte in bytes {
        waiting = waiting << 8 | u32::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            text.push(letter(waiting >> bits));
        }
    }
    if bits > 0 {
        text.push(letter(waiting << (5 - bits)));
    }
    text
}

fn letter(bits: u32) -> char {
    LETTERS[(bits & 31) as usize].into()
}

/// The opposite of [`to_letters`]. Every value has exactly one text, so
/// anything else is `None`.
pub(crate) fn from_letters<const N: usize>(text: &str) -> Option<Zeroizing<[u8; N]>> {
    if text.len() != (N * 8).div_ceil(5) {
        return None;
    }
    let mut bytes = Zeroizing::new([0; N]);
    let (mut waiting, mut bits, mut next) = (0u32, 0, 0);
    for byte in text.bytes() {
        let value = LETTERS.iter().position(|letter| *letter == byte)?;
        waiting = waiting << 5 | value as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            bytes[next] = (waiting >> bits) as u8;
            next += 1;
        }
    }
    (waiting & ((1 << bits) - 1) == 0).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_can_be_read_back_and_have_only_one_form() {
        let bytes = *random::<32>();
        let text = to_letters(&bytes);
        assert_eq!(text.len(), 52);
        assert_eq!(*from_letters::<32>(&text).unwrap(), bytes);
        assert_eq!(to_letters(&[0xff, 0]).as_str(), "zw00");
        assert_eq!(from_letters::<2>("zw00").unwrap().as_slice(), [0xff, 0]);
        for bad in ["", "zw0", "zw000", "zw01", "ZW00", "zwu0", "zw0é", "é00"] {
            assert!(from_letters::<2>(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_length_that_lies_is_refused() {
        let mut reader = Reader::new(&[200, b'a', b'b']);
        assert_eq!(reader.short_text(), Err(Refused::NotReadable));
        assert!(Reader::new(&[0, 9, b'a']).name().is_err());
        assert!(Reader::new(&[0xff, 0xff, 0xff, 0xff, 1]).part().is_err());
        assert!(Reader::new(&[1]).array::<2>().is_err());
        assert!(Reader::new(&[1]).end().is_err());
    }
}
