//! Saved tabs, their places and the part that has focus.

use crate::{daemon::Key, memory::lenient};
use essorun_core::id::Id;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MIN_WIDTH: f32 = 280.;
pub const MIN_HEIGHT: f32 = 160.;

pub type PartId = u64;

/// The page and the identity of its draft, where it has one.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tab {
    Session(Key),
    ChangedFiles(Key),
    NewSession(Id),
    Project(String),
    /// All jobs, and the one that is chosen in the state.
    Jobs,
    NewJob(Id),
    EditJob(Key),
    Look,
}

impl Tab {
    /// Gives a tab a stable control name as its place changes.
    pub fn element_name(&self) -> String {
        match self {
            Self::Session(key) => format!("session-{}-{}", key.machine.0, key.id),
            Self::ChangedFiles(key) => format!("changes-{}-{}", key.machine.0, key.id),
            Self::NewSession(id) => format!("draft-{id}"),
            Self::Project(name) => format!("project-tab-{name}"),
            Self::Jobs => "jobs-tab".into(),
            Self::NewJob(id) => format!("new-job-{id}"),
            Self::EditJob(key) => format!("edit-job-{}-{}", key.machine.0, key.id),
            Self::Look => "settings-tab".into(),
        }
    }
}

/// A tab from a part, or a session from the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DragTab {
    pub tab: Tab,
    pub from: Option<PartId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Axis {
    Right,
    Down,
}

/// The target of an open or move.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Place {
    #[default]
    Current,
    At(PartId, usize),
    Split(PartId, Axis),
    SplitBefore(PartId, Axis),
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Part {
    pub id: PartId,
    pub tabs: Vec<Tab>,
    pub selected: usize,
}

impl Part {
    pub fn active(&self) -> &Tab {
        &self.tabs[self.selected]
    }

    fn retain(&mut self, mut keep: impl FnMut(&Tab) -> bool) {
        let mut index = 0;
        let mut before = 0;
        self.tabs.retain(|tab| {
            let kept = keep(tab);
            before += usize::from(kept && index < self.selected);
            index += 1;
            kept
        });
        self.selected = before.min(self.tabs.len().saturating_sub(1));
    }
}

impl<'de> Deserialize<'de> for Part {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Saved {
            id: PartId,
            tabs: Vec<serde_json::Value>,
            #[serde(default, deserialize_with = "lenient")]
            selected: usize,
        }
        let saved = Saved::deserialize(input)?;
        let mut part = Self {
            id: saved.id,
            tabs: Vec::new(),
            selected: 0,
        };
        for (index, value) in saved.tabs.into_iter().enumerate() {
            if let Ok(tab) = serde_json::from_value(value) {
                part.selected += usize::from(index < saved.selected);
                part.tabs.push(tab);
            }
        }
        part.selected = part.selected.min(part.tabs.len().saturating_sub(1));
        Ok(part)
    }
}

/// One child's share of the space along its parent's axis.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Branch {
    #[serde(default = "one", deserialize_with = "read_share")]
    pub share: f32,
    pub tree: Tree,
}

fn one() -> f32 {
    1.
}

fn read_share<'de, D: serde::Deserializer<'de>>(input: D) -> Result<f32, D::Error> {
    let value = serde_json::Value::deserialize(input)?;
    Ok(value.as_f64().map_or(1., |number| number as f32))
}

fn usable_share(share: f32) -> f64 {
    f64::from(if share.is_finite() && share > 0. {
        share
    } else {
        1.
    })
}

/// A part or a row of equally ranked children.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tree {
    Part(Part),
    Split { axis: Axis, children: Vec<Branch> },
}

impl<'de> Deserialize<'de> for Tree {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "kebab-case")]
        enum Saved {
            Part(Part),
            Split(Split),
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Split {
            Row {
                axis: Axis,
                children: Vec<Branch>,
            },
            Pair {
                axis: Axis,
                #[serde(deserialize_with = "read_share")]
                ratio: f32,
                first: Box<Tree>,
                second: Box<Tree>,
            },
        }
        Ok(match Saved::deserialize(input)? {
            Saved::Part(part) => Self::Part(part),
            Saved::Split(Split::Row { axis, children }) => Self::Split { axis, children },
            Saved::Split(Split::Pair {
                axis,
                ratio,
                first,
                second,
            }) => {
                let ratio = if ratio > 0. && ratio < 1. { ratio } else { 0.5 };
                Self::Split {
                    axis,
                    children: vec![
                        Branch {
                            share: ratio,
                            tree: *first,
                        },
                        Branch {
                            share: 1. - ratio,
                            tree: *second,
                        },
                    ],
                }
            }
        })
    }
}

/// A rectangle in window points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }

    fn along(self, axis: Axis, offset: f32, length: f32) -> Self {
        match axis {
            Axis::Right => Self {
                x: self.x + offset,
                width: length,
                ..self
            },
            Axis::Down => Self {
                y: self.y + offset,
                height: length,
                ..self
            },
        }
    }

    fn length(self, axis: Axis) -> f32 {
        match axis {
            Axis::Right => self.width,
            Axis::Down => self.height,
        }
    }

    fn start(self, axis: Axis) -> f32 {
        match axis {
            Axis::Right => self.x,
            Axis::Down => self.y,
        }
    }
}

/// A line between two children of the same split.
#[derive(Clone, Debug, PartialEq)]
pub struct Divider {
    pub axis: Axis,
    pub bounds: Rect,
    path: Vec<usize>,
    index: usize,
    start: f32,
    lengths: Vec<f32>,
    minimums: Vec<f32>,
}

impl Divider {
    pub fn same_line(&self, other: &Self) -> bool {
        self.axis == other.axis && self.path == other.path && self.index == other.index
    }

    pub fn position(&self) -> f32 {
        self.bounds.start(self.axis)
    }

    pub fn middle(&self) -> f32 {
        self.start + (self.lengths[self.index] + self.lengths[self.index + 1]) / 2.
    }
}

#[derive(Default)]
pub struct Layout {
    pub parts: Vec<(PartId, Rect)>,
    pub dividers: Vec<Divider>,
}

impl Layout {
    pub fn part(&self, id: PartId) -> Option<Rect> {
        self.parts
            .iter()
            .find_map(|&(part, rect)| (part == id).then_some(rect))
    }

    pub fn can_split(&self, id: PartId, axis: Axis) -> bool {
        self.part(id).is_some_and(|rect| match axis {
            Axis::Right => rect.width >= 2. * MIN_WIDTH + 1. && rect.height >= MIN_HEIGHT,
            Axis::Down => rect.height >= 2. * MIN_HEIGHT + 1. && rect.width >= MIN_WIDTH,
        })
    }
}

impl Tree {
    pub fn parts(&self) -> impl Iterator<Item = &Part> {
        let mut pending = vec![self];
        std::iter::from_fn(move || {
            while let Some(node) = pending.pop() {
                match node {
                    Self::Part(part) => return Some(part),
                    Self::Split { children, .. } => {
                        pending.extend(children.iter().rev().map(|branch| &branch.tree));
                    }
                }
            }
            None
        })
    }

    pub fn part_mut(&mut self, id: PartId) -> Option<&mut Part> {
        match self {
            Self::Part(part) => (part.id == id).then_some(part),
            Self::Split { children, .. } => children
                .iter_mut()
                .find_map(|branch| branch.tree.part_mut(id)),
        }
    }

    pub fn minimum(&self) -> (f32, f32) {
        match self {
            Self::Part(_) => (MIN_WIDTH, MIN_HEIGHT),
            Self::Split { axis, children } => {
                let lines = children.len().saturating_sub(1) as f32;
                children.iter().map(|branch| branch.tree.minimum()).fold(
                    match axis {
                        Axis::Right => (lines, 0.),
                        Axis::Down => (0., lines),
                    },
                    |(width, height), (w, h)| match axis {
                        Axis::Right => (width + w, height.max(h)),
                        Axis::Down => (width.max(w), height + h),
                    },
                )
            }
        }
    }

    pub fn layout(&self, area: Rect) -> Layout {
        let mut layout = Layout::default();
        self.place(area, &mut Vec::new(), &mut layout);
        layout
    }

    fn place(&self, area: Rect, path: &mut Vec<usize>, layout: &mut Layout) {
        let Self::Split { axis, children } = self else {
            if let Self::Part(part) = self {
                layout.parts.push((part.id, area));
            }
            return;
        };
        let axis = *axis;
        let lines = children.len().saturating_sub(1) as f32;
        let gap = if lines > 0. {
            (area.length(axis) / lines).min(1.)
        } else {
            0.
        };
        let available = (area.length(axis) - gap * lines).max(0.);
        let minimums: Vec<_> = children
            .iter()
            .map(|branch| {
                let (width, height) = branch.tree.minimum();
                match axis {
                    Axis::Right => width,
                    Axis::Down => height,
                }
            })
            .collect();
        let shares: Vec<_> = children
            .iter()
            .map(|branch| usable_share(branch.share))
            .collect();
        let lengths = lengths(available, &minimums, &shares);
        let mut offset = 0.;
        for (index, (branch, &length)) in children.iter().zip(&lengths).enumerate() {
            let rect = area.along(axis, offset, length);
            let line = area.along(axis, offset + length, gap);
            if index + 1 < children.len() {
                layout.dividers.push(Divider {
                    axis,
                    bounds: line,
                    path: path.clone(),
                    index,
                    start: rect.start(axis),
                    lengths: lengths.clone(),
                    minimums: minimums.clone(),
                });
            }
            path.push(index);
            branch.tree.place(rect, path, layout);
            path.pop();
            offset += length + gap;
        }
    }

    fn split(&mut self, target: PartId, axis: Axis, before: bool, part: Part) -> bool {
        match self {
            Self::Part(here) if here.id == target => {
                let old = Branch {
                    share: 1.,
                    tree: Self::Part(here.clone()),
                };
                let new = Branch {
                    share: 1.,
                    tree: Self::Part(part),
                };
                let children = if before {
                    vec![new, old]
                } else {
                    vec![old, new]
                };
                *self = Self::Split { axis, children };
                true
            }
            Self::Part(_) => false,
            Self::Split {
                axis: direction,
                children,
            } => {
                for index in 0..children.len() {
                    let child = &mut children[index];
                    if *direction == axis
                        && matches!(&child.tree, Self::Part(here) if here.id == target)
                    {
                        let share = child.share;
                        children.insert(
                            index + usize::from(!before),
                            Branch {
                                share,
                                tree: Self::Part(part),
                            },
                        );
                        return true;
                    }
                    if child.tree.parts().any(|part| part.id == target) {
                        return child.tree.split(target, axis, before, part);
                    }
                }
                false
            }
        }
    }

    fn retain(self, keep: &mut impl FnMut(&mut Part)) -> Option<Self> {
        match self {
            Self::Part(mut part) => {
                keep(&mut part);
                (!part.tabs.is_empty()).then_some(Self::Part(part))
            }
            Self::Split { axis, children } => {
                let mut kept = Vec::new();
                for Branch { share, tree } in children {
                    let Some(tree) = tree.retain(keep) else {
                        continue;
                    };
                    let share = usable_share(share) as f32;
                    match tree {
                        Self::Split {
                            axis: direction,
                            children,
                        } if axis == direction => {
                            let total: f64 = children
                                .iter()
                                .map(|branch| usable_share(branch.share))
                                .sum();
                            kept.extend(children.into_iter().map(|mut branch| {
                                branch.share = ((usable_share(branch.share) / total)
                                    * f64::from(share))
                                    as f32;
                                branch
                            }));
                        }
                        tree => kept.push(Branch { share, tree }),
                    }
                }
                match kept.len() {
                    0 => None,
                    1 => kept.pop().map(|branch| branch.tree),
                    _ => Some(Self::Split {
                        axis,
                        children: kept,
                    }),
                }
            }
        }
    }
}

fn lengths(available: f32, minimums: &[f32], shares: &[f64]) -> Vec<f32> {
    let minimum: f32 = minimums.iter().sum();
    let mut result = vec![0.; minimums.len()];
    if available < minimum {
        for (length, &least) in result.iter_mut().zip(minimums) {
            *length = available * least / minimum;
        }
    } else {
        let mut remaining = f64::from(available);
        let mut pending: Vec<_> = (0..minimums.len()).collect();
        while !pending.is_empty() {
            let scale = remaining / pending.iter().map(|&i| shares[i]).sum::<f64>();
            let count = pending.len();
            pending.retain(|&i| {
                let least = minimums[i];
                if shares[i] * scale < f64::from(least) {
                    result[i] = least;
                    remaining -= f64::from(least);
                    false
                } else {
                    true
                }
            });
            if pending.len() == count {
                for i in pending {
                    result[i] = (shares[i] * scale) as f32;
                }
                break;
            }
        }
    }
    let mut edge = 0.;
    let mut snapped = 0.;
    let mut still_needed = minimum;
    let last = result.len().saturating_sub(1);
    for (index, length) in result.iter_mut().enumerate() {
        let least = minimums[index];
        still_needed -= least;
        edge += *length;
        let (low, high) = if available >= minimum {
            (snapped + least, available - still_needed)
        } else {
            (snapped, available)
        };
        let next = if index == last {
            available
        } else {
            edge.round().clamp(low.min(high), high)
        };
        *length = next - snapped;
        snapped = next;
    }
    result
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tabs {
    pub tree: Tree,
    pub active: PartId,
}

impl Default for Tabs {
    fn default() -> Self {
        Self::single(vec![Tab::NewSession(Id::random())], 0)
    }
}

impl Tabs {
    pub fn single(tabs: Vec<Tab>, selected: usize) -> Self {
        let mut result = Self {
            tree: Tree::Part(Part {
                id: 1,
                tabs,
                selected,
            }),
            active: 1,
        };
        result.retain(|_| true);
        result
    }

    pub fn active_part(&self) -> &Part {
        self.part(self.active).expect("an active part")
    }

    pub fn part(&self, id: PartId) -> Option<&Part> {
        self.tree.parts().find(|part| part.id == id)
    }

    pub fn sessions(&self) -> impl Iterator<Item = &Key> {
        self.tree
            .parts()
            .flat_map(|part| &part.tabs)
            .filter_map(|tab| match tab {
                Tab::Session(key) | Tab::ChangedFiles(key) => Some(key),
                _ => None,
            })
    }

    pub fn location(&self, tab: &Tab) -> Option<(PartId, usize)> {
        self.tree
            .parts()
            .find_map(|part| Some((part.id, part.tabs.iter().position(|other| other == tab)?)))
    }

    /// Opens a tab once, even when requested from another part.
    pub fn open(&mut self, tab: Tab, place: Place) {
        if let Some((id, index)) = self.location(&tab) {
            self.select(id, index);
        } else if !self.move_tab(tab.clone(), place) {
            self.move_tab(tab, Place::Current);
        }
    }

    /// Moves an open tab, or opens a new one, at the exact drop target.
    pub fn move_tab(&mut self, tab: Tab, place: Place) -> bool {
        let place = match place {
            Place::Current => Place::At(self.active, self.active_part().tabs.len()),
            place => place,
        };
        let (target, split) = match place {
            Place::At(id, _) => (id, None),
            Place::Split(id, axis) => (id, Some((axis, false))),
            Place::SplitBefore(id, axis) => (id, Some((axis, true))),
            Place::Current => unreachable!(),
        };
        let Some(part) = self.part(target) else {
            return false;
        };
        let source = self.location(&tab);
        if part.tabs.len() == 1 && source == Some((target, 0)) {
            return false;
        }
        let id = (1..).find(|&id| self.part(id).is_none()).unwrap();
        if let Some((part, index)) = source {
            self.close(part, index);
        }
        if let Some((axis, before)) = split {
            self.tree.split(
                target,
                axis,
                before,
                Part {
                    id,
                    tabs: vec![tab],
                    selected: 0,
                },
            );
            self.active = id;
        } else if let Place::At(_, mut index) = place {
            if source.is_some_and(|(id, old)| id == target && old < index) {
                index -= 1;
            }
            let part = self.tree.part_mut(target).expect("the target part remains");
            let index = index.min(part.tabs.len());
            part.tabs.insert(index, tab);
            self.select(target, index);
        }
        true
    }

    /// Resizes only the children beside this line, keeping both subtrees usable.
    pub fn resize(&mut self, line: &Divider, position: f32) {
        let i = line.index;
        let total = line.lengths[i] + line.lengths[i + 1];
        let first = line.minimums[i];
        let second = line.minimums[i + 1];
        if total < first + second || !position.is_finite() {
            return;
        }
        let length = (position - line.start).round().clamp(first, total - second);
        if length == line.lengths[i] {
            return;
        }
        let mut tree = &mut self.tree;
        for &index in &line.path {
            let Tree::Split { children, .. } = tree else {
                return;
            };
            let Some(branch) = children.get_mut(index) else {
                return;
            };
            tree = &mut branch.tree;
        }
        if let Tree::Split { axis, children } = tree
            && *axis == line.axis
            && children.len() == line.lengths.len()
        {
            for (branch, &length) in children.iter_mut().zip(&line.lengths) {
                branch.share = length;
            }
            children[i].share = length;
            children[i + 1].share = total - length;
        }
    }

    pub fn select(&mut self, id: PartId, index: usize) {
        if let Some(part) = self.tree.part_mut(id)
            && index < part.tabs.len()
        {
            part.selected = index;
            self.active = id;
        }
    }

    pub fn close(&mut self, id: PartId, index: usize) {
        let Some(part) = self.part(id) else { return };
        if index >= part.tabs.len() {
            return;
        }
        let neighbours = if self.active == id && part.tabs.len() == 1 {
            let mut ids = self.tree.parts().map(|part| part.id);
            let mut previous = None;
            for current in ids.by_ref() {
                if current == id {
                    break;
                }
                previous = Some(current);
            }
            ids.next().or(previous)
        } else {
            None
        };
        let part = self.tree.part_mut(id).expect("the part exists");
        part.tabs.remove(index);
        part.selected = (part.selected - usize::from(index < part.selected))
            .min(part.tabs.len().saturating_sub(1));
        if part.tabs.is_empty() {
            self.retain(|_| true);
            if let Some(id) = neighbours {
                self.active = id;
            }
        }
    }

    /// Puts another page in the place of this one, or closes it when that page is
    /// open already.
    pub fn replace(&mut self, old: &Tab, new: Tab) {
        let Some((id, index)) = self.location(old) else {
            return;
        };
        if self.location(&new).is_some() {
            self.close(id, index);
        } else if let Some(part) = self.tree.part_mut(id) {
            part.tabs[index] = new;
        }
    }

    /// Removes deleted tabs and repairs selections and empty parts.
    pub fn retain(&mut self, mut keep: impl FnMut(&Tab) -> bool) {
        let mut ids = BTreeSet::new();
        let mut tabs = BTreeSet::new();
        self.tree = self
            .tree
            .clone()
            .retain(&mut |part| {
                if ids.insert(part.id) {
                    part.retain(|tab| keep(tab) && tabs.insert(tab.clone()));
                } else {
                    part.tabs.clear();
                }
            })
            .unwrap_or_else(|| {
                Tree::Part(Part {
                    id: 1,
                    tabs: vec![Tab::NewSession(Id::random())],
                    selected: 0,
                })
            });
        if self.part(self.active).is_none() {
            self.active = self.tree.parts().next().expect("at least one part").id;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(name: &str) -> Tab {
        Tab::Project(name.into())
    }

    fn area(width: f32, height: f32) -> Rect {
        Rect {
            x: 0.,
            y: 0.,
            width,
            height,
        }
    }

    #[test]
    fn splits_along_a_parent_share_the_space_as_neighbours() {
        let mut tabs = Tabs::single(vec![tab("one"), tab("two"), tab("three")], 0);
        tabs.move_tab(tab("two"), Place::Split(1, Axis::Right));
        tabs.move_tab(tab("three"), Place::SplitBefore(tabs.active, Axis::Right));
        let layout = tabs.tree.layout(area(902., 400.));
        assert_eq!(
            layout
                .parts
                .iter()
                .map(|(_, rect)| (rect.x, rect.width))
                .collect::<Vec<_>>(),
            [(0., 300.), (301., 300.), (602., 300.)]
        );
        assert_eq!(
            tabs.part(layout.parts[1].0).unwrap().active(),
            &tab("three")
        );
        assert_eq!(tabs.tree.minimum(), (842., 160.));
    }

    #[test]
    fn resize_respects_nested_minimums_and_equalises_only_the_two_sides() {
        let mut tabs = Tabs::single(vec![tab("one")], 0);
        tabs.open(tab("two"), Place::Split(1, Axis::Right));
        let two = tabs.active;
        tabs.open(tab("three"), Place::Split(two, Axis::Right));
        let three = tabs.active;
        tabs.open(tab("four"), Place::Split(two, Axis::Down));
        tabs.open(tab("five"), Place::Split(tabs.active, Axis::Right));
        let extent = area(1842., 500.);
        let first = tabs.tree.layout(extent);
        let line = &first.dividers[0];
        let last = first.part(three).unwrap();
        tabs.resize(line, 1000.);
        let next = tabs.tree.layout(extent);
        assert_eq!(next.part(two).unwrap().width, 561.);
        assert_eq!(next.part(three), Some(last));
        tabs.resize(&next.dividers[0], next.dividers[0].middle());
        let next = tabs.tree.layout(extent);
        let left = next.part(1).unwrap().width;
        let right = next.part(two).unwrap().width;
        assert!((left - right).abs() <= 1.);
        assert_eq!(next.part(three), Some(last));
        let small = tabs.tree.layout(area(400., 140.));
        assert!(
            small
                .parts
                .iter()
                .all(|(_, rect)| rect.width > 0. && rect.height > 0.)
        );
        assert_eq!(
            small.part(three).unwrap().x + small.part(three).unwrap().width,
            400.
        );
        assert_eq!(tabs.tree.layout(extent).part(three), Some(last));
    }

    #[test]
    fn moves_the_existing_tab_and_collapses_its_empty_part() {
        let mut tabs = Tabs::single(vec![tab("one"), tab("two"), tab("three")], 1);
        tabs.open(tab("four"), Place::Split(1, Axis::Right));
        let other = tabs.active;
        let before = tabs.clone();
        assert!(!tabs.move_tab(tab("four"), Place::Split(other, Axis::Right)));
        assert_eq!(tabs, before);
        tabs.open(tab("four"), Place::Current);
        assert_eq!(tabs.active, other);
        assert!(tabs.move_tab(tab("four"), Place::At(1, 1)));
        assert!(tabs.move_tab(tab("two"), Place::At(1, 0)));
        assert_eq!(tabs.tree.parts().count(), 1);
        assert_eq!(
            tabs.active_part().tabs,
            ["two", "one", "four", "three"].map(tab)
        );
        tabs.close(1, 0);
        assert_eq!(tabs.active_part().active(), &tab("one"));
    }

    #[test]
    fn job_tabs_are_read_again_next_to_old_and_unknown_ones() {
        let key = |id: &str| Key {
            machine: crate::daemon::MachineId("mac".into()),
            id: Id::try_from(id.to_owned()).unwrap(),
        };
        let id = key("0000000000000001").id;
        let part: Part = serde_json::from_str(
            r#"{"id":1,"selected":3,"tabs":["look",{"session":{"machine":"mac","id":"0000000000000002"}},
            {"job-from-tomorrow":"x"},"jobs",{"new-job":"0000000000000001"},
            {"edit-job":{"machine":"mac","id":"0000000000000003"}}]}"#,
        )
        .unwrap();
        assert_eq!(
            part.tabs,
            [
                Tab::Look,
                Tab::Session(key("0000000000000002")),
                Tab::Jobs,
                Tab::NewJob(id.clone()),
                Tab::EditJob(key("0000000000000003")),
            ]
        );
        assert_eq!(part.active(), &Tab::Jobs);
        let saved = serde_json::to_string(&part).unwrap();
        assert_eq!(serde_json::from_str::<Part>(&saved).unwrap(), part);

        let mut tabs = Tabs::single(vec![Tab::NewJob(id.clone()), Tab::Look], 0);
        tabs.replace(&Tab::NewJob(id.clone()), Tab::Jobs);
        assert_eq!(tabs.active_part().tabs, [Tab::Jobs, Tab::Look]);
        tabs.open(Tab::NewJob(id.clone()), Place::Current);
        tabs.replace(&Tab::NewJob(id), Tab::Jobs);
        assert_eq!(tabs.active_part().tabs, [Tab::Jobs, Tab::Look]);
    }

    #[test]
    fn restores_old_splits_and_repairs_bad_shares_and_unknown_tabs() {
        let mut tabs: Tabs = serde_json::from_str(
            r#"{
            "active":99,
            "tree":{"split":{"axis":"right","ratio":0,"first":{"part":{"id":1,
            "tabs":[{"future-tab":"a"},{"project":"gone"},"look"],"selected":2}},
            "second":{"split":{"axis":"right","children":[
            {"share":0,"tree":{"part":{"id":2,"tabs":[{"project":"kept"}],"selected":23}}},
            {"share":"NaN","tree":{"part":{"id":3,"tabs":["look"]}}},
            {"share":null,"tree":{"part":{"id":4,"tabs":[]}}}
            ]}}}}
        }"#,
        )
        .unwrap();
        tabs.retain(|tab| tab != &Tab::Project("gone".into()));
        assert_eq!(tabs.active_part().active(), &Tab::Look);
        assert_eq!(tabs.tree.parts().count(), 2);
        let layout = tabs.tree.layout(area(1001., 400.));
        assert!(
            layout
                .parts
                .iter()
                .all(|(_, rect)| rect.width.is_finite() && rect.width >= MIN_WIDTH)
        );
        let saved = serde_json::to_string(&tabs).unwrap();
        let mut read: Tabs = serde_json::from_str(&saved).unwrap();
        read.retain(|_| true);
        assert_eq!(read, tabs);
    }
}
