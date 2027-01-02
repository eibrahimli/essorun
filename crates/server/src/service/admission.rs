use std::{
    cmp::Reverse,
    collections::{BTreeSet, HashMap},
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

fn private_v6(ip: Ipv6Addr) -> bool {
    ip.is_unique_local() || ip.is_unicast_link_local()
}

fn prefix64(ip: Ipv6Addr) -> Ipv6Addr {
    Ipv6Addr::from(u128::from(ip) & (u128::MAX << 64))
}

pub(super) fn address_group(address: IpAddr) -> IpAddr {
    match canonical_address(address) {
        IpAddr::V4(ip) if ip.is_loopback() => Ipv4Addr::LOCALHOST.into(),
        IpAddr::V4(ip) => ip.into(),
        IpAddr::V6(ip) if private_v6(ip) => ip.into(),
        IpAddr::V6(ip) => prefix64(ip).into(),
    }
}

pub(super) fn local_prefix(group: IpAddr) -> Option<Ipv6Addr> {
    match group {
        IpAddr::V6(ip) if private_v6(ip) => Some(prefix64(ip)),
        _ => None,
    }
}

pub(super) fn global_prefix(group: IpAddr) -> Option<Ipv6Addr> {
    match group {
        IpAddr::V6(ip) if !private_v6(ip) && !ip.is_loopback() && !ip.is_unspecified() => {
            Some(Ipv6Addr::from(u128::from(ip) & (u128::MAX << 72)))
        }
        _ => None,
    }
}

pub(super) fn wide_group(group: IpAddr) -> IpAddr {
    global_prefix(group).map_or(group, IpAddr::V6)
}

pub(super) fn network_group(group: IpAddr) -> IpAddr {
    global_network(group).map_or(group, IpAddr::V6)
}

fn global_network(group: IpAddr) -> Option<Ipv6Addr> {
    global_prefix(group).map(|ip| Ipv6Addr::from(u128::from(ip) & (u128::MAX << 80)))
}

fn shared_prefix(group: IpAddr) -> Option<Ipv6Addr> {
    local_prefix(group).or_else(|| global_network(group))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pool {
    Stranger,
    Recent(Signer),
    NoDoor(bool),
    Known,
}

impl Pool {
    fn same_pool(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Stranger, Self::Stranger)
                | (Self::Recent(_), Self::Recent(_))
                | (Self::NoDoor(false), Self::NoDoor(false))
                | (Self::NoDoor(true), Self::NoDoor(true))
        )
    }
}

pub(super) struct Socket {
    pub address: IpAddr,
    pub group: IpAddr,
    pub since: Instant,
    pub pool: Pool,
    pub door: bool,
    pub _close: watch::Sender<()>,
}

impl Socket {
    pub(super) fn place_group(&self) -> IpAddr {
        match self.pool {
            Pool::Recent(_) | Pool::NoDoor(true) => self.address,
            Pool::NoDoor(false) => network_group(self.group),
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
    let (ceiling, group_budget, prefix) = match pool {
        Pool::Stranger => (
            limits::UNKNOWN,
            limits::UNKNOWN_PER_ADDRESS,
            shared_prefix(group),
        ),
        Pool::NoDoor(false) => (limits::NO_DOOR, limits::NO_DOOR_PER_GROUP, None),
        Pool::NoDoor(true) => (
            limits::NO_DOOR_RECENT,
            limits::NO_DOOR_RECENT_PER_GROUP,
            None,
        ),
        _ => (limits::RECENT, limits::UNKNOWN_PER_ADDRESS, None),
    };
    let in_prefix =
        |socket: &Socket| prefix.is_some_and(|p| shared_prefix(socket.group) == Some(p));
    let mut prefix_count = 0;
    for (&id, socket) in sockets {
        if replacing == Some(id) || !pool.same_pool(socket.pool) {
            continue;
        }
        total += 1;
        prefix_count += usize::from(in_prefix(socket));
        recent += usize::from(matches!(pool, Pool::Recent(_)) && socket.pool == pool);
        *groups.entry(socket.place_group()).or_default() += 1;
    }
    let incoming = groups.get(&group).copied().unwrap_or(0);
    let group_full = incoming >= group_budget;
    let recent_full = recent >= limits::RECENT_PER_SIGNER;
    // A private /64 or global /48 must leave places for other networks.
    let prefix_full = prefix_count >= limits::UNKNOWN_PER_PREFIX;
    if !group_full && !recent_full && !prefix_full && total < ceiling {
        return Some(None);
    }
    if matches!(pool, Pool::NoDoor(_)) {
        if group_full {
            return None;
        }
        return sockets
            .iter()
            .filter(|&(&id, socket)| socket.pool == pool && !protected(id))
            .min_by_key(|&(&id, socket)| (Reverse(groups[&socket.place_group()]), id))
            .map(|(&id, _)| Some(id));
    }
    sockets
        .iter()
        .filter(|&(&id, socket)| {
            pool.same_pool(socket.pool)
                && (!group_full || socket.place_group() == group)
                && (!prefix_full || in_prefix(socket))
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
    no_door: Bucket,
    first: Instant,
    tries: u8,
    failed: u8,
}

// Once credit is full, an earlier refill time is a stable tiebreaker.
type AddressRank = (u8, Option<Instant>, Instant, IpAddr);

impl Address {
    fn rank(&self, group: IpAddr) -> AddressRank {
        (
            self.tries.max(self.failed),
            self.opens.full_at(limits::OPENS_PER_ADDRESS),
            self.first,
            group,
        )
    }

    fn expiry(&self, group: IpAddr) -> Option<(Instant, IpAddr)> {
        (self.tries != 0 || self.failed != 0)
            .then_some((self.first + limits::STRANGER_WINDOW, group))
    }

    fn in_window(&self, now: Instant) -> bool {
        now.duration_since(self.first) < limits::STRANGER_WINDOW
    }

    fn start_window(&mut self, now: Instant) {
        if !self.in_window(now) || (self.tries == 0 && self.failed == 0) {
            self.first = now;
            self.tries = 0;
            self.failed = 0;
        }
    }

    fn delay(count: u8) -> Duration {
        (limits::STRANGER_PAUSE * u32::from(count)).min(limits::STRANGER_MAX_PAUSE)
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
    pub no_door: u64,
}

impl std::fmt::Display for Counts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Refused connections: {}. Pushed out connections: {}. Without a valid door token: {}.",
            self.refused, self.pushed_out, self.no_door
        )
    }
}

pub(super) struct Admission {
    addresses: HashMap<IpAddr, Address>,
    address_rank: BTreeSet<AddressRank>,
    address_expiry: BTreeSet<(Instant, IpAddr)>,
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
            address_rank: BTreeSet::new(),
            address_expiry: BTreeSet::new(),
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

    pub fn is_recent_address(&self, address: IpAddr, now: Instant) -> bool {
        self.recent
            .values()
            .any(|entry| entry.address == address && entry.until.is_none_or(|until| now < until))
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

    pub fn open_group(&mut self, group: IpAddr, now: Instant) -> Option<()> {
        let ready = self.addresses.get(&group).map_or(
            self.new_address_after.is_none_or(|after| now >= after),
            |address| address.opens.can_take(now, limits::OPENS_PER_ADDRESS),
        );
        if !ready {
            return None;
        }
        // Only a new group's inherited debt can fail after the check. Wait
        // for its next token before replacing another group.
        if let Err(wait) = self.update_address(group, now, |address| {
            address.opens.take(now, limits::OPENS_PER_ADDRESS)
        }) {
            self.new_address_after = Some(now + wait);
            return None;
        }
        Some(())
    }

    pub fn open_no_door(&mut self, group: IpAddr, now: Instant) -> Option<()> {
        self.update_address(group, now, |address| {
            address.no_door.take(now, limits::NO_DOOR_GROUP_OPENS)
        })
        .ok()
    }

    pub fn shared_available(&self, now: Instant) -> bool {
        self.opens.can_take(now, limits::OPENS)
    }

    pub fn open_shared(&mut self, now: Instant) -> Option<()> {
        self.opens.take(now, limits::OPENS).ok()
    }

    pub fn stranger_delay(&mut self, group: IpAddr, now: Instant) -> Option<Duration> {
        self.update_address(group, now, |address| {
            address.start_window(now);
            let used = address.tries;
            if used >= limits::STRANGER_TRIES {
                return None;
            }
            address.tries += 1;
            Some(Address::delay(used))
        })
    }

    pub fn known_delay(&self, group: IpAddr, now: Instant) -> Duration {
        self.addresses
            .get(&group)
            .filter(|address| address.in_window(now))
            .map_or(Duration::ZERO, |address| Address::delay(address.failed))
    }

    pub fn failed_proof(&mut self, group: IpAddr, now: Instant) {
        self.update_address(group, now, |address| {
            address.start_window(now);
            address.failed = address.failed.saturating_add(1);
        });
    }

    fn expire_addresses(&mut self, now: Instant) {
        while let Some(&(until, group)) = self.address_expiry.first() {
            if until > now {
                break;
            }
            self.address_expiry.pop_first();
            let address = self.addresses.get_mut(&group).expect("live address");
            self.address_rank.remove(&address.rank(group));
            address.tries = 0;
            address.failed = 0;
            self.address_rank.insert(address.rank(group));
        }
    }

    fn remove_address(&mut self, group: IpAddr) -> Option<Address> {
        let address = self.addresses.remove(&group)?;
        self.address_rank.remove(&address.rank(group));
        if let Some(expiry) = address.expiry(group) {
            self.address_expiry.remove(&expiry);
        }
        Some(address)
    }

    fn update_address<T>(
        &mut self,
        group: IpAddr,
        now: Instant,
        update: impl FnOnce(&mut Address) -> T,
    ) -> T {
        self.expire_addresses(now);
        let mut address = if let Some(address) = self.remove_address(group) {
            address
        } else if self.addresses.len() == limits::ADDRESSES {
            // Carry both rate debts to the new group. Proof pressure ages
            // separately so an expired window cannot keep its place forever.
            let &(_, _, _, old) = self.address_rank.first().expect("full address table");
            self.remove_address(old).unwrap()
        } else {
            Address {
                opens: Bucket::new(),
                no_door: Bucket::new(),
                first: now,
                tries: 0,
                failed: 0,
            }
        };
        let result = update(&mut address);
        self.address_rank.insert(address.rank(group));
        if let Some(expiry) = address.expiry(group) {
            self.address_expiry.insert(expiry);
        }
        self.addresses.insert(group, address);
        result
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
            no_door: self.counts.no_door - self.reported.no_door,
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

    #[test]
    fn expired_proof_pressure_no_longer_protects_an_address() {
        let start = Instant::now();
        let mut admission = Admission::new();
        let group = |offset: u32| IpAddr::from((0x0a00_0000 + offset).to_be_bytes());
        for _ in 0..3 {
            admission.failed_proof(group(0), start);
        }
        let recent = start + limits::STRANGER_WINDOW - Duration::from_secs(1);
        for offset in 1..limits::ADDRESSES as u32 {
            admission.failed_proof(group(offset), recent);
        }
        let after = start + limits::STRANGER_WINDOW;
        assert!(admission.open_group(group(2000), after).is_some());
        assert!(!admission.addresses.contains_key(&group(0)));
        assert!(admission.addresses.contains_key(&group(1)));
    }

    #[tokio::test(start_paused = true)]
    async fn repeated_new_groups_do_not_rescan_a_full_table_with_spent_inherited_credit() {
        let now = Instant::now();
        let mut admission = Admission::new();
        let address = |host: u16| {
            let [high, low] = host.to_be_bytes();
            IpAddr::from([10, 0, high, low])
        };
        for host in 1..=limits::ADDRESSES as u16 {
            admission.update_address(address(host), now, |entry| entry.tries = 2);
        }
        admission.update_address(address(1), now, |least| {
            least.tries = 1;
            while least.opens.take(now, limits::OPENS_PER_ADDRESS).is_ok() {}
        });

        let first = address(2000);
        let next = address(2001);
        assert!(admission.open_group(first, now).is_none());
        assert!(admission.open_group(next, now).is_none());
        assert!(!admission.addresses.contains_key(&next));
        assert!(admission.open_group(address(2), now).is_some());
        tokio::time::advance(Duration::from_millis(63)).await;
        assert!(admission.open_group(next, Instant::now()).is_some());
    }
}

#[cfg(test)]
#[test]
#[ignore = "release measurement of a full address table"]
fn measure_address_churn_with_a_full_table() {
    let now = Instant::now();
    let mut admission = Admission::new();
    let started = std::time::Instant::now();
    let mut opened = 0;
    for attempt in 0..480_000u32 {
        let group = IpAddr::from((0x0a00_0000 + attempt).to_be_bytes());
        let tick = now + Duration::from_micros(125 * u64::from(attempt));
        opened += usize::from(std::hint::black_box(admission.open_group(group, tick)).is_some());
    }
    assert_eq!(opened, 480_000);
    eprintln!(
        "480000 openings at 8000 simulated new networks/s: {:?}",
        started.elapsed()
    );
}
