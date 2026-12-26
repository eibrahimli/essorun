//! Scrolls by itself, so that somebody can measure how the window moves.

use super::MainWindow;
use gpui_kit::{App, Entity, Pixels, Window, px};

/// With this variable, every conversation that can be seen moves in each
/// frame, up to its beginning and down again. The option `--report` measures
/// how regularly the screen gets its pictures meanwhile.
const SCROLL: &str = "ESSORUN_SCROLL";
/// How far a conversation moves in one frame.
const STEP: f32 = 40.;

pub fn scroll_when_asked(main: &Entity<MainWindow>, window: &mut Window) {
    if std::env::var_os(SCROLL).is_some() {
        next(main.clone(), px(-STEP), window);
    }
}

fn next(main: Entity<MainWindow>, distance: Pixels, window: &mut Window) {
    window.on_next_frame(move |window, cx| {
        let distance = step(&main, distance, cx);
        next(main, distance, window);
    });
}

/// Moves everything for the next frame. At an end it turns round.
pub fn step(main: &Entity<MainWindow>, distance: Pixels, cx: &mut App) -> Pixels {
    if scroll(main, distance, cx) {
        distance
    } else {
        -distance
    }
}

/// Moves every conversation that can be seen, and says whether one of them
/// could still move. A distance below zero leads to the beginning.
pub fn scroll(main: &Entity<MainWindow>, distance: Pixels, cx: &mut App) -> bool {
    let mut moved = false;
    for conversation in main.read(cx).conversations(cx) {
        moved |= conversation.update(cx, |conversation, cx| conversation.scroll(distance, cx));
    }
    moved
}
