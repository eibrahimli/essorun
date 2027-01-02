//! How the permission modes look, and the warnings before the freest one.

use essorun_core::permission::Permission;

use crate::{
    commands::{can_confirm, confirm},
    line::{Result, Trouble},
    screen,
};

const WHAT_IT_IS: &str = "With Full access, the agent never asks, and nothing keeps it inside its \
    workspace. It can change and read everything that you can on that machine, also other projects, \
    passwords and keys.";

/// The name of the mode. An open lock stands before the one without walls.
pub fn shown(permission: Permission) -> String {
    match permission {
        Permission::FullAccess => format!("\u{1f513} {}", permission.name()),
        _ => permission.name().into(),
    }
}

/// Says what Full access means when somebody chooses it for a session.
pub fn warn_for_session(permission: Permission) {
    if permission == Permission::FullAccess {
        screen::error(&format!("! {WHAT_IT_IS}"));
    }
}

/// Before a job with Full access is saved (decision 0052). Without a terminal,
/// nobody reads the warning, so the command needs `--anyway`.
pub fn agree_for_job(permission: Permission, anyway: bool, json: bool) -> Result<()> {
    if permission != Permission::FullAccess {
        return Ok(());
    }
    screen::error(&format!(
        "! {WHAT_IT_IS} The job does this again and again while nobody is watching."
    ));
    if anyway {
        return Ok(());
    }
    if json || !can_confirm() {
        return Err(Trouble::text(
            "nothing was saved. To save the job with Full access, repeat the command with --anyway",
        ));
    }
    if confirm("Save the job with Full access? [y/N] ") {
        Ok(())
    } else {
        Err(Trouble::text("nothing was saved"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_full_access_has_an_open_lock() {
        for one in Permission::ALL {
            let has_lock = shown(one).contains('\u{1f513}');
            assert_eq!(has_lock, one == Permission::FullAccess, "{one:?}");
            assert!(shown(one).ends_with(one.name()));
        }
    }
}
