//! What a session still has to save.
//!
//! Saving can fail for a while, mostly because the disk is full. Then the agent
//! must not be cut off, the user must still be able to stop it, and nothing may
//! be lost. So the session keeps a list of what it wants to save, in the right
//! order, tries it again every second, and goes on with everything else in the
//! meantime.
//!
//! Before a message is sent, the session waits until this list is empty. So a
//! full disk can never lead to a message that is sent but not marked.

use std::{collections::VecDeque, sync::Arc};

use essorun_core::{
    api::{Item, Moment},
    id::Id,
};
use essorun_store::{
    Result,
    daemon::{Change, DaemonStore, MessageEnd, Receipt},
};
use tokio::time::{Duration, Instant};

/// How long to wait before the next try.
pub const PAUSE: Duration = Duration::from_secs(1);

/// One step. `items` are the pieces of the history that belong before it.
#[derive(Debug)]
pub enum Owed {
    Pieces {
        items: Vec<Item>,
    },
    State {
        items: Vec<Item>,
        next: Change,
    },
    Stop {
        items: Vec<Item>,
        next: Change,
    },
    PauseQueue {
        items: Vec<Item>,
        stopped: bool,
    },
    Recovered {
        items: Vec<Item>,
    },
    /// The end of a message.
    End {
        message: Receipt,
        end: MessageEnd,
        items: Vec<Item>,
        next: Change,
        stopped: bool,
    },
    /// The message never left us.
    GiveBack {
        message: Receipt,
    },
}

impl Owed {
    pub fn saves_stop(&self) -> bool {
        matches!(
            self,
            Self::Stop { .. }
                | Self::End { stopped: true, .. }
                | Self::PauseQueue { stopped: true, .. }
        )
    }

    pub fn save(&self, store: &mut DaemonStore, session: &Id) -> Result<()> {
        let now = Moment::now();
        match self {
            Self::Pieces { items } => store.add(session, items, now).map(|_| ()),
            Self::State { items, next } | Self::Stop { items, next } => {
                #[cfg(debug_assertions)]
                if next.state == essorun_core::api::SessionState::Ready {
                    crate::testing::full_at("ready")?;
                }
                store.set_state(session, next, items, now)
            }
            Self::PauseQueue { items, .. } => {
                #[cfg(debug_assertions)]
                crate::testing::full_at("pause-queue")?;
                store.pause_queue(session, items, now)
            }
            Self::Recovered { items } => store.finish_reopening(session, items, now),
            Self::End {
                message,
                end,
                items,
                next,
                ..
            } => store.finish(message, *end, items, next, now),
            Self::GiveBack { message } => store.give_back(message),
        }
    }
}

/// The list. The first one has to be saved first.
#[derive(Debug, Default)]
pub struct Debts {
    steps: VecDeque<Arc<Owed>>,
    /// The last try failed, so wait until then.
    again_at: Option<Instant>,
    bytes: usize,
}

impl Debts {
    pub fn add(&mut self, owed: Owed, bytes: usize) {
        self.steps.push_back(Arc::new(owed));
        self.bytes += bytes;
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    pub fn first(&self) -> Option<Arc<Owed>> {
        self.steps.front().cloned()
    }

    pub fn first_is_saved(&mut self) {
        self.steps.pop_front();
        if self.steps.is_empty() {
            self.bytes = 0;
        }
    }

    pub fn all_is_saved(&mut self) {
        self.again_at = None;
    }

    /// Returns `true` for the first failure in a row.
    pub fn failed(&mut self) -> bool {
        let is_new = self.again_at.is_none();
        self.again_at = Some(Instant::now() + PAUSE);
        is_new
    }

    /// When to try again, if the last try failed.
    pub fn again_at(&self) -> Option<Instant> {
        self.again_at
    }

    /// How much text waits here, in bytes.
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}
