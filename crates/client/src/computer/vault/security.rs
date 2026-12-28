use std::{
    io,
    process::{Command, ExitStatus, Stdio},
    time::Duration,
};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::Zeroizing;

use crate::computer::Error;

#[cfg(target_os = "macos")]
pub(super) const WAIT: Duration = Duration::from_secs(60);

pub(super) struct Output {
    pub status: ExitStatus,
    pub stdout: Zeroizing<Vec<u8>>,
    pub stderr: Zeroizing<Vec<u8>>,
}

pub(super) fn run(
    command: Command,
    input: Option<&[u8]>,
    limit: Duration,
) -> Result<Output, Error> {
    // The vault also has synchronous callers and may be inside a Tokio runtime.
    // Keep the process and its pipes on a small runtime of their own.
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .spawn_scoped(scope, move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?
                    .block_on(run_child(command, input, limit))
            })?
            .join()
            .expect("the Keychain worker panicked")
    })
}

async fn run_child(
    command: Command,
    input: Option<&[u8]>,
    limit: Duration,
) -> Result<Output, Error> {
    let mut child = tokio::process::Command::from(command)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdout = Zeroizing::new(Vec::new());
    let mut stderr = Zeroizing::new(Vec::new());
    let mut read = child.stdout.take().expect("piped stdout");
    let mut errors = child.stderr.take().expect("piped stderr");
    let send = child.stdin.take();
    let result = tokio::time::timeout(limit, async {
        let input = async {
            if let (Some(mut send), Some(input)) = (send, input)
                && let Err(error) = send.write_all(input).await
                && error.kind() != io::ErrorKind::BrokenPipe
            {
                return Err(error);
            }
            Ok::<(), io::Error>(())
        };
        let (status, _, _, ()) = tokio::try_join!(
            child.wait(),
            read.read_to_end(&mut stdout),
            errors.read_to_end(&mut stderr),
            input
        )?;
        Ok::<_, io::Error>(status)
    })
    .await;
    match result {
        Ok(Ok(status)) => Ok(Output {
            status,
            stdout,
            stderr,
        }),
        other => {
            let status = match child.try_wait()? {
                Some(status) => status,
                None => {
                    child.start_kill()?;
                    child.wait().await?
                }
            };
            match other {
                Err(_) => Err(Error::KeychainTimeout {
                    status,
                    stderr: redacted(&stderr),
                }),
                Ok(Err(error)) => Err(error.into()),
                Ok(Ok(_)) => unreachable!(),
            }
        }
    }
}

impl Output {
    #[cfg(target_os = "macos")]
    pub fn success(self, action: &'static str) -> Result<Self, Error> {
        if self.status.success() {
            return Ok(self);
        }
        Err(self.failure(action))
    }

    pub fn failure(&self, action: &'static str) -> Error {
        Error::KeychainCommand {
            action,
            status: self.status,
            stderr: redacted(&self.stderr),
        }
    }
}

fn redacted(stderr: &[u8]) -> String {
    // The interactive tool can echo the command on an error. Hide hex
    // strings of key length (or longer) before showing stderr.
    let text = String::from_utf8_lossy(stderr);
    let mut output = String::new();
    for token in text.split_inclusive(|c: char| !c.is_ascii_hexdigit()) {
        let digits = token.trim_end_matches(|c: char| !c.is_ascii_hexdigit());
        if digits.len() >= 64 {
            output.push_str("[hidden]");
            output.push_str(&token[digits.len()..]);
        } else {
            output.push_str(token);
        }
    }
    output.trim().to_owned()
}

#[cfg(all(target_os = "macos", any(test, feature = "test-keychain")))]
pub(crate) mod fixture {
    use std::{
        cell::RefCell,
        marker::PhantomData,
        path::{Path, PathBuf},
        rc::Rc,
    };

    use super::*;

    thread_local! {
        static TEST_KEYCHAIN: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    pub struct Keychain {
        _folder: tempfile::TempDir,
        path: PathBuf,
    }

    impl Keychain {
        pub fn new(home: &Path) -> Result<Self, Error> {
            let folder = tempfile::tempdir_in(home)?;
            let path = folder.path().canonicalize()?.join("fixture.keychain-db");
            let keychain = Self {
                _folder: folder,
                path,
            };
            keychain.manage(
                "create-keychain",
                "create the test keychain",
                &["-p", "test-fixture"],
            )?;
            keychain.manage(
                "unlock-keychain",
                "unlock the test keychain",
                &["-p", "test-fixture"],
            )?;
            Ok(keychain)
        }

        pub fn path(&self) -> &Path {
            &self.path
        }

        fn manage(
            &self,
            operation: &str,
            action: &'static str,
            args: &[&str],
        ) -> Result<(), Error> {
            // Every operation names the fixture. The test never sets the
            // default keychain or replaces the user's search list.
            let mut command = Command::new("/usr/bin/security");
            command
                .env("HOME", self._folder.path())
                .env("CFFIXED_USER_HOME", self._folder.path())
                .arg(operation)
                .args(args)
                .arg(self.path());
            super::run(command, None, WAIT)?.success(action)?;
            Ok(())
        }
    }

    impl Drop for Keychain {
        fn drop(&mut self) {
            if self.path.exists()
                && let Err(error) = self.manage("delete-keychain", "delete the test keychain", &[])
            {
                eprintln!("{error}");
            }
        }
    }

    /// Keep a test on the current thread. The guard restores the previous
    /// setting, including if the test panics.
    pub struct Guard(Option<PathBuf>, PhantomData<Rc<()>>);

    impl Drop for Guard {
        fn drop(&mut self) {
            TEST_KEYCHAIN.with(|current| drop(current.replace(self.0.take())));
        }
    }

    pub fn use_keychain(path: &Path) -> Guard {
        assert!(
            path.is_absolute()
                && path.is_file()
                && path
                    .file_name()
                    .is_some_and(|file| file == "fixture.keychain-db")
        );
        let text = path.to_str().expect("UTF-8 test keychain path");
        assert!(!text.contains(['"', '\\', '\n', '\r']));
        Guard(
            TEST_KEYCHAIN.with(|current| current.replace(Some(path.into()))),
            PhantomData,
        )
    }

    pub(super) fn path() -> Option<PathBuf> {
        TEST_KEYCHAIN.with(|current| current.borrow().clone())
    }
}

#[cfg(all(target_os = "macos", any(test, feature = "test-keychain")))]
pub(super) fn test_keychain() -> Option<std::path::PathBuf> {
    let path = fixture::path();
    #[cfg(test)]
    assert!(path.is_some(), "a unit test must use its own Keychain");
    path
}
