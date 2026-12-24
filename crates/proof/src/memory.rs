//! Measures how much memory sessions use, while the agents answer and while
//! they wait. This works only on Linux.

mod reading;

use std::{
    fmt::Write,
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    pin::pin,
    process::Command,
    time::Duration,
};

use essorun_agent::{
    Agent, AgentCommand, AgentEvent, AgentKind, Installed, SessionLimits, StartOptions, TurnEnd,
};
use serde::Serialize;
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::mpsc::{UnboundedReceiver, error::TryRecvError},
    task::JoinSet,
    time::{Instant, sleep},
};

use self::reading::{Group, Memory};
use crate::Result;

/// The shortest pause between two looks while the agents answer.
const PAUSE: Duration = Duration::from_millis(250);
/// A look can take a tenth of a second for each agent, and it slows the agent
/// down. So the pause is also at least this many times as long as the look.
const PAUSE_FOR_LOOK: u32 = 4;
const LONGEST_ANSWER: Duration = Duration::from_secs(180);
/// With this many sessions, half of the memory of the machine must stay free.
const SESSIONS_THAT_MUST_FIT: usize = 3;

#[derive(clap::Args)]
pub struct Options {
    /// codex or claude-code
    #[arg(long, value_parser = crate::agent, required_unless_present = "idle_only")]
    agent: Option<AgentKind>,
    /// How many sessions run at the same time, such as 1,3 for two measurements.
    #[arg(long, value_delimiter = ',', default_value = "1,3",
        value_parser = clap::value_parser!(u8).range(1..=20))]
    sessions: Vec<u8>,
    /// Choose a setting that the agent offers, such as model=small.
    #[arg(long = "set", value_name = "SETTING=VALUE")]
    settings: Vec<String>,
    /// How long the agents rest after the answer, before the idle measurement.
    /// Codex still gives memory back after ten seconds, so take a long time.
    #[arg(long, value_name = "SECONDS", default_value_t = 60)]
    rest: u64,
    /// Also write the numbers to this file.
    #[arg(long, value_name = "FILE")]
    json: Option<PathBuf>,
    /// Measure only this program, without any agent.
    #[arg(long, conflicts_with_all = ["agent", "sessions", "settings", "rest"])]
    idle_only: bool,
}

/// All numbers, as they are written to the file.
#[derive(Serialize)]
struct Report {
    agent: Option<AgentKind>,
    debug_build: bool,
    machine_kb: u64,
    measurements: Vec<Measurement>,
}

#[derive(Debug, Serialize)]
struct Measurement {
    sessions: usize,
    idle: Memory,
    /// The moment with the highest total.
    highest: Memory,
    /// How often we looked.
    looks: usize,
    /// The most programs that could not be read in one look.
    unknown: usize,
    /// Programs that were still there after everything was stopped.
    left_running: usize,
}

impl Measurement {
    fn new(memory: Memory) -> Self {
        Self {
            sessions: 0,
            idle: memory,
            highest: memory,
            looks: 1,
            unknown: memory.total.unknown,
            left_running: 0,
        }
    }

    /// The newest look is also the idle one, so the last one stays.
    fn add(&mut self, memory: Memory) {
        self.idle = memory;
        if memory.total.needed_kb() > self.highest.total.needed_kb() {
            self.highest = memory;
        }
        self.looks += 1;
        self.unknown = self.unknown.max(memory.total.unknown);
    }

    /// Everything that is wrong, in words for the user.
    fn problems(&self, machine_kb: u64) -> Vec<String> {
        let mut problems = Vec::new();
        if self.sessions <= SESSIONS_THAT_MUST_FIT
            && self.highest.total.needed_kb() > machine_kb / 2
        {
            problems.push("This is more than half of the memory of this machine.".into());
        }
        if self.unknown > 0 {
            problems.push(format!(
                "Up to {} programs could not be read. The real numbers are higher.",
                self.unknown
            ));
        }
        if self.left_running > 0 {
            problems.push(format!(
                "{} programs were still running after the stop.",
                self.left_running
            ));
        }
        problems
    }
}

/// What every session does.
#[derive(Clone)]
struct Plan {
    kind: AgentKind,
    command: AgentCommand,
    settings: Vec<(String, String)>,
    message: String,
    rest: Duration,
    state: PathBuf,
}

pub async fn run(installed: &Installed, options: Options) -> Result<bool> {
    if !cfg!(target_os = "linux") {
        return Err("this measurement works only on Linux".into());
    }
    let mut report = Report {
        agent: options.agent,
        debug_build: cfg!(debug_assertions),
        machine_kb: reading::machine_kb().ok_or("the memory of this machine is unknown")?,
        measurements: Vec::new(),
    };
    println!("Memory of this machine: {}", mb(report.machine_kb));
    if report.debug_build {
        println!("This is a debug build. A release build of Essorun itself needs less.");
    }
    let Some(kind) = options.agent else {
        let own = Measurement::new(look(&mut []));
        println!("\nEssorun without an agent: {}", cell(own.idle.own));
        println!("The goal for the daemon is less than 50 MB.");
        let known = own.unknown == 0;
        report.measurements.push(own);
        save(&report, options.json.as_deref())?;
        return Ok(known);
    };
    let settings = options.settings.iter().map(|setting| {
        let (name, value) = setting.split_once('=')?;
        Some((name.to_owned(), value.to_owned()))
    });
    let plan = Plan {
        kind,
        command: installed.command(kind)?,
        settings: settings
            .collect::<Option<_>>()
            .ok_or("write a setting as name=value")?,
        message: "Answer with the word ready. Do not use any tool.".into(),
        rest: Duration::from_secs(options.rest),
        state: PathBuf::new(),
    };
    let home = std::env::home_dir().ok_or("the home folder is unknown")?;
    let plan = Plan {
        state: crate::state(&home)?,
        ..plan
    };
    let mut interrupted = pin!(interrupted()?);
    let mut good = true;
    for sessions in options.sessions {
        let measurement = measure(&plan, sessions.into(), &home, interrupted.as_mut()).await?;
        print!("\n{}", table(kind.name(), &measurement, report.machine_kb));
        good &= measurement.problems(report.machine_kb).is_empty();
        report.measurements.push(measurement);
        save(&report, options.json.as_deref())?;
    }
    Ok(good)
}

/// Waits for Ctrl+C, or for the end of the terminal or the machine. It listens
/// from the start, so nothing is missed between two measurements.
fn interrupted() -> Result<impl Future<Output = ()>> {
    let mut key = signal(SignalKind::interrupt())?;
    let mut end = signal(SignalKind::terminate())?;
    let mut closed = signal(SignalKind::hangup())?;
    Ok(async move {
        tokio::select! {
            _ = key.recv() => {}
            _ = end.recv() => {}
            _ = closed.recv() => {}
        }
    })
}

fn save(report: &Report, file: Option<&Path>) -> Result<()> {
    if let Some(file) = file {
        fs::write(file, serde_json::to_string_pretty(report)? + "\n")?;
    }
    Ok(())
}

struct Session {
    agent: Agent,
    events: UnboundedReceiver<AgentEvent>,
    notice: Option<String>,
    answered: bool,
}

/// Runs the sessions and measures them. At the end, and also after an error or
/// when `interrupted` is ready, all agents are stopped and the folder is removed.
async fn measure(
    plan: &Plan,
    sessions: usize,
    home: &Path,
    interrupted: impl Future<Output = ()>,
) -> Result<Measurement> {
    let folder = Folder::new(home)?;
    let mut starting = JoinSet::new();
    let mut started = Vec::new();
    let result = tokio::select! {
        result = work(plan, sessions, &folder, &mut starting, &mut started) => result,
        () = interrupted => Err("interrupted, and all agents were told to stop".into()),
    };
    // Agents that are not ready yet are killed when their task is dropped.
    starting.shutdown().await;
    let mut stopping = JoinSet::new();
    for session in started {
        stopping.spawn(session.agent.stop());
    }
    let reports = stopping.join_all().await;
    let left_running = reports.iter().map(|one| one.left_running.len()).sum();
    match result {
        Ok(measurement) => Ok(Measurement {
            sessions,
            left_running,
            ..measurement
        }),
        Err(error) if left_running > 0 => {
            Err(format!("{error}. {left_running} programs are still running").into())
        }
        Err(error) => Err(error),
    }
}

async fn work(
    plan: &Plan,
    count: usize,
    folder: &Folder,
    starting: &mut JoinSet<essorun_agent::Result<Session>>,
    sessions: &mut Vec<Session>,
) -> Result<Measurement> {
    for number in 1..=count {
        let limits = folder.project(number)?;
        starting.spawn(start(plan.clone(), limits));
    }
    while let Some(session) = starting.join_next().await {
        sessions.push(session??);
    }
    let mut measurement = Measurement::new(look(sessions));
    for session in sessions.iter() {
        session.agent.send(&plan.message).await?;
    }
    let end = Instant::now() + LONGEST_ANSWER;
    let mut pause = PAUSE;
    while !sessions.iter().all(|session| session.answered) {
        if Instant::now() > end {
            return Err("an agent did not answer in time".into());
        }
        sleep(pause).await;
        let begin = Instant::now();
        measurement.add(look(sessions));
        for session in sessions.iter_mut() {
            session.read_events()?;
        }
        pause = PAUSE.max(begin.elapsed() * PAUSE_FOR_LOOK);
    }
    sleep(plan.rest).await;
    measurement.add(look(sessions));
    for session in sessions {
        session.read_events()?;
    }
    Ok(measurement)
}

async fn start(plan: Plan, limits: SessionLimits) -> essorun_agent::Result<Session> {
    let options = StartOptions {
        kind: plan.kind,
        limits,
        state: plan.state.clone(),
        rules: None,
    };
    let (mut agent, events) = Agent::start(&plan.command, options).await?;
    agent.open().await?;
    for (name, value) in &plan.settings {
        agent.set(name, value).await?;
    }
    Ok(Session {
        agent,
        events,
        notice: None,
        answered: false,
    })
}

impl Session {
    /// Reads what came since the last time, without waiting.
    fn read_events(&mut self) -> Result<()> {
        loop {
            match self.events.try_recv() {
                Ok(AgentEvent::Notice(notice)) => self.notice = Some(notice),
                Ok(AgentEvent::TurnEnded(TurnEnd::Done)) => self.answered = true,
                Ok(AgentEvent::TurnEnded(_)) => {
                    let reason = self.notice.take().unwrap_or("no reason given".into());
                    return Err(format!("an agent did not finish its answer: {reason}").into());
                }
                Ok(AgentEvent::Gone) | Err(TryRecvError::Disconnected) => {
                    return Err("an agent stopped by itself".into());
                }
                // A question for permission gets a "no" when it is dropped.
                Ok(_) => {}
                Err(TryRecvError::Empty) => return Ok(()),
            }
        }
    }
}

/// Measures everything once.
fn look(sessions: &mut [Session]) -> Memory {
    let families: Vec<(i32, Vec<i32>)> = sessions
        .iter_mut()
        .map(|session| (session.agent.pid(), session.agent.programs()))
        .collect();
    Memory::add_up(std::process::id().cast_signed(), &families, reading::read)
}

/// A new folder for the test projects. It is removed when this is dropped.
struct Folder(PathBuf);

impl Folder {
    fn new(home: &Path) -> Result<Self> {
        let folder = home.join(format!("essorun-memory-test-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&folder)?;
        Ok(Self(folder))
    }

    /// Makes a small Git project and a folder for temporary files.
    fn project(&self, number: usize) -> Result<SessionLimits> {
        let workspace = self.0.join(format!("project-{number}"));
        let temp = self.0.join(format!("temp-{number}"));
        fs::create_dir(&workspace)?;
        fs::create_dir(&temp)?;
        let hidden = self.0.join(format!("hidden-{number}"));
        fs::create_dir(&hidden)?;
        fs::write(workspace.join("README.md"), "# A small test project\n")?;
        git(&workspace, &["init", "--quiet"])?;
        git(&workspace, &["add", "."])?;
        git(&workspace, &["commit", "--quiet", "--message", "Start"])?;
        Ok(SessionLimits {
            workspace,
            temp,
            read_only: Vec::new(),
            hidden: vec![hidden],
        })
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        // A killed agent may need a moment until it writes nothing any more.
        for _ in 0..20 {
            if fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        eprintln!("Warning: the test folder in your home folder could not be removed.");
    }
}

/// Runs git without the settings of the user, who may sign every commit.
fn git(folder: &Path, args: &[&str]) -> Result<()> {
    let status = Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .current_dir(folder)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()?;
    if !status.success() {
        return Err("git could not make the test project".into());
    }
    Ok(())
}

fn table(name: &str, measurement: &Measurement, machine_kb: u64) -> String {
    let Measurement { idle, highest, .. } = measurement;
    let share = |group: Group| format!("{:.1} %", group.kb as f64 * 100.0 / machine_kb as f64);
    let mut rows = vec![
        ("", "Idle".into(), "Highest".into()),
        ("Essorun", cell(idle.own), cell(highest.own)),
        ("Connector", cell(idle.connector), cell(highest.connector)),
        ("Agent", cell(idle.agent), cell(highest.agent)),
        ("Total", cell(idle.total), cell(highest.total)),
        ("Share", share(idle.total), share(highest.total)),
    ];
    if idle.total.swap_kb + highest.total.swap_kb > 0 {
        let [idle, highest] = [idle, highest].map(|memory| mb(memory.total.swap_kb));
        rows.push(("Moved to disk", idle, highest));
    }
    let mut text = format!(
        "{name}, sessions: {}, looks: {}\n",
        measurement.sessions, measurement.looks
    );
    for (label, idle, highest) in rows {
        // Writing to a text cannot fail.
        let _ = writeln!(text, "{label:<14}{idle:>18}{highest:>18}");
    }
    for problem in measurement.problems(machine_kb) {
        let _ = writeln!(text, "Problem: {problem}");
    }
    text
}

/// The memory of a group. What we could not read is never shown as zero.
fn cell(group: Group) -> String {
    match group.unknown {
        _ if group.programs == 0 => "no program".into(),
        0 => mb(group.kb),
        all if all == group.programs => "unknown".into(),
        _ => format!("over {}", mb(group.kb)),
    }
}

fn mb(kb: u64) -> String {
    format!("{:.1} MB", kb as f64 / 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(programs: usize, unknown: usize, kb: u64) -> Group {
        Group {
            programs,
            unknown,
            kb,
            swap_kb: 0,
        }
    }

    fn memory(agent: Group) -> Memory {
        Memory {
            own: group(1, 0, 5 * 1024),
            connector: group(1, 0, 50 * 1024),
            agent,
            total: group(2 + agent.programs, agent.unknown, 55 * 1024 + agent.kb),
        }
    }

    #[test]
    fn the_table_shows_three_groups_and_the_share() {
        let mut measurement = Measurement::new(memory(group(2, 0, 145 * 1024)));
        measurement.add(memory(group(1, 0, 45 * 1024)));
        measurement.sessions = 1;
        let expected = "\
Codex, sessions: 1, looks: 2
                            Idle           Highest
Essorun                   5.0 MB            5.0 MB
Connector                50.0 MB           50.0 MB
Agent                    45.0 MB          145.0 MB
Total                   100.0 MB          200.0 MB
Share                     10.0 %            20.0 %
";
        assert_eq!(table("Codex", &measurement, 1000 * 1024), expected);
    }

    #[test]
    fn what_could_not_be_read_is_never_zero() {
        assert_eq!(cell(group(2, 2, 0)), "unknown");
        assert_eq!(cell(group(2, 1, 1024)), "over 1.0 MB");
        assert_eq!(cell(group(0, 0, 0)), "no program");
        let mut measurement = Measurement::new(memory(group(1, 1, 0)));
        measurement.add(memory(group(1, 0, 1024)));
        let problems = measurement.problems(u64::MAX);
        assert_eq!(problems.len(), 1, "an earlier look counts: {problems:?}");
    }

    #[test]
    fn three_sessions_must_leave_half_of_the_memory_free() {
        let mut measurement = Measurement::new(memory(group(1, 0, 45 * 1024)));
        for (sessions, machine_mb, good) in [
            (3, 200, true),
            (3, 199, false),
            (1, 199, false),
            (4, 199, true),
        ] {
            measurement.sessions = sessions;
            let problems = measurement.problems(machine_mb * 1024);
            assert_eq!(problems.is_empty(), good, "{sessions} and {machine_mb}");
        }
        measurement.left_running = 1;
        assert_eq!(measurement.problems(u64::MAX).len(), 1);
    }

    /// The whole way, with the fake agent.
    #[cfg(target_os = "linux")]
    mod with_the_fake_agent {
        use std::future::pending;

        use essorun_agent::process;

        use super::*;

        struct Place {
            state: tempfile::TempDir,
            home: tempfile::TempDir,
        }

        impl Place {
            fn new() -> Self {
                Self {
                    state: tempfile::tempdir().unwrap(),
                    home: tempfile::tempdir().unwrap(),
                }
            }

            fn plan(&self, message: &str) -> Plan {
                Plan {
                    kind: AgentKind::Codex,
                    command: AgentCommand {
                        program: essorun_fake_agent::path(),
                        args: vec!["--state".into(), self.state.path().into()],
                        env: Vec::new(),
                    },
                    settings: vec![("model".into(), "large".into())],
                    message: message.into(),
                    rest: Duration::from_millis(100),
                    state: self.state.path().join("agent"),
                }
            }

            /// Every program that works in our folder or was started with it.
            fn running(&self) -> usize {
                let state = self.state.path().to_str().unwrap();
                let ours = |pid: i32| {
                    let read = |name| fs::read(format!("/proc/{pid}/{name}")).unwrap_or_default();
                    let folder = fs::read_link(format!("/proc/{pid}/cwd")).unwrap_or_default();
                    String::from_utf8_lossy(&read("cmdline")).contains(state)
                        || folder.starts_with(self.home.path())
                };
                let all = process::list();
                all.iter().filter(|process| ours(process.pid)).count()
            }

            async fn assert_clean(&self) {
                assert_eq!(fs::read_dir(self.home.path()).unwrap().count(), 0);
                // A killed program needs a moment to end.
                for _ in 0..40 {
                    if self.running() == 0 {
                        return;
                    }
                    sleep(Duration::from_millis(50)).await;
                }
                panic!("something is still running");
            }
        }

        #[tokio::test]
        async fn sessions_are_measured_and_stopped() {
            let place = Place::new();
            let plan = place.plan("leave 60\nwait 600\nsay ready");
            let measurement = measure(&plan, 2, place.home.path(), pending()).await;
            let measurement = measurement.unwrap();
            assert_eq!(measurement.sessions, 2);
            assert!(measurement.looks >= 4, "{measurement:?}");
            for memory in [measurement.idle, measurement.highest] {
                assert_eq!(memory.own.programs, 1);
                assert_eq!(memory.connector.programs, 2);
                assert_eq!(memory.agent.programs, 2, "the programs that it left");
                assert!(memory.own.kb > 0 && memory.connector.kb > 0 && memory.agent.kb > 0);
            }
            assert_eq!((measurement.unknown, measurement.left_running), (0, 0));
            let messages = essorun_fake_agent::messages(place.state.path());
            assert_eq!(messages.len(), 2);
            place.assert_clean().await;
        }

        #[tokio::test]
        async fn an_error_stops_every_agent() {
            let place = Place::new();
            for (message, expected) in [
                ("leave 60\ncrash", "stopped by itself"),
                ("fail too busy", "too busy"),
            ] {
                let plan = place.plan(message);
                let result = measure(&plan, 2, place.home.path(), pending()).await;
                let error = result.unwrap_err().to_string();
                assert!(error.contains(expected), "{error}");
                place.assert_clean().await;
            }
            let mut plan = place.plan("say ready");
            plan.command.args.push("--signed-out".into());
            let result = measure(&plan, 2, place.home.path(), pending()).await;
            assert!(result.unwrap_err().to_string().contains("not signed in"));
            place.assert_clean().await;
        }

        #[tokio::test]
        async fn ctrl_c_stops_every_agent_at_any_time() {
            let place = Place::new();
            let plan = place.plan("leave 60\nwait 60000");
            for time in [0, 5, 20, 1000] {
                let interrupted = sleep(Duration::from_millis(time));
                let result = measure(&plan, 2, place.home.path(), interrupted).await;
                let error = result.unwrap_err().to_string();
                assert!(error.contains("interrupted"), "{error}");
                place.assert_clean().await;
            }
        }
    }
}
