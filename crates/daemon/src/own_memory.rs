//! Keeps the memory of the daemon closed. It holds the text of sessions, and
//! later keys.

use nix::sys::resource::{Resource, setrlimit};

/// After a crash, the system must not write the memory into a file. And on Linux
/// no other program of the user may read it while the daemon runs. The programs
/// that the daemon starts do not write such a file either.
pub fn close() {
    let no_file = setrlimit(Resource::RLIMIT_CORE, 0, 0).is_ok();
    if !no_file || !no_other_program() {
        crate::log::line("the system did not close the memory of the daemon");
    }
}

#[cfg(target_os = "linux")]
fn no_other_program() -> bool {
    nix::sys::prctl::set_dumpable(false).is_ok()
}

/// Only Linux has such a switch.
#[cfg(not(target_os = "linux"))]
fn no_other_program() -> bool {
    true
}
