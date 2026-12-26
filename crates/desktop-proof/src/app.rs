//! Reads the options, opens the window and shows one page in it.

use crate::look::{self, Assets, Theme};
use crate::terminal::{self, Start, Terminal};
use crate::window::{self, Example, MainWindow};
use crate::writing::{self, MessageBox};
use gpui_kit::{
    AnyView, App, AppContext as _, Bounds, TaskExt as _, TitlebarOptions, Window, WindowBounds,
    WindowOptions, point, px, size,
};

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
}

/// Makes the page that fills the window.
pub fn page(options: &Options, window: &mut Window, cx: &mut App) -> AnyView {
    match options.page {
        Page::Window => cx
            .new(|cx| MainWindow::new(options.example.clone(), window, cx))
            .into(),
        Page::Terminal => cx
            .new(|cx| Terminal::new(options.start.clone(), window, cx))
            .into(),
        Page::Writing => cx
            .new(|cx| MessageBox::new("Write to Codex", window, cx))
            .into(),
    }
}

pub fn window_options(cx: &App) -> WindowOptions {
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
        ..Default::default()
    }
}

pub fn run(options: Options) {
    gpui_kit::application()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            prepare(options.theme, cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let window_options = window_options(cx);
            gpui_kit::open_window(window_options, cx, move |window, cx| {
                let view = page(&options, window, cx);
                cx.new(|_| look::Surface::new(view))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(read(&["--entries"]).is_err());
    }

    #[test]
    fn everything_after_two_dashes_runs_in_the_terminal() {
        let options = read(&["terminal", "--folder", "/tmp", "--", "ls", "--light"]).unwrap();
        assert_eq!(options.start.folder, Some("/tmp".into()));
        assert_eq!(options.start.program, ["ls", "--light"]);
        assert_eq!(options.theme, Theme::Dark);
    }
}
