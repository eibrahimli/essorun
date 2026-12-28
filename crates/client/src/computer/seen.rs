//! History can be read from any offset, so retain the hash for each verified
//! entry. Small independently authenticated pages bound each write.

use std::{collections::BTreeMap, fs, ops::RangeInclusive};

use essorun_core::{Refused, id::Id};
use serde::{Deserialize, Serialize};

use super::{Computer, Error, SeenItem, SeenSession};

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
        if let Some(info) = self
            .vault
            .read_record::<Info>(&format!("{prefix}.head"), LIMIT)?
        {
            seen.state = info.state;
            newest = info.newest;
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
        self.vault.reload()?;
        if self.seen_prefix(machine, session)? != prefix {
            return Err(Error::StaleReview);
        }
        let active = self.vault.state.active.as_ref().ok_or(Error::NotSetUp)?;
        if active.list()?.removed_machine(machine).is_some() {
            return Err(Error::NoSuchMember);
        }
        let head = format!("{prefix}.head");
        let mut info = self
            .vault
            .read_record::<Info>(&head, LIMIT)?
            .unwrap_or_default();
        let mut updated_head = false;
        if let Some(state) = seen.state {
            let old = info.state;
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
        for (name, hashes) in writes {
            self.vault.write_record(&name, &hashes, LIMIT)?;
        }
        if updated_head {
            self.vault.write_record(&head, &info, LIMIT)?;
        }
        Ok(())
    }

    /// Remove checkpoints outside this pairing or for a signed removal.
    /// Request text and lock files are left untouched.
    pub fn prune_checkpoints(&mut self) -> Result<(), Error> {
        self.vault.reload()?;
        let profile = self.vault.state.active.as_ref().ok_or(Error::NotSetUp)?;
        let list = profile.list()?;
        for entry in fs::read_dir(&self.vault.folder)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str().and_then(|name| name.strip_prefix("seen.")) else {
                continue;
            };
            let [pairing, machine, session, record] = name
                .split('.')
                .collect::<Vec<_>>()
                .try_into()
                .unwrap_or([""; 4]);
            let (Ok(pairing), Ok(machine), Ok(session)) = (
                Id::try_from(pairing.to_owned()),
                Id::try_from(machine.to_owned()),
                Id::try_from(session.to_owned()),
            ) else {
                continue;
            };
            if (record == "head" || record.parse::<u64>().is_ok())
                && (pairing != profile.id || list.removed_machine(&machine).is_some())
                && entry.file_type()?.is_file()
            {
                let _lock = self
                    .vault
                    .lock(&format!("seen.{pairing}.{machine}.{session}.lock"))?;
                match fs::remove_file(entry.path()) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(())
    }
}
