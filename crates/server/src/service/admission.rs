use std::{
    cmp::Reverse,
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    time::Duration,
};

use essorun_core::keys::Signer;
use tokio::{sync::watch, time::Instant};

use crate::limits::{self, Bucket};

pub(super) fn canonical_address(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(ip) => ip.to_ipv4_mapped().map_or(address, IpAddr::V4),
        _ => address,
    }
}

pub(super) fn address_group(address: IpAddr) -> IpAddr {
    match canonical_address(address) {
        IpAddr::V4(ip) if ip.is_loopback() => Ipv4Addr::LOCALHOST.into(),
        IpAddr::V4(ip) => ip.into(),
        IpAddr::V6(ip) => Ipv6Addr::from(u128::from(ip) & (u128::MAX << 64)).into(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pool {
    Stranger,
    Recent(Signer),
    Known,
}

impl Pool {
    fn same_pool(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Stranger, Self::Stranger) | (Self::Recent(_), Self::Recent(_))
        )
    }
}

pub(super) struct Socket {
    pub address: IpAddr,
    pub group: IpAddr,
    pub since: Instant,
    pub pool: Pool,
    pub _close: watch::Sender<()>,
}

impl Socket {
    fn place_group(&self) -> IpAddr {
        match self.pool {
            Pool::Recent(_) => self.address,
            _ => self.group,
        }
    }
}

/// Separates recent login places from the shared pool. When a pool is full,
/// a group with at least two more places can lose one during the login grace.
pub(super) fn place(
    sockets: &HashMap<u64, Socket>,
    group: IpAddr,
    pool: Pool,
    protected: impl Fn(u64) -> bool,
    replacing: Option<u64>,
    now: Instant,
    attached: impl Fn(u64) -> bool,
) -> Option<Option<u64>> {
    let mut groups = HashMap::<_, usize>::new();
    let mut total = 0;
    let mut recent = 0;
    let mut ceiling = limits::UNKNOWN;
    if matches!(pool, Pool::Recent(_)) {
        ceiling = limits::RECENT;
    }
    for (&id, socket) in sockets {
        if replacing == Some(id) || !pool.same_pool(socket.pool) {
            continue;
        }
        total += 1;
        recent += usize::from(matches!(pool, Pool::Recent(_)) && socket.pool == pool);
        *groups.entry(socket.place_group()).or_default() += 1;
    }
    let incoming = groups.get(&group).copied().unwrap_or(0);
    let group_full = incoming >= limits::UNKNOWN_PER_ADDRESS;
    let recent_full = recent >= limits::RECENT_PER_SIGNER;
    if !group_full && !recent_full && total < ceiling {
        return Some(None);
    }
    sockets
        .iter()
        .filter(|&(&id, socket)| {
            pool.same_pool(socket.pool)
                && (!group_full || socket.place_group() == group)
                && (!recent_full || socket.pool == pool)
                && replacing != Some(id)
                && (groups[&socket.place_group()] >= incoming + 2
                    || now.duration_since(socket.since) >= limits::LOGIN_GRACE)
                && !protected(id)
        })
        .min_by_key(|&(&id, socket)| (Reverse(groups[&socket.place_group()]), attached(id), id))
        .map(|(&id, _)| Some(id))
}

struct Address {
    opens: Bucket,
    first: Instant,
    tries: u8,
}

impl Address {
    fn tries(&self, now: Instant) -> u8 {
        if now.duration_since(self.first) < limits::STRANGER_WINDOW {
            self.tries
        } else {
            0
        }
    }
}

struct Recent {
    address: IpAddr,
    // Live signers have no expiry.
    until: Option<Instant>,
    opens: Bucket,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Counts {
    pub refused: u64,
    pub pushed_out: u64,
}

impl std::fmt::Display for Counts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Refused connections: {}. Pushed out connections: {}.",
            self.refused, self.pushed_out
        )
    }
}

pub(super) struct Admission {
    addresses: HashMap<IpAddr, Address>,
    new_address_after: Option<Instant>,
    recent: HashMap<Signer, Recent>,
    opens: Bucket,
    reserved: Bucket,
    pub counts: Counts,
    reported: Counts,
    report_at: Instant,
}

impl Admission {
    pub fn new() -> Self {
        Self {
            addresses: HashMap::new(),
            new_address_after: None,
            recent: HashMap::new(),
            opens: Bucket::new(),
            reserved: Bucket::new(),
            counts: Counts::default(),
            reported: Counts::default(),
            report_at: Instant::now() + limits::STRANGER_REPORT,
        }
    }

    pub fn recent_signers(
        &self,
        address: IpAddr,
        now: Instant,
    ) -> impl Iterator<Item = Signer> + '_ {
        self.reserved
            .can_take(now, limits::RECENT_OPENS)
            .then_some(&self.recent)
            .into_iter()
            .flatten()
            .filter_map(move |(&signer, recent)| {
                // A new IPv6 address is a newcomer, even inside the same /64.
                (recent.address == address
                    && recent.until.is_none_or(|until| now < until)
                    && recent.opens.can_take(now, limits::RECENT_OPENS_PER_SIGNER))
                .then_some(signer)
            })
    }

    /// The caller has found a place for an eligible signer.
    pub fn open_reserved(&mut self, signer: Signer, now: Instant) -> Option<()> {
        self.reserved.take(now, limits::RECENT_OPENS).ok()?;
        self.recent
            .get_mut(&signer)?
            .opens
            .take(now, limits::RECENT_OPENS_PER_SIGNER)
            .ok()
    }

    pub fn shared_available(&self, group: IpAddr, now: Instant) -> bool {
        let group_ready = self.addresses.get(&group).map_or(
            self.new_address_after.is_none_or(|after| now >= after),
            |address| address.opens.can_take(now, limits::OPENS_PER_ADDRESS),
        );
        group_ready && self.opens.can_take(now, limits::OPENS)
    }

    /// The caller has checked the budgets and found a place.
    pub fn open_shared(&mut self, group: IpAddr, now: Instant) -> Option<()> {
        // Only a new group's inherited debt can fail after that check. Wait
        // for its next token before scanning the full table for another group.
        if let Err(wait) = self
            .address(group, now)
            .opens
            .take(now, limits::OPENS_PER_ADDRESS)
        {
            self.new_address_after = Some(now + wait);
            return None;
        }
        self.opens.take(now, limits::OPENS).ok()
    }

    pub fn stranger_delay(&mut self, group: IpAddr, now: Instant) -> Option<Duration> {
        let address = self.address(group, now);
        let used = address.tries(now);
        if used >= limits::STRANGER_TRIES {
            return None;
        }
        if used == 0 {
            address.first = now;
        }
        address.tries = used + 1;
        Some((limits::STRANGER_PAUSE * u32::from(used)).min(limits::STRANGER_MAX_PAUSE))
    }

    fn address(&mut self, group: IpAddr, now: Instant) -> &mut Address {
        if self.addresses.len() < limits::ADDRESSES || self.addresses.contains_key(&group) {
            return self.addresses.entry(group).or_insert_with(|| Address {
                opens: Bucket::new(),
                first: now,
                tries: 0,
            });
        }
        // Keep groups with more live attempts or less connection credit.
        // Transfer the evicted entry's debt so cycling groups cannot reset it.
        let old = self
            .addresses
            .iter()
            .min_by_key(|&(_, address)| {
                (
                    address.tries(now),
                    Reverse(address.opens.credit(now, limits::OPENS_PER_ADDRESS)),
                    address.first,
                )
            })
            .map(|(&group, _)| group)
            .unwrap();
        let inherited = self.addresses.remove(&old).unwrap();
        self.addresses.entry(group).or_insert(inherited)
    }

    pub fn remember(&mut self, signer: Signer, address: IpAddr) {
        if self.recent.len() >= limits::RECENT_ADDRESSES && !self.recent.contains_key(&signer) {
            let Some((_, old)) = self
                .recent
                .iter()
                .filter_map(|(&key, entry)| entry.until.map(|until| (until, key)))
                .min_by_key(|(until, _)| *until)
            else {
                return;
            };
            self.recent.remove(&old);
        }
        let entry = self.recent.entry(signer).or_insert_with(|| Recent {
            address,
            until: None,
            opens: Bucket::new(),
        });
        // Keep the reserved rate budget when the signer changes addresses.
        entry.address = address;
        entry.until = None;
    }

    pub fn ended(&mut self, signer: Signer, still_open: Option<IpAddr>, now: Instant) {
        // A membership change may already have removed this signer.
        if let Some(entry) = self.recent.get_mut(&signer) {
            if let Some(address) = still_open {
                entry.address = address;
            } else {
                entry.until = Some(now + limits::RECENT_LIFE);
            }
        }
    }

    pub fn retain_known(&mut self, known: impl Fn(Signer) -> bool) {
        self.recent.retain(|&signer, _| known(signer));
    }

    pub fn report(&mut self, now: Instant) -> Option<Counts> {
        if now < self.report_at || self.counts == self.reported {
            return None;
        }
        let delta = Counts {
            refused: self.counts.refused - self.reported.refused,
            pushed_out: self.counts.pushed_out - self.reported.pushed_out,
        };
        self.reported = self.counts;
        self.report_at = now + limits::STRANGER_REPORT;
        Some(delta)
    }

    #[cfg(test)]
    pub fn address_count(&self) -> usize {
        self.addresses.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn repeated_new_groups_do_not_rescan_a_full_table_with_spent_inherited_credit() {
        let now = Instant::now();
        let mut admission = Admission::new();
        let address = |host: u16| {
            let [high, low] = host.to_be_bytes();
            IpAddr::from([10, 0, high, low])
        };
        for host in 1..=limits::ADDRESSES as u16 {
            admission.addresses.insert(
                address(host),
                Address {
                    opens: Bucket::new(),
                    first: now,
                    tries: 2,
                },
            );
        }
        let least = admission.addresses.get_mut(&address(1)).unwrap();
        least.tries = 1;
        while least.opens.take(now, limits::OPENS_PER_ADDRESS).is_ok() {}

        let first = address(2000);
        let next = address(2001);
        assert!(admission.shared_available(first, now));
        assert!(admission.open_shared(first, now).is_none());
        assert!(!admission.shared_available(next, now));
        assert!(admission.shared_available(address(2), now));
        tokio::time::advance(Duration::from_millis(63)).await;
        assert!(admission.shared_available(next, Instant::now()));
        assert!(admission.open_shared(next, Instant::now()).is_some());
    }
}
