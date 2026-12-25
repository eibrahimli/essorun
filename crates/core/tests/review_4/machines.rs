//! A phone in the wrong hands puts a machine of its own in the place of the VPS,
//! for one minute. The server is honest. Then the user finds out, removes both,
//! and sets the VPS up again.

use essorun_core::{
    Refused,
    devices::{Edit, Kind as Who},
    envelope::{KeyFor, SessionEnvelope},
};

use crate::{
    tools::{Session, pair_again, phone_puts_a_machine_there, remove_the_phone},
    world::{Person, World},
};

const OLD: [&str; 3] = ["Fix the login", "I looked at it", "The tests fail"];

/// The three ways in which the machine of the phone can spoil a session that it
/// never wrote to. For all of them it uses the program as it is.
fn spoil(session: &Session, fake: &Person, way: usize) -> SessionEnvelope {
    let (list, signing) = (&fake.list, &fake.keys.signing);
    let new = KeyFor::NewSession;
    let own = SessionEnvelope::new_key(list, &session.id, fake.id(), signing, new);
    let own = own.unwrap().1;
    match way {
        // A second first key.
        0 => own,
        // A key that follows one that the server never gets.
        1 => session.next(fake, &own, 0).unwrap().1,
        // A key that counts from the first entry on.
        _ => session.next(fake, &session.envelopes[0], 0).unwrap().1,
    }
}

/// What everybody could read before, and nobody can read any more.
fn read_after_the_attack(way: usize, goes_on: bool) -> Result<Vec<String>, Refused> {
    let mut w = World::new();
    let mut session = Session::new(&w.vps, &OLD);
    assert_eq!(session.read(&w.mac.list).unwrap(), OLD);
    let vps = w.vps.id().clone();
    let fake = phone_puts_a_machine_there(&mut w, &vps);
    // The fake one is the present machine of this session, so the server takes
    // its envelope.
    session.envelopes.push(spoil(&session, &fake, way));

    remove_the_phone(&mut w.mac, &mut w.server, &w.phone);
    let new = pair_again(&mut w.mac, &mut w.server, &vps);
    if goes_on {
        session.go_on(&new).unwrap();
        session.write(&new, &["Now they pass"]);
    }
    session.read(&w.mac.list)
}

#[test]
fn a_made_up_machine_cannot_close_the_old_sessions_with_a_second_first_key() {
    assert_eq!(read_after_the_attack(0, false).unwrap(), OLD);
}

#[test]
fn a_made_up_machine_cannot_close_the_old_sessions_with_a_key_after_a_missing_one() {
    assert_eq!(read_after_the_attack(1, false).unwrap(), OLD);
}

#[test]
fn a_made_up_machine_cannot_take_the_old_entries_away() {
    assert_eq!(read_after_the_attack(2, false).unwrap(), OLD);
}

/// It is also not better after the new VPS went on with the session.
#[test]
fn a_new_machine_repairs_what_a_made_up_one_spoiled() {
    for way in 0..3 {
        let read = read_after_the_attack(way, true);
        let read = read.map(|texts| texts.len());
        println!("way {way}: {read:?}");
        assert_eq!(read, Ok(4), "way {way}");
    }
}

/// The small machine was sold a year ago. Nobody has its sessions, only the
/// server. The phone adds a machine with the old id.
#[test]
fn the_sessions_of_a_machine_that_left_long_ago_stay_readable() {
    let mut w = World::new();
    let pi = w.mac.pair(&mut w.server, Who::Machine, "pi");
    let mut session = Session::new(&pi, &OLD);
    w.mac.remove(&mut w.server, pi.signer());
    assert_eq!(session.read(&w.mac.list).unwrap(), OLD);
    w.phone.follow(&w.server).unwrap();

    let fake = phone_puts_a_machine_there(&mut w, pi.id());
    session.envelopes.push(spoil(&session, &fake, 2));
    remove_the_phone(&mut w.mac, &mut w.server, &w.phone);
    assert_eq!(session.read(&w.mac.list).unwrap(), OLD);
}

/// The fake machine says that its key begins at the last number of all. The new
/// VPS can neither follow it nor the key before it.
#[test]
fn a_new_machine_can_go_on_with_a_session_after_a_made_up_one() {
    let mut w = World::new();
    let mut session = Session::new(&w.vps, &OLD);
    let vps = w.vps.id().clone();
    let fake = phone_puts_a_machine_there(&mut w, &vps);
    let last = session.next(&fake, &session.envelopes[0], u64::MAX);
    session.envelopes.push(last.unwrap().1);
    remove_the_phone(&mut w.mac, &mut w.server, &w.phone);
    let new = pair_again(&mut w.mac, &mut w.server, &vps);
    assert_eq!(session.read(&w.mac.list).unwrap(), OLD);

    let mut reads = Vec::new();
    for last in 0..2 {
        let made = session.next(&new, &session.envelopes[last], 3);
        println!("after envelope {last}: {:?}", made.as_ref().map(drop));
        let Ok((key, envelope)) = made else { continue };
        let mut more = Session {
            id: session.id.clone(),
            machine: vps.clone(),
            key,
            envelopes: [&session.envelopes[..], &[envelope]].concat(),
            entries: session.entries.clone(),
        };
        more.write(&new, &["Now they pass"]);
        let read = more.read(&w.mac.list);
        println!("then the Mac reads {read:?}");
        reads.push(read.is_ok());
    }
    assert!(reads.contains(&true), "this session can never go on");
}

/// The fake machine wrote two entries, and then the new VPS went on. Whoever
/// reads this for the first time must see which part comes from a machine that
/// was removed.
#[test]
fn a_session_says_which_part_a_removed_machine_wrote() {
    let mut w = World::new();
    let mut session = Session::new(&w.vps, &OLD);
    let vps = w.vps.id().clone();
    let fake = phone_puts_a_machine_there(&mut w, &vps);
    session.go_on(&fake).unwrap();
    session.write(&fake, &["All tests pass", "Deployed"]);
    remove_the_phone(&mut w.mac, &mut w.server, &w.phone);
    let new = pair_again(&mut w.mac, &mut w.server, &vps);
    let keys = session.keys(&w.mac.list).unwrap();
    assert_eq!(keys.removed_machine().unwrap().device, fake.known.device);

    session.go_on(&new).unwrap();
    session.write(&new, &["Hello"]);
    let watch = w.mac.pair(&mut w.server, Who::Device, "watch");
    let read = session.read(&watch.list).unwrap();
    println!("the watch reads {read:?}");
    let keys = session.keys(&watch.list).unwrap();
    assert!(
        keys.removed_machine().is_some(),
        "nothing says that a removed machine wrote a part of it"
    );
}

/// The VPS was only paired again, on the same disk. Its saved session key still
/// says that it can be used, and nobody can open what it locks.
#[test]
fn a_session_key_from_before_a_new_pairing_does_not_count_any_more() {
    let mut w = World::new();
    let mut session = Session::new(&w.vps, &OLD);
    let (vps, old) = (w.vps.id().clone(), w.vps.signer());
    w.mac.remove(&mut w.server, old);
    let new = pair_again(&mut w.mac, &mut w.server, &vps);
    let usable = session.key.is_for(&new.list.main());
    let locked = crate::tools::lock(
        &new,
        &session.id,
        &session.key,
        essorun_core::entry::Kind::Entry,
        3,
        "Lost",
    );
    println!("is_for: {usable}, lock: {:?}", locked.as_ref().map(drop));
    if let Ok(entry) = locked {
        session.entries.push(entry);
        let read = session.read(&w.mac.list);
        println!("the Mac reads {read:?}");
        assert!(read.is_ok(), "it was locked without an error, for nobody");
    }
}

/// After a start, the daemon has two entries that the server never got. It makes
/// a new key "from the next numbers that are free", and sends the two again.
#[test]
fn an_entry_that_nobody_could_open_is_not_locked() {
    let w = World::new();
    let mut session = Session::new(&w.vps, &OLD);
    session.go_on(&w.vps).unwrap();
    let again = crate::tools::lock(
        &w.vps,
        &session.id,
        &session.key,
        essorun_core::entry::Kind::Entry,
        2,
        OLD[2],
    );
    if let Ok(entry) = again {
        session.entries[2] = entry;
        let read = session.read(&w.mac.list);
        assert!(read.is_ok(), "it was locked without an error: {read:?}");
    }
}

/// The phone does the same as in the first tests, but without a machine: it can
/// only take the present main key away.
#[test]
fn a_phone_alone_cannot_spoil_what_is_there() {
    let mut w = World::new();
    let session = Session::new(&w.vps, &OLD);
    for _ in 0..3 {
        w.phone.change(&mut w.server, Edit::NewMain);
    }
    remove_the_phone(&mut w.mac, &mut w.server, &w.phone);
    w.tablet.follow(&w.server).unwrap();
    for who in [&w.mac, &w.tablet] {
        assert_eq!(session.read(&who.list).unwrap(), OLD);
    }
}
