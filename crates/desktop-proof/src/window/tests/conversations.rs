//! What happens inside of a conversation.

use super::*;
use gpui_kit::ListOffset;

#[test]
fn a_question_is_answered_once() {
    let mut window = Opened::parts(1);
    window.click(("allow", 5_usize));
    let entries = window.entries(LOGIN);
    let Entry::Agent(turn) = &entries[5] else {
        panic!("the agent asked");
    };
    let answer = "Allowed once: git push -u origin fix-login-clock";
    assert_eq!(turn.state, State::Answered(answer.into()));
    assert!(window.update(|window, _| window.try_find(("allow", 5_usize)).is_none()));
}

#[test]
fn a_working_agent_can_be_stopped() {
    let mut window = Opened::parts(2);
    window.click(("stop", 3_usize));
    let entries = window.entries(TRANSLATE);
    assert!(matches!(&entries[3], Entry::Agent(turn) if turn.state == State::Done));
    assert!(window.update(|window, _| window.try_find(("stop", 3_usize)).is_none()));
}

#[test]
fn a_click_opens_the_steps_and_closes_them_again() {
    let mut window = Opened::parts(1);
    let closed = window.place(("entry", 1_usize)).size.height;
    window.click(("steps", 1_usize));
    let open = window.place(("entry", 1_usize)).size.height;
    assert_eq!(open - closed, px(4. * 20.));
    window.click(("steps", 1_usize));
    assert_eq!(window.place(("entry", 1_usize)).size.height, closed);
}

#[test]
fn a_sent_message_becomes_an_entry() {
    let mut window = Opened::long(1, false);
    let main = window.main.clone();
    window.update(|window, cx| window.scroll("conversation", up(2_000.), cx));
    window.update(|_, cx| {
        let main = main.read(cx);
        let panel = main.panel_of(LOGIN, cx).expect("it is open");
        let panel = main.dock.read(cx).panel(panel).expect("it has a tab");
        let part = session_part(panel).expect("it is a session");
        let message_box = part.read(cx).message_box.clone();
        message_box.update(cx, |_, cx| {
            cx.emit(Message {
                text: "Größe, café, 東京".into(),
                pictures: Vec::new(),
                files: Vec::new(),
            });
        });
    });
    window.draw();
    let entries = window.entries(LOGIN);
    assert_eq!(entries.len(), 10_001);
    assert_eq!(entries[10_000], Entry::You("Größe, café, 東京".into()));
    // It is shown, although the user had scrolled up.
    assert!(window.update(|window, _| window.find(("entry", 10_000_usize)).visible()));
}

fn up(points: f32) -> ScrollDelta {
    ScrollDelta::Pixels(point(px(0.), px(points)))
}

#[test]
fn only_what_can_be_seen_is_prepared() {
    let mut window = Opened::long(1, false);
    let conversation = window.conversation(LOGIN);
    for _ in 0..300 {
        window.update(|window, cx| window.scroll("conversation", up(500.), cx));
    }
    let prepared = window.update(|_, cx| conversation.read(cx).answers.len());
    // In these frames, more than a thousand entries went by.
    assert!((1..600).contains(&prepared), "{prepared} answers are kept");
    let first = window.update(|_, cx| conversation.read(cx).list.logical_scroll_top().item_ix);
    assert!(first < 9_000, "the first visible entry is {first}");
}

#[test]
fn the_view_follows_the_writing_agent_only_at_the_end() {
    let mut window = Opened::long(1, true);
    let conversation = window.conversation(LOGIN);
    let written = |entries: &[Entry]| match entries.last() {
        Some(Entry::Agent(turn)) => turn.answer.len(),
        _ => 0,
    };
    window.hidden.cx.advance_clock(Duration::from_secs(1));
    window.draw();
    let after_a_second = written(&window.entries(LOGIN));
    // About 30 pieces with 9 letters.
    assert!((200..400).contains(&after_a_second), "{after_a_second}");
    let last = window.entries(LOGIN).len() - 1;
    let at_end = |window: &mut Opened| {
        let view = window.place("conversation");
        let last = window.update(|window, _| {
            let last = window.try_find(("entry", last));
            last.map(|last| last.bounds())
        });
        last.is_some_and(|last| (last.bottom() - view.bottom()).abs() < px(1.))
    };
    assert!(at_end(&mut window));

    window.update(|window, cx| window.scroll("conversation", up(700.), cx));
    window.draw();
    let first = window.update(|_, cx| conversation.read(cx).list.logical_scroll_top());
    let seen = window.place(("entry", first.item_ix));
    for _ in 0..60 {
        window.hidden.cx.advance_clock(Duration::from_millis(500));
        window.draw();
    }
    assert!(window.entries(LOGIN).len() > last + 2, "new turns began");
    assert_eq!(window.place(("entry", first.item_ix)), seen);

    // The heights below are guessed until they were seen, so one long way
    // down is not always enough.
    for _ in 0..10 {
        window.update(|window, cx| window.scroll("conversation", up(-100_000.), cx));
    }
    window.draw();
    let end = window.update(|_, cx| conversation.read(cx).list.is_following_tail());
    assert!(end, "at the end, the view follows again");
}

#[test]
fn pictures_of_a_long_conversation() {
    for theme in [Theme::Dark, Theme::Light] {
        let example = Example {
            parts: 2,
            entries: Some(10_000),
            writing: true,
        };
        let mut window = Opened::new(example, theme);
        let main = window.main.clone();
        window.hidden.cx.advance_clock(Duration::from_secs(4));
        window.draw();
        let last = window.entries(LOGIN).len() - 3;
        let conversation = window.conversation(LOGIN);
        window.update(|_, cx| {
            conversation.update(cx, |conversation, cx| conversation.toggle_steps(last, cx));
            speed::scroll(&main, px(-300.), cx);
        });
        window.draw();
        window
            .hidden
            .picture(&format!("long-{theme:?}").to_lowercase());
    }
}

/// A window that shows nothing but these entries.
fn only(entries: Vec<Entry>) -> (Hidden, Entity<Conversation>) {
    let mut conversation = None;
    let hidden = Hidden::open(Theme::Dark, 742., 400., |_, cx| {
        let view = cx.new(|_| Conversation::new(0, sessions::Agent::Codex, entries));
        conversation = Some(view.clone());
        view.into()
    });
    (hidden, conversation.expect("the window was built"))
}

fn top_of(window: &Window, entry: usize) -> Option<Pixels> {
    let found = window.try_find(("entry", entry));
    found.map(|entry| entry.bounds().top())
}

#[test]
fn nothing_moves_when_an_entry_above_grows() {
    let mut entries = story::long(3, 40);
    entries.truncate(23);
    let (mut hidden, conversation) = only(entries);
    hidden.update(|_, cx| {
        conversation.update(cx, |conversation, cx| {
            // It adds a message and the turn that will grow, 23 and 24.
            conversation.start_writing(cx);
            for entry in story::long(5, 20) {
                conversation.push(entry, cx);
            }
            conversation.write(cx);
        });
    });
    // The growing entry ends just above the first visible one.
    hidden.update(|_, cx| {
        conversation.update(cx, |conversation, cx| {
            conversation.list.scroll_to(ListOffset {
                item_ix: 25,
                offset_in_item: px(10.),
            });
            cx.notify();
        });
    });
    let before = hidden.update(|window, _| top_of(window, 25));
    // The list begins 6 points below its edge.
    assert_eq!(before, Some(px(-4.)));
    for _ in 0..40 {
        // Drawn once while the library still reads the new words, and once
        // when it has understood them.
        let early = hidden.update(|window, cx| {
            conversation.update(cx, |conversation, cx| conversation.write(cx));
            window.render_frame(cx);
            top_of(window, 25)
        });
        assert_eq!(early, before);
        hidden.update(|window, cx| window.render_frame(cx));
        assert_eq!(hidden.update(|window, _| top_of(window, 25)), before);
    }
    // The list knows the new height, so scrolling moves by exactly this much.
    for distance in [50., 100.] {
        let before = hidden.update(|window, _| top_of(window, 25));
        hidden.update(|_, cx| {
            conversation.update(cx, |conversation, cx| {
                conversation.scroll(px(-distance), cx);
            });
        });
        let after = hidden.update(|window, _| top_of(window, 25));
        assert_eq!(after, before.map(|before| before + px(distance)));
    }
    let grown = hidden.update(|window, _| window.find(("entry", 24_usize)).bounds());
    assert!(grown.size.height > px(120.), "it has {:?}", grown.size);
}

#[test]
fn nothing_jumps_when_a_long_answer_is_understood_later() {
    let mut entries = story::long(4, 30);
    let mut long = String::new();
    while long.len() < 20_000 {
        long.push_str(&story::written(4, long.len()));
        long.push_str("\n\n");
    }
    for index in [11, 15, 19] {
        if let Entry::Agent(turn) = &mut entries[index] {
            turn.answer = long.clone();
        }
    }
    let (mut hidden, conversation) = only(entries);
    // Up through all of them, and nothing may move by itself afterwards.
    for _ in 0..2_000 {
        let before = hidden.update(|window, _| {
            (0..30).find_map(|entry| {
                let bounds = window.try_find(("entry", entry))?.bounds();
                let seen = bounds.bottom() > px(0.) && bounds.top() < px(300.);
                seen.then_some((entry, bounds.top()))
            })
        });
        let (entry, before) = before.expect("something is shown");
        let early = hidden.update(|window, cx| {
            conversation.update(cx, |conversation, cx| conversation.scroll(px(-90.), cx));
            window.render_frame(cx);
            top_of(window, entry)
        });
        hidden.update(|window, cx| window.render_frame(cx));
        let late = hidden.update(|window, _| top_of(window, entry));
        assert_eq!(early, late, "entry {entry} was at {before:?}");
        let top = hidden.update(|_, cx| conversation.read(cx).list.logical_scroll_top());
        if top.item_ix < 9 {
            return;
        }
    }
    panic!("it did not get past the long answers");
}
