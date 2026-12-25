//! The tool with a made-up system around it: the home folder is a temporary one,
//! and `systemctl`, `loginctl`, `node` and `npm` are small scripts. Only these
//! can be found, so nothing on the real system is touched.

use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use crate::machine::Machine;

pub const CONNECTORS: [&str; 2] = ["codex-acp", "claude-agent-acp"];

pub struct Place {
    pub machine: Machine,
    pub programs: PathBuf,
}

impl Place {
    pub fn new() -> Self {
        Self::around(Machine::new())
    }

    pub fn around(machine: Machine) -> Self {
        // The tool looks for the daemon in its own folder.
        let programs = machine.home().join("pro grams%$");
        std::fs::create_dir(&programs).unwrap();
        let place = Self { machine, programs };
        shell(
            "cp \"$0\" \"$1\"",
            &[
                Path::new(env!("CARGO_BIN_EXE_essorun")),
                &place.programs.join("essorun"),
            ],
            "",
        );
        for name in ["systemctl", "loginctl"] {
            place.script(name, &place.write_down(name));
        }
        place.script("essorun-daemon", "exit 0");
        place.script("node", "echo v22.0.0");
        place.good_npm();
        place
    }

    fn write_down(&self, name: &str) -> String {
        let calls = self.machine.home().join("calls");
        format!("echo {name} \"$@\" >> '{}'", calls.display())
    }

    pub fn script(&self, name: &str, text: &str) {
        let text = format!("#!/bin/sh\nPATH=/usr/bin:/bin\n{text}\n");
        shell(
            "cat > \"$0\" && chmod 700 \"$0\"",
            &[&self.programs.join(name)],
            &text,
        );
    }

    /// Makes the same folders as the real one, and writes down how and where it
    /// was called.
    pub fn good_npm(&self) {
        let mut script = format!("{}\npwd -P > called-here\n", self.write_down("npm"));
        for name in CONNECTORS {
            let folder = format!("node_modules/@agentclientprotocol/{name}");
            script += &format!(
                "mkdir -p {folder}\nversion=$(sed -n 's/.*{name}\": \"\\(.*\\)\".*/\\1/p' package.json)\n\
                 echo \"{{\\\"version\\\": \\\"$version\\\"}}\" > {folder}/package.json\n"
            );
        }
        self.script("npm", &script);
    }

    pub fn run(&self, args: &[&str]) -> (bool, String) {
        let output = Command::new(self.programs.join("essorun"))
            .args(args)
            .env_clear()
            .env("HOME", self.machine.home())
            .env("PATH", &self.programs)
            .env("ESSORUN_START_PATIENCE", "0")
            .output()
            .unwrap();
        let text = [output.stdout, output.stderr].concat();
        let text = String::from_utf8(text).unwrap();
        (output.status.success(), text)
    }

    pub fn calls(&self) -> String {
        std::fs::read_to_string(self.machine.home().join("calls")).unwrap_or_default()
    }

    /// The folder in which the daemon looks for the connectors.
    pub fn connectors(&self) -> PathBuf {
        self.machine.folder().join("connectors")
    }
}

/// Files with programs are written by another program. A program that we write
/// ourselves could be busy: another test that starts something at the same moment
/// holds it open a little longer.
fn shell(script: &str, args: &[&Path], input: &str) {
    let mut shell = Command::new("/bin/sh")
        .args(["-c", script])
        .args(args)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = shell.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    assert!(shell.wait().unwrap().success());
}
