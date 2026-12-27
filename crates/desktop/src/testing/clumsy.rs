//! Short runs with a user who changes tabs and a machine that comes and goes.

use super::{DesktopTest, app};
use essorun_blocks::look::Theme;
use essorun_core::api::Request;
use essorun_desktop::{
    daemon::Daemon as _,
    example::{self, Line, Scene},
    memory::DraftKey,
    state::Delivery,
    tabs::Tab,
};
use futures::FutureExt as _;
use gpui_kit::{
    App, Window, px, size,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use std::{collections::BTreeSet, time::Duration};

struct Picks(u64);

impl Picks {
    fn next(&mut self, length: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % length
    }
}

fn click_if_visible(window: &mut Window, id: &str, cx: &mut App) {
    if window
        .try_find(id.to_owned())
        .is_some_and(|item| item.visible())
    {
        window.click(id.to_owned(), cx);
    }
}

#[test]
fn short_clumsy_runs_keep_tabs_and_texts() {
    for seed in [5, 9] {
        let mut picks = Picks(seed * 531);
        let mut app = DesktopTest::open(Theme::Dark, 825., 500., app::drawn_memory(), false);
        let key = example::key(Scene::Login);
        let mut written = BTreeSet::new();
        let mut arrived = BTreeSet::new();
        for step in 0..12 {
            match if step == 0 { 0 } else { picks.next(12) } {
                0..=2 => {
                    let marker = format!("{seed}w{step}z");
                    let edit = app.hidden.update(|window, cx| {
                        window.render_frame(cx);
                        let state = app.state.read(cx);
                        let (draft, editor) = match state.tabs().active_part().active() {
                            Tab::Session(key) => (DraftKey::Session(key.clone()), "message-box"),
                            Tab::NewSession(id) => {
                                (DraftKey::NewSession(id.clone()), "new-session-message")
                            }
                            _ => return None,
                        };
                        if state.unconfirmed(&draft).is_some()
                            || state.delivery(&draft) == Some(&Delivery::Sending)
                        {
                            return None;
                        }
                        let text = format!("{}{}", state.draft(&draft), marker);
                        window.click(editor, cx);
                        Some((draft, text))
                    });
                    if let Some((draft, text)) = edit {
                        app.hidden.update(|window, cx| {
                            window.render_frame(cx);
                            window.press("cmd-down", cx);
                            window.input(&marker, cx);
                        });
                        app.hidden.update(|_, cx| {
                            assert_eq!(
                                app.state.read(cx).draft(&draft),
                                text,
                                "seed {seed}, step {step}"
                            );
                        });
                        if picks.next(3) == 0 {
                            app.hidden.update(|window, cx| window.press("enter", cx));
                        }
                        written.insert(marker);
                    }
                }
                3..=4 => app.hidden.update(|window, cx| {
                    let keys = ["cmd-n", "cmd-w", "cmd-1", "cmd-2", "ctrl-tab", "escape"];
                    window.press(keys[picks.next(keys.len())], cx);
                }),
                5 => app.hidden.update(|window, cx| {
                    let buttons = [
                        "split",
                        "add-tab",
                        "gear",
                        "project-session-vps-0000000000000001",
                    ];
                    click_if_visible(window, buttons[picks.next(buttons.len())], cx);
                }),
                6 => app.hidden.update(|window, cx| {
                    let (width, height) = [(825., 500.), (1440., 900.)][picks.next(2)];
                    window.resize(size(px(width), px(height)));
                    window.bounds_changed(cx);
                }),
                7 => app.line(&key, [Line::Up, Line::Silent, Line::Down][picks.next(3)]),
                8 => {
                    let other = example::key(Scene::Translate);
                    let daemon = app.example.machine(&other.machine).unwrap();
                    let _ = daemon
                        .request(Request::Delete {
                            session: other.id,
                            anyway: true,
                        })
                        .now_or_never();
                }
                9 => app.hidden.update(|window, cx| {
                    let row = "project-session-vps-0000000000000001";
                    if let Some(tabs) = window.find_all_by_label("Tabs").into_iter().next()
                        && let Some(row) = window.try_find(row).filter(|item| item.visible())
                    {
                        window.drag(row.bounds().center(), tabs.bounds().center(), cx);
                    }
                }),
                _ => {
                    let duration = Duration::from_secs([1, 3, 10][picks.next(3)]);
                    app.advance(duration);
                    app.wait(duration);
                }
            }
            let messages = app.example.user_messages();
            app.hidden.update(|window, cx| {
                window.render_frame(cx);
                assert!(window.focused(cx).is_some(), "seed {seed}, step {step}");
                let state = app.state.read(cx);
                let mut tabs = BTreeSet::new();
                for part in state.tabs().tree.parts() {
                    assert!(part.selected < part.tabs.len());
                    assert!(part.tabs.iter().all(|tab| tabs.insert(tab)));
                }
                for marker in &written {
                    let sent = messages
                        .values()
                        .flatten()
                        .filter(|text| text.contains(marker))
                        .count();
                    assert!(sent <= 1, "sent twice: seed {seed}, step {step}, {marker}");
                    if sent == 1 {
                        arrived.insert(marker.clone());
                    }
                    assert!(
                        arrived.contains(marker)
                            || state
                                .memory()
                                .drafts
                                .iter()
                                .any(|draft| draft.text.contains(marker)),
                        "lost text: seed {seed}, step {step}, {marker}"
                    );
                }
            });
        }
    }
}

#[test]
fn inserting_between_letters_keeps_both_sides_of_the_edit() {
    let mut app = DesktopTest::open(Theme::Dark, 825., 500., app::drawn_memory(), false);
    let draft = DraftKey::Session(example::key(Scene::Login));
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.click("message-box", cx);
    });
    app.hidden.update(|window, cx| {
        window.input("abcd", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.press("left", cx);
        window.press("left", cx);
        window.input("X", cx);
    });
    app.hidden.update(|_, cx| {
        assert_eq!(app.state.read(cx).draft(&draft), "abXcd");
    });
}
