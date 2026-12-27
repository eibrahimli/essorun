//! A device holds marks for its own connection. Only its socket task reads and
//! sends the rows. A device that falls too far behind starts with a new snapshot.

use std::{
    collections::{HashMap, HashSet, VecDeque, hash_set},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::Duration,
};

use essorun_core::{
    api::{AgentStatus, News, Reply, Status, WatchedSession},
    id::Id,
};
use essorun_store::daemon::Mark;
use tokio::{
    sync::{Notify, watch},
    time::{Instant, sleep, sleep_until},
};

use crate::{
    daemon::{Daemon, other},
    hub::Hub,
};

const MOST_MARKS: usize = 16_384;
const BETWEEN_BATCHES: Duration = Duration::from_millis(250);
const CHECK_ENVIRONMENT: Duration = Duration::from_secs(60);

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct Marks {
    rows: HashSet<Mark>,
    status: bool,
    behind: bool,
}

impl Marks {
    fn add(&mut self, mark: Mark) {
        if self.behind {
            return;
        }
        self.rows.insert(mark);
        if self.rows.len() > MOST_MARKS {
            self.rows.clear();
            self.behind = true;
        }
    }
}

#[derive(Default)]
struct Pending {
    marks: Mutex<Marks>,
    wake: Notify,
    // The counter only needs database changes for sessions. It ignores its
    // own updates, and it has no effect on the number of connected devices.
    counter: bool,
}

#[derive(Default)]
pub struct MachineNews {
    listeners: Mutex<Vec<Weak<Pending>>>,
    pub(crate) watching: watch::Sender<usize>,
    environment: watch::Sender<Option<Environment>>,
    pub(crate) files: Mutex<HashMap<Id, Option<u32>>>,
}

pub(crate) struct Subscription {
    pub(crate) news: Arc<MachineNews>,
    pending: Arc<Pending>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if !self.pending.counter {
            self.news.watching.send_modify(|count| *count -= 1);
        }
    }
}

impl Subscription {
    pub(crate) async fn changes(&self) -> Option<HashSet<Mark>> {
        loop {
            {
                let mut marks = locked(&self.pending.marks);
                if marks.behind {
                    return None;
                }
                if !marks.rows.is_empty() {
                    return Some(std::mem::take(&mut marks.rows));
                }
            }
            self.pending.wake.notified().await;
        }
    }
}

impl MachineNews {
    pub(crate) fn subscribe(self: &Arc<Self>, counter: bool) -> Subscription {
        let pending = Arc::new(Pending {
            counter,
            ..Pending::default()
        });
        let mut listeners = locked(&self.listeners);
        listeners.retain(|one| one.strong_count() > 0);
        listeners.push(Arc::downgrade(&pending));
        if !counter {
            self.watching.send_modify(|count| *count += 1);
        }
        Subscription {
            news: self.clone(),
            pending,
        }
    }

    fn send(&self, mut mark: impl FnMut(&Pending, &mut Marks) -> bool) {
        locked(&self.listeners).retain(|listener| {
            let Some(pending) = listener.upgrade() else {
                return false;
            };
            if mark(&pending, &mut locked(&pending.marks)) {
                pending.wake.notify_one();
            }
            true
        });
    }

    pub(crate) fn committed(&self, changes: Vec<Mark>) {
        {
            let mut files = locked(&self.files);
            for mark in &changes {
                if let Mark::SessionGone(id) = mark {
                    files.remove(id);
                }
            }
        }
        self.send(|pending, marks| {
            for mark in &changes {
                match (pending.counter, mark) {
                    (true, Mark::Session(_) | Mark::SessionGone(_) | Mark::CountFiles(_)) => {
                        marks.add(mark.clone());
                    }
                    (false, Mark::SessionGone(id)) => marks.add(Mark::Session(id.clone())),
                    (false, Mark::CountFiles(_)) | (true, _) => {}
                    (false, mark) => marks.add(mark.clone()),
                }
            }
            !marks.rows.is_empty() || marks.behind
        });
    }

    pub(crate) fn status_changed(&self) {
        self.send(|pending, marks| {
            marks.status |= !pending.counter;
            !pending.counter
        });
    }

    pub(crate) fn counted(&self, id: Id, count: Option<u32>) {
        if locked(&self.files).insert(id.clone(), count) == Some(count) {
            return;
        }
        self.send(|pending, marks| {
            if !pending.counter {
                marks.add(Mark::Session(id.clone()));
            }
            !pending.counter
        });
    }

    fn session(&self, info: essorun_core::api::SessionInfo) -> WatchedSession {
        let changed_files = locked(&self.files).get(&info.id).copied().flatten();
        WatchedSession {
            info,
            changed_files,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Environment {
    pub agents: Vec<AgentStatus>,
    pub warnings: Vec<String>,
}

impl Daemon {
    pub(crate) fn watch(&self) -> Watch<'_> {
        Watch {
            daemon: self,
            subscription: self.hub.database.machine_news.subscribe(false),
            seats: self.hub.places.watch(),
            snapshot: false,
            rows: VecDeque::new(),
            batch: HashSet::new().into_iter(),
            after: Instant::now(),
            last_status: None,
        }
    }

    /// One set of checks for all devices. The first snapshot waits for it.
    pub(crate) async fn watch_environment(&self) {
        let hub = &self.hub;
        let news = &hub.database.machine_news;
        let mut watching = news.watching.subscribe();
        let refresh = async {
            while watching.wait_for(|count| *count > 0).await.is_ok() {
                let environment = self.environment().await;
                if news.environment.send_if_modified(|old| {
                    if old.as_ref() == Some(&environment) {
                        return false;
                    }
                    *old = Some(environment);
                    true
                }) {
                    news.status_changed();
                }
                tokio::select! {
                    () = sleep(CHECK_ENVIRONMENT) => {}
                    _ = watching.wait_for(|count| *count == 0) => {
                        news.environment.send_replace(None);
                    }
                }
            }
        };
        tokio::select! {
            () = hub.stopped() => {},
            () = refresh => {},
        }
    }
}

pub(crate) struct Watch<'a> {
    daemon: &'a Daemon,
    subscription: Subscription,
    seats: watch::Receiver<(usize, usize)>,
    snapshot: bool,
    rows: VecDeque<News>,
    batch: hash_set::IntoIter<Mark>,
    after: Instant,
    last_status: Option<Status>,
}

impl Watch<'_> {
    pub(crate) async fn next(&mut self) -> Option<Reply> {
        let next = tokio::select! {
            () = self.daemon.hub.stopped() => return None,
            result = self.read() => result,
        };
        match next {
            Ok(news) => news.map(Reply::News),
            Err(error) => Some(other(error)),
        }
    }

    async fn read(&mut self) -> essorun_store::Result<Option<News>> {
        let hub = &self.daemon.hub;
        let machine = &self.subscription.news;
        if !self.snapshot {
            let mut environment = machine.environment.subscribe();
            let ready = environment.wait_for(Option::is_some).await;
            let Some(environment) = ready.ok().and_then(|value| value.clone()) else {
                return Ok(None);
            };
            let (projects, sessions, jobs) = hub
                .database
                .read(|store| {
                    store.read_together(|store| {
                        let mut sessions = store.sessions(false)?;
                        sessions.extend(store.sessions(true)?);
                        Ok((store.projects()?, sessions, store.jobs()?))
                    })
                })
                .await?;
            self.rows.extend(projects.into_iter().map(News::Project));
            self.rows.extend(
                sessions
                    .into_iter()
                    .map(|one| News::Session(machine.session(one))),
            );
            self.rows.extend(jobs.into_iter().map(News::Job));
            self.rows.push_back(News::SnapshotDone);
            let status = self.daemon.status_with(environment);
            self.last_status = Some(status.clone());
            self.snapshot = true;
            return Ok(Some(News::Snapshot(status)));
        }
        if let Some(row) = self.rows.pop_front() {
            return Ok(Some(row));
        }

        let pending = &self.subscription.pending;
        loop {
            let (behind, status) = {
                let mut marks = locked(&pending.marks);
                (marks.behind, std::mem::take(&mut marks.status))
            };
            if behind {
                return Ok(None);
            }
            let seats = self.seats.has_changed().unwrap_or(false);
            if status || seats {
                let _ = self.seats.borrow_and_update();
                if let Some(environment) = machine.environment.borrow().clone() {
                    let status = self.daemon.status_with(environment);
                    if self.last_status.as_ref() != Some(&status) {
                        self.last_status = Some(status.clone());
                        return Ok(Some(News::Status(status)));
                    }
                }
            }
            if let Some(mark) = self.batch.next() {
                let machine = machine.clone();
                let row = hub
                    .database
                    .read(move |store| {
                        store.read_together(|store| {
                            Ok(match mark {
                                Mark::Session(id) => store
                                    .session(&id)?
                                    .map_or(News::SessionDeleted(id), |info| {
                                        News::Session(machine.session(info))
                                    }),
                                Mark::Job(id) => {
                                    store.job(&id)?.map_or(News::JobDeleted(id), News::Job)
                                }
                                Mark::Project(name) => store
                                    .project(&name)?
                                    .map_or(News::ProjectDeleted(name), News::Project),
                                Mark::SessionGone(_) | Mark::CountFiles(_) => {
                                    unreachable!("only the counter gets these marks")
                                }
                            })
                        })
                    })
                    .await?;
                return Ok(Some(row));
            }
            let scheduled = !locked(&pending.marks).rows.is_empty();
            if scheduled && Instant::now() >= self.after {
                self.batch = std::mem::take(&mut locked(&pending.marks).rows).into_iter();
                self.after = Instant::now() + BETWEEN_BATCHES;
                continue;
            }
            tokio::select! {
                () = pending.wake.notified() => {}
                _ = self.seats.changed() => {
                    // changed() has already seen the change.
                    locked(&pending.marks).status = true;
                }
                () = sleep_until(self.after), if scheduled => {}
            }
        }
    }
}

impl Hub {
    pub(crate) fn status(&self, environment: Environment) -> Status {
        let (working, open) = self.places.count();
        let mut warnings = locked(&self.warnings).clone();
        warnings.extend(environment.warnings);
        let small = |number| u32::try_from(number).unwrap_or(u32::MAX);
        Status {
            version: env!("CARGO_PKG_VERSION").into(),
            agents: environment.agents,
            sessions_working: small(working),
            sessions_open: small(open),
            warnings,
            server: None,
        }
    }
}
