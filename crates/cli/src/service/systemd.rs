//! A service of the user for systemd.

use std::path::{Path, PathBuf};

use super::{Installation, Service, command, run_all};
use crate::line::{Result, Trouble};

const NAME: &str = "essorun.service";

pub struct Systemd {
    file: PathBuf,
}

impl Systemd {
    /// `settings` is the folder for settings, normally `~/.config`.
    pub fn new(settings: &Path) -> Self {
        let file = settings.join("systemd/user").join(NAME);
        Self { file }
    }
}

/// systemd reads some signs in quotes in a special way.
fn quoted(text: &str) -> Result<String> {
    if text.contains(char::is_control) {
        return Err(Trouble::text(
            "a folder has a sign in its name that systemd cannot read",
        ));
    }
    let text = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    Ok(format!("\"{text}\""))
}

fn calls(all: &[&[&str]]) -> Vec<Vec<String>> {
    let call = |words: &&[&str]| command(&[&["systemctl", "--user"], *words].concat());
    all.iter().map(call).collect()
}

impl Service for Systemd {
    fn file(&self) -> &Path {
        &self.file
    }

    fn describe(&self, installation: &Installation) -> Result<String> {
        let program = installation.program.to_str().ok_or_else(|| {
            Trouble::text("the folder of Essorun has a name that systemd cannot read")
        })?;
        // A dollar sign means a variable only in the words after the program.
        let program = quoted(program)?;
        let mut environment = String::new();
        for (name, value) in &installation.environment {
            let line = quoted(&format!("{name}={value}"))?;
            environment.push_str(&format!("Environment={line}\n"));
        }
        Ok(format!(
            "# Written by \"essorun daemon install\". It is written again the next time.
[Unit]
Description=Essorun runs coding agents in the background

[Service]
ExecStart={program}
{environment}Restart=on-failure
RestartSec=2
# After a crash, the memory with private text is not written into a file.
LimitCORE=0
# Essorun makes a control group for each agent, so that it can end all of its
# programs at once.
Delegate=yes
# First only Essorun is told to stop. It saves everything and ends the agents
# itself. What is left then is killed, also after a crash.
KillMode=mixed
TimeoutStopSec=15

[Install]
WantedBy=default.target
"
        ))
    }

    fn after_install(&self) -> Result<()> {
        // `restart` also starts it, and a new version of the program counts.
        run_all(&calls(&[
            &["daemon-reload"],
            &["enable", NAME],
            &["restart", NAME],
        ]))
    }

    fn before_uninstall(&self) -> Result<()> {
        run_all(&calls(&[&["disable", "--now", NAME]]))
    }

    fn after_uninstall(&self) -> Result<()> {
        run_all(&calls(&[&["daemon-reload"]]))
    }

    fn start(&self) -> Result<()> {
        run_all(&calls(&[&["start", NAME]]))
    }

    fn stop(&self) -> Result<()> {
        run_all(&calls(&[&["stop", NAME]]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn special_signs_lose_their_meaning() {
        let installation = Installation {
            program: "/a b/100%/$HOME/\"x\"/essorun-daemon".into(),
            environment: vec![("PATH", "/a b:/50%:/$X".into())],
            log: "/log".into(),
        };
        let service = Systemd::new(Path::new("/settings"));
        assert_eq!(
            service.file(),
            Path::new("/settings/systemd/user/essorun.service")
        );
        let unit = service.describe(&installation).unwrap();
        let start = "ExecStart=\"/a b/100%%/$HOME/\\\"x\\\"/essorun-daemon\"\n";
        assert!(unit.contains(start), "{unit}");
        let path = "Environment=\"PATH=/a b:/50%%:/$X\"\n";
        assert!(unit.contains(path), "{unit}");
    }

    /// A line break could add a line of its own to the file.
    #[test]
    fn a_line_break_is_refused() {
        let installation = Installation {
            program: "/a/essorun-daemon".into(),
            environment: vec![("CODEX_HOME", "/a\nExecStart=/bin/bad".into())],
            log: "/log".into(),
        };
        let service = Systemd::new(Path::new("/settings"));
        assert!(service.describe(&installation).is_err());
    }
}
