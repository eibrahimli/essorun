//! `essorun connectors install`, with a made-up `npm`.

use std::{fs, path::PathBuf};

use crate::{
    machine::{Machine, eventually},
    programs::Place,
};

const INSTALL: [&str; 2] = ["connectors", "install"];
const LOCK: &str = include_str!("../../../../connectors/package-lock.json");

/// Everything in the folder of Essorun that has to do with connectors.
fn folders(place: &Place) -> Vec<String> {
    let entries = fs::read_dir(place.machine.folder()).into_iter().flatten();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<_> = names
        .filter(|name| name.starts_with("connectors") && !name.ends_with("lock"))
        .collect();
    names.sort();
    names
}

/// Connectors of an older Essorun, installed by it.
fn install_old_ones(place: &Place) -> PathBuf {
    let (worked, said) = place.run(&INSTALL);
    assert!(worked, "{said}");
    fs::write(place.connectors().join("package-lock.json"), "old").unwrap();
    place.connectors().canonicalize().unwrap()
}

#[test]
fn the_connectors_are_installed_once() {
    let place = Place::new();
    let (worked, said) = place.run(&INSTALL);
    assert!(worked && said.contains("installed"), "{said}");
    let connectors = place.connectors();
    let lock = fs::read_to_string(connectors.join("package-lock.json"));
    assert_eq!(lock.unwrap(), LOCK);
    let there = connectors.join("node_modules/@agentclientprotocol/codex-acp/package.json");
    assert!(there.exists());
    let calls = place.calls();
    let expected = "npm ci --omit=optional --ignore-scripts ";
    assert!(calls.starts_with(expected), "{calls}");
    assert_eq!(folders(&place).len(), 2, "the link and the folder");

    let (worked, said) = place.run(&INSTALL);
    assert!(worked && said.contains("already"), "{said}");
    assert_eq!(place.calls(), calls, "npm was called again");
}

#[test]
fn an_update_replaces_the_old_ones() {
    let place = Place::new();
    let old = install_old_ones(&place);
    // Left from an install that was killed.
    let half = place.machine.folder().join("connectors-0000000000000000");
    fs::create_dir(&half).unwrap();
    let (worked, said) = place.run(&INSTALL);
    assert!(worked, "{said}");
    let lock = fs::read_to_string(place.connectors().join("package-lock.json"));
    assert_eq!(lock.unwrap(), LOCK);
    assert!(!old.exists() && !half.exists());
    assert_eq!(folders(&place).len(), 2);
}

/// npm works in a new folder, so the old ones stay complete until the end.
#[test]
fn an_update_that_fails_leaves_the_old_ones() {
    let place = Place::new();
    let old = install_old_ones(&place);
    let good = "mkdir -p node_modules; exit 0";
    for (script, reason) in [
        ("echo 'npm error code ENOTFOUND' >&2; exit 1", "internet"),
        ("echo 'npm error code EAI_AGAIN' >&2; exit 1", "internet"),
        ("echo 'npm error disk quota' >&2; exit 1", "disk quota"),
        (good, "reported no problem"),
    ] {
        place.script("npm", script);
        let (worked, said) = place.run(&INSTALL);
        assert!(!worked && said.contains(reason), "{script}: {said}");
        assert!(said.contains("Nothing was changed"), "{said}");
        assert_eq!(place.connectors().canonicalize().unwrap(), old);
        assert_eq!(
            folders(&place).len(),
            2,
            "something is left of the new ones"
        );
    }
}

#[test]
fn a_missing_or_old_node_is_named() {
    let place = Place::new();
    for (name, script, reason) in [
        ("node", "echo v18.20.1", "Node.js 18.20.1 is too old"),
        ("node", "echo something", "did not say"),
        ("node", "exit 1", "did not say"),
    ] {
        place.script(name, script);
        let (worked, said) = place.run(&INSTALL);
        assert!(!worked && said.contains(reason), "{said}");
        assert!(said.contains("22"), "{said}");
    }
    place.script("node", "echo v23.1.0");
    for (name, reason) in [("npm", "npm is missing"), ("node", "Node.js is missing")] {
        fs::remove_file(place.programs.join(name)).unwrap();
        let (worked, said) = place.run(&INSTALL);
        assert!(!worked && said.contains(reason), "{said}");
    }
    assert!(!place.calls().contains("npm"));
    assert!(folders(&place).is_empty());
}

/// A connector reads some of its files only when it needs them.
#[test]
fn nothing_is_changed_while_an_agent_is_open() {
    let machine = Machine::running();
    let session = machine.session("say hi");
    machine.settled(&session);
    let mut place = Place::around(machine);
    for command in [&INSTALL[..], &["daemon", "install"]] {
        let (worked, said) = place.run(command);
        assert!(!worked && said.contains("1 agent is open"), "{said}");
        assert!(said.contains("essorun daemon stop"), "{said}");
    }
    assert_eq!(place.calls(), "");
    // Archiving closes the agent. The daemon may go on.
    place.machine.essorun(&["archive", &session]).good();
    let (worked, said) = place.run(&INSTALL);
    assert!(worked, "{said}");
    place.machine.stop();
    fs::write(place.connectors().join("package-lock.json"), "old").unwrap();
    let (worked, said) = place.run(&INSTALL);
    assert!(worked, "it needs no daemon: {said}");
}

#[test]
fn only_one_install_runs_at_a_time() {
    let place = Place::new();
    let go_on = place.machine.home().join("go-on");
    let script = format!(
        "echo npm >> '{}'\nwhile [ ! -e '{}' ]; do sleep 0.05; done; exit 1",
        place.machine.home().join("calls").display(),
        go_on.display()
    );
    place.script("npm", &script);
    std::thread::scope(|scope| {
        let first = scope.spawn(|| place.run(&INSTALL));
        eventually("npm runs", || place.calls().contains("npm").then_some(()));
        let (worked, said) = place.run(&INSTALL);
        fs::write(&go_on, "").unwrap();
        assert!(!worked && said.contains("already"), "{said}");
        assert!(!first.join().unwrap().0);
    });
}
