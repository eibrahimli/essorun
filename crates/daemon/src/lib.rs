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
//! `jobs` starts sessions at their planned times. **Why no planned time runs
//! twice is explained at the top of that module.** What comes after the work of
//! the agent, such as the check and the commit, is in `session::run`.
//!
//! What they need:
//!
//! - `folders`: where everything is, and who may open it. `database`: the
//!   threads around `essorun_store`.
//! - `permission`: who may choose full access, and for which agent.
//! - `places`: how many agents may work and be open. `limits`: the numbers.
//!   `clock`: the time.
//! - `agents` and `workspaces`: the seams to `essorun_agent` and
//!   `essorun_workspace`, where the tests put in something simple.
//! - `short_visit`: starts an agent without a message.
//! - `leftovers`: ends what a killed daemon left running. `own_group`: the
//!   control group of the daemon. `own_memory`: keeps its memory closed.
//! - `log`: the only place that writes to the log.

mod agents;
mod clock;
mod daemon;
mod database;
mod file_counts;
mod folders;
mod hub;
mod jobs;
mod leftovers;
mod limits;
mod line;
mod log;
mod machine_news;
mod news;
mod own_group;
mod own_memory;
mod permission;
mod places;
mod remote;
mod session;
mod short_visit;
#[cfg(debug_assertions)]
mod testing;
mod uploads;
mod words;
mod workspaces;

use std::{
    process::ExitCode,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use nix::sys::stat::{Mode, umask};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::{Notify, Semaphore, watch},
};

#[cfg(debug_assertions)]
use testing::point;

use crate::{
    agents::{Agents, InstalledAgents},
    clock::{Clock, RealClock},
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
enum Error {
    #[error(transparent)]
    Folder(#[from] folders::Error),
    #[error(transparent)]
    Store(#[from] essorun_store::Error),
    #[error("the line for devices could not be opened: {0}")]
    Line(std::io::Error),
    #[error("the system does not let Essorun wait for signals: {0}")]
    Signal(std::io::Error),
    #[error("stopped because of the fault, to start again")]
    Fault,
}

/// The parts that the tests replace.
struct Parts {
    limits: Limits,
    agents: Arc<dyn Agents>,
    workspaces: Arc<dyn Workspaces>,
    clock: Arc<dyn Clock>,
}

impl Parts {
    fn real(folders: &Folders, limits: Limits) -> Self {
        Self {
            agents: Arc::new(InstalledAgents::new(folders.connectors(), limits.version)),
            limits,
            workspaces: Arc::new(RealWorkspaces),
            clock: Arc::new(RealClock),
        }
    }

    #[cfg(debug_assertions)]
    fn find(folders: &Folders) -> Self {
        let mut limits = Limits::default();
        if let Some(settings) = testing::settings() {
            settings.change(&mut limits);
        }
        let mut parts = Self::real(folders, limits);
        if let Some(settings) = testing::settings() {
            let _ = essorun_workspace::testing::POINT.set(point);
            if !settings.agent.is_empty() {
                parts.agents = Arc::new(testing::FakeAgents(settings.clone()));
            }
            if settings.plain_workspaces {
                parts.workspaces = Arc::new(testing::PlainWorkspaces);
            }
            if let Some(clock) = &settings.clock {
                parts.clock = Arc::new(testing::FileClock(clock.clone()));
            }
        }
        parts
    }

    #[cfg(not(debug_assertions))]
    fn find(folders: &Folders) -> Self {
        Self::real(folders, Limits::default())
    }
}

/// How long the end of the program may wait for threads that still do something.
const LAST_WAIT: Duration = Duration::from_secs(1);

/// The whole program: runs the daemon until the system or the user stops it.
pub fn run_until_stopped() -> ExitCode {
    log::only_places_of_faults();
    own_memory::close();
    // Everything that is made here is only for the user.
    umask(Mode::from_bits_truncate(0o077));
    own_group::enter();
    // The daemon mostly waits, so two threads are enough.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(8)
        .enable_all()
        .build();
    let ended = match runtime {
        Ok(runtime) => {
            // In a task of its own, so that a fault in it is only an error here.
            let ended = runtime.block_on(async { tokio::spawn(run()).await });
            let ended = ended.unwrap_or(Err(Error::Fault));
            // A program that hangs must not stay behind.
            essorun_agent::stop_version_checks();
            runtime.shutdown_timeout(LAST_WAIT);
            ended.map_err(|error| error.to_string())
        }
        Err(error) => Err(error.to_string()),
    };
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("essorun: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Error> {
    let mut stop_signal = StopSignal::listen()?;
    let folders = Folders::find()?.prepare()?;
    point("starting");
    let _lock = folders.lock()?;
    let database = Database::open(&folders.database())?;
    let parts = Parts::find(&folders);
    let (stop, stopping) = watch::channel(false);
    let hub = Arc::new(Hub {
        places: Places::new(parts.limits.working, parts.limits.open),
        preparing: Semaphore::new(parts.limits.preparing),
        open_workspaces: Default::default(),
        uploads: Default::default(),
        short_visit: tokio::sync::Mutex::default(),
        news: Default::default(),
        warnings: Mutex::default(),
        old_programs_run: AtomicBool::new(false),
        boot: leftovers::this_boot(),
        agents: parts.agents,
        agent_checks: Default::default(),
        workspaces: parts.workspaces,
        clock: parts.clock,
        jobs_changed: Notify::new(),
        limits: parts.limits,
        folders,
        database,
        stopping,
    });
    end_leftovers(&hub).await?;
    // A file that cannot be removed now is no reason not to start. `keep_time`
    // tries it again.
    if let Err(error) = hub.uploads.expire(&hub, None).await {
        log::store("old uploads could not be removed", &error);
    }
    let now = hub.clock.now();
    let recovery = hub.database.change(move |store| {
        store.recover(now, &|unknown, waiting, run| {
            words::interrupted(words::STOPPED, unknown, waiting, run)
        })
    });
    let recovery = recovery.await?;
    daemon::clean_temp(&hub).await;
    let listener = line::open(&hub.folders.socket()).map_err(Error::Line)?;
    let daemon = Daemon::new(hub.clone());
    daemon.remote.tell_lost_commands(&hub).await;
    daemon.resume(recovery).await;
    let devices = tokio::spawn(line::serve(daemon.clone(), listener));
    let jobs = tokio::spawn(jobs::keep_time(daemon.clone()));
    let remote = tokio::spawn(remote::run(daemon.clone()));
    let environment = {
        let daemon = daemon.clone();
        tokio::spawn(async move { daemon.watch_environment().await })
    };
    let counts = {
        let hub = hub.clone();
        tokio::spawn(async move { file_counts::keep_counts(&hub).await })
    };
    log::line("ready");

    // After a fault, a part of the daemon is missing, and nobody knows what else is
    // wrong. So it saves what it can, ends the agents, and is started again by the
    // system. The next start finds out which messages may have arrived.
    let ended = tokio::select! {
        () = stop_signal.wait() => Ok(()),
        () = log::fault() => Err(Error::Fault),
    };
    log::line("stopping");
    let _ = stop.send(true);
    // No new run after this. One that is just being saved starts next time.
    let _ = jobs.await;
    let _ = environment.await;
    let _ = counts.await;
    daemon.finish().await;
    remote.abort();
    devices.abort();
    let _ = std::fs::remove_file(hub.folders.socket());
    log::line("stopped");
    ended
}

/// Nothing may start before the programs of the last daemon have ended.
async fn end_leftovers(hub: &Hub) -> Result<(), Error> {
    hub.old_programs_run.store(true, Ordering::Relaxed);
    let last = leftovers::Last {
        programs: hub
            .database
            .read({
                let boot = hub.boot.clone();
                move |store| store.programs(&boot)
            })
            .await?,
        temp: hub.folders.all_temp(),
        sessions: hub.database.read(|store| store.session_ids()).await?,
    };
    let left = tokio::task::spawn_blocking(move || leftovers::end(&last)).await;
    // Nobody knows what runs. So the saved programs stay for the next start.
    let Some(left) = left.ok().flatten() else {
        log::line("the system did not say which programs of the last daemon still run");
        hub.warn(
            "The system did not say which programs run. Some from before the last start may still \
             run."
                .into(),
        );
        return Ok(());
    };
    if left.is_empty() {
        hub.old_programs_run.store(false, Ordering::Relaxed);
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
