mod queue;
mod speed;

use super::{
    ConversationPage, Page as _,
    command::{Input, StepText, distinct_output, unfence},
    markdown::web_address,
    questions::choice_cards,
};
use crate::{
    app,
    testing::{DesktopTest, picture_of, show_sign_in_problem, wait_for_answers},
};
use essorun_blocks::{look::Theme, testing::Hidden};
use essorun_core::{
    api::{
        AnswerChoice, FileInfo, FileKind, Item, PlanStep, Problem, SessionState, ToolState,
        ToolStep,
    },
    id::Id,
};
use essorun_desktop::{
    clock::Clock,
    conversation::{Question, Turn},
    daemon::{Failure, Key, News},
    example::{self, Fault, Line, Scene},
    memory::DraftKey,
    state::{AppState, Delivery, MODEL, Operation, REASONING},
    tabs::{Axis, Place, Tab, Tabs},
};
use gpui_kit::{
    App, AppContext as _, MouseButton, Role, ScrollDelta, Window, point, px, size,
    test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _},
};
use std::time::Duration;

fn conversation(key: &Key, width: f32, height: f32) -> DesktopTest {
    let mut memory = app::drawn_memory();
    memory.tabs = Tabs::single(vec![Tab::Session(key.clone())], 0);
    DesktopTest::open(Theme::Dark, width, height, memory, false)
}

const START_NOTICE: &str =
    "This project has no remote, so the session starts from the branch \"main\" on this machine.";

#[test]
fn a_notice_leaves_space_before_an_answer_or_a_failed_start() {
    for failed in [false, true] {
        let key = Key {
            machine: example::key(Scene::Styles).machine,
            ..example::key(Scene::SignIn)
        };
        let mut talk = Talk::open(example::key(Scene::Styles));
        talk.app
            .example
            .machine(&key.machine)
            .unwrap()
            .show_sign_in_problem();
        let state = talk.app.state.clone();
        talk.frame(|_, cx| {
            state.update(cx, |state, cx| {
                state.open_tab(Tab::Session(key.clone()), Place::Current, cx)
            });
        });
        talk.key = key;
        let last = if failed {
            Item::State {
                state: SessionState::Failed,
                reason: Some("You are not signed in to this agent on this machine. Sign in with the agent's own program first. The message \"Test it\" was not sent and still waits. It goes to the agent before your next one. Continue to send it now, or cancel to drop it.".into()),
            }
        } else {
            Item::Text {
                text: "The project tests passed.".into(),
            }
        };
        talk.add([
            Item::User {
                text: "Test it".into(),
                files: Vec::new(),
            },
            Item::State {
                state: SessionState::Working,
                reason: None,
            },
            Item::Notice {
                text: START_NOTICE.into(),
            },
            last,
        ]);
        talk.frame(|window, _| {
            let notice = window.find("turn-notice");
            let next = window.find(if failed {
                "agent-start-problem"
            } else {
                "answer"
            });
            let top = next.bounds().top();
            let row = (0..10_usize)
                .filter_map(|index| window.try_find(("row", index)))
                .map(|row| row.bounds())
                .find(|row| row.top() <= top && top < row.bottom())
                .expect("the row after the notice");
            let padding = top - row.top();
            assert!((padding - px(8.)).abs() <= px(1.), "{padding}");
            assert!(top - notice.bounds().bottom() >= px(7.));
            if failed {
                assert_eq!(
                    window
                        .within("agent-start-problem")
                        .find("question")
                        .value(),
                    Some("Codex is not signed in on this Mac. Sign in, then try again:")
                );
            }
        });
    }
}

#[test]
fn elapsed_seconds_update_in_the_busy_line() {
    let mut talk = Talk::open(session(8));
    talk.add([
        Item::User {
            text: "Test it".into(),
            files: Vec::new(),
        },
        Item::State {
            state: SessionState::Working,
            reason: None,
        },
    ]);
    talk.app.advance(Duration::from_secs(12));
    talk.frame(|window, _| {
        assert_eq!(window.find("busy-mark").label(), Some("Working for 12 s"));
    });
    talk.rest("The tests passed.");
    talk.frame(|window, _| {
        assert!(window.try_find("busy-mark").is_none());
        assert_eq!(
            window.find_by_label("Steps. Worked for 12 s").role(),
            Some(Role::Button)
        );
    });
}

#[test]
fn failed_start_uses_the_conversation_width_and_retry_sends_the_existing_message() {
    let mut talk = Talk::open(example::key(Scene::Login));
    talk.key = example::key(Scene::SignIn);
    show_sign_in_problem(&mut talk.app);
    let state = talk.app.state.clone();
    let key = talk.key.clone();
    talk.frame(|window, cx| {
        let card = window.find("agent-start-problem");
        assert_eq!(card.label(), Some("Codex could not start"));
        assert_eq!(
            window
                .within("agent-start-problem")
                .find("question")
                .value(),
            Some("Codex is not signed in on VPS. Sign in there, then try again:")
        );
        let bounds = card.bounds();
        for (actual, drawn) in [
            (bounds.left(), 497.),
            (bounds.top(), 131.),
            (bounds.size.width, 710.),
            (bounds.size.height, 102.),
        ] {
            assert!(
                (actual - px(drawn)).abs() <= px(1.),
                "{actual} is not {drawn}"
            );
        }
        assert!(window.try_find("problem-command").is_some());
        assert!(
            window
                .try_find("need-session-vps-0000000000000090")
                .is_some()
        );
        assert_eq!(window.find("retry").role(), Some(Role::Button));
        for _ in 0..40 {
            if window.find("retry").focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find("retry").focused(), Some(true));
        window.press("space", cx);
    });
    talk.frame(|window, cx| {
        assert!(window.try_find("agent-start-problem").is_none());
        assert!(
            window
                .try_find("need-session-vps-0000000000000090")
                .is_none()
        );
        assert_eq!(
            state.read(cx).session(&key).unwrap().session.info.state,
            SessionState::Working
        );
        let history = &state.read(cx).conversation(&key).unwrap().history;
        assert_eq!(
            history
                .turns
                .iter()
                .filter(|turn| matches!(turn, Turn::User { .. }))
                .count(),
            1
        );
    });
}

#[test]
fn starting_with_another_agent_keeps_the_old_message_and_starts_once() {
    let mut app = DesktopTest::open(Theme::Dark, 544., 720., app::drawn_memory(), false);
    show_sign_in_problem(&mut app);
    let key = example::key(Scene::SignIn);
    let count = app.hidden.update(|_, cx| {
        app.state
            .read(cx)
            .machine(&key.machine)
            .unwrap()
            .sessions
            .len()
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let card = window.find("agent-start-problem").bounds();
        let other = window.find("start-with-agent");
        assert_eq!(other.label(), Some("Start with Claude Code"));
        assert!(other.bounds().left() >= card.left());
        assert!(window.find("retry").bounds().right() <= card.right());
        window.double_click("start-with-agent", cx);
    });
    app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        let Tab::Session(other) = state.tabs().active_part().active() else {
            panic!("a new session")
        };
        assert_ne!(&key, other);
        assert_eq!(key.machine, other.machine);
        assert_eq!(
            state.session(other).unwrap().session.info.agent,
            "claude-code"
        );
        assert_eq!(
            state.machine(&key.machine).unwrap().sessions.len(),
            count + 1
        );
        assert!(state.start_problem(&key).is_some());
        assert_eq!(
            app.example.user_messages().get(other),
            Some(&vec![example::DRAWN_DRAFT.into()])
        );
    });
}

#[test]
fn a_refused_alternate_start_keeps_the_message_in_the_new_page() {
    let mut app = DesktopTest::open(
        Theme::Dark,
        app::WIDTH,
        app::HEIGHT,
        app::drawn_memory(),
        false,
    );
    show_sign_in_problem(&mut app);
    let key = example::key(Scene::SignIn);
    app.example
        .machine(&key.machine)
        .unwrap()
        .fail_next_start(example::Fault::Refuse);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.click("start-with-agent", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let state = app.state.read(cx);
        let Tab::NewSession(id) = state.tabs().active_part().active() else {
            panic!("a draft")
        };
        assert_eq!(
            state.draft(&DraftKey::NewSession(id.clone())),
            example::DRAWN_DRAFT
        );
        assert!(state.start_problem(&key).is_some());
        assert_eq!(window.find("new-session-status").label(), Some("Not sent"));
    });
}

#[test]
fn news_can_change_the_title_archive_flag_and_unknown_mode_of_an_open_page() {
    let mut talk = Talk::open(example::key(Scene::Login));
    let key = talk.key.clone();
    let mut row = talk
        .app
        .snapshot(&key.machine)
        .sessions
        .into_iter()
        .find(|row| row.info.id == key.id)
        .unwrap();
    row.info.title = "Renamed in the terminal".into();
    row.info.archived = true;
    row.mode = None;
    talk.app.tell(&key.machine, Ok(News::Session(row)));
    talk.frame(|window, _| {
        assert!(window.try_find("permission-mode").is_none());
        assert_eq!(
            window.find("conversation-status").label(),
            Some("This session is archived. Sending a message brings it back.")
        );
        assert_eq!(
            window.find_by_label("Renamed in the terminal").role(),
            Some(Role::Tab)
        );
        assert!(
            window.find("machine").bounds().right()
                <= window.find("conversation-model").bounds().left()
        );
    });
}

fn session(number: u32) -> Key {
    Key {
        id: Id::try_from(format!("{number:016}")).unwrap(),
        ..example::key(Scene::Login)
    }
}

fn step(id: &str) -> ToolStep {
    ToolStep {
        id: id.into(),
        ..ToolStep::default()
    }
}

fn yes_or_no() -> Vec<AnswerChoice> {
    let choice = |id: &str, name: &str, allows| AnswerChoice {
        id: id.into(),
        name: name.into(),
        allows,
    };
    vec![choice("yes", "Allow", true), choice("no", "Refuse", false)]
}

/// A page with one session, driven like a user would.
struct Talk {
    app: DesktopTest,
    key: Key,
}

impl Talk {
    fn open(key: Key) -> Self {
        let mut talk = Self {
            app: conversation(&key, app::WIDTH, app::HEIGHT),
            key,
        };
        talk.frame(|_, _| {});
        talk
    }

    /// What was typed or opened reaches the page only after an update.
    fn frame<R>(&mut self, action: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        let result = self.app.hidden.update(action);
        self.app.hidden.update(|window, cx| window.render_frame(cx));
        result
    }

    /// Long enough for a card or a dialog to accept a click.
    fn wait(&mut self) {
        let clock = self.app.hidden.cx.background_executor().clone();
        clock.advance_clock(Duration::from_millis(550));
        self.frame(|_, _| {});
    }

    fn add(&mut self, items: impl IntoIterator<Item = Item>) {
        let machine = self.app.example.machine(&self.key.machine).unwrap();
        for item in items {
            machine.add_entry(&self.key.id, item);
        }
        self.frame(|_, _| {});
    }

    fn rest(&mut self, reason: &str) {
        self.add([Item::State {
            state: SessionState::Ready,
            reason: Some(reason.into()),
        }]);
    }

    fn click(&mut self, id: &'static str) {
        self.frame(|window, cx| window.click(id, cx));
    }

    fn shows(&mut self, id: &'static str) -> bool {
        self.frame(|window, _| window.try_find(id).is_some())
    }

    fn questions(&mut self) -> Vec<(u64, Option<Option<String>>)> {
        let (state, key) = (self.app.state.clone(), self.key.clone());
        self.frame(move |_, cx| {
            let turns = &state.read(cx).conversation(&key).unwrap().history.turns;
            let agents = turns.iter().filter_map(|turn| match turn {
                Turn::Agent(turn) => Some(&turn.questions),
                Turn::User { .. } => None,
            });
            let all = agents.flatten();
            all.map(|ask: &Question| (ask.number, ask.answer.clone()))
                .collect()
        })
    }

    /// How often this message is in the history.
    fn said(&mut self, words: &str) -> usize {
        let (state, key) = (self.app.state.clone(), self.key.clone());
        self.frame(move |_, cx| {
            let turns = &state.read(cx).conversation(&key).unwrap().history.turns;
            turns
                .iter()
                .filter(|turn| matches!(turn, Turn::User { text, .. } if text == words))
                .count()
        })
    }
}

#[test]
fn web_links_have_an_http_address_and_other_targets_stay_inactive() {
    for address in ["https://example.com/bug", "HTTP://example.com:8080/?q=1"] {
        assert!(web_address(address));
    }
    for address in [
        "/tmp/test",
        "file:///tmp/test",
        "mailto:a@b",
        "javascript:alert(1)",
        "//example.com",
        "https:///test",
        "https://a\\b",
        "https://a\nb",
    ] {
        assert!(!web_address(address));
    }
}

#[test]
fn one_card_has_the_first_choice_of_each_kind_whatever_their_ids_are() {
    let mut choices = yes_or_no();
    choices.push(AnswerChoice {
        id: "never".into(),
        name: "Never".into(),
        allows: false,
    });
    let cards = choice_cards(&choices);
    assert_eq!(
        cards,
        [
            (Some(&choices[1]), Some(&choices[0])),
            (Some(&choices[2]), None)
        ]
    );
}

#[test]
fn the_drawing_places_the_turns_and_the_composer_and_disables_future_tools() {
    let mut talk = Talk::open(example::key(Scene::Login));
    let number = talk.questions()[0].0;
    talk.frame(|window, _| {
        let near = |place: gpui_kit::Pixels, drawn: f32| {
            assert!(
                (place - px(drawn)).abs() <= px(1.),
                "{place} is not {drawn}"
            );
        };
        let composer = window.find("conversation-composer").bounds();
        near(composer.top(), 800.);
        near(composer.left(), 481.);
        near(window.find("machine").bounds().left(), 511.);
        near(window.find("permission-mode").bounds().left(), 566.5);
        near(window.find("conversation-model").bounds().right(), 1193.5);
        let row = |index: usize| window.find(("row", index)).bounds();
        near(row(0).left(), 497.);
        near(row(0).right(), 1207.);
        let bubble = window.within(("row", 0_usize)).find("message-bubble");
        near(bubble.bounds().top(), 84.);
        near(bubble.bounds().right(), 1207.);
        near(bubble.bounds().size.height, 34.);
        let summary = window.within(("row", 1_usize)).find("agent-line").bounds();
        near(summary.top(), 132.);
        near(summary.left(), 497.);
        let answer = window.within(("row", 2_usize)).find("answer").bounds();
        near(answer.top(), 155.);
        near(answer.left(), 497.);
        near(answer.size.width, 710.);
        near(
            window
                .within(("row", 3_usize))
                .find("message-bubble")
                .bounds()
                .top()
                - answer.bottom(),
            13.,
        );
        let card = window.find(format!("permission-{number}-0")).bounds();
        near(card.left(), 497.);
        near(card.size.width, 710.);
        near(
            card.top()
                - window
                    .within(("row", 8_usize))
                    .find("answer")
                    .bounds()
                    .bottom(),
            13.,
        );
        let message = window.find_by_label("Message");
        assert_eq!(message.placeholder(), Some("Write to Codex"));
        assert_ne!(
            window.find_by_label("Changed files, 4").disabled(),
            Some(true)
        );
        for label in ["Terminal", "Workspace access"] {
            assert_eq!(window.find_by_label(label).disabled(), Some(true));
        }
    });
}

const LONG_MACHINE: &str = "Virtual private server for the whole development team";
const LONG_MODEL: &str = "An agent model with a longer name";
/// The place for the mouse on both sides of a button that shows only its icon.
const AIR: f32 = 6.;

fn composer_part(width: f32, machine: &str, model: &str, mode: &str) -> Talk {
    let key = example::key(Scene::Login);
    let memory = app::drawn_memory();
    let clock = Clock::manual(example::now(), jiff::tz::TimeZone::UTC);
    let example = example::Example::new(clock.clone(), Default::default());
    let mut connections = example.connections();
    connections
        .iter_mut()
        .find(|row| row.0 == key.machine)
        .unwrap()
        .1 = machine.into();
    let mut state = None;
    let hidden = Hidden::layout(Theme::Dark, width, app::HEIGHT, |window, cx| {
        let entity = cx.new(|cx| AppState::new(clock, memory, None, connections, cx));
        state = Some(entity.clone());
        cx.new(|cx| ConversationPage::new(entity, key.clone(), window, cx))
            .into()
    });
    let mut app = DesktopTest {
        hidden,
        state: state.unwrap(),
        example,
    };
    app.advance(example::VISIT);
    let mut snapshot = app.snapshot(&key.machine);
    let session = snapshot
        .sessions
        .iter_mut()
        .find(|row| row.info.id == key.id)
        .unwrap();
    session.mode = Some(mode.into());
    session.info.settings.insert(MODEL.into(), model.into());
    session
        .info
        .settings
        .insert(REASONING.into(), "High".into());
    app.tell(&key.machine, Ok(News::Snapshot(snapshot)));
    let mut talk = Talk { app, key };
    talk.frame(|_, _| {});
    talk
}

#[test]
fn the_options_always_share_one_row_and_the_message_box_stays_level() {
    for (machine, model) in [("VPS", "GPT-6.3-Astra"), (LONG_MACHINE, LONG_MODEL)] {
        let mut wide_message = None;
        for width in [1440., 400., 399., 280.] {
            let mut talk = composer_part(width, machine, model, "Workspace access");
            talk.frame(|window, _| {
                assert_eq!(
                    window.find("conversation-page").bounds().size.width,
                    px(width)
                );
                let message = window.find("message-box").bounds();
                let position = (message.top(), message.size.height);
                assert_eq!(*wide_message.get_or_insert(position), position, "{width}");

                let row = window.find("conversation-options").bounds();
                let machine = window.find("machine").bounds();
                let mode = window.find_by_label("Workspace access");
                let model = window.find("conversation-model").bounds();
                assert_eq!(row.size.height, px(24.));
                for bounds in [machine, mode.bounds(), model] {
                    assert_eq!(bounds.top(), row.top(), "{width}");
                    assert_eq!(bounds.bottom(), row.bottom(), "{width}");
                }
                let air = px(if width < 400. { AIR } else { 0. });
                assert!(
                    model.left() - mode.bounds().right() + air >= px(12.),
                    "{width}"
                );
                assert_eq!(mode.role(), Some(Role::Button));
                assert_eq!(mode.disabled(), Some(true));
                let mode_contents = window.within("permission-mode");
                assert_eq!(mode_contents.try_find("row-label").is_none(), width < 400.);
                if width < 400. {
                    assert_eq!(mode.bounds().size.width, px(7. + 2. * AIR));
                }
            });
        }
    }
}

#[test]
fn narrow_parts_cut_the_machine_then_the_model_and_keep_the_yolo_lock() {
    let mut full = composer_part(1440., LONG_MACHINE, LONG_MODEL, "YOLO");
    let widths = |window: &mut Window, _: &mut App| {
        let machine = window
            .within("machine")
            .find("row-label")
            .bounds()
            .size
            .width;
        let model = window.within("conversation-model");
        let label = model.find("row-label").bounds().size.width;
        let detail = model.find("row-detail").bounds().size.width;
        (machine, label, detail)
    };
    let (machine, model, effort) = full.frame(widths);

    let mut narrow = composer_part(399., LONG_MACHINE, LONG_MODEL, "YOLO");
    let (less_machine, same_model, same_effort) = narrow.frame(widths);
    assert!(less_machine < machine);
    assert_eq!(same_model, model);
    assert_eq!(same_effort, effort);

    let mut smallest = composer_part(280., LONG_MACHINE, LONG_MODEL, "YOLO");
    let (machine_prefix, less_model, same_effort) = smallest.frame(widths);
    assert!((px(26.)..=px(36.)).contains(&machine_prefix));
    assert!(less_model > px(0.) && less_model < model);
    assert_eq!(same_effort, effort);
    smallest.frame(|window, cx| {
        let lock = window.find_by_label("YOLO");
        let model = window.find("conversation-model").bounds();
        assert_eq!(lock.role(), Some(Role::Button));
        assert_eq!(lock.disabled(), Some(true));
        assert!((lock.bounds().size.width - px(9.92 + 2. * AIR)).abs() <= px(0.5));
        assert!(model.left() - lock.bounds().right() + px(AIR) >= px(12.));
        window.hover("permission-mode", cx);
    });
    smallest.app.wait(Duration::from_secs(1));
    smallest.frame(|window, _| {
        assert_eq!(window.find("text-tooltip").label(), Some("YOLO"));
    });
    smallest.click("permission-mode");
    assert!(!smallest.shows("model-menu"));
    smallest.click("conversation-model");
    assert!(smallest.shows("model-menu"));
    smallest.frame(|window, cx| window.press("escape", cx));
    assert!(!smallest.shows("model-menu"));

    let key = smallest.key.clone();
    let mut snapshot = smallest.app.snapshot(&key.machine);
    let session = snapshot
        .sessions
        .iter_mut()
        .find(|row| row.info.id == key.id)
        .unwrap();
    session
        .info
        .settings
        .insert(MODEL.into(), LONG_MODEL.into());
    session
        .info
        .settings
        .insert(REASONING.into(), LONG_MODEL.repeat(2));
    smallest
        .app
        .tell(&key.machine, Ok(News::Snapshot(snapshot)));
    let (same_machine, shortest_model, long_effort) = smallest.frame(widths);
    assert!(same_machine <= machine_prefix + px(3.));
    assert!(shortest_model >= px(12.) && shortest_model < less_model);
    assert!(long_effort > effort);
}

#[test]
fn the_header_shortens_the_tools_then_the_branch_to_keep_the_project() {
    let key = example::key(Scene::Login);
    let mut app = conversation(&key, 1440., 900.);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let project = window.find("conversation-project").bounds();
        let branch = window.find("conversation-branch").bounds();
        let terminal = window.find_by_label("Terminal").bounds();
        let files = window.find_by_label("Changed files, 4").bounds();
        for (place, drawn) in [
            (project.left(), 280.),
            (branch.left(), 337.69),
            (terminal.top(), 40.),
            (files.left(), 1309.39),
            (files.right(), 1430.68),
        ] {
            assert!((place - px(drawn)).abs() <= px(1.), "{place} vs {drawn}");
        }
        assert_eq!(terminal.left(), px(1222.));
        window.click("hide-list", cx);
    });

    let mut row = app
        .snapshot(&key.machine)
        .sessions
        .into_iter()
        .find(|row| row.info.id == key.id)
        .unwrap();
    let project = "shop-web-checkout-service";
    let branch = "fix-checkout-session-for-customers-with-long-addresses";
    row.info.project = project.into();
    row.info.branch = branch.into();
    app.tell(&key.machine, Ok(News::Session(row.clone())));

    let (project_width, branch_width) = app.hidden.update(|window, cx| {
        window.render_frame(cx);
        (
            window.find("conversation-project").bounds().size.width,
            window.find("conversation-branch").bounds().size.width,
        )
    });
    for width in [400., 280.] {
        app.hidden.update(|window, cx| {
            window.resize(size(px(width), px(900.)));
            window.bounds_changed(cx);
            window.render_frame(cx);
        });
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            let header = window.find("conversation-header").bounds();
            let name = window.find_by_label(project).bounds();
            let terminal = window.find_by_label("Terminal");
            let files = window.find_by_label("Changed files, 4");
            assert_eq!(header.size.width, px(width));
            assert_eq!(name.size.width, project_width);
            assert!(terminal.bounds().size.width < px(32.));
            assert!(files.bounds().size.width < px(45.));
            assert_eq!(terminal.disabled(), Some(true));
            assert_ne!(files.disabled(), Some(true));
            assert!(name.right() < terminal.bounds().left());
            assert_eq!(files.bounds().right(), header.right() - px(10.));
            if width == 400. {
                let shortened = window.find_by_label(branch).bounds();
                assert!(shortened.size.width >= px(40.));
                assert!(shortened.size.width < branch_width);
                assert!(shortened.right() < terminal.bounds().left());
            } else {
                assert!(window.try_find("conversation-branch").is_none());
            }
        });
    }

    row.info.project = "shop".into();
    app.tell(&key.machine, Ok(News::Session(row)));
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let shortened = window.find_by_label(branch).bounds();
        assert!(shortened.size.width >= px(40.));
        assert!(shortened.size.width < branch_width);
    });
}

#[test]
fn return_keeps_a_draft_during_work_and_sends_only_when_pressed_again() {
    let mut talk = Talk::open(example::key(Scene::Translate));
    let words = "Check the wording.\nKeep it polite.\nUse short sentences.";
    let draft = DraftKey::Session(talk.key.clone());
    let state = talk.app.state.clone();
    talk.wait();
    talk.click("message-box");
    talk.frame(|window, cx| window.input("Check the wording.", cx));
    talk.frame(|window, cx| window.press("shift-enter", cx));
    talk.frame(|window, cx| window.input("Keep it polite.", cx));
    talk.frame(|window, cx| {
        window.press("alt-enter", cx);
        window.input("Use short sentences.", cx);
    });
    talk.frame(|window, cx| {
        assert_eq!(window.find("send-message").label(), Some("Stop"));
        assert_eq!(state.read(cx).draft(&draft), words);
        assert_eq!(state.read(cx).delivery(&draft), None);
        window.press("enter", cx);
    });
    talk.frame(|window, cx| {
        assert_eq!(state.read(cx).draft(&draft), words);
        assert_eq!(state.read(cx).delivery(&draft), None);
        assert_eq!(window.find("send-message").label(), Some("Stop"));
    });
    talk.click("send-message");
    assert_eq!(talk.said(words), 0);
    talk.click("message-box");
    talk.frame(|window, cx| window.press("enter", cx));
    assert_eq!(talk.said(words), 1);
    talk.frame(|_, cx| assert_eq!(state.read(cx).draft(&draft), ""));
}

#[test]
fn a_press_cannot_cross_between_send_and_stop() {
    let mut talk = Talk::open(session(8));
    talk.rest("The tests passed.");
    talk.wait();
    talk.click("message-box");
    talk.frame(|window, cx| window.input("Check the wording.", cx));
    let bounds = talk.frame(|window, cx| {
        let button = window.find("send-message");
        assert_eq!(button.label(), Some("Send"));
        let bounds = button.bounds();
        window.pointer_down(bounds.center(), MouseButton::Left, cx);
        bounds
    });
    talk.add([Item::State {
        state: SessionState::Working,
        reason: None,
    }]);
    talk.wait();
    talk.frame(|window, cx| {
        let button = window.find("send-message");
        assert_eq!(button.label(), Some("Stop"));
        assert_eq!(button.bounds(), bounds);
        window.pointer_up(bounds.center(), MouseButton::Left, cx);
    });
    talk.frame(|window, cx| {
        assert_eq!(window.find("send-message").label(), Some("Stop"));
        assert_eq!(window.find("send-message").focused(), Some(true));
        window.key_down("space", false, cx);
    });
    talk.rest("The tests passed again.");
    talk.wait();
    talk.frame(|window, cx| {
        assert_eq!(window.find("send-message").focused(), Some(true));
        window.key_down("space", true, cx);
        window.key_up("space", cx);
    });
    assert_eq!(talk.said("Check the wording."), 0);
    talk.frame(|window, cx| window.press("space", cx));
    assert_eq!(talk.said("Check the wording."), 1);
}

#[test]
fn the_composer_accepts_a_new_press_after_half_a_second_in_both_directions() {
    let mut talk = Talk::open(session(8));
    talk.rest("The tests passed.");
    talk.wait();
    talk.click("message-box");
    talk.frame(|window, cx| window.input("Check the wording.", cx));
    talk.click("send-message");
    talk.click("send-message");
    let operation = Operation::Stop(talk.key.clone());
    let state = talk.app.state.clone();
    talk.app.wait(Duration::from_millis(499));
    talk.click("send-message");
    talk.frame(|window, cx| {
        assert_eq!(window.find("send-message").label(), Some("Stop"));
        assert_eq!(state.read(cx).operation(&operation), None);
    });
    talk.app.wait(Duration::from_millis(1));
    talk.app
        .example
        .machine(&talk.key.machine)
        .unwrap()
        .stop_slowly(&talk.key.id, Duration::from_secs(2));
    talk.click("message-box");
    talk.frame(|window, cx| {
        window.input("Keep this draft.", cx);
        window.press("tab", cx);
    });
    talk.frame(|window, cx| {
        assert_eq!(window.find("send-message").focused(), Some(true));
        window.press("enter", cx);
    });
    talk.frame(|window, cx| {
        let button = window.find("send-message");
        assert_eq!(button.label(), Some("Stopping"));
        assert_eq!(button.role(), Some(Role::Button));
        assert_eq!(button.disabled(), Some(true));
        assert_eq!(state.read(cx).operation(&operation), Some(&Delivery::Sent));
        window.press("space", cx);
    });
    talk.app.advance(Duration::from_secs(2));
    talk.frame(|window, cx| {
        assert_eq!(window.find("send-message").label(), Some("Send"));
        assert_eq!(window.find("send-message").focused(), Some(true));
        window.press("enter", cx);
    });
    talk.app.wait(Duration::from_millis(499));
    talk.click("send-message");
    assert_eq!(talk.said("Keep this draft."), 0);
    talk.app.wait(Duration::from_millis(1));
    talk.click("send-message");
    assert_eq!(talk.said("Keep this draft."), 1);
}

#[test]
fn a_failed_stop_and_a_busy_refusal_show_together_above_the_draft() {
    let mut talk = Talk::open(example::key(Scene::Translate));
    let machine = talk.key.machine.clone();
    let mut row = talk
        .app
        .snapshot(&machine)
        .sessions
        .into_iter()
        .find(|row| row.info.id == talk.key.id)
        .unwrap();
    let working = row.clone();
    row.info.state = SessionState::Ready;
    talk.app.tell(&machine, Ok(News::Session(row)));
    talk.wait();
    talk.click("message-box");
    talk.frame(|window, cx| {
        window.input("Keep this draft.", cx);
        window.press("enter", cx);
    });
    let draft = DraftKey::Session(talk.key.clone());
    let state = talk.app.state.clone();
    talk.frame(|window, cx| {
        assert_eq!(
            state.read(cx).delivery(&draft),
            Some(&Delivery::NotSent(Failure::Refused(Problem::Busy)))
        );
        assert!(window.try_find("retry-message").is_some());
    });
    talk.app.tell(&machine, Ok(News::Session(working)));
    talk.wait();
    talk.app
        .example
        .machine(&machine)
        .unwrap()
        .fail_next_stop(Fault::Refuse);
    talk.click("send-message");
    talk.frame(|window, _| {
        let error = window.find("stop-error");
        let retry = window.find("retry-message");
        let composer = window.find("message-box").bounds();
        assert_eq!(error.role(), Some(Role::Status));
        assert!(error.bounds().bottom() <= retry.bounds().top());
        assert!(retry.bounds().bottom() <= composer.top());
        assert_eq!(window.find("send-message").label(), Some("Stop"));
    });
    talk.click("send-message");
    talk.wait();
    talk.frame(|window, cx| {
        assert!(window.try_find("stop-error").is_none());
        assert!(window.try_find("retry-message").is_none());
        assert_eq!(state.read(cx).delivery(&draft), None);
        assert_eq!(state.read(cx).draft(&draft), "Keep this draft.");
    });
    assert_eq!(talk.said("Keep this draft."), 0);
    talk.click("send-message");
    assert_eq!(talk.said("Keep this draft."), 1);
}

#[test]
fn a_message_without_an_answer_cannot_be_changed_before_it_is_clear() {
    let mut talk = Talk::open(example::key(Scene::Login));
    let key = talk.key.clone();
    talk.rest("You stopped the agent.");
    talk.wait();
    talk.app.line(&key, Line::Silent);
    talk.click("message-box");
    talk.frame(|window, cx| window.input("Delete the old table", cx));
    talk.frame(|window, cx| window.press("enter", cx));
    talk.app.wait(Duration::from_secs(8));
    talk.app.line(&key, Line::Up);
    talk.app.wait(Duration::from_secs(2));
    talk.frame(|window, cx| window.input(".", cx));
    talk.click("retry-message");
    assert_eq!(talk.said("Delete the old table"), 1);
    assert_eq!(talk.said("Delete the old table."), 0);
    assert!(!talk.shows("retry-message"));
}

#[test]
fn more_choices_denies_the_named_question_before_the_reason() {
    let mut talk = Talk::open(example::key(Scene::Login));
    let number = talk.questions()[0].0;
    let draft = DraftKey::Denial(talk.key.clone(), number);
    let state = talk.app.state.clone();
    talk.frame(|window, _| {
        assert_eq!(window.find_by_label("Allow").disabled(), Some(true));
    });
    talk.wait();
    talk.click("more");
    talk.frame(|window, cx| {
        let mode = window.find_by_label("Change the permission mode…");
        assert_eq!(mode.disabled(), Some(true));
        window.press("enter", cx);
    });
    talk.frame(|window, cx| {
        assert_eq!(window.find("denial-reason").focused(), Some(true));
        window.input("Please keep this branch local.", cx);
    });
    talk.wait();
    talk.click("send-reason");
    let answer = talk.questions()[0].1.clone().unwrap();
    assert!(answer.is_some());
    // The agent stops first, and then it reads the reason.
    talk.app.advance(Duration::from_secs(3));
    talk.frame(|_, cx| assert_eq!(state.read(cx).draft(&draft), ""));
    assert_eq!(talk.said("Please keep this branch local."), 1);
}

#[test]
fn app_shortcuts_cannot_move_focus_out_of_a_reason() {
    let key = example::key(Scene::Login);
    let mut talk = Talk {
        app: DesktopTest::open(
            Theme::Dark,
            app::WIDTH,
            app::HEIGHT,
            app::drawn_memory(),
            false,
        ),
        key: key.clone(),
    };
    talk.wait();
    talk.click("more");
    talk.frame(|window, cx| window.press("enter", cx));
    talk.wait();
    let state = talk.app.state.clone();
    let number = talk.questions()[0].0;
    let tabs = talk.frame(|_, cx| state.read(cx).tabs().clone());
    talk.frame(|window, cx| window.input("Use", cx));
    for shortcut in ["cmd-2", "cmd-1", "cmd-\\", "cmd-n", "cmd-w"] {
        talk.frame(|window, cx| window.press(shortcut, cx));
        talk.frame(|window, cx| {
            assert_eq!(state.read(cx).tabs(), &tabs, "{shortcut}");
            assert_eq!(window.find("denial-reason").focused(), Some(true));
        });
    }
    talk.frame(|window, cx| {
        assert!(!window.is_action_available(&app::Settings, cx));
        assert!(window.is_action_available(&app::Minimise, cx));
        window.input(" ours", cx);
    });
    talk.frame(|_, cx| {
        assert!(
            state
                .read(cx)
                .draft(&DraftKey::Session(key.clone()))
                .is_empty()
        );
        assert_eq!(
            state.read(cx).draft(&DraftKey::Denial(key.clone(), number)),
            "Use ours"
        );
    });
    talk.frame(|window, cx| window.press("escape", cx));
    assert!(!talk.shows("denial-dialog"));
}

#[test]
fn retrying_an_unconfirmed_reason_sends_the_same_text_without_an_editor() {
    let key = example::key(Scene::Login);
    let mut talk = Talk::open(key.clone());
    let number = talk.questions()[0].0;
    talk.wait();
    talk.click("more");
    talk.frame(|window, cx| window.press("enter", cx));
    talk.wait();
    talk.click("denial-reason");
    talk.frame(|window, cx| window.input("Keep it local.", cx));
    talk.app.line(&key, Line::Silent);
    talk.click("send-reason");
    talk.app.wait(Duration::from_secs(8));
    talk.app.wait(Duration::from_secs(8));
    talk.app.line(&key, Line::Up);
    talk.frame(|window, cx| window.click(("open-reason", number), cx));
    assert!(!talk.shows("denial-reason"));
    assert_eq!(talk.said("Keep it local."), 1);
}

#[test]
fn reviewing_a_reason_during_work_warns_that_sending_stops_the_agent() {
    let mut talk = Talk::open(example::key(Scene::Pdf));
    let number = talk.questions()[0].0;
    let state = talk.app.state.clone();
    let draft = DraftKey::Denial(talk.key.clone(), number);
    talk.frame(|_, cx| {
        state.update(cx, |state, cx| {
            state.set_draft(draft, "Keep it local.".into(), cx)
        });
    });
    talk.wait();
    talk.click("deny");
    talk.frame(|window, cx| window.click(("open-reason", number), cx));
    talk.frame(|window, _| {
        assert_eq!(window.find("send-reason").label(), Some("Stop and send"));
    });
}

#[test]
fn a_reason_open_during_a_denial_elsewhere_still_warns_that_it_stops_work() {
    use essorun_core::api::Request;
    use essorun_desktop::daemon::Daemon as _;
    use futures::FutureExt as _;

    let mut talk = Talk::open(example::key(Scene::Pdf));
    let number = talk.questions()[0].0;
    talk.wait();
    talk.click("more");
    talk.frame(|window, cx| window.press("enter", cx));
    talk.wait();
    talk.frame(|window, cx| window.input("Keep it local.", cx));
    let reply = talk
        .app
        .example
        .machine(&talk.key.machine)
        .unwrap()
        .request(Request::Answer {
            session: talk.key.id.clone(),
            question: number,
            choice: "no".into(),
        });
    talk.frame(|_, _| {
        assert!(matches!(
            reply.now_or_never(),
            Some(Ok(essorun_core::api::Reply::Done))
        ));
    });
    talk.frame(|window, _| {
        assert_eq!(window.find("send-reason").label(), Some("Stop and send"));
        assert_ne!(window.find("send-reason").disabled(), Some(true));
        assert_eq!(
            window.find_by_label("Reason for the denial").description(),
            Some("The agent stops and reads your reason at once.")
        );
    });
}

#[test]
fn a_closed_questions_reason_can_be_moved_without_sending_or_discarded() {
    let mut talk = Talk::open(example::key(Scene::Login));
    let number = talk.questions()[0].0;
    let state = talk.app.state.clone();
    let reason = DraftKey::Denial(talk.key.clone(), number);
    let message = DraftKey::Session(talk.key.clone());
    talk.frame(|_, cx| {
        state.update(cx, |state, cx| {
            state.set_draft(reason.clone(), "Keep it local.".into(), cx);
            state.set_draft(message.clone(), "My other draft".into(), cx);
        });
    });
    talk.add([Item::Answered {
        question: number,
        choice: Some("yes".into()),
    }]);
    talk.frame(|window, cx| {
        assert_eq!(window.find(("move-reason", number)).disabled(), Some(true));
        state.update(cx, |state, cx| {
            state.set_draft(message.clone(), String::new(), cx)
        });
    });
    talk.frame(|window, cx| window.click(("move-reason", number), cx));
    talk.frame(|_, cx| {
        assert_eq!(state.read(cx).draft(&message), "Keep it local.");
        assert!(state.read(cx).draft(&reason).is_empty());
        state.update(cx, |state, cx| {
            state.set_draft(reason.clone(), "A second reason.".into(), cx)
        });
    });
    talk.frame(|window, cx| window.click(("discard-reason", number), cx));
    talk.frame(|_, cx| assert!(state.read(cx).draft(&reason).is_empty()));
    assert_eq!(talk.said("Keep it local."), 0);
    assert_eq!(talk.said("A second reason."), 0);
}

#[test]
fn a_question_shows_what_was_known_and_sends_the_real_id() {
    let mut talk = Talk::open(example::key(Scene::Styles));
    let known = ToolStep {
        title: Some("Change a file".into()),
        input: Some("rm -rf build".into()),
        ..step("t1")
    };
    let asked = ToolStep {
        output: Some("the new text".into()),
        ..step("t1")
    };
    let question = |step| Item::Question {
        step,
        choices: yes_or_no(),
    };
    talk.add([Item::Tool(known), question(asked)]);
    talk.wait();
    talk.frame(|window, _| {
        let details = window.find_by_label("Requested action");
        assert_eq!(details.description(), Some("rm -rf build\nthe new text"));
        assert_eq!(window.find_all("allow").len(), 1);
        let deny = window.find_by_label("Deny");
        assert_ne!(deny.disabled(), Some(true));
        assert_eq!(deny.description(), Some("Refuse"));
    });
    talk.click("allow");
    assert_eq!(talk.questions()[0].1, Some(Some("yes".into())));

    talk.add([question(step("t2"))]);
    talk.wait();
    talk.frame(|window, _| assert_eq!(window.find("allow").disabled(), Some(true)));
    talk.click("deny");
    assert_eq!(talk.questions()[1].1, Some(Some("no".into())));
}

const CODEX_COMMAND: &str = "/bin/zsh -lc 'curl -sI https://example.com | head -1'";
const CODEX_INPUT: &str = r#"{"command":"/bin/zsh -lc 'curl -sI https://example.com | head -1'","cwd":"/…/workspaces/wnmdwj45ct8h24d4"}"#;
const CODEX_FOLDER: &str = "/…/workspaces/wnmdwj45ct8h24d4";
const CLAUDE_COMMAND: &str = "curl -sI https://example.com | head -1";
const CLAUDE_INPUT: &str = r#"{"command":"curl -sI https://example.com | head -1","description":"Fetch HTTP status line from example.com"}"#;
const CLAUDE_DESCRIPTION: &str = "description: Fetch HTTP status line from example.com";
const HOST_INPUT: &str = r#"{"host":"example.com"}"#;
const HOST_OUTPUT: &str = "```json\n{\n  \"host\": \"example.com\"\n}\n```";

#[test]
fn inputs_keep_the_command_and_every_other_field_in_order() {
    let workspace = std::path::Path::new(CODEX_FOLDER);
    let here = Input::new(CODEX_INPUT, Some(workspace));
    assert_eq!(here.command, CODEX_COMMAND);
    assert!(here.fields.is_empty());
    let elsewhere = Input::new(CODEX_INPUT, None);
    assert_eq!(elsewhere.fields[0].text(), format!("in {CODEX_FOLDER}"));
    let claude = Input::new(CLAUDE_INPUT, None);
    assert_eq!(claude.command, CLAUDE_COMMAND);
    assert_eq!(claude.fields[0].text(), CLAUDE_DESCRIPTION);
    let more = Input::new(
        r#"{"description":" Keep this ","command":" git status\n","run_in_background":false,"timeout":120000,"future_field":{"args":[1,"two"],"extra":null},"cwd":null}"#,
        None,
    );
    assert_eq!(more.command, " git status\n");
    assert_eq!(
        more.fields
            .iter()
            .map(super::command::Field::text)
            .collect::<Vec<_>>(),
        [
            "description:  Keep this ",
            "run in background: false",
            "timeout: 120000",
            r#"future field: {"args":[1,"two"],"extra":null}"#,
            "cwd: null",
        ]
    );
    for input in [
        "git status",
        r#"["git","status"]"#,
        r#"{"command":"git status","command":"git push"}"#,
        r#"{"future":{"args":[{"repeat":1,"repeat":2}]}}"#,
        r#"{"command":"git status","cwd":"#,
    ] {
        let shown = Input::new(input, Some(workspace));
        assert_eq!(shown.command, input);
        assert!(shown.fields.is_empty());
    }
}

#[test]
fn only_json_that_repeats_the_input_is_left_out() {
    for output in [
        HOST_INPUT,
        HOST_OUTPUT,
        "```\n{ \"host\": \"example.com\" }\n```",
    ] {
        assert_eq!(distinct_output(Some(HOST_INPUT), output), None);
    }
    let input = r#"{"future":{"b":[false,null],"a":"a"}}"#;
    assert_eq!(
        distinct_output(Some(input), r#"{"future":{"a":"\u0061","b":[false,null]}}"#),
        None
    );
    for (input, output) in [
        (HOST_INPUT, r#"{"host":"example.org"}"#),
        (HOST_INPUT, r#"{"host":"example.com","host":"example.com"}"#),
        (HOST_INPUT, "A connection is needed."),
        (
            HOST_INPUT,
            "```json\n{\"host\":\"example.com\"}\n```\nMore text",
        ),
        (
            r#"{"value":100000000000000000001}"#,
            r#"{"value":100000000000000000002}"#,
        ),
    ] {
        assert_eq!(distinct_output(Some(input), output), Some(output));
    }
}

#[test]
fn only_the_fences_around_one_whole_block_are_removed() {
    for (output, expected) in [
        ("```text\nfirst\nsecond\n```", "first\nsecond"),
        ("```\r\nfirst\r\n```\r\n", "first"),
        ("```\n```", ""),
        ("```\na ``` b\n```", "a ``` b"),
    ] {
        assert_eq!(unfence(output), expected);
    }
    for output in [
        "Before\n```text\ninside\n```",
        "```\nfirst\n```\n```\nsecond\n```",
        "```\ninside\n```\nAfter",
        "```\nstill arriving",
    ] {
        assert_eq!(unfence(output), output);
    }
}

#[test]
fn step_paths_are_relative_only_inside_the_session_folder() {
    let workspace = std::path::Path::new("/work/session");
    let tool = ToolStep {
        title: Some("Read /work/session/src/main.rs".into()),
        files: ["/work/session/src/main.rs", "/work/session-old/src/main.rs"]
            .map(Into::into).to_vec(),
        input: Some(r#"{"path":"src/main.rs","other":"/work/session-old/src/main.rs","two":"/work/session/src/lib.rs","three":"src/lib.rs","outside":"/work/session/../other.rs"}"#.into()),
        ..step("read")
    };
    let shown = StepText::new(&tool, Some(workspace), false);
    assert_eq!(shown.title, "Read src/main.rs");
    assert_eq!(shown.files, ["/work/session-old/src/main.rs"]);
    assert_eq!(
        shown
            .input
            .fields
            .iter()
            .map(super::command::Field::text)
            .collect::<Vec<_>>(),
        ["two: src/lib.rs", "outside: /work/session/../other.rs"]
    );
}

#[test]
fn claude_command_shows_the_description_and_can_be_allowed_with_a_click() {
    let mut talk = Talk::open(example::key(Scene::Styles));
    talk.add([Item::Question {
        step: ToolStep {
            input: Some(CLAUDE_INPUT.into()),
            ..step("shell")
        },
        choices: yes_or_no(),
    }]);
    talk.wait();
    talk.frame(|window, _| {
        assert_eq!(
            window.find_by_label("Requested action").description(),
            Some(format!("{CLAUDE_COMMAND}\n{CLAUDE_DESCRIPTION}").as_str())
        );
    });
    talk.click("allow");
    assert_eq!(talk.questions()[0].1, Some(Some("yes".into())));
    talk.frame(|window, _| {
        assert_eq!(
            window.find("answer-words").value(),
            Some(format!("Allowed once · {CLAUDE_COMMAND}").as_str())
        );
    });
}

#[test]
fn claude_network_question_names_the_host_and_answers_that_question() {
    let mut talk = Talk::open(example::key(Scene::Styles));
    let id = "63aa0000-0000-4000-8000-000000000000";
    let input = Some(HOST_INPUT.into());
    let asked = ToolStep {
        title: Some("example.com".into()),
        kind: Some("other".into()),
        input: input.clone(),
        output: Some(HOST_OUTPUT.into()),
        ..step(id)
    };
    let mut choices = yes_or_no();
    choices[0].name = "Yes".into();
    choices[0].id = "allow-once".into();
    choices[1].name = "No".into();
    choices[1].id = "reject".into();
    talk.add([
        Item::Tool(ToolStep {
            title: Some("SandboxNetworkAccess".into()),
            kind: Some("other".into()),
            state: Some(ToolState::Waiting),
            input,
            ..step(id)
        }),
        Item::Question {
            step: asked.clone(),
            choices: choices.clone(),
        },
        Item::Question {
            step: ToolStep {
                id: "another".into(),
                ..asked
            },
            choices,
        },
    ]);
    talk.wait();
    let questions = talk.questions();
    talk.frame(|window, cx| {
        let mut network = window.within(format!("permission-{}-0", questions[0].0));
        assert_eq!(
            network.find("question").value(),
            Some("Connect to example.com?")
        );
        assert_eq!(
            network.find("command").description(),
            Some("host: example.com")
        );
        network.click("allow", cx);
    });
    assert_eq!(
        talk.questions(),
        vec![
            (questions[0].0, Some(Some("allow-once".into()))),
            (questions[1].0, None)
        ]
    );
    talk.frame(|window, _| {
        let other = window.within(format!("permission-{}-0", questions[1].0));
        assert_eq!(other.find("question").value(), Some("example.com"));
        assert_eq!(
            window.find("answer-words").value(),
            Some("Allowed once · connect to example.com")
        );
    });
    talk.add([Item::Question {
        step: ToolStep {
            title: Some("example.com".into()),
            ..step(id)
        },
        choices: yes_or_no(),
    }]);
    let question = talk.questions().last().unwrap().0;
    talk.add([Item::Answered {
        question,
        choice: None,
    }]);
    talk.frame(|window, _| {
        assert!(window.elements().iter().any(|row| {
            row.value() == Some("Question closed without an answer · connect to example.com")
        }));
    });
}

#[test]
fn a_long_field_must_be_read_and_a_changed_field_requires_a_fresh_review() {
    let mut talk = Talk::open(example::key(Scene::Styles));
    let field = "Read this full value. ".repeat(120);
    let tool = |name| ToolStep {
        input: Some(format!(
            r#"{{"command":"git status","{name}":{}}}"#,
            serde_json::to_string(&field).unwrap()
        )),
        ..step("long")
    };
    talk.add([Item::Question {
        step: tool("extra_text"),
        choices: yes_or_no(),
    }]);
    talk.wait();
    talk.frame(|window, cx| {
        let action = window.find("command");
        assert_eq!(action.role(), Some(Role::ScrollView));
        assert_eq!(action.bounds().size.height, px(160.));
        assert_eq!(
            action.description(),
            Some(format!("git status\nextra text: {field}").as_str())
        );
        assert_eq!(window.find("allow").disabled(), Some(true));
        window.scroll("command", ScrollDelta::Pixels(point(px(0.), px(-22.))), cx);
        window.click("allow", cx);
        for _ in 0..32 {
            if window.find("command").focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find("command").focused(), Some(true));
        window.press("end", cx);
    });
    assert_eq!(talk.questions()[0].1, None);
    talk.frame(|window, _| assert_ne!(window.find("allow").disabled(), Some(true)));
    talk.add([Item::Tool(tool("extra text"))]);
    talk.wait();
    talk.frame(|window, cx| {
        assert_eq!(window.find("allow").disabled(), Some(true));
        window.scroll(
            "command",
            ScrollDelta::Pixels(point(px(0.), px(-10_000.))),
            cx,
        );
    });
    talk.click("allow");
    assert_eq!(talk.questions()[0].1, Some(Some("yes".into())));
}

#[test]
fn codex_permission_shows_the_command_folder_and_short_buttons() {
    let mut talk = Talk::open(example::key(Scene::Styles));
    let mut choices = yes_or_no();
    choices[0].name = "Yes, proceed".into();
    choices[1].name = "No, and tell Codex what to do differently".into();
    talk.add([Item::Question {
        step: ToolStep {
            input: Some(CODEX_INPUT.into()),
            ..step("shell")
        },
        choices,
    }]);
    talk.wait();
    talk.frame(|window, cx| {
        assert_eq!(
            window.find_by_label("Requested action").description(),
            Some(format!("{CODEX_COMMAND}\nin {CODEX_FOLDER}").as_str())
        );
        for (id, label, description) in [
            ("deny", "Deny", "No, and tell Codex what to do differently"),
            ("allow", "Allow", "Yes, proceed"),
        ] {
            let button = window.find(id);
            assert_eq!(button.label(), Some(label));
            assert_eq!(button.description(), Some(description));
        }
        for _ in 0..32 {
            if window.find("allow").focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find("allow").focused(), Some(true));
        window.press("space", cx);
    });
    assert_eq!(talk.questions()[0].1, Some(Some("yes".into())));
}

#[test]
fn with_more_than_two_choices_the_agent_names_each_button() {
    let mut talk = Talk::open(example::key(Scene::Styles));
    let mut choices = yes_or_no();
    choices[0].name = "Yes, proceed".into();
    choices.push(AnswerChoice {
        id: "reject-permanently".into(),
        name: "Reject always".into(),
        allows: false,
    });
    talk.add([Item::Question {
        step: ToolStep {
            input: Some(CODEX_INPUT.into()),
            ..step("shell")
        },
        choices,
    }]);
    talk.frame(|window, _| {
        for label in ["Yes, proceed", "Refuse", "Reject always"] {
            assert_eq!(window.find_by_label(label).role(), Some(Role::Button));
        }
    });
}

#[test]
fn a_second_open_question_also_has_more_choices() {
    let mut talk = Talk::open(example::key(Scene::Login));
    let second = ToolStep {
        input: Some("npm publish".into()),
        ..step("second")
    };
    talk.add([Item::Question {
        step: second,
        choices: yes_or_no(),
    }]);
    talk.wait();
    let (number, _) = talk.questions()[1];
    talk.frame(|window, cx| {
        window
            .within(format!("permission-{number}-0"))
            .click("more", cx);
    });
    talk.frame(|window, _| {
        let row = window.find_by_label("Deny and say why…");
        assert_ne!(row.disabled(), Some(true));
    });
}

const WAITS: &str = "You stopped the agent. The message \"Test it\" was not sent and still waits. \
    It goes to the agent before your next one. Continue to send it now, or cancel to drop it.";

#[test]
fn only_the_newest_rest_offers_to_continue_and_only_until_it_is_sent() {
    let mut talk = Talk::open(session(22));
    let rest_with_message = |talk: &mut Talk| {
        talk.app
            .example
            .machine(&talk.key.machine)
            .unwrap()
            .leave_waiting(&talk.key.id, "Test it");
        talk.rest(WAITS);
    };
    talk.add([Item::Notice { text: WAITS.into() }]);
    assert!(!talk.shows("continue"));
    rest_with_message(&mut talk);
    assert!(talk.shows("continue"));
    let state = talk.app.state.clone();
    let key = talk.key.clone();
    talk.click("continue");
    assert!(!talk.shows("continue"));
    talk.frame(|_, cx| {
        let sent = state.read(cx).operation(&Operation::Continue(key.clone()));
        assert!(!matches!(sent, Some(Delivery::NotSent(_))));
    });
    talk.app.advance(Duration::from_secs(4));

    // The same can happen again later, and another message ends it too.
    rest_with_message(&mut talk);
    assert!(talk.shows("drop"));
    talk.click("drop");
    assert!(!talk.shows("drop"));
    talk.frame(|_, cx| {
        let sent = state.read(cx).operation(&Operation::Drop(key));
        assert!(!matches!(sent, Some(Delivery::NotSent(_))));
    });
    talk.rest(WAITS);
    assert!(talk.shows("continue"));
    talk.add([Item::User {
        text: "No.".into(),
        files: Vec::new(),
    }]);
    assert!(!talk.shows("continue"));
}

#[test]
fn dropping_a_waiting_message_leaves_stop_available_for_the_next_work() {
    let mut talk = Talk::open(session(22));
    talk.app
        .example
        .machine(&talk.key.machine)
        .unwrap()
        .leave_waiting(&talk.key.id, "Test it");
    talk.rest(WAITS);
    talk.click("drop");
    talk.wait();
    talk.click("message-box");
    talk.frame(|window, cx| {
        window.input("Go on.", cx);
        window.press("enter", cx);
    });
    talk.wait();
    talk.frame(|window, _| {
        assert_eq!(window.find("send-message").label(), Some("Stop"));
        assert_ne!(window.find("send-message").disabled(), Some(true));
    });
}

#[test]
fn a_waiting_job_cannot_be_continued_here() {
    let mut talk = Talk::open(session(220));
    talk.rest(WAITS);
    assert!(!talk.shows("continue"));
    assert!(!talk.shows("drop"));
    talk.frame(|window, _| {
        assert_eq!(
            window.find("run-waits").value(),
            Some("The run failed. It can run again from the page of its job.")
        );
        assert!(window.try_find("open-job").is_some());
    });
}

#[test]
fn a_session_that_waits_for_a_place_can_be_stopped() {
    let mut talk = Talk::open(session(8));
    talk.add([
        Item::User {
            files: Vec::new(),
            text: "Test it.".into(),
        },
        Item::State {
            state: SessionState::Waiting,
            reason: None,
        },
    ]);
    talk.wait();
    talk.click("send-message");
    let state = talk.app.state.clone();
    let key = talk.key.clone();
    talk.frame(|_, cx| {
        let info = &state.read(cx).session(&key).unwrap().session.info;
        assert_eq!(info.state, SessionState::Ready);
    });
}

#[test]
fn a_stopped_agent_does_not_seem_to_work_until_the_list_knows_it() {
    let mut talk = Talk::open(session(23));
    talk.add([Item::State {
        state: SessionState::Working,
        reason: None,
    }]);
    talk.wait();
    let machine = talk.key.machine.clone();
    let working = (talk.app.snapshot(&machine).sessions.into_iter())
        .find(|row| row.info.id == talk.key.id)
        .unwrap();
    assert_eq!(working.info.state, SessionState::Working);
    let lines = |talk: &mut Talk| {
        talk.frame(|window, _| {
            (window.elements().iter())
                .filter(|element| element.path().last() == Some(&"agent-line".into()))
                .count()
        })
    };
    talk.rest("You stopped the agent.");
    let rested = lines(&mut talk);
    talk.app.tell(&machine, Ok(News::Session(working)));
    assert_eq!(lines(&mut talk), rested);
}

#[test]
fn stop_stays_ready_while_the_question_is_still_on_its_way() {
    let mut talk = Talk::open(session(22));
    talk.add([Item::State {
        state: SessionState::Working,
        reason: None,
    }]);
    talk.wait();
    talk.click("message-box");
    talk.frame(|window, cx| window.input("Keep this draft.", cx));
    let action = |window: &Window| {
        let button = window.find("send-message");
        (
            button.label().unwrap().to_owned(),
            button.disabled() == Some(true),
        )
    };

    talk.add([Item::State {
        state: SessionState::NeedsYou,
        reason: None,
    }]);
    assert_eq!(
        talk.frame(|window, _| action(window)),
        ("Stop".into(), false)
    );
    talk.add([Item::Question {
        step: step("allow"),
        choices: vec![yes_or_no().remove(0)],
    }]);
    assert_eq!(
        talk.frame(|window, _| action(window)),
        ("Stop".into(), false)
    );

    let number = talk.questions()[0].0;
    talk.add([
        Item::Answered {
            question: number,
            choice: Some("yes".into()),
        },
        Item::Question {
            step: step("allow-or-refuse"),
            choices: yes_or_no(),
        },
    ]);
    assert_eq!(
        talk.frame(|window, _| action(window)),
        ("Send".into(), true)
    );
    talk.wait();
    assert_eq!(
        talk.frame(|window, _| action(window)),
        ("Send".into(), false)
    );
}

#[test]
fn a_question_with_only_allow_and_nothing_to_read_can_be_stopped() {
    let mut talk = Talk::open(session(22));
    talk.add([
        Item::Question {
            step: step("unreadable"),
            choices: vec![yes_or_no().remove(0)],
        },
        Item::State {
            state: SessionState::NeedsYou,
            reason: None,
        },
    ]);
    talk.frame(|window, _| assert_eq!(window.find("allow").disabled(), Some(true)));
    talk.wait();
    talk.click("send-message");
    assert_eq!(talk.questions()[0].1, Some(None));
}

#[test]
fn a_message_of_the_user_is_copied_as_it_was_written() {
    let mut talk = Talk::open(session(8));
    let words = "def f():\n    return *1*\n\n\n    x = \"a_b\"";
    talk.add([Item::User {
        text: words.into(),
        files: Vec::new(),
    }]);
    talk.frame(|window, cx| {
        let row = window.within(("row", 3_usize));
        let bubble = row.find("message-bubble");
        assert_eq!(bubble.value(), Some(words));
        assert_eq!(row.find_by_label("You").role(), Some(Role::Group));
        let bounds = row.find("message-text").bounds();
        assert_eq!(bounds.size.height, px(5. * 17.));
        let start = point(bounds.left() + px(0.5), bounds.top() + px(3.));
        let end = point(bounds.right() - px(0.2), bounds.bottom() - px(3.));
        window.drag(start, end, cx);
        window.press("cmd-c", cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some(words));
    });
}

#[test]
fn an_answer_can_still_be_selected_and_copied() {
    let mut talk = Talk::open(session(8));
    let words = "The project tests passed.";
    talk.add([Item::Text { text: words.into() }]);
    talk.frame(|window, cx| {
        let bounds = window.within(("row", 4_usize)).find("answer").bounds();
        assert_eq!(
            window.within(("row", 3_usize)).find("agent-name").label(),
            Some("Codex"),
        );
        window.drag(
            point(bounds.left() + px(0.25), bounds.top() + px(10.)),
            point(bounds.left() + px(150.), bounds.top() + px(10.)),
            cx,
        );
        window.press("cmd-c", cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some(words));
    });
}

#[test]
fn long_messages_wrap_at_eighty_percent_in_small_and_wide_parts() {
    for (width, height) in [(280., 160.), (400., 300.), (1440., 900.)] {
        let key = session(8);
        let mut memory = app::drawn_memory();
        memory.tabs = Tabs::single(vec![Tab::Session(key.clone())], 0);
        memory.show_list = false;
        let app = DesktopTest::open(Theme::Dark, width, height, memory, false);
        let mut talk = Talk { app, key };
        talk.add([Item::User {
            text: format!(
                "{}{}",
                "A long message that stays within the column. ".repeat(5),
                "long".repeat(80),
            ),
            files: Vec::new(),
        }]);
        talk.frame(|window, _| {
            let page = window.find("conversation-page").bounds();
            let row = window.find(("row", 3_usize)).bounds();
            let message = window.within(("row", 3_usize));
            let bubble = message.find("message-bubble").bounds();
            let text = message.find("message-text").bounds();
            assert_eq!(page.size.width, px(width));
            assert_eq!(row.size.width, px((width - 32.).min(710.)));
            assert_eq!(row.center().x, page.center().x);
            assert_eq!(bubble.right(), row.right());
            assert!((bubble.size.width - row.size.width * 0.8).abs() <= px(1.));
            assert_eq!(text.left(), bubble.left() + px(14.));
            assert_eq!(text.right(), bubble.right() - px(14.));
            assert!(text.size.height > px(17.));
        });
    }
}

#[test]
fn a_sent_message_shows_pictures_and_files_above_the_text_on_the_right() {
    let mut talk = Talk::open(session(8));
    let file = |name: &str, kind| FileInfo {
        name: name.into(),
        size: 240_000,
        kind,
    };
    talk.add([Item::User {
        text: "Check these attachments.".into(),
        files: vec![
            file("before.png", FileKind::Png),
            file("after.jpg", FileKind::Jpeg),
            file("form-texts.pdf", FileKind::File),
        ],
    }]);
    talk.frame(|window, _| {
        let message = window.within(("row", 3_usize));
        let user = message.find_by_label("You").bounds();
        let first = message.find_by_label("before.png: Preview unavailable");
        let second = message.find_by_label("after.jpg: Preview unavailable");
        let file = message.find_by_label("form-texts.pdf, 240 KB");
        let bubble = message.find("message-bubble").bounds();
        assert_eq!(first.role(), Some(Role::Image));
        assert_eq!(second.role(), Some(Role::Image));
        assert_eq!(file.role(), Some(Role::Group));
        assert!(first.bounds().right() < second.bounds().left());
        assert!(second.bounds().right() < file.bounds().left());
        assert_eq!(file.bounds().right(), user.right());
        assert_eq!(bubble.right(), user.right());
        assert!(first.bounds().bottom() < bubble.top());
        assert!(window.try_find("remove-attachment").is_none());
    });
}

#[test]
fn the_keyboard_shows_the_address_of_a_link_before_it_opens() {
    let mut talk = Talk::open(session(8));
    talk.add([Item::Text {
        text: "See [the bug](https://example.com/bug).".into(),
    }]);
    talk.click("transcript");
    // The line with the steps comes first.
    let asks = (0..3).any(|_| {
        talk.frame(|window, cx| {
            window.press("tab", cx);
            window.press("enter", cx);
        });
        talk.shows("open-link")
    });
    assert!(asks);
    talk.frame(|window, cx| {
        assert!(!window.is_action_available(&app::Settings, cx));
        window.press("cmd-n", cx);
        window.press("cmd-w", cx);
    });
    assert!(talk.shows("link-dialog"));
    talk.wait();
    talk.click("cancel-link");
    assert!(!talk.shows("open-link"));
}

#[test]
fn an_open_step_shows_its_newest_command_and_output() {
    let mut talk = Talk::open(session(8));
    let run = |title: &str, input: &str, output: &str| {
        Item::Tool(ToolStep {
            title: Some(title.into()),
            state: Some(ToolState::Running),
            input: Some(input.into()),
            output: Some(output.into()),
            ..step("build")
        })
    };
    talk.add([
        Item::User {
            files: Vec::new(),
            text: "Build it.".into(),
        },
        run("Build", "make", "10%"),
    ]);
    talk.frame(|window, cx| window.click(("steps", 3_usize), cx));
    talk.frame(|window, _| {
        assert_eq!(window.find("tool-command").label(), Some("make"));
        assert_eq!(window.find(("line", 0_usize)).value(), Some("10%"));
    });
    let title = "curl -sI https://example.com";
    let command = "/bin/zsh -lc 'curl -sI https://example.com'";
    let input = serde_json::json!({ "command": command, "cwd": CODEX_FOLDER }).to_string();
    talk.add([run(title, &input, "20%")]);
    talk.frame(|window, _| {
        assert_eq!(
            window.find("tool-title").value(),
            Some("curl -sI https://example.com · Working")
        );
        assert_eq!(window.find("tool-command").label(), Some(command));
        assert_eq!(
            window.find("tool-folder").value(),
            Some(format!("in {CODEX_FOLDER}").as_str())
        );
        assert_eq!(window.find(("line", 0_usize)).value(), Some("20%"));
    });
    talk.add([run("Build", CLAUDE_INPUT, "```text\nHTTP/2 200\n```")]);
    talk.frame(|window, _| {
        assert_eq!(window.find("tool-command").label(), Some(CLAUDE_COMMAND));
        assert_eq!(
            window.find(("tool-field", 0_usize)).value(),
            Some(CLAUDE_DESCRIPTION)
        );
        assert!(window.try_find("tool-folder").is_none());
        assert_eq!(window.find(("line", 0_usize)).value(), Some("HTTP/2 200"));
    });
}

#[test]
fn an_open_read_shows_the_path_once_and_fits_its_wrapped_output() {
    const FILE: &str = "/Users/x/Library/Application Support/Essorun/temp/…/tasks/bmv3elr11.output";
    const START: &str = "Command did not complete within its 120s timeout and was moved to the background (ID: bmv3elr11). Output is being written to: ";
    let key = session(8);
    let mut memory = app::drawn_memory();
    memory.tabs = Tabs::single(vec![Tab::Session(key.clone())], 0);
    memory.show_list = false;
    let mut talk = Talk {
        app: DesktopTest::open(Theme::Dark, 780., app::HEIGHT, memory, false),
        key,
    };
    talk.add([
        Item::User {
            files: Vec::new(),
            text: "Read it.".into(),
        },
        Item::State {
            state: SessionState::Working,
            reason: None,
        },
    ]);
    talk.app.advance(Duration::from_secs(2));
    talk.add([
        Item::Tool(ToolStep {
            title: Some(format!("Read {FILE}")),
            kind: Some("read".into()),
            state: Some(ToolState::Done),
            files: vec![FILE.into()],
            input: Some(serde_json::json!({ "file_path": FILE }).to_string()),
            output: Some(format!("```\n{START}{FILE}\n```")),
            ..step("read")
        }),
        Item::State {
            state: SessionState::Ready,
            reason: None,
        },
    ]);
    talk.frame(|window, cx| {
        assert_eq!(
            window.find(("steps", 3_usize)).label(),
            Some("Steps. Worked for 2 s, read 1 file")
        );
        window.click(("steps", 3_usize), cx);
    });
    let height = |window: &Window, width: f32, text: &str| {
        assert_eq!(
            window.find("conversation-page").bounds().size.width,
            px(width)
        );
        let path_rows = window
            .elements()
            .into_iter()
            .filter(|row| {
                row.value()
                    .is_some_and(|value| value.contains(FILE) && value != text)
            })
            .count();
        assert_eq!(path_rows, 1);
        let line = window.find(("line", 0_usize));
        let output = window.find_by_label("Command output");
        assert_eq!(line.value(), Some(text));
        assert!(line.bounds().size.height > px(14.));
        assert_eq!(
            output.bounds().size.height,
            line.bounds().size.height + px(18.)
        );
        line.bounds().size.height
    };
    let text = format!("{START}{FILE}");
    let wide = talk.frame(|window, _| height(window, 780., &text));
    talk.frame(|window, cx| {
        window.resize(size(px(400.), px(app::HEIGHT)));
        window.bounds_changed(cx);
        window.render_frame(cx);
    });
    let narrow = talk.frame(|window, _| height(window, 400., &text));
    assert!(narrow > wide);
    let more = format!(" {text}");
    talk.add([Item::Tool(ToolStep {
        output: Some(text.clone()),
        more_output: Some(more.clone()),
        ..step("read")
    })]);
    assert!(talk.frame(|window, _| height(window, 400., &format!("{text}{more}"))) > narrow);
    talk.add([Item::Tool(ToolStep {
        more_output: Some(more.repeat(8)),
        ..step("read")
    })]);
    talk.frame(|window, _| {
        let line = window.find(("line", 0_usize)).bounds();
        let output = window.find_by_label("Command output").bounds();
        assert!(line.size.height > output.size.height);
        assert_eq!(output.size.height, px(240.));
    });
}

#[test]
fn a_long_turn_draws_only_what_can_be_seen() {
    let mut talk = Talk::open(session(8));
    talk.add([Item::State {
        state: SessionState::Working,
        reason: None,
    }]);
    talk.add((0..1000).flat_map(|number| {
        [
            Item::Notice {
                text: format!("Step {number}."),
            },
            Item::Text {
                text: "The project tests passed.".into(),
            },
        ]
    }));
    let drawn = |talk: &mut Talk| {
        talk.frame(|window, _| {
            let rows = (0..2010_usize).filter(|row| window.try_find(("row", *row)).is_some());
            rows.collect::<Vec<_>>()
        })
    };
    let end = drawn(&mut talk);
    let stop = talk.frame(|window, _| {
        let stop = window.find("send-message");
        assert_eq!(stop.label(), Some("Stop"));
        assert!(stop.bounds().top() >= window.find("transcript").bounds().bottom());
        assert!(stop.bounds().bottom() <= window.find("conversation-page").bounds().bottom());
        stop.bounds()
    });
    assert!(end.len() < 60, "{end:?}");
    assert!(*end.last().unwrap() > 2000);
    talk.frame(|window, cx| {
        let area = window.find("transcript").bounds().center();
        assert!(area.y > px(0.));
        window.scroll(
            "transcript",
            gpui_kit::ScrollDelta::Pixels(point(px(0.), px(3000.))),
            cx,
        );
    });
    let above = drawn(&mut talk);
    assert!(above.len() < 60 && above[0] < end[0]);
    talk.frame(|window, _| assert_eq!(window.find("send-message").bounds(), stop));
    // New text does not move what the user reads.
    talk.add([
        Item::Text {
            text: " More.".into(),
        },
        Item::Notice {
            text: "New.".into(),
        },
    ]);
    assert_eq!(drawn(&mut talk), above);
}

#[test]
fn a_long_conversation_only_draws_the_visible_turns() {
    let mut talk = Talk::open(session(8));
    talk.add((0..400).flat_map(|number| {
        [
            Item::User {
                text: format!("Please check change {number}."),
                files: Vec::new(),
            },
            Item::Text {
                text: format!("Change {number} passes its tests."),
            },
        ]
    }));
    talk.frame(|window, cx| {
        let bubbles = || {
            window
                .elements()
                .into_iter()
                .filter(|element| element.path().last() == Some(&"message-bubble".into()))
                .filter_map(|element| element.value().map(str::to_owned))
                .collect::<Vec<_>>()
        };
        let visible = bubbles();
        assert!(visible.len() < 30, "{}", visible.len());
        assert!(
            visible
                .iter()
                .any(|words| words == "Please check change 399.")
        );
        window.scroll(
            "transcript",
            ScrollDelta::Pixels(point(px(0.), px(3000.))),
            cx,
        );
    });
    talk.frame(|window, _| {
        let visible: Vec<_> = window
            .elements()
            .into_iter()
            .filter(|element| element.path().last() == Some(&"message-bubble".into()))
            .collect();
        assert!(
            !visible.is_empty() && visible.len() < 30,
            "{}",
            visible.len()
        );
        assert!(
            visible
                .iter()
                .all(|element| element.value() != Some("Please check change 399."))
        );
    });
}

#[test]
fn the_model_menu_changes_the_next_message_setting_with_the_keyboard() {
    let mut talk = Talk::open(example::key(Scene::Login));
    talk.click("conversation-model");
    talk.frame(|window, cx| {
        window.press("down", cx);
        window.press("enter", cx);
    });
    let (state, key) = (talk.app.state.clone(), talk.key.clone());
    talk.frame(|_, cx| {
        let info = &state.read(cx).session(&key).unwrap().session.info;
        assert_eq!(info.settings[MODEL], "gpt-6.3-astra-mini");
    });
}

#[test]
fn unread_model_replies_stop_blocking_send_on_news_or_after_ten_seconds() {
    use essorun_desktop::daemon::{Failure, News};

    for reconnect in [true, false] {
        let mut talk = Talk::open(example::key(Scene::Login));
        talk.wait();
        let key = talk.key.clone();
        let state = talk.app.state.clone();
        let old = talk.app.snapshot(&key.machine);
        talk.app.line(&key, Line::Silent);
        talk.frame(|window, cx| window.input("Keep this draft.", cx));
        talk.click("conversation-model");
        talk.frame(|window, cx| {
            window.press("down", cx);
            window.press("enter", cx);
        });
        let operation = Operation::Set(key.clone(), MODEL.into());
        let draft = DraftKey::Session(key.clone());
        talk.frame(|window, cx| {
            assert_eq!(
                state.read(cx).operation(&operation),
                Some(&Delivery::Sending)
            );
            assert_eq!(window.find("send-message").disabled(), Some(true));
        });
        if reconnect {
            talk.app.tell(&key.machine, Ok(News::Snapshot(old)));
        } else {
            talk.app.wait(Duration::from_secs(10));
        }
        talk.frame(|window, cx| {
            assert_eq!(
                state.read(cx).operation(&operation),
                Some(&Delivery::NotSent(Failure::NoAnswer))
            );
            assert_ne!(window.find("send-message").disabled(), Some(true));
            assert_eq!(state.read(cx).draft(&draft), "Keep this draft.");
        });
        talk.app.line(&key, Line::Up);
        talk.frame(|_, cx| {
            assert_eq!(state.read(cx).operation(&operation), Some(&Delivery::Sent));
            assert_eq!(
                state.read(cx).session(&key).unwrap().session.info.settings[MODEL],
                "gpt-6.3-astra-mini"
            );
        });
    }
}

/// Parts that are as small as they can be, and a middle one.
#[test]
#[ignore = "Needs graphics to take a picture"]
fn small_parts() {
    for (width, height) in [(280., 160.), (400., 300.)] {
        for (name, scene) in [("question", Scene::Login), ("working", Scene::Translate)] {
            picture_of(
                &format!("{name}-{width}x{height}"),
                (width, height),
                || {
                    let mut memory = app::drawn_memory();
                    memory.tabs = Tabs::single(vec![Tab::Session(example::key(scene))], 0);
                    memory.show_list = false;
                    memory
                },
                wait_for_answers,
            );
        }
    }
}

/// Three narrow parts beside each other, without the list.
#[test]
#[ignore = "Needs graphics to take a picture"]
fn narrow_parts() {
    picture_of(
        "narrow-parts",
        (1000., 600.),
        || {
            let session = |scene| Tab::Session(example::key(scene));
            let mut memory = app::drawn_memory();
            memory.tabs = Tabs::single(vec![session(Scene::Login)], 0);
            for (part, scene) in [(1, Scene::Styles), (2, Scene::Translate)] {
                memory
                    .tabs
                    .open(session(scene), Place::Split(part, Axis::Right));
            }
            memory.show_list = false;
            memory
        },
        wait_for_answers,
    );
}

/// The states that have no drawing.
#[test]
#[ignore = "Needs graphics to take a picture"]
fn states_that_are_not_drawn() {
    let memory = || {
        let mut memory = app::drawn_memory();
        memory.tabs = Tabs::single(vec![Tab::Session(session(8))], 0);
        memory
    };
    let state = |state, reason: Option<&str>| Item::State {
        state,
        reason: reason.map(str::to_owned),
    };
    let add = |app: &mut DesktopTest, items: Vec<Item>| {
        let key = session(8);
        let machine = app.example.machine(&key.machine).unwrap();
        for item in items {
            machine.add_entry(&key.id, item);
        }
        app.hidden.update(|window, cx| window.render_frame(cx));
    };
    let size = (app::WIDTH, app::HEIGHT);
    picture_of("a-message-waits", size, memory, |app| {
        let build = ToolStep {
            title: Some("Build the project".into()),
            state: Some(ToolState::Failed),
            input: Some("make all".into()),
            output: Some("Compiling\nerror: a file is missing".into()),
            exit: Some(2),
            files: vec!["Makefile".into()],
            ..step("build")
        };
        let plan = |text: &str, done| PlanStep {
            text: text.into(),
            done,
        };
        let steps = vec![plan("Build it", true), plan("Test it", false)];
        let text = |text: &str| Item::Text { text: text.into() };
        let items = vec![
            Item::User {
                files: Vec::new(),
                text: "def f():\n    return *1*".into(),
            },
            state(SessionState::Working, None),
            Item::Plan { steps },
            Item::Thought {
                text: "The file could be ignored.".into(),
            },
            Item::Tool(build),
            text("One file is missing. See [the bug](https://example.com/bug)."),
            state(
                SessionState::Working,
                Some("Now the message \"Test it\" is sent."),
            ),
            text("I cannot test it."),
            state(SessionState::Ready, Some(WAITS)),
        ];
        add(app, items);
        app.hidden
            .update(|window, cx| window.click(("steps", 3_usize), cx));
    });
    picture_of("nothing-to-read", size, memory, |app| {
        let question = |step| Item::Question {
            step,
            choices: yes_or_no(),
        };
        let change = ToolStep {
            title: Some("Change a file".into()),
            files: vec!["src/receipt.css".into()],
            output: Some("src/receipt.css\n.receipt {\n  color: black;\n}".into()),
            ..step("change")
        };
        add(app, vec![question(change), question(step("unknown"))]);
        wait_for_answers(app);
    });
    picture_of("waits-for-a-place", size, memory, |app| {
        add(app, vec![state(SessionState::Waiting, None)]);
    });
}

#[test]
fn the_retry_card_explains_connector_and_project_failures_and_respects_the_worktree() {
    let mut talk = Talk::open(example::key(Scene::Login));
    talk.key = example::key(Scene::SignIn);
    show_sign_in_problem(&mut talk.app);
    let state = talk.app.state.clone();
    let key = talk.key.clone();
    let waiting = " The message \"Check it\" was not sent and still waits. It goes to the agent before your next one. Continue to send it now, or cancel to drop it.";
    let fail = |talk: &mut Talk, reason| {
        talk.add([Item::State {
            state: SessionState::Failed,
            reason: Some(format!("{reason}{waiting}")),
        }]);
        talk.wait();
    };
    fail(
        &mut talk,
        "Codex cannot work on this machine: the connector is not installed in connectors/codex-acp.",
    );
    talk.frame(|window, _| {
        assert_eq!(
            window.find("agent-start-problem").label(),
            Some("Codex could not start")
        );
        assert!(
            window
                .try_find_by_label("essorun connectors install")
                .is_some()
        );
        assert!(window.try_find("start-with-agent").is_some());
    });

    let mut session = talk.frame(|_, cx| state.read(cx).session(&key).unwrap().session.clone());
    session.info.new_worktree = false;
    talk.app.tell(&key.machine, Ok(News::Session(session)));
    talk.frame(|window, _| {
        assert!(window.try_find("start-with-agent").is_none());
        assert_ne!(window.find("retry").disabled(), Some(true));
    });
    let mut session = talk.frame(|_, cx| state.read(cx).session(&key).unwrap().session.clone());
    session.info.new_worktree = true;
    talk.app.tell(&key.machine, Ok(News::Session(session)));
    fail(&mut talk, "The setup command failed with the code 1.");
    talk.frame(|window, _| {
        assert_eq!(
            window.find("agent-start-problem").label(),
            Some("The session could not start")
        );
        assert!(window.try_find("problem-command").is_none());
        assert!(window.try_find("start-with-agent").is_none());
        assert_ne!(window.find("retry").disabled(), Some(true));
    });
}
