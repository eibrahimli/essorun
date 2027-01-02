//! Hidden app windows, with the example machines at the time of the drawings.

use crate::app::{self, HEIGHT, WIDTH};
use essorun_blocks::{look::Theme, testing::Hidden};
use essorun_core::api::{Problem, SessionState};
use essorun_desktop::{
    clock::Clock,
    conversation::Turn,
    daemon::{Daemon as _, Failure, Key, MachineId, News, Snapshot},
    example::{self, Example, Fault, Line, Scene},
    memory::{Disk, Draft, DraftKey, Memory, Writer},
    state::{AppState, Delivery, Denial, Operation},
    tabs::{Axis, Place, Tab, Tabs},
};
use futures::{FutureExt as _, StreamExt as _};
use gpui_kit::{
    AppContext as _, Entity, px,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use std::{path::PathBuf, time::Duration};

mod empty;
mod jobs;

pub struct DesktopTest {
    pub hidden: Hidden,
    pub state: Entity<AppState>,
    pub example: Example,
}

impl DesktopTest {
    pub fn open(theme: Theme, width: f32, height: f32, memory: Memory, pictures: bool) -> Self {
        Self::build(theme, (width, height), memory, None, pictures)
    }

    pub fn build(
        theme: Theme,
        (width, height): (f32, f32),
        memory: Memory,
        writer: Option<Writer>,
        pictures: bool,
    ) -> Self {
        Self::at_start(
            theme,
            (width, height),
            memory,
            writer,
            pictures,
            example::Start::Drawn,
        )
    }

    fn at_start(
        theme: Theme,
        (width, height): (f32, f32),
        memory: Memory,
        writer: Option<Writer>,
        pictures: bool,
        start: example::Start,
    ) -> Self {
        let clock = Clock::manual(example::now(), jiff::tz::TimeZone::UTC);
        let example = Example::at_start(clock.clone(), Default::default(), start);
        Self::with(
            theme,
            (width, height),
            memory,
            writer,
            pictures,
            clock,
            example,
        )
    }

    /// Opens the app again with what it remembered. The machines go on.
    pub fn reopen(mut self, memory: Memory, size: (f32, f32)) -> Self {
        let clock = (self.hidden).update(|_, cx| self.state.read(cx).clock().clone());
        let example = self.example;
        drop((self.hidden, self.state));
        Self::with(Theme::Dark, size, memory, None, false, clock, example)
    }

    pub(crate) fn with(
        theme: Theme,
        (width, height): (f32, f32),
        memory: Memory,
        writer: Option<Writer>,
        pictures: bool,
        clock: Clock,
        example: Example,
    ) -> Self {
        let connections = example.connections();
        let mut state = None;
        let build = |window: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
            app::menus(cx);
            let entity = cx.new(|cx| AppState::new(clock, memory, writer, connections, cx));
            state = Some(entity.clone());
            app::content(entity, window, cx)
        };
        let hidden = if pictures {
            Hidden::open(theme, width, height, build)
        } else {
            Hidden::layout(theme, width, height, build)
        };
        let mut app = Self {
            hidden,
            state: state.unwrap(),
            example,
        };
        app.advance(example::VISIT);
        app
    }

    /// Lets the timers of the app run, such as the pauses between two tries.
    pub fn wait(&mut self, time: Duration) {
        self.hidden.cx.background_executor().advance_clock(time);
        self.hidden.update(|_, _| {});
    }

    pub fn line(&mut self, session: &Key, line: Line) {
        self.example
            .machine(&session.machine)
            .unwrap()
            .set_line(line);
        self.hidden.update(|_, _| {});
    }

    /// All that one example machine tells a new window.
    pub fn snapshot(&self, machine: &MachineId) -> Snapshot {
        let mut news = self.example.machine(machine).unwrap().watch();
        let Some(Some(Ok(News::Snapshot(snapshot)))) = news.next().now_or_never() else {
            panic!("a first snapshot")
        };
        snapshot
    }

    /// Sends news from a machine without changing the example.
    pub fn tell(&mut self, machine: &MachineId, news: Result<News, Failure>) {
        self.example.machine(machine).unwrap().tell(news);
        self.hidden.update(|window, cx| window.render_frame(cx));
    }

    /// Waits for work outside the window, such as a write to the disk.
    pub fn wait_until(&mut self, done: impl Fn(&AppState) -> bool) {
        for _ in 0..1000 {
            if self.hidden.update(|_, cx| done(self.state.read(cx))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the work did not end");
    }

    pub fn advance(&mut self, time: Duration) {
        self.hidden.update(|_, cx| {
            self.state.update(cx, |state, cx| {
                state.advance(time, cx);
                self.example.advance();
            })
        });
    }
}

#[test]
fn opens_list_rows_and_switches_and_closes_tabs_with_the_keyboard() {
    let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, app::drawn_memory(), false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let strip = window.find_by_label("Tabs");
        assert_eq!(strip.bounds().left(), px(264.));
        assert_eq!(strip.bounds().size.height, px(34.));
        window.click("project-shop", cx);
        assert_eq!(
            app.state.read(cx).tabs().active_part().active(),
            &Tab::Project("shop".into())
        );
        window.press("cmd-1", cx);
        assert_eq!(
            app.state.read(cx).tabs().active_part().active(),
            &Tab::Session(example::key(Scene::Login))
        );
        window.press("ctrl-tab", cx);
        assert_eq!(
            app.state.read(cx).tabs().active_part().active(),
            &Tab::Session(example::key(Scene::Translate))
        );
        window.press("cmd-n", cx);
        assert!(matches!(
            app.state.read(cx).tabs().active_part().active(),
            Tab::NewSession(_)
        ));
        window.press("cmd-w", cx);
        assert!(matches!(
            app.state.read(cx).tabs().active_part().active(),
            Tab::Project(_)
        ));
        window.click("hide-list", cx);
        assert!(window.find_by_label("Tabs").bounds().left() >= px(74.));
        window.click("show-list", cx);
        assert_eq!(window.find_by_label("Tabs").bounds().left(), px(264.));
    });
}

#[test]
fn split_actions_are_available_only_where_a_part_fits() {
    let mut app = DesktopTest::open(Theme::Light, 824., 319., app::drawn_memory(), false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find_by_label("Split right").disabled(), Some(true));
        window.press("cmd-\\", cx);
        assert_eq!(app.state.read(cx).tabs().tree.parts().count(), 1);
    });
}

fn count(state: &AppState, key: &Key, message: &str) -> usize {
    let turns = &state.conversation(key).unwrap().history.turns;
    turns
        .iter()
        .filter(|turn| matches!(turn, Turn::User { text, .. } if text == message))
        .count()
}

/// Opens a session whose agent is ready for a message.
fn ready() -> (Key, DraftKey, DesktopTest) {
    let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, app::drawn_memory(), false);
    let key = example::key(Scene::Login);
    app.hidden.update(|_, cx| {
        app.state
            .update(cx, |state, cx| state.stop(key.clone(), cx))
    });
    (key.clone(), DraftKey::Session(key), app)
}

#[test]
fn a_message_without_an_answer_is_held_and_arrives_only_once() {
    const TEXT: &str = "Delete the old table.";
    let (key, draft, mut app) = ready();
    app.line(&key, Line::Silent);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.click("message-box", cx);
        window.input(TEXT, cx);
        window.press("enter", cx);
    });
    app.wait(Duration::from_secs(8));
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            app.state.read(cx).delivery(&draft),
            Some(&Delivery::NotSent(Failure::NoAnswer))
        );
        window.click("message-box", cx);
        window.input(" Now.", cx);
        window.press("enter", cx);
    });
    app.hidden.update(|_, cx| {
        assert_eq!(app.state.read(cx).draft(&draft), TEXT);
        app.state.update(cx, |state, cx| {
            state.set_draft(draft.clone(), format!("{TEXT}x"), cx);
            state.set_draft(draft.clone(), TEXT.into(), cx);
        });
    });
    app.line(&key, Line::Up);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.click("retry-message", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(app.state.read(cx).draft(&draft), "");
        assert_eq!(count(app.state.read(cx), &key, TEXT), 1);
        window.input("Thanks.", cx);
    });
    app.hidden
        .update(|_, cx| assert_eq!(app.state.read(cx).draft(&draft), "Thanks."));
}

#[test]
fn a_refusal_before_lookup_keeps_an_unanswered_message_held() {
    let (key, draft, mut app) = ready();
    let send = |app: &mut DesktopTest| {
        app.hidden.update(|_, cx| {
            app.state.update(cx, |state, cx| {
                state.say(key.clone(), "Check it.".into(), cx)
            })
        })
    };
    app.line(&key, Line::Silent);
    send(&mut app);
    app.wait(Duration::from_secs(8));
    app.line(&key, Line::Up);
    app.example
        .machine(&key.machine)
        .unwrap()
        .fail_next_message(Fault::Refuse);
    send(&mut app);
    app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        assert!(state.unconfirmed(&draft).is_some());
        assert_eq!(state.draft(&draft), "Check it.");
    });
    send(&mut app);
    app.hidden.update(|_, cx| {
        assert_eq!(app.state.read(cx).delivery(&draft), Some(&Delivery::Sent));
        assert_eq!(count(app.state.read(cx), &key, "Check it."), 1);
    });
}

#[test]
fn a_message_waits_out_a_short_break_and_can_be_changed_after_a_long_one() {
    let (key, draft, mut app) = ready();
    let say = |app: &mut DesktopTest, text: &str| {
        app.hidden.update(|_, cx| {
            app.state
                .update(cx, |state, cx| state.say(key.clone(), text.into(), cx))
        })
    };
    app.line(&key, Line::Down);
    say(&mut app, "Check the tests.");
    app.wait(Duration::from_secs(8));
    app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        assert_eq!(
            state.delivery(&draft),
            Some(&Delivery::NotSent(Failure::Offline))
        );
        assert!(state.unconfirmed(&draft).is_none());
    });
    say(&mut app, "Check all tests.");
    app.wait(Duration::from_secs(2));
    app.hidden.update(|_, cx| {
        assert_eq!(
            app.state.read(cx).delivery(&draft),
            Some(&Delivery::Sending)
        );
        app.state
            .update(cx, |state, cx| state.read_history(key.clone(), cx));
    });
    app.line(&key, Line::Up);
    app.wait(Duration::from_secs(1));
    app.hidden.update(|_, cx| {
        app.state
            .update(cx, |state, cx| state.read_history(key.clone(), cx))
    });
    app.hidden.update(|_, cx| {
        assert_eq!(app.state.read(cx).delivery(&draft), Some(&Delivery::Sent));
        assert_eq!(count(app.state.read(cx), &key, "Check the tests."), 0);
        assert_eq!(count(app.state.read(cx), &key, "Check all tests."), 1);
    });
}

#[test]
fn the_history_confirms_an_answer_whose_reply_got_lost() {
    let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, app::drawn_memory(), false);
    let key = example::key(Scene::Login);
    app.line(&key, Line::Silent);
    let number = app.hidden.update(|_, cx| {
        app.state.update(cx, |state, cx| {
            let history = &state.conversation(&key).unwrap().history;
            let number = history.open_question().unwrap().number;
            state.answer(key.clone(), number, "yes".into(), cx);
            number
        })
    });
    app.wait(Duration::from_secs(8));
    app.hidden.update(|_, cx| {
        let answer = Operation::Answer(key.clone(), number);
        assert_eq!(app.state.read(cx).operation(&answer), Some(&Delivery::Sent));
    });
}

#[test]
fn the_result_of_a_stop_is_forgotten_with_the_work_it_was_about() {
    let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, app::drawn_memory(), false);
    let key = example::key(Scene::Translate);
    let stop = Operation::Stop(key.clone());
    let press = |app: &mut DesktopTest| {
        app.hidden.update(|_, cx| {
            app.state
                .update(cx, |state, cx| state.stop(key.clone(), cx))
        })
    };
    app.line(&key, Line::Down);
    press(&mut app);
    app.hidden.update(|_, cx| {
        assert_eq!(
            app.state.read(cx).operation(&stop),
            Some(&Delivery::NotSent(Failure::Offline))
        )
    });
    app.line(&key, Line::Up);
    app.wait(Duration::from_secs(2));
    app.hidden
        .update(|_, cx| assert_eq!(app.state.read(cx).operation(&stop), None));
    press(&mut app);
    app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        assert_eq!(
            state.session(&key).unwrap().session.info.state,
            SessionState::Ready
        );
        assert_eq!(state.operation(&stop), None);
    });
}

const REASON: &str = "Use the package that we have.";

/// A question with a reason for its denial, which was written but not sent.
struct Asked {
    app: DesktopTest,
    key: Key,
    number: u64,
}

impl Asked {
    fn new(scene: Scene) -> Self {
        let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, app::drawn_memory(), false);
        let key = example::key(scene);
        app.hidden.update(|_, cx| {
            app.state.update(cx, |state, cx| {
                state.open_tab(Tab::Session(key.clone()), Place::Current, cx);
                state.read_history(key.clone(), cx);
            })
        });
        let number = app.hidden.update(|_, cx| {
            app.state.update(cx, |state, cx| {
                let history = &state.conversation(&key).unwrap().history;
                let number = history.open_question().unwrap().number;
                let draft = DraftKey::Denial(key.clone(), number);
                state.set_draft(draft, REASON.into(), cx);
                number
            })
        });
        Self { app, key, number }
    }

    fn deny(&mut self) {
        self.app.hidden.update(|_, cx| {
            self.app.state.update(cx, |state, cx| {
                state.deny_with_reason(self.key.clone(), self.number, cx)
            })
        });
    }

    /// Where the denial is, and how often the agent got the reason.
    fn now(&mut self) -> (Denial, usize) {
        self.app.hidden.update(|_, cx| {
            let state = self.app.state.read(cx);
            let draft = DraftKey::Denial(self.key.clone(), self.number);
            let denial = state.denial(&self.key, self.number).unwrap();
            let kept = if denial == Denial::Sent { "" } else { REASON };
            assert_eq!(state.draft(&draft), kept);
            (denial, count(state, &self.key, REASON))
        })
    }

    fn state(&mut self) -> SessionState {
        self.app.hidden.update(|_, cx| {
            let state = self.app.state.read(cx);
            state.session(&self.key).unwrap().session.info.state
        })
    }

    fn daemon(&self) -> &example::ExampleDaemon {
        self.app.example.machine(&self.key.machine).unwrap()
    }
}

#[test]
fn a_reason_goes_to_the_agent_after_the_denial_and_the_stop() {
    let mut asked = Asked::new(Scene::Pdf);
    asked.deny();
    assert_eq!(asked.now(), (Denial::Stopping, 0));
    asked.app.advance(Duration::from_secs(1));
    assert_eq!(asked.now(), (Denial::Stopping, 0));
    asked.app.advance(Duration::from_secs(1));
    assert_eq!(asked.now(), (Denial::Sent, 1));
    asked.app.hidden.update(|_, cx| {
        let state = asked.app.state.read(cx);
        let history = &state.conversation(&asked.key).unwrap().history;
        let rest = history.last_rest().unwrap();
        assert_eq!(rest.reason.as_deref(), Some("You stopped the agent."));
        let Some(Turn::User { number, .. }) = history
            .turns
            .iter()
            .rev()
            .find(|turn| matches!(turn, Turn::User { .. }))
        else {
            panic!("the reason")
        };
        assert!(asked.number < rest.number && rest.number < *number);
    });
}

#[test]
fn a_denial_finishes_with_its_tab_closed() {
    let mut asked = Asked::new(Scene::Pdf);
    asked.deny();
    let session = Tab::Session(asked.key.clone());
    asked.app.hidden.update(|_, cx| {
        asked.app.state.update(cx, |state, cx| {
            let (part, index) = state.tabs().location(&session).unwrap();
            state.close_tab(part, index, cx);
        });
    });
    asked.app.advance(Duration::from_secs(2));
    asked.app.hidden.update(|_, cx| {
        let state = asked.app.state.read(cx);
        assert_eq!(state.denial(&asked.key, asked.number), Some(Denial::Sent));
        assert!(state.conversation(&asked.key).is_none());
    });
}

#[test]
fn a_denial_without_a_reason_lets_the_agent_work_on() {
    let mut asked = Asked::new(Scene::Pdf);
    asked.app.hidden.update(|_, cx| {
        asked.app.state.update(cx, |state, cx| {
            state.answer(asked.key.clone(), asked.number, "no".into(), cx)
        })
    });
    asked.app.advance(Duration::from_secs(20));
    assert_eq!(asked.state(), SessionState::Working);
}

#[test]
fn a_reason_stays_when_the_agent_does_not_stop_in_time() {
    let mut asked = Asked::new(Scene::Pdf);
    asked
        .daemon()
        .stop_slowly(&asked.key.id, Duration::from_secs(60));
    asked.deny();
    asked.app.wait(Duration::from_secs(31));
    assert!(matches!(asked.now(), (Denial::NotSent(_), 0)));
    asked.app.advance(Duration::from_secs(60));
    assert!(matches!(asked.now(), (Denial::NotSent(_), 0)));
    asked.deny();
    assert_eq!(asked.now(), (Denial::Sent, 1));
}

#[test]
fn a_reason_stays_when_the_stop_fails_and_the_next_try_stops_again() {
    let mut asked = Asked::new(Scene::Pdf);
    asked.daemon().fail_next_stop(Fault::Refuse);
    asked.deny();
    assert!(matches!(asked.now(), (Denial::NotSent(_), 0)));
    assert_eq!(asked.state(), SessionState::Working);
    asked.deny();
    assert_eq!(asked.now(), (Denial::Stopping, 0));
    asked.app.advance(Duration::from_secs(2));
    assert_eq!(asked.now(), (Denial::Sent, 1));
}

#[test]
fn a_denial_with_lost_answers_sends_its_reason_only_once() {
    let mut asked = Asked::new(Scene::Login);
    asked.app.line(&asked.key, Line::Silent);
    asked.deny();
    assert_eq!(asked.now().0, Denial::Denying);
    asked.app.wait(Duration::from_secs(8));
    assert_eq!(asked.now(), (Denial::Sending, 1));
    asked.app.wait(Duration::from_secs(8));
    assert_eq!(asked.now(), (Denial::NotSent(Failure::NoAnswer), 1));
    asked.app.line(&asked.key, Line::Up);
    asked.deny();
    assert_eq!(asked.now(), (Denial::Sent, 1));
}

#[test]
fn a_denial_that_did_not_arrive_neither_stops_nor_sends() {
    let mut asked = Asked::new(Scene::Pdf);
    asked.app.line(&asked.key, Line::Down);
    asked.deny();
    asked.app.wait(Duration::from_secs(8));
    assert_eq!(asked.now(), (Denial::NotSent(Failure::Offline), 0));
    asked.app.line(&asked.key, Line::Up);
    asked.app.advance(Duration::from_secs(20));
    assert_eq!(asked.state(), SessionState::NeedsYou);
}

#[test]
fn a_reason_never_takes_a_waiting_message_along() {
    let mut asked = Asked::new(Scene::Login);
    asked
        .daemon()
        .leave_waiting(&asked.key.id, "Delete the branch.");
    asked.deny();
    let check = |asked: &mut Asked| {
        let (Denial::NotSent(reason), 0) = asked.now() else {
            panic!("the reason waits");
        };
        assert!(reason.to_string().contains("Choose Continue or Drop"));
    };
    check(&mut asked);
    assert_eq!(asked.state(), SessionState::Ready);
    asked.deny();
    check(&mut asked);
    asked.app.hidden.update(|_, cx| {
        asked
            .app
            .state
            .update(cx, |state, cx| state.drop_waiting(asked.key.clone(), cx));
    });
    asked.deny();
    assert_eq!(asked.now(), (Denial::Sent, 1));
}

#[test]
fn a_stale_permission_click_cannot_answer_and_unmerged_work_is_refused() {
    let mut app = DesktopTest::open(Theme::Light, WIDTH, HEIGHT, app::drawn_memory(), false);
    let key = example::key(Scene::Pdf);
    app.hidden.update(|_, cx| {
        app.state
            .update(cx, |state, cx| state.read_history(key.clone(), cx))
    });
    let question = app.hidden.update(|_, cx| {
        app.state
            .read(cx)
            .conversation(&key)
            .unwrap()
            .history
            .open_question()
            .unwrap()
            .number
    });
    let old = Operation::Answer(key.clone(), question - 1);
    let unmerged = essorun_desktop::daemon::Key {
        machine: key.machine.clone(),
        id: "0000000000000006".to_owned().try_into().unwrap(),
    };
    app.hidden.update(|_, cx| {
        app.state.update(cx, |state, cx| {
            state.answer(key.clone(), question - 1, "allow".into(), cx);
            let info = state.session(&unmerged).unwrap().session.info.clone();
            state.delete_checked(unmerged.clone(), info, None, cx);
        })
    });
    app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        assert_eq!(
            state.operation(&old),
            Some(&Delivery::NotSent(Failure::Refused(Problem::QuestionGone)))
        );
        assert_eq!(
            state
                .conversation(&key)
                .unwrap()
                .history
                .open_question()
                .unwrap()
                .number,
            question
        );
        assert!(matches!(
            state.operation(&Operation::Delete(unmerged.clone())),
            Some(Delivery::NotSent(Failure::Refused(
                Problem::UnmergedWork { .. }
            )))
        ));
        assert!(state.session(&unmerged).is_some());
    });
}

#[test]
fn stopping_for_delete_requires_a_new_confirmation_of_the_work() {
    let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, app::drawn_memory(), false);
    let key = Key {
        id: "0000000000000006".to_owned().try_into().unwrap(),
        ..example::key(Scene::Login)
    };
    app.hidden.update(|_, cx| {
        app.state.update(cx, |state, cx| {
            state.say(key.clone(), "Check the changes.".into(), cx);
        });
    });
    app.hidden.update(|_, cx| {
        app.state
            .update(cx, |state, cx| state.ask_delete(key.clone(), cx))
    });
    app.example
        .machine(&key.machine)
        .unwrap()
        .stop_slowly(&key.id, Duration::from_secs(10));
    click_delete_button(&mut app, "confirm-delete", false);
    click_delete_button(&mut app, "stop-for-delete", true);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("delete-detail").value(),
            Some("Waiting for the agent to stop…")
        );
        assert!(window.try_find("delete-state").is_none());
    });
    app.advance(Duration::from_secs(10));
    wait_for_delete_view(&mut app, "delete-state");
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(app.state.read(cx).session(&key).is_some());
        assert!(window.try_find("delete-state").is_some());
    });
    click_delete_button(&mut app, "confirm-delete", false);
    wait_for_delete_view(&mut app, "delete-detail");
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .find("delete-detail")
                .value()
                .unwrap()
                .contains("3 commits and 2 changed files")
        );
        assert!(app.state.read(cx).session(&key).is_some());
    });
    click_delete_button(&mut app, "confirm-delete", true);
    app.hidden
        .update(|_, cx| assert!(app.state.read(cx).session(&key).is_none()));
}

#[test]
fn changed_delete_review_shows_the_current_title_before_asking_again() {
    let mut app = DesktopTest::open(Theme::Light, WIDTH, HEIGHT, app::drawn_memory(), false);
    let key = Key {
        id: "0000000000000006".to_owned().try_into().unwrap(),
        ..example::key(Scene::Login)
    };
    app.hidden.update(|_, cx| {
        app.state
            .update(cx, |state, cx| state.ask_delete(key.clone(), cx))
    });
    click_delete_button(&mut app, "confirm-delete", false);
    app.hidden.update(|_, cx| {
        app.state.update(cx, |state, cx| {
            state.rename(key.clone(), "Changed in the terminal".into(), cx)
        })
    });
    click_delete_button(&mut app, "confirm-delete", false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("confirm-delete").disabled(), Some(true));
        assert!(app.state.read(cx).session(&key).is_some());
    });
    click_delete_button(&mut app, "review-delete-again", true);
    wait_for_delete_view(&mut app, "delete-state");
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("delete-subject").value(),
            Some("Changed in the terminal")
        );
        assert!(app.state.read(cx).session(&key).is_some());
    });
    click_delete_button(&mut app, "confirm-delete", false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("confirm-delete").label(), Some("Delete anyway"));
        assert!(app.state.read(cx).session(&key).is_some());
    });
}

fn wait_for_delete_view(app: &mut DesktopTest, id: &'static str) {
    for _ in 0..100 {
        if app.hidden.update(|window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_some()
        }) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the delete dialog did not show {id}");
}

fn click_delete_button(app: &mut DesktopTest, id: &'static str, keyboard: bool) {
    app.hidden.update(|window, cx| window.render_frame(cx));
    app.wait(Duration::from_millis(310));
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        if keyboard {
            for _ in 0..6 {
                if window.find(id).focused() == Some(true) {
                    break;
                }
                window.press("tab", cx);
            }
            assert_eq!(window.find(id).focused(), Some(true));
            window.press("space", cx);
        } else {
            window.click(id, cx);
        }
    });
}

#[test]
fn starting_a_session_keeps_a_refused_draft_then_prepares_and_finishes() {
    use essorun_core::{api::NewSession, id::Id};
    let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, app::drawn_memory(), false);
    let id = app.hidden.update(|_, cx| {
        app.state.update(cx, |state, cx| {
            state.new_tab_for("shop".into(), Place::Current, cx)
        })
    });
    let draft = DraftKey::NewSession(id.clone());
    let machine = example::key(Scene::Login).machine;
    let request = NewSession {
        permission: None,
        files: Vec::new(),
        new_worktree: true,
        id: Id::random(),
        project: "shop".into(),
        agent: "codex".into(),
        message: "Check the checkout totals.".into(),
        settings: Default::default(),
    };
    app.example
        .machine(&machine)
        .unwrap()
        .fail_next_start(Fault::Refuse);
    app.hidden.update(|_, cx| {
        app.state.update(cx, |state, cx| {
            state.start(id.clone(), machine.clone(), request.clone(), cx);
        })
    });
    app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        assert_eq!(state.draft(&draft), request.message);
        assert!(matches!(
            state.delivery(&draft),
            Some(Delivery::NotSent(Failure::Refused(_)))
        ));
        assert_eq!(
            state.tabs().active_part().active(),
            &Tab::NewSession(id.clone())
        );
    });
    app.hidden.update(|_, cx| {
        app.state.update(cx, |state, cx| {
            state.start(id, machine, request, cx);
        })
    });
    let key = app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        let Tab::Session(key) = state.tabs().active_part().active() else {
            panic!("a session tab")
        };
        assert_eq!(
            state.session(key).unwrap().session.info.state,
            SessionState::Preparing
        );
        assert_eq!(state.draft(&draft), "");
        key.clone()
    });
    app.advance(Duration::from_secs(4));
    app.hidden.update(|_, cx| {
        assert_eq!(
            app.state.read(cx).session(&key).unwrap().session.info.state,
            SessionState::Ready
        )
    });
}

#[test]
fn an_unanswered_start_stays_held_when_an_automatic_try_is_refused() {
    use essorun_core::{api::NewSession, id::Id};
    let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, app::drawn_memory(), false);
    let machine = example::key(Scene::Login).machine;
    let id = app.hidden.update(|_, cx| {
        app.state.update(cx, |state, cx| {
            state.new_tab_for("shop".into(), Place::Current, cx)
        })
    });
    let draft = DraftKey::NewSession(id.clone());
    let request = NewSession {
        permission: None,
        files: Vec::new(),
        new_worktree: true,
        id: Id::random(),
        project: "shop".into(),
        agent: "codex".into(),
        message: "Check the checkout totals.".into(),
        settings: Default::default(),
    };
    app.example
        .machine(&machine)
        .unwrap()
        .fail_next_start(Fault::NoAnswer);
    app.hidden.update(|_, cx| {
        app.state.update(cx, |state, cx| {
            state.start(id, machine.clone(), request, cx);
        })
    });
    app.example
        .machine(&machine)
        .unwrap()
        .fail_next_start(Fault::Refuse);
    app.wait(Duration::from_secs(1));
    app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        assert_eq!(
            state.delivery(&draft),
            Some(&Delivery::NotSent(Failure::NoAnswer))
        );
        assert!(state.unconfirmed(&draft).is_some());
    });
}

#[test]
fn failed_and_unconfirmed_drafts_are_in_the_list_after_reopening() {
    let folder = tempfile::tempdir().unwrap();
    let disk = Disk::new(folder.path().join("preferences"));
    let writer = Writer::start(Disk::new(folder.path().join("preferences"))).unwrap();
    let mut app = DesktopTest::build(
        Theme::Dark,
        (WIDTH, HEIGHT),
        app::drawn_memory(),
        Some(writer),
        false,
    );
    let declined = example::key(Scene::Login);
    let unanswered = example::key(Scene::Pdf);
    let tabs = [
        Tab::Session(declined.clone()),
        Tab::Session(unanswered.clone()),
    ];
    app.example
        .machine(&declined.machine)
        .unwrap()
        .fail_next_message(Fault::Refuse);
    let failed = DraftKey::Session(declined.clone());
    let pending = DraftKey::Session(unanswered.clone());
    app.hidden.update(|_, cx| {
        app.state.update(cx, |state, cx| {
            for tab in &tabs {
                state.open_tab(tab.clone(), Place::Current, cx);
            }
            state.say(declined, "Check the tests.".into(), cx);
        })
    });
    app.wait_until(|state| state.draft_not_sent(&failed));
    app.line(&unanswered, Line::Silent);
    app.hidden.update(|_, cx| {
        app.state.update(cx, |state, cx| {
            state.say(unanswered, "Check the build.".into(), cx);
        })
    });
    app.wait_until(|state| state.delivery(&pending) == Some(&Delivery::Sending));
    app.wait(Duration::from_secs(8));
    app.hidden.update(|_, cx| {
        app.state.update(cx, |state, cx| {
            for tab in &tabs {
                let (part, index) = state.tabs().location(tab).unwrap();
                state.close_tab(part, index, cx);
            }
        })
    });
    let quit = app.hidden.update(|_, cx| app.state.read(cx).save_on_quit());
    futures::executor::block_on(quit);
    drop(app);
    let memory = disk.read().unwrap().unwrap();
    let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, memory, false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let state = app.state.read(cx);
        assert!(tabs.iter().all(|tab| state.unsent().contains(tab)));
        assert!(state.has_unconfirmed_draft(&tabs[1]));
    });
}

#[test]
fn an_attempt_is_on_disk_before_delivery_even_without_the_save_timer() {
    for disk_works in [true, false] {
        let parent = tempfile::tempdir().unwrap();
        let folder = parent.path().join("preferences");
        if !disk_works {
            std::fs::write(&folder, "in the way").unwrap();
        }
        let writer = Writer::start(Disk::new(folder.clone())).unwrap();
        let mut app = DesktopTest::build(
            Theme::Dark,
            (WIDTH, HEIGHT),
            app::drawn_memory(),
            Some(writer),
            false,
        );
        let key = example::key(Scene::Login);
        let draft = DraftKey::Session(key.clone());
        app.hidden.update(|_, cx| {
            app.state
                .update(cx, |state, cx| state.stop(key.clone(), cx))
        });
        app.hidden.update(|_, cx| {
            app.state.update(cx, |state, cx| {
                state.say(key.clone(), "Check it.".into(), cx)
            })
        });
        app.wait_until(|state| state.delivery(&draft) == Some(&Delivery::Sent));
        if disk_works {
            let saved = Disk::new(folder).read().unwrap().unwrap();
            assert!(saved.draft(&draft).unwrap().attempt.is_some());
        } else {
            app.hidden
                .update(|_, cx| assert!(app.state.read(cx).unsaved().is_some()));
        }
    }
}

#[test]
fn a_failed_write_is_shown_and_tried_again_and_quitting_saves_at_once() {
    let parent = tempfile::tempdir().unwrap();
    let folder = parent.path().join("preferences");
    use std::{fs, os::unix::fs::PermissionsExt as _};
    fs::create_dir(&folder).unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    let writer = Writer::start(Disk::new(folder.clone())).unwrap();
    let mut app = DesktopTest::build(
        Theme::Dark,
        (WIDTH, HEIGHT),
        app::drawn_memory(),
        Some(writer),
        false,
    );
    let draft = DraftKey::Session(example::key(Scene::Login));
    let write = |app: &mut DesktopTest, text: &str| {
        app.hidden.update(|_, cx| {
            app.state.update(cx, |state, cx| {
                state.set_draft(draft.clone(), text.into(), cx)
            })
        });
    };
    let saved = || {
        let memory = Disk::new(folder.clone()).read().unwrap()?;
        Some(memory.draft(&draft)?.text.clone())
    };
    write(&mut app, "One");
    app.hidden.cx.advance_clock(Duration::from_secs(1));
    app.wait_until(|state| state.unsaved().is_some());
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("unsaved").label(),
            Some("Your texts are not saved.")
        );
        assert!(
            window
                .find("unsaved")
                .description()
                .unwrap()
                .contains("Other people can open this folder. Close it with: chmod 700")
        );
        window.click("hide-list", cx);
        assert!(window.try_find("unsaved").is_some());
    });

    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    app.hidden.cx.advance_clock(Duration::from_secs(2));
    app.wait_until(|state| state.unsaved().is_none());
    assert_eq!(saved().as_deref(), Some("One"));

    write(&mut app, "One two");
    app.hidden.cx.advance_clock(Duration::from_millis(900));
    app.hidden.update(|_, _| {});
    assert_eq!(saved().as_deref(), Some("One"));
    let quit = app.hidden.update(|_, cx| app.state.read(cx).save_on_quit());
    futures::executor::block_on(quit);
    assert_eq!(saved().as_deref(), Some("One two"));
}

fn picture(name: &str, memory: impl Fn() -> Memory, steps: impl Fn(&mut DesktopTest)) {
    picture_of(name, (WIDTH, HEIGHT), memory, steps);
}

pub(crate) fn picture_of(
    name: &str,
    (width, height): (f32, f32),
    memory: impl Fn() -> Memory,
    steps: impl Fn(&mut DesktopTest),
) {
    picture_at_start(name, (width, height), memory, steps, example::Start::Drawn);
}

fn picture_at_start(
    name: &str,
    (width, height): (f32, f32),
    memory: impl Fn() -> Memory,
    steps: impl Fn(&mut DesktopTest),
    start: example::Start,
) {
    for (theme, folder) in [(Theme::Dark, "dark"), (Theme::Light, "light")] {
        if let Some(path) = std::env::var_os("ESSORUN_PICTURES") {
            std::fs::create_dir_all(PathBuf::from(path).join(folder)).unwrap();
        }
        let mut app = DesktopTest::at_start(theme, (width, height), memory(), None, true, start);
        steps(&mut app);
        let _ = app.hidden.picture(&format!("{folder}/{name}"));
    }
}

fn one_extra(tab: Tab) -> Memory {
    let mut memory = app::drawn_memory();
    memory.tabs = Tabs::single(vec![Tab::Session(example::key(Scene::Login)), tab], 1);
    memory
}

fn pairs() -> Memory {
    let mut memory = app::drawn_memory();
    memory.tabs = Tabs::single(
        vec![Scene::Login, Scene::Styles]
            .into_iter()
            .map(|scene| Tab::Session(example::key(scene)))
            .collect(),
        0,
    );
    memory.tabs.open(
        Tab::Session(example::key(Scene::Translate)),
        Place::Split(1, Axis::Right),
    );
    memory.tabs.select(1, 0);
    memory
}

macro_rules! drawing {
    ($test:ident, $name:literal, $memory:expr, $steps:expr) => {
        #[test]
        #[ignore = "Needs graphics to take a picture"]
        fn $test() {
            picture($name, $memory, $steps);
        }
    };
    ($test:ident, $name:literal, $memory:expr, $steps:expr, $start:expr) => {
        #[test]
        #[ignore = "Needs graphics to take a picture"]
        fn $test() {
            picture_at_start($name, (WIDTH, HEIGHT), $memory, $steps, $start);
        }
    };
}

/// Allow and Deny need half a second before they are active.
pub(crate) fn wait_for_answers(app: &mut DesktopTest) {
    app.hidden.update(|window, cx| window.render_frame(cx));
    app.hidden
        .cx
        .background_executor()
        .advance_clock(Duration::from_secs(1));
}

drawing!(
    main_window,
    "main-window",
    app::drawn_memory,
    wait_for_answers
);
drawing!(
    essorun_not_running,
    "essorun-not-running",
    Memory::default,
    |_| {},
    example::Start::NotRunning
);
drawing!(
    no_projects_yet,
    "no-projects-yet",
    Memory::default,
    |_| {},
    example::Start::NoProjects
);
drawing!(
    project_settings,
    "project-settings",
    || one_extra(Tab::Project("shop".into())),
    |app| app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.click("project-settings", cx);
    })
);
drawing!(more_choices, "more-choices", app::drawn_memory, |app| {
    wait_for_answers(app);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.click("more", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.hover("deny-with-reason", cx);
    });
});
pub(crate) struct ConversationPictureStart(pub usize);

impl gpui_kit::Global for ConversationPictureStart {}

fn show_login_from(app: &mut DesktopTest, first: usize) {
    app.hidden.update(|window, cx| {
        cx.set_global(ConversationPictureStart(first));
        cx.refresh_windows();
        window.render_frame(cx);
    });
    wait_for_answers(app);
}

drawing!(two_agents, "two-agents", pairs, |app| {
    show_login_from(app, 2)
});
drawing!(
    four_parts,
    "four-parts",
    crate::parts::tests::four_parts_memory,
    |app| show_login_from(app, 4)
);

#[test]
fn split_conversations_place_the_bubbles_and_cards_as_drawn() {
    for (memory, first, bubbles, cards) in [
        (
            pairs(),
            2,
            &[(428., 84.), (463., 228.), (1090., 84.), (1173., 208.)][..],
            &[(280., 352.)][..],
        ),
        (
            crate::parts::tests::four_parts_memory(),
            4,
            &[
                (463., 84.),
                (556., 534.),
                (584., 658.),
                (1090., 84.),
                (1173., 208.),
                (1142., 484.),
            ][..],
            &[(280., 208.), (869., 588.)][..],
        ),
    ] {
        let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, memory, false);
        show_login_from(&mut app, first);
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            let elements = window.elements();
            for (id, places) in [("message-bubble", bubbles), ("permission-card", cards)] {
                for &(x, y) in places {
                    let matching: Vec<_> = elements
                        .iter()
                        .filter(|element| {
                            if id == "permission-card" {
                                element.role() == Some(gpui_kit::Role::Group)
                                    && element.label().is_some_and(|label| {
                                        label.ends_with("needs your permission")
                                    })
                            } else {
                                element.path().last() == Some(&id.into())
                            }
                        })
                        .map(|element| element.bounds().origin)
                        .collect();
                    assert!(
                        matching
                            .iter()
                            .any(|at| (at.x - px(x)).abs() <= px(1.)
                                && (at.y - px(y)).abs() <= px(1.)),
                        "{id} at {x}, {y}. Found {matching:?}",
                    );
                }
            }
        });
    }
}
drawing!(
    drag_a_session_to_split,
    "drag-a-session-to-split",
    pairs,
    |app| {
        show_login_from(app, 2);
        crate::parts::tests::picture_drag(app);
    }
);
drawing!(
    menu_of_a_tab,
    "menu-of-a-tab",
    app::drawn_memory,
    crate::parts::tests::picture_menu
);
drawing!(
    new_session_choose_model_and_reasoning,
    "new-session-choose-model-and-reasoning",
    || {
        let id = essorun_core::id::Id::random();
        let mut memory = one_extra(Tab::NewSession(id.clone()));
        memory
            .agent_settings
            .entry("codex".into())
            .or_default()
            .insert(essorun_desktop::state::REASONING.into(), "high".into());
        memory.put_draft(Draft {
            key: DraftKey::NewSession(id),
            text: example::DRAWN_DRAFT.into(),
            attempt: None,
            not_sent: false,
            files: Vec::new(),
            queue: false,
        });
        memory
    },
    |app| app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.click("new-session-model", cx);
    })
);
drawing!(
    new_session_terminal,
    "new-session-terminal",
    || one_extra(Tab::NewSession(essorun_core::id::Id::random())),
    |app| app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find_by_label("Terminal").disabled(), Some(true));
    })
);
drawing!(
    project,
    "project",
    || one_extra(Tab::Project("shop".into())),
    |app| app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.hover("project-table-session-vps-0000000000000006", cx);
    })
);
drawing!(
    menu_of_a_session,
    "menu-of-a-session",
    app::drawn_memory,
    |app| app.hidden.update(|window, cx| {
        use gpui_kit::{MouseButton, point, test::ClickOptions};
        window.render_frame(cx);
        window.click_with_options(
            "project-session-vps-0000000000000006",
            ClickOptions::new()
                .with_button(MouseButton::Right)
                .with_offset(point(px(126.), px(20.))),
            cx,
        );
        window.hover("rename-session", cx);
    })
);
drawing!(
    rename_a_session,
    "rename-a-session",
    app::drawn_memory,
    |app| app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.right_click("project-session-vps-0000000000000006", cx);
        window.click("rename-session", cx);
        window.input("Dark theme for all emails", cx);
    })
);
drawing!(look, "look", || one_extra(Tab::Look), |_| {});

drawing!(
    agent_not_signed_in,
    "agent-not-signed-in",
    app::drawn_memory,
    show_sign_in_problem
);

pub(crate) fn show_sign_in_problem(app: &mut DesktopTest) {
    let key = example::key(Scene::SignIn);
    app.example
        .machine(&key.machine)
        .unwrap()
        .show_sign_in_problem();
    app.hidden.update(|_, _| {});
    app.hidden.update(|window, cx| {
        app.state.update(cx, |state, cx| {
            state.open_tab(Tab::Session(key), Place::At(1, 1), cx)
        });
        window.render_frame(cx);
    });
}

mod clumsy;

#[test]
fn the_delete_review_only_offers_to_stop_an_agent_that_can_be_stopped() {
    let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, app::drawn_memory(), false);
    let key = example::key(Scene::Pdf);
    app.hidden.update(|_, cx| {
        app.state
            .update(cx, |state, cx| state.ask_delete(key.clone(), cx));
    });
    click_delete_button(&mut app, "confirm-delete", false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("stop-for-delete").is_some());
    });
    app.line(&key, Line::Down);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("stop-for-delete").is_none());
        let detail = window.find("delete-detail");
        let words = detail.value().unwrap();
        assert!(words.starts_with("Not deleted."), "{words}");
        assert!(!words.contains("The agent is still working."), "{words}");
        assert!(window.try_find("review-delete-again").is_some());
    });
}
