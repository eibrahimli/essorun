//! A user with a few devices and machines, and a server.

use essorun_core::{
    Refused,
    devices::{DeviceList, Edit, Kind, Known, ListChanges, Parts},
    id::Id,
    keys::{DeviceKeys, Signer},
    members::{Change, LetIn, Member, ServerState, ServerView},
    name::Name,
    pairing::{Offer, PairingCode, Welcome},
    recovery::RecoveryKey,
};

pub fn somebody(name: &str) -> (DeviceKeys, Known) {
    let keys = DeviceKeys::random();
    let known = Known {
        id: Id::random(),
        device: keys.id(),
        name: Name::new(name).unwrap(),
    };
    (keys, known)
}

/// What a device learns on the way to the newest list.
#[derive(Debug, PartialEq, Eq)]
pub struct News {
    pub changes: Vec<ListChanges>,
    pub let_in: Option<LetIn>,
    pub parts: Parts,
    pub refresh: bool,
}

pub struct Person {
    pub keys: DeviceKeys,
    pub known: Known,
    pub list: DeviceList,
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
        let followed = self.list.follow(&self.keys, view)?;
        self.list = followed.list;
        Ok(News {
            changes: followed.changes,
            let_in: followed.let_in,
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
        let news = self.follow(server).unwrap();
        assert_eq!((news.changes.len(), news.parts), (1, Parts::Good));
        assert!(!news.refresh);
    }

    pub fn remove(&mut self, server: &mut ServerState, gone: Signer) {
        let (signers, words) = (&[gone][..], None);
        self.change(server, Edit::Remove { signers, words });
    }

    /// Adds somebody new, who then joins with a code.
    pub fn pair(&mut self, server: &mut ServerState, kind: Kind, name: &str) -> Person {
        self.pair_as(server, kind, somebody(name))
    }

    pub fn pair_as(
        &mut self,
        server: &mut ServerState,
        kind: Kind,
        (keys, known): (DeviceKeys, Known),
    ) -> Person {
        let offer = Offer {
            id: known.id.clone(),
            device: known.device,
            kind,
            name: known.name.clone(),
        };
        let code = PairingCode::random();
        let locked = offer.lock(&code).unwrap();
        let offer = Offer::open(&code, kind, &locked).unwrap().user_agreed();
        let new = offer.known();
        let change = self.list.change(&self.keys.signing, Edit::Add(kind, &new));
        let change = change.unwrap_or_else(|_| self.make(Edit::Replace(&new)));
        server.apply(&change.to_bytes()).unwrap();
        self.follow(server).unwrap();
        let locked = Welcome::lock(&self.list, &code, &offer).unwrap();
        let welcome = Welcome::open(&code, &offer, &locked).unwrap().user_agreed();
        let joined = welcome.join(&keys, &server.view(known.device.signer, 0));
        let list = joined.unwrap().list;
        Person { keys, known, list }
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

/// A Mac that starts, and then a phone, a tablet and one machine. All of them
/// have list 4. The Mac set the words.
pub struct World {
    pub mac: Person,
    pub phone: Person,
    pub tablet: Person,
    pub vps: Person,
    pub server: ServerState,
    pub words: RecoveryKey,
}

pub fn start(name: &str, words: &RecoveryKey) -> (Person, ServerState) {
    let (keys, known) = somebody(name);
    let start = DeviceList::start(&known, &keys.signing, words).unwrap();
    let server = ServerState::start(&start.to_bytes()).unwrap();
    let view = server.view(known.device.signer, 0);
    let list = DeviceList::started(&start, None, &keys, &view);
    let list = list.unwrap().list;
    (Person { keys, known, list }, server)
}

impl World {
    pub fn new() -> Self {
        let words = RecoveryKey::random();
        let (mut mac, mut server) = start("mac", &words);
        let mut phone = mac.pair(&mut server, Kind::Device, "phone");
        let mut tablet = mac.pair(&mut server, Kind::Device, "tablet");
        let vps = mac.pair(&mut server, Kind::Machine, "vps");
        phone.follow(&server).unwrap();
        tablet.follow(&server).unwrap();
        Self {
            mac,
            phone,
            tablet,
            vps,
            server,
            words,
        }
    }

    pub fn everybody(&mut self) -> [&mut Person; 4] {
        [
            &mut self.mac,
            &mut self.phone,
            &mut self.tablet,
            &mut self.vps,
        ]
    }
}
