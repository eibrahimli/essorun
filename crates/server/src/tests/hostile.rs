//! Devices that are in the list, but belong to somebody else now.

use std::{os::fd::AsFd, sync::Arc};

use super::{
    repairs::{Raw, raw, say, sealed},
    *,
};
use crate::{limits, peers::FrameMemory};
use essorun_connection::{State, limits as wire, put_part, write};
use essorun_core::keys::Signer;
use tokio::{
    io::AsyncReadExt,
    net::{TcpSocket, TcpStream},
    task::JoinSet,
    time::sleep,
};

const MIB: usize = 1024 * 1024;
/// A full piece of a file, in base64 inside a locked command.
const PIECE: usize = 1_398_104;
/// Often enough to keep a transfer from ending.
const DRIP: Duration = Duration::from_secs(1);

/// A phone that somebody stole, and what it added to the list.
struct Hostile {
    phones: Vec<Person>,
    machine: Person,
    writer: Client,
    held: JoinSet<()>,
}

async fn with_server() -> (tempfile::TempDir, Running, Arc<FrameMemory>) {
    let folder = private_folder();
    let server = Server::bind(Config::for_tests(folder.path()))
        .await
        .unwrap();
    let memory = server.service.lock().unwrap().frame_memory.clone();
    let running = Running {
        address: server.address().unwrap(),
        task: tokio::spawn(server.run()),
    };
    (folder, running, memory)
}

impl Hostile {
    /// The phone adds three phones and a machine, all by itself.
    async fn join(members: &mut Members, owner: &mut Client, address: &ServerAddress) -> Self {
        let stolen = Person::new(MemberKind::Phone);
        members.add(owner, &stolen).await;
        let mut list = repairs::joined(members, &stolen);
        let signer = stolen.keys.id().signer;
        let mut peer = stolen.connect(address).await;
        let machine = Person::new(MemberKind::Machine);
        let mut phones = vec![stolen];
        phones.extend([(); 3].map(|()| Person::new(MemberKind::Phone)));
        for new in phones[1..].iter().chain([&machine]) {
            let change = list
                .change(&phones[0].keys.signing, Edit::Add(&new.known))
                .unwrap();
            members.change(&mut peer, &change).await;
            let view = members.saved.view(signer, list.number());
            list = list
                .follow(&phones[0].keys, &view, Some(&change))
                .unwrap()
                .list;
        }
        let writer = members.ready(&machine, address).await;
        Self {
            phones,
            machine,
            writer,
            held: JoinSet::new(),
        }
    }

    /// The phones order answers and then hardly read them. Every phone takes
    /// as much of the way out as the server gives to one key.
    async fn fill_the_way_out(&mut self, address: &ServerAddress, memory: &FrameMemory) {
        for phone in 0..self.phones.len() {
            let largest = wire::COMMAND + 4;
            for most in [largest, limits::OUTGOING_BYTES_PER_SIGNER - largest] {
                let size = most.min(memory.left()[1]);
                if size > 0 {
                    self.order_an_answer(phone, size, address).await;
                }
            }
        }
        assert_eq!(memory.left()[1], 0);
    }

    async fn order_an_answer(&mut self, phone: usize, size: usize, address: &ServerAddress) {
        let tcp = TcpSocket::new_v4().unwrap();
        tcp.set_recv_buffer_size(32 * 1024).unwrap();
        let tcp = tcp.connect(address.socket().unwrap()).await.unwrap();
        let same = std::net::TcpStream::from(tcp.as_fd().try_clone_to_owned().unwrap());
        let mut line = TcpStream::from_std(same).unwrap();
        let Raw { mut read, mut send } = raw(tcp, address, &self.phones[phone].keys.signing).await;
        let mut order = vec![1];
        order.extend_from_slice(self.machine.known.id.as_str().as_bytes());
        order.extend([1; 60]);
        write(&mut send, &Frame::new(Kind::Command, order))
            .await
            .unwrap();
        let mut answer = loop {
            let reply = read.read(State::Member).await.unwrap();
            if reply.kind == Kind::Ok {
                break reply.body;
            }
            assert!(reply.kind.is_news(), "{reply:?} {:?}", reply.body);
        };
        // The size of the whole frame, as the server counts it.
        answer.resize(size - 5, 1);
        ok(&mut self.writer, Kind::Answer, answer).await;
        self.held.spawn(async move {
            let _open = (read, send);
            let mut some = [0; 32 * 1024];
            while matches!(line.read(&mut some).await, Ok(1..)) {
                sleep(DRIP).await;
            }
        });
    }

    /// The phones begin large messages and never finish them.
    async fn fill_the_way_in(&mut self, address: &ServerAddress, memory: &FrameMemory) {
        for size in [16 * MIB, limits::OWN_BODY_BYTES] {
            for phone in &self.phones {
                let tcp = TcpStream::connect(address.socket().unwrap()).await.unwrap();
                let Raw { read, mut send } = raw(tcp, address, &phone.keys.signing).await;
                self.held.spawn(async move {
                    let _read = read;
                    let head = ((size + 1) as u32).to_be_bytes();
                    let mut next = [&head[..], &[Kind::Command as u8]].concat();
                    while send.write_all(&next).await.is_ok() && send.flush().await.is_ok() {
                        next = vec![7];
                        sleep(DRIP).await;
                    }
                });
            }
            let full = async {
                while memory.left()[0] > 0 {
                    sleep(Duration::from_millis(5)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(5), full)
                .await
                .expect("the phones should fill the way in");
        }
        // Also the bodies in the phones' own parts have begun now.
        sleep(Duration::from_millis(200)).await;
    }

    fn signers(&self) -> Vec<Signer> {
        let all = self.phones.iter().chain([&self.machine]);
        all.map(|person| person.keys.id().signer).collect()
    }
}

/// A piece of a file goes to the machine, and an answer of this size comes back.
async fn piece_and_answer(
    members: &Members,
    owner: &mut Client,
    machine: &Person,
    writer: &mut Client,
    answer: usize,
) {
    let piece = say(members, machine, "x".repeat(PIECE));
    assert!(piece.len() > PIECE && piece.len() < limits::OWN_BODY_BYTES);
    let route = ok(owner, Kind::Command, piece.clone()).await;
    let arrived = news(writer, Kind::ForwardCommand).await;
    assert!(arrived.body == [&route, &piece[..]].concat());
    let mut reply = route;
    reply.resize(answer, 1);
    ok(writer, Kind::Answer, reply.clone()).await;
    assert!(news(owner, Kind::ForwardAnswer).await.body == reply);
}

/// Everything that the owner needs while the attack runs.
#[tokio::test]
async fn hostile_devices_in_both_directions_never_shut_the_owner_out() {
    let (folder, running, memory) = with_server().await;
    let all = memory.left();
    let address = &running.address;
    let mut members = Members::start(folder.path(), &running).await;
    let mut owner = members.owner.connect(address).await;
    let machine = Person::new(MemberKind::Machine);
    members.add(&mut owner, &machine).await;
    let mut hostile = Hostile::join(&mut members, &mut owner, address).await;
    let mut writer = members.ready(&machine, address).await;
    drop(owner);
    let began = std::time::Instant::now();
    hostile.fill_the_way_out(address, &memory).await;
    println!("the way out is full after {:?}", began.elapsed());
    hostile.fill_the_way_in(address, &memory).await;
    println!("both are full after {:?}", began.elapsed());
    assert_eq!(memory.left(), [0, 0]);

    // The owner signs in and reads the list, as the tool does before each action.
    let mut owner = members.owner.connect(address).await;
    let before = (members.list.number() - 1).to_be_bytes();
    let newest = ask(&mut owner, Kind::Links, before).await;
    assert_eq!(newest.kind, Kind::Data);
    assert!(newest.body.len() > limits::UNGUARDED_OUTGOING_BYTES);
    let inventory = machine.known.id.as_str().as_bytes();
    let inventory = ask(&mut owner, Kind::Inventory, inventory).await;
    assert_eq!(inventory.kind, Kind::Data);

    piece_and_answer(&members, &mut owner, &machine, &mut writer, 6000).await;
    piece_and_answer(&members, &mut owner, &machine, &mut writer, 200 * 1024).await;

    // The machine connects again and copies a session with a full page.
    drop(writer);
    let mut writer = members.ready(&machine, address).await;
    let session = Id::random();
    let key = SessionKey::new(&members.list, &session, &machine.keys.signing).unwrap();
    ok(&mut writer, Kind::Envelope, key.envelope().to_bytes()).await;
    let mut batch = Vec::new();
    for number in 1..=2 {
        let entry = sealed(&members, &machine, &key, number, &vec![b'x'; 500_000]);
        put_part(&mut batch, &entry);
    }
    ok(&mut writer, Kind::EntryBatch, batch).await;
    let large = sealed(&members, &machine, &key, 3, &vec![b'x'; PIECE]);
    ok(&mut writer, Kind::Entry, large).await;
    piece_and_answer(&members, &mut owner, &machine, &mut writer, 6000).await;

    // All this happened while the attack ran.
    println!("the owner is done after {:?}", began.elapsed());
    assert_eq!(memory.left(), [0, 0]);
    let signers = hostile.signers();
    let removal = Edit::Remove {
        signers: &signers,
        words: None,
    };
    let removal = members
        .list
        .change(&members.owner.keys.signing, removal)
        .unwrap();
    members.change(&mut owner, &removal).await;
    let freed = async {
        while memory.left() != all {
            sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), freed)
        .await
        .expect("a removal frees everything that the devices held");
    while hostile.writer.receive().await.is_ok() {}
}
