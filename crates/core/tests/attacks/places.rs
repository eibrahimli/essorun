//! The five changes that go further than the design: session keys without an
//! order, a list that closes itself, words that a new start refuses, a repair in
//! two parts, and a machine that never forgets a command.

use essorun_core::{
    CannotLock, Refused,
    api::Reply,
    command::{Answer, SeenInMemory},
    devices::{Edit, Kind as Who, Parts},
    entry::Kind,
    envelope::SessionKey,
    id::Id,
    members::{Role, ServerState},
    recovery::RecoveryKey,
};

use crate::{
    forge::private,
    steps::{Copy, NOW, key, lock, obeys, order, remove_all, restart, run},
    world::{World, somebody},
};

/// The VPS was paired again, so two copies have the same session id. The server
/// puts every entry and state of one copy into the other one, with all envelopes.
#[test]
fn the_server_cannot_mix_two_copies_of_one_session() {
    let mut w = World::new();
    let texts = ["zero", "one", "two"];
    let old = Copy::new(&w.vps, &texts);
    let old_key = key(&w.vps, &old.id);
    let old_state = lock(&w.vps, &old_key, Kind::Info, 900, "old state").unwrap();
    let vps = w.mac.pair_again(&mut w.server, &w.vps);
    let new = Copy::with_id(&vps, &old.id, &["zero", "one", "two", "three"]);
    let new_key = key(&vps, &old.id);
    let new_state = lock(&vps, &new_key, Kind::Info, 1, "new state").unwrap();
    let mut all = [&old.envelopes[..], &new.envelopes].concat();
    all.extend([old_key.envelope().clone(), new_key.envelope().clone()]);
    let copies = [
        (&old, &new, &old_state, &new_state),
        (&new, &old, &new_state, &old_state),
    ];
    for (own, other, own_state, other_state) in copies {
        let mut heap = own.clone();
        heap.envelopes = all.clone();
        assert_eq!(heap.read(&w.mac.list), own.read(&w.mac.list));
        let keys = heap.keys(&w.mac.list).unwrap();
        for (number, entry) in other.entries.iter().enumerate() {
            let read = keys.open_entry(entry, number as u64, &mut None);
            assert_eq!(read, Err(Refused::BadSignature));
        }
        let read = keys.open_info(other_state, &mut None);
        assert_eq!(read, Err(Refused::BadSignature));
        assert!(keys.open_info(own_state, &mut None).is_ok());
    }
}

/// Without an order of the keys, the number alone says what is newer. The server
/// tries to show something old as new.
#[test]
fn old_content_never_appears_as_new() {
    let mut w = World::new();
    let mut copy = Copy::new(&w.vps, &["zero", "one"]);
    let first = key(&w.vps, &copy.id);
    let states = ["working", "needs you"].map(|text| (text, first.envelope().clone()));
    let old = lock(&w.vps, &first, Kind::Info, 1, states[0].0).unwrap();
    w.mac.change(&mut w.server, Edit::NewMain);
    w.vps.follow(&w.server).unwrap();
    copy.write(&w.vps, &["two"]);
    let second = key(&w.vps, &copy.id);
    let new = lock(&w.vps, &second, Kind::Info, 2, states[1].0).unwrap();
    copy.envelopes
        .extend([first.envelope().clone(), second.envelope().clone()]);
    let keys = copy.keys(&w.mac.list).unwrap();
    let mut seen = None;
    assert!(keys.open_info(&new, &mut seen).is_ok());
    assert_eq!(keys.open_info(&old, &mut seen), Err(Refused::Older));
    for (at, entry) in copy.entries.iter().enumerate() {
        for number in 0..5 {
            let read = keys.open_entry(entry, number, &mut None);
            assert_eq!(read.is_ok(), number == at as u64);
        }
    }
    // The old state with the higher number.
    let mut bytes = old.to_bytes();
    let number = 1 + 16 + 24;
    bytes[number..number + 8].copy_from_slice(&3u64.to_be_bytes());
    let changed = essorun_core::entry::SealedEntry::from_bytes(&bytes).unwrap();
    let read = keys.open_info(&changed, &mut seen);
    assert_eq!(read, Err(Refused::BadSignature));
}

/// The VPS comes back from a backup from before the removal of the phone. Its old
/// session key counts for its old list, and the comments say so. It ends as soon
/// as the server shows it the newest list.
#[test]
fn a_machine_from_a_backup_uses_an_old_key_only_until_it_follows() {
    let mut w = World::new();
    let id = Id::random();
    let old = key(&w.vps, &id);
    let backup = (w.vps.list.clone(), old.to_secret_bytes());
    let phone = [w.phone.signer()];
    remove_all(&mut w.mac, &mut w.server, &phone, None);
    w.vps.follow(&w.server).unwrap();
    assert!(!old.counts(&w.vps.list, w.vps.signer()));
    w.vps.list = backup.0;
    let old = SessionKey::from_secret_bytes(&backup.1).unwrap();
    assert!(old.counts(&w.vps.list, w.vps.signer()));
    w.vps.follow(&w.server).unwrap();
    assert!(!old.counts(&w.vps.list, w.vps.signer()));
    let refused = lock(&w.vps, &old, Kind::Entry, 0, "x");
    assert_eq!(refused, Err(CannotLock::OtherKey));
}

/// The new VPS stops at every place while it sends its sessions again, and then
/// begins once more. Whoever saw a part of it has no conflict.
#[test]
fn a_session_can_be_sent_again_from_the_beginning() {
    let mut w = World::new();
    let texts = ["zero", "one", "two"];
    let old = Copy::new(&w.vps, &texts);
    let vps = w.mac.pair_again(&mut w.server, &w.vps);
    let mut seen = [None; 3];
    let mut envelopes = Vec::new();
    for stop in 1..=3 {
        let again = Copy::with_id(&vps, &old.id, &texts[..stop]);
        envelopes.extend(again.envelopes.clone());
        let mut heap = again.clone();
        heap.envelopes = envelopes.clone();
        let keys = heap.keys(&w.mac.list).unwrap();
        for (number, entry) in again.entries.iter().enumerate() {
            let read = keys.open_entry(entry, number as u64, &mut seen[number]);
            assert_eq!(read.unwrap(), texts[number].as_bytes());
        }
    }
}

/// Everything that a closed list could still do, before and after a restart, and
/// whatever the server shows then.
#[test]
fn whoever_was_removed_can_do_nothing_with_the_own_program() {
    let mut w = World::new();
    let older = w.server.clone();
    let copy = Copy::new(&w.vps, &["before"]);
    let own_key = key(&w.vps, &copy.id);
    let words = RecoveryKey::random();
    let gone = [w.mac.signer(), w.vps.signer()];
    remove_all(&mut w.office, &mut w.server, &gone, Some(&words));
    let closed_at = w.server.head().number();
    for _ in 0..2 {
        w.office.change(&mut w.server, Edit::NewMain);
    }
    let mut branch = older.clone();
    w.phone.change(&mut branch, Edit::Refresh);
    for round in 0..3 {
        for who in [&mut w.mac, &mut w.vps] {
            let news = who.follow(&w.server).unwrap();
            assert_eq!(news.removed_by, Some(w.office.signer()));
            assert_eq!(who.list.number(), closed_at, "round {round}");
            restart(who);
            // An older server, and a branch from before the removal.
            assert_eq!(who.follow(&older), Err(Refused::Older));
            let news = who.follow(&branch).unwrap();
            assert_eq!(news.removed_by, Some(w.office.signer()));
            assert_eq!(who.list.number(), closed_at);
        }
        for edit in [Edit::Refresh, Edit::NewMain] {
            let made = w.mac.list.change(&w.mac.keys.signing, edit);
            assert_eq!(made, Err(CannotLock::OtherSigner));
        }
        assert_eq!(obeys(&w.vps, &w.phone.keys.signing), Err(Refused::Removed));
        assert_eq!(obeys(&w.vps, &w.office.keys.signing), Err(Refused::Removed));
        let locked = lock(&w.vps, &own_key, Kind::Entry, 1, "after");
        assert_eq!(locked, Err(CannotLock::OtherKey));
        let new = SessionKey::new(&w.vps.list, &copy.id, &w.vps.keys.signing);
        assert_eq!(new.map(drop), Err(CannotLock::NotInList));
        let answer = Answer {
            command: Id::random(),
            reply: Reply::Done,
        };
        let phone = w.phone.signer();
        let locked = answer.lock(&w.vps.keys.signing, &w.vps.list, phone);
        assert_eq!(locked.map(drop), Err(CannotLock::OtherSigner));
        // The history stays.
        assert_eq!(copy.read(&w.mac.list).unwrap(), ["before"]);
    }
    let command = essorun_core::command::Command {
        id: Id::random(),
        from: w.mac.signer(),
        to: w.vps.id().clone(),
        sent: NOW,
        lifetime_seconds: 600,
        request: essorun_core::api::Request::Status,
    };
    let sent = command.lock(&w.mac.keys.signing, &w.mac.list);
    assert_eq!(sent.map(drop), Err(CannotLock::NotInList));
}

/// Somebody found the first words, so the user took new ones on the same Mac.
/// Later the Mac needs a new start. The user types the words from the old paper.
/// "Words that counted once never count again" (recovery.rs).
#[test]
fn a_new_start_does_not_take_words_that_the_user_replaced() {
    let mut w = World::new();
    let found = RecoveryKey::from_words(&w.words.to_secret_words()).unwrap();
    let second = RecoveryKey::random();
    w.mac.change(&mut w.server, Edit::NewWords(&second));
    let theirs = RecoveryKey::random();
    let gone = [w.mac.signer(), w.phone.signer()];
    remove_all(&mut w.office, &mut w.server, &gone, Some(&theirs));
    w.mac.follow(&w.server).unwrap();
    // The last ones that the Mac set itself are fine.
    let good = w
        .mac
        .list
        .start_again(&w.mac.known, &w.mac.keys.signing, &second);
    assert!(good.is_ok());
    let Ok(server) = w.mac.start_again(&found) else {
        return;
    };
    let old = server.restore(&found).unwrap();
    assert!(!old.has_main_key(), "whoever found them reads everything");
}

/// The server lost its newest links. The Mac gives them back, and the server
/// stops before the change comes. Then the user types the words.
#[test]
fn a_repair_that_stopped_in_the_middle_blames_no_device() {
    let mut w = World::new();
    let backup = w.server.to_bytes();
    w.mac.change(&mut w.server, Edit::NewMain);
    let mut server = ServerState::from_bytes(&backup).unwrap();
    let links = w.mac.list.links(server.head().number());
    server.catch_up(&links).unwrap();
    let server = ServerState::from_bytes(&server.to_bytes()).unwrap();
    // A device says that the part is missing, and blames nobody.
    let view = w.office.view(&server);
    let followed = w.office.list.follow(&w.office.keys, &view, None).unwrap();
    assert_eq!(followed.parts, Parts::Missing);
    let refused = server.restore(&w.words).unwrap_err();
    let blames_the_mac = refused == Refused::BadPartFrom(Box::new(w.mac.signer()));
    assert!(!blames_the_mac, "it says: {refused}");
}

/// The Mac has the newest list. The office computer was off, and does not know that the
/// phone was removed. Everybody is honest but the phone, and the office computer repairs
/// the server first. The comments and docs/security.md speak only of a removed
/// device that is first.
#[test]
fn after_a_backup_a_good_device_can_undo_a_removal_and_others_notice_it() {
    let mut w = World::new();
    let backup = w.server.to_bytes();
    let phone = [w.phone.signer()];
    remove_all(&mut w.mac, &mut w.server, &phone, None);
    let second = RecoveryKey::random();
    w.mac.change(&mut w.server, Edit::NewWords(&second));
    w.vps.follow(&w.server).unwrap();
    w.server = ServerState::from_bytes(&backup).unwrap();
    w.office.change(&mut w.server, Edit::Refresh);
    for who in [&mut w.mac, &mut w.vps] {
        assert_eq!(who.follow(&w.server), Err(Refused::OtherMembers));
    }
    assert!(matches!(w.server.role(phone[0]), Some(Role::Device(_))));
    let refused = Err(Refused::UnknownDevice);
    assert_eq!(obeys(&w.vps, &w.phone.keys.signing), refused);
    // The newest words open nothing, and the ones from before count again.
    assert_eq!(w.server.restore(&second), Err(Refused::OtherKey));
    assert!(w.server.restore(&w.words).is_ok());
}

/// The office computer calls `catch_up` with a link of its own, although the server lost
/// nothing. Nobody gets a letter. The next change of anybody repairs it.
#[test]
fn a_link_without_its_parts_does_no_lasting_harm() {
    let mut w = World::new();
    let copy = Copy::new(&w.vps, &["one"]);
    let change = w.office.make(Edit::NewMain);
    w.server.catch_up(&[change.link().to_bytes()]).unwrap();
    for who in [&mut w.mac, &mut w.phone] {
        let news = who.follow(&w.server).unwrap();
        assert_eq!((news.parts, news.refresh), (Parts::Missing, false));
        assert!(!who.list.has_main_key());
    }
    let watch = somebody(Who::Phone, "watch").1;
    w.mac.change(&mut w.server, Edit::Add(&watch));
    let news = w.phone.follow(&w.server).unwrap();
    assert_eq!(news.parts, Parts::Good);
    let old = w.server.restore(&w.words).unwrap();
    for list in [&w.mac.list, &w.phone.list, &old] {
        assert_eq!(copy.read(list).unwrap(), ["one"]);
    }
    // An own change with the same link brings the parts too.
    let change = w.office.make(Edit::Refresh);
    let mut server = w.server.clone();
    assert_eq!(server.apply(&change.to_bytes()), Err(Refused::OtherMembers));
}

/// A daemon may forget the commands of somebody who left. They never run again.
#[test]
fn a_forgotten_command_of_a_removed_device_does_not_run() {
    let mut w = World::new();
    let old = order(&w.phone, w.vps.id(), NOW);
    let seen = &mut SeenInMemory::default();
    assert_eq!(run(&w.vps, &old, NOW, seen), Ok(()));
    let phone = [w.phone.signer()];
    remove_all(&mut w.mac, &mut w.server, &phone, None);
    w.vps.follow(&w.server).unwrap();
    let nothing = &mut SeenInMemory::default();
    assert_eq!(run(&w.vps, &old, NOW, nothing), Err(Refused::UnknownDevice));
    // Also not on a VPS that is paired again.
    let vps = w.mac.pair_again(&mut w.server, &w.vps);
    assert!(run(&vps, &old, NOW, nothing).is_err());
    assert!(private(&vps.list).keys.is_empty());
}

/// The server has a backup from before the Mac was added. The lost phone is the
/// only device in it, so for this server the Mac is a stranger. But the links of
/// the Mac prove who it is. So the server must take them on a copy, and ask for
/// the role after that.
#[test]
fn a_device_that_came_after_the_backup_can_repair_the_server() {
    let mut w = World::new();
    let backup = w.server.to_bytes();
    let mut laptop = w.mac.pair(&mut w.server, Who::Computer, "laptop");
    let words = RecoveryKey::random();
    let gone = [w.mac.signer(), w.phone.signer(), w.office.signer()];
    remove_all(&mut laptop, &mut w.server, &gone, Some(&words));
    w.vps.follow(&w.server).unwrap();
    let copy = Copy::new(&w.vps, &["one"]);
    let mut server = ServerState::from_bytes(&backup).unwrap();
    assert_eq!(server.role(laptop.signer()), None);
    let links = laptop.list.links(server.head().number());
    server.catch_up(&links).unwrap();
    assert!(matches!(
        server.role(laptop.signer()),
        Some(Role::Device(_))
    ));
    laptop.change(&mut server, Edit::Refresh);
    assert_eq!(w.vps.follow(&server).unwrap().removed_by, None);
    assert_eq!(copy.read(&laptop.list).unwrap(), ["one"]);
}
