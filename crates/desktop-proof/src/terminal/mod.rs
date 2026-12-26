//! A terminal: a program writes into it, and `alacritty_terminal` understands
//! what it writes.

use gpui_kit::{App, Context, IntoElement, ParentElement, Render, Window, div};
use std::path::PathBuf;

pub fn init(_: &mut App) {}

/// What runs in a terminal, and where.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Start {
    /// The program and its arguments. When it is empty, the user's shell runs.
    pub program: Vec<String>,
    /// When it is not given, the terminal starts in the home folder.
    pub folder: Option<PathBuf>,
}

pub struct Terminal {
    start: Start,
}

impl Terminal {
    pub fn new(start: Start, _: &mut Window, _: &mut Context<Self>) -> Self {
        Self { start }
    }
}

impl Render for Terminal {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().child(format!("{:?}", self.start))
    }
}
