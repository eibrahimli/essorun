use crate::{app, testing::DesktopTest};
use essorun_blocks::look::{Theme, ThemePreference, colours, theme_preference};
use essorun_desktop::{
    memory::Look,
    tabs::{Tab, Tabs},
};
use gpui_kit::{Role, point, px, test::TestWindowExt as _};

#[test]
fn look_uses_the_drawn_places_and_applies_mouse_and_keyboard_choices() {
    let mut memory = app::drawn_memory();
    memory.tabs = Tabs::single(vec![Tab::Look], 0);
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., memory, false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("look-navigation").bounds().origin,
            point(px(272.), px(168.))
        );
        assert_eq!(
            window.find("look-content").bounds().origin,
            point(px(500.), px(62.))
        );
        let system = window.find("look-system");
        assert_eq!(system.role(), Some(Role::RadioButton));
        assert_eq!(system.checked(), Some(true));
        let preview = window.within("look-system").find("preview").bounds();
        assert_eq!(preview.origin, point(px(968.), px(154.)));

        window.click("look-dark", cx);
        assert_eq!(app.state.read(cx).memory().look, Look::Dark);
        window.press("right", cx);
        assert_eq!(app.state.read(cx).memory().look, Look::Light);
        assert_eq!(colours(cx).theme, Theme::Light);
        window.press("right", cx);
        assert_eq!(app.state.read(cx).memory().look, Look::System);
        assert_eq!(theme_preference(cx), ThemePreference::System);
        window.click("look-light", cx);

        window.within("settings-navigation").click("devices", cx);
        assert_eq!(window.find("look-navigation").selected(), Some(true));
    });
    let remembered = app
        .hidden
        .update(|_, cx| serde_json::to_string(app.state.read(cx).memory()).unwrap());
    let memory = serde_json::from_str(&remembered).unwrap();
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., memory, false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("look-light").checked(), Some(true));
    });
}
