//! The messages that wait above the message box.

use super::{ConversationPage, draft_key, rows::file_size};
use essorun_blocks::{
    attachments::{AttachedFile, Attachment},
    button::Button,
    look::{TextStyle, colours},
    queued_message::{QueuedMessage, queued_messages},
};
use essorun_core::{api::QueuedFile, id::Id};
use essorun_desktop::state::{Delivery, Operation};
use gpui_kit::{
    AnyElement, Context, Div, FocusHandle, InteractiveElement, IntoElement, ParentElement, Role,
    ScrollHandle, StatefulInteractiveElement, Styled, TestSupportExt as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use std::{collections::BTreeMap, path::Path};

/// Rows that are visible at once. A short part has room for one.
const MOST_ROWS: usize = 3;

#[derive(Default)]
pub(super) struct QueueView {
    scroll: ScrollHandle,
    /// Where the keyboard is, so that its row can be scrolled into view.
    rows: BTreeMap<Id, FocusHandle>,
    focused: Option<Id>,
}

impl ConversationPage {
    pub(super) fn queue_view(
        &mut self,
        short: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let state = self.state.read(cx);
        let summary = state
            .session(&self.key)
            .map_or_else(Default::default, |row| row.session.info.queue);
        let words = |failure| state.failure_words(&self.key.machine, failure);
        let taking = state
            .take_back_failure(&self.key)
            .map(|failure| format!("The message did not come back. {}", words(failure)));
        let reading = state
            .queue_failure(&self.key)
            .map(|failure| format!("The waiting messages could not be read. {}", words(failure)));
        let held = state.unconfirmed(&draft_key(&self.key)).is_some()
            || state.delivery(&draft_key(&self.key)) == Some(&Delivery::Sending);
        let mut ids = Vec::new();
        let mut rows: Vec<AnyElement> = Vec::new();
        for (index, row) in state.queue_rows(&self.key).into_iter().enumerate() {
            let message = row.message;
            let id = message.id.clone();
            let count = message.files.len();
            let files = match count {
                0 => None,
                1 => Some("1 file".to_owned()),
                _ => Some(format!("{count} files")),
            };
            let names = || {
                let names: Vec<_> = message.files.iter().map(|file| &*file.info.name).collect();
                names.join(", ")
            };
            let text = if message.text.trim().is_empty() {
                names()
            } else {
                message.text.clone()
            };
            let label = match (row.sure, summary.paused) {
                (false, _) => "Not confirmed",
                (true, true) => "Paused",
                (true, false) => "Waits",
            };
            let number = index + 1;
            let (edit, remove, again) = (id.clone(), id.clone(), id.clone());
            let view = QueuedMessage::new(format!("queued-{id}"), label, &text)
                .when_some(files, QueuedMessage::detail)
                .disabled(row.moving || held && state.takes_for_edit(&self.key, &id))
                .edit_disabled(held)
                .when(!row.sure, |view| {
                    view.on_retry(
                        "Try again",
                        cx.listener(move |page, _, window, cx| {
                            page.try_take_back(&again, window, cx)
                        }),
                    )
                })
                .on_edit(
                    format!("Edit waiting message {number}"),
                    cx.listener(move |page, _, window, cx| page.take_back(&edit, true, window, cx)),
                )
                .on_remove(
                    format!("Remove waiting message {number}"),
                    cx.listener(move |page, _, window, cx| {
                        page.take_back(&remove, false, window, cx)
                    }),
                );
            ids.push(id);
            rows.push(view.into_any_element());
        }
        let paused = summary.paused && summary.waiting > 0;
        if rows.is_empty() && taking.is_none() && reading.is_none() && !paused {
            self.queue.rows.clear();
            return None;
        }
        let continues = paused.then(|| {
            let sent = state.operation(&Operation::Continue(self.key.clone()));
            let can = state.can_continue_queue(&self.key);
            let (words, open) = if can {
                ("The queue is paused.".to_owned(), None)
            } else {
                let (words, button) = self.run_waits(cx);
                (format!("The queue is paused. {words}"), button)
            };
            // Try again on the card of a failed start sends the queue too.
            let button = can && state.start_problem(&self.key).is_none();
            line(words, false, cx).children(open).when(button, |line| {
                line.child(
                    Button::new("continue-queue", "Continue")
                        .disabled(matches!(sent, Some(Delivery::Sending | Delivery::Sent)))
                        .on_click(cx.listener(|page, _, _, cx| {
                            let key = page.key.clone();
                            page.state
                                .update(cx, |state, cx| state.continue_session(key, cx));
                        })),
                )
            })
        });
        let refused = paused
            .then(|| self.failure(state.operation(&Operation::Continue(self.key.clone())), cx))
            .flatten();

        let queue = &mut self.queue;
        queue.rows.retain(|id, _| ids.contains(id));
        let mut focused = None;
        let rows: Vec<_> = ids
            .into_iter()
            .zip(rows)
            .enumerate()
            .map(|(index, (id, row))| {
                let handle = queue
                    .rows
                    .entry(id.clone())
                    .or_insert_with(|| cx.focus_handle())
                    .clone();
                if handle.contains_focused(window, cx) {
                    focused = Some((index, id));
                }
                div().flex_none().track_focus(&handle).child(row)
            })
            .collect();
        if let Some((index, id)) = focused {
            if queue.focused.as_ref() != Some(&id) {
                queue.scroll.scroll_to_item(index);
                queue.focused = Some(id);
            }
        } else {
            queue.focused = None;
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(taking.map(|words| line(words, true, cx)))
                .children(reading.map(|words| {
                    line(words, true, cx).child(Button::new("retry-queue", "Try again").on_click(
                        cx.listener(|page, _, _, cx| {
                            let key = page.key.clone();
                            page.state
                                .update(cx, |state, cx| state.read_queue(&key, cx));
                        }),
                    ))
                }))
                .children(continues)
                .children(refused.map(|words| line(words, true, cx)))
                .when(!rows.is_empty(), |view| {
                    view.child(queued_messages(
                        "Waiting messages",
                        if short { 1 } else { MOST_ROWS },
                        &self.queue.scroll,
                        rows,
                        cx,
                    ))
                }),
        )
    }

    fn take_back(&mut self, id: &Id, edit: bool, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.key.clone();
        self.state
            .update(cx, |state, cx| state.take_back(key, id, edit, cx));
        // The row goes away, and the keyboard would be nowhere.
        self.composer.focus(cx).focus(window, cx);
    }

    fn try_take_back(&mut self, id: &Id, window: &mut Window, cx: &mut Context<Self>) {
        let edit = self.state.read(cx).takes_for_edit(&self.key, id);
        self.take_back(id, edit, window, cx);
    }
}

fn line(words: String, failed: bool, cx: &Context<ConversationPage>) -> Div {
    let c = colours(cx);
    let colour = if failed { c.failed } else { c.text_quiet };
    div().flex().items_center().gap(px(8.)).child(
        TextStyle::Text12
            .paragraph(words.clone(), colour, Default::default())
            .flex_1()
            .id(if failed {
                "queue-problem"
            } else {
                "queue-state"
            })
            .test_support()
            .role(Role::Status)
            .aria_label(words),
    )
}

/// A tile for a file that is on the machine. Its folder is the id, because two
/// files can have the same name and size.
pub(super) fn tile(file: &QueuedFile) -> Attachment {
    let path = Path::new(file.id.as_str()).join(&file.info.name);
    Attachment::File(AttachedFile::new(path, file_size(file.info.size)))
}

pub(super) fn tile_id(tile: &Attachment) -> Option<Id> {
    let Attachment::File(file) = tile else {
        return None;
    };
    let id = file.path.parent()?.to_str()?;
    Id::try_from(id.to_owned()).ok()
}
