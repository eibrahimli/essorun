use std::io::Write;

use nix::sys::statvfs::statvfs;

use super::*;

const TMP_BYTES: u64 = 80_000_000;

#[test]
fn full_disks_on_the_machine_and_server() {
    let output = Command::new("bwrap")
        .args([
            "--dev-bind",
            "/",
            "/",
            "--size",
            "80000000",
            "--tmpfs",
            "/tmp",
        ])
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "remote::disk::full_disk_in_child",
            "--ignored",
            "--nocapture",
        ])
        .env("ESSORUN_REMOTE_SMALL_DISK", "1")
        .output();
    let Ok(output) = output else {
        eprintln!("NOT TESTED HERE: bubblewrap could not start.");
        return;
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stdout.contains("running 1 test") && stderr.contains("bwrap:") {
        eprintln!("NOT TESTED HERE: {stderr}");
        return;
    }
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{stderr}"
    );
}

#[tokio::test]
#[ignore = "the parent runs this test on a private small disk"]
async fn full_disk_in_child() {
    assert_eq!(
        std::env::var("ESSORUN_REMOTE_SMALL_DISK").as_deref(),
        Ok("1")
    );
    let disk = statvfs("/tmp").unwrap();
    assert_eq!(disk.blocks(), TMP_BYTES.div_ceil(disk.fragment_size()));
    let mut machine = Machine::with_real_workspaces(false);
    machine.start();
    machine.add_project();
    let folder = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
    let (_server, address) = address(folder.path()).await;
    let socket = machine.folder().join("private/daemon.sock");
    let mut device = Device::start(&address, folder.path()).await;
    let daemon = device.pair(&socket, &address).await;

    let filler = folder.path().join("filler");
    let mut fill = std::fs::File::create(&filler).unwrap();
    // Leave enough for local work, below the server's 5% floor on this disk.
    fill_to(&mut fill, 3 * 1024 * 1024);
    let id = machine.start_session(PRIVATE_TEXT);
    machine.wait_for(&id, SessionState::Ready);
    timeout(WAIT, async {
        loop {
            let status = local(&socket, json!("status")).await;
            if status["status"]["warnings"]
                .to_string()
                .contains("server disk is almost full")
            {
                assert!(status["status"]["server"]["pending"].as_u64().unwrap() > 0);
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(device.session_info(&daemon, &id).await.is_none());
    fill.set_len(0).unwrap();
    timeout(Duration::from_secs(12), async {
        while device.session_info(&daemon, &id).await.is_none() {
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();

    let db = rusqlite::Connection::open(machine.folder().join("private/daemon.db")).unwrap();
    let busy: i32 = db
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
        .unwrap();
    assert_eq!(busy, 0);
    fill_to(&mut fill, 0);
    let order = device.command(
        &daemon,
        Moment::now(),
        Request::Start(machine.new_session("never sent")),
    );
    let Reply::Problem(reason) = device.send(&order).await else {
        panic!("command ran on a full disk")
    };
    assert!(reason.to_string().contains("could not be saved"));
    fill.set_len(0).unwrap();
    let Reply::Problem(reason) = device.send(&order).await else {
        panic!("the unsaved command was forgotten")
    };
    assert!(reason.to_string().contains("already received"));
    assert_eq!(machine.messages(), [PRIVATE_TEXT]);
}

fn fill_to(file: &mut std::fs::File, left: u64) {
    let page = [0; 64 * 1024];
    loop {
        let disk = statvfs("/tmp").unwrap();
        let free = disk.blocks_available() * disk.fragment_size();
        if free <= left {
            break;
        }
        let count = (free - left).min(page.len() as u64) as usize;
        file.write_all(&page[..count]).unwrap();
    }
    file.sync_all().unwrap();
}
