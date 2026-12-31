use super::*;
use essorun_connection::{Reader, State, put_part};

#[tokio::test]
async fn routes_survive_reconnect_and_end_when_the_machine_is_removed() {
    let dir = private_folder();
    let running = Running::start(dir.path()).await;
    let mut members = Members::start(dir.path(), &running).await;
    let mut owner = members.owner.connect(&running.address).await;
    let machine = Person::new(MemberKind::Machine);
    members.add(&mut owner, &machine).await;
    let mut writer = members.ready(&machine, &running.address).await;
    let request = Id::random();
    let command = Command {
        id: request.clone(),
        from: members.owner.keys.id().signer,
        to: machine.known.id.clone(),
        sent: Moment::now(),
        lifetime_seconds: 600,
        request: Request::Status,
    }
    .lock(&members.owner.keys.signing, &members.list)
    .unwrap()
    .to_bytes();
    let route = ok(&mut owner, Kind::Command, command.clone()).await;
    news(&mut writer, Kind::ForwardCommand).await;
    drop(writer);
    let mut again = members.ready(&machine, &running.address).await;
    let answer = Answer {
        command: request,
        reply: Reply::Done,
    };
    let sealed = answer
        .lock(
            &machine.keys.signing,
            &members.list,
            members.owner.keys.id().signer,
        )
        .unwrap()
        .to_bytes();
    let returned = [&route, &sealed[..]].concat();
    ok(&mut again, Kind::Answer, returned.clone()).await;
    assert_eq!(news(&mut owner, Kind::ForwardAnswer).await.body, returned);

    let route = ok(&mut owner, Kind::Command, command).await;
    news(&mut again, Kind::ForwardCommand).await;
    drop(again);
    let removal = members
        .list
        .change(
            &members.owner.keys.signing,
            Edit::Remove {
                signers: &[machine.keys.id().signer],
                words: None,
            },
        )
        .unwrap();
    members.change(&mut owner, &removal).await;
    assert_eq!(news(&mut owner, Kind::ForwardAnswer).await.body, route);
}

#[tokio::test]
async fn replacing_the_list_closes_the_old_device_without_a_last_route_notice() {
    let dir = private_folder();
    let running = Running::start(dir.path()).await;
    let mut members = Members::start(dir.path(), &running).await;
    let mut owner = members.owner.connect(&running.address).await;
    let machine = Person::new(MemberKind::Machine);
    members.add(&mut owner, &machine).await;
    let mut writer = members.ready(&machine, &running.address).await;
    let command = Command {
        id: Id::random(),
        from: members.owner.keys.id().signer,
        to: machine.known.id.clone(),
        sent: Moment::now(),
        lifetime_seconds: 600,
        request: Request::Status,
    }
    .lock(&members.owner.keys.signing, &members.list)
    .unwrap()
    .to_bytes();
    assert_eq!(ok(&mut owner, Kind::Command, command).await.len(), 16);
    news(&mut writer, Kind::ForwardCommand).await;

    let mut local = admin(dir.path(), "new-start").await;
    assert!(line(&mut local).await.contains("Waiting"));
    let applicant = Person::new(MemberKind::Computer);
    let proposal = DeviceList::start(
        &applicant.known,
        &applicant.keys.signing,
        &RecoveryKey::random(),
    )
    .unwrap();
    let mut peer = applicant.connect(&running.address).await;
    ok(&mut peer, Kind::Begin, []).await;
    let asked =
        tokio::spawn(async move { peer.ask(Frame::new(Kind::Start, proposal.to_bytes())).await });
    assert!(line(&mut local).await.contains("Compare"));
    assert!(line(&mut local).await.starts_with("Type "));
    local.get_mut().write_all(b"yes\n").await.unwrap();
    assert!(line(&mut local).await.contains("Saved"));
    assert!(asked.await.unwrap().is_err());
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Ok(frame) = owner.receive().await {
            assert_ne!(frame.kind, Kind::ForwardAnswer);
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_displayed_applicant_survives_other_tentative_connections() {
    let dir = private_folder();
    let running = Running::start(dir.path()).await;
    let members = Members::start(dir.path(), &running).await;
    let mut local = admin(dir.path(), "new-start").await;
    assert!(line(&mut local).await.contains("Waiting"));
    let applicant = Person::new(MemberKind::Computer);
    let words = RecoveryKey::random();
    let proposal = DeviceList::start(&applicant.known, &applicant.keys.signing, &words).unwrap();
    let mut peer = applicant.connect(&running.address).await;
    ok(&mut peer, Kind::Begin, []).await;
    let asked =
        tokio::spawn(async move { peer.ask(Frame::new(Kind::Start, proposal.to_bytes())).await });
    assert!(line(&mut local).await.contains("Compare"));
    assert!(line(&mut local).await.starts_with("Type "));
    let mut held = Vec::new();
    for _ in 1..crate::limits::UNKNOWN_PER_ADDRESS {
        let stream = super::repairs::lock(&running.address).await.unwrap();
        let mut reader = Reader::new(stream);
        assert_eq!(
            reader.read(State::Small).await.unwrap().kind,
            Kind::Challenge
        );
        held.push(reader);
    }
    if let Ok(stream) = super::repairs::lock(&running.address).await {
        assert!(Reader::new(stream).read(State::Small).await.is_err());
    }
    assert!(!asked.is_finished());
    local.get_mut().write_all(b"yes\n").await.unwrap();
    assert!(line(&mut local).await.contains("Saved"));
    assert!(asked.await.unwrap().is_err());
    drop(members);
}

#[tokio::test]
async fn a_computer_displaces_a_noncomputer_stage_and_a_signer_has_one_stage() {
    let dir = private_folder();
    let running = Running::start(dir.path()).await;
    let mut members = Members::start(dir.path(), &running).await;
    let mut owner = members.owner.connect(&running.address).await;
    let phone = Person::new(MemberKind::Phone);
    members.add(&mut owner, &phone).await;
    let saved = private_folder();
    snapshot(dir.path(), saved.path());
    let removal = members
        .list
        .change(
            &members.owner.keys.signing,
            Edit::Remove {
                signers: &[phone.keys.id().signer],
                words: None,
            },
        )
        .unwrap();
    let mut newest = Vec::new();
    put_part(&mut newest, removal.link().to_bytes());
    let server = Server::bind(Config::for_tests(saved.path()).restoring())
        .await
        .unwrap();
    let address = server.address().unwrap();
    let backup = tokio::spawn(server.run());
    let mut local = admin(saved.path(), "restore").await;
    assert!(line(&mut local).await.contains("Waiting"));

    let code = PairingCode::random();
    let welcome = essorun_core::pairing::Welcome::lock(&members.list, &code, &phone.known).unwrap();
    let phone_list = essorun_core::pairing::Welcome::open(&code, &phone.known, &welcome)
        .unwrap()
        .user_agreed()
        .join(
            &phone.keys,
            &members.saved.view(phone.keys.id().signer, 0),
            None,
        )
        .unwrap()
        .list;
    let refresh = phone_list
        .change(&phone.keys.signing, Edit::Refresh)
        .unwrap();
    let mut staged = Vec::new();
    put_part(&mut staged, refresh.link().to_bytes());
    let mut phone_peer = phone.connect(&address).await;
    ok(&mut phone_peer, Kind::Begin, []).await;
    ok(&mut phone_peer, Kind::CatchUp, staged.clone()).await;
    let mut duplicate = phone.connect(&address).await;
    ok(&mut duplicate, Kind::Begin, []).await;
    problem(&mut duplicate, Kind::CatchUp, staged.clone(), Problem::Busy).await;
    assert!(line(&mut local).await.contains("turned away"));
    drop(duplicate);
    let mut held = Vec::new();
    for _ in 1..crate::limits::RESTORE_STAGES {
        let stranger = Person::new(MemberKind::Computer);
        let mut peer = stranger.connect(&address).await;
        ok(&mut peer, Kind::Begin, []).await;
        ok(&mut peer, Kind::CatchUp, staged.clone()).await;
        held.push(peer);
    }
    let mut owner = members.owner.connect(&address).await;
    ok(&mut owner, Kind::Begin, []).await;
    ok(&mut owner, Kind::CatchUp, newest).await;
    assert!(line(&mut local).await.contains("turned away"));
    members.follow(&removal);
    let refresh = members
        .list
        .change(&members.owner.keys.signing, Edit::Refresh)
        .unwrap();
    let asked = tokio::spawn(async move {
        owner
            .ask(Frame::new(Kind::RestoreChange, refresh.to_bytes()))
            .await
    });
    assert!(line(&mut local).await.contains("Computer"));
    while !line(&mut local).await.starts_with("Type ") {}
    local.get_mut().write_all(b"yes\n").await.unwrap();
    assert!(line(&mut local).await.contains("Saved"));
    assert!(asked.await.unwrap().is_err());
    assert_eq!(
        phone.connect(&address).await.role(),
        essorun_connection::Role::Removed
    );
    backup.abort();
    let _ = backup.await;
}

#[test]
#[cfg(target_os = "linux")]
fn a_large_deletion_resumes_on_a_small_disk() {
    in_small_disk("180000000", "tests::second_review::deletion_fixture");
}

#[test]
#[cfg(target_os = "linux")]
fn a_pinned_wal_leaves_room_to_remove_a_phone() {
    in_small_disk("100000000", "tests::second_review::checkpoint_fixture");
}

#[cfg(target_os = "linux")]
pub(super) fn in_small_disk(bytes: &str, name: &str) {
    let output = Process::new("bwrap")
        .env("ESSORUN_FULL_DISK_FIXTURE", "1")
        .args(["--dev-bind", "/", "/", "--size", bytes, "--tmpfs", "/tmp"])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", name, "--ignored", "--nocapture"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(target_os = "linux")]
pub(super) fn check_disk(bytes: u64) {
    assert_eq!(
        std::env::var("ESSORUN_FULL_DISK_FIXTURE").as_deref(),
        Ok("1")
    );
    let stat = nix::sys::statvfs::statvfs("/tmp").unwrap();
    assert_eq!(stat.blocks(), bytes.div_ceil(stat.fragment_size()));
}

#[tokio::test]
#[cfg(target_os = "linux")]
#[ignore = "runs on a private tmpfs"]
async fn deletion_fixture() {
    check_disk(180_000_000);
    a_durable_delete_hides_the_copy_before_batches_and_resumes_after_restart().await;
}

#[tokio::test]
#[cfg(target_os = "linux")]
#[ignore = "runs on a private tmpfs"]
async fn checkpoint_fixture() {
    check_disk(100_000_000);
    a_pinned_reader_cannot_spend_the_membership_reserve().await;
}

#[cfg(target_os = "linux")]
fn nearly_fill(path: &Path) {
    let mut file = fs::File::create(path.join("fill")).unwrap();
    let stat = nix::sys::statvfs::statvfs(path).unwrap();
    let mut bytes = stat.blocks_available() * stat.fragment_size() - 1024 * 1024;
    let block = [1; 64 * 1024];
    while bytes > 0 {
        let amount = bytes.min(block.len() as u64) as usize;
        file.write_all(&block[..amount]).unwrap();
        bytes -= amount as u64;
    }
}

#[cfg(target_os = "linux")]
async fn a_pinned_reader_cannot_spend_the_membership_reserve() {
    let dir = private_folder();
    let running = Running::start(dir.path()).await;
    let mut members = Members::start(dir.path(), &running).await;
    let mut owner = members.owner.connect(&running.address).await;
    let phone = Person::new(MemberKind::Phone);
    let machine = Person::new(MemberKind::Machine);
    members.add(&mut owner, &phone).await;
    members.add(&mut owner, &machine).await;
    let mut writer = members.ready(&machine, &running.address).await;
    let session = Id::random();
    let key = SessionKey::new(&members.list, &session, &machine.keys.signing).unwrap();
    ok(&mut writer, Kind::Envelope, key.envelope().to_bytes()).await;
    let mut lost_phone = phone.connect(&running.address).await;
    let reader = rusqlite::Connection::open(dir.path().join("server.db")).unwrap();
    reader
        .execute_batch("BEGIN; SELECT count(*) FROM entries;")
        .unwrap();
    let text = vec![7; 1024 * 1024];
    let seal = |number| {
        SealedEntry::lock(
            &key,
            EntryKind::Entry,
            number,
            &text,
            &members.list,
            &machine.keys.signing,
        )
        .unwrap()
        .to_bytes()
    };
    let first = seal(1);
    ok(&mut writer, Kind::Entry, first.clone()).await;
    // Seed the intervening pages without locking and checking the same size
    // of entry fourteen times. The reader keeps those writes in the WAL.
    crate::Db::connect(dir.path())
        .unwrap()
        .page_fixture(
            &machine.known.id,
            &session,
            key.envelope().key,
            2..=15,
            |_| first.clone(),
        )
        .unwrap();
    problem(&mut writer, Kind::Entry, seal(16), Problem::DiskFull).await;
    assert_eq!(
        fs::metadata(dir.path().join("reserve")).unwrap().len(),
        crate::limits::DISK_RESERVE
    );
    let removal = members
        .list
        .change(
            &members.owner.keys.signing,
            Edit::Remove {
                signers: &[phone.keys.id().signer],
                words: None,
            },
        )
        .unwrap();
    members.change(&mut owner, &removal).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while lost_phone.receive().await.is_ok() {}
    })
    .await
    .unwrap();
    ok(&mut writer, Kind::Delete, session.as_str().as_bytes()).await;
    drop(reader);
    for _ in 0..3 {
        let refresh = members
            .list
            .change(&members.owner.keys.signing, Edit::Refresh)
            .unwrap();
        members.change(&mut owner, &refresh).await;
    }
    assert_eq!(
        phone.connect(&running.address).await.role(),
        essorun_connection::Role::Removed
    );
    assert_eq!(
        fs::metadata(dir.path().join("reserve")).unwrap().len(),
        crate::limits::DISK_RESERVE
    );
}

#[cfg(target_os = "linux")]
async fn a_durable_delete_hides_the_copy_before_batches_and_resumes_after_restart() {
    let dir = private_folder();
    let mut running = Running::start(dir.path()).await;
    let mut members = Members::start(dir.path(), &running).await;
    let mut owner = members.owner.connect(&running.address).await;
    let machine = Person::new(MemberKind::Machine);
    members.add(&mut owner, &machine).await;
    let mut writer = members.ready(&machine, &running.address).await;
    let session = Id::random();
    let key = SessionKey::new(&members.list, &session, &machine.keys.signing).unwrap();
    ok(&mut writer, Kind::Envelope, key.envelope().to_bytes()).await;
    running.task.abort();
    let _ = (&mut running.task).await;
    drop((owner, writer));
    {
        let mut db = crate::Db::open(dir.path()).unwrap();
        let bytes = SealedEntry::lock(
            &key,
            EntryKind::Entry,
            1,
            &[7],
            &members.list,
            &machine.keys.signing,
        )
        .unwrap()
        .to_bytes();
        db.page_fixture(
            &machine.known.id,
            &session,
            key.envelope().key,
            1..=100_000,
            |_| bytes.clone(),
        )
        .unwrap();
        nearly_fill(dir.path());
        assert!(db.delete(&machine.known.id, &session).unwrap());
        assert_eq!(db.entries(&machine.known.id, &session, 0).unwrap(), [0]);
        let raw = rusqlite::Connection::open(dir.path().join("server.db")).unwrap();
        let count = || {
            raw.query_row("SELECT count(*) FROM entries", [], |row| {
                row.get::<_, i64>(0)
            })
        };
        assert_eq!(count().unwrap(), 100_000);
        assert!(db.clean_up().unwrap());
        assert_eq!(
            count().unwrap(),
            100_000 - crate::limits::DELETE_BATCH as i64
        );
    }
    let _running = Running::start(dir.path()).await;
    let raw = rusqlite::Connection::open(dir.path().join("server.db")).unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while raw
            .query_row("SELECT count(*) FROM sessions", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
            != 0
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the server must finish cleaning up the deleted session after restart");
}
