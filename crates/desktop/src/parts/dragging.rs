//! Finds one landing for the outline and for the drop.

use super::{Parts, TAB_HEIGHT, extent};
use essorun_desktop::{
    state::AppState,
    tabs::{Axis, DragTab, Layout, PartId, Place, Rect, Tab},
};
use gpui_kit::{App, Bounds, Context, DragMoveEvent, Pixels, Point, Window, px};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

type VisibleTabs = BTreeMap<PartId, Vec<(usize, Bounds<Pixels>)>>;

#[derive(Clone, Default)]
pub(super) struct TabBounds(Rc<RefCell<VisibleTabs>>);

impl TabBounds {
    pub fn record(&self, id: PartId, index: usize, bounds: Bounds<Pixels>, clip: Bounds<Pixels>) {
        let visible = bounds.intersect(&clip);
        if visible.size.width > px(0.) {
            self.0
                .borrow_mut()
                .entry(id)
                .or_default()
                .push((index, visible));
        }
    }

    pub fn bounds(&self, id: PartId, index: usize) -> Option<Bounds<Pixels>> {
        self.0
            .borrow()
            .get(&id)?
            .iter()
            .find_map(|&(i, bounds)| (index == i).then_some(bounds))
    }

    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    fn insertion(&self, id: PartId, x: Pixels, length: usize, rect: Rect) -> (usize, f32) {
        let tabs = self.0.borrow();
        let Some(tabs) = tabs.get(&id) else {
            return (length, rect.x);
        };
        let Some(&(last, end)) = tabs.last() else {
            return (length, rect.x);
        };
        for &(index, bounds) in tabs {
            if x < bounds.center().x {
                return (index, f32::from(bounds.left()));
            }
        }
        ((last + 1).min(length), f32::from(end.right()))
    }
}

pub(super) enum Landing {
    Part {
        place: Place,
        bounds: Rect,
        label: &'static str,
    },
    Insert {
        place: Place,
        mark: Rect,
    },
}

impl Landing {
    fn place(&self) -> Place {
        match self {
            Self::Part { place, .. } | Self::Insert { place, .. } => *place,
        }
    }
}

impl Parts {
    pub(super) fn track_drag(
        &mut self,
        event: &DragMoveEvent<DragTab>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(drag) = event.dragged_item().downcast_ref::<DragTab>() {
            self.drag = Some(drag.clone());
            cx.notify();
        }
    }

    pub(super) fn finish_drag(
        &mut self,
        drag: &DragTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.read(cx);
        let area = extent(state, window);
        if let Some(landing) = self.drop_target(
            drag,
            window.mouse_position(),
            area,
            &state.tabs().tree.layout(area),
            cx,
        ) {
            let place = landing.place();
            self.state.update(cx, |state, cx| {
                state.update_tabs(
                    |tabs| {
                        tabs.move_tab(drag.tab.clone(), place);
                    },
                    cx,
                );
            });
        }
        self.drag = None;
        cx.notify();
    }

    pub(super) fn drop_target(
        &self,
        drag: &DragTab,
        at: Point<Pixels>,
        area: Rect,
        layout: &Layout,
        cx: &App,
    ) -> Option<Landing> {
        let state: &AppState = self.state.read(cx);
        if let Tab::Session(key) = &drag.tab
            && drag.from.is_none()
            && state.session(key).is_none()
        {
            return None;
        }
        let (x, y) = (f32::from(at.x), f32::from(at.y));
        let &(id, rect) = layout.parts.iter().find(|(_, rect)| rect.contains(x, y))?;
        let tabs = state.tabs();
        let part = tabs.part(id)?;
        let source = tabs.location(&drag.tab);
        if drag.from.is_some() && source.is_none()
            || part.tabs.len() == 1 && source == Some((id, 0))
        {
            return None;
        }
        if y < rect.y + TAB_HEIGHT {
            let (index, line) = self.tab_bounds.insertion(id, at.x, part.tabs.len(), rect);
            return Some(Landing::Insert {
                place: Place::At(id, index),
                mark: Rect {
                    x: (line - 1.).clamp(rect.x, (rect.x + rect.width - 2.).max(rect.x)),
                    y: rect.y,
                    width: 2.,
                    height: TAB_HEIGHT.min(rect.height),
                },
            });
        }

        let left = x - rect.x;
        let top = y - rect.y;
        let (distance, axis, before, label) = [
            (left / rect.width, Axis::Right, true, "Split left"),
            (
                (rect.width - left) / rect.width,
                Axis::Right,
                false,
                "Split right",
            ),
            (
                (top - TAB_HEIGHT) / (rect.height - TAB_HEIGHT),
                Axis::Down,
                true,
                "Split up",
            ),
            (
                (rect.height - top) / (rect.height - TAB_HEIGHT),
                Axis::Down,
                false,
                "Split down",
            ),
        ]
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))?;

        let (place, label) = if distance <= 0.25 {
            let mut rest = tabs.clone();
            if let Some((from, index)) = source {
                rest.close(from, index);
            }
            if !rest.tree.layout(area).can_split(id, axis) {
                return None;
            }
            let place = if before {
                Place::SplitBefore(id, axis)
            } else {
                Place::Split(id, axis)
            };
            (place, label)
        } else if source.is_some_and(|(from, _)| from == id) {
            return None;
        } else {
            (Place::At(id, part.tabs.len()), "Move to tabs")
        };
        let mut result = tabs.clone();
        result.move_tab(drag.tab.clone(), place).then_some(())?;
        let (landed, _) = result.location(&drag.tab)?;
        let bounds = result.tree.layout(area).part(landed)?;
        Some(Landing::Part {
            place,
            bounds,
            label,
        })
    }
}
