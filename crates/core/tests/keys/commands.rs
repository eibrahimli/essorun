//! Orders for a machine. The rest is in the tests next to the code.

use essorun_core::{
    CannotLock, Refused,
    api::{Moment, Reply, Request},
    command::{Answer, Command, LockedCommand, SeenInMemory},
    devices::{DeviceList, Edit, Kind},
    id::Id,
};

use crate::{
    sessions::Session,
    world::{Person, World},
};

pub const NOW: Moment = Moment(1_800_000_000_000);

pub fn order(from: &Person, to: &Person) -> (Id, LockedCommand) {
    let command = Command {
        id: Id::random(),
        from: from.signer(),
        to: to.id().clone(),
        sent: NOW,
        request: Request::Status,
    };
    let locked = command.lock(&from.keys.signing, &from.list).unwrap();
    (command.id, locked)
}

pub fn run(
    on: &Person,
    order: &LockedCommand,
    now: Moment,
    seen: &mut SeenInMemory,
) -> Result<Command, Refused> {
    order.open(&on.keys, on.id(), &on.list, now, seen)
}

pub fn runs(from: &Person, on: &Person) -> Result<Command, Refused> {
    let order = order(from, on).1;
    run(on, &order, NOW, &mut SeenInMemory::default())
}

/// Review 3, fault 9. The machine starts again at night. The job of 07:15 can
/// write, and a command counts.
#[test]
fn a_daemon_goes_on_after_a_restart_with_nobody_near() {
    let mut w = World::new();
    w.vps.list = DeviceList::from_own_database(&w.vps.list.to_secret_bytes()).unwrap();
    assert!(runs(&w.mac, &w.vps).is_ok());
    let session = Session::new(&w.vps, b"the job of 07:15");
    assert_eq!(session.read(&w.mac), Ok(b"the job of 07:15".to_vec()));
}

/// Review 3, fault 10, and old fault 16. Nothing vouches for a machine from a
/// backup. It is like a machine that did not hear of the removal yet, until the
/// server shows it the links that it had already.
#[test]
fn a_daemon_from_a_backup_hears_of_the_removal_again() {
    let mut w = World::new();
    let backup = w.vps.list.to_secret_bytes();
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    w.vps.follow(&w.server).unwrap();
    assert_eq!(runs(&w.phone, &w.vps), Err(Refused::UnknownDevice));
    w.vps.list = DeviceList::from_own_database(&backup).unwrap();
    assert!(runs(&w.phone, &w.vps).is_ok(), "nobody can prevent this");
    // An honest device notices it, and does not just believe it.
    assert!(matches!(runs(&w.mac, &w.vps), Err(Refused::OtherList(..))));
    let news = w.vps.follow(&w.server).unwrap();
    assert_eq!(news.changes.len(), 1);
    assert_eq!(runs(&w.phone, &w.vps), Err(Refused::UnknownDevice));
    assert!(runs(&w.mac, &w.vps).is_ok());
}

/// Review 3, fault 17. The Mac has a newer list, so the machine refuses. The
/// server keeps the command, and sends it again when the machine has the list.
#[test]
fn a_command_that_was_refused_does_not_run_later() {
    let mut w = World::new();
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    let (id, locked) = order(&w.mac, &w.vps);
    let seen = &mut SeenInMemory::default();
    let refused = run(&w.vps, &locked, NOW, seen).unwrap_err();
    let own = w.vps.list.members().name();
    assert!(matches!(&refused, Refused::OtherList(_, name) if *name == own));
    assert_eq!(refused.sender().unwrap().command, id);
    w.vps.follow(&w.server).unwrap();
    let later = Moment(NOW.0 + 9 * 60 * 1000);
    let again = run(&w.vps, &locked, later, seen);
    assert!(matches!(again, Err(Refused::Repeated(_))));
    // The device makes a new one.
    assert!(run(&w.vps, &order(&w.mac, &w.vps).1, later, seen).is_ok());
}

/// Attack h17, and an answer for somebody who was removed.
#[test]
fn a_command_counts_once_and_only_while_the_sender_is_there() {
    let mut w = World::new();
    let (id, locked) = order(&w.phone, &w.vps);
    let seen = &mut SeenInMemory::default();
    assert!(run(&w.vps, &locked, NOW, seen).is_ok());
    let again = run(&w.vps, &locked, NOW, seen);
    assert!(matches!(again, Err(Refused::Repeated(_))));
    let answer = Answer {
        command: id.clone(),
        reply: Reply::Done,
    };
    let lock = |vps: &Person| answer.lock(&vps.keys.signing, &vps.list, w.phone.signer());
    let locked_answer = lock(&w.vps).unwrap();
    let read = locked_answer.open(&w.phone.keys.lock, &w.phone.list, w.vps.id(), &id);
    assert_eq!(read, Ok(answer.clone()));

    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    w.vps.follow(&w.server).unwrap();
    // It still follows a session, and asked for that before.
    let refused = answer.lock(&w.vps.keys.signing, &w.vps.list, phone);
    assert_eq!(refused, Err(CannotLock::NotInList));
    let late = order(&w.phone, &w.vps).1;
    let late = run(&w.vps, &late, NOW, seen);
    assert_eq!(late, Err(Refused::UnknownDevice));
    let again = run(&w.vps, &locked, NOW, seen);
    assert_eq!(again, Err(Refused::UnknownDevice));
}

/// A device that was off has an older list. Its orders count, as long as it is
/// in the list of the machine.
#[test]
fn an_order_with_an_older_list_counts() {
    let mut w = World::new();
    w.mac.change(&mut w.server, Edit::NewMain);
    w.vps.follow(&w.server).unwrap();
    assert!(runs(&w.tablet, &w.vps).is_ok());
    // But not from a branch that the machine does not have.
    let mut other = World::new();
    let pi = other.mac.pair(&mut other.server, Kind::Machine, "pi");
    let from = &other.mac;
    let locked = order(from, &pi).1;
    let refused = run(&w.vps, &locked, NOW, &mut SeenInMemory::default());
    assert_eq!(refused, Err(Refused::OtherMachine));
    let mut branch = w.server.clone();
    w.mac.change(&mut w.server, Edit::NewMain);
    w.vps.follow(&w.server).unwrap();
    w.tablet.follow(&branch).unwrap();
    w.tablet.change(&mut branch, Edit::NewMain);
    let refused = runs(&w.tablet, &w.vps);
    assert!(matches!(refused, Err(Refused::OtherList(..))));
}

/// Attack h08.
#[test]
fn unknown_or_incomplete_requests_are_refused() {
    for json in [
        r#"{"status":{"x":1}}"#,
        r#"{"status":null,"projects":null}"#,
        r#"{"say":{"session":"0123456789abcdef","text":"a"}}"#,
    ] {
        assert!(serde_json::from_str::<Request>(json).is_err());
    }
}
