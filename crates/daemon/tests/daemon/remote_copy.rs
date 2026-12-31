use std::time::Instant;

use super::*;

#[tokio::test]
async fn re_pair_copies_two_hundred_sessions_and_ten_thousand_entries() {
    let mut machine = Machine::with_real_workspaces(false);
    machine.start();
    machine.add_project();
    let socket = machine.folder().join("private/daemon.sock");
    let (first, baseline) = turns(&machine, "unpaired").await;
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let (_server, address) = address(folder.path()).await;
    let mut device = Device::start(&address, folder.path()).await;
    let former = device.pair(&socket, &address).await;
    wait_state(&mut device, &former, &first, &socket).await;
    assert_eq!(local(&socket, json!("unpair")).await, "done");
    assert!(machine.stop().0.success());
    let file = machine.folder().join("private/daemon.db");
    let ids = seed(&file, machine.project());
    machine.start();

    let began = Instant::now();
    let latest = device.pair(&socket, &address).await;
    assert_ne!(former, latest);
    let (_, copying) = turns(&machine, "copying").await;
    let mut info = wait_state(&mut device, &latest, &ids[0], &socket).await;
    assert_eq!(info.newest, 10_000);
    let initial = device.entries(&latest, &ids[0], 0).await;
    assert_eq!(initial[0].number, 1);
    let mut last = device.entries(&latest, &ids[0], 9_998).await;
    assert_eq!(last.len(), 2);
    let Item::Notice { text } = last.pop().unwrap().item else {
        panic!("no truncation notice")
    };
    assert!(text.contains("shortened"));
    let (_, original) = machine.read(&ids[0], 9_999, 1);
    let Item::Text { text } = &original[0].item else {
        panic!("the main copy was shortened")
    };
    assert!(text.len() > essorun_connection::limits::ENTRY);
    let shortened = wait_state(&mut device, &latest, &ids[2], &socket).await;
    assert!(shortened.title.contains("shortened") && shortened.settings.is_empty());
    assert!(machine.info(&ids[2]).settings["large"].len() > essorun_connection::limits::ENTRY);
    assert_eq!(
        device.session_info(&former, &first).await.unwrap().id,
        first
    );
    // The long session does not come last, so the others can still be on their way.
    timeout(Duration::from_secs(120), async {
        while local(&socket, json!("status")).await["status"]["server"]["pending"] != 0 {
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let mut count = 0;
    let mut cursor = Vec::new();
    loop {
        let body = [latest.as_str().as_bytes(), &cursor].concat();
        let rows = frame(&mut device.client, Kind::Inventory, body).await;
        let mut page = Page::read(&rows.body).unwrap();
        while let Some(row) = page.next_row().unwrap() {
            let mut fields = Fields::new(row);
            let id = fields.id().unwrap();
            cursor = id.as_str().as_bytes().into();
            let _ = fields.number().unwrap();
            fields.take(24).unwrap();
            if fields.number().unwrap() != 0 && ids.contains(&id) {
                count += 1;
            }
        }
        if !page.more {
            break;
        }
    }
    assert_eq!(count, ids.len());
    let elapsed = began.elapsed();
    eprintln!(
        "Replication and re-pair took {elapsed:?}; eight fake-agent turns took {baseline:?} unpaired and {copying:?} while copying."
    );

    device.change(Edit::NewMain).await;
    device.ready(&latest).await;
    let new_title = "changed securely";
    assert!(matches!(
        machine.ask(Request::Rename {
            session: ids[0].clone(),
            title: new_title.into()
        }),
        Reply::Session(_)
    ));
    timeout(WAIT, async {
        while info.title != new_title {
            info = wait_state(&mut device, &latest, &ids[0], &socket).await;
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let place = [latest.as_str().as_bytes(), ids[0].as_str().as_bytes()].concat();
    let updated = frame(&mut device.client, Kind::SessionState, place).await;
    let sealed = SealedEntry::from_bytes(&updated.body).unwrap();
    assert_eq!(sealed.key.epoch(), device.list.main().epoch);
    assert_eq!(device.entries(&latest, &ids[0], 0).await, initial);
}

fn seed(file: &Path, workspace: std::path::PathBuf) -> Vec<Id> {
    let mut db = rusqlite::Connection::open(file).unwrap();
    let tx = db.transaction().unwrap();
    let ids = (0..200).map(|_| Id::random()).collect::<Vec<_>>();
    {
        let mut session = tx.prepare(
            "INSERT INTO sessions(id,project,agent,title,state,created,changed,branch,workspace,settings,newest,durable,project_settings)
            VALUES (?,'my-app','codex','Old session','ready',1,1,'main',?,'{}',?,?,
                (SELECT settings FROM projects WHERE name = 'my-app'))",
        ).unwrap();
        let mut entry = tx.prepare("INSERT INTO entries VALUES (?,?,1,?)").unwrap();
        for (index, id) in ids.iter().enumerate() {
            let count = if index == 0 { 10_000 } else { 1 };
            session
                .execute(rusqlite::params![
                    id.as_str(),
                    workspace.to_str().unwrap(),
                    count,
                    count
                ])
                .unwrap();
            let key = tx.last_insert_rowid();
            for number in 1..=count {
                let item = if number == 10_000 {
                    json!({"text": {"text": "a".repeat(4 * 1024 * 1024 + 1)}}).to_string()
                } else {
                    r#"{"text":{"text":"a small old answer"}}"#.into()
                };
                entry.execute(rusqlite::params![key, number, item]).unwrap();
            }
        }
    }
    tx.execute(
        "UPDATE sessions SET settings = ? WHERE id = ?",
        rusqlite::params![
            json!({"large": "s".repeat(essorun_connection::limits::ENTRY + 1)}).to_string(),
            ids[2].as_str(),
        ],
    )
    .unwrap();
    tx.commit().unwrap();
    ids
}

async fn wait_state(device: &mut Device, machine: &Id, session: &Id, socket: &Path) -> SessionInfo {
    // Measure the actual copy above. Give the check longer on a busy test host.
    match timeout(Duration::from_secs(120), async {
        loop {
            if let Some(info) = device.session_info(machine, session).await {
                break info;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    {
        Ok(info) => info,
        Err(_) => panic!(
            "session {session} did not reach the server: {}",
            local(socket, json!("status")).await
        ),
    }
}

async fn turns(machine: &Machine, phase: &str) -> (Id, Duration) {
    let id = machine.start_session("say measuring");
    machine.wait_for(&id, SessionState::Ready);
    let start = Instant::now();
    for index in 0..8 {
        let answer = format!("{phase} {index}");
        assert!(matches!(
            machine.ask(Request::Say {
                queue: false,
                session: id.clone(),
                id: Id::random(),
                text: format!("say {answer}"),
                files: vec![],
            }),
            Reply::Session(_) | Reply::Done
        ));
        machine.wait_for_word(&id, &answer);
        machine.wait_for(&id, SessionState::Ready);
        tokio::task::yield_now().await;
    }
    (id, start.elapsed())
}
