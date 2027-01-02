//! The oldest bubblewrap that can prevent new user namespaces inside the fence.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use super::query::{FileMark, file_mark, successful_output_of};

const LONGEST: Duration = Duration::from_secs(20);
const NO_ANSWER: &str = "Essorun could not check the version of bubblewrap";

static STOPPED: AtomicBool = AtomicBool::new(false);
static KNOWN: Mutex<BTreeMap<PathBuf, FileMark>> = Mutex::new(BTreeMap::new());

fn known() -> MutexGuard<'static, BTreeMap<PathBuf, FileMark>> {
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Checks the version on a thread where waiting for a program is allowed.
pub fn version_problem(program: &Path) -> Option<String> {
    let mark = file_mark(program);
    if mark.is_some_and(|mark| known().get(program) == Some(&mark)) {
        return None;
    }
    let mut command = Command::new(program);
    command.arg("--version").env("LC_ALL", "C");
    let output = successful_output_of(command, Instant::now() + LONGEST, &STOPPED);
    let version = output
        .as_deref()
        .and_then(|text| text.trim().strip_prefix("bubblewrap "))
        .and_then(|version| {
            let mut numbers = version.split('.');
            Some((
                numbers.next()?.parse::<u32>().ok()?,
                numbers.next()?.parse::<u32>().ok()?,
            ))
        });
    let Some(version) = version else {
        return Some(NO_ANSWER.into());
    };
    if version < (0, 8) {
        return Some(
            "Essorun needs bubblewrap 0.8 or newer to prevent new user namespaces inside the sandbox"
                .into(),
        );
    }
    if let Some(mark) = mark
        && file_mark(program) == Some(mark)
    {
        known().insert(program.to_owned(), mark);
    }
    None
}

/// Lets other work proceed while a new version check is running.
pub async fn version_problem_async(program: PathBuf) -> Option<String> {
    tokio::task::spawn_blocking(move || version_problem(&program))
        .await
        .unwrap_or_else(|_| Some(NO_ANSWER.into()))
}

/// Ends outstanding version queries during daemon shutdown.
pub fn stop_version_checks() {
    STOPPED.store(true, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    struct Fake(tempfile::TempDir);

    impl Fake {
        fn new(script: &str) -> Self {
            let fake = Self(tempfile::tempdir().unwrap());
            fake.replace(script);
            fake
        }

        fn program(&self) -> PathBuf {
            self.0.path().join("bwrap")
        }

        fn replace(&self, script: &str) {
            let next = self.0.path().join("next");
            let script = format!(
                "#!/bin/sh\n[ \"$1\" = --version ] || exit 2\necho asked >> \"${{0%/*}}/asked\"\n{script}\n"
            );
            // Write in a child so other tests cannot inherit an open executable.
            let status = Command::new("/bin/sh")
                .args([
                    "-c",
                    "printf %s \"$1\" > \"$2\" && chmod 700 \"$2\"",
                    "sh",
                    &script,
                ])
                .arg(&next)
                .status()
                .unwrap();
            assert!(status.success());
            fs::rename(next, self.program()).unwrap();
        }

        fn problem(&self) -> Option<String> {
            version_problem(&self.program())
        }

        fn times(&self) -> usize {
            fs::read_to_string(self.0.path().join("asked"))
                .unwrap()
                .lines()
                .count()
        }
    }

    #[test]
    fn a_good_version_is_asked_once() {
        let fake = Fake::new("echo bubblewrap 0.8.0");
        assert_eq!(fake.problem(), None);
        assert_eq!(fake.problem(), None);
        assert_eq!(fake.times(), 1);
    }

    #[tokio::test]
    async fn a_version_can_take_three_seconds() {
        let fake = Fake::new(
            "while [ ! -e \"${0%/*}/go\" ]; do /bin/sleep 0.05; done; /bin/sleep 3; echo bubblewrap 0.8.0",
        );
        // The helper can answer only after another future runs on this worker.
        let let_go = async {
            tokio::task::yield_now().await;
            fs::write(fake.0.path().join("go"), "").unwrap();
        };
        let (answer, ()) = tokio::join!(version_problem_async(fake.program()), let_go);
        assert_eq!(answer, None);
    }

    #[test]
    fn a_replaced_program_is_checked_again() {
        let fake = Fake::new("echo bubblewrap 0.8.0");
        assert_eq!(fake.problem(), None);
        fake.replace("echo bubblewrap 0.7.0");
        assert!(fake.problem().unwrap().contains("needs bubblewrap 0.8"));
        assert_eq!(fake.times(), 2);
    }

    #[test]
    fn old_or_missing_answers_are_asked_again() {
        for script in [
            "echo bubblewrap 0.7.0",
            "echo unknown",
            "exit 0",
            "echo bubblewrap 0.8.0; exit 1",
        ] {
            let fake = Fake::new(script);
            let problem = fake.problem().unwrap();
            assert_eq!(fake.problem().as_deref(), Some(problem.as_str()));
            assert_eq!(fake.times(), 2);
        }
    }
}
