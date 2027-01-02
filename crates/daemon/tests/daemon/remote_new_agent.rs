use essorun_core::permission::Permission;

use super::*;
use crate::new_agents::{conversation, machine_for};

#[tokio::test]
async fn a_session_with_a_slash_in_its_conversation_id_copies_and_deletes() {
    let mut machine = machine_for("opencode");
    let server = tempfile::tempdir_in("/tmp").unwrap();
    let (_server, address) = address(server.path()).await;
    let mut device = Device::start(&address, server.path()).await;
    let socket = machine.folder().join("private/daemon.sock");
    let daemon = device.pair(&socket, &address).await;

    let mut start = machine.new_session("remember pear");
    start.agent = "opencode".into();
    start.permission = Some(Permission::FullAccess);
    let id = start.id.clone();
    assert!(matches!(
        device.order(&daemon, Request::Start(start)).await,
        Reply::Session(_)
    ));
    let ready = machine.wait_for(&id, SessionState::Ready);
    let stored = conversation(&machine, &id).unwrap();
    assert!(stored.contains('/'));
    let copied =
        |info: &SessionInfo| info.state == SessionState::Ready && info.newest >= ready.newest;
    timeout(WAIT, async {
        loop {
            if let Some(info) = device.session_info(&daemon, &id).await
                && copied(&info)
            {
                assert_eq!(info.agent, "opencode");
                assert_eq!(info.permission, Some(Permission::FullAccess));
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(device.entries(&daemon, &id, 0).await, machine.history(&id));

    machine.kill();
    machine.start();
    device.ready(&daemon).await;
    let reply = device
        .order(
            &daemon,
            Request::Say {
                id: Id::random(),
                session: id.clone(),
                text: "recall".into(),
                files: Vec::new(),
                queue: false,
            },
        )
        .await;
    assert!(matches!(reply, Reply::Done), "{reply:?}");
    machine.wait_for_word(&id, "text: pear");
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(conversation(&machine, &id), Some(stored));

    assert_eq!(
        device
            .order(
                &daemon,
                Request::Delete {
                    session: id.clone(),
                    anyway: true
                }
            )
            .await,
        Reply::Done
    );
    let place = [daemon.as_str().as_bytes(), id.as_str().as_bytes()].concat();
    timeout(WAIT, async {
        loop {
            if frame(&mut device.client, Kind::SessionState, place.clone()).await
                == Frame::problem(Problem::Deleted)
            {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(machine.messages(), ["remember pear", "recall"]);
    assert!(machine.stop().0.success());
    assert!(machine.programs().is_empty());
}
