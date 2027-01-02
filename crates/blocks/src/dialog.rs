//! Dialogs that keep focus on a question or a short form.

use crate::{
    button::Button,
    look::{Colours, TextStyle, Theme, colours, text::Spacing},
};
use gpui::{
    AnyElement, AnyWindowHandle, App, ClickEvent, Context, DispatchPhase, ElementId, Entity,
    FocusHandle, Global, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseUpEvent, ParentElement, Pixels, RenderOnce, SharedString, StatefulInteractiveElement,
    Styled, Subscription, TestSupportExt as _, Window, base, canvas, div,
    prelude::FluentBuilder as _, px,
};
use std::{
    collections::HashMap,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

const INPUT_DELAY: Duration = Duration::from_millis(300);
type Click = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type Cancel = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Default)]
struct OpenDialogs(HashMap<AnyWindowHandle, Vec<Weak<()>>>);

impl Global for OpenDialogs {}

/// Owns the opening time and the focus that a dialog borrows from its page.
pub struct DialogState {
    opened: Option<Instant>,
    before: Option<FocusHandle>,
    host: FocusHandle,
    initial: FocusHandle,
    initial_button: Option<Option<ElementId>>,
    guard: Option<Subscription>,
    shown: Option<Rc<()>>,
}

impl DialogState {
    pub fn new(cx: &mut App) -> Self {
        Self {
            opened: None,
            before: None,
            host: cx.focus_handle(),
            initial: cx.focus_handle(),
            initial_button: None,
            guard: None,
            shown: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.opened.is_some()
    }

    /// Whether a dialog has borrowed focus in this window.
    pub fn is_open_in(window: &Window, cx: &App) -> bool {
        cx.try_global::<OpenDialogs>()
            .and_then(|dialogs| dialogs.0.get(&window.window_handle()))
            .is_some_and(|dialogs| dialogs.iter().any(|dialog| dialog.strong_count() > 0))
    }

    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_with(None, window, cx);
    }

    /// Opens with the focus in a field supplied by the caller.
    pub fn open_focused(
        &mut self,
        focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_with(Some(focus), window, cx);
    }

    fn open_with(
        &mut self,
        focus: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_open() {
            return;
        }
        self.opened = Some(cx.background_executor().now());
        self.before = window.focused(cx);
        self.initial_button = focus.as_ref().map(|_| None);
        let target = window.window_handle();
        let shown = Rc::new(());
        let dialogs = &mut cx.default_global::<OpenDialogs>().0;
        dialogs.retain(|_, dialogs| {
            dialogs.retain(|dialog| dialog.strong_count() > 0);
            !dialogs.is_empty()
        });
        dialogs
            .entry(target)
            .or_default()
            .push(Rc::downgrade(&shown));
        self.shown = Some(shown);
        focus.as_ref().unwrap_or(&self.initial).focus(window, cx);
        let state = cx.entity().downgrade();
        self.guard = Some(cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() == target
                && match event.keystroke.key.as_str() {
                    "enter" | "escape" => true,
                    "space" => !focus.as_ref().is_some_and(|field| field.is_focused(window)),
                    _ => false,
                }
                && state
                    .upgrade()
                    .is_some_and(|state| state.read(cx).guarded(cx))
            {
                window.prevent_default();
                cx.stop_propagation();
            }
        }));
        window.refresh();
        cx.notify();
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.opened.take().is_none() {
            return;
        }
        self.guard = None;
        self.shown = None;
        if let Some(before) = self.before.take() {
            before.focus(window, cx);
        } else {
            window.blur(cx);
        }
        window.refresh();
        cx.notify();
    }

    fn guarded(&self, cx: &App) -> bool {
        self.opened
            .is_some_and(|opened| cx.background_executor().now() - opened < INPUT_DELAY)
    }
}

/// The three drawn widths of the dialog surface.
#[derive(Clone, Copy)]
pub enum DialogWidth {
    Compact,
    Medium,
    Wide,
}

impl DialogWidth {
    fn pixels(self) -> Pixels {
        px(match self {
            Self::Compact => 440.,
            Self::Medium => 460.,
            Self::Wide => 520.,
        })
    }
}

/// A footer action. Put the safe action in the main style for a warning.
pub struct DialogButton {
    id: ElementId,
    label: SharedString,
    main: bool,
    cancel: bool,
    disabled: bool,
    width: Option<Pixels>,
    click: Option<Click>,
}

impl DialogButton {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            main: false,
            cancel: false,
            disabled: false,
            width: None,
            click: None,
        }
    }

    pub fn main(mut self) -> Self {
        self.main = true;
        self
    }

    /// Closes the dialog and runs its cancellation handler.
    pub fn cancel(mut self) -> Self {
        self.cancel = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width);
        self
    }

    pub fn on_click(
        mut self,
        click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.click = Some(Rc::new(click));
        self
    }

    fn control(
        self,
        state: Option<&Entity<DialogState>>,
        initial: Option<&FocusHandle>,
        on_cancel: Option<Cancel>,
    ) -> Button {
        Button::new(self.id, self.label)
            .when(self.main, Button::main)
            .disabled(self.disabled)
            .focusable(state.is_some())
            .when_some(self.width, Button::width)
            .when_some(initial, Button::track_focus)
            .when_some(state.cloned(), |button, state| {
                button.on_click(move |event, window, cx| {
                    let active = state.read(cx);
                    // The second half of a slow double click was meant for the page.
                    if !active.is_open() || active.guarded(cx) || event.click_count() > 1 {
                        return;
                    }
                    if self.cancel {
                        close(&state, on_cancel.as_ref(), window, cx);
                    }
                    if let Some(click) = &self.click {
                        click(event, window, cx);
                    }
                })
            })
    }
}

/// A title, optional text and content, and a row of footer actions.
#[derive(IntoElement)]
pub struct Dialog {
    id: ElementId,
    title: SharedString,
    width: DialogWidth,
    text: Option<SharedString>,
    quiet: Option<Quiet>,
    body: Option<AnyElement>,
    leading: Option<AnyElement>,
    buttons: Vec<DialogButton>,
    body_gap: Pixels,
    footer_gap: Pixels,
    dismiss_on_shade: bool,
    dismiss_on_escape: bool,
    cancel: Option<Cancel>,
}

enum Quiet {
    Line(SharedString),
    Paragraph(SharedString),
}

impl Dialog {
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        width: DialogWidth,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            width,
            text: None,
            quiet: None,
            body: None,
            leading: None,
            buttons: Vec::new(),
            body_gap: px(12.),
            footer_gap: px(24.),
            dismiss_on_shade: true,
            dismiss_on_escape: true,
            cancel: None,
        }
    }

    pub fn text(mut self, text: impl Into<SharedString>) -> Self {
        self.text = Some(text.into());
        self
    }

    /// Adds quiet text that wraps.
    pub fn quiet(mut self, text: impl Into<SharedString>) -> Self {
        self.quiet = Some(Quiet::Paragraph(text.into()));
        self
    }

    /// Adds a single quiet line that ends in an ellipsis when space runs out.
    pub fn quiet_line(mut self, text: impl Into<SharedString>) -> Self {
        self.quiet = Some(Quiet::Line(text.into()));
        self
    }

    pub fn content(mut self, body: impl IntoElement) -> Self {
        self.body = Some(body.into_any_element());
        self
    }

    /// Places a caller-supplied element to the left of the title and body.
    pub fn leading(mut self, element: impl IntoElement) -> Self {
        self.leading = Some(element.into_any_element());
        self
    }

    pub fn button(mut self, button: DialogButton) -> Self {
        self.buttons.push(button);
        self
    }

    pub fn body_gap(mut self, gap: Pixels) -> Self {
        self.body_gap = gap;
        self
    }

    pub fn footer_gap(mut self, gap: Pixels) -> Self {
        self.footer_gap = gap;
        self
    }

    /// The caller can keep a click on the shade from discarding typed text.
    pub fn dismiss_on_shade(mut self, dismiss: bool) -> Self {
        self.dismiss_on_shade = dismiss;
        self
    }

    pub fn dismiss_on_escape(mut self, dismiss: bool) -> Self {
        self.dismiss_on_escape = dismiss;
        self
    }

    /// Runs after cancellation by the Cancel button, Escape or an allowed shade click.
    pub fn on_cancel(mut self, cancel: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.cancel = Some(Rc::new(cancel));
        self
    }

    /// Presents this dialog in the middle of the window while its state is open.
    pub fn overlay(self, state: &Entity<DialogState>) -> DialogOverlay {
        DialogOverlay {
            dialog: self,
            state: state.clone(),
        }
    }

    fn initial_button(&self) -> Option<ElementId> {
        self.buttons
            .iter()
            .find(|button| button.main && !button.disabled)
            .or_else(|| self.buttons.iter().find(|button| !button.disabled))
            .map(|button| button.id.clone())
    }

    fn surface(
        self,
        cx: &App,
        state: Option<&Entity<DialogState>>,
        limit: Option<gpui::Size<Pixels>>,
    ) -> base::ObservedElement<gpui::Stateful<gpui::Div>> {
        let c = colours(cx);
        let fill = match c.theme {
            Theme::Dark => c.raised,
            Theme::Light => c.background,
        };
        let stacked = self.leading.is_some() && limit.is_some_and(|limit| limit.width < px(440.));
        let two_columns = self.leading.is_some() && !stacked;
        let active = state.map(|state| state.read(cx));
        let actions = div()
            .flex()
            .justify_end()
            .flex_wrap()
            .gap(px(8.))
            .when(state.is_some(), |actions| {
                actions.capture_key_down(|event, window, cx| {
                    if event.is_held && matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                })
            })
            .children(self.buttons.into_iter().map(|button| {
                let focus = active
                    .filter(|active| {
                        active.initial_button.as_ref().and_then(Option::as_ref) == Some(&button.id)
                    })
                    .map(|active| &active.initial);
                button.control(state, focus, self.cancel.clone())
            }));
        let words = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(TextStyle::Heading16.line(self.title, c.text))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .mt(self.body_gap)
                    .when_some(self.text, |words, text| {
                        let paragraph = TextStyle::Text13.paragraph(text, c.text, Spacing::Loose);
                        words.child(paragraph.when(two_columns, |text| {
                            text.line_height(TextStyle::Text13.line_height(Spacing::Loose) - px(1.))
                        }))
                    })
                    .children(self.body)
                    .when_some(self.quiet, |words, quiet| {
                        words.child(match quiet {
                            Quiet::Line(text) => TextStyle::Text12
                                .line(text, c.text_quiet)
                                .h(TextStyle::Text12.line_height(Spacing::Loose)),
                            Quiet::Paragraph(text) => {
                                TextStyle::Text12.paragraph(text, c.text_quiet, Spacing::Loose)
                            }
                        })
                    }),
            )
            .child(div().mt(self.footer_gap).child(actions));

        div()
            .id(self.id)
            .test_support()
            .w(self.width.pixels())
            .when_some(limit, |panel, limit| {
                panel
                    .max_w(limit.width)
                    .max_h(limit.height)
                    .overflow_y_scroll()
            })
            .flex()
            .items_start()
            .gap(px(26.))
            .when(stacked, |panel| panel.flex_col().gap(px(12.)))
            .px(px(23.))
            .pt(px(if two_columns { 35. } else { 23. }))
            .pb(px(21.))
            .border_1()
            .border_color(c.line)
            .rounded(px(14.))
            .bg(fill)
            .when_some(self.leading, |panel, leading| {
                panel.child(
                    div()
                        .flex_none()
                        .max_w_full()
                        .overflow_hidden()
                        .pt(px(4.))
                        .child(leading),
                )
            })
            .child(words.when(stacked, |words| words.w_full()))
    }
}

impl RenderOnce for Dialog {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        self.surface(cx, None, None)
    }
}

fn close(state: &Entity<DialogState>, handler: Option<&Cancel>, window: &mut Window, cx: &mut App) {
    if !state.read(cx).is_open() {
        return;
    }
    state.update(cx, |state, cx| state.close(window, cx));
    if let Some(handler) = handler {
        handler(window, cx);
    }
}

fn ignore_early_mouse(state: &Entity<DialogState>) -> impl IntoElement {
    let state = state.downgrade();
    canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            let state_down = state.clone();
            window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && state_down
                        .upgrade()
                        .is_some_and(|state| state.read(cx).guarded(cx))
                {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            });
            window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && state
                        .upgrade()
                        .is_some_and(|state| state.read(cx).guarded(cx))
                {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .size_0()
}

/// A dialog attached to its own opening and focus state.
#[derive(IntoElement)]
pub struct DialogOverlay {
    dialog: Dialog,
    state: Entity<DialogState>,
}

impl RenderOnce for DialogOverlay {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = self.state;
        let active = state.read(cx);
        if !active.is_open() {
            return div().into_any_element();
        }
        if active.initial_button.is_none() {
            let initial = self.dialog.initial_button();
            state.update(cx, |state, _| state.initial_button = Some(initial));
        }

        let active = state.read(cx);
        let host = active.host.clone();
        let initial = active.initial.clone();
        let footer_has_focus = active
            .initial_button
            .as_ref()
            .and_then(Option::as_ref)
            .is_some_and(|id| self.dialog.buttons.iter().any(|button| &button.id == id));
        let label = self.dialog.title.clone();
        let description = self.dialog.text.clone();
        let close_on_shade = self.dialog.dismiss_on_shade;
        let close_on_escape = self.dialog.dismiss_on_escape;
        let cancel = {
            let state = state.clone();
            let handler = self.dialog.cancel.clone();
            move |window: &mut Window, cx: &mut App| {
                if !state.read(cx).guarded(cx) {
                    close(&state, handler.as_ref(), window, cx);
                }
            }
        };
        let c = colours(cx);
        let shade = Colours::new(Theme::Dark)
            .list_background
            .opacity(match c.theme {
                Theme::Dark => 0.55,
                Theme::Light => 0.30,
            });
        let backdrop = div()
            .absolute()
            .inset_0()
            .bg(shade)
            .occlude()
            .on_mouse_down(MouseButton::Left, {
                let cancel = cancel.clone();
                move |_, window, cx| {
                    cx.stop_propagation();
                    if close_on_shade {
                        cancel(window, cx);
                    }
                }
            });
        let viewport = window.viewport_size();
        let limit = gpui::size(
            (viewport.width - px(16.)).max(px(48.)),
            (viewport.height - px(16.)).max(px(48.)),
        );
        let panel = self.dialog.surface(cx, Some(&state), Some(limit));
        base::Dialog::new(cx)
            .focus_handle(host)
            .accessibility_label(label)
            .when_some(description, |dialog, text| {
                dialog.accessibility_description(text)
            })
            .close_on_escape(false)
            .close_on_backdrop_press(false)
            .backdrop(backdrop)
            .popup(
                base::DialogPopup::new().child(
                    panel
                        .key_context("PopoverContent")
                        .tab_group()
                        .when(!footer_has_focus, |panel| panel.track_focus(&initial))
                        .on_action(move |_: &base::actions::Cancel, window, cx| {
                            cx.stop_propagation();
                            if close_on_escape {
                                cancel(window, cx);
                            }
                        })
                        .child(ignore_early_mouse(&state)),
                ),
            )
            .into_any_element()
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::testing::Hidden;
    use gpui::base::input::{Input, InputAccessibility, InputState};
    use gpui::{
        AppContext as _, Render, Role, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::cell::Cell;

    struct Page {
        state: Entity<DialogState>,
        input: Option<Entity<InputState>>,
        action: Rc<Cell<Option<&'static str>>>,
        waiting: Rc<Cell<bool>>,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let state = self.state.clone();
            let remove = self.action.clone();
            let keep = self.action.clone();
            let dialog = Dialog::new("dialog-panel", "Remove this phone?", DialogWidth::Compact)
                .text("It can’t send commands or read new messages any more. Your\nother devices change to a new main key by themselves.")
                .quiet("Messages that it already downloaded may still be on it, behind its\nscreen lock.")
                .footer_gap(px(32.))
                .button(DialogButton::new("remove", "Remove").on_click(move |_, _, _| remove.set(Some("remove"))))
                .button(DialogButton::new("keep", "Keep it").main().cancel().disabled(self.waiting.get()))
                .on_cancel(move |_, _| keep.set(Some("keep")))
                .when_some(self.input.as_ref(), |dialog, input| {
                    dialog.dismiss_on_shade(input.read(cx).value().is_empty())
                        .content(TextStyle::Text13.apply(div()).child(Input::new(input)))
                });
            div()
                .id("page")
                .tab_group()
                .size_full()
                .child(
                    Button::new("launcher", "Manage devices").on_click(move |_, window, cx| {
                        state.update(cx, |state, cx| state.open(window, cx));
                    }),
                )
                .child(
                    Button::new("outside", "Other page action")
                        .on_click(|_, _, _| panic!("click passed through the shade")),
                )
                .child(dialog.overlay(&self.state))
        }
    }

    fn page(action: &Rc<Cell<Option<&'static str>>>, editable: bool) -> Hidden {
        page_with_waiting(action, editable, Rc::default())
    }

    fn page_with_waiting(
        action: &Rc<Cell<Option<&'static str>>>,
        editable: bool,
        waiting: Rc<Cell<bool>>,
    ) -> Hidden {
        Hidden::layout(Theme::Dark, 600., 360., |window, cx| {
            let state = cx.new(|cx| DialogState::new(cx));
            let input = editable.then(|| {
                cx.new(|cx| {
                    let mut input = InputState::new(window, cx);
                    input.set_accessibility(
                        InputAccessibility::new(Some(Role::TextInput))
                            .with_label(Some("Name".into())),
                    );
                    input
                })
            });
            cx.new(|_| Page {
                state,
                input,
                action: action.clone(),
                waiting,
            })
            .into()
        })
    }

    #[test]
    fn safe_button_starts_focused_and_early_clicks_and_return_are_ignored() {
        let action = Rc::new(Cell::new(None));
        let mut hidden = page(&action, false);
        hidden.update(|window, cx| {
            window.render_frame(cx);
            window.press("tab", cx);
            window.press("enter", cx);
            let dialog = window.find_by_label("Remove this phone?");
            assert_eq!(dialog.role(), Some(Role::Dialog));
            let panel = window.find("dialog-panel").bounds();
            assert_eq!(panel.origin, point(px(80.), px(69.)));
            assert_eq!(panel.size, size(px(440.), px(222.)));
            let keep = window.find_by_label("Keep it");
            assert_eq!(keep.role(), Some(Role::Button));
            assert_eq!(keep.bounds().size, size(px(76.), px(28.)));
            assert_eq!(keep.bounds().origin, point(px(420.), px(241.)));
            assert_eq!(keep.focused(), Some(true));
            window.press("tab", cx);
            assert_eq!(window.find_by_label("Remove").focused(), Some(true));
            window.press("shift-tab", cx);
            assert_eq!(window.find_by_label("Keep it").focused(), Some(true));
        });
        hidden.cx.advance_clock(Duration::from_millis(299));
        hidden.update(|window, cx| {
            window.click("remove", cx);
            window.click("outside", cx);
            window.press("enter", cx);
            window.press("escape", cx);
            assert_eq!(action.get(), None);
            assert!(window.try_find("dialog-panel").is_some());
            assert_eq!(window.find_by_label("Keep it").focused(), Some(true));
        });
        hidden.cx.advance_clock(Duration::from_millis(1));
        hidden.update(|window, cx| {
            window.press("enter", cx);
            assert_eq!(action.get(), Some("keep"));
            assert!(window.try_find("dialog-panel").is_none());
            assert_eq!(window.find_by_label("Manage devices").focused(), Some(true));
            action.set(None);
            window.click("launcher", cx);
        });
        hidden.cx.advance_clock(INPUT_DELAY);
        hidden.update(|window, cx| {
            window.click("remove", cx);
            assert_eq!(action.get(), Some("remove"));
            assert!(window.try_find("dialog-panel").is_some());
        });
    }

    #[test]
    fn held_activation_keys_cannot_press_a_dialog_button() {
        use gpui::{InputEvent as _, KeyDownEvent, KeyUpEvent, Keystroke};

        for key in ["enter", "space"] {
            let action = Rc::new(Cell::new(None));
            let mut hidden = page(&action, false);
            let keystroke = Keystroke::parse(key).unwrap();
            let down = |is_held| KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held,
                prefer_character_input: false,
            };
            hidden.update(|window, cx| {
                window.click("launcher", cx);
                window.dispatch_event(down(false).to_platform_input(), cx);
            });
            hidden.cx.advance_clock(INPUT_DELAY);
            hidden.update(|window, cx| {
                window.dispatch_event(
                    KeyUpEvent {
                        keystroke: keystroke.clone(),
                    }
                    .to_platform_input(),
                    cx,
                );
                assert_eq!(action.get(), None);
                window.dispatch_event(down(true).to_platform_input(), cx);
                window.dispatch_event(
                    KeyUpEvent {
                        keystroke: keystroke.clone(),
                    }
                    .to_platform_input(),
                    cx,
                );
                assert_eq!(action.get(), None);
                assert!(window.try_find("dialog-panel").is_some());
                window.press(key, cx);
                assert_eq!(action.get(), Some("keep"));
            });
        }
    }

    #[test]
    fn holding_space_in_a_dialog_editor_keeps_typing() {
        use gpui::{InputEvent as _, KeyDownEvent, Keystroke};

        let mut hidden = page(&Rc::default(), true);
        hidden.update(|window, cx| window.click("launcher", cx));
        hidden.cx.advance_clock(INPUT_DELAY);
        hidden.update(|window, cx| {
            window.press("tab", cx);
            assert_eq!(window.find_by_label("Name").focused(), Some(true));
            window.input("Phone ", cx);
            let event = KeyDownEvent {
                keystroke: Keystroke::parse("space").unwrap().with_simulated_ime(),
                is_held: true,
                prefer_character_input: true,
            };
            // The platform inserts the character when the event reaches it.
            if window
                .dispatch_event(event.to_platform_input(), cx)
                .propagate
            {
                window.input(" ", cx);
            }
            assert_eq!(window.find_by_label("Name").value(), Some("Phone  "));
        });
    }

    #[test]
    fn making_a_waiting_action_ready_does_not_move_focus() {
        let action = Rc::new(Cell::new(None));
        let waiting = Rc::new(Cell::new(true));
        let mut hidden = page_with_waiting(&action, false, waiting.clone());
        hidden.update(|window, cx| {
            window.click("launcher", cx);
            assert_eq!(window.find_by_label("Remove").focused(), Some(true));
            assert_eq!(window.find_by_label("Keep it").disabled(), Some(true));
        });
        hidden.cx.advance_clock(INPUT_DELAY);
        hidden.update(|window, cx| {
            window.click("keep", cx);
            assert_eq!(action.get(), None);
            waiting.set(false);
            window.refresh();
            window.render_frame(cx);
            assert_eq!(window.find_by_label("Remove").focused(), Some(true));
            window.press("enter", cx);
            assert_eq!(action.get(), Some("remove"));
            assert!(window.try_find("dialog-panel").is_some());
        });
    }

    #[test]
    fn shade_respects_typed_text_and_escape_and_cancel_restore_focus() {
        let action = Rc::new(Cell::new(None));
        let mut hidden = page(&action, true);
        hidden.update(|window, cx| {
            window.render_frame(cx);
            window.click("launcher", cx);
        });
        hidden.cx.advance_clock(INPUT_DELAY);
        hidden.update(|window, cx| {
            window.click("outside", cx);
            assert!(window.try_find("dialog-panel").is_none());
            assert_eq!(action.get(), Some("keep"));
            action.set(None);
            window.click("launcher", cx);
            window.press("tab", cx);
            assert_eq!(window.find_by_label("Name").focused(), Some(true));
            window.input("Phone", cx);
        });
        hidden.cx.advance_clock(INPUT_DELAY);
        hidden.update(|window, cx| {
            window.click("outside", cx);
            assert_eq!(action.get(), None);
            assert!(window.try_find("dialog-panel").is_some());
            window.press("escape", cx);
            assert_eq!(action.get(), Some("keep"));
            assert!(window.try_find("dialog-panel").is_none());
            assert_eq!(window.find_by_label("Manage devices").focused(), Some(true));
            action.set(None);
            window.click("launcher", cx);
        });
        hidden.cx.advance_clock(INPUT_DELAY);
        hidden.update(|window, cx| {
            window.click("keep", cx);
            assert_eq!(action.get(), Some("keep"));
            assert!(window.try_find("dialog-panel").is_none());
        });
    }
}
