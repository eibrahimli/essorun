//! Crashes between any two steps, races, and a server from a backup.

use essorun_core::{
    Refused,
    devices::{Agreement, DeviceList, Edit, Kind, Parts},
    members::{Change, ChangeStatus, Role, ServerState, ServerView},
    recovery::RecoveryKey,
};

use crate::{
    commands::runs,
    world::{World, somebody},
};

/// Old faults 5 and 7. The device stops after each step, and starts again with
/// what it saved.
#[test]
fn a_device_knows_after_a_crash_what_became_of_its_change() {
    let mut w = World::new();
    let change = w.mac.make(Edit::NewMain);
    let saved = (w.mac.list.to_secret_bytes(), change.to_bytes());
    let restart = || {
        let list = DeviceList::from_own_database(&saved.0).unwrap();
        (list, Change::from_bytes(&saved.1).unwrap())
    };
    // Making it changed nothing.
    let (list, again) = restart();
    assert_eq!((&list, &again), (&w.mac.list, &change));
    assert_eq!(again.status(&list), ChangeStatus::Pending);
    // The server has it, but the answer was lost.
    w.server.apply(&change.to_bytes()).unwrap();
    w.server.apply(&change.to_bytes()).unwrap();
    let (list, again) = restart();
    let view = w.mac.view(&w.server);
    let list = list.follow(&w.mac.keys, &view, None).unwrap().list;
    assert_eq!(again.status(&list), ChangeStatus::Accepted);
    assert!(list.has_main_key());
    // It is not lost when somebody else went on.
    w.tablet.follow(&w.server).unwrap();
    w.tablet.change(&mut w.server, Edit::NewMain);
    let view = w.mac.view(&w.server);
    let list = restart().0.follow(&w.mac.keys, &view, None).unwrap().list;
    assert_eq!(again.status(&list), ChangeStatus::Accepted);
    let late = w.server.apply(&saved.1);
    assert_eq!(late, Err(Refused::OtherMembers));
}

#[test]
fn of_two_changes_at_the_same_time_only_the_first_counts() {
    let mut w = World::new();
    let first = w.tablet.make(Edit::NewMain);
    let watch = somebody(Kind::Device, "watch").1;
    let second = w.mac.make(Edit::Add(&watch));
    assert_eq!(first.link().number(), second.link().number());
    w.server.apply(&first.to_bytes()).unwrap();
    let late = w.server.apply(&second.to_bytes());
    assert_eq!(late, Err(Refused::OtherMembers));
    w.mac.follow(&w.server).unwrap();
    w.tablet.follow(&w.server).unwrap();
    assert_eq!(second.status(&w.mac.list), ChangeStatus::Different);
    assert_eq!(first.status(&w.mac.list), ChangeStatus::Accepted);
    // The Mac makes it again.
    w.mac.change(&mut w.server, Edit::Add(&watch));
    w.tablet.follow(&w.server).unwrap();
    assert_eq!(w.mac.list, w.tablet.list);
}

/// Review 3, fault 16, and the way out: a device has all links, and gives them
/// back.
#[test]
fn a_server_from_a_backup_gets_everything_back() {
    let mut w = World::new();
    let backup = w.server.to_bytes();
    let phone = w.phone.signer();
    w.mac.change(&mut w.server, Edit::NewMain);
    w.mac.remove(&mut w.server, phone);
    w.vps.follow(&w.server).unwrap();
    w.server = ServerState::from_bytes(&backup).unwrap();
    assert_eq!(w.mac.follow(&w.server), Err(Refused::Older));
    assert_eq!(w.vps.follow(&w.server), Err(Refused::Older));
    let change = w.mac.make(Edit::Refresh);
    // The change alone does not fit to the old server.
    let alone = w.server.apply(&change.to_bytes());
    assert_eq!(alone, Err(Refused::OtherMembers));
    let links = w.mac.list.links(w.server.head().number());
    assert_eq!(links.len(), 2);
    let before = w.server.clone();
    // A link is missing, or one of them is bad. Then none of them counts.
    for (some, why) in [
        (&links[1..], Refused::OtherMembers),
        (&[links[0], b"nonsense"], Refused::UnknownVersion),
    ] {
        assert_eq!(w.server.catch_up(some), Err(why));
        assert_eq!(w.server, before);
    }
    // Links that the server has already do no harm.
    w.server.catch_up(&w.mac.list.links(0)).unwrap();
    w.server.apply(&change.to_bytes()).unwrap();
    for who in [&mut w.mac, &mut w.tablet, &mut w.vps] {
        let news = who.follow(&w.server).unwrap();
        assert_eq!(news.parts, Parts::Good);
        assert_eq!(who.list.members(), w.server.head());
    }
    assert!(!w.tablet.has(phone));
    assert_eq!(w.server.role(phone), Some(Role::Removed));
    assert!(w.server.restore(&w.words).unwrap().is_complete());
    // The phone cannot do the same to come back.
    let change = w.phone.make(Edit::NewMain);
    w.server.catch_up(&w.phone.list.links(0)).unwrap();
    let refused = w.server.apply(&change.to_bytes());
    assert_eq!(refused, Err(Refused::OtherMembers));
    let refused = w.server.catch_up(&[change.link().to_bytes()]);
    assert_eq!(refused, Err(Refused::OtherMembers));
}

/// From the fourth review: a server that lost some or all of the last three
/// links.
#[test]
fn every_older_server_can_be_repaired() {
    let mut w = World::new();
    let mut backups = Vec::new();
    for _ in 0..3 {
        backups.push(w.server.to_bytes());
        w.mac.change(&mut w.server, Edit::NewMain);
    }
    let change = w.mac.make(Edit::Refresh).to_bytes();
    for backup in backups {
        let mut server = ServerState::from_bytes(&backup).unwrap();
        let read = w.mac.list.follow(&w.mac.keys, &w.mac.view(&server), None);
        assert_eq!(read, Err(Refused::Older));
        let links = w.mac.list.links(server.head().number());
        server.catch_up(&links).unwrap();
        // It can stop here too.
        let mut server = ServerState::from_bytes(&server.to_bytes()).unwrap();
        server.apply(&change).unwrap();
        for who in [&w.mac, &w.tablet, &w.vps] {
            let read = who.list.follow(&who.keys, &who.view(&server), None);
            assert_eq!(read.unwrap().list.members(), server.head());
        }
        assert!(server.restore(&w.words).unwrap().is_complete());
    }
}

/// Review 4, fault 9. The app saves the list, and then it stops, before the user
/// saw that the phone added somebody.
#[test]
fn a_change_is_still_shown_after_a_crash() {
    let mut w = World::new();
    let shown = w.mac.list.number();
    let thief = somebody(Kind::Device, "thief").1;
    w.phone.change(&mut w.server, Edit::Add(&thief));
    w.phone.change(&mut w.server, Edit::NewMain);
    w.mac.follow(&w.server).unwrap();
    let saved = w.mac.list.to_secret_bytes();
    w.mac.list = DeviceList::from_own_database(&saved).unwrap();
    assert!(w.mac.follow(&w.server).unwrap().changes.is_empty());
    let changes = w.mac.list.changes_since(shown);
    let [first, second] = &changes[..] else {
        panic!("two links")
    };
    assert_eq!((first.number, second.number), (shown + 1, shown + 2));
    assert_eq!(
        (&first.by, &first.added[..]),
        (&w.phone.known, &[thief][..])
    );
    assert!(second.new_main && second.added.is_empty());
    assert_eq!(w.mac.list.changes_since(second.number), []);
    // Everything from the beginning, and numbers that make no sense.
    assert_eq!(w.mac.list.changes_since(0).len(), 5);
    assert_eq!(w.mac.list.changes_since(u64::MAX), []);
}

/// From the fourth review. What a bad server can do alone, without any bad
/// device: it shows the Mac and the tablet only what each of them made itself. No
/// rule can prevent this. Both then say that the other one must be paired again,
/// and nobody else reads anything.
#[test]
fn a_server_alone_can_split_two_honest_devices_but_reads_nothing() {
    let mut w = World::new();
    let mut other = w.server.clone();
    w.mac.change(&mut w.server, Edit::NewMain);
    w.tablet.change(&mut other, Edit::NewMain);
    w.vps.follow(&other).unwrap();
    for (who, server) in [
        (&w.mac, &other),
        (&w.tablet, &w.server),
        (&w.vps, &w.server),
    ] {
        let read = who.list.follow(&who.keys, &who.view(server), None);
        assert_eq!(read, Err(Refused::OtherMembers));
    }
    // The way out: the Mac pairs both again. Its own list has everything.
    w.mac.pair_again(&mut w.server, &w.tablet);
    let vps = w.mac.pair_again(&mut w.server, &w.vps);
    assert!(runs(&w.mac, &vps).is_ok());
}

/// From the fourth review. The phone removes the Mac, and then the tablet makes
/// the newest link. The Mac must not blame the tablet.
#[test]
fn a_removed_device_hears_who_removed_it_and_not_who_came_later() {
    let mut w = World::new();
    let (mac, words) = (w.mac.signer(), RecoveryKey::random());
    let (signers, words) = (&[mac][..], Some(&words));
    w.phone
        .change(&mut w.server, Edit::Remove { signers, words });
    w.tablet.follow(&w.server).unwrap();
    w.tablet.change(&mut w.server, Edit::NewMain);
    let news = w.mac.follow(&w.server).unwrap();
    assert_eq!(news.removed_by, Some(w.phone.signer()));
    assert_eq!(news.changes[0].removed, [w.mac.known.clone()]);
}

/// Attack h06. The device was off for a long time, and some of the changes had
/// no good letter for it.
#[test]
fn a_device_that_was_off_goes_over_many_links() {
    let mut w = World::new();
    for _ in 0..5 {
        w.mac.change(&mut w.server, Edit::NewMain);
        w.mac.pair(&mut w.server, Kind::Machine, "pi");
    }
    for who in [&mut w.tablet, &mut w.vps] {
        let news = who.follow(&w.server).unwrap();
        assert_eq!((news.changes.len(), news.parts), (10, Parts::Good));
        assert_eq!(news.changes[0].by.device, w.mac.known.device);
        assert!(news.changes[0].new_main && !news.changes[1].new_main);
        assert_eq!(news.changes[1].added[0].kind, Kind::Machine);
    }
    assert_eq!(w.tablet.list, w.mac.list);
    // A link in the middle is hidden.
    let view = w.server.view(w.phone.signer(), 4);
    for hidden in 0..view.links.len() - 1 {
        let mut view = view.clone();
        view.links.remove(hidden);
        let read = w.phone.list.follow(&w.phone.keys, &view, None);
        assert_eq!(read, Err(Refused::OtherMembers));
    }
    let nothing = ServerView::default();
    let read = w.phone.list.follow(&w.phone.keys, &nothing, None);
    assert_eq!(read, Err(Refused::NotReadable));
}

/// Review 3, fault 15. The phone sets new words, and then the Mac adds a watch.
/// The tablet was off.
#[test]
fn a_device_says_who_did_what() {
    let mut w = World::new();
    let words = RecoveryKey::random();
    w.phone.change(&mut w.server, Edit::NewWords(&words));
    w.mac.follow(&w.server).unwrap();
    let watch = somebody(Kind::Device, "watch").1;
    w.mac.change(&mut w.server, Edit::Add(&watch));
    let phone = w.phone.signer();
    let news = w.tablet.follow(&w.server).unwrap();
    let [first, second] = &news.changes[..] else {
        panic!("two links")
    };
    assert_eq!((&first.by, first.new_words), (&w.phone.known, true));
    assert!(first.new_main && first.added.is_empty() && first.removed.is_empty());
    assert_eq!((&second.by, second.new_words), (&w.mac.known, false));
    assert_eq!(second.added, [watch]);
    // The Mac removes the phone, which knows the words. So there are new ones.
    let words = RecoveryKey::random();
    let (signers, words) = (&[phone][..], Some(&words));
    w.mac.change(&mut w.server, Edit::Remove { signers, words });
    let news = w.tablet.follow(&w.server).unwrap();
    assert_eq!(news.changes[0].removed, [w.phone.known.clone()]);
    assert!(news.changes[0].new_words);
}

/// Old fault 6 and attack h01.
#[test]
fn a_confirmation_says_which_list_somebody_has() {
    let mut w = World::new();
    let mut branch = w.server.clone();
    let old = w.vps.list.clone();
    let confirm = |list: &DeviceList| list.confirm(w.vps.id(), &w.vps.keys.signing);
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    w.tablet.change(&mut branch, Edit::NewMain);
    w.tablet.change(&mut branch, Edit::NewMain);
    let follow = |server: &ServerState| {
        let view = server.view(w.vps.signer(), old.number());
        old.follow(&w.vps.keys, &view, None).unwrap().list
    };
    let (new, other) = (follow(&w.server), follow(&branch));
    let check = |list: &DeviceList, bytes: &[u8]| list.check_confirmation(bytes);
    for (list, by, agreement) in [
        (&w.mac.list, &new, Agreement::Same),
        (&w.mac.list, &old, Agreement::Behind),
        (&w.mac.list, &other, Agreement::Ahead),
        (&w.tablet.list, &new, Agreement::Different),
    ] {
        let read = check(list, &confirm(by));
        assert_eq!(read, Ok((w.vps.id().clone(), agreement)));
    }
    // Nobody else can say it, also not another member.
    let lie = new.confirm(w.vps.id(), &w.tablet.keys.signing);
    assert_eq!(check(&w.mac.list, &lie), Err(Refused::BadSignature));
    let lie = new.confirm(w.phone.id(), &w.phone.keys.signing);
    assert_eq!(check(&w.mac.list, &lie), Err(Refused::UnknownDevice));
}

/// What is saved can be read back, and is the same.
#[test]
fn everything_that_is_saved_can_be_read_back() {
    let mut w = World::new();
    w.mac.change(&mut w.server, Edit::NewMain);
    w.vps.follow(&w.server).unwrap();
    for who in [&w.mac, &w.phone, &w.vps] {
        let saved = who.list.to_secret_bytes();
        let read = DeviceList::from_own_database(&saved).unwrap();
        assert_eq!(read, who.list);
        assert_eq!(read.to_secret_bytes(), saved);
    }
    let saved = w.server.to_bytes();
    let read = ServerState::from_bytes(&saved).unwrap();
    assert_eq!((&read, read.to_bytes()), (&w.server, saved));
}
