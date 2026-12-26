//! The sessions of the drawings. Nothing here is real.

use super::blocks::Mark;

/// One session, as the list, its tab and its header show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    /// Its place in [`SESSIONS`], or a higher number for a new session.
    pub id: usize,
    pub title: &'static str,
    pub project: &'static str,
    pub branch: &'static str,
    pub machine: &'static str,
    pub agent: Agent,
    pub mark: Mark,
    pub changed_files: usize,
}

/// An agent with the choices that the row below the message box shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    Codex,
    ClaudeCode,
    OpenCode,
}

impl Agent {
    pub fn name(self) -> &'static str {
        match self {
            Agent::Codex => "Codex",
            Agent::ClaudeCode => "Claude Code",
            Agent::OpenCode => "OpenCode",
        }
    }

    pub fn placeholder(self) -> &'static str {
        match self {
            Agent::Codex => "Write to Codex",
            Agent::ClaudeCode => "Write to Claude Code",
            Agent::OpenCode => "Write to OpenCode",
        }
    }

    pub fn model(self) -> &'static str {
        match self {
            Agent::ClaudeCode => "Opus 5.6",
            Agent::Codex | Agent::OpenCode => "GPT-6.3-Astra",
        }
    }

    pub fn permission(self) -> &'static str {
        match self {
            Agent::Codex => "Workspace access",
            Agent::ClaudeCode => "YOLO",
            Agent::OpenCode => "Build",
        }
    }
}

const fn session(
    id: usize,
    title: &'static str,
    place: [&'static str; 3],
    agent: Agent,
    mark: Mark,
    changed_files: usize,
) -> Session {
    let [project, branch, machine] = place;
    Session {
        id,
        title,
        project,
        branch,
        machine,
        agent,
        mark,
        changed_files,
    }
}

pub const LOGIN: usize = 0;
pub const TRANSLATE: usize = 1;
pub const STYLES: usize = 2;
pub const INVOICES: usize = 4;
pub const PAGES: usize = 6;

pub const SESSIONS: [Session; 8] = [
    session(
        LOGIN,
        "Fix the login bug",
        ["shop", "fix-login-clock", "VPS"],
        Agent::Codex,
        Mark::NeedsYou,
        4,
    ),
    session(
        TRANSLATE,
        "Translate the checkout page",
        ["shop", "translate-checkout", "VPS"],
        Agent::ClaudeCode,
        Mark::Working,
        3,
    ),
    session(
        STYLES,
        "Clean up old styles",
        ["shop", "clean-styles", "Mac"],
        Agent::Codex,
        Mark::Working,
        9,
    ),
    session(
        3,
        "Dark colours for emails",
        ["shop", "dark-emails", "VPS"],
        Agent::Codex,
        Mark::Quiet,
        2,
    ),
    session(
        INVOICES,
        "Add PDF invoices",
        ["billing", "pdf-invoices", "VPS"],
        Agent::Codex,
        Mark::NeedsYou,
        5,
    ),
    session(
        5,
        "Round totals the same way",
        ["billing", "round-totals", "Mac"],
        Agent::OpenCode,
        Mark::Quiet,
        1,
    ),
    session(
        PAGES,
        "Faster product pages",
        ["website", "faster-pages", "VPS"],
        Agent::OpenCode,
        Mark::Working,
        12,
    ),
    session(
        7,
        "New contact form",
        ["website", "contact-form", "VPS"],
        Agent::ClaudeCode,
        Mark::Quiet,
        6,
    ),
];

pub const PROJECTS: [&str; 4] = ["shop", "billing", "website", "newsletter"];

/// What a new session looks like before anything happened in it.
pub fn new_session(id: usize) -> Session {
    session(
        id,
        "New session",
        ["shop", "new-session", "VPS"],
        Agent::Codex,
        Mark::Quiet,
        0,
    )
}
