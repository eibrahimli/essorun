//! Saved identity, command receipts and what still needs a copy.

use std::collections::BTreeSet;

use essorun_core::{
    Refused,
    address::ServerAddress,
    api::SessionInfo,
    command::{NotSaved, SeenCommands},
    devices::DeviceList,
    envelope::SessionKey,
    id::Id,
    keys::{DeviceKeys, KeyName, Signer},
};
use rusqlite::{OptionalExtension, params};

use super::{DaemonStore, Safety, from_number, key, known_key, sessions, to_id, to_number};
use crate::{Error, Result};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Blocked {
    Different,
    Removed,
}

impl Blocked {
    pub fn reason(self) -> Refused {
        match self {
            Self::Different => Refused::OtherMembers,
            Self::Removed => Refused::Removed,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Different => "different",
            Self::Removed => "removed",
        }
    }
}

pub struct Pairing {
    pub server: ServerAddress,
    pub door_revision: u64,
    pub machine: Id,
    pub keys: DeviceKeys,
    pub list: DeviceList,
    pub blocked: Option<Blocked>,
}

fn read_address(row: &rusqlite::Row<'_>) -> Result<ServerAddress> {
    let text = row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
    ServerAddress::from_saved(text).map_err(|_| Error::Unreadable)
}

#[derive(Clone, Copy, Default)]
pub struct CopyHead {
    pub entry: u64,
    pub state: u64,
    /// What might already be on the server under this pairing.
    pub sent_entry: u64,
    pub sent_state: u64,
    /// See [`DaemonStore::split_copy`].
    pub split: bool,
}

fn copy_head(row: &rusqlite::Row<'_>) -> rusqlite::Result<CopyHead> {
    Ok(CopyHead {
        entry: to_number(row.get(0)?),
        state: to_number(row.get(1)?),
        sent_entry: to_number(row.get(2)?),
        sent_state: to_number(row.get(3)?),
        split: row.get(4)?,
    })
}

#[test]
fn old_numeric_and_new_keyed_server_addresses_survive_the_daemon_store() {
    use essorun_core::{
        address::{DoorKey, ServerAddress, ServerKey},
        devices::{Kind, Known},
        members::ServerView,
        name::Name,
        recovery::RecoveryKey,
    };

    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("daemon.db");
    let mut store = DaemonStore::open(&file).unwrap();
    let keys = DeviceKeys::random();
    let known = Known {
        id: Id::random(),
        device: keys.id(),
        kind: Kind::Computer,
        name: Name::new("Owner").unwrap(),
    };
    let change = DeviceList::start(&known, &keys.signing, &RecoveryKey::random()).unwrap();
    let view = ServerView {
        links: vec![change.link().to_bytes()],
        letter: change.letter_for(keys.id().signer),
        copy: Some(change.copy()),
        ..Default::default()
    };
    let list = DeviceList::started(&change, None, &keys, &view)
        .unwrap()
        .list;
    let old_text = "[fd00::1]:0";
    store
        .db
        .execute(
            "INSERT INTO remote_pairing (one, server, machine, keys, members, blocked)
             VALUES (1, ?, ?, ?, ?, NULL)",
            params![
                old_text,
                known.id.as_str(),
                keys.to_secret_bytes().as_slice(),
                list.to_secret_bytes().as_slice()
            ],
        )
        .unwrap();
    let mut pairing = store.pairing().unwrap().unwrap();
    assert_eq!(
        pairing.server,
        ServerAddress::from(old_text.parse::<std::net::SocketAddr>().unwrap())
    );
    assert!(store.set_pairing_reviewed(Some(&pairing), 0).unwrap());
    let saved: String = store
        .db
        .query_row("SELECT server FROM remote_pairing", [], |row| row.get(0))
        .unwrap();
    assert_eq!(saved, old_text);

    pairing.server = "relay.example:443"
        .parse::<ServerAddress>()
        .unwrap()
        .with_keys(ServerKey::from_bytes([7; 16]), DoorKey::from_bytes([8; 16]));
    assert!(store.set_pairing_reviewed(Some(&pairing), 0).unwrap());
    let after_move = "relay.example:7443"
        .parse::<ServerAddress>()
        .unwrap()
        .with_keys(ServerKey::from_bytes([7; 16]), DoorKey::from_bytes([9; 16]));
    let late = pairing.server.clone().with_keys(
        ServerKey::from_bytes([7; 16]),
        DoorKey::from_bytes([10; 16]),
    );
    assert!(
        store
            .update_pairing_address(&pairing.machine, &pairing.server, 0, &pairing.server, 42)
            .unwrap()
    );
    assert!(
        store
            .move_pairing(&pairing, &after_move, &pairing.list, || {})
            .unwrap()
    );
    assert!(
        !store
            .update_pairing_address(&pairing.machine, &pairing.server, 42, &late, 43)
            .unwrap()
    );
    drop(store);
    let store = DaemonStore::open(&file).unwrap();
    let moved = store.pairing().unwrap().unwrap();
    assert_eq!(moved.server, after_move);
    assert_eq!(moved.door_revision, 0);
}

impl DaemonStore {
    pub fn paired_server(&self) -> Result<Option<ServerAddress>> {
        self.db
            .query_row("SELECT server FROM remote_pairing", [], |row| {
                Ok(read_address(row))
            })
            .optional()?
            .transpose()
    }

    pub fn pairing(&self) -> Result<Option<Pairing>> {
        let row = self.db.query_row(
            "SELECT server, machine, keys, members, blocked, door_revision FROM remote_pairing",
            [],
            |row| {
                let built = || {
                    let keys = DeviceKeys::from_secret_bytes(
                        row.get_ref(2)?.as_blob().map_err(rusqlite::Error::from)?,
                    )
                    .map_err(|_| Error::Unreadable)?;
                    let list = DeviceList::from_own_database(
                        row.get_ref(3)?.as_blob().map_err(rusqlite::Error::from)?,
                    )
                    .map_err(|_| Error::Unreadable)?;
                    let blocked = match row.get_ref(4)? {
                        rusqlite::types::ValueRef::Null => None,
                        rusqlite::types::ValueRef::Text(b"different") => Some(Blocked::Different),
                        rusqlite::types::ValueRef::Text(b"removed") => Some(Blocked::Removed),
                        _ => return Err(Error::Unreadable),
                    };
                    Ok(Pairing {
                        server: read_address(row)?,
                        door_revision: to_number(row.get(5)?),
                        machine: to_id(row.get(1)?)?,
                        keys,
                        list,
                        blocked,
                    })
                };
                Ok(built())
            },
        );
        row.optional()?.transpose()
    }

    pub fn pending_copy_deletions(&self) -> Result<u64> {
        count_copy_deletions(&self.db)
    }

    pub fn set_pairing_reviewed(
        &mut self,
        pairing: Option<&Pairing>,
        deletions: u64,
    ) -> Result<bool> {
        let changed = self.change(Safety::OnDisk, |db| {
            if count_copy_deletions(db)? > deletions {
                return Ok(false);
            }
            db.execute("DELETE FROM remote_pairing", [])?;
            db.execute("DELETE FROM session_keys", [])?;
            db.execute(
                "UPDATE sessions SET copy_split = 0, copy_sent_entry = 0, copy_sent_state = 0
                 WHERE copy_split OR copy_sent_entry OR copy_sent_state",
                [],
            )?;
            if let Some(pairing) = pairing {
                db.execute(
                    "INSERT INTO remote_pairing VALUES (1, ?, ?, ?, ?, NULL, ?)",
                    params![
                        pairing.server.to_secret_text().as_str(),
                        pairing.machine.as_str(),
                        pairing.keys.to_secret_bytes().as_slice(),
                        pairing.list.to_secret_bytes().as_slice(),
                        from_number(pairing.door_revision),
                    ],
                )?;
            }
            Ok(true)
        })?;
        // The WAL might still hold the old secret keys.
        self.text_left |= changed;
        Ok(changed)
    }

    pub fn follow_pairing(
        &mut self,
        machine: &Id,
        list: &DeviceList,
        blocked: Option<Blocked>,
    ) -> Result<bool> {
        self.change(Safety::OnDisk, |db| {
            let count = db.execute(
                "UPDATE remote_pairing SET members = ?, blocked = ?
                 WHERE machine = ? AND blocked IS NULL",
                params![
                    list.to_secret_bytes().as_slice(),
                    blocked.map(Blocked::word),
                    machine.as_str()
                ],
            )?;
            Ok(count == 1)
        })
    }

    pub fn update_pairing_address(
        &mut self,
        machine: &Id,
        before: &ServerAddress,
        before_revision: u64,
        after: &ServerAddress,
        revision: u64,
    ) -> Result<bool> {
        let changed = self.change(Safety::OnDisk, |db| {
            let count = db.execute(
                "UPDATE remote_pairing SET server = ?1, door_revision = ?2
                 WHERE machine = ?3 AND blocked IS NULL AND server = ?4 AND door_revision = ?5",
                params![
                    after.to_secret_text().as_str(),
                    from_number(revision),
                    machine.as_str(),
                    before.to_secret_text().as_str(),
                    from_number(before_revision),
                ],
            )?;
            Ok(count == 1)
        })?;
        self.text_left |= changed;
        Ok(changed)
    }

    pub fn move_pairing(
        &mut self,
        expected: &Pairing,
        server: &ServerAddress,
        list: &DeviceList,
        before_commit: impl FnOnce(),
    ) -> Result<bool> {
        let changed = self.change(Safety::OnDisk, |db| {
            // Update in place. Replacing the pairing would drop waiting deletes
            // and the records of what this machine already sent.
            let count = db.execute(
                "UPDATE remote_pairing SET server = ?, members = ?, blocked = NULL, door_revision = 0
                 WHERE machine = ? AND server = ? AND members = ? AND blocked IS ?",
                params![
                    server.to_secret_text().as_str(),
                    list.to_secret_bytes().as_slice(),
                    expected.machine.as_str(),
                    expected.server.to_secret_text().as_str(),
                    expected.list.to_secret_bytes().as_slice(),
                    expected.blocked.map(Blocked::word),
                ],
            )?;
            if count == 1 {
                before_commit();
            }
            Ok(count == 1)
        })?;
        self.text_left |= changed;
        Ok(changed)
    }

    pub fn pairing_current(&self, machine: &Id) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM remote_pairing WHERE machine = ? AND blocked IS NULL)",
            [machine.as_str()],
            |row| row.get(0),
        )?)
    }

    pub fn command_done(&mut self, id: &Id) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            db.execute(
                "UPDATE seen_commands SET unfinished = 0 WHERE id = ?",
                [id.as_str()],
            )?;
            Ok(())
        })
    }

    /// How many commands an earlier daemon began and never finished. Call this
    /// before the first command. They count until [`Self::lost_commands_shown`].
    pub fn lost_commands(&mut self) -> Result<u64> {
        self.change(Safety::OnDisk, |db| {
            db.execute(
                "UPDATE seen_commands SET unfinished = 2 WHERE unfinished",
                [],
            )?;
            let sql = "SELECT count(*) FROM seen_commands WHERE unfinished";
            Ok(to_number(db.query_row(sql, [], |row| row.get(0))?))
        })
    }

    /// The user knows it now. What runs at the moment still counts.
    pub fn lost_commands_shown(&mut self) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            let sql = "UPDATE seen_commands SET unfinished = 0 WHERE unfinished AND unfinished = 2";
            db.execute(sql, [])?;
            Ok(())
        })
    }

    /// All sessions. The one that changed last comes first.
    pub fn copy_heads(&self) -> Result<Vec<(Id, CopyHead)>> {
        let mut read = self.db.prepare_cached(
            "SELECT newest, copy_number, copy_sent_entry, copy_sent_state, copy_split, id
             FROM sessions WHERE NOT deleting
             ORDER BY changed DESC, key DESC",
        )?;
        let rows = read.query_map([], |row| Ok((row.get(5)?, copy_head(row)?)))?;
        rows.map(|row| {
            let (id, head) = row?;
            Ok((to_id(id)?, head))
        })
        .collect()
    }

    pub fn copy_head(&self, session: &Id) -> Result<Option<CopyHead>> {
        let mut read = self.db.prepare_cached(
            "SELECT newest, copy_number, copy_sent_entry, copy_sent_state, copy_split
             FROM sessions WHERE id = ? AND NOT deleting",
        )?;
        Ok(read.query_row([session.as_str()], copy_head).optional()?)
    }

    /// Make the upper bound durable before the corresponding frame can leave.
    /// A retry of an already noted part needs no disk write.
    pub fn note_copy(&mut self, machine: &Id, session: &Id, entry: u64, state: u64) -> Result<()> {
        let head = self.copy_head(session)?.ok_or(Error::WrongStep)?;
        if head.split || !self.pairing_current(machine)? || entry > head.entry || state > head.state
        {
            return Err(Error::WrongStep);
        }
        if entry <= head.sent_entry && state <= head.sent_state {
            return Ok(());
        }
        // Copy metadata has no machine news to collect.
        crate::file::change(&mut self.db, Safety::OnDisk, |db| {
            db.prepare_cached(
                "UPDATE sessions SET copy_sent_entry = max(copy_sent_entry, ?2),
                     copy_sent_state = max(copy_sent_state, ?3) WHERE id = ?1",
            )?
            .execute(params![
                session.as_str(),
                from_number(entry),
                from_number(state)
            ])?;
            Ok(())
        })
    }

    /// The server has more of this session than this machine. New entries here
    /// get numbers that the server knows with another text, so nothing of the
    /// session may be sent any more with this pairing.
    pub fn split_copy(&mut self, machine: &Id, session: &Id) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            db.execute(
                "UPDATE sessions SET copy_split = 1 WHERE id = ?1 AND EXISTS
                 (SELECT 1 FROM remote_pairing WHERE machine = ?2 AND blocked IS NULL)",
                params![session.as_str(), machine.as_str()],
            )?;
            Ok(())
        })
    }

    pub fn copy_state(&mut self, session: &Id) -> Result<Option<(SessionInfo, u64)>> {
        let Some(key) = key(&self.db, session)? else {
            return Ok(None);
        };
        self.make_durable(session)?;
        let number = self.db.query_row(
            "SELECT copy_number FROM sessions WHERE key = ?",
            [key],
            |row| row.get(0),
        )?;
        Ok(Some((sessions::info(&self.db, key)?, to_number(number))))
    }

    pub fn session_key(&self, session: &Id, main: KeyName) -> Result<Option<SessionKey>> {
        let Some(key) = key(&self.db, session)? else {
            return Ok(None);
        };
        let row = self.db.query_row(
            "SELECT secret FROM session_keys WHERE session = ? AND main = ?",
            params![key, main.to_bytes()],
            |row| {
                Ok(SessionKey::from_secret_bytes(
                    row.get_ref(0)?.as_blob().map_err(rusqlite::Error::from)?,
                )
                .map_err(|_| Error::Unreadable))
            },
        );
        row.optional()?.transpose()
    }

    pub fn save_session_key(&mut self, secret: &SessionKey) -> Result<()> {
        let envelope = secret.envelope();
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, &envelope.session)?;
            db.execute(
                "INSERT INTO session_keys VALUES (?, ?, ?)",
                params![
                    key,
                    envelope.main.to_bytes(),
                    secret.to_secret_bytes().as_slice()
                ],
            )?;
            Ok(())
        })
    }

    pub fn copy_deletions(&self, machine: &Id) -> Result<BTreeSet<Id>> {
        let mut read = self.db.prepare_cached(
            "SELECT session FROM remote_deletions WHERE machine = ? ORDER BY session",
        )?;
        let rows = read.query_map([machine.as_str()], |row| row.get(0))?;
        rows.map(|row| to_id(row?)).collect()
    }

    pub fn was_deleted(&self, session: &Id) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM deleted_sessions WHERE id = ?)",
            [session.as_str()],
            |row| row.get(0),
        )?)
    }

    pub fn copy_deleted(&mut self, machine: &Id, session: &Id) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            db.execute(
                "DELETE FROM remote_deletions WHERE machine = ? AND session = ?",
                params![machine.as_str(), session.as_str()],
            )?;
            Ok(())
        })
    }
}

fn count_copy_deletions(db: &rusqlite::Connection) -> Result<u64> {
    let count: i64 = db.query_row("SELECT count(*) FROM remote_deletions", [], |row| {
        row.get(0)
    })?;
    Ok(count as u64)
}

impl SeenCommands for DaemonStore {
    fn remember(&mut self, command: &Id, from: Signer) -> std::result::Result<bool, NotSaved> {
        if self.unsaved_commands.contains(command) {
            return Ok(false);
        }
        let result = self.change(Safety::OnDisk, |db| {
            let count = db.execute(
                "INSERT INTO seen_commands(id, signer) VALUES (?, ?) ON CONFLICT(id) DO NOTHING",
                params![command.as_str(), from.to_bytes()],
            )?;
            Ok(count == 1)
        });
        result.map_err(|_| {
            self.unsaved_commands.insert(command.clone());
            NotSaved
        })
    }
}
