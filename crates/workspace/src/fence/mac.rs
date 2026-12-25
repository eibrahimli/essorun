//! The fence on the Mac: `sandbox-exec` with a profile.
//!
//! Everything is forbidden that the profile does not name. This matters most
//! for the services of the system: `launchctl`, `open` and AppleScript could
//! start a program outside of the fence.
//!
//! No path is written into the profile. Paths are parameters, so no sign in a
//! path can change the rules. The last rule that fits counts.

use std::{
    ffi::{OsStr, OsString},
    fmt::Write,
    path::Path,
};

use tokio::process::Command;

use super::{
    Plan,
    family::{Mark, OPEN_FILE},
};

const PROGRAM: &str = "/usr/bin/sandbox-exec";

const ALWAYS: &str = r#"(version 1)
(deny default)
(allow process-exec)
(allow process-fork)
(allow signal (target same-sandbox))
(allow process-info* (target same-sandbox))
(allow sysctl-read)
(allow ipc-posix-sem)
(allow mach-lookup (global-name "com.apple.system.opendirectoryd.libinfo"))
(allow file-read*)
(allow file-write-data
  (literal "/dev/null")
  (literal "/dev/zero")
  (literal "/dev/stdout")
  (literal "/dev/stderr")
  (subpath "/dev/fd"))
"#;

/// Sockets of other programs stay closed, except the one for looking up names.
const INTERNET: &str = r#"(allow system-socket)
(allow network-outbound (remote ip "*:*"))
(allow network-bind (local ip "*:*"))
(allow network-inbound (local ip "*:*"))
(allow network-outbound (literal "/private/var/run/mDNSResponder"))
(allow mach-lookup
  (global-name "com.apple.SystemConfiguration.configd")
  (global-name "com.apple.SystemConfiguration.DNSConfiguration")
  (global-name "com.apple.trustd.agent"))
"#;

pub fn command(plan: &Plan, mark: &Mark, first_step: &[OsString]) -> Command {
    let (profile, names) = profile(plan);
    let mut command = Command::new(PROGRAM);
    for (name, path) in names {
        let mut pair = OsString::from(name);
        pair.push("=");
        pair.push(path);
        command.arg("-D").arg(pair);
    }
    command.arg("-p").arg(profile);
    // Everything that the command starts keeps this file open.
    command
        .args(["/bin/sh", "-c", OPEN_FILE, "sh"])
        .arg(&mark.file);
    command.args(first_step).current_dir(&plan.workspace);
    command
}

fn profile(plan: &Plan) -> (String, Vec<(String, &OsStr)>) {
    let mut text = String::from(ALWAYS);
    let mut names = Vec::new();
    if plan.internet {
        text.push_str(INTERNET);
    }
    let mut rule = |rule: &str, path| {
        let name = format!("PATH_{}", names.len());
        let _ = writeln!(
            text,
            "{}",
            rule.replace('$', &format!("(param \"{name}\")"))
        );
        names.push((name, Path::as_os_str(path)));
    };
    const HIDE: &str = "(deny file-read* file-write* (subpath $))";
    let (outside, inside) = plan.hidden();
    outside.iter().for_each(|path| rule(HIDE, path));
    for folder in &plan.readable {
        rule("(allow file-read* (subpath $))", folder);
    }
    for folder in &plan.writable {
        rule("(allow file-read* file-write* (subpath $))", folder);
        // Sockets that belong to the command itself.
        rule("(allow network* (subpath $))", folder);
    }
    if let Some(file) = &plan.git_file {
        rule("(deny file-write* (literal $))", file);
    }
    inside.iter().for_each(|path| rule(HIDE, path));
    (text, names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_path_gets_into_the_profile() {
        let bad = "/a\")(allow default)(\"";
        let plan = Plan {
            workspace: bad.into(),
            git_file: Some(format!("{bad}/.git").into()),
            readable: vec![bad.into()],
            writable: vec!["/a/temp".into(), bad.into()],
            hidden: vec!["/a/keys".into(), format!("{bad}/key").into()],
            internet: false,
        };
        let (text, names) = profile(&plan);
        assert!(!text.contains("(allow default)") && !text.contains("/a"));
        assert!(!text.contains("remote ip"));
        assert_eq!(text.matches('(').count(), text.matches(')').count());
        // The key in the workspace is hidden after the workspace was opened.
        let last = text.lines().last().unwrap_or_default();
        assert!(last.starts_with("(deny file-read* file-write*"));
        let (name, path) = names.last().unwrap();
        assert!(last.contains(&format!("(param \"{name}\")")));
        assert_eq!(*path, OsStr::new(&format!("{bad}/key")));
    }
}
