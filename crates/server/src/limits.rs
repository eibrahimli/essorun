//! Server limits. The limits on wire bodies are in essorun_connection.

use std::time::Duration;

use tokio::time::Instant;

/// Keep room for the same number of logged-in devices and machines as before.
pub const KNOWN_CONNECTIONS: usize = 64;
/// One action normally uses one socket. A following terminal uses two.
/// Allow fifteen following terminals and two actions from one computer.
pub const COMPUTER_CONNECTIONS: usize = 32;
pub const PHONE_CONNECTIONS: usize = 16;
pub const UNKNOWN: usize = 16;
pub const UNKNOWN_PER_ADDRESS: usize = 4;
pub const UNKNOWN_PER_PREFIX: usize = UNKNOWN - UNKNOWN_PER_ADDRESS;
/// Allow more than two missed heartbeats while letting a client that slept
/// replace a dead socket before the normal idle timeout.
pub const REPLACE_AFTER: Duration = essorun_connection::limits::IDLE.saturating_sub(
    Duration::from_secs(essorun_connection::limits::HEARTBEAT.as_secs() / 2),
);
/// Separate login places for the recent addresses of known signers.
pub const RECENT: usize = 8;
pub const RECENT_PER_SIGNER: usize = 2;
pub const RECENT_ADDRESSES: usize = 128;
pub const RECENT_LIFE: Duration = Duration::from_secs(10 * 60);
// 512 first messages + 16 shared and 8 recent logins + 48 shared and
// 4 recent logins without a door token + 64 signed in = 652 remote places.
// Allow 32 more sockets for workers still closing. With 4 local clients,
// 5 listeners and 1 socket in accept, this is 694 of 1024 descriptors.
// SQLite, the directory lock and the runtime have 330 descriptors left.
pub const FIRST_TOTAL: usize = 512;
pub const FIRST_RECENT: usize = 16;
pub const FIRST_MESSAGES: usize = FIRST_TOTAL - FIRST_RECENT;
pub const FIRST_RECENT_PER_GROUP: usize = 8;
pub const FIRST_PER_GROUP: usize = 48;
pub const FIRST_PER_GROUP_BUSY: usize = 4;
pub const NO_DOOR: usize = 48;
pub const NO_DOOR_RECENT: usize = 4;
pub const CLOSING_CONNECTIONS: usize = 32;
pub const REMOTE_CONNECTIONS: usize = FIRST_TOTAL
    + UNKNOWN
    + RECENT
    + NO_DOOR
    + NO_DOOR_RECENT
    + KNOWN_CONNECTIONS
    + CLOSING_CONNECTIONS;
pub const NO_DOOR_PER_GROUP: usize = 4;
pub const NO_DOOR_RECENT_PER_GROUP: usize = 2;
pub const NO_DOOR_OPENS: Rate = Rate::per_second(64, 64);
pub const NO_DOOR_GROUP_OPENS: Rate = Rate::per_second(4, 4);
pub const NO_DOOR_RECENT_OPENS: Rate = Rate::per_second(8, 8);
pub const NO_DOOR_LOGIN: Duration = Duration::from_secs(3);
/// Give a newcomer time for a round trip and proof before another can evict it.
pub const LOGIN_GRACE: Duration = Duration::from_secs(2);
/// Leave time to send a large setup frame on a slow link.
pub const STRANGER_LIFE: Duration = Duration::from_secs(3 * 60);
pub const ADDRESSES: usize = 1024;
/// One address can share initial setup, pairing, recovery and removal notices.
pub const STRANGER_TRIES: u8 = 16;
pub const STRANGER_WINDOW: Duration = Duration::from_secs(60);
/// Delay repeated proofs before checking their signatures.
pub const STRANGER_PAUSE: Duration = Duration::from_millis(100);
/// Leave enough of the tentative place's grace for a real recovery proof.
pub const STRANGER_MAX_PAUSE: Duration = Duration::from_millis(700);
pub const WORDS_WINDOW: Duration = Duration::from_secs(3);
/// At most 256 KiB for 128 pairs of wire::PAIR-sized bodies, plus metadata.
pub const PAIRS: usize = 128;
pub const PAIRS_PER_DEVICE: usize = 8;
/// Setup uses one connection for the new key and one for the recovery words.
/// A third covers one that went silent. This leaves a place for a newcomer
/// even from the same address, and most places whoever has the start code.
pub const PROVEN_STRANGERS: usize = 3;
pub const STRANGER_REPORT: Duration = Duration::from_secs(60);

const GROUP_OPENS_PER_SECOND: u32 = 16;
// Each shared place can be used by a different group that opens and closes
// at its full rate. Give the shared bucket a full second of that traffic.
pub const SHARED_OPENS_PER_SECOND: u32 = UNKNOWN as u32 * GROUP_OPENS_PER_SECOND;
pub const OPENS: Rate = Rate::per_second(SHARED_OPENS_PER_SECOND as u64, SHARED_OPENS_PER_SECOND);
pub const RECENT_OPENS: Rate = Rate::per_second(32, 32);
pub const OPENS_PER_ADDRESS: Rate = Rate::per_second(GROUP_OPENS_PER_SECOND as u64, 32);
pub const RECENT_OPENS_PER_SIGNER: Rate = Rate::per_second(4, 8);
/// A machine catching up sends an envelope, entry batches, and a state per
/// session, waiting for each reply. A burst covers many such small sessions.
pub const MEMBER_MESSAGES: Rate = Rate::per_second(128, 256);
/// Pairing polls about three times a second.
pub const STRANGER_MESSAGES: Rate = Rate::per_second(8, 16);

#[derive(Clone, Copy)]
pub struct Rate {
    step: Duration,
    burst: u32,
}

impl Rate {
    const fn per_second(count: u64, burst: u32) -> Self {
        Self {
            step: Duration::from_nanos(1_000_000_000 / count),
            burst,
        }
    }

    fn capacity(self) -> Duration {
        self.step * self.burst
    }
}

struct Balance {
    at: Instant,
    credit: Duration,
}

pub struct Bucket {
    balance: Option<Balance>,
}

impl Bucket {
    pub fn new() -> Self {
        Self { balance: None }
    }

    pub fn credit(&self, now: Instant, rate: Rate) -> Duration {
        self.balance.as_ref().map_or(rate.capacity(), |balance| {
            (balance.credit + now.duration_since(balance.at)).min(rate.capacity())
        })
    }

    pub fn full_at(&self, rate: Rate) -> Option<Instant> {
        self.balance
            .as_ref()
            .map(|balance| balance.at + (rate.capacity() - balance.credit))
    }

    pub fn can_take(&self, now: Instant, rate: Rate) -> bool {
        self.can_take_leaving(now, rate, 0)
    }

    pub fn can_take_leaving(&self, now: Instant, rate: Rate, spare: u32) -> bool {
        self.credit(now, rate) >= rate.step * (1 + spare)
    }

    pub fn take(&mut self, now: Instant, rate: Rate) -> Result<(), Duration> {
        let available = self.credit(now, rate);
        let credit = available
            .checked_sub(rate.step)
            .ok_or_else(|| rate.step - available)?;
        self.balance = Some(Balance { at: now, credit });
        Ok(())
    }
}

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
/// The service has 512 MiB. Large reads and writes can keep 128 MiB of
/// bodies between them. Even if every remote worker is closing, small
/// reads can keep under 43 MiB and tiny queued and writing frames under
/// 66 MiB (49 frames per worker). Coalesced notices have their own cap.
/// The rest is for up to four staged lists, live and proposed membership,
/// TLS, SQLite and temporary copies made while handling one request.
/// A signer can hold about 32 MiB, leaving room for another full body.
pub const MEMBER_BODY_BYTES: usize = 64 * 1024 * 1024;
pub const OUTGOING_BODY_BYTES: usize = 64 * 1024 * 1024;
/// One full forwarded command and one full reply page, including their framing.
pub const OUTGOING_BYTES_PER_SIGNER: usize =
    essorun_connection::limits::COMMAND + essorun_connection::limits::DATA + 8;
pub const UNGUARDED_BODY_BYTES: usize = 64 * 1024;
pub const UNGUARDED_OUTGOING_BYTES: usize = 2 * 1024;
pub const LARGE_BODIES_PER_SIGNER: usize = 2;
pub const LARGE_BODY_WAIT: Duration = Duration::from_secs(20);
/// File pieces are 1 MiB before base64, and the CLI and daemon allow 1 MiB of
/// message text before JSON escaping. Keep the existing wire allowance for
/// any encoding that fits, up to 20 seconds plus 16 MiB and framing at
/// 8 KiB/s (34 minutes 28.125 seconds). Smaller frames keep their shorter time.
pub const LARGE_BODY_LIFE: Duration =
    essorun_connection::limits::frame_time(essorun_connection::limits::COMMAND);
pub const NEWS_MARKS_PER_PEER: usize = 2048;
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
/// A queued large frame or command must start writing within this time.
/// A started frame gets its own transfer allowance at the same rate as a receive.
pub const OUTGOING_WAIT: Duration = Duration::from_secs(30);
/// Leave up to one GiB for the rest of the system, including on small disks.
pub fn disk_floor(total: u64) -> u64 {
    (total / 20).min(1024 * 1024 * 1024)
}
/// The WAL still needs physical space for new bytes and index pages.
pub const WAL_ROOM: u64 = 1024 * 1024;
/// Retry a listener after temporary resource exhaustion.
pub const ACCEPT_PAUSE: Duration = Duration::from_millis(100);
/// Addresses for devices. The local socket is one more listener.
pub const LISTENERS: usize = 4;
/// Look again for an address that is not there yet.
pub const LISTEN_RETRY: Duration = Duration::from_secs(3);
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
/// Keep all accepted notes, but bound notes for sessions we never saw.
pub const UNSEEN_DELETIONS_PER_MACHINE: i64 = 10_000;
pub const CLEANUP_PAUSE: Duration = Duration::from_millis(10);
/// Retry a pending deletion once space or the checkpoint becomes available.
pub const CLEANUP_RETRY: Duration = Duration::from_secs(1);
/// On a busy disk, fail a competing SQLite write within one heartbeat.
pub const DB_WAIT: Duration = Duration::from_secs(2);
/// Local administration only needs a verb or short consent.
pub const ADMIN_LINE: usize = 272;
/// An administrator may inspect status while a start is waiting for consent.
pub const ADMIN_CONNECTIONS: usize = 4;
