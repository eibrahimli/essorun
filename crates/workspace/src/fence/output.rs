//! Keeps the end of what a command writes.

use tokio::{io::AsyncReadExt, net::unix::pipe};

const MOST: usize = 64 * 1024;

#[derive(Debug, Default)]
pub struct Tail {
    bytes: Vec<u8>,
    /// Something was thrown away.
    cut: bool,
}

impl Tail {
    /// Reads until the other side is closed.
    pub async fn fill(&mut self, from: &mut pipe::Receiver) {
        let mut piece = [0; 8 * 1024];
        while let Ok(length @ 1..) = from.read(&mut piece).await {
            self.push(&piece[..length]);
        }
    }

    fn push(&mut self, piece: &[u8]) {
        self.bytes.extend_from_slice(piece);
        // Not on every call, because moving the rest costs time.
        if self.bytes.len() > 2 * MOST {
            self.bytes.drain(..self.bytes.len() - MOST);
            self.cut = true;
        }
    }

    /// At most 64 KB. When something is missing, it begins with a whole line,
    /// or at least with a whole letter.
    pub fn text(&self) -> String {
        let from = self.bytes.len().saturating_sub(MOST);
        let bytes = &self.bytes[from..];
        let cut = self.cut || from > 0;
        // The rest of a letter that was cut in two.
        let broken = bytes.iter().take(if cut { 3 } else { 0 });
        let broken = broken.take_while(|byte| **byte & 0xC0 == 0x80).count();
        let mut text = String::from_utf8_lossy(&bytes[broken..]).into_owned();
        // Signs that are not text become longer.
        let mut start = text.len().saturating_sub(MOST);
        while !text.is_char_boundary(start) {
            start += 1;
        }
        if cut || start > 0 {
            if let Some(line) = text[start..].find('\n').filter(|at| *at < MOST / 4) {
                start += line + 1;
            }
            text.drain(..start);
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tail(pieces: &[&[u8]]) -> String {
        let mut tail = Tail::default();
        pieces.iter().for_each(|piece| tail.push(piece));
        tail.text()
    }

    #[test]
    fn short_output_stays_as_it_is() {
        assert_eq!(tail(&[b"a\n", "\u{e4}".as_bytes()]), "a\n\u{e4}");
        assert_eq!(tail(&[]), "");
    }

    #[test]
    fn long_output_begins_with_a_whole_line() {
        let lines: Vec<String> = (0..40_000).map(|n| format!("line {n}\n")).collect();
        let pieces: Vec<&[u8]> = lines.iter().map(|line| line.as_bytes()).collect();
        let text = tail(&pieces);
        assert!(text.len() <= MOST && text.len() > MOST - 100);
        assert!(text.starts_with("line "));
        assert!(text.ends_with("line 39999\n"));
    }

    #[test]
    fn a_long_line_is_cut_between_letters() {
        for extra in 0..4 {
            let text = "\u{1f600}".repeat(MOST) + &"x".repeat(extra);
            let text = tail(&[text.as_bytes()]);
            assert!(text.len() <= MOST && !text.contains('\u{fffd}'));
        }
        assert!(tail(&[&[0xFF; 3 * MOST]]).len() <= MOST);
    }
}
