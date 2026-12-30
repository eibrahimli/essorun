//! One cancellable count for the machine. Only the result and work that is
//! still due are kept. Session tasks never wait for this worker.

use std::{
    collections::{HashMap, HashSet},
    future::pending,
    time::Duration,
};

use essorun_core::{api::SessionState, id::Id};
use essorun_store::daemon::{Details, Mark};
use essorun_workspace::Workspace;
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::{
    hub::Hub,
    machine_news::Subscription,
    session::{Needs, open_project},
};

const BETWEEN_COUNTS: Duration = Duration::from_secs(10);
const LONGEST_COUNT: Duration = Duration::from_secs(15);
const TRY_LATER: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
struct Due {
    at: Instant,
    order: usize,
    force: bool,
}

#[derive(Default)]
struct Queue {
    due: HashMap<Id, Due>,
    seen: HashMap<Id, Seen>,
}

#[derive(PartialEq, Eq)]
struct Revision {
    newest: u64,
    state: SessionState,
    archived: bool,
}

struct Seen {
    revision: Revision,
    started: Instant,
}

impl Queue {
    fn add(&mut self, id: Id, at: Instant, force: bool) {
        let due = self.due.entry(id).or_insert(Due {
            at,
            order: 0,
            force,
        });
        if force {
            due.at = at;
            due.force = true;
        }
    }

    /// Returns whether the current count must stop.
    fn apply(&mut self, changes: HashSet<Mark>, current: Option<&Id>) -> bool {
        let now = Instant::now();
        let mut stop = false;
        for change in changes {
            match change {
                Mark::SessionGone(id) => {
                    self.due.remove(&id);
                    self.seen.remove(&id);
                    stop |= current == Some(&id);
                }
                Mark::Session(id) => self.add(id, now, false),
                Mark::CountFiles(id) => self.add(id, now, true),
                _ => {}
            }
        }
        stop
    }
}

pub async fn keep_counts(hub: &Hub) {
    let news = &hub.database.machine_news;
    let mut watching = news.watching.subscribe();
    let work = async {
        while watching.wait_for(|count| *count > 0).await.is_ok() {
            let restart = tokio::select! {
                _ = watching.wait_for(|count| *count == 0) => false,
                () = count_while_watched(hub, news.subscribe(true)) => true,
            };
            if restart {
                // A burst of changes can fill the marks. Start from the
                // current rows again, with a pause for the database.
                sleep(Duration::from_millis(250)).await;
            }
        }
    };
    tokio::select! {
        () = hub.stopped() => {},
        () = work => {},
    }
}

async fn count_while_watched(hub: &Hub, subscription: Subscription) {
    let Ok(ids) = hub.database.read(|store| store.file_count_ids()).await else {
        return;
    };
    let now = Instant::now();
    let mut queue = Queue {
        due: ids
            .into_iter()
            .enumerate()
            .map(|(order, id)| {
                (
                    id,
                    Due {
                        at: now,
                        order,
                        force: false,
                    },
                )
            })
            .collect(),
        ..Queue::default()
    };
    loop {
        let next = queue
            .due
            .iter()
            .min_by_key(|(id, due)| (due.at, due.order, *id))
            .map(|(id, due)| (id.clone(), *due));
        let due = async {
            if let Some((_, due)) = &next {
                sleep_until(due.at).await;
            } else {
                pending().await
            }
        };
        tokio::select! {
            changes = subscription.changes() => {
                let Some(changes) = changes else { return };
                queue.apply(changes, None);
            }
            () = due => {
                let (id, due) = next.expect("a scheduled count");
                queue.due.remove(&id);
                if !count_one(hub, &subscription, &mut queue, id, due.force).await {
                    return;
                }
            }
        }
    }
}

async fn count_one(
    hub: &Hub,
    subscription: &Subscription,
    queue: &mut Queue,
    id: Id,
    force: bool,
) -> bool {
    let find = id.clone();
    let details = hub.database.read(move |store| store.details(&find)).await;
    let Ok(Some(details)) = details else {
        return true;
    };
    if details.deleting || details.start_commit.is_none() {
        return true;
    }
    let started = Instant::now();
    let revision = Revision {
        newest: details.info.newest,
        state: details.info.state,
        archived: details.info.archived,
    };
    if !force && let Some(previous) = queue.seen.get(&id) {
        if previous.revision == revision {
            return true;
        }
        let active = matches!(
            revision.state,
            SessionState::Working | SessionState::NeedsYou
        );
        let later = previous.started + BETWEEN_COUNTS;
        if active && started < later {
            queue.add(id, later, false);
            return true;
        }
    }
    let count = timeout(LONGEST_COUNT, inspect(hub, details));
    let mut count = std::pin::pin!(count);
    let result = loop {
        tokio::select! {
            changes = subscription.changes() => {
                let Some(changes) = changes else { return false };
                if queue.apply(changes, Some(&id)) {
                    return true;
                }
            }
            result = &mut count => break result.ok().flatten(),
        }
    };

    queue.seen.insert(id.clone(), Seen { revision, started });
    if result.is_none() {
        queue.due.entry(id.clone()).or_insert(Due {
            at: Instant::now() + TRY_LATER,
            order: 0,
            force: true,
        });
    }
    // A row can disappear after the last poll of the count. Publish only if
    // it still exists, in order with the writer that could remove it.
    let news = hub.database.machine_news.clone();
    let _ = hub
        .database
        .change(move |store| {
            if store.session(&id)?.is_some() && *news.watching.borrow() > 0 {
                news.counted(id, result);
            }
            Ok(())
        })
        .await;
    true
}

async fn inspect(hub: &Hub, details: Details) -> Option<u32> {
    let info = details.info;
    let project = open_project(hub, &info.project, Needs::Nothing)
        .await
        .ok()?;
    let workspace = Workspace {
        folder: info.workspace,
        branch: info.branch,
        start: details.start_commit?,
    };
    hub.workspaces
        .changed_files(&project, &workspace, !info.new_worktree)
        .await
        .ok()
}

/// Review is on demand. A slow reader never holds up the session's inbox.
pub async fn review(hub: &Hub, id: Id) -> essorun_core::api::Reply {
    use crate::{daemon::other, session::no_session};
    use essorun_core::api::{FileDiff, Reply};
    let find = id.clone();
    let details = match hub.database.read(move |store| store.details(&find)).await {
        Ok(Some(details)) if !details.deleting => details,
        Ok(_) => return no_session(&id),
        Err(error) => return other(error),
    };
    let Some(start) = details.start_commit else {
        return other("The workspace is not ready yet.");
    };
    let info = details.info;
    let project = match open_project(hub, &info.project, Needs::Nothing).await {
        Ok(project) => project,
        Err(error) => return other(error),
    };
    let workspace = Workspace {
        folder: info.workspace,
        branch: info.branch,
        start,
    };
    match hub
        .workspaces
        .review(&project, &workspace, !info.new_worktree)
        .await
    {
        Ok(files) => Reply::ChangedFiles(
            files
                .into_iter()
                .map(|file| FileDiff {
                    path: file.path,
                    added: file.added,
                    removed: file.removed,
                    patch: file.patch,
                })
                .collect(),
        ),
        Err(error) => other(error),
    }
}
