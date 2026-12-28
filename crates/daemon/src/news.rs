//! Tells the devices that follow a session that there is something new. What it
//! is, they read from the database, so a slow device needs no memory here.
//!
//! The copies on the server need the same news, but of all sessions. So call
//! [`News::tell`] after every change of a session, also of a new one.

use std::{
    collections::{BTreeSet, HashMap},
    sync::{Mutex, MutexGuard, PoisonError},
};

use essorun_core::id::Id;
use tokio::sync::{Notify, watch};

#[derive(Default)]
pub struct News {
    sessions: Mutex<HashMap<Id, watch::Sender<()>>>,
    /// Changed since somebody last took this list.
    changed: Mutex<BTreeSet<Id>>,
    bell: Notify,
}

impl News {
    fn sessions(&self) -> MutexGuard<'_, HashMap<Id, watch::Sender<()>>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn follow(&self, session: &Id) -> watch::Receiver<()> {
        let mut sessions = self.sessions();
        let sender = sessions.entry(session.clone());
        sender.or_insert_with(|| watch::Sender::new(())).subscribe()
    }

    pub fn take_changed(&self) -> BTreeSet<Id> {
        std::mem::take(&mut *self.changed())
    }

    fn changed(&self) -> MutexGuard<'_, BTreeSet<Id>> {
        self.changed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until there is something to take. It can be dropped at any time.
    pub async fn something_changed(&self) {
        while self.changed().is_empty() {
            self.bell.notified().await;
        }
    }

    pub fn tell(&self, session: &Id) {
        self.changed().insert(session.clone());
        self.bell.notify_one();
        let mut sessions = self.sessions();
        if let Some(sender) = sessions.get(session)
            && sender.send(()).is_err()
        {
            // Nobody follows it any more.
            sessions.remove(session);
        }
    }
}
