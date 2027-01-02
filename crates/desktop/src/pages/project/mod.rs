//! The page for one project on all its machines.

mod items;
mod rows;
pub(super) mod settings;
mod words;

use self::items::{Groups, Item};
use super::{Caption, Page};
use essorun_blocks::{
    button::Button,
    list_row::Symbol,
    look::{Icon, TextStyle, colours, focus_border, text::Spacing},
    menu::MenuState,
    notice::Notice,
};
use essorun_desktop::{
    daemon::{Key, MAC_NOT_RUNNING},
    state::{AppState, Change},
    tabs::Place,
};
use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, FocusHandle, InteractiveElement, IntoElement,
    ListAlignment, ListOffset, ListState, MouseButton, ParentElement, Pixels, Render, Role,
    StatefulInteractiveElement, Styled, Subscription, TestSupportExt as _, Window, base, canvas,
    div, list, prelude::FluentBuilder as _, px,
};
use std::{cell::Cell, rc::Rc};

pub struct ProjectPage {
    state: Entity<AppState>,
    name: String,
    focus: FocusHandle,
    scroll: ListState,
    groups: Groups,
    items: Rc<Vec<Item>>,
    dirty: bool,
    pressed: bool,
    show_all: bool,
    show_archive: bool,
    settings: settings::Settings,
    menu: Entity<MenuState>,
    menu_key: Option<Key>,
    _updates: Subscription,
}

impl Page for ProjectPage {
    type Key = String;

    fn new(state: Entity<AppState>, name: String, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let updates = cx.subscribe(&state, |page, _, change, cx| {
            match change {
                Change::Catalogue => page.dirty = true,
                Change::Session(key)
                    if page
                        .state
                        .read(cx)
                        .session(key)
                        .is_some_and(|row| row.session.info.project == page.name) => {}
                Change::Time | Change::Operation(_) => {}
                _ => return,
            }
            cx.notify();
        });
        let settings = settings::Settings::new(&name, cx);
        Self {
            state,
            name,
            focus: cx.focus_handle().tab_stop(true),
            scroll: ListState::new(0, ListAlignment::Top, px(64.)),
            groups: Groups::default(),
            items: Rc::default(),
            dirty: true,
            pressed: false,
            show_all: false,
            show_archive: false,
            settings,
            menu: cx.new(|cx| MenuState::new(cx)),
            menu_key: None,
            _updates: updates,
        }
    }

    fn caption(name: &String, _: &AppState) -> Caption {
        Caption {
            title: name.clone(),
            symbol: Symbol::icon(Icon::Folder, "Project"),
        }
    }

    fn focus(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ProjectPage {
    fn refresh(&mut self, cx: &App) {
        let state = self.state.read(cx);
        self.groups = Groups::new(state.project_sessions(&self.name));
        let offline = state
            .machines()
            .iter()
            .filter(|machine| {
                !machine.connected
                    && machine
                        .projects
                        .iter()
                        .any(|project| project.name == self.name)
            })
            .map(|machine| machine.id.clone())
            .collect();
        let items = if self.unknown(state) {
            vec![Item::Header]
        } else {
            self.groups.items(self.show_all, self.show_archive, offline)
        };
        self.dirty = false;
        if *self.items == items {
            return;
        }

        // Keep measured rows and the scroll position when the catalogue changes.
        let old = &*self.items;
        let first = old.iter().zip(&items).take_while(|(a, b)| a == b).count();
        let tail = old[first..]
            .iter()
            .rev()
            .zip(items[first..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let top = self.scroll.logical_scroll_top();
        self.scroll
            .splice(first..old.len() - tail, items.len() - first - tail);
        if (first..old.len() - tail).contains(&top.item_ix)
            && let Some(item_ix) = items.iter().position(|item| item == &old[top.item_ix])
            && item_ix != first
        {
            self.scroll.scroll_to(ListOffset { item_ix, ..top });
        }
        self.items = Rc::new(items);
    }

    /// No machine that answered has this project, and another one may still have it.
    fn unknown(&self, state: &AppState) -> bool {
        let machines = state.machines();
        machines.iter().any(|machine| !machine.connected)
            && !machines
                .iter()
                .flat_map(|machine| &machine.projects)
                .any(|project| project.name == self.name)
    }

    fn header(&self, width: Pixels, owner: Entity<Self>, cx: &App) -> Div {
        let c = colours(cx);
        let state = self.state.read(cx);
        let machines: Vec<_> = state
            .machines()
            .iter()
            .filter(|machine| {
                machine
                    .projects
                    .iter()
                    .any(|project| project.name == self.name)
            })
            .map(|machine| machine.name.as_str())
            .collect();
        let summary = if self.unknown(state) {
            "Not connected yet.".into()
        } else {
            words::summary(&machines, self.groups.open.len(), self.groups.earlier.len())
        };
        let target = self.state.clone();
        let project = self.name.clone();
        let buttons = div()
            .flex()
            .flex_none()
            .gap(px(8.))
            .child(
                Button::new("project-settings", "Settings")
                    .width(px(92.))
                    .track_focus(&self.settings.open_button)
                    .on_click(move |_, window, cx| {
                        owner.update(cx, |page, cx| {
                            page.settings.open = true;
                            page.settings.back.focus(window, cx);
                            cx.notify();
                        });
                    }),
            )
            .child(
                Button::new("project-new-session", "New session")
                    .width(px(112.))
                    .main()
                    .on_click(move |_, _, cx| {
                        target.update(cx, |state, cx| {
                            state.new_tab_for(project.clone(), Place::Current, cx);
                        });
                    }),
            );
        let compact = width < px(520.);
        div()
            .w(width)
            .flex()
            .items_start()
            .pt(px(28.))
            .pb(px(27.))
            .min_w_0()
            .gap(px(12.))
            .when(compact, |d| d.flex_col())
            .child(
                div()
                    .min_w_0()
                    .flex_grow(1.)
                    .child(TextStyle::Title20.line(self.name.clone(), c.text))
                    .child(
                        TextStyle::Text13
                            .paragraph(summary, c.text_quiet, Spacing::Normal)
                            .mt(px(3.)),
                    ),
            )
            .child(buttons.mt(px(if compact { 0. } else { 4. })))
    }

    fn links(&self, more: usize, archive: usize, owner: Entity<Self>, cx: &App) -> Div {
        let show_archive = self.show_archive;
        let show_more = owner.clone();
        div()
            .flex()
            .flex_wrap()
            .gap(px(22.))
            .py(px(9.))
            .when(more > 0, |row| {
                row.child(
                    link(
                        "project-show-more",
                        format!("Show {more} more"),
                        Icon::Right,
                        None,
                        cx,
                    )
                    .on_click(move |_, window, cx| {
                        show_more.update(cx, |page, cx| {
                            page.show_all = true;
                            page.dirty = true;
                            page.focus.focus(window, cx);
                            cx.notify();
                        });
                    }),
                )
            })
            .when(archive > 0 || show_archive, |row| {
                let (label, icon, count) = if show_archive {
                    ("Back to sessions", Icon::List, None)
                } else {
                    ("Archive", Icon::Archive, Some(archive))
                };
                row.child(
                    link("project-archive", label.to_owned(), icon, count, cx)
                        .aria_expanded(show_archive)
                        .on_click(move |_, window, cx| {
                            owner.update(cx, |page, cx| {
                                page.show_archive = !page.show_archive;
                                page.dirty = true;
                                page.scroll.scroll_to(ListOffset {
                                    item_ix: 0,
                                    offset_in_item: px(0.),
                                });
                                page.focus.focus(window, cx);
                                cx.notify();
                            });
                        }),
                )
            })
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        self.pressed = false;
        if self.dirty {
            cx.notify();
        }
    }
}

impl Render for ProjectPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.settings.open {
            return self.settings(cx).into_any_element();
        }
        if self.dirty && !self.pressed {
            self.refresh(cx);
        }
        let items = self.items.clone();
        let owner = cx.entity();
        let width = Rc::new(Cell::new(px(0.)));
        let measure = width.clone();
        let c = colours(cx);
        let viewport = div()
            .id("project-page")
            .role(Role::Group)
            .aria_label(self.name.clone())
            .test_support()
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .capture_any_mouse_down(cx.listener(|page, event: &gpui_kit::MouseDownEvent, _, _| {
                if event.button == MouseButton::Left {
                    page.pressed = true;
                }
            }))
            .capture_any_mouse_up(cx.listener(|page, event: &gpui_kit::MouseUpEvent, _, cx| {
                if event.button == MouseButton::Left {
                    page.release(cx);
                }
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|page, _, _, cx| page.release(cx)),
            )
            .on_key_down(
                cx.listener(|page, event: &gpui_kit::KeyDownEvent, window, cx| {
                    if event.keystroke.modifiers.modified() {
                        return;
                    }
                    let step = (page.scroll.viewport_bounds().size.height - px(32.)).max(px(32.));
                    match event.keystroke.key.as_str() {
                        "pageup" => page.scroll.scroll_by(-step),
                        "pagedown" => page.scroll.scroll_by(step),
                        "home" => page.scroll.scroll_to(ListOffset {
                            item_ix: 0,
                            offset_in_item: px(0.),
                        }),
                        "end" => page.scroll.scroll_to_end(),
                        "up" => page.scroll.scroll_by(px(-32.)),
                        "down" => page.scroll.scroll_by(px(32.)),
                        _ => return,
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(
                canvas(
                    move |bounds, _, _| measure.set((bounds.size.width - px(48.)).max(px(0.))),
                    |_, (), _, _| {},
                )
                .absolute()
                .w_full()
                .h_0(),
            )
            .child(
                list(self.scroll.clone(), move |index, _, cx| {
                    let width = width.get();
                    let page = owner.read(cx);
                    match &items[index] {
                        Item::Header => page.header(width, owner.clone(), cx).into_any_element(),
                        Item::Offline(id) => {
                            let state = page.state.read(cx);
                            let Some(machine) = state.machine(id) else {
                                return div().into_any_element();
                            };
                            let local = machine.not_running();
                            let title = if local {
                                MAC_NOT_RUNNING.into()
                            } else {
                                format!("{} is not answering.", machine.name)
                            };
                            let state = page.state.clone();
                            let id = id.clone();
                            div()
                                .child(Notice::new(
                                    "project-offline",
                                    title,
                                    "You can still read its sessions.",
                                ))
                                .when(local, |row| {
                                    row.child(
                                        Button::new("project-reconnect", "Try again").on_click(
                                            move |_, _, cx| {
                                                state.update(cx, |state, cx| {
                                                    state.try_again(&id, cx)
                                                });
                                            },
                                        ),
                                    )
                                })
                                .into_any_element()
                        }
                        Item::Open => section("Open", width, 0., cx).into_any_element(),
                        Item::Earlier => section("Earlier", width, 23., cx).into_any_element(),
                        Item::Archive => section("Archive", width, 0., cx).into_any_element(),
                        Item::Empty(message) => TextStyle::Text13
                            .line(*message, c.text_quiet)
                            .id("project-empty")
                            .role(Role::Label)
                            .aria_label(*message)
                            .test_support()
                            .py(px(8.))
                            .into_any_element(),
                        Item::Session(key) => page.row(key, width, owner.clone(), cx),
                        Item::Links { more, archive } => page
                            .links(*more, *archive, owner.clone(), cx)
                            .into_any_element(),
                    }
                })
                .size_full()
                .px(px(24.))
                .pb(px(12.)),
            );
        base::Scrollbar::bind_scroll_parent(
            viewport,
            Rc::new(self.scroll.clone()),
            base::ScrollbarAxis::Vertical,
        )
        .children(self.session_menu(cx))
        .into_any_element()
    }
}

fn section(name: &'static str, width: Pixels, top: f32, cx: &App) -> impl IntoElement {
    let c = colours(cx);
    div()
        .id(name)
        .role(Role::Heading)
        .aria_label(name)
        .test_support()
        .w(width)
        .pt(px(top))
        .child(TextStyle::Text13Strong.line(name, c.text).mb(px(7.)))
        .child(div().h(px(1.)).bg(c.line))
}

fn link(
    id: &'static str,
    label: String,
    icon: Icon,
    count: Option<usize>,
    cx: &App,
) -> base::Button {
    let c = colours(cx);
    let name = count.map_or_else(|| label.clone(), |n| format!("{label} {n}"));
    let button = base::Button::new(id)
        .accessibility_label(name)
        .h(px(24.))
        .gap(px(6.))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(move |style| style.bg(c.selected))
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .w(px(if icon == Icon::Right { 10. } else { 16. }))
                .child(icon.at(14., c.text_quiet)),
        )
        .child(TextStyle::Text12.line(label, c.text));
    let button = if let Some(count) = count {
        button.child(TextStyle::Text12.line(count.to_string(), c.text_faint))
    } else {
        button
    };
    focus_border(button, c.text)
}

#[cfg(all(test, feature = "example"))]
mod tests;
