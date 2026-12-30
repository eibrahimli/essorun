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

#[derive(Default)]
pub(super) struct Lane {
    groups: HashMap<IpAddr, BTreeMap<u64, watch::Sender<()>>>,
    // One entry per group. Find the biggest group, then its oldest socket,
    // without walking the waiters under the service lock.
    oldest: BTreeSet<(Reverse<usize>, u64, IpAddr)>,
    prefixes: HashMap<Ipv6Addr, usize>,
    pub len: usize,
}

fn prefix(group: IpAddr, reserved: bool) -> Option<Ipv6Addr> {
    global_prefix(group).or_else(|| if reserved { None } else { local_prefix(group) })
}

impl Lane {
    pub fn below_share(
        &self,
        group: IpAddr,
        reserved: bool,
        per_group: usize,
        capacity: usize,
    ) -> bool {
        self.groups.get(&group).map_or(0, BTreeMap::len) < per_group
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
            let &(_, oldest, from) = self.oldest.first().expect("full first-message lane");
            self.remove(from, oldest, reserved);
        }
        let queue = self.groups.entry(group).or_default();
        if let Some((&oldest, _)) = queue.first_key_value() {
            self.oldest.remove(&(Reverse(queue.len()), oldest, group));
        }
        let (close, gone) = watch::channel(());
        queue.insert(id, close);
        self.oldest.insert((
            Reverse(queue.len()),
            *queue.first_key_value().unwrap().0,
            group,
        ));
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
        let Some(queue) = self.groups.get_mut(&group) else {
            return false;
        };
        let oldest = *queue.first_key_value().unwrap().0;
        if queue.remove(&id).is_none() {
            return false;
        }
        self.oldest
            .remove(&(Reverse(queue.len() + 1), oldest, group));
        if let Some((&oldest, _)) = queue.first_key_value() {
            self.oldest.insert((Reverse(queue.len()), oldest, group));
        } else {
            self.groups.remove(&group);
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
