//! `essorun daemon`: starts the daemon together with the machine, with systemd
//! on Linux and launchd on the Mac.

mod launchd;
mod systemd;

use std::{
    ffi::OsString,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use essorun_core::api::{Reply, Request};
use tokio::time::{Instant, sleep};

use crate::{
    arguments::DaemonCommand,
    commands::show_status,
    line::{Line, Result, Trouble, base_folder},
    screen,
};

/// What the service needs to know about this machine.
#[derive(Debug)]
struct Installation {
    /// The full path of `essorun-daemon`.
    program: PathBuf,
    /// The daemon finds nothing without these: a service does not read the
    /// settings of the user's shell. Node.js and the agents are often in a
    /// folder that only the shell knows.
    environment: Vec<(&'static str, String)>,
    /// For the error output, where the system has no journal.
    log: PathBuf,
}

/// Variables that are passed on when they are set. They say where things are.
const ALSO: [&str; 2] = ["ESSORUN_FOLDER", "CODEX_HOME"];

impl Installation {
    fn find() -> Result<Self> {
        let own = std::env::current_exe().map_err(Trouble::text)?;
        let program = own.with_file_name("essorun-daemon");
        if !program.is_file() {
            return Err(Trouble::text(format!(
                "the program essorun-daemon is missing. It must be in the same folder as essorun: \
                 {}",
                own.parent().unwrap_or(&own).display()
            )));
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut environment = vec![("PATH", lasting_path(&path))];
        for name in ALSO {
            if let Ok(value) = std::env::var(name) {
                environment.push((name, value));
            }
        }
        Ok(Self {
            program,
            environment,
            log: base_folder()?.join("daemon.log"),
        })
    }
}

/// The folders of `PATH` that will still be there tomorrow. Some tools make a
/// new folder for each terminal, which is only a link to the real one.
fn lasting_path(path: &OsString) -> String {
    let temporary = [
        std::env::temp_dir(),
        "/run".into(),
        "/tmp".into(),
        "/private".into(),
    ];
    let mut folders: Vec<String> = Vec::new();
    for folder in std::env::split_paths(path).filter(|folder| folder.is_absolute()) {
        let folder = if temporary.iter().any(|place| folder.starts_with(place)) {
            folder.canonicalize().unwrap_or(folder)
        } else {
            folder
        };
        let Some(folder) = folder.to_str().map(str::to_owned) else {
            continue;
        };
        if !folder.contains(char::is_control) && !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    folders.join(":")
}

/// One way to run programs in the background.
trait Service {
    /// The file that describes our service.
    fn file(&self) -> &Path;
    fn describe(&self, installation: &Installation) -> Result<String>;
    /// The commands for a service whose file was just written.
    fn after_install(&self) -> Vec<Vec<String>>;
    fn before_uninstall(&self) -> Vec<Vec<String>>;
    fn after_uninstall(&self) -> Vec<Vec<String>>;
    fn start(&self) -> Vec<Vec<String>>;
    fn stop(&self) -> Vec<Vec<String>>;
}

fn command(words: &[&str]) -> Vec<String> {
    words.iter().map(|&word| word.to_owned()).collect()
}

pub async fn run(command: DaemonCommand, line: &Line) -> Result<()> {
    let service = service()?;
    match command {
        DaemonCommand::Install => install(&*service, line).await,
        DaemonCommand::Uninstall => uninstall(&*service),
        DaemonCommand::Start => {
            needs_file(&*service)?;
            run_all(&service.start())?;
            wait_for_daemon(line).await
        }
        DaemonCommand::Stop => {
            needs_file(&*service)?;
            run_all(&service.stop())?;
            screen::line("Essorun is stopped. It starts again with: essorun daemon start");
            Ok(())
        }
        DaemonCommand::Status => {
            if !service.file().exists() {
                screen::line(
                    "Essorun is not set up to start by itself. Do that with: essorun daemon install",
                );
            }
            match line.ask(&Request::Status).await? {
                Reply::Status(status) => show_status(&status),
                _ => return Err(Trouble::text("the daemon gave a strange answer")),
            }
            Ok(())
        }
    }
}

fn service() -> Result<Box<dyn Service>> {
    let home = std::env::home_dir().ok_or_else(|| Trouble::text("there is no home folder"))?;
    Ok(if cfg!(target_os = "macos") {
        Box::new(launchd::Launchd::new(&home, own_number()?))
    } else {
        let settings = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let settings = settings.filter(|folder| folder.is_absolute());
        let settings = settings.unwrap_or_else(|| home.join(".config"));
        Box::new(systemd::Systemd::new(&settings))
    })
}

/// The number of the user, which launchd wants to know.
fn own_number() -> Result<u32> {
    let output = Command::new("/usr/bin/id").arg("-u").output();
    let output = output.map_err(Trouble::text)?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.trim()
        .parse()
        .map_err(|_| Trouble::text("this system does not say who you are"))
}

fn needs_file(service: &dyn Service) -> Result<()> {
    if service.file().exists() {
        return Ok(());
    }
    Err(Trouble::text(
        "Essorun is not set up on this machine. Do that with: essorun daemon install",
    ))
}

/// Writes the file. Nothing is started yet.
fn write(service: &dyn Service, installation: &Installation) -> Result<()> {
    let file = service.file();
    let text = service.describe(installation)?;
    let written = file
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(file, text));
    written
        .map_err(|error| Trouble::text(format!("{} could not be written: {error}", file.display())))
}

async fn install(service: &dyn Service, line: &Line) -> Result<()> {
    let installation = Installation::find()?;
    // The Mac writes the log into it before the daemon can make it.
    let base = base_folder()?;
    let mut make = std::fs::DirBuilder::new();
    let made = make.recursive(true).mode(0o700).create(&base);
    made.map_err(|error| Trouble::text(format!("{}: {error}", base.display())))?;
    write(service, &installation)?;
    run_all(&service.after_install())?;
    if cfg!(target_os = "linux") {
        stay_after_logout();
    }
    wait_for_daemon(line).await
}

/// Without this, Linux ends all programs of a user who logs out.
fn stay_after_logout() {
    if run_one(&command(&["loginctl", "enable-linger"])).is_err() {
        screen::line(
            "! Essorun ends when you log out, because this system did not allow more. Change that \
             with: sudo loginctl enable-linger \"$USER\"",
        );
    }
}

fn uninstall(service: &dyn Service) -> Result<()> {
    needs_file(service)?;
    run_all(&service.before_uninstall())?;
    std::fs::remove_file(service.file()).map_err(Trouble::text)?;
    run_all(&service.after_uninstall())?;
    screen::line("Essorun does not start by itself any more. Your sessions stay on this machine.");
    Ok(())
}

fn run_all(commands: &[Vec<String>]) -> Result<()> {
    commands.iter().try_for_each(|command| run_one(command))
}

fn run_one(command: &[String]) -> Result<()> {
    let Some((program, args)) = command.split_first() else {
        return Ok(());
    };
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output();
    let output = output
        .map_err(|error| Trouble::text(format!("{program} could not be started: {error}")))?;
    if output.status.success() {
        return Ok(());
    }
    let reason = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    Err(Trouble::text(format!(
        "\"{}\" did not work: {reason}",
        command.join(" ")
    )))
}

fn patience() -> Duration {
    // The tests have no daemon that could answer.
    #[cfg(debug_assertions)]
    if let Ok(seconds) = std::env::var("ESSORUN_START_PATIENCE") {
        return Duration::from_secs(seconds.parse().unwrap_or(0));
    }
    Duration::from_secs(15)
}

async fn wait_for_daemon(line: &Line) -> Result<()> {
    let end = Instant::now() + patience();
    loop {
        match line.ask(&Request::Status).await {
            Ok(Reply::Status(status)) => {
                show_status(&status);
                return Ok(());
            }
            Err(Trouble::NotRunning | Trouble::Ended) if Instant::now() < end => {
                sleep(Duration::from_millis(200)).await;
            }
            Err(Trouble::NotRunning | Trouble::Ended) => {
                let look = if cfg!(target_os = "macos") {
                    "look into the file daemon.log in the folder of Essorun"
                } else {
                    "journalctl --user --unit essorun"
                };
                return Err(Trouble::text(format!(
                    "Essorun was started, but it does not answer. To see why: {look}"
                )));
            }
            Ok(_) => return Err(Trouble::text("the daemon gave a strange answer")),
            Err(trouble) => return Err(trouble),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_keeps_only_folders_that_last() {
        let home = tempfile::tempdir().unwrap();
        let real = home.path().canonicalize().unwrap().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = home.path().join("only-for-this-terminal");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let path = format!("{}:/usr/bin:bin:.:/usr/bin", link.display());
        let expected = format!("{}:/usr/bin", real.display());
        assert_eq!(lasting_path(&path.into()), expected);
    }
}
