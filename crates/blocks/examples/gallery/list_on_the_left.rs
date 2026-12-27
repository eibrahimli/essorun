use super::{app::Example, drawings::Drawing};
use essorun_blocks::{
    drag::DragLabel,
    icon_button::IconButton,
    list_row::{ListRow, Symbol},
    look::{Icon, TextStyle, colours},
    machine_row::{MachineRow, MachineRows},
    new_session_row::NewSessionRow,
    project_row::ProjectRow,
    section_row::{SectionLink, SectionRow},
    settings_row::SettingsRow,
    status::State,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    Role, StatefulInteractiveElement, Styled, Window,
    base::input::{Input, InputAccessibility, InputState},
    div,
    prelude::FluentBuilder as _,
    px, rgb,
};

type Item = (&'static str, State, &'static str);
const NEEDS: [Item; 4] = [
    ("Fix the login bug", State::NeedsYou, "2 min"),
    ("Add PDF invoices", State::NeedsYou, "9 min"),
    ("Update packages", State::Failed, "failed 04:12"),
    ("Run tests and fix errors", State::Passed, "passed 07:21"),
];

const PROJECTS: [(&str, &[Item]); 4] = [
    (
        "shop",
        &[
            ("Fix the login bug", State::NeedsYou, "VPS"),
            ("Translate the checkout page", State::Working, "VPS"),
            ("Clean up old styles", State::Working, "Mac"),
            ("Dark colours for emails", State::Quiet, "VPS"),
        ],
    ),
    (
        "billing",
        &[
            ("Add PDF invoices", State::NeedsYou, "VPS"),
            ("Round totals the same way", State::Quiet, "Mac"),
        ],
    ),
    (
        "website",
        &[
            ("Faster product pages", State::Working, "VPS"),
            ("New contact form", State::Quiet, "VPS"),
        ],
    ),
    ("newsletter", &[]),
];

pub(super) fn mark(state: State) -> Symbol {
    Symbol::mark(
        state,
        match state {
            State::NeedsYou => "Needs you",
            State::Working => "Working",
            State::Failed => "Failed",
            State::Passed => "Passed",
            State::Finished => "Finished",
            State::Skipped => "Skipped",
            State::Quiet => "Quiet",
        },
    )
}

struct List {
    empty: bool,
    failed: bool,
    selected: &'static str,
    outlined: Option<&'static str>,
    dragged: Option<&'static str>,
    open: [bool; 4],
}

impl List {
    fn new(empty: bool, failed: bool, selected: &'static str) -> Self {
        Self {
            empty,
            failed,
            selected,
            outlined: None,
            dragged: None,
            open: [true, true, true, false],
        }
    }

    fn item(&self, item: Item, nested: bool, cx: &Context<Self>) -> ListRow {
        let (title, state, detail) = item;
        let id = (if nested { "project-item" } else { "need" }, title);
        let list = cx.weak_entity();
        let menu = cx.listener(move |view, _, _, cx| {
            view.outlined = Some(title);
            cx.notify();
        });
        ListRow::new((gpui_kit::ElementId::from(id.0), id.1), title, mark(state))
            .detail(detail)
            .nested(nested)
            .quiet(state == State::Quiet)
            .selected(nested && title == self.selected)
            .outlined(self.outlined == Some(title) || self.dragged == Some(title))
            .on_click(cx.listener(move |view, _, _, cx| {
                view.selected = title;
                cx.notify();
            }))
            .on_context_menu(move |position, window, cx| menu(&position, window, cx))
            .on_drag(title, move |_, offset, _, cx| {
                _ = list.update(cx, |view, cx| {
                    view.dragged = Some(title);
                    cx.notify();
                });
                cx.new(|_| DragLabel::new(title, mark(state), offset))
            })
    }
}

impl Render for List {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colours(cx);
        if !cx.has_active_drag() {
            self.dragged = None;
        }
        let failed = ("Show the right month", State::Failed, "failed 13:01");
        let needs = div()
            .flex_none()
            .pt(px(10.))
            .pb(px(7.))
            .child(
                SectionRow::new("needs-you", "Needs you").when(!self.empty, |row| {
                    row.count(if self.failed { "5" } else { "4" })
                }),
            )
            .when(self.empty, |group| {
                group.child(SectionRow::new("nothing-needs-you", "Nothing needs you").quiet(true))
            })
            .when(!self.empty, |group| {
                group.child(
                    div()
                        .px(px(6.))
                        .when(self.failed, |rows| rows.child(self.item(failed, false, cx)))
                        .children(NEEDS.map(|item| self.item(item, false, cx))),
                )
            });

        let mut projects = div().px(px(6.));
        for (index, (name, items)) in PROJECTS.into_iter().enumerate() {
            let open = self.open[index];
            projects = projects.child(
                ProjectRow::new(("project", index), name)
                    .open(open)
                    .on_change(cx.listener(move |view, open, _, cx| {
                        view.open[index] = *open;
                        cx.notify();
                    })),
            );
            if open {
                if index == 0 && self.failed {
                    projects = projects.child(self.item((failed.0, failed.1, "VPS"), true, cx));
                }
                projects = projects.children(items.iter().map(|item| self.item(*item, true, cx)));
            }
        }

        let mut machines = vec![MachineRow::new(
            "vps",
            "VPS",
            Icon::Server,
            if self.empty { "ready" } else { "2 working" },
        )];
        if !self.empty {
            machines.push(MachineRow::new("mac", "Mac", Icon::Laptop, "1 working"));
        }
        div()
            .id("left-list")
            .tab_group()
            .relative()
            .flex()
            .flex_col()
            .w(px(264.))
            .h(px(900.))
            .rounded_tl(px(12.))
            .rounded_bl(px(12.))
            .bg(c.list_background)
            .on_key_down(cx.listener(|view, event: &gpui_kit::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && view.outlined.take().is_some() {
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_none()
                    .h(px(34.))
                    .pl(px(14.))
                    .pr(px(10.))
                    .child(
                        div().flex().gap(px(8.)).children(
                            // The gallery shows this small piece of native window chrome.
                            [0xff5f57, 0xfebc2e, 0x28c840]
                                .map(|colour| div().size(px(12.)).rounded_full().bg(rgb(colour))),
                        ),
                    )
                    .child(IconButton::new("hide-list", "Hide list", Icon::List)),
            )
            .child(div().flex_none().px(px(8.)).pt(px(6.)).child(new_session()))
            .child(needs)
            .child(
                SectionLink::new(
                    "jobs",
                    "Jobs",
                    if self.empty { "none yet" } else { "next 17:00" },
                    Icon::Clock,
                )
                .selected(self.selected == "Jobs")
                .on_click(cx.listener(|view, _, _, cx| {
                    view.selected = "Jobs";
                    cx.notify();
                })),
            )
            .child(
                div()
                    .id("projects")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pt(px(6.))
                    .child(
                        SectionRow::new("projects", "Projects").action(IconButton::new(
                            "add-project",
                            "Add project",
                            Icon::Plus,
                        )),
                    )
                    .when(self.empty, |list| {
                        list.child(SectionRow::new("no-projects", "No projects yet").quiet(true))
                    })
                    .when(!self.empty, |list| list.child(projects)),
            )
            .child(MachineRows::new(
                machines,
                IconButton::new("gear", "Open settings", Icon::Gear),
            ))
            .child(
                div()
                    .absolute()
                    .right_0()
                    .top_0()
                    .bottom_0()
                    .w(px(1.))
                    .bg(c.line),
            )
    }
}

fn new_session() -> NewSessionRow {
    NewSessionRow::new("new", "New session", "⌘N")
}

fn rename_input(window: &mut Window, cx: &mut App) -> Entity<InputState> {
    cx.new(|cx| {
        let mut state = InputState::new(window, cx);
        state.set_value("Dark theme for all emails", window, cx);
        state.set_editor_paddings(gpui_kit::Edges::all(px(0.)));
        state.set_accessibility(
            InputAccessibility::new(Some(Role::TextInput)).with_label(Some("Session name".into())),
        );
        state
    })
}

pub fn examples(window: &mut Window, cx: &mut App) -> Vec<Example> {
    let rename = rename_input(window, cx);
    let mut examples = vec![
        Example::view(
            "Main window",
            Drawing::Screen("main-window", 0, 0, 264, 900),
            cx.new(|_| List::new(false, false, "Fix the login bug")),
        ),
        Example::view(
            "No projects yet",
            Drawing::Screen("no-projects-yet", 0, 0, 264, 900),
            cx.new(|_| List::new(true, false, "")),
        ),
        Example::view(
            "Jobs",
            Drawing::Part("mac-list/kind-jobs"),
            cx.new(|_| List::new(false, false, "Jobs")),
        ),
        Example::new(
            "Unavailable list actions",
            Drawing::Screen("main-window", 0, 225, 264, 72),
            |_, cx| {
                div()
                    .w(px(264.))
                    .bg(colours(cx).list_background)
                    .child(
                        SectionLink::new("jobs", "Jobs", "next 17:00", Icon::Clock).disabled(true),
                    )
                    .child(
                        div().pt(px(6.)).child(
                            SectionRow::new("projects", "Projects").action(
                                IconButton::new("add-project", "Add project", Icon::Plus)
                                    .disabled(true),
                            ),
                        ),
                    )
            },
        ),
        Example::view(
            "Failed run",
            Drawing::Part("mac-list/kind-failed"),
            cx.new(|_| List::new(false, true, "Show the right month")),
        ),
        Example::new(
            "New session",
            Drawing::Screen("main-window", 8, 40, 248, 28),
            |_, cx| {
                div()
                    .w(px(248.))
                    .bg(colours(cx).list_background)
                    .child(new_session())
            },
        ),
        Example::new(
            "Machine unavailable",
            Drawing::Screen("private-network-off-not-sent", 0, 836, 264, 64),
            |_, cx| {
                let c = colours(cx);
                div()
                    .relative()
                    .w(px(264.))
                    .bg(c.list_background)
                    .child(MachineRows::new(
                        [
                            MachineRow::new("vps", "VPS", Icon::Server, "not reachable"),
                            MachineRow::new("mac", "Mac", Icon::Laptop, "1 working"),
                        ],
                        IconButton::new("gear", "Open settings", Icon::Gear),
                    ))
                    .child(
                        div()
                            .absolute()
                            .right_0()
                            .top_0()
                            .bottom_0()
                            .w(px(1.))
                            .bg(c.line),
                    )
            },
        ),
    ];
    for (name, part, nested, selected, state) in [
        (
            "Top row",
            "list-row/place-top-state-normal",
            false,
            false,
            State::Working,
        ),
        (
            "Nested row",
            "list-row/place-project-state-normal",
            true,
            false,
            State::Working,
        ),
        (
            "Selected row",
            "list-row/place-project-state-selected",
            true,
            true,
            State::Working,
        ),
        (
            "Quiet row",
            "list-row/place-project-state-quiet",
            true,
            false,
            State::Quiet,
        ),
    ] {
        examples.push(Example::new(name, Drawing::Part(part), move |_, cx| {
            div().w(px(252.)).bg(colours(cx).list_background).child(
                ListRow::new("item", "Clean up old styles", mark(state))
                    .detail("VPS")
                    .nested(nested)
                    .quiet(state == State::Quiet)
                    .selected(selected),
            )
        }));
    }
    for (name, part, open) in [
        ("Project open", "project-row/state-open", true),
        ("Project closed", "project-row/state-closed", false),
    ] {
        examples.push(Example::new(name, Drawing::Part(part), move |_, cx| {
            div()
                .w(px(252.))
                .bg(colours(cx).list_background)
                .child(ProjectRow::new("project", "shop").open(open))
        }));
    }
    for (name, screen, y, title, symbol, outlined) in [
        (
            "Terminal",
            "agent-in-its-own-terminal",
            409,
            "Invoices in New York",
            Symbol::icon(Icon::Terminal, "Terminal"),
            false,
        ),
        (
            "Menu open",
            "menu-of-a-session",
            409,
            "Dark colours for emails",
            mark(State::Quiet),
            true,
        ),
        (
            "Dragged row",
            "drag-a-session-to-split",
            465,
            "Add PDF invoices",
            mark(State::NeedsYou),
            true,
        ),
    ] {
        examples.push(Example::new(
            name,
            Drawing::Screen(screen, 6, y, 252, 28),
            move |_, cx| {
                div().w(px(252.)).bg(colours(cx).list_background).child(
                    ListRow::new("item", title, symbol.clone())
                        .nested(true)
                        .detail("VPS")
                        .quiet(name == "Menu open")
                        .outlined(outlined)
                        .selected(name == "Terminal"),
                )
            },
        ));
    }
    examples.push(Example::new(
        "Rename field",
        Drawing::Screen("rename-a-session", 6, 409, 252, 28),
        move |_, cx| {
            let c = colours(cx);
            div().w(px(252.)).bg(c.list_background).child(
                ListRow::new("rename", "Dark colours for emails", mark(State::Quiet))
                    .nested(true)
                    .editor(
                        TextStyle::Text13
                            .apply(div())
                            .text_color(c.text)
                            .child(Input::new(&rename)),
                    ),
            )
        },
    ));
    for (name, selected) in [("machines", 0), ("notifications", 3), ("look", 4)] {
        examples.push(Example::new(
            name,
            Drawing::Screen(name, 264, 34, 201, 168),
            move |_, cx| {
                let c = colours(cx);
                div()
                    .w(px(201.))
                    .h(px(168.))
                    .pt(px(14.))
                    .px(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .border_r_1()
                    .border_color(c.line)
                    .bg(c.background)
                    .children(
                        [
                            ("Machines", Icon::Server),
                            ("Devices", Icon::Phone),
                            ("Recovery key", Icon::Key),
                            ("Notifications", Icon::Bell),
                            ("Look", Icon::Contrast),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(index, (label, icon))| {
                            SettingsRow::new(("setting", index), label, icon)
                                .selected(index == selected)
                        }),
                    )
            },
        ));
    }
    examples.push(Example::new(
        "Long text, disabled and keyboard focus (Tab)",
        None,
        |_, cx| {
            div()
                .id("row-states")
                .tab_group()
                .w(px(252.))
                .bg(colours(cx).list_background)
                .child(
                    ListRow::new(
                        "long",
                        "Translate the checkout page into German and Polish",
                        mark(State::Working),
                    )
                    .detail("2 min")
                    .nested(true)
                    .on_click(|_, _, _| {}),
                )
                .child(
                    ListRow::new("disabled", "Clean up old styles", mark(State::Quiet))
                        .detail("VPS")
                        .disabled(true),
                )
                .child(
                    ProjectRow::new("project", "newsletter")
                        .open(false)
                        .disabled(true),
                )
                .child(new_session().disabled(true))
                .child(SettingsRow::new("settings", "Machines", Icon::Server).disabled(true))
        },
    ));
    examples
}

#[cfg(test)]
mod tests {
    use super::*;
    use essorun_blocks::{look::Theme, testing::Hidden};
    use gpui_kit::{
        point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    #[test]
    fn both_sidebar_examples_fit_the_drawn_column() {
        for empty in [false, true] {
            for theme in [Theme::Dark, Theme::Light] {
                let mut hidden = Hidden::layout(theme, 264., 900., |_, cx| {
                    cx.new(|_| List::new(empty, false, "Fix the login bug"))
                        .into()
                });
                hidden.update(|window, cx| {
                    window.render_frame(cx);
                    let new = window.find_by_label("New session");
                    assert_eq!(new.bounds().origin, point(px(8.), px(40.)));
                    assert_eq!(new.bounds().size, size(px(248.), px(28.)));
                    let jobs = window.find_by_label("Jobs");
                    assert_eq!(
                        jobs.bounds().origin,
                        point(px(6.), px(if empty { 146. } else { 230. }))
                    );
                    let gear = window.find_by_label("Open settings");
                    assert_eq!(
                        gear.bounds().center(),
                        point(px(241.), px(if empty { 882. } else { 868. }))
                    );
                    if empty {
                        assert_eq!(
                            window.find_by_label("No projects yet").bounds().origin.x,
                            px(14.)
                        );
                        assert!(
                            (window.find_by_label("No projects yet").bounds().origin.y - px(218.))
                                .abs()
                                <= px(1.)
                        );
                    } else {
                        let shop = window.find_by_label("shop");
                        assert_eq!(shop.bounds().origin, point(px(6.), px(297.)));
                        window.click(("project", 0usize), cx);
                        assert_eq!(window.find_all_by_label("Fix the login bug").len(), 1);
                    }
                });
            }
        }
    }
}
