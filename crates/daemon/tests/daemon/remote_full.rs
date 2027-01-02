//! Devices of somebody else fill the real server while the real daemon works.

use std::os::fd::AsFd;

use essorun_connection::limits;
use essorun_core::api::{CommandOutcome, Problem as Refusal};
use essorun_server::test_frames::{
    OUTGOING_BODY_BYTES, OUTGOING_BYTES_PER_SIGNER, OWN_OUTGOING_BYTES,
};
use tokio::{io::AsyncReadExt, net::TcpStream, task::JoinSet};

use super::{faults::Relay, *};

const LARGEST: usize = limits::COMMAND + 4;

fn person(kind: MemberKind) -> (DeviceKeys, Known) {
    let keys = DeviceKeys::random();
    let known = Known {
        id: Id::random(),
        device: keys.id(),
        kind,
        name: Name::new("Somebody else").unwrap(),
    };
    (keys, known)
}

/// A new device reads the list with the help of one that is in it.
async fn join(from: &Device, keys: DeviceKeys, known: &Known, address: &ServerAddress) -> Device {
    let code = PairingCode::random();
    let welcome = Welcome::lock(&from.list, &code, known).unwrap();
    let list = Welcome::open(&code, known, &welcome)
        .unwrap()
        .user_agreed()
        .join(&keys, &from.saved.view(keys.id().signer, 0), None)
        .unwrap()
        .list;
    Device {
        client: Client::connect(address, &keys.signing).await.unwrap(),
        saved: from.saved.clone(),
        list,
        keys,
    }
}

/// A machine whose owner answers with as many bytes as a test wants.
struct Helper {
    id: Id,
    client: Client,
}

impl Helper {
    /// The device orders answers of these sizes and then hardly reads them.
    async fn fill(&mut self, device: &Device, sizes: &[usize], address: &ServerAddress) -> Held {
        let tcp = TcpStream::connect(address.socket().unwrap()).await.unwrap();
        let same = std::net::TcpStream::from(tcp.as_fd().try_clone_to_owned().unwrap());
        let mut line = TcpStream::from_std(same).unwrap();
        let mut client = Client::authenticate(tcp, address, &device.keys.signing)
            .await
            .unwrap();
        let order = [&[1], self.id.as_str().as_bytes(), &[1; 60]].concat();
        let mut answers = Vec::new();
        for size in sizes {
            let mut answer = ok(&mut client, Kind::Command, order.clone()).await;
            // The size of the whole frame, as the server counts it.
            answer.resize(size - 5, 1);
            answers.push(answer);
        }
        for answer in answers {
            ok(&mut self.client, Kind::Answer, answer).await;
        }
        let mut held = Held::new();
        held.spawn(async move {
            let _open = client;
            let mut some = [0; 32 * 1024];
            while matches!(line.read(&mut some).await, Ok(1..)) {
                sleep(Duration::from_secs(1)).await;
            }
        });
        held
    }
}

type Held = JoinSet<()>;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devices_that_do_not_read_never_take_the_machine_offline() {
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let (_server, address) = address(folder.path()).await;
    let relay = Relay::new(folder.path(), address.socket().unwrap()).await;
    let mut machine = Machine::with_real_workspaces(false);
    machine.settings["remote_proxy"] = json!(relay.address);
    machine.start();
    machine.add_project();
    let socket = machine.folder().join("private/daemon.sock");
    let mut owner = Device::start(&address, folder.path()).await;
    let daemon = owner.pair(&socket, &address).await;

    // A stolen phone adds three phones and a machine.
    let (keys, known) = person(MemberKind::Phone);
    owner.change(Edit::Add(&known)).await;
    let mut stolen = join(&owner, keys, &known, &address).await;
    let more = [
        MemberKind::Phone,
        MemberKind::Phone,
        MemberKind::Phone,
        MemberKind::Machine,
    ]
    .map(person);
    for (_, known) in &more {
        stolen.change(Edit::Add(known)).await;
    }
    let view = stolen
        .saved
        .view(owner.keys.id().signer, owner.list.number());
    owner.list = owner.list.follow(&owner.keys, &view, None).unwrap().list;
    owner.saved = stolen.saved.clone();
    let mut phones = Vec::new();
    let mut helper = None;
    for (keys, known) in more {
        if known.kind == MemberKind::Machine {
            let mut client = Client::connect(&address, &keys.signing).await.unwrap();
            let confirm = owner.list.confirm(&known.id, &keys.signing);
            ok(&mut client, Kind::Confirm, confirm).await;
            let id = known.id;
            helper = Some(Helper { id, client });
        } else {
            phones.push(join(&owner, keys, &known, &address).await);
        }
    }
    let mut helper = helper.unwrap();
    owner.ready(&daemon).await;
    let logins = relay.count(Kind::Proof);

    // One phone waits for an answer, and holds all that one key may have.
    relay.busy_for(Some((Kind::Answer, &[])));
    let order = stolen.command(&daemon, Moment::now(), Request::Status);
    stolen.dispatch(&order).await;
    let share = [LARGEST, OUTGOING_BYTES_PER_SIGNER - LARGEST];
    let full = [share[0], share[1], OWN_OUTGOING_BYTES];
    let first = helper.fill(&stolen, &full, &address).await;
    relay.busy_for(None);
    timeout(WAIT, async {
        while stolen.client.receive().await.is_ok() {}
    })
    .await
    .expect("the server cuts the phone that does not read");
    owner.ready(&daemon).await;
    assert_eq!(relay.count(Kind::Proof), logins);

    // All four fill the common room. The last one has room left in its share.
    let mut held = vec![first];
    for phone in &phones[..2] {
        held.push(helper.fill(phone, &share, &address).await);
    }
    let rest = OUTGOING_BODY_BYTES - 3 * OUTGOING_BYTES_PER_SIGNER;
    let last = &mut phones[2];
    relay.busy_for(Some((Kind::Answer, &[])));
    let new = machine.new_session(PRIVATE_TEXT);
    let order = last.command(&daemon, Moment::now(), Request::Start(new));
    let route = last.dispatch(&order).await;
    let sizes = [rest, OWN_OUTGOING_BYTES];
    held.push(helper.fill(last, &sizes, &address).await);
    let answers = relay.count(Kind::Answer);
    relay.busy_for(None);
    timeout(WAIT, async {
        while relay.count(Kind::Answer) < answers + 2 {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the daemon tries the answer again");

    // Meanwhile everything else goes on, over the same connection.
    for _ in 0..3 {
        owner.ready(&daemon).await;
    }
    let other = machine.start_session("say a copy");
    machine.wait_for(&other, SessionState::Ready);
    timeout(WAIT, async {
        while owner.session_info(&daemon, &other).await.is_none() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the machine still copies");
    sleep(Duration::from_secs(4)).await;
    let tries = relay.count(Kind::Answer) - answers - 3;
    assert!((2..=8).contains(&tries), "{tries} tries");
    let early = timeout(Duration::from_millis(100), last.answer(&order, &route)).await;
    assert!(early.is_err());
    assert_eq!(relay.count(Kind::Proof), logins);

    // With room again, the same answer arrives, and nothing ran twice.
    drop(held.remove(0));
    let answer = timeout(Duration::from_secs(40), last.answer(&order, &route)).await;
    assert!(matches!(answer, Ok(Reply::Session(_))), "{answer:?}");
    assert!(matches!(
        last.send(&order).await,
        Reply::Problem(Refusal::UncertainOutcome {
            outcome: CommandOutcome::Repeated,
            ..
        })
    ));
    let messages = machine.messages();
    let ran = messages.iter().filter(|text| *text == PRIVATE_TEXT);
    assert_eq!(ran.count(), 1);
    assert_eq!(relay.count(Kind::Proof), logins);
}
