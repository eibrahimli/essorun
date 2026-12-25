//! Installs the two ready-made connectors, with which Essorun talks to Codex and
//! Claude Code. They need Node.js.
//!
//! In the folder of Essorun, `connectors` is a link to the folder with the
//! current ones:
//!
//! ```text
//! connectors ──► connectors-4x8k2m9q7v1c3b5n
//! ```
//!
//! New ones are installed into a new folder. Only when that is complete, the
//! link is changed, in one single step. So whatever goes wrong before, the old
//! ones are still there and still work.

use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, symlink},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use essorun_core::{
    api::{Reply, Request},
    id::Id,
};
use serde_json::Value;
use tokio::{process::Command, time::timeout};

use crate::{
    line::{Line, Result, Trouble, base_folder},
    screen,
};

/// Exactly these versions were tested. The second file names every package with
/// a checksum, and npm refuses anything else.
const PACKAGE: &str = include_str!("../../../connectors/package.json");
const LOCK: &str = include_str!("../../../connectors/package-lock.json");

const OLDEST_NODE: u32 = 22;
const LONGEST: Duration = Duration::from_secs(15 * 60);

/// What npm says when it cannot reach the internet.
const NO_INTERNET: [&str; 7] = [
    "ENOTFOUND",
    "EAI_AGAIN",
    "ECONNREFUSED",
    "ECONNRESET",
    "ETIMEDOUT",
    "ENETUNREACH",
    "EHOSTUNREACH",
];

/// Installs the connectors, unless the right ones are already there.
pub async fn install(line: &Line) -> Result<()> {
    let base = base_folder()?;
    let made = DirBuilder::new().recursive(true).mode(0o700).create(&base);
    made.map_err(|error| cannot(&base, &error))?;
    let _lock = lock(&base)?;
    let link = base.join("connectors");
    if fs::read_to_string(link.join("package-lock.json")).is_ok_and(|lock| lock == LOCK) {
        screen::line("The connectors are already there.");
        return Ok(());
    }
    check_node().await?;
    no_agent_is_open(line).await?;
    screen::line("The connectors for the agents are being installed. This can take a minute.");
    let new = New::make(&base)?;
    new.fill()
        .await
        .map_err(|trouble| nothing_changed(&trouble))?;
    // An agent could have been opened in the meantime.
    let closed = no_agent_is_open(line).await;
    closed.map_err(|trouble| nothing_changed(&trouble))?;
    let new = new.use_it(&link).map_err(|error| cannot(&link, &error))?;
    // An agent that is open now may still read the old ones. Then they stay
    // until the next time.
    if no_agent_is_open(line).await.is_ok() {
        remove_others(&base, &new);
    }
    screen::line("The connectors are installed.");
    Ok(())
}

fn nothing_changed(trouble: &Trouble) -> Trouble {
    Trouble::text(format!("Nothing was changed: {trouble}"))
}

fn cannot(path: &Path, error: &std::io::Error) -> Trouble {
    Trouble::text(format!("{} cannot be changed: {error}", path.display()))
}

/// The system opens the lock again when our program ends, whatever happens.
fn lock(base: &Path) -> Result<File> {
    let path = base.join("connectors.lock");
    let file = OpenOptions::new().create(true).append(true).open(&path);
    let file = file.map_err(|error| cannot(&path, &error))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => Err(Trouble::text(
            "somebody is already installing the connectors",
        )),
        Err(fs::TryLockError::Error(error)) => Err(cannot(&path, &error)),
    }
}

/// Replacing the connectors, or starting the daemon again, would disturb an open
/// agent. That is no problem when the daemon does not run.
pub async fn no_agent_is_open(line: &Line) -> Result<()> {
    let open = match line.ask(&Request::Status).await {
        Ok(Reply::Status(status)) => status.sessions_open,
        Err(Trouble::NotRunning) => 0,
        Ok(_) => return Err(Trouble::text("the daemon gave a strange answer")),
        Err(trouble) => return Err(trouble),
    };
    let open = match open {
        0 => return Ok(()),
        1 => "1 agent is open".to_owned(),
        many => format!("{many} agents are open"),
    };
    Err(Trouble::text(format!(
        "{open}. An agent closes by itself 10 minutes after its last answer. Try it again then, or \
         stop Essorun first with: essorun daemon stop"
    )))
}

async fn check_node() -> Result<()> {
    let wanted = format!("Essorun needs version {OLDEST_NODE} or newer for the connectors");
    let answer = Command::new("node").arg("--version").output().await;
    let answer = match answer {
        Ok(answer) => String::from_utf8_lossy(&answer.stdout).trim().to_owned(),
        Err(_) => {
            return Err(Trouble::text(format!(
                "Node.js is missing, or it is not on your PATH. {wanted}"
            )));
        }
    };
    let version = answer.trim_start_matches('v');
    let first = version
        .split('.')
        .next()
        .and_then(|first| first.parse().ok());
    match first {
        Some(OLDEST_NODE..) => Ok(()),
        Some(0..OLDEST_NODE) => Err(Trouble::text(format!(
            "Node.js {version} is too old. {wanted}"
        ))),
        None => Err(Trouble::text(format!(
            "Node.js did not say which version it is. {wanted}"
        ))),
    }
}

/// A folder with new connectors. Until they are used, it is removed when
/// anything goes wrong.
struct New {
    folder: PathBuf,
    is_used: bool,
}

impl New {
    fn make(base: &Path) -> Result<Self> {
        let folder = base.join(format!("connectors-{}", Id::random()));
        let made = DirBuilder::new().mode(0o700).create(&folder);
        made.map_err(|error| cannot(&folder, &error))?;
        Ok(Self {
            folder,
            is_used: false,
        })
    }

    async fn fill(&self) -> Result<()> {
        for (name, text) in [("package.json", PACKAGE), ("package-lock.json", LOCK)] {
            let file = self.folder.join(name);
            fs::write(&file, text).map_err(|error| cannot(&file, &error))?;
        }
        self.run_npm().await?;
        self.check()
    }

    /// Everything about this call that counts is in the two files. The packages
    /// may not run anything while they are installed.
    async fn run_npm(&self) -> Result<()> {
        let npm = Command::new("npm")
            .args(["ci", "--omit=optional", "--ignore-scripts"])
            .args(["--no-audit", "--no-fund", "--loglevel=error"])
            // Without internet, the answer should not take minutes.
            .arg("--fetch-retries=1")
            .current_dir(&self.folder)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output();
        let output = timeout(LONGEST, npm).await;
        let output = output.map_err(|_| Trouble::text("the installation took too long"))?;
        let output = output.map_err(|error| match error.kind() {
            ErrorKind::NotFound => Trouble::text(
                "the program npm is missing, or it is not on your PATH. It belongs to Node.js",
            ),
            _ => Trouble::text(format!("npm could not be started: {error}")),
        })?;
        if output.status.success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&output.stderr);
        if NO_INTERNET.iter().any(|code| said.contains(code)) {
            return Err(Trouble::text(
                "npm could not load the connectors. Check the connection to the internet",
            ));
        }
        let lines: Vec<&str> = said.lines().filter(|line| !line.is_empty()).collect();
        let last = &lines[lines.len().saturating_sub(5)..];
        Err(Trouble::text(format!(
            "npm could not install the connectors. It said:\n{}",
            last.join("\n")
        )))
    }

    /// Looks whether the packages are really there, in the right version.
    fn check(&self) -> Result<()> {
        let read = |text: &str| serde_json::from_str::<Value>(text).unwrap_or_default();
        let wanted = read(PACKAGE);
        let wanted = wanted["dependencies"].as_object().into_iter().flatten();
        for (name, version) in wanted {
            let file = self.folder.join("node_modules").join(name);
            let found = fs::read_to_string(file.join("package.json")).unwrap_or_default();
            if read(&found)["version"] != *version {
                return Err(Trouble::text(format!(
                    "{name} is not there, although npm reported no problem"
                )));
            }
        }
        Ok(())
    }

    /// Changes the link in one step: at every moment it leads to complete
    /// connectors.
    fn use_it(mut self, link: &Path) -> std::io::Result<PathBuf> {
        let name = self.folder.file_name().unwrap_or_default();
        let new_link = self.folder.with_extension("link");
        // It is relative, so the folder of Essorun can be moved.
        symlink(name, &new_link)?;
        if link.symlink_metadata().is_ok_and(|data| data.is_dir()) {
            // Somebody made a real folder here by hand.
            fs::rename(link, self.folder.with_extension("old"))?;
        }
        let changed = fs::rename(&new_link, link);
        if changed.is_err() {
            let _ = fs::remove_file(&new_link);
        }
        changed?;
        self.is_used = true;
        Ok(self.folder.clone())
    }
}

impl Drop for New {
    fn drop(&mut self) {
        if !self.is_used {
            let _ = fs::remove_dir_all(&self.folder);
        }
    }
}

/// Removes older connectors, and what an install left that was cut off.
fn remove_others(base: &Path, current: &Path) {
    for entry in fs::read_dir(base).into_iter().flatten().flatten() {
        let (name, path) = (entry.file_name(), entry.path());
        if name.to_string_lossy().starts_with("connectors-") && path != current {
            // This removes a link itself and never follows it.
            let _ = fs::remove_file(&path).or_else(|_| fs::remove_dir_all(&path));
        }
    }
}
