//! Messages that wait, in the page and on the way to the machine and back.

use super::*;
use essorun_core::api::{QueueInfo, QueuedMessage};
use essorun_desktop::{
    example::ExampleDaemon,
    memory::{Disk, Memory, Writer},
};
use std::path::Path;

const WIDE: (f32, f32) = (app::WIDTH, app::HEIGHT);

/// A session that works. Its memory is on a disk.
struct Waiting {
    talk: Talk,
    folder: tempfile::TempDir,
    line: Line,
}

impl Waiting {
    fn open() -> Self {
        Self::at(example::key(Scene::Translate), WIDE)
    }

    fn at(key: Key, size: (f32, f32)) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let mut memory = app::drawn_memory();
        memory.tabs = Tabs::single(vec![Tab::Session(key.clone())], 0);
        memory.show_list = false;
        let writer = Writer::start(disk(folder.path())).unwrap();
        let app = DesktopTest::build(Theme::Dark, size, memory, Some(writer), false);
        let mut talk = Talk { app, key };
        talk.frame(|_, _| {});
        Self {
            talk,
            folder,
            line: Line::Up,
        }
    }

    /// Closes the app, and opens it with what was on the disk at that moment.
    fn restart(self) -> Self {
        let memory = self.saved();
        let Talk { app, key } = self.talk;
        let mut talk = Talk {
            app: app.reopen(memory, WIDE),
            key,
        };
        talk.frame(|_, _| {});
        Self {
            talk,
            folder: self.folder,
            line: self.line,
        }
    }

    fn saved(&self) -> Memory {
        disk(self.folder.path()).read().unwrap().unwrap()
    }

    fn machine(&self) -> &ExampleDaemon {
        self.talk
            .app
            .example
            .machine(&self.talk.key.machine)
            .unwrap()
    }

    fn add(&mut self, messages: &[(&str, &[&str])]) {
        self.machine().queue_messages(&self.talk.key.id, messages);
        let row = self.row();
        let machine = self.talk.key.machine.clone();
        self.talk.app.tell(&machine, Ok(News::Session(row)));
        self.settle();
    }

    fn row(&self) -> essorun_desktop::daemon::Session {
        let sessions = self.talk.app.snapshot(&self.talk.key.machine).sessions;
        let mut sessions = sessions.into_iter();
        let id = &self.talk.key.id;
        sessions.find(|row| row.info.id == *id).unwrap()
    }

    /// Sends leave only after a write to the disk, which is done by another thread.
    fn settle(&mut self) {
        for turn in 0..1000 {
            std::thread::sleep(Duration::from_millis(2));
            self.talk.app.hidden.update(|_, _| {});
            if turn >= 20 && (self.line != Line::Up || !self.sends()) {
                break;
            }
        }
        self.talk.frame(|_, _| {});
    }

    fn sends(&mut self) -> bool {
        let (state, key) = (self.talk.app.state.clone(), self.talk.key.clone());
        self.talk.app.hidden.update(|_, cx| {
            let state = state.read(cx);
            let draft = DraftKey::Session(key.clone());
            state.delivery(&draft) == Some(&Delivery::Sending)
                || state.queue_rows(&key).iter().any(|row| row.moving)
        })
    }

    fn line(&mut self, line: Line) {
        self.line = line;
        let key = self.talk.key.clone();
        self.talk.app.line(&key, line);
        self.settle();
    }

    /// Long enough for all tries of a request.
    fn give_up(&mut self) {
        for _ in 0..9 {
            self.talk.app.wait(Duration::from_secs(1));
            self.settle();
        }
    }

    fn write(&mut self, text: &str) {
        self.talk.click("message-box");
        self.talk.frame(|window, cx| window.input(text, cx));
    }

    fn press(&mut self, key: &str) {
        self.talk.frame(|window, cx| window.press(key, cx));
        self.settle();
    }

    fn queue(&mut self, text: &str) {
        self.write(text);
        self.press("cmd-enter");
    }

    /// The messages on the machine.
    fn on_machine(&self) -> Vec<String> {
        let queue = self.machine().queue(&self.talk.key.id);
        queue.into_iter().map(|message| message.text).collect()
    }

    fn rows(&mut self) -> Vec<String> {
        self.talk.frame(|window, _| {
            let all = window.elements();
            let rows = all.iter().filter(|element| {
                element.role() == Some(Role::Group)
                    && matches!(element.path().last(), Some(id) if format!("{id}").starts_with("queued-"))
            });
            rows.map(|row| row.label().unwrap().to_owned()).collect()
        })
    }

    fn click(&mut self, label: &'static str) {
        self.talk.frame(|window, cx| {
            let centre = window.find_by_label(label).bounds().center();
            window.simulate_mouse_move(centre, cx);
            click_at(window, centre, 1, cx);
        });
        self.settle();
    }

    fn draft(&mut self) -> String {
        let (state, key) = (self.talk.app.state.clone(), self.talk.key.clone());
        self.talk
            .frame(move |_, cx| state.read(cx).draft(&DraftKey::Session(key)).to_owned())
    }

    fn shown(&mut self) -> String {
        self.talk.frame(|window, _| {
            let text = window.find_by_label("Message");
            text.value().unwrap_or_default().to_owned()
        })
    }

    fn files(&mut self) -> Vec<Id> {
        let (state, key) = (self.talk.app.state.clone(), self.talk.key.clone());
        self.talk.frame(move |_, cx| {
            let files = state.read(cx).draft_files(&DraftKey::Session(key)).iter();
            files.map(|file| file.id.clone()).collect()
        })
    }

    fn problem(&mut self) -> Option<String> {
        self.talk.frame(|window, _| {
            let line = window.try_find("queue-problem")?;
            Some(line.label().unwrap().to_owned())
        })
    }

    fn said(&mut self, text: &str) -> usize {
        let all = self.talk.app.example.user_messages();
        all[&self.talk.key]
            .iter()
            .filter(|one| *one == text)
            .count()
    }
}

fn disk(folder: &Path) -> Disk {
    Disk::new(folder.join("preferences"))
}

fn click_at(
    window: &mut Window,
    position: gpui_kit::Point<gpui_kit::Pixels>,
    count: usize,
    cx: &mut App,
) {
    use gpui_kit::{MouseDownEvent, MouseUpEvent, PlatformInput};
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            position,
            button: MouseButton::Left,
            click_count: count,
            modifiers: Default::default(),
            first_mouse: false,
        }),
        cx,
    );
    window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            position,
            button: MouseButton::Left,
            click_count: count,
            modifiers: Default::default(),
        }),
        cx,
    );
}

#[test]
fn command_return_queues_while_the_agent_works_and_return_keeps_its_meaning() {
    let mut test = Waiting::open();
    assert_eq!(test.machine().queue_reads(), 0);
    test.talk.frame(|window, _| {
        assert_eq!(window.find("send-message").label(), Some("Stop"));
        assert!(window.try_find("queued-messages").is_none());
    });
    test.write("Also translate the error messages, please.");
    test.press("enter");
    assert!(test.on_machine().is_empty());
    assert_eq!(test.shown(), "Also translate the error messages, please.");
    test.press("cmd-enter");
    assert_eq!(
        test.on_machine(),
        ["Also translate the error messages, please."]
    );
    assert_eq!(
        test.rows(),
        ["Waits: Also translate the error messages, please."]
    );
    assert_eq!((test.shown(), test.draft()), (String::new(), String::new()));
    test.queue("And the emails.");
    test.talk.frame(|window, _| {
        assert_eq!(window.find("send-message").label(), Some("Stop"));
        let input = window.find("message-box").bounds();
        let rows = window.find("queued-messages").bounds();
        assert_eq!(
            (rows.left(), rows.size.width),
            (input.left(), input.size.width)
        );
        assert_eq!(rows.size.height, px(2. * 34. + 6.));
        assert_eq!(input.top() - rows.bottom(), px(6.));
    });
    assert_eq!(test.rows().len(), 2);

    // The agent is done, and the oldest one goes first.
    let id = test.talk.key.id.clone();
    test.machine().finish_work(&id);
    test.settle();
    assert_eq!(test.rows(), ["Waits: And the emails."]);
    assert_eq!(test.said("Also translate the error messages, please."), 1);
    test.machine().finish_work(&id);
    test.settle();
    assert!(test.rows().is_empty());
    assert_eq!(test.said("And the emails."), 1);
}

#[test]
fn at_rest_command_return_sends_at_once_and_held_keys_send_nothing_more() {
    let mut test = Waiting::open();
    let id = test.talk.key.id.clone();
    test.write("First.");
    test.talk
        .frame(|window, cx| window.key_down("cmd-enter", false, cx));
    test.talk
        .frame(|window, cx| window.key_down("cmd-enter", true, cx));
    test.settle();
    assert_eq!(test.on_machine(), ["First."]);
    // The agent takes the first one, ends, and is ready while the keys are down.
    test.machine().finish_work(&id);
    test.settle();
    test.machine().finish_work(&id);
    test.settle();
    test.talk.frame(|window, cx| window.input("Second.", cx));
    test.talk
        .frame(|window, cx| window.key_down("cmd-enter", true, cx));
    test.settle();
    assert_eq!(test.shown(), "Second.");
    test.talk.frame(|window, cx| window.key_up("cmd-enter", cx));
    test.press("cmd-enter");
    assert_eq!((test.said("First."), test.said("Second.")), (1, 1));
    assert!(test.on_machine().is_empty());
    assert_eq!(test.shown(), "");
}

#[test]
fn a_question_lets_a_message_wait_and_the_row_stays() {
    let mut test = Waiting::at(example::key(Scene::Login), WIDE);
    test.queue("Then push it.");
    assert_eq!(test.rows(), ["Waits: Then push it."]);
    test.talk.frame(|window, _| {
        assert_eq!(window.find("send-message").label(), Some("Send"));
    });
}

#[test]
fn a_lost_answer_keeps_the_text_and_a_restart_tries_the_queue_again() {
    let mut test = Waiting::open();
    test.machine().fail_next_message(Fault::NoAnswer);
    test.write("Only later.");
    test.talk.frame(|window, cx| window.press("cmd-enter", cx));
    test.settle();
    test.line(Line::Down);
    test.give_up();
    assert!(test.on_machine().is_empty());
    assert_eq!(test.shown(), "Only later.");
    let mut test = test.restart();
    assert_eq!(test.shown(), "Only later.");
    test.line(Line::Up);
    test.talk.app.wait(Duration::from_secs(2));
    test.settle();
    test.talk.click("retry-message");
    test.settle();
    // Without the queue flag, a working agent would refuse it.
    assert_eq!(test.on_machine(), ["Only later."]);
    assert_eq!(test.shown(), "");
}

#[test]
fn a_message_that_arrived_without_an_answer_is_in_the_queue_only_once() {
    let mut test = Waiting::open();
    test.line(Line::Silent);
    test.queue("Once.");
    test.give_up();
    assert_eq!(test.shown(), "Once.");
    test.line(Line::Up);
    test.talk.click("retry-message");
    test.settle();
    assert_eq!(test.on_machine(), ["Once."]);
    assert_eq!(test.shown(), "");
}

#[test]
fn a_full_queue_refuses_the_message_and_try_again_asks_for_the_queue_again() {
    let mut test = Waiting::open();
    test.add(&[("Full", &[][..]); 50]);
    test.queue("One too many.");
    assert_eq!(test.on_machine().len(), 50);
    test.talk.frame(|window, _| {
        let words = "Not sent. The queue already has 50 messages.";
        assert!(
            window.try_find_by_label(words).is_some() || window.try_find("retry-message").is_some()
        );
    });
    assert_eq!(test.shown(), "One too many.");
    let id = test.talk.key.id.clone();
    test.machine().take_queued(&id, true);
    test.talk.click("retry-message");
    test.settle();
    assert_eq!(test.on_machine().last().unwrap(), "One too many.");
    assert_eq!(test.shown(), "");
}

#[test]
fn all_pages_are_read_and_an_old_answer_is_ignored() {
    let mut test = Waiting::open();
    test.machine().set_queue_page(2);
    test.add(&[("1", &[]), ("2", &[]), ("3", &[]), ("4", &[]), ("5", &[])]);
    let all = ["Waits: 1", "Waits: 2", "Waits: 3", "Waits: 4", "Waits: 5"];
    assert_eq!(test.rows(), all);

    // The first page is from before another device took a message away.
    let key = test.talk.key.clone();
    let old: Vec<QueuedMessage> = test.machine().queue(&key.id);
    let version = test.row().info.queue.version;
    test.machine().next_queue(Ok(QueueInfo {
        session: key.id.clone(),
        paused: false,
        version,
        messages: old[..2].to_vec(),
        next: Some(old[1].id.clone()),
    }));
    test.machine().take_queued(&key.id, false);
    let row = test.row();
    test.talk.app.tell(&key.machine, Ok(News::Session(row)));
    test.settle();
    assert_eq!(test.rows(), &all[1..]);

    // A whole answer that is older than the news.
    test.machine().next_queue(Ok(QueueInfo {
        session: key.id.clone(),
        paused: false,
        version,
        messages: old,
        next: None,
    }));
    test.machine().take_queued(&key.id, false);
    let row = test.row();
    test.talk.app.tell(&key.machine, Ok(News::Session(row)));
    test.settle();
    assert_eq!(test.rows(), &all[2..]);
}

#[test]
fn a_queue_that_changed_without_a_connection_is_read_again() {
    let mut test = Waiting::open();
    test.add(&[("Old", &[])]);
    test.line(Line::Down);
    let id = test.talk.key.id.clone();
    test.machine().take_queued(&id, false);
    test.machine().queue_messages(&id, &[("New", &[])]);
    assert_eq!(test.rows(), ["Waits: Old"]);
    test.line(Line::Up);
    test.talk.app.wait(Duration::from_secs(2));
    test.settle();
    assert_eq!(test.rows(), ["Waits: New"]);
}

#[test]
fn a_queue_that_cannot_be_read_says_so_and_can_be_tried_again() {
    let mut test = Waiting::open();
    test.machine().next_queue(Err(Failure::NoAnswer));
    test.add(&[("Here", &[])]);
    assert!(
        test.problem()
            .unwrap()
            .starts_with("The waiting messages could not be read.")
    );
    test.talk.click("retry-queue");
    test.settle();
    assert_eq!(test.rows(), ["Waits: Here"]);
    assert_eq!(test.problem(), None);
}

#[test]
fn edit_puts_the_message_before_the_text_in_the_box_and_it_goes_to_the_end() {
    let mut test = Waiting::open();
    test.add(&[("First", &[]), ("Second", &[])]);
    test.write("Half a thought");
    test.click("Edit waiting message 1");
    assert_eq!(test.shown(), "First\n\nHalf a thought");
    assert_eq!(test.draft(), "First\n\nHalf a thought");
    assert_eq!(test.rows(), ["Waits: Second"]);
    test.talk.frame(|window, _| {
        assert_eq!(window.find_by_label("Message").focused(), Some(true));
    });
    test.press("cmd-enter");
    assert_eq!(test.on_machine(), ["Second", "First\n\nHalf a thought"]);
}

#[test]
fn an_edit_with_a_lost_answer_comes_back_after_a_restart_with_its_files() {
    let mut test = Waiting::open();
    test.add(&[("Use these", &["form.pdf", "form.pdf"]), ("Other", &[])]);
    test.write("Mine");
    test.line(Line::Silent);
    test.click("Edit waiting message 1");
    assert_eq!(test.shown(), "Mine");
    test.give_up();
    assert_eq!(test.on_machine(), ["Other"]);
    assert_eq!(test.shown(), "Mine");
    assert_eq!(
        test.rows(),
        ["Not confirmed: Use these, 2 files", "Waits: Other"]
    );
    assert_eq!(test.saved().take_backs.len(), 1);

    test.line(Line::Down);
    let mut test = test.restart();
    assert_eq!(test.shown(), "Mine");
    // The machine is not there yet, and the message is not forgotten.
    assert_eq!(test.rows(), ["Not confirmed: Use these, 2 files"]);
    test.line(Line::Up);
    test.talk.app.wait(Duration::from_secs(2));
    test.settle();
    assert_eq!(test.shown(), "Use these\n\nMine");
    assert_eq!(test.files().len(), 2);
    assert_eq!(test.rows(), ["Waits: Other"]);
    test.talk.frame(|window, _| {
        assert_eq!(window.find_all("attached-file").len(), 2);
    });
    let again = test.talk.app.hidden.update(|_, cx| {
        let state = test.talk.app.state.read(cx);
        state.memory().take_backs.len()
    });
    assert_eq!(again, 0);
}

#[test]
fn a_lost_edit_is_tried_again_by_hand_with_the_same_id() {
    let mut test = Waiting::open();
    test.add(&[("Mine", &[])]);
    test.line(Line::Silent);
    test.click("Edit waiting message 1");
    test.give_up();
    // Requests arrive again, but the news of the connection is the same as before.
    test.talk.frame(|window, _| {
        assert_eq!(window.find("retry").label(), Some("Try again"));
    });
    test.line(Line::Up);
    test.settle();
    if test.shown().is_empty() {
        test.talk.click("retry");
        test.settle();
    }
    assert_eq!(test.shown(), "Mine");
    assert!(test.on_machine().is_empty());
    assert!(test.rows().is_empty());
}

#[test]
fn after_a_day_the_saved_copy_of_a_lost_edit_comes_back() {
    let mut test = Waiting::open();
    test.add(&[("Still mine", &[])]);
    test.line(Line::Silent);
    test.click("Edit waiting message 1");
    test.give_up();
    test.machine().forget_taken();
    test.line(Line::Down);
    let mut test = test.restart();
    test.line(Line::Up);
    test.talk.app.wait(Duration::from_secs(2));
    test.settle();
    assert_eq!(test.shown(), "Still mine");
}

#[test]
fn edit_waits_until_a_send_from_the_box_is_confirmed() {
    let mut test = Waiting::open();
    test.add(&[("Waiting", &[])]);
    test.line(Line::Silent);
    test.queue("On its way");
    test.give_up();
    test.talk.frame(|window, _| {
        let edit = window.find_by_label("Edit waiting message 1");
        assert_eq!(edit.disabled(), Some(true));
    });
    let (state, key) = (test.talk.app.state.clone(), test.talk.key.clone());
    let id = test.machine().queue(&key.id)[0].id.clone();
    test.talk.frame(|_, cx| {
        state.update(cx, |state, cx| state.take_back(key.clone(), &id, true, cx));
    });
    test.give_up();
    assert_eq!(test.shown(), "On its way");
    assert_eq!(test.on_machine(), ["Waiting", "On its way"]);
}

#[test]
fn nothing_leaves_the_box_while_a_message_is_on_its_way_into_it() {
    let mut test = Waiting::open();
    test.add(&[("Back", &[])]);
    test.write("Mine");
    test.line(Line::Silent);
    test.click("Edit waiting message 1");
    test.press("cmd-enter");
    test.press("cmd-enter");
    assert!(test.on_machine().is_empty());
    assert_eq!(test.shown(), "Mine");
    test.give_up();
    test.line(Line::Up);
    test.talk.app.wait(Duration::from_secs(2));
    test.settle();
    assert_eq!(test.shown(), "Back\n\nMine");
}

#[test]
fn a_message_that_is_gone_or_with_the_agent_is_not_shown_as_taken_back() {
    for (sent, words) in [
        (true, "already with the agent or on its way."),
        (false, "gone from the queue."),
    ] {
        let mut test = Waiting::open();
        test.add(&[("One", &[]), ("Two", &[])]);
        test.write("Mine");
        // The news has not arrived yet.
        let id = test.talk.key.id.clone();
        test.machine().take_queued(&id, sent);
        test.click("Edit waiting message 1");
        assert!(test.problem().unwrap().ends_with(words));
        assert_eq!(test.shown(), "Mine");
        assert_eq!(test.rows(), ["Waits: Two"]);
        test.click("Remove waiting message 1");
        assert_eq!(test.problem(), None);
        assert!(test.on_machine().is_empty());
    }
}

#[test]
fn files_stay_with_the_draft_can_be_removed_and_go_again_by_their_ids() {
    let mut test = Waiting::open();
    test.add(&[("Look", &["form.pdf", "form.pdf", "notes.txt"])]);
    let sent = test.machine().queue(&test.talk.key.id.clone())[0]
        .files
        .clone();
    test.click("Edit waiting message 1");
    assert_eq!(test.files().len(), 3);
    // Two files have the same name and size. The second one has to go.
    test.talk.frame(|window, cx| {
        window
            .within(("attachment", 1_usize))
            .click("remove-attachment", cx);
    });
    let left = [sent[0].id.clone(), sent[2].id.clone()];
    assert_eq!(test.files(), left);
    // A text that is deleted does not take the files with it.
    test.press("cmd-a");
    test.press("backspace");
    assert_eq!(test.files(), left);
    test.talk.app.wait(Duration::from_secs(2));
    test.settle();

    let mut test = test.restart();
    assert_eq!(test.files(), left);
    test.talk.click("message-box");
    test.line(Line::Silent);
    test.press("cmd-enter");
    test.give_up();
    assert_eq!(test.files(), left);
    test.line(Line::Up);
    test.talk.click("retry-message");
    test.settle();
    let queue = test.machine().queue(&test.talk.key.id.clone());
    assert_eq!(queue.len(), 1);
    let files: Vec<_> = queue[0].files.iter().map(|file| file.id.clone()).collect();
    assert_eq!(files, left);
    assert!(test.files().is_empty());
    assert_eq!(test.rows(), ["Waits: form.pdf, notes.txt, 2 files"]);
}

#[test]
fn a_lost_remove_stays_visible_and_can_be_tried_again() {
    let mut test = Waiting::open();
    test.add(&[("Away", &[]), ("Stays", &[])]);
    test.write("Mine");
    test.machine().fail_next_take_back(Fault::NoAnswer);
    test.talk.frame(|window, cx| {
        let centre = window
            .find_by_label("Remove waiting message 1")
            .bounds()
            .center();
        click_at(window, centre, 1, cx);
    });
    test.settle();
    test.line(Line::Down);
    test.give_up();
    assert_eq!(test.rows(), ["Not confirmed: Away", "Waits: Stays"]);
    test.line(Line::Up);
    test.talk.app.wait(Duration::from_secs(2));
    test.settle();
    // Nothing is removed later without the user.
    assert_eq!(test.on_machine(), ["Away", "Stays"]);
    test.talk.click("retry");
    test.settle();
    assert_eq!(test.on_machine(), ["Stays"]);
    assert_eq!(test.rows(), ["Waits: Stays"]);
    assert_eq!(test.shown(), "Mine");
}

#[test]
fn a_double_click_on_remove_takes_only_one_message_away() {
    let mut test = Waiting::open();
    test.add(&[("1", &[]), ("2", &[]), ("3", &[])]);
    let centre = test.talk.frame(|window, _| {
        window
            .find_by_label("Remove waiting message 3")
            .bounds()
            .center()
    });
    test.talk
        .frame(|window, cx| click_at(window, centre, 1, cx));
    test.settle();
    test.talk
        .frame(|window, cx| click_at(window, centre, 2, cx));
    test.settle();
    assert_eq!(test.on_machine(), ["1", "2"]);
}

#[test]
fn a_stop_pauses_the_queue_and_only_continue_sends_it() {
    let mut test = Waiting::open();
    test.queue("Later.");
    test.talk.wait();
    test.talk.click("send-message");
    test.settle();
    assert_eq!(test.rows(), ["Paused: Later."]);
    // A new message goes to the agent alone.
    test.write("What happened?");
    test.press("cmd-enter");
    assert_eq!(test.said("What happened?"), 1);
    let id = test.talk.key.id.clone();
    test.machine().finish_work(&id);
    test.settle();
    assert_eq!(test.rows(), ["Paused: Later."]);
    test.talk.frame(|window, _| {
        assert_eq!(window.find_all("continue-queue").len(), 1);
        assert!(window.try_find("continue").is_none());
    });
    test.talk.click("continue-queue");
    test.settle();
    assert!(test.rows().is_empty());
    assert_eq!(test.said("Later."), 1);
}

#[test]
fn continue_while_the_agent_works_only_ends_the_pause() {
    let mut test = Waiting::open();
    test.queue("Later.");
    test.talk.wait();
    test.talk.click("send-message");
    test.settle();
    test.write("Go on.");
    test.press("enter");
    assert_eq!(test.rows(), ["Paused: Later."]);
    test.talk.click("continue-queue");
    test.settle();
    assert_eq!(test.rows(), ["Waits: Later."]);
    assert_eq!(test.said("Later."), 0);
}

/// An ordinary message can wait together with a queue. Cancel would drop both.
#[test]
fn drop_is_not_offered_while_it_would_also_remove_the_queue() {
    let mut test = Waiting::open();
    test.add(&[("In the queue", &[])]);
    let id = test.talk.key.id.clone();
    test.machine().leave_waiting(&id, "Test it");
    test.machine().fail_work(&id);
    test.talk.rest(WAITS);
    test.settle();
    assert_eq!(test.rows(), ["Paused: In the queue"]);
    test.talk.frame(|window, _| {
        assert!(window.try_find("drop").is_none());
        assert!(window.try_find("continue").is_none());
        assert!(window.try_find("continue-queue").is_some());
    });
    let (state, key) = (test.talk.app.state.clone(), test.talk.key.clone());
    test.talk.frame(|_, cx| {
        state.update(cx, |state, cx| state.drop_waiting(key.clone(), cx));
    });
    test.settle();
    assert_eq!(test.on_machine(), ["In the queue"]);
    test.click("Remove waiting message 1");
    assert!(test.talk.shows("drop"));
}

#[test]
fn a_paused_queue_cannot_let_an_interrupted_run_go_on() {
    let mut test = Waiting::at(session(220), WIDE);
    let id = test.talk.key.id.clone();
    test.machine().queue_messages(&id, &[]);
    let mut row = test.row();
    row.info.queue = essorun_core::api::QueueSummary {
        waiting: 1,
        paused: true,
        version: 1,
    };
    row.info.run = Some(Id::random());
    let machine = test.talk.key.machine.clone();
    test.machine().next_queue(Ok(QueueInfo {
        session: id,
        paused: true,
        version: 1,
        messages: vec![QueuedMessage {
            id: Id::random(),
            text: "After the run".into(),
            files: Vec::new(),
            added: example::now(),
        }],
        next: None,
    }));
    test.talk.app.tell(&machine, Ok(News::Session(row)));
    test.settle();
    assert_eq!(test.rows(), ["Paused: After the run"]);
    test.talk.frame(|window, _| {
        assert!(window.try_find("continue-queue").is_none());
        assert_eq!(
            window.find("queue-state").label(),
            Some(
                "The queue is paused. The app does not know the job of this run. The \
                 command-line tool can let it go on."
            )
        );
        assert!(window.try_find("open-job").is_none());
    });
}

#[test]
fn a_deleted_session_leaves_the_text_of_a_lost_edit_in_a_new_session() {
    let mut test = Waiting::open();
    test.add(&[("Keep me", &[])]);
    test.line(Line::Silent);
    test.click("Edit waiting message 1");
    test.give_up();
    let key = test.talk.key.clone();
    test.talk
        .app
        .tell(&key.machine, Ok(News::SessionDeleted(key.id)));
    let texts = test.talk.app.hidden.update(|_, cx| {
        let drafts = &test.talk.app.state.read(cx).memory().drafts;
        let drafts = drafts.iter().filter(|draft| draft.not_sent);
        drafts.map(|draft| draft.text.clone()).collect::<Vec<_>>()
    });
    assert_eq!(texts, ["Keep me"]);
}

#[test]
fn many_long_messages_push_neither_the_box_nor_the_conversation_away() {
    let long = "A very long message that does not end ".repeat(400);
    for (size, rows) in [(WIDE, 3.), ((280., 400.), 3.), ((280., 194.), 1.)] {
        let mut test = Waiting::at(example::key(Scene::Translate), size);
        let before = test
            .talk
            .frame(|window, _| window.find("message-box").bounds());
        test.add(&[(long.as_str(), &[][..]); 50]);
        test.talk.frame(|window, _| {
            let queue = window.find("queued-messages").bounds();
            assert_eq!(queue.size.height, px(rows * 40. - 6.));
            assert!(queue.right() <= px(size.0));
            let after = window.find("message-box").bounds();
            assert_eq!(after.size, before.size);
            if rows > 1. {
                assert_eq!(after, before);
            }
        });
    }
}

#[test]
fn the_keyboard_reaches_every_row_and_scrolls_it_into_view() {
    let mut test = Waiting::open();
    test.add(&[("1", &[]), ("2", &[]), ("3", &[]), ("4", &[]), ("5", &[])]);
    test.talk.click("message-box");
    // Backwards from the box: first the last row, which is out of sight.
    test.talk.frame(|window, cx| {
        for _ in 0..12 {
            if window.find_by_label("Remove waiting message 5").focused() == Some(true) {
                break;
            }
            window.press("shift-tab", cx);
        }
        assert_eq!(
            window.find_by_label("Remove waiting message 5").focused(),
            Some(true)
        );
    });
    test.settle();
    test.talk.frame(|window, _| {
        let list = window.find("queued-messages").bounds();
        let button = window.find_by_label("Remove waiting message 5").bounds();
        assert!(list.contains(&button.center()));
    });
    test.press("space");
    assert_eq!(test.on_machine(), ["1", "2", "3", "4"]);
    test.talk.frame(|window, _| {
        assert_eq!(window.find_by_label("Message").focused(), Some(true));
    });
}

/// The middle of the message boxes in the left and the right part.
fn boxes(
    window: &Window,
) -> (
    gpui_kit::Point<gpui_kit::Pixels>,
    gpui_kit::Point<gpui_kit::Pixels>,
) {
    let all = window.elements();
    let boxes = all
        .iter()
        .filter(|element| element.path().last() == Some(&"message-box".into()));
    let mut centres: Vec<_> = boxes.map(|one| one.bounds().center()).collect();
    centres.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap());
    (centres[0], centres[1])
}

/// A message that waits, and a paused queue with a message that has files.
#[test]
#[ignore = "Needs graphics to take a picture"]
fn queue_pictures() {
    let wide = || {
        let session = |scene| Tab::Session(example::key(scene));
        let mut memory = app::drawn_memory();
        memory.tabs = Tabs::single(vec![session(Scene::Login), session(Scene::Styles)], 0);
        memory
            .tabs
            .open(session(Scene::Translate), Place::Split(1, Axis::Right));
        memory.tabs.select(1, 0);
        memory
    };
    let narrow = || {
        let mut memory = app::drawn_memory();
        memory.tabs = Tabs::single(vec![Tab::Session(example::key(Scene::Translate))], 0);
        memory.show_list = false;
        memory
    };
    let add = |app: &mut DesktopTest, messages: &[(&str, &[&str])]| {
        let key = example::key(Scene::Translate);
        let machine = app.example.machine(&key.machine).unwrap();
        machine.queue_messages(&key.id, messages);
        let mut sessions = app.snapshot(&key.machine).sessions.into_iter();
        let row = sessions.find(|row| row.info.id == key.id).unwrap();
        app.tell(&key.machine, Ok(News::Session(row)));
        wait_for_answers(app);
    };
    let one = |app: &mut DesktopTest| {
        add(app, &[("Also translate the error messages, please.", &[])]);
    };
    let paused = |app: &mut DesktopTest| {
        add(
            app,
            &[
                ("Also translate the error messages, please.", &[]),
                (
                    "Use the words from this list for the buttons.",
                    &["words.csv"],
                ),
                ("Then check the German page on a small phone.", &[]),
                ("And tell me which texts are still missing.", &[]),
            ],
        );
        let key = example::key(Scene::Translate);
        let state = app.state.clone();
        app.hidden
            .update(|_, cx| state.update(cx, |state, cx| state.stop(key, cx)));
        wait_for_answers(app);
    };
    let edited = |app: &mut DesktopTest| {
        add(
            app,
            &[(
                "Use the words from this list for the buttons.",
                &["words.csv"],
            )],
        );
        app.hidden.update(|window, cx| {
            let (_, text) = boxes(window);
            click_at(window, text, 1, cx);
            window.input("And make them short.", cx);
        });
        app.hidden.update(|window, cx| {
            let edit = window.find_by_label("Edit waiting message 1").bounds();
            click_at(window, edit.center(), 1, cx);
        });
        wait_for_answers(app);
    };
    for (name, size) in [
        ("wide", WIDE),
        ("small", (280., 400.)),
        ("short", (280., 194.)),
    ] {
        let memory = || if name == "wide" { wide() } else { narrow() };
        picture_of(&format!("queue-waits-{name}"), size, memory, one);
        picture_of(&format!("queue-paused-{name}"), size, memory, paused);
    }
    picture_of("queue-edited-wide", WIDE, wide, edited);
}
