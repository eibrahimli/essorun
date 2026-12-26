//! Games with random steps. The bad side has a phone of the user, a laptop that
//! was removed before, everybody that these two add, and the server. It shows
//! branches, goes back to backups, and signs strange links. After each step the
//! goals must hold. The seeds are fixed, so a failed game fails again.

use std::collections::{HashMap, HashSet};

use essorun_core::{
    CannotLock, Refused,
    devices::{DeviceList, Edit, Kind},
    id::Id,
    keys::{DeviceKeys, Signer},
    members::{Members, ServerState, ServerView},
    recovery::RecoveryKey,
};

use crate::{
    commands::{obeys, runs},
    floods::new_member,
    forge::{Forged, LETTER, Link, M, main_secret, private},
    sessions::Session,
    strange_bytes::Noise,
    world::{Person, World, somebody},
};

const STEPS: usize = 25;

/// A device or machine that is not in the wrong hands.
struct Good {
    person: Person,
    kind: Kind,
    /// Everybody who was in the list once, and then not.
    gone: HashSet<[u8; 32]>,
    /// The sessions that it could open once.
    opened: HashSet<usize>,
}

struct Game {
    noise: Noise,
    /// All that the server can show. The first one is what it goes on with.
    branches: Vec<ServerState>,
    good: Vec<Good>,
    phone: Person,
    bad: Vec<DeviceKeys>,
    bad_words: Vec<RecoveryKey>,
    /// Every main key that the bad side knows.
    secrets: HashSet<[u8; 32]>,
    changes: Vec<Vec<u8>>,
    names: HashMap<Signer, String>,
    sessions: Vec<Session>,
    count: Count,
}

/// So that nobody changes this test until it tries nothing any more.
#[derive(Debug, Default)]
struct Count {
    honest: u32,
    strange: u32,
    accepted: u32,
    new_starts: u32,
    complete: u32,
}

fn signers(list: &DeviceList) -> HashSet<Signer> {
    let head = list.members();
    let everybody = head.devices().iter().chain(head.machines());
    everybody.map(|m| m.device.signer).collect()
}

/// A link that follows this one and changes nothing.
fn after(head: &Members) -> Forged {
    let link = Link::read(head.to_bytes());
    Forged {
        link: Link {
            before: head.name().to_bytes(),
            number: link.number + 1,
            past: Vec::new(),
            ..link
        },
        copy: vec![1; 50],
        words_letter: vec![1; 50],
        letters: Vec::new(),
    }
}

impl Game {
    fn new(seed: u64) -> Self {
        let mut w = World::new();
        let laptop = w.mac.pair(&mut w.server, Kind::Device, "laptop");
        let backup = w.server.clone();
        w.mac.remove(&mut w.server, laptop.signer());
        let mut names = HashMap::new();
        for person in [&w.mac, &w.phone, &w.tablet, &w.vps, &laptop] {
            names.insert(person.signer(), person.known.name.as_str().to_owned());
        }
        let mut game = Self {
            noise: Noise(10_000_000 * (seed + 1)),
            secrets: HashSet::new(),
            sessions: vec![Session::new(&w.vps, &["hello"])],
            bad: Vec::new(),
            bad_words: Vec::new(),
            branches: vec![w.server, backup],
            changes: Vec::new(),
            names,
            good: Vec::new(),
            phone: w.phone,
            count: Count::default(),
        };
        for (person, kind) in [
            (w.mac, Kind::Device),
            (w.tablet, Kind::Device),
            (w.vps, Kind::Machine),
        ] {
            let (gone, opened) = (HashSet::new(), HashSet::new());
            game.good.push(Good {
                person,
                kind,
                gone,
                opened,
            });
        }
        let copy = DeviceKeys::from_secret_bytes(&game.phone.keys.to_secret_bytes());
        game.steal(copy.unwrap(), &game.phone.list.clone());
        game.steal(laptop.keys, &laptop.list);
        for at in 0..game.good.len() {
            game.show(at, 0);
        }
        game.check(true);
        game
    }

    fn steal(&mut self, keys: DeviceKeys, list: &DeviceList) {
        self.bad.push(keys);
        let keys = private(list).keys.into_iter();
        self.secrets.extend(keys.map(|(_, key)| key));
    }

    fn is_bad(&self, signer: Signer) -> bool {
        self.bad.iter().any(|keys| keys.signing.signer() == signer)
    }

    /// The server has something new. What does the bad side learn from it?
    fn learn(&mut self, server: &ServerState) {
        for member in server.head().devices() {
            let mut bad = self.bad.iter();
            let Some(who) = bad.find(|keys| keys.id().receiver == member.device.receiver) else {
                continue;
            };
            let letter = server.view(member.device.signer, 0).letter.unwrap();
            let opened = who.lock.open(LETTER, letter).ok();
            if let Some(Ok(main)) = opened.map(|main| main.as_slice().try_into()) {
                self.secrets.insert(main);
            }
        }
        for words in &self.bad_words {
            if let Ok(old) = server.restore(words) {
                self.secrets.insert(main_secret(&old));
            }
        }
    }

    fn show(&mut self, at: usize, branch: usize) -> bool {
        let view = self.branches[branch].clone();
        let person = &self.good[at].person;
        let view = view.view(person.signer(), self.noise.below(8) as u64);
        self.show_view(at, &view)
    }

    fn show_view(&mut self, at: usize, view: &ServerView<'_>) -> bool {
        let good = &mut self.good[at];
        match good.person.follow_view(view) {
            Ok(news) => {
                // Everybody who was ever in it, also for one link only.
                let ever = good.person.list.links(0).into_iter().flat_map(|link| {
                    let link = Link::read(link);
                    let all = [link.devices, link.machines].concat();
                    all.into_iter().map(|m| m.signer)
                });
                let now = signers(&good.person.list).into_iter();
                let now = now.map(|signer| signer.to_bytes()).collect::<HashSet<_>>();
                good.gone
                    .extend(ever.filter(|signer| !now.contains(signer)));
                news.removed_by.is_none()
            }
            Err(Refused::Older | Refused::OtherMembers) => false,
            Err(other) => panic!("a branch of the server is not good: {other:?}"),
        }
    }

    /// Everybody can always go on, with the newest list of this branch.
    fn honest_change(&mut self) {
        let at = self.noise.below(2);
        let branch = self.noise.below(self.branches.len());
        if !self.show(at, branch) {
            return;
        }
        let person = &self.good[at].person;
        let signing = &person.keys.signing;
        let bad = signers(&person.list).into_iter();
        let bad = bad
            .filter(|signer| self.is_bad(*signer))
            .collect::<Vec<_>>();
        let words = RecoveryKey::random();
        let pi = somebody(Kind::Machine, "pi");
        let edit = match self.noise.below(6) {
            0 => Edit::NewMain,
            1 => Edit::Refresh,
            2 => Edit::NewWords(&words),
            3 => Edit::Add(&pi.1),
            _ if !bad.is_empty() => {
                let one = self.noise.below(bad.len());
                let signers = match self.noise.below(2) {
                    0 => &bad[..],
                    _ => &bad[one..=one],
                };
                Edit::Remove {
                    signers,
                    words: None,
                }
            }
            _ => Edit::Refresh,
        };
        let change = match person.list.change(signing, edit) {
            Err(CannotLock::WordsNeeded) => {
                let (signers, words) = (&bad[..], Some(&words));
                person.make(Edit::Remove { signers, words })
            }
            change => change.expect("an honest device can always make a change"),
        };
        let change = change.to_bytes();
        self.count.honest += 1;
        self.branches[branch].apply(&change).unwrap();
        self.names.insert(pi.1.device.signer, "pi".to_owned());
        self.changes.push(change);
        self.learn(&self.branches[branch].clone());
        assert!(self.show(at, branch));
        assert!(self.good[at].person.list.has_main_key());
        // Some day somebody takes the small machine too.
        if self.good[at].person.has(pi.1.device.signer) {
            self.bad.push(pi.0);
        }
    }

    fn strange_change(&mut self) {
        let branch = self.noise.below(self.branches.len());
        let mut forged = after(self.branches[branch].head());
        let by = match self.noise.below(4) {
            0 => self.noise.below(self.bad.len()),
            _ => 0,
        };
        let mut words = None;
        for _ in 0..=self.noise.below(2) {
            self.spoil(&mut forged, by, &mut words);
        }
        if self.noise.below(4) != 0 {
            let secret = self.noise.bytes(32).try_into().unwrap();
            forged.set_main(forged.link.epoch + 1, &secret);
            self.secrets.insert(secret);
            if self.noise.below(2) == 0 {
                let letter = self.noise.below(forged.letters.len());
                forged.letters[letter] = self.noise.bytes(80);
            }
        }
        let change = forged.sign(&self.bad[by].signing, words.as_ref());
        self.bad_words.extend(words);
        self.count.strange += 1;
        if self.branches[branch].apply(&change).is_ok() {
            self.count.accepted += 1;
            self.changes.push(change);
            self.learn(&self.branches[branch].clone());
        }
    }

    fn spoil(&mut self, forged: &mut Forged, by: usize, words: &mut Option<RecoveryKey>) {
        let link = &mut forged.link;
        let signer = self.bad[by].signing.signer().to_bytes();
        let one = self.noise.below(link.devices.len());
        let id = Id::random();
        let old = self.noise.below(self.bad.len());
        match self.noise.below(13) {
            0 => {
                // Its own lock key next to a good device.
                let keys = DeviceKeys::random();
                link.devices[one].receiver = keys.id().receiver.to_bytes();
                if self.noise.below(2) == 0 {
                    link.devices[one].added_by = signer;
                }
                self.bad.push(keys);
            }
            1 => {
                let keys = DeviceKeys::random();
                let new = M::new(id.as_str(), keys.id(), &self.bad[by].signing);
                link.devices.push(new);
                self.bad.push(keys);
            }
            // Somebody who was removed.
            2 | 3 => {
                let old = self.bad[old].id();
                let new = M::new(id.as_str(), old, &self.bad[by].signing);
                match self.noise.below(3) {
                    0 => link.machines.push(new),
                    _ => link.devices.push(new),
                }
            }
            4 if link.devices.len() > 1 => drop(link.devices.remove(one)),
            5 => link.machines.clear(),
            6 => {
                let new = RecoveryKey::random();
                link.set_words(&new, &self.bad[by].signing);
                *words = Some(new);
            }
            7 => {
                // Another machine in the place of the VPS, with its id or a new
                // one.
                let keys = DeviceKeys::random();
                let old = (!link.machines.is_empty()).then(|| link.machines.remove(0));
                let old = old.filter(|_| self.noise.below(2) == 0);
                let id = old.map_or(id.as_str().to_owned(), |old| {
                    String::from_utf8(old.id.to_vec()).unwrap()
                });
                let new = M::new(&id, keys.id(), &self.bad[by].signing);
                link.machines.push(new);
                self.bad.push(keys);
            }
            8 => {
                // More than one at once.
                let new = [(); 2].map(|()| new_member(&self.bad[by].signing));
                link.machines.extend(new);
            }
            9 => {
                let other = self.noise.below(self.branches.len());
                link.before = self.branches[other].head().name().to_bytes();
            }
            10 => link.number += 1,
            11 if link.devices.len() > 1 => {
                let device = link.devices.remove(one);
                link.machines.push(device);
            }
            _ => link.devices[one].name = [1; 32],
        }
    }

    fn step(&mut self) {
        let branches = self.branches.len();
        match self.noise.below(12) {
            0..=2 => self.honest_change(),
            3..=6 => self.strange_change(),
            7 => {
                // A backup, or a new branch.
                let copy = self.branches[self.noise.below(branches)].clone();
                match branches {
                    4 => self.branches[self.noise.below(4)] = copy,
                    _ => self.branches.push(copy),
                }
            }
            8 => {
                let vps = &self.good[2].person;
                // A removed machine cannot make one.
                if vps.list.present_signer(vps.id()).is_some() {
                    self.sessions.push(Session::new(vps, &["hello"]));
                }
            }
            9 if !self.changes.is_empty() => {
                // An older change once more, for any branch.
                let old = self.noise.below(self.changes.len());
                let _ = self.branches[self.noise.below(branches)].apply(&self.changes[old]);
            }
            _ => {
                // Any links of all branches, in any order.
                let all = self.branches.clone();
                let links = all
                    .iter()
                    .flat_map(|one| one.view(self.phone.signer(), 0).links);
                let links = links.collect::<Vec<_>>();
                let some = (0..=self.noise.below(3)).map(|_| links[self.noise.below(links.len())]);
                let links = some.collect();
                let view = ServerView {
                    links,
                    ..Default::default()
                };
                let at = self.noise.below(3);
                self.show_view(at, &view);
            }
        }
        for at in 0..self.good.len() {
            let branch = self.noise.below(self.branches.len());
            self.show(at, branch);
        }
    }

    /// The goals.
    fn check(&mut self, every_session: bool) {
        for good in &mut self.good {
            let (person, name) = (&good.person, good.person.known.name.as_str());
            let now = signers(&person.list);
            // Nobody comes back.
            let back = |signer: &&Signer| good.gone.contains(&signer.to_bytes());
            let back = now.iter().filter(back).count();
            assert_eq!(back, 0, "somebody came back for {name}");
            let bad = self.bad.iter().map(|keys| keys.signing.signer());
            let no_bad = !bad.into_iter().any(|signer| now.contains(&signer));
            // Nobody who was removed reads what comes now.
            if no_bad && person.list.has_main_key() {
                let main = main_secret(&person.list);
                assert!(!self.secrets.contains(&main), "the bad side reads {name}");
            }
            if good.kind == Kind::Device {
                // Nobody has the name of somebody else.
                for signer in &now {
                    let shown = person.name_of(*signer);
                    let short = person.member(*signer).id.short();
                    let known = self.names.get(signer);
                    assert!(known == Some(&shown) || shown == short, "{shown}");
                }
                // Nothing is lost that could be opened once. This is slow, and
                // what is lost once stays lost.
                let sessions = self.sessions.iter().enumerate();
                for (at, session) in sessions.filter(|_| every_session) {
                    let opens = session.read(&person.list).is_ok();
                    assert!(opens || !good.opened.contains(&at), "{name} lost {at}");
                    if opens {
                        good.opened.insert(at);
                    }
                }
            }
            // Nobody who was removed gives an order.
            if good.kind == Kind::Machine {
                let there = now.contains(&person.signer());
                for bad in &self.bad {
                    let is_device = person.list.members().devices().iter();
                    let is_device = is_device.map(|m| m.device.signer);
                    let is_device = is_device.collect::<Vec<_>>();
                    let may = there && is_device.contains(&bad.signing.signer());
                    assert_eq!(obeys(person, bad).is_ok(), may);
                }
            }
        }
    }

    /// The user finds out, and takes any good device. After this everything
    /// works, and everything that this device had is there.
    fn finish(mut self) -> Count {
        let can_act = |game: &mut Self, at| game.show(at, 0);
        let fixer = match (can_act(&mut self, 0), can_act(&mut self, 1)) {
            (true, _) => 0,
            (_, true) => 1,
            _ => {
                self.start_again();
                0
            }
        };
        let mut server = self.branches[0].clone();
        let words = RecoveryKey::random();
        let mut person = self.good.remove(fixer).person;
        let opened = |session: &&Session| session.read(&person.list).is_ok();
        let had = self.sessions.iter().filter(opened).count();
        assert!(had > 0);
        let gone = signers(&person.list).into_iter();
        let gone = gone.filter(|signer| self.is_bad(*signer));
        let gone = gone.collect::<Vec<_>>();
        let edit = match gone.is_empty() {
            true => Edit::NewWords(&words),
            false => Edit::Remove {
                signers: &gone,
                words: Some(&words),
            },
        };
        person.change(&mut server, edit);
        self.learn(&server);
        let main = main_secret(&person.list);
        assert!(!self.secrets.contains(&main), "the bad side reads on");
        // The others come after it. Whoever saw something else is paired again.
        let mut everybody = vec![person];
        for good in std::mem::take(&mut self.good) {
            let (mut who, first) = (good.person, &mut everybody[0]);
            match who.follow(&server) {
                Ok(news) if news.removed_by.is_none() => {
                    if news.refresh {
                        who.change(&mut server, Edit::Refresh);
                    }
                }
                _ => who = first.pair_again(&mut server, &who),
            }
            everybody.push(who);
        }
        for who in &mut everybody {
            let news = who.follow(&server).unwrap();
            assert!(!news.refresh);
            assert_eq!(who.list.members(), server.head());
        }
        let watch = everybody[0].pair(&mut server, Kind::Device, "watch");
        let vps = everybody.last_mut().unwrap();
        vps.follow(&server).unwrap();
        let new = Session::new(vps, &["new"]);
        assert!(runs(&watch, vps).is_ok());
        for bad in &self.bad {
            assert_eq!(obeys(vps, bad), Err(Refused::UnknownDevice));
        }
        let old = server.restore(&words).unwrap();
        self.learn(&server);
        // The keys that the bad side gave to nobody are missing for all of them.
        let complete = everybody[0].list.is_complete();
        self.count.complete += u32::from(complete);
        for list in [&everybody[0].list, &everybody[1].list, &watch.list, &old] {
            assert_eq!(list.is_complete(), complete);
            let main = main_secret(list);
            assert!(!self.secrets.contains(&main));
            assert_eq!(new.read(list).unwrap(), ["new"]);
            let now = self.sessions.iter().filter(|s| s.read(list).is_ok());
            assert!(now.count() >= had);
            for bad in &self.bad {
                assert!(!signers(list).contains(&bad.signing.signer()));
            }
        }
        self.count
    }

    /// The bad side removed all good devices, or the server shows them something
    /// else. The user starts again with the Mac.
    fn start_again(&mut self) {
        let mac = &mut self.good[0].person;
        if self.noise.below(2) == 0 {
            // It makes itself new at the same time.
            (mac.keys, mac.known) = somebody(Kind::Device, "mac");
        }
        let server = mac.start_again(&RecoveryKey::random()).unwrap();
        self.count.new_starts += 1;
        self.branches[0] = server;
    }
}

fn play(seeds: std::ops::Range<u64>) {
    let (mut all, games) = (Count::default(), seeds.end - seeds.start);
    let games = u32::try_from(games).unwrap();
    for seed in seeds {
        println!("game {seed}");
        let mut game = Game::new(seed);
        for step in 1..=STEPS {
            println!("step {step}");
            game.step();
            game.check(step % 5 == 0);
        }
        let one = game.finish();
        all.honest += one.honest;
        all.strange += one.strange;
        all.accepted += one.accepted;
        all.new_starts += one.new_starts;
        all.complete += one.complete;
    }
    println!("{all:?}");
    assert!(all.honest > games && all.strange > 5 * games);
    assert!(all.accepted > games && all.new_starts > games / 10);
    assert!(all.complete > 0);
}

#[test]
fn nobody_who_was_removed_comes_back_in_random_games() {
    play(0..10);
}

/// The same with other games, so that both halves run at the same time.
#[test]
fn nobody_who_was_removed_comes_back_in_more_random_games() {
    play(10..20);
}

#[test]
#[ignore = "takes some minutes"]
fn nobody_who_was_removed_comes_back_in_very_many_random_games() {
    play(20..220);
}
