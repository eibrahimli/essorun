//! A line comment travels through the ordinary, retry-safe message path.
//! Its draft is separate from the text in the conversation.
use super::ChangedFiles;
use essorun_blocks::{
    button::Button,
    comment_box::{CommentBox, CommentEvent, Labels},
    look::{TextStyle, VisibleText, colours, text::Spacing},
};
use essorun_desktop::{
    memory::{CommentLine, DraftKey},
    state::Delivery,
};
use gpui_kit::{
    AppContext as _, Context, Div, Entity, ParentElement, Styled, Subscription, Window, div, px,
};

pub(super) struct Comment {
    pub line: CommentLine,
    recheck_after_send: bool,
    input: Entity<CommentBox>,
    _events: Subscription,
}

impl ChangedFiles {
    pub(super) fn restore_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved = self
            .state
            .read(cx)
            .memory()
            .drafts
            .iter()
            .find_map(|draft| match &draft.key {
                DraftKey::Comment(key, line) if key == &self.key => Some(line.clone()),
                _ => None,
            });
        if let Some(line) = saved {
            self.open_comment(line, false, window, cx);
        }
    }

    pub(super) fn open_comment(
        &mut self,
        line: CommentLine,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(existing) = &self.comment
            && !existing.input.read(cx).text(cx).is_empty()
        {
            let input = existing.input.clone();
            if let Some(id) = self.files.iter().position(|f| f.path == existing.line.path)
                && self.selected != Some(id)
            {
                self.filter(super::Scope::All);
                self.select(Some(id));
            }
            self.reveal_comment();
            input.read(cx).focus_handle(cx).focus(window, cx);
            cx.notify();
            return;
        }
        let draft = DraftKey::Comment(self.key.clone(), line.clone());
        let text = self.state.read(cx).draft(&draft).to_string();
        let input = cx.new(|cx| {
            let mut input = CommentBox::new(
                "line-comment",
                "Line comment",
                "Write a comment",
                Labels {
                    cancel: "Cancel".into(),
                    send: "Send".into(),
                },
                window,
                cx,
            );
            if !text.is_empty() {
                input.set_text(text, window, cx);
            }
            input
        });
        let events = cx.subscribe_in(&input, window, move |page, input, event, window, cx| {
            let Some(comment) = page.comment.as_ref().filter(|c| c.input == *input) else {
                return;
            };
            let target = comment.line.clone();
            let draft = DraftKey::Comment(page.key.clone(), target.clone());
            match event {
                CommentEvent::Changed => {
                    let text = input.read(cx).text(cx).to_string();
                    page.state
                        .update(cx, |state, cx| state.set_draft(draft.clone(), text, cx));
                }
                CommentEvent::Cancel(_) => {
                    page.state.update(cx, |state, cx| {
                        state.set_draft(draft.clone(), String::new(), cx)
                    });
                    page.close_comment(window, cx);
                }
                CommentEvent::Send(text) => {
                    page.state.update(cx, |state, cx| {
                        state.comment(page.key.clone(), target, text.to_string(), cx)
                    });
                }
            }
        });
        if focus {
            input.read(cx).focus_handle(cx).focus(window, cx);
        }
        self.comment = Some(Comment {
            line,
            recheck_after_send: false,
            input,
            _events: events,
        });
        self.code.remeasure();
        self.reveal_comment();
        cx.notify();
    }

    fn close_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .comment
            .take()
            .is_some_and(|comment| comment.input.read(cx).focus_handle(cx).is_focused(window))
        {
            self.focus.focus(window, cx);
        }
        self.code.remeasure();
        cx.notify();
    }

    pub(super) fn sync_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(comment) = &self.comment else { return };
        let draft = DraftKey::Comment(self.key.clone(), comment.line.clone());
        let state = self.state.read(cx);
        match state.delivery(&draft) {
            Some(Delivery::Sent) if state.draft(&draft).is_empty() => {
                self.close_comment(window, cx)
            }
            // Ready news can clear a busy refusal before this event is read.
            Some(Delivery::NotSent(_)) | None if state.unconfirmed(&draft).is_none() => {
                comment.input.update(cx, |input, cx| input.failed(cx));
                if comment.recheck_after_send {
                    self.relocate_comment(cx);
                    self.reveal_comment();
                }
            }
            _ => {}
        }
        self.code.remeasure();
    }

    pub(super) fn relocate_comment(&mut self, cx: &mut Context<Self>) {
        let Some(comment) = &mut self.comment else {
            return;
        };
        // A refresh may arrive before the daemon refuses a busy send.
        let line = &mut comment.line;
        let draft = DraftKey::Comment(self.key.clone(), line.clone());
        comment.recheck_after_send = self.state.read(cx).unconfirmed(&draft).is_some();
        if comment.recheck_after_send {
            return;
        }
        let Some(id) = self.files.iter().position(|file| file.path == line.path) else {
            return;
        };
        let Some(patch) = self.files[id].patch.as_deref() else {
            return;
        };
        let other;
        let rows = if self.selected == Some(id) {
            &self.rows
        } else {
            other = super::model::lines(patch);
            &other
        };
        if let Some(number) = super::model::nearest(rows, patch, line)
            && number != line.number
        {
            self.state.update(cx, |state, cx| {
                state.move_comment(&self.key, line, number, cx)
            });
        }
    }

    pub(super) fn comment_index(&self) -> Option<usize> {
        let target = &self.comment.as_ref()?.line;
        let file = self.file()?;
        if file.path != target.path {
            return None;
        }
        self.rows.iter().position(|row| {
            row.number == Some(target.number) && row.target(file).as_ref() == Some(target)
        })
    }

    pub(super) fn reveal_comment(&self) {
        if let Some(index) = self.comment_index() {
            self.code.scroll_to_reveal_item(index);
        }
    }

    pub(super) fn comment_box(&self, cx: &Context<Self>) -> Div {
        let comment = self.comment.as_ref().expect("a comment is open");
        let line = comment.line.clone();
        let draft = DraftKey::Comment(self.key.clone(), line.clone());
        let state = self.state.read(cx);
        let c = colours(cx);
        let mut area = div().flex().flex_col().py(px(8.)).gap(px(5.)).min_w_0();
        if state.unconfirmed(&draft).is_some() {
            let sending = state.delivery(&draft) == Some(&Delivery::Sending);
            let text = state.draft(&draft).to_owned();
            area = area
                .child(VisibleText::lines(&text).element(TextStyle::Text13, c.text, c))
                .child(if sending {
                    TextStyle::Text12.line("Sending…", c.text_quiet)
                } else {
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(TextStyle::Text12.line("Delivery not confirmed.", c.text_quiet))
                        .child(Button::new("retry-comment", "Try again").small().on_click(
                            cx.listener(move |page, _, _, cx| {
                                page.state.update(cx, |state, cx| {
                                    state.comment(page.key.clone(), line.clone(), text.clone(), cx)
                                });
                            }),
                        ))
                });
        } else {
            if let Some(Delivery::NotSent(error)) = state.delivery(&draft) {
                area = area.child(TextStyle::Text12.paragraph(
                    format!(
                        "Not sent. {}",
                        state.failure_words(&self.key.machine, error)
                    ),
                    c.failed,
                    Spacing::Normal,
                ));
            }
            area = area.child(comment.input.clone());
        }
        area
    }

    /// Keep a draft reachable even after a refresh changes its line.
    pub(super) fn detached_comment(&self, cx: &Context<Self>) -> Option<Div> {
        let target = &self.comment.as_ref()?.line;
        if self.comment_index().is_some() {
            return None;
        }
        let c = colours(cx);
        let area = div().flex_none().px(px(12.)).py(px(4.));
        let path = VisibleText::new(&target.path).display();
        let label = format!("{path}:{}", target.number);
        if let Some(id) = self.files.iter().position(|f| f.path == target.path)
            && self.selected != Some(id)
        {
            return Some(
                area.child(
                    Button::new("resume-comment", format!("Comment on {label}"))
                        .small()
                        .on_click(cx.listener(move |page, _, _, cx| {
                            page.filter(super::Scope::All);
                            page.select(Some(id));
                            page.reveal_comment();
                            cx.notify();
                        })),
                ),
            );
        }
        Some(
            area.child(
                TextStyle::Text12.line(format!("Original line unavailable. {label}"), c.text_quiet),
            )
            .child(self.comment_box(cx)),
        )
    }
}
