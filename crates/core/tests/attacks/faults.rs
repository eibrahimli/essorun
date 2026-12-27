//! Faults of an earlier version, each tried in another way than in `tests/keys`.

use essorun_core::{
    CannotLock, Refused,
    command::{NotSaved, SeenCommands, SeenInMemory},
    devices::{DeviceList, Edit, Kind as Who},
    entry::Kind,
    id::Id,
    keys::Signer,
    members::{LetIn, Role, SHARED, ServerState},
    pairing::{PairingCode, UnconfirmedOffer},
    recovery::RecoveryKey,
};

use crate::{
    forge::{Copy as PrivateCopy, Forged, LETTER, M, main_secret, private},
    steps::{
        Copy, MINUTE, NOW, flood, key, lock, obeys, order, remove_all, restart, run, signs,
        stranger,
    },
    world::{LONG_NAMES, Person, World, somebody, start},
};

/// The office computer tries to take over the id of a machine that is there, of one that
/// left, and of one that left in the same link. Then it does the most that it
/// still can: a machine with a new id, which uses the ids of all sessions.
#[test]
fn f01_a_machine_of_a_bad_computer_spoils_no_session_of_another_machine() {
    let mut w = World::new();
    let pi = w.mac.pair(&mut w.server, Who::Machine, "pi");
    let of_pi = Copy::new(&pi, &["sold"]);
    let of_vps = Copy::new(&w.vps, &["one", "two"]);
    w.mac.remove(&mut w.server, pi.signer());
    w.office.follow(&w.server).unwrap();
    for id in [w.vps.id().clone(), pi.id().clone()] {
        for keep in [false, true] {
            let mut forged = Forged::of(&w.office.make(Edit::NewMain));
            forged
                .link
                .machines
                .retain(|m| keep || m.id != id.as_str().as_bytes());
            let mut fake = stranger(&w.office);
            fake.id = id.as_str().as_bytes().try_into().unwrap();
            forged.link.machines.push(fake);
            let taken = signs(&mut w.office, &mut w.server, &mut forged);
            assert_eq!(taken, Err(Refused::BadChange));
        }
    }
    let fake = w.office.pair(&mut w.server, Who::Machine, "vps");
    let mut heaps = Vec::new();
    for good in [&of_pi, &of_vps] {
        let theirs = Copy::with_id(&fake, &good.id, &["lie", "lie", "lie"]);
        let mut heap = good.clone();
        heap.envelopes = [&theirs.envelopes[..], &good.envelopes, &theirs.envelopes].concat();
        assert_eq!(heap.read(&w.mac.list), good.read(&w.mac.list));
        // An entry of the fake one never counts under the name of the good one.
        heap.entries = theirs.entries.clone();
        assert_eq!(heap.read(&w.mac.list), Err(Refused::BadSignature));
        heap.entries = good.entries.clone();
        heaps.push(heap);
    }
    let gone = [fake.signer(), w.office.signer(), w.vps.signer()];
    remove_all(&mut w.mac, &mut w.server, &gone, None);
    let watch = w.mac.pair(&mut w.server, Who::Phone, "watch");
    let old = w.server.restore(&w.words).unwrap();
    for list in [&w.mac.list, &watch.list, &old] {
        assert_eq!(heaps[0].read(list).unwrap(), ["sold"]);
        assert_eq!(heaps[1].read(list).unwrap(), ["one", "two"]);
    }
}

/// Everybody is honest, and the office computer pairs the VPS twice before it removes the
/// Mac.
#[test]
fn f02a_a_new_start_keeps_the_sessions_of_machines_that_it_never_met() {
    let mut w = World::new();
    let first = Copy::new(&w.vps, &["one"]);
    let mut second = w.office.pair_again(&mut w.server, &w.vps);
    let of_second = Copy::with_id(&second, &first.id, &["one", "two"]);
    let third = w.office.pair_again(&mut w.server, &second);
    second.follow(&w.server).unwrap();
    let of_third = Copy::with_id(&third, &first.id, &["one", "two", "three"]);
    let words = RecoveryKey::random();
    let mac = [w.mac.signer()];
    remove_all(&mut w.office, &mut w.server, &mac, Some(&words));
    w.mac.follow(&w.server).unwrap();
    w.mac.start_again(&RecoveryKey::random()).unwrap();
    // No main key changed before the Mac went, so it reads all three.
    for (copy, count) in [(&first, 1), (&of_second, 2), (&of_third, 3)] {
        assert_eq!(copy.read(&w.mac.list).unwrap().len(), count);
    }
}

/// The office computer needs one link for each member. The VPS stays in a new start until
/// there are 1,000 before and 1,000 after it, and then the list says so before.
#[test]
fn f02b_a_new_start_after_a_flood_says_that_something_is_missing() {
    let mut w = World::new();
    let copy = Copy::new(&w.vps, &["one"]);
    let mut spare = Vec::new();
    for turn in 0..2 {
        let list = Person {
            list: w.office.list.clone(),
            keys: essorun_core::keys::DeviceKeys::from_secret_bytes(
                &w.office.keys.to_secret_bytes(),
            )
            .unwrap(),
            known: w.office.known.clone(),
            own: None,
        };
        let mut last = None;
        flood(&mut w, SHARED + 2, |forged, _| {
            if let Some(last) = last.take() {
                forged.link.machines.retain(|m| *m != last);
            }
            let new = stranger(&list);
            forged.link.machines.push(new.clone());
            last = Some(new);
        });
        w.mac.follow(&w.server).unwrap();
        if turn == 0 {
            spare.push(w.mac.list.is_complete());
            let vps = [w.vps.signer()];
            remove_all(&mut w.mac, &mut w.server, &vps, None);
            w.office.follow(&w.server).unwrap();
        }
    }
    assert_eq!(spare, [true]);
    assert_eq!(copy.read(&w.mac.list).unwrap(), ["one"]);
    assert!(!w.mac.list.is_complete());
    w.mac.start_again(&w.words).unwrap();
    println!("after the new start: {:?}", copy.read(&w.mac.list));
}

/// Every way in which somebody outside can know the words: the office computer set them,
/// it set them for one link only, or it set them after the Mac.
#[test]
fn f04_a_new_start_takes_no_words_that_somebody_else_set() {
    let mut w = World::new();
    let first = RecoveryKey::random();
    let second = RecoveryKey::random();
    w.office.change(&mut w.server, Edit::NewWords(&first));
    w.office.change(&mut w.server, Edit::NewWords(&second));
    w.phone.follow(&w.server).unwrap();
    let mac = w.mac.signer();
    w.office.remove(&mut w.server, mac);
    w.mac.follow(&w.server).unwrap();
    for words in [&first, &second] {
        for who in [&w.mac, &w.phone] {
            let start = who
                .list
                .start_again(&who.known, &who.keys.signing, words)
                .map(drop);
            assert_eq!(start, Err(CannotLock::WordsNeeded));
        }
        // Also somebody who only typed them, on a new device.
        let old = w.server.restore(&second).unwrap();
        let (keys, new) = somebody(Who::Computer, "new");
        let start = old.start_again(&new, &keys.signing, words).map(drop);
        assert_eq!(start, Err(CannotLock::WordsNeeded));
    }
    // The first device of all made the words, and is gone since then.
    let words = RecoveryKey::random();
    let (mut office, mut server) = start(Who::Computer, "office", &words);
    let mut mac = office.pair(&mut server, Who::Computer, "mac");
    let own = RecoveryKey::random();
    remove_all(&mut mac, &mut server, &[office.signer()], Some(&own));
    let again = mac.start_again(&words).map(drop);
    assert_eq!(again, Err(CannotLock::WordsNeeded));
    let server = mac.start_again(&own).unwrap();
    assert_eq!(server.role(words.signing().signer()), None);
}

/// The daemon keeps the file with its session keys, and is paired again.
#[test]
fn f05_a_session_key_from_before_a_new_pairing_locks_nothing() {
    let mut w = World::new();
    let old = key(&w.vps, &Id::random());
    let vps = w.mac.pair_again(&mut w.server, &w.vps);
    let saved = essorun_core::envelope::SessionKey::from_secret_bytes(&old.to_secret_bytes());
    let saved = saved.unwrap();
    assert_eq!(vps.list.main(), w.mac.list.main());
    assert!(!saved.counts(&vps.list, vps.signer()));
    let refused = lock(&vps, &saved, Kind::Entry, 0, "x");
    assert_eq!(refused, Err(CannotLock::OtherKey));
    // With the new list, but the old signing key.
    let (list, signing) = (&vps.list, &w.vps.keys.signing);
    let refused =
        essorun_core::entry::SealedEntry::lock(&saved, Kind::Entry, 0, b"x", list, signing);
    assert_eq!(refused, Err(CannotLock::OtherKey));
}

/// The Mac is paired again two times, and once with a new start in between.
#[test]
fn f06_a_device_that_is_paired_again_keeps_every_key() {
    let mut w = World::new();
    let backup = w.server.to_bytes();
    w.mac.change(&mut w.server, Edit::NewMain);
    w.vps.follow(&w.server).unwrap();
    let copy = Copy::new(&w.vps, &["only the Mac had this key"]);
    w.server = ServerState::from_bytes(&backup).unwrap();
    w.office.change(&mut w.server, Edit::Refresh);
    let words = RecoveryKey::random();
    let gone = [w.mac.signer()];
    remove_all(&mut w.office, &mut w.server, &gone, Some(&words));
    let mac = w.office.pair_again(&mut w.server, &w.mac);
    let mut mac = w.office.pair_again(&mut w.server, &mac);
    assert_eq!(copy.read(&mac.list).unwrap().len(), 1);
    restart(&mut mac);
    mac.start_again(&RecoveryKey::random()).unwrap();
    restart(&mut mac);
    assert_eq!(copy.read(&mac.list).unwrap().len(), 1);
}

/// The Mac made a main key, and in the next link the office computer removes the Mac. Its
/// app also stopped in between.
#[test]
fn f07_a_removed_device_still_gets_the_main_key_that_it_made() {
    let mut w = World::new();
    let change = w.mac.make(Edit::NewMain);
    w.server.apply(&change.to_bytes()).unwrap();
    w.mac.own = Some(change);
    w.vps.follow(&w.server).unwrap();
    let copy = Copy::new(&w.vps, &["one"]);
    let words = RecoveryKey::random();
    let gone = [w.mac.signer(), w.phone.signer()];
    remove_all(&mut w.office, &mut w.server, &gone, Some(&words));
    restart(&mut w.mac);
    let news = w.mac.follow(&w.server).unwrap();
    assert_eq!(news.removed_by, Some(w.office.signer()));
    assert_eq!(copy.read(&w.mac.list).unwrap(), ["one"]);
    w.mac.start_again(&w.words).unwrap();
    assert_eq!(copy.read(&w.mac.list).unwrap(), ["one"]);
}

/// The phone leaves one single key out of the copy.
#[test]
fn f08_the_words_and_a_new_device_say_when_a_key_is_missing() {
    let mut w = World::new();
    for _ in 0..3 {
        w.mac.change(&mut w.server, Edit::NewMain);
    }
    w.phone.follow(&w.server).unwrap();
    w.office.follow(&w.server).unwrap();
    let mut forged = Forged::of(&w.phone.make(Edit::Refresh));
    let main = main_secret(&w.phone.list);
    let mut copy = PrivateCopy::open(&main, &forged.copy);
    copy.keys.remove(1);
    forged.copy = copy.lock(&main);
    let change = forged.sign(&w.phone.keys.signing, None);
    w.server.apply(&change).unwrap();
    let old = w.server.restore(&w.words).unwrap();
    assert!(old.has_main_key() && !old.is_complete());
    assert!(w.office.follow(&w.server).unwrap().refresh);
    assert!(w.office.list.is_complete());
}

/// The app stops after each save, and the user sees each link once.
#[test]
fn f09_the_user_sees_every_link_once_also_with_crashes() {
    let mut w = World::new();
    let mut shown = w.mac.list.number();
    let mut seen = Vec::new();
    for round in 0..6 {
        let new = somebody(Who::Phone, "thief").1;
        w.phone.change(&mut w.server, Edit::Add(&new));
        w.mac.follow(&w.server).unwrap();
        restart(&mut w.mac);
        if round % 2 == 0 {
            continue;
        }
        for change in w.mac.list.changes_since(shown) {
            assert_eq!(change.by.device, w.phone.known.device);
            seen.push(change.added[0].id.clone());
            shown = change.number;
        }
    }
    let there = w.mac.list.members().devices().iter().skip(3);
    assert_eq!(seen, there.map(|m| m.id.clone()).collect::<Vec<_>>());
}

/// Somebody uses the words, and then there are changes, new words and a restart
/// before anybody asks.
#[test]
fn f10_a_device_that_was_off_hears_that_somebody_used_the_words() {
    let mut w = World::new();
    let (id, signer) = (Id::random(), somebody(Who::Computer, "x").1.device.signer);
    let let_in = w.server.ask_to_be_let_in(&w.words, &id, signer).unwrap();
    w.server.let_in(&let_in).unwrap();
    let number = w.server.head().number();
    for _ in 0..3 {
        w.mac.change(&mut w.server, Edit::NewMain);
    }
    w.mac
        .change(&mut w.server, Edit::NewWords(&RecoveryKey::random()));
    w.server = ServerState::from_bytes(&w.server.to_bytes()).unwrap();
    let who = LetIn { id, signer, number };
    for person in [&mut w.office, &mut w.phone] {
        assert_eq!(
            person.follow(&w.server).unwrap().let_ins,
            [who.clone()].to_vec()
        );
    }
    assert_eq!(w.server.role(signer), None);
}

/// The machine hears of both removals in one answer, and later of nothing.
#[test]
fn f11_a_removed_machine_takes_no_command_of_anybody() {
    let mut w = World::new();
    let gone = [w.phone.signer(), w.vps.signer()];
    let early = order(&w.phone, w.vps.id(), NOW);
    remove_all(&mut w.mac, &mut w.server, &gone[..1], None);
    remove_all(&mut w.mac, &mut w.server, &gone[1..], None);
    w.mac.change(&mut w.server, Edit::NewMain);
    let news = w.vps.follow(&w.server).unwrap();
    assert_eq!(news.removed_by, Some(w.mac.signer()));
    for _ in 0..2 {
        restart(&mut w.vps);
        let seen = &mut SeenInMemory::default();
        assert_eq!(run(&w.vps, &early, NOW, seen), Err(Refused::Removed));
        for by in [&w.phone.keys.signing, &w.mac.keys.signing] {
            assert_eq!(obeys(&w.vps, by), Err(Refused::Removed));
        }
        let _ = w.vps.follow(&w.server).unwrap();
    }
}

/// The daemon follows the comment of `SeenCommands` for a full disk.
#[test]
fn f12_a_command_that_could_not_be_saved_stays_refused() {
    struct Disk {
        full: bool,
        saved: SeenInMemory,
        memory: SeenInMemory,
    }
    impl SeenCommands for Disk {
        fn remember(&mut self, id: &Id, from: Signer) -> Result<bool, NotSaved> {
            if self.full {
                return match self.memory.remember(id, from)? {
                    true => Err(NotSaved),
                    false => Ok(false),
                };
            }
            Ok(self.memory.remember(id, from)? && self.saved.remember(id, from)?)
        }
    }
    let w = World::new();
    let first = order(&w.mac, w.vps.id(), NOW);
    let mut disk = Disk {
        full: true,
        saved: SeenInMemory::default(),
        memory: SeenInMemory::default(),
    };
    let refused = run(&w.vps, &first, NOW, &mut disk);
    assert!(matches!(refused, Err(Refused::NotSaved(_))));
    disk.full = false;
    let again = run(&w.vps, &first, NOW, &mut disk);
    assert!(matches!(again, Err(Refused::Repeated(_))));
    let next = order(&w.mac, w.vps.id(), NOW);
    assert_eq!(run(&w.vps, &next, NOW, &mut disk), Ok(()));
}

/// Any number opens with any key of this machine, in any order.
#[test]
fn f13_an_entry_that_is_sent_again_with_a_newer_key_opens() {
    let mut w = World::new();
    let mut copy = Copy::new(&w.vps, &["0", "1", "2", "3"]);
    w.mac.change(&mut w.server, Edit::NewMain);
    w.vps.follow(&w.server).unwrap();
    let new = key(&w.vps, &copy.id);
    copy.envelopes.push(new.envelope().clone());
    copy.entries[1] = lock(&w.vps, &new, Kind::Entry, 1, "1").unwrap();
    copy.entries[2] = lock(&w.vps, &new, Kind::Entry, 2, "2").unwrap();
    assert_eq!(copy.read(&w.mac.list).unwrap(), ["0", "1", "2", "3"]);
}

/// Commands from far away in time, in both directions, and a clock that jumps.
#[test]
fn f14_no_clock_makes_a_machine_deaf_or_runs_a_command_twice() {
    let w = World::new();
    let year = 365 * 24 * 60 * MINUTE;
    let at = |years: i64| essorun_core::api::Moment(NOW.0 + years * year);
    let seen = &mut SeenInMemory::default();
    let mut all = Vec::new();
    for sent in [-20, -1, 0, 1, 20] {
        all.push((at(sent), order(&w.mac, w.vps.id(), at(sent))));
    }
    let mut runs = 0;
    for clock in [0, 20, -20, 1, 0, -1, 20, 0] {
        for (_, order) in &all {
            runs += usize::from(run(&w.vps, order, at(clock), seen).is_ok());
        }
        let fresh = order(&w.mac, w.vps.id(), at(clock));
        assert_eq!(run(&w.vps, &fresh, at(clock), seen), Ok(()));
    }
    // Each was refused or ran when it came for the first time, and never again.
    assert_eq!(runs, 1);
}

#[test]
fn f15_the_text_for_a_used_id_says_what_helps() {
    let mut w = World::new();
    let edit = Edit::Add(&w.vps.known);
    let refused = w.mac.list.change(&w.mac.keys.signing, edit).unwrap_err();
    assert_eq!(refused, CannotLock::AlreadyKnown);
    let text = refused.to_string();
    assert!(text.contains("new id and new keys"), "{text}");
    // And it does help.
    w.mac.pair_again(&mut w.server, &w.vps);
}

#[test]
fn f16_an_offer_of_a_machine_never_gets_the_main_key() {
    let w = World::new();
    let (keys, pi) = somebody(Who::Machine, "pi");
    let code = PairingCode::random();
    let offer = pi.offer(&code).unwrap();
    let as_device = UnconfirmedOffer::open(&code, Who::Computer, &offer);
    assert_eq!(as_device, Err(Refused::OtherKind));
    let known = UnconfirmedOffer::open(&code, Who::Machine, &offer).unwrap();
    let change = w.mac.make(Edit::Add(&known.user_agreed()));
    assert_eq!(change.letter_for(pi.device.signer), None);
    for letter in &Forged::of(&change).letters {
        assert!(keys.lock.open(LETTER, letter).is_err());
    }
}

#[test]
fn f17_a_removed_device_is_no_stranger_also_after_a_new_start() {
    let mut w = World::new();
    let gone = [w.phone.signer(), w.vps.signer()];
    remove_all(&mut w.mac, &mut w.server, &gone, None);
    let server = w.mac.start_again(&w.words).unwrap();
    let server = ServerState::from_bytes(&server.to_bytes()).unwrap();
    for signer in gone.into_iter().chain([w.office.signer()]) {
        assert_eq!(server.role(signer), Some(Role::Removed));
    }
    let nobody = somebody(Who::Computer, "x").1.device.signer;
    assert_eq!(server.role(nobody), None);
}

/// Everything that a program could write into a log by mistake.
#[test]
fn f18_no_log_shows_a_name() {
    let mut w = World::called(LONG_NAMES);
    let let_in = w.server.ask_to_be_let_in(
        &w.words,
        &Id::random(),
        RecoveryKey::random().public().signer,
    );
    w.server.let_in(&let_in.unwrap()).unwrap();
    let name = "secret-name-of-a-device";
    let (_, new) = somebody(Who::Computer, name);
    let code = PairingCode::random();
    let offer = new.offer(&code).unwrap();
    let offer = UnconfirmedOffer::open(&code, Who::Computer, &offer);
    let change = w.mac.make(Edit::Add(&new));
    w.mac.change(&mut w.server, Edit::Add(&new));
    let view = w.office.view(&w.server);
    let followed = w.office.list.follow(&w.office.keys, &view, None).unwrap();
    let shown = [
        format!("{:?}", w.mac.list),
        format!("{:?}", w.mac.list.changes_since(0)),
        format!("{followed:?}"),
        format!("{change:?} {:?}", w.server),
        format!("{offer:?} {new:?} {:?}", Edit::Add(&new)),
        format!("{:?}", w.mac.list.members()),
        format!("{:?} {:?}", w.mac.keys, w.words),
    ];
    let main = main_secret(&w.mac.list);
    let key = format!("{:?}", &main[..8]);
    for text in shown {
        for name in [name].into_iter().chain(LONG_NAMES) {
            assert!(!text.contains(&format!("{name:?}")), "{name}");
        }
        assert!(!text.contains(key.trim_matches(['[', ']'])));
    }
    assert!(!private(&w.mac.list).names.is_empty());
}

#[test]
fn f19_a_first_link_names_nothing_before_it() {
    let words = RecoveryKey::random();
    let (keys, known) = somebody(Who::Computer, "mac");
    let start = DeviceList::start(&known, &keys.signing, &words).unwrap();
    let mut forged = Forged::of(&start);
    assert!(ServerState::start(&forged.sign(&keys.signing, Some(&words))).is_ok());
    for place in [0, 31] {
        let mut other = forged.clone();
        other.link.before[place] = 1;
        let start = ServerState::start(&other.sign(&keys.signing, Some(&words)));
        assert_eq!(start.map(drop), Err(Refused::BadChange));
    }
    let member: &M = &forged.link.devices[0];
    assert_eq!(member.id, known.id.as_str().as_bytes());
}
