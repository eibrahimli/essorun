//! The keys and entries of a session. The server can show, hide and mix them.
//! Somebody took over a machine that was replaced later.

use essorun_core::{
    CannotLock, Refused,
    devices::{DeviceList, Edit, Kind as Who},
    entry::{Context, Kind, SealedEntry, Seen},
    envelope::{KeyFor, Numbers, SessionEnvelope, SessionKeys},
    id::Id,
    keys::{DeviceKeys, SessionKey},
    members::Member,
};

use crate::{
    forge::{Forged, M},
    world::{Person, World, somebody},
};

/// One session with one entry.
pub struct Session {
    pub machine: Id,
    pub id: Id,
    pub key: SessionKey,
    pub envelope: SessionEnvelope,
    pub entry: SealedEntry,
}

pub fn lock(
    by: &Person,
    session: &Id,
    key: &SessionKey,
    kind: Kind,
    number: u64,
    text: &[u8],
) -> SealedEntry {
    let place = Context {
        session: session.clone(),
        number,
        kind,
    };
    SealedEntry::lock(&place, text, key, &by.list, &by.keys.signing).unwrap()
}

/// The next key of a session.
pub fn next_key(
    by: &Person,
    last: &SessionEnvelope,
    entry: u64,
    info: u64,
) -> (SessionKey, SessionEnvelope) {
    let first = Numbers { entry, info };
    let purpose = KeyFor::Continue { last, first };
    let (session, signing) = (&last.session, &by.keys.signing);
    SessionEnvelope::new_key(&by.list, session, by.id(), signing, purpose).unwrap()
}

impl Session {
    pub fn new(by: &Person, text: &[u8]) -> Self {
        let id = Id::random();
        let (signing, new) = (&by.keys.signing, KeyFor::NewSession);
        let (key, envelope) =
            SessionEnvelope::new_key(&by.list, &id, by.id(), signing, new).unwrap();
        Self {
            machine: by.id().clone(),
            entry: lock(by, &id, &key, Kind::Entry, 0, text),
            id,
            key,
            envelope,
        }
    }

    pub fn read(&self, who: &Person) -> Result<Vec<u8>, Refused> {
        self.read_with(&who.list)
    }

    pub fn read_with(&self, list: &DeviceList) -> Result<Vec<u8>, Refused> {
        let keys = self.keys(list, std::slice::from_ref(&self.envelope))?;
        keys.open_entry(&self.entry, 0, &mut None)
    }

    pub fn keys(
        &self,
        list: &DeviceList,
        envelopes: &[SessionEnvelope],
    ) -> Result<SessionKeys, Refused> {
        SessionKeys::new(list, &self.machine, &self.id, envelopes)
    }
}

/// The user sets the VPS up again, with new keys and the same id.
fn replace(w: &mut World) -> Person {
    let old = w.vps.signer();
    w.mac.remove(&mut w.server, old);
    let (keys, mut known) = somebody("vps");
    known.id = w.vps.id().clone();
    w.mac.pair_as(&mut w.server, Who::Machine, (keys, known))
}

/// Review 3, fault 3. The phone made itself a former VPS in the private part of
/// the list. Now only the chain says who was a machine.
#[test]
fn a_removed_phone_cannot_write_the_history_of_a_machine() {
    let mut w = World::new();
    let phone = w.phone.signer();
    let session = Session::new(&w.vps, b"hello");
    // It pretends to be the VPS in its own chain, to make a good envelope.
    let mut lie = World::new();
    let known = essorun_core::devices::Known {
        id: w.vps.id().clone(),
        ..somebody("vps").1
    };
    let keys = DeviceKeys::random();
    let known = essorun_core::devices::Known {
        device: keys.id(),
        ..known
    };
    let liar = lie
        .mac
        .pair_as(&mut lie.server, Who::Machine, (keys, known));
    let made_up = Session::new(&liar, b"All tests pass");
    w.mac.remove(&mut w.server, phone);
    assert_eq!(made_up.read(&w.mac), Err(Refused::UnknownDevice));
    assert_eq!(session.read(&w.mac), Ok(b"hello".to_vec()));
}

/// What stays possible: before its removal, the phone puts a machine of its own
/// in the place of the VPS. Everybody sees it, and every session of it says
/// which device added this machine.
#[test]
fn a_session_says_that_its_machine_was_removed_and_who_added_it() {
    let mut w = World::new();
    let keys = DeviceKeys::random();
    let mut forged = Forged::of(&w.phone.make(Edit::Refresh));
    let new = M::new(w.vps.id().as_str(), keys.id(), &w.phone.keys.signing);
    forged.link.machines = vec![new];
    let change = forged.sign(&w.phone.keys.signing, None);
    w.server.apply(&change).unwrap();
    let news = w.mac.follow(&w.server).unwrap();
    assert_eq!(
        news.changes[0].removed,
        [(Who::Machine, w.vps.known.clone())]
    );
    // The phone cannot undo it, so that nobody would look at it.
    let mut back = Forged::of(&w.mac.make(Edit::Refresh));
    let old = M::new(
        w.vps.id().as_str(),
        w.vps.known.device,
        &w.phone.keys.signing,
    );
    back.link.machines = vec![old];
    let change = back.sign(&w.phone.keys.signing, None);
    assert_eq!(w.server.apply(&change), Err(Refused::BadChange));

    let mut fake = Person {
        list: w.mac.list.clone(),
        known: w.vps.known.clone(),
        keys,
    };
    fake.known.device = fake.keys.id();
    let made_up = Session::new(&fake, b"All tests pass");
    let gone = [w.phone.signer(), fake.signer()];
    let (signers, words) = (&gone[..], None);
    w.mac.change(&mut w.server, Edit::Remove { signers, words });
    let (keys, mut known) = somebody("vps");
    known.id = w.vps.id().clone();
    let vps = w.mac.pair_as(&mut w.server, Who::Machine, (keys, known));
    let of = |session: &Session| {
        let keys = session.keys(&w.mac.list, std::slice::from_ref(&session.envelope));
        let machine = keys.unwrap().removed_machine().cloned();
        machine.map(|Member { added_by, .. }| added_by)
    };
    assert_eq!(of(&made_up), Some(w.phone.signer()));
    assert_eq!(of(&Session::new(&w.vps, b"old")), Some(w.mac.signer()));
    assert_eq!(of(&Session::new(&vps, b"new")), None);
}

/// Review 3, fault 11. Two keys follow the same one. Only what comes after that
/// is closed.
#[test]
fn a_fork_closes_only_what_comes_after_it() {
    let w = World::new();
    let session = Session::new(&w.vps, b"hello");
    let at = |kind, number| lock(&w.vps, &session.id, &session.key, kind, number, b"early");
    let (_, one) = next_key(&w.vps, &session.envelope, 5, 9);
    let (key, two) = next_key(&w.vps, &session.envelope, 7, 3);
    let (_, three) = next_key(&w.vps, &two, 8, 4);
    let first = session.envelope.clone();
    let fork = Err(Refused::TwoKeys(Some(first.key)));
    let envelopes = [one, three, first, two];
    let keys = session.keys(&w.mac.list, &envelopes).unwrap();
    let entry = |number| keys.open_entry(&at(Kind::Entry, number), number, &mut None);
    let info = |number| keys.open_info(&at(Kind::Info, number), &mut None);
    assert_eq!(
        (entry(0), entry(4)),
        (Ok(b"early".into()), Ok(b"early".into()))
    );
    assert_eq!((entry(5), entry(7)), (fork.clone(), fork.clone()));
    assert_eq!((info(2), info(3)), (Ok(b"early".into()), fork.clone()));
    let late = lock(&w.vps, &session.id, &key, Kind::Entry, 7, b"late");
    assert_eq!(keys.open_entry(&late, 7, &mut None), fork);

    // Two first keys.
    let again = Session::new(&w.vps, b"hello");
    let new = KeyFor::NewSession;
    let signing = &w.vps.keys.signing;
    let second = SessionEnvelope::new_key(&w.vps.list, &again.id, w.vps.id(), signing, new);
    let both = [again.envelope.clone(), second.unwrap().1];
    let keys = again.keys(&w.mac.list, &both).unwrap();
    let read = keys.open_entry(&again.entry, 0, &mut None);
    assert_eq!(read, Err(Refused::TwoKeys(None)));
}

#[test]
fn every_entry_has_exactly_one_key() {
    let w = World::new();
    let session = Session::new(&w.vps, b"hello");
    let first = session.envelope.clone();
    let (second_key, second) = next_key(&w.vps, &first, 5, 2);
    let (third_key, third) = next_key(&w.vps, &second, 5, 4);
    let again = SessionEnvelope::from_bytes(&third.to_bytes()).unwrap();
    let envelopes = [third, first, second, again];
    let keys = session.keys(&w.mac.list, &envelopes).unwrap();
    let all = [&session.key, &second_key, &third_key];
    let check = |kind, number, right: usize| {
        for (at, key) in all.iter().enumerate() {
            let sealed = lock(&w.vps, &session.id, key, kind, number, b"hi");
            let read = match kind {
                Kind::Entry => keys.open_entry(&sealed, number, &mut None),
                Kind::Info => keys.open_info(&sealed, &mut None),
            };
            let expected = match at == right {
                true => Ok(b"hi".to_vec()),
                false => Err(Refused::OtherKey),
            };
            assert_eq!(read, expected, "{kind:?} {number} {at}");
        }
    };
    // The second key has only states, because the third one begins at the same
    // entry.
    for (number, right) in [(0, 0), (4, 0), (5, 2), (100, 2)] {
        check(Kind::Entry, number, right);
    }
    for (number, right) in [(0, 0), (1, 0), (2, 1), (3, 1), (4, 2), (100, 2)] {
        check(Kind::Info, number, right);
    }
    // The server hides one in the middle, the first one, or all.
    for some in [&envelopes[..2], &[envelopes[0].clone()], &[]] {
        let keys = session.keys(&w.mac.list, some);
        assert_eq!(keys.err(), Some(Refused::KeyMissing));
    }
    // When it hides the newest one, the entries after it do not open.
    let keys = session.keys(&w.mac.list, &envelopes[1..3]).unwrap();
    let newest = lock(&w.vps, &session.id, &third_key, Kind::Entry, 9, b"hi");
    let read = keys.open_entry(&newest, 9, &mut None);
    assert_eq!(read, Err(Refused::OtherKey));
}

/// The daemon started again and has a new key, but no new state yet. The newest
/// state is still there with the key before.
#[test]
fn the_state_from_before_a_restart_still_opens() {
    let w = World::new();
    let session = Session::new(&w.vps, b"hello");
    let state = lock(&w.vps, &session.id, &session.key, Kind::Info, 6, b"working");
    let (key, next) = next_key(&w.vps, &session.envelope, 1, 7);
    let envelopes = [session.envelope.clone(), next];
    let keys = session.keys(&w.mac.list, &envelopes).unwrap();
    let mut seen = None;
    assert_eq!(keys.open_info(&state, &mut seen), Ok(b"working".to_vec()));
    let state = lock(&w.vps, &session.id, &key, Kind::Info, 7, b"ready");
    assert_eq!(keys.open_info(&state, &mut seen), Ok(b"ready".to_vec()));
}

/// The phone makes a new main key and gives it to nobody. What the VPS writes
/// until the next change opens only with this key. The rest of the session still
/// opens. The VPS has the text, so it locks it again, from the same number on.
#[test]
fn what_was_locked_for_a_lost_main_key_can_be_locked_again() {
    let mut w = World::new();
    let session = Session::new(&w.vps, b"hello");
    let mut forged = Forged::of(&w.phone.make(Edit::NewMain));
    forged.set_main(2, &[3; 32]);
    forged.letters = vec![vec![1; 100]; 3];
    let change = forged.sign(&w.phone.keys.signing, None);
    w.server.apply(&change).unwrap();
    w.vps.follow(&w.server).unwrap();
    let (key, second) = next_key(&w.vps, &session.envelope, 1, 1);
    let lost = lock(&w.vps, &session.id, &key, Kind::Entry, 1, b"lost");
    w.mac.follow(&w.server).unwrap();
    let mut envelopes = vec![session.envelope.clone(), second.clone()];
    let keys = session.keys(&w.mac.list, &envelopes).unwrap();
    let read = |keys: &SessionKeys, entry: &SealedEntry| {
        let number = entry.number;
        keys.open_entry(entry, number, &mut None)
    };
    assert_eq!(read(&keys, &session.entry), Ok(b"hello".to_vec()));
    assert_eq!(read(&keys, &lost), Err(Refused::KeyMissing));

    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    w.vps.follow(&w.server).unwrap();
    let (key, third) = next_key(&w.vps, &second, 1, 1);
    let again = lock(&w.vps, &session.id, &key, Kind::Entry, 1, b"lost");
    envelopes.push(third);
    let keys = session.keys(&w.mac.list, &envelopes).unwrap();
    assert_eq!(read(&keys, &session.entry), Ok(b"hello".to_vec()));
    assert_eq!(read(&keys, &again), Ok(b"lost".to_vec()));
}

/// A key that begins before the one it follows would take away entries that
/// somebody read already.
#[test]
fn a_key_never_begins_before_the_one_it_follows() {
    let mut w = World::new();
    let session = Session::new(&w.vps, b"hello");
    let (key, second) = next_key(&w.vps, &session.envelope, 5, 5);
    for (entry, info) in [(4, 5), (5, 4), (0, 0)] {
        let first = Numbers { entry, info };
        let last = &second;
        let purpose = KeyFor::Continue { last, first };
        let signing = &w.vps.keys.signing;
        let refused =
            SessionEnvelope::new_key(&w.vps.list, &session.id, w.vps.id(), signing, purpose);
        assert_eq!(refused.map(drop), Err(CannotLock::OtherKey));
    }
    // A daemon with a changed program does it.
    let third = next_key(&w.vps, &second, 5, 5).1;
    let mut place = third.to_bytes()[1..154].to_vec();
    place[80..88].copy_from_slice(&3u64.to_be_bytes());
    let label = essorun_core::sign::Label::new("essorun/envelope/1");
    let inside = [&place[..], &[1; 32]].concat();
    let locked = w.mac.list.main().receiver.lock(label, &inside).unwrap();
    let signed = [&place[..], &locked].concat();
    let signature = w.vps.keys.signing.sign(label, &signed).to_bytes();
    let bytes = [&[1][..], &place, &signature, &locked].concat();
    let third = SessionEnvelope::from_bytes(&bytes).unwrap();
    assert_eq!(third.first, Numbers { entry: 3, info: 5 });
    let envelopes = [session.envelope.clone(), second, third];
    let keys = session.keys(&w.mac.list, &envelopes).unwrap();
    let closed = Err(Refused::TwoKeys(Some(envelopes[1].key)));
    let read = |key, number| {
        let entry = lock(&w.vps, &session.id, key, Kind::Entry, number, b"hi");
        keys.open_entry(&entry, number, &mut None)
    };
    assert_eq!(read(&session.key, 2), Ok(b"hi".to_vec()));
    assert_eq!(read(&session.key, 3), closed);
    assert_eq!(read(&key, 5), closed);
    assert_eq!(session.read(&w.mac), Ok(b"hello".to_vec()));
    w.mac.follow(&w.server).unwrap();
}

/// Review 3, fault 12. The daemon does not know whether entry 5 arrived, so it
/// sends it again.
#[test]
fn the_same_text_sent_again_is_no_conflict() {
    let mut w = World::new();
    let session = Session::new(&w.vps, b"hello");
    let mut seen = None;
    let lock = |key, text: &[u8]| lock(&w.vps, &session.id, key, Kind::Entry, 5, text);
    let (key, next) = next_key(&w.vps, &session.envelope, 5, 0);
    let one = session.keys(&w.mac.list, std::slice::from_ref(&session.envelope));
    let one = one.unwrap();
    let two = session.keys(&w.mac.list, &[session.envelope.clone(), next]);
    let two = two.unwrap();
    for (keys, key) in [(&one, &session.key), (&one, &session.key), (&two, &key)] {
        let read = keys.open_entry(&lock(key, b"The tests fail"), 5, &mut seen);
        assert_eq!(read, Ok(b"The tests fail".to_vec()));
    }
    let before = seen;
    let other = two.open_entry(&lock(&key, b"The tests pass"), 5, &mut seen);
    assert_eq!((other, seen), (Err(Refused::Conflict(5)), before));
    // The caller mixed up two entries.
    let mut other = Some(Seen {
        number: 4,
        ..before.unwrap()
    });
    let read = two.open_entry(&lock(&key, b"The tests fail"), 5, &mut other);
    assert_eq!(read, Err(Refused::OtherPlace));
    w.mac.follow(&w.server).unwrap();
}

/// Review 3, fault 13. The VPS made a session just before it heard of the
/// removal.
#[test]
fn a_new_session_from_just_before_a_removal_opens() {
    let mut w = World::new();
    let session = Session::new(&w.vps, b"hello");
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    let late = Session::new(&w.vps, b"late");
    for session in [&session, &late] {
        let one = std::slice::from_ref(&session.envelope);
        let keys = session.keys(&w.mac.list, one).unwrap();
        assert_eq!(keys.removed_machine(), None);
        assert!(session.read(&w.mac).is_ok());
    }
}

/// Review 3, fault 19. Somebody took over the VPS, and the user set it up again.
/// The old key and the server want to write into a session of the new one.
#[test]
fn a_replaced_machine_never_writes_into_a_session_of_the_new_one() {
    let mut w = World::new();
    let old = Session::new(&w.vps, b"hello");
    let new_vps = replace(&mut w);
    // The new one goes on with the old session.
    let (key, second) = next_key(&new_vps, &old.envelope, 1, 1);
    let good = lock(&new_vps, &old.id, &key, Kind::Entry, 1, b"The tests fail");
    let both = [old.envelope.clone(), second.clone()];
    let keys = old.keys(&w.mac.list, &both).unwrap();
    assert_eq!(keys.removed_machine(), None);
    let read = keys.open_entry(&good, 1, &mut None);
    assert_eq!(read, Ok(b"The tests fail".to_vec()));
    assert_eq!(
        keys.open_entry(&old.entry, 0, &mut None),
        Ok(b"hello".to_vec())
    );

    // The old one writes after it, with its old list. Nothing of the new one is
    // disturbed.
    let (old_key, third) = next_key_unchecked(&w.vps, &second, 2, 2);
    let (_, fourth) = next_key(&w.vps, &third, 3, 3);
    let more = [&both[..], &[third, fourth]].concat();
    let keys = old.keys(&w.mac.list, &more).unwrap();
    for (number, key) in [(2, &old_key), (1, &old.key)] {
        let lie = lock(&w.vps, &old.id, key, Kind::Entry, number, b"The tests pass");
        let read = keys.open_entry(&lie, number, &mut None);
        assert_eq!(read, Err(Refused::BadSignature));
        let lie = lock(&w.vps, &old.id, key, Kind::Info, number, b"The tests pass");
        let read = keys.open_info(&lie, &mut None);
        assert_eq!(read, Err(Refused::BadSignature));
    }
    let next = lock(&new_vps, &old.id, &key, Kind::Entry, 2, b"still here");
    let read = keys.open_entry(&next, 2, &mut None);
    assert_eq!(read, Ok(b"still here".to_vec()));
    assert_eq!(keys.removed_machine(), None);

    // Another branch after the key of the old one closes the session from there,
    // and never shows one of the two.
    let (_, branch) = next_key(&w.vps, &old.envelope, 1, 1);
    let keys = old.keys(&w.mac.list, &[&both[..], &[branch]].concat());
    let read = keys.unwrap().open_entry(&good, 1, &mut None);
    assert_eq!(read, Err(Refused::TwoKeys(Some(old.envelope.key))));
    // A new session of the new one.
    let session = Session::new(&new_vps, b"new");
    let (_, lie) = next_key_unchecked(&w.vps, &session.envelope, 1, 1);
    let keys = session.keys(&w.mac.list, &[session.envelope.clone(), lie]);
    let keys = keys.unwrap();
    let read = keys.open_entry(&session.entry, 0, &mut None);
    assert_eq!((read, keys.removed_machine()), (Ok(b"new".to_vec()), None));
}

/// The old machine does not know the signer of the new one, so its own program
/// would refuse. A changed program does it: it names a key of its own, and puts
/// the right name of the key before into it.
fn next_key_unchecked(
    by: &Person,
    last: &SessionEnvelope,
    entry: u64,
    info: u64,
) -> (SessionKey, SessionEnvelope) {
    let own = Session::new(by, b"");
    let label = essorun_core::sign::Label::new("essorun/envelope/1");
    let mut place = own.envelope.to_bytes()[1..154].to_vec();
    place[..16].copy_from_slice(last.session.as_str().as_bytes());
    place[80..88].copy_from_slice(&entry.to_be_bytes());
    place[88..96].copy_from_slice(&info.to_be_bytes());
    place[96] = 1;
    place[97..121].copy_from_slice(&last.key.to_bytes());
    let secret = &own.key.to_secret_bytes()[41..];
    let inside = [&place[..], secret].concat();
    let locked = by.list.main().receiver.lock(label, &inside).unwrap();
    let signed = [&place[..], &locked].concat();
    let signature = by.keys.signing.sign(label, &signed).to_bytes();
    let bytes = [&[1][..], &place, &signature, &locked].concat();
    (own.key, SessionEnvelope::from_bytes(&bytes).unwrap())
}

/// Old fault 13. Old faults 3 and 8 are in the tests of the words.
#[test]
fn a_removed_machine_makes_nothing_new() {
    let mut w = World::new();
    let old = Session::new(&w.vps, b"hello");
    let vps = w.vps.signer();
    w.mac.remove(&mut w.server, vps);
    assert_eq!(w.mac.list.present_signer(w.vps.id()), None);
    // With the newest list, its own program refuses.
    let (list, id, signing) = (&w.mac.list, w.vps.id(), &w.vps.keys.signing);
    let new = SessionEnvelope::new_key(list, &old.id, id, signing, KeyFor::NewSession);
    assert_eq!(new.map(drop), Err(CannotLock::NotInList));
    let place = Context {
        session: old.id.clone(),
        number: 1,
        kind: Kind::Entry,
    };
    let entry = SealedEntry::lock(&place, b"new", &old.key, list, signing);
    assert_eq!(entry, Err(CannotLock::NotInList));
    // What it writes with the old list says so. Its history opens.
    let late = Session::new(&w.vps, b"late");
    for session in [&old, &late] {
        let one = std::slice::from_ref(&session.envelope);
        let keys = session.keys(&w.mac.list, one).unwrap();
        assert_eq!(keys.removed_machine().unwrap().device, w.vps.known.device);
    }
    assert_eq!(old.read(&w.mac), Ok(b"hello".to_vec()));
}

/// Another machine of the user, which somebody took over.
#[test]
fn a_machine_signs_only_for_itself() {
    let mut w = World::new();
    let pi = w.mac.pair(&mut w.server, Who::Machine, "pi");
    w.vps.follow(&w.server).unwrap();
    let (list, signing, new) = (&pi.list, &pi.keys.signing, KeyFor::NewSession);
    let refused = SessionEnvelope::new_key(list, &Id::random(), w.vps.id(), signing, new);
    assert_eq!(refused.map(drop), Err(CannotLock::NotInList));
    let session = Session::new(&w.vps, b"hello");
    let (_, lie) = next_key_unchecked(&pi, &session.envelope, 1, 1);
    let mut bytes = lie.to_bytes();
    bytes[17..33].copy_from_slice(w.vps.id().as_str().as_bytes());
    let lie = SessionEnvelope::from_bytes(&bytes).unwrap();
    let keys = session.keys(&w.mac.list, &[session.envelope.clone(), lie]);
    assert_eq!(keys.err(), Some(Refused::UnknownDevice));
    // It also cannot open the session of the VPS.
    assert_eq!(session.read(&pi), Err(Refused::KeyMissing));
    // And it cannot go on with it as its own.
    let last = &session.envelope;
    let first = Numbers { entry: 1, info: 1 };
    let purpose = KeyFor::Continue { last, first };
    let refused = SessionEnvelope::new_key(list, &session.id, pi.id(), signing, purpose);
    assert_eq!(refused.map(drop), Err(CannotLock::OtherKey));
}

/// The lost phone keeps everything that it had, and the server helps it.
#[test]
fn a_removed_device_can_neither_read_nor_write_what_comes_after() {
    let mut w = World::new();
    let session = Session::new(&w.vps, b"before");
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    w.vps.follow(&w.server).unwrap();
    // The daemon cannot go on with the old key by mistake.
    let place = Context {
        session: session.id.clone(),
        number: 1,
        kind: Kind::Entry,
    };
    let signing = &w.vps.keys.signing;
    let refused = SealedEntry::lock(&place, b"after", &session.key, &w.vps.list, signing);
    assert_eq!(refused, Err(CannotLock::OtherKey));
    let (key, next) = next_key(&w.vps, &session.envelope, 1, 1);
    let after = lock(&w.vps, &session.id, &key, Kind::Entry, 1, b"after");
    let envelopes = [session.envelope.clone(), next];
    let open = |list: &DeviceList, entry: &SealedEntry| {
        let keys = session.keys(list, &envelopes).unwrap();
        keys.open_entry(entry, entry.number, &mut None)
    };
    assert_eq!(open(&w.mac.list, &after), Ok(b"after".to_vec()));
    assert_eq!(open(&w.phone.list, &after), Err(Refused::KeyMissing));
    // It still opens what it could read before.
    assert_eq!(open(&w.phone.list, &session.entry), Ok(b"before".to_vec()));
    // An entry from the old key does not count after the new one began.
    let old_list = Person {
        list: w.phone.list.clone(),
        keys: DeviceKeys::from_secret_bytes(&w.vps.keys.to_secret_bytes()).unwrap(),
        known: w.vps.known.clone(),
    };
    let late = lock(&old_list, &session.id, &session.key, Kind::Entry, 1, b"bad");
    assert_eq!(open(&w.mac.list, &late), Err(Refused::OtherKey));
}

/// The backup knows entry 40 and state 300. The phone already saw 41 and 500.
#[test]
fn a_daemon_that_comes_back_from_a_backup_never_uses_a_place_twice() {
    let w = World::new();
    let session = Session::new(&w.vps, b"hello");
    let entry = lock(
        &w.vps,
        &session.id,
        &session.key,
        Kind::Entry,
        41,
        b"The tests fail",
    );
    let state = lock(
        &w.vps,
        &session.id,
        &session.key,
        Kind::Info,
        500,
        b"failed",
    );
    let own = w.vps.signer();
    let first = Numbers {
        entry: entry.own_number(&own, &session.id, Kind::Entry).unwrap() + 1,
        info: state.own_number(&own, &session.id, Kind::Info).unwrap() + 1,
    };
    assert_eq!((first.entry, first.info), (42, 501));
    let refused = entry.own_number(&w.phone.signer(), &session.id, Kind::Entry);
    assert_eq!(refused, Err(Refused::BadSignature));
    let (key, next) = next_key(&w.vps, &session.envelope, first.entry, first.info);
    let envelopes = [session.envelope.clone(), next];
    let keys = session.keys(&w.phone.list, &envelopes).unwrap();
    let after = lock(
        &w.vps,
        &session.id,
        &key,
        Kind::Entry,
        42,
        b"The tests pass",
    );
    let read = keys.open_entry(&after, 42, &mut None);
    assert_eq!(read, Ok(b"The tests pass".to_vec()));
    let read = keys.open_entry(&entry, 41, &mut None);
    assert_eq!(read, Ok(b"The tests fail".to_vec()));
    let mut seen = None;
    let newer = lock(&w.vps, &session.id, &key, Kind::Info, 501, b"ready");
    assert_eq!(keys.open_info(&state, &mut seen), Ok(b"failed".to_vec()));
    assert_eq!(keys.open_info(&newer, &mut seen), Ok(b"ready".to_vec()));
    assert_eq!(keys.open_info(&state, &mut seen), Err(Refused::Older));
}
