//! Says which texts were not sent after their tab was closed, and when nothing can be saved.

use super::{ROW_HEIGHT, ROW_INSET};
use crate::{pages, parts::empty};
use essorun_blocks::{
    list_row::{ListRow, Symbol},
    notice::Notice,
    status::State,
};
use essorun_desktop::{
    state::{AppState, Change},
    tabs::{Place, Tab},
};
use gpui_kit::{
    Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder as _, px,
};

const MOST_ROWS: f32 = 4.;

pub struct Unsent {
    state: Entity<AppState>,
    tabs: Vec<Tab>,
    _updates: Subscription,
}

impl Unsent {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let updates = cx.subscribe(&state, |this, state, change, cx| {
            if matches!(
                change,
                Change::Draft(_) | Change::Layout | Change::Catalogue
            ) {
                this.tabs = state.read(cx).unsent();
            } else if !matches!(change, Change::Saving) {
                return;
            }
            cx.notify();
        });
        Self {
            tabs: state.read(cx).unsent(),
            state,
            _updates: updates,
        }
    }
}

impl Render for Unsent {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.state.read(cx);
        let rows = self.tabs.iter().map(|tab| {
            let open = self.state.clone();
            let (words, mark) = if state.has_unconfirmed_draft(tab) {
                ("Could not confirm", State::Quiet)
            } else {
                ("Not sent", State::Failed)
            };
            let tab = tab.clone();
            ListRow::new(
                format!("unsent-{}", tab.element_name()),
                pages::caption(&tab, state).title,
                Symbol::mark(mark, words),
            )
            .detail(words)
            .on_click(move |_, _, cx| {
                open.update(cx, |state, cx| {
                    state.open_tab(tab.clone(), Place::Current, cx)
                });
            })
        });
        div()
            .flex_none()
            .when(empty::page(state).is_none(), |view| {
                view.child(
                    div()
                        .id("unsent")
                        .max_h(px(MOST_ROWS * ROW_HEIGHT))
                        .overflow_y_scroll()
                        .px(px(ROW_INSET))
                        .children(rows),
                )
            })
            .when(state.unsaved(), |view| {
                view.child(Notice::new(
                    "unsaved",
                    "Your texts are not saved.",
                    "Essorun cannot use its file on this Mac.",
                ))
            })
    }
}
