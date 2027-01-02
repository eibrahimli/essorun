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
