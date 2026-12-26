//! Orders for a machine. The rest is in the tests next to the code.

use essorun_core::{
    CannotLock, Refused,
    api::{Moment, Reply, Request},
    command::{Answer, Command, LockedCommand, NotSaved, SeenCommands, SeenInMemory},
    devices::{DeviceList, Edit, Kind},
    id::Id,
    keys::{DeviceKeys, Signer},
    sign::Label,
};

use crate::{
    sessions::Session,
    world::{Person, World},
};

pub const NOW: Moment = Moment(1_800_000_000_000);

const MINUTE: i64 = 60 * 1000;

pub fn order(from: &Person, to: &Person) -> (Id, LockedCommand) {
    order_at(from, to, NOW)
}

fn order_at(from: &Person, to: &Person, sent: Moment) -> (Id, LockedCommand) {
    let command = Command {
        id: Id::random(),
        from: from.signer(),
        to: to.id().clone(),
        sent,
        request: Request::Status,
    };
    let locked = command.lock(&from.keys.signing, &from.list).unwrap();
    (command.id, locked)
}

/// Does this machine do what the owner of these keys says? It has a changed
/// program, and knows everything that the server knows.
pub fn obeys(machine: &Person, by: &DeviceKeys) -> Result<Command, Refused> {
    let label = Label::new("essorun/command/1");
    let receiver = machine.known.device.receiver;
    let (order, id) = (Id::random(), machine.id().as_str().as_bytes());
    let content = [
        order.as_str().as_bytes(),
        id,
        &NOW.0.to_be_bytes(),
        &machine.list.members().name().to_bytes(),
        br#""status""#,
    ];
    let content = content.concat();
    let signed = [&receiver.to_bytes()[..], &content].concat();
    let signature = by.signing.sign(label, &signed).to_bytes();
    let signer = by.signing.signer().to_bytes();
    let letter = [&signer[..], &signature, &content].concat();
    let letter = receiver.lock(label, &letter).unwrap();
    let order = LockedCommand::from_bytes(&[&[1], id, &letter].concat());
    run(machine, &order.unwrap(), NOW, &mut SeenInMemory::default())
}

pub fn run(
    on: &Person,
    order: &LockedCommand,
    now: Moment,
    seen: &mut impl SeenCommands,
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
    let session = Session::new(&w.vps, &["the job of 07:15"]);
    assert_eq!(session.read(&w.mac.list).unwrap(), ["the job of 07:15"]);
}

/// Review 4, fault 11. The machine was off. First the phone was removed, and then
/// the machine. It obeys nobody any more, also after a restart, and also when a
/// bad server passes on what an old device sends.
#[test]
fn a_removed_machine_obeys_nobody() {
    let mut w = World::new();
    let (phone, vps) = (w.phone.signer(), w.vps.signer());
    let [of_phone, of_tablet] = [&w.phone, &w.tablet].map(|who| order(who, &w.vps).1);
    w.mac.remove(&mut w.server, phone);
    w.mac.remove(&mut w.server, vps);
    let news = w.vps.follow(&w.server).unwrap();
    assert_eq!(news.removed_by, Some(w.mac.signer()));
    assert_eq!(news.changes.len(), 2);
    for _ in 0..2 {
        for order in [&of_phone, &of_tablet] {
            let seen = &mut SeenInMemory::default();
            assert_eq!(run(&w.vps, order, NOW, seen), Err(Refused::Removed));
        }
        for by in [&w.mac, &w.phone, &w.tablet] {
            assert_eq!(obeys(&w.vps, &by.keys), Err(Refused::Removed));
        }
        let saved = w.vps.list.to_secret_bytes();
        w.vps.list = DeviceList::from_own_database(&saved).unwrap();
    }
    let answer = Answer {
        command: Id::random(),
        reply: Reply::Done,
    };
    let tablet = w.tablet.signer();
    let refused = answer.lock(&w.vps.keys.signing, &w.vps.list, tablet);
    assert_eq!(refused, Err(CannotLock::OtherSigner));
}

/// Review 4, fault 14. An old tablet has a clock that is 5 years ahead, and the
/// clock of the machine is wrong for a moment too, maybe in the same way. After
/// that, everybody else can still give orders, and the old ones never run.
#[test]
fn a_wrong_clock_makes_no_machine_deaf() {
    let w = World::new();
    let year = 365 * 24 * 60 * MINUTE;
    for own_clock in [0, 4, 5, 6] {
        let seen = &mut SeenInMemory::default();
        let far = Moment(NOW.0 + 5 * year);
        let (id, early) = order_at(&w.tablet, &w.vps, far);
        let (_, late) = order_at(&w.mac, &w.vps, NOW);
        let read = run(&w.vps, &early, Moment(NOW.0 + own_clock * year), seen);
        match read {
            Ok(_) => assert_eq!(own_clock, 5),
            Err(refused) => assert_eq!(refused.sender().unwrap().command, id),
        }
        let refused = run(&w.vps, &late, Moment(NOW.0 + 6 * year), seen);
        assert!(matches!(refused, Err(Refused::TooOld(_))));
        // Both clocks are right again.
        let soon = Moment(NOW.0 + MINUTE);
        assert!(run(&w.vps, &order_at(&w.mac, &w.vps, soon).1, soon, seen).is_ok());
        for (order, now) in [(&late, NOW), (&early, far)] {
            let again = run(&w.vps, order, now, seen);
            assert!(matches!(again, Err(Refused::Repeated(_))));
        }
    }
}

/// Review 4, fault 12. The disk was full. The daemon does what the comment of
/// [`SeenCommands`] says: it keeps the id in memory.
#[test]
fn a_command_that_could_not_be_saved_does_not_run_later() {
    struct FullDisk(SeenInMemory);
    impl SeenCommands for FullDisk {
        fn remember(&mut self, id: &Id, from: Signer) -> Result<bool, NotSaved> {
            match self.0.remember(id, from)? {
                true => Err(NotSaved),
                false => Ok(false),
            }
        }
    }
    let w = World::new();
    let (_, locked) = order(&w.mac, &w.vps);
    let mut disk = FullDisk(SeenInMemory::default());
    let refused = run(&w.vps, &locked, NOW, &mut disk);
    assert!(matches!(refused, Err(Refused::NotSaved(_))));
    // There is space again, and the server sends it once more.
    let later = Moment(NOW.0 + 9 * MINUTE);
    let again = run(&w.vps, &locked, later, &mut disk.0);
    assert!(matches!(again, Err(Refused::Repeated(_))));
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
    assert_eq!(obeys(&w.vps, &w.phone.keys), Err(Refused::UnknownDevice));
    assert!(obeys(&w.vps, &w.mac.keys).is_ok());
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
