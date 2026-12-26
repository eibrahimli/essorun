//! A label with one or two aligned values.

use crate::{
    look::{TextStyle, colours, text::Spacing},
    status::Status,
    table_row::divider,
};
use gpui::{
    AnyElement, App, Div, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    Role, SharedString, Stateful, StatefulInteractiveElement, Styled, TestSupportExt as _, Window,
    div, prelude::FluentBuilder as _, px, relative,
};

/// The way a value is written in a fact row.
pub enum FactValue {
    Text(SharedString),
    Quiet(SharedString),
    Code(SharedString),
    Paragraph(SharedString),
    Element(AnyElement),
}

impl FactValue {
    /// Uses an element that supplies its own accessible role and name.
    pub fn element(value: impl IntoElement) -> Self {
        Self::Element(value.into_any_element())
    }

    fn cell(
        self,
        id: &'static str,
        role: Role,
        large: bool,
        cx: &App,
    ) -> gpui::base::ObservedElement<Stateful<Div>> {
        let cell = div()
            .id(id)
            .test_support()
            .min_w_0()
            .pr(px(10.))
            .overflow_hidden();
        let c = colours(cx);
        let text = if large {
            TextStyle::Text13
        } else {
            TextStyle::Text12
        };
        let code = if large {
            TextStyle::Code13
        } else {
            TextStyle::Code12
        };
        let (value, content) = match self {
            Self::Text(value) => (value.clone(), text.line(value, c.text)),
            Self::Quiet(value) => (value.clone(), text.line(value, c.text_quiet)),
            Self::Code(value) => (value.clone(), code.line(value, c.text)),
            Self::Paragraph(value) => (
                value.clone(),
                TextStyle::Text13.paragraph(value, c.text, Spacing::Loose),
            ),
            Self::Element(value) => return cell.child(value),
        };
        cell.role(role).aria_label(value).child(content)
    }
}

enum Layout {
    Detail,
    Machine,
    Columns(FactValue),
}

/// A fact in a detail pane, a machine box or a table with two value columns.
#[derive(IntoElement)]
pub struct FactRow {
    id: ElementId,
    label: SharedString,
    value: FactValue,
    layout: Layout,
    mark: Option<Status>,
    end: Option<AnyElement>,
    divider: bool,
    heading: bool,
}

impl FactRow {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, value: FactValue) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            value,
            layout: Layout::Detail,
            mark: None,
            end: None,
            divider: false,
            heading: false,
        }
    }

    pub fn machine(mut self) -> Self {
        self.layout = Layout::Machine;
        self
    }

    pub fn columns(mut self, second: FactValue) -> Self {
        self.layout = Layout::Columns(second);
        self.divider = true;
        self
    }

    pub fn heading(mut self) -> Self {
        self.heading = true;
        self
    }

    pub fn mark(mut self, mark: Status) -> Self {
        self.mark = Some(mark);
        self
    }

    pub fn end(mut self, end: impl IntoElement) -> Self {
        self.end = Some(end.into_any_element());
        self
    }

    pub fn divider(mut self, divider: bool) -> Self {
        self.divider = divider;
        self
    }
}

impl RenderOnce for FactRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let marked = self.mark.is_some();
        let paragraph = matches!(&self.value, FactValue::Paragraph(_));
        let (large, label_width, min_height, inset) = match &self.layout {
            Layout::Detail => (false, 76., 25., if paragraph { 1. } else { 0. }),
            Layout::Machine => (false, 184., if marked { 26. } else { 36. }, 0.),
            Layout::Columns(_) => (true, 188., 34., 0.),
        };
        let label_colour = if large || matches!(&self.layout, Layout::Machine) {
            if marked { c.text } else { c.text_quiet }
        } else {
            c.text_faint
        };
        let label_style = if large {
            TextStyle::Text13
        } else if marked {
            TextStyle::Text12Medium
        } else {
            TextStyle::Text12
        };
        let is_table = matches!(&self.layout, Layout::Columns(_));
        let row = div()
            .id(self.id)
            .test_support()
            .role(if is_table { Role::Row } else { Role::Group })
            .aria_label(self.label.clone())
            .relative()
            .flex()
            .w_full()
            .min_h(px(min_height))
            .when(matches!(&self.layout, Layout::Detail), |row| {
                row.items_start().pb(px(if paragraph { 6. } else { 5. }))
            })
            .when(!matches!(&self.layout, Layout::Detail), |row| {
                row.items_center()
            })
            .child(
                div()
                    .id("label")
                    .test_support()
                    .when(is_table && !self.heading, |label| {
                        label.role(Role::Cell).aria_label(self.label.clone())
                    })
                    .flex_none()
                    .w(px(label_width))
                    .max_w(relative(if is_table { 0.28 } else { 0.42 }))
                    .pr(px(10.))
                    .pt(px(inset))
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .children(self.mark)
                    .child(label_style.line(self.label, label_colour)),
            );
        let value_role = if self.heading {
            Role::ColumnHeader
        } else {
            Role::Cell
        };
        let row = match self.layout {
            Layout::Columns(second) => row
                .child(
                    self.value
                        .cell("value", value_role, large, cx)
                        .flex_none()
                        .w(px(332.))
                        .max_w(relative(0.38)),
                )
                .child(second.cell("second", value_role, large, cx).flex_1()),
            Layout::Detail | Layout::Machine => row
                .child(self.value.cell("value", Role::Label, large, cx).flex_1())
                .when_some(self.end, |row, end| {
                    row.child(div().max_w(relative(0.36)).child(end))
                }),
        };
        row.when(self.divider, |row| row.child(divider(c.line)))
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{button::Button, look::Theme, status::State, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    struct Facts;

    impl Render for Facts {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().id("facts").tab_group()
                .child(div().w(px(687.))
                    .child(FactRow::new("task", "Task", FactValue::Paragraph(
                        "Update all packages to the newest small version. Run the tests after each one, and undo a package when they fail.".into(),
                    )))
                    .child(FactRow::new("runs", "Runs", FactValue::Text("Every day at 04:00, in your home time".into()))))
                .child(div().w(px(632.)).child(FactRow::new("agent", "Codex", FactValue::Quiet("Ready, 4 models".into()))
                    .machine().mark(Status::new("status", "Ready", State::Passed))
                    .end(Button::new("remove", "Remove").on_click(|_, _, _| {}))))
                .child(FactRow::new("heading", "", FactValue::Text("VPS".into())).columns(FactValue::Text("Mac".into())).heading())
                .child(FactRow::new("folder", "Folder", FactValue::Code("~/projects/shop".into()))
                    .columns(FactValue::Code("~/Code/shop".into())))
        }
    }

    #[test]
    fn detail_wraps_and_machine_and_table_values_keep_their_columns() {
        let mut hidden = Hidden::layout(Theme::Dark, 1128., 155., |_, cx| cx.new(|_| Facts).into());
        hidden.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find_by_label("Task").role(), Some(Role::Group));
            let paragraph = window.within("task").find("value");
            assert_eq!(paragraph.role(), Some(Role::Label));
            assert!(
                paragraph
                    .label()
                    .unwrap()
                    .starts_with("Update all packages")
            );
            let task = paragraph.bounds();
            assert_eq!(task.origin.x, px(76.));
            assert!((task.size.height - px(40.)).abs() <= px(1.), "{task:?}");
            assert!((window.find("runs").bounds().origin.y - px(46.)).abs() <= px(1.));
            assert_eq!(
                window.within("agent").find("value").bounds().origin.x,
                px(184.)
            );
            assert_eq!(window.find_by_label("Ready").role(), Some(Role::Image));
            assert_eq!(
                window.within("agent").find("value").label(),
                Some("Ready, 4 models")
            );
            let runs = window.find_by_label("Every day at 04:00, in your home time");
            assert_eq!(runs.role(), Some(Role::Label));
            assert_eq!(
                window.within("heading").find("value").role(),
                Some(Role::ColumnHeader)
            );
            assert_eq!(window.find_by_label("VPS").role(), Some(Role::ColumnHeader));
            assert_eq!(window.find_by_label("Mac").role(), Some(Role::ColumnHeader));
            let folder = window.within("folder");
            assert_eq!(folder.find("label").label(), Some("Folder"));
            assert_eq!(folder.find("value").label(), Some("~/projects/shop"));
            assert_eq!(folder.find("second").label(), Some("~/Code/shop"));
            assert_eq!(folder.find("value").bounds().origin.x, px(188.));
            assert_eq!(folder.find("second").bounds().origin.x, px(520.));
            assert_eq!(folder.find("divider").bounds().size.width, px(1128.));
            window.press("tab", cx);
            assert_eq!(window.find_by_label("Remove").focused(), Some(true));
        });
    }
}
