//! Crashes between any two steps, races, and a server from a backup.

use essorun_core::{
    Refused,
    devices::{Agreement, DeviceList, Edit, Kind, Parts},
    members::{Change, ChangeStatus, ServerState, ServerView},
};

use crate::world::{World, somebody};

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
    let list = list.follow(&w.mac.keys, &view).unwrap().list;
    assert_eq!(again.status(&list), ChangeStatus::Accepted);
    assert!(list.has_main_key());
    // It is not lost when somebody else went on.
    w.tablet.follow(&w.server).unwrap();
    w.tablet.change(&mut w.server, Edit::NewMain);
    let view = w.mac.view(&w.server);
    let list = restart().0.follow(&w.mac.keys, &view).unwrap().list;
    assert_eq!(again.status(&list), ChangeStatus::Accepted);
    let late = w.server.apply(&saved.1);
    assert_eq!(late, Err(Refused::OtherMembers));
}

#[test]
fn of_two_changes_at_the_same_time_only_the_first_counts() {
    let mut w = World::new();
    let first = w.tablet.make(Edit::NewMain);
    let watch = somebody("watch").1;
    let second = w.mac.make(Edit::Add(Kind::Device, &watch));
    assert_eq!(first.link().number(), second.link().number());
    w.server.apply(&first.to_bytes()).unwrap();
    let late = w.server.apply(&second.to_bytes());
    assert_eq!(late, Err(Refused::OtherMembers));
    w.mac.follow(&w.server).unwrap();
    w.tablet.follow(&w.server).unwrap();
    assert_eq!(second.status(&w.mac.list), ChangeStatus::Different);
    assert_eq!(first.status(&w.mac.list), ChangeStatus::Accepted);
    // The Mac makes it again.
    w.mac.change(&mut w.server, Edit::Add(Kind::Device, &watch));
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
    let links = w.mac.list.links();
    let some = w.server.catch_up(&links[..5], &change.to_bytes());
    assert_eq!(some, Err(Refused::OtherMembers));
    w.server.catch_up(&links, &change.to_bytes()).unwrap();
    for who in [&mut w.mac, &mut w.tablet, &mut w.vps] {
        let news = who.follow(&w.server).unwrap();
        assert_eq!(news.parts, Parts::Good);
        assert_eq!(who.list.members(), w.server.head());
    }
    assert!(!w.tablet.has(phone));
    assert_eq!(w.server.role(phone), None);
    assert!(w.server.restore(&w.words).unwrap().complete);
    // The phone cannot do the same to come back.
    let (links, change) = (w.phone.list.links(), w.phone.make(Edit::NewMain));
    let refused = w.server.catch_up(&links, &change.to_bytes());
    assert_eq!(refused, Err(Refused::OtherMembers));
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
        assert_eq!(news.changes[1].added[0].0, Kind::Machine);
    }
    assert_eq!(w.tablet.list, w.mac.list);
    // A link in the middle is hidden.
    let view = w.server.view(w.phone.signer(), 4);
    for hidden in 0..view.links.len() - 1 {
        let mut view = view.clone();
        view.links.remove(hidden);
        let read = w.phone.list.follow(&w.phone.keys, &view);
        assert_eq!(read, Err(Refused::OtherMembers));
    }
    let read = w.phone.list.follow(&w.phone.keys, &ServerView::default());
    assert_eq!(read, Err(Refused::NotReadable));
}

/// Review 3, fault 15. The phone sets new words, and then the Mac adds a watch.
/// The tablet was off.
#[test]
fn a_device_says_who_did_what() {
    let mut w = World::new();
    let words = essorun_core::recovery::RecoveryKey::random();
    w.phone.change(&mut w.server, Edit::NewWords(&words));
    w.mac.follow(&w.server).unwrap();
    let watch = somebody("watch").1;
    w.mac.change(&mut w.server, Edit::Add(Kind::Device, &watch));
    let phone = w.phone.signer();
    let news = w.tablet.follow(&w.server).unwrap();
    let [first, second] = &news.changes[..] else {
        panic!("two links")
    };
    assert_eq!((&first.by, first.new_words), (&w.phone.known, true));
    assert!(first.new_main && first.added.is_empty() && first.removed.is_empty());
    assert_eq!((&second.by, second.new_words), (&w.mac.known, false));
    assert_eq!(second.added, [(Kind::Device, watch)]);
    // The Mac removes the phone, which knows the words. So there are new ones.
    let (signers, words) = (&[phone][..], Some(&w.words));
    w.mac.change(&mut w.server, Edit::Remove { signers, words });
    let news = w.tablet.follow(&w.server).unwrap();
    let removed = (Kind::Device, w.phone.known.clone());
    assert_eq!(news.changes[0].removed, [removed]);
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
        old.follow(&w.vps.keys, &view).unwrap().list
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
