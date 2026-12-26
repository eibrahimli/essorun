//! A full-width message above the body of a page.

use crate::look::{Icon, TextStyle, VisibleText, colours};
use gpui::{
    App, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce, Role, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt as _, Window, div, px, relative,
};

/// A warning with a short heading and a description that can wrap.
#[derive(IntoElement)]
pub struct Notice {
    id: ElementId,
    title: SharedString,
    detail: SharedString,
}

impl Notice {
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        detail: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            detail: detail.into(),
        }
    }
}

impl RenderOnce for Notice {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let title = VisibleText::new(&self.title);
        let detail = VisibleText::new(&self.detail);
        div()
            .id(self.id)
            .test_support()
            .role(Role::Alert)
            .aria_label(title.accessible().clone())
            .aria_description(detail.accessible().clone())
            .w_full()
            .flex()
            .items_start()
            .px(px(16.))
            .pt(px(10.))
            .pb(px(9.))
            .bg(c.raised)
            .border_b_1()
            .border_color(c.line)
            .child(Icon::Warn.at(16., c.text))
            .child(
                title
                    .element(TextStyle::Text12Strong, c.text, c)
                    .id("notice-title")
                    .test_support()
                    .ml(px(10.))
                    .max_w(relative(0.42)),
            )
            .child(
                detail
                    .element(TextStyle::Text12, c.text_quiet, c)
                    .id("notice-detail")
                    .test_support()
                    .ml(px(30.))
                    .flex_1(),
            )
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{AppContext as _, Context, Render, point, size, test::TestWindowExt as _};

    struct Banner;

    impl Render for Banner {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Notice::new(
                "network",
                "Your private network is off.",
                "Turn it on to reach the VPS. You can still read everything, and the agents on this Mac keep working.",
            )
        }
    }

    #[test]
    fn spans_the_page_and_wraps_the_description_in_a_narrow_pane() {
        for width in [1176., 468.] {
            let mut hidden =
                Hidden::layout(Theme::Light, width, 120., |_, cx| cx.new(|_| Banner).into());
            hidden.update(|window, cx| {
                window.render_frame(cx);
                let notice = window.find("network");
                assert_eq!(notice.role(), Some(Role::Alert));
                assert_eq!(notice.label(), Some("Your private network is off."));
                assert!(notice.description().unwrap().ends_with("keep working."));
                assert_eq!(notice.bounds().size.width, px(width));
                let detail = window.find("notice-detail").bounds();
                if width == 1176. {
                    assert_eq!(notice.bounds().size, size(px(width), px(36.)));
                    assert_eq!(
                        window.find("notice-title").bounds().origin,
                        point(px(42.), px(10.5))
                    );
                    assert!((detail.origin.x - px(222.)).abs() <= px(1.));
                } else {
                    assert!(notice.bounds().size.height > px(36.));
                    assert!(detail.size.height > px(16.));
                }
            });
        }
    }
}
