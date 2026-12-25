//! Runs in the background on each machine and starts the agents.
//!
//! The way of a request through this crate:
//!
//! 1. `line` reads it from the socket.
//! 2. `daemon` answers it, or passes it on to the task of a session.
//! 3. `session` makes the workspace, opens the agent, sends the messages and
//!    saves the answers. **Why a message never reaches an agent twice is
//!    explained at the top of that module.**
//! 4. `news` wakes up the devices that follow the session.
//!
//! What they need:
//!
//! - `folders`: where everything is, and who may open it. `database`: the
//!   threads around `essorun_store`.
//! - `places`: how many agents may work and be open. `limits`: the numbers.
//! - `agents` and `workspaces`: the seams to `essorun_agent` and
//!   `essorun_workspace`, where the tests put in something simple.
//! - `short_visit`: starts an agent without a message.
//! - `leftovers`: ends what a killed daemon left running. `own_group`: the
//!   control group of the daemon.
//! - `log`: the only place that writes to the log.

mod agents;
mod daemon;
mod database;
mod folders;
mod hub;
mod leftovers;
mod limits;
mod line;
pub mod log;
mod news;
pub mod own_group;
mod places;
mod session;
mod short_visit;
#[cfg(debug_assertions)]
mod testing;
mod words;
mod workspaces;

use std::sync::{Arc, Mutex};

use essorun_core::api::Moment;
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::{Semaphore, watch},
};

pub use daemon::LAST_WAIT;
#[cfg(debug_assertions)]
use testing::point;

use crate::{
    agents::{Agents, InstalledAgents},
    daemon::Daemon,
    database::Database,
    folders::Folders,
    hub::Hub,
    limits::Limits,
    places::Places,
    workspaces::{RealWorkspaces, Workspaces},
};

/// A place where a test can kill the daemon. It does nothing in a release build.
#[cfg(not(debug_assertions))]
#[inline(always)]
fn point(_: &str) {}

/// Why the daemon does not start. The texts are for the user.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Folder(#[from] folders::Error),
    #[error(transparent)]
    Store(#[from] essorun_store::Error),
    #[error("the line for devices could not be opened: {0}")]
    Line(std::io::Error),
    #[error("the system does not let Essorun wait for signals: {0}")]
    Signal(std::io::Error),
}

/// The parts that the tests replace.
struct Parts {
    limits: Limits,
    agents: Arc<dyn Agents>,
    workspaces: Arc<dyn Workspaces>,
}

impl Parts {
    fn real(folders: &Folders) -> Self {
        Self {
            limits: Limits::default(),
            agents: Arc::new(InstalledAgents {
                connectors: folders.connectors(),
            }),
            workspaces: Arc::new(RealWorkspaces),
        }
    }

    #[cfg(debug_assertions)]
    fn find(folders: &Folders) -> Self {
        let mut parts = Self::real(folders);
        if let Some(settings) = testing::settings() {
            settings.change(&mut parts.limits);
            if !settings.agent.is_empty() {
                parts.agents = Arc::new(testing::FakeAgents(settings.clone()));
            }
            if settings.plain_workspaces {
                parts.workspaces = Arc::new(testing::PlainWorkspaces);
            }
        }
        parts
    }

    #[cfg(not(debug_assertions))]
    fn find(folders: &Folders) -> Self {
        Self::real(folders)
    }
}

/// Runs the daemon until the system or the user stops it.
pub async fn run() -> Result<(), Error> {
    let mut stop_signal = StopSignal::listen()?;
    let folders = Folders::find()?.prepare()?;
    let _lock = folders.lock()?;
    let database = Database::open(&folders.database())?;
    let parts = Parts::find(&folders);
    let (stop, stopping) = watch::channel(false);
    let hub = Arc::new(Hub {
        places: Places::new(parts.limits.working, parts.limits.open),
        preparing: Semaphore::new(parts.limits.preparing),
        short_visit: tokio::sync::Mutex::default(),
        news: Default::default(),
        warnings: Mutex::default(),
        agents: parts.agents,
        workspaces: parts.workspaces,
        limits: parts.limits,
        folders,
        database,
        stopping,
    });
    end_leftovers(&hub).await?;
    let recovery = hub.database.change(|store| store.recover(Moment::now()));
    let recovery = recovery.await?;
    daemon::clean_temp(&hub).await;
    let listener = line::open(&hub.folders.socket()).map_err(Error::Line)?;
    let daemon = Daemon::new(hub.clone());
    daemon.resume(recovery).await;
    let devices = tokio::spawn(line::serve(daemon.clone(), listener));
    log::line("ready");

    stop_signal.wait().await;
    log::line("stopping");
    let _ = stop.send(true);
    daemon.finish().await;
    devices.abort();
    let _ = std::fs::remove_file(hub.folders.socket());
    log::line("stopped");
    Ok(())
}

/// Nothing may start before the programs of the last daemon have ended.
async fn end_leftovers(hub: &Hub) -> Result<(), Error> {
    let last = leftovers::Last {
        programs: hub.database.read(|store| store.programs()).await?,
        temp: hub.folders.all_temp(),
        private: hub.folders.private(),
    };
    let left = tokio::task::spawn_blocking(move || leftovers::end(&last)).await;
    let left = left.unwrap_or_default();
    if left.is_empty() {
        hub.database.change(|store| store.forget_programs()).await?;
    } else {
        let numbers: Vec<i32> = left.iter().map(|program| program.pid).collect();
        log::line("some programs of the last daemon could not be ended");
        hub.warn(format!(
            "Programs from before the last start could not be ended. Their numbers are {numbers:?}."
        ));
    }
    Ok(())
}

/// The system stops a service with SIGTERM, Ctrl-C is SIGINT, and SIGHUP comes
/// when a terminal is closed.
struct StopSignal([tokio::signal::unix::Signal; 3]);

impl StopSignal {
    fn listen() -> Result<Self, Error> {
        let listen = |kind| signal(kind).map_err(Error::Signal);
        Ok(Self([
            listen(SignalKind::terminate())?,
            listen(SignalKind::interrupt())?,
            listen(SignalKind::hangup())?,
        ]))
    }

    async fn wait(&mut self) {
        let [terminate, interrupt, hang_up] = &mut self.0;
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
            _ = hang_up.recv() => {}
        }
    }
}
