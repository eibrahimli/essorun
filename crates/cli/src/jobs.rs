//! The commands for jobs, which start agents by themselves.

use essorun_core::{
    api::{
        JobInfo, JobRemoval, JobResult, JobSettings, Moment, Problem, Reply, Request, RunInfo,
        RunState,
    },
    id::Id,
    permission::Permission,
    schedule::{Clock, Day, Repeat, Schedule, shown},
};

use crate::{
    arguments::{JobCommand, When},
    clean,
    commands::{Tool, can_confirm, confirm, strange},
    line::{Result, Trouble},
    permission, screen,
};

/// Time zones of this name mean that the machine does not know its own.
const NO_ZONE: &str = "Etc/Unknown";
const LONGEST_NAME: usize = 32;
/// So many runs are asked for at once.
const PAGE: u32 = 200;

impl Tool {
    pub async fn schedule(&self, new: crate::arguments::Schedule) -> Result<()> {
        let zone = match new.when.zone.clone() {
            Some(zone) => zone,
            None => home_zone()?,
        };
        let job = JobSettings {
            id: Id::random(),
            name: new.name.unwrap_or_else(|| name_from(&new.message)),
            project: new.project,
            agent: new.agent,
            message: new.message,
            settings: new.set.into_iter().collect(),
            schedule: Schedule {
                repeat: repeat(new.when, Moment::now())?,
                zone,
            },
            result: if new.pull_request {
                JobResult::PullRequest
            } else {
                JobResult::Commit
            },
            check: new.check,
            permission: new.permission,
        };
        permission::agree_for_job(job.mode(), new.anyway, self.json)?;
        let name = job.name.clone();
        let reply = match self.line.ask(&Request::AddJob(job)).await {
            Err(Trouble::Problem(Problem::Exists { what, name })) if what == "job" => {
                return Err(Trouble::text(format!(
                    "there is already a job with the name \"{name}\". Choose another one with \
                     --name"
                )));
            }
            reply => reply?,
        };
        if self.json {
            screen::json(&reply);
            return Ok(());
        }
        let Reply::Job(job) = reply else {
            return Err(strange());
        };
        screen::line(&format!(
            "The job \"{name}\" is added. It runs {}.\nSee it with: {} jobs",
            next(&job),
            self.line.invocation()
        ));
        Ok(())
    }

    async fn all_jobs(&self) -> Result<Vec<JobInfo>> {
        match self.line.ask(&Request::Jobs).await? {
            Reply::Jobs(jobs) => Ok(jobs),
            _ => Err(strange()),
        }
    }

    pub async fn jobs(&self) -> Result<()> {
        let jobs = self.all_jobs().await?;
        if self.json {
            screen::json(&Reply::Jobs(jobs));
            return Ok(());
        }
        if jobs.is_empty() {
            screen::line(&format!(
                "There are no jobs. Add one with: {} schedule --project <name> --agent codex \
                 --daily --time 07:15 \"...\"",
                self.line.invocation()
            ));
        }
        jobs.iter().for_each(show_job);
        Ok(())
    }

    /// Finds a job by its name, or by the first letters of its id.
    async fn find_job(&self, name: &str) -> Result<JobInfo> {
        self.matching_job(name)
            .await?
            .ok_or_else(|| self.no_job(name))
    }

    async fn matching_job(&self, name: &str) -> Result<Option<JobInfo>> {
        let mut jobs = self.all_jobs().await?;
        let by_name = jobs.iter().position(|one| one.job.name == name);
        let mut by_id = (0..jobs.len()).filter(|&one| {
            let id = jobs[one].job.id.as_str();
            name.len() >= 4 && id.starts_with(name)
        });
        let found = by_name.or_else(|| by_id.next().filter(|_| by_id.next().is_none()));
        Ok(found.map(|found| jobs.swap_remove(found)))
    }

    /// All runs of a job, the newest one first.
    async fn all_runs(&self, job: &Id) -> Result<Vec<RunInfo>> {
        let mut all: Vec<RunInfo> = Vec::new();
        loop {
            let request = Request::Runs {
                job: job.clone(),
                before: all.last().map(|run| run.id.clone()),
                most: PAGE,
            };
            let Reply::Runs(runs) = self.line.ask(&request).await? else {
                return Err(strange());
            };
            if runs.is_empty() {
                return Ok(all);
            }
            all.extend(runs);
        }
    }

    pub async fn runs(&self, job: &str) -> Result<()> {
        let info = self.find_job(job).await?;
        let all = self.all_runs(&info.job.id).await?;
        if self.json {
            screen::json(&Reply::Runs(all));
            return Ok(());
        }
        if all.is_empty() {
            screen::line(&format!("The job \"{}\" did not run yet.", info.job.name));
        }
        for run in &all {
            show_run(&info.job, run);
        }
        Ok(())
    }

    pub async fn job(&self, command: JobCommand) -> Result<()> {
        match command {
            JobCommand::Run { job } => {
                let job = self.find_job(&job).await?.job.id;
                let id = Id::random();
                let request = Request::RunJob {
                    id: id.clone(),
                    job,
                };
                let short = id.short();
                let done = format!(
                    "The run {short} has started. See it with: {} open {short}",
                    self.line.invocation()
                );
                self.simply(request, &done).await
            }
            JobCommand::Change {
                job,
                permission,
                anyway,
            } => self.change_mode(&job, permission, anyway).await,
            JobCommand::Pause { job } => self.pause(&job, true).await,
            JobCommand::Resume { job } => self.pause(&job, false).await,
            JobCommand::Remove {
                job,
                delete_here,
                delete_on_github,
                anyway,
            } => {
                self.remove_job(&job, delete_here, delete_on_github, anyway)
                    .await
            }
            JobCommand::Retry { job, run } => self.retry(&job, run.as_deref()).await,
        }
    }

    async fn remove_job(
        &self,
        name: &str,
        mut delete_here: bool,
        mut delete_pushed: bool,
        anyway: bool,
    ) -> Result<()> {
        let info = self.find_job(name).await?;
        let job = info.job.id;
        let interactive = !self.json && can_confirm();
        if interactive && !anyway && (!delete_here || !delete_pushed) {
            let runs = self.all_runs(&job).await?;
            if !delete_here && runs.iter().any(|run| run.session.is_some()) {
                delete_here = confirm(
                    "Delete the job's sessions, workspaces and branches on this machine? [y/N] ",
                );
            }
            if !delete_pushed && runs.iter().any(|run| run.pushed && run.session.is_some()) {
                delete_pushed =
                    confirm("Delete the branches Essorun pushed to GitHub for this job? [y/N] ");
            }
        }
        let mut agreed = Vec::new();
        let reply = loop {
            let remove = Request::RemoveJob {
                job: job.clone(),
                delete_here,
                delete_pushed,
                anyway,
                agreed,
            };
            match self.line.ask(&remove).await {
                Err(Trouble::Problem(Problem::JobRemovalWarning { warnings })) => {
                    if !interactive || anyway {
                        return Err(Trouble::text(format!(
                            "{}\nThe job stays. To remove it anyway, repeat the command with --anyway.",
                            warnings.join("\n")
                        )));
                    }
                    screen::line(&warnings.join("\n"));
                    if !confirm("Remove it anyway? [y/N] ") {
                        return Err(Trouble::text("The job stays. Nothing was deleted."));
                    }
                    agreed = warnings;
                }
                reply => break reply,
            }
        };
        if let Err(Trouble::Problem(Problem::JobRemovalIncomplete { removal, .. })) = &reply
            && !self.json
        {
            show_removal(removal, delete_here, delete_pushed);
        }
        let reply = reply?;
        let Reply::JobRemoved(removal) = &reply else {
            return Err(strange());
        };
        if self.json {
            screen::json(&reply);
        } else {
            screen::line(&format!(
                "The job \"{}\" is removed and never runs again.",
                info.job.name
            ));
            show_removal(removal, delete_here, delete_pushed);
        }
        Ok(())
    }

    async fn change_mode(&self, job: &str, permission: Permission, anyway: bool) -> Result<()> {
        let mut job = self.find_job(job).await?.job;
        job.permission = Some(permission);
        permission::agree_for_job(permission, anyway, self.json)?;
        let reply = self.line.ask(&Request::ChangeJob(job)).await?;
        if self.json {
            screen::json(&reply);
            return Ok(());
        }
        let Reply::Job(info) = reply else {
            return Err(strange());
        };
        screen::line(&format!(
            "The permission mode of the job \"{}\" is now {}. It counts from its next run on.",
            info.job.name,
            permission::shown(info.job.mode())
        ));
        Ok(())
    }

    async fn pause(&self, job: &str, paused: bool) -> Result<()> {
        let info = self.find_job(job).await?;
        let request = Request::PauseJob {
            job: info.job.id,
            paused,
        };
        let reply = self.line.ask(&request).await?;
        if self.json {
            screen::json(&reply);
            return Ok(());
        }
        let Reply::Job(job) = reply else {
            return Err(strange());
        };
        let name = &job.job.name;
        screen::line(&if paused {
            format!(
                "The job \"{name}\" is paused. It starts no new runs until: {} job resume {}",
                self.line.invocation(),
                quoted(name)
            )
        } else {
            format!("The job \"{name}\" goes on. It runs {}.", next(&job))
        });
        Ok(())
    }

    /// The failed last step of a run is done again. `name` is a job, or a run whose
    /// job may be gone.
    async fn retry(&self, name: &str, run: Option<&str>) -> Result<()> {
        let found = match (self.matching_job(name).await?, run) {
            (Some(info), None) => {
                let runs = self.all_runs(&info.job.id).await?.into_iter();
                let mut runs = runs.filter(|run| run.state != RunState::Skipped);
                runs.next().map(|run| run.id).into_iter().collect()
            }
            (Some(info), Some(start)) => {
                let runs = self.all_runs(&info.job.id).await?.into_iter();
                let ids = runs.map(|run| run.id);
                ids.filter(|id| id.as_str().starts_with(start)).collect()
            }
            (None, Some(_)) => return Err(self.no_job(name)),
            // A run and its session have the same id.
            (None, None) => {
                let sessions = self.beginning_with(name).await?;
                let runs = sessions.into_iter().filter_map(|session| session.run);
                runs.collect::<Vec<_>>()
            }
        };
        let run = match &found[..] {
            [run] => run.clone(),
            [] => {
                let tool = self.line.invocation();
                return Err(Trouble::text(format!(
                    "there is no job and no run with the name \"{}\". Look at \"{tool} jobs\" and \
                     \"{tool} runs <job>\"",
                    run.unwrap_or(name)
                )));
            }
            many => {
                return Err(Trouble::text(format!(
                    "there are {} runs that begin with \"{}\". Write more letters",
                    many.len(),
                    run.unwrap_or(name)
                )));
            }
        };
        let short = run.short().to_owned();
        let reply = self.line.ask(&Request::RetryRun { run }).await?;
        if self.json {
            screen::json(&reply);
        } else {
            let Reply::Run(run) = reply else {
                return Err(strange());
            };
            let action = if run.state == RunState::Checking && run.commit.is_some() {
                "retries the check of its saved commit"
            } else {
                "tries it again"
            };
            screen::line(&format!(
                "The run {short} {action}. Any check uses the project's check command saved for this retry. \
                 See it with: {} open {short}",
                self.line.invocation()
            ));
        }
        Ok(())
    }

    fn no_job(&self, name: &str) -> Trouble {
        Trouble::text(format!(
            "there is no job with the name \"{name}\". Look at \"{} jobs\"",
            self.line.invocation()
        ))
    }
}

fn show_removal(removal: &JobRemoval, delete_here: bool, delete_pushed: bool) {
    if let Some(run) = &removal.stopped {
        screen::line(&format!("The run {} was stopped.", run.short()));
    }
    for branch in &removal.unverified_pushed {
        let name = match &branch.branch {
            Some(name) => format!("The branch {name}"),
            None => format!("The branch of run {}", branch.run.short()),
        };
        screen::line(&format!(
            "{name} may still be on GitHub. Essorun could not verify it and left it alone."
        ));
        if let Some(url) = &branch.pull_request {
            screen::line(&format!("Pull request {url}"));
        }
    }
    for pending in &removal.pending_here {
        screen::line(&format!(
            "Session {} could not be deleted completely. Its workspace path is {}. \
             Essorun tries again when it starts the next time.",
            pending.session.short(),
            pending.folder.display()
        ));
    }
    if !delete_here
        && !delete_pushed
        && removal.deleted_here == 0
        && removal.pending_here.is_empty()
    {
        screen::line("The sessions and branches of its runs stay.");
        return;
    }
    match removal.deleted_here {
        0 => {}
        1 => screen::line("One session was deleted here, along with its workspace and branch."),
        count => screen::line(&format!(
            "{count} sessions were deleted here, along with their workspaces and branches."
        )),
    }
    match removal.kept_here {
        0 => {}
        1 => screen::line("One session was kept on this machine."),
        count => screen::line(&format!("{count} sessions were kept on this machine.")),
    }
    for session in &removal.kept_agent_copy {
        screen::line(&format!(
            "The agent's copy of session {} stays here.",
            session.short()
        ));
    }
    for branch in &removal.deleted_pushed {
        screen::line(&format!("Deleted the branch {branch} on GitHub."));
    }
    if delete_pushed {
        for branch in &removal.kept_pushed {
            screen::line(&format!(
                "The branch {branch} changed on GitHub and stays there."
            ));
        }
    } else if !removal.kept_pushed.is_empty() {
        screen::line("The branches on GitHub stay.");
    }
}

/// For a command that the user can copy.
fn quoted(name: &str) -> String {
    let plain = |letter: char| letter.is_ascii_alphanumeric() || "-_.".contains(letter);
    if name.chars().all(plain) {
        name.into()
    } else {
        format!("'{}'", name.replace('\'', r"'\''"))
    }
}

/// The time zone of this machine. The daemon does not know where the user lives.
fn home_zone() -> Result<String> {
    let zone = jiff::tz::TimeZone::system();
    let name = zone.iana_name().filter(|name| *name != NO_ZONE);
    name.map(Into::into).ok_or_else(|| {
        Trouble::text(
            "the time zone of this machine is not known. Choose one, for example with --zone \
             Europe/Berlin",
        )
    })
}

fn repeat(when: When, now: Moment) -> Result<Repeat> {
    let days = when.days;
    if let Some(every) = days.every {
        let hours = every.strip_suffix('h').unwrap_or(&every).parse();
        let every = hours.map_err(|_| Trouble::text("write the hours as --every 6h"))?;
        return Ok(Repeat::Hours { every, start: now });
    }
    // `clap` has checked that the other ones come with a time.
    let time: Clock = when
        .time
        .unwrap_or_default()
        .parse()
        .map_err(Trouble::text)?;
    Ok(match (days.once, days.days) {
        (Some(date), _) => Repeat::Once { date, time },
        (None, Some(days)) => Repeat::Days {
            days: Day::list(&days).map_err(Trouble::text)?,
            time,
        },
        (None, None) => Repeat::Daily { time },
    })
}

/// The first words of the message, such as "run-the-tests-and-fix-errors".
fn name_from(message: &str) -> String {
    let line = message.lines().find(|line| !line.trim().is_empty());
    let words = line
        .unwrap_or_default()
        .split(|letter: char| !letter.is_alphanumeric());
    let mut name = String::new();
    for word in words.filter(|word| !word.is_empty()) {
        if name.chars().count() + 1 + word.chars().count() > LONGEST_NAME && !name.is_empty() {
            break;
        }
        if !name.is_empty() {
            name.push('-');
        }
        name.extend(word.to_lowercase().chars().take(LONGEST_NAME));
    }
    if name.is_empty() { "job".into() } else { name }
}

fn day(day: Day) -> &'static str {
    match day {
        Day::Mon => "Mon",
        Day::Tue => "Tue",
        Day::Wed => "Wed",
        Day::Thu => "Thu",
        Day::Fri => "Fri",
        Day::Sat => "Sat",
        Day::Sun => "Sun",
    }
}

/// "Thu 2026-12-24 07:15", in the zone of the job.
fn moment(zone: &str, at: Moment) -> String {
    match shown(zone, at) {
        Some(shown) => format!("{} {} {}", day(shown.day), shown.date, shown.time),
        None => "?".into(),
    }
}

/// Completes "It runs ...".
fn next(job: &JobInfo) -> String {
    let zone = &job.job.schedule.zone;
    match job.next {
        Some(next) => format!("next on {} ({zone})", moment(zone, next)),
        None => "no more by itself, because its time is over".into(),
    }
}

/// "mon-fri at 07:15"
fn schedule(schedule: &Schedule) -> String {
    match &schedule.repeat {
        Repeat::Once { date, time } => format!("once on {date} at {time}"),
        Repeat::Daily { time } => format!("every day at {time}"),
        Repeat::Hours { every: 1, .. } => "every hour".into(),
        Repeat::Hours { every, .. } => format!("every {every} hours"),
        Repeat::Days { days, time } => {
            let days: Vec<&str> = days.iter().map(|one| day(*one)).collect();
            format!("{} at {time}", days.join(", "))
        }
    }
}

fn state_word(state: RunState) -> &'static str {
    match state {
        RunState::Planned => "waiting for a free place",
        RunState::Preparing => "preparing",
        RunState::Working => "working",
        RunState::NeedsYou => "needs you",
        RunState::Checking => "checking",
        RunState::Committing => "committing",
        RunState::Pushing => "pushing",
        RunState::Finished => "finished",
        RunState::FinishedNotChecked => "finished, not checked",
        RunState::NothingChanged => "finished, nothing changed",
        RunState::Failed => "failed",
        RunState::Skipped => "skipped",
        RunState::Interrupted => "interrupted",
    }
}

fn show_job(info: &JobInfo) {
    let (job, zone) = (&info.job, &info.job.schedule.zone);
    screen::line(&clean::line(&job.name));
    let mut after = vec![match job.check {
        true => "check",
        false => "no check",
    }];
    after.push(match job.result {
        JobResult::Commit => "commit",
        JobResult::PullRequest => "pull request",
    });
    let next = match info.next {
        Some(next) => moment(zone, next),
        None if info.paused => "paused".into(),
        None => "its time is over".into(),
    };
    // The runs after one that is not over were skipped. The user has to know about
    // the first one, because it may need them.
    let last = match info.active_run.as_deref().or(info.last_runs.first()) {
        Some(run) => format!(
            "{}, {}",
            state_word(run.state),
            moment(zone, run.planned.unwrap_or(run.created))
        ),
        None => "it did not run yet".into(),
    };
    for (what, text) in [
        ("Next:", next),
        ("Last:", last),
        ("When:", format!("{} ({zone})", schedule(&job.schedule))),
        (
            "Does:",
            format!("{} in {}, {}", job.agent, job.project, after.join(", ")),
        ),
        ("Mode:", permission::shown(job.mode())),
        ("Task:", first_line(&job.message)),
    ] {
        screen::line(&format!("  {what} {}", clean::line(&text)));
    }
}

fn first_line(message: &str) -> String {
    const LONGEST: usize = 70;
    let line = message.lines().find(|line| !line.trim().is_empty());
    let line = line.unwrap_or_default().trim();
    let mut short: String = line.chars().take(LONGEST).collect();
    if short.len() < line.len() || message.trim().lines().count() > 1 {
        short.push('…');
    }
    short
}

fn show_run(job: &JobSettings, run: &RunInfo) {
    // Without a session there is nothing to open.
    let id = run.session.as_ref().map_or("-", Id::short);
    let planned = moment(&job.schedule.zone, run.planned.unwrap_or(run.created));
    let by_hand = if run.planned.is_none() {
        ", by hand"
    } else {
        ""
    };
    let state = state_word(run.state);
    screen::line(&format!("{id:<6}  {planned}  {state}{by_hand}"));
    let mut more = Vec::new();
    more.extend(run.reason.clone());
    if let (Some(branch), Some(commit)) = (&run.branch, &run.commit) {
        let short = commit.get(..10).unwrap_or(commit);
        more.push(format!("branch {branch}, commit {short}"));
    }
    more.extend(run.pull_request.clone());
    for text in more {
        screen::line(&format!("        {}", clean::line(&text)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_comes_from_the_first_words() {
        assert_eq!(
            name_from("\nRun the tests, and fix errors!\nmore"),
            "run-the-tests-and-fix-errors"
        );
        assert_eq!(
            name_from("Update all of the dependencies of this project"),
            "update-all-of-the-dependencies"
        );
        assert_eq!(name_from("?!"), "job");
        assert_eq!(name_from(&"x".repeat(100)).len(), LONGEST_NAME);
    }

    #[test]
    fn a_name_can_be_copied_into_a_shell() {
        assert_eq!(quoted("nightly"), "nightly");
        assert_eq!(quoted("it's late"), r"'it'\''s late'");
    }
}
