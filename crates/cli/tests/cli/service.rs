//! `essorun daemon install`, without touching the real system.

#![cfg(target_os = "linux")]

use std::path::PathBuf;

use crate::programs::Place;

fn unit_file(place: &Place) -> PathBuf {
    let home = place.machine.home();
    home.join(".config/systemd/user/essorun.service")
}

#[test]
fn install_writes_the_service_and_uninstall_removes_it() {
    let place = Place::new();
    let (_, said) = place.run(&["daemon", "install"]);
    let unit = std::fs::read_to_string(unit_file(&place)).expect(&said);
    for line in [
        "Delegate=yes",
        "Restart=on-failure",
        "LimitCORE=0",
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
    assert!(!unit_file(&place).exists());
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
    assert!(!unit_file(&place).exists());
}

/// Without them no agent works, so the service is not even written.
#[test]
fn install_puts_the_connectors_there_first() {
    let place = Place::new();
    place.script("npm", "echo 'npm error code ENOTFOUND' >&2; exit 1");
    let (worked, said) = place.run(&["daemon", "install"]);
    assert!(!worked && said.contains("internet"), "{said}");
    assert!(!unit_file(&place).exists());
    assert_eq!(place.calls(), "");
    place.good_npm();
    place.run(&["daemon", "install"]);
    assert!(unit_file(&place).exists());
    assert!(place.connectors().join("node_modules").is_dir());
}

/// systemd itself must understand the file. It only reads it here.
#[test]
fn systemd_understands_the_file() {
    let place = Place::new();
    place.run(&["daemon", "install"]);
    let check = std::process::Command::new("systemd-analyze")
        .args(["--user", "verify", "--man=no"])
        .arg(unit_file(&place))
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
