//! Runs the real program `essorun-daemon` with the fake agent.

mod agents;
mod limits;
mod long;
mod machine;
mod never_twice;
mod private;
mod sessions;
#[cfg(target_os = "linux")]
mod systemd;
