//! Games with random steps. The bad side has a computer or a phone of the user,
//! one of the same kind that was removed before, everybody that these two add, and
//! the server. It shows branches, goes back to backups, and signs strange links.
//! After each step the goals must hold. The seeds are fixed, so a failed game fails
//! again.

use std::collections::{HashMap, HashSet};

use essorun_core::{
    CannotLock, Refused,
    devices::{DeviceList, Edit, Kind},
    id::Id,
    keys::{DeviceKeys, Signer},
    members::{ServerState, ServerView},
    recovery::RecoveryKey,
};

use crate::{
    commands::{obeys, runs},
    floods::new_member,
    forge::{COMPUTER, Cut, Forged, LETTER, Link, M, MACHINE, PHONE, main_secret, private},
    sessions::Session,
    strange_bytes::Noise,
    world::{Person, World, somebody},
};

const STEPS: usize = 25;

/// A device or machine that is not in the wrong hands.
struct Good {
    person: Person,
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
    stolen: Person,
    bad: Vec<DeviceKeys>,
    bad_words: Vec<RecoveryKey>,
    /// All words that the user ever had.
    words: Vec<RecoveryKey>,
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
    /// Links of a phone that a computer may make, and how many of them came after
    /// more than 20 others.
    only_for_phones: u32,
    in_long_chains: u32,
    new_starts: u32,
    complete: u32,
}

fn signers(list: &DeviceList) -> HashSet<Signer> {
    let head = list.members();
    let everybody = head.devices().iter().chain(head.machines());
    everybody.map(|m| m.device.signer).collect()
}

/// The letter for the words that this server has.
fn letter_for_words(server: &ServerState) -> Vec<u8> {
    let bytes = server.to_bytes();
    let mut cut = Cut(&bytes[1..]);
    for _ in 0..cut.number(4) {
        cut.part();
    }
    let mut parts = Cut(cut.part());
    parts.part();
    parts.part().to_vec()
}

/// A link that follows the newest one and changes nothing. Everything private in it
/// is rubbish, but not the letter for the words.
fn after(server: &ServerState) -> Forged {
    let head = server.head();
    let link = Link::read(head.to_bytes());
    Forged {
        link: Link {
            before: head.name().to_bytes(),
            number: link.number + 1,
            past: Vec::new(),
            ..link
        },
        copy: vec![1; 50],
        words_letter: letter_for_words(server),
        letters: Vec::new(),
    }
}

impl Game {
    fn new(seed: u64, stolen: Kind) -> Self {
        let mut w = World::new();
        if seed % 2 == 1 {
            // A rule must also hold after a long time.
            (0..20).for_each(|_| w.mac.change(&mut w.server, Edit::Refresh));
        }
        let old = w.mac.pair(&mut w.server, stolen, "old");
        let backup = w.server.clone();
        w.mac.remove(&mut w.server, old.signer());
        let mut names = HashMap::new();
        for person in [&w.mac, &w.phone, &w.office, &w.vps, &old] {
            names.insert(person.signer(), person.known.name.as_str().to_owned());
        }
        let (stolen, other) = match stolen {
            Kind::Phone => (w.phone, w.office),
            _ => (w.office, w.phone),
        };
        let mut game = Self {
            noise: Noise(10_000_000 * (seed + 1)),
            secrets: HashSet::new(),
            sessions: vec![Session::new(&w.vps, &["hello"])],
            bad: Vec::new(),
            bad_words: Vec::new(),
            words: vec![w.words],
            branches: vec![w.server, backup],
            changes: Vec::new(),
            names,
            good: Vec::new(),
            stolen,
            count: Count::default(),
        };
        for person in [w.mac, other, w.vps] {
            let (gone, opened) = (HashSet::new(), HashSet::new());
            game.good.push(Good {
                person,
                gone,
                opened,
            });
        }
        let copy = DeviceKeys::from_secret_bytes(&game.stolen.keys.to_secret_bytes());
        game.steal(copy.unwrap(), &game.stolen.list.clone());
        game.steal(old.keys, &old.list);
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
        let mut change = person.list.change(signing, edit);
        if change == Err(CannotLock::NeedsComputer) {
            assert_eq!(person.known.kind, Kind::Phone);
            change = person.list.change(signing, Edit::Refresh);
        }
        let change = match change {
            Err(CannotLock::WordsNeeded) => {
                let (signers, words) = (&bad[..], Some(&words));
                person.make(Edit::Remove { signers, words })
            }
            Err(CannotLock::PartMissing) => {
                // The bad computer gave it nothing. It waits for a good one.
                assert_eq!(person.known.kind, Kind::Phone);
                return;
            }
            change => change.expect("an honest computer can always make a change"),
        };
        let change = change.to_bytes();
        self.count.honest += 1;
        self.branches[branch].apply(&change).unwrap();
        self.words.push(words);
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
        let server = self.branches[branch].clone();
        let mut forged = after(&server);
        let kind = |by: usize| {
            let signer = self.bad[by].signing.signer();
            let mut devices = server.head().devices().iter();
            devices.find(|m| m.device.signer == signer).map(|m| m.kind)
        };
        let there = (0..self.bad.len()).filter(|by| kind(*by).is_some());
        let there = there.collect::<Vec<_>>();
        let by = match self.noise.below(4) {
            // Also somebody who may do nothing at all.
            0 => self.noise.below(self.bad.len()),
            _ if there.is_empty() => 0,
            _ => there[self.noise.below(there.len())],
        };
        let by_phone = kind(by) == Some(Kind::Phone);
        let mut words = None;
        if by_phone && self.noise.below(2) == 0 {
            self.harm(&mut forged, by, &mut words);
        } else {
            // A device may do a lot, so not every link is wrong.
            for _ in 0..self.noise.below(if by_phone { 2 } else { 3 }) {
                self.spoil(&mut forged, by, &mut words);
            }
            if !by_phone {
                forged.words_letter = vec![1; 50];
            }
            if !by_phone && self.noise.below(4) != 0 {
                self.new_main(&mut forged);
                if self.noise.below(2) == 0 {
                    let letter = self.noise.below(forged.letters.len());
                    forged.letters[letter] = self.noise.bytes(80);
                }
            }
        }
        let change = forged.sign(&self.bad[by].signing, words.as_ref());
        self.count.strange += 1;
        if self.branches[branch].apply(&change).is_ok() {
            self.count.accepted += 1;
            self.changes.push(change);
            self.bad_words.extend(words);
            self.learn(&self.branches[branch].clone());
        } else if by_phone && self.counts_from_a_computer(&server, &forged, by, words.as_ref()) {
            self.count.only_for_phones += 1;
            self.count.in_long_chains += u32::from(server.head().number() > 20);
        }
    }

    fn new_main(&mut self, forged: &mut Forged) {
        let secret = self.noise.bytes(32).try_into().unwrap();
        forged.set_main(forged.link.epoch + 1, &secret);
        self.secrets.insert(secret);
    }

    /// One thing that a phone must not do. The rest of the link is good.
    fn harm(&mut self, forged: &mut Forged, by: usize, words: &mut Option<RecoveryKey>) {
        let what = self.noise.below(8);
        let one = self.noise.below(forged.link.devices.len());
        let signing = &self.bad[by].signing;
        let link = &mut forged.link;
        match what {
            0 | 1 if link.devices[one].signer != signing.signer().to_bytes() => {
                link.devices.remove(one);
            }
            2 => link.machines.clear(),
            3 => link.machines[0] = new_member(MACHINE, signing),
            4 => link.devices.push(new_member(COMPUTER, signing)),
            5 => forged.words_letter = self.noise.bytes(80),
            _ => {}
        }
        // Whoever removes a device needs a new main key, and maybe new words.
        if matches!(what, 0 | 1 | 6) {
            let new = RecoveryKey::random();
            forged.link.set_words(&new, signing);
            *words = Some(new);
        }
        if matches!(what, 0 | 1 | 6 | 7) {
            let letter = forged.words_letter.clone();
            self.new_main(forged);
            if self.noise.below(2) == 0 {
                // The words then open an older main key than the one that counts.
                forged.words_letter = letter;
            }
        }
    }

    /// Would everybody take the same link from a good computer? Then nothing but
    /// the rule for phones refused it.
    fn counts_from_a_computer(
        &self,
        server: &ServerState,
        forged: &Forged,
        by: usize,
        words: Option<&RecoveryKey>,
    ) -> bool {
        let old = Link::read(server.head().to_bytes());
        let bad = self.bad[by].signing.signer().to_bytes();
        self.good[..2].iter().any(|good| {
            let signing = &good.person.keys.signing;
            let me = signing.signer().to_bytes();
            let mut forged = forged.clone();
            let link = &mut forged.link;
            for (now, old) in [
                (&mut link.devices, &old.devices),
                (&mut link.machines, &old.machines),
            ] {
                for new in now.iter_mut().filter(|m| !old.contains(m)) {
                    if new.added_by == bad {
                        new.added_by = me;
                    }
                }
            }
            if link.words != old.words {
                link.words_by = me;
            }
            let change = forged.sign(signing, words);
            server.clone().apply(&change).is_ok()
        })
    }

    fn spoil(&mut self, forged: &mut Forged, by: usize, words: &mut Option<RecoveryKey>) {
        let link = &mut forged.link;
        let signer = self.bad[by].signing.signer().to_bytes();
        let one = self.noise.below(link.devices.len());
        let id = Id::random();
        let old = self.noise.below(self.bad.len());
        match self.noise.below(14) {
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
                let kind = [COMPUTER, PHONE][self.noise.below(2)];
                let new = M::new(kind, id.as_str(), keys.id(), &self.bad[by].signing);
                link.devices.push(new);
                self.bad.push(keys);
            }
            // Somebody who was removed.
            2 | 3 => {
                let old = self.bad[old].id();
                let new = |kind| M::new(kind, id.as_str(), old, &self.bad[by].signing);
                match self.noise.below(3) {
                    0 => link.machines.push(new(MACHINE)),
                    1 => link.devices.push(new(PHONE)),
                    _ => link.devices.push(new(COMPUTER)),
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
                let new = M::new(MACHINE, &id, keys.id(), &self.bad[by].signing);
                link.machines.push(new);
                self.bad.push(keys);
            }
            8 => {
                // More than one at once.
                let new = [(); 2].map(|()| new_member(MACHINE, &self.bad[by].signing));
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
            12 => link.devices[one].kind = [COMPUTER, PHONE][self.noise.below(2)],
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
                    .flat_map(|one| one.view(self.stolen.signer(), 0).links);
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

    /// A phone takes nobody and no words away from the user, and brings no
    /// computer, whatever the server does. The words always open the main key.
    fn check_phone(&self) {
        let good = self.good.iter().map(|good| good.person.signer());
        let good = good.collect::<Vec<_>>();
        for branch in &self.branches {
            let head = branch.head();
            let everybody = head.devices().iter().chain(head.machines());
            let everybody = everybody.map(|m| (m.device.signer, m.kind));
            let everybody = everybody.collect::<HashMap<_, _>>();
            assert!(good.iter().all(|signer| everybody.contains_key(signer)));
            let mut others = everybody.iter().filter(|(who, _)| !good.contains(who));
            assert!(others.all(|(_, kind)| *kind != Kind::Computer));
            for words in &self.bad_words {
                assert_eq!(branch.restore(words), Err(Refused::OtherKey));
            }
            let mut words = self.words.iter();
            assert!(words.any(|words| branch.restore(words).is_ok()));
        }
    }

    /// The goals.
    fn check(&mut self, every_session: bool) {
        if self.stolen.known.kind == Kind::Phone {
            self.check_phone();
        }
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
            if person.known.kind.is_device() {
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
            if person.known.kind == Kind::Machine {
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

    /// The user finds out, and takes any good computer. After this everything
    /// works, and everything that this computer had is there.
    fn finish(mut self) -> Count {
        let mut can_act = |at: usize| {
            let kind = self.good[at].person.known.kind;
            self.show(at, 0) && kind == Kind::Computer
        };
        let fixer = match (can_act(0), can_act(1)) {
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
                Ok(news) if news.removed_by.is_none() => {}
                _ => who = first.pair_again(&mut server, &who),
            }
            // It can know more than the first one, also when it is paired again.
            if who.follow(&server).unwrap().refresh {
                who.change(&mut server, Edit::Refresh);
            }
            everybody.push(who);
        }
        for who in &mut everybody {
            let news = who.follow(&server).unwrap();
            assert!(!news.refresh);
            assert_eq!(who.list.members(), server.head());
        }
        let watch = everybody[0].pair(&mut server, Kind::Phone, "watch");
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

    /// The bad side removed all good computers, or the server shows them something
    /// else. The user starts again with the Mac.
    fn start_again(&mut self) {
        let mac = &mut self.good[0].person;
        if self.noise.below(2) == 0 {
            // It makes itself new at the same time.
            (mac.keys, mac.known) = somebody(Kind::Computer, "mac");
        }
        let server = mac.start_again(&RecoveryKey::random()).unwrap();
        self.count.new_starts += 1;
        self.branches[0] = server;
    }
}

fn play(seeds: std::ops::Range<u64>, stolen: Kind) {
    let (mut all, games) = (Count::default(), seeds.end - seeds.start);
    let games = u32::try_from(games).unwrap();
    for seed in seeds {
        println!("game {seed}");
        let mut game = Game::new(seed, stolen);
        for step in 1..=STEPS {
            println!("step {step}");
            game.step();
            game.check(step % 5 == 0);
        }
        let one = game.finish();
        all.honest += one.honest;
        all.strange += one.strange;
        all.accepted += one.accepted;
        all.only_for_phones += one.only_for_phones;
        all.in_long_chains += one.in_long_chains;
        all.new_starts += one.new_starts;
        all.complete += one.complete;
    }
    println!("{all:?}");
    assert!(all.honest > games && all.strange > 5 * games);
    assert!(all.accepted > games && all.new_starts >= games / 10);
    assert!(all.complete > 0);
    if stolen == Kind::Phone {
        assert!(all.only_for_phones > 2 * games && all.in_long_chains > games);
    }
}

#[test]
fn nobody_who_was_removed_comes_back_in_games_with_a_stolen_computer() {
    play(0..10, Kind::Computer);
}

/// The same with a phone, so that both run at the same time. Here nobody good is
/// ever removed.
#[test]
fn a_stolen_phone_takes_nothing_away_in_random_games() {
    play(10..20, Kind::Phone);
}

#[test]
#[ignore = "takes some minutes"]
fn nobody_comes_back_in_very_many_games_with_a_stolen_computer() {
    play(20..120, Kind::Computer);
}

#[test]
#[ignore = "takes some minutes"]
fn a_stolen_phone_takes_nothing_away_in_very_many_games() {
    play(120..220, Kind::Phone);
}
