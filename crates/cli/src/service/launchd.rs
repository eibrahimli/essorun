//! A launch agent for the Mac.

use std::{
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

use super::{Installation, Service};
use crate::line::{Result, Trouble};

const NAME: &str = "essorun.daemon";

pub struct Launchd {
    file: PathBuf,
    /// The number of the user. launchd keeps the agents of each user apart.
    user: u32,
    wait_limit: Duration,
    #[cfg(test)]
    path: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WaitFor {
    Exit,
    Unload,
}

impl Launchd {
    pub fn new(home: &Path, user: u32) -> Self {
        let file = home.join(format!("Library/LaunchAgents/{NAME}.plist"));
        Self {
            file,
            user,
            wait_limit: Duration::from_secs(30),
            #[cfg(test)]
            path: None,
        }
    }

    fn user(&self) -> String {
        format!("gui/{}", self.user)
    }

    fn name(&self) -> String {
        format!("gui/{}/{NAME}", self.user)
    }

    fn launchctl(&self, args: &[&str]) -> Result<Output> {
        let mut command = Command::new("launchctl");
        command.args(args).env("LC_ALL", "C").stdin(Stdio::null());
        #[cfg(test)]
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        command
            .output()
            .map_err(|error| Trouble::text(format!("could not start launchctl ({error})")))
    }

    fn require(&self, args: &[&str]) -> Result<()> {
        let output = self.launchctl(args)?;
        if output.status.success() {
            return Ok(());
        }
        let reason = String::from_utf8_lossy(&output.stderr);
        Err(Trouble::text(format!(
            "launchctl {} did not work ({})",
            args.join(" "),
            reason.trim()
        )))
    }

    fn bootout(&self) -> Result<()> {
        // It is fine if there was no older service to unload.
        self.launchctl(&["bootout", &self.name()])?;
        self.wait_for(WaitFor::Unload)
    }

    fn wait_for(&self, goal: WaitFor) -> Result<()> {
        let end = Instant::now() + self.wait_limit;
        let name = self.name();
        loop {
            let output = self.launchctl(&["print", &name])?;
            if !output.status.success() {
                let reason = String::from_utf8_lossy(&output.stderr);
                if output.status.code() == Some(113)
                    || reason.contains("Could not find service")
                    || reason.contains("Could not find domain")
                {
                    return Ok(());
                }
                return Err(Trouble::text(format!(
                    "launchd could not report the state of Essorun ({})",
                    reason.trim()
                )));
            }
            if goal == WaitFor::Exit
                && !String::from_utf8_lossy(&output.stdout).lines().any(has_pid)
            {
                return Ok(());
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let problem = match goal {
                    WaitFor::Exit => "Essorun is still running",
                    WaitFor::Unload => "launchd did not unload Essorun",
                };
                return Err(Trouble::text(format!(
                    "{problem} after {} seconds",
                    self.wait_limit.as_secs_f64()
                )));
            }
            std::thread::sleep(left.min(Duration::from_millis(100)));
        }
    }
}

fn has_pid(line: &str) -> bool {
    line.split_once('=')
        .is_some_and(|(key, value)| key.trim() == "pid" && value.trim().parse::<u32>().is_ok())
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

    fn after_install(&self) -> Result<()> {
        self.bootout()?;
        self.require(&["bootstrap", &self.user(), &self.file.to_string_lossy()])
    }

    fn before_uninstall(&self) -> Result<()> {
        self.bootout()
    }

    fn after_uninstall(&self) -> Result<()> {
        Ok(())
    }

    fn start(&self) -> Result<()> {
        self.require(&["kickstart", &self.name()])
    }

    fn stop(&self) -> Result<()> {
        self.launchctl(&["kill", "SIGTERM", &self.name()])?;
        self.wait_for(WaitFor::Exit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::{fs, os::unix::fs::PermissionsExt};

    struct FakeLaunchctl {
        folder: tempfile::TempDir,
        service: Launchd,
    }

    impl FakeLaunchctl {
        fn new(scenario: &str) -> Self {
            let folder = tempfile::tempdir().unwrap();
            let script = folder.path().join("launchctl");
            fs::write(
                &script,
                r#"#!/bin/sh
root=${0%/*}
read -r scenario < "$root/scenario"
printf '%s\n' "$1" >> "$root/calls"
case "$1" in
    kill|bootout)
        printf '%s\n' "$1" > "$root/action"
        printf '0\n' > "$root/checks"
        [ "$scenario" != gone ]
        ;;
    print)
        read -r action < "$root/action"
        read -r checks < "$root/checks"
        printf '%s\n' "$((checks + 1))" > "$root/checks"
        if [ "$scenario" = gone ] ||
            { [ "$scenario" = ends ] && [ "$action" = bootout ] && [ "$checks" -ge 2 ]; }; then
            printf 'Could not find service "essorun.daemon"\n' >&2
            exit 113
        fi
        if [ "$scenario" = stays ] || [ "$checks" -eq 0 ]; then
            printf '\tpid = 42\n'
        else
            printf '\tstate = exited\n\tlast exit pid = 42\n'
        fi
        ;;
    bootstrap)
        read -r checks < "$root/checks"
        if [ "$scenario" = stays ] || { [ "$scenario" = ends ] && [ "$checks" -lt 3 ]; }; then
            printf 'the old service is still loaded\n' >&2
            exit 1
        fi
        ;;
    *) exit 1 ;;
esac
"#,
            )
            .unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
            fs::write(folder.path().join("scenario"), format!("{scenario}\n")).unwrap();
            let mut service = Launchd::new(folder.path(), 501);
            service.path = Some(folder.path().to_owned());
            service.wait_limit = Duration::from_millis(450);
            Self { folder, service }
        }

        fn calls(&self) -> Vec<String> {
            fs::read_to_string(self.folder.path().join("calls"))
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect()
        }
    }

    #[test]
    fn launchd_stop_waits_for_the_pid_to_go_away() {
        let fake = FakeLaunchctl::new("ends");
        fake.service.stop().unwrap();
        assert_eq!(fake.calls(), ["kill", "print", "print"]);
    }

    #[test]
    fn launchd_bootout_waits_before_install_and_uninstall() {
        let fake = FakeLaunchctl::new("ends");
        fake.service.after_install().unwrap();
        assert_eq!(
            fake.calls(),
            ["bootout", "print", "print", "print", "bootstrap"]
        );

        let fake = FakeLaunchctl::new("ends");
        fake.service.before_uninstall().unwrap();
        assert_eq!(fake.calls(), ["bootout", "print", "print", "print"]);
    }

    #[test]
    fn launchd_reports_when_the_service_stays() {
        let fake = FakeLaunchctl::new("stays");
        let problem = fake.service.stop().unwrap_err().to_string();
        assert!(problem.contains("still running"), "{problem}");
        let fake = FakeLaunchctl::new("stays");
        let problem = fake.service.after_install().unwrap_err().to_string();
        assert!(problem.contains("did not unload"), "{problem}");
        assert!(!fake.calls().contains(&"bootstrap".into()));
    }

    #[test]
    fn launchd_accepts_a_service_that_is_already_gone() {
        let fake = FakeLaunchctl::new("gone");
        fake.service.stop().unwrap();
        assert_eq!(fake.calls(), ["kill", "print"]);

        let fake = FakeLaunchctl::new("gone");
        fake.service.after_install().unwrap();
        assert_eq!(fake.calls(), ["bootout", "print", "bootstrap"]);
    }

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
