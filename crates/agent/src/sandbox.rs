//! Checks that the sandbox of an agent can work on this machine.
//!
//! An agent does not always notice this itself. With some system settings,
//! Claude Code starts normally and then every command fails.

use std::process::{Command, Stdio};

use crate::AgentKind;

/// Says what is wrong, in words for the user. `None` means that all is well.
pub fn problem(kind: AgentKind) -> Option<String> {
    system::problem(kind)
}

fn works(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(target_os = "linux")]
mod system {
    use essorun_workspace::fence::bubblewrap;

    use super::{AgentKind, works};
    use crate::command::find_on;

    const OUTER: [&str; 9] = [
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--unshare-user",
        "--unshare-pid",
    ];

    pub fn problem(kind: AgentKind) -> Option<String> {
        if kind.needs_fence() {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let Ok(program) = find_on(&path, "bwrap") else {
                return Some("bubblewrap is not installed".into());
            };
            if let Some(reason) = bubblewrap::version_problem(&program) {
                return Some(reason);
            }
        } else if !works("bwrap", &["--version"]) {
            return Some("bubblewrap is not installed".into());
        }
        let protection: &[&str] = if matches!(kind, AgentKind::Antigravity | AgentKind::Gemini) {
            &["--disable-userns", "--"]
        } else {
            &["--"]
        };
        let inside = |command: &[&str]| works("bwrap", &[&OUTER[..], protection, command].concat());
        if !inside(&["true"]) {
            return Some("bubblewrap is installed, but this system does not let it work".into());
        }
        // Its commands get a second sandbox inside the first one.
        let second = [
            "bwrap",
            "--ro-bind",
            "/",
            "/",
            "--unshare-user",
            "--unshare-net",
            "--disable-userns",
            "--",
            "true",
        ];
        if kind == AgentKind::OpenCode && !inside(&second) {
            return Some(
                "bubblewrap works, but this system does not allow a sandbox inside \
                 a sandbox, which Essorun needs for OpenCode"
                    .into(),
            );
        }
        if kind == AgentKind::ClaudeCode {
            if !works("socat", &["-V"]) {
                return Some("socat is not installed".into());
            }
            // Claude Code makes a second sandbox inside the first one.
            if !inside(&["unshare", "--user", "--map-root-user", "true"]) {
                return Some(
                    "bubblewrap works, but this system does not allow a sandbox inside \
                     a sandbox, which Claude Code needs"
                        .into(),
                );
            }
        }
        None
    }
}

#[cfg(not(target_os = "linux"))]
mod system {
    use super::{AgentKind, works};

    pub fn problem(_: AgentKind) -> Option<String> {
        let all = "(version 1)(allow default)";
        (!works("/usr/bin/sandbox-exec", &["-p", all, "/usr/bin/true"]))
            .then(|| "the sandbox of this Mac does not work".into())
    }
}
