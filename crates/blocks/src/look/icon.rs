//! The monochrome icons from the Mac drawings.

use super::colours;
use gpui::{App, Hsla, Styled, Svg, px, svg};

/// A symbol with the same meaning wherever it is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Agent,
    Archive,
    Bell,
    Branch,
    Chat,
    Check,
    Clock,
    Close,
    Contrast,
    Copy,
    Cube,
    Down,
    Edit,
    Effort,
    File,
    Files,
    Folder,
    Gear,
    Key,
    Laptop,
    List,
    Lock,
    Phone,
    Plus,
    Right,
    Server,
    Split,
    SplitDown,
    Terminal,
    Trash,
    Unlock,
    Up,
    Warn,
    Again,
    Continue,
    More,
    Pause,
    Play,
    Stop,
    Write,
    CloseBold,
}

impl Icon {
    pub const ALL: [Self; 40] = [
        Self::Agent,
        Self::Archive,
        Self::Bell,
        Self::Branch,
        Self::Chat,
        Self::Check,
        Self::Clock,
        Self::Close,
        Self::Contrast,
        Self::Copy,
        Self::Cube,
        Self::Down,
        Self::Edit,
        Self::Effort,
        Self::File,
        Self::Files,
        Self::Folder,
        Self::Gear,
        Self::Key,
        Self::Laptop,
        Self::List,
        Self::Lock,
        Self::Phone,
        Self::Plus,
        Self::Right,
        Self::Server,
        Self::Split,
        Self::SplitDown,
        Self::Terminal,
        Self::Trash,
        Self::Unlock,
        Self::Up,
        Self::Warn,
        Self::Again,
        Self::Continue,
        Self::More,
        Self::Pause,
        Self::Play,
        Self::Stop,
        Self::Write,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Archive => "archive",
            Self::Bell => "bell",
            Self::Branch => "branch",
            Self::Chat => "chat",
            Self::Check => "check",
            Self::Clock => "clock",
            Self::Close => "close",
            Self::Contrast => "contrast",
            Self::Copy => "copy",
            Self::Cube => "cube",
            Self::Down => "down",
            Self::Edit => "edit",
            Self::Effort => "effort",
            Self::File => "file",
            Self::Files => "files",
            Self::Folder => "folder",
            Self::Gear => "gear",
            Self::Key => "key",
            Self::Laptop => "laptop",
            Self::List => "list",
            Self::Lock => "lock",
            Self::Phone => "phone",
            Self::Plus => "plus",
            Self::Right => "right",
            Self::Server => "server",
            Self::Split => "split",
            Self::SplitDown => "split down",
            Self::Terminal => "terminal",
            Self::Trash => "trash",
            Self::Unlock => "unlock",
            Self::Up => "up",
            Self::Warn => "warn",
            Self::Again => "again",
            Self::Continue => "continue",
            Self::More => "more",
            Self::Pause => "pause",
            Self::Play => "play",
            Self::Stop => "stop",
            Self::Write => "write",
            Self::CloseBold => "close",
        }
    }

    /// The usual size of the square around the icon.
    pub fn size(self) -> f32 {
        match self {
            Self::Close | Self::CloseBold => 10.,
            Self::List | Self::Split | Self::Gear | Self::Copy | Self::Up => 16.,
            Self::File => 22.,
            _ => 14.,
        }
    }

    /// Draws an icon at its usual size.
    pub fn draw(self, colour: impl Into<Hsla>) -> Svg {
        self.at(self.size(), colour)
    }

    /// Draws an icon at a given size. Drawn sizes keep their own stroke width.
    pub fn at(self, size: f32, colour: impl Into<Hsla>) -> Svg {
        let path = match (self, size) {
            (Self::Agent, _) => "icons/agent.svg",
            (Self::Archive, 15.) => "icons/archive-15.svg",
            (Self::Archive, _) => "icons/archive-14.svg",
            (Self::Bell, _) => "icons/bell.svg",
            (Self::Branch, _) => "icons/branch.svg",
            (Self::Chat, _) => "icons/chat.svg",
            (Self::Check, 11.) => "icons/check-11.svg",
            (Self::Check, 16.) => "icons/check-16.svg",
            (Self::Check, _) => "icons/check-14.svg",
            (Self::Clock, _) => "icons/clock.svg",
            (Self::Close, 12.) => "icons/close-12.svg",
            (Self::Close, _) => "icons/close-10.svg",
            (Self::Contrast, _) => "icons/contrast.svg",
            (Self::Copy, 14.) => "icons/copy-14.svg",
            (Self::Copy, _) => "icons/copy-16.svg",
            (Self::Cube, _) => "icons/cube.svg",
            (Self::Down, 11.) => "icons/down-11.svg",
            (Self::Down, 12.) => "icons/down-12.svg",
            (Self::Down, _) => "icons/down-14.svg",
            (Self::Edit, 16.) => "icons/edit-16.svg",
            (Self::Edit, _) => "icons/edit-14.svg",
            (Self::Effort, _) => "icons/effort.svg",
            (Self::File, _) => "icons/file.svg",
            (Self::Files, _) => "icons/files.svg",
            (Self::Folder, _) => "icons/folder.svg",
            (Self::Gear, 14.) => "icons/gear-14.svg",
            (Self::Gear, _) => "icons/gear-16.svg",
            (Self::Key, 20.) => "icons/key-20.svg",
            (Self::Key, _) => "icons/key-14.svg",
            (Self::Laptop, 16.) => "icons/laptop-16.svg",
            (Self::Laptop, 18.) => "icons/laptop-18.svg",
            (Self::Laptop, _) => "icons/laptop-14.svg",
            (Self::List, _) => "icons/list.svg",
            (Self::Lock, 16.) => "icons/lock-16.svg",
            (Self::Lock, _) => "icons/lock-14.svg",
            (Self::Phone, 18.) => "icons/phone-18.svg",
            (Self::Phone, 20.) => "icons/phone-20.svg",
            (Self::Phone, _) => "icons/phone-14.svg",
            (Self::Plus, 16.) => "icons/plus-16.svg",
            (Self::Plus, 20.) => "icons/plus-20.svg",
            (Self::Plus, _) => "icons/plus-14.svg",
            (Self::Right, 16.) => "icons/right-16.svg",
            (Self::Right, _) => "icons/right-14.svg",
            (Self::Server, 16.) => "icons/server-16.svg",
            (Self::Server, 18.) => "icons/server-18.svg",
            (Self::Server, 20.) => "icons/server-20.svg",
            (Self::Server, _) => "icons/server-14.svg",
            (Self::Split, 14.) => "icons/split-14.svg",
            (Self::Split, _) => "icons/split-16.svg",
            (Self::SplitDown, _) => "icons/split-down.svg",
            (Self::Terminal, _) => "icons/terminal.svg",
            (Self::Trash, _) => "icons/trash.svg",
            (Self::Unlock, _) => "icons/unlock.svg",
            (Self::Up, _) => "icons/up.svg",
            (Self::Warn, 16.) => "icons/warn-16.svg",
            (Self::Warn, _) => "icons/warn-14.svg",
            (Self::Again, _) => "icons/again-14.svg",
            (Self::Continue, _) => "icons/continue-14.svg",
            (Self::More, _) => "icons/more-14.svg",
            (Self::Pause, _) => "icons/pause-14.svg",
            (Self::Play, _) => "icons/play-14.svg",
            (Self::Stop, _) => "icons/stop-14.svg",
            (Self::Write, _) => "icons/write-14.svg",
            (Self::CloseBold, _) => "icons/close-bold.svg",
        };
        svg()
            .path(path)
            .flex_none()
            .size(px(size))
            .text_color(colour)
    }
}

/// The Essorun logo at the two sizes used on the Mac.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Logo {
    Welcome,
    Quiet,
}

impl Logo {
    pub fn draw(self, cx: &App) -> Svg {
        let colours = colours(cx);
        let (width, height, colour) = match self {
            Self::Welcome => (92., 55.724, colours.text),
            Self::Quiet => (64., 38.764, colours.band_off),
        };
        svg()
            .path("icons/logo.svg")
            .flex_none()
            .w(px(width))
            .h(px(height))
            .text_color(colour)
    }
}
