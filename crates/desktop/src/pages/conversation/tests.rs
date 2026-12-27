mod speed;

use super::{markdown::web_address, questions::choice_cards};
use crate::{
    app,
    testing::{DesktopTest, picture_of, wait_for_answers},
};
use essorun_blocks::look::Theme;
use essorun_core::{
    api::{AnswerChoice, Item, PlanStep, SessionState, ToolState, ToolStep},
    id::Id,
};
use essorun_desktop::{
    conversation::{Question, Turn},
    daemon::Key,
    example::{self, Line, Scene},
    memory::DraftKey,
    state::{Delivery, MODEL, Operation},
    tabs::{Tab, Tabs},
};
use gpui_kit::{
    App, Window, point, px,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use std::time::Duration;

fn conversation(key: &Key, width: f32, height: f32) -> DesktopTest {
    let mut memory = app::drawn_memory();
    memory.tabs = Tabs::single(vec![Tab::Session(key.clone())], 0);
    DesktopTest::open(Theme::Dark, width, height, memory, false)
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
        // The lines above the turns.
        near(row(1).top(), 112.);
        near(row(3).top(), 192.);
        near(row(4).top(), 228.);
        near(row(6).top(), 328.);
        let card = window.find(format!("permission-{number}-0")).bounds();
        near(card.left(), 567.);
        near(card.top(), 452.);
        let message = window.find_by_label("Message");
        assert_eq!(message.placeholder(), Some("Write to Codex"));
        for label in ["Terminal", "Changed files, 4", "Workspace access"] {
            assert_eq!(window.find_by_label(label).disabled(), Some(true));
        }
    });
}

#[test]
fn return_retries_a_draft_after_stop_and_shift_return_keeps_editing() {
    let mut talk = Talk::open(example::key(Scene::Translate));
    let words = "Check the wording.\nKeep it polite.";
    let draft = DraftKey::Session(talk.key.clone());
    let state = talk.app.state.clone();
    talk.click("message-box");
    talk.frame(|window, cx| window.input("Check the wording.", cx));
    talk.frame(|window, cx| window.press("shift-enter", cx));
    talk.frame(|window, cx| window.input("Keep it polite.", cx));
    talk.frame(|window, cx| {
        assert_eq!(state.read(cx).draft(&draft), words);
        assert_eq!(state.read(cx).delivery(&draft), None);
        window.press("enter", cx);
    });
    talk.frame(|_, cx| {
        assert_eq!(state.read(cx).draft(&draft), words);
        let delivery = state.read(cx).delivery(&draft);
        assert!(matches!(delivery, Some(Delivery::NotSent(_))));
    });
    talk.click("stop");
    talk.click("retry-message");
    assert_eq!(talk.said(words), 1);
    talk.frame(|_, cx| assert_eq!(state.read(cx).draft(&draft), ""));
}

#[test]
fn a_message_without_an_answer_cannot_be_changed_before_it_is_clear() {
    let mut talk = Talk::open(example::key(Scene::Login));
    let key = talk.key.clone();
    talk.rest("You stopped the agent.");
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
        assert_ne!(window.find_by_label("Refuse").disabled(), Some(true));
    });
    talk.click("allow");
    assert_eq!(talk.questions()[0].1, Some(Some("yes".into())));

    talk.add([question(step("t2"))]);
    talk.wait();
    talk.frame(|window, _| assert_eq!(window.find("allow").disabled(), Some(true)));
    talk.click("deny");
    assert_eq!(talk.questions()[1].1, Some(Some("no".into())));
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
    talk.add([Item::Notice { text: WAITS.into() }]);
    assert!(!talk.shows("continue"));
    talk.rest(WAITS);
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
    talk.rest(WAITS);
    assert!(talk.shows("drop"));
    talk.click("drop");
    assert!(!talk.shows("drop"));
    talk.frame(|_, cx| {
        let sent = state.read(cx).operation(&Operation::Drop(key));
        assert!(!matches!(sent, Some(Delivery::NotSent(_))));
    });
    talk.rest(WAITS);
    assert!(talk.shows("continue"));
    talk.add([Item::User { text: "No.".into() }]);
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
    talk.click("message-box");
    talk.frame(|window, cx| {
        window.input("Go on.", cx);
        window.press("enter", cx);
    });
    talk.frame(|window, _| {
        assert_eq!(window.find("stop").label(), Some("Stop"));
        assert_ne!(window.find("stop").disabled(), Some(true));
    });
}

#[test]
fn a_waiting_job_cannot_be_continued_here() {
    let mut talk = Talk::open(session(220));
    talk.rest(WAITS);
    assert!(!talk.shows("continue"));
    assert!(!talk.shows("drop"));
}

#[test]
fn a_session_that_waits_for_a_place_can_be_stopped() {
    let mut talk = Talk::open(session(8));
    talk.add([
        Item::User {
            text: "Test it.".into(),
        },
        Item::State {
            state: SessionState::Waiting,
            reason: None,
        },
    ]);
    talk.click("stop");
    let state = talk.app.state.clone();
    let key = talk.key.clone();
    talk.frame(|_, cx| {
        let info = &state.read(cx).session(&key).unwrap().session.info;
        assert_eq!(info.state, SessionState::Ready);
    });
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
    talk.click("stop");
    assert_eq!(talk.questions()[0].1, Some(None));
}

#[test]
fn a_message_of_the_user_is_copied_as_it_was_written() {
    let mut talk = Talk::open(session(8));
    let words = "def f():\n    return *1*\n\n\n    x = \"a_b\"";
    talk.add([Item::User { text: words.into() }]);
    talk.frame(|window, cx| {
        let rows = (0..).map_while(|row| window.try_find(("row", row as usize)));
        let bounds = rows.last().unwrap().bounds();
        // Five lines of text, and nothing is left out.
        assert!(bounds.size.height >= px(5. * 20.));
        let start = point(bounds.left() + px(70.5), bounds.top() + px(12.));
        let end = point(bounds.right() - px(20.), bounds.bottom() - px(3.));
        window.drag(start, end, cx);
        window.press("cmd-c", cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some(words));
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
    let run = |input: &str, output: &str| {
        Item::Tool(ToolStep {
            title: Some("Build".into()),
            state: Some(ToolState::Running),
            input: Some(input.into()),
            output: Some(output.into()),
            ..step("build")
        })
    };
    talk.add([
        Item::User {
            text: "Build it.".into(),
        },
        run("make", "10%"),
    ]);
    talk.frame(|window, cx| window.click(("steps", 3_usize), cx));
    talk.frame(|window, _| {
        assert_eq!(window.find("tool-command").label(), Some("make"));
        assert_eq!(window.find(("line", 0_usize)).value(), Some("10%"));
    });
    talk.add([run("make all", "20%")]);
    talk.frame(|window, _| {
        assert_eq!(window.find("tool-command").label(), Some("make all"));
        assert_eq!(window.find(("line", 0_usize)).value(), Some("20%"));
    });
}

#[test]
fn a_long_turn_draws_only_what_can_be_seen() {
    let mut talk = Talk::open(session(8));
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
