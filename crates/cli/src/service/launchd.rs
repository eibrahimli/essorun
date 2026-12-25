//! A launch agent for the Mac.

use std::path::{Path, PathBuf};

use super::{Installation, Service, command};
use crate::line::{Result, Trouble};

const NAME: &str = "essorun.daemon";

pub struct Launchd {
    file: PathBuf,
    /// The number of the user. launchd keeps the agents of each user apart.
    user: u32,
}

impl Launchd {
    pub fn new(home: &Path, user: u32) -> Self {
        let file = home.join(format!("Library/LaunchAgents/{NAME}.plist"));
        Self { file, user }
    }

    fn user(&self) -> String {
        format!("gui/{}", self.user)
    }

    fn name(&self) -> String {
        format!("gui/{}/{NAME}", self.user)
    }
}

fn text(text: &str) -> Result<String> {
    if text.contains(char::is_control) {
        return Err(Trouble::text(
            "a folder has a sign in its name that launchd cannot read",
        ));
    }
    let text = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    Ok(format!("<string>{text}</string>"))
}

fn path(path: &Path) -> Result<String> {
    let name = path.to_str();
    text(name.ok_or_else(|| Trouble::text("a folder has a name that launchd cannot read"))?)
}

impl Service for Launchd {
    fn file(&self) -> &Path {
        &self.file
    }

    fn describe(&self, installation: &Installation) -> Result<String> {
        let program = path(&installation.program)?;
        let log = path(&installation.log)?;
        let mut environment = String::new();
        for (name, value) in &installation.environment {
            environment.push_str(&format!(
                "        <key>{name}</key>\n        {}\n",
                text(value)?
            ));
        }
        // A normal end is not started again, but a crash is. After a crash, the
        // memory with private text is not written into a file.
        Ok(format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- Written by "essorun daemon install". It is written again the next time. -->
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{NAME}</string>
    <key>ProgramArguments</key>
    <array>
        {program}
    </array>
    <key>EnvironmentVariables</key>
    <dict>
{environment}    </dict>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <dict>
        <key>SuccessfulExit</key>
        <false/>
    </dict>
    <key>HardResourceLimits</key>
    <dict>
        <key>Core</key>
        <integer>0</integer>
    </dict>
    <key>ExitTimeOut</key>
    <integer>15</integer>
    <key>StandardErrorPath</key>
    {log}
</dict>
</plist>
"#
        ))
    }

    fn after_install(&self) -> Vec<Vec<String>> {
        let file = self.file.to_string_lossy();
        vec![
            // An older one must go first. When there is none, that is fine too.
            command(&[
                "/bin/sh",
                "-c",
                "launchctl bootout \"$0\" 2>/dev/null; true",
                &self.name(),
            ]),
            command(&["launchctl", "bootstrap", &self.user(), &file]),
        ]
    }

    fn before_uninstall(&self) -> Vec<Vec<String>> {
        let bootout = "launchctl bootout \"$0\" 2>/dev/null; true";
        vec![command(&["/bin/sh", "-c", bootout, &self.name()])]
    }

    fn after_uninstall(&self) -> Vec<Vec<String>> {
        Vec::new()
    }

    fn start(&self) -> Vec<Vec<String>> {
        vec![command(&["launchctl", "kickstart", &self.name()])]
    }

    fn stop(&self) -> Vec<Vec<String>> {
        vec![command(&["launchctl", "kill", "SIGTERM", &self.name()])]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installation() -> Installation {
        Installation {
            program: "/Applications/A & B/<x>/essorun-daemon".into(),
            environment: vec![("PATH", "/opt/homebrew/bin:/usr/bin".into())],
            log: "/Users/me/Library/Application Support/Essorun/daemon.log".into(),
        }
    }

    #[test]
    fn the_file_is_written_into_the_folder_for_launch_agents() {
        let home = tempfile::tempdir().unwrap();
        let service = Launchd::new(home.path(), 501);
        super::super::write(&service, &installation()).unwrap();
        let file = home
            .path()
            .join("Library/LaunchAgents/essorun.daemon.plist");
        let text = std::fs::read_to_string(file).unwrap();
        for part in [
            "<string>/Applications/A &amp; B/&lt;x&gt;/essorun-daemon</string>",
            "<key>PATH</key>\n        <string>/opt/homebrew/bin:/usr/bin</string>",
            "<key>RunAtLoad</key>\n    <true/>",
            "<key>Core</key>\n        <integer>0</integer>",
            "<string>/Users/me/Library/Application Support/Essorun/daemon.log</string>",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        // Every key has exactly one value.
        let keys = text.matches("<key>").count();
        assert_eq!(keys, text.matches("</key>").count());
        assert_eq!(
            text.matches("<dict>").count(),
            text.matches("</dict>").count()
        );
    }

    /// The Mac's own tool reads the file, where there is one.
    #[test]
    fn the_mac_understands_the_file() {
        let home = tempfile::tempdir().unwrap();
        let service = Launchd::new(home.path(), 501);
        super::super::write(&service, &installation()).unwrap();
        let check = std::process::Command::new("/usr/bin/plutil")
            .arg("-lint")
            .arg(service.file())
            .output();
        match check {
            Ok(output) => assert!(output.status.success(), "{output:?}"),
            Err(error) => eprintln!("NOT TESTED HERE: plutil: {error}"),
        }
    }

    #[test]
    fn a_line_break_is_refused() {
        let mut installation = installation();
        installation
            .environment
            .push(("CODEX_HOME", "/a\nb".into()));
        let service = Launchd::new(Path::new("/Users/me"), 501);
        assert!(service.describe(&installation).is_err());
    }
}
