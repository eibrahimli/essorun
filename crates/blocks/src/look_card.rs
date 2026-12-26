//! Look cards for choosing how the app follows the Mac appearance.

use crate::{
    look::{Colours, TextStyle, Theme, ThemePreference, colours, focus_ring},
    switch::Change,
};
use gpui::{
    App, Axis, Div, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window, base, div,
    prelude::FluentBuilder as _, px,
};

/// A group of look cards with one tab stop and selection by arrow keys.
pub fn look_group(id: impl Into<ElementId>, label: impl Into<SharedString>) -> base::RadioGroup {
    base::RadioGroup::new(id)
        .axis(Axis::Horizontal)
        .aria_label(label)
        .flex()
        .min_w_0()
        .max_w_full()
        .gap(px(20.))
}

/// A choice with a miniature preview of one or both appearances.
#[derive(IntoElement)]
pub struct LookCard {
    id: ElementId,
    label: SharedString,
    preference: ThemePreference,
    selected: bool,
    disabled: bool,
    change: Option<Change<ThemePreference>>,
}

impl LookCard {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        preference: ThemePreference,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            preference,
            selected: false,
            disabled: false,
            change: None,
        }
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_change(
        mut self,
        change: impl Fn(&ThemePreference, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.change = Some(Box::new(change));
        self
    }
}

impl RenderOnce for LookCard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let style = if self.selected {
            TextStyle::Text13Strong
        } else {
            TextStyle::Text13
        };
        let text = if self.disabled {
            c.text_faint
        } else if self.selected {
            c.text
        } else {
            c.text_quiet
        };
        let preview = div()
            .id("preview")
            .test_support()
            .flex()
            .w_full()
            .h(px(132.))
            .relative()
            .when(self.preference != ThemePreference::Light, |d| {
                d.child(preview_half(Theme::Dark, self.preference))
            })
            .when(self.preference != ThemePreference::Dark, |d| {
                d.child(preview_half(Theme::Light, self.preference))
            })
            .when(self.preference != ThemePreference::System, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(c.line),
                )
            });

        let focus = window
            .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        base::Radio::new(self.id)
            .track_focus(&focus)
            .accessibility_label(self.label.clone())
            .checked(self.selected)
            .disabled(self.disabled)
            .flex()
            .flex_col()
            .min_w_0()
            .w(px(212.))
            .rounded(px(14.))
            .gap(px(11.))
            .when(self.disabled, |b| b.bg(c.selected))
            .when(!self.disabled, |b| {
                b.relative()
                    .cursor_pointer()
                    .hover(move |style| style.bg(c.selected))
                    .child(focus_ring(px(14.), px(0.), c.text, &focus))
            })
            .when_some(self.change, |b, change| {
                b.on_change(move |_, _, window, cx| change(&self.preference, window, cx))
            })
            .child(
                div()
                    .w_full()
                    .p(px(3.))
                    .rounded(px(14.))
                    .border_1()
                    .border_color(if self.selected {
                        text
                    } else {
                        c.text.opacity(0.)
                    })
                    .child(preview),
            )
            .child(style.line(self.label, text).text_center())
    }
}

fn preview_half(theme: Theme, preference: ThemePreference) -> Div {
    let c = Colours::new(theme);
    let (left, right) = match (preference, theme) {
        (ThemePreference::System, Theme::Dark) => (12., 8.),
        (ThemePreference::System, Theme::Light) => (8., 12.),
        _ => (12., 12.),
    };
    let line = if preference == ThemePreference::System {
        1.
    } else {
        0.9
    };
    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .pl(px(left))
        .pr(px(right))
        .pt(px(16.))
        .pb(px(12.))
        .bg(c.background)
        .when(preference != ThemePreference::System, |d| {
            d.rounded(px(10.))
        })
        .when(preference == ThemePreference::System, |d| match theme {
            Theme::Dark => d.rounded_l(px(10.)),
            Theme::Light => d.rounded_r(px(10.)),
        })
        .child(
            div()
                .w(gpui::relative(line))
                .h(px(5.))
                .rounded(px(2.))
                .bg(c.text),
        )
        .child(
            div()
                .mt(px(4.))
                .w(gpui::relative(line * 0.7))
                .h(px(4.))
                .rounded(px(2.))
                .bg(c.text_faint),
        )
        .child(
            div()
                .mt(px(13.))
                .w(gpui::relative(line * 0.8))
                .h(px(5.))
                .rounded(px(2.))
                .bg(c.text),
        )
        .child(
            div()
                .mt(px(4.))
                .w(gpui::relative(line * 0.56))
                .h(px(4.))
                .rounded(px(2.))
                .bg(c.text_faint),
        )
        .child(
            div()
                .mt_auto()
                .w_full()
                .h(px(16.))
                .rounded(px(5.))
                .bg(c.main_button),
        )
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::testing::Hidden;
    use gpui::{
        AppContext as _, Context, Render, Role, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    struct Look(ThemePreference);

    impl Render for Look {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let owner = cx.entity();
            div()
                .id("appearance")
                .tab_group()
                .flex()
                .items_start()
                .child(
                    look_group("look", "Look").children(
                        [
                            ("Dark", ThemePreference::Dark),
                            ("Light", ThemePreference::Light),
                            ("Same as Mac", ThemePreference::System),
                        ]
                        .map(|(name, choice)| {
                            let owner = owner.clone();
                            LookCard::new(name, name, choice)
                                .selected(self.0 == choice)
                                .on_change(move |choice, _, cx| {
                                    owner.update(cx, |look, cx| {
                                        look.0 = *choice;
                                        cx.notify();
                                    })
                                })
                        }),
                    ),
                )
        }
    }

    #[test]
    fn look_cards_have_one_tab_stop_and_follow_the_arrows() {
        let mut hidden = Hidden::layout(Theme::Dark, 700., 170., |_, cx| {
            cx.new(|_| Look(ThemePreference::System)).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            let dark = window.find_by_label("Dark");
            let system = window.find_by_label("Same as Mac");
            let preview = window.within("Dark").find("preview").bounds();
            assert_eq!(system.role(), Some(Role::RadioButton));
            assert_eq!(system.checked(), Some(true));
            assert_eq!(preview.origin - dark.bounds().origin, point(px(4.), px(4.)));
            assert_eq!(preview.size, size(px(204.), px(132.)));
            assert_eq!(system.bounds().left() - dark.bounds().left(), px(464.));
            window.press("tab", cx);
            assert_eq!(window.find("Same as Mac").focused(), Some(true));
            window.press("left", cx);
            assert_eq!(window.find("Light").checked(), Some(true));
            window.click("Dark", cx);
            assert_eq!(window.find("Dark").checked(), Some(true));
        });
    }
    #[test]
    #[ignore = "requires Metal to check pixels"]
    fn matching_and_split_previews_round_their_own_corners() {
        for (theme, opposite) in [(Theme::Dark, "Light"), (Theme::Light, "Dark")] {
            let mut hidden = Hidden::open(theme, 700., 170., |_, cx| {
                cx.new(|_| Look(ThemePreference::System)).into()
            });
            let (single, split) = hidden.update(|window, cx| {
                window.render_frame(cx);
                (
                    window.within(opposite).find("preview").bounds(),
                    window.within("Same as Mac").find("preview").bounds(),
                )
            });
            let picture = hidden.picture(&format!("look-corners-{theme:?}"));
            let outside = picture.get_pixel(1390, 0);
            let sample = |x, y| picture.get_pixel((2. * f32::from(x)) as u32, y);
            assert_eq!(sample(single.left() + px(1.), 10), outside);
            assert_ne!(sample(single.left() + px(1.), 38), outside);
            let edge = if theme == Theme::Dark {
                split.right() - px(2.)
            } else {
                split.left() + px(1.)
            };
            assert_eq!(sample(edge, 10), outside);
            assert_ne!(sample(edge, 38), outside);
        }
    }
}
