//! What all parts of Essorun share.
//!
//! - [`api`]: the questions that a device asks a daemon, and the answers.
//! - [`id`]: the names of sessions, jobs and machines.
//! - [`schedule`]: when a job starts.

pub mod api;
pub mod id;
pub mod schedule;
