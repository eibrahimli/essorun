//! The settings each machine reports for a project.

use super::ProjectPage;
use crate::{
    pages::machine_icon,
    parts::empty::{ADD_PROJECT, scroll_by_key},
};
use essorun_blocks::{
    button::Button,
    command_box::{CommandBox, Kind},
    look::{TextStyle, VisibleText, colours, text::Spacing},
};
use essorun_desktop::{daemon::MachineId, local::Local};
use gpui_kit::{
    AppContext as _, Context, Div, Entity, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Role, ScrollHandle, StatefulInteractiveElement, Styled,
    TestSupportExt as _, div, prelude::FluentBuilder as _, px, relative,
};
use std::path::Path;

pub(super) struct Settings {
    pub(super) open: bool,
    pub(super) open_button: FocusHandle,
    pub(super) back: FocusHandle,
    scroll: ScrollHandle,
    add: Entity<CommandBox>,
    change: Entity<CommandBox>,
}

impl Settings {
    pub(super) fn new(name: &str, cx: &mut Context<ProjectPage>) -> Self {
        let command = |cx: &mut Context<ProjectPage>, id, text| {
            cx.new(|_| CommandBox::new(id, text, "Copy command", "Command copied", Kind::Box))
        };
        let change = format!("essorun project change {}", quoted(name));
        Self {
            open: false,
            open_button: cx.focus_handle(),
            back: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            add: command(cx, "project-add-command", ADD_PROJECT.to_owned()),
            change: command(cx, "project-change-command", change),
        }
    }
}

impl ProjectPage {
    pub(super) fn settings(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let machines = self.state.read(cx).machines();
        let projects: Vec<_> = machines
            .iter()
            .filter_map(|machine| {
                let project = machine.projects.iter().find(|one| one.name == self.name)?;
                Some((machine, project))
            })
            .collect();
        let (intro, command, how) = if projects.is_empty() {
            (
                "You choose these when you add the project, in its folder, with this command:",
                &self.settings.add,
                None,
            )
        } else {
            (
                "To change them, run this command on the machine that has the project:",
                &self.settings.change,
                Some(
                    "Add what you want to change: --copy with the whole new list, --setup or --check. \
                     The next session or run uses the change.",
                ),
            )
        };
        let c = colours(cx);
        let title = format!("Settings of {}", self.name);
        let column = |cell: Div| cell.flex_1().min_w_0().max_w(px(332.)).pr(px(10.));
        let heading = div()
            .id("project-machines")
            .test_support()
            .role(Role::Row)
            .aria_label("Machines")
            .child(label_column(div()))
            .children(projects.iter().map(|(machine, _)| {
                column(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(machine_icon(Some(machine)).at(16., c.text_quiet))
                        .child(TextStyle::Text13Strong.line(machine.name.clone(), c.text)),
                )
                .id(format!("project-heading-{}", machine.id.0))
                .test_support()
                .role(Role::ColumnHeader)
                .aria_label(machine.name.clone())
            }));
        let table = div()
            .id("project-facts")
            .role(Role::Table)
            .aria_label("Settings on each machine")
            .mt(px(19.))
            .child(fact_row(heading, cx))
            .children(
                [
                    ("folder", "Folder"),
                    ("files", "Files to copy"),
                    ("setup", "Setup command"),
                    ("check", "Check command"),
                ]
                .map(|(id, label)| {
                    let row = div()
                        .id(id)
                        .test_support()
                        .role(Role::Row)
                        .aria_label(label)
                        .child(
                            label_column(TextStyle::Text13.line(label, c.text_quiet))
                                .id("label")
                                .role(Role::RowHeader)
                                .aria_label(label),
                        )
                        .children(projects.iter().map(|(machine, project)| {
                            let text = match id {
                                "folder" => folder(&machine.id, &project.folder),
                                "files" => project
                                    .copy
                                    .iter()
                                    .map(|path| path.to_string_lossy())
                                    .collect::<Vec<_>>()
                                    .join(", "),
                                "setup" => project.setup.clone().unwrap_or_default(),
                                _ => project.check.clone().unwrap_or_default(),
                            };
                            let value = VisibleText::lines(&text);
                            let (label, text) = if text.is_empty() {
                                ("none".into(), TextStyle::Text13.line("none", c.text_faint))
                            } else {
                                (
                                    value.accessible().clone(),
                                    value.element(TextStyle::Code13, c.text, c),
                                )
                            };
                            column(div().child(text))
                                .id(machine.id.0.clone())
                                .test_support()
                                .role(Role::Cell)
                                .aria_label(label)
                        }));
                    fact_row(row, cx)
                }),
            );
        div()
            .id("project-settings-page")
            .test_support()
            .role(Role::Group)
            .aria_label(title.clone())
            .size_full()
            .min_h_0()
            .overflow_y_scroll()
            .track_focus(&self.focus)
            .track_scroll(&self.settings.scroll)
            .on_key_down(cx.listener(|page, event: &KeyDownEvent, window, cx| {
                if !event.keystroke.modifiers.modified()
                    && scroll_by_key(&page.settings.scroll, &event.keystroke.key)
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(
                div()
                    .w_full()
                    .px(px(24.))
                    .pt(px(28.))
                    .pb(px(24.))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(12.))
                            .child(div().min_w_0().flex_1().child(
                                TextStyle::Title20.line(title.clone(), c.text)
                                    .id("project-settings-title")
                                    .test_support()
                                    .role(Role::Heading)
                                    .aria_label(title),
                            ).child(TextStyle::Text13
                                .paragraph(
                                    if projects.is_empty() {
                                        "No machine has this project."
                                    } else {
                                        "Each machine keeps its own settings."
                                    },
                                    c.text_quiet,
                                    Spacing::Normal,
                                )
                                .mt(px(3.))))
                            .child(div().pt(px(4.)).max_w(relative(0.5)).child(
                                Button::new("back-to-project", format!("Back to {}", self.name))
                                    .min_width(px(112.))
                                    .label_tooltip()
                                    .track_focus(&self.settings.back)
                                    .on_click(cx.listener(|page, _, window, cx| {
                                        page.settings.open = false;
                                        page.settings.open_button.focus(window, cx);
                                        cx.notify();
                                    })),
                            )),
                    )
                    .when(!projects.is_empty(), |page| page.child(table))
                    .child(
                        div()
                            .mt(px(27.))
                            .child(
                                VisibleText::new(intro)
                                    .labelled(
                                        "project-settings-command-intro",
                                        TextStyle::Text13,
                                        c.text,
                                        c,
                                    )
                                    .test_support(),
                            )
                            .child(
                                div()
                                    .mt(px(10.))
                                    .w_full()
                                    .max_w(px(412.))
                                    .child(command.clone()),
                            )
                            .children(how.map(|how| {
                                VisibleText::new(how)
                                    .labelled(
                                        "project-settings-command-note",
                                        TextStyle::Text12,
                                        c.text_quiet,
                                        c,
                                    )
                                    .test_support()
                                    .mt(px(14.))
                            }))
                            .child(TextStyle::Text12.paragraph(
                                "The settings are never read from a file in the project, so an agent can’t change them.",
                                c.text_quiet,
                                Spacing::Normal,
                            ).mt(px(14.))),
                    ),
            )
    }
}

fn label_column(cell: Div) -> Div {
    cell.flex_none()
        .w(px(188.))
        .max_w(relative(0.28))
        .pr(px(10.))
}

fn fact_row(
    row: gpui_kit::base::ObservedElement<gpui_kit::Stateful<Div>>,
    cx: &Context<ProjectPage>,
) -> impl IntoElement + use<> {
    row.flex()
        .items_start()
        .pt(px(8.))
        .pb(px(8.))
        .border_b_1()
        .border_color(colours(cx).line)
}

fn folder(machine: &MachineId, folder: &Path) -> String {
    let home = (machine == &Local::id())
        .then(|| std::env::var_os("HOME"))
        .flatten();
    short_folder(folder, home.as_deref().map(Path::new))
}

fn short_folder(folder: &Path, home: Option<&Path>) -> String {
    if let Some(rest) = home.and_then(|home| folder.strip_prefix(home).ok()) {
        Path::new("~")
            .join(rest)
            .to_string_lossy()
            .trim_end_matches('/')
            .into()
    } else {
        folder.to_string_lossy().into_owned()
    }
}

/// For a command that the user can copy.
pub(in crate::pages) fn quoted(name: &str) -> String {
    let plain = |letter: char| letter.is_ascii_alphanumeric() || "-_.".contains(letter);
    if !name.is_empty() && name.chars().all(plain) {
        name.into()
    } else {
        format!("'{}'", name.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_known_home_is_shortened() {
        let home = Path::new("/home/me");
        let short = |path| short_folder(Path::new(path), Some(home));
        assert_eq!(short("/home/me"), "~");
        assert_eq!(short("/home/me/work/shop"), "~/work/shop");
        assert_eq!(short("/home/meeting/shop"), "/home/meeting/shop");
        assert_eq!(
            short_folder(Path::new("/home/me/shop"), None),
            "/home/me/shop"
        );
    }

    #[test]
    fn a_name_is_quoted_only_when_a_shell_needs_it() {
        for name in ["shop", "my-app_2.0"] {
            assert_eq!(quoted(name), name);
        }
        for (name, safe) in [
            ("", "''"),
            ("my shop", "'my shop'"),
            ("it's", r"'it'\''s'"),
            ("$(rm x)", "'$(rm x)'"),
        ] {
            assert_eq!(quoted(name), safe);
        }
    }
}
