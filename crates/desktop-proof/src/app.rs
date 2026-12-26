//! Reads the options, opens the window and shows one page in it.

use crate::look::{self, Assets, Theme};
use crate::report::{self, Report};
use crate::terminal::{self, Start, Terminal};
use crate::window::{self, Example, MainWindow};
use crate::writing::{self, MessageBox};
use gpui_kit::{
    AnyView, App, AppContext as _, Bounds, Context, Entity, HitboxBehavior, IntoElement,
    KeyBinding, Menu, MenuItem, MouseButton, MouseDownEvent, OsAction, ParentElement as _, Render,
    Styled, TaskExt as _, TitlebarOptions, Window, WindowBounds, WindowOptions, WindowingRequest,
    actions,
    base::input::{Copy, Cut, Paste, Redo, SelectAll, Undo},
    canvas, div, point, px, size,
};
use std::time::{Duration, Instant};

pub const HELP: &str = "\
essorun-desktop-proof [page] [options]

Pages:
  window     The main window (this is shown when no page is given)
  terminal   Only a terminal
  writing    Only the message box

Options:
  --light             The light version
  --parts <number>    The main window with 1, 2 or 4 parts
  --entries <number>  A conversation with so many entries in each part
  --writing           The agent in each part writes all the time
  --folder <path>     Where the terminal starts
  --report            Prints the measured times when the window closes
  --hidden            Opens a window that nobody sees, to measure
  --seconds <number>  Quits by itself after so many seconds
  -- <program> ...    What runs in the terminal, instead of your shell";

/// The size of the drawings.
pub const WIDTH: f32 = 1440.;
pub const HEIGHT: f32 = 900.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Window,
    Terminal,
    Writing,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub page: Page,
    pub theme: Theme,
    pub example: Example,
    pub start: Start,
    pub report: bool,
    pub hidden: bool,
    pub seconds: Option<usize>,
}

impl Options {
    pub fn read(mut arguments: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut options = Self::default();
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                "window" => options.page = Page::Window,
                "terminal" => options.page = Page::Terminal,
                "writing" => options.page = Page::Writing,
                "--light" => options.theme = Theme::Light,
                "--parts" => {
                    options.example.parts = number(&argument, arguments.next())?;
                    if ![1, 2, 4].contains(&options.example.parts) {
                        return Err("--parts must be 1, 2 or 4".into());
                    }
                }
                "--entries" => {
                    options.example.entries = Some(number(&argument, arguments.next())?);
                }
                "--report" => options.report = true,
                "--hidden" => options.hidden = true,
                "--seconds" => options.seconds = Some(number(&argument, arguments.next())?),
                "--writing" => options.example.writing = true,
                "--folder" => {
                    let folder = arguments.next().ok_or("--folder needs a path")?;
                    options.start.folder = Some(folder.into());
                }
                "--" => options.start.program = arguments.by_ref().collect(),
                other => return Err(format!("Unknown option: {other}")),
            }
        }
        Ok(options)
    }
}

fn number(option: &str, value: Option<String>) -> Result<usize, String> {
    value
        .and_then(|value| value.parse().ok())
        .ok_or(format!("{option} needs a number"))
}

/// Everything that has to happen once before the first window opens.
pub fn prepare(theme: Theme, cx: &mut App) {
    gpui_kit::init(cx);
    look::init(theme, cx);
    window::init(cx);
    terminal::init(cx);
    writing::init(cx);
    menus(cx);
}

actions!(essorun, [Quit]);

fn menus(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
    cx.set_menus([
        Menu::new("Essorun").items([MenuItem::action("Quit", Quit)]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::separator(),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
    ]);
}

pub fn titlebar_space() -> impl IntoElement + Styled {
    canvas(
        |bounds, window, _| {
            (bounds.top() == px(0.)).then(|| window.insert_hitbox(bounds, HitboxBehavior::Normal))
        },
        |_, hitbox, window, _| {
            let Some(hitbox) = hitbox else { return };
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase.bubble()
                    && event.button == MouseButton::Left
                    && hitbox.is_hovered_at(event.position, window)
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    // The test window cannot move.
                    if !cfg!(test) {
                        if event.click_count == 2 {
                            window.titlebar_double_click();
                        } else {
                            // AppKit needs the original mouse-down to track the drag.
                            window.start_window_move();
                        }
                    }
                }
            });
        },
    )
}

struct WritingPage(Entity<MessageBox>);

impl Render for WritingPage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_start()
            .child(titlebar_space().flex_1().h(px(34.)))
            .child(self.0.clone())
            .child(titlebar_space().flex_1().h(px(34.)))
    }
}

/// Makes the page that fills the window.
pub fn page(options: &Options, window: &mut Window, cx: &mut App) -> AnyView {
    match options.page {
        Page::Window => cx
            .new(|cx| MainWindow::new(options.example.clone(), window, cx))
            .into(),
        Page::Terminal => cx
            .new(|cx| Terminal::new(options.start.clone(), window, cx).with_titlebar())
            .into(),
        Page::Writing => {
            let message = cx.new(|cx| MessageBox::new("Write to Codex", window, cx));
            cx.new(|_| WritingPage(message)).into()
        }
    }
}

fn window_options(hidden: bool, cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(WIDTH), px(HEIGHT)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some("Essorun".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(14.), px(11.))),
        }),
        window_min_size: Some(size(px(800.), px(500.))),
        app_owns_titlebar_drag: true,
        show: !hidden,
        focus: !hidden,
        ..Default::default()
    }
}

pub fn run(options: Options, start: Instant) {
    let mut app = gpui_kit::application().with_assets(Assets);
    if options.hidden {
        // No icon in the Dock, and the app never comes to the front.
        app = app.with_windowing(WindowingRequest::Headless);
    }
    app.run(move |cx: &mut App| {
        prepare(options.theme, cx);
        cx.set_global(Report::new(start));
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        if options.report {
            cx.on_app_quit(|cx| {
                report::print(cx);
                async {}
            })
            .detach();
        }
        if let Some(seconds) = options.seconds {
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_secs(seconds as u64))
                    .await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        }
        if !options.hidden {
            cx.activate(true);
        }
        let opening = gpui_kit::open_window(window_options(options.hidden, cx), cx, {
            let options = options.clone();
            move |window, cx| {
                let view = page(&options, window, cx);
                cx.new(|_| look::Surface::new(view))
            }
        });
        cx.spawn(async move |cx| {
            let (window, _) = opening.await?;
            if options.report {
                cx.update(|cx| cx.global::<Report>().window_is_ready());
                window.update(cx, |_, window, _| report::watch(window))?;
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{HeadlessAppContext, Keystroke, OsAction, OwnedMenuItem};
    use std::sync::Arc;

    fn read(arguments: &[&str]) -> Result<Options, String> {
        Options::read(arguments.iter().map(|argument| argument.to_string()))
    }

    #[test]
    fn options_choose_the_page_and_the_theme() {
        assert_eq!(read(&[]).unwrap(), Options::default());
        let options = read(&["terminal", "--light"]).unwrap();
        assert_eq!(options.page, Page::Terminal);
        assert_eq!(options.theme, Theme::Light);
        assert!(read(&["--unknown"]).is_err());
    }

    #[test]
    fn options_describe_the_example() {
        let options = read(&["--parts", "4", "--entries", "10000", "--writing"]).unwrap();
        assert_eq!(options.example.parts, 4);
        assert_eq!(options.example.entries, Some(10_000));
        assert!(options.example.writing);
        assert!(read(&["--parts", "3"]).is_err());
        assert_eq!(read(&["--seconds", "5"]).unwrap().seconds, Some(5));
        assert!(read(&["--entries"]).is_err());
    }

    #[test]
    fn everything_after_two_dashes_runs_in_the_terminal() {
        let options = read(&["terminal", "--folder", "/tmp", "--", "ls", "--light"]).unwrap();
        assert_eq!(options.start.folder, Some("/tmp".into()));
        assert_eq!(options.start.program, ["ls", "--light"]);
        assert_eq!(options.theme, Theme::Dark);
    }

    #[test]
    fn the_app_owns_titlebar_dragging() {
        let mut cx = HeadlessAppContext::new(Arc::new(gpui_platform_apple::AppleTextSystem::new()));
        cx.update(|cx| assert!(window_options(true, cx).app_owns_titlebar_drag));
    }

    #[test]
    fn the_app_has_quit_and_standard_edit_menus() {
        let mut cx = HeadlessAppContext::new(Arc::new(gpui_platform_apple::AppleTextSystem::new()));
        cx.update(|cx| {
            prepare(Theme::Dark, cx);
            let menus = cx.get_menus().unwrap();
            assert_eq!(menus.len(), 2);
            assert_eq!(menus[0].name, "Essorun");
            let [
                OwnedMenuItem::Action {
                    name,
                    action,
                    os_action: None,
                    ..
                },
            ] = menus[0].items.as_slice()
            else {
                panic!("expected a Quit menu item");
            };
            assert_eq!(name, "Quit");
            assert!(cx.is_action_available(action.as_ref()));
            let quit_key = Keystroke::parse("cmd-q").unwrap();
            assert!(
                cx.all_bindings_for_input(&[quit_key])
                    .iter()
                    .any(|binding| { binding.action().partial_eq(action.as_ref()) })
            );

            assert_eq!(menus[1].name, "Edit");
            let expected = [
                ("Undo", OsAction::Undo),
                ("Redo", OsAction::Redo),
                ("Cut", OsAction::Cut),
                ("Copy", OsAction::Copy),
                ("Paste", OsAction::Paste),
                ("Select All", OsAction::SelectAll),
            ];
            let items = menus[1]
                .items
                .iter()
                .filter(|item| !matches!(item, OwnedMenuItem::Separator));
            assert_eq!(items.clone().count(), expected.len());
            for (item, (label, os)) in items.zip(expected) {
                assert!(
                    matches!(
                        item,
                        OwnedMenuItem::Action { name, os_action: Some(action), .. }
                            if name == label && *action == os
                    ),
                    "{label}"
                );
            }
        });
    }
}
