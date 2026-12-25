//! The way out after a bad device: a new chain. And what happens to a device
//! that is paired again.

use essorun_core::{
    CannotLock, Refused,
    devices::{DeviceList, Edit, Kind as Who},
    keys::{DeviceKeys, SigningKey},
    members::ServerState,
    recovery::RecoveryKey,
};

use crate::{
    forge::{Forged, M},
    tools::{Session, pair_again, phone_puts_a_machine_there},
    world::{Person, World, somebody, start},
};

/// A new chain of this device, with its own keys, after the user allowed it.
fn start_again(who: &mut Person, words: &RecoveryKey) -> Result<ServerState, CannotLock> {
    let change = who.list.start_again(&who.known, &who.keys.signing, words)?;
    let server = ServerState::start(&change.to_bytes()).unwrap();
    let view = server.view(who.signer(), 0);
    let old = Some(&who.list);
    let list = DeviceList::started(&change, old, &who.keys, &view);
    who.list = list.unwrap().list;
    Ok(server)
}

/// Everybody is honest. The Mac was off when the tablet set the VPS up again and
/// removed the Mac. Then the tablet breaks. The Mac could read the session, and
/// starts again with everything that it had.
#[test]
fn a_new_start_keeps_a_session_that_a_later_machine_went_on_with() {
    let mut w = World::new();
    let mut session = Session::new(&w.vps, &["one", "two"]);
    assert_eq!(session.read(&w.mac.list).unwrap(), ["one", "two"]);
    let old = w.vps.signer();
    w.tablet.remove(&mut w.server, old);
    let vps = pair_again(&mut w.tablet, &mut w.server, w.vps.id());
    session.go_on(&vps).unwrap();
    session.write(&vps, &["three"]);
    let new = RecoveryKey::random();
    let (signers, words) = (&[w.mac.signer()][..], Some(&new));
    w.tablet
        .change(&mut w.server, Edit::Remove { signers, words });
    let followed = w.mac.follow(&w.server);
    assert!(matches!(followed, Err(Refused::Removed(_))));
    // "Keep the list, because it still opens everything that it opened before."
    println!("the removed Mac reads {:?}", session.read(&w.mac.list));

    start_again(&mut w.mac, &RecoveryKey::random()).unwrap();
    let keys = session.keys(&w.mac.list);
    let read = keys.and_then(|keys| keys.open_entry(&session.entries[0], 0, &mut None));
    assert_eq!(read, Ok(b"one".to_vec()));
}

/// The same with a phone in the wrong hands and an honest server: in one link it
/// puts a machine of its own in the place of the VPS, and removes all others.
#[test]
fn a_new_start_after_a_bad_phone_opens_the_old_sessions() {
    let mut w = World::new();
    let mut session = Session::new(&w.vps, &["one", "two"]);
    let theirs = RecoveryKey::random();
    let fake = DeviceKeys::random();
    let signers = &[w.mac.signer(), w.tablet.signer()][..];
    let words = Some(&theirs);
    let mut forged = Forged::of(&w.phone.make(Edit::Remove { signers, words }));
    let id = w.vps.id().as_str();
    forged.link.machines = vec![M::new(id, fake.id(), &w.phone.keys.signing)];
    let change = forged.sign(&w.phone.keys.signing, words);
    w.server.apply(&change).unwrap();
    w.phone.follow(&w.server).unwrap();
    let mut known = w.vps.known.clone();
    known.device = fake.id();
    let list = w.phone.list.clone();
    let (keys, fake) = (fake, known);
    let fake = Person {
        keys,
        known: fake,
        list,
    };
    // It goes on with the session, as a good machine would.
    session.go_on(&fake).unwrap();
    assert!(matches!(w.mac.follow(&w.server), Err(Refused::Removed(_))));
    start_again(&mut w.mac, &w.words).unwrap();
    assert_eq!(
        session.read(&w.mac.list),
        Ok(vec!["one".into(), "two".into()])
    );
}

/// The first and the last 1,000 former members go into a new chain. The phone
/// needs 13 links to put the VPS between them. Then it removes the others.
#[test]
fn a_new_start_after_a_flood_of_members_opens_the_old_sessions() {
    let mut w = World::new();
    let session = Session::new(&w.vps, &["one", "two"]);
    let signing = SigningKey::from_secret_bytes(&w.phone.keys.signing.to_secret_bytes());
    let signing = &signing;
    let vps = w.vps.id().as_str().as_bytes().to_vec();
    let own = Forged::of(&w.phone.make(Edit::Refresh)).link;
    let mut links = 0;
    for round in 0..13u8 {
        let mut forged = Forged::of(&w.phone.make(Edit::Refresh));
        let many = |count| {
            let new = |_| {
                let id = essorun_core::id::Id::random();
                M::new(id.as_str(), DeviceKeys::random().id(), signing)
            };
            (0..count).map(new).collect::<Vec<_>>()
        };
        forged.link.devices = [&own.devices[..], &many(97)].concat();
        forged.link.machines = many(99);
        if round < 6 {
            let vps = own.machines.iter().filter(|m| m.id[..] == vps[..]);
            forged.link.machines.extend(vps.cloned());
        }
        let secret = [round + 1; 32];
        forged.set_main(forged.link.epoch + 1, &secret);
        w.server.apply(&forged.sign(signing, None)).unwrap();
        w.phone.follow(&w.server).unwrap();
        // The Mac is there all the time.
        w.mac.follow(&w.server).unwrap();
        links += 1;
    }
    assert_eq!(session.read(&w.mac.list).unwrap(), ["one", "two"]);
    let theirs = RecoveryKey::random();
    let (signers, words) = (&[w.mac.signer(), w.tablet.signer()][..], Some(&theirs));
    w.phone
        .change(&mut w.server, Edit::Remove { signers, words });
    assert!(matches!(w.mac.follow(&w.server), Err(Refused::Removed(_))));
    println!("{links} links and one more");
    let restored = {
        let mut other = Person {
            keys: DeviceKeys::random(),
            known: w.mac.known.clone(),
            list: w.mac.list.clone(),
        };
        other.known.device = other.keys.id();
        start_again(&mut other, &RecoveryKey::random()).unwrap();
        session.read(&other.list)
    };
    assert_eq!(restored, Ok(vec!["one".into(), "two".into()]));
}

/// The phone was the first device of the user, so its program made the words. It
/// removes the Mac. The Mac starts again, with the words that the user has.
#[test]
fn a_new_start_does_not_take_words_that_a_device_outside_knows() {
    let words = RecoveryKey::random();
    let (mut phone, mut server) = start("phone", &words);
    let mut mac = phone.pair(&mut server, Who::Device, "mac");
    // The Mac cannot remove the phone without new words.
    let signers = &[phone.signer()][..];
    let edit = Edit::Remove {
        signers,
        words: None,
    };
    let refused = mac.list.change(&mac.keys.signing, edit);
    assert_eq!(refused, Err(CannotLock::WordsNeeded));

    phone.remove(&mut server, mac.signer());
    assert!(matches!(mac.follow(&server), Err(Refused::Removed(_))));
    let Ok(mut server) = start_again(&mut mac, &words) else {
        return;
    };
    let vps = mac.pair(&mut server, Who::Machine, "vps");
    let session = Session::new(&vps, &["a new secret"]);
    // The phone is not in this chain, but it knows the words.
    println!("its role: {:?}", server.role(words.signing().signer()));
    let old = server.restore(&words).unwrap();
    let read = session.read(&old.list);
    assert!(read.is_err(), "the phone reads {read:?}");
}

/// Everybody is honest. The server comes back from a backup, and the tablet,
/// which was off, makes a change first. The Mac is told to pair again. It could
/// read the session before.
#[test]
fn a_device_that_is_paired_again_keeps_what_it_could_open() {
    let mut w = World::new();
    let backup = w.server.to_bytes();
    w.mac.change(&mut w.server, Edit::NewMain);
    w.vps.follow(&w.server).unwrap();
    let session = Session::new(&w.vps, &["one", "two"]);
    assert_eq!(session.read(&w.mac.list).unwrap(), ["one", "two"]);

    w.server = ServerState::from_bytes(&backup).unwrap();
    w.tablet.change(&mut w.server, Edit::Refresh);
    assert_eq!(w.mac.follow(&w.server), Err(Refused::OtherMembers));
    // "The user pairs this device or machine again."
    let new = RecoveryKey::random();
    let (signers, words) = (&[w.mac.signer()][..], Some(&new));
    w.tablet
        .change(&mut w.server, Edit::Remove { signers, words });
    let mac = w.tablet.pair(&mut w.server, Who::Device, "mac");
    assert_eq!(
        session.read(&mac.list),
        Ok(vec!["one".into(), "two".into()])
    );
}

/// The Mac makes a new main key. The VPS uses it at once. The phone makes the
/// next link before the Mac asks the server again, and leaves this key out.
#[test]
fn whoever_made_a_main_key_does_not_lose_it() {
    let mut w = World::new();
    let change = w.mac.make(Edit::NewMain);
    w.server.apply(&change.to_bytes()).unwrap();
    // The answer of the server gets lost here.
    w.vps.follow(&w.server).unwrap();
    let session = Session::new(&w.vps, &["one", "two"]);
    w.phone.follow(&w.server).unwrap();
    let mut forged = Forged::of(&w.phone.make(Edit::NewMain));
    forged.set_main(forged.link.epoch, &[3; 32]);
    let change = forged.sign(&w.phone.keys.signing, None);
    w.server.apply(&change).unwrap();

    w.mac.follow(&w.server).unwrap();
    w.tablet.follow(&w.server).unwrap();
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    assert_eq!(session.read(&w.phone.list).unwrap(), ["one", "two"]);
    assert_eq!(
        session.read(&w.mac.list),
        Ok(vec!["one".into(), "two".into()])
    );
}

/// What a new start is for: it works from any list, also with a full one, and
/// the new VPS goes on with a session of the old one.
#[test]
fn a_new_start_goes_on_with_a_session() {
    let mut w = World::new();
    let mut session = Session::new(&w.vps, &["one"]);
    let vps = w.vps.id().clone();
    let fake = phone_puts_a_machine_there(&mut w, &vps);
    w.mac.follow(&w.server).unwrap();
    let mut server = start_again(&mut w.mac, &w.words).unwrap();
    assert_eq!(server.role(fake.signer()), None);
    let new = pair_again(&mut w.mac, &mut server, &vps);
    session.go_on(&new).unwrap();
    session.write(&new, &["two"]);
    let watch = w.mac.pair(&mut server, Who::Device, "watch");
    assert_eq!(session.read(&watch.list).unwrap(), ["one", "two"]);
    let (_, again) = somebody("again");
    let mut again = again;
    again.device = fake.known.device;
    let edit = Edit::Add(Who::Machine, &again);
    let back = w.mac.list.change(&w.mac.keys.signing, edit);
    assert_eq!(back, Err(CannotLock::AlreadyKnown));
}
