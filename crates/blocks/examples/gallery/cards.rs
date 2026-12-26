use super::{app::Example, drawings::Drawing};
use essorun_blocks::{
    big_choice::BigChoice,
    command_box::{CommandBox, Kind},
    look::{Icon, TextStyle, VisibleText, colours},
    notice::Notice,
    notification::Notification,
    output_box::{Line, OutputBox, Tone},
    permission::{Answer, Labels, Permission, PermissionState, Request},
    problem::Problem,
};
use gpui_kit::{
    Anchor, App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Render, Role, StatefulInteractiveElement, Styled, Window, base, div,
    prelude::FluentBuilder as _, px,
};

const TITLE: &str = "Codex needs your permission";
const QUESTION: &str = "Push this branch to GitHub?";
const COMMAND: &str = "git push -u origin fix-login-clock";
const NOTICE_DETAIL: &str = "Turn it on to reach the VPS. You can still read everything, and the agents on this Mac keep working.";
const BRANCH: &str = "essorun/update-packages/2026-12-25-0400";

struct AtWidth<T> {
    width: f32,
    view: Entity<T>,
}

impl<T: Render> Render for AtWidth<T> {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(self.width)).child(self.view.clone())
    }
}

struct PermissionSample {
    width: f32,
    view: Entity<Permission>,
    menu_open: bool,
    items: [FocusHandle; 2],
}

impl Render for PermissionSample {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colours(cx);
        let items = self.items.clone();
        div()
            .relative()
            .w(px(self.width))
            .child(self.view.clone())
            .child(
                base::Popover::new("choices")
                    .absolute()
                    .top(px(36.))
                    .right(px(14.))
                    .anchor(Anchor::TopRight)
                    .trigger_with(|_, _, _| div().into_any_element())
                    .open(self.menu_open)
                    .track_focus(&items[0])
                    .on_open_change(cx.listener(|sample, open, _, cx| {
                        sample.menu_open = *open;
                        cx.notify();
                    }))
                    .content(move |_, _, cx| {
                        let arrows = items.clone();
                        div()
                            .id("choices-menu")
                            .role(Role::Menu)
                            .aria_label("More choices")
                            .flex()
                            .flex_col()
                            .w(px(250.))
                            .p(px(4.))
                            .rounded(px(10.))
                            .border_1()
                            .border_color(c.line)
                            .bg(c.raised)
                            .on_key_down(move |event, window, cx| {
                                if matches!(event.keystroke.key.as_str(), "up" | "down") {
                                    let next = usize::from(arrows[0].is_focused(window));
                                    arrows[next].focus(window, cx);
                                    cx.stop_propagation();
                                }
                            })
                            .children(
                                [
                                    ("deny-with-reason", Icon::Edit, "Deny and say why…"),
                                    ("change-mode", Icon::Lock, "Change the permission mode…"),
                                ]
                                .into_iter()
                                .zip(items)
                                .map(
                                    |((id, icon, label), focus)| {
                                        base::Button::new(id)
                                            .track_focus(&focus)
                                            .role(Role::MenuItem)
                                            .accessibility_label(label)
                                            .h(px(34.))
                                            .px(px(12.))
                                            .gap(px(12.))
                                            .justify_start()
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(c.text.opacity(0.))
                                            .hover(|style| style.bg(c.selected))
                                            .focus_visible(|style| style.border_color(c.text))
                                            .child(icon.at(14., c.text_quiet))
                                            .child(TextStyle::Text12.line(label, c.text))
                                            .on_click(cx.listener(|menu, _, window, cx| {
                                                menu.dismiss(window, cx)
                                            }))
                                    },
                                ),
                            )
                    }),
            )
    }
}

fn permission(
    cx: &mut App,
    width: f32,
    command: &str,
    state: PermissionState,
) -> Entity<PermissionSample> {
    cx.new(|cx: &mut Context<PermissionSample>| {
        let sample = cx.weak_entity();
        let view = cx.new(|_| {
            Permission::new(
                "permission",
                Request::new("push", TITLE, QUESTION, command),
                Labels {
                    deny: "Deny".into(),
                    allow: "Allow".into(),
                    more: "More choices".into(),
                    retry: "Try again".into(),
                    command: "Command".into(),
                    scroll_hint: "Scroll to the end of the command to allow.".into(),
                },
                state,
                |_, _, _, _| {},
            )
            .on_more_choices(move |_, _, _, cx| {
                let _ = sample.update(cx, |sample, cx| {
                    sample.menu_open = true;
                    cx.notify();
                });
            })
        });
        PermissionSample {
            width,
            view,
            menu_open: false,
            items: [cx.focus_handle(), cx.focus_handle()],
        }
    })
}

fn copy(
    cx: &mut App,
    width: f32,
    text: &str,
    kind: Kind,
    disabled: bool,
) -> Entity<AtWidth<CommandBox>> {
    let view = cx.new(|_| {
        CommandBox::new("command", text, "Copy command", "Copied", kind).disabled(disabled)
    });
    cx.new(|_| AtWidth { width, view })
}

fn lines() -> Vec<Line> {
    [
        ("checkout.test.ts", Tone::Normal),
        ("  × adds VAT to the total", Tone::Failed),
        ("    expected 23.00", Tone::Normal),
        ("    received  0.23", Tone::Normal),
        ("50 passed, 1 failed", Tone::Normal),
    ]
    .map(|(text, tone)| Line::new(text, tone))
    .into()
}

fn output(cx: &mut App, lines: Vec<Line>) -> Entity<AtWidth<OutputBox>> {
    let view = cx.new(|_| OutputBox::new("check", "Check output", "npm test", lines));
    cx.new(|_| AtWidth { width: 663., view })
}

pub fn examples(_: &mut Window, cx: &mut App) -> Vec<Example> {
    let waiting = PermissionState::Waiting;
    let mut examples = vec![
        Example::view(
            "Permission · Wide",
            Drawing::Part("permission/width-wide"),
            permission(cx, 640., COMMAND, waiting.clone()),
        ),
        Example::view(
            "Permission · Narrow",
            Drawing::Part("permission/width-narrow"),
            permission(cx, 468., COMMAND, waiting.clone()),
        ),
        Example::view(
            "Permission · Sending",
            None,
            permission(cx, 640., COMMAND, PermissionState::Sending),
        ),
        Example::view(
            "Permission · Not sent",
            Drawing::Part("problem/kind-not-sent"),
            permission(
                cx,
                640.,
                COMMAND,
                PermissionState::NotSent {
                    answer: Answer::Allow,
                    title: "Not sent".into(),
                    detail: "Your answer was Allow".into(),
                },
            ),
        ),
        Example::view(
            "Permission · Long command with hidden characters",
            None,
            permission(
                cx,
                468.,
                &format!(
                    "git push -u origin 'fix-\u{202e}login\nclock{}'",
                    "-clock".repeat(26)
                ),
                waiting.clone(),
            ),
        ),
        Example::view(
            "Permission · Scroll to review",
            None,
            permission(
                cx,
                468.,
                &format!("printf '%s' '{}'", "fix-login-clock\n".repeat(30)),
                waiting,
            ),
        ),
        Example::new(
            "Problem · Failed",
            Drawing::Screen("agent-not-signed-in", 567, 128, 640, 102),
            |_, _| {
                div().w(px(640.)).child(
                    Problem::new(
                        "failed",
                        "Codex could not start",
                        "Codex is not signed in on VPS. Sign in there, then try again:",
                        "codex login",
                        "Try again",
                    )
                    .on_retry(|_, _, _| {}),
                )
            },
        ),
        Example::new("Problem · Retry disabled", None, |_, _| {
            div().w(px(640.)).child(
                Problem::new(
                    "failed",
                    "Codex could not start",
                    "Codex is not signed in on VPS. Sign in there, then try again:",
                    "codex login",
                    "Try again",
                )
                .disabled(true),
            )
        }),
        Example::new(
            "Notice · Mac",
            Drawing::Part("notice/device-mac"),
            |_, _| {
                div().w(px(1176.)).child(Notice::new(
                    "notice",
                    "Your private network is off.",
                    NOTICE_DETAIL,
                ))
            },
        ),
        Example::new("Notice · Long description", None, |_, _| {
            div().w(px(468.)).child(Notice::new(
                "notice",
                "Your private network is off.",
                NOTICE_DETAIL,
            ))
        }),
        Example::view(
            "Command · Add a machine",
            Drawing::Screen("add-a-machine", 514, 346, 412, 34),
            copy(cx, 412., "essorun pair", Kind::InPanel, false),
        ),
        Example::view(
            "Command · Project settings",
            Drawing::Screen("project-settings", 288, 351, 412, 34),
            copy(cx, 412., "essorun project add", Kind::Box, false),
        ),
        Example::view(
            "Command · No projects yet",
            Drawing::Screen("no-projects-yet", 612, 388, 480, 36),
            copy(cx, 480., "essorun project add", Kind::Large, false),
        ),
        Example::view(
            "Command · Disabled",
            None,
            copy(cx, 412., "essorun pair", Kind::InPanel, true),
        ),
        Example::view(
            "Command · Long text",
            None,
            copy(
                cx,
                412.,
                &format!("essorun project add {}", "project/".repeat(24)),
                Kind::Box,
                false,
            ),
        ),
        Example::view(
            "Output · Check output",
            Drawing::Screen("jobs", 753, 407, 663, 114),
            output(cx, lines()),
        ),
        Example::view(
            "Output · Scroll to read more",
            None,
            output(
                cx,
                (0..12)
                    .flat_map(|_| {
                        let mut lines = lines();
                        lines.insert(0, Line::new("npm test", Tone::Quiet));
                        lines
                    })
                    .collect(),
            ),
        ),
    ];
    let branch =
        cx.new(|_| CommandBox::new("branch", BRANCH, "Copy branch name", "Copied", Kind::Inline));
    examples.push(Example::new(
        "Copy · Branch name",
        Drawing::Screen("jobs", 1026, 531, 306, 20),
        move |_, cx| {
            div()
                .w(px(306.))
                .flex()
                .items_center()
                .gap(px(5.))
                .child(
                    VisibleText::new(BRANCH)
                        .labelled(
                            "branch-name",
                            TextStyle::Code12,
                            colours(cx).text,
                            colours(cx),
                        )
                        .truncate()
                        .line_clamp(1)
                        .flex_1(),
                )
                .child(div().flex_none().child(branch.clone()))
        },
    ));

    for (screen, y, icon, title, detail, main) in [
        (
            "first-start",
            382,
            Icon::Plus,
            "Set up Essorun",
            "This is my first device",
            true,
        ),
        (
            "first-start",
            454,
            Icon::Phone,
            "I already use Essorun",
            "Connect this Mac with a code from my other device",
            false,
        ),
        (
            "first-start",
            526,
            Icon::Key,
            "Get back in",
            "I lost my devices, but I have my recovery key or my VPS",
            false,
        ),
        (
            "get-back-in",
            282,
            Icon::Phone,
            "Another device",
            "Type the code that it shows. All your history comes back",
            false,
        ),
        (
            "get-back-in",
            354,
            Icon::Key,
            "Recovery key",
            "Type your 24 words. All your history comes back",
            false,
        ),
        (
            "get-back-in",
            426,
            Icon::Server,
            "Your VPS",
            "Type the code from essorun pair. Only its sessions come back",
            false,
        ),
    ] {
        examples.push(Example::new(
            title,
            Drawing::Screen(screen, 500, y, 440, 60),
            move |_, _| {
                div().w(px(440.)).child(
                    BigChoice::new("choice", icon, title, detail)
                        .when(main, BigChoice::main)
                        .on_click(|_, _, _| {}),
                )
            },
        ));
    }
    examples.extend([
        Example::new("Choice · Disabled", None, |_, _| {
            div().w(px(440.)).child(
                BigChoice::new(
                    "choice",
                    Icon::Plus,
                    "Set up Essorun",
                    "This is my first device",
                )
                .main()
                .disabled(true),
            )
        }),
        Example::new("Choice · Long text (Tab to focus)", None, |_, _| {
            div().w(px(236.)).child(
                BigChoice::new(
                    "choice",
                    Icon::Phone,
                    "I already use Essorun on another computer",
                    "Connect this Mac with a code from my other device",
                )
                .on_click(|_, _, _| {}),
            )
        }),
        Example::new(
            "Notification · Example",
            Drawing::Screen("notifications", 500, 385, 360, 62),
            |_, _| {
                div().w(px(360.)).child(
                    Notification::new("notification", TITLE, "Click to open the session", "now")
                        .on_open(|_, _, _| {}),
                )
            },
        ),
        Example::new("Notification · Long text and open action", None, |_, _| {
            div().w(px(236.)).child(
                Notification::new(
                    "notification",
                    "Codex needs your permission to push this branch",
                    "Click to open the session and review the command",
                    "now",
                )
                .on_open(|_, _, _| {}),
            )
        }),
    ]);
    examples
}

#[cfg(test)]
mod tests {
    use super::*;
    use essorun_blocks::{look::Theme, testing::Hidden};
    use gpui_kit::test::TestWindowExt as _;

    #[test]
    fn more_choices_opens_by_key_and_escape_puts_focus_back() {
        let mut hidden = Hidden::layout(Theme::Dark, 640., 240., |_, cx| {
            permission(cx, 640., COMMAND, PermissionState::Waiting).into()
        });
        hidden.update(|window, cx| window.render_frame(cx));
        hidden
            .cx
            .background_executor()
            .advance_clock(std::time::Duration::from_millis(500));
        hidden.update(|window, cx| {
            window.press("tab", cx);
            assert_eq!(window.find("more").focused(), Some(true));
            window.press("space", cx);
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("deny-with-reason").role(), Some(Role::MenuItem));
            window.press("down", cx);
            assert_eq!(window.find("change-mode").focused(), Some(true));
            window.press("escape", cx);
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("deny-with-reason").is_none());
            assert_eq!(window.find("more").focused(), Some(true));
        });
    }
}
