//! Runs the real program `essorun-daemon` with the fake agent.

mod agents;
mod faults;
#[cfg(target_os = "linux")]
mod full_disk;
mod git_kills;
mod job_kills;
mod jobs;
mod late_answers;
mod limits;
mod long;
mod machine;
mod machine_news;
mod message_queue;
mod never_twice;
mod new_agents;
mod permission;
mod private;
mod pull_requests;
mod remote;
mod sessions;
mod stress;
#[cfg(target_os = "linux")]
mod systemd;

#[path = "attachments.rs"]
mod sessions_attachments;
