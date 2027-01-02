//! Bounds shared by both ends of a connection.

use std::time::Duration;

/// Enough for proof of identity or one sealed pairing message.
pub const SMALL: usize = 1024;
/// The core's largest change or catch-up batch, with framing.
pub const CHANGE: usize = 4 * 1024 * 1024 + SMALL;
/// The core's largest locked command or answer, with routing and framing.
pub const COMMAND: usize = essorun_core::lock::MOST_BYTES + SMALL;
/// One page fits in a modest receive buffer.
pub const PAGE: usize = 1024 * 1024;
/// A small row count also bounds database work and empty-item overhead.
pub const PAGE_ROWS: usize = 200;
/// An encoded entry this large gets a page to itself.
pub const ENTRY: usize = 4 * 1024 * 1024;
/// Room for a large entry with its page header, or a saved legacy membership page.
pub const DATA: usize = CHANGE + SMALL;
/// A full signed list must fit the daemon, the reader with the smaller bound.
pub const MEMBERSHIP_READ_BYTES: usize = 16 * 1024 * 1024;
pub const MEMBERSHIP_READ_LINKS: usize = 65_536;
/// A pairing message fits in the same bound as an unknown peer.
pub const PAIR: usize = SMALL - 1;
/// Stop an unfinished proof quickly.
pub const LOGIN: Duration = Duration::from_secs(10);
/// Leave room for two lost or delayed heartbeats.
pub const HEARTBEAT: Duration = Duration::from_secs(20);
/// A connection with no traffic for this long is gone.
pub const IDLE: Duration = Duration::from_secs(60);
/// A partial frame must move bytes in either direction within this time.
pub const PROGRESS: Duration = Duration::from_secs(20);
/// Allow the no-progress interval plus time for the encoded frame at 8 KiB/s.
/// The byte count includes the kind byte and excludes the length prefix.
pub const fn frame_time(bytes: usize) -> Duration {
    let milliseconds = (bytes as u64 * 1000).div_ceil(8 * 1024);
    Duration::from_millis(PROGRESS.as_millis() as u64 + milliseconds)
}
/// Retry a lost connection quickly at first.
pub const RETRY_FIRST: Duration = Duration::from_secs(1);
/// Keep retries infrequent during a long outage.
pub const RETRY_LAST: Duration = Duration::from_secs(30);
/// Leave time for the person at the server to compare the words.
pub const APPROVAL: Duration = Duration::from_secs(10 * 60);
/// A live connection can still stop answering requests.
pub const REPLY: Duration = Duration::from_secs(60);
/// Give the terminal time to close an expired approval and report the result.
pub const APPROVAL_REPLY: Duration = Duration::from_secs(10 * 60 + 10);
/// The longest pause of a new device before it connects again to wait for its pairing.
pub const PAIR_RETRY: Duration = Duration::from_secs(5);
/// How long a connected device waits for the new device's offer. The new device
/// may need its longest pause and a slow login to come back.
pub const PAIR_OPEN: Duration = Duration::from_secs(15);
/// Allow a machine to reconnect and answer an earlier request.
pub const ROUTE_LIFE: Duration = Duration::from_secs(10 * 60);
/// Bound how many different places can wait for a reader to catch up.
pub const NEWS_MARKS: usize = 100_000;
/// Bound asynchronous messages retained during one client request.
pub const CLIENT_NEWS: usize = 32;
/// Allow a command and a page while the caller waits for a reply.
pub const CLIENT_WAITING: usize = COMMAND + PAGE;
