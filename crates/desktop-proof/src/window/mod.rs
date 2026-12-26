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
            NodeId, PaneNode, PaneRef, Panel, PanelId,
        },
    },
    div,
    prelude::*,
    px,
};
use part::{SessionPart, TerminalPart, Wish};
use sessions::{INVOICES, LOGIN, PAGES, SESSIONS, STYLES, Session, TRANSLATE};
use sidebar::{Choice, Sidebar};
use std::rc::Rc;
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
    /// The tab that the user worked in last, and its part.
    active: Option<(PanelId, NodeId)>,
    /// The tab that was dragged last, and the part where it was.
    dragged: Option<(PanelId, NodeId)>,
    next_id: usize,
    /// What the button Terminal starts.
    start: Start,
    focus: FocusHandle,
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
            active: None,
            dragged: None,
            next_id: SESSIONS.len(),
            start: Start::default(),
            focus,
        };
        let layout = main.layout(window, cx);
        main.dock
            .update(cx, |dock, cx| dock.set_center(layout, window, cx));
        if let Some(first) = main.panel_of(LOGIN, cx) {
            main.work_in(first, cx);
        }
        speed::scroll_when_asked(&cx.entity(), window);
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
        let conversation = cx.new(|_| Conversation::new(session.id, session.agent, entries));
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
            (Some(panel), Some(target)) => self.move_tab(panel, target, window, cx),
            (Some(panel), None) => {
                self.dock
                    .update(cx, |dock, cx| dock.select_panel(panel, window, cx));
                self.work_in(panel, cx);
            }
            (None, target) => {
                let part = self.session_part(SESSIONS[session].clone(), window, cx);
                self.insert(part, target, window, cx);
            }
        }
    }

    /// Opens an empty session in the part `node`, or in the current part.
    fn new_session(&mut self, node: Option<NodeId>, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.next_id;
        self.next_id += 1;
        let part = self.session_part(sessions::new_session(id), window, cx);
        self.insert(part, node.map(as_tab), window, cx);
    }

    fn open_terminal(&mut self, session: usize, window: &mut Window, cx: &mut Context<Self>) {
        let start = self.start.clone();
        let terminal = cx.new(|cx| TerminalPart::new(start, window, cx));
        let target = self
            .panel_of(session, cx)
            .and_then(|panel| self.node_of(panel, cx))
            .map(|node| split(node, Placement::Bottom));
        self.insert(terminal, target, window, cx);
    }

    /// Adds a new tab, without a `target` in the part where the user works.
    fn insert<P: Panel>(
        &mut self,
        panel: Entity<P>,
        target: Option<InsertTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = target.or(self.active.map(|(_, node)| as_tab(node)));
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
        self.work_in(id, cx);
    }

    fn move_tab(
        &mut self,
        panel: PanelId,
        mut target: InsertTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dock.update(cx, |dock, cx| {
            let (InsertTarget::Tabs { node, .. } | InsertTarget::Split { node, .. }) = target;
            let tabs = dock
                .layout(DockPlacement::Center)
                .and_then(|tree| tree.find_node(node))
                .and_then(|node| match node.kind() {
                    PaneRef::Tabs { panels, .. } => Some(panels),
                    PaneRef::Split { .. } => None,
                })
                .unwrap_or_default();
            // The only tab of a part cannot land beside itself.
            if tabs == [panel] {
                return;
            }
            // The library takes the tab away before it counts the places.
            let from = tabs.iter().position(|tab| *tab == panel);
            if let InsertTarget::Tabs { ix: Some(ix), .. } = &mut target
                && from.is_some_and(|from| from < *ix)
            {
                *ix -= 1;
            }
            dock.move_panel(panel, target, window, cx);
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
                // The library itself moved a tab that was dropped on an edge.
                let landed = self.dragged.filter(|(panel, node)| {
                    self.node_of(*panel, cx).is_some_and(|now| now != *node)
                });
                let next = landed
                    .map(|(panel, _)| panel)
                    .or_else(|| self.still_active(cx));
                self.dragged = None;
                match next {
                    Some(panel) => self.work_in(panel, cx),
                    None => self.active = None,
                }
                cx.notify();
            }
        }
    }

    /// The tab where the user works, or another one when it was closed.
    fn still_active(&self, cx: &App) -> Option<PanelId> {
        let tree = self.dock.read(cx).layout(DockPlacement::Center)?;
        let (panel, node) = self.active?;
        if tree.contains_panel(panel) {
            return Some(panel);
        }
        let same_part = tree.find_node(node).and_then(shown_in);
        same_part.or_else(|| shown_first(tree))
    }

    /// The user does something in the part that shows `panel`. The list on
    /// the left shows the session. A terminal has no row there, so the row of
    /// the last session stays.
    fn work_in(&mut self, panel: PanelId, cx: &mut Context<Self>) {
        self.active = self.node_of(panel, cx).map(|node| (panel, node));
        let part = self.dock.read(cx).panel(panel).and_then(session_part);
        let session = part.map(|part| part.read(cx).session.id);
        let before = self.list.read(cx).selected;
        let before = before.filter(|session| self.panel_of(*session, cx).is_some());
        self.list
            .update(cx, |list, cx| list.select(session.or(before), cx));
    }

    fn panel_of(&self, session: usize, cx: &App) -> Option<PanelId> {
        let dock = self.dock.read(cx);
        dock.layout(DockPlacement::Center)?.panels().find(|panel| {
            let part = dock.panel(*panel).and_then(session_part);
            part.is_some_and(|part| part.read(cx).session.id == session)
        })
    }

    fn node_of(&self, panel: PanelId, cx: &App) -> Option<NodeId> {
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
                if let Some(panel) = shown_in(node).and_then(|panel| dock.panel(panel))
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
        first = first.or(shown_in(node));
    });
    first
}

/// The tab that a part shows.
fn shown_in(node: &PaneNode) -> Option<PanelId> {
    match node.kind() {
        PaneRef::Tabs { panels, active_ix } => panels.get(active_ix).copied(),
        PaneRef::Split { .. } => None,
    }
}

fn share_part(tree: &gpui_kit::base::dock::PaneTree, one: PanelId, other: PanelId) -> bool {
    tree.find_panel_node(one) == tree.find_panel_node(other)
}

impl Render for MainWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let full = StyleRefinement::default().h_full();
        div()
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
            .child(div().flex_1().min_w_0().h_full().child(self.dock.clone()))
    }
}
