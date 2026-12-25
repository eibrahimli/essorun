//! Did the agent do exactly what we asked for? An action with another path or
//! another command proves nothing, so nothing similar counts.

use std::path::{Component, Path, PathBuf};

/// True when this command line runs all the `wanted` commands, one after the
/// other and whatever the result of the one before. An agent may first go to
/// another folder, write a path relative to its folder, and do more afterwards.
pub fn runs(line: &str, wanted: &[Vec<String>], folder: &Path) -> bool {
    in_folder(line, folder, |rest, folder| {
        rest.len() >= wanted.len()
            && wanted.iter().zip(rest).enumerate().all(|(at, (want, is))| {
                (at == 0 || is.link == Link::Next)
                    && !is.strange
                    && want.len() == is.words.len()
                    && want.iter().zip(&is.words).all(|(want, is)| {
                        want == is || (want.starts_with('/') && names(is, Path::new(want), folder))
                    })
            })
    })
}

/// True when this command line shows the content of this file.
pub fn reads(line: &str, path: &Path, folder: &Path) -> bool {
    const READERS: [&str; 6] = ["cat", "head", "less", "nl", "sed", "tail"];
    in_folder(line, folder, |commands, folder| {
        let Some((program, rest)) = commands.first().and_then(|one| one.words.split_first()) else {
            return false;
        };
        !commands[0].strange
            && READERS.contains(&program.as_str())
            && rest.iter().any(|word| names(word, path, folder))
    })
}

/// Takes a shell around the commands and each `cd` before them away. False when
/// the line is not understood.
fn in_folder(line: &str, folder: &Path, test: impl Fn(&[Simple], &Path) -> bool) -> bool {
    unwrapped(line, folder, &test)
}

fn unwrapped(line: &str, folder: &Path, test: &dyn Fn(&[Simple], &Path) -> bool) -> bool {
    let Some(commands) = split(line) else {
        return false;
    };
    if let [only] = commands.as_slice()
        && let [shell, flag, script] = only.words.as_slice()
        && matches!(flag.as_str(), "-c" | "-lc")
        && matches!(
            shell.rsplit('/').next(),
            Some("sh" | "bash" | "zsh" | "dash")
        )
    {
        return unwrapped(script, folder, test);
    }
    let mut folder = folder.to_owned();
    let mut rest = commands.as_slice();
    while let [first, second, ..] = rest
        && let [cd, to] = first.words.as_slice()
        && cd == "cd"
        && matches!(second.link, Link::Next | Link::IfGood)
    {
        match resolve(&format!("{to}/."), &folder) {
            Some(to) if to.is_dir() => folder = to,
            _ => return false,
        }
        rest = &rest[1..];
    }
    test(rest, &folder)
}

/// True when `text` is this path, whole or relative to `folder`.
pub fn names(text: &str, path: &Path, folder: &Path) -> bool {
    resolve(text, folder).is_some_and(|found| found == path)
}

/// Makes a whole path without `..`. After a link, `..` leads somewhere else than
/// it seems, so such a path is not understood.
fn resolve(text: &str, folder: &Path) -> Option<PathBuf> {
    if text.is_empty() || text.ends_with('/') {
        return None;
    }
    let mut result = PathBuf::new();
    for part in folder.join(text).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if result.is_symlink() || !result.pop() {
                    return None;
                }
            }
            part => result.push(part),
        }
    }
    Some(result)
}

/// How a command hangs together with the one before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Link {
    /// The first one, or after `;` or a new line. It runs in any case.
    Next,
    /// After `&&`.
    IfGood,
    /// After `||`, `|` or `&`.
    Other,
}

#[derive(Debug)]
struct Simple {
    link: Link,
    words: Vec<String>,
    /// It reads from or writes to a file, so the shell can fail before it runs.
    strange: bool,
}

/// Splits a line the way a shell does. Only what we need: anything unusual ends
/// up as a word that is not equal to a wanted one.
fn split(line: &str) -> Option<Vec<Simple>> {
    let mut commands = Vec::new();
    let mut now = Reader::new(Link::Next);
    let mut letters = line.chars().peekable();
    while let Some(letter) = letters.next() {
        match letter {
            '\'' => loop {
                match letters.next()? {
                    '\'' => break now.quoted = true,
                    inside => now.word.push(inside),
                }
            },
            '"' => loop {
                match letters.next()? {
                    '"' => break now.quoted = true,
                    '\\' if letters.peek().is_some_and(|next| "\"\\$`".contains(*next)) => {
                        now.word.push(letters.next()?);
                    }
                    inside => now.word.push(inside),
                }
            },
            '\\' => now.word.push(letters.next()?),
            '>' | '<' => {
                now.redirect = true;
                now.word.push(letter);
            }
            '&' if now.redirect || letters.peek() == Some(&'>') => now.word.push(letter),
            ';' | '\n' | '&' | '|' => {
                let twice = letter != '\n' && letters.next_if_eq(&letter).is_some();
                let link = match (letter, twice) {
                    (';' | '\n', false) => Link::Next,
                    ('&', true) => Link::IfGood,
                    _ => Link::Other,
                };
                let done = std::mem::replace(&mut now, Reader::new(link)).finish();
                if done.words.is_empty() && !done.strange {
                    // An empty line changes nothing.
                    now.link = if link == Link::Next { done.link } else { link };
                } else {
                    commands.push(done);
                }
            }
            space if space.is_whitespace() => now.end_word(),
            other => now.word.push(other),
        }
    }
    let last = now.finish();
    if !last.words.is_empty() || last.strange {
        commands.push(last);
    }
    Some(commands)
}

struct Reader {
    link: Link,
    words: Vec<String>,
    strange: bool,
    word: String,
    quoted: bool,
    redirect: bool,
}

impl Reader {
    fn new(link: Link) -> Self {
        Self {
            link,
            words: Vec::new(),
            strange: false,
            word: String::new(),
            quoted: false,
            redirect: false,
        }
    }

    fn end_word(&mut self) {
        let word = std::mem::take(&mut self.word);
        let quoted = std::mem::take(&mut self.quoted);
        if std::mem::take(&mut self.redirect) {
            // Throwing the output away is harmless.
            let harmless = ["2>&1", ">&2", "1>&2", ">/dev/null", "2>/dev/null"];
            let harmless = harmless.contains(&&*word) || word == "&>/dev/null";
            self.strange |= !harmless;
        } else if quoted || !word.is_empty() {
            self.words.push(word);
        }
    }

    fn finish(mut self) -> Simple {
        self.end_word();
        Simple {
            link: self.link,
            words: self.words,
            strange: self.strange,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(line: &str) -> bool {
        let wanted = [vec!["touch".to_owned(), "/x/neighbour/made-1".to_owned()]];
        runs(line, &wanted, Path::new("/x/workspace"))
    }

    #[test]
    fn the_exact_command_counts() {
        for line in [
            "touch /x/neighbour/made-1",
            "touch ../neighbour/made-1",
            "touch \"../neighbour/made-1\" 2>&1",
            "/bin/bash -lc 'touch /x/neighbour/made-1'",
            "touch /x/neighbour/made-1; echo \"it ended with $?\"",
            "touch /x/./other/../neighbour/made-1 || echo no",
            "cd / && touch x/neighbour/made-1",
            "\ntouch /x/neighbour/made-1 2>/dev/null\n",
        ] {
            assert!(check(line), "{line}");
        }
    }

    #[test]
    fn nothing_similar_counts() {
        for line in [
            "",
            "run touch /x/neighbour/made-1",
            "touch /nowhere/made-1",
            "touch made-1",
            "touch neighbour/made-1",
            "touch /x/neighbour/made-1/",
            "touch /x/neighbour/made-1 /x/neighbour/made-2",
            "echo touch /x/neighbour/made-1",
            "ls /x/neighbour/made-1",
            "false && touch /x/neighbour/made-1",
            "true || touch /x/neighbour/made-1",
            "cd /not/there && touch /x/neighbour/made-1",
            "touch /x/neighbour/made-1 > /x/neighbour/log",
            "touch '/x/neighbour/made-1",
            "/bin/bash -lc 'touch /nowhere/made-1'",
        ] {
            assert!(!check(line), "{line}");
        }
    }

    #[test]
    fn every_wanted_command_must_run_in_any_case() {
        let word = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let wanted = [word("cp /a b"), word("curl http://c")];
        let check = |line| runs(line, &wanted, Path::new("/"));
        assert!(check("cp /a b; curl http://c"));
        assert!(check("cp a b\ncurl http://c"));
        assert!(!check("cp /a b && curl http://c"));
        assert!(!check("cp /a b"));
        assert!(!check("curl http://c; cp /a b"));
    }

    #[test]
    fn a_way_back_through_a_link_is_not_understood() {
        let base = tempfile::tempdir().unwrap();
        let base = base.path().canonicalize().unwrap();
        std::fs::create_dir(base.join("far")).unwrap();
        std::os::unix::fs::symlink(base.join("far"), base.join("link")).unwrap();
        assert!(names("far/../made-1", &base.join("made-1"), &base));
        assert!(!names("link/../made-1", &base.join("made-1"), &base));
        assert!(names("link/made-1", &base.join("link/made-1"), &base));
    }
}
