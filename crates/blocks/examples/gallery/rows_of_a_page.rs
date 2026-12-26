use super::{app::Example, drawings::Drawing};
use essorun_blocks::{
    button::Button,
    code_line::{CodeLine, Kind},
    fact_row::{FactRow, FactValue},
    file_row::FileRow,
    job_row::{JobRow, Runs},
    look::{Icon, TextStyle, colours, focus_border},
    recovery_word::{Columns, RecoveryWord, RecoveryWords},
    setting_row::SettingRow,
    status::{State, Status},
    switch::Switch,
    table_row::{TableRow, Tone},
};
use gpui_kit::{
    App, AppContext as _, Context, Div, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, StatefulInteractiveElement as _, Styled, Window, base, div,
    prelude::FluentBuilder as _, px,
};

pub fn examples(_: &mut Window, cx: &mut App) -> Vec<Example> {
    let mut examples = tables();
    examples.extend(settings());
    examples.extend(facts());
    examples.extend([
        Example::new(
            "Job with recent runs",
            Drawing::Part("job-row/device-mac-runs-yes-state-normal"),
            |_, _| div().w(px(428.)).child(part_job().on_click(|_, _, _| {})),
        ),
        Example::new(
            "Job with no runs",
            Drawing::Part("job-row/device-mac-runs-no-state-normal"),
            |_, _| {
                div()
                    .w(px(428.))
                    .child(job(Runs::Empty("No runs yet".into())).on_click(|_, _, _| {}))
            },
        ),
        Example::new(
            "Selected job",
            Drawing::Part("job-row/device-mac-runs-yes-state-selected"),
            |_, _| {
                div()
                    .w(px(428.))
                    .child(part_job().selected(true).on_click(|_, _, _| {}))
            },
        ),
        Example::view(
            "Jobs, including Runs with YOLO · Up and Down move focus",
            Drawing::Screen("jobs", 270, 80, 428, 346),
            cx.new(|cx| JobList::new(cx)),
        ),
        Example::new("Disabled job", None, |_, _| {
            div().w(px(428.)).child(part_job().disabled(true))
        }),
        Example::new(
            "File",
            Drawing::Part("file-row/device-mac-state-normal"),
            |_, _| {
                div()
                    .w(px(496.))
                    .child(preview_file().on_click(|_, _, _| {}))
            },
        ),
        Example::new(
            "Selected file",
            Drawing::Part("file-row/device-mac-state-selected"),
            |_, _| {
                div()
                    .w(px(496.))
                    .child(preview_file().selected(true).on_click(|_, _, _| {}))
            },
        ),
        Example::view(
            "Changed files · Up and Down move focus",
            Drawing::Screen("changed-files", 932, 78, 496, 104),
            cx.new(|cx| Files::new(cx)),
        ),
        Example::new("Long file path and disabled file", None, |_, _| {
            div()
                .w(px(270.))
                .child(
                    FileRow::new(
                        "long",
                        "login.test.ts",
                        "shop/tests/shop/tests/shop/tests/shop/tests/shop/tests",
                        "+24",
                    )
                    .on_click(|_, _, _| {}),
                )
                .child(preview_file().disabled(true))
        }),
    ]);
    for (name, part, kind) in [
        (
            "Unchanged line",
            "code-line/device-mac-kind-same",
            Kind::Same,
        ),
        ("Added line", "code-line/device-mac-kind-added", Kind::Added),
        (
            "Removed line",
            "code-line/device-mac-kind-removed",
            Kind::Removed,
        ),
    ] {
        examples.push(Example::new(name, Drawing::Part(part), move |_, _| {
            div().w(px(520.)).child(
                CodeLine::new("line", 40, kind, "const now = Date.now();").on_click(|_, _, _| {}),
            )
        }));
    }
    examples.extend([
        Example::new(
            "Lines in a diff",
            Drawing::Screen("changed-files", 921, 200, 519, 120),
            |_, _| {
                div().w(px(519.)).children(
                    [
                        (
                            38,
                            Kind::Same,
                            "export async function renew(session: Session) {",
                        ),
                        (39, Kind::Removed, "  const now = Date.now();"),
                        (39, Kind::Added, "  const now = await serverTime();"),
                        (40, Kind::Same, "  const age = now - session.createdAt;"),
                        (41, Kind::Removed, "  if (age > LIMIT) return end(session);"),
                        (
                            41,
                            Kind::Added,
                            "  if (age > THIRTY_DAYS) return end(session);",
                        ),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(index, (number, kind, code))| {
                        CodeLine::new(("line", index), number, kind, code).on_click(|_, _, _| {})
                    }),
                )
            },
        ),
        Example::new(
            "Long code in a horizontal scroller and a disabled line",
            None,
            |_, _| {
                div().w(px(300.)).child(
                    div().id("long-code").flex().overflow_x_scroll().child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .min_w_full()
                            .child(
                                CodeLine::new(
                                    "long",
                                    41,
                                    Kind::Added,
                                    "\tif (age > THIRTY_DAYS) return end(session);",
                                )
                                .on_click(|_, _, _| {}),
                            )
                            .child(
                                CodeLine::new(
                                    "disabled",
                                    40,
                                    Kind::Same,
                                    "  const age = now - session.createdAt;",
                                )
                                .disabled(true),
                            ),
                    ),
                )
            },
        ),
        Example::new(
            "Recovery word",
            Drawing::Part("recovery-word/device-mac"),
            |_, _| RecoveryWord::new(1, "river"),
        ),
        Example::new(
            "Recovery words in four columns",
            Drawing::Screen("recovery-key", 430, 280, 580, 212),
            |_, _| RecoveryWords::new("words", "Recovery key", WORDS),
        ),
        Example::new("Recovery words in three columns", None, |_, _| {
            RecoveryWords::new("words", "Recovery key", WORDS).columns(Columns::Three)
        }),
    ]);
    examples
}

fn tables() -> Vec<Example> {
    let mut examples = Vec::new();
    for (width, name, part, tone, state) in [
        (
            1128.,
            "Wide, quiet",
            "table-row/width-wide-tone-quiet",
            Tone::Quiet,
            State::Quiet,
        ),
        (
            1128.,
            "Wide, failed",
            "table-row/width-wide-tone-failed",
            Tone::Failed,
            State::Failed,
        ),
        (
            1128.,
            "Wide, passed",
            "table-row/width-wide-tone-passed",
            Tone::Passed,
            State::Passed,
        ),
        (
            687.,
            "Narrow, quiet",
            "table-row/width-narrow-tone-quiet",
            Tone::Quiet,
            State::Quiet,
        ),
        (
            687.,
            "Narrow, failed",
            "table-row/width-narrow-tone-failed",
            Tone::Failed,
            State::Failed,
        ),
        (
            687.,
            "Narrow, passed",
            "table-row/width-narrow-tone-passed",
            Tone::Passed,
            State::Passed,
        ),
    ] {
        examples.push(Example::new(name, Drawing::Part(part), move |_, _| {
            TableRow::new(
                "row",
                px(width),
                ["Dark colours for emails", "Codex", "VPS", "Yesterday"],
            )
            .mark(Status::new("mark", state_name(state), state))
            .tone(tone)
        }));
    }
    examples.push(Example::new(
        "Project session",
        Drawing::Screen("project", 288, 160, 1128, 32),
        |_, _| {
            TableRow::new(
                "session",
                px(1128.),
                [
                    "Fix the login bug",
                    "Codex on VPS",
                    "4 files changed",
                    "needs you, 2 min",
                ],
            )
            .mark(Status::new("mark", "Needs you", State::NeedsYou))
            .on_click(|_, _, _| {})
        },
    ));
    examples.push(Example::new(
        "Project session actions · Tab to reveal",
        Drawing::Screen("project", 280, 304, 1144, 32),
        |_, _| {
            div().px(px(8.)).child(
                TableRow::new(
                    "session",
                    px(1128.),
                    [
                        "Dark colours for emails",
                        "Codex on VPS",
                        "4 files changed",
                        "Yesterday",
                    ],
                )
                .mark(Status::new("mark", "Quiet", State::Quiet))
                .actions(
                    [
                        ("continue", "Continue"),
                        ("archive", "Archive"),
                        ("delete", "Delete"),
                    ]
                    .map(|(id, label)| Button::new(id, label).small().on_click(|_, _, _| {})),
                )
                .on_click(|_, _, _| {}),
            )
        },
    ));
    for (name, y, cells, tone, state) in [
        (
            "Failed run",
            365,
            ["Today 04:00", "Failed, npm test did not pass", "", "12 min"],
            Tone::Failed,
            State::Failed,
        ),
        (
            "Passed run",
            602,
            ["Yesterday 04:00", "Passed, 6 files changed", "", "8 min"],
            Tone::Passed,
            State::Passed,
        ),
        (
            "Skipped run",
            666,
            ["Tuesday 04:00", "Skipped, the VPS was off", "", ""],
            Tone::Quiet,
            State::Skipped,
        ),
    ] {
        examples.push(Example::new(
            name,
            Drawing::Screen("jobs", 729, y, 687, 32),
            move |_, _| {
                TableRow::new("run", px(687.), cells)
                    .tone(tone)
                    .mark(Status::new("mark", state_name(state), state))
                    .on_click(|_, _, _| {})
            },
        ));
    }
    examples.push(Example::new(
        "Long table text and a disabled last row",
        None,
        |_, _| {
            let cells = [
                "Translate the checkout page and write tests for the basket",
                "Claude Code on VPS",
                "Nothing changed",
                "Yesterday",
            ];
            div()
                .child(TableRow::new("long", px(450.), cells).on_click(|_, _, _| {}))
                .child(
                    TableRow::new("disabled", px(450.), cells)
                        .disabled(true)
                        .divider(false),
                )
        },
    ));
    examples
}

fn settings() -> Vec<Example> {
    vec![
        Example::new(
            "Setting with text",
            Drawing::Part("setting-row/device-mac-end-none"),
            |_, cx| setting_part(false, cx),
        ),
        Example::new(
            "Setting with text and arrow",
            Drawing::Part("setting-row/device-mac-end-arrow"),
            |_, cx| setting_part(true, cx),
        ),
        Example::new(
            "Machines",
            Drawing::Screen("machines", 500, 127, 700, 52),
            |_, _| {
                div().w(px(700.)).child(
                    SettingRow::new("vps", "VPS", "On, 2 agents are working")
                        .icon(Icon::Server)
                        .end_text("Default"),
                )
            },
        ),
        Example::new(
            "Machine with arrow",
            Drawing::Screen("machines", 500, 534, 700, 52),
            |_, _| {
                div().w(px(700.)).child(
                    SettingRow::new("mac", "Mac", "This computer. On, 1 agent is working")
                        .icon(Icon::Laptop)
                        .arrow()
                        .on_click(|_, _, _| {}),
                )
            },
        ),
        Example::new(
            "Devices and a Remove button",
            Drawing::Screen("devices", 500, 127, 700, 104),
            |_, _| {
                div()
                    .w(px(700.))
                    .child(
                        SettingRow::new("mac", "Mac", "This computer. Added on 24 December")
                            .icon(Icon::Laptop),
                    )
                    .child(
                        SettingRow::new(
                            "phone",
                            "Phone",
                            "Last used 2 minutes ago. Added on 24 December",
                        )
                        .icon(Icon::Phone)
                        .control(Button::new("remove", "Remove").on_click(|_, _, _| {})),
                    )
            },
        ),
        Example::new(
            "Notifications with switches",
            Drawing::Screen("notifications", 500, 127, 700, 208),
            |window, cx| {
                div().w(px(700.)).children(
                    [
                        ("An agent asks a question", "“Codex needs your answer”"),
                        ("An agent needs permission", "“Codex needs your permission”"),
                        ("A job is finished", "“Your job finished”"),
                        ("A job has failed", "“Your job failed”"),
                    ]
                    .into_iter()
                    .map(|(title, description)| {
                        SettingRow::new(title, title, description)
                            .control(switch(window, cx, title))
                    }),
                )
            },
        ),
        Example::new("Disabled setting with long text", None, |_, _| {
            div().w(px(270.)).child(
                SettingRow::new("vps", "Mac", "This computer. On, 1 agent is working")
                    .icon(Icon::Laptop)
                    .arrow()
                    .disabled(true)
                    .divider(false),
            )
        }),
    ]
}

fn setting_part(arrow: bool, cx: &App) -> Div {
    div()
        .w(px(700.))
        .relative()
        .pl(px(36.))
        .child(
            SettingRow::new("setting", "VPS", "On, 2 agents are working")
                .end_text("Default")
                .divider(false)
                .when(arrow, |row| row.arrow().on_click(|_, _, _| {})),
        )
        .child(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .h(px(1.))
                .bg(colours(cx).line),
        )
}

fn switch(window: &mut Window, cx: &mut App, label: &'static str) -> Switch {
    let value = window.use_keyed_state(label, cx, |_, _| true);
    let checked = *value.read(cx);
    Switch::new("switch", label)
        .selected(checked)
        .on_change(move |checked, _, cx| {
            value.update(cx, |value, cx| {
                *value = *checked;
                cx.notify();
            });
        })
}

fn facts() -> Vec<Example> {
    vec![
        Example::new(
            "Job details",
            Drawing::Screen("jobs", 729, 123, 687, 187),
            |_, cx| {
                let c = colours(cx);
                div().w(px(687.))
                .child(FactRow::new("task", "Task", FactValue::Paragraph(
                    "Update all packages to the newest small version. Run the tests after each one, and undo a package when they fail.".into(),
                )))
                .child(FactRow::new("runs", "Runs", FactValue::Text("Every day at 04:00, in your home time".into())))
                .child(FactRow::new("where", "Where", FactValue::Text("shop on VPS".into())))
                .child(FactRow::new("agent", "Agent", FactValue::Text("Codex with GPT-6.3-Astra, reasoning High".into())))
                .child(FactRow::new("permission", "Permission", FactValue::element(
                    div().flex().min_w_0().items_center()
                        .id("permission-value")
                        .role(gpui_kit::Role::Label)
                        .aria_label("YOLO, Codex never asks in this job.")
                        .child(Icon::Unlock.at(14., c.text).ml(px(-2.)))
                        .child(TextStyle::Text12Strong.line("YOLO", c.text).ml(px(4.)))
                        .child(TextStyle::Text12.line("Codex never asks in this job.", c.text_faint).ml(px(8.))),
                )))
                .child(FactRow::new("check", "Check", FactValue::Code("npm test".into())))
                .child(FactRow::new("result", "Result", FactValue::Text("Commit on its own branch".into())))
            },
        ),
        Example::new(
            "Details of VPS",
            Drawing::Screen("machines", 536, 191, 664, 330),
            |window, cx| {
                div()
                    .w(px(664.))
                    .h(px(330.))
                    .rounded(px(10.))
                    .px(px(16.))
                    .pt(px(10.))
                    .bg(colours(cx).raised)
                    .child(
                        FactRow::new(
                            "default",
                            "Default machine",
                            FactValue::Quiet("New sessions and jobs start here".into()),
                        )
                        .machine()
                        .end(switch(window, cx, "Default machine")),
                    )
                    .child(
                        FactRow::new(
                            "agents",
                            "Agents at the same time",
                            machine_choice("agents", "3", "The others wait", 41., cx),
                        )
                        .machine(),
                    )
                    .child(
                        FactRow::new(
                            "time",
                            "Longest time for one job",
                            machine_choice(
                                "time",
                                "3 hours",
                                "Then it stops, and the work is kept",
                                74.,
                                cx,
                            ),
                        )
                        .machine(),
                    )
                    .child(
                        div()
                            .pb(px(4.))
                            .child(
                                FactRow::new(
                                    "disk",
                                    "Disk",
                                    FactValue::Text("38 GB free of 100 GB".into()),
                                )
                                .machine(),
                            )
                            .border_b_1()
                            .border_color(colours(cx).line),
                    )
                    .child(
                        div().mt(px(8.)).children(
                            [
                                ("Codex", "Ready, 4 models", State::Passed),
                                ("Claude Code", "Ready, 3 models", State::Passed),
                                (
                                    "Gemini CLI",
                                    "Not signed in. Sign in on the VPS itself",
                                    State::Quiet,
                                ),
                                (
                                    "Safety",
                                    "Login with a password is allowed. Safer: allow only keys",
                                    State::NeedsYou,
                                ),
                            ]
                            .map(|(label, value, state)| {
                                FactRow::new(label, label, FactValue::Quiet(value.into()))
                                    .machine()
                                    .mark(Status::new("mark", state_name(state), state))
                            }),
                        ),
                    )
                    .child(
                        div().mt(px(11.)).child(
                            Button::new("remove", "Remove this machine")
                                .width(px(148.))
                                .on_click(|_, _, _| {}),
                        ),
                    )
            },
        ),
        Example::new(
            "Project settings",
            Drawing::Screen("project-settings", 288, 127, 1128, 170),
            |_, cx| {
                let heading = |icon: Icon, label: &'static str| {
                    let c = colours(cx);
                    FactValue::element(
                        div()
                            .id(label)
                            .role(gpui_kit::Role::ColumnHeader)
                            .aria_label(label)
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(icon.at(16., c.text))
                            .child(TextStyle::Text13Strong.line(label, c.text)),
                    )
                };
                div()
                    .w(px(1128.))
                    .child(
                        FactRow::new("heading", "", heading(Icon::Server, "VPS"))
                            .columns(heading(Icon::Laptop, "Mac"))
                            .heading(),
                    )
                    .children(
                        [
                            ("Folder", "~/projects/shop", "~/Code/shop"),
                            ("Files to copy", ".env", ".env, .env.test"),
                            ("Setup command", "npm install", "npm install"),
                            ("Check command", "npm test", "npm test"),
                        ]
                        .map(|(label, vps, mac)| {
                            FactRow::new(label, label, FactValue::Code(vps.into()))
                                .columns(FactValue::Code(mac.into()))
                        }),
                    )
            },
        ),
    ]
}

fn machine_choice(
    id: &'static str,
    text: &'static str,
    detail: &'static str,
    width: f32,
    cx: &App,
) -> FactValue {
    let c = colours(cx);
    FactValue::element(
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                focus_border(
                    base::Button::new(id)
                        .accessibility_label(text)
                        .aria_description(detail)
                        .flex_none()
                        .border_1()
                        .border_color(c.text_faint)
                        .rounded(px(6.))
                        .w(px(width))
                        .h(px(26.))
                        .hover(|style| style.bg(c.selected)),
                    c.text,
                )
                .on_click(|_, _, _| {})
                .child(TextStyle::Text12.line(text, c.text))
                .child(div().ml(px(5.)).child(Icon::Down.at(11., c.text_quiet))),
            )
            .child(TextStyle::Text12.line(detail, c.text_quiet)),
    )
}

fn job(runs: Runs) -> JobRow {
    JobRow::new(
        "job",
        "Run tests and fix errors",
        "shop, Codex on VPS",
        "Mon 07:15",
        "Monday to Friday",
        runs,
    )
}

fn part_job() -> JobRow {
    job(marks([State::Passed; 5]))
}

fn marks(states: [State; 5]) -> Runs {
    Runs::Marks(
        states
            .into_iter()
            .map(|state| (state_name(state).into(), state))
            .collect(),
    )
}

fn state_name(state: State) -> &'static str {
    match state {
        State::Working => "Working",
        State::NeedsYou => "Needs you",
        State::Failed => "Failed",
        State::Passed => "Passed",
        State::Finished => "Finished",
        State::Skipped => "Skipped",
        State::Quiet => "Quiet",
    }
}

fn preview_file() -> FileRow {
    FileRow::new("file", "session.ts", "src/auth", "+6 −2")
}

struct Selection<const N: usize> {
    index: usize,
    focus: [FocusHandle; N],
}

impl<const N: usize> Selection<N> {
    fn new(index: usize, cx: &App) -> Self {
        Self {
            index,
            focus: std::array::from_fn(|_| cx.focus_handle()),
        }
    }

    fn list(&self) -> gpui_kit::Stateful<Div> {
        let handles = self.focus.clone();
        div()
            .id("list")
            .flex()
            .flex_col()
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                let Some(current) = handles.iter().position(|handle| handle.is_focused(window))
                else {
                    return;
                };
                let next = match event.keystroke.key.as_str() {
                    "up" => current.checked_sub(1),
                    "down" if current + 1 < N => Some(current + 1),
                    _ => return,
                };
                if let Some(next) = next {
                    handles[next].focus(window, cx);
                }
                cx.stop_propagation();
            })
    }
}

struct JobList(Selection<5>);

impl JobList {
    fn new(cx: &App) -> Self {
        Self(Selection::new(1, cx))
    }
}

impl Render for JobList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use State::{Failed, Finished, Passed, Skipped};
        self.0.list().w(px(428.)).gap(px(4.)).children(
            [
                (
                    "Check for broken links",
                    "website, Claude Code on VPS",
                    "Today 17:00",
                    "Every 6 hours",
                    marks([Finished, Finished, Skipped, Finished, Finished]),
                ),
                (
                    "Update packages",
                    "shop, Codex on VPS",
                    "Tomorrow 04:00",
                    "Every day",
                    marks([Passed, Skipped, Passed, Passed, Failed]),
                ),
                (
                    "Move old invoices",
                    "billing, Codex on VPS",
                    "Tomorrow 22:00",
                    "Once",
                    Runs::Empty("No runs yet".into()),
                ),
                (
                    "Write the weekly summary",
                    "billing, Claude Code on Mac",
                    "Paused",
                    "Every Sunday",
                    marks([Finished, Skipped, Finished, Finished, Finished]),
                ),
                (
                    "Run tests and fix errors",
                    "shop, Codex on VPS",
                    "Monday 07:15",
                    "Monday to Friday",
                    marks([Passed, Passed, Failed, Passed, Passed]),
                ),
            ]
            .into_iter()
            .enumerate()
            .map(|(index, (title, details, next, schedule, runs))| {
                JobRow::new(("job", index), title, details, next, schedule, runs)
                    .when(index == 1, |row| row.open_permission("YOLO"))
                    .track_focus(&self.0.focus[index])
                    .selected(index == self.0.index)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.0.index = index;
                        cx.notify();
                    }))
            }),
        )
    }
}

struct Files(Selection<4>);

impl Files {
    fn new(cx: &App) -> Self {
        Self(Selection::new(0, cx))
    }
}

impl Render for Files {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.0.list().w(px(496.)).children(
            [
                ("session.ts", "src/auth", "+6 −2"),
                ("reset.ts", "src/auth", "+5 −2"),
                ("login.test.ts", "tests", "+24"),
                ("reset.test.ts", "tests", "+21"),
            ]
            .into_iter()
            .enumerate()
            .map(|(index, (name, path, count))| {
                FileRow::new(("file", index), name, path, count)
                    .track_focus(&self.0.focus[index])
                    .selected(index == self.0.index)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.0.index = index;
                        cx.notify();
                    }))
            }),
        )
    }
}

const WORDS: [&str; 24] = [
    "river", "stone", "lamp", "garden", "paper", "cloud", "silver", "table", "bridge", "window",
    "forest", "candle", "orange", "pencil", "mirror", "basket", "summer", "valley", "copper",
    "ticket", "planet", "button", "harbor", "letter",
];

#[cfg(test)]
mod tests {
    use super::*;
    use essorun_blocks::{look::Theme, testing::Hidden};
    use gpui_kit::{
        Role,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    struct Notification;

    impl Render for Notification {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().id("settings").tab_group().child(
                SettingRow::new("notification", "A job has failed", "Your job failed")
                    .control(switch(window, cx, "A job has failed")),
            )
        }
    }

    #[test]
    fn the_gallery_switch_moves_its_knob_with_the_mouse_and_keyboard() {
        let mut hidden = Hidden::layout(Theme::Light, 700., 52., |_, cx| {
            cx.new(|_| Notification).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let control = window.find_by_label("A job has failed");
            assert_eq!(control.role(), Some(Role::Switch));
            assert_eq!(control.checked(), Some(true));
            let on = window.within("switch").find("knob").bounds();
            window.press("tab", cx);
            window.press("space", cx);
            assert_eq!(window.find("switch").checked(), Some(false));
            assert!(window.within("switch").find("knob").bounds().left() < on.left());
            window.click("switch", cx);
            assert_eq!(window.find("switch").checked(), Some(true));
            assert_eq!(window.within("switch").find("knob").bounds(), on);
        });
    }
}
