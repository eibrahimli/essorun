//! A selectable file with its path and change count.

use crate::{
    button::Click,
    look::{Icon, TextStyle, colours},
    table_row::page_button,
};
use gpui::{
    App, ClickEvent, ElementId, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, SharedString, StatefulInteractiveElement, Styled, TestSupportExt as _, Window, div,
    prelude::FluentBuilder as _, px, relative,
};

/// A file name and path on one line, with the end of the path kept visible.
#[derive(IntoElement)]
pub struct FileRow {
    id: ElementId,
    name: SharedString,
    path: SharedString,
    count: SharedString,
    stacked: bool,
    selected: bool,
    disabled: bool,
    click: Option<Click>,
    focus: Option<FocusHandle>,
}

impl FileRow {
    pub fn new(
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        path: impl Into<SharedString>,
        count: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            path: path.into(),
            count: count.into(),
            stacked: false,
            selected: false,
            disabled: false,
            click: None,
            focus: None,
        }
    }

    /// Place the path below the file name in a narrow side list.
    pub fn stacked(mut self, stacked: bool) -> Self {
        self.stacked = stacked;
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Lets the parent list move focus between rows with the arrow keys.
    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }

    pub fn on_click(
        mut self,
        click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.click = Some(Box::new(click));
        self
    }
}

impl RenderOnce for FileRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let text = if self.disabled { c.text_faint } else { c.text };
        let quiet = if self.disabled {
            c.text_faint
        } else {
            c.text_quiet
        };
        let label = format!("{}, {}, {}", self.name, self.path, self.count);
        let background = if self.selected { c.selected } else { c.raised };
        let path_min = if self.path.is_empty() { 0. } else { 28. };
        page_button(
            self.id,
            label.into(),
            &c,
            self.disabled,
            self.click,
            background,
        )
        .aria_selected(self.selected)
        .when_some(self.focus, |row, focus| row.track_focus(&focus))
        .when(self.selected, |row| row.bg(c.selected))
        .w_full()
        .h(px(if self.stacked { 42. } else { 26. }))
        .px(px(9.))
        .rounded(px(6.))
        .child(
            div()
                .flex()
                .size_full()
                .items_center()
                .child(
                    div()
                        .w(px(22.))
                        .flex_none()
                        .child(Icon::Files.at(14., quiet)),
                )
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .flex_1()
                        .when(self.stacked, |d| d.flex_col().justify_center())
                        .when(!self.stacked, |d| d.items_center())
                        .mr(px(8.))
                        .overflow_hidden()
                        .child(
                            TextStyle::Text12Medium
                                .line(self.name, text)
                                .id("name")
                                .test_support()
                                .min_w(px(88.))
                                .max_w_full()
                                .flex_shrink_1(),
                        )
                        .child(
                            TextStyle::Text12
                                .line(self.path, c.text_faint)
                                .id("path")
                                .test_support()
                                .text_ellipsis_start()
                                .when(!self.stacked, |d| d.ml(px(8.)))
                                .min_w(px(path_min))
                                .when(self.stacked, |d| d.w_full())
                                .when(!self.stacked, |d| d.flex_1()),
                        ),
                )
                .child(
                    TextStyle::Text12
                        .line(self.count, quiet)
                        .max_w(relative(0.23)),
                ),
        )
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{AppContext as _, Context, Render, Role, test::TestWindowExt as _};
    use std::{cell::Cell, rc::Rc};

    const PATH: &str = "shop/tests/shop/tests/shop/tests/shop/tests/shop/tests/shop/src/auth";
    const LONG_NAME: &str = "session_storage_recovery_tests_for_the_first_three_accounts.rs";

    struct Files(Rc<Cell<u32>>);

    impl Render for Files {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let count = self.0.clone();
            div()
                .id("files")
                .tab_group()
                .child(
                    FileRow::new("file", "session.ts", PATH, "+6 −2")
                        .selected(true)
                        .on_click(move |_, _, _| count.set(count.get() + 1)),
                )
                .child(
                    FileRow::new("disabled", "reset.ts", "src/auth", "+5 −2")
                        .disabled(true)
                        .on_click(|_, _, _| panic!("disabled")),
                )
                .child(FileRow::new(
                    "long",
                    "session_storage_recovery_test.rs",
                    "src",
                    "+4",
                ))
                .child(
                    div()
                        .w(px(270.))
                        .child(FileRow::new("narrow", LONG_NAME, PATH, "+5 −2")),
                )
        }
    }

    #[test]
    fn the_path_is_constrained_but_the_whole_path_names_the_file() {
        let count = Rc::new(Cell::new(0));
        let mut hidden = Hidden::layout(Theme::Dark, 496., 110., |_, cx| {
            cx.new(|_| Files(count.clone())).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let file = window.find("file");
            assert_eq!(file.role(), Some(Role::Button));
            assert_eq!(file.selected(), Some(true));
            assert_eq!(
                file.label(),
                Some(format!("session.ts, {PATH}, +6 −2").as_str())
            );
            assert_eq!(file.bounds().size.height, px(26.));
            let row = window.within("file");
            assert_eq!(row.find("name").bounds().origin.x, px(32.));
            let path = row.find("path").bounds();
            assert_eq!(path.origin.x, px(128.));
            assert!((path.right() - px(446.)).abs() <= px(1.));
            let long = window.within("long");
            let name = long.find("name").bounds();
            let path = long.find("path").bounds();
            assert!(name.size.width > px(170.));
            assert_eq!(name.right() + px(8.), path.left());
            assert_eq!(
                window.find("long").label(),
                Some("session_storage_recovery_test.rs, src, +4"),
            );
            let narrow = window.within("narrow");
            let path = narrow.find("path").bounds();
            assert!(path.size.width >= px(25.));
            assert_eq!(narrow.find("name").bounds().right() + px(8.), path.left());
            assert!(path.right() < window.find("narrow").bounds().right() - px(36.));
            assert_eq!(
                window.find("narrow").label(),
                Some(format!("{LONG_NAME}, {PATH}, +5 −2").as_str()),
            );
            window.press("tab", cx);
            assert!(window.find("file").focused().unwrap());
            window.press("space", cx);
            window.click("file", cx);
            window.click("disabled", cx);
            assert_eq!(count.get(), 2);
        });
    }
}
