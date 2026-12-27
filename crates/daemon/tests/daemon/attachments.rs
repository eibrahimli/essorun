use std::os::unix::fs::PermissionsExt;

use essorun_core::{
    api::{Reply, Request, SessionState},
    id::Id,
};
use essorun_store::daemon::DaemonStore;
use serde_json::{Value, json};

use crate::machine::{Machine, git};

fn ask(machine: &Machine, request: Value) -> Reply {
    let mut device = machine.device();
    device.send(format!("{request}\n").as_bytes());
    device.next().unwrap()
}

fn piece(machine: &Machine, id: &Id, name: &str, size: usize, offset: usize, bytes: &str) -> Reply {
    ask(
        machine,
        json!({"add-file": {
            "id": id, "name": name, "size": size, "offset": offset, "bytes": bytes
        }}),
    )
}

fn start_request(machine: &Machine, id: &Id, files: &[Id]) -> Value {
    let mut request =
        serde_json::to_value(Request::Start(machine.new_session("say hello"))).unwrap();
    request["start"]["id"] = json!(id);
    request["start"]["files"] = json!(files);
    request
}

fn start(machine: &Machine, id: &Id, files: &[Id]) -> Reply {
    ask(machine, start_request(machine, id, files))
}

fn refused(reply: Reply, reason: &str) {
    let Reply::Problem(problem) = reply else {
        panic!("{reply:?}")
    };
    assert!(format!("{problem:?}").contains(reason), "{problem:?}");
}

#[test]
fn pieces_are_repeatable_and_a_file_belongs_to_one_message() {
    let machine = Machine::running();
    let file = Id::random();
    let session = Id::random();
    let put = |name, size, offset, bytes| piece(&machine, &file, name, size, offset, bytes);
    refused(put("private.txt", 5, 1, "YQ=="), "offset");
    assert_eq!(put("private.txt", 5, 0, "YWJj"), Reply::Done);
    assert_eq!(put("private.txt", 5, 0, "YWJj"), Reply::Done);
    refused(put("private.txt", 5, 0, "YWJk"), "match");
    refused(put("changed.txt", 5, 3, "ZGU="), "name");
    refused(put("private.txt", 6, 3, "ZGU="), "size");
    refused(put("private.txt", 5, 4, "ZQ=="), "offset");
    refused(put("private.txt", 5, 3, "ZGVm"), "size");
    refused(
        start(&machine, &session, std::slice::from_ref(&file)),
        "complete",
    );
    assert_eq!(
        machine.ask(Request::Sessions { archived: false }),
        Reply::Sessions(vec![])
    );
    assert_eq!(put("private.txt", 5, 3, "ZGU="), Reply::Done);
    let same_name = Id::random();
    assert_eq!(
        piece(&machine, &same_name, "private.txt", 1, 0, "Zg=="),
        Reply::Done
    );
    let files = [file.clone(), same_name];
    assert!(matches!(
        start(&machine, &session, &files),
        Reply::Session(_)
    ));
    let info = machine.wait_for(&session, SessionState::Ready);
    assert_eq!(put("private.txt", 5, 3, "ZGU="), Reply::Done);
    assert!(matches!(
        start(&machine, &session, &files),
        Reply::Session(_)
    ));
    let refused_session = Id::random();
    refused(start(&machine, &refused_session, &[file]), "belongs");
    let history = serde_json::to_value(machine.history(&session)).unwrap();
    let user = &history[0]["item"]["user"];
    assert_eq!(
        user["files"],
        json!([
            {"name": "private.txt", "kind": "file", "size": 5},
            {"name": "private.txt", "kind": "file", "size": 1}
        ])
    );
    let story = machine.story(&session).join("\n");
    assert!(
        story.contains("file 5 36bbe50ed96841d10443bcb670d6554f0a34b761be67ec9c4a8ad2c0c44ca42c"),
        "{story}"
    );
    assert!(
        story.contains("file 1 252f10c83610ebca1a059c0bae8255eba2f95be4d1d7bcfa89d7248a82d9f111"),
        "{story}"
    );
    assert!(!machine.log().contains("private.txt"));
    assert_eq!(git(&info.workspace, &["status", "--porcelain"]), "");
    git(&info.workspace, &["add", "-A"]);
    let tree = git(&info.workspace, &["write-tree"]);
    let nothing = git(
        &info.workspace,
        &["commit-tree", &tree, "-p", "HEAD", "-m", "Empty"],
    );
    assert_eq!(
        git(
            &info.workspace,
            &["diff-tree", "--no-commit-id", "-r", &nothing]
        ),
        ""
    );
    assert!(
        !git(&info.workspace, &["ls-tree", "-r", "--name-only", &nothing]).contains("private.txt")
    );
    assert_eq!(
        machine.ask(Request::Delete {
            session,
            anyway: false
        }),
        Reply::Done
    );
}

const MB: usize = 1024 * 1024;

fn bytes(machine: &Machine, id: &Id, name: &str, data: &[u8]) -> Reply {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let mut reply = Reply::Done;
    for (number, chunk) in data.chunks(MB).enumerate() {
        reply = piece(
            machine,
            id,
            name,
            data.len(),
            number * MB,
            &STANDARD.encode(chunk),
        );
        if reply != Reply::Done {
            break;
        }
    }
    reply
}

fn gif(size: usize, side: u16) -> Vec<u8> {
    let mut gif = vec![0; size];
    gif[..6].copy_from_slice(b"GIF89a");
    gif[6..8].copy_from_slice(&side.to_le_bytes());
    gif[8..10].copy_from_slice(&1u16.to_le_bytes());
    gif
}

#[test]
fn limits_and_unsafe_names_are_checked_at_the_daemon() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let machine = Machine::running();
    for name in [
        "../x",
        ".git/config",
        "x\\y",
        "x\ny",
        ".",
        "..",
        &"x".repeat(181),
    ] {
        refused(piece(&machine, &Id::random(), name, 1, 0, "YQ=="), "name");
    }
    refused(piece(&machine, &Id::random(), "ok", 1, 0, "*"), "base64");
    for size in [MB - 1, MB, MB + 1] {
        let reply = piece(
            &machine,
            &Id::random(),
            "piece",
            size,
            0,
            &STANDARD.encode(vec![0; size]),
        );
        if size > MB {
            refused(reply, "1 MB")
        } else {
            assert_eq!(reply, Reply::Done)
        }
    }
    for (size, width, reason) in [
        (7 * MB / 2 - 1, 2000, ""),
        (7 * MB / 2, 1999, ""),
        (7 * MB / 2 + 1, 1, "3.5 MB"),
        (32, 2001, "2000 pixels"),
    ] {
        let reply = bytes(
            &machine,
            &Id::random(),
            "has-no-extension",
            &gif(size, width),
        );
        if reason.is_empty() {
            assert_eq!(reply, Reply::Done)
        } else {
            refused(reply, reason)
        }
    }
    let add = |name, data: &[u8]| {
        let id = Id::random();
        assert_eq!(bytes(&machine, &id, name, data), Reply::Done);
        id
    };
    let eleven = (0..11).map(|_| add("small", b"x")).collect::<Vec<_>>();
    refused(start(&machine, &Id::random(), &eleven), "10");
    let session = Id::random();
    assert!(matches!(
        start(&machine, &session, &eleven[..9]),
        Reply::Session(_)
    ));
    machine.wait_for(&session, SessionState::Ready);

    let too_much = [
        add("one", &vec![0; 10 * MB]),
        add("two", &vec![0; 10 * MB - 1]),
        add("plus", b"xx"),
    ];
    refused(start(&machine, &Id::random(), &too_much), "20 MB");
    let session = Id::random();
    assert!(matches!(
        start(&machine, &session, &too_much[..2]),
        Reply::Session(_)
    ));
    machine.wait_for(&session, SessionState::Ready);

    let mut pictures = (0..4)
        .map(|i| {
            add(
                "photo.txt",
                &gif(7 * MB / 2 - if i == 0 { 15 } else { 0 }, 1),
            )
        })
        .collect::<Vec<_>>();
    pictures.push(add("one-more.txt", &gif(16, 1)));
    refused(start(&machine, &Id::random(), &pictures), "14 MB");
    pictures.pop();
    pictures.push(add("one-more.txt", &gif(14, 1)));
    let session = Id::random();
    assert!(matches!(
        start(&machine, &session, &pictures),
        Reply::Session(_)
    ));
    machine.wait_for(&session, SessionState::Ready);
}

#[test]
fn unused_uploads_are_bounded_and_expire_even_without_another_upload() {
    let mut machine = Machine::new();
    let clock = machine.home().join("clock");
    std::fs::write(&clock, "0").unwrap();
    machine.settings["clock"] = json!(clock);
    machine.settings["limits"]["clock"] = json!(20);
    machine.start();
    machine.add_project();
    let size = 20 * MB;
    for _ in 0..5 {
        assert_eq!(
            piece(&machine, &Id::random(), "large", size, 0, "YQ=="),
            Reply::Done
        );
    }
    refused(
        piece(&machine, &Id::random(), "one more", 1, 0, "YQ=="),
        "100 MB",
    );
    let root = machine.folder().join("attachments");
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 5);
    let next = machine.home().join("next");
    std::fs::write(&next, "86400001").unwrap();
    std::fs::rename(next, clock).unwrap();
    crate::machine::eventually("unused attachments are removed", || {
        (std::fs::read_dir(&root).unwrap().count() == 0).then_some(())
    });
}

#[test]
fn unused_uploads_are_forgotten_even_when_another_file_cannot_be_removed() {
    let mut machine = Machine::running();
    let mut ids = [Id::random(), Id::random(), Id::random()];
    ids.sort();
    let root = machine.folder().join("attachments");
    let path = |id: &Id| root.join(format!("{id}-file.txt"));
    for id in &ids {
        assert_eq!(piece(&machine, id, "file.txt", 1, 0, "YQ=="), Reply::Done);
    }
    let blocked = path(&ids[0]);
    std::fs::remove_file(&blocked).unwrap();
    std::fs::create_dir(&blocked).unwrap();

    let database = machine.folder().join("private/daemon.db");
    let discarded = || {
        DaemonStore::open_to_read(&database)
            .unwrap()
            .discarded_uploads()
            .unwrap()
            .len()
    };
    machine.restart();
    assert_eq!(discarded(), 1);
    assert!(blocked.is_dir());
    assert!(ids[1..].iter().all(|id| !path(id).exists()));

    std::fs::remove_dir(&blocked).unwrap();
    machine.restart();
    assert_eq!(discarded(), 0);
}

#[test]
fn a_restart_discards_unused_pieces_but_keeps_waiting_files_and_never_resends() {
    for point in ["before-sending", "sending-saved", "sent", "first-piece"] {
        let mut machine = Machine::new();
        machine.start();
        machine.add_project();
        let file = Id::random();
        assert_eq!(
            piece(&machine, &file, "file.txt", 2, 0, "YQ=="),
            Reply::Done
        );
        machine.kill();
        machine.start_and_die_at(point);
        machine.wait_until_answers();
        refused(piece(&machine, &file, "file.txt", 2, 1, "Yg=="), "offset");
        assert_eq!(
            piece(&machine, &file, "file.txt", 2, 0, "YWI="),
            Reply::Done
        );
        let mut new =
            serde_json::to_value(Request::Start(machine.new_session("say hello"))).unwrap();
        let session: Id = serde_json::from_value(new["start"]["id"].clone()).unwrap();
        new["start"]["files"] = json!([file]);
        machine.device().send(format!("{new}\n").as_bytes());
        machine.wait_until_dead();
        if point == "before-sending" {
            std::fs::remove_dir_all(machine.folder().join("temp").join(session.as_str())).unwrap();
        }
        machine.start();
        if point == "before-sending" {
            machine.wait_for(&session, SessionState::Ready);
            assert!(machine.story(&session).join("\n").contains("file 2"));
            assert_eq!(machine.messages(), ["say hello"]);
        } else {
            machine.wait_for(&session, SessionState::Interrupted);
            match point {
                "first-piece" => assert_eq!(machine.messages(), ["say hello"]),
                "sent" => assert!(machine.messages().len() <= 1),
                _ => assert!(machine.messages().is_empty()),
            }
            assert!(
                machine
                    .story(&session)
                    .join("\n")
                    .contains("not sent again")
            );
        }
    }
}

#[test]
fn a_file_replaced_by_a_link_is_never_sent_and_delete_recovers() {
    let mut machine = Machine::new();
    machine.start();
    machine.add_project();
    machine.stop();
    machine.start_and_die_at("before-sending");
    machine.wait_until_answers();
    let file = Id::random();
    assert_eq!(
        piece(&machine, &file, "private.txt", 5, 0, "YWJjZGU="),
        Reply::Done
    );
    let session = Id::random();
    let request = start_request(&machine, &session, &[file]);
    machine.device().send(format!("{request}\n").as_bytes());
    machine.wait_until_dead();
    let root = machine.folder().join("attachments");
    let stored = std::fs::read_dir(&root)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let other = machine.home().join("secret");
    std::fs::write(&other, "other").unwrap();
    std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o400)).unwrap();
    std::fs::remove_file(&stored).unwrap();
    std::os::unix::fs::symlink(&other, &stored).unwrap();
    machine.start();
    machine.wait_for(&session, SessionState::Failed);
    assert!(
        machine
            .story(&session)
            .join("\n")
            .contains("could not be read")
    );
    assert!(machine.messages().is_empty());
    assert!(!machine.log().contains("private.txt"));
    machine.stop();
    machine.start_and_die_at("deleting-saved");
    machine.wait_until_answers();
    let request = Request::Delete {
        session: session.clone(),
        anyway: false,
    };
    machine
        .device()
        .send(format!("{}\n", serde_json::to_string(&request).unwrap()).as_bytes());
    machine.wait_until_dead();
    assert!(stored.is_symlink());
    machine.start_and_die_at("attachments-removed");
    machine.wait_until_dead();
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    machine.start();
    crate::machine::eventually("the session is forgotten", || {
        let store = DaemonStore::open_to_read(&machine.folder().join("private/daemon.db")).ok()?;
        store.details(&session).ok()?.is_none().then_some(())
    });
    assert_eq!(std::fs::read_to_string(other).unwrap(), "other");
}

#[test]
fn pictures_use_an_image_block_only_when_the_agent_accepts_it() {
    for supports_images in [true, false] {
        let mut machine = Machine::new();
        if !supports_images {
            machine.set_agent(&["--no-images"]);
        }
        machine.start();
        machine.add_project();
        let session = machine.start_session("say first");
        machine.wait_for(&session, SessionState::Ready);
        let photo = Id::random();
        assert_eq!(
            bytes(&machine, &photo, "a picture.txt", &gif(32, 1)),
            Reply::Done
        );
        let incomplete = Id::random();
        assert_eq!(
            piece(&machine, &incomplete, "incomplete", 2, 0, "YQ=="),
            Reply::Done
        );
        let id = Id::random();
        let before = machine.history(&session);
        refused(
            ask(
                &machine,
                json!({
                    "say": {"id": id, "session": session, "text": "say second", "files": [photo, incomplete]}
                }),
            ),
            "complete",
        );
        assert_eq!(machine.history(&session), before);
        let say =
            json!({"say": {"id": id, "session": session, "text": "say second", "files": [photo]}});
        assert_eq!(ask(&machine, say.clone()), Reply::Done);
        machine.wait_for(&session, SessionState::Ready);
        assert_eq!(ask(&machine, say), Reply::Done);
        let history = serde_json::to_value(machine.history(&session)).unwrap();
        assert!(history.as_array().unwrap().iter().any(|entry| {
            entry["item"]["user"]["files"]
                == json!([{"name":"a picture.txt", "size":32, "kind":"gif"}])
        }));
        let story = machine.story(&session).join("\n");
        let kind = if supports_images { "image/gif" } else { "file" };
        let hash = "9d0cefbd176987b96098cf769b93953d55fc8f8d118c35fa76b44512e8086bdd";
        assert!(story.contains(&format!("{kind} 32 {hash}")), "{story}");
        assert_eq!(machine.messages(), ["say first", "say second"]);
        let stored = std::fs::read_dir(machine.folder().join("attachments"))
            .unwrap()
            .filter_map(std::result::Result::ok)
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(photo.as_str())
            })
            .unwrap();
        assert_eq!(
            stored.metadata().unwrap().permissions().mode() & 0o777,
            0o400
        );
    }
}

#[test]
#[ignore = "measures rename latency during five concurrent uploads"]
fn rename_latency_during_uploads() {
    use std::time::{Duration, Instant};

    let machine = Machine::running();
    let session = machine.start_session("say one");
    machine.wait_for(&session, SessionState::Ready);
    let rename = json!({"rename": {"session": session, "title": "x"}});
    let time = || {
        let mut worst = Duration::ZERO;
        let mut total = Duration::ZERO;
        for _ in 0..50 {
            let began = Instant::now();
            assert!(matches!(ask(&machine, rename.clone()), Reply::Session(_)));
            let elapsed = began.elapsed();
            worst = worst.max(elapsed);
            total += elapsed;
        }
        (total / 50, worst)
    };
    println!("quiet (mean, max): {:?}", time());
    let data = vec![7; 20 * MB];
    std::thread::scope(|scope| {
        for _ in 0..5 {
            scope.spawn(|| {
                assert_eq!(
                    bytes(&machine, &Id::random(), "notes.bin", &data),
                    Reply::Done
                )
            });
        }
        println!("during uploads (mean, max): {:?}", time());
    });
}

#[test]
fn quota_reclaims_the_oldest_unused_upload_inactive_for_ten_minutes() {
    let mut machine = Machine::new();
    let clock = machine.home().join("clock");
    let set_time = |time: i64| {
        let next = clock.with_extension("next");
        std::fs::write(&next, time.to_string()).unwrap();
        std::fs::rename(next, &clock).unwrap();
    };
    set_time(0);
    machine.settings["clock"] = json!(clock);
    machine.start();
    let files = (0..5)
        .map(|i| {
            set_time(i);
            let id = Id::random();
            assert_eq!(
                piece(&machine, &id, "large", 20 * MB, 0, "YQ=="),
                Reply::Done
            );
            id
        })
        .collect::<Vec<_>>();
    set_time(600_000);
    assert_eq!(
        piece(&machine, &files[0], "large", 20 * MB, 1, "Yg=="),
        Reply::Done
    );
    refused(
        piece(&machine, &Id::random(), "small", 1, 0, "YQ=="),
        "100 MB",
    );
    set_time(600_005);
    assert_eq!(
        piece(&machine, &Id::random(), "small", 1, 0, "YQ=="),
        Reply::Done
    );
    let root = machine.folder().join("attachments");
    for (i, id) in files.iter().enumerate() {
        assert_eq!(root.join(format!("{id}-large")).exists(), i != 1);
    }
}

#[test]
fn a_waiting_message_with_no_text_is_named_by_its_files() {
    let mut machine = Machine::running();
    let id = machine.start_session("say one");
    machine.wait_for(&id, SessionState::Ready);
    machine.restart();
    let file = Id::random();
    assert_eq!(bytes(&machine, &file, "notes.txt", b"abc"), Reply::Done);
    std::fs::remove_file(
        machine
            .folder()
            .join("attachments")
            .join(format!("{file}-notes.txt")),
    )
    .unwrap();
    let say = json!({"say": {"id": Id::random(), "session": id, "text": "", "files": [file]}});
    assert_eq!(ask(&machine, say), Reply::Done);
    machine.wait_for(&id, SessionState::Failed);
    let story = machine.story(&id).join("\n");
    assert!(
        story.contains("notes.txt") && !story.contains("\"\""),
        "{story}"
    );
}

#[test]
fn an_attachment_can_be_sent_without_a_text_block() {
    let machine = Machine::running();
    let file = Id::random();
    assert_eq!(bytes(&machine, &file, "notes.txt", b"abc"), Reply::Done);
    let id = Id::random();
    let mut request = start_request(&machine, &id, &[file]);
    request["start"]["message"] = "".into();
    assert!(matches!(ask(&machine, request), Reply::Session(_)));
    machine.wait_for(&id, SessionState::Ready);
    let story = machine.story(&id).join("\n");
    assert!(story.contains("file 3 ba7816bf"), "{story}");
}
