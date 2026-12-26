//! The main window: the list on the left, tabs in parts that can be split, and
//! conversations.

mod blocks;
mod conversation;
mod drag;
mod part;
mod sessions;
mod sidebar;
mod speed;
mod story;
mod tabs;
#[cfg(test)]
mod tests;

use crate::look::colours;
use crate::terminal::Start;
use conversation::Conversation;
use drag::Dragged;
use gpui_kit::{
    App, AppContext as _, Axis, Context, Entity, FocusHandle, IntoElement, ParentElement, Render,
    StyleRefinement, Styled, Window,
    base::{
        Placement,
        dock::{
            AnyDrag, DockArea, DockEvent, DockLayout, DockPlacement, DropTarget, InsertTarget,
            NodeId, PaneNode, PaneRef, Panel, PanelId, PanelView,
        },
    },
    div,
    prelude::*,
    px,
};
use part::{SessionPart, TerminalPart, Wish};
use sessions::{INVOICES, LOGIN, PAGES, SESSIONS, STYLES, Session, TRANSLATE};
use sidebar::{Choice, Sidebar};
use speed::{Measured, Meter};
use std::{rc::Rc, sync::Arc};
use tabs::{Tabs, session_part};

pub fn init(_: &mut App) {}

/// What the main window shows. Nothing in it is real.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Example {
    pub parts: usize,
    /// Without a number, each conversation is the one of the drawing.
    pub entries: Option<usize>,
    /// The agent in each part writes all the time.
    pub writing: bool,
}

impl Default for Example {
    fn default() -> Self {
        Self {
            parts: 1,
            entries: None,
            writing: false,
        }
    }
}

pub struct MainWindow {
    example: Example,
    list: Entity<Sidebar>,
    dock: Entity<DockArea>,
    /// The session that the user worked in last.
    current: Option<usize>,
    next_id: usize,
    /// What the button Terminal starts.
    start: Start,
    focus: FocusHandle,
    meter: Meter,
}

impl MainWindow {
    pub fn new(example: Example, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let list = cx.new(|_| Sidebar::new());
        let tabs = Rc::new(Tabs {
            main: cx.weak_entity(),
        });
        let dock = cx.new(|cx| DockArea::new("parts", None, window, cx).with_renderer(tabs));
        cx.subscribe_in(&list, window, |main, _, choice, window, cx| match choice {
            Choice::Session(session) => main.open(*session, None, window, cx),
            Choice::NewSession => main.new_session(None, window, cx),
        })
        .detach();
        cx.subscribe_in(&dock, window, Self::on_dock).detach();
        let focus = cx.focus_handle();
        focus.focus(window, cx);

        let mut main = Self {
            example,
            list,
            dock,
            current: None,
            next_id: SESSIONS.len(),
            start: Start::default(),
            focus,
            meter: Meter::default(),
        };
        let layout = main.layout(window, cx);
        main.dock
            .update(cx, |dock, cx| dock.set_center(layout, window, cx));
        main.set_current(Some(LOGIN), cx);
        speed::measure_when_asked(&cx.entity(), window);
        main
    }

    /// The parts of the drawing with so many parts.
    fn layout(&mut self, window: &mut Window, cx: &mut Context<Self>) -> DockLayout {
        let mut part = |sessions: &[usize]| {
            sessions.iter().fold(DockLayout::tabs(), |tabs, id| {
                let part = self.session_part(SESSIONS[*id].clone(), window, cx);
                if self.example.writing && *id == sessions[0] {
                    let conversation = part.read(cx).conversation.clone();
                    conversation.update(cx, |conversation, cx| conversation.start_writing(cx));
                }
                tabs.panel(part)
            })
        };
        match self.example.parts {
            1 => part(&[LOGIN, TRANSLATE, STYLES]),
            2 => DockLayout::h_split()
                .child(part(&[LOGIN, STYLES]), None)
                .child(part(&[TRANSLATE]), None),
            _ => DockLayout::h_split()
                .child(
                    DockLayout::v_split()
                        .child(part(&[LOGIN]), None)
                        .child(part(&[PAGES]), None),
                    None,
                )
                .child(
                    DockLayout::v_split()
                        .child(part(&[TRANSLATE]), Some(px(400.)))
                        .child(part(&[INVOICES]), Some(px(500.))),
                    None,
                ),
        }
    }

    fn session_part(
        &self,
        session: Session,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SessionPart> {
        let entries = match self.example.entries {
            Some(entries) if session.id < SESSIONS.len() => story::long(session.id, entries),
            _ => story::drawn(&session, self.example.parts),
        };
        let conversation = Conversation::new(session.id, session.agent, entries);
        let part = cx.new(|cx| SessionPart::new(session, conversation, window, cx));
        cx.subscribe_in(&part, window, |main, _, wish, window, cx| match wish {
            Wish::Terminal(session) => main.open_terminal(*session, window, cx),
        })
        .detach();
        part
    }

    /// Shows a session. Without a `target` it gets a tab in the current part,
    /// or it stays where it is when it has a tab already.
    fn open(
        &mut self,
        session: usize,
        target: Option<InsertTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match (self.panel_of(session, cx), target) {
            (Some(panel), Some(target)) => self.move_tab(&panel, target, window, cx),
            (Some(panel), None) => {
                let panel = panel.panel_id(cx);
                self.dock
                    .update(cx, |dock, cx| dock.select_panel(panel, window, cx));
            }
            (None, target) => {
                let part = self.session_part(SESSIONS[session].clone(), window, cx);
                self.insert(part, target, window, cx);
            }
        }
        self.set_current(Some(session), cx);
    }

    /// Opens an empty session in the part `node`, or in the current part.
    fn new_session(&mut self, node: Option<NodeId>, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.next_id;
        self.next_id += 1;
        let part = self.session_part(sessions::new_session(id), window, cx);
        self.insert(part, node.map(as_tab), window, cx);
        self.set_current(Some(id), cx);
    }

    fn open_terminal(&mut self, session: usize, window: &mut Window, cx: &mut Context<Self>) {
        let start = self.start.clone();
        let terminal = cx.new(|cx| TerminalPart::new(start, window, cx));
        let target = self
            .node_of(session, cx)
            .map(|node| split(node, Placement::Bottom));
        self.insert(terminal, target, window, cx);
    }

    /// Adds a new tab.
    fn insert<P: Panel>(
        &mut self,
        panel: Entity<P>,
        target: Option<InsertTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.current.and_then(|session| self.node_of(session, cx));
        let target = target.or(current.map(as_tab));
        let id = PanelId::from(panel.entity_id());
        self.dock.update(cx, |dock, cx| {
            // The library adds new panels only to the first part. From there,
            // it can move them. The first part must look the same afterwards.
            let first = dock.layout(DockPlacement::Center).and_then(shown_first);
            dock.add_panel(panel, DockPlacement::Center, None, window, cx);
            if let Some(target) = target {
                dock.move_panel(id, target, window, cx);
                let moved_away = dock
                    .layout(DockPlacement::Center)
                    .is_some_and(|tree| first.is_some_and(|first| !share_part(tree, id, first)));
                if let Some(first) = first.filter(|_| moved_away) {
                    dock.select_panel(first, window, cx);
                }
            }
        });
    }

    fn move_tab(
        &mut self,
        panel: &Arc<dyn PanelView>,
        target: InsertTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = panel.panel_id(cx);
        self.dock.update(cx, |dock, cx| {
            let (InsertTarget::Tabs { node, .. } | InsertTarget::Split { node, .. }) = target;
            let alone = dock
                .layout(DockPlacement::Center)
                .and_then(|tree| tree.find_node(node))
                .is_some_and(
                    |node| matches!(node.kind(), PaneRef::Tabs { panels, .. } if panels == [id]),
                );
            // The only tab of a part cannot land beside itself.
            if !alone {
                dock.move_panel(id, target, window, cx);
            }
        });
        self.work_in(panel, cx);
    }

    /// Something from the list on the left was dropped.
    fn land(
        &mut self,
        drag: &AnyDrag,
        target: InsertTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(Dragged(session)) = drag.value().downcast_ref() {
            self.open(*session, Some(target), window, cx);
        }
    }

    fn on_dock(
        &mut self,
        _: &Entity<DockArea>,
        event: &DockEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            DockEvent::DragDrop { item, target } => {
                let target = landing_place(*target);
                self.land(item, target, window, cx);
            }
            DockEvent::LayoutChanged => {
                // The tab of the current session may be closed now.
                let open = |session: usize| self.panel_of(session, cx).is_some();
                if !self.current.is_some_and(open) {
                    let first = self
                        .dock
                        .read(cx)
                        .layout(DockPlacement::Center)
                        .and_then(shown_first);
                    let shown = first.and_then(|panel| self.dock.read(cx).panel(panel).cloned());
                    self.set_current(None, cx);
                    if let Some(shown) = shown {
                        self.work_in(&shown, cx);
                    }
                }
                cx.notify();
            }
        }
    }

    /// The user does something in the part that shows `panel`.
    fn work_in(&mut self, panel: &Arc<dyn PanelView>, cx: &mut Context<Self>) {
        if let Some(part) = session_part(panel) {
            let session = part.read(cx).session.id;
            self.set_current(Some(session), cx);
        }
    }

    fn set_current(&mut self, session: Option<usize>, cx: &mut Context<Self>) {
        self.current = session;
        self.list.update(cx, |list, cx| list.select(session, cx));
    }

    fn panel_of(&self, session: usize, cx: &App) -> Option<Arc<dyn PanelView>> {
        let dock = self.dock.read(cx);
        let panels = dock.layout(DockPlacement::Center)?.panels();
        panels
            .filter_map(|panel| dock.panel(panel))
            .find(|panel| {
                session_part(panel).is_some_and(|part| part.read(cx).session.id == session)
            })
            .cloned()
    }

    fn node_of(&self, session: usize, cx: &App) -> Option<NodeId> {
        let panel = self.panel_of(session, cx)?.panel_id(cx);
        let tree = self.dock.read(cx).layout(DockPlacement::Center)?;
        tree.find_panel_node(panel)
    }

    /// Whether the line to the left of a part belongs to the part `node`.
    fn is_beside_line(&self, node: NodeId, cx: &App) -> bool {
        fn search(place: &PaneNode, node: NodeId, beside: bool) -> Option<bool> {
            if place.id() == node {
                return Some(beside);
            }
            let PaneRef::Split { axis, children, .. } = place.kind() else {
                return None;
            };
            children.iter().enumerate().find_map(|(index, child)| {
                let line = axis == Axis::Horizontal && index > 0;
                search(child, node, beside || line)
            })
        }
        self.dock
            .read(cx)
            .layout(DockPlacement::Center)
            .and_then(|tree| search(tree.root(), node, false))
            .unwrap_or(false)
    }

    /// The conversations that can be seen now, from the first part to the last.
    fn conversations(&self, cx: &App) -> Vec<Entity<Conversation>> {
        let dock = self.dock.read(cx);
        let mut shown = Vec::new();
        if let Some(tree) = dock.layout(DockPlacement::Center) {
            tree.root().walk(&mut |node| {
                if let PaneRef::Tabs { panels, active_ix } = node.kind()
                    && let Some(panel) = panels.get(active_ix).and_then(|panel| dock.panel(*panel))
                    && let Some(part) = session_part(panel)
                {
                    shown.push(part.read(cx).conversation.clone());
                }
            });
        }
        shown
    }
}

fn split(node: NodeId, placement: Placement) -> InsertTarget {
    InsertTarget::Split {
        node,
        placement,
        size: None,
    }
}

fn as_tab(node: NodeId) -> InsertTarget {
    InsertTarget::Tabs {
        node,
        ix: None,
        activate: true,
    }
}

fn landing_place(target: DropTarget) -> InsertTarget {
    match target.placement() {
        Some(placement) => split(target.node(), placement),
        None => as_tab(target.node()),
    }
}

/// The tab that the first part shows.
fn shown_first(tree: &gpui_kit::base::dock::PaneTree) -> Option<PanelId> {
    let mut first = None;
    tree.root().walk(&mut |node| {
        if let PaneRef::Tabs { panels, active_ix } = node.kind() {
            first = first.or(panels.get(active_ix).copied());
        }
    });
    first
}

fn share_part(tree: &gpui_kit::base::dock::PaneTree, one: PanelId, other: PanelId) -> bool {
    tree.find_panel_node(one) == tree.find_panel_node(other)
}

impl Render for MainWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let full = StyleRefinement::default().h_full();
        let content = div()
            .id("main-window")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .bg(colours(cx).background)
            .capture_key_down(|event, window, cx| {
                if event.keystroke.key == "escape" && cx.stop_active_drag(window) {
                    cx.stop_propagation();
                }
            })
            .child(
                self.list
                    .clone()
                    .cached(full.flex_none().w(px(sidebar::WIDTH))),
            )
            .child(div().flex_1().min_w_0().h_full().child(self.dock.clone()));
        Measured::new(self.meter.clone(), content)
    }
}
