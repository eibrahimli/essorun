use super::{app::Example, drawings::Drawing, list_on_the_left::mark};
use essorun_blocks::{
    drag::{DragLabel, DropOutline},
    icon_button::IconButton,
    list_row::Symbol,
    look::{Icon, colours},
    status::State,
    tab::Tab,
    tab_row::TabRow,
};
use gpui_kit::{
    App, AppContext as _, Bounds, Context, InteractiveElement, IntoElement, ParentElement, Render,
    Styled, TestSupportExt as _, Window, div, point, px, size,
};

#[derive(Clone, Copy)]
enum Leading {
    Mark(State),
    Icon(Icon, &'static str),
}

impl Leading {
    fn symbol(self) -> Symbol {
        match self {
            Self::Mark(state) => mark(state),
            Self::Icon(icon, name) => Symbol::icon(icon, name),
        }
    }
}

type Sample = (&'static str, Leading);
const FIX: Sample = ("Fix the login bug", Leading::Mark(State::NeedsYou));
const CHECKOUT: Sample = ("Translate the checkout page", Leading::Mark(State::Working));
const STYLES: Sample = ("Clean up old styles", Leading::Mark(State::Working));
const INVOICES: Sample = ("Add PDF invoices", Leading::Mark(State::NeedsYou));
const PAGES: Sample = ("Faster product pages", Leading::Mark(State::Working));
const DRAG_PREVIEW_WIDTH: u32 = 143;

struct Strip {
    width: f32,
    height: f32,
    tabs: Vec<(usize, Sample)>,
    open: usize,
    next: usize,
    actions: bool,
}

impl Render for Strip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = self.tabs.iter().map(|(id, (title, leading))| {
            let id = *id;
            Tab::new(("tab", id), *title, leading.symbol())
                .open(id == self.open)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.open = id;
                    cx.notify();
                }))
                .on_close(
                    format!("Close {title}"),
                    cx.listener(move |view, _, _, cx| {
                        if let Some(index) = view.tabs.iter().position(|(key, _)| *key == id) {
                            view.tabs.remove(index);
                            if view.open == id
                                && let Some((id, _)) =
                                    view.tabs.get(index).or_else(|| view.tabs.last())
                            {
                                view.open = *id;
                            }
                            cx.notify();
                        }
                    }),
                )
        });
        let mut row = TabRow::new("strip", "Tabs", tabs);
        if self.actions {
            row = row
                .add_button(IconButton::new("add", "New session", Icon::Plus).on_click(
                    cx.listener(|view, _, _, cx| {
                        view.tabs.push((view.next, INVOICES));
                        view.open = view.next;
                        view.next += 1;
                        cx.notify();
                    }),
                ))
                .split_button(IconButton::new("split", "Split", Icon::Split))
                .empty_space(div().size_full());
        }
        div()
            .id("example-tabs")
            .tab_group()
            .w(px(self.width))
            .h(px(self.height))
            .overflow_hidden()
            .child(row)
    }
}

fn strip(
    name: &'static str,
    drawing: Drawing,
    tabs: &[Sample],
    open: usize,
    cx: &mut App,
) -> Example {
    let Drawing::Screen(_, _, _, width, height) = drawing else {
        unreachable!("tab strips come from screens");
    };
    Example::view(
        name,
        drawing,
        cx.new(|_| Strip {
            width: width as f32,
            height: height as f32,
            tabs: tabs.iter().copied().enumerate().collect(),
            open,
            next: tabs.len(),
            actions: !tabs.is_empty(),
        }),
    )
}

fn drag_preview(cx: &mut App) -> impl IntoElement + use<> {
    let c = colours(cx);
    let label = cx.new(|_| DragLabel::new(INVOICES.0, INVOICES.1.symbol(), point(px(0.), px(0.))));
    div()
        .id("drag-preview")
        .test_support()
        .relative()
        .w(px(DRAG_PREVIEW_WIDTH as f32))
        .h(px(30.))
        .overflow_hidden()
        .bg(c.background)
        .child(div().absolute().inset_0().bg(c.text.opacity(0.1)))
        .child(div().absolute().left(px(-12.)).top(px(-16.)).child(label))
}

pub fn examples(_: &mut Window, cx: &mut App) -> Vec<Example> {
    let mut examples = vec![
        strip(
            "Main window",
            Drawing::Screen("main-window", 264, 0, 1176, 34),
            &[FIX, CHECKOUT, STYLES],
            0,
            cx,
        ),
        strip(
            "Two agents, left",
            Drawing::Screen("two-agents", 264, 0, 588, 34),
            &[FIX, STYLES],
            0,
            cx,
        ),
        strip(
            "Two agents, right",
            Drawing::Screen("two-agents", 853, 0, 587, 34),
            &[CHECKOUT],
            0,
            cx,
        ),
        strip(
            "Four parts, top left",
            Drawing::Screen("four-parts", 264, 0, 588, 34),
            &[FIX],
            0,
            cx,
        ),
        strip(
            "Four parts, bottom left",
            Drawing::Screen("four-parts", 264, 450, 588, 34),
            &[PAGES],
            0,
            cx,
        ),
        strip(
            "Four parts, top right",
            Drawing::Screen("four-parts", 853, 0, 587, 34),
            &[CHECKOUT],
            0,
            cx,
        ),
        strip(
            "Four parts, bottom right",
            Drawing::Screen("four-parts", 853, 400, 587, 34),
            &[INVOICES],
            0,
            cx,
        ),
        strip(
            "Changed files, left",
            Drawing::Screen("changed-files", 264, 0, 656, 34),
            &[FIX, CHECKOUT, STYLES],
            0,
            cx,
        ),
        strip(
            "Changed files, right",
            Drawing::Screen("changed-files", 921, 0, 519, 34),
            &[("Changed files", Leading::Icon(Icon::Files, "Changed files"))],
            0,
            cx,
        ),
        strip(
            "Jobs",
            Drawing::Screen("jobs", 264, 0, 1176, 34),
            &[FIX, ("Jobs", Leading::Icon(Icon::Clock, "Jobs"))],
            1,
            cx,
        ),
        strip(
            "Settings",
            Drawing::Screen("machines", 264, 0, 1176, 34),
            &[FIX, ("Settings", Leading::Icon(Icon::Gear, "Settings"))],
            1,
            cx,
        ),
        strip(
            "Project",
            Drawing::Screen("project", 264, 0, 1176, 34),
            &[FIX, ("shop", Leading::Icon(Icon::Folder, "Project"))],
            1,
            cx,
        ),
        strip(
            "Agent in its terminal",
            Drawing::Screen("agent-in-its-own-terminal", 264, 0, 1176, 34),
            &[
                FIX,
                (
                    "Invoices in New York",
                    Leading::Icon(Icon::Terminal, "Terminal"),
                ),
            ],
            1,
            cx,
        ),
        strip(
            "Empty",
            Drawing::Screen("no-projects-yet", 264, 0, 1176, 34),
            &[],
            0,
            cx,
        ),
        strip(
            "Menu of a tab",
            Drawing::Screen("menu-of-a-tab", 264, 0, 1176, 24),
            &[FIX, CHECKOUT, STYLES],
            0,
            cx,
        ),
        Example::new(
            "Dragged label",
            Drawing::Screen("drag-a-session-to-split", 1192, 758, DRAG_PREVIEW_WIDTH, 30),
            |_, cx| drag_preview(cx),
        ),
        Example::new(
            "Landing outline",
            Drawing::Screen("drag-a-session-to-split", 853, 450, 587, 450),
            |_, cx| {
                let bounds = Bounds::new(point(px(0.), px(0.)), size(px(587.), px(450.)));
                div()
                    .relative()
                    .w(bounds.size.width)
                    .h(bounds.size.height)
                    .bg(colours(cx).background)
                    .child(DropOutline::new("outline", "Split down", bounds))
            },
        ),
    ];
    for (name, part, open) in [
        ("Open", "tab/state-open", true),
        ("Closed", "tab/state-closed", false),
    ] {
        examples.push(Example::new(name, Drawing::Part(part), move |_, cx| {
            div().flex().bg(colours(cx).list_background).child(
                Tab::new("tab", FIX.0, None)
                    .open(open)
                    .on_close("Close Fix the login bug", |_, _, _| {}),
            )
        }));
    }
    examples.push(Example::view(
        "Overflow and keyboard focus (Tab)",
        None,
        cx.new(|_| Strip {
            width: 400.,
            height: 34.,
            tabs: [FIX, CHECKOUT, STYLES, INVOICES]
                .into_iter()
                .enumerate()
                .collect(),
            open: 3,
            next: 4,
            actions: true,
        }),
    ));
    examples.push(Example::new("Long title and disabled tab", None, |_, _| {
        div().w(px(400.)).child(TabRow::new(
            "undrawn",
            "Tabs",
            [
                Tab::new(
                    "long",
                    "Translate the checkout page into German and Polish",
                    CHECKOUT.1.symbol(),
                )
                .on_click(|_, _, _| {})
                .on_close("Close long tab", |_, _, _| {}),
                Tab::new("disabled", "Jobs", Symbol::icon(Icon::Clock, "Jobs"))
                    .disabled(true)
                    .on_close("Close Jobs", |_, _, _| {}),
            ],
        ))
    }));
    examples
}

#[cfg(test)]
mod tests {
    use super::*;
    use essorun_blocks::{look::Theme, testing::Hidden};
    use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};

    struct Preview;

    impl Render for Preview {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            drag_preview(cx)
        }
    }

    #[test]
    fn the_gallery_preview_shows_the_whole_drag_label() {
        let mut hidden = Hidden::layout(Theme::Dark, 200., 40., |_, cx| cx.new(|_| Preview).into());
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let preview = window.find("drag-preview").bounds();
            let label = window.find_by_label(INVOICES.0).bounds();
            assert_eq!(label.origin, preview.origin);
            assert_eq!(label.bottom(), preview.bottom());
            assert!(label.right() < preview.right());
        });
    }
}
