//! Runs the real program `essorun-daemon` with the fake agent.

mod agents;
mod faults;
#[cfg(target_os = "linux")]
mod full_disk;
mod limits;
mod long;
mod machine;
mod never_twice;
mod private;
mod sessions;
mod stress;
#[cfg(target_os = "linux")]
mod systemd;
