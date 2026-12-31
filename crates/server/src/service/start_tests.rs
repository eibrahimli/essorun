use super::*;
use essorun_core::{
    devices::{DeviceList, Known},
    keys::DeviceKeys,
    name::Name,
    pairing::{PairingCode, StartCode},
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
    let state = ServerState::start(&first.to_bytes()).unwrap();
    (folder, service, keys, words, state)
}

fn attach(
    service: &mut Service,
    signer: Signer,
) -> (u64, Access, impl FnMut() -> Option<Frame> + use<>) {
    let (peer, _) = service.accept([127, 0, 0, 1].into()).unwrap();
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
        "127.0.0.1:7443".parse().unwrap(),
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
