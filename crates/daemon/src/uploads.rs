//! File pieces go to a blocking worker, with only their records on the database
//! thread. Reserving space and removing evicted files are serialized so no
//! writer can reopen an evicted file until it has been removed.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError, Weak},
};

use essorun_core::{api::Moment, id::Id};
use essorun_store::{
    Error, Result,
    daemon::{Discarded, Piece, unlink_uploads},
};
use tokio::{sync::Mutex as AsyncMutex, task::spawn_blocking};

use crate::{hub::Hub, log};

#[derive(Default)]
pub struct Uploads {
    files: Mutex<HashMap<Id, Weak<AsyncMutex<()>>>>,
    reservations: AsyncMutex<()>,
}

impl Uploads {
    pub async fn add(&self, hub: &Hub, piece: Piece) -> Result<()> {
        let lock = {
            let mut files = self.files.lock().unwrap_or_else(PoisonError::into_inner);
            files.retain(|_, lock| lock.strong_count() > 0);
            let one = files
                .get(&piece.id)
                .and_then(Weak::upgrade)
                .unwrap_or_else(|| Arc::new(AsyncMutex::new(())));
            files.insert(piece.id.clone(), Arc::downgrade(&one));
            one
        };
        let one = lock.lock_owned().await;
        let reservations = self.reservations.lock().await;
        let active = self.active();
        let now = hub.clock.now();
        let (piece, upload, old) = hub
            .database
            .change(move |store| {
                let upload = store.reserve_piece(&piece, now, &active)?;
                Ok((piece, upload, store.discarded_uploads()?))
            })
            .await?;
        // A file that cannot be removed now must not stop other uploads. Nobody can
        // write to it or use it any more, and it is tried again.
        if let Err(error) = self.remove(hub, old).await {
            log::store("old uploads could not be removed", &error);
        }
        drop(reservations);

        let root = hub.folders.attachments();
        let (id, written, _one) = spawn_blocking(move || {
            let written = piece.write(&root, upload)?;
            Ok::<_, Error>((piece.id, written, one))
        })
        .await
        .map_err(worker_failed)??;
        let now = hub.clock.now();
        hub.database
            .change(move |store| store.finish_piece(&id, written, now))
            .await
    }

    pub async fn expire(&self, hub: &Hub, now: Option<Moment>) -> Result<()> {
        let _reservations = self.reservations.lock().await;
        let active = self.active();
        let removed_now = now.unwrap_or_else(|| hub.clock.now());
        let old = hub
            .database
            .change(move |store| {
                store.expire_uploads(now, &active)?;
                store.expire_removed_messages(removed_now)?;
                store.discarded_uploads()
            })
            .await?;
        self.remove(hub, old).await
    }

    fn active(&self) -> HashSet<Id> {
        let files = self.files.lock().unwrap_or_else(PoisonError::into_inner);
        files
            .iter()
            .filter(|(_, lock)| lock.strong_count() > 0)
            .map(|(id, _)| id.clone())
            .collect()
    }

    async fn remove(&self, hub: &Hub, mut old: Vec<Discarded>) -> Result<()> {
        if old.is_empty() {
            return Ok(());
        }
        let root = hub.folders.attachments();
        let (gone, result) = spawn_blocking(move || {
            let result = unlink_uploads(&root, &mut old);
            (old, result)
        })
        .await
        .map_err(worker_failed)?;
        if !gone.is_empty() {
            hub.database
                .change(move |store| store.forget_uploads(&gone))
                .await?;
        }
        result
    }
}

fn worker_failed(_: tokio::task::JoinError) -> Error {
    Error::Attachment("the attached file could not be saved or removed".into())
}
