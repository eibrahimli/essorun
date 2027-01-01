use essorun_connection::{Client, Role};
use essorun_core::{
    Refused,
    address::ServerAddress,
    api::{MoveSource, Reply},
    devices::DeviceList,
};
use essorun_store::daemon::{Blocked, Pairing};
use tokio::{
    sync::{OwnedMutexGuard, oneshot},
    time::timeout,
};

use super::{
    Remote, UNKNOWN, offline,
    wire::{Error, Links, Peer},
};
use crate::{database::Database, point};

const CHANGED: &str =
    "The machine's pairing changed while you were moving it. Run essorun move again.";
const DIFFERENT: &str = "The server has a different signed device list. Pair this machine again.";
const OLDER: &str = "The server has an older signed device list. Run \
    sudo essorun-server --folder <path> new-start on the server and essorun setup --new-start on \
    the computer with the latest list. Then pair your other devices and machines again.";
const REMOVED: &str = "This machine is out of the signed device list. Pair this machine again.";

pub(super) struct Candidate {
    expected: Pairing,
    server: ServerAddress,
    list: DeviceList,
    answered: oneshot::Sender<Result<Reply, Error>>,
    moving: OwnedMutexGuard<()>,
}

fn source(pairing: &Pairing) -> MoveSource {
    MoveSource {
        endpoint: pairing.server.without_keys(),
        pin: pairing.server.keys().map(|(pin, _)| pin.to_bytes()),
        machine: pairing.machine.clone(),
    }
}

impl Remote {
    pub(super) async fn move_source(&self, db: &Database) -> Result<Reply, Error> {
        Ok(Reply::MoveSource {
            source: db.read(|store| store.pairing()).await?.as_ref().map(source),
        })
    }

    pub(super) async fn move_to(
        &self,
        db: &Database,
        reviewed: MoveSource,
        server: ServerAddress,
    ) -> Result<Reply, Error> {
        server
            .require_keys()
            .map_err(essorun_connection::Error::from)?;
        let moving = self
            .moving
            .clone()
            .try_lock_owned()
            .map_err(|_| Error::Text("Another server move is in progress."))?;
        let Some(expected) = db.read(|store| store.pairing()).await? else {
            return Err(Error::Text("This machine has no pairing to move."));
        };
        if source(&expected) != reviewed {
            return Err(Error::Text(CHANGED));
        }
        if expected.blocked == Some(Blocked::Removed) {
            return Err(Error::Text(REMOVED));
        }
        if expected.server == server && expected.blocked.is_none() {
            return Ok(Reply::Done);
        }
        #[cfg(debug_assertions)]
        let proxy = crate::testing::settings().and_then(|settings| settings.remote_proxy);
        #[cfg(not(debug_assertions))]
        let proxy = None;
        let mut check = match Client::check_machine(&server, &expected.keys.signing, proxy).await {
            Err(essorun_connection::Error::RemovalNotice) => return Err(Error::Text(REMOVED)),
            result => result?,
        };
        match check.role() {
            Role::Machine => {}
            Role::Removed => return Err(Error::Text(REMOVED)),
            _ => return Err(Error::Text(UNKNOWN)),
        }
        let links = timeout(
            essorun_connection::limits::LOGIN,
            Links::read(&mut Peer::new(&mut check, None), expected.list.number()),
        )
        .await
        .map_err(|_| essorun_connection::Error::Timeout)??;
        let followed = match expected.list.follow(&expected.keys, &links.view(), None) {
            Ok(followed) => followed,
            Err(Refused::Older) => return Err(Error::Text(OLDER)),
            Err(Refused::UnknownVersion) => return Err(Refused::UnknownVersion.into()),
            Err(_) => return Err(Error::Text(DIFFERENT)),
        };
        if followed.removed_by.is_some()
            || followed.list.present_signer(&expected.machine) != Some(expected.keys.id().signer)
        {
            return Err(Error::Text(REMOVED));
        }
        drop(check);
        let (answered, result) = oneshot::channel();
        *self.candidate.lock().unwrap() = Some(Candidate {
            expected,
            server,
            list: followed.list,
            answered,
            moving,
        });
        self.move_ready.notify_one();
        result
            .await
            .map_err(|_| Error::Text("The daemon ended during the move. Run essorun move again."))?
    }

    pub(super) async fn save_move(&self, db: &Database) -> bool {
        let candidate = self.candidate.lock().unwrap().take();
        let Some(Candidate {
            expected,
            server,
            list,
            answered,
            moving: _moving,
        }) = candidate
        else {
            return false;
        };
        let status = offline(&server);
        // The connection loop saves at its own boundary, so no work from the
        // old socket can race this write. A failed save leaves the old address.
        point("remote/move-before-save");
        let saved = db
            .change(move |store| {
                store.move_pairing(&expected, &server, &list, || {
                    point("remote/move-during-save")
                })
            })
            .await;
        let applied = matches!(saved, Ok(true));
        let result = match saved {
            Ok(true) => {
                point("remote/move-after-save");
                self.set_status(db, Some(status), None);
                Ok(Reply::Done)
            }
            Ok(false) => Err(Error::Text(CHANGED)),
            Err(error) => Err(error.into()),
        };
        let _ = answered.send(result);
        applied
    }
}
