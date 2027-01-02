use super::choices::{agent_for, machine_for, select};
use crate::{app, testing::DesktopTest};
use essorun_blocks::look::Theme;
use essorun_core::{
    api::{AgentStatus, Choice, Problem, SessionState, Setting},
    id::Id,
};
use essorun_desktop::{
    daemon::{Failure, Key, MachineId},
    example::{self, Fault, Line, Scene},
    memory::{Disk, Draft, DraftKey, Memory, NewSessionChoices},
    state::{Delivery, MODEL, Machine, REASONING},
    tabs::{Tab, Tabs},
};
use gpui_kit::{
    Role, point, px, size,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use std::time::Duration;

fn memory() -> (Id, Memory) {
    let id = Id::random();
    let mut memory = app::drawn_memory();
    memory.tabs = Tabs::single(
        vec![
            Tab::Session(example::key(Scene::Login)),
            Tab::NewSession(id.clone()),
            Tab::Session(example::key(Scene::Translate)),
        ],
        1,
    );
    (id, memory)
}

fn open() -> (DraftKey, DesktopTest) {
    let (id, memory) = memory();
    (
        DraftKey::NewSession(id),
        DesktopTest::open(Theme::Dark, 1440., 900., memory, false),
    )
}

#[test]
fn the_drawn_form_and_model_menu_have_the_expected_places() {
    let (id, mut memory) = memory();
    memory
        .agent_settings
        .entry("codex".into())
        .or_default()
        .insert(REASONING.into(), "high".into());
    memory.put_draft(Draft {
        key: DraftKey::NewSession(id),
        text: example::DRAWN_DRAFT.into(),
        attempt: None,
        not_sent: false,
        files: Vec::new(),
        queue: false,
    });
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., memory, false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let title = window.find("new-session-title").bounds();
        assert_eq!(title.origin, point(px(497.), px(202.)));
        let message = window.find("new-session-message").bounds();
        assert_eq!(message.origin, point(px(497.), px(282.)));
        assert_eq!(message.size, size(px(710.), px(96.)));
        assert_eq!(
            window.find_by_label("Task").role(),
            Some(Role::MultilineTextInput)
        );
        assert_eq!(window.find_by_label("Task").focused(), Some(true));
        for label in [
            "Terminal",
            "New worktree",
            "Workspace access",
            "Add pictures and files",
        ] {
            assert_eq!(
                window.find_by_label(label).disabled(),
                Some(true),
                "{label}"
            );
        }
        let model = window.find_by_label("GPT-6.3-Astra, High");
        assert!((model.bounds().left() - px(931.46)).abs() <= px(1.));
        assert_eq!(model.bounds().top(), px(386.));
        window.click("new-session-model", cx);
        let menu = window.find_by_label("Model and reasoning");
        assert_eq!(menu.role(), Some(Role::Menu));
        assert!((menu.bounds().left() - px(913.)).abs() <= px(1.));
        assert_eq!(menu.bounds().top(), px(416.));
        assert_eq!(menu.bounds().size, size(px(264.), px(344.)));
        assert_eq!(
            window.find_by_label("Low").description(),
            Some("Codex’s default")
        );
        window.press("escape", cx);
        assert!(window.try_find_by_label("Model and reasoning").is_none());
    });
}

#[test]
fn picks_a_project_machine_agent_model_and_reasoning_with_mouse_and_keyboard() {
    let (_, mut app) = open();
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.click("new-session-project", cx);
        window.click("new-project-billing", cx);
        window.click("new-session-machine", cx);
        window.click("new-machine-mac", cx);
        window.click("new-session-agent", cx);
        window.click("new-agent-claude-code", cx);
    });
    app.advance(example::VISIT);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("new-session-project").label(), Some("billing"));
        assert_eq!(window.find("new-session-machine").label(), Some("Mac"));
        assert_eq!(
            window.find("new-session-agent").label(),
            Some("Claude Code")
        );
        assert_eq!(
            window.find("new-session-mode").label(),
            Some("Accept edits")
        );
        window.click("new-session-model", cx);
        window.press("home", cx);
        window.press("down", cx);
        window.press("enter", cx);
        window.press("space", cx);
        window.press("end", cx);
        window.press("enter", cx);
        assert_eq!(
            window.find("new-session-model").label(),
            Some("Sonnet 5, Max")
        );
    });
}

#[test]
fn a_refusal_keeps_the_text_then_retry_replaces_the_tab_in_place() {
    let (draft, mut app) = open();
    let vps = MachineId("vps".into());
    app.example
        .machine(&vps)
        .unwrap()
        .fail_next_start(Fault::Refuse);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.input("Check the checkout totals.", cx);
        window.press("shift-enter", cx);
        window.input("Use the receipt.", cx);
    });
    app.hidden.update(|window, cx| {
        assert_eq!(
            app.state.read(cx).draft(&draft),
            "Check the checkout totals.\nUse the receipt."
        );
        window.press("enter", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let status = window.find("new-session-status");
        assert_eq!(status.label(), Some("Not sent"));
        assert_eq!(
            status.description(),
            Some("The example machine refused this request. Check the choices or try again.")
        );
        let state = app.state.read(cx);
        assert_eq!(
            state.draft(&draft),
            "Check the checkout totals.\nUse the receipt."
        );
        assert_ne!(window.find("new-session-machine").disabled(), Some(true));
        window.click("new-session-retry", cx);
    });
    app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        let part = state.tabs().active_part();
        let Tab::Session(key) = &part.tabs[1] else {
            panic!("expected session")
        };
        assert_eq!(key.machine, vps);
        assert_eq!(part.selected, 1);
        assert_eq!(part.tabs[0], Tab::Session(example::key(Scene::Login)));
        assert_eq!(part.tabs[2], Tab::Session(example::key(Scene::Translate)));
        assert_eq!(state.draft(&draft), "");
    });
}

/// Types a task and sends it.
fn send(app: &mut DesktopTest, text: &str) {
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.click("new-session-message", cx);
        window.input(text, cx);
        window.press("enter", cx);
    });
}

fn started(app: &mut DesktopTest) -> Key {
    app.hidden.update(|_, cx| {
        let Tab::Session(key) = app.state.read(cx).tabs().active_part().active() else {
            panic!("expected a session")
        };
        key.clone()
    })
}

#[test]
fn a_start_without_an_answer_is_held_until_the_news_shows_its_session() {
    const TASK: &str = "Check the original task.";
    let (draft, mut app) = open();
    let vps = example::key(Scene::Login);
    app.line(&vps, Line::Silent);
    send(&mut app, TASK);
    app.wait(Duration::from_secs(8));
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            app.state.read(cx).delivery(&draft),
            Some(&Delivery::NotSent(Failure::NoAnswer))
        );
        assert_eq!(
            window.find("new-session-status").label(),
            Some("Could not confirm the session")
        );
        assert_eq!(window.find("new-session-machine").disabled(), Some(true));
        window.input(" Extra text.", cx);
        window.press("enter", cx);
        assert_eq!(app.state.read(cx).draft(&draft), TASK);
    });
    app.line(&vps, Line::Up);
    let key = started(&mut app);
    app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        let sessions = state.machine(&key.machine).unwrap().sessions.values();
        assert_eq!(
            sessions
                .filter(|row| row.session.info.title == TASK)
                .count(),
            1
        );
        assert_eq!(state.draft(&draft), "");
        assert_eq!(state.delivery(&draft), Some(&Delivery::Sent));
    });
}

#[test]
fn the_new_session_buttons_leave_a_closed_unconfirmed_draft_in_the_list() {
    use essorun_core::api::NewSession;
    use essorun_desktop::memory::Attempt;

    let (id, mut memory) = memory();
    let draft = DraftKey::NewSession(id.clone());
    let tab = Tab::NewSession(id);
    let text = "Keep the first task.";
    memory.put_draft(Draft {
        key: draft.clone(),
        text: text.into(),
        attempt: Some(Attempt::Start {
            machine: example::key(Scene::Login).machine,
            request: NewSession {
                permission: None,
                files: Vec::new(),
                new_worktree: true,
                id: Id::random(),
                project: "shop".into(),
                agent: "codex".into(),
                message: text.into(),
                settings: Default::default(),
            },
        }),
        not_sent: false,
        files: Vec::new(),
        queue: false,
    });
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., memory, false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.press("cmd-w", cx);
    });
    for button in [None, Some("add-tab"), Some("new")] {
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            if let Some(button) = button {
                window.click(button, cx);
            } else {
                window.press("cmd-n", cx);
            }
        });
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            let state = app.state.read(cx);
            let Tab::NewSession(id) = state.tabs().active_part().active() else {
                panic!("an empty new session");
            };
            assert!(state.draft(&DraftKey::NewSession(id.clone())).is_empty());
            assert_ne!(state.tabs().active_part().active(), &tab);
            window.press("cmd-w", cx);
        });
    }
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let row = format!("unsent-{}", tab.element_name());
        assert!(
            window
                .find(row.clone())
                .description()
                .unwrap()
                .contains("Could not confirm")
        );
        window.click(row, cx);
    });
    app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        assert_eq!(state.tabs().active_part().active(), &tab);
        assert_eq!(state.draft(&draft), text);
    });
}

#[test]
fn a_start_that_never_left_can_go_to_the_other_machine() {
    let (draft, mut app) = open();
    let vps = MachineId("vps".into());
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.input("Check the totals.", cx);
        window.press("enter", cx);
        app.example.machine(&vps).unwrap().set_line(Line::Down);
    });
    app.wait(Duration::from_secs(8));
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let status = window.find("new-session-status");
        assert_eq!(status.label(), Some("Not sent"));
        assert_eq!(
            status.description(),
            Some(
                "The machine is offline. VPS is offline or asleep. Check the choices or try again."
            )
        );
        assert_eq!(window.find("new-session-machine").label(), Some("Mac"));
        window.input(" Now.", cx);
    });
    app.hidden.update(|window, cx| {
        assert_eq!(app.state.read(cx).draft(&draft), "Check the totals. Now.");
        window.press("enter", cx);
    });
    let key = started(&mut app);
    assert_eq!(key.machine, MachineId("mac".into()));
}

fn choose_claude(app: &mut DesktopTest) {
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.click("new-session-agent", cx);
        window.click("new-agent-claude-code", cx);
    });
}

fn model(app: &mut DesktopTest) -> String {
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.find("new-session-model").label().unwrap().to_owned()
    })
}

#[test]
fn a_task_does_not_wait_for_the_models_when_nothing_was_chosen() {
    let (_, mut app) = open();
    choose_claude(&mut app);
    assert_eq!(model(&mut app), "Loading models…");
    send(&mut app, "Check the totals.");
    let key = started(&mut app);
    app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        assert_eq!(
            state.session(&key).unwrap().session.info.agent,
            "claude-code"
        );
        assert!(state.memory().agent_settings["claude-code"].is_empty());
    });
}

#[test]
fn a_chosen_model_is_checked_before_the_task_is_sent() {
    let (id, mut memory) = memory();
    let chosen = [(MODEL.to_owned(), "sonnet-5".to_owned())].into();
    memory.agent_settings.insert("claude-code".into(), chosen);
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., memory, false);
    choose_claude(&mut app);
    send(&mut app, "Check the totals.");
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("new-session-status").label(),
            Some("Checking your model…")
        );
        assert_eq!(app.state.read(cx).delivery(&DraftKey::NewSession(id)), None);
    });
    app.advance(example::VISIT);
    assert_eq!(model(&mut app), "Sonnet 5, High");
    send(&mut app, "");
    let key = started(&mut app);
    app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        assert_eq!(
            state.session(&key).unwrap().session.info.settings[MODEL],
            "sonnet-5"
        );
    });
}

const SIGN_IN_REFUSAL: &str = "you are not signed in to this agent on this machine. Sign in with the agent's own program first";
const TASK_TO_KEEP: &str = "Keep this task until I send it.";

fn signed_out_codex(machine: &MachineId, width: f32, remembered: bool) -> (DraftKey, DesktopTest) {
    let (id, mut memory) = memory();
    memory.new_session_choices.insert(
        id.clone(),
        NewSessionChoices {
            machine: Some(machine.clone()),
            agent: Some("claude-code".into()),
            ..Default::default()
        },
    );
    if remembered {
        memory.agent_settings.insert(
            "codex".into(),
            [(MODEL.into(), "gpt-6.3-astra".into())].into(),
        );
    }
    let mut app = DesktopTest::open(Theme::Dark, width, 420., memory, false);
    app.example
        .machine(machine)
        .unwrap()
        .set_settings_problem("codex", Some(Problem::other(SIGN_IN_REFUSAL)));
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.click("new-session-agent", cx);
        window.click("new-agent-codex", cx);
    });
    app.advance(example::VISIT);
    (DraftKey::NewSession(id), app)
}

fn task_is_kept(app: &mut DesktopTest, draft: &DraftKey) {
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let state = app.state.read(cx);
        assert_eq!(state.draft(draft), TASK_TO_KEEP);
        assert_eq!(state.delivery(draft), None);
        assert_eq!(window.find_by_label("Start session").disabled(), Some(true));
    });
}

#[test]
fn signed_out_without_a_model_can_copy_and_retry_until_settings_arrive() {
    let mac = MachineId("mac".into());
    let (draft, mut app) = signed_out_codex(&mac, 1440., false);
    send(&mut app, TASK_TO_KEEP);
    task_is_kept(&mut app, &draft);
    app.hidden.update(|window, cx| {
        assert_eq!(
            window.find("new-session-sign-in").label(),
            Some("Codex is not signed in on this Mac. Sign in, then try again:")
        );
        window.click("send-message", cx);
        window.click("copy", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some("codex login")
        );
        window.click("new-session-retry-settings", cx);
        assert_eq!(
            window.find("new-session-retry-settings").label(),
            Some("Trying again…")
        );
    });
    task_is_kept(&mut app, &draft);
    app.advance(example::VISIT);
    task_is_kept(&mut app, &draft);
    app.hidden.update(|window, cx| {
        assert_eq!(
            window.find("new-session-retry-settings").label(),
            Some("Try again")
        );
        window.click("new-session-retry-settings", cx);
    });
    app.example
        .machine(&mac)
        .unwrap()
        .set_settings_problem("codex", None);
    task_is_kept(&mut app, &draft);
    app.advance(example::VISIT);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-session-sign-in").is_none());
        assert_ne!(window.find_by_label("Start session").disabled(), Some(true));
        assert_eq!(app.state.read(cx).draft(&draft), TASK_TO_KEEP);
        assert_eq!(app.state.read(cx).delivery(&draft), None);
        window.click("send-message", cx);
    });
    let key = started(&mut app);
    assert_eq!(key.machine, mac);
    assert_eq!(app.example.user_messages()[&key], [TASK_TO_KEEP]);
}

#[test]
fn a_remembered_model_stays_blocked_in_a_narrow_part_and_the_agent_can_change() {
    let vps = MachineId("vps".into());
    let (draft, mut app) = signed_out_codex(&vps, 544., true);
    send(&mut app, TASK_TO_KEEP);
    task_is_kept(&mut app, &draft);
    app.hidden.update(|window, cx| {
        assert_eq!(
            window.find("new-session-sign-in").label(),
            Some("Codex is not signed in on VPS. Sign in there, then try again:")
        );
        let page = window.find("new-session-page").bounds();
        let command = window.find("new-session-login-command");
        let retry = window.find("new-session-retry-settings");
        assert!(command.bounds().right() <= page.right());
        assert!(retry.bounds().top() >= command.bounds().bottom());
        for _ in 0..16 {
            if window.find("copy").focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find("copy").focused(), Some(true));
        window.press("space", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some("codex login")
        );
        window.press("tab", cx);
        assert_eq!(
            window.find("new-session-retry-settings").focused(),
            Some(true)
        );
        window.press("enter", cx);
        assert_eq!(
            window.find("new-session-retry-settings").label(),
            Some("Trying again…")
        );
    });
    task_is_kept(&mut app, &draft);
    choose_claude(&mut app);
    app.advance(example::VISIT);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-session-sign-in").is_none());
        let state = app.state.read(cx);
        assert_eq!(state.draft(&draft), TASK_TO_KEEP);
        assert_eq!(state.delivery(&draft), None);
        assert_ne!(window.find_by_label("Start session").disabled(), Some(true));
    });
    send(&mut app, "");
    let key = started(&mut app);
    app.hidden.update(|_, cx| {
        assert_eq!(
            app.state.read(cx).session(&key).unwrap().session.info.agent,
            "claude-code"
        );
    });
    assert_eq!(app.example.user_messages()[&key], [TASK_TO_KEEP]);
}

#[test]
fn slow_settings_leave_the_task_editable_and_machine_choices_available() {
    let (id, mut memory) = memory();
    memory.agent_settings.insert(
        "claude-code".into(),
        [(MODEL.into(), "sonnet-5".into())].into(),
    );
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., memory, false);
    let machine = example::key(Scene::Login).machine;
    app.example.machine(&machine).unwrap().delay_settings();
    choose_claude(&mut app);
    app.advance(Duration::from_secs(59));
    send(&mut app, "Write this while the agent is being checked.");
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let state = app.state.read(cx);
        let draft = DraftKey::NewSession(id);
        assert_eq!(
            state.draft(&draft),
            "Write this while the agent is being checked."
        );
        assert!(state.delivery(&draft).is_none());
        assert_eq!(
            window.find("new-session-status").label(),
            Some("Checking your model…")
        );
        window.click("new-session-machine", cx);
        assert!(window.try_find("new-session-machine-menu").is_some());
        window.press("escape", cx);
        window.click("new-session-agent", cx);
        assert!(window.try_find("new-session-agent-menu").is_some());
        window.press("escape", cx);
    });
    app.advance(Duration::from_secs(1));
    assert_eq!(model(&mut app), "Sonnet 5, High");
    send(&mut app, "");
    let key = started(&mut app);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            app.state.read(cx).session(&key).unwrap().session.info.state,
            SessionState::Preparing
        );
        assert_eq!(
            window.find("busy-mark").label(),
            Some("Preparing the workspace…")
        );
    });
}

#[test]
fn unavailable_agents_give_their_full_reasons_without_disabling_writing() {
    let (draft, mut app) = open();
    let machine = example::key(Scene::Login).machine;
    let mut status = app.snapshot(&machine).status;
    let reason = "The connector could not open the agent. ".repeat(12);
    for agent in &mut status.agents {
        agent.problem = Some(reason.clone());
    }
    app.tell(&machine, Ok(essorun_desktop::daemon::News::Status(status)));
    send(&mut app, "Keep this draft.");
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("new-session-status").label(),
            Some("No agents available")
        );
        assert!(
            window
                .find("new-session-status")
                .description()
                .unwrap()
                .contains(reason.trim())
        );
        assert_eq!(app.state.read(cx).draft(&draft), "Keep this draft.");
        window.click("new-session-agent", cx);
        let codex = window.find("new-agent-codex");
        assert_eq!(codex.disabled(), Some(true));
        assert_eq!(codex.description(), Some(reason.as_str()));
    });
}
#[test]
fn the_models_are_asked_for_again_after_a_new_connection() {
    let (_, mut app) = open();
    let vps = example::key(Scene::Login);
    choose_claude(&mut app);
    app.line(&vps, Line::Down);
    app.line(&vps, Line::Up);
    assert_eq!(model(&mut app), "Loading models…");
    app.advance(example::VISIT);
    assert_eq!(model(&mut app), "Opus 5.6, High");
}

#[test]
fn closing_a_draft_keeps_it_and_each_new_tab_has_its_own_text() {
    let (first, mut app) = open();
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.input("First draft", cx);
    });
    app.hidden.update(|window, cx| {
        window.press("cmd-n", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.input("Second draft", cx);
    });
    let saved = app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        let Tab::NewSession(id) = state.tabs().active_part().active() else {
            panic!("expected draft")
        };
        let second = DraftKey::NewSession(id.clone());
        assert_ne!(first, second);
        assert_eq!(state.draft(&first), "First draft");
        assert_eq!(state.draft(&second), "Second draft");
        state.memory().clone()
    });
    drop(app);
    let folder = tempfile::tempdir().unwrap();
    let disk = Disk::new(folder.path().join("preferences"));
    disk.write(&saved).unwrap();
    let saved = disk.read().unwrap().unwrap();
    let mut app = DesktopTest::open(Theme::Light, 1440., 900., saved, false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.press("cmd-w", cx);
    });
    app.hidden.update(|window, cx| {
        window.press("cmd-n", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.input(" is back.", cx);
    });
    app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        let Tab::NewSession(id) = state.tabs().active_part().active() else {
            panic!("expected draft")
        };
        assert_eq!(
            state.draft(&DraftKey::NewSession(id.clone())),
            "Second draft is back."
        );
        assert_eq!(state.draft(&first), "First draft");
    });
}

#[test]
fn both_rows_and_a_menu_are_reachable_in_the_smallest_part() {
    let (_, memory) = memory();
    let mut app = DesktopTest::open(Theme::Light, 544., 194., memory, false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let project = window.find("new-session-project").bounds();
        let agent = window.find("new-session-agent").bounds();
        assert!(agent.top() >= project.bottom());
        assert!(window.find("new-session-message").bounds().size.width <= px(280.));
    });
    for _ in 0..8 {
        let focused = app.hidden.update(|window, cx| {
            if window.find("new-session-model").focused() == Some(true) {
                return true;
            }
            window.press("tab", cx);
            false
        });
        if focused {
            break;
        }
    }
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let model = window.find("new-session-model");
        assert_eq!(model.focused(), Some(true));
        assert!(model.bounds().bottom() <= px(194.), "{:?}", model.bounds());
        window.press("space", cx);
        assert_eq!(
            window.find("new-session-model-menu").role(),
            Some(Role::Menu)
        );
    });
}

#[test]
fn the_machine_symbol_follows_its_name_with_another_id() {
    use essorun_blocks::look::Icon;

    let mac = Machine::new(MachineId("desk".into()), "Desk Mac".into());
    let server = Machine::new(MachineId("mac".into()), "Server".into());
    assert_eq!(super::machine_icon(Some(&mac)), Icon::Laptop);
    assert_eq!(super::machine_icon(Some(&server)), Icon::Server);
}

#[test]
fn unavailable_choices_fall_back_to_the_first_usable_offer() {
    let mut vps = Machine::new(MachineId("vps".into()), "VPS".into());
    let mut mac = Machine::new(MachineId("mac".into()), "Mac".into());
    vps.connected = true;
    assert_eq!(
        machine_for(&[&vps, &mac], Some(&mac.id)).unwrap().id,
        vps.id
    );
    mac.connected = true;
    assert_eq!(
        machine_for(&[&vps, &mac], Some(&mac.id)).unwrap().id,
        mac.id
    );

    let agents = [
        AgentStatus {
            permissions: Vec::new(),
            id: "codex".into(),
            name: "Codex".into(),
            problem: Some("Sign in first.".into()),
        },
        AgentStatus {
            permissions: Vec::new(),
            id: "claude-code".into(),
            name: "Claude Code".into(),
            problem: None,
        },
    ];
    assert_eq!(agent_for(&agents, "codex").unwrap().id, "claude-code");

    let models = Setting {
        id: MODEL.into(),
        name: "Model".into(),
        category: None,
        current: "another".into(),
        choices: [("first", "First model"), ("another", "Another model")]
            .into_iter()
            .map(|(id, name)| Choice {
                id: id.into(),
                name: name.into(),
            })
            .collect(),
    };
    assert_eq!(select(&models, Some("missing")).name, "First model");
    assert_eq!(select(&models, None).name, "Another model");
}

#[test]
fn a_stopped_local_daemon_offers_reconnection_without_sending_the_draft() {
    let (id, mut memory) = memory();
    memory.new_projects.insert(id.clone(), "shop".into());
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., memory, false);
    let vps = MachineId("vps".into());
    let mac = example::key(Scene::Styles);
    app.tell(
        &vps,
        Ok(essorun_desktop::daemon::News::ProjectDeleted("shop".into())),
    );
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.click("new-session-message", cx);
        window.input("Keep this draft.", cx);
    });
    app.line(&mac, Line::Down);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let status = window.find("new-session-status");
        assert_eq!(
            status.description(),
            Some("Essorun is not running on this Mac.")
        );
        assert_eq!(
            window.find("new-session-reconnect").label(),
            Some("Try again")
        );
        window.click("new-session-reconnect", cx);
        assert_eq!(
            app.state.read(cx).draft(&DraftKey::NewSession(id)),
            "Keep this draft."
        );
    });
    assert!(
        app.example
            .user_messages()
            .values()
            .all(|messages| !messages.iter().any(|text| text == "Keep this draft."))
    );
}
