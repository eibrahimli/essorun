//! Tells the devices that follow a session that there is something new. What it
//! is, they read from the database, so a slow device needs no memory here.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
};

use essorun_core::id::Id;
use tokio::sync::watch;

#[derive(Default)]
pub struct News {
    sessions: Mutex<HashMap<Id, watch::Sender<()>>>,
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

    pub fn tell(&self, session: &Id) {
        let mut sessions = self.sessions();
        if let Some(sender) = sessions.get(session)
            && sender.send(()).is_err()
        {
            // Nobody follows it any more.
            sessions.remove(session);
        }
    }
}
