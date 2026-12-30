use crate::{
    app,
    testing::{DesktopTest, picture_of, wait_for_answers},
};
use essorun_blocks::look::Theme;
use essorun_core::api::{FileDiff, Item, Problem, SessionState};
use essorun_desktop::{
    daemon::Failure,
    example::{self, Scene},
    memory::{DraftKey, Memory},
    state::Delivery,
    tabs::{Tab, Tabs},
};
use gpui_kit::{
    App, ScrollDelta, Window, point, px, size,
    test::{TestQueryExt as _, TestWindowExt as _},
};

fn memory() -> Memory {
    let mut m = app::drawn_memory();
    m.tabs = Tabs::single(vec![Tab::Session(example::key(Scene::Login))], 0);
    m
}
fn frame(test: &mut DesktopTest, action: impl FnOnce(&mut Window, &mut App)) {
    test.hidden.update(action);
    test.hidden.update(|window, cx| window.render_frame(cx));
}
fn open(test: &mut DesktopTest) {
    wait_for_answers(test);
    frame(test, |window, cx| window.click("changed-files", cx));
    wait_for_answers(test);
    frame(test, |_, _| {});
}
fn note(test: &mut DesktopTest) {
    frame(test, |window, cx| window.click(("diff-line", 5usize), cx));
    frame(test, |window, cx| {
        assert_eq!(window.find_by_label("Line comment").focused(), Some(true));
        window.input("Read this number from the settings, please.", cx);
    });
}

#[test]
fn changed_files_open_beside_chat_and_keep_its_draft() {
    let mut test = DesktopTest::open(Theme::Dark, 1440., 900., memory(), false);
    let key = example::key(Scene::Login);
    let state = test.state.clone();
    let chat = DraftKey::Session(key.clone());
    frame(&mut test, |_, cx| {
        state.update(cx, |state, cx| {
            state.set_draft(chat.clone(), "Unsent".into(), cx)
        })
    });
    open(&mut test);
    frame(&mut test, |window, cx| {
        assert_eq!(state.read(cx).tabs().tree.parts().count(), 2);
        let files = window.find("review-files").bounds();
        let diff = window.find("review-diff").bounds();
        assert!(diff.top() >= files.bottom());
        assert!(files.size.height >= px(104.));
        window.click("review-filter", cx);
    });
    frame(&mut test, |window, cx| window.click("scope-Last", cx));
    frame(&mut test, |window, cx| {
        assert!(window.try_find(("changed-file", 0usize)).is_none());
        assert!(window.try_find(("changed-file", 1usize)).is_some());
        window.click("review-filter", cx);
    });
    frame(&mut test, |window, cx| window.click("scope-All", cx));
    frame(&mut test, |window, cx| {
        window.click(("changed-file", 0usize), cx)
    });
    note(&mut test);
    frame(&mut test, |window, cx| window.click("review-next", cx));
    frame(&mut test, |window, cx| window.click("review-previous", cx));
    frame(&mut test, |window, cx| {
        assert_eq!(state.read(cx).draft(&chat), "Unsent");
        assert!(window.try_find("line-comment").is_some());
        window.click("send-comment", cx);
    });
    wait_for_answers(&mut test);
    frame(&mut test, |_, cx| {
        let state = state.read(cx);
        let comment = state
            .memory()
            .drafts
            .iter()
            .find(|d| matches!(&d.key, DraftKey::Comment(_, line) if line.number == 41))
            .unwrap();
        assert_eq!(
            state.delivery(&comment.key),
            Some(&Delivery::NotSent(Failure::Refused(Problem::Busy)))
        );
        assert!(!comment.not_sent);
        assert_eq!(comment.text, "Read this number from the settings, please.");
        assert_eq!(state.draft(&chat), "Unsent");
    });
    let machine = test.example.machine(&key.machine).unwrap();
    machine.add_entry(
        &key.id,
        Item::State {
            state: SessionState::Ready,
            reason: None,
        },
    );
    wait_for_answers(&mut test);
    frame(&mut test, |window, cx| {
        let state = state.read(cx);
        let draft = state
            .memory()
            .drafts
            .iter()
            .find(|d| matches!(d.key, DraftKey::Comment(..)))
            .unwrap();
        assert_eq!(state.delivery(&draft.key), None);
        window.click("send-comment", cx);
    });
    wait_for_answers(&mut test);
    frame(&mut test, |window, cx| {
        assert!(window.try_find("line-comment").is_none());
        assert_eq!(state.read(cx).draft(&chat), "Unsent");
        assert!(window.try_find("review-filter").is_none());
        assert!(window.try_find("review-all").is_some());
    });
    let messages = test.example.user_messages();
    assert_eq!(
        messages[&key].last().unwrap(),
        "src/auth/session.ts:41\nRead this number from the settings, please."
    );
}

fn finish_with(test: &mut DesktopTest, result: Result<Vec<FileDiff>, Failure>) {
    let key = example::key(Scene::Login);
    let machine = test.example.machine(&key.machine).unwrap();
    machine.next_review(result);
    machine.add_entry(
        &key.id,
        Item::State {
            state: SessionState::Ready,
            reason: None,
        },
    );
    wait_for_answers(test);
    frame(test, |_, _| {});
}

fn refused_comment() -> DesktopTest {
    let mut test = DesktopTest::open(Theme::Dark, 1440., 900., memory(), false);
    open(&mut test);
    note(&mut test);
    frame(&mut test, |w, c| w.click("send-comment", c));
    wait_for_answers(&mut test);
    test
}

#[test]
fn refused_comment_follows_nearest_matching_line_on_the_same_side() {
    let mut test = refused_comment();
    let text = "  if (age > THIRTY_DAYS) return end(session);";
    // A deletion on 41 and additions on 38 and 42 all have identical text.
    let patch = format!("@@ -41 +38,5 @@\n-{text}\n+{text}\n+a\n+b\n+c\n+{text}\n");
    finish_with(
        &mut test,
        Ok(vec![FileDiff {
            path: "src/auth/session.ts".into(),
            added: 5,
            removed: 1,
            patch: Some(patch),
        }]),
    );
    let state = test.state.clone();
    frame(&mut test, |w, c| {
        let drafts = &state.read(c).memory().drafts;
        assert!(drafts.iter().any(
            |d| matches!(&d.key, DraftKey::Comment(_, line) if line.number == 42 && !line.removed)
        ));
        assert!(
            w.find("line-comment").bounds().top()
                >= w.find(("diff-line", 5usize)).bounds().bottom()
        );
        w.click("send-comment", c);
    });
    wait_for_answers(&mut test);
    assert_eq!(
        test.example.user_messages()[&example::key(Scene::Login)]
            .last()
            .unwrap(),
        "src/auth/session.ts:42\nRead this number from the settings, please."
    );
    frame(&mut test, |_, cx| {
        assert!(
            !state
                .read(cx)
                .memory()
                .drafts
                .iter()
                .any(|d| matches!(d.key, DraftKey::Comment(..)))
        )
    });
}

#[test]
fn vanished_line_keeps_a_refused_comment_editable_at_the_old_address() {
    let mut test = refused_comment();
    finish_with(&mut test, Ok(vec![]));
    frame(&mut test, |w, c| {
        assert!(w.try_find("line-comment").is_some());
        w.within("line-comment").click("input-state", c);
        w.press("cmd-down", c);
        w.input(" Thanks.", c);
    });
    frame(&mut test, |w, c| w.click("send-comment", c));
    wait_for_answers(&mut test);
    assert_eq!(
        test.example.user_messages()[&example::key(Scene::Login)]
            .last()
            .unwrap(),
        "src/auth/session.ts:41\nRead this number from the settings, please. Thanks."
    );
}

#[test]
fn failed_refresh_keeps_the_selected_diff_below_the_error_until_retry() {
    let mut test = DesktopTest::open(Theme::Dark, 1440., 900., memory(), false);
    open(&mut test);
    frame(&mut test, |w, c| w.click("review-next", c));
    finish_with(
        &mut test,
        Err(Failure::Refused(Problem::other("temporary read failure"))),
    );
    frame(&mut test, |w, c| {
        assert!(w.try_find(("changed-file", 3usize)).is_some());
        assert!(w.find("retry-diff").bounds().bottom() <= w.find("review-files").bounds().top());
        assert!(
            w.find(("diff-line", 0usize))
                .label()
                .unwrap()
                .contains("function reset")
        );
        w.click("retry-diff", c);
    });
    wait_for_answers(&mut test);
    frame(&mut test, |w, _| {
        assert!(w.try_find("retry-diff").is_none());
        assert!(
            w.find(("diff-line", 0usize))
                .label()
                .unwrap()
                .contains("function reset")
        );
    });
}

#[test]
fn going_offline_keeps_the_line_draft_and_hides_scopes() {
    let mut test = DesktopTest::open(Theme::Dark, 1440., 900., memory(), false);
    let key = example::key(Scene::Login);
    open(&mut test);
    note(&mut test);
    test.line(&key, example::Line::Down);
    wait_for_answers(&mut test);
    let state = test.state.clone();
    frame(&mut test, |window, cx| {
        assert!(window.try_find("review-filter").is_none());
        assert!(window.try_find("review-all").is_some());
        assert!(state.read(cx).memory().drafts.iter().any(
            |d| matches!(&d.key, DraftKey::Comment(k, line) if *k == key && line.number == 41)
                && d.text == "Read this number from the settings, please."
        ));
    });
    test.line(&key, example::Line::Up);
    test.wait(std::time::Duration::from_secs(2));
    wait_for_answers(&mut test);
    frame(&mut test, |window, _| {
        assert!(window.try_find("review-filter").is_some());
        assert!(window.try_find("line-comment").is_some());
    });
}

#[test]
fn resizing_moves_the_list_and_file_navigation_keeps_the_scroll_position() {
    let mut m = memory();
    m.tabs = Tabs::single(vec![Tab::ChangedFiles(example::key(Scene::Login))], 0);
    let mut test = DesktopTest::open(Theme::Light, 1440., 900., m, false);
    wait_for_answers(&mut test);
    frame(&mut test, |_, _| {});
    frame(&mut test, |window, cx| {
        let files = window.find("review-files").bounds();
        let diff = window.find("review-diff").bounds();
        assert!(files.right() <= diff.left());
        assert!(diff.size.height > px(500.));
        window.click(("changed-file", 2usize), cx);
    });
    frame(&mut test, |window, cx| {
        window.resize(size(px(850.), px(480.)));
        window.bounds_changed(cx);
    });
    frame(&mut test, |_, _| {});
    frame(&mut test, |window, cx| {
        let files = window.find("review-files").bounds();
        let diff = window.find("review-diff").bounds();
        assert!(files.bottom() <= diff.top());
        window.scroll(
            "review-diff",
            ScrollDelta::Pixels(point(px(0.), px(-150.))),
            cx,
        );
    });
    let mut before = px(0.);
    frame(&mut test, |window, cx| {
        before = window.find(("diff-line", 17usize)).bounds().top();
        assert!(before < window.find("review-diff").bounds().bottom());
        window.click("review-next", cx);
    });
    frame(&mut test, |window, cx| window.click("review-previous", cx));
    frame(&mut test, |window, cx| {
        assert_eq!(window.find(("diff-line", 17usize)).bounds().top(), before);
        window.click("review-toggle", cx);
    });
    frame(&mut test, |window, _| {
        assert!(window.try_find("review-files").is_none())
    });
}

#[test]
#[ignore = "Needs graphics to take a picture"]
fn changed_files_pictures() {
    picture_of("changed-files", (1440., 900.), memory, |app| {
        open(app);
        note(app);
    });
    picture_of(
        "changed-files-wide",
        (1440., 900.),
        || {
            let mut m = memory();
            m.tabs = Tabs::single(vec![Tab::ChangedFiles(example::key(Scene::Login))], 0);
            m
        },
        |app| {
            wait_for_answers(app);
            frame(app, |_, _| {});
            note(app);
        },
    );
}
