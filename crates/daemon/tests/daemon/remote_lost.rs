//! Nothing is lost without the user hearing of it, and nothing goes on for ever.

use super::{faults::Relay, *};

struct Setup {
    machine: Machine,
    socket: std::path::PathBuf,
    folder: tempfile::TempDir,
    address: ServerAddress,
    relay: Relay,
    device: Device,
    _server: ServerProcess,
}

/// A daemon behind a relay, and a device. They are not paired yet.
async fn setup() -> Setup {
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let (server, address) = address(folder.path()).await;
    let relay = Relay::new(folder.path(), address.socket().unwrap()).await;
    let mut machine = Machine::with_real_workspaces(false);
    machine.settings["remote_proxy"] = json!(relay.address);
    machine.start();
    machine.add_project();
    Setup {
        socket: machine.folder().join("private/daemon.sock"),
        device: Device::start(&address, folder.path()).await,
        machine,
        folder,
        address,
        relay,
        _server: server,
    }
}

async fn status(socket: &Path) -> Value {
    local(socket, json!("status")).await["status"].take()
}

async fn until(what: &str, mut done: impl AsyncFnMut() -> bool) {
    let all = async {
        while !done().await {
            sleep(Duration::from_millis(20)).await;
        }
    };
    let ended = timeout(Duration::from_secs(20), all).await;
    assert!(ended.is_ok(), "this did not happen: {what}");
}

type Feed = BufReader<UnixStream>;

async fn watch(socket: &Path) -> Feed {
    let mut feed = BufReader::new(UnixStream::connect(socket).await.unwrap());
    feed.get_mut().write_all(b"\"watch\"\n").await.unwrap();
    feed
}

async fn next_news(feed: &mut Feed) -> essorun_core::api::News {
    let mut line = String::new();
    timeout(WAIT, feed.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    let Reply::News(news) = serde_json::from_str(&line).unwrap() else {
        panic!("expected news");
    };
    news
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn watch_reports_server_status_without_an_environment_refresh() {
    use essorun_core::api::News;

    let mut s = setup().await;
    s.device.pair(&s.socket, &s.address).await;
    let mut feed = watch(&s.socket).await;
    let News::Snapshot(initial) = next_news(&mut feed).await else {
        panic!("expected snapshot")
    };
    assert!(initial.server.unwrap().connected);
    s.relay.close_for(Some(Kind::Confirm));
    s.device.change(Edit::Refresh).await;
    loop {
        if let News::Status(status) = next_news(&mut feed).await
            && status.server.is_some_and(|server| !server.connected)
        {
            assert!(status.warnings.iter().any(|text| text.contains("closed")));
            break;
        }
    }
    s.relay.close_for(None);
    loop {
        if let News::Status(status) = next_news(&mut feed).await
            && status.server.is_some_and(|server| server.connected)
        {
            assert!(!status.warnings.iter().any(|text| text.contains("closed")));
            break;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_remote_reviewed_delete_notifies_watch_and_does_not_run_twice() {
    use essorun_core::api::{DeleteReview, News};

    let mut s = setup().await;
    let daemon = s.device.pair(&s.socket, &s.address).await;
    let watch_reply = s.device.order(&daemon, Request::Watch).await;
    assert!(matches!(watch_reply, Reply::Problem(problem)
        if problem.to_string().contains("locked session cop")));
    let mut feed = watch(&s.socket).await;
    while next_news(&mut feed).await != News::SnapshotDone {}

    let id = s.machine.start_session("say ready to delete");
    let info = s.machine.wait_for(&id, SessionState::Ready);
    // Copying progresses while a watcher is connected and not taking its news.
    copied(&mut s, &daemon, &id).await;
    loop {
        if matches!(next_news(&mut feed).await, News::Session(row)
            if row.info.id == id && row.changed_files == Some(0))
        {
            break;
        }
    }
    let place = [daemon.as_str().as_bytes(), id.as_str().as_bytes()].concat();
    let state = frame(&mut s.device.client, Kind::SessionState, place.clone()).await;
    let keys = s.device.session_keys(&daemon, &id, &place).await;
    let state = SealedEntry::from_bytes(&state.body).unwrap();
    let plain = keys.open_info(&state, &mut None).unwrap();
    let copied_state: Value = serde_json::from_slice(&plain).unwrap();
    assert!(copied_state.get("changed_files").is_none());

    let order = s.device.command(
        &daemon,
        Moment::now(),
        Request::DeleteReviewed(DeleteReview {
            session: id.clone(),
            title: info.title,
            state: info.state,
            archived: info.archived,
            unmerged: None,
        }),
    );
    assert!(matches!(
        s.device.send(&order).await,
        Reply::Done | Reply::DeletedExceptAgentCopy
    ));
    while next_news(&mut feed).await != News::SessionDeleted(id.clone()) {}
    assert!(
        matches!(s.device.send(&order).await, Reply::Problem(problem)
        if problem.to_string().contains("already received"))
    );
    let db = rusqlite::Connection::open(s.machine.folder().join("private/daemon.db")).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT unfinished FROM seen_commands WHERE id = ?",
            [order.id.as_str()],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

async fn copied(s: &mut Setup, daemon: &Id, session: &Id) {
    let newest = s.machine.info(session).newest;
    let device = &mut s.device;
    until("the session is on the server", async || {
        let info = device.session_info(daemon, session).await;
        info.is_some_and(|info| info.newest >= newest)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_yes_that_failed_can_be_said_again() {
    let mut s = setup().await;
    let name = "Studio of the violet otter";
    let (new, agree) = s
        .device
        .add_machine(&s.socket, &s.address, Some(name))
        .await;
    assert_eq!(new.name.as_str(), name);
    s.relay.cut_at(Kind::Links);
    let failed = local(&s.socket, agree.clone()).await;
    s.relay.cut_happened().await;
    assert!(failed["problem"].is_object(), "{failed}");
    assert!(status(&s.socket).await["server"].is_null());
    assert_eq!(local(&s.socket, agree.clone()).await, "done");
    online(&s.socket).await;
    s.device.ready(&new.id).await;
    // After it is saved, the code is used up.
    assert!(local(&s.socket, agree).await["problem"].is_object());
    assert!(!s.relay.contains(name) && !s.relay.contains("violet"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_a_chosen_name_shows_its_host_name() {
    let mut s = setup().await;
    let (new, _) = s.device.add_machine(&s.socket, &s.address, None).await;
    let host = nix::unistd::gethostname().unwrap();
    let first = host.to_str().unwrap().split('.').next().unwrap();
    assert_eq!(new.name.as_str(), first);
    let bad = json!({"pair-start": {"server": s.address, "name": "\u{202e}"}});
    assert!(local(&s.socket, bad).await["problem"].is_object());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_that_came_just_before_a_break_is_still_answered() {
    use essorun_core::api::{CommandOutcome, Problem};

    let mut s = setup().await;
    let daemon = s.device.pair(&s.socket, &s.address).await;
    // The daemon has the command, and the connection ends before it looks at it.
    let new = s.machine.new_session(PRIVATE_TEXT);
    let order = s
        .device
        .command(&daemon, Moment::now(), Request::Start(new));
    s.relay.cut_at(Kind::Links);
    let route = s.device.dispatch(&order).await;
    s.relay.cut_happened().await;
    let answer = timeout(WAIT, s.device.answer(&order, &route)).await;
    let Ok(Reply::Session(session)) = answer else {
        panic!("the device never heard of its command: {answer:?}")
    };
    s.machine.wait_for(&session.id, SessionState::Ready);
    assert!(matches!(
        s.device.send(&order).await,
        Reply::Problem(Problem::UncertainOutcome {
            outcome: CommandOutcome::Repeated,
            ..
        })
    ));
    assert_eq!(s.machine.messages(), [PRIVATE_TEXT]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_receipt_is_told_until_somebody_saw_it() {
    let mut s = setup().await;
    let daemon = s.device.pair(&s.socket, &s.address).await;
    assert!(s.machine.stop().0.success());
    s.machine.start_and_die_at("remote/command-saved");
    s.machine.wait_until_answers();
    online(&s.socket).await;
    let order = s.device.command(&daemon, Moment::now(), Request::Projects);
    let _ = s.device.dispatch(&order).await;
    s.machine.wait_until_dead();
    let warns = async |s: &Setup| {
        let warnings = status(&s.socket).await["warnings"].to_string();
        warnings.contains("1 remote command(s) lost their receipt")
    };
    // Nobody looks during this start.
    s.machine.start();
    s.machine.kill();
    s.machine.start();
    assert!(warns(&s).await);
    // Somebody else may look a little later.
    assert!(warns(&s).await);
    s.machine.restart();
    assert!(!warns(&s).await);
    online(&s.socket).await;
    let Reply::Problem(again) = s.device.send(&order).await else {
        panic!("the command ran again")
    };
    assert!(again.to_string().contains("already received"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_delivered_status_spends_the_lost_receipt_warning() {
    use essorun_core::api::News;

    let mut s = setup().await;
    let daemon = s.device.pair(&s.socket, &s.address).await;
    assert!(s.machine.stop().0.success());
    s.machine.start_and_die_at("remote/command-saved");
    s.machine.wait_until_answers();
    online(&s.socket).await;
    let order = s.device.command(&daemon, Moment::now(), Request::Projects);
    let _ = s.device.dispatch(&order).await;
    s.machine.wait_until_dead();
    s.machine.start();

    // Send Status and close both halves before the daemon can write the answer.
    let stream = std::os::unix::net::UnixStream::connect(&s.socket).unwrap();
    std::io::Write::write_all(&mut &stream, b"\"status\"\n").unwrap();
    stream.shutdown(std::net::Shutdown::Both).unwrap();
    drop(stream);
    // Wait across an environment-check interval with nobody watching.
    sleep(Duration::from_secs(61)).await;
    s.machine.restart();
    let mut feed = watch(&s.socket).await;
    let News::Snapshot(snapshot) = next_news(&mut feed).await else {
        panic!("expected snapshot")
    };
    assert!(
        snapshot
            .warnings
            .iter()
            .any(|warning| warning.contains("lost their receipt"))
    );
    while next_news(&mut feed).await != News::SnapshotDone {}
    let file = s.machine.folder().join("private/daemon.db");
    until("the watch acknowledged the warning", async || {
        let db = rusqlite::Connection::open(&file).unwrap();
        db.query_row(
            "SELECT unfinished FROM seen_commands WHERE id = ?",
            [order.id.as_str()],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
            == 0
    })
    .await;
    s.machine.restart();
    assert!(
        !status(&s.socket).await["warnings"]
            .to_string()
            .contains("lost their receipt")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_session_that_cannot_be_copied_stops_no_other() {
    let mut s = setup().await;
    let mut ids = [(); 2].map(|()| s.machine.start_session("say hello"));
    ids.sort_by(|one, other| one.as_str().cmp(other.as_str()));
    for id in &ids {
        s.machine.wait_for(id, SessionState::Ready);
    }
    assert!(s.machine.stop().0.success());
    let [bad, good] = ids;
    let file = s.machine.folder().join("private/daemon.db");
    let db = rusqlite::Connection::open(file).unwrap();
    let broken = "UPDATE entries SET item = 'broken' WHERE number = 1
        AND session = (SELECT key FROM sessions WHERE id = ?)";
    assert_eq!(db.execute(broken, [bad.as_str()]).unwrap(), 1);
    drop(db);
    s.machine.start();
    let daemon = s.device.pair(&s.socket, &s.address).await;
    copied(&mut s, &daemon, &good).await;
    until("the user hears of the other one", async || {
        let warnings = status(&s.socket).await["warnings"].to_string();
        warnings.contains(&format!("The copy of session {bad} is paused"))
    })
    .await;
    assert_eq!(status(&s.socket).await["server"]["connected"], true);
    assert!(s.device.session_info(&daemon, &bad).await.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_list_of_a_newer_version_stops_commands_only_until_the_update() {
    let mut s = setup().await;
    let daemon = s.device.pair(&s.socket, &s.address).await;
    s.relay.show_newer_list(true);
    let order = s.device.command(&daemon, Moment::now(), Request::Projects);
    let _ = s.device.dispatch(&order).await;
    until("the user hears of the newer version", async || {
        let status = status(&s.socket).await;
        assert!(!status["warnings"].to_string().contains("does not follow"));
        status["warnings"].to_string().contains("newer version")
            && status["server"]["connected"] == false
    })
    .await;
    // The updated program understands the same list.
    s.relay.show_newer_list(false);
    s.machine.restart();
    online(&s.socket).await;
    s.device.ready(&daemon).await;
}

fn restore_backup(file: &Path, backup: &[u8]) {
    // The stopped daemon can have left a WAL from after the backup.
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = file.as_os_str().to_os_string();
        sidecar.push(suffix);
        match std::fs::remove_file(sidecar) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("could not clear the test database sidecar: {error}"),
        }
    }
    std::fs::write(file, backup).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_from_an_old_backup_never_mixes_two_histories() {
    let mut s = setup().await;
    let daemon = s.device.pair(&s.socket, &s.address).await;
    let id = s.machine.start_session("say before the backup");
    s.machine.wait_for(&id, SessionState::Ready);
    copied(&mut s, &daemon, &id).await;
    assert!(s.machine.stop().0.success());
    let file = s.machine.folder().join("private/daemon.db");
    let db = rusqlite::Connection::open(&file).unwrap();
    // Otherwise the newest changes are still in the file next to it.
    let whole = "PRAGMA wal_checkpoint(TRUNCATE)";
    let busy: i32 = db.query_row(whole, [], |row| row.get(0)).unwrap();
    assert_eq!(busy, 0);
    drop(db);
    let backup = std::fs::read(&file).unwrap();
    s.machine.start();
    let say = |s: &Setup, text: &str| {
        s.machine.say(&id, &format!("say {text}"));
        s.machine.wait_for_word(&id, text);
        s.machine.wait_for(&id, SessionState::Ready);
    };
    say(&s, "lost with the disk");
    copied(&mut s, &daemon, &id).await;
    let on_server = s.device.entries(&daemon, &id, 0).await;
    assert!(s.machine.stop().0.success());
    restore_backup(&file, &backup);
    s.relay.offline(true);
    s.machine.start();
    // The machine writes more than the server ever had.
    for number in 0..3 {
        say(&s, &format!("after the backup {number}"));
    }
    assert!(s.machine.info(&id).newest > on_server.last().unwrap().number);
    s.relay.offline(false);
    s.machine.restart();
    online(&s.socket).await;
    let told = "The server has more of it than this machine";
    until("the user hears of it", async || {
        let warnings = status(&s.socket).await["warnings"].to_string();
        warnings.contains(told) && warnings.contains(id.as_str())
    })
    .await;
    let other = s.machine.start_session("say another session");
    s.machine.wait_for(&other, SessionState::Ready);
    copied(&mut s, &daemon, &other).await;
    assert_eq!(s.device.entries(&daemon, &id, 0).await, on_server);

    // A new pairing copies all of it.
    let latest = s.device.pair(&s.socket, &s.address).await;
    copied(&mut s, &latest, &id).await;
    let history = s.machine.history(&id);
    assert_eq!(s.device.entries(&latest, &id, 0).await, history);
    assert!(
        !status(&s.socket).await["warnings"]
            .to_string()
            .contains(told)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_copy_acknowledgement_does_not_make_a_split() {
    let mut s = setup().await;
    let daemon = s.device.pair(&s.socket, &s.address).await;
    s.relay.lose_ack_for(Kind::EntryBatch);
    let id = s.machine.start_session("say the copy survived");
    s.machine.wait_for(&id, SessionState::Ready);
    until(
        "the server accepted a batch and its answer was lost",
        async || s.relay.lost_ack(),
    )
    .await;
    s.machine.restart();
    copied(&mut s, &daemon, &id).await;
    assert_eq!(
        s.device.entries(&daemon, &id, 0).await,
        s.machine.history(&id)
    );
    assert!(
        !status(&s.socket).await["warnings"]
            .to_string()
            .contains("recorded sending")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_daemon_backup_with_only_the_state_behind_is_also_detected() {
    let mut s = setup().await;
    let daemon = s.device.pair(&s.socket, &s.address).await;
    let id = s.machine.start_session("say same entries");
    s.machine.wait_for(&id, SessionState::Ready);
    copied(&mut s, &daemon, &id).await;
    assert!(s.machine.stop().0.success());
    let file = s.machine.folder().join("private/daemon.db");
    let db = rusqlite::Connection::open(&file).unwrap();
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    drop(db);
    let backup = std::fs::read(&file).unwrap();

    s.machine.start();
    online(&s.socket).await;
    assert_eq!(
        s.machine.ask(Request::Archive {
            session: id.clone()
        }),
        Reply::Done
    );
    until("the archived state is on the server", async || {
        s.device.session_info(&daemon, &id).await.unwrap().archived
    })
    .await;
    assert!(s.machine.stop().0.success());
    restore_backup(&file, &backup);
    s.relay.offline(true);
    s.machine.start();
    assert!(!s.machine.info(&id).archived);
    let newest = s.machine.info(&id).newest;
    assert_eq!(
        s.machine.ask(Request::Archive {
            session: id.clone()
        }),
        Reply::Done
    );
    assert_eq!(
        s.machine.ask(Request::Unarchive {
            session: id.clone()
        }),
        Reply::Done
    );
    assert_eq!(s.machine.info(&id).newest, newest);
    assert!(s.machine.stop().0.success());
    s.relay.offline(false);
    s.machine.start();
    until("the user hears of the split", async || {
        status(&s.socket).await["warnings"]
            .to_string()
            .contains("recorded sending")
    })
    .await;
    assert!(s.device.session_info(&daemon, &id).await.unwrap().archived);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_membership_and_inventory_end_the_connection() {
    for (kind, message) in [
        (Kind::Links, "The server sent too much membership history"),
        (Kind::Inventory, "The server sent too many sessions"),
    ] {
        let mut s = setup().await;
        s.device.pair(&s.socket, &s.address).await;
        s.relay.oversized(kind);
        s.machine.restart();
        until(message, async || {
            let status = status(&s.socket).await;
            status["server"]["connected"] == false
                && status["warnings"].to_string().contains(message)
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_inventory_followed_by_failure_does_not_reset_the_retry_delay() {
    let mut s = setup().await;
    s.device.pair(&s.socket, &s.address).await;
    assert!(s.machine.stop().0.success());
    s.relay.offline(true);
    s.machine.start();
    let id = s.machine.start_session("say never copied while closed");
    s.machine.wait_for(&id, SessionState::Ready);
    assert!(s.machine.stop().0.success());
    s.relay.close_for(Some(Kind::Envelope));
    let before = s.relay.count(Kind::Inventory);
    s.relay.offline(false);
    s.machine.start();
    until("the first refused envelope", async || {
        s.relay.count(Kind::Envelope) >= 1
    })
    .await;
    until("the first retry", async || {
        s.relay.count(Kind::Inventory) >= before + 2
    })
    .await;
    let ended = timeout(Duration::from_millis(1700), async {
        while s.relay.count(Kind::Inventory) < before + 3 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(ended.is_err(), "the daemon reset its retry delay");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_healthy_idle_copy_check_resets_the_retry_delay() {
    let mut s = setup().await;
    s.device.pair(&s.socket, &s.address).await;
    s.relay.close_for(Some(Kind::Confirm));
    let confirms = s.relay.count(Kind::Confirm);
    s.device.change(Edit::Refresh).await;
    until(
        "three failures have increased the retry delay",
        async || s.relay.count(Kind::Confirm) >= confirms + 3,
    )
    .await;
    s.relay.quiet_members(true);
    s.relay.close_for(None);
    online(&s.socket).await;

    s.relay.quiet_members(false);
    s.relay.cut_at(Kind::Links);
    s.device.change(Edit::Refresh).await;
    s.relay.cut_happened().await;
    let inventories = s.relay.count(Kind::Inventory);
    timeout(Duration::from_millis(2500), async {
        while s.relay.count(Kind::Inventory) <= inventories {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a good idle check should restore the short wait");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_disconnected_pairing_wait_stops_until_reopened() {
    let mut s = setup().await;
    let started = local(&s.socket, json!({"pair-start": {"server": s.address}})).await;
    let offer = &started["pair-offer"];
    let ticket = &offer["ticket"];
    let wait = json!({"pair-wait": {"ticket": ticket}});
    let mut cli = UnixStream::connect(&s.socket).await.unwrap();
    cli.write_all(format!("{wait}\n").as_bytes()).await.unwrap();
    until("the slot wait", async || s.relay.count(Kind::PairWait) > 0).await;
    drop(cli);
    sleep(Duration::from_millis(150)).await;
    let polled = s.relay.count(Kind::PairWait);
    sleep(Duration::from_millis(700)).await;
    assert_eq!(s.relay.count(Kind::PairWait), polled);
    assert_eq!(s.relay.count(Kind::Offer), 0);

    let code = PairingCode::from_text(offer["code"].as_str().unwrap()).unwrap();
    let slot = code.slot().as_str().as_bytes().to_vec();
    let nobody = s
        .device
        .client
        .ask(Frame::new(Kind::TakeOffer, slot.clone()));
    let nobody = timeout(essorun_connection::limits::PAIR_OPEN + WAIT, nobody).await;
    assert_eq!(nobody.unwrap().unwrap(), Frame::problem(Problem::Missing));
    let socket = s.socket.clone();
    let checked = tokio::spawn(async move { local(&socket, wait).await });
    let reply = frame(&mut s.device.client, Kind::TakeOffer, slot.clone()).await;
    let new = UnconfirmedOffer::open(&code, MemberKind::Machine, &reply.body)
        .unwrap()
        .user_agreed();
    s.device.change(Edit::Add(&new)).await;
    let welcome = Welcome::lock(&s.device.list, &code, &new).unwrap();
    let words = Welcome::words(&new, &welcome);
    ok(
        &mut s.device.client,
        Kind::PairWelcome,
        [slot, welcome].concat(),
    )
    .await;
    assert_eq!(checked.await.unwrap()["pair-words"]["words"], words);
    assert_eq!(
        local(&s.socket, json!({"pair-agree": {"ticket": ticket}})).await,
        "done"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deletion_stays_noted_until_the_server_did_it() {
    let mut s = setup().await;
    let daemon = s.device.pair(&s.socket, &s.address).await;
    let id = s.machine.start_session("say hello");
    s.machine.wait_for(&id, SessionState::Ready);
    copied(&mut s, &daemon, &id).await;
    s.relay.full_for(Some(Kind::Delete));
    let session = id.clone();
    let anyway = true;
    let deleted = s.machine.ask(Request::Delete { session, anyway });
    assert!(matches!(
        deleted,
        Reply::Done | Reply::DeletedExceptAgentCopy
    ));
    let waits = async || {
        let status = status(&s.socket).await;
        status["server"]["pending"] == 1
            && status["warnings"]
                .to_string()
                .contains("disk is almost full")
    };
    until("the deletion waits", waits).await;
    s.machine.kill();
    s.machine.start();
    until("the deletion still waits", waits).await;
    assert!(s.device.session_info(&daemon, &id).await.is_some());
    s.relay.full_for(None);
    let place = [daemon.as_str().as_bytes(), id.as_str().as_bytes()].concat();
    // Deletion can land between reading the state and reading its envelope.
    until("the copy is deleted", async || {
        frame(&mut s.device.client, Kind::SessionState, place.clone()).await
            == Frame::problem(Problem::Deleted)
    })
    .await;
    until("nothing is left to do or to tell", async || {
        let status = status(&s.socket).await;
        status["server"]["pending"] == 0 && !status["warnings"].to_string().contains("disk")
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_busy_deletion_leaves_other_copies_and_deletions_running() {
    let mut s = setup().await;
    let machine = s.device.pair(&s.socket, &s.address).await;
    let a = s.machine.start_session("First saved copy");
    let b = s.machine.start_session("Second saved copy");
    for id in [&a, &b] {
        s.machine.wait_for(id, SessionState::Ready);
        copied(&mut s, &machine, id).await;
    }
    let [blocked, other] = if a < b { [a, b] } else { [b, a] };
    let id = blocked.as_str().as_bytes();
    s.relay.busy_for(Some((Kind::Delete, id)));
    let logins = s.relay.count(Kind::Proof);
    for session in [blocked.clone(), other.clone()] {
        let reply = s.machine.ask(Request::Delete {
            session,
            anyway: true,
        });
        assert!(matches!(reply, Reply::Done | Reply::DeletedExceptAgentCopy));
    }
    let fresh = s.machine.start_session("Copy while one deletion waits");
    s.machine.wait_for(&fresh, SessionState::Ready);
    copied(&mut s, &machine, &fresh).await;
    let place = [machine.as_str().as_bytes(), other.as_str().as_bytes()].concat();
    until("the other copy is deleted", async || {
        frame(&mut s.device.client, Kind::SessionState, place.clone()).await
            == Frame::problem(Problem::Deleted)
    })
    .await;
    until("the busy deletion is retried", async || {
        s.relay.busy_times().len() >= 3
    })
    .await;
    let tries = s.relay.busy_times();
    assert!(tries[1].duration_since(tries[0]) >= Duration::from_secs(5));
    assert!(tries[2].duration_since(tries[1]) >= Duration::from_secs(10));
    assert_eq!(s.relay.count(Kind::Proof), logins);
    let status = status(&s.socket).await;
    assert_eq!(status["server"]["connected"], true);
    assert_eq!(status["server"]["pending"], 1);
    assert!(status["warnings"].to_string().contains("server is busy"));
    assert!(s.device.session_info(&machine, &blocked).await.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_busy_answer_waits_and_holds_nothing_back() {
    use essorun_core::api::{CommandOutcome, Problem};

    let mut s = setup().await;
    let machine = s.device.pair(&s.socket, &s.address).await;
    s.device.ready(&machine).await;
    let logins = s.relay.count(Kind::Proof);
    s.relay.busy_for(Some((Kind::Answer, &[])));
    let new = s.machine.new_session(PRIVATE_TEXT);
    let order = s
        .device
        .command(&machine, Moment::now(), Request::Start(new));
    let route = s.device.dispatch(&order).await;
    until("the server has no room for the answer", async || {
        !s.relay.busy_times().is_empty()
    })
    .await;
    // From now on only for this answer. All others go past it.
    s.relay.busy_for(Some((Kind::Answer, &route)));
    for _ in 0..3 {
        s.device.ready(&machine).await;
    }
    let other = s.machine.start_session("say a copy");
    s.machine.wait_for(&other, SessionState::Ready);
    copied(&mut s, &machine, &other).await;
    until("the answer is tried again", async || {
        s.relay.busy_times().len() >= 4
    })
    .await;
    let tries = s.relay.busy_times();
    let waits = tries.windows(2).map(|two| two[1] - two[0]);
    let waits = waits.collect::<Vec<_>>();
    assert!(waits[0] >= Duration::from_millis(900), "{waits:?}");
    assert!(waits[2] >= Duration::from_millis(3500), "{waits:?}");
    assert_eq!(s.relay.count(Kind::Proof), logins);
    assert_eq!(status(&s.socket).await["server"]["connected"], true);

    s.relay.busy_for(None);
    let answer = timeout(Duration::from_secs(40), s.device.answer(&order, &route)).await;
    assert!(matches!(answer, Ok(Reply::Session(_))), "{answer:?}");
    assert!(matches!(
        s.device.send(&order).await,
        Reply::Problem(Problem::UncertainOutcome {
            outcome: CommandOutcome::Repeated,
            ..
        })
    ));
    let messages = s.machine.messages();
    let ran = messages.iter().filter(|text| *text == PRIVATE_TEXT);
    assert_eq!(ran.count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_that_waited_longer_than_its_life_is_not_run_and_the_sender_hears_it() {
    use essorun_core::api::Problem;

    let mut s = setup().await;
    let machine = s.device.pair(&s.socket, &s.address).await;
    s.device.ready(&machine).await;
    // As behind a large transfer on a slow line.
    s.relay.slow_commands(Duration::from_secs(3));
    let new = s.machine.new_session(PRIVATE_TEXT);
    let mut order = s
        .device
        .command(&machine, Moment::now(), Request::Start(new));
    order.lifetime_seconds = 1;
    let Reply::Problem(Problem::NotApplied { text }) = s.device.send(&order).await else {
        panic!("the sender should hear that it did not run")
    };
    println!("the sender hears: {text}");
    assert!(s.machine.messages().is_empty());
    assert_eq!(status(&s.socket).await["server"]["connected"], true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_daemon_looks_at_all_sessions_only_once() {
    let mut s = setup().await;
    let daemon = s.device.pair(&s.socket, &s.address).await;
    assert!(s.machine.stop().0.success());
    s.machine.start_and_die_at("remote/full-look:2");
    s.machine.wait_until_answers();
    online(&s.socket).await;
    let id = s.machine.start_session("say hello");
    s.machine.wait_for(&id, SessionState::Ready);
    copied(&mut s, &daemon, &id).await;
    sleep(Duration::from_secs(1)).await;
    assert_eq!(status(&s.socket).await["server"]["pending"], 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_of_a_finished_command_stays_on_the_machine() {
    let mut s = setup().await;
    let daemon = s.device.pair(&s.socket, &s.address).await;
    let mut unknown = s.machine.new_session(PRIVATE_TEXT);
    unknown.project = "unknown-violet-project".into();
    let say = Request::Say {
        queue: false,
        id: Id::random(),
        session: Id::random(),
        text: PRIVATE_TEXT.into(),
        files: Vec::new(),
    };
    for request in [Request::Start(unknown), say] {
        let reply = s.device.order(&daemon, request).await;
        assert!(matches!(reply, Reply::Problem(_)), "{reply:?}");
    }
    let good = s.machine.new_session(PRIVATE_TEXT);
    let session = good.id.clone();
    let started = s.device.order(&daemon, Request::Start(good)).await;
    assert!(matches!(started, Reply::Session(_)));
    s.machine.wait_for(&session, SessionState::Ready);
    let delete = Request::Delete {
        session,
        anyway: true,
    };
    let deleted = s.device.order(&daemon, delete).await;
    assert!(matches!(
        deleted,
        Reply::Done | Reply::DeletedExceptAgentCopy
    ));
    let warnings = status(&s.socket).await["warnings"].to_string();
    let log = s.machine.log();
    for word in ["violet", PRIVATE_TEXT] {
        assert!(!warnings.contains(word) && !log.contains(word));
        for folder in [s.machine.folder(), s.folder.path().into()] {
            assert_eq!(files_with(&folder, word), Vec::<String>::new());
        }
    }
}

fn files_with(folder: &Path, word: &str) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap().flatten() {
        let (path, kind) = (entry.path(), entry.file_type().unwrap());
        if kind.is_dir() {
            found.extend(files_with(&path, word));
        } else if kind.is_file()
            && let Ok(bytes) = std::fs::read(&path)
            && bytes
                .windows(word.len())
                .any(|part| part == word.as_bytes())
        {
            found.push(path.display().to_string());
        }
    }
    found
}
