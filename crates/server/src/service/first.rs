use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap},
    net::{IpAddr, Ipv6Addr},
};

use tokio::sync::watch;

use super::admission::{global_prefix, local_prefix};

pub(crate) struct FirstPlace {
    pub gone: watch::Receiver<()>,
    pub reserved: bool,
    group: IpAddr,
    id: u64,
}

type Rank = (Reverse<usize>, u64, IpAddr);

#[derive(Default)]
struct Network {
    groups: HashMap<IpAddr, BTreeMap<u64, watch::Sender<()>>>,
    oldest: BTreeSet<Rank>,
    len: usize,
}

impl Network {
    fn rank(&self, network: IpAddr) -> Option<(Reverse<usize>, Rank, IpAddr)> {
        self.oldest
            .first()
            .map(|&rank| (Reverse(self.len), rank, network))
    }
}

#[derive(Default)]
pub(super) struct Lane {
    networks: HashMap<IpAddr, Network>,
    // Largest network, then largest group, then oldest waiter in that group.
    // Updating one waiter changes only one group and one network in the indexes.
    oldest: BTreeSet<(Reverse<usize>, Rank, IpAddr)>,
    prefixes: HashMap<Ipv6Addr, usize>,
    pub len: usize,
}

fn network(group: IpAddr) -> IpAddr {
    global_prefix(group).map_or(group, |ip| {
        Ipv6Addr::from(u128::from(ip) & (u128::MAX << 80)).into()
    })
}

fn prefix(group: IpAddr, reserved: bool) -> Option<Ipv6Addr> {
    global_prefix(group).or_else(|| if reserved { None } else { local_prefix(group) })
}

fn group_rank(queue: &BTreeMap<u64, watch::Sender<()>>, group: IpAddr) -> Option<Rank> {
    queue
        .first_key_value()
        .map(|(&id, _)| (Reverse(queue.len()), id, group))
}

impl Lane {
    pub fn below_share(
        &self,
        group: IpAddr,
        reserved: bool,
        per_group: usize,
        capacity: usize,
    ) -> bool {
        self.networks
            .get(&network(group))
            .and_then(|net| net.groups.get(&group))
            .map_or(0, BTreeMap::len)
            < per_group
            && prefix(group, reserved).is_none_or(|prefix| {
                let limit = if local_prefix(group).is_some() {
                    crate::limits::FIRST_TOTAL / 4
                } else {
                    capacity / 4
                };
                self.prefixes.get(&prefix).copied().unwrap_or(0) < limit
            })
    }

    pub fn insert(
        &mut self,
        group: IpAddr,
        id: u64,
        reserved: bool,
        capacity: usize,
    ) -> (FirstPlace, bool) {
        let evicted = self.len == capacity;
        if evicted {
            let &(_, (_, oldest, from), _) = self.oldest.first().expect("full first-message lane");
            self.remove(from, oldest, reserved);
        }
        let key = network(group);
        let net = self.networks.entry(key).or_default();
        if let Some(rank) = net.rank(key) {
            self.oldest.remove(&rank);
        }
        let queue = net.groups.entry(group).or_default();
        if let Some(rank) = group_rank(queue, group) {
            net.oldest.remove(&rank);
        }
        let (close, gone) = watch::channel(());
        queue.insert(id, close);
        net.oldest.insert(group_rank(queue, group).unwrap());
        net.len += 1;
        self.oldest.insert(net.rank(key).unwrap());
        if let Some(prefix) = prefix(group, reserved) {
            *self.prefixes.entry(prefix).or_default() += 1;
        }
        self.len += 1;
        (
            FirstPlace {
                gone,
                reserved,
                group,
                id,
            },
            evicted,
        )
    }

    pub fn end(&mut self, place: &FirstPlace) -> bool {
        self.remove(place.group, place.id, place.reserved)
    }

    fn remove(&mut self, group: IpAddr, id: u64, reserved: bool) -> bool {
        let key = network(group);
        let Some(net) = self.networks.get_mut(&key) else {
            return false;
        };
        let old_network = net.rank(key).unwrap();
        let Some(queue) = net.groups.get_mut(&group) else {
            return false;
        };
        let old_group = group_rank(queue, group).unwrap();
        if queue.remove(&id).is_none() {
            return false;
        }
        self.oldest.remove(&old_network);
        net.oldest.remove(&old_group);
        if let Some(rank) = group_rank(queue, group) {
            net.oldest.insert(rank);
        } else {
            net.groups.remove(&group);
        }
        net.len -= 1;
        if let Some(rank) = net.rank(key) {
            self.oldest.insert(rank);
        } else {
            self.networks.remove(&key);
        }
        if let Some(prefix) = prefix(group, reserved) {
            let count = self.prefixes.get_mut(&prefix).expect("live prefix");
            *count -= 1;
            if *count == 0 {
                self.prefixes.remove(&prefix);
            }
        }
        self.len -= 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_two_a_busy_ipv6_network_loses_its_own_oldest_place() {
        let mut lane = Lane::default();
        let mut hold = |ip: &str, id| lane.insert(ip.parse().unwrap(), id, false, 4).0;
        let old_ipv4 = hold("192.0.2.1", 1);
        let oldest_v6 = hold("2001:db8:0:1::", 2);
        let other_v6 = hold("2001:db8:0:101::", 3);
        let other_network = hold("2001:db8:1::", 4);
        let inside = hold("2001:db8:0:201::", 5);

        assert!(old_ipv4.gone.has_changed().is_ok());
        assert!(oldest_v6.gone.has_changed().is_err());
        assert!(other_v6.gone.has_changed().is_ok());
        assert!(other_network.gone.has_changed().is_ok());
        assert!(inside.gone.has_changed().is_ok());
        assert!(!lane.end(&oldest_v6));
        for place in [old_ipv4, other_v6, other_network, inside] {
            assert!(lane.end(&place));
        }
        assert_eq!(lane.len, 0);
    }
}
