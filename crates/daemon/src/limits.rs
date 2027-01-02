//! How much may happen at the same time, and how long things may take. The user
//! will be able to change some of these later.

use std::time::Duration;

use essorun_agent::VersionWait;

#[derive(Debug, Clone)]
pub struct Limits {
    /// Agents that work at the same time. The others wait.
    pub working: usize,
    /// All open agents, also those that wait for the user or for a message. The
    /// number comes from the memory measured in step 1.
    pub open: usize,
    /// Workspaces that are made at the same time. A setup command such as
    /// `npm install` needs a lot of memory too.
    pub preparing: usize,
    /// An agent without a message is stopped after this time to free memory.
    pub idle: Duration,
    /// How long an agent may take to react when the user stops it.
    pub cancel: Duration,
    /// The longest time for a setup command.
    pub setup: Duration,
    /// The longest time that the agent works in one run of a job. Waiting for the
    /// user, for a place or for the setup does not count (decision 0027).
    pub work: Duration,
    /// The longest time for a check command.
    pub check: Duration,
    /// The longest time to send a branch to the remote.
    pub push: Duration,
    /// The longest time to look for all GitHub warnings before removing a job.
    pub removal_look: Duration,
    /// The longest time for an agent to say its version.
    pub version: Duration,
    /// The clock is looked at after this time at the latest. So a computer that
    /// slept, or a clock that was changed, is noticed.
    pub clock: Duration,
    /// When less than this many bytes, or less than this part of the disk in
    /// percent, is free, no job starts.
    pub disk: u64,
    pub disk_percent: u64,
    /// Pieces of text are collected for this long before they are saved.
    pub collect: Duration,
    /// How often we look which programs an agent has started.
    pub look: Duration,
    /// After this time the daemon ends, even when an agent does not.
    pub stop: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            working: 3,
            open: 6,
            preparing: 3,
            idle: Duration::from_secs(10 * 60),
            cancel: Duration::from_secs(10),
            setup: Duration::from_secs(30 * 60),
            work: Duration::from_secs(3 * 60 * 60),
            check: Duration::from_secs(30 * 60),
            push: Duration::from_secs(5 * 60),
            removal_look: Duration::from_secs(60),
            version: VersionWait::default().longest,
            clock: Duration::from_secs(30),
            disk: 1024 * 1024 * 1024,
            disk_percent: 2,
            collect: Duration::from_millis(300),
            look: Duration::from_millis(500),
            stop: Duration::from_secs(8),
        }
    }
}
