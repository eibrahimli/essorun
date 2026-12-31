//! Measurements, not tests: they print numbers. Run one with
//! `cargo test -p essorun-daemon --test daemon -- --ignored --nocapture measure`.

use std::time::Instant;

use super::*;

struct Setup {
    machine: Machine,
    socket: std::path::PathBuf,
    folder: tempfile::TempDir,
}

fn setup() -> Setup {
    let mut machine = Machine::with_real_workspaces(false);
    machine.start();
    machine.add_project();
    Setup {
        socket: machine.folder().join("private/daemon.sock"),
        machine,
        folder: tempfile::tempdir_in("/tmp").unwrap(),
    }
}

async fn all_copied(socket: &Path) {
    let all = async {
        while local(socket, json!("status")).await["status"]["server"]["pending"] != 0 {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(300), all).await.unwrap();
}

/// The time that the daemon used the processor.
#[cfg(target_os = "linux")]
fn processor_time(machine: &Machine) -> Duration {
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", machine.pid())).unwrap();
    let after_name = stat.rsplit_once(')').unwrap().1;
    let fields: Vec<&str> = after_name.split_whitespace().collect();
    let ticks: u64 = fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap();
    // Linux counts hundredths of a second.
    Duration::from_millis(ticks * 10)
}

#[tokio::test]
#[cfg(target_os = "linux")]
#[ignore = "a measurement"]
async fn measure_an_idle_daemon_with_many_sessions() {
    const TIME: Duration = Duration::from_secs(30);
    let mut s = setup();
    assert!(s.machine.stop().0.success());
    let mut db = rusqlite::Connection::open(s.machine.folder().join("private/daemon.db")).unwrap();
    let change = db.transaction().unwrap();
    for _ in 0..500 {
        let id = Id::random();
        let sql = "INSERT INTO sessions(id,project,agent,title,state,created,changed,branch,
            workspace,settings,newest,durable,project_settings)
            VALUES (?,'my-app','codex','Old session','ready',1,1,'main','/w','{}',1,1,
                (SELECT settings FROM projects WHERE name = 'my-app'))";
        change.execute(sql, [id.as_str()]).unwrap();
        let item = r#"{"text":{"text":"an old answer"}}"#;
        let key = change.last_insert_rowid();
        change
            .execute(
                "INSERT INTO entries VALUES (?,1,1,?)",
                rusqlite::params![key, item],
            )
            .unwrap();
    }
    change.commit().unwrap();
    drop(db);
    s.machine.start();
    let before = processor_time(&s.machine);
    sleep(TIME).await;
    let unpaired = processor_time(&s.machine) - before;
    let (_server, address) = address(s.folder.path()).await;
    let mut device = Device::start(&address, s.folder.path()).await;
    let began = Instant::now();
    device.pair(&s.socket, &address).await;
    all_copied(&s.socket).await;
    let copying = began.elapsed();
    sleep(Duration::from_secs(1)).await;
    let before = processor_time(&s.machine);
    sleep(TIME).await;
    let paired = processor_time(&s.machine) - before;
    eprintln!(
        "MEASURED: 500 sessions were copied in {copying:?}. In {TIME:?} an idle daemon used the processor for {unpaired:?} without a server and {paired:?} with one."
    );
}

#[tokio::test]
#[ignore = "a measurement"]
async fn measure_a_copy_note() {
    use essorun_store::daemon::DaemonStore;

    let mut s = setup();
    let id = s.machine.start_session("say ready");
    s.machine.wait_for(&id, SessionState::Ready);
    let (_server, address) = address(s.folder.path()).await;
    let mut device = Device::start(&address, s.folder.path()).await;
    let machine = device.pair(&s.socket, &address).await;
    all_copied(&s.socket).await;
    assert!(s.machine.stop().0.success());
    let mut store = DaemonStore::open(&s.machine.folder().join("private/daemon.db")).unwrap();
    let first = store.copy_head(&id).unwrap().unwrap().sent_entry + 1;
    let count = 500;
    let item = Item::Notice {
        text: "one more entry".into(),
    };
    let end = store.add(&id, &vec![item; count], Moment::now()).unwrap();
    assert_eq!(end - first + 1, count as u64);
    store.make_durable(&id).unwrap();
    let mut measure = |write| {
        let mut times = Vec::new();
        for entry in first..=end {
            let began = Instant::now();
            store.note_copy(&machine, &id, entry, 0).unwrap();
            times.push(began.elapsed());
        }
        eprintln!(
            "MEASURED: {count} copy notes {write}: {} per part (median and quartiles).",
            spread(times)
        );
    };
    measure("advancing the record");
    measure("retrying a recorded part");
}

/// An answer in so many small pieces that each one is an entry of its own.
fn pieces(count: usize) -> String {
    let two = |number| format!("say piece {number}\nthink {number}\n");
    (0..count / 2).map(two).collect()
}

fn turn(machine: &Machine, session: &Id, text: &str) -> Duration {
    let began = Instant::now();
    machine.say(session, text);
    machine.wait_for(session, SessionState::Ready);
    began.elapsed()
}

/// The middle one, and a quarter of them from each end.
fn spread(mut times: Vec<Duration>) -> String {
    times.sort();
    let part = |of: usize| times[times.len() * of / 4];
    format!("{:?} ({:?} to {:?})", part(2), part(1), part(3))
}

/// Two machines take turns, so other programs slow both of them down.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "a measurement"]
async fn measure_a_working_agent() {
    let (alone, s) = (setup(), setup());
    let ready = |s: &Setup| {
        let id = s.machine.start_session("say ready");
        s.machine.wait_for(&id, SessionState::Ready);
        id
    };
    let (alone_id, id) = (ready(&alone), ready(&s));
    let (_server, address) = address(s.folder.path()).await;
    let mut device = Device::start(&address, s.folder.path()).await;
    let machine = device.pair(&s.socket, &address).await;
    all_copied(&s.socket).await;
    for (what, text, rounds) in [
        ("2,000 small pieces", pieces(2000), 21),
        ("A short turn", "say hi".to_owned(), 101),
    ] {
        let (mut without, mut with) = (Vec::new(), Vec::new());
        for round in 0..=rounds {
            for with_server in [round % 2 == 0, round % 2 != 0] {
                let (time, all) = if with_server {
                    (turn(&s.machine, &id, &text), &mut with)
                } else {
                    (turn(&alone.machine, &alone_id, &text), &mut without)
                };
                // The first round only warms up.
                if round > 0 {
                    all.push(time);
                }
                // The rest of the copy must not slow down the other machine. It
                // needs a moment to notice that there is a rest.
                sleep(Duration::from_millis(500)).await;
                all_copied(&s.socket).await;
            }
        }
        let slower = without.iter().zip(&with).filter(|(a, b)| b > a).count();
        eprintln!(
            "MEASURED: {what}: {} without a server, {} with one. It was slower with one in {slower} of {rounds} rounds.",
            spread(without),
            spread(with)
        );
    }
    // It said nothing for so long that the server closed its connection.
    device.reconnect(&address).await;
    delays(&s, &mut device, &machine, &id).await;
}

/// How long an entry needs from its place on this machine until a device can
/// read it on the server.
async fn delays(s: &Setup, device: &mut Device, machine: &Id, id: &Id) {
    let text: String = (0..60)
        .map(|number| format!("say piece {number}\nwait 120\nthink {number}\nwait 45\n"))
        .collect();
    let mut last = s.machine.info(id).newest;
    s.machine.say(id, &text);
    let place = [machine.as_str().as_bytes(), id.as_str().as_bytes()].concat();
    let mut delays = Vec::new();
    loop {
        let news = timeout(Duration::from_secs(5), device.client.receive()).await;
        let news = news.expect("the session goes on").unwrap();
        if news.kind != Kind::CopyChanged || news.body != place {
            continue;
        }
        let entries = device.entries(machine, id, last).await;
        let now = Moment::now().0;
        delays.extend(entries.iter().map(|entry| now - entry.at.0));
        last = entries.last().map_or(last, |entry| entry.number);
        let ready = |item: &Item| matches!(item, Item::State { state, .. } if *state == SessionState::Ready);
        if entries.iter().any(|entry| ready(&entry.item)) {
            break;
        }
    }
    delays.sort_unstable();
    eprintln!(
        "MEASURED: {} new entries were on the server after {} ms (middle), {} ms (9 of 10), {} ms (all).",
        delays.len(),
        delays[delays.len() / 2],
        delays[delays.len() * 9 / 10],
        delays[delays.len() - 1]
    );
}
