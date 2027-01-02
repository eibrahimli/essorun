//! Menus attached to a control or opened at the pointer.

use crate::look::{Colours, Icon, TextStyle, TextTooltip, Theme, colours, focus_border};
use gpui::base::FocusTrapElement as _;
use gpui::{
    Anchor, App, Bounds, ClickEvent, Context, Div, ElementId, Entity, FocusHandle, Global,
    InteractiveElement, IntoElement, KeyBinding, KeyDownEvent, NoAction, ParentElement, Pixels,
    Point, RenderOnce, Role, ScrollHandle, SharedString, StatefulInteractiveElement, Styled,
    TestSupportExt as _, Toggled, Window, base, deferred, div, point, prelude::FluentBuilder as _,
    px,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

type Click = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
const WINDOW_MARGIN: Pixels = px(8.);

struct MenuKeys;
impl Global for MenuKeys {}

/// A command or a choice, with room for an icon, a second line or a quiet note.
#[derive(Clone, IntoElement)]
pub struct MenuRow {
    id: ElementId,
    label: SharedString,
    detail: Option<SharedString>,
    note: Option<SharedString>,
    explanation: Option<SharedString>,
    free: bool,
    icon: Option<(Icon, f32)>,
    checked: Option<bool>,
    roomy: bool,
    disabled: bool,
    highlighted: bool,
    click: Option<Click>,
}

impl MenuRow {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            detail: None,
            note: None,
            explanation: None,
            free: false,
            icon: None,
            checked: None,
            roomy: false,
            disabled: false,
            highlighted: false,
            click: None,
        }
    }

    pub fn detail(mut self, text: impl Into<SharedString>) -> Self {
        self.detail = Some(text.into());
        self
    }

    pub fn note(mut self, text: impl Into<SharedString>) -> Self {
        self.note = Some(text.into());
        self
    }

    /// Shows a short text while the mouse is over the row.
    pub fn explanation(mut self, text: impl Into<SharedString>) -> Self {
        self.explanation = Some(text.into());
        self
    }

    /// Full access is yellow. Nothing else uses this.
    pub fn full_access(mut self) -> Self {
        self.free = true;
        self
    }

    pub fn icon(mut self, icon: Icon, size: f32) -> Self {
        self.icon = Some((icon, size));
        self
    }

    /// Uses the 34-point single-line row.
    pub fn roomy(mut self) -> Self {
        self.roomy = true;
        self
    }

    /// Gives a choice a checked or unchecked state for the screen reader.
    pub fn selected(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Shows the drawn hover fill in a still example.
    pub fn highlighted(mut self, highlighted: bool) -> Self {
        self.highlighted = highlighted;
        self
    }

    pub fn on_click(
        mut self,
        click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.click = Some(Rc::new(click));
        self
    }

    fn button(
        self,
        focus: Option<&FocusHandle>,
        menu: Option<Entity<MenuState>>,
        c: Colours,
    ) -> base::Button {
        let checked = self.checked == Some(true);
        let text = if self.disabled {
            c.text_faint
        } else if self.free {
            c.needs_you_text
        } else {
            c.text
        };
        let quiet = if self.disabled {
            c.text_faint
        } else {
            c.text_quiet
        };
        let (height, style) = if self.detail.is_some() {
            (42., TextStyle::Text12Medium)
        } else {
            (if self.roomy { 34. } else { 28. }, TextStyle::Text12)
        };
        let texts = [&self.detail, &self.note, &self.explanation];
        let accessible = texts.into_iter().flatten().next().cloned();
        let words = div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .flex_1()
            .min_w_0()
            .child(style.line(self.label.clone(), text))
            .when_some(self.detail, |words, detail| {
                words.child(TextStyle::Text11.line(detail, quiet))
            });

        base::Button::new(self.id)
            .role(if self.checked.is_some() {
                Role::MenuItemCheckBox
            } else {
                Role::MenuItem
            })
            .accessibility_label(self.label)
            .when_some(accessible, |button, description| {
                button.aria_description(description)
            })
            .when_some(self.checked, |button, checked| {
                button.aria_toggled(if checked {
                    Toggled::True
                } else {
                    Toggled::False
                })
            })
            .when_some(self.explanation, |button, text| {
                button.tooltip(move |_, cx| TextTooltip::view(text.clone(), cx))
            })
            .disabled(self.disabled)
            .focusable(focus.is_some() || self.click.is_some())
            .when_some(focus, |button, focus| button.track_focus(focus))
            .w_full()
            .h(px(height))
            .flex_none()
            .pl(px(if self.icon.is_some() { 9. } else { 11. }))
            .pr(px(11.))
            .gap(px(if self.icon.is_some() { 10. } else { 8. }))
            .justify_start()
            .rounded(px(6.))
            .border_1()
            .border_color(c.text.opacity(0.))
            .when(checked || self.highlighted, |button| button.bg(c.selected))
            .when(!self.disabled, |button| {
                focus_border(
                    button.cursor_pointer().hover(|style| style.bg(c.selected)),
                    c.text,
                )
            })
            .when_some(self.icon, |button, (icon, size)| {
                button.child(
                    div()
                        .id("menu-icon")
                        .test_support()
                        .flex()
                        .flex_none()
                        .justify_center()
                        .w(px(size.max(14.)))
                        .child(icon.at(size, text).flex_none()),
                )
            })
            .child(words)
            .when_some(self.note, |button, note| {
                button.child(
                    TextStyle::Text11
                        .line(note, c.text_faint)
                        .max_w(gpui::relative(0.5)),
                )
            })
            .when(checked, |button| {
                button.child(Icon::Check.at(14., text).flex_none())
            })
            .when(menu.is_some() || self.click.is_some(), |button| {
                button.on_click(move |event, window, cx| {
                    if let Some(menu) = &menu {
                        menu.update(cx, |state, cx| state.close(window, cx));
                    }
                    if let Some(click) = &self.click {
                        click(event, window, cx);
                    }
                })
            })
    }
}

impl RenderOnce for MenuRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        self.button(None, None, colours(cx))
    }
}

enum Entry {
    Row(MenuRow),
    Heading(SharedString),
    Divider,
}

/// A named menu with an explicit width and any number of groups.
#[derive(IntoElement)]
pub struct Menu {
    id: ElementId,
    label: SharedString,
    width: Pixels,
    entries: Vec<Entry>,
}

impl Menu {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, width: Pixels) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            width,
            entries: Vec::new(),
        }
    }

    pub fn row(mut self, row: MenuRow) -> Self {
        self.entries.push(Entry::Row(row));
        self
    }

    pub fn heading(mut self, heading: impl Into<SharedString>) -> Self {
        self.entries.push(Entry::Heading(heading.into()));
        self
    }

    pub fn divider(mut self) -> Self {
        self.entries.push(Entry::Divider);
        self
    }

    /// Draws this menu above the page while the caller's state is open.
    pub fn overlay(self, state: &Entity<MenuState>) -> MenuOverlay {
        MenuOverlay {
            menu: self,
            state: state.clone(),
        }
    }

    fn panel(
        self,
        cx: &App,
        live: Option<&LiveMenu>,
        limit: Option<gpui::Size<Pixels>>,
    ) -> base::ObservedElement<gpui::Stateful<Div>> {
        let c = colours(cx);
        let mut after_divider = false;
        let mut items = live.into_iter().flat_map(|live| &live.items).peekable();
        let entries = self.entries.into_iter().enumerate().map(|(index, entry)| {
            let below_line = std::mem::replace(&mut after_divider, matches!(entry, Entry::Divider));
            match entry {
                Entry::Heading(heading) => div()
                    .id(("menu-heading", index))
                    .role(Role::Heading)
                    .aria_label(heading.clone())
                    .flex_none()
                    .px(px(12.))
                    .pt(px(if below_line { 1. } else { 6. }))
                    .h(px(if below_line { 17. } else { 26. }))
                    .child(TextStyle::Text11.line(heading, c.text_faint))
                    .into_any_element(),
                Entry::Divider => div()
                    .flex_none()
                    .px(px(6.))
                    .py(px(4.))
                    .child(div().h(px(1.)).bg(c.line))
                    .into_any_element(),
                Entry::Row(row) => {
                    let two_lines = row.detail.is_some();
                    let focus = items
                        .next_if(|item| item.index == index)
                        .map(|item| &item.focus);
                    div()
                        .flex_none()
                        .when(two_lines, |row| row.pb(px(2.)))
                        .child(row.button(focus, live.map(|live| live.state.clone()), c))
                        .into_any_element()
                }
            }
        });
        let fill = match c.theme {
            Theme::Dark => c.raised,
            Theme::Light => c.background,
        };
        div()
            .id(self.id)
            .test_support()
            .role(Role::Menu)
            .aria_label(self.label)
            .w(self.width)
            .when_some(limit, |panel, limit| {
                panel.max_w(limit.width).max_h(limit.height)
            })
            .flex()
            .flex_col()
            .p(px(5.))
            .rounded(px(10.))
            .border_1()
            .border_color(c.line)
            .bg(fill)
            .child(
                div()
                    .id("menu-items")
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .when_some(live, |rows, live| {
                        rows.overflow_y_scroll().track_scroll(&live.scroll)
                    })
                    .children(entries),
            )
    }
}

impl RenderOnce for Menu {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        self.panel(cx, None, None)
    }
}

/// The edge of the button used to line up a menu.
#[derive(Clone, Copy)]
pub enum MenuSide {
    Left,
    Right,
}

#[derive(Clone, Copy)]
enum Position {
    Below(MenuSide, Pixels),
    At(Point<Pixels>),
}

#[derive(Default)]
struct Search {
    prefix: String,
    last_key: Option<Instant>,
}

struct LiveItem {
    index: usize,
    focus: FocusHandle,
    name: String,
    selected: bool,
}

struct LiveMenu {
    state: Entity<MenuState>,
    items: Vec<LiveItem>,
    scroll: ScrollHandle,
    search: Rc<RefCell<Search>>,
}

/// The open position and keyboard focus of a menu.
pub struct MenuState {
    position: Option<Position>,
    before: Option<FocusHandle>,
    host: FocusHandle,
    focus: HashMap<ElementId, FocusHandle>,
    scroll: ScrollHandle,
    search: Rc<RefCell<Search>>,
    anchor: Rc<Cell<Bounds<Pixels>>>,
}

impl MenuState {
    pub fn new(cx: &mut App) -> Self {
        if !cx.has_global::<MenuKeys>() {
            cx.bind_keys([
                KeyBinding::new("tab", NoAction, Some("EssorunMenu")),
                KeyBinding::new("shift-tab", NoAction, Some("EssorunMenu")),
            ]);
            cx.set_global(MenuKeys);
        }
        Self {
            position: None,
            before: None,
            host: cx.focus_handle(),
            focus: HashMap::new(),
            scroll: ScrollHandle::new(),
            search: Rc::default(),
            anchor: Rc::default(),
        }
    }

    /// Measures any block used as the anchor for `open_below`.
    pub fn anchor(&self, trigger: impl IntoElement) -> Div {
        let bounds = self.anchor.clone();
        div()
            .child(trigger)
            .on_children_prepainted(move |children, _, _| {
                if let Some(trigger) = children.first() {
                    bounds.set(*trigger);
                }
            })
    }

    pub fn is_open(&self) -> bool {
        self.position.is_some()
    }

    /// Opens below the measured anchor, with the given gap.
    pub fn open_below(
        &mut self,
        side: MenuSide,
        gap: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open(Position::Below(side, gap), window, cx);
    }

    /// Opens at a point in window coordinates.
    pub fn open_at(&mut self, point: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.open(Position::At(point), window, cx);
    }

    fn open(&mut self, position: Position, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_open() {
            self.before = window.focused(cx);
            self.host.focus(window, cx);
        }
        self.position = Some(position);
        self.scroll.set_offset(point(px(0.), px(0.)));
        *self.search.borrow_mut() = Search::default();
        window.refresh();
        cx.notify();
    }

    /// Dismisses the menu and gives focus back to its previous control.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(true, window, cx);
    }

    fn dismiss(&mut self, restore_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.position.take().is_none() {
            return;
        }
        let before = self.before.take();
        self.focus.clear();
        if restore_focus {
            if let Some(before) = before {
                before.focus(window, cx);
            } else {
                window.blur(cx);
            }
        }
        window.refresh();
        cx.notify();
    }

    fn items(&mut self, menu: &Menu, cx: &App) -> Vec<LiveItem> {
        let mut old = std::mem::take(&mut self.focus);
        menu.entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                let Entry::Row(row) = entry else { return None };
                if row.disabled {
                    return None;
                }
                let focus = old.remove(&row.id).unwrap_or_else(|| cx.focus_handle());
                self.focus.insert(row.id.clone(), focus.clone());
                Some(LiveItem {
                    index,
                    focus,
                    name: row.label.to_lowercase(),
                    selected: row.checked == Some(true),
                })
            })
            .collect()
    }
}

impl LiveMenu {
    fn key(&self, event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
        let key = &event.keystroke;
        if key.modifiers.control || key.modifiers.platform || key.modifiers.alt {
            return;
        }
        let length = self.items.len();
        if length == 0 {
            return;
        }
        let current = self
            .items
            .iter()
            .position(|item| item.focus.is_focused(window));
        let next = match (key.key.as_str(), key.modifiers.shift) {
            ("up", _) | ("tab", true) => {
                Some(current.map_or(length - 1, |i| (i + length - 1) % length))
            }
            ("down", _) | ("tab", false) => Some(current.map_or(0, |i| (i + 1) % length)),
            ("home", _) => Some(0),
            ("end", _) => Some(length - 1),
            _ => {
                let letter = key.key_char.as_deref().unwrap_or(&key.key);
                let mut chars = letter.chars();
                if !chars.next().is_some_and(char::is_alphanumeric) || chars.next().is_some() {
                    return;
                }
                self.find(
                    &letter.to_lowercase(),
                    current,
                    cx.background_executor().now(),
                )
            }
        };
        if let Some(next) = next {
            let item = &self.items[next];
            self.scroll.scroll_to_item(item.index);
            item.focus.focus(window, cx);
            window.refresh();
        }
        cx.stop_propagation();
    }

    fn find(&self, letter: &str, current: Option<usize>, now: Instant) -> Option<usize> {
        let mut search = self.search.borrow_mut();
        if search
            .last_key
            .is_none_or(|last| now - last >= Duration::from_millis(700))
        {
            search.prefix.clear();
        }
        search.last_key = Some(now);
        search.prefix.push_str(letter);
        let start = current.unwrap_or(self.items.len() - 1);
        let scan = |prefix: &str, offset: usize| {
            (offset..offset + self.items.len())
                .map(|i| (start + i) % self.items.len())
                .find(|&i| self.items[i].name.starts_with(prefix))
        };
        if search.prefix == letter {
            return scan(letter, 1);
        }
        scan(&search.prefix, 0).or_else(|| {
            search.prefix = letter.into();
            scan(letter, 1)
        })
    }
}

/// A live menu drawn above its page.
#[derive(IntoElement)]
pub struct MenuOverlay {
    menu: Menu,
    state: Entity<MenuState>,
}

impl RenderOnce for MenuOverlay {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = self.state;
        let active = state.read(cx);
        let Some(position) = active.position else {
            return div().absolute().size_0().into_any_element();
        };
        if window.focused(cx).is_some_and(|focus| {
            focus != active.host && !active.focus.values().any(|row| *row == focus)
        }) {
            state.update(cx, |menu, cx| menu.dismiss(false, window, cx));
            return div().absolute().size_0().into_any_element();
        }
        let initial = active.focus.is_empty();
        let host = active.host.clone();
        let scroll = active.scroll.clone();
        let search = active.search.clone();
        let anchor = active.anchor.get();
        let items = state.update(cx, |menu, cx| menu.items(&self.menu, cx));
        if !items.iter().any(|item| item.focus.is_focused(window)) {
            let item = initial
                .then(|| items.iter().find(|item| item.selected))
                .flatten()
                .or_else(|| items.first());
            if let Some(item) = item {
                scroll.scroll_to_item(item.index);
                item.focus.focus(window, cx);
            } else {
                host.focus(window, cx);
            }
        }

        let size = window.viewport_size();
        let limit = size.map(|length| (length - WINDOW_MARGIN * 2.).max(px(12.)));
        let live = LiveMenu {
            items,
            state: state.clone(),
            scroll,
            search,
        };
        let cancel = state.clone();
        let id = self.menu.id.clone();
        let content = self
            .menu
            .panel(cx, Some(&live), Some(limit))
            .occlude()
            .tab_group()
            .key_context("PopoverContent EssorunMenu")
            .on_key_down(move |event, window, cx| live.key(event, window, cx))
            .on_action(move |_: &base::actions::Cancel, window, cx| {
                cx.stop_propagation();
                cancel.update(cx, |menu, cx| menu.close(window, cx));
            })
            .focus_trap(id, &host);
        let popup = match position {
            Position::Below(side, gap) => base::Positioner::side(anchor)
                .placement(base::Placement::Bottom)
                .align(match side {
                    MenuSide::Left => base::Align::Start,
                    MenuSide::Right => base::Align::End,
                })
                .offset(gap),
            Position::At(point) => base::Positioner::corner(Anchor::TopLeft, point),
        }
        .margin(WINDOW_MARGIN)
        .child(content);
        let backdrop = base::Positioner::corner(Anchor::TopLeft, point(px(0.), px(0.)))
            .margin(px(0.))
            .child(
                div()
                    .w(size.width)
                    .h(size.height)
                    .occlude()
                    .on_any_mouse_down(move |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                        state.update(cx, |menu, cx| menu.close(window, cx));
                    }),
            );
        deferred(div().absolute().size_0().child(backdrop).child(popup))
            .with_priority(base::layer_priority(base::POPUP_PRIORITY))
            .into_any_element()
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{
        button::Button,
        dialog::{Dialog, DialogButton, DialogState, DialogWidth},
        testing::Hidden,
    };
    use gpui::{
        AppContext as _, Keystroke, MouseButton, Render, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    struct Menus {
        state: Entity<MenuState>,
        context: bool,
        many_rows: bool,
        alpha_enabled: bool,
        all_removed: bool,
        dialog: Option<Entity<DialogState>>,
        outside: Rc<Cell<usize>>,
        chosen: Rc<Cell<Option<&'static str>>>,
    }

    impl Render for Menus {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let choose = |id| {
                let chosen = self.chosen.clone();
                move |_: &ClickEvent, _: &mut Window, _: &mut App| chosen.set(Some(id))
            };
            let mut menu = Menu::new("menu", "Model and reasoning", px(264.)).heading("Model");
            if !self.all_removed {
                menu = menu
                    .row(MenuRow::new("first", "First"))
                    .row(
                        MenuRow::new("blocked", "Unavailable")
                            .disabled(true)
                            .on_click(choose("blocked")),
                    )
                    .row(
                        MenuRow::new("alpha", "Alpha")
                            .icon(Icon::Folder, 14.)
                            .selected(true)
                            .disabled(!self.alpha_enabled)
                            .on_click(choose("alpha")),
                    )
                    .row(MenuRow::new("alpine", "Alpine").on_click(choose("alpine")))
                    .divider()
                    .row(
                        MenuRow::new("brief", "Brief")
                            .roomy()
                            .note("Default")
                            .on_click(choose("brief")),
                    )
                    .row(
                        MenuRow::new("careful", "Careful")
                            .detail("Read twice")
                            .on_click(choose("careful")),
                    );
            }
            if self.many_rows {
                for index in 0..14_usize {
                    menu = menu.row(MenuRow::new(("extra", index), format!("Extra {index}")));
                }
                menu = menu.row(MenuRow::new("last", "Last").on_click(choose("last")));
            }
            let state = self.state.clone();
            let open = state.read(cx).is_open();
            let button = Button::new("trigger", "Choose")
                .small()
                .width(px(100.))
                .open(open);
            let trigger = if self.context {
                let pointer = state.clone();
                div()
                    .id("context-target")
                    .child(button)
                    .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                        pointer.update(cx, |state, cx| state.open_at(event.position, window, cx));
                    })
                    .on_key_down({
                        let state = state.clone();
                        move |event, window, cx| {
                            if event.keystroke.key == "f10" && event.keystroke.modifiers.shift {
                                state.update(cx, |state, cx| {
                                    state.open_below(MenuSide::Left, px(6.), window, cx)
                                });
                            }
                        }
                    })
            } else {
                div().id("attached-target").child(button.on_click({
                    let state = state.clone();
                    move |_, window, cx| {
                        state.update(cx, |state, cx| {
                            state.open_below(MenuSide::Right, px(6.), window, cx)
                        });
                    }
                }))
            };
            let outside = self.outside.clone();
            div()
                .size_full()
                .id("page")
                .tab_group()
                .child(
                    div()
                        .absolute()
                        .left(px(200.))
                        .top(px(20.))
                        .child(state.read(cx).anchor(trigger)),
                )
                .child(
                    div().absolute().top_0().left_0().child(
                        Button::new("outside", "Other page action")
                            .small()
                            .on_click(move |_, _, _| outside.set(outside.get() + 1)),
                    ),
                )
                .child(menu.overlay(&state))
                .when_some(self.dialog.as_ref(), |page, state| {
                    page.child(
                        Dialog::new("dialog", "A question", DialogWidth::Compact)
                            .button(DialogButton::new("cancel", "Cancel").main().cancel())
                            .overlay(state),
                    )
                })
        }
    }

    #[test]
    fn attached_menu_matches_row_geometry_and_uses_names_and_keyboard_navigation() {
        let chosen = Rc::new(Cell::new(None));
        let outside = Rc::new(Cell::new(0));
        let mut hidden = Hidden::layout(Theme::Dark, 360., 420., |_, cx| {
            let state = cx.new(|cx| MenuState::new(cx));
            cx.new(|_| Menus {
                state,
                context: false,
                many_rows: false,
                alpha_enabled: true,
                all_removed: false,
                dialog: None,
                outside: outside.clone(),
                chosen: chosen.clone(),
            })
            .into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            window.press("tab", cx);
            window.press("space", cx);
            let menu = window.find_by_label("Model and reasoning");
            assert_eq!(menu.role(), Some(Role::Menu));
            assert_eq!(menu.bounds().origin, point(px(36.), px(50.)));
            assert_eq!(menu.bounds().size, size(px(264.), px(237.)));
            let alpha = window.find_by_label("Alpha");
            assert_eq!(alpha.role(), Some(Role::MenuItemCheckBox));
            assert_eq!(alpha.checked(), Some(true));
            assert_eq!(alpha.bounds().origin, point(px(42.), px(138.)));
            assert_eq!(alpha.bounds().size, size(px(252.), px(28.)));
            assert_eq!(alpha.focused(), Some(true));
            assert_eq!(window.find("menu-icon").bounds().origin.x, px(52.));
            let brief = window.find_by_label("Brief");
            assert_eq!(brief.role(), Some(Role::MenuItem));
            assert_eq!(brief.description(), Some("Default"));
            assert_eq!(brief.bounds().size.height, px(34.));
            assert_eq!(
                window.find_by_label("Careful").bounds().size.height,
                px(42.)
            );
            assert_eq!(window.find_by_label("Unavailable").disabled(), Some(true));
            window.click("blocked", cx);
            assert_eq!(chosen.get(), None);
            window.press("down", cx);
            assert_eq!(window.find_by_label("Alpine").focused(), Some(true));
            window.press("end", cx);
            assert_eq!(window.find_by_label("Careful").focused(), Some(true));
            window.press("home", cx);
            window.press("a", cx);
            window.press("l", cx);
            window.press("p", cx);
            window.press("i", cx);
            assert_eq!(window.find_by_label("Alpine").focused(), Some(true));
            window.press("up", cx);
            assert_eq!(window.find_by_label("Alpha").focused(), Some(true));
            window.press("enter", cx);
            assert_eq!(chosen.get(), Some("alpha"));
            assert!(window.try_find("menu").is_none());
            assert_eq!(window.find_by_label("Choose").focused(), Some(true));

            window.click("trigger", cx);
            window.click("brief", cx);
            assert_eq!(chosen.get(), Some("brief"));
            assert!(window.try_find("menu").is_none());
            window.click("trigger", cx);
            window.press("escape", cx);
            assert!(window.try_find("menu").is_none());
            window.click("trigger", cx);
            window.click("outside", cx);
            assert!(window.try_find("menu").is_none());
            assert_eq!(window.find_by_label("Choose").focused(), Some(true));
            assert_eq!(outside.get(), 0);
            window.click("outside", cx);
            assert_eq!(outside.get(), 1);
        });
    }

    #[test]
    fn focus_returns_to_the_menu_when_a_row_is_disabled_or_removed() {
        let mut page = None;
        let mut hidden = Hidden::layout(Theme::Dark, 360., 420., |_, cx| {
            let state = cx.new(|cx| MenuState::new(cx));
            let view = cx.new(|_| Menus {
                state,
                context: false,
                many_rows: false,
                alpha_enabled: true,
                all_removed: false,
                dialog: None,
                outside: Rc::default(),
                chosen: Rc::default(),
            });
            page = Some(view.clone());
            view.into()
        });
        let page = page.unwrap();
        hidden.update(|window, cx| {
            window.click("trigger", cx);
            assert_eq!(window.find_by_label("Alpha").focused(), Some(true));
            page.update(cx, |page, cx| {
                page.alpha_enabled = false;
                cx.notify();
            });
        });
        hidden.update(|window, cx| {
            assert_eq!(window.find_by_label("First").focused(), Some(true));
            window.press("down", cx);
            assert_eq!(window.find_by_label("Alpine").focused(), Some(true));
            page.update(cx, |page, cx| {
                page.all_removed = true;
                cx.notify();
            });
        });
        hidden.update(|window, cx| {
            window.press("escape", cx);
            assert!(window.try_find("menu").is_none());
            assert_eq!(window.find_by_label("Choose").focused(), Some(true));
        });
    }

    #[test]
    fn the_first_key_can_move_from_the_selected_row_before_the_menu_is_drawn() {
        let mut hidden = Hidden::layout(Theme::Dark, 360., 420., |_, cx| {
            let state = cx.new(|cx| MenuState::new(cx));
            cx.new(|_| Menus {
                state,
                context: false,
                many_rows: false,
                alpha_enabled: true,
                all_removed: false,
                dialog: None,
                outside: Rc::default(),
                chosen: Rc::default(),
            })
            .into()
        });
        hidden.update(|window, cx| {
            use gpui::{InputEvent as _, KeyDownEvent, KeyUpEvent};

            window.press("tab", cx);
            let space = Keystroke::parse("space").unwrap();
            window.dispatch_event(
                KeyDownEvent {
                    keystroke: space.clone(),
                    is_held: false,
                    prefer_character_input: false,
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(KeyUpEvent { keystroke: space }.to_platform_input(), cx);
            window.dispatch_keystroke(Keystroke::parse("down").unwrap(), cx);
            window.render_frame(cx);
            assert_eq!(window.find_by_label("Alpine").focused(), Some(true));
        });
    }

    #[test]
    fn an_opening_dialog_keeps_focus_when_it_dismisses_a_menu() {
        let mut dialog = None;
        let mut hidden = Hidden::layout(Theme::Dark, 500., 420., |_, cx| {
            let state = cx.new(|cx| MenuState::new(cx));
            dialog = Some(cx.new(|cx| DialogState::new(cx)));
            cx.new(|_| Menus {
                state,
                context: false,
                many_rows: false,
                alpha_enabled: true,
                all_removed: false,
                dialog: dialog.clone(),
                outside: Rc::default(),
                chosen: Rc::default(),
            })
            .into()
        });
        hidden.update(|window, cx| {
            window.click("trigger", cx);
            assert_eq!(window.find("alpha").focused(), Some(true));
            dialog
                .unwrap()
                .update(cx, |dialog, cx| dialog.open(window, cx));
        });
        hidden.cx.advance_clock(Duration::from_millis(300));
        hidden.update(|window, cx| {
            assert!(window.try_find("menu").is_none());
            assert_eq!(window.find("cancel").focused(), Some(true));
            window.press("tab", cx);
            assert_eq!(window.find("cancel").focused(), Some(true));
            window.press("escape", cx);
            assert!(window.try_find("dialog").is_none());
        });
    }

    #[test]
    fn context_menu_uses_the_pointer_and_scrolls_the_focused_row_into_view() {
        let chosen = Rc::new(Cell::new(None));
        let mut hidden = Hidden::layout(Theme::Light, 580., 175., |_, cx| {
            let state = cx.new(|cx| MenuState::new(cx));
            cx.new(|_| Menus {
                state,
                context: true,
                many_rows: true,
                alpha_enabled: true,
                all_removed: false,
                dialog: None,
                outside: Rc::default(),
                chosen: chosen.clone(),
            })
            .into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            window.press("tab", cx);
            window.right_click("trigger", cx);
            let menu = window.find("menu").bounds();
            assert_eq!(menu.left(), px(250.));
            assert!(menu.right() <= px(572.));
            assert!(menu.top() >= px(8.) && menu.bottom() <= px(167.));
            assert_eq!(menu.size.height, px(159.));
            window.press("end", cx);
            let last = window.find_by_label("Last");
            assert_eq!(last.focused(), Some(true));
            assert!(last.bounds().top() >= menu.top() && last.bounds().bottom() <= menu.bottom());
            window.press("tab", cx);
            assert_eq!(window.find_by_label("First").focused(), Some(true));
            window.press("shift-tab", cx);
            assert_eq!(window.find_by_label("Last").focused(), Some(true));
            window.click("last", cx);
            assert_eq!(chosen.get(), Some("last"));
            assert_eq!(window.find_by_label("Choose").focused(), Some(true));
            window.press("shift-f10", cx);
            assert_eq!(window.find("menu").bounds().left(), px(200.));
            window.press("escape", cx);
            assert!(window.try_find("menu").is_none());
        });
    }
}
