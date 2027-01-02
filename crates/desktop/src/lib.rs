//! State and daemon connection for the Mac app.

#![cfg(target_os = "macos")]

pub mod clock;
pub mod conversation;
pub mod daemon;
pub mod job_words;
pub mod local;
pub mod memory;
pub mod state;
pub mod tabs;

#[cfg(feature = "example")]
pub mod example;
