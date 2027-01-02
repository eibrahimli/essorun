//! Single-line fields for words, codes, times and edits inside a row.

use crate::look::{Icon, TextStyle, Theme, colours};
use gpui::{
    AnyElement, App, AppContext as _, Context, ElementId, Entity, EventEmitter, FocusHandle,
    Focusable, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Render, Role,
    SharedString, StatefulInteractiveElement as _, Styled, Subscription, TextAlign, Window,
    base::input::{
        Enter, Escape, InputAccessibility, InputBase, InputEditorStyle, InputEvent, InputState,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

/// An edit, a loss of focus, or a request to keep or discard the value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldEvent {
    Change(SharedString),
    Submit(SharedString),
    Blur(SharedString),
    Cancel,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Code,
    Time,
    Small,
    Compact,
    Inline,
}

type Leading = Box<dyn Fn(&mut App) -> AnyElement>;

/// An editable field. The caller handles validation and decides what to keep.
pub struct Field {
    id: ElementId,
    label: SharedString,
    input: Entity<InputState>,
    kind: Kind,
    width: Option<Pixels>,
    leading: Option<Leading>,
    error: Option<SharedString>,
    correct: Option<SharedString>,
    _subscription: Subscription,
}

impl Field {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        value: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(value)
                .context_menu(true)
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |_, input, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::Change => cx.emit(FieldEvent::Change(input.read(cx).value())),
                    InputEvent::Blur if !input.read(cx).focus_handle(cx).is_focused(window) => {
                        input.update(cx, |input, cx| input.set_selected_range(0..0, cx));
                        cx.emit(FieldEvent::Blur(input.read(cx).value()));
                    }
                    InputEvent::PressEnter { .. } => return,
                    InputEvent::Focus | InputEvent::Blur => {}
                }
                cx.notify();
            },
        );
        Self {
            id: id.into(),
            label: label.into(),
            input,
            kind: Kind::Text,
            width: None,
            leading: None,
            error: None,
            correct: None,
            _subscription: subscription,
        }
    }

    pub fn set_placeholder(
        &mut self,
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input
            .update(cx, |input, cx| input.set_placeholder(text, window, cx));
        cx.notify();
    }

    pub fn code(mut self) -> Self {
        self.kind = Kind::Code;
        self
    }

    pub fn time(mut self) -> Self {
        self.kind = Kind::Time;
        self
    }

    /// A text in a row of a form, as high as the buttons beside it.
    pub fn small(mut self) -> Self {
        self.kind = Kind::Small;
        self
    }

    /// A compact word in a numbered grid. Supply the number with `leading`.
    pub fn compact(mut self) -> Self {
        self.kind = Kind::Compact;
        self
    }

    /// Edit a value in place. Escape asks the caller to discard the edit.
    pub fn inline(mut self) -> Self {
        self.kind = Kind::Inline;
        self
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width);
        self
    }

    /// Render a mark or number before the editable text.
    pub fn leading<E: IntoElement>(mut self, leading: impl Fn(&mut App) -> E + 'static) -> Self {
        self.leading = Some(Box::new(move |cx| leading(cx).into_any_element()));
        self
    }

    pub fn set_value(
        &mut self,
        value: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input
            .update(cx, |input, cx| input.set_value(value.into(), window, cx));
        cx.notify();
    }

    /// Reads the value currently in the editor.
    pub fn value(&self, cx: &App) -> SharedString {
        self.input.read(cx).value()
    }

    /// Describes an invalid value to assistive technology and draws a Failed border.
    pub fn set_error(&mut self, error: Option<SharedString>, cx: &mut Context<Self>) {
        self.error = error;
        cx.notify();
    }

    /// Shows a check mark and gives its meaning to assistive technology.
    pub fn set_correct(&mut self, correct: Option<SharedString>, cx: &mut Context<Self>) {
        self.correct = correct;
        cx.notify();
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_disabled(disabled, cx));
        cx.notify();
    }

    /// Focus the field and select its value so the next edit replaces it.
    pub fn focus_and_select_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            if !input.presentation().is_disabled() {
                input.focus(window, cx);
                input.select_all(window, cx);
            }
        });
    }

    fn enter(&mut self, action: &Enter, _: &mut Window, cx: &mut Context<Self>) {
        if action.secondary || action.shift {
            return;
        }
        let input = self.input.read(cx);
        if !input.presentation().is_disabled() && !input.is_composing() {
            cx.emit(FieldEvent::Submit(input.value()));
            cx.stop_propagation();
        }
    }

    fn escape(&mut self, _: &Escape, _: &mut Window, cx: &mut Context<Self>) {
        if !self.input.read(cx).presentation().is_disabled() {
            cx.emit(FieldEvent::Cancel);
            cx.stop_propagation();
        }
    }
}

impl EventEmitter<FieldEvent> for Field {}

impl Focusable for Field {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }
}

impl Render for Field {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colours(cx);
        let focus = self.focus_handle(cx);
        let focused = focus.is_focused(window);
        let input = self.input.read(cx);
        let disabled = input.presentation().is_disabled();
        let value = input.value();
        let placeholder = input.presentation().placeholder().clone();
        let error = self.error.as_ref();
        let correct = self.correct.as_ref().filter(|_| error.is_none());
        let name = error.or(correct).map_or_else(
            || self.label.clone(),
            |status| format!("{}, {status}", self.label).into(),
        );
        let (style, width, height, radius, left, right, gap) = match self.kind {
            Kind::Text => (TextStyle::Text13, 240., 34., 8., 13., 11., 6.),
            Kind::Code => (TextStyle::Code13, 412., 34., 8., 11., 11., 6.),
            Kind::Time => (TextStyle::Text12Medium, 60., 28., 7., 4., 4., 0.),
            Kind::Small => (TextStyle::Text12, 490., 28., 7., 10., 10., 6.),
            Kind::Compact => (TextStyle::Text13Medium, 128., 28., 7., 3., 7., 12.),
            Kind::Inline => (TextStyle::Text13, 252., 28., 6., 24., 7., 7.),
        };
        let time = self.kind == Kind::Time;
        let text = if disabled { c.text_faint } else { c.text };
        let border = if disabled {
            c.line
        } else if error.is_some() {
            c.failed
        } else if focused || matches!(self.kind, Kind::Code | Kind::Inline) {
            c.text
        } else if self.kind == Kind::Compact {
            c.line.opacity(0.)
        } else {
            c.line
        };
        let fill = if disabled {
            c.selected
        } else {
            match self.kind {
                Kind::Text | Kind::Code if c.theme == Theme::Dark => c.raised,
                Kind::Text | Kind::Code | Kind::Inline => c.background,
                Kind::Compact if focused => c.background,
                Kind::Compact | Kind::Time | Kind::Small => c.background.opacity(0.),
            }
        };

        if !disabled {
            self.input.update(cx, |input, cx| {
                input.set_accessibility(
                    InputAccessibility::new(Some(Role::TextInput))
                        .with_label(Some(name.clone()))
                        .with_placeholder((!placeholder.is_empty()).then(|| placeholder.clone())),
                );
                input.set_editor_style(InputEditorStyle {
                    foreground: text.into(),
                    muted_foreground: c.text_faint.into(),
                    caret: c.text.into(),
                    selection: c.band_middle.opacity(0.45).into(),
                    ..Default::default()
                });
                input.set_text_align(
                    if time {
                        TextAlign::Center
                    } else {
                        TextAlign::Left
                    },
                    cx,
                );
            });
        }

        InputBase::new(self.id.clone())
            .when(!disabled, |field| {
                field.semantic_owner(self.input.entity_id())
            })
            .when(disabled, |field| {
                field
                    .accessibility_label(name)
                    .aria_value(value.clone())
                    .when(!placeholder.is_empty(), |field| {
                        field.aria_placeholder(placeholder.clone())
                    })
            })
            .when(disabled && focused, |field| field.track_focus(&focus))
            .disabled(disabled)
            .capture_action(cx.listener(Self::enter))
            .when(self.kind == Kind::Inline, |field| {
                field.on_action(cx.listener(Self::escape))
            })
            .when(!disabled, |field| {
                let focus = focus.clone();
                field.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    if !window.default_prevented() {
                        focus.focus(window, cx);
                        window.prevent_default();
                    }
                })
            })
            .w(self.width.unwrap_or(px(width)))
            .min_w_0()
            .max_w_full()
            .h(px(height))
            .rounded(px(radius))
            .border_1()
            .border_color(border)
            .bg(fill)
            .flex()
            .items_center()
            .gap(px(gap))
            .pl(px(left))
            .pr(px(right))
            .when_some(self.leading.as_ref(), |field, leading| {
                field.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .when(self.kind == Kind::Compact, |slot| {
                            slot.w(px(16.)).justify_end()
                        })
                        .child(leading(cx)),
                )
            })
            .child(
                style
                    .apply(div())
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .text_color(text)
                    .h_full()
                    .flex()
                    .items_center()
                    .when(!disabled, |d| {
                        d.child(
                            div()
                                .size_full()
                                .flex()
                                .items_center()
                                .opacity(if focused { 1. } else { 0. })
                                .child(self.input.clone()),
                        )
                    })
                    .when(!focused || disabled, |d| {
                        let (display, colour) = if value.is_empty() {
                            (placeholder, c.text_faint)
                        } else {
                            (value, text)
                        };
                        d.child(
                            div().absolute().inset_0().flex().items_center().child(
                                style
                                    .line(display, colour)
                                    .w_full()
                                    .when(time, Styled::text_center),
                            ),
                        )
                    }),
            )
            .when(correct.is_some(), |field| {
                let mark = if disabled { c.text_faint } else { c.passed };
                field.child(Icon::Check.at(16., mark).flex_none())
            })
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{
        button::Button,
        dialog::{Dialog, DialogButton, DialogState, DialogWidth},
        look::Theme,
        testing::Hidden,
    };
    use gpui::{
        Context, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::RefCell, rc::Rc};

    struct Fields([Entity<Field>; 4]);

    impl Render for Fields {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("fields")
                .tab_group()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(4.))
                .children(self.0.iter().cloned())
        }
    }

    struct Editor(Entity<Field>);

    impl Render for Editor {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("editor")
                .tab_group()
                .child(self.0.clone())
                .child(Button::new("next", "Next"))
        }
    }

    #[test]
    fn a_click_at_the_start_of_a_long_value_edits_the_visible_start() {
        const VALUE: &str = "a very long value that does not fit in the field at all";
        let mut hidden = Hidden::layout(Theme::Dark, 300., 90., |window, cx| {
            window.activate_window();
            let field = cx.new(|cx| Field::new("title", "Title", VALUE, window, cx));
            cx.new(|_| Editor(field)).into()
        });
        hidden.update(|window, cx| {
            window.click_at("title", point(px(14.), px(17.)), cx);
            window.input("X", cx);
            assert_eq!(
                window.find("title").value(),
                Some(format!("X{VALUE}").as_str())
            );
            window.press("cmd-right", cx);
            window.input("!", cx);
            window.click("next", cx);
        });
        hidden.update(|window, cx| {
            window.click_at("title", point(px(14.), px(17.)), cx);
            window.input("Y", cx);
            assert_eq!(
                window.find("title").value(),
                Some(format!("YX{VALUE}!").as_str())
            );
        });
    }

    #[test]
    fn tab_and_escape_still_work_after_a_dialog_field_is_disabled() {
        struct Form(Entity<DialogState>, Entity<Field>);

        impl Render for Form {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                Dialog::new("form", "Pair a machine", DialogWidth::Medium)
                    .content(self.1.clone())
                    .button(DialogButton::new("cancel", "Cancel").cancel())
                    .overlay(&self.0)
            }
        }

        for key in ["tab", "escape"] {
            let mut hidden = Hidden::layout(Theme::Dark, 600., 360., |window, cx| {
                let state = cx.new(|cx| DialogState::new(cx));
                let field = cx.new(|cx| Field::new("code", "Pairing code", "example", window, cx));
                cx.new(|cx| {
                    cx.subscribe(&field, |_, field, event, cx| {
                        if matches!(event, FieldEvent::Submit(_)) {
                            field.update(cx, |field, cx| field.set_disabled(true, cx));
                        }
                    })
                    .detach();
                    state.update(cx, |state, cx| state.open(window, cx));
                    Form(state, field)
                })
                .into()
            });
            hidden
                .cx
                .advance_clock(std::time::Duration::from_millis(300));
            hidden.update(|window, cx| {
                window.press("tab", cx);
                assert_eq!(window.find("code").focused(), Some(true));
                window.press("enter", cx);
            });
            hidden.update(|window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find("code").disabled(), Some(true));
                assert_eq!(window.find("code").focused(), Some(true));
                window.press(key, cx);
                if key == "tab" {
                    assert_eq!(window.find("cancel").focused(), Some(true));
                    window.press("shift-tab", cx);
                    assert_eq!(window.find("cancel").focused(), Some(true));
                } else {
                    assert!(window.try_find("form").is_none());
                }
            });
        }
    }

    #[test]
    fn a_focused_invalid_field_paints_only_its_error_border() {
        let mut hidden = Hidden::layout(Theme::Light, 300., 90., |window, cx| {
            let field = cx.new(|cx| {
                let mut field = Field::new("title", "Title", "Draft", window, cx);
                field.set_error(Some("Already in use".into()), cx);
                field
            });
            cx.new(|_| Editor(field)).into()
        });
        hidden.update(|window, cx| {
            window.press("tab", cx);
            let field = window.find_by_label("Title, Already in use");
            assert_eq!(field.focused(), Some(true));
            let bounds = window.find("title").bounds().scale(window.scale_factor());
            let mut borders = window
                .painted_quads()
                .into_iter()
                .filter(|quad| quad.bounds == bounds && quad.border_widths.top > Default::default())
                .peekable();
            assert!(borders.peek().is_some());
            assert!(borders.all(|quad| quad.border_color == colours(cx).failed.into()));
        });
    }

    #[test]
    fn fields_expose_values_and_report_edit_submit_and_cancel() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut rename = None;
        let mut hidden = Hidden::layout(Theme::Dark, 430., 150., |window, cx| {
            cx.new(|cx| {
                let name =
                    cx.new(|cx| Field::new("name", "Session name", "shop", window, cx).inline());
                rename = Some(name.clone());
                let observed = events.clone();
                cx.subscribe(&name, move |_, _, event: &FieldEvent, _| {
                    observed.borrow_mut().push(event.clone());
                })
                .detach();
                let disabled = cx.new(|cx| {
                    let mut field = Field::new("disabled", "Word 4", "garden", window, cx);
                    field.set_disabled(true, cx);
                    field
                });
                let code = cx.new(|cx| {
                    let mut field = Field::new("code", "Pairing code", "", window, cx).code();
                    field.set_placeholder("Type the code", window, cx);
                    field
                });
                let time = cx.new(|cx| Field::new("time", "Time", "07:15", window, cx).time());
                Fields([name, disabled, code, time])
            })
            .into()
        });
        hidden.update(|window, _| window.activate_window());
        hidden.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("name").bounds().size, size(px(252.), px(28.)));
            let code = window.find("code");
            assert_eq!(code.role(), Some(Role::TextInput));
            assert_eq!(code.label(), Some("Pairing code"));
            assert_eq!(code.placeholder(), Some("Type the code"));
            assert_eq!(code.bounds().size, size(px(412.), px(34.)));
            assert_eq!(window.find("time").bounds().size, size(px(60.), px(28.)));
            let disabled = window.find_by_label("Word 4");
            assert_eq!(disabled.role(), Some(Role::TextInput));
            assert_eq!(disabled.disabled(), Some(true));
            assert_eq!(disabled.value(), Some("garden"));
            assert_eq!(window.find("name").focused(), Some(false));
            rename
                .unwrap()
                .update(cx, |field, cx| field.focus_and_select_all(window, cx));
            window.render_frame(cx);
            assert_eq!(window.find("name").focused(), Some(true));
            window.input("x", cx);
        });
        hidden.update(|window, cx| {
            window.press("enter", cx);
            window.press("escape", cx);
            window.click("time", cx);
            assert_eq!(window.find("time").focused(), Some(true));
            assert_eq!(window.find("time").value(), Some("07:15"));
            window.press("shift-tab", cx);
            assert_eq!(window.find("code").focused(), Some(true));
        });
        assert_eq!(
            *events.borrow(),
            vec![
                FieldEvent::Change("x".into()),
                FieldEvent::Submit("x".into()),
                FieldEvent::Cancel,
                FieldEvent::Blur("x".into()),
            ]
        );
    }
    #[test]
    #[ignore = "requires Metal to check pixels"]
    fn the_unfocused_editor_paints_only_one_line() {
        const VALUE: &str = "Dark theme for all emails";
        struct Sample(Entity<Field>);

        impl Render for Sample {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let c = colours(cx);
                div().flex().items_start().child(self.0.clone()).child(
                    div()
                        .w(px(128.))
                        .h(px(34.))
                        .pl(px(14.))
                        .pr(px(12.))
                        .bg(c.raised)
                        .flex()
                        .items_center()
                        .child(TextStyle::Text13.line(VALUE, c.text).w_full()),
                )
            }
        }

        let mut hidden = Hidden::open(Theme::Dark, 256., 40., |window, cx| {
            let field =
                cx.new(|cx| Field::new("title", "Title", VALUE, window, cx).width(px(128.)));
            cx.new(|_| Sample(field)).into()
        });
        let picture = hidden.picture("field-unfocused-text");
        for x in 28..232 {
            for y in 8..60 {
                assert_eq!(picture.get_pixel(x, y), picture.get_pixel(x + 256, y));
            }
        }
    }
}
