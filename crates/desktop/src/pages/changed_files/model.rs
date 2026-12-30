//! Scopes select files. The contents always come from the same Git snapshot.
use essorun_blocks::code_line::Kind;
use essorun_core::api::{FileDiff, ToolState};
use essorun_desktop::{
    conversation::{History, Turn},
    memory::CommentLine,
};
use std::{
    collections::BTreeSet,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Component, Path},
};

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Scope {
    #[default]
    All,
    Session,
    Last,
}

impl Scope {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All changes",
            Self::Session => "This session",
            Self::Last => "Last turn",
        }
    }
}

#[derive(Default)]
pub(super) struct Scopes {
    session: BTreeSet<String>,
    last: BTreeSet<String>,
}

impl Scopes {
    /// Use explicit, completed file operations. A command string, a basename
    /// or a change in the file count cannot identify the writer.
    pub fn from_history(history: &History, root: &Path, newest: u64) -> Self {
        let mut result = Self::default();
        if history.newest() < newest {
            return result;
        }
        let mut user = false;
        for turn in &history.turns {
            let Turn::Agent(agent) = turn else {
                result.last.clear();
                user = true;
                continue;
            };
            for step in &agent.tools {
                let tool = &step.tool;
                if !matches!(tool.kind.as_deref(), Some("edit" | "delete" | "move"))
                    || tool.state == Some(ToolState::Failed)
                {
                    continue;
                }
                if !user || tool.state != Some(ToolState::Done) || tool.files.is_empty() {
                    return Self::default();
                }
                for name in &tool.files {
                    let path = if name.is_absolute() {
                        let Ok(path) = name.strip_prefix(root) else {
                            return Self::default();
                        };
                        path
                    } else {
                        name.as_path()
                    };
                    if path
                        .components()
                        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
                    {
                        return Self::default();
                    }
                    let Some(name) = path
                        .strip_prefix(".")
                        .unwrap_or(path)
                        .to_str()
                        .filter(|s| !s.is_empty())
                    else {
                        return Self::default();
                    };
                    result.session.insert(name.into());
                    result.last.insert(name.into());
                }
            }
        }
        result
    }

    pub fn available(&self, files: &[FileDiff]) -> bool {
        files.iter().any(|file| self.last.contains(&file.path))
    }

    pub fn includes(&self, scope: Scope, path: &str) -> bool {
        match scope {
            Scope::All => true,
            Scope::Session => self.session.contains(path),
            Scope::Last => self.last.contains(path),
        }
    }
}

/// Byte ranges avoid allocating a separate string for each line of a long diff.
pub(super) struct Line {
    pub number: Option<u32>,
    pub kind: Kind,
    pub text: std::ops::Range<usize>,
}
impl Line {
    fn fingerprint(&self, patch: &str) -> u64 {
        let mut hash = DefaultHasher::new();
        patch[self.text.clone()].hash(&mut hash);
        hash.finish()
    }

    pub fn target(&self, file: &FileDiff) -> Option<CommentLine> {
        Some(CommentLine {
            path: file.path.clone(),
            number: self.number?,
            removed: matches!(self.kind, Kind::Removed),
            fingerprint: self.fingerprint(file.patch.as_deref()?),
        })
    }
}

/// Added and context lines use new numbers, removed lines use old ones.
pub(super) fn nearest(rows: &[Line], patch: &str, target: &CommentLine) -> Option<u32> {
    let mut best = None;
    for row in rows {
        let Some(number) = row.number else { continue };
        let distance = number.abs_diff(target.number);
        if matches!(row.kind, Kind::Removed) != target.removed
            || best.is_some_and(|(d, _)| d <= distance)
            || row.fingerprint(patch) != target.fingerprint
        {
            continue;
        }
        best = Some((distance, number));
        if distance == 0 {
            break;
        }
    }
    best.map(|(_, number)| number)
}

pub(super) fn lines(patch: &str) -> Vec<Line> {
    let mut result = Vec::new();
    let mut offset = 0;
    let (mut old, mut new) = (0u32, 0u32);
    for line in patch.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let line = line.trim_end_matches(['\n', '\r']);
        let end = start + line.len();
        if let Some(header) = line.strip_prefix("@@ -") {
            let Some((before, after)) = header.split_once(" +") else {
                continue;
            };
            let number = |range: &str| range.split([',', ' ']).next()?.parse::<u32>().ok();
            let (Some(a), Some(b)) = (number(before), number(after)) else {
                continue;
            };
            (old, new) = (a, b);
            if !result.is_empty() {
                result.push(Line {
                    number: None,
                    kind: Kind::Same,
                    text: start..end,
                });
            }
            continue;
        }
        let (kind, number) = match line.as_bytes().first() {
            Some(b'-') => (Kind::Removed, old),
            Some(b'+') => (Kind::Added, new),
            Some(b' ') => (Kind::Same, new),
            _ => {
                result.push(Line {
                    number: None,
                    kind: Kind::Same,
                    text: start..end,
                });
                continue;
            }
        };
        if !matches!(kind, Kind::Added) {
            old = old.saturating_add(1);
        }
        if !matches!(kind, Kind::Removed) {
            new = new.saturating_add(1);
        }
        result.push(Line {
            number: Some(number),
            kind,
            text: start + 1..end,
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use essorun_core::api::{Entry, Item, Moment, ToolStep};

    #[test]
    fn old_and_new_numbers_restart_at_each_hunk() {
        let patch = "@@ -5,2 +7,3 @@\n-old\n+one\n+two\n same\n@@ -42 +55 @@\n---a\n+++b\n";
        let rows = lines(patch);
        assert_eq!(
            rows.iter().map(|l| l.number).collect::<Vec<_>>(),
            [Some(5), Some(7), Some(8), Some(9), None, Some(42), Some(55)]
        );
        assert_eq!(&patch[rows[6].text.clone()], "++b");
    }

    #[test]
    fn a_removed_line_cannot_move_to_the_new_side() {
        let patch = "@@ -41,3 +41 @@\n-changed\n-other\n-same\n+same\n";
        let target = CommentLine {
            path: "file".into(),
            number: 41,
            removed: true,
            fingerprint: lines(patch)[2].fingerprint(patch),
        };
        assert_eq!(nearest(&lines(patch), patch, &target), Some(43));
        let patch = "@@ -41 +41 @@\n-changed\n+same\n";
        assert_eq!(nearest(&lines(patch), patch, &target), None);
    }

    #[test]
    fn only_the_last_turns_explicit_paths_enable_the_menu() {
        let mut history = History::default();
        let user = || Item::User {
            text: "edit".into(),
            files: vec![],
        };
        let edit = |name: &str| {
            Item::Tool(ToolStep {
                id: name.into(),
                kind: Some("edit".into()),
                state: Some(ToolState::Done),
                files: vec![name.into()],
                ..Default::default()
            })
        };
        let file = FileDiff {
            path: "src/a".into(),
            added: 1,
            removed: 0,
            patch: Some(String::new()),
        };
        let root = Path::new("/work");
        for (i, item) in [user(), edit("b"), user(), edit("/work/src/a")]
            .into_iter()
            .enumerate()
        {
            history
                .push(Entry {
                    number: i as u64 + 1,
                    at: Moment(0),
                    item,
                })
                .unwrap();
        }
        let scopes = Scopes::from_history(&history, root, 4);
        assert!(scopes.available(std::slice::from_ref(&file)));
        assert!(scopes.includes(Scope::Session, "b"));
        assert!(!scopes.includes(Scope::Last, "b"));
        assert!(!Scopes::from_history(&history, root, 5).available(std::slice::from_ref(&file)));
        history
            .push(Entry {
                number: 5,
                at: Moment(0),
                item: edit("/other/src/a"),
            })
            .unwrap();
        assert!(!Scopes::from_history(&history, root, 5).available(&[file]));
    }
}
