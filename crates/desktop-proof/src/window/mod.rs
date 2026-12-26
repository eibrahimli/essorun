//! The main window: the list on the left, tabs in parts that can be split, and
//! conversations.

use gpui_kit::{App, Context, IntoElement, ParentElement, Render, Window, div};

pub fn init(_: &mut App) {}

/// What the main window shows. Nothing in it is real.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Example {
    pub parts: usize,
    /// Without a number, each conversation is the one of the drawing.
    pub entries: Option<usize>,
    /// The agent in each part writes all the time.
    pub writing: bool,
}

impl Default for Example {
    fn default() -> Self {
        Self {
            parts: 1,
            entries: None,
            writing: false,
        }
    }
}

pub struct MainWindow {
    example: Example,
}

impl MainWindow {
    pub fn new(example: Example, _: &mut Window, _: &mut Context<Self>) -> Self {
        Self { example }
    }
}

impl Render for MainWindow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().child(format!("{:?}", self.example))
    }
}
