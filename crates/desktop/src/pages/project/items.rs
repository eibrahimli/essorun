//! The visible order of a project's sections and session keys.

use essorun_desktop::{
    daemon::{Key, MachineId},
    state::{ProjectSessions, SessionRow},
};

const FIRST_EARLIER: usize = 7;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Item {
    Header,
    Offline(MachineId),
    Open,
    Earlier,
    Archive,
    Empty(&'static str),
    Session(Key),
    Links { more: usize, archive: usize },
}

#[derive(Default)]
pub struct Groups {
    pub open: Vec<Key>,
    pub earlier: Vec<Key>,
    archived: Vec<Key>,
}

impl Groups {
    pub fn new(sessions: ProjectSessions<'_>) -> Self {
        Self {
            open: keys(sessions.open),
            earlier: keys(sessions.earlier),
            archived: keys(sessions.archived),
        }
    }

    pub fn items(&self, show_all: bool, archive: bool, offline: Vec<MachineId>) -> Vec<Item> {
        let mut items = vec![Item::Header];
        items.extend(offline.into_iter().map(Item::Offline));
        if archive {
            items.push(Item::Links {
                more: 0,
                archive: self.archived.len(),
            });
            items.push(Item::Archive);
            section(&mut items, &self.archived, "Nothing is archived.");
        } else {
            items.push(Item::Open);
            section(&mut items, &self.open, "No open sessions.");
            items.push(Item::Earlier);
            let visible = if show_all {
                self.earlier.len()
            } else {
                FIRST_EARLIER.min(self.earlier.len())
            };
            section(&mut items, &self.earlier[..visible], "No earlier sessions.");
            items.push(Item::Links {
                more: self.earlier.len() - visible,
                archive: self.archived.len(),
            });
        }
        items
    }
}

fn section(items: &mut Vec<Item>, keys: &[Key], empty: &'static str) {
    if keys.is_empty() {
        items.push(Item::Empty(empty));
    } else {
        items.extend(keys.iter().cloned().map(Item::Session));
    }
}

fn keys(rows: Vec<&SessionRow>) -> Vec<Key> {
    rows.into_iter().map(|row| row.key.clone()).collect()
}
