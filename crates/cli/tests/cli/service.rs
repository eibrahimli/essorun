//! `essorun daemon install`, without touching the real system: the home folder
//! is a temporary one, and `systemctl` and `loginctl` are small scripts that
//! only write down how they were called.

#![cfg(target_os = "linux")]

use std::{os::unix::fs::PermissionsExt, path::PathBuf};

use crate::machine::Machine;

struct Place {
    machine: Machine,
    programs: PathBuf,
}

impl Place {
    fn new() -> Self {
        let machine = Machine::new();
        // The tool looks for the daemon in its own folder.
        let programs = machine.home().join("pro grams%$");
        std::fs::create_dir(&programs).unwrap();
        let place = Self { machine, programs };
        std::fs::copy(
            env!("CARGO_BIN_EXE_essorun"),
            place.programs.join("essorun"),
        )
        .unwrap();
        let calls = place.machine.home().join("calls");
        for name in ["systemctl", "loginctl"] {
            place.script(
                name,
                &format!("echo {name} \"$@\" >> '{}'", calls.display()),
            );
        }
        place.script("essorun-daemon", "exit 0");
        place
    }

    fn script(&self, name: &str, text: &str) {
        let file = self.programs.join(name);
        std::fs::write(&file, format!("#!/bin/sh\n{text}\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn run(&self, args: &[&str]) -> (bool, String) {
        // Only our scripts are on the PATH, so the real ones cannot be found.
        let mut command = std::process::Command::new(self.programs.join("essorun"));
        command
            .args(args)
            .env_clear()
            .env("HOME", self.machine.home())
            .env("PATH", &self.programs)
            .env("ESSORUN_START_PATIENCE", "0");
        // We have just written this program. Another test that starts something
        // at the same moment can hold it open a little longer.
        let output = loop {
            match command.output() {
                Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                output => break output.unwrap(),
            }
        };
        let text = [output.stdout, output.stderr].concat();
        let text = String::from_utf8(text).unwrap();
        (output.status.success(), text)
    }

    fn unit(&self) -> PathBuf {
        let home = self.machine.home();
        home.join(".config/systemd/user/essorun.service")
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.machine.home().join("calls")).unwrap_or_default()
    }
}

#[test]
fn install_writes_the_service_and_uninstall_removes_it() {
    let place = Place::new();
    let (_, said) = place.run(&["daemon", "install"]);
    let unit = std::fs::read_to_string(place.unit()).expect(&said);
    for line in [
        "Delegate=yes",
        "Restart=on-failure",
        "UMask=0077",
        "WantedBy=default.target",
    ] {
        assert!(unit.lines().any(|one| one == line), "{line}: {unit}");
    }
    // systemd reads a percent sign in a special way, so it is doubled.
    let folder = place.programs.display().to_string();
    let folder = folder.replace('%', "%%");
    let line = format!("ExecStart=\"{folder}/essorun-daemon\"");
    assert!(unit.contains(&line), "{line}: {unit}");
    let path = format!("Environment=\"PATH={folder}\"");
    assert!(unit.contains(&path), "{path}: {unit}");
    let calls = place.calls();
    for call in [
        "systemctl --user daemon-reload",
        "systemctl --user enable essorun.service",
        "systemctl --user restart essorun.service",
        "loginctl enable-linger",
    ] {
        assert!(calls.lines().any(|one| one == call), "{call}: {calls}");
    }

    let (worked, said) = place.run(&["daemon", "uninstall"]);
    assert!(worked, "{said}");
    assert!(!place.unit().exists());
    assert!(said.contains("stay"), "it says what is kept: {said}");
    let disable = "systemctl --user disable --now essorun.service";
    assert!(place.calls().contains(disable));
}

#[test]
fn start_and_stop_need_an_installed_service() {
    let place = Place::new();
    for what in ["start", "stop"] {
        let (worked, said) = place.run(&["daemon", what]);
        assert!(!worked && said.contains("essorun daemon install"), "{said}");
    }
    assert_eq!(place.calls(), "");
    place.run(&["daemon", "install"]);
    let (worked, said) = place.run(&["daemon", "stop"]);
    assert!(worked, "{said}");
    let stop = "systemctl --user stop essorun.service";
    assert!(place.calls().contains(stop));
}

#[test]
fn install_says_when_the_daemon_is_missing() {
    let place = Place::new();
    std::fs::remove_file(place.programs.join("essorun-daemon")).unwrap();
    let (worked, said) = place.run(&["daemon", "install"]);
    assert!(!worked && said.contains("essorun-daemon"), "{said}");
    assert!(!place.unit().exists());
}

/// systemd itself must understand the file. It only reads it here.
#[test]
fn systemd_understands_the_file() {
    let place = Place::new();
    place.run(&["daemon", "install"]);
    let check = std::process::Command::new("systemd-analyze")
        .args(["--user", "verify", "--man=no"])
        .arg(place.unit())
        .output();
    match check {
        Ok(output) => {
            let said = String::from_utf8_lossy(&output.stderr);
            let ours = said.lines().filter(|line| line.contains("essorun"));
            let ours: Vec<_> = ours.collect();
            assert!(ours.is_empty(), "{ours:?}");
        }
        Err(error) => eprintln!("NOT TESTED HERE: systemd-analyze: {error}"),
    }
}
