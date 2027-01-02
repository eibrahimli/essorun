//! Exercises the desktop state with the same socket the app uses.

// The daemon enables its test agent and workspaces only in debug builds.
#[cfg(not(all(target_os = "macos", debug_assertions)))]
fn main() {}

#[cfg(all(target_os = "macos", debug_assertions))]
use mac::main;

#[cfg(all(target_os = "macos", debug_assertions))]
mod mac {
    use essorun_client::Line;
    use essorun_core::{
        api::{
            JobResult, JobSettings, Moment, NewSession, Problem, ProjectSettings, Reply, Request,
            RunState, SessionState,
        },
        id::Id,
        permission::Permission,
        schedule::{Repeat, Schedule},
    };
    use essorun_desktop::{
        clock::Clock,
        conversation::Turn,
        daemon::{Daemon, Failure, Key},
        local::Local,
        memory::{DraftKey, JobDraftKey, JobForm, Memory},
        state::{AppState, Connection, Delivery, Operation},
        tabs::{Place, Tab},
    };
    use gpui_kit::{AppContext as _, Context, Entity, TestAppContext, TestDispatcher};
    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };
    use serde_json::json;
    use std::{
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        path::{Path, PathBuf},
        process::{Child, Command, ExitCode, ExitStatus, Stdio},
        sync::Arc,
        thread,
        time::{Duration, Instant},
    };

    const MESSAGE: &str = "ask Check the answer\nwait 15000";
    const TICK: Duration = Duration::from_millis(10);

    // One binary can start the real daemon and act as its connector.
    pub fn main() -> ExitCode {
        match std::env::args().nth(1).as_deref() {
            Some("--daemon") => {
                assert!(std::env::var_os("ESSORUN_TEST").is_some());
                assert!(std::env::var_os("ESSORUN_FOLDER").is_some());
                return essorun_daemon::run_until_stopped();
            }
            Some("--state") => essorun_fake_agent::run(),
            _ => {
                check();
                check_queue();
                check_jobs();
            }
        }
        ExitCode::SUCCESS
    }

    struct ChildDaemon(Child);

    impl ChildDaemon {
        fn start(data: &Path, agent: Option<&Path>) -> Self {
            let binary = std::env::current_exe().unwrap();
            let fake = agent.map_or_else(Vec::new, |state| {
                vec![binary.as_path(), Path::new("--state"), state]
            });
            let mut child = Command::new(&binary);
            if agent.is_none() {
                // Node is found first, but there are no connectors in this folder.
                let bin = data.join("bin");
                std::fs::create_dir(&bin).unwrap();
                std::fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(0o700)
                    .open(bin.join("node"))
                    .unwrap();
                let path = std::env::var_os("PATH").unwrap_or_default();
                let paths = std::iter::once(bin).chain(std::env::split_paths(&path));
                child.env("PATH", std::env::join_paths(paths).unwrap());
            }
            Self(
                child
                    .arg("--daemon")
                    .stdin(Stdio::null())
                    .env("ESSORUN_FOLDER", data)
                    .env(
                        "ESSORUN_TEST",
                        json!({
                            "plain_workspaces": true,
                            "agent": fake,
                            "limits": { "disk_percent": 0, "stop": 1000 },
                        })
                        .to_string(),
                    )
                    .spawn()
                    .unwrap(),
            )
        }

        fn stop(&mut self) -> Option<ExitStatus> {
            if let Some(status) = self.0.try_wait().unwrap() {
                return Some(status);
            }
            let _ = kill(Pid::from_raw(self.0.id().cast_signed()), Signal::SIGTERM);
            let until = Instant::now() + Duration::from_secs(2);
            while Instant::now() < until {
                if let Some(status) = self.0.try_wait().unwrap() {
                    return Some(status);
                }
                thread::sleep(TICK);
            }
            let _ = self.0.kill();
            let _ = self.0.wait();
            None
        }
    }

    impl Drop for ChildDaemon {
        fn drop(&mut self) {
            let _ = self.stop();
        }
    }

    fn git(project: &Path, args: &[&str]) {
        let output = Command::new("git")
            .current_dir(project)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    struct Folders {
        root: tempfile::TempDir,
        data: PathBuf,
        project: PathBuf,
        agent: PathBuf,
        socket: PathBuf,
    }

    impl Folders {
        fn new() -> Self {
            // Keep the Unix socket path below the macOS limit.
            let root = tempfile::tempdir_in("/tmp").unwrap();
            let data = root.path().join("data");
            let project = root.path().canonicalize().unwrap().join("project");
            let agent = root.path().join("agent");
            for path in [&data, &project, &agent] {
                std::fs::DirBuilder::new().mode(0o700).create(path).unwrap();
            }
            git(&project, &["init", "-q", "-b", "main"]);
            git(
                &project,
                &[
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.com",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "-qm",
                    "first",
                    "--allow-empty",
                ],
            );
            Self {
                socket: data.join("private/daemon.sock"),
                root,
                data,
                project,
                agent,
            }
        }
    }

    struct Desktop {
        cx: TestAppContext,
        state: Entity<AppState>,
        until: Instant,
    }

    impl Desktop {
        fn new(local: Arc<Local>) -> Self {
            let cx = TestAppContext::build(TestDispatcher::new(0), Some("real_daemon"));
            let state = cx.update(|cx| {
                cx.new(|cx| {
                    let clock = Clock::manual(Moment::now(), jiff::tz::TimeZone::UTC);
                    let connection: Connection = (Local::id(), Local::NAME.into(), local);
                    AppState::new(clock, Memory::default(), None, vec![connection], cx)
                })
            });
            Self {
                cx,
                state,
                until: Instant::now() + Duration::from_secs(20),
            }
        }

        fn change<R>(&self, change: impl FnOnce(&mut AppState, &mut Context<AppState>) -> R) -> R {
            self.cx.update(|cx| self.state.update(cx, change))
        }

        fn wait<R>(&self, what: &str, read: impl Fn(&AppState) -> Option<R>) -> R {
            let clock = self.cx.executor();
            loop {
                self.cx.run_until_parked();
                if let Some(value) = self.cx.read(|cx| read(self.state.read(cx))) {
                    return value;
                }
                assert!(Instant::now() < self.until, "Timed out waiting for {what}");
                thread::sleep(TICK);
                clock.advance_clock(TICK);
            }
        }

        fn wait_for(&self, what: &str, ready: impl Fn(&AppState) -> bool) {
            self.wait(what, |state| ready(state).then_some(()));
        }

        fn connect(&self, socket: &Path) {
            while !socket.exists() {
                assert!(
                    Instant::now() < self.until,
                    "Daemon did not open its socket"
                );
                thread::sleep(TICK);
            }
            self.change(|state, cx| state.try_again(&Local::id(), cx));
            self.wait_for("a connected Mac", |state| {
                state.machine(&Local::id()).unwrap().connected
            });
        }

        fn add_project(&self, local: &Local, folder: PathBuf) {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap();
            let added = runtime.block_on(async {
                tokio::time::timeout(
                    self.until.saturating_duration_since(Instant::now()),
                    local.request(Request::AddProject(ProjectSettings {
                        name: "example".into(),
                        folder,
                        main_branch: None,
                        copy: Vec::new(),
                        setup: None,
                        check: None,
                    })),
                )
                .await
                .expect("project request timed out")
            });
            assert_eq!(added, Ok(Reply::Done));
            self.wait_for("project news", |state| {
                state.projects().iter().any(|one| one.name == "example")
            });
        }

        fn start(&self, text: &str) -> Key {
            self.change(|state, cx| {
                let draft = state.new_tab(Place::Current, cx);
                state.start(
                    draft,
                    Local::id(),
                    NewSession {
                        permission: None,
                        id: Id::random(),
                        project: "example".into(),
                        agent: "codex".into(),
                        message: text.into(),
                        files: Vec::new(),
                        new_worktree: true,
                        settings: Default::default(),
                    },
                    cx,
                );
            });
            let key = self.wait("a session tab", |state| {
                match state.tabs().active_part().active() {
                    Tab::Session(key) => Some(key.clone()),
                    _ => None,
                }
            });
            self.change(|state, cx| state.read_history(key.clone(), cx));
            key
        }
    }

    /// Two messages wait. The older one is edited, so it goes last, and both
    /// arrive once.
    fn check_queue() {
        let place = Folders::new();
        let daemon = ChildDaemon::start(&place.data, Some(&place.agent));
        let local = Arc::new(Local::new(Line::new(place.socket.clone())).unwrap());
        let app = Desktop::new(local.clone());
        app.connect(&place.socket);
        app.add_project(&local, place.project.clone());

        // The question keeps the agent busy for as long as the test needs.
        let key = app.start("ask Go on");
        let question = app.wait("a question", |state| {
            let history = &state.conversation(&key)?.history;
            history.open_question().map(|one| one.number)
        });
        let rows = |state: &AppState| -> Vec<String> {
            let rows = state.queue_rows(&key).into_iter();
            rows.map(|row| row.message.text.clone()).collect()
        };
        for text in ["say First", "say Second"] {
            app.change(|state, cx| state.queue(key.clone(), text.into(), cx));
            app.wait_for("a waiting message", |state| {
                rows(state).last().is_some_and(|last| last == text)
            });
        }
        let draft = DraftKey::Session(key.clone());
        app.change(|state, cx| {
            let first = state.queue_rows(&key)[0].message.id.clone();
            state.take_back(key.clone(), &first, true, cx);
        });
        app.wait_for("the message in the box", |state| {
            state.draft(&draft) == "say First" && rows(state) == ["say Second"]
        });
        app.change(|state, cx| state.queue(key.clone(), "say First, changed".into(), cx));
        app.wait_for("the edited message at the end", |state| {
            state.draft(&draft).is_empty() && rows(state) == ["say Second", "say First, changed"]
        });

        app.change(|state, cx| state.answer(key.clone(), question, "yes".into(), cx));
        let all = ["ask Go on", "say Second", "say First, changed"];
        app.wait_for("all messages in the history", |state| {
            let Some(view) = state.conversation(&key) else {
                return false;
            };
            let users = view.history.turns.iter().filter_map(|turn| match turn {
                Turn::User { text, .. } => Some(text.as_str()),
                Turn::Agent(_) => None,
            });
            let info = &state.session(&key).unwrap().session.info;
            users.eq(all)
                && info.state == SessionState::Ready
                && info.queue.waiting == 0
                && state.queue_rows(&key).is_empty()
        });
        assert_eq!(essorun_fake_agent::messages(&place.agent), all);
        drop(daemon);
    }

    /// A job is added, runs once, is paused and removed. Its work stays.
    fn check_jobs() {
        let place = Folders::new();
        let daemon = ChildDaemon::start(&place.data, Some(&place.agent));
        let local = Arc::new(Local::new(Line::new(place.socket.clone())).unwrap());
        let app = Desktop::new(local.clone());
        app.connect(&place.socket);
        app.add_project(&local, place.project.clone());

        let text = "write report.txt done";
        let draft = app.change(|state, cx| {
            let key = JobDraftKey::New(state.new_job(None, Place::Current, cx));
            let form = JobForm {
                task: text.into(),
                ..JobForm::default()
            };
            state.set_job_form(&key, form.clone(), cx);
            let job = JobSettings {
                id: Id::random(),
                name: form.job_name(),
                project: "example".into(),
                agent: "codex".into(),
                message: form.task.clone(),
                settings: Default::default(),
                schedule: Schedule {
                    // No run starts by itself while the test goes on.
                    repeat: Repeat::Hours {
                        every: 24,
                        start: Moment(Moment::now().0 - 1000),
                    },
                    zone: "Europe/Berlin".into(),
                },
                result: JobResult::Commit,
                check: false,
                permission: Some(Permission::ApproveForMe),
            };
            state.save_job(key.clone(), Local::id(), job, cx);
            key
        });
        app.wait_for("the modes that the agents offer", |state| {
            let status = state.machine(&Local::id()).unwrap().status.as_ref();
            let codex = status.and_then(|all| all.agents.iter().find(|one| one.id == "codex"));
            codex.is_some_and(|codex| codex.permissions.contains(&Permission::FullAccess))
        });
        let job = app.wait("the new job", |state| {
            (state.job_draft(&draft).is_none()).then_some(())?;
            assert_eq!(state.tabs().active_part().active(), &Tab::Jobs);
            let key = state.chosen_job()?.clone();
            let saved = &state.job(&key)?.info.job;
            assert_eq!(saved.permission, Some(Permission::ApproveForMe));
            state.job(&key)?.info.next.map(|_| key)
        });

        app.change(|state, cx| state.run_job(job.clone(), cx));
        let run = app.wait("the finished run", |state| {
            let [run] = state.job_runs()?.rows else {
                return None;
            };
            assert_ne!(run.state, RunState::Failed, "{:?}", run.reason);
            (run.state == RunState::FinishedNotChecked && run.commit.is_some()).then(|| Key {
                machine: job.machine.clone(),
                id: run.id.clone(),
            })
        });
        app.wait_for("the answer to the click", |state| {
            state.operation(&Operation::RunJob(job.clone())) == Some(&Delivery::Sent)
                && state.memory().run_attempts.is_empty()
        });
        // This daemon does not say which runs were seen, so the app claims nothing.
        app.change(|state, cx| {
            assert!(state.needs_you().is_empty());
            state.choose_job(job.clone(), Some(run.id.clone()), cx);
            assert!(state.job(&job).unwrap().unseen.is_none());
        });
        assert_eq!(essorun_fake_agent::messages(&place.agent), [text]);

        app.change(|state, cx| state.pause_job(job.clone(), true, cx));
        app.wait_for("the paused job", |state| {
            let info = &state.job(&job).unwrap().info;
            info.paused && info.next.is_none()
        });
        app.change(|state, cx| {
            state.ask_remove_job(job.clone(), cx);
            state.remove_job(cx);
        });
        app.wait_for("the removal", |state| {
            let report = state.removal().and_then(|one| one.report.as_ref());
            state.job(&job).is_none() && report.is_some_and(|report| report.kept_here == 1)
        });
        app.wait_for("the session that stays", |state| {
            state
                .session(&run)
                .is_some_and(|row| row.session.info.workspace.join("report.txt").exists())
        });
        drop(daemon);
    }

    fn check() {
        let Folders {
            root: _root,
            data,
            project,
            agent,
            socket,
        } = Folders::new();
        let local = Arc::new(Local::new(Line::new(socket.clone())).unwrap());
        let app = Desktop::new(local.clone());
        app.wait_for("the absent daemon", |state| {
            state.machine(&Local::id()).unwrap().failure == Some(Failure::Offline)
        });
        let mut daemon = ChildDaemon::start(&data, Some(&agent));
        app.connect(&socket);

        app.add_project(&local, project);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();

        let key = app.start(MESSAGE);
        let question = app.wait("a permission question", |state| {
            state
                .conversation(&key)?
                .history
                .open_question()
                .map(|one| one.number)
        });
        app.change(|state, cx| state.answer(key.clone(), question, "yes".into(), cx));
        app.wait_for("permission answered and working", |state| {
            state.operation(&Operation::Answer(key.clone(), question)) == Some(&Delivery::Sent)
                && state
                    .session(&key)
                    .is_some_and(|row| row.session.info.state == SessionState::Working)
        });

        let working = app.wait("the working session", |state| {
            Some(state.session(&key)?.session.info.clone())
        });
        let path = working.workspace.join("review.txt");
        std::fs::write(&path, "hello\n").unwrap();
        let reply = runtime
            .block_on(local.request(Request::ChangedFiles {
                session: key.id.clone(),
            }))
            .unwrap();
        let Reply::ChangedFiles(files) = reply else {
            panic!("expected a review");
        };
        let file = files.iter().find(|f| f.path == "review.txt").unwrap();
        assert_eq!((file.added, file.removed), (1, 0));
        assert!(file.patch.as_deref().unwrap().contains("+hello"));
        std::fs::remove_file(path).unwrap();

        let delete = Operation::Delete(key.clone());
        app.change(|state, cx| {
            state.ask_delete(key.clone(), cx);
            state.delete_checked(key.clone(), working, None, cx);
        });
        app.wait_for("the busy refusal", |state| {
            state.operation(&delete) == Some(&Delivery::NotSent(Failure::Refused(Problem::Busy)))
        });
        app.change(|state, cx| state.stop(key.clone(), cx));
        app.wait_for("the agent stopped", |state| {
            state.session(&key).is_some_and(|row| {
                matches!(
                    row.session.info.state,
                    SessionState::Interrupted | SessionState::Ready
                )
            })
        });
        app.change(|state, cx| state.rename(key.clone(), "Renamed".into(), cx));
        let newest = app.wait("the full history and new name", |state| {
            let row = &state.session(&key)?.session.info;
            let history = &state.conversation(&key)?.history;
            (row.title == "Renamed"
                && history.newest() == row.newest
                && history
                    .last_rest()
                    .is_some_and(|rest| rest.number > question))
            .then_some(history.newest())
        });

        assert!(daemon.stop().is_some_and(|status| status.success()));
        app.wait_for("the closed line", |state| {
            !state.machine(&Local::id()).unwrap().connected
                && state
                    .conversation(&key)
                    .is_some_and(|view| view.failure.is_some())
        });
        let mut restarted = ChildDaemon::start(&data, None);
        app.connect(&socket);
        app.wait_for("the same history after restart", |state| {
            let Some(info) = state.session(&key).map(|row| &row.session.info) else {
                return false;
            };
            let Some(view) = state.conversation(&key) else {
                return false;
            };
            view.failure.is_none()
                && view.history.newest() == newest
                && info.newest == newest
                && info.title == "Renamed"
        });
        let after_restart = "say Check the reconnected history";
        app.change(|state, cx| state.say(key.clone(), after_restart.into(), cx));
        let reviewed = app.wait("full history through the restart", |state| {
            let info = &state.session(&key)?.session.info;
            let view = state.conversation(&key)?;
            let messages: Vec<_> = view
                .history
                .turns
                .iter()
                .filter_map(|turn| match turn {
                    Turn::User { text, .. } => Some(text.as_str()),
                    Turn::Agent(_) => None,
                })
                .collect();
            (view.failure.is_none()
                && view.history.newest() == info.newest
                && info.newest > newest
                && info.state == SessionState::Failed
                && info.title == "Renamed"
                && messages == [MESSAGE, after_restart]
                && view.history.turns.iter().any(|turn| {
                    matches!(turn, Turn::Agent(agent)
                    if agent.questions.iter().any(|asked| asked.number == question
                        && asked.answer.as_ref().and_then(Option::as_deref) == Some("yes")))
                }))
            .then(|| info.clone())
        });

        app.change(|state, cx| state.delete_checked(key.clone(), reviewed, None, cx));
        app.wait_for("deletion after stop", |state| {
            state.session(&key).is_none()
                && matches!(
                    state.operation(&delete),
                    Some(Delivery::Sent | Delivery::DeletedExceptAgentCopy)
                )
        });
        app.change(|state, cx| state.close_delete(cx));

        let failed = app.start("say Keep this message");
        let failure = |after| {
            app.wait("a connector failure", |state| {
                let problem = state.start_problem(&failed)?;
                assert_eq!(problem.command, Some("essorun connectors install"));
                (problem.entry > after
                    && state
                        .operation(&Operation::RetryStart(failed.clone(), problem.entry))
                        .is_none())
                .then_some(problem.entry)
            })
        };
        let mut entry = failure(0);
        for _ in 0..2 {
            app.change(|state, cx| state.retry_start(failed.clone(), entry, cx));
            entry = failure(entry);
        }
        assert_eq!(
            essorun_fake_agent::messages(&agent),
            ["ask Check the answer | wait 15000"]
        );
        assert!(restarted.stop().is_some_and(|status| status.success()));
    }
}
