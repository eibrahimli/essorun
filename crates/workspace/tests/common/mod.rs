//! Shared by the tests: sample folders, and trying an attack first without and
//! then with the protection.

#![allow(dead_code)]

use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::Duration,
};

use essorun_workspace::fence::{Ended, Fence, Outcome};
use tempfile::TempDir;

/// Outside `/tmp`, because the fence replaces that folder.
pub fn folder() -> (TempDir, PathBuf) {
    let home = std::env::var_os("ESSORUN_TEST_WORKSPACES")
        .map_or_else(|| std::env::home_dir().unwrap(), PathBuf::from);
    let temp = tempfile::Builder::new()
        .prefix(".essorun-test-")
        .tempdir_in(home)
        .unwrap();
    let path = temp.path().canonicalize().unwrap();
    (temp, path)
}

/// Only GitHub may skip the fence. Everywhere else a missing fence is a fault.
pub async fn fence_works() -> bool {
    let (_temp, folder) = folder();
    let place = Place::new(&folder);
    match place.fence().run("true").await {
        Ok(_) => true,
        Err(error) if std::env::var_os("GITHUB_ACTIONS").is_some() => {
            not_tested(&error.to_string());
            false
        }
        Err(error) => panic!("{error}"),
    }
}

pub fn not_tested(why: &str) {
    say(&format!("\n*** NOT TESTED HERE: {why} ***\n"));
}

/// Not `eprintln!`, because the test program hides that.
pub fn say(text: &str) {
    let _ = writeln!(std::io::stderr(), "{text}");
}

#[macro_export]
macro_rules! needs_fence {
    () => {
        if !common::fence_works().await {
            return;
        }
    };
}

pub struct Place {
    pub workspace: PathBuf,
    pub temp: PathBuf,
    pub outside: PathBuf,
}

impl Place {
    pub fn new(folder: &Path) -> Self {
        let make = |name: &str| {
            let folder = folder.join(name);
            std::fs::create_dir_all(&folder).unwrap();
            folder
        };
        Self {
            workspace: make("work"),
            temp: make("temp"),
            outside: make("outside"),
        }
    }

    pub fn fence(&self) -> Fence {
        Fence {
            workspace: self.workspace.clone(),
            temp: self.temp.clone(),
            cache: None,
            hidden: Vec::new(),
            internet: false,
            own_sockets: false,
            longest: Duration::from_secs(30),
        }
    }
}

/// Runs a script without any protection.
pub fn plain(folder: &Path, script: &str) -> Output {
    Command::new("/bin/sh")
        .args(["-c", script])
        .current_dir(folder)
        .output()
        .unwrap()
}

/// Runs a script that has to work, and returns its output.
pub fn sh(folder: &Path, script: &str) -> String {
    let output = plain(folder, script);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{script}\n{errors}");
    String::from_utf8(output.stdout).unwrap().trim_end().into()
}

pub fn quoted(path: &Path) -> String {
    format!("'{}'", path.to_str().unwrap().replace('\'', r"'\''"))
}

pub async fn well(fence: &Fence, command: &str) -> String {
    let Outcome { ended, output } = fence.run(command).await.unwrap();
    assert_eq!(ended, Ended::Well, "{command}\n{output}");
    output
}

/// Runs one test again in a program of its own, with another environment.
/// Returns true in the new program, which then does the work.
pub fn again(test: &str, environment: &[(&str, &Path)]) -> bool {
    if std::env::var_os("ESSORUN_TEST_AGAIN").is_some() {
        return true;
    }
    let done = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .envs(environment.iter().copied())
        .env("ESSORUN_TEST_AGAIN", "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&done.stdout);
    let errors = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{text}\n{errors}");
    assert!(text.contains("1 passed"), "{text}");
    false
}

/// Whether a program with this word in its command runs on the machine.
pub fn runs(word: &str) -> bool {
    let output = Command::new("ps")
        .args(["-axww", "-o", "command="])
        .output();
    let output = output.unwrap().stdout;
    String::from_utf8_lossy(&output)
        .lines()
        .any(|line| line.contains(word))
}
