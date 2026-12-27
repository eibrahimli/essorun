//! The database in threads of its own, because it waits for the disk. One
//! thread makes all changes, one after the other. The other one only reads, so
//! that looking at a long history never waits for a change.

use std::sync::{
    Arc,
    mpsc::{Sender, channel},
};

use essorun_store::{Result, daemon::DaemonStore};
use tokio::sync::oneshot;

use crate::machine_news::MachineNews;

type Task = Box<dyn FnOnce(&mut DaemonStore) + Send>;

#[derive(Clone)]
pub struct Database {
    changes: Sender<Task>,
    reads: Sender<Task>,
    pub(crate) machine_news: Arc<MachineNews>,
}

impl Database {
    pub fn open(file: &std::path::Path) -> Result<Self> {
        // The first one makes the tables that the second one needs.
        let machine_news = Arc::<MachineNews>::default();
        let news = machine_news.clone();
        let mut writer = DaemonStore::open(file)?;
        writer.observe(move |marks| news.committed(marks))?;
        let reads = thread(DaemonStore::open_to_read(file)?);
        let changes = thread(writer);
        Ok(Self {
            changes,
            reads,
            machine_news,
        })
    }

    /// Runs a change. It is carried out even when nobody waits for it any more.
    pub async fn change<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut DaemonStore) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        run(&self.changes, work).await
    }

    pub async fn read<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut DaemonStore) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        run(&self.reads, work).await
    }
}

fn thread(mut store: DaemonStore) -> Sender<Task> {
    let (sender, tasks) = channel::<Task>();
    std::thread::spawn(move || {
        for task in tasks {
            task(&mut store);
        }
    });
    sender
}

async fn run<T: Send + 'static>(
    thread: &Sender<Task>,
    work: impl FnOnce(&mut DaemonStore) -> Result<T> + Send + 'static,
) -> Result<T> {
    let (done, result) = oneshot::channel();
    let task: Task = Box::new(move |store| {
        let _ = done.send(work(store));
    });
    // A thread ends only when nobody can send to it any more.
    let sent = thread.send(task).is_ok();
    assert!(sent, "the thread of the database is gone");
    result.await.expect("the thread of the database answers")
}
