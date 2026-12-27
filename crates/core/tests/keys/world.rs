//! A user with a few devices and machines, and a server.

use essorun_core::{
    CannotLock, Refused,
    devices::{DeviceList, Edit, Kind, Known, ListChanges, Parts},
    id::Id,
    keys::{DeviceKeys, Signer},
    members::{Change, LetIn, Member, ServerState, ServerView},
    name::Name,
    pairing::{PairingCode, UnconfirmedOffer, Welcome},
    recovery::RecoveryKey,
};

pub fn somebody(kind: Kind, name: &str) -> (DeviceKeys, Known) {
    let keys = DeviceKeys::random();
    let known = Known {
        id: Id::random(),
        device: keys.id(),
        kind,
        name: Name::new(name).unwrap(),
    };
    (keys, known)
}

/// What a device learns on the way to the newest list.
#[derive(Debug, PartialEq, Eq)]
pub struct News {
    pub changes: Vec<ListChanges>,
    pub removed_by: Option<Signer>,
    pub let_ins: Vec<LetIn>,
    pub parts: Parts,
    pub refresh: bool,
}

pub struct Person {
    pub keys: DeviceKeys,
    pub known: Known,
    pub list: DeviceList,
    /// The last change that it made and saved.
    pub own: Option<Change>,
}

impl Person {
    pub fn signer(&self) -> Signer {
        self.known.device.signer
    }

    pub fn id(&self) -> &Id {
        &self.known.id
    }

    pub fn view<'a>(&self, server: &'a ServerState) -> ServerView<'a> {
        server.view(self.signer(), self.list.number())
    }

    pub fn follow_view(&mut self, view: &ServerView<'_>) -> Result<News, Refused> {
        let followed = self.list.follow(&self.keys, view, self.own.as_ref())?;
        let before = self.list.number();
        self.list = followed.list;
        Ok(News {
            changes: self.list.changes_since(before),
            removed_by: followed.removed_by,
            let_ins: followed.let_ins,
            parts: followed.parts,
            refresh: followed.refresh,
        })
    }

    pub fn follow(&mut self, server: &ServerState) -> Result<News, Refused> {
        self.follow_view(&self.view(server))
    }

    pub fn make(&self, edit: Edit<'_>) -> Change {
        self.list.change(&self.keys.signing, edit).unwrap()
    }

    /// An honest change of somebody who has the newest list.
    pub fn change(&mut self, server: &mut ServerState, edit: Edit<'_>) {
        let change = self.make(edit);
        server.apply(&change.to_bytes()).unwrap();
        self.own = Some(change);
        let news = self.follow(server).unwrap();
        assert_eq!((news.changes.len(), news.parts), (1, Parts::Good));
        assert!(!news.refresh && news.removed_by.is_none());
    }

    pub fn remove(&mut self, server: &mut ServerState, gone: Signer) {
        let (signers, words) = (&[gone][..], None);
        self.change(server, Edit::Remove { signers, words });
    }

    /// Adds somebody new, who then joins with a code.
    pub fn pair(&mut self, server: &mut ServerState, kind: Kind, name: &str) -> Person {
        self.pair_with(server, somebody(kind, name), None)
    }

    /// The same device or machine once more. So it has a new id and new keys, and
    /// brings its old list. The one from before goes, when it is still there. But a
    /// phone cannot remove it.
    pub fn pair_again(&mut self, server: &mut ServerState, old: &Person) -> Person {
        self.follow(server).unwrap();
        if self.has(old.signer()) && self.known.kind != Kind::Phone {
            self.remove(server, old.signer());
        }
        let new = somebody(old.known.kind, old.known.name.as_str());
        self.pair_with(server, new, Some(&old.list))
    }

    fn pair_with(
        &mut self,
        server: &mut ServerState,
        (keys, known): (DeviceKeys, Known),
        old: Option<&DeviceList>,
    ) -> Person {
        let code = PairingCode::random();
        let offer = known.offer(&code).unwrap();
        let new = UnconfirmedOffer::open(&code, known.kind, &offer);
        let new = new.unwrap().user_agreed();
        self.change(server, Edit::Add(&new));
        let locked = Welcome::lock(&self.list, &code, &new).unwrap();
        let welcome = Welcome::open(&code, &known, &locked).unwrap().user_agreed();
        let joined = welcome.join(&keys, &server.view(known.device.signer, 0), old);
        let list = joined.unwrap().list;
        Person {
            keys,
            known,
            list,
            own: None,
        }
    }

    /// A new chain of this device, with its own id and keys, after the user
    /// allowed it.
    pub fn start_again(&mut self, words: &RecoveryKey) -> Result<ServerState, CannotLock> {
        let signing = &self.keys.signing;
        let change = self.list.start_again(&self.known, signing, words)?;
        let server = ServerState::start(&change.to_bytes()).unwrap();
        let view = server.view(self.signer(), 0);
        let list = DeviceList::started(&change, Some(&self.list), &self.keys, &view);
        self.list = list.unwrap().list;
        Ok(server)
    }

    /// The name that this one shows for a member with this signer.
    pub fn name_of(&self, signer: Signer) -> String {
        self.list.name_of(self.member(signer)).as_str().to_owned()
    }

    pub fn member(&self, signer: Signer) -> &Member {
        let head = self.list.members();
        let mut everybody = head.devices().iter().chain(head.machines());
        everybody.find(|m| m.device.signer == signer).unwrap()
    }

    pub fn has(&self, signer: Signer) -> bool {
        let head = self.list.members();
        let mut everybody = head.devices().iter().chain(head.machines());
        everybody.any(|m| m.device.signer == signer)
    }
}

/// A Mac that starts, and then a phone, an office computer and one machine. All of them
/// have list 4. The Mac set the words.
pub struct World {
    pub mac: Person,
    pub phone: Person,
    pub office: Person,
    pub vps: Person,
    pub server: ServerState,
    pub words: RecoveryKey,
}

pub fn start(kind: Kind, name: &str, words: &RecoveryKey) -> (Person, ServerState) {
    let (keys, known) = somebody(kind, name);
    let start = DeviceList::start(&known, &keys.signing, words).unwrap();
    let server = ServerState::start(&start.to_bytes()).unwrap();
    let view = server.view(known.device.signer, 0);
    let list = DeviceList::started(&start, None, &keys, &view);
    let person = Person {
        list: list.unwrap().list,
        keys,
        known,
        own: None,
    };
    (person, server)
}

/// Names to look for in random bytes. They are so long that they are never there by
/// chance. No id or key that is written in letters has a "-".
pub const LONG_NAMES: [&str; 4] = [
    "mac-with-a-long-name",
    "phone-with-a-long-name",
    "office-with-a-long-name",
    "vps-with-a-long-name",
];

impl World {
    pub fn new() -> Self {
        Self::called(["mac", "phone", "office", "vps"])
    }

    /// With the names of the Mac, the phone, the office computer and the machine.
    pub fn called([mac, phone, office, vps]: [&str; 4]) -> Self {
        let words = RecoveryKey::random();
        let (mut mac, mut server) = start(Kind::Computer, mac, &words);
        let mut phone = mac.pair(&mut server, Kind::Phone, phone);
        let mut office = mac.pair(&mut server, Kind::Computer, office);
        let vps = mac.pair(&mut server, Kind::Machine, vps);
        phone.follow(&server).unwrap();
        office.follow(&server).unwrap();
        Self {
            mac,
            phone,
            office,
            vps,
            server,
            words,
        }
    }

    pub fn everybody(&mut self) -> [&mut Person; 4] {
        [
            &mut self.mac,
            &mut self.phone,
            &mut self.office,
            &mut self.vps,
        ]
    }
}
