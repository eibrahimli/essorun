//! Runs the real program `essorun-daemon` with the fake agent.

mod agents;
mod faults;
#[cfg(target_os = "linux")]
mod full_disk;
mod job_kills;
mod jobs;
mod limits;
mod long;
mod machine;
mod never_twice;
mod private;
mod review_jobs;
mod sessions;
mod stress;
#[cfg(target_os = "linux")]
mod systemd;
