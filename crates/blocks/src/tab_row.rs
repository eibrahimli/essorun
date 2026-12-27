//! A scrolling strip of tabs and the actions beside it.

use crate::{
    look::colours,
    tab::{HEIGHT, Tab},
};
use gpui::{
    AnyElement, App, ElementId, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Pixels, RenderOnce, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt as _, Window, canvas, div,
    prelude::FluentBuilder as _, px,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Default)]
struct Scroll {
    handle: ScrollHandle,
    geometry: Cell<Option<(Pixels, Pixels, Pixels)>>,
    open: RefCell<Option<(usize, ElementId)>>,
    focused: Cell<Option<usize>>,
}

type WrapTab = Box<dyn Fn(usize, Tab) -> AnyElement>;

/// A tab strip with a scrolling viewport, optional actions and a window drag area.
#[derive(IntoElement)]
pub struct TabRow {
    id: ElementId,
    label: SharedString,
    tabs: Vec<Tab>,
    leading: Option<AnyElement>,
    add: Option<AnyElement>,
    split: Option<AnyElement>,
    space: Option<AnyElement>,
    wrap: Option<WrapTab>,
}

impl TabRow {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        tabs: impl IntoIterator<Item = Tab>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            tabs: tabs.into_iter().collect(),
            leading: None,
            add: None,
            split: None,
            space: None,
            wrap: None,
        }
    }

    /// Places a caller element before the tabs, for example beside the traffic lights.
    pub fn leading(mut self, element: impl IntoElement) -> Self {
        self.leading = Some(element.into_any_element());
        self
    }

    pub fn add_button(mut self, add: impl IntoElement) -> Self {
        self.add = Some(add.into_any_element());
        self
    }

    pub fn split_button(mut self, split: impl IntoElement) -> Self {
        self.split = Some(split.into_any_element());
        self
    }

    /// Wraps each tab in a caller element, for example to handle drag and drop.
    pub fn wrap_tabs<E: IntoElement>(mut self, wrap: impl Fn(usize, Tab) -> E + 'static) -> Self {
        self.wrap = Some(Box::new(move |index, tab| {
            wrap(index, tab).into_any_element()
        }));
        self
    }

    /// Places a caller element after the add button in the flexible area.
    pub fn empty_space(mut self, space: impl IntoElement) -> Self {
        self.space = Some(space.into_any_element());
        self
    }
}

impl RenderOnce for TabRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let scroll = window
            .use_keyed_state((self.id.clone(), "tab-scroll"), cx, |_, _| {
                Rc::new(Scroll::default())
            })
            .read(cx)
            .clone();
        let open = self.tabs.iter().position(|tab| tab.open);
        let shown = open.map(|index| (index, self.tabs[index].id.clone()));
        if *scroll.open.borrow() != shown {
            *scroll.open.borrow_mut() = shown;
            scroll.geometry.set(None);
            if let Some(index) = open {
                scroll.handle.scroll_to_item(index);
            }
        }

        let mut focus = Vec::new();
        let mut focused = None;
        let tabs: Vec<_> = self
            .tabs
            .into_iter()
            .enumerate()
            .map(|(index, mut tab)| {
                tab.in_strip = true;
                if tab.disabled {
                    return (index, tab);
                }
                let (select, close) =
                    window.with_global_id((self.id.clone(), "tab-focus").into(), |_, window| {
                        window
                            .use_keyed_state(tab.id.clone(), cx, |_, cx| {
                                (cx.focus_handle(), cx.focus_handle())
                            })
                            .read(cx)
                            .clone()
                    });
                let select = tab.focus.take().unwrap_or(select);
                if select.is_focused(window) || close.is_focused(window) {
                    focused = Some(index);
                }
                focus.push((index, select.clone()));
                tab.close_focus = Some(close);
                (index, tab.track_focus(&select))
            })
            .map(|(index, tab)| match &self.wrap {
                Some(wrap) => div()
                    .flex_none()
                    .max_w_full()
                    .h_full()
                    .child(wrap(index, tab))
                    .into_any_element(),
                None => tab.into_any_element(),
            })
            .collect();
        if scroll.focused.replace(focused) != focused
            && window.last_input_was_keyboard()
            && let Some(index) = focused
        {
            scroll.handle.scroll_to_item(index);
        }

        let reveal = scroll.handle.clone();
        div()
            .id(self.id)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .min_w_0()
            .w_full()
            .h(px(HEIGHT))
            .bg(c.list_background)
            .child(div().absolute().bottom_0().w_full().h(px(1.)).bg(c.line))
            .when_some(self.leading, |row, leading| row.child(leading))
            .child(
                div()
                    .id("tab-list")
                    .test_support()
                    .role(Role::TabList)
                    .aria_label(self.label)
                    .flex()
                    .flex_initial()
                    .min_w_0()
                    .h_full()
                    .overflow_x_scroll()
                    .track_scroll(&scroll.handle)
                    .on_key_down(move |event, window, cx| {
                        move_focus(&focus, &reveal, event, window, cx)
                    })
                    .children(tabs),
            )
            .when_some(open, |row, index| {
                row.child(
                    canvas(
                        move |_, window, _| {
                            let viewport = scroll.handle.bounds();
                            if let Some(tab) = scroll.handle.bounds_for_item(index) {
                                // Layout bounds exclude the scroll offset.
                                let now = (
                                    viewport.size.width,
                                    tab.left() - viewport.left(),
                                    tab.size.width,
                                );
                                if scroll
                                    .geometry
                                    .replace(Some(now))
                                    .is_some_and(|old| old != now)
                                {
                                    scroll.handle.scroll_to_item(index);
                                    window.request_animation_frame();
                                }
                            }
                        },
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
            })
            .when_some(self.add, |row, add| {
                row.child(div().flex_none().ml(px(4.5)).child(add))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .children(self.space),
            )
            .when_some(self.split, |row, split| {
                row.child(div().flex_none().mr(px(10.)).child(split))
            })
    }
}

fn move_focus(
    focus: &[(usize, FocusHandle)],
    scroll: &ScrollHandle,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut App,
) {
    if event.keystroke.modifiers.modified() {
        return;
    }
    let Some(current) = focus
        .iter()
        .position(|(_, handle)| handle.is_focused(window))
    else {
        return;
    };
    let next = match event.keystroke.key.as_str() {
        "left" => (current + focus.len() - 1) % focus.len(),
        "right" => (current + 1) % focus.len(),
        "home" => 0,
        "end" => focus.len() - 1,
        _ => return,
    };
    let (index, handle) = &focus[next];
    scroll.scroll_to_item(*index);
    handle.focus(window, cx);
    window.refresh();
    window.prevent_default();
    cx.stop_propagation();
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{
        drag::DragLabel,
        icon_button::IconButton,
        list_row::Symbol,
        look::{Icon, Theme},
        testing::Hidden,
    };
    use gpui::{
        AppContext as _, Context, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, Render,
        ScrollDelta, point,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    struct Strip {
        selected: usize,
        width: f32,
        first: &'static str,
    }

    impl Render for Strip {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let tabs = [self.first, "Translate the checkout page", "Changed files"]
                .into_iter()
                .enumerate()
                .map(|(index, title)| {
                    Tab::new(
                        ("tab", index),
                        title,
                        Symbol::icon(Icon::Files, "Changed files"),
                    )
                    .open(index == self.selected)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.selected = index;
                        cx.notify();
                    }))
                    .on_close(format!("Close {title}"), |_, _, _| {})
                });
            div().id("example").tab_group().w(px(self.width)).child(
                TabRow::new("strip", "Tabs", tabs)
                    .add_button(IconButton::new("add", "New session", Icon::Plus))
                    .split_button(IconButton::new("split", "Split", Icon::Split)),
            )
        }
    }

    #[test]
    fn overflow_reveals_the_open_tab_and_arrows_reach_other_tabs() {
        let mut strip = None;
        let mut hidden = Hidden::layout(Theme::Light, 500., 40., |_, cx| {
            let view = cx.new(|_| Strip {
                selected: 2,
                width: 310.,
                first: "Fix the login bug",
            });
            strip = Some(view.clone());
            view.into()
        });
        hidden.update(|window, cx| {
            let strip = strip.unwrap();
            window.render_frame(cx);
            let tabs = window.find("tab-list");
            assert_eq!(tabs.role(), Some(Role::TabList));
            assert_eq!(tabs.label(), Some("Tabs"));
            assert_eq!(tabs.bounds().size.height, px(34.));
            let baselines = window.within("tab-list").find_all("baseline");
            assert_eq!(baselines.len(), 2);
            assert!(baselines.iter().all(|line| line.bounds().top() == px(33.)));
            assert_eq!(
                window.find_by_label("Split").bounds().center(),
                point(px(288.), px(17.))
            );
            let last = window.find_by_label("Changed files");
            assert!(last.bounds().left() >= tabs.bounds().left());
            assert!(
                window.find_by_label("Close Changed files").bounds().right()
                    <= tabs.bounds().right()
            );
            assert!(
                window.find_by_label("Fix the login bug").bounds().left() < tabs.bounds().left()
            );

            window.press("tab", cx);
            assert_eq!(
                window.find_by_label("Fix the login bug").focused(),
                Some(true)
            );
            assert!(window.find_by_label("Fix the login bug").visible());
            assert_eq!(window.within("tab-list").find_all("baseline").len(), 1);
            window.press("tab", cx);
            assert_eq!(
                window.find_by_label("Close Fix the login bug").focused(),
                Some(true)
            );
            assert_eq!(window.within("tab-list").find_all("baseline").len(), 2);
            window.press("tab", cx);
            assert_eq!(
                window
                    .find_by_label("Translate the checkout page")
                    .focused(),
                Some(true)
            );
            assert!(
                window
                    .find_by_label("Close Translate the checkout page")
                    .visible()
            );

            window.scroll("tab-list", ScrollDelta::Pixels(point(px(800.), px(0.))), cx);
            assert_eq!(
                window.find_by_label("Fix the login bug").bounds().left(),
                tabs.bounds().left()
            );
            window.click(("tab", 0usize), cx);
            window.press("cmd-shift-right", cx);
            assert_eq!(
                window.find_by_label("Fix the login bug").focused(),
                Some(true)
            );
            window.press("right", cx);
            assert_eq!(
                window
                    .find_by_label("Translate the checkout page")
                    .focused(),
                Some(true)
            );
            window.press("space", cx);
            assert_eq!(strip.read(cx).selected, 1);
            let close = window.find_by_label("Close Translate the checkout page");
            assert!(close.bounds().right() <= tabs.bounds().right());
            let wide = window.within("tab-list").find_all("title")[1].bounds();

            strip.update(cx, |view, cx| {
                view.width = 175.;
                cx.notify();
            });
            window.render_frame(cx);
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            let close = window.find_by_label("Close Translate the checkout page");
            assert!(close.bounds().right() <= window.find("tab-list").bounds().right());
            assert!(
                window.within("tab-list").find_all("title")[1]
                    .bounds()
                    .size
                    .width
                    < wide.size.width
            );
        });
    }

    #[test]
    fn pressing_a_partly_visible_tab_keeps_it_under_the_pointer_until_release() {
        let mut hidden = Hidden::layout(Theme::Dark, 455., 40., |_, cx| {
            cx.new(|_| Strip {
                selected: 0,
                width: 455.,
                first: "Fix the login bug",
            })
            .into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let last = "Changed files";
            let tab = window.find_by_label(last).bounds();
            let right = window.find("tab-list").bounds().right();
            let position = point(tab.left() + px(5.), tab.center().y);
            assert!(position.x < right && right < tab.right());
            window.simulate_mouse_move(position, cx);
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(window.find_by_label(last).bounds(), tab);
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(window.find_by_label(last).selected(), Some(true));
        });
    }

    #[test]
    fn a_renamed_tab_reveals_the_open_tab_without_fighting_manual_scroll() {
        let mut strip = None;
        let mut hidden = Hidden::layout(Theme::Dark, 500., 40., |_, cx| {
            let view = cx.new(|_| Strip {
                selected: 2,
                width: 370.,
                first: "a",
            });
            strip = Some(view.clone());
            view.into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let strip = strip.unwrap();
            let right = window.find("tab-list").bounds().right();
            let close = "Close Changed files";
            assert!(window.find_by_label(close).bounds().right() <= right);

            strip.update(cx, |view, cx| {
                view.first = "A session with a much longer title";
                cx.notify();
            });
            window.render_frame(cx);
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            let viewport = window.find("tab-list");
            assert!(window.find_by_label(close).bounds().right() <= viewport.bounds().right());
            assert!(window.find_by_label(close).visible());

            window.scroll("tab-list", ScrollDelta::Pixels(point(px(800.), px(0.))), cx);
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            assert_eq!(
                window
                    .find_by_label("A session with a much longer title")
                    .bounds()
                    .left(),
                viewport.bounds().left(),
            );
            assert!(window.find_by_label(close).bounds().right() > viewport.bounds().right());
        });
    }

    #[derive(Default)]
    struct Dock {
        dragged: Option<usize>,
        landed: Option<(usize, usize)>,
        selected: usize,
    }

    impl Render for Dock {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let titles = ["First panel", "Second panel"];
            let select = |index| {
                cx.listener(move |dock, _, _, cx| {
                    dock.selected = index;
                    cx.notify();
                })
            };
            let dock = cx.entity();
            div().id("dock").tab_group().child(
                TabRow::new(
                    "strip",
                    "Dock tabs",
                    titles.into_iter().enumerate().map(|(index, title)| {
                        Tab::new(("tab", index), title, None)
                            .open(index == self.selected)
                            .on_click(select(index))
                            .on_close(format!("Close {title}"), |_, _, _| {})
                    }),
                )
                .wrap_tabs(move |index, tab| {
                    let source = dock.clone();
                    let target = dock.clone();
                    div()
                        .id(("drop", index))
                        .test_support()
                        .on_drag(index, move |index, offset, _, cx| {
                            source.update(cx, |dock, _| dock.dragged = Some(*index));
                            cx.new(|_| {
                                DragLabel::new(
                                    titles[*index],
                                    Symbol::icon(Icon::Folder, "Panel"),
                                    offset,
                                )
                            })
                        })
                        .on_drop(move |source: &usize, _, cx| {
                            target.update(cx, |dock, _| dock.landed = Some((*source, index)));
                        })
                        .child(tab)
                }),
            )
        }
    }

    #[test]
    fn a_caller_can_wrap_tabs_with_dock_drag_and_drop_handlers() {
        let mut dock = None;
        let mut hidden = Hidden::layout(Theme::Dark, 400., 40., |_, cx| {
            let view = cx.new(|_| Dock::default());
            dock = Some(view.clone());
            view.into()
        });
        hidden.update(|window, cx| {
            let dock = dock.unwrap();
            window.render_frame(cx);
            assert_eq!(
                window.find_by_label("Dock tabs").role(),
                Some(Role::TabList)
            );
            window.drag_to(("drop", 0_usize), ("drop", 1_usize), cx);
            assert_eq!(dock.read(cx).dragged, Some(0));
            assert_eq!(dock.read(cx).landed, Some((0, 1)));

            window.blur(cx);
            window.press("tab", cx);
            assert_eq!(window.find_by_label("First panel").focused(), Some(true));
            window.press("right", cx);
            window.press("enter", cx);
            assert_eq!(dock.read(cx).selected, 1);
            assert_eq!(window.find_by_label("Second panel").selected(), Some(true));
        });
    }
}
