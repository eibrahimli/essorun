//! What all sessions share.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError, Weak, atomic::AtomicBool},
    time::Duration,
};

use essorun_agent::{AgentKind, process};
use essorun_core::{
    api::{Item, ProjectSettings},
    id::Id,
};
use essorun_store::{Result, daemon::Program};
use tokio::{
    sync::{Notify, Semaphore, watch},
    task::spawn_blocking,
    time::{MissedTickBehavior, interval},
};

use crate::{
    agents::{self, Agents},
    clock::Clock,
    database::Database,
    folders::{self, Folders},
    limits::Limits,
    news::News,
    places::Places,
    uploads::Uploads,
    workspaces::Workspaces,
};

pub struct OpenWorkspace {
    pub session: Id,
    pub folder: PathBuf,
    pub read_only: Vec<PathBuf>,
}

impl OpenWorkspace {
    pub fn exposes_project_folder(&self, folder: &Path) -> bool {
        // Another name for the same checkout is fine if its Git marker is protected.
        if folder == self.folder {
            return self.exposes(&folder.join(".git"));
        }
        self.exposes(folder)
    }

    pub fn exposes(&self, path: &Path) -> bool {
        path.starts_with(&self.folder) && !self.read_only.iter().any(|git| path.starts_with(git))
    }
}

pub struct Hub {
    pub folders: Folders,
    pub limits: Limits,
    pub database: Database,
    pub uploads: Uploads,
    pub clock: Arc<dyn Clock>,
    /// Rings when the next time of a job may have changed.
    pub jobs_changed: Notify,
    pub agents: Arc<dyn Agents>,
    /// Each agent is checked by one thread at a time. A program that hangs would
    /// otherwise take all threads, and everything else needs them too.
    pub agent_checks: [Arc<tokio::sync::Mutex<()>>; AgentKind::ALL.len()],
    pub workspaces: Arc<dyn Workspaces>,
    /// For agents that work on messages.
    pub places: Arc<Places>,
    /// For workspaces that are being made.
    pub preparing: Semaphore,
    /// Adding a project and starting an agent must see the same projects.
    pub open_workspaces: tokio::sync::Mutex<Vec<Weak<OpenWorkspace>>>,
    /// For a short start of an agent that gets no message, such as asking for
    /// its models. There is only one of these at a time, besides the others.
    pub short_visit: tokio::sync::Mutex<()>,
    pub news: News,
    /// Names the present start of the machine, for the numbers of programs.
    pub boot: String,
    /// Things that the user should know until the daemon starts again.
    pub warnings: Mutex<Vec<String>>,
    /// Programs of the last daemon may still run, for example an old check.
    pub old_programs_run: AtomicBool,
    /// Becomes true when the daemon has to end.
    pub stopping: watch::Receiver<bool>,
}

impl Hub {
    /// Ends when the daemon has to end.
    pub fn stopped(&self) -> impl Future<Output = ()> + Send + use<> {
        let mut stopping = self.stopping.clone();
        async move {
            // An error means that the daemon is gone, which is the same.
            let _ = stopping.wait_for(|stopping| *stopping).await;
        }
    }

    pub fn warn(&self, text: String) {
        let warnings = self.warnings.lock();
        warnings.unwrap_or_else(PoisonError::into_inner).push(text);
        self.database.machine_news.status_changed();
    }

    /// Says when the disk is almost full.
    pub fn disk_warning(&self) -> Option<String> {
        let limits = &self.limits;
        folders::disk_warning(self.folders.base(), limits.disk, limits.disk_percent)
    }

    pub async fn project(&self, name: &str) -> Result<Option<ProjectSettings>> {
        let name = name.to_owned();
        self.database.read(move |store| store.project(&name)).await
    }

    /// Finds the program of an agent and checks whether it can work.
    pub async fn check_agent(
        &self,
        kind: AgentKind,
    ) -> Result<essorun_agent::AgentCommand, String> {
        let agents = self.agents.clone();
        // All of these folders have names of the same length.
        let temp = self.folders.temp(&Id::random());
        let alone = self.agent_checks[kind as usize].clone().lock_owned().await;
        let check = tokio::task::spawn_blocking(move || {
            // Also when nobody waits for the answer any more.
            let _alone = alone;
            agents::check(&*agents, kind, &temp)
        });
        check
            .await
            .unwrap_or_else(|_| Err("the agent could not be checked".into()))
    }

    /// The same for a session. There, the reason needs the name of the agent.
    pub async fn agent_for_session(
        &self,
        kind: AgentKind,
    ) -> Result<essorun_agent::AgentCommand, String> {
        let command = self.check_agent(kind).await;
        command.map_err(|problem| format!("{} cannot work on this machine: {problem}", kind.name()))
    }

    /// Does a step in which Git or a setup command runs, and remembers what it
    /// starts. A step that is dropped ends its programs itself.
    pub async fn watched<T>(&self, session: &Id, step: impl Future<Output = T>) -> T {
        // The list can include agents of other sessions. All of them have to
        // end when this daemon is gone.
        let done = watched_step(step, self.limits.look, own_programs, |programs| {
            self.remember_programs(session, programs)
        })
        .await;
        self.remember_programs(session, Vec::new()).await;
        done
    }

    /// Remembers what an agent started, for the case that the daemon is killed.
    /// It is only a help, so an error does not stop anything.
    pub async fn remember_programs(&self, session: &Id, programs: Vec<Program>) {
        let (id, boot) = (session.clone(), self.boot.clone());
        let saved = self
            .database
            .change(move |store| store.set_programs(&id, &boot, &programs));
        if let Err(error) = saved.await {
            crate::log::store("the programs of an agent could not be saved", &error);
        }
    }
}

async fn watched_step<T, Remember: Future<Output = ()>>(
    step: impl Future<Output = T>,
    every: Duration,
    scan: impl Fn() -> Option<Vec<Program>> + Clone + Send + 'static,
    mut remember: impl FnMut(Vec<Program>) -> Remember,
) -> T {
    let watch = async {
        let mut look = interval(every);
        look.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut known = Vec::new();
        loop {
            look.tick().await;
            // Without an answer, the saved ones stay.
            if let Ok(Some(now)) = spawn_blocking(scan.clone()).await
                && now != known
            {
                remember(now.clone()).await;
                known = now;
            }
        }
    };
    tokio::select! {
        done = step => done,
        () = watch => unreachable!(),
    }
}

/// Everything that this daemon has started, directly or not. `None` means that
/// the system gave no answer.
fn own_programs() -> Option<Vec<Program>> {
    let me = std::process::id().cast_signed();
    let all = process::family(me)?.into_iter();
    let mut all: Vec<Program> = all
        .filter(|one| one.pid != me)
        .map(|one| Program {
            pid: one.pid,
            started: one.started,
        })
        .collect();
    all.sort_unstable_by_key(|one| one.pid);
    Some(all)
}

/// A message of Essorun itself in the history.
pub fn notice(text: impl Into<String>) -> Item {
    Item::Notice { text: text.into() }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicU32, Ordering},
        },
        time::Duration,
    };

    use tokio::{sync::Semaphore, time::timeout};

    use super::{Program, watched_step};

    #[tokio::test]
    async fn a_watched_step_makes_progress_during_a_slow_look() {
        let began = Arc::new(Semaphore::new(0));
        let finished = Arc::new(Semaphore::new(0));
        let step = async {
            began.acquire().await.unwrap().forget();
            assert_eq!(finished.available_permits(), 0);
        };
        let scan = {
            let (began, finished) = (began.clone(), finished.clone());
            move || {
                began.add_permits(1);
                std::thread::sleep(Duration::from_millis(200));
                finished.add_permits(1);
                Some(Vec::new())
            }
        };
        let watched = watched_step(step, Duration::from_millis(5), scan, |_| async {});
        timeout(Duration::from_secs(2), watched).await.unwrap();
        finished.acquire().await.unwrap().forget();
    }

    #[tokio::test]
    async fn a_look_without_an_answer_keeps_what_was_saved() {
        let program = |pid| Program { pid, started: 1 };
        let looks = Arc::new(Semaphore::new(0));
        let scan = {
            let (looks, number) = (looks.clone(), Arc::new(AtomicU32::new(0)));
            move || {
                looks.add_permits(1);
                match number.fetch_add(1, Ordering::SeqCst) {
                    0 => Some(vec![program(7)]),
                    1 | 2 => None,
                    _ => Some(vec![program(8)]),
                }
            }
        };
        let mut saved = Vec::new();
        let step = async { looks.acquire_many(5).await.unwrap().forget() };
        let watched = watched_step(step, Duration::from_millis(5), scan, |programs| {
            saved.push(programs);
            async {}
        });
        timeout(Duration::from_secs(5), watched).await.unwrap();
        assert_eq!(saved, [[program(7)], [program(8)]]);
    }
}
