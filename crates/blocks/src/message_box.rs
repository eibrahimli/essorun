//! Boxes for writing and for a row of choices with an Open button.

use crate::{
    attachments::{self, AttachedFile, Attachment, Tile},
    button::{Button, Click},
    card::scrollbar,
    icon_button::IconButton,
    look::{Icon, TextStyle, Theme, colours, focus_ring},
};
use gpui::{
    AnyElement, AnyView, App, ClipboardEntry, Context, Div, ElementId, Entity, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, Global, IntoElement, KeyBinding, KeyDownEvent, Modifiers,
    MouseButton, NoAction, Render, RenderOnce, Rgba, Role, ScrollHandle, SharedString, Stateful,
    Subscription, Window, base,
    base::{
        TestSupportExt as _,
        input::{Enter, Escape, InputAccessibility, InputEvent, Paste, Textarea, TextareaState},
    },
    div,
    prelude::*,
    px,
};
use std::sync::Arc;

gpui::actions!(writing, [NextFocus, PreviousFocus]);

struct WritingKeys;

impl Global for WritingKeys {}

pub(crate) fn init_keys(cx: &mut App) {
    if cx.try_global::<WritingKeys>().is_some() {
        return;
    }
    cx.set_global(WritingKeys);
    let context = Some("Writing > Input");
    cx.bind_keys([
        // The key event tells us whether Return is held.
        KeyBinding::new("enter", NoAction, Some("ConversationMessage > Input")),
        KeyBinding::new("cmd-enter", NoAction, Some("ConversationMessage > Input")),
        KeyBinding::new(
            "alt-enter",
            Enter {
                secondary: false,
                shift: true,
            },
            context,
        ),
        KeyBinding::new("tab", NextFocus, context),
        KeyBinding::new("shift-tab", PreviousFocus, context),
        KeyBinding::new("escape", Escape, Some("Writing")),
    ]);
}

/// The editable text and original attachments, in the order they were added.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    pub text: String,
    pub attachments: Vec<Attachment>,
}

/// The layout of a message box. A task takes its footer from the caller.
pub enum Layout {
    Conversation,
    Expanded,
    Task(AnyView),
}

/// The action shown at the end of the message box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrimaryAction {
    #[default]
    Send,
    Stop,
    Stopping,
}

/// The actions a caller can handle. Read the current draft on `Changed`.
#[derive(Clone, Debug)]
pub enum MessageEvent {
    Changed,
    Send(Draft),
    /// Cmd+Return while messages can wait in a queue. It locks the draft as `Send` does.
    Queue(Draft),
    Stop,
    AddAttachment,
    Removed(Attachment),
}

/// Names the actions and attachment area of a message box.
pub struct Labels {
    pub add_attachment: SharedString,
    pub send: SharedString,
    pub shelf: SharedString,
    pub attachments: attachments::Labels,
}

/// A box for writing a message or task and adding pictures and files.
///
/// Keep one box for each conversation. `Send` keeps the draft visible and locks
/// it against edits from the user and the caller. So does `Queue`. Call `sent` to clear it or
/// `failed` to let the user edit it again. The caller must ignore late replies
/// from earlier sends. GPUI clears the undo history when the editor locks.
///
/// In the task layout, the caller must block its own button while it creates
/// the task. Use `set_draft` with an empty draft to clear the box after creation.
///
/// The Mac pasteboard reader gives GPUI file paths, text, or the first picture.
/// The accent picker has no marked text. GPUI handles Return before the picker
/// and its element input handler does not forward the opt-out for press and hold.
pub struct MessageBox {
    id: ElementId,
    name: SharedString,
    layout: Layout,
    labels: Labels,
    text: Entity<TextareaState>,
    attachments: Vec<Tile>,
    next_id: usize,
    send_enabled: bool,
    action: PrimaryAction,
    action_paused: bool,
    action_revision: usize,
    queue: bool,
    attachments_enabled: bool,
    send_focus: FocusHandle,
    shelf_scroll: ScrollHandle,
    shelf_focus: Option<usize>,
    _input: Subscription,
}

impl EventEmitter<MessageEvent> for MessageBox {}

impl MessageBox {
    pub fn new(
        id: impl Into<ElementId>,
        layout: Layout,
        name: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        labels: Labels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        init_keys(cx);
        let name = name.into();
        let text = editor(name.clone(), placeholder.into(), 10, window, cx);
        Self {
            id: id.into(),
            name,
            layout,
            labels,
            _input: observe_text(&text, MessageEvent::Changed, cx),
            text,
            attachments: Vec::new(),
            next_id: 0,
            send_enabled: true,
            action: PrimaryAction::Send,
            action_paused: false,
            action_revision: 0,
            queue: false,
            attachments_enabled: true,
            send_focus: cx.focus_handle().tab_stop(true),
            shelf_scroll: ScrollHandle::new(),
            shelf_focus: None,
        }
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.text.read(cx).focus_handle(cx)
    }

    /// Lets a scrolling page keep the focused send button in view.
    pub fn send_focus_handle(&self) -> FocusHandle {
        self.send_focus.clone()
    }

    pub fn draft(&self, cx: &App) -> Draft {
        Draft {
            text: self.text.read(cx).value().to_string(),
            attachments: self
                .attachments
                .iter()
                .map(|tile| tile.data.clone())
                .collect(),
        }
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = placeholder.into();
        let words = accessibility(self.name.clone(), placeholder.clone());
        self.text.update(cx, |text, cx| {
            text.set_accessibility(words);
            text.set_placeholder(placeholder, window, cx);
        });
    }

    /// Restore saved work silently while the editor is unlocked.
    pub fn set_draft(&mut self, draft: Draft, window: &mut Window, cx: &mut Context<Self>) {
        self.set_text(draft.text, window, cx);
        self.set_attachments(draft.attachments, cx);
    }

    /// Restore text without changing attachments or emitting a change event.
    pub fn set_text(
        &mut self,
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.text.read(cx).is_editable() {
            restore_text(&self.text, text.into(), window, cx);
            cx.notify();
        }
    }

    /// Restore attachments without changing text or emitting a change event.
    pub fn set_attachments(&mut self, attachments: Vec<Attachment>, cx: &mut Context<Self>) {
        if !self.text.read(cx).is_editable() {
            return;
        }
        let mut old = std::mem::take(&mut self.attachments);
        for attachment in attachments {
            if let Some(index) = old.iter().position(|tile| tile.data == attachment) {
                self.attachments.push(old.remove(index));
            } else {
                self.push(attachment, cx);
            }
        }
        cx.notify();
    }

    pub fn add_attachment(&mut self, attachment: Attachment, cx: &mut Context<Self>) {
        if self.text.read(cx).is_editable() {
            self.push(attachment, cx);
            self.changed(cx);
        }
    }

    /// Keep the attachment control visible when this app cannot attach files.
    pub fn set_attachments_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.attachments_enabled = enabled;
        cx.notify();
    }

    /// Keep editing available while sending is blocked.
    pub fn set_send_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.send_enabled = enabled;
        cx.notify();
    }

    /// Changes the action. A paused button keeps its look but takes no press.
    /// Return in the text still sends when the action is `Send`.
    pub fn set_primary_action(
        &mut self,
        action: PrimaryAction,
        paused: bool,
        cx: &mut Context<Self>,
    ) {
        if self.action != action || self.action_paused != paused {
            self.action = action;
            self.action_paused = paused;
            // End any press that began on an earlier action.
            self.action_revision += 1;
            cx.notify();
        }
    }

    /// Cmd+Return asks for a place in the queue, also while the button shows Stop.
    /// Otherwise it does the same as Return.
    pub fn set_queue(&mut self, queue: bool) {
        self.queue = queue;
    }

    /// Keeps a restored draft readable while the caller checks an earlier send.
    pub fn hold_for_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        lock(&self.text, window, cx);
        cx.notify();
    }

    /// Clear the draft after the caller accepts it.
    pub fn sent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if unlock(&self.text, cx) {
            self.set_draft(Draft::default(), window, cx);
            self.changed(cx);
        }
    }

    /// Keep the draft and let the user edit or send it again.
    pub fn failed(&mut self, cx: &mut Context<Self>) {
        if unlock(&self.text, cx) {
            cx.notify();
        }
    }

    fn push(&mut self, attachment: Attachment, cx: &mut App) {
        self.attachments.push(Tile::new(
            attachment,
            self.next_id,
            &self.labels.attachments,
            cx,
        ));
        self.next_id += 1;
    }

    fn changed(&self, cx: &mut Context<Self>) {
        cx.emit(MessageEvent::Changed);
        cx.notify();
    }

    fn has_content(&self, cx: &App) -> bool {
        !self.attachments.is_empty() || has_text(&self.text, cx)
    }

    fn can_send(&self, cx: &App) -> bool {
        self.send_enabled && self.text.read(cx).is_editable() && self.has_content(cx)
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.action == PrimaryAction::Send
            && self.can_send(cx)
            && !matches!(self.layout, Layout::Task(_))
        {
            let draft = self.hand_over(window, cx);
            cx.emit(MessageEvent::Send(draft));
        }
    }

    fn hand_over(&self, window: &mut Window, cx: &mut Context<Self>) -> Draft {
        lock(&self.text, window, cx);
        self.focus_handle(cx).focus(window, cx);
        cx.notify();
        self.draft(cx)
    }

    fn enter(&mut self, action: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if submit_on_enter(
            &self.text,
            action,
            !matches!(self.layout, Layout::Task(_)),
            window,
            cx,
        ) {
            self.send(window, cx);
        }
    }

    fn return_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        let command = modifiers == Modifiers::command();
        if event.keystroke.key == "enter"
            && (command || !modifiers.modified())
            && self.focus_handle(cx).is_focused(window)
        {
            cx.stop_propagation();
            if event.is_held || self.text.read(cx).is_composing() {
                return;
            }
            if !command || !self.queue {
                self.send(window, cx);
            } else if self.can_send(cx) {
                let draft = self.hand_over(window, cx);
                cx.emit(MessageEvent::Queue(draft));
            }
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_handle(cx).is_focused(window) {
            return;
        }
        if !self.text.read(cx).is_editable() {
            cx.stop_propagation();
            return;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        if !self.attachments_enabled {
            return;
        }
        let before = self.attachments.len();
        let mut has_paths = false;
        let mut has_text = false;
        for entry in item.into_entries() {
            match entry {
                ClipboardEntry::Image(image) => self.push(Attachment::Picture(Arc::new(image)), cx),
                ClipboardEntry::ExternalPaths(paths) => {
                    for path in paths.paths() {
                        has_paths = true;
                        self.push(Attachment::File(AttachedFile::new(path.clone(), "")), cx);
                    }
                }
                ClipboardEntry::String(text) => has_text |= !text.text.is_empty(),
            }
        }
        if self.attachments.len() != before {
            // Finder can supply path names as text. Leave other text to the
            // textarea so the user can undo its insertion.
            if has_paths || !has_text {
                cx.stop_propagation();
            }
            self.changed(cx);
        }
    }

    fn remove(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.text.read(cx).is_editable()
            && let Some(index) = self.attachments.iter().position(|tile| tile.id == id)
        {
            let item = self.attachments.remove(index);
            self.text.read(cx).focus_handle(cx).focus(window, cx);
            cx.emit(MessageEvent::Removed(item.data));
            self.changed(cx);
        }
    }

    fn add_button(&self, cx: &Context<Self>) -> IconButton {
        IconButton::new(
            "add-attachment",
            self.labels.add_attachment.clone(),
            Icon::Plus,
        )
        .icon_size(16.)
        .disabled(!self.attachments_enabled || !self.text.read(cx).is_editable())
        .on_click(cx.listener(|this, _, _, cx| {
            if this.attachments_enabled && this.text.read(cx).is_editable() {
                cx.emit(MessageEvent::AddAttachment);
            }
        }))
    }

    fn primary_button(&self, cx: &Context<Self>) -> impl IntoElement {
        let c = colours(cx);
        let revision = self.action_revision;
        let (label, enabled) = match self.action {
            PrimaryAction::Send => (self.labels.send.clone(), self.can_send(cx)),
            PrimaryAction::Stop => ("Stop".into(), true),
            PrimaryAction::Stopping => ("Stopping".into(), false),
        };
        let ink = if enabled {
            c.main_button_text
        } else {
            c.text_faint
        };
        let focus = self.send_focus.clone();
        div()
            .id(("message-action", revision))
            .flex_none()
            .capture_key_down(move |event, window, cx| {
                if event.is_held
                    && matches!(event.keystroke.key.as_str(), "enter" | "space")
                    && focus.is_focused(window)
                {
                    cx.stop_propagation();
                }
            })
            .child(
                base::Button::new("send-message")
                    .accessibility_label(label)
                    .track_focus(&self.send_focus)
                    .disabled(!enabled || self.action_paused)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.action_revision == revision && !this.action_paused {
                            match this.action {
                                PrimaryAction::Send => this.send(window, cx),
                                PrimaryAction::Stop => cx.emit(MessageEvent::Stop),
                                PrimaryAction::Stopping => {}
                            }
                        }
                    }))
                    .relative()
                    .w(px(26.))
                    .h(px(24.))
                    .rounded(px(7.))
                    .bg(if enabled { c.main_button } else { c.selected })
                    .when(enabled && !self.action_paused, |button| {
                        button.cursor_pointer()
                    })
                    .when(enabled, |button| {
                        button.child(focus_ring(px(7.), px(2.), c.text, &self.send_focus))
                    })
                    .when(self.action == PrimaryAction::Send, |button| {
                        button.child(Icon::Up.draw(ink))
                    })
                    .when(self.action != PrimaryAction::Send, |button| {
                        button.child(
                            div()
                                .id("stop-mark")
                                .test_support()
                                .size(px(10.))
                                .rounded(px(2.))
                                .bg(ink),
                        )
                    }),
            )
    }

    fn shelf(&mut self, window: &Window, cx: &Context<Self>) -> Div {
        let focused = self
            .attachments
            .iter()
            .position(|tile| tile.focus.is_focused(window));
        if focused != self.shelf_focus
            && let Some(index) = focused
        {
            self.shelf_scroll.scroll_to_item(index);
        }
        self.shelf_focus = focused;
        let disabled = !self.text.read(cx).is_editable();
        div()
            .relative()
            .child(
                div()
                    .id("attachments")
                    .test_support()
                    .role(Role::ScrollView)
                    .aria_label(self.labels.shelf.clone())
                    .track_scroll(&self.shelf_scroll)
                    .overflow_y_scroll()
                    .max_h(px(134.))
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .pl(px(4.))
                    .pr(px(10.))
                    .children(self.attachments.iter().enumerate().map(|(index, tile)| {
                        let id = tile.id;
                        tile.draw(
                            index + 1,
                            &self.labels.attachments,
                            disabled,
                            cx.listener(move |this, _, window, cx| this.remove(id, window, cx)),
                            cx,
                        )
                    })),
            )
            .child(scrollbar(&self.shelf_scroll, colours(cx)))
    }
}

impl Render for MessageBox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colours(cx);
        let conversation = matches!(self.layout, Layout::Conversation);
        let edge = if conversation && !self.has_content(cx) {
            c.line
        } else {
            c.text_faint
        };
        let shelf = (!self.attachments.is_empty()).then(|| self.shelf(window, cx));
        let control = writing_keys(frame(self.id.clone(), 710., 12., edge, cx))
            .when(conversation, |control| {
                control
                    .key_context("Writing ConversationMessage")
                    .capture_key_down(cx.listener(Self::return_key))
            })
            .child(focus_ring(px(12.), px(0.), c.text, &self.focus_handle(cx)))
            .test_support()
            .capture_action(cx.listener(Self::enter))
            .capture_action(cx.listener(Self::paste))
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.text.read(cx).focus_handle(cx).is_focused(window) {
                    window.blur(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !window.default_prevented() {
                        this.text.read(cx).focus_handle(cx).focus(window, cx);
                        window.prevent_default();
                    }
                }),
            )
            .flex()
            .flex_col();
        match &self.layout {
            Layout::Conversation => control
                .px(px(9.))
                .py(px(10.))
                .when_some(shelf, |box_, shelf| {
                    box_.child(shelf.mt(px(-5.)).mb(px(7.)))
                })
                .child(
                    div()
                        .flex()
                        .items_end()
                        .gap(px(8.))
                        .child(self.add_button(cx))
                        .child(edit_area(&self.text).flex_1().py(px(3.5)))
                        .child(self.primary_button(cx)),
                ),
            Layout::Expanded => control
                .min_h(px(96.))
                .px(px(9.))
                .pt(px(14.))
                .pb(px(9.))
                .justify_between()
                .gap(px(8.))
                .when_some(shelf, |box_, shelf| box_.child(shelf.mt(px(-9.))))
                .child(edit_area(&self.text).ml(px(6.)).mr(px(5.)))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(self.add_button(cx))
                        .child(self.primary_button(cx)),
                ),
            Layout::Task(footer) => control
                .max_w(px(640.))
                .min_h(px(108.))
                .p(px(11.))
                .pt(px(14.))
                .justify_between()
                .gap(px(8.))
                .when_some(shelf, |box_, shelf| box_.child(shelf.mt(px(-9.))))
                .child(edit_area(&self.text).mx(px(4.)))
                .child(footer.clone()),
        }
    }
}

/// A row of caller-provided controls and its labelled Open action.
#[derive(IntoElement)]
pub struct TerminalBox {
    id: ElementId,
    controls: AnyElement,
    label: SharedString,
    enabled: bool,
    open: Click,
}

impl TerminalBox {
    pub fn new(
        id: impl Into<ElementId>,
        controls: impl IntoElement,
        label: impl Into<SharedString>,
        enabled: bool,
        open: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            controls: controls.into_any_element(),
            label: label.into(),
            enabled,
            open: Box::new(open),
        }
    }
}

impl RenderOnce for TerminalBox {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        frame(self.id, 710., 12., colours(cx).text_faint, cx)
            .test_support()
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(13.))
            .pr(px(5.))
            .py(px(5.))
            .child(div().flex_1().min_w_0().child(self.controls))
            .child(
                Button::new("open", self.label)
                    .main()
                    .width(px(68.))
                    .disabled(!self.enabled)
                    .on_click(move |event, window, cx| {
                        if event.click_count() == 1 {
                            (self.open)(event, window, cx);
                        }
                    }),
            )
    }
}

pub(crate) fn editor(
    name: SharedString,
    placeholder: SharedString,
    max_rows: usize,
    window: &mut Window,
    cx: &mut App,
) -> Entity<TextareaState> {
    cx.new(|cx| {
        let mut text = TextareaState::new(window, cx)
            .auto_grow(1, max_rows)
            .placeholder(placeholder.clone());
        text.set_accessibility(accessibility(name, placeholder));
        text
    })
}

fn accessibility(name: SharedString, placeholder: SharedString) -> InputAccessibility {
    InputAccessibility::new(Some(Role::MultilineTextInput))
        .with_label(Some(name))
        .with_placeholder(Some(placeholder))
}

pub(crate) fn observe_text<T, E>(
    text: &Entity<TextareaState>,
    changed: E,
    cx: &mut Context<T>,
) -> Subscription
where
    T: EventEmitter<E>,
    E: Clone + 'static,
{
    cx.subscribe(text, move |_, _, event, cx| {
        if matches!(event, InputEvent::Change) {
            cx.emit(changed.clone());
        }
        cx.notify();
    })
}

pub(crate) fn restore_text(
    editor: &Entity<TextareaState>,
    text: SharedString,
    window: &mut Window,
    cx: &mut App,
) {
    editor.update(cx, |editor, cx| {
        if editor.value() != text {
            editor.set_value(text.clone(), window, cx);
            editor.set_selected_range(text.len()..text.len(), cx);
        }
    });
}

pub(crate) fn edit_area(text: &Entity<TextareaState>) -> Div {
    TextStyle::Text13
        .apply(div().min_w_0())
        .child(Textarea::new(text))
}

pub(crate) fn writing_keys(root: Stateful<Div>) -> Stateful<Div> {
    root.key_context("Writing")
        .on_action(|_: &NextFocus, window, cx| window.focus_next(cx))
        .on_action(|_: &PreviousFocus, window, cx| window.focus_prev(cx))
}

pub(crate) fn has_text(text: &Entity<TextareaState>, cx: &App) -> bool {
    text.read(cx).text().chars().any(|ch| !ch.is_whitespace())
}

pub(crate) fn submit_on_enter(
    text: &Entity<TextareaState>,
    action: &Enter,
    submits: bool,
    window: &Window,
    cx: &mut App,
) -> bool {
    let text = text.read(cx);
    if !text.focus_handle(cx).is_focused(window) {
        return false;
    }
    let composing = text.is_composing();
    let submit = submits && !action.secondary && !action.shift;
    if composing || submit {
        cx.stop_propagation();
    }
    submit && !composing
}

pub(crate) fn lock(text: &Entity<TextareaState>, window: &mut Window, cx: &mut App) {
    text.update(cx, |state, cx| {
        if state.is_composing() {
            state.unmark_text(window, cx);
        }
        state.set_readonly(true, cx);
    });
}

pub(crate) fn unlock(text: &Entity<TextareaState>, cx: &mut App) -> bool {
    if text.read(cx).is_editable() {
        return false;
    }
    text.update(cx, |state, cx| state.set_readonly(false, cx));
    true
}

fn box_fill(c: crate::look::Colours) -> Rgba {
    match c.theme {
        Theme::Dark => c.raised,
        Theme::Light => c.background,
    }
}

pub(crate) fn frame(
    id: impl Into<ElementId>,
    width: f32,
    radius: f32,
    edge: Rgba,
    cx: &App,
) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .w_full()
        .max_w(px(width))
        .flex_none()
        .border_1()
        .border_color(edge)
        .rounded(px(radius))
        .bg(box_fill(colours(cx)))
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{button::Button, testing::Hidden};
    use gpui::{
        ClipboardItem, ElementInputHandler, ExternalPaths, Image, ImageFormat, InputHandler, point,
        size,
        test::{TestEventExt as _, TestInput, TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::RefCell, io::Cursor, path::PathBuf, rc::Rc};

    const LETTERS: &str = "ə ğ ş ı İ ö ç ü ß  •  zażółć gęślą jaźń  •  z\u{307}\n\
        Привет  •  Γεια σου\nالعربية\nעברית\n中文  •  日本語  •  한글  •  👍🏽 👩‍👩‍👧‍👦";

    struct Page(Entity<MessageBox>);

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("page")
                .tab_group()
                .flex()
                .flex_col()
                .items_start()
                .child(Button::new("before", "Before").on_click(|_, _, _| {}))
                .child(self.0.clone())
                .child(Button::new("after", "After").on_click(|_, _, _| {}))
        }
    }

    fn labels() -> Labels {
        Labels {
            add_attachment: "Add attachment".into(),
            send: "Send message".into(),
            shelf: "Attachments".into(),
            attachments: attachments::Labels {
                picture: "Attached picture".into(),
                unavailable: "Cannot be shown".into(),
                remove_picture: "Remove picture".into(),
                remove_file: "Remove file".into(),
            },
        }
    }

    struct Fixture {
        hidden: Hidden,
        message: Entity<MessageBox>,
        text: Entity<TextareaState>,
        events: Rc<RefCell<Vec<MessageEvent>>>,
        _events: Subscription,
    }

    impl Fixture {
        fn new(width: f32, layout: impl FnOnce(&mut App) -> Layout) -> Self {
            let events = Rc::new(RefCell::new(Vec::new()));
            let mut view = None;
            let mut subscription = None;
            let mut hidden = Hidden::layout(Theme::Dark, width, 460., |window, cx| {
                let layout = layout(cx);
                let message = cx.new(|cx| {
                    MessageBox::new(
                        "message",
                        layout,
                        "Message",
                        "Write to Codex",
                        labels(),
                        window,
                        cx,
                    )
                });
                let events = events.clone();
                subscription = Some(cx.subscribe(&message, move |_, event, _| {
                    events.borrow_mut().push(event.clone());
                }));
                view = Some(message.clone());
                cx.new(|_| Page(message)).into()
            });
            let message = view.unwrap();
            let text = hidden.update(|window, cx| {
                window.render_frame(cx);
                message.read(cx).text.clone()
            });
            Self {
                hidden,
                message,
                text,
                events,
                _events: subscription.unwrap(),
            }
        }

        fn update<R>(
            &mut self,
            f: impl FnOnce(&Entity<MessageBox>, &Entity<TextareaState>, &mut Window, &mut App) -> R,
        ) -> R {
            self.hidden
                .update(|window, cx| f(&self.message, &self.text, window, cx))
        }

        fn sent(&self) -> Vec<Draft> {
            self.events
                .borrow()
                .iter()
                .filter_map(|event| match event {
                    MessageEvent::Send(draft) => Some(draft.clone()),
                    _ => None,
                })
                .collect()
        }
    }

    #[test]
    fn stop_shares_the_send_button_space_and_keeps_the_draft_editable() {
        let mut test = Fixture::new(770., |_| Layout::Conversation);
        let send = test.update(|message, _, window, cx| {
            let send = window.find_by_label("Send message").bounds();
            message.update(cx, |message, cx| {
                message.set_primary_action(PrimaryAction::Stop, false, cx)
            });
            send
        });
        test.update(|_, _, window, cx| {
            window.render_frame(cx);
            let stop = window.find_by_label("Stop");
            let mark = window.find("stop-mark").bounds();
            assert_eq!(stop.role(), Some(Role::Button));
            assert_eq!(stop.bounds(), send);
            assert_eq!(send.size, size(px(26.), px(24.)));
            assert_eq!(mark.size, size(px(10.), px(10.)));
            assert_eq!(mark.center(), send.center());
            window.click("send-message", cx);
        });
        test.update(|message, _, window, cx| {
            message.update(cx, |message, cx| {
                message.set_primary_action(PrimaryAction::Stopping, false, cx)
            });
            window.render_frame(cx);
            let stopping = window.find_by_label("Stopping");
            assert_eq!(stopping.role(), Some(Role::Button));
            assert_eq!(stopping.disabled(), Some(true));
            assert_eq!(stopping.bounds(), send);
            window.press("enter", cx);
            window.click("send-message", cx);
            window.click("message", cx);
            window.input("Still writing.", cx);
            window.press("enter", cx);
            assert_eq!(message.read(cx).draft(cx).text, "Still writing.");
        });
        assert!(test.sent().is_empty());
        assert_eq!(
            test.events
                .borrow()
                .iter()
                .filter(|event| matches!(event, MessageEvent::Stop))
                .count(),
            1
        );
    }

    #[test]
    fn holding_return_cannot_send_when_the_editor_switches_to_send() {
        let mut test = Fixture::new(770., |_| Layout::Conversation);
        test.update(|message, _, window, cx| {
            message.update(cx, |message, cx| {
                message.set_primary_action(PrimaryAction::Stop, false, cx)
            });
            window.click("message", cx);
            window.input("Keep this draft.", cx);
            window.key_down("shift-enter", false, cx);
            window.key_down("shift-enter", true, cx);
            window.key_up("shift-enter", cx);
            window.key_down("alt-enter", false, cx);
            window.key_down("alt-enter", true, cx);
            window.key_up("alt-enter", cx);
            window.input("Keep this too.", cx);
            window.key_down("enter", false, cx);
            message.update(cx, |message, cx| {
                message.set_primary_action(PrimaryAction::Send, true, cx)
            });
            window.key_down("enter", true, cx);
            window.key_up("enter", cx);
            assert_eq!(
                message.read(cx).draft(cx).text,
                "Keep this draft.\n\n\n\nKeep this too."
            );
        });
        assert!(test.sent().is_empty());

        test.update(|_, _, window, cx| window.press("enter", cx));
        let sent = test.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].text, "Keep this draft.\n\n\n\nKeep this too.");
    }

    #[test]
    fn command_return_queues_once_and_only_while_the_caller_has_a_queue() {
        let mut test = Fixture::new(770., |_| Layout::Conversation);
        let queued = |test: &Fixture| -> Vec<String> {
            let events = test.events.borrow();
            let drafts = events.iter().filter_map(|event| match event {
                MessageEvent::Queue(draft) => Some(draft.text.clone()),
                _ => None,
            });
            drafts.collect()
        };
        test.update(|message, _, window, cx| {
            message.update(cx, |message, cx| {
                message.set_primary_action(PrimaryAction::Stop, false, cx);
                message.set_queue(true);
            });
            window.click("message", cx);
            window.press("cmd-enter", cx);
            window.input("Later.", cx);
            window.press("enter", cx);
            window.key_down("cmd-enter", false, cx);
        });
        assert_eq!(queued(&test), ["Later."]);
        // The machine answers and the agent gets ready while the keys are still down.
        test.update(|message, _, window, cx| {
            window.key_down("cmd-enter", true, cx);
            message.update(cx, |message, cx| message.sent(window, cx));
            window.input("Next.", cx);
            window.key_down("cmd-enter", true, cx);
            message.update(cx, |message, cx| {
                message.set_primary_action(PrimaryAction::Send, true, cx);
                message.set_queue(false);
            });
            window.key_down("cmd-enter", true, cx);
            window.key_up("cmd-enter", cx);
            assert_eq!(message.read(cx).draft(cx).text, "Next.");
        });
        assert_eq!(queued(&test).len(), 1);
        assert!(test.sent().is_empty());

        // Without a queue it does the same as Return, and a modifier more does nothing.
        test.update(|_, _, window, cx| {
            window.press("cmd-shift-enter", cx);
            window.press("cmd-enter", cx);
        });
        assert_eq!(queued(&test).len(), 1);
        assert_eq!(test.sent().len(), 1);
        assert_eq!(test.sent()[0].text, "Next.");
    }

    #[test]
    fn a_pasted_picture_is_refused_while_files_cannot_be_attached() {
        let mut test = Fixture::new(770., |_| Layout::Conversation);
        test.update(|message, _, window, cx| {
            message.update(cx, |message, cx| message.set_attachments_enabled(false, cx));
            window.click("message", cx);
            for entries in [
                vec![image([1, 2, 3]).into()],
                vec![image([1, 2, 3]).into(), "Caption".to_owned().into()],
            ] {
                cx.write_to_clipboard(ClipboardItem { entries });
                window.press("cmd-v", cx);
            }
            let draft = message.read(cx).draft(cx);
            assert_eq!(draft.text, "Caption");
            assert!(draft.attachments.is_empty());
        });
    }

    #[test]
    fn mouse_and_keyboard_can_add_and_send_but_only_the_caller_clears_the_draft() {
        let mut test = Fixture::new(770., |_| Layout::Conversation);
        test.update(|_, _, window, cx| {
            assert_eq!(
                window.find_by_label("Message").role(),
                Some(Role::MultilineTextInput)
            );
            assert_eq!(
                window.find_by_label("Add attachment").role(),
                Some(Role::Button)
            );
            assert_eq!(
                window.find_by_label("Send message").role(),
                Some(Role::Button)
            );
            assert_eq!(window.find_by_label("Send message").disabled(), Some(true));
            window.click("send-message", cx);
            window.click("add-attachment", cx);
            window.press("space", cx);
            window.press("tab", cx);
            assert_eq!(window.find_by_label("Message").focused(), Some(true));
            window.press("enter", cx);
            window.input("one", cx);
            window.press("shift-enter", cx);
            window.input("two", cx);
            window.press("alt-enter", cx);
            window.input("three", cx);
            window.press("enter", cx);
            assert_eq!(window.find_by_label("Message").focused(), Some(true));
        });
        let sent = test.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].text, "one\ntwo\nthree");
        assert_eq!(
            test.events
                .borrow()
                .iter()
                .filter(|event| matches!(event, MessageEvent::AddAttachment))
                .count(),
            2
        );
        assert!(
            test.events
                .borrow()
                .iter()
                .any(|event| matches!(event, MessageEvent::Changed))
        );
        test.update(|message, _, window, cx| {
            assert_eq!(message.read(cx).draft(cx), sent[0]);
            window.render_frame(cx);
            assert_eq!(window.find_by_label("Send message").disabled(), Some(true));
            assert_eq!(
                window.find_by_label("Add attachment").disabled(),
                Some(true)
            );
            window.input("discarded", cx);
            window.press("enter", cx);
            window.press("shift-enter", cx);
            window.press("cmd-a", cx);
            window.press("backspace", cx);
            window.click("send-message", cx);
            message.update(cx, |this, cx| this.set_text("replacement", window, cx));
            assert_eq!(message.read(cx).draft(cx), sent[0]);

            message.update(cx, |this, cx| {
                this.set_send_enabled(false, cx);
                this.failed(cx);
            });
            window.press("cmd-down", cx);
            window.input("!", cx);
            window.press("enter", cx);
            assert_eq!(message.read(cx).draft(cx).text, "one\ntwo\nthree!");
            message.update(cx, |this, cx| this.set_send_enabled(true, cx));
            window.render_frame(cx);
            window.press("tab", cx);
            assert_eq!(window.find_by_label("Send message").focused(), Some(true));
            window.press("enter", cx);
        });
        let sent = test.sent();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1].text, "one\ntwo\nthree!");
        test.update(|message, _, window, cx| {
            message.update(cx, |this, cx| this.sent(window, cx));
            assert_eq!(message.read(cx).draft(cx), Draft::default());
        });
    }

    #[test]
    fn conversation_matches_both_widths_and_scrolls_after_ten_visual_lines() {
        for width in [556., 710.] {
            let mut test = Fixture::new(width, |_| Layout::Conversation);
            test.update(|_, text, window, cx| {
                let bounds = |window: &Window| window.find("message").bounds();
                let outer = bounds(window);
                assert_eq!(outer.size, size(px(width), px(46.)));
                let send = window.find("send-message").bounds();
                assert_eq!(send.origin - outer.origin, point(px(width - 36.), px(11.)));
                assert_eq!(send.size, size(px(26.), px(24.)));
                let add = window.find("add-attachment").bounds();
                assert_eq!(add.origin - outer.origin, point(px(10.), px(11.)));
                let padding = point(px(4.), px(4.));
                window.click_at("message", padding, cx);
                assert_eq!(window.find_by_label("Message").focused(), Some(true));
                let input = |_: &Window, cx: &App| {
                    ElementInputHandler::new(text.read(cx).input_bounds(), text.clone())
                };
                TestInput::new(input(window, cx), window).commit_text(&"word ".repeat(35), cx);
                window.render_frame(cx);
                assert!(text.read(cx).display_map().wrap_row_count() > 1);
                assert!(bounds(window).size.height > px(46.));

                window.press("cmd-a", cx);
                TestInput::new(input(window, cx), window).commit_text(&"A line\n".repeat(25), cx);
                window.render_frame(cx);
                let full = bounds(window);
                let visible = text.read(cx).input_bounds().size.height;
                assert_eq!(
                    visible,
                    TextStyle::Text13.line_height(Default::default()) * 10.
                );
                assert!(text.read(cx).content_height_f64() > f64::from(f32::from(visible)));
                let send = window.find("send-message").bounds();
                assert_eq!(send.bottom(), full.bottom() - px(11.));
                assert_eq!(
                    window.find("add-attachment").bounds().bottom(),
                    send.bottom()
                );
                window.press("cmd-down", cx);
                assert!(text.read(cx).scroll_y_f64() < 0.);
                window.press("cmd-up", cx);
                assert_eq!(text.read(cx).scroll_y_f64(), 0.);
                assert_eq!(bounds(window), full);
                window.press("escape", cx);
                assert_ne!(window.find_by_label("Message").focused(), Some(true));
                assert_eq!(text.read(cx).value(), "A line\n".repeat(25));
            });
        }
    }

    #[test]
    fn unicode_survives_copy_cut_paste_history_and_grapheme_movement() {
        let mut test = Fixture::new(710., |_| Layout::Conversation);
        test.update(|message, text, window, cx| {
            window.click("input-state", cx);
            let handler = ElementInputHandler::new(text.read(cx).input_bounds(), text.clone());
            TestInput::new(handler, window).commit_text(LETTERS, cx);
            window.press("cmd-a", cx);
            window.press("cmd-c", cx);
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some(LETTERS)
            );
            window.press("cmd-x", cx);
            assert_eq!(text.read(cx).value(), "");
            window.press("cmd-z", cx);
            assert_eq!(text.read(cx).value(), LETTERS);
            window.press("cmd-shift-z", cx);
            assert_eq!(text.read(cx).value(), "");
            window.press("cmd-v", cx);
            assert_eq!(text.read(cx).value(), LETTERS);
            window.press("enter", cx);
            message.update(cx, |this, cx| this.sent(window, cx));
            for cluster in ["z\u{307}", "ế", "한", "한", "👍🏽", "👩‍👩‍👧‍👦", "שָׁ", "عَ"]
            {
                let value = format!("a{cluster}b");
                let end = value.len() - 1;
                message.update(cx, |this, cx| this.set_text(value, window, cx));
                text.update(cx, |state, cx| state.set_selected_range(end..end, cx));
                window.press("left", cx);
                assert_eq!(text.read(cx).cursor(), 1);
                window.press("right", cx);
                assert_eq!(text.read(cx).cursor(), end);
                window.press("shift-left", cx);
                assert_eq!(text.read(cx).selected_value(), cluster);
                window.press("backspace", cx);
                assert_eq!(text.read(cx).value(), "ab");
            }
        });
        assert_eq!(test.sent()[0].text, LETTERS);
    }

    #[test]
    fn marked_text_blocks_return_and_accepts_replacement_and_dictation() {
        let mut test = Fixture::new(710., |_| Layout::Conversation);
        test.update(|_, text, window, cx| {
            window.click("input-state", cx);
            let handler = || ElementInputHandler::new(text.read(cx).input_bounds(), text.clone());
            let mut input = TestInput::new(handler(), window);
            input.compose_text(None, "ni", Some(2..2), cx);
            assert_eq!(input.marked_text_range(cx), Some(0..2));
            window.press("enter", cx);
            window.press("shift-enter", cx);
            window.press("alt-enter", cx);
            assert_eq!(text.read(cx).value(), "ni");

            let handler = ElementInputHandler::new(text.read(cx).input_bounds(), text.clone());
            let mut input = TestInput::new(handler, window);
            input.compose_text(None, "你好", Some(1..2), cx);
            assert_eq!(input.selected_text_range(cx).unwrap().range, 1..2);
            input.commit_text("你好", cx);
            assert_eq!(input.marked_text_range(cx), None);
            window.press("enter", cx);
        });
        assert_eq!(
            test.sent()
                .iter()
                .map(|draft| draft.text.as_str())
                .collect::<Vec<_>>(),
            ["你好"]
        );
        test.update(|message, text, window, cx| {
            message.update(cx, |this, cx| this.sent(window, cx));
            let bounds = text.read(cx).input_bounds();
            TestInput::new(ElementInputHandler::new(bounds, text.clone()), window)
                .commit_text("👍🏽 went home", cx);
            ElementInputHandler::new(bounds, text.clone()).replace_text_in_range(
                Some(5..9),
                "walked",
                window,
                cx,
            );
            assert_eq!(text.read(cx).value(), "👍🏽 walked home");
        });
    }

    fn image(colour: [u8; 3]) -> Image {
        let mut bytes = Cursor::new(Vec::new());
        image::RgbImage::from_pixel(88, 56, image::Rgb(colour))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        Image::from_bytes(ImageFormat::Png, bytes.into_inner())
    }

    #[test]
    fn synthetic_clipboard_keeps_both_originals_and_files_can_be_removed_with_keys() {
        let mut test = Fixture::new(710., |_| Layout::Conversation);
        let one = image([160, 30, 20]);
        let two = image([40, 100, 160]);
        let path = PathBuf::from("form-texts.pdf");
        test.update(|message, text, window, cx| {
            window.click("input-state", cx);
            window.input("Draft", cx);
            window.press("cmd-a", cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![one.clone().into(), two.clone().into()],
            });
            window.press("cmd-v", cx);
            assert_eq!(text.read(cx).selected_value(), "Draft");
            assert_eq!(message.read(cx).draft(cx).attachments.len(), 2);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![
                    ClipboardEntry::ExternalPaths(ExternalPaths(
                        [path.clone()].into_iter().collect(),
                    )),
                    "Filename".to_owned().into(),
                ],
            });
            window.press("cmd-v", cx);
            assert_eq!(text.read(cx).value(), "Draft");

            let outer = window.find("message").bounds();
            assert_eq!(outer.size, size(px(710.), px(112.)));
            for (id, x, width) in [(0_usize, 14., 96.), (1, 116., 96.), (2, 218., 172.)] {
                let tile = window.find(("attachment", id)).bounds();
                assert_eq!(tile.origin - outer.origin, point(px(x), px(6.)));
                assert_eq!(tile.size, size(px(width), px(64.)));
            }
            window.press("shift-tab", cx);
            window.press("shift-tab", cx);
            assert_eq!(
                window.find_by_label("Remove file form-texts.pdf").focused(),
                Some(true)
            );
            window.press("space", cx);
            assert_eq!(window.find_by_label("Message").focused(), Some(true));
            assert!(
                window
                    .try_find_by_label("Remove file form-texts.pdf")
                    .is_none()
            );
            window
                .within(("attachment", 0_usize))
                .click("remove-attachment", cx);
            window.click("send-message", cx);
        });
        assert_eq!(
            test.sent(),
            [Draft {
                text: "Draft".into(),
                attachments: vec![Attachment::Picture(Arc::new(two))],
            }]
        );
        assert!(test.events.borrow().iter().any(|event| matches!(
            event, MessageEvent::Removed(Attachment::File(file)) if file.path == path
        )));
    }

    #[test]
    fn synthetic_mixed_clipboard_uses_undo_and_saved_drafts_restore_silently() {
        let mut test = Fixture::new(710., |_| Layout::Conversation);
        let original = image([128, 128, 128]);
        let file = Attachment::File(AttachedFile::new("form-texts.pdf", "240 KB"));
        let saved = Draft {
            text: LETTERS.into(),
            attachments: vec![file.clone()],
        };
        test.update(|message, _, window, cx| {
            message.update(cx, |this, cx| this.set_draft(saved.clone(), window, cx));
            assert_eq!(message.read(cx).draft(cx), saved);
        });
        assert!(test.events.borrow().is_empty());
        test.update(|message, _, window, cx| {
            window.click("input-state", cx);
            window.press("cmd-a", cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![original.clone().into(), "Caption".to_owned().into()],
            });
            window.press("cmd-v", cx);
            assert_eq!(message.read(cx).draft(cx).text, "Caption");
            window.press("cmd-z", cx);
            assert_eq!(message.read(cx).draft(cx).text, LETTERS);
            assert_eq!(
                message.read(cx).draft(cx).attachments,
                [file, Attachment::Picture(Arc::new(original)),]
            );
        });
    }

    #[test]
    fn a_picture_or_file_can_be_sent_without_text() {
        let mut test = Fixture::new(556., |_| Layout::Conversation);
        let picture = Attachment::Picture(Arc::new(image([90, 50, 20])));
        let file = Attachment::File(AttachedFile::new("form-texts.pdf", "240 KB"));
        test.update(|message, _, window, cx| {
            for item in [&picture, &file] {
                message.update(cx, |this, cx| this.set_attachments(vec![item.clone()], cx));
                window.render_frame(cx);
                assert_ne!(window.find_by_label("Send message").disabled(), Some(true));
                window.click("send-message", cx);
                message.update(cx, |this, cx| this.sent(window, cx));
            }
        });
        assert_eq!(
            test.sent(),
            [picture, file].map(|item| Draft {
                text: String::new(),
                attachments: vec![item],
            })
        );
    }

    struct Choices;

    impl Render for Choices {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Button::new("choice", "Choose")
                .small()
                .on_click(|_, _, _| {})
        }
    }

    #[test]
    fn expanded_and_task_boxes_align_their_bottom_controls() {
        let mut expanded = Fixture::new(710., |_| Layout::Expanded);
        expanded.update(|_, text, window, cx| {
            let outer = window.find("message").bounds();
            assert_eq!(outer.size, size(px(710.), px(96.)));
            assert_eq!(
                text.read(cx).input_bounds().origin - outer.origin,
                point(px(16.), px(15.))
            );
            assert_eq!(
                window.find("add-attachment").bounds().origin - outer.origin,
                point(px(10.), px(62.))
            );
            assert_eq!(
                window.find("send-message").bounds().origin - outer.origin,
                point(px(674.), px(62.))
            );
        });

        let mut task = Fixture::new(710., |cx| Layout::Task(cx.new(|_| Choices).into()));
        task.update(|_, text, window, cx| {
            let outer = window.find("message").bounds();
            assert_eq!(outer.size, size(px(640.), px(108.)));
            assert_eq!(
                window.find("choice").bounds().origin - outer.origin,
                point(px(12.), px(72.))
            );
            assert!(window.try_find_by_label("Send message").is_none());
            assert!(window.try_find_by_label("Add attachment").is_none());
            window.click("input-state", cx);
            window.input("Task", cx);
            window.press("enter", cx);
            assert_eq!(text.read(cx).value(), "Task\n");
            window.press("tab", cx);
            assert_eq!(window.find_by_label("Choose").focused(), Some(true));
        });
        assert!(task.sent().is_empty());
    }

    #[test]
    fn task_accepts_pasted_files_and_pictures_and_its_shelf_scrolls() {
        let mut test = Fixture::new(250., |cx| Layout::Task(cx.new(|_| Empty).into()));
        test.update(|message, _, window, cx| {
            let file = |i| Attachment::File(AttachedFile::new(format!("file-{i}"), "1 KB"));
            message.update(cx, |this, cx| {
                this.set_attachments((0..7).map(file).collect(), cx)
            });
            window.click("input-state", cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![image([80, 90, 100]).into()],
            });
            window.press("cmd-v", cx);
            let draft = message.read(cx).draft(cx);
            assert_eq!(draft.attachments.len(), 8);
            assert!(matches!(
                draft.attachments.last(),
                Some(Attachment::Picture(_))
            ));
            let shelf = window.find_by_label("Attachments");
            assert_eq!(shelf.role(), Some(Role::ScrollView));
            assert!(shelf.bounds().size.height < px(140.));
            window.press("shift-tab", cx);
            window.render_frame(cx);
            assert_eq!(
                window.find_by_label("Remove picture 8").focused(),
                Some(true)
            );
            assert!(message.read(cx).shelf_scroll.offset().y < px(0.));
            window.press("space", cx);
            assert_eq!(message.read(cx).draft(cx).attachments.len(), 7);
            window.press("enter", cx);
            assert_eq!(message.read(cx).draft(cx).text, "\n");
        });
        assert!(test.sent().is_empty());
    }

    struct Empty;

    impl Render for Empty {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[test]
    fn terminal_opens_by_mouse_or_return_and_has_no_text_field() {
        let count = Rc::new(std::cell::Cell::new(0));
        let mut hidden = Hidden::layout(Theme::Light, 710., 80., |_, cx| {
            cx.new(|_| TerminalSample(count.clone())).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let outer = window.find("terminal").bounds();
            let open = window.find_by_label("Open");
            assert_eq!(outer.size, size(px(710.), px(40.)));
            assert_eq!(open.role(), Some(Role::Button));
            assert_eq!(open.bounds().size, size(px(68.), px(28.)));
            assert_eq!(open.bounds().origin - outer.origin, point(px(636.), px(6.)));
            assert!(window.try_find_by_label("Message").is_none());
            window.press("tab", cx);
            assert_eq!(window.find_by_label("Choose").focused(), Some(true));
            window.press("tab", cx);
            assert_eq!(window.find_by_label("Open").focused(), Some(true));
            window.press("enter", cx);
            assert_eq!(count.get(), 1);
            window.double_click("open", cx);
            assert_eq!(count.get(), 2);
        });
    }

    struct TerminalSample(Rc<std::cell::Cell<usize>>);

    impl Render for TerminalSample {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let count = self.0.clone();
            div().id("test").tab_group().child(TerminalBox::new(
                "terminal",
                Button::new("choice", "Choose")
                    .small()
                    .on_click(|_, _, _| {}),
                "Open",
                true,
                move |_, _, _| count.set(count.get() + 1),
            ))
        }
    }
}
