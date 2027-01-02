use super::*;
use essorun_core::{
    devices::{DeviceList, Edit, Known},
    keys::{DeviceKeys, SigningKey},
    members::Change,
    name::Name,
    pairing::{PairingCode, StartCode, Welcome},
    recovery::RecoveryKey,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};

fn fixture() -> (
    tempfile::TempDir,
    Service,
    DeviceKeys,
    RecoveryKey,
    ServerState,
) {
    let (folder, service, keys, words, first) = start_fixture();
    let state = ServerState::start(&first.to_bytes()).unwrap();
    (folder, service, keys, words, state)
}

fn start_fixture() -> (tempfile::TempDir, Service, DeviceKeys, RecoveryKey, Change) {
    let folder = tempfile::tempdir().unwrap();
    let service = Service::load(Db::open(folder.path()).unwrap()).unwrap();
    let keys = DeviceKeys::random();
    let words = RecoveryKey::random();
    let owner = Known {
        id: Id::random(),
        device: keys.id(),
        kind: MemberKind::Computer,
        name: Name::new("Owner").unwrap(),
    };
    let first = DeviceList::start(&owner, &keys.signing, &words).unwrap();
    (folder, service, keys, words, first)
}

fn attach(
    service: &mut Service,
    signer: Signer,
) -> (u64, Access, impl FnMut() -> Option<Frame> + use<>) {
    attach_from(service, [127, 0, 0, 1], signer)
}

fn attach_from(
    service: &mut Service,
    address: [u8; 4],
    signer: Signer,
) -> (u64, Access, impl FnMut() -> Option<Frame> + use<>) {
    let (peer, _) = service.accept(address.into()).unwrap();
    let (out, reply) = Outbox::recorded();
    let access = service.attach(peer, signer, out).unwrap();
    (peer, access, reply)
}

fn binding(signer: Signer, connection: u8, server: u8) -> login::StartBinding {
    login::StartBinding::new(
        signer,
        &[42; 32],
        &login::Binding {
            public_key: &[server; 32],
            exporter: [connection; 32],
        },
    )
}

pub(super) fn prove_current(service: &mut Service, peer: u64) {
    let signer = service.peers[&peer].signer;
    let context = binding(signer, 99, 44);
    let proof = context.prove(&service.approval.as_ref().unwrap().code);
    service.bind_start(peer, context);
    assert!(service.handle(peer, Frame::new(Kind::StartProof, proof.into())));
}

#[test]
fn a_start_needs_proof_before_and_during_approval() {
    let (_folder, mut service, keys, _, state) = fixture();
    let (peer, _, mut reply) = attach(&mut service, keys.signing.signer());
    let begin = || Frame::new(Kind::BeginStart, vec![0]);
    assert!(service.handle(peer, begin()));
    assert_eq!(reply(), Some(Frame::problem(Problem::Forbidden)));
    let (_, mut prompts, _) = service.open_approval(StartMode::First).unwrap();
    assert!(service.handle(peer, begin()));
    let begun = reply();
    let known = Known {
        id: state.head().devices()[0].id.clone(),
        device: keys.id(),
        kind: MemberKind::Computer,
        name: Name::new("Owner").unwrap(),
    };
    let change = DeviceList::start(&known, &keys.signing, &RecoveryKey::random()).unwrap();
    assert!(service.handle(peer, Frame::new(Kind::Start, change.to_bytes())));
    assert!(prompts.try_recv().is_err());
    assert_eq!(begun, Some(Frame::problem(Problem::Forbidden)));
    assert_eq!(reply(), Some(Frame::problem(Problem::Forbidden)));
}

#[test]
fn a_words_key_without_proof_gets_a_strangers_role_and_reply() {
    let (_folder, mut service, _, words, state) = fixture();
    service.db.save_members(&state, false, false).unwrap();
    service.members = Some(state);
    let (peer, access, mut reply) = attach(&mut service, words.public().signer);
    assert_eq!(access.role(), Role::Unknown);
    let page = || Frame::new(Kind::WordsState, 0u64.to_be_bytes().into());
    assert!(service.handle(peer, page()));
    assert_eq!(reply(), Some(Frame::problem(Problem::Forbidden)));
    let _local = service.open_approval(StartMode::New).unwrap();
    assert!(service.handle(peer, page()));
    assert_eq!(reply(), Some(Frame::problem(Problem::Forbidden)));
    prove_current(&mut service, peer);
    assert_eq!(reply(), Some(Frame::empty(Kind::Ok)));
    assert!(service.handle(peer, page()));
    assert_eq!(reply().unwrap().kind, Kind::Data);
}

#[test]
fn a_disconnected_proposer_can_prove_again_and_resume_the_same_review() {
    let (_folder, mut service, keys, _, state) = fixture();
    let signer = keys.signing.signer();
    let (ticket, mut prompts, _notices) = service.open_approval(StartMode::First).unwrap();
    let known = Known {
        id: state.head().devices()[0].id.clone(),
        device: keys.id(),
        kind: MemberKind::Computer,
        name: Name::new("Owner").unwrap(),
    };
    let change = DeviceList::start(&known, &keys.signing, &RecoveryKey::random()).unwrap();
    let proposal = || Frame::new(Kind::Start, change.to_bytes());
    let (first, _, mut reply) = attach(&mut service, signer);
    prove_current(&mut service, first);
    assert_eq!(reply(), Some(Frame::empty(Kind::Ok)));
    assert!(service.handle(first, proposal()));
    assert!(prompts.try_recv().unwrap().contains("Compare these words"));
    service.disconnect(first);

    let (second, _, mut reply) = attach(&mut service, signer);
    assert!(service.handle(second, proposal()));
    assert_eq!(reply(), Some(Frame::problem(Problem::Forbidden)));
    prove_current(&mut service, second);
    assert_eq!(reply(), Some(Frame::empty(Kind::Ok)));
    assert!(service.handle(second, proposal()));
    assert!(prompts.try_recv().is_err());
    assert_eq!(
        service.approve(ticket, b"yes"),
        ("Saved. The device can reconnect.\n", false)
    );
    assert_eq!(service.head(), Some(change.link().name().to_bytes()));
}

#[test]
fn a_start_proof_belongs_to_one_approval_connection_signer_and_server() {
    let (_folder, mut service, keys, _, _) = fixture();
    let first = service.open_approval(StartMode::First).unwrap();
    let old_text = service.start_code(first.0).unwrap();
    let old = StartCode::from_text(&old_text).unwrap();
    service.cancel_approval(first.0);
    let second = service.open_approval(StartMode::First).unwrap();
    let text = service.start_code(second.0).unwrap();
    let code = StartCode::from_text(&text).unwrap();
    assert!(code != old);
    assert!(PairingCode::from_text(&text).is_err());
    assert!(StartCode::from_text(&PairingCode::random().to_secret_text()).is_err());
    let signer = keys.signing.signer();
    let (peer, _, mut reply) = attach(&mut service, signer);
    let correct = binding(signer, 1, 2).prove(&code);
    service.bind_start(peer, binding(signer, 1, 2));
    for proof in [
        binding(signer, 1, 2).prove(&old),
        binding(signer, 2, 2).prove(&code),
        binding(signer, 1, 3).prove(&code),
        binding(DeviceKeys::random().signing.signer(), 1, 2).prove(&code),
    ] {
        assert!(service.handle(peer, Frame::new(Kind::StartProof, proof.into())));
        assert_eq!(reply(), Some(Frame::problem(Problem::Forbidden)));
    }
    assert!(service.handle(peer, Frame::new(Kind::StartProof, correct.into())));
    assert_eq!(reply(), Some(Frame::empty(Kind::Ok)));
    service.cancel_approval(second.0);
    assert!(service.handle(peer, Frame::new(Kind::StartProof, correct.into())));
    assert_eq!(reply(), Some(Frame::problem(Problem::Forbidden)));
    assert!(service.status().contains("Refused start proofs: 5."));
    assert!(!service.status().contains(text.as_str()));
}

#[tokio::test]
async fn the_local_terminal_gets_the_code_and_closing_it_ends_the_approval() {
    let (_folder, mut service, keys, _, _) = fixture();
    let identity = service.db.load_identity().unwrap();
    service.use_identity(identity);
    let service = Arc::new(std::sync::Mutex::new(service));
    let (terminal, socket) = UnixStream::pair().unwrap();
    let task = tokio::spawn(crate::admin::serve(
        service.clone(),
        socket,
        vec![crate::listeners::Listening {
            address: "127.0.0.1:7443".parse().unwrap(),
            open: true,
        }],
    ));
    let mut terminal = BufReader::new(terminal);
    terminal
        .get_mut()
        .write_all(b"first-start\n")
        .await
        .unwrap();
    let mut line = zeroize::Zeroizing::new(String::new());
    terminal.read_line(&mut line).await.unwrap();
    assert!(
        line.trim()
            .parse::<ServerAddress>()
            .unwrap()
            .keys()
            .is_some()
    );
    line.clear();
    terminal.read_line(&mut line).await.unwrap();
    let text = line.trim().strip_prefix("Start code: ").unwrap();
    let code = StartCode::from_text(text).unwrap();
    let (peer, proof) = {
        let mut service = service.lock().unwrap();
        assert!(!service.status().contains(text));
        let (peer, _, _) = attach(&mut service, keys.signing.signer());
        let context = binding(keys.signing.signer(), 11, 12);
        let proof = context.prove(&code);
        service.bind_start(peer, context);
        assert!(service.prove_start(peer, &proof).is_ok());
        (peer, proof)
    };
    drop(terminal);
    task.await.unwrap();
    assert_eq!(
        service.lock().unwrap().prove_start(peer, &proof),
        Err(Problem::Forbidden)
    );
}

#[test]
fn a_stranger_gets_the_same_replies_across_server_states() {
    let (_folder, mut service, keys, _, state) = fixture();
    let (peer, role, mut reply) = attach(&mut service, keys.signing.signer());
    assert_eq!(role.role(), Role::Unknown);
    let slot = Id::random();
    let requests = [
        Frame::new(Kind::Links, 0u64.to_be_bytes().into()),
        Frame::empty(Kind::Begin),
        Frame::new(Kind::BeginStart, vec![1]),
        Frame::empty(Kind::Start),
        Frame::empty(Kind::CatchUp),
        Frame::empty(Kind::RestoreChange),
        Frame::new(Kind::WordsState, 0u64.to_be_bytes().into()),
        Frame::empty(Kind::LetIn),
        Frame::new(Kind::TakeWelcome, slot.as_str().as_bytes().into()),
        Frame::empty(Kind::Confirmations),
        Frame::empty(Kind::Presence),
    ];
    let mut replies = |peer, service: &mut Service| {
        requests
            .iter()
            .map(|frame| {
                assert!(service.handle(peer, frame.clone()));
                reply().unwrap()
            })
            .collect::<Vec<_>>()
    };
    let empty = replies(peer, &mut service);
    let first = service.open_approval(StartMode::First).unwrap();
    assert_eq!(replies(peer, &mut service), empty);
    service.cancel_approval(first.0);
    let stranger = DeviceKeys::random();
    service.disconnect(peer);
    service.members = Some(state);
    let (peer, access, mut reply) = attach(&mut service, stranger.signing.signer());
    assert_eq!(access.role(), Role::Unknown);
    let mut replies = |service: &mut Service| {
        requests
            .iter()
            .map(|frame| {
                assert!(service.handle(peer, frame.clone()));
                reply().unwrap()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(replies(&mut service), empty);
    let (owner, _, _reply) = attach(&mut service, keys.signing.signer());
    let open = Id::random();
    assert!(service.handle(
        owner,
        Frame::new(Kind::TakeOffer, open.as_str().as_bytes().into())
    ));
    assert_eq!(replies(&mut service), empty);
    let new = service.open_approval(StartMode::New).unwrap();
    assert_eq!(replies(&mut service), empty);
    service.cancel_approval(new.0);
    let restore = service.open_approval(StartMode::Restore).unwrap();
    assert_eq!(replies(&mut service), empty);
    service.cancel_approval(restore.0);
    assert_eq!(replies(&mut service), empty);
}

#[tokio::test(start_paused = true)]
async fn machine_pairing_waits_in_either_order_and_closes_with_the_opener() {
    pairing_waits_in_either_order(MemberKind::Machine).await;
}

#[tokio::test(start_paused = true)]
async fn computer_pairing_waits_in_either_order_and_closes_with_the_opener() {
    pairing_waits_in_either_order(MemberKind::Computer).await;
}

async fn pairing_waits_in_either_order(kind: MemberKind) {
    let (_folder, mut service, keys, _, state) = fixture();
    service.members = Some(state);
    let (owner, _, mut received) = attach(&mut service, keys.signing.signer());
    let applicant = Known {
        id: Id::random(),
        device: DeviceKeys::random().id(),
        kind,
        name: Name::new("Applicant").unwrap(),
    };
    let signer = applicant.device.signer;
    let code = PairingCode::random();
    let slot = |code: &PairingCode| code.slot().as_str().as_bytes().to_vec();
    let wrong = slot(&PairingCode::random());
    let (wrong_peer, _, mut wrong_reply) = attach(&mut service, signer);
    assert!(service.handle(wrong_peer, Frame::new(Kind::PairWait, wrong)));
    let opened = slot(&code);
    assert!(service.handle(owner, Frame::new(Kind::TakeOffer, opened.clone())));
    assert!(received().is_none());
    assert!(wrong_reply().is_none());
    service.disconnect(wrong_peer);
    let (first, _, mut first_reply) = attach(&mut service, signer);
    let wait = || Frame::new(Kind::PairWait, opened.clone());
    assert!(service.handle(first, wait()));
    assert_eq!(first_reply(), Some(Frame::empty(Kind::Ok)));
    service.disconnect(first);
    let (again, _, mut again_reply) = attach(&mut service, signer);
    assert!(service.handle(again, wait()));
    assert_eq!(again_reply(), Some(Frame::empty(Kind::Ok)));
    let bytes = applicant.offer(&code).unwrap();
    assert!(service.handle(
        again,
        Frame::new(Kind::Offer, [&opened[..], &bytes].concat())
    ));
    assert_eq!(received(), Some(Frame::new(Kind::Data, bytes.clone())));
    assert_eq!(again_reply(), Some(Frame::empty(Kind::Ok)));
    service.disconnect(again);
    let next_code = PairingCode::random();
    let next = slot(&next_code);
    let (waiting, _, mut waiting_reply) = attach(&mut service, signer);
    let bytes = applicant.offer(&next_code).unwrap();
    assert!(service.handle(waiting, Frame::new(Kind::PairWait, next.clone())));
    assert!(waiting_reply().is_none());
    assert!(service.handle(owner, Frame::new(Kind::TakeOffer, next.clone())));
    assert_eq!(waiting_reply(), Some(Frame::empty(Kind::Ok)));
    service.disconnect(owner);
    assert!(!service.peers.contains_key(&waiting));
    let (waiting, _, mut waiting_reply) = attach(&mut service, signer);
    assert!(service.handle(waiting, Frame::new(Kind::PairWait, next.clone())));
    assert!(waiting_reply().is_none());
    assert!(service.handle(
        waiting,
        Frame::new(Kind::Offer, [&next[..], &bytes].concat())
    ));
    assert!(waiting_reply().is_none());
    assert_eq!(service.pairs.len(), 1);
    let (owner, _, mut received) = attach(&mut service, keys.signing.signer());
    let nobody = slot(&PairingCode::random());
    assert!(service.handle(owner, Frame::new(Kind::TakeOffer, nobody)));
    assert!(received().is_none());
    tokio::time::advance(wire::PAIR_OPEN).await;
    service.maintain().unwrap();
    assert_eq!(received(), Some(Frame::problem(Problem::Missing)));
}

#[test]
fn an_unsolicited_pairing_offer_has_no_reply_or_saved_offer() {
    let (_folder, mut service, keys, _, state) = fixture();
    service.members = Some(state);
    let stranger = DeviceKeys::random();
    let (peer, _, mut reply) = attach(&mut service, stranger.signing.signer());
    let slot = Id::random();
    let body = [slot.as_str().as_bytes(), &[1; 42]].concat();
    assert!(service.handle(peer, Frame::new(Kind::Offer, body)));
    assert!(reply().is_none());
    let (owner, _, mut reply) = attach(&mut service, keys.signing.signer());
    while reply().is_some() {}
    assert!(service.handle(
        owner,
        Frame::new(Kind::TakeOffer, slot.as_str().as_bytes().into())
    ));
    assert!(reply().is_none());
}

fn first_change(keys: &DeviceKeys) -> Change {
    let owner = Known {
        id: Id::random(),
        device: keys.id(),
        kind: MemberKind::Computer,
        name: Name::new("Owner").unwrap(),
    };
    DeviceList::start(&owner, &keys.signing, &RecoveryKey::random()).unwrap()
}

#[test]
fn only_a_new_proof_takes_over_from_a_proposer_that_went_silent() {
    let (_folder, mut service, keys, _, _) = fixture();
    let signer = keys.signing.signer();
    let (ticket, mut prompts, _notices) = service.open_approval(StartMode::First).unwrap();
    let change = first_change(&keys);
    let start = |change: &Change| Frame::new(Kind::Start, change.to_bytes());
    let (silent, _, _silent_reply) = attach(&mut service, signer);
    prove_current(&mut service, silent);
    assert!(service.handle(silent, start(&change)));
    assert!(prompts.try_recv().is_ok());

    // The same key signs in again. That alone, and a wrong proof, change nothing.
    let (peer, access, mut reply) = attach(&mut service, signer);
    assert_eq!(access, Access::Unknown);
    assert!(service.handle(peer, Frame::new(Kind::StartProof, vec![0; 32])));
    assert_eq!(reply(), Some(Frame::problem(Problem::Forbidden)));
    assert!(service.handle(peer, start(&change)));
    assert_eq!(reply(), Some(Frame::problem(Problem::Forbidden)));
    assert!(service.peers.contains_key(&silent));

    prove_current(&mut service, peer);
    assert_eq!(reply(), Some(Frame::empty(Kind::Ok)));
    assert!(!service.peers.contains_key(&silent));
    // Another list, or another key with the code, cannot use the words on the screen.
    assert!(service.handle(peer, start(&first_change(&keys))));
    assert_eq!(reply(), Some(Frame::problem(Problem::Busy)));
    let other = DeviceKeys::random();
    let (guest, _, mut guest_reply) = attach(&mut service, other.signing.signer());
    prove_current(&mut service, guest);
    assert_eq!(guest_reply(), Some(Frame::empty(Kind::Ok)));
    assert!(service.handle(guest, start(&first_change(&other))));
    assert_eq!(guest_reply(), Some(Frame::problem(Problem::Busy)));
    assert!(service.peers.contains_key(&peer));

    assert!(service.handle(peer, start(&change)));
    assert!(reply().is_none() && prompts.try_recv().is_err());
    assert!(service.approve(ticket, b"yes").0.starts_with("Saved."));
    assert_eq!(service.head(), Some(change.link().name().to_bytes()));
    assert_eq!(service.approve(ticket, b"yes").0, "The approval ended.\n");
}

#[test]
fn the_words_without_the_code_cannot_cut_the_connection_that_proved_it() {
    let (_folder, mut service, _, words, state) = fixture();
    service.members = Some(state);
    let _local = service.open_approval(StartMode::New).unwrap();
    let signer = words.public().signer;
    let (proven, _, _reply) = attach(&mut service, signer);
    prove_current(&mut service, proven);
    let mut before = 0;
    for host in 1..=3 {
        let (finder, access, _reply) = attach_from(&mut service, [10, 0, 0, host], signer);
        assert_eq!(access, Access::Unknown);
        // The finder still has one place for all its logins.
        assert!(!service.peers.contains_key(&before));
        assert!(service.peers.contains_key(&proven));
        before = finder;
    }
}

#[tokio::test(start_paused = true)]
async fn a_shown_proposal_leaves_a_place_for_its_reconnecting_device() {
    let (_folder, mut service, keys, _, _) = fixture();
    let (ticket, mut prompts, _notices) = service.open_approval(StartMode::First).unwrap();
    let mut earlier = Vec::new();
    for _ in 0..limits::PROVEN_STRANGERS {
        let (peer, _, reply) = attach(&mut service, SigningKey::random().signer());
        prove_current(&mut service, peer);
        earlier.push((peer, reply));
    }

    let signer = keys.signing.signer();
    let change = first_change(&keys);
    let proposal = || Frame::new(Kind::Start, change.to_bytes());
    let (silent, _, _silent_reply) = attach(&mut service, signer);
    prove_current(&mut service, silent);
    assert!(service.handle(silent, proposal()));
    assert!(prompts.try_recv().is_ok());
    tokio::time::advance(limits::LOGIN_GRACE).await;

    let (peer, _, _reply) = attach(&mut service, signer);
    assert!(service.peers.contains_key(&silent));
    assert!(!service.peers.contains_key(&earlier.last().unwrap().0));
    assert!(service.peers.contains_key(&earlier[0].0));
    prove_current(&mut service, peer);
    assert!(service.handle(peer, proposal()));
    assert!(prompts.try_recv().is_err());
    assert_eq!(
        service.approve(ticket, b"yes"),
        ("Saved. The device can reconnect.\n", false)
    );
}

#[tokio::test(start_paused = true)]
async fn strangers_cannot_push_out_a_proven_start_and_the_code_does_not_take_every_place() {
    let (_folder, mut service, keys, _, _) = fixture();
    let _local = service.open_approval(StartMode::First).unwrap();
    let mut replies = Vec::new();
    let mut prove = |service: &mut Service, address, signer| {
        let (peer, _, reply) = attach_from(service, address, signer);
        prove_current(service, peer);
        replies.push(reply);
        peer
    };
    let home = [10, 0, 0, 1];
    let first = prove(&mut service, home, keys.signing.signer());
    // The same address keeps a place for a newcomer, also with more proven keys.
    for _ in 0..limits::UNKNOWN_PER_ADDRESS {
        tokio::time::advance(limits::LOGIN_GRACE).await;
        prove(&mut service, home, SigningKey::random().signer());
    }
    let mut last = 0;
    for host in 1..=3 * limits::UNKNOWN as u8 {
        tokio::time::advance(limits::LOGIN_GRACE).await;
        last = prove(
            &mut service,
            [10, 0, host, 1],
            SigningKey::random().signer(),
        );
    }
    assert!(service.peers.contains_key(&first));
    assert!(service.peers.contains_key(&last));
    let kept = service.peers.keys().filter(|&&id| id < last).count();
    assert_eq!(kept, limits::UNKNOWN - 1);
    // Everybody who came late can still be replaced, with or without the code.
    let protected = service.proven_strangers();
    assert_eq!(protected.len(), limits::PROVEN_STRANGERS);
    assert!(protected.contains(&first) && !protected.contains(&last));
}

#[tokio::test(start_paused = true)]
async fn eight_finished_pairings_leave_room_for_a_ninth_and_keep_their_welcomes() {
    let (_folder, mut service, keys, _, first) = start_fixture();
    let signer = keys.signing.signer();
    let state = ServerState::start(&first.to_bytes()).unwrap();
    let mut list = DeviceList::started(&first, None, &keys, &state.view(signer, 0))
        .unwrap()
        .list;
    service.db.save_members(&state, false, false).unwrap();
    service.members = Some(state);
    let (device, _, mut reply) = attach(&mut service, signer);
    let mut finished = Vec::new();

    for index in 0..limits::PAIRS_PER_DEVICE {
        if index == limits::CHANGES_PER_SIGNER {
            tokio::time::advance(limits::CHANGE_WINDOW).await;
        }
        let kind = if index % 2 == 0 {
            MemberKind::Machine
        } else {
            MemberKind::Computer
        };
        let code = PairingCode::random();
        let newcomer = offer_pair(&mut service, device, &mut reply, &code, kind);
        let change = list.change(&keys.signing, Edit::Add(&newcomer)).unwrap();
        assert!(service.handle(device, Frame::new(Kind::Change, change.to_bytes())));
        assert_eq!(reply(), Some(Frame::empty(Kind::Ok)));
        let view = service
            .members
            .as_ref()
            .unwrap()
            .view(signer, list.number());
        list = list.follow(&keys, &view, Some(&change)).unwrap().list;

        let slot = code.slot();
        let welcome = Welcome::lock(&list, &code, &newcomer).unwrap();
        assert!(service.handle(
            device,
            Frame::new(
                Kind::PairWelcome,
                [slot.as_str().as_bytes(), &welcome].concat(),
            )
        ));
        assert_eq!(reply(), Some(Frame::empty(Kind::Ok)));
        finished.push((slot, newcomer, welcome));
    }

    let ninth = Id::random();
    assert!(service.handle(
        device,
        Frame::new(Kind::TakeOffer, ninth.as_str().as_bytes().into())
    ));
    assert_eq!(
        reply().map(|frame| (frame.kind, frame.body)),
        None,
        "opening the ninth pairing"
    );
    assert!(service.pairs.contains_key(&ninth));
    assert_eq!(service.pairs.len(), limits::PAIRS_PER_DEVICE + 1);

    for (slot, newcomer, welcome) in finished {
        assert!(service.pairs.contains_key(&slot));
        let (peer, access, mut reply) = attach(&mut service, newcomer.device.signer);
        if newcomer.kind == MemberKind::Machine {
            assert_eq!(access, Access::Machine(newcomer.id));
        } else {
            assert_eq!(access, Access::Device(newcomer.id));
        }
        for _ in 0..2 {
            assert!(service.handle(
                peer,
                Frame::new(Kind::TakeWelcome, slot.as_str().as_bytes().into())
            ));
            assert_eq!(reply(), Some(Frame::new(Kind::Data, welcome.clone())));
        }
        service.disconnect(peer);
    }
}

#[test]
fn eight_offers_with_a_welcome_but_no_new_member_refuse_a_ninth_pairing() {
    let (_folder, mut service, keys, _, state) = fixture();
    service.members = Some(state);
    let (device, _, mut reply) = attach(&mut service, keys.signing.signer());
    for _ in 0..limits::PAIRS_PER_DEVICE {
        let code = PairingCode::random();
        offer_pair(&mut service, device, &mut reply, &code, MemberKind::Machine);
        assert!(service.handle(
            device,
            Frame::new(
                Kind::PairWelcome,
                [code.slot().as_str().as_bytes(), &[1; 42]].concat(),
            )
        ));
        assert_eq!(reply(), Some(Frame::empty(Kind::Ok)));
    }
    assert!(service.handle(
        device,
        Frame::new(Kind::TakeOffer, Id::random().as_str().as_bytes().into())
    ));
    assert_eq!(reply(), Some(Frame::problem(Problem::Busy)));
    assert_eq!(service.pairs.len(), limits::PAIRS_PER_DEVICE);
}

fn offer_pair(
    service: &mut Service,
    device: u64,
    reply: &mut impl FnMut() -> Option<Frame>,
    code: &PairingCode,
    kind: MemberKind,
) -> Known {
    let newcomer = Known {
        id: Id::random(),
        device: DeviceKeys::random().id(),
        kind,
        name: Name::new("New member").unwrap(),
    };
    let slot = code.slot();
    let slot = slot.as_str().as_bytes();
    assert!(service.handle(device, Frame::new(Kind::TakeOffer, slot.into())));
    assert!(reply().is_none());
    let (peer, access, mut offered) = attach(service, newcomer.device.signer);
    assert_eq!(access, Access::Unknown);
    assert!(service.handle(peer, Frame::new(Kind::PairWait, slot.into())));
    assert_eq!(offered(), Some(Frame::empty(Kind::Ok)));
    let offer = newcomer.offer(code).unwrap();
    assert!(service.handle(peer, Frame::new(Kind::Offer, [slot, &offer].concat())));
    assert_eq!(offered(), Some(Frame::empty(Kind::Ok)));
    assert_eq!(reply(), Some(Frame::new(Kind::Data, offer)));
    service.disconnect(peer);
    newcomer
}

#[tokio::test(start_paused = true)]
async fn one_device_opens_eight_slots_and_all_devices_together_128() {
    let (_folder, mut service, keys, _, state) = fixture();
    service.members = Some(state);
    let (owner, _, mut reply) = attach(&mut service, keys.signing.signer());
    let open = || Frame::new(Kind::TakeOffer, Id::random().as_str().as_bytes().into());
    for _ in 0..limits::PAIRS_PER_DEVICE {
        assert!(service.handle(owner, open()));
        assert!(reply().is_none());
    }
    assert!(service.handle(owner, open()));
    assert_eq!(reply(), Some(Frame::problem(Problem::Busy)));
    tokio::time::advance(wire::PAIR_OPEN).await;
    service.maintain().unwrap();
    for _ in 0..limits::PAIRS_PER_DEVICE {
        assert_eq!(reply(), Some(Frame::problem(Problem::Missing)));
    }
    assert!(service.pairs.is_empty());

    for _ in 0..limits::PAIRS {
        service.pairs.insert(
            Id::random(),
            Pair::taken(
                SigningKey::random().signer(),
                Instant::now() + limits::PAIR_LIFE,
            ),
        );
    }
    assert!(service.handle(owner, open()));
    assert_eq!(reply(), Some(Frame::problem(Problem::Busy)));
    assert_eq!(service.pairs.len(), limits::PAIRS);
    tokio::time::advance(limits::PAIR_LIFE).await;
    assert!(service.handle(owner, open()));
    assert!(reply().is_none());
    assert_eq!(service.pairs.len(), 1);
    service.disconnect(owner);
    assert!(service.pairs.is_empty());
}

#[test]
fn a_signer_with_a_taken_offer_is_refused_in_a_second_slot() {
    let (_folder, mut service, keys, _, state) = fixture();
    service.members = Some(state);
    let (owner, _, _reply) = attach(&mut service, keys.signing.signer());
    let signer = SigningKey::random().signer();
    for answer in [Frame::empty(Kind::Ok), Frame::problem(Problem::Busy)] {
        let slot = Id::random().as_str().as_bytes().to_vec();
        let (peer, _, mut reply) = attach(&mut service, signer);
        assert!(service.handle(owner, Frame::new(Kind::TakeOffer, slot.clone())));
        assert!(service.handle(peer, Frame::new(Kind::PairWait, slot.clone())));
        assert_eq!(reply(), Some(Frame::empty(Kind::Ok)));
        let offer = [&slot[..], &[1; 42]].concat();
        assert!(service.handle(peer, Frame::new(Kind::Offer, offer)));
        assert_eq!(reply(), Some(answer));
    }
}

#[tokio::test(start_paused = true)]
async fn one_address_can_wait_for_a_pairing_through_repeated_cuts() {
    let (_folder, mut service, _, _, state) = fixture();
    service.members = Some(state);
    let signer = SigningKey::random().signer();
    let mut backoff = essorun_connection::Backoff::for_pairing();
    let start = Instant::now();
    while start.elapsed() < limits::PAIR_LIFE {
        let (peer, _) = service.accept([10, 0, 0, 1].into()).unwrap();
        let pause = service
            .proof_delay(peer, Some(signer))
            .expect("a login try");
        tokio::time::advance(pause).await;
        let (out, _reply) = Outbox::recorded();
        service.attach(peer, signer, out).unwrap();
        service.disconnect(peer);
        let pause = backoff.next_delay();
        assert!(pause <= wire::PAIR_RETRY);
        assert!(pause + wire::LOGIN <= wire::PAIR_OPEN);
        tokio::time::advance(pause).await;
    }
}
