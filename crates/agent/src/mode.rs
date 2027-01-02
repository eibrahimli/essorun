//! The permission modes, and which mode of each agent stands behind them.

use essorun_core::permission::Permission;

use crate::{AgentKind, SessionLimits, session::CODEX_PROFILE};

impl AgentKind {
    /// The mode of a session for which nobody chose one. Codex and Claude Code
    /// had these before there was a choice.
    pub fn usual_permission(self) -> Permission {
        match self {
            Self::ClaudeCode => Permission::AcceptEdits,
            _ => Permission::Ask,
        }
    }

    /// True for an agent whose own limits are not enough. It works in a folder
    /// of Essorun and behind a fence of Essorun.
    pub(crate) fn needs_fence(self) -> bool {
        match self {
            Self::Codex | Self::ClaudeCode => false,
            Self::OpenCode | Self::Antigravity | Self::Gemini => true,
        }
    }
}

/// The name that the user sees.
pub(crate) fn name(permission: Permission) -> &'static str {
    match permission {
        Permission::Ask => "Ask for approval",
        Permission::AcceptEdits => "Accept edits",
        Permission::ApproveForMe => "Approve for me",
        Permission::FullAccess => "Full access",
    }
}

const ALL: [Permission; 4] = [
    Permission::Ask,
    Permission::AcceptEdits,
    Permission::ApproveForMe,
    Permission::FullAccess,
];

/// The modes of an agent that we know, from careful to free.
fn known(kind: AgentKind) -> &'static [&'static str] {
    match kind {
        AgentKind::Codex => &["read-only", "workspace-write", "agent", "agent-full-access"],
        AgentKind::ClaudeCode => &[
            "plan",
            "default",
            "acceptEdits",
            "auto",
            "bypassPermissions",
        ],
        AgentKind::OpenCode => &["plan", "build"],
        AgentKind::Antigravity => &["plan", "default", "accept-edits", "auto"],
        AgentKind::Gemini => &["plan", "default", "autoEdit", "yolo"],
    }
}

/// The agent's own mode that stands behind a permission mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mode {
    kind: AgentKind,
    pub id: &'static str,
    /// Nothing is wider than this.
    is_full: bool,
}

impl Mode {
    /// `None` when the agent has nothing for it.
    pub fn of(kind: AgentKind, permission: Permission, limits: &SessionLimits) -> Option<Self> {
        use Permission::{AcceptEdits, ApproveForMe, Ask, FullAccess};
        let id = match (kind, permission) {
            (AgentKind::Codex, Ask | ApproveForMe) if limits.protects_the_workspace() => {
                CODEX_PROFILE
            }
            (AgentKind::Codex, Ask) => "workspace-write",
            (AgentKind::Codex, ApproveForMe) => "agent",
            (AgentKind::Codex, FullAccess) => "agent-full-access",
            (AgentKind::Codex, AcceptEdits) => return None,

            (AgentKind::ClaudeCode, Ask) => "default",
            (AgentKind::ClaudeCode, AcceptEdits) => "acceptEdits",
            (AgentKind::ClaudeCode, ApproveForMe) => "auto",
            (AgentKind::ClaudeCode, FullAccess) => "bypassPermissions",

            // Its modes are something else. What it may do is in its settings.
            (AgentKind::OpenCode, Ask | FullAccess) => "build",
            (AgentKind::OpenCode, AcceptEdits | ApproveForMe) => return None,

            // For full access it has only an option at the start.
            (AgentKind::Antigravity, Ask | FullAccess) => "default",
            (AgentKind::Antigravity, AcceptEdits) => "accept-edits",
            (AgentKind::Antigravity, ApproveForMe) => "auto",

            (AgentKind::Gemini, Ask) => "default",
            (AgentKind::Gemini, AcceptEdits) => "autoEdit",
            (AgentKind::Gemini, FullAccess) => "yolo",
            (AgentKind::Gemini, ApproveForMe) => return None,
        };
        Some(Self {
            kind,
            id,
            is_full: permission == FullAccess,
        })
    }

    pub fn is_gemini(&self) -> bool {
        self.kind == AgentKind::Gemini
    }

    /// An agent may choose a more careful mode by itself, for example to make a
    /// plan first. A mode that we do not know counts as a wider one.
    pub fn allows(&self, other: &str) -> bool {
        let place = |id| known(self.kind).iter().position(|known| *known == id);
        self.is_full
            || other == self.id
            || matches!((place(other), place(self.id)), (Some(other), Some(ours)) if other < ours)
    }
}

/// What the user can choose here. `reported` are the modes that the agent offers.
pub(crate) fn offered(
    kind: AgentKind,
    limits: &SessionLimits,
    reported: &[String],
) -> Vec<Permission> {
    let is_there = |permission: &Permission| {
        let Some(mode) = Mode::of(kind, *permission, limits) else {
            return false;
        };
        match (kind, permission) {
            // It tells this only when it was allowed at the start. It refuses it
            // for the administrator.
            (AgentKind::ClaudeCode, Permission::FullAccess) => !nix::unistd::geteuid().is_root(),
            _ => reported.iter().any(|id| id == mode.id),
        }
    };
    ALL.into_iter().filter(is_there).collect()
}

/// True when a running agent cannot go from one mode to the other, because the
/// difference is in what it got at its start.
pub(crate) fn needs_new_start(
    kind: AgentKind,
    limits: &SessionLimits,
    from: Permission,
    to: Permission,
) -> bool {
    let either = |permission| from == permission || to == permission;
    // The sandbox, or that there is none.
    either(Permission::FullAccess)
        || match kind {
            // Both modes have the same name then.
            AgentKind::Codex => limits.protects_the_workspace(),
            // Whether it asks for commands inside of the sandbox.
            AgentKind::ClaudeCode => either(Permission::Ask),
            AgentKind::OpenCode => true,
            AgentKind::Antigravity => false,
            // Whether it trusts the folder.
            AgentKind::Gemini => true,
        }
}
