//! Who may choose what an agent does without asking, and for which agent.
//!
//! On one of the user's computers, full access starts only from a computer and
//! never from a phone (decision 0074). With full access, an agent can read the
//! keys of that computer, and with them somebody who stole an unlocked phone
//! could remove the user's other devices.
//!
//! **Who asks.** A command through the server is signed, and the signed list of
//! devices says what its sender is. Nothing that the sender writes counts. Whoever
//! uses the socket on this machine is this user on this machine, so it is a
//! computer.
//!
//! **Where we are.** A computer keeps its keys in the private folder of Essorun,
//! next to those of the daemon. So a daemon that finds them there runs on a
//! computer. A Mac always counts as one. When the system does not say whether the
//! file is there, this machine counts as a computer too.
//!
//! **When it is asked.** Twice: when a request comes, and once more before an
//! agent gets a message, because a machine can become a computer later.
//!
//! An agent with full access does what it is told. So a phone also gives no work
//! to one that a computer started.

use std::{io::ErrorKind, path::Path};

use essorun_agent::AgentKind;
use essorun_core::{
    api::{Problem, Reply, Request},
    devices::{COMPUTER_KEYS, Kind},
    id::Id,
    permission::{Permission, offered},
};
use essorun_store::daemon::Details;

use crate::{
    daemon::{Daemon, other},
    folders::Folders,
};

pub const NEEDS_COMPUTER: &str = "On this computer, an agent with Full access takes work only from \
    a computer and not from a phone. Use the Mac app or the command-line tool, or choose another \
    permission mode";

/// Whether the user can choose this mode for this agent.
pub fn check(agent: &str, permission: Permission) -> Result<(), Problem> {
    let offered = offered(agent);
    if offered.contains(&permission) {
        return Ok(());
    }
    let agent = AgentKind::from_id(agent).map_or(agent, |kind| kind.name());
    let names: Vec<&str> = offered.iter().map(|one| one.name()).collect();
    Err(Problem::NotApplied {
        text: format!(
            "{agent} does not offer the permission mode \"{}\". It offers: {}",
            permission.name(),
            names.join(", ")
        ),
    })
}

/// True when this machine is one of the user's computers, or when nobody knows.
pub fn is_computer(folders: &Folders) -> bool {
    cfg!(target_os = "macos")
        || folders
            .all_private()
            .iter()
            .any(|folder| may_have_keys(folder))
}

/// It was no computer when the phone chose full access, or the request would have
/// been refused.
pub fn is_choice_of_a_phone(folders: &Folders, details: &Details) -> bool {
    details.info.permission == Some(Permission::FullAccess)
        && details.permission_by_phone
        && is_computer(folders)
}

fn may_have_keys(folder: &Path) -> bool {
    match std::fs::symlink_metadata(folder.join(COMPUTER_KEYS)) {
        Ok(_) => true,
        Err(error) => error.kind() != ErrorKind::NotFound,
    }
}

/// What a request gives work to, or what it changes.
enum Concerns<'a> {
    Mode(Permission),
    Session(&'a Id),
    Job(&'a Id),
    Nothing,
}

impl Concerns<'_> {
    fn of(request: &Request) -> Concerns<'_> {
        match request {
            Request::Start(new) => Concerns::Mode(new.mode()),
            Request::ChangePermission { permission, .. } => Concerns::Mode(*permission),
            Request::AddJob(job) => Concerns::Mode(job.mode()),
            // Without a mode, the job may keep the one that it has.
            Request::ChangeJob(job) => match job.permission {
                Some(permission) => Concerns::Mode(permission),
                None => Concerns::Job(&job.id),
            },
            Request::Say { session, .. }
            | Request::Answer { session, .. }
            | Request::AnswerSaved { session, .. }
            | Request::Continue { session }
            // A run has the id of its session.
            | Request::RetryRun { run: session } => Concerns::Session(session),
            Request::RunJob { job, .. }
            | Request::PauseJob { job, paused: false } => Concerns::Job(job),
            // These only look, stop, or take something away. `SeeRun` only notes
            // that the user has looked.
            Request::Status
            | Request::Watch
            | Request::AgentSettings { .. }
            | Request::AddProject(_)
            | Request::ChangeProject(_)
            | Request::Projects
            | Request::RemoveProject { .. }
            | Request::Sessions { .. }
            | Request::ChangedFiles { .. }
            | Request::Read { .. }
            | Request::Follow { .. }
            | Request::AddFile { .. }
            | Request::Queue { .. }
            | Request::TakeBack { .. }
            | Request::Cancel { .. }
            | Request::Set { .. }
            | Request::Rename { .. }
            | Request::Archive { .. }
            | Request::Unarchive { .. }
            | Request::Delete { .. }
            | Request::DeleteReviewed(_)
            | Request::Jobs
            | Request::PauseJob { paused: true, .. }
            | Request::RemoveJob { .. }
            | Request::Runs { .. }
            | Request::SeeRun { .. } => Concerns::Nothing,
        }
    }
}

impl Daemon {
    /// The answer to a phone that wants full access on a computer. `None` when the
    /// request may go on.
    pub(crate) async fn refuse_full_access(&self, from: Kind, request: &Request) -> Option<Reply> {
        if from == Kind::Computer {
            return None;
        }
        let database = &self.hub.database;
        let permission = match Concerns::of(request) {
            Concerns::Nothing => return None,
            Concerns::Mode(permission) => Ok(Some(permission)),
            Concerns::Session(id) => {
                let id = id.clone();
                let found = database.read(move |store| store.session(&id)).await;
                found.map(|found| found.and_then(|info| info.permission))
            }
            Concerns::Job(id) => {
                let id = id.clone();
                let found = database.read(move |store| store.job(&id)).await;
                found.map(|found| found.map(|info| info.job.mode()))
            }
        };
        match permission {
            Ok(Some(Permission::FullAccess)) if is_computer(&self.hub.folders) => {
                Some(Reply::Problem(Problem::NotApplied {
                    text: NEEDS_COMPUTER.into(),
                }))
            }
            Ok(_) => None,
            Err(error) => Some(other(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    #[test]
    fn a_mode_that_the_agent_does_not_offer_is_refused() {
        for kind in AgentKind::ALL {
            assert_eq!(check(kind.id(), Permission::FullAccess), Ok(()));
            let usual = essorun_core::permission::usual(kind.id());
            assert_eq!(check(kind.id(), usual), Ok(()));
        }
        let refused = check("codex", Permission::AcceptEdits).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "Codex does not offer the permission mode \"Accept edits\". It offers: Ask for \
             approval, Approve for me, Full access"
        );
        assert!(check("somebody-new", Permission::Ask).is_err());
    }

    #[test]
    fn a_machine_counts_as_a_computer_when_nobody_knows() {
        let folder = tempfile::tempdir().unwrap();
        let private = folder.path().join("private");
        assert!(!may_have_keys(&private), "there is no folder");
        std::fs::create_dir(&private).unwrap();
        assert!(!may_have_keys(&private), "there are no keys");
        let keys = private.join(COMPUTER_KEYS);
        symlink("nowhere", &keys).unwrap();
        assert!(may_have_keys(&private), "a broken link is there too");
        std::fs::remove_file(&keys).unwrap();
        std::fs::write(&keys, "").unwrap();
        assert!(may_have_keys(&private));
        // The administrator can look into every folder.
        if !nix::unistd::getuid().is_root() {
            std::fs::remove_file(&keys).unwrap();
            let close = |mode| {
                std::fs::set_permissions(&private, PermissionsExt::from_mode(mode)).unwrap();
            };
            close(0o000);
            let closed = may_have_keys(&private);
            close(0o700);
            assert!(closed, "the system does not say what is in the folder");
        }
    }
}
