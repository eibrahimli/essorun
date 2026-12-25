//! Gives the daemon a control group (cgroup) of its own inside its systemd
//! service. The agents get theirs from `essorun_agent`, and the service itself
//! stays empty, as systemd wants it with `Delegate=yes`.

#[cfg(target_os = "linux")]
pub fn enter() {
    use std::{fs, path::Path};

    // systemd names the program that it started. Any other program that runs
    // inside somebody else's service must not change it.
    let me = std::process::id().to_string();
    if std::env::var("SYSTEMD_EXEC_PID").ok().as_deref() != Some(me.as_str()) {
        return;
    }
    let own = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let Some(own) = own.lines().find_map(|line| line.strip_prefix("0::/")) else {
        return;
    };
    if !own.ends_with(".service") {
        return;
    }
    let group = Path::new("/sys/fs/cgroup").join(own).join("daemon");
    let entered = fs::create_dir_all(&group).and_then(|()| {
        // All threads of the program move together.
        fs::write(group.join("cgroup.procs"), &me)
    });
    if entered.is_err() {
        crate::log::line("there is no control group for the daemon");
    }
}

#[cfg(not(target_os = "linux"))]
pub fn enter() {}
