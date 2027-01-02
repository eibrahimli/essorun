//! The permission modes, with the same names for every agent (decision 0080).

use serde::{Deserialize, Serialize};

/// What an agent may do without asking. From careful to free.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Permission {
    Ask,
    AcceptEdits,
    ApproveForMe,
    FullAccess,
}

impl Permission {
    pub const ALL: [Self; 4] = [
        Self::Ask,
        Self::AcceptEdits,
        Self::ApproveForMe,
        Self::FullAccess,
    ];

    /// The name that the user sees.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ask => "Ask for approval",
            Self::AcceptEdits => "Accept edits",
            Self::ApproveForMe => "Approve for me",
            Self::FullAccess => "Full access",
        }
    }

    /// The same word as in JSON, on the command line and in the database.
    pub fn word(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::AcceptEdits => "accept-edits",
            Self::ApproveForMe => "approve-for-me",
            Self::FullAccess => "full-access",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|one| one.word() == word)
    }
}

/// The modes that an agent offers, from careful to free. This is the table in
/// `docs/ui.md`, and the only place that knows it until the agents say it
/// themselves. Empty for an agent that nobody knows.
pub fn offered(agent: &str) -> &'static [Permission] {
    use Permission::*;
    match agent {
        "codex" => &[Ask, ApproveForMe, FullAccess],
        "claude-code" | "antigravity" => &Permission::ALL,
        "opencode" => &[Ask, FullAccess],
        "gemini" => &[Ask, AcceptEdits, FullAccess],
        _ => &[],
    }
}

/// The mode of a session or job for which nobody chose one. Every session had
/// this one before there was a choice, so it must stay the same.
pub fn usual(agent: &str) -> Permission {
    match agent {
        "claude-code" => Permission::AcceptEdits,
        _ => Permission::Ask,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_are_the_same_everywhere() {
        for one in Permission::ALL {
            assert_eq!(serde_json::to_value(one).unwrap(), one.word());
            assert_eq!(Permission::from_word(one.word()), Some(one));
        }
        assert_eq!(Permission::from_word("yolo"), None);
        assert!(Permission::ALL.is_sorted());
    }

    #[test]
    fn nobody_gets_full_access_without_choosing_it() {
        for agent in ["codex", "claude-code", "opencode", "antigravity", "gemini"] {
            assert!(offered(agent).contains(&usual(agent)), "{agent}");
            assert!(offered(agent).is_sorted(), "{agent}");
            assert!(usual(agent) <= Permission::AcceptEdits, "{agent}");
        }
        assert_eq!(offered("somebody-new"), []);
        assert_eq!(usual("somebody-new"), Permission::Ask);
    }
}
