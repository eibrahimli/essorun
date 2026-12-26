//! A phone takes nothing away (decision 0067). It is in the wrong hands here, and
//! signs whatever it wants. Nobody follows it, and the user is never locked out.

use essorun_core::{
    CannotLock, Refused,
    devices::{Edit, Kind, Parts},
    keys::SigningKey,
    members::ServerView,
    recovery::RecoveryKey,
};

use crate::{
    commands::{obeys, runs},
    floods::{flood, give, new_member},
    forge::{COMPUTER, Forged, MACHINE, PHONE, link_of},
    sessions::Session,
    world::{Person, World, somebody},
};

/// What the server, a computer and a machine say about a change of this one, and
/// the phone and the office computer too. They all say the same.
fn verdict(w: &World, change: &[u8]) -> Result<(), Refused> {
    let server = w.server.clone().apply(change);
    for who in [&w.mac, &w.phone, &w.office, &w.vps] {
        let view = ServerView {
            links: vec![link_of(change)],
            ..Default::default()
        };
        let read = who.list.follow(&who.keys, &view, None);
        assert_eq!(read.map(drop), server);
    }
    server
}

/// Changes the next link, which has a new main key. The words are the ones that
/// sign it too.
type Spoil<'a> = &'a dyn Fn(&mut Forged, &SigningKey) -> Option<RecoveryKey>;

/// The same link of both. Everybody takes it from the computer, so nothing else
/// in it is wrong.
#[track_caller]
fn only_from_a_computer(w: &World, spoil: Spoil<'_>) {
    for (who, good) in [(&w.phone, Err(Refused::BadChange)), (&w.office, Ok(()))] {
        let mut forged = Forged::of(&who.make(Edit::NewMain));
        let words = spoil(&mut forged, &who.keys.signing);
        let change = forged.sign(&who.keys.signing, words.as_ref());
        assert_eq!(verdict(w, &change), good, "{:?}", who.known.kind);
    }
}

/// The world, and a watch that the phone added.
fn with_a_watch() -> (World, Person) {
    let mut w = World::new();
    let watch = w.phone.pair(&mut w.server, Kind::Phone, "watch");
    let server = w.server.clone();
    for who in w.everybody() {
        who.follow(&server).unwrap();
    }
    (w, watch)
}

#[test]
fn a_phone_removes_nobody() {
    let (w, watch) = with_a_watch();
    let watch = watch.signer().to_bytes();
    // Everybody but the one that signs.
    only_from_a_computer(&w, &|forged, by| {
        let (me, words) = (by.signer().to_bytes(), RecoveryKey::random());
        forged.link.devices.retain(|m| m.signer == me);
        forged.link.machines.clear();
        forged.link.set_words(&words, by);
        Some(words)
    });
    // One device, which does not know the words.
    only_from_a_computer(&w, &|forged, by| {
        let me = by.signer().to_bytes();
        let mut others = forged.link.devices.iter().skip(1);
        let other = others.position(|m| m.signer != me).unwrap() + 1;
        forged.link.devices.remove(other);
        None
    });
    // Also not a phone that it added itself.
    only_from_a_computer(&w, &|forged, _| {
        forged.link.devices.retain(|m| m.signer != watch);
        None
    });
    only_from_a_computer(&w, &|forged, _| {
        forged.link.machines.clear();
        None
    });
    // In the same link, somebody new takes the place of the VPS.
    only_from_a_computer(&w, &|forged, by| {
        forged.link.machines = vec![new_member(MACHINE, by)];
        None
    });
    // A machine goes without a new main key.
    for (who, good) in [(&w.phone, Err(Refused::BadChange)), (&w.office, Ok(()))] {
        let mut forged = Forged::of(&who.make(Edit::Refresh));
        forged.link.machines.clear();
        let change = forged.sign(&who.keys.signing, None);
        assert_eq!(verdict(&w, &change), good);
    }
}

/// Otherwise somebody with the phone adds a computer, and removes everybody with
/// it.
#[test]
fn a_phone_adds_no_computer() {
    let (w, _) = with_a_watch();
    only_from_a_computer(&w, &|forged, by| {
        forged.link.devices.push(new_member(COMPUTER, by));
        None
    });
}

/// The user would have no words that open anything.
#[test]
fn a_phone_sets_no_new_words() {
    let (w, _) = with_a_watch();
    let new_words = |forged: &mut Forged, by: &SigningKey| {
        let words = RecoveryKey::random();
        forged.link.set_words(&words, by);
        words
    };
    only_from_a_computer(&w, &|forged, by| Some(new_words(forged, by)));
    only_from_a_computer(&w, &|forged, by| {
        forged.link.devices.push(new_member(PHONE, by));
        Some(new_words(forged, by))
    });
}

/// It goes on in the way that an unlocked phone always could.
#[test]
fn a_phone_adds_phones_and_machines_and_makes_a_new_main_key() {
    let mut w = World::new();
    let signing = &w.phone.keys.signing;
    for new_main in [false, true] {
        for kind in [PHONE, MACHINE] {
            let mut forged = Forged::of(&w.phone.make(match new_main {
                true => Edit::NewMain,
                false => Edit::Refresh,
            }));
            match kind {
                PHONE => forged.link.devices.push(new_member(kind, signing)),
                _ => forged.link.machines.push(new_member(kind, signing)),
            }
            assert_eq!(verdict(&w, &forged.sign(signing, None)), Ok(()));
        }
    }
    w.phone.change(&mut w.server, Edit::NewMain);
    w.phone.change(&mut w.server, Edit::Refresh);
    let mut watch = w.phone.pair(&mut w.server, Kind::Phone, "watch");
    let pi = w.phone.pair(&mut w.server, Kind::Machine, "pi");
    watch.follow(&w.server).unwrap();
    assert!(runs(&watch, &pi).is_ok() && runs(&w.phone, &pi).is_ok());
    let news = w.mac.follow(&w.server).unwrap();
    assert_eq!((news.parts, news.refresh), (Parts::Good, false));
    let kinds = w.mac.list.members().devices().iter().map(|m| m.kind);
    let kinds = kinds.collect::<Vec<_>>();
    use Kind::{Computer, Phone};
    assert_eq!(kinds, [Computer, Phone, Computer, Phone]);
    let shown = news.changes.iter().flat_map(|change| &change.added);
    assert_eq!(shown.collect::<Vec<_>>(), [&watch.known, &pi.known]);
}

fn needs_a_computer<'a>(w: &World, edit: impl Fn() -> Edit<'a>) {
    let change = |who: &Person| who.list.change(&who.keys.signing, edit()).map(drop);
    assert_eq!(change(&w.phone), Err(CannotLock::NeedsComputer));
    assert_eq!(change(&w.mac), Ok(()));
}

/// The app of an honest phone hears it before anything is sent.
#[test]
fn an_honest_phone_is_told_that_it_needs_a_computer() {
    let (w, watch) = with_a_watch();
    let (words, laptop) = (RecoveryKey::random(), somebody(Kind::Computer, "laptop").1);
    let gone = [w.office.signer(), w.vps.signer(), watch.signer()];
    for signers in [&gone[..1], &gone[1..2], &gone[2..], &gone] {
        for words in [None, Some(&words)] {
            needs_a_computer(&w, || Edit::Remove { signers, words });
        }
    }
    needs_a_computer(&w, || Edit::NewWords(&words));
    needs_a_computer(&w, || Edit::Add(&laptop));
    let text = CannotLock::NeedsComputer.to_string();
    assert!(text.contains("command-line tool"), "{text}");
}

/// Somebody has the unlocked phone for a day, and does everything that it can.
/// The user removes it at last, with the same words as before.
#[test]
fn a_stolen_phone_locks_nobody_out() {
    let mut w = World::new();
    let before = Session::new(&w.vps, &["before"]);
    // It adds a phone and a machine, and the new phone adds one more.
    let mut second = w.phone.pair(&mut w.server, Kind::Phone, "vps");
    let fake = w.phone.pair(&mut w.server, Kind::Machine, "vps");
    second.follow(&w.server).unwrap();
    let third = second.pair(&mut w.server, Kind::Phone, "mac");
    let server = w.server.clone();
    for who in [&mut w.phone, &mut second] {
        who.follow(&server).unwrap();
    }
    // None of them removes anybody.
    let mac = w.mac.signer().to_bytes();
    for who in [&w.phone, &second, &third] {
        let words = RecoveryKey::random();
        let mut forged = Forged::of(&who.make(Edit::NewMain));
        forged.link.devices.retain(|m| m.signer != mac);
        forged.link.set_words(&words, &who.keys.signing);
        let change = forged.sign(&who.keys.signing, Some(&words));
        let taken = w.server.clone().apply(&change);
        assert_eq!(taken, Err(Refused::BadChange));
    }
    // It makes a main key that nobody else has, and rubbish for the words.
    let mut forged = Forged::of(&w.phone.make(Edit::NewMain));
    forged.set_main(2, &[3; 32]);
    forged.letters.iter_mut().for_each(|l| *l = vec![7; 80]);
    forged.words_letter = vec![7; 80];
    let change = forged.sign(&w.phone.keys.signing, None);
    w.server.apply(&change).unwrap();
    assert!(w.server.restore(&w.words).is_err());

    let news = w.mac.follow(&w.server).unwrap();
    assert_eq!(news.removed_by, None);
    assert_eq!(news.parts, Parts::BadFrom(w.phone.signer()));
    let phone = w.phone.signer();
    let theirs = w.mac.list.added_by(phone).into_iter();
    let theirs = theirs.map(|m| m.device.signer).collect::<Vec<_>>();
    assert_eq!(theirs, [&second, &third, &fake].map(Person::signer));
    let gone = [&[phone][..], &theirs].concat();
    let (signers, words) = (&gone[..], None);
    w.mac.change(&mut w.server, Edit::Remove { signers, words });
    for who in [&mut w.office, &mut w.vps] {
        assert_eq!(who.follow(&w.server).unwrap().removed_by, None);
        assert_eq!(who.list.members(), w.mac.list.members());
    }
    let after = Session::new(&w.vps, &["after"]);
    let old = w.server.restore(&w.words).unwrap();
    for list in [&w.mac.list, &w.office.list, &old] {
        assert_eq!(before.read(list).unwrap(), ["before"]);
        assert_eq!(after.read(list).unwrap(), ["after"]);
    }
    for who in [&w.phone, &second, &third] {
        assert_eq!(obeys(&w.vps, &who.keys), Err(Refused::UnknownDevice));
        assert_eq!(after.read(&who.list), Err(Refused::KeyMissing));
    }
}

/// It fills the list, so that nobody can add anything. A computer makes place in
/// one step.
#[test]
fn a_computer_empties_a_list_that_a_phone_filled() {
    let mut w = World::new();
    let (phone, signing) = (w.phone.signer(), &w.phone.keys.signing);
    let links = flood(&w.phone, 97 + 99, |forged, number| match number < 99 {
        true => forged.link.machines.push(new_member(MACHINE, signing)),
        false => forged.link.devices.push(new_member(PHONE, signing)),
    });
    give(&mut w.server, links);
    w.mac.follow(&w.server).unwrap();
    let laptop = somebody(Kind::Computer, "laptop").1;
    let full = w.mac.list.change(&w.mac.keys.signing, Edit::Add(&laptop));
    assert_eq!(full.map(drop), Err(CannotLock::TooLarge));
    let theirs = w.mac.list.added_by(phone).into_iter();
    let gone = [phone].into_iter().chain(theirs.map(|m| m.device.signer));
    let gone = gone.collect::<Vec<_>>();
    assert_eq!(gone.len(), 197);
    let (signers, words) = (&gone[..], None);
    w.mac.change(&mut w.server, Edit::Remove { signers, words });
    w.mac.pair(&mut w.server, Kind::Computer, "laptop");
}

/// The server comes back from a backup from before the removal, and the phone is
/// first. It still takes nobody away, and adds no computer.
#[test]
fn a_removed_phone_can_do_no_more_after_a_backup() {
    let mut w = World::new();
    let backup = w.server.clone();
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    w.server = backup;
    let (words, signing) = (RecoveryKey::random(), &w.phone.keys.signing);
    let forged = Forged::of(&w.phone.make(Edit::NewMain));
    let spoil: [&dyn Fn(&mut Forged); 3] = [
        &|forged| forged.link.devices.truncate(2),
        &|forged| forged.link.devices.push(new_member(COMPUTER, signing)),
        &|forged| forged.link.set_words(&words, signing),
    ];
    for spoil in spoil {
        let mut forged = forged.clone();
        spoil(&mut forged);
        let are_new = forged.link.words == words.public().signer.to_bytes();
        let change = forged.sign(signing, are_new.then_some(&words));
        let link = link_of(&change);
        assert_eq!(w.server.apply(&change), Err(Refused::BadChange));
        assert_eq!(w.server.catch_up(&[link]), Err(Refused::BadChange));
    }
    let change = forged.clone().sign(signing, None);
    assert_eq!(w.server.apply(&change), Ok(()));
}
