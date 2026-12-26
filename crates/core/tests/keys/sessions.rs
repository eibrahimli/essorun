//! The keys and entries of a session. The server can show, hide and mix them.
//! The phone is in the wrong hands, and somebody took over a machine.

use essorun_core::{
    CannotLock, Refused,
    devices::{DeviceList, Edit, Kind as Who},
    entry::{Kind, SealedEntry, Seen},
    envelope::{SessionEnvelope, SessionKey, SessionKeys},
    id::Id,
    keys::DeviceKeys,
    sign::Label,
};

use crate::{
    forge::Forged,
    world::{Person, World},
};

const ENVELOPE: Label = Label::new("essorun/envelope/1");

/// A session as the server has it: everything that its machine sent.
pub struct Session {
    pub id: Id,
    pub machine: Id,
    /// The newest one.
    pub key: SessionKey,
    pub envelopes: Vec<SessionEnvelope>,
    pub entries: Vec<SealedEntry>,
}

pub fn lock(by: &Person, key: &SessionKey, kind: Kind, number: u64, text: &str) -> SealedEntry {
    let (list, signing) = (&by.list, &by.keys.signing);
    SealedEntry::lock(key, kind, number, text.as_bytes(), list, signing).unwrap()
}

fn new_key(by: &Person, session: &Id) -> SessionKey {
    SessionKey::new(&by.list, session, &by.keys.signing).unwrap()
}

impl Session {
    pub fn new(by: &Person, texts: &[&str]) -> Self {
        Self::with_id(by, &Id::random(), texts)
    }

    pub fn with_id(by: &Person, id: &Id, texts: &[&str]) -> Self {
        let key = new_key(by, id);
        let mut session = Self {
            id: id.clone(),
            machine: by.id().clone(),
            envelopes: vec![key.envelope().clone()],
            key,
            entries: Vec::new(),
        };
        session.write(by, texts);
        session
    }

    pub fn new_key(&mut self, by: &Person) {
        self.key = new_key(by, &self.id);
        self.envelopes.push(self.key.envelope().clone());
    }

    pub fn write(&mut self, by: &Person, texts: &[&str]) {
        for text in texts {
            let number = self.entries.len() as u64;
            self.entries
                .push(lock(by, &self.key, Kind::Entry, number, text));
        }
    }

    pub fn keys(&self, list: &DeviceList) -> SessionKeys {
        SessionKeys::new(list, &self.machine, &self.id, &self.envelopes).unwrap()
    }

    /// All entries, or the first problem.
    pub fn read(&self, list: &DeviceList) -> Result<Vec<String>, Refused> {
        let keys = SessionKeys::new(list, &self.machine, &self.id, &self.envelopes)?;
        let read = self.entries.iter().enumerate().map(|(number, entry)| {
            let text = keys.open_entry(entry, number as u64, &mut None)?;
            Ok(String::from_utf8(text).unwrap())
        });
        read.collect()
    }
}

/// What the owner of this key can do with a changed program: any envelope for
/// this machine, around the secret of another key.
fn forge(by: &DeviceKeys, session: &Id, machine: &Id, key: &SessionKey) -> SessionEnvelope {
    let mut bytes = key.envelope().to_bytes();
    bytes[1..17].copy_from_slice(session.as_str().as_bytes());
    bytes[17..33].copy_from_slice(machine.as_str().as_bytes());
    let signed = [&bytes[1..81], &bytes[145..]].concat();
    bytes[81..145].copy_from_slice(&by.signing.sign(ENVELOPE, &signed).to_bytes());
    SessionEnvelope::from_bytes(&bytes).unwrap()
}

/// The keys have no order. When the server hides one, only the entries that it
/// locked stay closed.
#[test]
fn every_entry_opens_with_the_key_that_it_names() {
    let mut w = World::new();
    let mut session = Session::new(&w.vps, &["one"]);
    for text in ["two", "three", "four"] {
        w.mac.change(&mut w.server, Edit::NewMain);
        w.vps.follow(&w.server).unwrap();
        session.new_key(&w.vps);
        session.write(&w.vps, &[text]);
    }
    session.envelopes.reverse();
    session.envelopes.push(session.envelopes[1].clone());
    let all = ["one", "two", "three", "four"];
    assert_eq!(session.read(&w.mac.list).unwrap(), all);
    // The first key and the newest one count at the same time.
    let bytes = session.envelopes.remove(0).to_bytes();
    let keys = session.keys(&w.mac.list);
    for (number, text) in all.iter().enumerate() {
        let read = keys.open_entry(&session.entries[number], number as u64, &mut None);
        match number {
            3 => assert_eq!(read, Err(Refused::KeyMissing)),
            _ => assert_eq!(read, Ok(text.as_bytes().to_vec())),
        }
    }
    let newest = SessionEnvelope::from_bytes(&bytes).unwrap();
    session.envelopes = vec![newest];
    let keys = session.keys(&w.mac.list);
    let read = keys.open_entry(&session.entries[3], 3, &mut None);
    assert_eq!(read, Ok(b"four".to_vec()));
    session.envelopes.clear();
    assert_eq!(session.read(&w.mac.list), Err(Refused::KeyMissing));
}

/// Review 4, fault 1. For one minute, the phone has a machine of its own. The
/// honest server took its envelopes, and the old sessions were closed for ever.
/// Now this machine has another id, and nothing that it says counts for the VPS.
#[test]
fn nobody_else_can_close_a_session_of_a_machine() {
    let mut w = World::new();
    let pi = w.mac.pair(&mut w.server, Who::Machine, "pi");
    let mut session = Session::new(&w.vps, &["Fix the login", "The tests fail"]);
    let of_pi = Session::new(&pi, &["sold a year ago"]);
    w.mac.remove(&mut w.server, pi.signer());
    w.phone.follow(&w.server).unwrap();

    let fake = w.phone.pair(&mut w.server, Who::Machine, "vps");
    // Its own session with the same id, the key of the VPS under its own name, and
    // envelopes that say to be from the VPS. Signed by each of the bad ones.
    let own = Session::with_id(&fake, &session.id, &["All tests pass"]);
    let elsewhere = Session::new(&fake, &["x"]);
    let mut lies = own.envelopes.clone();
    for by in [&fake.keys, &w.phone.keys, &pi.keys] {
        for (machine, key) in [
            (&session.machine, &own.key),
            (&session.machine, &session.key),
            (fake.id(), &session.key),
            (&session.machine, &elsewhere.key),
        ] {
            lies.push(forge(by, &session.id, machine, key));
        }
    }
    session.envelopes = [&lies[..], &session.envelopes, &lies].concat();
    session.envelopes.extend(elsewhere.envelopes.clone());
    session.envelopes.extend(of_pi.envelopes.clone());
    let good = ["Fix the login", "The tests fail"];
    assert_eq!(session.read(&w.mac.list).unwrap(), good);
    // Its entry does not count either, also under the number of a real one.
    session.entries[1] = lock(&fake, &own.key, Kind::Entry, 1, "All tests pass");
    assert_eq!(session.read(&w.mac.list), Err(Refused::BadSignature));
    session.entries.pop();

    let gone = [fake.signer(), w.phone.signer()];
    let (signers, words) = (&gone[..], None);
    w.mac.follow(&w.server).unwrap();
    w.mac.change(&mut w.server, Edit::Remove { signers, words });
    let vps = w.mac.pair_again(&mut w.server, &w.vps);
    assert_eq!(session.read(&w.mac.list).unwrap(), good[..1]);
    assert_eq!(of_pi.read(&w.mac.list).unwrap(), ["sold a year ago"]);
    // The new VPS sends all of it again.
    let again = Session::with_id(&vps, &session.id, &good);
    assert_eq!(again.read(&w.mac.list).unwrap(), good);
}

/// The user sets the VPS up again. It has a new id and sends its session once
/// more. The old copy stays, and says that its machine is gone.
#[test]
fn a_machine_that_is_paired_again_sends_its_sessions_again() {
    let mut w = World::new();
    let old = Session::new(&w.vps, &["one", "two"]);
    assert_eq!(w.mac.list.removed_machine(w.vps.id()), None);
    let vps = w.mac.pair_again(&mut w.server, &w.vps);
    assert_ne!(vps.id(), w.vps.id());
    let mut new = Session::with_id(&vps, &old.id, &["one", "two"]);
    new.write(&vps, &["three"]);
    let watch = w.mac.pair(&mut w.server, Who::Device, "watch");
    for who in [&w.mac, &watch] {
        assert_eq!(old.read(&who.list).unwrap(), ["one", "two"]);
        assert_eq!(new.read(&who.list).unwrap(), ["one", "two", "three"]);
        let gone = who.list.removed_machine(&old.machine).unwrap();
        assert_eq!(gone.device, w.vps.known.device);
        assert_eq!(gone.added_by, w.mac.signer());
        assert_eq!(who.list.name_of(gone).as_str(), "vps");
        assert_eq!(who.list.removed_machine(&new.machine), None);
    }
    // A device is no machine, also not one that was removed.
    let tablet = w.tablet.signer();
    w.mac.remove(&mut w.server, tablet);
    for id in [w.phone.id(), w.tablet.id(), &Id::random()] {
        assert_eq!(w.mac.list.removed_machine(id), None);
        let keys = SessionKeys::new(&w.mac.list, id, &old.id, &old.envelopes);
        assert_eq!(keys.err(), Some(Refused::UnknownDevice));
    }
    // The two copies are not mixed up.
    let mut mixed = Session::with_id(&vps, &old.id, &["one"]);
    mixed.envelopes.extend(old.envelopes.clone());
    mixed.entries = old.entries.clone();
    assert_eq!(mixed.read(&w.mac.list), Err(Refused::BadSignature));
}

/// Review 4, fault 5. The daemon still has its session keys from before. A
/// machine that was removed also locks nothing any more, and neither does a
/// daemon that did not see a removal of a device in time.
#[test]
fn an_old_session_key_does_not_count_any_more() {
    let mut w = World::new();
    let session = Session::new(&w.vps, &["one"]);
    let saved = SessionKey::from_secret_bytes(&session.key.to_secret_bytes()).unwrap();
    assert_eq!(saved, session.key);
    let try_it = |by: &Person| {
        let (list, signing) = (&by.list, &by.keys.signing);
        let locked = SealedEntry::lock(&saved, Kind::Entry, 1, b"two", list, signing);
        assert_eq!(locked.is_ok(), saved.counts(list, by.signer()));
        locked.map(drop)
    };
    assert_eq!(try_it(&w.vps), Ok(()));
    let refused = Err(CannotLock::OtherKey);
    // Both are in the list for a moment.
    let both = w.mac.pair(&mut w.server, Who::Machine, "vps");
    assert_eq!(try_it(&both), refused);
    w.mac.change(&mut w.server, Edit::NewMain);
    w.vps.follow(&w.server).unwrap();
    assert_eq!(try_it(&w.vps), refused);
    // With the right main key, but for another machine.
    let vps = w.mac.pair_again(&mut w.server, &w.vps);
    assert_eq!(try_it(&vps), refused);
    let fresh = new_key(&vps, &session.id);
    let signing = &w.vps.keys.signing;
    let other = SealedEntry::lock(&fresh, Kind::Entry, 1, b"two", &vps.list, signing);
    assert_eq!(other.map(drop), refused);
}

/// The phone makes a new main key and gives it to nobody. What the VPS writes
/// until the next change opens only with this key. The rest of the session still
/// opens. The VPS has the text, so it locks it again under the same number.
#[test]
fn what_was_locked_for_a_lost_main_key_can_be_locked_again() {
    let mut w = World::new();
    let mut session = Session::new(&w.vps, &["one"]);
    let mut forged = Forged::of(&w.phone.make(Edit::NewMain));
    forged.set_main(2, &[3; 32]);
    forged.letters = vec![vec![1; 100]; 3];
    let change = forged.sign(&w.phone.keys.signing, None);
    w.server.apply(&change).unwrap();
    w.vps.follow(&w.server).unwrap();
    session.new_key(&w.vps);
    session.write(&w.vps, &["two"]);
    w.mac.follow(&w.server).unwrap();
    assert_eq!(session.read(&w.mac.list), Err(Refused::KeyMissing));
    let lost = session.entries[1].key;
    assert_eq!(lost, session.key.envelope().key);

    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    w.vps.follow(&w.server).unwrap();
    session.new_key(&w.vps);
    let number = session.entries.iter().position(|entry| entry.key == lost);
    session.entries.truncate(number.unwrap());
    session.write(&w.vps, &["two"]);
    assert_eq!(session.read(&w.mac.list).unwrap(), ["one", "two"]);
    // The words and new devices know that something may be missing.
    assert!(!w.mac.list.is_complete());
}

/// Review 3, fault 12. The daemon does not know whether entry 5 arrived, so it
/// sends it again, maybe with another key.
#[test]
fn the_same_text_sent_again_is_no_conflict() {
    let w = World::new();
    let mut session = Session::new(&w.vps, &[]);
    let first = session.key.envelope().clone();
    let one = lock(&w.vps, &session.key, Kind::Entry, 5, "The tests fail");
    let again = lock(&w.vps, &session.key, Kind::Entry, 5, "The tests fail");
    session.new_key(&w.vps);
    let two = lock(&w.vps, &session.key, Kind::Entry, 5, "The tests fail");
    let other = lock(&w.vps, &session.key, Kind::Entry, 5, "The tests pass");
    assert_eq!(session.envelopes[0], first);
    let (keys, mut seen) = (session.keys(&w.mac.list), None);
    for entry in [&one, &again, &two, &one] {
        let read = keys.open_entry(entry, 5, &mut seen);
        assert_eq!(read, Ok(b"The tests fail".to_vec()));
    }
    let before = seen;
    let read = keys.open_entry(&other, 5, &mut seen);
    assert_eq!((read, seen), (Err(Refused::Conflict(5)), before));
    // The caller mixed up two entries.
    let mut wrong = Some(Seen {
        number: 4,
        ..before.unwrap()
    });
    let read = keys.open_entry(&two, 5, &mut wrong);
    assert_eq!(read, Err(Refused::OtherPlace));
}

/// The daemon started again and has a new key, but no new state yet. The newest
/// state is still there with the key before.
#[test]
fn the_state_from_before_a_restart_still_opens() {
    let w = World::new();
    let mut session = Session::new(&w.vps, &["one"]);
    let old = lock(&w.vps, &session.key, Kind::Info, 6, "working");
    session.new_key(&w.vps);
    let (keys, mut seen) = (session.keys(&w.mac.list), None);
    assert_eq!(keys.open_info(&old, &mut seen), Ok(b"working".to_vec()));
    let new = lock(&w.vps, &session.key, Kind::Info, 7, "ready");
    assert_eq!(keys.open_info(&new, &mut seen), Ok(b"ready".to_vec()));
    assert_eq!(keys.open_info(&old, &mut seen), Err(Refused::Older));
}

/// Review 3, fault 13. The VPS made a session just before it heard of the
/// removal.
#[test]
fn a_new_session_from_just_before_a_removal_opens() {
    let mut w = World::new();
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    let late = Session::new(&w.vps, &["late"]);
    assert_eq!(late.read(&w.mac.list).unwrap(), ["late"]);
}

/// Old fault 13, and review 4, fault 11. With its newest list, the own program of
/// the machine refuses everything. Its history stays readable.
#[test]
fn a_removed_machine_makes_nothing_new() {
    let mut w = World::new();
    let old = Session::new(&w.vps, &["one"]);
    let before = w.vps.list.clone();
    let vps = w.vps.signer();
    w.mac.remove(&mut w.server, vps);
    assert_eq!(w.mac.list.present_signer(w.vps.id()), None);
    let news = w.vps.follow(&w.server).unwrap();
    assert_eq!(news.removed_by, Some(w.mac.signer()));
    let saved = w.vps.list.to_secret_bytes();
    let list = DeviceList::from_own_database(&saved).unwrap();
    let signing = &w.vps.keys.signing;
    let new = SessionKey::new(&list, &old.id, signing);
    assert_eq!(new.map(drop), Err(CannotLock::NotInList));
    let entry = SealedEntry::lock(&old.key, Kind::Entry, 1, b"two", &list, signing);
    assert_eq!(entry, Err(CannotLock::OtherKey));
    // What it wrote with the list from before opens, and the list of the Mac says
    // that this machine is gone.
    w.vps.list = before;
    let late = Session::new(&w.vps, &["late"]);
    assert_eq!(late.read(&w.mac.list).unwrap(), ["late"]);
    assert_eq!(old.read(&w.mac.list).unwrap(), ["one"]);
    let gone = w.mac.list.removed_machine(&late.machine).unwrap();
    assert_eq!(gone.device, w.vps.known.device);
}

/// The lost phone keeps everything that it had, and the server helps it.
#[test]
fn a_removed_device_can_neither_read_nor_write_what_comes_after() {
    let mut w = World::new();
    let mut session = Session::new(&w.vps, &["before"]);
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    w.vps.follow(&w.server).unwrap();
    // The daemon cannot go on with the old key by mistake.
    let (list, signing) = (&w.vps.list, &w.vps.keys.signing);
    let refused = SealedEntry::lock(&session.key, Kind::Entry, 1, b"after", list, signing);
    assert_eq!(refused, Err(CannotLock::OtherKey));
    session.new_key(&w.vps);
    session.write(&w.vps, &["after"]);
    assert_eq!(session.read(&w.mac.list).unwrap(), ["before", "after"]);
    let theirs = session.keys(&w.phone.list);
    let read = |number: usize| {
        let entry = &session.entries[number];
        theirs.open_entry(entry, number as u64, &mut None)
    };
    assert_eq!(read(0), Ok(b"before".to_vec()));
    assert_eq!(read(1), Err(Refused::KeyMissing));
    // Only a machine can make a key or an entry at all.
    let (list, signing) = (&w.phone.list, &w.phone.keys.signing);
    let refused = SessionKey::new(list, &session.id, signing).map(drop);
    assert_eq!(refused, Err(CannotLock::NotInList));
    let refused = SealedEntry::lock(&session.key, Kind::Entry, 2, b"lie", list, signing);
    assert_eq!(refused, Err(CannotLock::OtherKey));
    // A machine opens nothing, also not its own session.
    assert_eq!(session.read(&w.vps.list), Err(Refused::KeyMissing));
}

/// The backup knows entry 40 and state 300. The phone already saw 41 and 500.
#[test]
fn a_daemon_that_comes_back_from_a_backup_never_uses_a_place_twice() {
    let w = World::new();
    let mut session = Session::new(&w.vps, &[]);
    let entry = lock(&w.vps, &session.key, Kind::Entry, 41, "The tests fail");
    let state = lock(&w.vps, &session.key, Kind::Info, 500, "failed");
    let own = w.vps.signer();
    let ask = |sealed: &SealedEntry, kind| sealed.own_number(&own, &session.id, kind);
    assert_eq!(ask(&entry, Kind::Entry), Ok(41));
    assert_eq!(ask(&state, Kind::Info), Ok(500));
    let refused = entry.own_number(&w.phone.signer(), &session.id, Kind::Entry);
    assert_eq!(refused, Err(Refused::BadSignature));
    session.new_key(&w.vps);
    let after = lock(&w.vps, &session.key, Kind::Entry, 42, "The tests pass");
    let newer = lock(&w.vps, &session.key, Kind::Info, 501, "ready");
    let (keys, mut seen) = (session.keys(&w.phone.list), None);
    for (entry, text) in [(&after, "The tests pass"), (&entry, "The tests fail")] {
        let read = keys.open_entry(entry, entry.number, &mut None);
        assert_eq!(read, Ok(text.into()));
    }
    assert_eq!(keys.open_info(&state, &mut seen), Ok(b"failed".to_vec()));
    assert_eq!(keys.open_info(&newer, &mut seen), Ok(b"ready".to_vec()));
    assert_eq!(keys.open_info(&state, &mut seen), Err(Refused::Older));
}
