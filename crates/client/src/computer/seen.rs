//! History can be read from any offset, so retain the hash for each verified
//! entry. Small independently authenticated pages bound each write.

use std::{collections::BTreeMap, fs, ops::RangeInclusive};

use essorun_core::{Refused, id::Id};
use serde::{Deserialize, Serialize};

use super::{Computer, Error, SeenItem, SeenSession, SessionSeen};

const PAGE: u64 = 64;
const LIMIT: u64 = 12 * 1024;

#[derive(Default, Serialize, Deserialize)]
struct Info {
    state: Option<SeenItem>,
    newest: u64,
}

impl Computer {
    fn seen_prefix(&self, machine: &Id, session: &Id) -> Result<String, Error> {
        let profile = self.vault.state.active.as_ref().ok_or(Error::NotSetUp)?;
        Ok(format!("seen.{}.{machine}.{session}", profile.id))
    }

    fn legacy_seen(&self, machine: &Id, session: &Id) -> Option<&SeenSession> {
        self.vault
            .state
            .seen
            .iter()
            .find(|row| row.machine == *machine && row.session == *session)
            .map(|row| &row.seen)
    }

    /// The history snapshot from this handle, including all its saved hashes.
    /// Use [Self::recall] to check a page against the latest checkpoint.
    pub fn seen(&self, machine: &Id, session: &Id) -> Option<&SeenSession> {
        self.seen_snapshot
            .get_or_init(|| self.read_seen_snapshot().unwrap_or_default())
            .iter()
            .find(|row| row.machine == *machine && row.session == *session)
            .map(|row| &row.seen)
    }

    fn read_seen_snapshot(&self) -> Result<Vec<SessionSeen>, Error> {
        let mut sessions = self
            .vault
            .state
            .seen
            .iter()
            .map(|row| ((row.machine.clone(), row.session.clone()), row.seen.clone()))
            .collect::<BTreeMap<_, _>>();
        let pairing = self.vault.state.active.as_ref().ok_or(Error::NotSetUp)?;
        let prefix = format!("seen.{}.", pairing.id);
        for entry in fs::read_dir(&self.vault.folder)? {
            let name = entry?.file_name();
            let Some(name) = name.to_str() else { continue };
            let Some(path) = name.strip_prefix(&prefix) else {
                continue;
            };
            let [machine, session, page] = path
                .split('.')
                .collect::<Vec<_>>()
                .try_into()
                .unwrap_or(["", "", ""]);
            let (Ok(machine), Ok(session)) = (
                Id::try_from(machine.to_owned()),
                Id::try_from(session.to_owned()),
            ) else {
                continue;
            };
            let seen = sessions.entry((machine, session)).or_default();
            if page == "head" {
                if let Some(info) = self.vault.read_record::<Info>(name, LIMIT)? {
                    seen.state = info.state.or(seen.state);
                }
            } else if page.parse::<u64>().is_ok()
                && let Some(entries) = self
                    .vault
                    .read_record::<BTreeMap<u64, [u8; 32]>>(name, LIMIT)?
            {
                seen.entries.extend(entries);
            }
        }
        Ok(sessions
            .into_iter()
            .map(|((machine, session), seen)| SessionSeen {
                machine,
                session,
                seen,
            })
            .collect())
    }

    /// Read only the hashes in this range, the last verified state and the
    /// newest entry number this computer has verified.
    pub fn recall(
        &self,
        machine: &Id,
        session: &Id,
        range: RangeInclusive<u64>,
    ) -> Result<(SeenSession, u64), Error> {
        let prefix = self.seen_prefix(machine, session)?;
        let _lock = self.vault.lock(&format!("{prefix}.lock"))?;
        let mut seen = SeenSession::default();
        let mut newest = 0;
        if let Some(old) = self.legacy_seen(machine, session) {
            if !range.is_empty() {
                seen.entries.extend(
                    old.entries
                        .range(range.clone())
                        .map(|(&number, &hash)| (number, hash)),
                );
            }
            seen.state = old.state;
            newest = old
                .entries
                .last_key_value()
                .map_or(0, |(&number, _)| number);
        }
        if let Some(info) = self
            .vault
            .read_record::<Info>(&format!("{prefix}.head"), LIMIT)?
        {
            seen.state = info.state.or(seen.state);
            newest = newest.max(info.newest);
        }
        if !range.is_empty() {
            for page in *range.start() / PAGE..=*range.end() / PAGE {
                let name = format!("{prefix}.{page}");
                if let Some(entries) = self
                    .vault
                    .read_record::<BTreeMap<u64, [u8; 32]>>(&name, LIMIT)?
                {
                    seen.entries.extend(
                        entries
                            .into_iter()
                            .filter(|(number, _)| range.contains(number)),
                    );
                }
            }
        }
        Ok((seen, newest))
    }

    /// Save a verified history/state position before presenting it to the user.
    pub fn remember(&mut self, machine: &Id, session: &Id, seen: SeenSession) -> Result<(), Error> {
        let prefix = self.seen_prefix(machine, session)?;
        let _lock = self.vault.lock(&format!("{prefix}.lock"))?;
        let legacy = self.legacy_seen(machine, session);
        let head = format!("{prefix}.head");
        let mut info = self
            .vault
            .read_record::<Info>(&head, LIMIT)?
            .unwrap_or_default();
        let mut updated_head = false;
        if let Some(state) = seen.state {
            let old = info.state.or_else(|| legacy.and_then(|row| row.state));
            if let Some(old) = old {
                if state.number < old.number {
                    return Err(Refused::Older.into());
                }
                if state.number == old.number && state.text != old.text {
                    return Err(Refused::Conflict(state.number).into());
                }
            }
            if info.state != Some(state) {
                info.state = Some(state);
                updated_head = true;
            }
        }
        for (&number, hash) in &seen.entries {
            if legacy
                .and_then(|row| row.entries.get(&number))
                .is_some_and(|old| old != hash)
            {
                return Err(Refused::Conflict(number).into());
            }
        }
        let mut writes = Vec::new();
        let mut entries = seen.entries.into_iter().peekable();
        while let Some((number, _)) = entries.peek() {
            let page = number / PAGE;
            let name = format!("{prefix}.{page}");
            let mut hashes = self
                .vault
                .read_record::<BTreeMap<u64, [u8; 32]>>(&name, LIMIT)?
                .unwrap_or_default();
            let mut changed = false;
            while entries
                .peek()
                .is_some_and(|(number, _)| number / PAGE == page)
            {
                let (number, hash) = entries.next().expect("checked above");
                match hashes.insert(number, hash) {
                    Some(old) if old != hash => return Err(Refused::Conflict(number).into()),
                    None => changed = true,
                    _ => {}
                }
                if info.newest < number {
                    info.newest = number;
                    updated_head = true;
                }
            }
            if changed {
                writes.push((name, hashes));
            }
        }
        self.seen_snapshot.take();
        for (name, hashes) in writes {
            self.vault.write_record(&name, &hashes, LIMIT)?;
        }
        if updated_head {
            self.vault.write_record(&head, &info, LIMIT)?;
        }
        Ok(())
    }
}
