//! Draws the tab tree and handles its window interactions.

mod dragging;
pub(crate) mod empty;
mod resize;

#[cfg(all(test, feature = "example"))]
pub(crate) mod tests;

use crate::{
    app::{TRAFFIC_LIGHTS, titlebar_space},
    list,
    pages::{self, PageView},
};
use dragging::{Landing, TabBounds};
use essorun_blocks::{
    dialog::DialogState,
    drag::{DragLabel, DropOutline},
    icon_button::IconButton,
    look::{Icon, colours},
    menu::{Menu, MenuRow, MenuState},
    tab::Tab as TabButton,
    tab_row::TabRow,
};
use essorun_desktop::{
    state::{AppState, Change},
    tabs::{Axis, DragTab, Layout, Part, PartId, Place, Rect, Tab},
};
use gpui_kit::{
    AppContext as _, Bounds, Context, Div, Entity, FocusHandle, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Pixels, Point, Render, Role, StatefulInteractiveElement, Styled,
    Subscription, TestSupportExt as _, Window, base::cached_unless_a11y, div, point, px, size,
};
use std::collections::BTreeMap;

const TAB_HEIGHT: f32 = 34.;

pub struct Parts {
    state: Entity<AppState>,
    pages: BTreeMap<Tab, PageView>,
    empty: empty::EmptyPages,
    focus: BTreeMap<PartId, (FocusHandle, Subscription)>,
    focused: Option<(PartId, Tab)>,
    shown: BTreeMap<PartId, Tab>,
    tab_is_gone: bool,
    focus_page: bool,
    tab_bounds: TabBounds,
    drag: Option<DragTab>,
    resizing: Option<resize::Hold>,
    menu: Entity<MenuState>,
    menu_tab: Option<(PartId, Tab)>,
    escape: Option<Subscription>,
    focus_lost: Option<Subscription>,
    _menu_updates: Subscription,
    _updates: Subscription,
}

impl Parts {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let updates = cx.subscribe(&state, |parts, state, change, cx| {
            if matches!(change, Change::FocusPage) {
                parts.focus_page = true;
            }
            if matches!(change, Change::Catalogue) {
                parts.empty.update(state.read(cx));
            }
            if matches!(
                change,
                Change::Layout
                    | Change::FocusPage
                    | Change::Session(_)
                    | Change::Catalogue
                    | Change::Saving
            ) {
                cx.notify();
            }
        });
        let menu = cx.new(|cx| MenuState::new(cx));
        let menu_updates = cx.observe(&menu, |_, _, cx| cx.notify());
        Self {
            state,
            pages: BTreeMap::new(),
            empty: empty::EmptyPages::new(cx),
            focus: BTreeMap::new(),
            focused: None,
            shown: BTreeMap::new(),
            tab_is_gone: false,
            focus_page: false,
            tab_bounds: Default::default(),
            drag: None,
            resizing: None,
            menu,
            menu_tab: None,
            escape: None,
            focus_lost: None,
            _menu_updates: menu_updates,
            _updates: updates,
        }
    }

    fn part(
        &self,
        part: &Part,
        rect: Rect,
        area: Rect,
        layout: &Layout,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = part.id;
        let active = part.active();
        let state = self.state.read(cx);
        let captions: Vec<_> = part
            .tabs
            .iter()
            .map(|tab| pages::caption(tab, state))
            .collect();
        let tabs = part.tabs.iter().zip(&captions).map(|(tab, caption)| {
            let select = self.state.clone();
            let close = self.state.clone();
            let selected = tab.clone();
            let closed = tab.clone();
            let menu = tab.clone();
            TabButton::new(
                tab.element_name(),
                caption.title.clone(),
                caption.symbol.clone(),
            )
            .open(tab == active)
            .on_click(move |_, _, cx| {
                select.update(cx, |state, cx| {
                    if let Some((id, index)) = state.tabs().location(&selected) {
                        state.select_tab(id, index, cx);
                    }
                });
            })
            .on_close(format!("Close {}", caption.title), move |_, _, cx| {
                close.update(cx, |state, cx| close_tab(state, &closed, cx));
            })
            .on_context_menu({
                let parts = cx.entity().downgrade();
                move |at, window, cx| {
                    let _ =
                        parts.update(cx, |parts, cx| parts.open_menu(id, &menu, at, window, cx));
                }
            })
        });
        let add = self.state.clone();
        let split = self.state.clone();
        let show = self.state.clone();
        let active_tab = active.clone();
        let activate = self.state.clone();
        let wrapped: Vec<_> = part
            .tabs
            .iter()
            .cloned()
            .zip(
                captions
                    .iter()
                    .map(|caption| (caption.title.clone(), caption.symbol.clone())),
            )
            .collect();
        let tab_bounds = self.tab_bounds.clone();
        let top = TabRow::new(("tabs", id), "Tabs", tabs)
            .add_button(IconButton::new("add-tab", "New tab", Icon::Plus).on_click(
                move |_, _, cx| {
                    add.update(cx, |state, cx| {
                        if let Some(part) = state.tabs().part(id) {
                            state.new_tab(Place::At(id, part.tabs.len()), cx);
                        }
                    });
                },
            ))
            .split_button(
                IconButton::new("split", "Split right", Icon::Split)
                    .disabled(!layout.can_split(id, Axis::Right))
                    .on_click(move |_, window, cx| {
                        split.update(cx, |state, cx| {
                            if state
                                .tabs()
                                .part(id)
                                .is_some_and(|part| part.tabs.len() == 1)
                            {
                                state.new_tab(Place::Split(id, Axis::Right), cx);
                            } else {
                                split_tab(state, id, &active_tab, Axis::Right, window, cx);
                            }
                        })
                    }),
            )
            .wrap_tabs(move |index, button| {
                let (tab, (title, symbol)) = &wrapped[index];
                let drag = DragTab {
                    tab: tab.clone(),
                    from: Some(id),
                };
                let (title, symbol) = (title.clone(), symbol.clone());
                let bounds = tab_bounds.clone();
                div()
                    .on_children_prepainted(move |children, window, _| {
                        if let Some(tab) = children.first() {
                            bounds.record(id, index, *tab, window.content_mask().bounds);
                        }
                    })
                    .id(format!("drag-{}", tab.element_name()))
                    .h_full()
                    .on_drag(drag, move |_, offset, _, cx| {
                        cx.new(|_| DragLabel::new(title.clone(), symbol.clone(), offset))
                    })
                    .child(button)
            })
            .empty_space(titlebar_space().h_full());
        let top = if rect.x == 0. && rect.y == 0. {
            top.leading(
                div()
                    .h_full()
                    .flex()
                    .items_center()
                    .flex_none()
                    .pr(px(10.))
                    // The button has an empty edge of 6, so its icon stands 20 after the lights.
                    .child(titlebar_space().w(px(TRAFFIC_LIGHTS.end + 14.)).h_full())
                    .child(
                        IconButton::new("show-list", "Show list", Icon::List).on_click(
                            move |_, _, cx| {
                                show.update(cx, |state, cx| state.set_list_visible(true, cx));
                            },
                        ),
                    ),
            )
        } else {
            top
        };
        absolutely(rect, area)
            .id(("part", id))
            .test_support()
            .track_focus(&self.focus[&id].0)
            .tab_group()
            .role(Role::Group)
            .aria_label(format!("Part with {}", pages::caption(active, state).title))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(top)
            .child(
                div()
                    .id("part-page")
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .capture_any_mouse_down(move |event, _, cx| {
                        if event.button == MouseButton::Left {
                            activate.update(cx, |state, cx| activate_part(state, id, cx));
                        }
                    })
                    .children(self.pages.get(active).map(|page| {
                        cached_unless_a11y(
                            page.view.clone(),
                            div().size_full().style().clone(),
                            window,
                        )
                    })),
            )
    }

    fn open_menu(
        &mut self,
        part: PartId,
        tab: &Tab,
        at: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = at.or_else(|| {
            let (id, index) = self.state.read(cx).tabs().location(tab)?;
            self.tab_bounds
                .bounds(id, index)
                .map(|bounds| point(bounds.left(), bounds.bottom()))
        });
        if let Some(at) = at {
            self.menu_tab = Some((part, tab.clone()));
            self.menu
                .update(cx, |menu, cx| menu.open_at(at, window, cx));
        }
    }

    fn tab_menu(&self, layout: &Layout, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let (part, tab) = self.menu_tab.as_ref()?;
        let (part, tab) = (*part, tab.clone());
        let tabs = self.state.read(cx).tabs();
        let allowed = tabs
            .part(part)
            .is_some_and(|part| part.tabs.len() > 1 && part.tabs.contains(&tab));
        let menu = [
            (Axis::Right, "split-right", "Split right", Icon::Split),
            (Axis::Down, "split-down", "Split down", Icon::SplitDown),
        ]
        .into_iter()
        .fold(
            Menu::new("tab-menu", "Tab menu", px(184.)),
            |menu, (axis, id, title, icon)| {
                let target = tab.clone();
                let state = self.state.clone();
                menu.row(
                    MenuRow::new(id, title)
                        .icon(icon, 14.)
                        .disabled(!allowed || !layout.can_split(part, axis))
                        .on_click(move |_, window, cx| {
                            state.update(cx, |state, cx| {
                                split_tab(state, part, &target, axis, window, cx)
                            });
                        }),
                )
            },
        );
        let state = self.state.clone();
        Some(
            menu.divider()
                .row(
                    MenuRow::new("close-tab", "Close")
                        .icon(Icon::Close, 10.)
                        .on_click(move |_, _, cx| {
                            state.update(cx, |state, cx| close_tab(state, &tab, cx))
                        }),
                )
                .overlay(&self.menu),
        )
    }
}

impl Render for Parts {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(page) = self.without_tabs(window, cx) {
            return page.into_any_element();
        }
        self.listen_for_escape(window, cx);
        if self.focus_lost.is_none() {
            self.focus_lost = Some(cx.on_focus_lost(window, |parts, window, cx| {
                if DialogState::is_open_in(window, cx)
                    || empty::page(parts.state.read(cx)).is_some()
                {
                    return;
                }
                let part = parts.state.read(cx).tabs().active_part();
                if std::mem::take(&mut parts.tab_is_gone) {
                    if let Some((focus, _)) = parts.focus.get(&part.id) {
                        focus.focus(window, cx);
                    }
                } else if let Some(page) = parts.pages.get(part.active()) {
                    page.focus.focus(window, cx);
                }
            }));
        }
        let state = self.state.read(cx);
        let area = extent(state, window);
        let tabs = state.tabs().clone();
        let layout = tabs.tree.layout(area);
        self.pages.retain(|tab, _| {
            tabs.location(tab).is_some()
                && !matches!(tab, Tab::Session(key) | Tab::ChangedFiles(key) if state.conversation(key).is_none())
        });
        self.focus.retain(|id, _| tabs.part(*id).is_some());
        for part in tabs.tree.parts() {
            let tab = part.active();
            self.pages
                .entry(tab.clone())
                .or_insert_with(|| PageView::from_tab(self.state.clone(), tab, window, cx));
            self.focus.entry(part.id).or_insert_with(|| {
                let id = part.id;
                let focus = cx.focus_handle();
                let state = self.state.clone();
                let changes = window.on_focus_in(&focus, cx, move |window, cx| {
                    if window.last_input_was_keyboard() {
                        state.update(cx, |state, cx| activate_part(state, id, cx));
                    }
                });
                (focus, changes)
            });
        }
        let focused = (tabs.active, tabs.active_part().active().clone());
        let focus_page = std::mem::take(&mut self.focus_page);
        if focus_page || self.focused.as_ref() != Some(&focused) {
            let turned = self.shown.get(&focused.0) != Some(&focused.1);
            // What the user is writing must not go on in another session.
            self.tab_is_gone = self
                .focused
                .as_ref()
                .is_some_and(|(_, tab)| self.state.read(cx).is_gone(tab));
            let inside = self.focus[&focused.0].0.contains_focused(window, cx);
            let asking = self.menu.read(cx).is_open() || DialogState::is_open_in(window, cx);
            if (focus_page || turned || !inside) && !self.tab_is_gone && !asking {
                let focus = self.pages[&focused.1].focus.clone();
                window.defer(cx, move |window, cx| {
                    if !DialogState::is_open_in(window, cx) {
                        focus.focus(window, cx);
                    }
                });
            }
            self.focused = Some(focused);
        }
        self.shown = tabs
            .tree
            .parts()
            .map(|part| (part.id, part.active().clone()))
            .collect();
        let landing = self
            .drag
            .as_ref()
            .filter(|_| cx.has_active_drag())
            .and_then(|drag| self.drop_target(drag, window.mouse_position(), area, &layout, cx));
        self.tab_bounds.clear();
        let c = colours(cx);
        let parts = layout
            .parts
            .iter()
            .filter_map(|&(id, rect)| {
                Some(self.part(tabs.part(id)?, rect, area, &layout, window, cx))
            })
            .collect::<Vec<_>>();
        let dividers = layout
            .dividers
            .iter()
            .enumerate()
            .map(|(index, line)| self.divider(index, line, area, window, cx))
            .collect::<Vec<_>>();
        div()
            .id("parts")
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(c.background)
            .on_drag_move(cx.listener(Self::track_drag))
            .on_drop(cx.listener(Self::finish_drag))
            .child(self.pointer_events(cx))
            .children(parts)
            .children(dividers)
            .children(landing.map(|landing| {
                match landing {
                    Landing::Insert { mark, .. } => absolutely(mark, area)
                        .id("tab-insertion")
                        .test_support()
                        .role(Role::Label)
                        .aria_label("Insert tab")
                        .bg(c.text)
                        .into_any_element(),
                    Landing::Part {
                        bounds: rect,
                        label,
                        ..
                    } => {
                        let local = Rect {
                            x: rect.x - area.x,
                            y: rect.y - area.y,
                            ..rect
                        };
                        DropOutline::new("drop-outline", label, bounds(local)).into_any_element()
                    }
                }
            }))
            .children(self.tab_menu(&layout, cx))
            .into_any_element()
    }
}

fn absolutely(rect: Rect, area: Rect) -> Div {
    div()
        .absolute()
        .left(px(rect.x - area.x))
        .top(px(rect.y - area.y))
        .w(px(rect.width))
        .h(px(rect.height))
}

fn bounds(rect: Rect) -> Bounds<Pixels> {
    Bounds::new(
        point(px(rect.x), px(rect.y)),
        size(px(rect.width), px(rect.height)),
    )
}

fn extent(state: &AppState, window: &Window) -> Rect {
    let size = window.viewport_size();
    let x = if state.memory().show_list {
        list::WIDTH
    } else {
        0.
    };
    Rect {
        x,
        y: 0.,
        width: (f32::from(size.width) - x).max(0.),
        height: f32::from(size.height),
    }
}

fn activate_part(state: &mut AppState, id: PartId, cx: &mut Context<AppState>) {
    if state.tabs().active != id
        && let Some(part) = state.tabs().part(id)
    {
        state.select_tab(id, part.selected, cx);
    }
}

fn close_tab(state: &mut AppState, tab: &Tab, cx: &mut Context<AppState>) {
    if let Some((id, index)) = state.tabs().location(tab) {
        state.close_tab(id, index, cx);
    }
}

pub fn can_split(state: &AppState, id: PartId, axis: Axis, window: &Window) -> bool {
    state
        .tabs()
        .part(id)
        .is_some_and(|part| part.tabs.len() > 1)
        && state
            .tabs()
            .tree
            .layout(extent(state, window))
            .can_split(id, axis)
}

pub fn split_part(
    state: &mut AppState,
    id: PartId,
    axis: Axis,
    window: &Window,
    cx: &mut Context<AppState>,
) {
    if let Some(part) = state.tabs().part(id) {
        split_tab(state, id, &part.active().clone(), axis, window, cx);
    }
}

fn split_tab(
    state: &mut AppState,
    id: PartId,
    tab: &Tab,
    axis: Axis,
    window: &Window,
    cx: &mut Context<AppState>,
) {
    if can_split(state, id, axis, window)
        && state
            .tabs()
            .location(tab)
            .is_some_and(|(here, _)| here == id)
    {
        state.update_tabs(
            |tabs| {
                tabs.move_tab(tab.clone(), Place::Split(id, axis));
            },
            cx,
        );
    }
}
