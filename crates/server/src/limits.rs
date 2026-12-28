//! Server limits. The limits on wire bodies are in essorun_connection.

use std::time::Duration;

/// Give a small private network room for devices, machines, and pairing.
pub const CONNECTIONS: usize = 64;
/// Leave other addresses places to connect during a burst.
pub const PER_ADDRESS: usize = 16;
/// Keep slots free for known peers when strangers open connections.
pub const UNKNOWN: usize = 16;
/// Keep tentative slots available across addresses.
pub const UNKNOWN_PER_ADDRESS: usize = 4;
/// Remember recent callers with bounded space.
pub const ADDRESSES: usize = 1024;
/// Let ordinary pairing and recovery reconnect a few times.
pub const STRANGER_TRIES: u8 = 8;
/// Forget a burst of failed logins after a short pause.
pub const STRANGER_WINDOW: Duration = Duration::from_secs(60);
/// Delay repeated proofs before checking their signatures.
pub const STRANGER_PAUSE: Duration = Duration::from_millis(100);
/// Slow down checks of proofs using the recovery words.
pub const WORDS_PAUSE: Duration = Duration::from_secs(1);
/// Keep one try with the words from monopolizing verification.
pub const WORDS_WINDOW: Duration = Duration::from_secs(3);
/// A household can pair several people without filling all slots.
pub const PAIRS: usize = 16;
/// A stranger can post one offer without taking all the slots.
pub const PAIRS_PER_SIGNER: usize = 1;
/// One address cannot claim every pairing slot.
pub const PAIRS_PER_ADDRESS: usize = 4;
/// Bound the number of copies of the list held during a restore.
pub const RESTORE_STAGES: usize = 4;
/// Bound the extra links a peer can stage before local review.
pub const STAGED_BYTES: usize = 16 * 1024 * 1024;
/// Leave room for ten signed recovery-use records on a final links page.
pub const RECOVERY_RECORDS_BYTES: usize = 10 * (145 + 4);
/// Match the lifetime of a core pairing code.
pub const PAIR_LIFE: Duration = Duration::from_millis(essorun_core::pairing::COUNTS_FOR as u64);
/// Allow ordinary pairing while giving others time to remove a device.
pub const CHANGES: usize = 8;
/// Reserve some of the shared change allowance for different devices.
pub const CHANGES_PER_SIGNER: usize = 4;
/// Use a rolling window so a burst cannot straddle a boundary.
pub const CHANGE_WINDOW: Duration = Duration::from_secs(60);
/// A page of signed links and final private parts fits a change-sized frame.
pub const LINK_ROWS: usize = 32;
/// Match the number of links a core device sends in one catch-up batch.
pub const CATCH_UP_LINKS: usize = 100;
/// Give smaller control messages room alongside one large command.
pub const CONTROL_BYTES: usize = essorun_connection::limits::COMMAND + 32 * 1024;
/// Keep replies and route closures deliverable even when forwarding is full.
pub const REPLY_FRAMES: usize = 16;
/// Allow one large reply and leave space for short replies.
pub const REPLY_BYTES: usize = essorun_connection::limits::DATA + 4096;
/// Bound the overhead of many small messages for one reader.
pub const WAITING_FRAMES: usize = 32;
/// Limit outstanding commands from one device to one machine without storing
/// their bodies. A machine that is off does not use up the places of others.
pub const COMMANDS_PER_DEVICE: usize = 8;
/// A live command must leave the server promptly.
pub const COMMAND_LIFE: Duration = Duration::from_secs(30);
/// Leave room for SQLite to write locked entries and its journal.
pub const DISK_FLOOR: u64 = 24 * 1024 * 1024;
/// The WAL still needs physical space for new bytes and index pages.
pub const WAL_ROOM: u64 = 1024 * 1024;
/// Retry a listener after temporary resource exhaustion.
pub const ACCEPT_PAUSE: Duration = Duration::from_millis(100);
/// This allocated file can be freed for membership writes in an emergency.
pub const DISK_RESERVE: u64 = 8 * 1024 * 1024;
/// Give back only this much for one change, so that the next ones find some too.
pub const RESERVE_PIECE: u64 = 1024 * 1024;
/// Allocate the reserve without making an equally large memory buffer.
pub const RESERVE_CHUNK: usize = 64 * 1024;
/// Keep old WAL allocation modest so the free-space check stays meaningful.
pub const WAL_BYTES: i64 = 4 * 1024 * 1024;
/// Cap WAL growth from copies when a reader pins a checkpoint.
pub const COPY_WAL_LIMIT: u64 = 16 * 1024 * 1024;
/// Keep each cleanup transaction short and leave the lock free between batches.
pub const DELETE_BATCH: usize = 1000;
/// Large entries end a batch sooner.
pub const DELETE_BYTES: u64 = 16 * 1024 * 1024;
pub const CLEANUP_PAUSE: Duration = Duration::from_millis(10);
/// Retry a pending deletion once space or the checkpoint becomes available.
pub const CLEANUP_RETRY: Duration = Duration::from_secs(1);
/// On a busy disk, fail a competing SQLite write within one heartbeat.
pub const DB_WAIT: Duration = Duration::from_secs(2);
/// Local administration only needs a verb or short consent.
pub const ADMIN_LINE: usize = 64;
/// An administrator may inspect status while a start is waiting for consent.
pub const ADMIN_CONNECTIONS: usize = 4;
