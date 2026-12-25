//! How much may happen at the same time, and how long things may take. The user
//! will be able to change some of these later.

use std::time::Duration;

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
            collect: Duration::from_millis(300),
            look: Duration::from_millis(500),
            stop: Duration::from_secs(8),
        }
    }
}
