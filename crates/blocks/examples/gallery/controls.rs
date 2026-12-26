use super::{app::Example, drawings::Drawing};
use essorun_blocks::{
    checkbox::Checkbox,
    choice::Choice,
    field::Field,
    look::{Icon, TextStyle, ThemePreference, colours},
    look_card::{LookCard, look_group},
    option::{OptionButton, option_group},
    row_button::RowButton,
    segments::{Segment, Segments},
    status::{State, Status},
    switch::Switch,
    tool_button::ToolButton,
};
use gpui_kit::{
    App, AppContext as _, Entity, Focusable as _, ParentElement, Styled, Window, div, px,
};
use std::{cell::Cell, rc::Rc};

pub fn examples(window: &mut Window, cx: &mut App) -> Vec<Example> {
    let mut examples = Vec::new();
    switches_and_checkboxes(&mut examples);
    options(&mut examples, window, cx);
    choices_and_buttons(&mut examples);
    // A window can focus one field. A picture shows the drawn one.
    let focused = cfg!(test).then_some("Field active");
    fields(&mut examples, focused, window, cx);
    examples.push(look_cards(
        "Look",
        Some(Drawing::Screen("look", 500, 150, 676, 168)),
        false,
    ));
    examples.push(look_cards("Look with a disabled choice", None, true));
    examples
}

fn switches_and_checkboxes(examples: &mut Vec<Example>) {
    for (name, label, drawing, initial, disabled) in [
        (
            "Switch on",
            "An agent asks a question",
            Some(Drawing::Part("switch/state-on")),
            true,
            false,
        ),
        (
            "Switch off",
            "An agent asks a question",
            Some(Drawing::Part("switch/state-off")),
            false,
            false,
        ),
        (
            "Notifications",
            "An agent asks a question",
            Some(Drawing::Screen("notifications", 1160, 141, 40, 24)),
            true,
            false,
        ),
        (
            "Default machine",
            "Default machine",
            Some(Drawing::Screen("machines", 1144, 207, 40, 24)),
            true,
            false,
        ),
        (
            "Check after a job",
            "Check",
            Some(Drawing::Screen("new-job", 1132, 402, 40, 24)),
            true,
            false,
        ),
        (
            "Switch disabled",
            "An agent asks a question",
            None,
            true,
            true,
        ),
    ] {
        let checked = Rc::new(Cell::new(initial));
        examples.push(Example::new(name, drawing, move |_, cx| {
            let state = &checked;
            let surface = if name == "Default machine" {
                colours(cx).raised
            } else {
                colours(cx).background
            };
            div().bg(surface).child(
                Switch::new("switch", label)
                    .selected(state.get())
                    .disabled(disabled)
                    .on_change(update_value(state)),
            )
        }));
    }

    for (name, drawing, initial, bare) in [
        (
            "Checkbox checked",
            Drawing::Part("checkbox/state-on"),
            true,
            true,
        ),
        (
            "Checkbox unchecked",
            Drawing::Part("checkbox/state-off"),
            false,
            true,
        ),
        (
            "New worktree",
            Drawing::Screen("new-session-choose-model-and-reasoning", 650, 386, 99, 24),
            true,
            false,
        ),
        (
            "Use the project folder",
            Drawing::Screen("new-session-in-the-project-folder", 650, 386, 99, 24),
            false,
            false,
        ),
    ] {
        let checked = Rc::new(Cell::new(initial));
        examples.push(Example::new(name, drawing, move |_, _| {
            let control = Checkbox::new("worktree", "New worktree")
                .selected(checked.get())
                .on_change(update_value(&checked));
            if bare { control.icon_only() } else { control }
        }));
    }
    examples.push(Example::new("Checkbox disabled", None, |_, _| {
        Checkbox::new("worktree", "New worktree")
            .selected(true)
            .disabled(true)
    }));
    examples.push(Example::new("Checkbox with a long label", None, |_, _| {
        div().w(px(100.)).child(Checkbox::new(
            "worktree",
            "New worktree in the project folder",
        ))
    }));
}

fn options(examples: &mut Vec<Example>, window: &mut Window, cx: &mut App) {
    for (name, part, initial) in [
        ("Option on", "option/size-small-state-on", true),
        ("Option off", "option/size-small-state-off", false),
    ] {
        let checked = Rc::new(Cell::new(initial));
        examples.push(Example::new(name, Drawing::Part(part), move |_, _| {
            OptionButton::new("every-day", "Every day")
                .selected(checked.get())
                .on_change(update_value(&checked))
        }));
    }
    let frequency = Rc::new(Cell::new(2));
    examples.push(Example::new(
        "One schedule",
        Drawing::Screen("new-job", 682, 272, 243, 28),
        move |_, _| {
            option_group("frequency", "When").children(
                ["Once", "Every day", "Days", "Hours"]
                    .into_iter()
                    .enumerate()
                    .map(|(index, label)| {
                        let select = update_value(&frequency);
                        OptionButton::new(label, label)
                            .selected(frequency.get() == index)
                            .radio()
                            .on_change(move |_, window, cx| select(&index, window, cx))
                    }),
            )
        },
    ));

    let time = field(window, cx, "Time", "07:15", |field, _, _| field.time());
    let days = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let week = days.map(|day| Rc::new(Cell::new(day != "Sat" && day != "Sun")));
    examples.push(Example::new(
        "Several days and the time",
        Drawing::Screen("new-job", 682, 312, 404, 28),
        move |_, _| {
            div()
                .flex()
                .gap(px(14.))
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .children(days.into_iter().zip(&week).map(|(day, checked)| {
                            OptionButton::new(day, day)
                                .selected(checked.get())
                                .width(px(42.))
                                .on_change(update_value(checked))
                        })),
                )
                .child(time.clone())
        },
    ));
    examples.push(Example::new("Option disabled", None, |_, _| {
        OptionButton::new("hours", "Hours").disabled(true)
    }));
    examples.push(Example::new("Option with a long label", None, |_, _| {
        OptionButton::new("hours", "Every day after the work is done")
            .selected(true)
            .width(px(76.))
    }));

    for (name, screen, initial) in [
        ("Chat selected", "new-session-choose-model-and-reasoning", 0),
        ("Terminal selected", "new-session-terminal", 1),
    ] {
        let selected = Rc::new(Cell::new(initial));
        examples.push(Example::new(
            name,
            Drawing::Screen(screen, 497, 238, 183, 32),
            move |_, _| {
                let select = update_value(&selected);
                Segments::new(
                    "mode",
                    "Chat or terminal",
                    [
                        Segment::new("Chat", Icon::Chat),
                        Segment::new("Terminal", Icon::Terminal),
                    ],
                )
                .selected(selected.get())
                .on_change(select)
            },
        ));
    }
    examples.push(Example::new(
        "Segments with a long and a disabled choice",
        None,
        |_, _| {
            div().w(px(183.)).child(Segments::new(
                "mode",
                "Chat or terminal",
                [
                    Segment::new("Chat", Icon::Chat),
                    Segment::new("An agent in its own terminal", Icon::Terminal).disabled(true),
                ],
            ))
        },
    ));
}

fn choices_and_buttons(examples: &mut Vec<Example>) {
    for (name, label, icon, part) in [
        (
            "Project",
            "shop",
            Icon::Folder,
            "choice/size-small-kind-project",
        ),
        (
            "Machine",
            "VPS",
            Icon::Server,
            "choice/size-small-kind-machine",
        ),
        (
            "Computer",
            "Mac",
            Icon::Laptop,
            "choice/size-small-kind-computer",
        ),
        (
            "Agent",
            "Codex",
            Icon::Agent,
            "choice/size-small-kind-agent",
        ),
        (
            "Model",
            "GPT-6.3-Astra",
            Icon::Cube,
            "choice/size-small-kind-model",
        ),
        (
            "Reasoning",
            "High",
            Icon::Effort,
            "choice-how/size-small-kind-reasoning",
        ),
        (
            "Permission",
            "Workspace access",
            Icon::Lock,
            "choice-how/size-small-kind-permission",
        ),
        (
            "YOLO permission",
            "YOLO",
            Icon::Unlock,
            "choice-how/size-small-kind-yolo",
        ),
    ] {
        examples.push(Example::new(name, Drawing::Part(part), move |_, _| {
            let choice = Choice::new(name, label).icon(icon);
            if icon == Icon::Unlock {
                choice.strong()
            } else {
                choice
            }
        }));
    }
    for (name, label, y, width) in [
        ("Agents at the same time", "3", 242, 42),
        ("Longest time for one job", "3 hours", 278, 75),
    ] {
        examples.push(Example::new(
            name,
            Drawing::Screen("machines", 736, y, width, 26),
            move |_, cx| {
                div()
                    .bg(colours(cx).raised)
                    .child(Choice::new(name, label).accessibility_label(format!("{name}, {label}")))
            },
        ));
    }
    examples.push(Example::new("Choice disabled", None, |_, _| {
        Choice::new("permission", "Workspace access")
            .icon(Icon::Lock)
            .disabled(true)
    }));
    examples.push(Example::new("Choice with a long label", None, |_, _| {
        div()
            .w(px(100.))
            .child(Choice::new("permission", "Workspace access for this project").icon(Icon::Lock))
    }));

    for (name, label, icon, part) in [
        (
            "Project in a row",
            "shop",
            Some(Icon::Folder),
            "row-button/kind-project",
        ),
        (
            "Machine in a row",
            "VPS",
            Some(Icon::Server),
            "row-button/kind-machine",
        ),
        (
            "Machine in a conversation",
            "VPS",
            Some(Icon::Server),
            "row-button/kind-place",
        ),
        (
            "Agent in a row",
            "Codex",
            Some(Icon::Agent),
            "row-button/kind-agent",
        ),
        (
            "Model and reasoning in a row",
            "GPT-6.3-Astra",
            None,
            "row-button/kind-model",
        ),
        (
            "Permission in a row",
            "Workspace access",
            Some(Icon::Lock),
            "row-button/kind-permission",
        ),
        (
            "YOLO in a row",
            "YOLO",
            Some(Icon::Unlock),
            "row-button/kind-yolo",
        ),
    ] {
        examples.push(Example::new(name, Drawing::Part(part), move |_, _| {
            let button = RowButton::new(name, label);
            let button = match icon {
                Some(icon) => button.icon(icon),
                None => button.detail("High"),
            };
            match name {
                "Machine in a conversation" => button,
                "YOLO in a row" => button.strong().open(false),
                _ => button.open(name == "Model and reasoning in a row"),
            }
        }));
    }
    examples.push(Example::new("Row button disabled", None, |_, _| {
        RowButton::new("permission", "Workspace access")
            .icon(Icon::Lock)
            .open(false)
            .disabled(true)
    }));
    examples.push(Example::new("Row button with long labels", None, |_, _| {
        div().w(px(100.)).child(
            RowButton::new("model", "GPT-6.3-Astra")
                .detail("Extra high")
                .open(false),
        )
    }));

    for (name, label, icon, drawing, open) in [
        (
            "Terminal",
            "Terminal",
            Icon::Terminal,
            Drawing::Part("tool-button/icon-terminal"),
            false,
        ),
        (
            "Terminal clicked",
            "Terminal",
            Icon::Terminal,
            Drawing::Screen("terminal-button-of-a-chat", 1220, 40, 87, 24),
            true,
        ),
        (
            "Changed files",
            "Changed files",
            Icon::Files,
            Drawing::Part("tool-button/icon-changed-files"),
            false,
        ),
        (
            "Changed files open",
            "Changed files",
            Icon::Files,
            Drawing::Screen("changed-files", 789, 40, 122, 24),
            true,
        ),
    ] {
        examples.push(Example::new(name, drawing, move |_, _| {
            let button = ToolButton::new(name, label, icon).open(open);
            if icon == Icon::Files {
                button.count(4)
            } else {
                button.menu()
            }
        }));
    }
    examples.push(Example::new("Tool button disabled", None, |_, _| {
        ToolButton::new("terminal", "Terminal", Icon::Terminal)
            .menu()
            .disabled(true)
    }));
    examples.push(Example::new(
        "Tool button with a long label",
        None,
        |_, _| {
            div().w(px(100.)).child(
                ToolButton::new("files", "Changed files in this project", Icon::Files)
                    .count(4)
                    .open(false),
            )
        },
    ));
}

fn fields(examples: &mut Vec<Example>, focused: Option<&str>, window: &mut Window, cx: &mut App) {
    let focus = |name, value, view: &Entity<Field>, window: &mut Window, cx: &mut App| {
        if focused == Some(name) {
            window.activate_window();
            view.read(cx).focus_handle(cx).focus(window, cx);
            // The drawing puts the caret after the value.
            view.update(cx, |field, cx| field.set_value(value, window, cx));
        }
    };
    for (name, value, drawing) in [
        (
            "Field filled",
            "garden",
            Drawing::Part("field/size-small-state-filled"),
        ),
        (
            "Field active",
            "garden",
            Drawing::Part("field/size-small-state-active"),
        ),
        (
            "Word 4",
            "garden",
            Drawing::Screen("check-recovery-key", 576, 310, 240, 34),
        ),
        (
            "Word 11",
            "forest",
            Drawing::Screen("check-recovery-key", 576, 354, 240, 34),
        ),
        (
            "Word 19",
            "cop",
            Drawing::Screen("check-recovery-key", 576, 398, 240, 34),
        ),
    ] {
        let view = field(window, cx, name, value, |mut field, _, cx| {
            if matches!(name, "Word 4" | "Word 11") {
                field.set_correct(Some("Right".into()), cx);
            }
            field
        });
        focus(name, value, &view, window, cx);
        examples.push(Example::view(name, drawing, view));
    }

    for (name, value, drawing) in [
        (
            "Code",
            "7KQ4-M2XD-9TRB-HW3C",
            Drawing::Part("field/size-small-state-code"),
        ),
        (
            "Add a machine",
            "7KQ4-M2XD-9TRB-HW3C",
            Drawing::Screen("add-a-machine", 514, 422, 412, 34),
        ),
        (
            "Connect this Mac",
            "7KQ4-M2XD-9T",
            Drawing::Screen("connect-this-mac", 500, 360, 412, 34),
        ),
    ] {
        let view = field(window, cx, name, value, |field, _, _| field.code());
        examples.push(Example::view(name, drawing, view));
    }

    for (name, number, value, x, y) in [
        ("Recovery word filled", "1", "river", 446, 295),
        ("Recovery word active", "7", "sil", 586, 295),
        ("Recovery word empty", "13", "", 726, 295),
    ] {
        let view = field(window, cx, name, value, |field, _, _| {
            field
                .compact()
                .leading(move |cx| TextStyle::Text13.line(number, colours(cx).text_faint))
        });
        let drawing = Drawing::Screen("type-the-recovery-key", x, y, 128, 28);
        focus(name, value, &view, window, cx);
        examples.push(Example::new(name, drawing, move |_, cx| {
            div().bg(colours(cx).raised).child(view.clone())
        }));
    }

    let name = "Dark theme for all emails";
    let rename = field(window, cx, "Session name", name, |field, _, _| {
        field
            .inline()
            .leading(|_| Status::new("status", "Quiet", State::Quiet))
    });
    focus("Rename a session", name, &rename, window, cx);
    examples.push(Example::view(
        "Rename a session",
        Drawing::Screen("rename-a-session", 6, 409, 252, 28),
        rename,
    ));

    for (name, value) in [
        ("Field with a placeholder", ""),
        ("Field with an error", "cop"),
        ("Field disabled", "garden"),
        (
            "Field with a long value",
            "Dark theme for all emails in the shop project",
        ),
    ] {
        let view = field(window, cx, name, value, |mut field, window, cx| {
            match name {
                "Field with a placeholder" => field.set_placeholder("Word 4", window, cx),
                "Field with an error" => field.set_error(Some("Check this word".into()), cx),
                "Field disabled" => field.set_disabled(true, cx),
                _ => return field.width(px(128.)),
            }
            field
        });
        examples.push(Example::view(name, None, view));
    }
}

fn field(
    window: &mut Window,
    cx: &mut App,
    label: &'static str,
    value: &'static str,
    configure: impl FnOnce(Field, &mut Window, &mut gpui_kit::Context<Field>) -> Field,
) -> Entity<Field> {
    cx.new(|cx| {
        let field = Field::new("field", label, value, window, cx);
        configure(field, window, cx)
    })
}

fn look_cards(name: &'static str, drawing: Option<Drawing>, disabled: bool) -> Example {
    let current = Rc::new(Cell::new(ThemePreference::System));
    Example::new(name, drawing, move |_, _| {
        look_group("look", "Look").children(
            [
                ("Dark", ThemePreference::Dark),
                ("Light", ThemePreference::Light),
                ("Same as Mac", ThemePreference::System),
            ]
            .map(|(label, preference)| {
                let select = update_value(&current);
                LookCard::new(label, label, preference)
                    .selected(current.get() == preference)
                    .disabled(disabled && preference == ThemePreference::Light)
                    .on_change(select)
            }),
        )
    })
}

fn update_value<T: Copy + 'static>(
    state: &Rc<Cell<T>>,
) -> impl Fn(&T, &mut Window, &mut App) + 'static {
    let state = state.clone();
    move |value, window, _| {
        state.set(*value);
        window.refresh();
    }
}
