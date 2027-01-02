use essorun_connection::Fields;

use super::{
    requests::{data, done, only_id},
    *,
};

struct Opening {
    device: u64,
    invited: Option<u64>,
    until: Instant,
}

enum Exchange {
    Opening(Opening),
    Offered {
        owner: Signer,
        offer: Vec<u8>,
        welcome: Option<Vec<u8>>,
    },
}

pub(super) struct Pair {
    device: Signer,
    pub(super) until: Instant,
    exchange: Exchange,
}

impl Pair {
    pub(super) fn belongs_to(&self, signer: Signer) -> bool {
        matches!(&self.exchange, Exchange::Offered { owner, .. } if *owner == signer)
    }

    fn finished(&self, members: Option<&ServerState>) -> bool {
        match &self.exchange {
            Exchange::Opening(_) => false,
            Exchange::Offered { owner, .. } => Access::from(members, *owner).known(),
        }
    }

    pub(super) fn invited(&self, peer: u64, now: Instant) -> bool {
        matches!(&self.exchange, Exchange::Opening(wait)
            if wait.invited == Some(peer) && now < wait.until)
    }
}

#[cfg(test)]
impl Pair {
    pub(super) fn taken(device: Signer, until: Instant) -> Self {
        Self {
            device,
            until,
            exchange: Exchange::Offered {
                owner: device,
                offer: Vec::new(),
                welcome: None,
            },
        }
    }
}

impl Service {
    pub(super) fn open_pair(&mut self, peer: u64, body: &[u8]) -> Result<Option<Frame>, Problem> {
        let slot = only_id(body)?;
        let device = self.peers[&peer].signer;
        let now = Instant::now();
        self.expire_pairs(now);
        if let Some(pair) = self.pairs.get(&slot) {
            return match &pair.exchange {
                Exchange::Offered { offer, .. } if pair.device == device => {
                    Ok(Some(data(offer.clone())))
                }
                _ => Err(Problem::Missing),
            };
        }
        if self.pairs.len() >= limits::PAIRS
            || self
                .pairs
                .values()
                .filter(|pair| pair.device == device && !pair.finished(self.members.as_ref()))
                .count()
                >= limits::PAIRS_PER_DEVICE
        {
            return Err(Problem::Busy);
        }
        self.pairs.insert(
            slot.clone(),
            Pair {
                device,
                until: now + limits::PAIR_LIFE,
                exchange: Exchange::Opening(Opening {
                    device: peer,
                    invited: None,
                    until: now + wire::PAIR_OPEN,
                }),
            },
        );
        self.invite_pair(&slot);
        Ok(None)
    }

    pub(super) fn wait_for_pair(&mut self, peer: u64, body: &[u8]) {
        let Ok(slot) = only_id(body) else {
            return;
        };
        if let Some(existing) = &self.peers[&peer].waiting_for_pair
            && *existing != slot
        {
            return;
        }
        self.peers.get_mut(&peer).unwrap().waiting_for_pair = Some(slot.clone());
        if self.pairs.get(&slot).is_some_and(|pair| {
            pair.belongs_to(self.peers[&peer].signer) && Instant::now() < pair.until
        }) {
            // The offer is already in the slot. Go straight to the welcome.
            self.send(peer, data(Vec::new()));
        } else {
            self.invite_pair(&slot);
        }
    }

    fn invite_pair(&mut self, slot: &Id) {
        let Some(Pair {
            exchange: Exchange::Opening(wait),
            ..
        }) = self.pairs.get(slot)
        else {
            return;
        };
        if wait.invited.is_some() || Instant::now() >= wait.until {
            return;
        }
        while let Some(peer) = self
            .peers
            .iter()
            .filter(|(_, peer)| peer.waiting_for_pair.as_ref() == Some(slot))
            .map(|(&id, _)| id)
            .min()
        {
            if self.send(peer, done()) {
                let Exchange::Opening(wait) = &mut self.pairs.get_mut(slot).unwrap().exchange
                else {
                    unreachable!();
                };
                wait.invited = Some(peer);
                break;
            }
        }
    }

    pub(super) fn offer(&mut self, peer: u64, body: Vec<u8>) -> Result<(), Problem> {
        let mut fields = Fields::new(&body);
        let Ok(slot) = fields.id() else {
            return Ok(());
        };
        let signer = self.peers[&peer].signer;
        let Some(pair) = self
            .pairs
            .get(&slot)
            .filter(|pair| Instant::now() < pair.until)
        else {
            return Ok(());
        };
        let bytes = fields.rest();
        let device = match &pair.exchange {
            Exchange::Opening(wait) if pair.invited(peer, Instant::now()) => wait.device,
            Exchange::Offered { owner, offer, .. } if *owner == signer && offer == bytes => {
                self.send(peer, done());
                return Ok(());
            }
            _ => return Ok(()),
        };
        if !pair_bytes(bytes) {
            return Err(Problem::Invalid);
        }
        if self
            .pairs
            .values()
            .any(|pair| pair.belongs_to(signer) && Instant::now() < pair.until)
        {
            return Err(Problem::Busy);
        }
        if self.send(device, data(bytes.to_vec())) {
            self.pairs.get_mut(&slot).unwrap().exchange = Exchange::Offered {
                owner: signer,
                offer: bytes.to_vec(),
                welcome: None,
            };
            self.send(peer, done());
        }
        Ok(())
    }

    pub(super) fn welcome(&mut self, signer: Signer, frame: Frame) -> Result<Frame, Problem> {
        let mut fields = Fields::new(&frame.body);
        let slot = fields.id()?;
        let bytes = fields.rest();
        if !pair_bytes(bytes) {
            return Err(Problem::Invalid);
        }
        let pair = self
            .pairs
            .get_mut(&slot)
            .filter(|pair| pair.device == signer && Instant::now() < pair.until)
            .ok_or(Problem::Missing)?;
        let Exchange::Offered { welcome, .. } = &mut pair.exchange else {
            return Err(Problem::Missing);
        };
        if welcome.as_ref().is_some_and(|saved| saved != bytes) {
            return Err(Problem::Invalid);
        }
        *welcome = Some(bytes.to_vec());
        Ok(done())
    }

    pub(super) fn take_welcome(
        &self,
        signer: Signer,
        body: &[u8],
        known: bool,
    ) -> Result<Frame, Problem> {
        let closed = if known {
            Problem::Missing
        } else {
            Problem::Forbidden
        };
        let slot = only_id(body).map_err(|_| closed)?;
        let pair = self
            .pairs
            .get(&slot)
            .filter(|pair| pair.belongs_to(signer) && Instant::now() < pair.until)
            .ok_or(closed)?;
        let Exchange::Offered { welcome, .. } = &pair.exchange else {
            unreachable!();
        };
        Ok(data(welcome.clone().ok_or(Problem::Missing)?))
    }

    pub(super) fn expire_pairs(&mut self, now: Instant) {
        let mut expired = Vec::new();
        self.pairs.retain(|_, pair| match &pair.exchange {
            Exchange::Opening(wait) if now >= wait.until => {
                expired.push((wait.device, wait.invited));
                false
            }
            _ => now < pair.until,
        });
        for (device, invited) in expired {
            self.send(device, Frame::problem(Problem::Missing));
            if let Some(peer) = invited {
                self.disconnect(peer);
            }
        }
    }

    pub(super) fn pair_disconnected(&mut self, peer: u64, waiting: Option<Id>) {
        let mut invited = Vec::new();
        self.pairs.retain(|_, pair| match &pair.exchange {
            Exchange::Opening(wait) if wait.device == peer => {
                invited.extend(wait.invited);
                false
            }
            _ => true,
        });
        for other in invited {
            self.disconnect(other);
        }
        if let Some(slot) = waiting
            && let Some(Pair {
                exchange: Exchange::Opening(wait),
                ..
            }) = self.pairs.get_mut(&slot)
            && wait.invited == Some(peer)
        {
            wait.invited = None;
            self.invite_pair(&slot);
        }
    }
}

fn pair_bytes(bytes: &[u8]) -> bool {
    bytes.first() == Some(&1) && bytes.len() > 41 && bytes.len() <= wire::PAIR - 16
}
