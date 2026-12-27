//! Text pieces that can be drawn a few paragraphs at a time.

const TARGET: usize = 8 * 1024;

/// A streamed Markdown passage, cut only at safe blank lines.
#[derive(Debug, Default)]
pub struct Passage {
    pub pieces: Vec<String>,
    scan: usize,
    line: usize,
    blank: Option<usize>,
    container: Container,
    fence: Option<(u8, usize)>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Container {
    #[default]
    Plain,
    List,
    Quote,
    Table,
}

impl Passage {
    pub fn push(&mut self, text: &str) {
        if self.pieces.is_empty() {
            self.pieces.push(String::new());
        }
        self.pieces.last_mut().expect("a piece").push_str(text);
        while let Some(end) = self
            .pieces
            .last()
            .and_then(|piece| {
                piece.as_bytes()[self.scan..]
                    .iter()
                    .position(|byte| *byte == b'\n')
            })
            .map(|next| self.scan + next + 1)
        {
            self.scan = end;
            if let Some(split) = self.boundary(end) {
                let rest = self.pieces.last_mut().expect("a piece").split_off(split);
                self.pieces.push(rest);
                self.scan -= split;
                self.line -= split;
            }
        }
        self.scan = self.pieces.last().expect("a piece").len();
    }

    fn boundary(&mut self, end: usize) -> Option<usize> {
        let start = std::mem::replace(&mut self.line, end);
        let line = &self.pieces.last().expect("a piece")[start..end];
        let trimmed = line.trim();
        let marker = fence(line);
        if let Some((kind, width)) = self.fence {
            if let Some((close, count)) = marker
                && kind == close
                && count >= width
                && trimmed.bytes().all(|byte| byte == kind)
            {
                self.fence = None;
            }
            return None;
        }
        if trimmed.is_empty() {
            self.blank = Some(end);
            return None;
        }
        let kind = container(trimmed);
        let indented = line.starts_with([' ', '\t']);
        let split = self.blank.take().filter(|split| {
            *split >= TARGET
                && !indented
                && (self.container == Container::Plain || kind != self.container)
        });
        if split.is_some() || !indented && kind != Container::Plain {
            self.container = kind;
        }
        self.fence = marker;
        split
    }
}

fn fence(line: &str) -> Option<(u8, usize)> {
    let line = line.trim_start();
    let kind = *line.as_bytes().first()?;
    if !matches!(kind, b'`' | b'~') {
        return None;
    }
    let count = line.bytes().take_while(|byte| *byte == kind).count();
    (count >= 3).then_some((kind, count))
}

fn container(line: &str) -> Container {
    let after_number = line.trim_start_matches(|c: char| c.is_ascii_digit());
    if ["- ", "+ ", "* "]
        .iter()
        .any(|marker| line.starts_with(marker))
        || (after_number.len() < line.len()
            && (after_number.starts_with(". ") || after_number.starts_with(") ")))
    {
        Container::List
    } else if line.starts_with('>') {
        Container::Quote
    } else if line.contains('|') {
        Container::Table
    } else {
        Container::Plain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_streamed_paragraphs_and_keeps_markup_and_utf8_whole() {
        let plain = "Café.\n\n".repeat(1200);
        let code = format!("```rust\n{}\n```\n\n", "let x = 1;\n\n".repeat(1300));
        let list = format!("{}\n", "- A list item\n\n  A detail.\n\n".repeat(550));
        let table = format!(
            "| Key | Value |\n| --- | --- |\n{}\n",
            "| A | 1 |\n".repeat(850)
        );
        let text = format!("{plain}{code}{list}{table}{plain}");
        let mut passage = Passage::default();
        for word in text.split_inclusive(' ') {
            passage.push(word);
        }
        assert_eq!(passage.pieces.concat(), text);
        assert!(passage.pieces.len() >= 4);
        for block in [&code, &list, &table] {
            assert!(
                passage
                    .pieces
                    .iter()
                    .any(|piece| piece.contains(block.trim()))
            );
        }
    }
}
