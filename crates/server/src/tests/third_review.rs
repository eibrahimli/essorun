use essorun_connection::put_part;

#[cfg(target_os = "linux")]
use super::second_review::{check_disk, in_small_disk};
use super::{
    repairs::{say, sealed, setup, with_machine},
    *,
};

#[test]
fn a_reader_process_leaves_the_restarted_servers_wal_in_place() {
    let folder = private_folder();
    drop(crate::Db::open(folder.path()).unwrap());
    let mut db = crate::Db::open(folder.path()).unwrap();

    let wal = folder.path().join("server.db-wal");
    assert!(wal.exists());
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::third_review::read_server_database",
            "--ignored",
        ])
        .env("ESSORUN_TEST_SERVER_DB", folder.path().join("server.db"))
        .output()
        .unwrap();
    let wal_kept = wal.exists();

    db.close_for_restore().unwrap();
    drop(db);
    let db = crate::Db::open(folder.path()).unwrap();
    let restoring = db.load().unwrap().1;
    assert!(
        wal_kept && restoring,
        "WAL kept: {wal_kept}, change saved: {restoring}"
    );
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "runs in a second process"]
fn read_server_database() {
    use nix::{
        fcntl::{FcntlArg, fcntl},
        libc,
    };

    let path = std::env::var_os("ESSORUN_TEST_SERVER_DB").unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    let restoring: bool = db
        .query_row("SELECT restoring FROM settings", [], |row| row.get(0))
        .unwrap();
    assert!(!restoring);
    drop(db);

    // Newer SQLite also checks locks on the SHM file before removing the WAL.
    // Check that the server still holds its lock on the database itself.
    let file = fs::File::open(path).unwrap();
    let mut lock = libc::flock {
        l_type: libc::F_WRLCK as _,
        l_whence: libc::SEEK_SET as _,
        l_start: 0,
        l_len: 0,
        l_pid: 0,
    };
    fcntl(&file, FcntlArg::F_GETLK(&mut lock)).unwrap();
    assert_eq!(
        i64::from(lock.l_type),
        i64::from(libc::F_RDLCK),
        "server lost its SQLite lock"
    );
}

#[test]
#[cfg(target_os = "linux")]
fn a_full_disk_still_takes_several_changes_of_the_list() {
    in_small_disk("100000000", "tests::third_review::members_fixture");
}

#[tokio::test]
#[cfg(target_os = "linux")]
#[ignore = "runs on a private tmpfs"]
async fn members_fixture() {
    check_disk(100_000_000);
    let mut s = setup().await;
    let (machine, mut writer, _, key) = with_machine(&mut s).await;
    let reserve = s.folder.path().join("reserve");
    let left = || fs::metadata(&reserve).unwrap().len();
    let fill = s.folder.path().join("fill");
    let mut other = fs::File::create(&fill).unwrap();
    // Another program writes until nothing is left, again and again.
    let mut full = || {
        for size in [1024 * 1024, 64 * 1024, 4096, 512, 1] {
            let data = vec![1; size];
            while other.write_all(&data).is_ok() {}
        }
    };
    for _ in 0..4 {
        full();
        let change = s
            .members
            .list
            .change(&s.members.owner.keys.signing, Edit::Refresh)
            .unwrap();
        s.members.change(&mut s.owner, &change).await;
        assert!(left() > 0, "one change took the whole reserve");
        // Without this, the machine would take no command until there is space.
        full();
        let confirmed = s
            .members
            .list
            .confirm(&machine.known.id, &machine.keys.signing);
        ok(&mut writer, Kind::Confirm, confirmed.clone()).await;
        // A machine says it again after each connect, and that costs nothing.
        full();
        let before = left();
        ok(&mut writer, Kind::Confirm, confirmed).await;
        assert_eq!(left(), before);
    }
    assert!(left() < crate::limits::DISK_RESERVE);
    // With room again, the next copy also fills the reserve again.
    drop(other);
    fs::remove_file(fill).unwrap();
    let entry = sealed(&s.members, &machine, &key, 1, b"x");
    ok(&mut writer, Kind::Entry, entry).await;
    assert_eq!(left(), crate::limits::DISK_RESERVE);
}

#[test]
#[cfg(target_os = "linux")]
fn a_disk_without_much_space_still_gets_the_reserve() {
    in_small_disk("200000000", "tests::third_review::reserve_fixture");
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "runs on a private tmpfs"]
fn reserve_fixture() {
    const LEFT: u64 = 18_000_000;
    check_disk(200_000_000);
    // Less than the floor for copies and the reserve together.
    assert!(LEFT < crate::limits::disk_floor(200_000_000) + crate::limits::DISK_RESERVE);
    let mut other = fs::File::create("/tmp/fill").unwrap();
    let data = vec![1; 64 * 1024];
    while nix::sys::statvfs::statvfs("/tmp")
        .unwrap()
        .blocks_available()
        * 4096
        > LEFT
    {
        other.write_all(&data).unwrap();
    }
    let folder = private_folder();
    drop(crate::Db::open(folder.path()).unwrap());
    let reserve = fs::metadata(folder.path().join("reserve")).unwrap();
    assert_eq!(reserve.len(), crate::limits::DISK_RESERVE);
    // Now there is not enough for a second one.
    let folder = private_folder();
    drop(crate::Db::open(folder.path()).unwrap());
    assert!(!folder.path().join("reserve").exists());
}

#[tokio::test]
async fn a_machine_that_is_off_blocks_no_commands_to_the_others() {
    let mut s = setup().await;
    let (off, mut writer, _, _) = with_machine(&mut s).await;
    let on = Person::new(MemberKind::Machine);
    s.members.add(&mut s.owner, &on).await;
    let confirmed = s.members.list.confirm(&off.known.id, &off.keys.signing);
    ok(&mut writer, Kind::Confirm, confirmed).await;
    let mut other = s.members.ready(&on, &s.running.address).await;
    for _ in 0..crate::limits::COMMANDS_PER_DEVICE {
        let command = say(&s.members, &off, "x".into());
        ok(&mut s.owner, Kind::Command, command).await;
    }
    let command = say(&s.members, &off, "x".into());
    problem(&mut s.owner, Kind::Command, command, Problem::Busy).await;
    drop(writer);
    let command = say(&s.members, &on, "x".into());
    let route = ok(&mut s.owner, Kind::Command, command).await;
    let forwarded = news(&mut other, Kind::ForwardCommand).await;
    assert_eq!(forwarded.body[..16], route);
}

#[test]
fn one_step_of_a_deletion_ends_after_some_megabytes() {
    let folder = private_folder();
    let mut db = crate::Db::open(folder.path()).unwrap();
    let machine = Person::new(MemberKind::Computer);
    let words = RecoveryKey::random();
    let first = DeviceList::start(&machine.known, &machine.keys.signing, &words).unwrap();
    let id = machine.known.id.clone();
    let session = Id::random();
    let raw = rusqlite::Connection::open(folder.path().join("server.db")).unwrap();
    raw.execute(
        "INSERT INTO sessions(machine, session) VALUES (?, ?)",
        [id.as_str(), session.as_str()],
    )
    .unwrap();
    let key = first.link().main().name();
    let bytes = vec![7; 1024 * 1024];
    db.page_fixture(&id, &session, key, 1..=40, |_| bytes.clone())
        .unwrap();
    assert!(db.delete(&id, &session).unwrap());
    let count = || {
        raw.query_row("SELECT count(*) FROM entries", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
    };
    let mut left = 40;
    while db.clean_up().unwrap() {
        let now = count();
        assert!(left - now <= 17, "one step deleted {} MB", left - now);
        assert!(now < left || now == 0);
        left = now;
    }
    assert_eq!(left, 0);
}

#[tokio::test]
async fn a_batch_follows_the_rules_for_deletions_and_for_a_large_wal() {
    let mut s = setup().await;
    let (machine, mut writer, session, key) = with_machine(&mut s).await;
    let batch = |from: u64| {
        let mut body = Vec::new();
        for number in from..from + 2 {
            put_part(&mut body, &sealed(&s.members, &machine, &key, number, b"x"));
        }
        body
    };
    ok(&mut writer, Kind::EntryBatch, batch(1)).await;
    let file = s.folder.path().join("server.db");
    let reader = rusqlite::Connection::open(&file).unwrap();
    reader
        .execute_batch("BEGIN; SELECT count(*) FROM entries;")
        .unwrap();
    let large = sealed(&s.members, &machine, &key, 1, &vec![7; 1024 * 1024]);
    let numbers = 3..=2 + crate::limits::COPY_WAL_LIMIT / (1024 * 1024);
    crate::Db::connect(s.folder.path())
        .unwrap()
        .page_fixture(
            &machine.known.id,
            &session,
            key.envelope().key,
            numbers.clone(),
            |_| large.clone(),
        )
        .unwrap();
    let next = numbers.end() + 1;
    problem(
        &mut writer,
        Kind::EntryBatch,
        batch(next),
        Problem::DiskFull,
    )
    .await;
    drop(reader);
    ok(&mut writer, Kind::EntryBatch, batch(next)).await;
    ok(&mut writer, Kind::Delete, session.as_str().as_bytes()).await;
    problem(
        &mut writer,
        Kind::EntryBatch,
        batch(next + 2),
        Problem::Deleted,
    )
    .await;
}
