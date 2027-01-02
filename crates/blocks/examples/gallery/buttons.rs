use super::{app::Example, drawings::Drawing};
use essorun_blocks::{
    button::Button,
    icon_button::IconButton,
    look::{Icon, TextStyle, colours},
};
use gpui_kit::{
    App, AppContext as _, ClickEvent, Context, IntoElement, ParentElement, Render, Styled, Window,
    div, px,
};

#[derive(Default)]
struct Count(usize);

impl Render for Count {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        TextStyle::Text12.line(
            format!("Buttons pressed {}", self.0),
            colours(cx).text_quiet,
        )
    }
}

pub fn examples(_: &mut Window, cx: &mut App) -> Vec<Example> {
    let count = cx.new(|_| Count::default());
    let press = {
        let count = count.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            count.update(cx, |count, cx| {
                count.0 += 1;
                cx.notify();
            });
        }
    };
    let mut examples = vec![
        Example::view("Click counter", None, count),
        Example::new("Main", Drawing::Part("button/kind-main-size-small"), {
            let press = press.clone();
            move |_, _| Button::new("allow", "Allow").main().on_click(press.clone())
        }),
        Example::new("Plain", Drawing::Part("button/kind-plain-size-small"), {
            let press = press.clone();
            move |_, _| Button::new("deny", "Deny").on_click(press.clone())
        }),
        Example::new(
            "Waiting",
            Drawing::Part("button-waiting/size-small"),
            |_, _| Button::new("waiting", "Finish").disabled(true),
        ),
        Example::new(
            "Fixed width",
            Drawing::Screen("project", 1304, 66, 112, 28),
            {
                let press = press.clone();
                move |_, _| {
                    Button::new("fixed", "New session")
                        .main()
                        .width(px(112.))
                        .on_click(press.clone())
                }
            },
        ),
        Example::new("With icons", None, {
            let press = press.clone();
            move |_, _| {
                let button = |id: &'static str, label, icon| {
                    Button::new(id, label).icon(icon).on_click(press.clone())
                };
                div().flex().gap_2().children([
                    button("pause", "Pause", Icon::Pause),
                    button("edit", "Edit", Icon::Edit),
                    button("run", "Run now", Icon::Play).main(),
                    Button::new("more", "More actions")
                        .icon_only(Icon::More)
                        .on_click(press.clone()),
                ])
            }
        }),
        Example::new("Small", Drawing::Screen("project", 1218, 308, 198, 24), {
            let press = press.clone();
            move |_, cx| {
                div().bg(colours(cx).selected).flex().gap(px(6.)).children(
                    [
                        ("continue", "Continue"),
                        ("archive", "Archive"),
                        ("delete", "Delete"),
                    ]
                    .map(|(id, label)| Button::new(id, label).small().on_click(press.clone())),
                )
            }
        }),
    ];
    for (name, icon, drawing) in [
        (
            "Add tab",
            Icon::Plus,
            Drawing::Screen("main-window", 806, 5, 24, 24),
        ),
        (
            "Close tab",
            Icon::Close,
            Drawing::Screen("main-window", 395, 9, 16, 16),
        ),
        (
            "Open settings",
            Icon::Gear,
            Drawing::Screen("project", 229, 856, 24, 24),
        ),
        (
            "Copy command",
            Icon::Copy,
            Drawing::Screen("no-projects-yet", 1060, 394, 24, 24),
        ),
        (
            "Show list",
            Icon::List,
            Drawing::Screen("main-window", 230, 5, 24, 24),
        ),
        (
            "Split window",
            Icon::Split,
            Drawing::Screen("main-window", 1406, 5, 24, 24),
        ),
    ] {
        let press = press.clone();
        examples.push(Example::new(name, drawing, move |_, cx| {
            let c = colours(cx);
            let background = match icon {
                Icon::Copy => c.raised,
                Icon::Close => c.background,
                _ => c.list_background,
            };
            div()
                .bg(background)
                .child(IconButton::new(name, name, icon).on_click(press.clone()))
        }));
    }
    examples
}
