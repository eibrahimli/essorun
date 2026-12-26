//! How the parts look: the rows of tabs, the lines between the parts and the
//! outline while something is dragged. The library decides how they behave.

use super::MainWindow;
use super::blocks::{Mark, icon, text};
use super::drag::{self, Preview};
use super::part::{self, SessionPart};
use crate::{app::titlebar_space, look::colours};
use gpui_kit::{
    AnyElement, AnyView, App, AppContext as _, Div, Entity, FontWeight, IntoElement, ParentElement,
    Stateful, Styled, TestSupportExt as _, WeakEntity, Window,
    base::{
        Placement, ResizeHandleContext,
        dock::{
            AnyDrag, DockAreaRenderer, DragPanel, DropIndicator, InsertTarget, PanelView,
            TabGroupContext, TabGroupRenderer,
        },
    },
    div,
    prelude::*,
    px,
};
use std::{rc::Rc, sync::Arc};

/// The height of a row of tabs.
pub const HEIGHT: f32 = 34.;

#[derive(Clone)]
pub struct Tabs {
    pub main: WeakEntity<MainWindow>,
}

/// The session in this tab, when it is not a terminal.
pub fn session_part(panel: &Arc<dyn PanelView>) -> Option<&Entity<SessionPart>> {
    panel.as_any().downcast_ref()
}

fn title(panel: &Arc<dyn PanelView>, cx: &App) -> (Option<Mark>, &'static str) {
    match session_part(panel) {
        Some(part) => {
            let session = &part.read(cx).session;
            (Some(session.mark), session.title)
        }
        None => (None, "Terminal"),
    }
}

impl DockAreaRenderer for Tabs {
    fn render_split_handle(
        &self,
        handle: &ResizeHandleContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let line = div().flex_none().bg(colours(cx).line);
        let line = if handle.axis() == gpui_kit::Axis::Horizontal {
            line.w(px(1.)).h_full()
        } else {
            line.h(px(1.)).w_full()
        };
        Some(line.into_any_element())
    }

    fn tab_group_renderer(&self) -> Rc<dyn TabGroupRenderer> {
        Rc::new(self.clone())
    }
}

impl TabGroupRenderer for Tabs {
    fn frame(&self, group: &TabGroupContext, _: &mut Window, cx: &mut App) -> Stateful<Div> {
        let main = self.main.clone();
        let shown = group.active_panel().map(|panel| panel.panel_id(cx));
        // The line to the left of a part lies on its first point.
        let beside_line = self
            .main
            .upgrade()
            .is_some_and(|main| main.read(cx).is_beside_line(group.node(), cx));
        div()
            .id(("tabs-and-part", group.node().as_u64()))
            .when(beside_line, |frame| frame.pl(px(1.)))
            .capture_any_mouse_down(move |_, _, cx| {
                if let Some(shown) = shown {
                    _ = main.update(cx, |main, cx| main.work_in(shown, cx));
                }
            })
    }

    fn content_frame(&self, _: &TabGroupContext, _: &mut Window, _: &mut App) -> Stateful<Div> {
        div().id("content").relative()
    }

    fn render_tab_bar(&self, group: &TabGroupContext, _: &mut Window, cx: &mut App) -> AnyElement {
        let colours = colours(cx);
        let node = group.node();
        let count = group.panels().len();
        let tabs: Vec<_> = (0..count).map(|ix| self.tab(group, ix, cx)).collect();
        let line = || div().absolute().left_0().bottom_0().h(px(1.)).w_full();
        let (new, split) = (self.main.clone(), self.main.clone());
        let shown = group.active_panel().map(|panel| panel.panel_id(cx));
        div()
            .id("tabs")
            .test_support()
            .relative()
            .flex()
            .flex_none()
            .h(px(HEIGHT))
            .bg(colours.list_background)
            .child(line().bg(colours.line))
            .children(tabs)
            .child(
                self.landing(div().id("after-tabs"), group, count, cx)
                    .flex()
                    .flex_1()
                    .items_center()
                    .child(titlebar_space().w(px(9.5)).h_full().flex_none())
                    .child(
                        div()
                            .id("new-tab")
                            .test_support()
                            .flex()
                            .flex_none()
                            .h_full()
                            .items_center()
                            .cursor_pointer()
                            .child(icon("plus-small", 14., colours.text_quiet))
                            .on_click(move |_, window, cx| {
                                _ = new.update(cx, |main, cx| {
                                    main.new_session(Some(node), window, cx);
                                });
                            }),
                    )
                    .child(titlebar_space().flex_1().h_full())
                    .child(
                        div()
                            .id("split")
                            .test_support()
                            .flex()
                            .flex_none()
                            .h_full()
                            .items_center()
                            .cursor_pointer()
                            .child(icon("split", 16., colours.text_quiet))
                            .when_some(shown.filter(|_| count > 1), |button, shown| {
                                button.on_click(move |_, window, cx| {
                                    let target = InsertTarget::Split {
                                        node,
                                        placement: Placement::Right,
                                        size: None,
                                    };
                                    _ = split.update(cx, |main, cx| {
                                        main.move_tab(shown, target, window, cx);
                                    });
                                })
                            }),
                    )
                    .child(titlebar_space().w(px(14.)).h_full().flex_none()),
            )
            .into_any_element()
    }

    fn render_active_panel(
        &self,
        panel: AnyView,
        _: &TabGroupContext,
        _: &mut Window,
        _: &mut App,
    ) -> AnyElement {
        part::filled(panel)
    }

    fn render_drop_indicator(
        &self,
        indicator: DropIndicator,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        Some(drag::outline(indicator, px(HEIGHT), cx))
    }
}

impl Tabs {
    fn tab(&self, group: &TabGroupContext, ix: usize, cx: &mut App) -> AnyElement {
        let colours = colours(cx);
        let panel = &group.panels()[ix];
        let id = panel.panel_id(cx);
        let open = group.active_ix() == ix;
        let (mark, title) = title(panel, cx);
        let name = match session_part(panel) {
            Some(part) => ("tab", part.read(cx).session.id),
            None => ("terminal-tab", ix),
        };
        let (select, close) = (group.clone(), group.clone());
        let (main, chosen) = (self.main.clone(), id);
        let dragging = self.main.clone();
        let title_colour = if open {
            colours.text
        } else {
            colours.text_quiet
        };
        let weight = if open {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        };
        let tab = self
            .landing(div().id(name), group, ix, cx)
            .flex()
            .flex_none()
            .items_center()
            .h(px(HEIGHT))
            .pl(px(13.))
            .pr(px(9.5))
            .border_r_1()
            .border_color(colours.line)
            .cursor_pointer()
            // The tab that is open covers the line below the tabs.
            .when(open, |tab| tab.bg(colours.background))
            .map(|tab| match mark {
                Some(mark) => tab.child(mark),
                None => tab.child(icon("terminal", 14., colours.text)),
            })
            .child(
                text(12., title_colour, title)
                    .font_weight(weight)
                    .ml(px(7.)),
            )
            // The last tab of all cannot be closed.
            .when(group.is_panel_closable(id, cx), |tab| {
                tab.child(
                    div()
                        .id("close")
                        .test_support()
                        .ml(px(9.5))
                        .child(icon("close", 10., colours.text_faint))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            close.close(id, window, cx);
                        }),
                )
            })
            .on_click(move |_, window, cx| {
                select.select_tab(ix, window, cx);
                _ = main.update(cx, |main, cx| main.work_in(chosen, cx));
            });
        match group.drag_panel(ix, cx).filter(|_| group.is_draggable()) {
            Some(drag) => tab.on_drag(drag, move |drag, offset, _, cx| {
                _ = dragging.update(cx, |main, _| {
                    main.dragged = Some((drag.panel(), drag.source()))
                });
                cx.new(|_| Preview::new(mark, title, offset))
            }),
            None => tab,
        }
        .into_any_element()
    }

    /// Lets a dragged tab or session land in front of the tab at `ix`.
    fn landing(
        &self,
        element: Stateful<Div>,
        group: &TabGroupContext,
        ix: usize,
        cx: &App,
    ) -> gpui_kit::base::ObservedElement<Stateful<Div>> {
        let target = InsertTarget::Tabs {
            node: group.node(),
            ix: Some(ix),
            activate: true,
        };
        let (tab, session) = (self.main.clone(), self.main.clone());
        let line = div()
            .invisible()
            .group_drag_over::<DragPanel>("landing", |line| line.visible())
            .group_drag_over::<AnyDrag>("landing", |line| line.visible())
            .absolute()
            .inset_0()
            .child(drag::tab_line(cx));
        element
            .test_support()
            .group("landing")
            .relative()
            .child(line)
            .on_drop(move |drag: &DragPanel, window, cx| {
                _ = tab.update(cx, |main, cx| {
                    main.move_tab(drag.panel(), target, window, cx)
                });
            })
            .on_drop(move |drag: &AnyDrag, window, cx| {
                _ = session.update(cx, |main, cx| main.land(drag, target, window, cx));
            })
    }
}
