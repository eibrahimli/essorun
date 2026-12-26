use super::{app::Example, drawings::Drawing};
use essorun_blocks::{
    button::Button,
    choice::Choice,
    command_box::{CommandBox, Kind as CommandKind},
    dialog::{Dialog, DialogButton, DialogState, DialogWidth},
    field::{Field, FieldEvent},
    look::{Colours, Icon, TextStyle, Theme, colours, text::Spacing},
    menu::{Menu, MenuRow, MenuSide, MenuState},
};
use gpui_kit::{
    App, AppContext as _, Div, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, Styled, Window, div, prelude::FluentBuilder as _, px,
};
use std::{cell::RefCell, rc::Rc};

pub fn examples(window: &mut Window, cx: &mut App) -> Vec<Example> {
    let mut examples = Vec::new();
    for (name, drawing, width, row) in [
        (
            "Normal row",
            "menu-row/state-normal",
            252.,
            model_row().selected(false),
        ),
        (
            "Checked row",
            "menu-row/state-checked",
            252.,
            model_row().selected(true),
        ),
        (
            "Normal two-line row",
            "menu-row-two-lines/state-normal",
            308.,
            workspace_row().selected(false),
        ),
        (
            "Checked two-line row",
            "menu-row-two-lines/state-checked",
            308.,
            workspace_row().selected(true),
        ),
    ] {
        examples.push(Example::new(name, Drawing::Part(drawing), move |_, _| {
            div().w(px(width)).child(row.clone())
        }));
    }

    for (label, trigger, side, gap, build, drawing) in [
        (
            "Menu of a session",
            "Rename, archive or delete",
            MenuSide::Left,
            6.,
            session_menu as fn(bool) -> Menu,
            Drawing::Screen("menu-of-a-session", 132, 429, 184, 105),
        ),
        (
            "Menu of a tab",
            "Split or close",
            MenuSide::Left,
            6.,
            tab_menu,
            Drawing::Screen("menu-of-a-tab", 479, 24, 184, 105),
        ),
        (
            "More choices",
            "More choices",
            MenuSide::Right,
            0.,
            more_choices,
            Drawing::Screen("more-choices", 933, 486, 264, 80),
        ),
        (
            "Terminal button of a chat",
            "Terminal",
            MenuSide::Right,
            6.,
            chat_terminal,
            Drawing::Screen("terminal-button-of-a-chat", 983, 70, 320, 100),
        ),
        (
            "Choose the permission mode",
            "Workspace access",
            MenuSide::Right,
            6.,
            permissions,
            Drawing::Screen("choose-the-permission-mode", 887, 416, 320, 214),
        ),
        (
            "Choose model and reasoning",
            "GPT-6.3-Astra",
            MenuSide::Left,
            6.,
            models,
            Drawing::Screen("new-session-choose-model-and-reasoning", 913, 416, 264, 344),
        ),
        (
            "What runs in the terminal",
            "Claude Code",
            MenuSide::Left,
            16.,
            session_terminal,
            Drawing::Screen("new-session-terminal", 786, 330, 320, 311),
        ),
    ] {
        let state = cx.new(|cx| MenuState::new(cx));
        examples.push(Example::new(label, drawing, move |_, cx| {
            let open = state.read(cx).is_open();
            let launch = state.clone();
            let attached = move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                launch.update(cx, |state, cx| state.open_below(side, px(gap), window, cx));
            };
            let button = match trigger {
                "Workspace access" | "GPT-6.3-Astra" | "Claude Code" => {
                    let icon = if trigger == "Workspace access" {
                        Icon::Lock
                    } else {
                        Icon::Agent
                    };
                    Choice::new("open-menu", trigger)
                        .icon(icon)
                        .open(open)
                        .on_click(attached)
                        .into_any_element()
                }
                _ => Button::new("open-menu", trigger)
                    .small()
                    .open(open)
                    .on_click(attached)
                    .into_any_element(),
            };
            let trigger = div().id("menu-trigger").child(button).when(
                matches!(label, "Menu of a session" | "Menu of a tab"),
                |trigger| {
                    let pointer = state.clone();
                    let keyboard = state.clone();
                    trigger
                        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                            cx.stop_propagation();
                            pointer
                                .update(cx, |state, cx| state.open_at(event.position, window, cx));
                        })
                        .on_key_down(move |event, window, cx| {
                            if event.keystroke.key == "f10" && event.keystroke.modifiers.shift {
                                cx.stop_propagation();
                                keyboard.update(cx, |state, cx| {
                                    state.open_below(MenuSide::Left, px(gap), window, cx);
                                });
                            }
                        })
                },
            );
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(8.))
                .child(build(true))
                .child(state.read(cx).anchor(trigger))
                .child(build(false).overlay(&state))
        }));
    }
    examples.push(Example::new("Disabled, long text and keyboard focus", None, |_, _| {
        Menu::new("menu", "More choices", px(264.))
            .row(MenuRow::new("disabled", "Change the permission mode…").disabled(true))
            .row(MenuRow::new("long", "Open a copy in Codex")
                .detail("Below the chat, in the same folder. A plain terminal for your own commands")
                .on_click(|_, _, _| {}))
            .row(MenuRow::new("keyboard", "Deny and say why…").on_click(|_, _, _| {}))
    }));

    for (title, build, drawing) in [
        (
            "Use YOLO?",
            before_yolo as fn(Option<&Entity<DialogState>>) -> Dialog,
            Drawing::Screen("before-yolo", 500, 302, 440, 216),
        ),
        (
            "Save with YOLO?",
            save_with_yolo,
            Drawing::Screen("save-a-job-with-yolo", 500, 302, 440, 216),
        ),
        (
            "Remove this phone?",
            remove_device,
            Drawing::Screen("remove-a-device", 500, 299, 440, 222),
        ),
    ] {
        examples.push(dialog_example(title, drawing, cx, move |state, _, _| {
            build(state)
        }));
    }

    let pairing = Pairing::new(window, cx);
    examples.push(dialog_example(
        "Add a machine",
        Drawing::Screen("add-a-machine", 490, 262, 460, 296),
        cx,
        move |state, _, cx| pairing.dialog(state, cx),
    ));
    examples.push(dialog_example(
        "Add a phone or computer",
        Drawing::Screen("add-a-phone-or-computer", 460, 266, 520, 288),
        cx,
        |_, _, cx| add_phone(cx),
    ));
    examples
}

fn model_row() -> MenuRow {
    MenuRow::new("astra", "GPT-6.3-Astra")
}

fn workspace_row() -> MenuRow {
    MenuRow::new("workspace", "Workspace access").detail("Free in this project, asks for the rest")
}

fn session_menu(still: bool) -> Menu {
    Menu::new("menu", "Menu of a session", px(184.))
        .row(highlight(
            MenuRow::new("rename", "Rename").icon(Icon::Edit, 14.),
            still,
        ))
        .row(MenuRow::new("archive", "Archive").icon(Icon::Archive, 14.))
        .divider()
        .row(MenuRow::new("delete", "Delete…").icon(Icon::Trash, 14.))
}

fn tab_menu(still: bool) -> Menu {
    Menu::new("menu", "Menu of a tab", px(184.))
        .row(highlight(
            MenuRow::new("right", "Split right").icon(Icon::Split, 14.),
            still,
        ))
        .row(MenuRow::new("down", "Split down").icon(Icon::SplitDown, 14.))
        .divider()
        .row(MenuRow::new("close", "Close").icon(Icon::Close, 12.))
}

fn more_choices(still: bool) -> Menu {
    Menu::new("menu", "More choices", px(264.))
        .row(highlight(
            MenuRow::new("deny", "Deny and say why…")
                .icon(Icon::Edit, 16.)
                .roomy(),
            still,
        ))
        .row(
            MenuRow::new("mode", "Change the permission mode…")
                .icon(Icon::Lock, 16.)
                .roomy(),
        )
}

fn highlight(row: MenuRow, still: bool) -> MenuRow {
    if still { row.highlighted(true) } else { row }
}

fn chat_terminal(_: bool) -> Menu {
    Menu::new("menu", "Terminal", px(320.))
        .row(
            MenuRow::new("copy", "Open a copy in Codex")
                .detail("In a new tab. This chat stays as it is"),
        )
        .row(MenuRow::new("plain", "Plain terminal").detail("Below the chat, in the same folder"))
}

fn permissions(_: bool) -> Menu {
    Menu::new("menu", "Permission mode", px(320.))
        .heading("What Codex may do without asking")
        .row(
            MenuRow::new("read", "Read-only")
                .detail("Asks before it edits files or goes online")
                .selected(false),
        )
        .row(workspace_row().selected(true))
        .row(
            MenuRow::new("review", "Auto review")
                .detail("Asks only when something looks risky")
                .selected(false),
        )
        .row(
            MenuRow::new("yolo", "YOLO")
                .detail("Never asks. Codex calls it Full access")
                .selected(false),
        )
}

fn models(_: bool) -> Menu {
    let mut menu = Menu::new("menu", "Model and reasoning", px(264.))
        .heading("Models that Codex offers on VPS")
        .row(model_row().selected(true))
        .row(MenuRow::new("mini", "GPT-6.3-Astra Mini").selected(false))
        .row(MenuRow::new("gpt", "GPT-6.2").selected(false))
        .divider()
        .heading("How much it thinks first")
        .row(
            MenuRow::new("low", "Low")
                .selected(false)
                .note("Codex’s default"),
        );
    for label in ["Medium", "High", "Extra high", "Max", "Ultra", "Persistent"] {
        menu = menu.row(MenuRow::new(label, label).selected(label == "High"));
    }
    menu
}

fn session_terminal(_: bool) -> Menu {
    let mut menu = Menu::new("menu", "Terminal", px(320.)).heading("What runs in the terminal");
    for label in [
        "Codex",
        "Claude Code",
        "OpenCode",
        "Antigravity",
        "Gemini CLI",
    ] {
        menu = menu.row(
            MenuRow::new(label, label)
                .detail("Its own terminal")
                .selected(label == "Claude Code"),
        );
    }
    menu.divider().row(
        MenuRow::new("none", "No agent")
            .detail("A plain terminal for your own commands")
            .selected(false),
    )
}

fn dialog_example(
    title: &'static str,
    drawing: Drawing,
    cx: &mut App,
    build: impl Fn(Option<&Entity<DialogState>>, &mut Window, &mut App) -> Dialog + 'static,
) -> Example {
    let state = cx.new(|cx| DialogState::new(cx));
    Example::new(title, drawing, move |window, cx| {
        let open = state.read(cx).is_open();
        let launch = state.clone();
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(8.))
            .child(build(None, window, cx))
            .child(
                Button::new("open-dialog", title).on_click(move |_, window, cx| {
                    launch.update(cx, |state, cx| state.open(window, cx));
                }),
            )
            .when(open, |sample| {
                sample.child(build(Some(&state), window, cx).overlay(&state))
            })
    })
}

fn before_yolo(state: Option<&Entity<DialogState>>) -> Dialog {
    Dialog::new("dialog-panel", "Use YOLO?", DialogWidth::Compact)
        .text("Codex will do everything without asking. It can change other\nprojects, use the internet, and read every key on VPS, also\nEssorun’s own.")
        .quiet_line("Only for this session. The next one starts with Workspace access again.")
        .button(close_on_click(DialogButton::new("use", "Use YOLO").width(px(84.)), state))
        .button(DialogButton::new("cancel", "Cancel").main().cancel())
}

fn save_with_yolo(state: Option<&Entity<DialogState>>) -> Dialog {
    Dialog::new("dialog-panel", "Save with YOLO?", DialogWidth::Compact)
        .text("Codex will do everything without asking, every time this job runs.\nIt can change other projects, use the internet, and read every key\non VPS, also Essorun’s own.")
        .quiet_line("An open lock in the list shows which jobs use YOLO.")
        .button(close_on_click(DialogButton::new("save", "Save with YOLO").width(px(116.)), state))
        .button(DialogButton::new("cancel", "Go back").width(px(78.)).main().cancel())
}

fn remove_device(state: Option<&Entity<DialogState>>) -> Dialog {
    Dialog::new("dialog-panel", "Remove this phone?", DialogWidth::Compact)
        .text("It can’t send commands or read new messages any more. Your\nother devices change to a new main key by themselves.")
        .quiet("Messages that it already downloaded may still be on it, behind its\nscreen lock.")
        .footer_gap(px(32.))
        .button(close_on_click(DialogButton::new("remove", "Remove"), state))
        .button(DialogButton::new("cancel", "Keep it").main().cancel())
}

const PAIRING_CODE: &str = "7KQ4-M2XD-9TRB-HW3C";

fn close_on_click(button: DialogButton, state: Option<&Entity<DialogState>>) -> DialogButton {
    if let Some(state) = state.cloned() {
        button.on_click(move |_, window, cx| state.update(cx, |state, cx| state.close(window, cx)))
    } else {
        button
    }
}

struct Pairing {
    command: Entity<CommandBox>,
    preview: Entity<Field>,
    editable: Entity<Field>,
    value: Rc<RefCell<SharedString>>,
}

impl Pairing {
    fn new(window: &mut Window, cx: &mut App) -> Self {
        let command = cx.new(|_| {
            CommandBox::new(
                "pair-command",
                "essorun pair",
                "Copy command",
                "Command copied",
                CommandKind::InPanel,
            )
        });
        let preview = cx
            .new(|cx| Field::new("preview-code", "Pairing code", PAIRING_CODE, window, cx).code());
        let editable =
            cx.new(|cx| Field::new("pair-code", "Pairing code", PAIRING_CODE, window, cx).code());
        let value = Rc::new(RefCell::new(SharedString::from(PAIRING_CODE)));
        let current = value.clone();
        cx.subscribe(&editable, move |_, event, cx| {
            if let FieldEvent::Change(value) = event {
                *current.borrow_mut() = value.clone();
                cx.refresh_windows();
            }
        })
        .detach();
        Self {
            command,
            preview,
            editable,
            value,
        }
    }

    fn dialog(&self, state: Option<&Entity<DialogState>>, cx: &App) -> Dialog {
        let c = colours(cx);
        let empty = state.is_some() && self.value.borrow().is_empty();
        let body = div()
            .flex()
            .flex_col()
            .child(TextStyle::Text13.line("1. Run this on the machine:", c.text))
            .child(div().mt(px(8.)).child(self.command.clone()))
            .child(
                div()
                    .mt(px(17.))
                    .child(TextStyle::Text13.line("2. Paste the code that it shows:", c.text)),
            )
            .child(div().mt(px(8.)).child(if state.is_some() {
                self.editable.clone()
            } else {
                self.preview.clone()
            }))
            .child(div().mt(px(12.)).child(TextStyle::Text12.paragraph(
                "The code works once and expires after a few minutes.",
                c.text_quiet,
                Spacing::Loose,
            )));
        Dialog::new("dialog-panel", "Add a machine", DialogWidth::Medium)
            .content(body)
            .body_gap(px(14.))
            .footer_gap(px(22.))
            .dismiss_on_shade(empty)
            .button(DialogButton::new("cancel", "Cancel").cancel())
            .button(close_on_click(
                DialogButton::new("add", "Add").main().disabled(empty),
                state,
            ))
    }
}

fn add_phone(cx: &App) -> Dialog {
    let c = colours(cx);
    let paper = Colours::new(Theme::Light);
    let qr = div()
        .size(px(200.))
        .rounded(px(12.))
        .bg(paper.background)
        .flex()
        .items_center()
        .justify_center()
        .child(TextStyle::Text12.line("QR code", paper.text_faint));
    let details: Div = div()
        .flex()
        .flex_col()
        .pt(px(15.))
        .child(TextStyle::Text12.line("No camera? Type this code:", c.text_quiet))
        .child(
            div()
                .mt(px(5.))
                .child(TextStyle::Code13.line(PAIRING_CODE, c.text)),
        )
        .child(
            div()
                .mt(px(10.))
                .mr(px(-2.))
                .child(TextStyle::Text12.paragraph(
                    "It works once and expires after a few minutes.",
                    c.text_faint,
                    Spacing::Normal,
                )),
        );
    Dialog::new("dialog-panel", "Add a phone or computer", DialogWidth::Wide)
        .text(
            "Open Essorun on the new device, choose\n“I already use Essorun”, and scan this\ncode.",
        )
        .body_gap(px(10.))
        .leading(qr)
        .content(details)
        .footer_gap(px(28.))
        .button(DialogButton::new("close", "Close").cancel())
}

#[cfg(test)]
mod tests {
    use super::*;
    use essorun_blocks::testing::Hidden;
    use gpui_kit::{
        AnyElement, Context, IntoElement, Render, point, size, test::TestWindowExt as _,
    };

    struct Sample(fn(&mut Window, &mut App) -> AnyElement);

    impl Render for Sample {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            (self.0)(window, cx)
        }
    }

    #[test]
    fn overlay_samples_match_the_drawn_boxes_in_both_themes() {
        for theme in [Theme::Dark, Theme::Light] {
            for (build, width, height, action, x, y) in [
                (
                    (|_, _| before_yolo(None).into_any_element())
                        as fn(&mut Window, &mut App) -> AnyElement,
                    440.,
                    216.,
                    "cancel",
                    340.,
                    166.,
                ),
                (
                    |_, _| save_with_yolo(None).into_any_element(),
                    440.,
                    216.,
                    "cancel",
                    338.,
                    166.,
                ),
                (
                    |_, _| remove_device(None).into_any_element(),
                    440.,
                    222.,
                    "cancel",
                    340.,
                    172.,
                ),
                (
                    |window, cx| Pairing::new(window, cx).dialog(None, cx).into_any_element(),
                    460.,
                    296.,
                    "add",
                    360.,
                    246.,
                ),
                (
                    |_, cx| add_phone(cx).into_any_element(),
                    520.,
                    288.,
                    "close",
                    420.,
                    238.,
                ),
            ] {
                let mut hidden =
                    Hidden::layout(theme, 600., 360., |_, cx| cx.new(|_| Sample(build)).into());
                hidden.update(|window, cx| {
                    window.render_frame(cx);
                    let panel = window.find("dialog-panel").bounds();
                    assert_eq!(panel.size, size(px(width), px(height)));
                    assert_eq!(
                        window.find(action).bounds().origin - panel.origin,
                        point(px(x), px(y)),
                    );
                });
            }

            for (build, width, height) in [
                (session_menu as fn(bool) -> Menu, 184., 105.),
                (tab_menu, 184., 105.),
                (more_choices, 264., 80.),
                (chat_terminal, 320., 100.),
                (permissions, 320., 214.),
                (models, 264., 344.),
                (session_terminal, 320., 311.),
            ] {
                struct MenuSample(fn(bool) -> Menu);
                impl Render for MenuSample {
                    fn render(
                        &mut self,
                        _: &mut Window,
                        _: &mut Context<Self>,
                    ) -> impl IntoElement {
                        (self.0)(true)
                    }
                }
                let mut hidden = Hidden::layout(theme, 360., 420., |_, cx| {
                    cx.new(|_| MenuSample(build)).into()
                });
                hidden.update(|window, cx| {
                    window.render_frame(cx);
                    assert_eq!(
                        window.find("menu").bounds().size,
                        size(px(width), px(height))
                    );
                });
            }
        }
    }
}
