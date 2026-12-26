//! Games with random steps in which everybody is honest: two computers, a phone and
//! a VPS that is paired again now and then. Answers of the server get lost, everybody
//! stops at any time, two change the list at the same moment, and the server
//! comes back from backups. At the end all of them read everything, and so do
//! the 24 words.

use essorun_core::{
    CannotLock, Refused,
    devices::{DeviceList, Edit, Kind},
    keys::Signer,
    members::{Change, ChangeStatus, ServerState},
    recovery::RecoveryKey,
};

use crate::{
    commands::runs,
    sessions::Session,
    strange_bytes::Noise,
    world::{Person, World, somebody},
};

struct Game {
    dice: Noise,
    people: Vec<Person>,
    vps: Person,
    words: RecoveryKey,
    server: ServerState,
    backup: Vec<u8>,
    sessions: Vec<Session>,
    /// Devices that came later, and VPSs that a phone could not remove. Nobody uses
    /// them.
    added: Vec<Signer>,
    counts: Counts,
}

/// So that nobody changes this test until it tries nothing any more.
#[derive(Debug, Default)]
struct Counts {
    changes: u32,
    lost_answers: u32,
    too_late: u32,
    backups: u32,
    new_machines: u32,
    sessions: u32,
}

fn restart(who: &mut Person) {
    who.list = DeviceList::from_own_database(&who.list.to_secret_bytes()).unwrap();
    let own = who.own.as_ref();
    who.own = own.map(|own| Change::from_bytes(&own.to_bytes()).unwrap());
}

impl Game {
    fn new(seed: u64) -> Self {
        let w = World::new();
        Self {
            dice: Noise(20_000_000 + 1_000_000 * seed),
            backup: w.server.to_bytes(),
            sessions: vec![Session::new(&w.vps, &["hello"])],
            people: vec![w.mac, w.phone, w.office],
            vps: w.vps,
            words: w.words,
            server: w.server,
            added: Vec::new(),
            counts: Counts::default(),
        }
    }

    fn step(&mut self) {
        let at = self.dice.below(3);
        match self.dice.below(10) {
            0..=4 => self.change(at),
            5 => restart(&mut self.people[at]),
            6 => {
                self.server = ServerState::from_bytes(&self.server.to_bytes()).unwrap();
                self.vps.follow(&self.server).unwrap();
                restart(&mut self.vps);
            }
            7 => {
                self.counts.sessions += 1;
                self.sessions.push(Session::new(&self.vps, &["hello"]));
                let one = self.dice.below(self.sessions.len());
                let session = &mut self.sessions[one];
                if session.machine == *self.vps.id() {
                    session.new_key(&self.vps);
                    session.write(&self.vps, &["more"]);
                }
            }
            8 => {
                self.counts.new_machines += 1;
                self.added.push(self.vps.signer());
                self.people[at].follow(&self.server).unwrap();
                self.vps = self.people[at].pair_again(&mut self.server, &self.vps);
            }
            _ if self.dice.below(2) == 0 => self.backup = self.server.to_bytes(),
            _ => self.repair(at),
        }
    }

    fn change(&mut self, at: usize) {
        self.counts.changes += 1;
        self.people[at].follow(&self.server).unwrap();
        let who = &self.people[at];
        let words = RecoveryKey::random();
        let new = somebody(who.known.kind, "new").1;
        let there = self.added.iter().filter(|signer| who.has(**signer));
        let there = there.copied().collect::<Vec<_>>();
        let edit = match self.dice.below(6) {
            0 | 1 => Edit::NewMain,
            2 => Edit::NewWords(&words),
            3 => Edit::Add(&new),
            4 if !there.is_empty() => Edit::Remove {
                signers: &there,
                words: None,
            },
            _ => Edit::Refresh,
        };
        let mut new_words = matches!(edit, Edit::NewWords(_));
        let change = match who.list.change(&who.keys.signing, edit) {
            Err(CannotLock::NeedsComputer) => {
                assert_eq!(who.known.kind, Kind::Phone);
                new_words = false;
                who.make(Edit::Refresh)
            }
            change => change.unwrap(),
        };
        self.people[at].own = Some(change.clone());
        let bytes = change.to_bytes();
        if self.dice.below(4) == 0 {
            // Somebody else is faster.
            self.counts.too_late += 1;
            let other = &mut self.people[(at + 1) % 3];
            other.follow(&self.server).unwrap();
            let edit = match other.known.kind {
                Kind::Phone => Edit::Refresh,
                _ => Edit::NewMain,
            };
            other.change(&mut self.server, edit);
            let late = self.server.apply(&bytes);
            assert_eq!(late, Err(Refused::OtherMembers));
            self.people[at].follow(&self.server).unwrap();
            let status = change.status(&self.people[at].list);
            assert_eq!(status, ChangeStatus::Different);
            return;
        }
        self.server.apply(&bytes).unwrap();
        self.added.push(new.device.signer);
        if new_words {
            self.words = words;
        }
        match self.dice.below(3) {
            0 => self.counts.lost_answers += 1,
            _ => {
                self.people[at].follow(&self.server).unwrap();
                let status = change.status(&self.people[at].list);
                assert_eq!(status, ChangeStatus::Accepted);
            }
        }
    }

    /// Everybody was there before, and one of them repairs the server.
    fn repair(&mut self, at: usize) {
        for who in &mut self.people {
            who.follow(&self.server).unwrap();
        }
        let now = self.server.head().name();
        let mut server = ServerState::from_bytes(&self.backup).unwrap();
        if server.head().name() == now {
            return;
        }
        self.counts.backups += 1;
        let who = &mut self.people[at];
        assert_eq!(who.follow(&server), Err(Refused::Older));
        let links = who.list.links(server.head().number());
        server.catch_up(&links).unwrap();
        who.change(&mut server, Edit::Refresh);
        self.server = server;
    }

    fn finish(mut self) -> Counts {
        for _ in 0..3 {
            for who in &mut self.people {
                if who.follow(&self.server).unwrap().refresh {
                    who.change(&mut self.server, Edit::Refresh);
                }
            }
        }
        self.vps.follow(&self.server).unwrap();
        let old = self.server.restore(&self.words).unwrap();
        for list in self.people.iter().map(|who| &who.list).chain([&old]) {
            assert!(list.is_complete());
            assert_eq!(*list, old);
            for session in &self.sessions {
                assert!(session.read(list).is_ok());
            }
        }
        for who in &self.people {
            assert!(runs(who, &self.vps).is_ok());
        }
        self.counts
    }
}

#[test]
fn honest_devices_never_lose_anything_in_random_games() {
    play(0..6);
}

#[test]
#[ignore = "takes some minutes"]
fn honest_devices_never_lose_anything_in_very_many_random_games() {
    play(6..106);
}

fn play(seeds: std::ops::Range<u64>) {
    let mut all = [0; 6];
    for seed in seeds {
        println!("game {seed}");
        let mut game = Game::new(seed);
        for step in 0..40 {
            println!("step {step}");
            game.step();
        }
        let one = game.finish();
        let counts = [
            one.changes,
            one.lost_answers,
            one.too_late,
            one.backups,
            one.new_machines,
            one.sessions,
        ];
        all.iter_mut()
            .zip(counts)
            .for_each(|(all, one)| *all += one);
    }
    println!("{all:?}");
    assert!(all.iter().all(|count| *count > 5));
}
