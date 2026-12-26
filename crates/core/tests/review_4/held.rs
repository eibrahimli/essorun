//! Attacks and accidents that did no harm.

use essorun_core::{
    CannotLock, Refused,
    devices::{DeviceList, Edit, Kind as Who, Parts},
    envelope::{KeyFor, SessionEnvelope},
    keys::{DeviceKeys, MainPublic, Signer},
    members::{Role, ServerState, ServerView},
    recovery::RecoveryKey,
};

use crate::{
    forge::{Forged, LETTER, main_secret, private},
    tools::{Session, obeys, remove_the_phone},
    world::{Person, World},
};

/// A laptop was removed long ago and knows an older main key. The phone makes
/// this key the present one again.
#[test]
fn an_older_main_key_that_comes_back_goes_with_the_phone() {
    let mut w = World::new();
    let laptop = w.mac.pair(&mut w.server, Who::Device, "laptop");
    let old = main_secret(&laptop.list);
    w.mac.remove(&mut w.server, laptop.signer());
    w.phone.follow(&w.server).unwrap();
    let mut forged = Forged::of(&w.phone.make(Edit::NewMain));
    forged.set_main(forged.link.epoch, &old);
    let change = forged.sign(&w.phone.keys.signing, None);
    w.server.apply(&change).unwrap();
    assert_eq!(w.mac.follow(&w.server).unwrap().parts, Parts::Good);
    assert_eq!(main_secret(&w.mac.list), old);
    // Two main keys with the same secret have two names.
    let names = private(&w.mac.list).keys;
    let same = names.iter().filter(|(_, key)| *key == old);
    assert_eq!(same.count(), 2);

    remove_the_phone(&mut w.mac, &mut w.server, &w.phone);
    w.vps.follow(&w.server).unwrap();
    let session = Session::new(&w.vps, &["new"]);
    assert_ne!(main_secret(&w.mac.list), old);
    assert_eq!(session.read(&laptop.list), Err(Refused::KeyMissing));
    assert_eq!(session.read(&w.mac.list).unwrap(), ["new"]);
}

/// The phone makes the keys of a removed laptop the new "words". Then the laptop
/// may read, until the phone goes.
#[test]
fn a_removed_device_does_not_stay_as_the_words() {
    let mut w = World::new();
    let laptop = w.mac.pair(&mut w.server, Who::Device, "laptop");
    w.mac.remove(&mut w.server, laptop.signer());
    w.phone.follow(&w.server).unwrap();
    let mut forged = Forged::of(&w.phone.make(Edit::NewMain));
    let device = laptop.known.device;
    forged.link.words = device.signer.to_bytes();
    forged.link.words_receiver = device.receiver.to_bytes();
    forged.link.words_by = w.phone.signer().to_bytes();
    forged.words_letter = device
        .receiver
        .lock(LETTER, &main_secret(&w.phone.list))
        .unwrap();
    forged.fit();
    let signing = (&w.phone.keys.signing, Some(&laptop.keys.signing));
    let link = forged.link.sign(signing.0, signing.1);
    w.server.apply(&forged.write(&link)).unwrap();
    assert_eq!(w.server.role(laptop.signer()), Some(Role::Words));

    let news = w.mac.follow(&w.server).unwrap();
    assert!(news.changes[0].new_words);
    let words = RecoveryKey::random();
    let edit = |words| Edit::Remove {
        signers: std::slice::from_ref(&w.phone.known.device.signer),
        words,
    };
    let without = w.mac.list.change(&w.mac.keys.signing, edit(None));
    assert!(without.is_err());
    let change = w.mac.make(edit(Some(&words)));
    w.server.apply(&change.to_bytes()).unwrap();
    assert_eq!(w.server.role(laptop.signer()), None);
    let letters = Forged::of(&change);
    for letter in letters.letters.iter().chain([&letters.words_letter]) {
        assert!(laptop.keys.lock.open(LETTER, letter).is_err());
    }
}

/// A new device or machine is paired after the phone was removed. The server
/// shows it a branch of the phone from before.
#[test]
fn a_new_member_cannot_be_shown_a_branch_with_a_removed_phone() {
    use essorun_core::pairing::{Offer, PairingCode, Welcome};
    let mut w = World::new();
    let mut branch = w.server.clone();
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    for kind in [Who::Device, Who::Machine] {
        let (keys, new) = crate::world::somebody("new");
        w.mac.change(&mut w.server, Edit::Add(kind, &new));
        // The phone adds the same one in its own branch.
        w.phone.follow(&branch).unwrap();
        w.phone.change(&mut branch, Edit::Add(kind, &new));
        let offer = Offer {
            id: new.id,
            device: new.device,
            kind,
            name: new.name,
        };
        let code = PairingCode::random();
        let locked = Welcome::lock(&w.mac.list, &code, &offer).unwrap();
        let join = |view: &ServerView<'_>| {
            let welcome = Welcome::open(&code, &offer, &locked).unwrap();
            welcome.user_agreed().join(&keys, view).map(|f| f.list)
        };
        let me = new.device.signer;
        let refused = join(&branch.view(me, 0));
        assert_eq!(refused, Err(Refused::OtherMembers));
        // Both branches in one answer.
        let mut mixed = branch.view(me, 0);
        mixed.links.extend(w.server.view(me, 4).links);
        assert_eq!(join(&mixed), Err(Refused::OtherMembers));
        let mut mixed = w.server.view(me, 0);
        mixed.links.extend(branch.view(me, 4).links);
        assert_eq!(join(&mixed), Err(Refused::OtherMembers));
        assert_eq!(
            &join(&w.server.view(me, 0)).unwrap().links(),
            &w.mac.list.links()
        );
    }
}

/// A let-in that was saved with an old server state counts there again, and
/// ends with the repair.
#[test]
fn an_old_guest_does_not_survive_a_repaired_server() {
    let mut w = World::new();
    let who = essorun_core::members::LetIn {
        id: essorun_core::id::Id::random(),
        signer: DeviceKeys::random().id().signer,
    };
    let let_in = w.server.ask_to_be_let_in(&w.words, &who).unwrap();
    w.server.let_in(&let_in).unwrap();
    let backup = w.server.to_bytes();
    let words = RecoveryKey::random();
    w.mac.change(&mut w.server, Edit::NewWords(&words));
    w.server = ServerState::from_bytes(&backup).unwrap();
    assert!(w.server.role(who.signer).is_some());
    let change = w.mac.make(Edit::Refresh).to_bytes();
    w.server.catch_up(&w.mac.list.links(), &change).unwrap();
    assert_eq!(w.server.role(who.signer), None);
    assert_eq!(w.server.let_in(&let_in), Err(Refused::BadSignature));
}

struct Dice(u64);

impl Dice {
    /// SplitMix64, so that each game is the same every time.
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((x ^ (x >> 31)) % sides as u64) as usize
    }
}

/// Only honest devices: three devices and a VPS that is replaced now and then.
/// Answers of the server get lost, everybody stops at any time, two change the
/// list at the same moment, and the server comes back from backups. At the end
/// all of them read everything, and so do the 24 words.
#[test]
fn honest_devices_never_lose_anything_in_random_games() {
    let mut counts = [0; 6];
    for seed in 0..12 {
        println!("game {seed}");
        honest_game(&mut Dice(seed * 7919 + 1), &mut counts);
    }
    println!("changes, lost answers, too late, backups, new machines, sessions: {counts:?}");
    assert!(counts.iter().all(|count| *count > 5));
}

fn restart(list: &mut DeviceList) {
    *list = DeviceList::from_own_database(&list.to_secret_bytes()).unwrap();
}

fn honest_game(dice: &mut Dice, counts: &mut [usize; 6]) {
    let mut w = World::new();
    let mut words = w.words;
    let mut people = [w.mac, w.phone, w.tablet];
    let mut vps = w.vps;
    let mut sessions = vec![Session::new(&vps, &["hello"])];
    let mut backup = w.server.to_bytes();
    let mut added: Vec<Signer> = Vec::new();
    for _ in 0..40 {
        let at = dice.roll(3);
        match dice.roll(10) {
            0..=4 => {
                counts[0] += 1;
                let who = &mut people[at];
                who.follow(&w.server).unwrap();
                let new_words = RecoveryKey::random();
                let new = crate::world::somebody("new").1;
                let last = added.last().copied();
                let last = last.filter(|signer| who.has(*signer));
                let edit = match dice.roll(6) {
                    0 | 1 => Edit::NewMain,
                    2 => Edit::NewWords(&new_words),
                    3 => Edit::Add(Who::Device, &new),
                    4 if last.is_some() => Edit::Remove {
                        signers: std::slice::from_ref(last.as_ref().unwrap()),
                        words: None,
                    },
                    _ => Edit::Refresh,
                };
                let is_new = matches!(edit, Edit::NewWords(_));
                let is_added = matches!(edit, Edit::Add(..));
                let change = who.make(edit).to_bytes();
                if dice.roll(4) == 0 {
                    counts[2] += 1;
                    let other = &mut people[(at + 1) % 3];
                    other.follow(&w.server).unwrap();
                    other.change(&mut w.server, Edit::NewMain);
                    let late = w.server.apply(&change);
                    assert_eq!(late, Err(Refused::OtherMembers));
                    continue;
                }
                w.server.apply(&change).unwrap();
                if is_new {
                    words = new_words;
                }
                if is_added {
                    added.push(new.device.signer);
                }
                match dice.roll(3) {
                    0 => counts[1] += 1,
                    _ => drop(people[at].follow(&w.server).unwrap()),
                }
            }
            5 => restart(&mut people[at].list),
            6 => {
                w.server = ServerState::from_bytes(&w.server.to_bytes()).unwrap();
                vps.follow(&w.server).unwrap();
                restart(&mut vps.list);
            }
            7 => {
                counts[5] += 1;
                sessions.push(Session::new(&vps, &["hello"]));
                let one = dice.roll(sessions.len());
                sessions[one].go_on(&vps).unwrap();
                sessions[one].write(&vps, &["more"]);
            }
            8 => {
                counts[4] += 1;
                let who = &mut people[at];
                who.follow(&w.server).unwrap();
                who.remove(&mut w.server, vps.signer());
                vps = crate::tools::pair_again(who, &mut w.server, vps.id());
            }
            _ if dice.roll(2) == 0 => backup = w.server.to_bytes(),
            _ => {
                counts[3] += 1;
                // Everybody was there before, and the one with the newest list
                // repairs the server.
                for who in &mut people {
                    who.follow(&w.server).unwrap();
                }
                let now = w.server.head().name();
                w.server = ServerState::from_bytes(&backup).unwrap();
                if w.server.head().name() == now {
                    continue;
                }
                let older = people[at].follow(&w.server);
                assert_eq!(older, Err(Refused::Older));
                let change = people[at].make(Edit::Refresh).to_bytes();
                let links = people[at].list.links();
                w.server.catch_up(&links, &change).unwrap();
            }
        }
    }
    for _ in 0..3 {
        for who in &mut people {
            if who.follow(&w.server).unwrap().refresh {
                who.change(&mut w.server, Edit::Refresh);
            }
        }
    }
    vps.follow(&w.server).unwrap();
    let old = w.server.restore(&words).unwrap();
    assert!(old.complete);
    let lists = people.iter().map(|who: &Person| &who.list);
    for list in lists.chain([&old.list]) {
        for session in &sessions {
            assert!(session.read(list).is_ok());
        }
    }
    for who in &people {
        assert_eq!(who.list, people[0].list);
        assert!(obeys(&vps, who).is_ok());
    }
}

/// What a bad server can do alone, without any bad device: it shows the Mac and
/// the tablet only what each of them made itself. No rule can prevent this. Both
/// then say that the other one must be paired again, and nothing is read by
/// anybody else.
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
        let read = who.list.follow(&who.keys, &who.view(server));
        assert_eq!(read, Err(Refused::OtherMembers));
    }
    // The way out: the Mac pairs both again. Its own list has everything.
    let (tablet, vps) = (w.tablet.signer(), w.vps.signer());
    let signers = &[tablet, vps][..];
    let words = None;
    w.mac.change(&mut w.server, Edit::Remove { signers, words });
    w.mac.pair(&mut w.server, Who::Device, "tablet");
    let vps = crate::tools::pair_again(&mut w.mac, &mut w.server, w.vps.id());
    assert!(obeys(&vps, &w.mac).is_ok());
}

/// The server comes back from a backup from before the removal of the phone, and
/// the phone asks first. Then `catch_up` does not work any more. The machine
/// still does not obey the phone, and a new start with the Mac helps.
#[test]
fn after_a_backup_a_removed_phone_can_only_force_a_new_start() {
    let mut w = World::new();
    let backup = w.server.to_bytes();
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    w.vps.follow(&w.server).unwrap();
    let session = Session::new(&w.vps, &["after the removal"]);
    w.server = ServerState::from_bytes(&backup).unwrap();
    assert!(matches!(w.server.role(phone), Some(Role::Device(_))));
    w.phone.change(&mut w.server, Edit::NewMain);
    let change = w.mac.make(Edit::Refresh).to_bytes();
    let repaired = w.server.catch_up(&w.mac.list.links(), &change);
    assert_eq!(repaired, Err(Refused::OtherMembers));
    for who in [&mut w.mac, &mut w.vps] {
        assert_eq!(who.follow(&w.server), Err(Refused::OtherMembers));
    }
    assert!(obeys(&w.vps, &w.phone).is_err());
    assert!(session.read(&w.phone.list).is_err());

    let old = &w.mac.list;
    let (keys, known) = (&w.mac.keys, &w.mac.known);
    let start = old.start_again(known, &keys.signing, &w.words).unwrap();
    let server = ServerState::start(&start.to_bytes()).unwrap();
    let view = server.view(w.mac.signer(), 0);
    let new = DeviceList::started(&start, Some(old), keys, &view).unwrap();
    assert_eq!(session.read(&new.list).unwrap(), ["after the removal"]);
    assert_eq!(server.role(phone), None);
}

/// The phone removes the Mac, and then the tablet makes the newest link. The Mac
/// must not blame the tablet. No test of the builder notices this.
#[test]
fn a_removed_device_hears_who_removed_it_and_not_who_came_later() {
    let mut w = World::new();
    let (mac, words) = (w.mac.signer(), RecoveryKey::random());
    let edit = Edit::Remove {
        signers: &[mac],
        words: Some(&words),
    };
    w.phone.change(&mut w.server, edit);
    w.tablet.follow(&w.server).unwrap();
    w.tablet.change(&mut w.server, Edit::NewMain);
    let by = Refused::Removed(Box::new(w.phone.signer()));
    assert_eq!(w.mac.follow(&w.server), Err(by));
}

/// The server gives the daemon a wrong "newest envelope" after a start. No test
/// of the builder notices when one of these four checks is gone.
#[test]
fn a_daemon_does_not_go_on_after_a_wrong_envelope() {
    let mut w = World::new();
    let mut pi = w.mac.pair(&mut w.server, Who::Machine, "pi");
    w.vps.follow(&w.server).unwrap();
    pi.follow(&w.server).unwrap();
    let session = Session::new(&w.vps, &["one"]);
    let refused = Err(CannotLock::OtherKey);
    let next = |last: &SessionEnvelope| session.next(&w.vps, last, 1).map(drop);
    assert_eq!(next(&session.envelopes[0]), Ok(()));
    assert_eq!(next(&Session::new(&w.vps, &[]).envelopes[0]), refused);
    // Another machine makes a first key for the same session. So does a machine
    // of a stranger, which has the same id in its own list.
    let new_key = |by: &Person| {
        let (id, signing) = (by.id(), &by.keys.signing);
        SessionEnvelope::new_key(&by.list, &session.id, id, signing, KeyFor::NewSession)
            .unwrap()
            .1
    };
    assert_eq!(next(&new_key(&pi)), refused);
    let mut strange = World::new();
    let old = strange.vps.signer();
    strange.mac.remove(&mut strange.server, old);
    let (keys, mut known) = crate::world::somebody("vps");
    known.id = w.vps.id().clone();
    let stranger = strange
        .mac
        .pair_as(&mut strange.server, Who::Machine, (keys, known));
    assert_eq!(next(&new_key(&stranger)), refused);
    // The server changes a good one.
    let mut changed = session.envelopes[0].clone();
    changed.key = Session::new(&w.vps, &[]).envelopes[0].key;
    assert_eq!(next(&changed), refused);
}

/// The name of a main key says nothing about the secret, and differs for the
/// same key in another epoch.
#[test]
fn a_main_key_has_another_name_in_another_epoch() {
    let receiver = DeviceKeys::random().id().receiver;
    let name = |epoch| MainPublic { epoch, receiver }.name();
    assert_ne!(name(1), name(2));
    assert_eq!(name(1).to_bytes()[8..], name(2).to_bytes()[8..]);
}
