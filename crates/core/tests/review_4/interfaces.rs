//! Things that the later server, daemon and app can do wrong without an error,
//! and texts that say something untrue.

use essorun_core::{
    CannotLock, Refused,
    api::Moment,
    command::{NotSaved, SeenCommands, SeenInMemory},
    devices::{DeviceList, Edit, Kind as Who},
    id::Id,
    members::{LetIn, Role, ServerState},
    recovery::RecoveryKey,
};

use crate::{
    tools::{NOW, command, obeys},
    world::{World, somebody},
};

const MINUTE: i64 = 60 * 1000;
const YEAR: i64 = 365 * 24 * 60 * MINUTE;

/// "Save it before you do anything with it", and then the app stops, before the
/// user saw that the phone added somebody.
#[test]
fn a_change_is_still_shown_after_a_crash() {
    let mut w = World::new();
    let thief = somebody("thief").1;
    w.phone
        .change(&mut w.server, Edit::Add(Who::Device, &thief));
    let news = w.mac.follow(&w.server).unwrap();
    assert_eq!(news.changes.len(), 1);
    // The list was saved, and the app starts again.
    let saved = w.mac.list.to_secret_bytes();
    w.mac.list = DeviceList::from_own_database(&saved).unwrap();
    let news = w.mac.follow(&w.server).unwrap();
    assert_eq!(news.changes.len(), 1, "nobody ever hears of the thief");
}

/// The machine was off. First the phone was removed, and then the machine. It
/// learns only the second thing, and keeps a list with the phone in it.
#[test]
fn a_removed_machine_does_not_obey_a_removed_phone() {
    let mut w = World::new();
    let (phone, vps) = (w.phone.signer(), w.vps.signer());
    w.mac.remove(&mut w.server, phone);
    w.mac.remove(&mut w.server, vps);
    let removed = w.vps.follow(&w.server);
    assert!(matches!(removed, Err(Refused::Removed(_))));
    let saved = w.vps.list.to_secret_bytes();
    w.vps.list = DeviceList::from_own_database(&saved).unwrap();
    assert!(obeys(&w.vps, &w.phone).is_err(), "it still obeys the phone");
}

/// Somebody found the words. "All devices show it."
#[test]
fn everybody_hears_that_somebody_used_the_words() {
    let mut w = World::new();
    // The Mac works on a change while the finder is let in.
    let change = w.mac.make(Edit::Refresh);
    let who = LetIn {
        id: Id::random(),
        signer: somebody("finder").1.device.signer,
    };
    let let_in = w.server.ask_to_be_let_in(&w.words, &who).unwrap();
    w.server.let_in(&let_in).unwrap();
    assert_eq!(w.server.role(who.signer), Some(Role::LetIn(&who.id)));
    // It reads everything now.
    w.server.apply(&change.to_bytes()).unwrap();
    let mut heard = 0;
    for person in [&mut w.mac, &mut w.phone, &mut w.tablet, &mut w.vps] {
        let news = person.follow(&w.server).unwrap();
        heard += usize::from(news.let_in.is_some());
    }
    assert_eq!(heard, 4, "nobody hears of it");
}

/// The disk was full for a moment.
struct FullOnce(bool, SeenInMemory);

impl SeenCommands for FullOnce {
    fn remember(&mut self, command: &Id, until: Moment) -> Result<bool, NotSaved> {
        if std::mem::take(&mut self.0) {
            return Err(NotSaved);
        }
        self.1.remember(command, until)
    }
}

/// "Each id counts once, also when the machine refuses the command." The user
/// was told that it does not run, and the server sends it again.
#[test]
fn a_command_that_could_not_be_saved_does_not_run_later() {
    let w = World::new();
    let order = command(&w.mac, &w.vps, NOW);
    let locked = order.lock(&w.mac.keys.signing, &w.mac.list).unwrap();
    let seen = &mut FullOnce(true, SeenInMemory::default());
    let mut run = |now| locked.open(&w.vps.keys, w.vps.id(), &w.vps.list, now, seen);
    assert!(matches!(run(NOW), Err(Refused::NotSaved(_))));
    let later = Moment(NOW.0 + 9 * MINUTE);
    assert!(run(later).is_err(), "it runs 9 minutes later");
}

/// An old tablet has a clock that is 5 years ahead. The machine refuses its
/// command, and remembers it. Then the clock of the machine is wrong for a
/// moment too, and it forgets what is old.
#[test]
fn a_wrong_clock_does_not_lock_everybody_out_for_years() {
    let w = World::new();
    let seen = &mut SeenInMemory::default();
    let mut send = |from: &crate::world::Person, sent: i64, now: i64| {
        let order = command(from, &w.vps, Moment(sent));
        let locked = order.lock(&from.keys.signing, &from.list).unwrap();
        let run = locked.open(&w.vps.keys, w.vps.id(), &w.vps.list, Moment(now), seen);
        seen.forget_old(Moment(now));
        run.map(drop)
    };
    let refused = send(&w.tablet, NOW.0 + 5 * YEAR, NOW.0);
    assert!(matches!(refused, Err(Refused::FromTheFuture(_))));
    let refused = send(&w.mac, NOW.0, NOW.0 + 6 * YEAR);
    assert!(matches!(refused, Err(Refused::TooOld(_))));
    // Both clocks are right again.
    let later = NOW.0 + 60 * MINUTE;
    assert_eq!(send(&w.mac, later, later), Ok(()));
}

/// The VPS lost its keys and is paired again, with its old id and new keys, as
/// the app said. The old one is still in the list.
#[test]
fn a_used_id_is_not_reported_as_old_keys() {
    let w = World::new();
    let (_, mut again) = somebody("vps");
    again.id = w.vps.id().clone();
    for edit in [Edit::Add(Who::Machine, &again), Edit::Replace(&again)] {
        let refused = w.mac.list.change(&w.mac.keys.signing, edit).unwrap_err();
        println!("{refused}");
        assert_ne!(
            refused,
            CannotLock::AlreadyKnown,
            "new keys do not help here"
        );
    }
}

/// `offer.known()` leaves the kind out. So a daemon can get the main key.
#[test]
fn a_machine_cannot_be_added_as_a_device_by_mistake() {
    use essorun_core::pairing::{Offer, PairingCode};
    let w = World::new();
    let (keys, new) = somebody("pi");
    let offer = Offer {
        id: new.id,
        device: new.device,
        kind: Who::Machine,
        name: new.name,
    };
    let code = PairingCode::random();
    let locked = offer.lock(&code).unwrap();
    let offer = Offer::open(&code, Who::Machine, &locked).unwrap();
    let known = offer.user_agreed().known();
    let made = w
        .mac
        .list
        .change(&w.mac.keys.signing, Edit::Add(Who::Device, &known));
    let letter = made
        .as_ref()
        .ok()
        .and_then(|c| c.letter_for(known.device.signer));
    let opened = letter.map(|letter| keys.lock.open(crate::forge::LETTER, letter));
    assert!(!matches!(opened, Some(Ok(_))), "it has the main key");
}

/// `Debug` often ends up in a log. The names are private.
#[test]
fn a_list_does_not_show_names_in_a_log() {
    let w = World::new();
    let shown = format!("{:?}", w.mac.list);
    assert!(!shown.contains("tablet"));
}

/// The server must tell a removed device that it was removed, and a stranger
/// nothing. It has the same answer for both.
#[test]
fn a_server_can_tell_a_removed_device_from_a_stranger() {
    let mut w = World::new();
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    let stranger = somebody("stranger").1.device.signer;
    let ask = |server: &ServerState, who| {
        let view = server.view(who, 0);
        (server.role(who).is_some(), view.links.len())
    };
    assert_ne!(ask(&w.server, phone), ask(&w.server, stranger));
}

/// "Zeros in the first link", says the table. Nobody checks it.
#[test]
fn a_first_link_names_no_link_before_it() {
    let (keys, known) = somebody("mac");
    let words = RecoveryKey::random();
    let start = DeviceList::start(&known, &keys.signing, &words).unwrap();
    let mut forged = crate::forge::Forged::of(&start);
    assert_eq!(forged.link.before, [0; 32]);
    forged.link.before = [5; 32];
    let start = forged.sign(&keys.signing, Some(&words));
    assert!(ServerState::start(&start).is_err());
}
