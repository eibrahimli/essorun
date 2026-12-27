//! Bordered actions for tools beside the title of a conversation.

use crate::{
    button::{Click, on_click},
    choice::{control_icon, control_icon_width, menu_trigger},
    look::{Icon, TextStyle, colours, focus_border},
};
use gpui::{
    App, ClickEvent, ElementId, InteractiveElement, IntoElement, ParentElement, Pixels, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled, Window, base,
    prelude::FluentBuilder as _, px,
};

const PADDING: f32 = 9.;
const GAP: f32 = 6.;

/// An icon and label, optionally followed by a count.
#[derive(IntoElement)]
pub struct ToolButton {
    id: ElementId,
    label: SharedString,
    icon: Icon,
    count: Option<usize>,
    icon_only: bool,
    open: Option<bool>,
    menu: bool,
    disabled: bool,
    click: Option<Click>,
}

impl ToolButton {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, icon: Icon) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon,
            count: None,
            icon_only: false,
            open: None,
            menu: false,
            disabled: false,
            click: None,
        }
    }

    pub fn count(mut self, count: usize) -> Self {
        self.count = Some(count);
        self
    }

    /// Hides the visible label and keeps the icon, count and accessible name.
    pub fn icon_only(mut self, icon_only: bool) -> Self {
        self.icon_only = icon_only;
        self
    }

    /// The space this button needs before its contents are shortened.
    pub fn ideal_width(&self, window: &Window) -> Pixels {
        let mut width = px(2. * (PADDING + 1.) + control_icon_width(self.icon));
        if !self.icon_only {
            width += px(GAP) + TextStyle::Text12.line_width(self.label.clone(), window);
        }
        if let Some(count) = self.count {
            width += px(GAP) + TextStyle::Text12.line_width(count.to_string(), window);
        }
        width
    }

    /// Reports whether the tool's menu or panel is open.
    pub fn open(mut self, open: bool) -> Self {
        self.open = Some(open);
        self
    }

    /// The tool opens a menu and shows a bright border while it is open.
    pub fn menu(mut self) -> Self {
        self.menu = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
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

impl RenderOnce for ToolButton {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let open = self.open.unwrap_or(false);
        let (text, icon) = if self.disabled {
            (c.text_faint, c.text_faint)
        } else {
            (c.text, c.text_quiet)
        };
        let name = self.count.map_or_else(
            || self.label.clone(),
            |count| format!("{}, {count}", self.label).into(),
        );
        let button = base::Button::new(self.id)
            .accessibility_label(name)
            .disabled(self.disabled)
            .when(self.menu, |b| menu_trigger(b, open))
            .when_some(self.open.filter(|_| !self.menu), |b, open| {
                b.aria_expanded(open)
            })
            .h(px(24.))
            .min_w_0()
            .max_w_full()
            .gap(px(GAP))
            .px(px(PADDING))
            .border_1()
            .border_color(if self.menu && open && !self.disabled {
                c.text
            } else {
                c.line
            })
            .rounded(px(6.))
            .when(open && !self.menu, |b| b.bg(c.selected))
            .when(!self.disabled, |b| {
                focus_border(
                    b.cursor_pointer().hover(move |style| style.bg(c.selected)),
                    c.text,
                )
            })
            .child(control_icon(self.icon, icon))
            .when(!self.icon_only, |b| {
                b.child(TextStyle::Text12.line(self.label, text))
            })
            .when_some(self.count, |b, count| {
                b.child(
                    TextStyle::Text12
                        .line(count.to_string(), c.text_faint)
                        .flex_none(),
                )
            });
        on_click(button, self.click)
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render, Role, div,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    #[derive(Default)]
    struct Tools {
        terminal: bool,
        files: bool,
        compact: bool,
    }

    impl Render for Tools {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("tools")
                .tab_group()
                .flex()
                .gap(px(4.))
                .child(
                    ToolButton::new("terminal", "Terminal", Icon::Terminal)
                        .icon_only(self.compact)
                        .menu()
                        .open(self.terminal)
                        .on_click(cx.listener(|tools, _: &ClickEvent, _, cx| {
                            tools.terminal = !tools.terminal;
                            cx.notify();
                        })),
                )
                .child(
                    ToolButton::new("files", "Changed files", Icon::Files)
                        .icon_only(self.compact)
                        .count(4)
                        .open(self.files)
                        .on_click(cx.listener(|tools, _: &ClickEvent, _, cx| {
                            tools.files = !tools.files;
                            cx.notify();
                        })),
                )
        }
    }

    #[test]
    fn tools_keep_their_places_when_opened_and_announce_the_count() {
        let mut hidden = Hidden::layout(Theme::Light, 240., 40., |_, cx| {
            cx.new(|_| Tools::default()).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let terminal = window.find_by_label("Terminal").bounds();
            let files = window.find_by_label("Changed files, 4");
            assert_eq!(files.role(), Some(Role::Button));
            assert_eq!(files.expanded(), Some(false));
            assert_eq!(window.find("terminal").expanded(), Some(false));
            assert_eq!(files.bounds().size.height, px(24.));
            assert!((terminal.size.width - px(85.5)).abs() <= px(1.));
            assert!((files.bounds().size.width - px(121.29)).abs() <= px(1.));
            window.press("tab", cx);
            window.press("enter", cx);
            assert_eq!(window.find("terminal").expanded(), Some(true));
            assert_eq!(window.find("terminal").bounds(), terminal);
            window.click("files", cx);
            assert_eq!(window.find("files").expanded(), Some(true));
            assert_eq!(window.find("files").bounds(), files.bounds());
            window.click("files", cx);
            assert_eq!(window.find("files").expanded(), Some(false));
        });
    }

    #[test]
    fn compact_tools_keep_their_names_count_and_keyboard_action() {
        let mut hidden = Hidden::layout(Theme::Light, 240., 40., |_, cx| {
            cx.new(|_| Tools {
                compact: true,
                ..Tools::default()
            })
            .into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let terminal = window.find_by_label("Terminal").bounds();
            let files = window.find_by_label("Changed files, 4");
            assert_eq!(files.role(), Some(Role::Button));
            assert!(terminal.size.width < px(32.));
            assert!((files.bounds().size.width - terminal.size.width) > px(8.));
            assert!(files.bounds().size.width < px(45.));
            window.press("tab", cx);
            window.press("tab", cx);
            window.press("enter", cx);
            assert_eq!(
                window.find_by_label("Changed files, 4").expanded(),
                Some(true)
            );
        });
    }

    #[test]
    #[ignore = "requires Metal to check pixels"]
    fn the_open_menu_colours_all_four_edges() {
        let mut hidden = Hidden::open(Theme::Dark, 240., 40., |_, cx| {
            cx.new(|_| Tools::default()).into()
        });
        let before = hidden.picture("tool-button-closed");
        let bounds = hidden.update(|window, cx| {
            window.click("terminal", cx);
            window.find("terminal").bounds()
        });
        let after = hidden.picture("tool-button-open");
        let right = (2. * f32::from(bounds.right())) as u32;
        for (x, y) in [(right / 2, 0), (0, 24), (right / 2, 47), (right - 1, 24)] {
            assert_ne!(before.get_pixel(x, y), after.get_pixel(x, y));
        }
    }
}
