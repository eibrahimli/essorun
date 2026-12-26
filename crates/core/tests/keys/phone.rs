//! A phone takes nothing away (decision 0067). It is in the wrong hands here, and
//! signs whatever it wants. Nobody follows it, and the user is never locked out.

use essorun_core::{
    CannotLock, Refused,
    devices::{DeviceList, Edit, Kind, Known, Parts},
    keys::SigningKey,
    members::{ServerState, ServerView},
    pairing::{PairingCode, Welcome},
    recovery::RecoveryKey,
};

use crate::{
    commands::{obeys, runs},
    floods::{flood, give, new_member},
    forge::{
        COMPUTER, CONTENT, Forged, Link, M, MACHINE, PHONE, link_of, part, private, sign_content,
    },
    new_start::start_with,
    sessions::Session,
    world::{Person, World, somebody, start},
};

/// What the server says about a change of this one, and a computer, a phone and a
/// machine too, on every way to a longer chain. They all say the same.
fn verdict(w: &World, change: &[u8]) -> Result<(), Refused> {
    let server = w.server.clone().apply(change);
    let link = link_of(change);
    assert_eq!(w.server.clone().catch_up(&[link]), server);
    for who in [&w.mac, &w.phone, &w.office, &w.vps] {
        let view = ServerView {
            links: vec![link],
            ..Default::default()
        };
        let read = who.list.follow(&who.keys, &view, None);
        assert_eq!(read.map(drop), server);
    }
    // Somebody new reads all links from the first one on, and so does everybody
    // after a restart.
    let mut links = w.mac.list.links(0);
    links.push(link);
    let count = (links.len() as u32).to_be_bytes();
    let links = links.into_iter().flat_map(part).collect::<Vec<_>>();
    let saved = [&[1][..], &count, &links].concat();
    let list = DeviceList::from_own_database(&[&saved[..], &[0]].concat());
    assert_eq!(list.map(drop), server);
    let state = ServerState::from_bytes(&[&saved[..], &[0; 8]].concat());
    assert_eq!(state.map(drop), server);
    server
}

/// Changes the next link. The words are the ones that sign it too.
type Spoil<'a> = &'a dyn Fn(&mut Forged, &SigningKey) -> Option<RecoveryKey>;

/// The same link of both. Everybody takes it from the computer, so nothing else
/// in it is wrong.
#[track_caller]
fn only_from_a_computer(w: &World, spoil: Spoil<'_>) {
    for (who, good) in [(&w.phone, Err(Refused::BadChange)), (&w.office, Ok(()))] {
        let mut forged = Forged::of(&who.make(Edit::Refresh));
        let words = spoil(&mut forged, &who.keys.signing);
        let change = forged.sign(&who.keys.signing, words.as_ref());
        assert_eq!(verdict(w, &change), good, "{:?}", who.known.kind);
    }
}

/// A good new main key for everybody who is in the link now.
fn new_main(forged: &mut Forged) {
    forged.set_main(forged.link.epoch + 1, &[3; 32]);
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
        new_main(forged);
        Some(words)
    });
    // One device, which does not know the words.
    only_from_a_computer(&w, &|forged, by| {
        let me = by.signer().to_bytes();
        let mut others = forged.link.devices.iter().skip(1);
        let other = others.position(|m| m.signer != me).unwrap() + 1;
        forged.link.devices.remove(other);
        new_main(forged);
        None
    });
    // Also not a phone that it added itself.
    only_from_a_computer(&w, &|forged, _| {
        forged.link.devices.retain(|m| m.signer != watch);
        new_main(forged);
        None
    });
    // A machine does not know the main key, so it can go without a new one.
    only_from_a_computer(&w, &|forged, _| {
        forged.link.machines.clear();
        None
    });
    // In the same link, somebody new takes the place of the VPS.
    only_from_a_computer(&w, &|forged, by| {
        forged.link.machines = vec![new_member(MACHINE, by)];
        None
    });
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
        new_main(forged);
        words
    };
    only_from_a_computer(&w, &|forged, by| Some(new_words(forged, by)));
    only_from_a_computer(&w, &|forged, by| {
        forged.link.devices.push(new_member(PHONE, by));
        Some(new_words(forged, by))
    });
}

/// Nobody else may get it.
#[test]
fn a_phone_makes_no_new_main_key() {
    let (w, _) = with_a_watch();
    only_from_a_computer(&w, &|forged, _| {
        new_main(forged);
        None
    });
    // The letter for the words is the one from before.
    only_from_a_computer(&w, &|forged, _| {
        let letter = forged.words_letter.clone();
        new_main(forged);
        forged.words_letter = letter;
        None
    });
    only_from_a_computer(&w, &|forged, by| {
        forged.link.devices.push(new_member(PHONE, by));
        new_main(forged);
        None
    });
}

/// Nobody but the user can see whether the words open it. So not even a good one
/// is taken from a phone.
#[test]
fn a_phone_keeps_the_letter_for_the_words() {
    let (w, _) = with_a_watch();
    let good = w.office.make(Edit::Refresh);
    let letters = [vec![7; 80], Vec::new(), Forged::of(&good).words_letter];
    for letter in &letters {
        only_from_a_computer(&w, &|forged, _| {
            forged.words_letter.clone_from(letter);
            None
        });
        only_from_a_computer(&w, &|forged, by| {
            forged.link.machines.push(new_member(MACHINE, by));
            forged.words_letter.clone_from(letter);
            None
        });
    }
}

/// Everything else that it can write into a list by hand.
#[test]
fn a_phone_changes_no_kind_and_no_place() {
    let (w, watch) = with_a_watch();
    let by = &w.phone.keys.signing;
    let (me, watch) = (w.phone.signer().to_bytes(), watch.signer().to_bytes());
    let place = |forged: &Forged, who| {
        let mut devices = forged.link.devices.iter();
        devices.position(|m| m.signer == who).unwrap()
    };
    let again = |forged: &Forged, kind| M {
        kind,
        ..forged.link.devices[place(forged, me)].clone()
    };
    let attacks: [&dyn Fn(&mut Forged); 14] = [
        &|forged| {
            let at = place(forged, me);
            forged.link.devices[at].kind = COMPUTER;
        },
        &|forged| {
            let at = place(forged, me);
            forged.link.devices[at] = again(forged, COMPUTER);
            forged.link.devices[at].added_by = me;
        },
        &|forged| {
            let at = place(forged, watch);
            forged.link.devices[at].kind = COMPUTER;
        },
        &|forged| forged.link.devices[0].kind = PHONE,
        &|forged| forged.link.devices.push(again(forged, COMPUTER)),
        &|forged| forged.link.machines.push(again(forged, MACHINE)),
        &|forged| forged.link.machines.push(new_member(COMPUTER, by)),
        &|forged| forged.link.devices.push(new_member(MACHINE, by)),
        &|forged| forged.link.devices.insert(0, new_member(COMPUTER, by)),
        &|forged| forged.link.devices.insert(0, new_member(PHONE, by)),
        &|forged| forged.link.devices.swap(0, 2),
        &|forged| {
            let mut mac = forged.link.devices.remove(0);
            mac.kind = MACHINE;
            forged.link.machines.push(mac);
        },
        &|forged| forged.link.words_by = me,
        &|forged| forged.link.words_receiver = [9; 32],
    ];
    for (number, attack) in attacks.iter().enumerate() {
        for has_new_main in [false, true] {
            // Also with the 24 words, which are often on the same phone.
            for words in [None, Some(&w.words)] {
                let mut forged = Forged::of(&w.phone.make(Edit::Refresh));
                if has_new_main {
                    new_main(&mut forged);
                }
                attack(&mut forged);
                let change = forged.sign(by, words);
                assert!(verdict(&w, &change).is_err(), "{number}");
            }
        }
    }
}

/// Every single bit of the link, signed again by the phone. What still counts
/// takes nothing away.
#[test]
fn no_changed_bit_in_a_link_of_a_phone_takes_anything_away() {
    let w = World::new();
    let before = Link::read(w.server.head().to_bytes());
    let good = w.phone.make(Edit::Refresh);
    let content = &good.link().to_bytes()[CONTENT..];
    let mut taken = 0;
    for at in 0..content.len() * 8 {
        let mut bad = content.to_vec();
        bad[at / 8] ^= 1 << (at % 8);
        let link = sign_content(&bad, &w.phone.keys.signing);
        if w.server.clone().catch_up(&[&link]).is_ok() {
            taken += 1;
            let after = Link::read(&link);
            assert_eq!(after.devices, before.devices, "{at}");
            assert_eq!(after.machines, before.machines, "{at}");
            let kept = |link: &Link| {
                let words = [link.words, link.words_receiver, link.words_by];
                (link.epoch, link.main, words, link.words_letter)
            };
            assert_eq!(kept(&after), kept(&before), "{at}");
        }
    }
    // The hashes of the copy and of the three letters.
    assert_eq!(taken, 4 * 256);
}

/// The app asks before the user chooses, and the chain says the same.
#[test]
fn a_kind_knows_what_it_may_add() {
    let w = World::new();
    let kinds = [
        (Kind::Machine, MACHINE),
        (Kind::Computer, COMPUTER),
        (Kind::Phone, PHONE),
    ];
    for who in [&w.office, &w.phone] {
        for (kind, byte) in kinds {
            let mut forged = Forged::of(&who.make(Edit::Refresh));
            let new = new_member(byte, &who.keys.signing);
            match kind {
                Kind::Machine => forged.link.machines.push(new),
                _ => forged.link.devices.push(new),
            }
            let change = forged.sign(&who.keys.signing, None);
            let taken = verdict(&w, &change).is_ok();
            assert_eq!(who.known.kind.may_add(kind), taken, "{kind:?}");
        }
    }
    assert!(!kinds.iter().any(|(new, _)| Kind::Machine.may_add(*new)));
}

/// It goes on in the way that an unlocked phone always could.
#[test]
fn a_phone_adds_phones_and_machines() {
    let mut w = World::new();
    let signing = &w.phone.keys.signing;
    for kind in [PHONE, MACHINE] {
        let mut forged = Forged::of(&w.phone.make(Edit::Refresh));
        match kind {
            PHONE => forged.link.devices.push(new_member(kind, signing)),
            _ => forged.link.machines.push(new_member(kind, signing)),
        }
        assert_eq!(verdict(&w, &forged.sign(signing, None)), Ok(()));
    }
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
    // The new phone has everything for the next link too.
    watch.change(&mut w.server, Edit::Refresh);
    assert_eq!(w.server.restore(&w.words).unwrap(), watch.list);
}

/// A phone cannot make a new main key. So it waits for the one that it did not
/// get, and then goes on.
#[test]
fn a_phone_waits_for_the_main_key_and_the_letter_for_the_words() {
    let mut w = World::new();
    let watch = somebody(Kind::Phone, "watch").1;
    let waits = |who: &Person| {
        for edit in [Edit::Add(&watch), Edit::Refresh] {
            let change = who.list.change(&who.keys.signing, edit);
            assert_eq!(change.map(drop), Err(CannotLock::PartMissing));
        }
    };
    let goes_on = |who: &Person, server: &ServerState| {
        for edit in [Edit::Add(&watch), Edit::Refresh] {
            let change = who.make(edit).to_bytes();
            assert_eq!(server.clone().apply(&change), Ok(()));
        }
    };
    // The server hides both parts, or only the copy.
    w.mac.change(&mut w.server, Edit::NewMain);
    for hides_the_letter in [true, false] {
        let mut view = w.phone.view(&w.server);
        view.copy = None;
        view.letter = view.letter.filter(|_| !hides_the_letter);
        assert_eq!(w.phone.follow_view(&view).unwrap().parts, Parts::Missing);
        assert_eq!(w.phone.list.has_main_key(), !hides_the_letter);
        waits(&w.phone);
    }
    assert_eq!(w.phone.follow(&w.server).unwrap().parts, Parts::Good);
    goes_on(&w.phone, &w.server);
    // The office computer writes rubbish for everybody, and leaves the letter for the
    // words as it was. So the phone has only this one. A computer helps itself.
    w.office.follow(&w.server).unwrap();
    let mut forged = Forged::of(&w.office.make(Edit::NewMain));
    forged.words_letter = private(&w.phone.list).for_words;
    forged.letters.iter_mut().for_each(|l| *l = vec![7; 80]);
    let change = forged.sign(&w.office.keys.signing, None);
    w.server.apply(&change).unwrap();
    let bad = Parts::BadFrom(w.office.signer());
    assert_eq!(w.phone.follow(&w.server).unwrap().parts, bad);
    waits(&w.phone);
    assert_eq!(w.mac.follow(&w.server).unwrap().parts, bad);
    w.mac.change(&mut w.server, Edit::Refresh);
    assert_eq!(w.phone.follow(&w.server).unwrap().parts, Parts::Good);
    goes_on(&w.phone, &w.server);
}

/// The server lost a new main key too. The phone still has everything that the
/// server needs, also for the words.
#[test]
fn a_phone_repairs_a_server_from_a_backup() {
    let mut w = World::new();
    let backup = w.server.to_bytes();
    let office = w.office.signer();
    w.mac.remove(&mut w.server, office);
    w.phone.follow(&w.server).unwrap();
    let restored = |backup: &[u8]| ServerState::from_bytes(backup).unwrap();
    let mut server = restored(&backup);
    assert_eq!(w.phone.follow(&server), Err(Refused::Older));
    let links = w.phone.list.links(server.head().number());
    server.catch_up(&links).unwrap();
    assert_eq!(server.restore(&w.words), Err(Refused::PartMissing));
    // Also when the phone was closed in between.
    let saved = w.phone.list.to_secret_bytes();
    w.phone.list = DeviceList::from_own_database(&saved).unwrap();
    w.phone.change(&mut server, Edit::Refresh);
    assert_eq!(server.restore(&w.words).unwrap(), w.phone.list);
    assert_eq!(w.mac.follow(&server).unwrap().parts, Parts::Good);

    // A user with only a phone.
    let words = RecoveryKey::random();
    let (mut phone, mut server) = start(Kind::Phone, "phone", &words);
    let backup = server.to_bytes();
    let vps = phone.pair(&mut server, Kind::Machine, "vps");
    let session = Session::new(&vps, &["one"]);
    let mut server = restored(&backup);
    server.catch_up(&phone.list.links(1)).unwrap();
    phone.change(&mut server, Edit::Refresh);
    let old = server.restore(&words).unwrap();
    assert_eq!(session.read(&old).unwrap(), ["one"]);
}

/// The stolen phone was the only device. It cannot take away what the words open.
#[test]
fn the_words_still_open_everything_after_the_only_phone_was_stolen() {
    let words = RecoveryKey::random();
    let (mut phone, mut server) = start(Kind::Phone, "phone", &words);
    let vps = phone.pair(&mut server, Kind::Machine, "vps");
    let session = Session::new(&vps, &["one"]);
    let mut forged = Forged::of(&phone.make(Edit::Refresh));
    forged.letters = vec![vec![7; 80]];
    forged.copy = vec![7; 80];
    let mut spoiled = forged.clone();
    spoiled.words_letter = vec![7; 80];
    let signing = &phone.keys.signing;
    let refused = server.apply(&spoiled.sign(signing, None));
    assert_eq!(refused, Err(Refused::BadChange));
    server.apply(&forged.sign(signing, None)).unwrap();
    let old = server.restore(&words).unwrap();
    assert_eq!(session.read(&old).unwrap(), ["one"]);
    let (laptop, _) = start_with(Kind::Computer, &old, &RecoveryKey::random());
    assert_eq!(session.read(&laptop.list).unwrap(), ["one"]);
}

/// This stays possible: rubbish in the copy. When there is no other device, the
/// older main keys are gone. The words say it.
#[test]
fn a_bad_copy_of_the_only_phone_loses_older_main_keys() {
    let words = [(); 2].map(|()| RecoveryKey::random());
    let (mut phone, mut server) = start(Kind::Phone, "phone", &words[0]);
    let vps = phone.pair(&mut server, Kind::Machine, "vps");
    let first = Session::new(&vps, &["first"]);
    let mut server = phone.start_again(&words[1]).unwrap();
    let vps = phone.pair_again(&mut server, &vps);
    let second = Session::new(&vps, &["second"]);
    assert!(server.restore(&words[1]).unwrap().is_complete());
    let mut forged = Forged::of(&phone.make(Edit::Refresh));
    forged.copy = vec![7; 80];
    let change = forged.sign(&phone.keys.signing, None);
    server.apply(&change).unwrap();
    let old = server.restore(&words[1]).unwrap();
    assert!(!old.is_complete());
    assert_eq!(second.read(&old).unwrap(), ["second"]);
    assert_eq!(first.read(&old), Err(Refused::KeyMissing));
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
    needs_a_computer(&w, || Edit::NewMain);
    needs_a_computer(&w, || Edit::Add(&laptop));
    let text = CannotLock::NeedsComputer.to_string();
    assert!(text.contains("command-line tool"), "{text}");
}

/// A changed phone added the new computer as a phone. The computer refuses, but it
/// is in the list. So to start again is not enough.
#[test]
fn whoever_is_in_the_list_as_another_kind_is_removed_first() {
    let mut w = World::new();
    let (keys, laptop) = somebody(Kind::Computer, "laptop");
    let as_a_phone = Known {
        kind: Kind::Phone,
        ..laptop.clone()
    };
    w.phone.change(&mut w.server, Edit::Add(&as_a_phone));
    let code = PairingCode::random();
    let honest = Welcome::lock(&w.phone.list, &code, &laptop);
    assert_eq!(honest, Err(CannotLock::NotInList));
    assert!(w.phone.has(keys.id().signer));
    w.mac.follow(&w.server).unwrap();
    w.mac.remove(&mut w.server, keys.id().signer);
    let text = Refused::OtherKind.to_string();
    assert!(text.contains("remove it there with a computer"), "{text}");
}

/// What helps the user when no computer is in the list.
#[test]
fn the_texts_also_help_a_user_with_only_a_phone() {
    for refused in [Refused::OtherOffer, Refused::OtherMembers] {
        let text = refused.to_string();
        assert!(
            text.contains("phone") && text.contains("new start"),
            "{text}"
        );
    }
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
        let mut forged = Forged::of(&who.make(Edit::Refresh));
        forged.link.devices.retain(|m| m.signer != mac);
        forged.link.set_words(&words, &who.keys.signing);
        new_main(&mut forged);
        let change = forged.sign(&who.keys.signing, Some(&words));
        let taken = w.server.clone().apply(&change);
        assert_eq!(taken, Err(Refused::BadChange));
    }
    // It writes rubbish wherever it can. The words open the main key all the same.
    let mut forged = Forged::of(&w.phone.make(Edit::Refresh));
    forged.letters.iter_mut().for_each(|l| *l = vec![7; 80]);
    forged.copy = vec![7; 80];
    let change = forged.sign(&w.phone.keys.signing, None);
    w.server.apply(&change).unwrap();
    let old = w.server.restore(&w.words).unwrap();
    assert_eq!(before.read(&old).unwrap(), ["before"]);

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
    w.phone.follow(&w.server).unwrap();
    w.phone.change(&mut w.server, Edit::Refresh);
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
    let forged = Forged::of(&w.phone.make(Edit::Refresh));
    let spoil: [&dyn Fn(&mut Forged); 5] = [
        &|forged| {
            forged.link.devices.truncate(2);
            new_main(forged);
        },
        &|forged| forged.link.machines.clear(),
        &|forged| forged.link.devices.push(new_member(COMPUTER, signing)),
        &|forged| {
            forged.link.set_words(&words, signing);
            new_main(forged);
        },
        &|forged| forged.words_letter = vec![7; 80],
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
