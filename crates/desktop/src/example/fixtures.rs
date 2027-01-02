//! The stories and job rows used by the drawings.

use super::{
    Line, Machine, Options, Progress, Story, id,
    jobs::{ExampleJob, RunStory, check_output, pull_request},
    step_id,
};
use crate::{
    clock::{DAY, MINUTE},
    state::{MODEL, REASONING},
};
use essorun_core::{
    api::{
        AnswerChoice, Choice, Item, JobResult, JobSettings, Moment, ProjectSettings, RunInfo,
        RunState, SessionInfo, SessionState, Setting, ToolState, ToolStep,
    },
    permission::Permission,
    schedule::{Day, Repeat, Schedule},
};
use std::collections::BTreeMap;

pub const DRAWN_DRAFT: &str =
    "Show the right month on the invoices page for customers in New York.";

pub const AGENTS: &[(&str, &str)] = &[
    ("codex", "Codex"),
    ("claude-code", "Claude Code"),
    ("opencode", "OpenCode"),
    ("antigravity", "Antigravity CLI"),
    ("gemini", "Gemini CLI"),
];

pub fn at(day: u8, time: &str) -> Moment {
    let stamp: jiff::Timestamp = format!("2026-12-{day:02}T{time}:00Z")
        .parse()
        .expect("a time in the drawings");
    Moment(stamp.as_millisecond())
}

pub fn now() -> Moment {
    at(26, "13:02")
}

fn ago(minutes: i64) -> Moment {
    Moment(now().0 - minutes * MINUTE)
}

pub fn settings(agent: &str) -> Vec<Setting> {
    let (models, reasoning): (&[&str], &[&str]) = match agent {
        "codex" => (
            &["GPT-6.3-Astra", "GPT-6.3-Astra Mini", "GPT-6.2"],
            &[
                "Low",
                "Medium",
                "High",
                "Extra high",
                "Max",
                "Ultra",
                "Persistent",
            ],
        ),
        "claude-code" => (
            &["Opus 5.6", "Sonnet 5", "Haiku 4.5"],
            &["Low", "Medium", "High", "Max"],
        ),
        "opencode" => (&["GPT-6.3-Astra", "Big Pickle"], &["Low", "Medium", "High"]),
        "antigravity" => (
            &["Gemini 3 Pro", "Gemini 3 Flash", "Claude Sonnet 5"],
            &["Low", "High"],
        ),
        "gemini" => (
            &["Gemini 3 Pro", "Gemini 3 Flash"],
            &["Low", "Medium", "High"],
        ),
        _ => return Vec::new(),
    };
    vec![
        setting(MODEL, "Model", models[0], models),
        setting(REASONING, "Reasoning", "High", reasoning),
    ]
}

/// The permission mode in which an agent starts.
pub(super) fn start_mode(agent: &str) -> Option<String> {
    let mode = match agent {
        "codex" => "Workspace access",
        "claude-code" | "antigravity" => "Accept edits",
        "opencode" => "Ask",
        "gemini" => "Auto Edit",
        _ => return None,
    };
    Some(mode.into())
}

/// The defaults offered before an example session starts.
pub(super) fn start_settings(agent: &str) -> Vec<Setting> {
    let mut settings = settings(agent);
    if agent == "codex"
        && let Some(reasoning) = settings.iter_mut().find(|setting| setting.id == REASONING)
    {
        reasoning.current = "low".into();
    }
    settings
}

fn setting(id: &str, name: &str, current: &str, choices: &[&str]) -> Setting {
    let choice_id = |name: &str| name.to_lowercase().replace(' ', "-");
    Setting {
        id: id.into(),
        name: name.into(),
        category: Some(id.into()),
        current: choice_id(current),
        choices: choices
            .iter()
            .map(|name| Choice {
                id: choice_id(name),
                name: (*name).into(),
            })
            .collect(),
    }
}

struct Row {
    number: u32,
    project: &'static str,
    title: &'static str,
    branch: &'static str,
    agent: &'static str,
    state: SessionState,
    changed: Moment,
    files: u32,
    mac: bool,
    archived: bool,
}

impl Row {
    fn story(&self) -> Story {
        let config = settings(self.agent)
            .into_iter()
            .map(|setting| (setting.id, setting.current))
            .collect();
        Story::new(
            SessionInfo {
                permission: None,
                queue: Default::default(),
                new_worktree: true,
                id: id(self.number),
                project: self.project.into(),
                title: self.title.into(),
                branch: self.branch.into(),
                agent: self.agent.into(),
                state: self.state,
                created: Moment(self.changed.0 - 20 * MINUTE),
                changed: self.changed,
                archived: self.archived,
                workspace: Default::default(),
                run: None,
                newest: 0,
                settings: config,
            },
            Some(self.files),
        )
    }
}

use SessionState::{Failed, NeedsYou, Ready, Working};

fn primary() -> [Row; 8] {
    [
        Row {
            number: 1,
            project: "shop",
            title: "Fix the login bug",
            branch: "fix-login-clock",
            agent: "codex",
            state: NeedsYou,
            changed: ago(2),
            files: 4,
            mac: false,
            archived: false,
        },
        Row {
            number: 2,
            project: "shop",
            title: "Translate the checkout page",
            branch: "translate-checkout",
            agent: "claude-code",
            state: Working,
            changed: ago(12),
            files: 3,
            mac: false,
            archived: false,
        },
        Row {
            number: 3,
            project: "shop",
            title: "Clean up old styles",
            branch: "clean-old-styles",
            agent: "codex",
            state: Working,
            changed: ago(4),
            files: 11,
            mac: true,
            archived: false,
        },
        Row {
            number: 4,
            project: "billing",
            title: "Add PDF invoices",
            branch: "pdf-invoices",
            agent: "codex",
            state: NeedsYou,
            changed: ago(9),
            files: 5,
            mac: false,
            archived: false,
        },
        Row {
            number: 5,
            project: "website",
            title: "Faster product pages",
            branch: "faster-pages",
            agent: "opencode",
            state: Working,
            changed: ago(6),
            files: 12,
            mac: false,
            archived: false,
        },
        Row {
            number: 6,
            project: "shop",
            title: "Dark colours for emails",
            branch: "dark-email-colours",
            agent: "codex",
            state: Ready,
            changed: ago(46),
            files: 4,
            mac: false,
            archived: false,
        },
        Row {
            number: 7,
            project: "billing",
            title: "Round totals the same way",
            branch: "round-totals",
            agent: "claude-code",
            state: Ready,
            changed: ago(70),
            files: 3,
            mac: true,
            archived: false,
        },
        Row {
            number: 8,
            project: "website",
            title: "New contact form",
            branch: "contact-form",
            agent: "codex",
            state: Ready,
            changed: ago(90),
            files: 2,
            mac: false,
            archived: false,
        },
    ]
}

fn shop() -> impl Iterator<Item = Row> {
    [
        (
            "Explain the price rules",
            "price-rules",
            25,
            0,
            true,
            true,
            false,
        ),
        (
            "Show stock on product pages",
            "show-stock",
            23,
            9,
            false,
            false,
            false,
        ),
        (
            "Upgrade the payment library",
            "upgrade-payments",
            22,
            0,
            false,
            false,
            false,
        ),
        (
            "Smaller product pictures",
            "smaller-pictures",
            21,
            6,
            false,
            false,
            false,
        ),
        (
            "Write tests for the basket",
            "basket-tests",
            19,
            3,
            false,
            true,
            false,
        ),
        (
            "Fix the search field on phones",
            "phone-search",
            18,
            2,
            true,
            false,
            false,
        ),
        (
            "Check the gift card balance",
            "gift-card-balance",
            17,
            3,
            false,
            false,
            false,
        ),
        (
            "Tidy the delivery notes",
            "delivery-notes",
            16,
            2,
            true,
            true,
            false,
        ),
        (
            "Show the right currency",
            "right-currency",
            15,
            5,
            false,
            false,
            false,
        ),
        (
            "Make the basket easier to read",
            "basket-layout",
            14,
            4,
            false,
            true,
            false,
        ),
        (
            "Fix the order history",
            "order-history",
            13,
            2,
            true,
            false,
            false,
        ),
        (
            "Sort the shipping options",
            "shipping-options",
            12,
            3,
            false,
            false,
            true,
        ),
        ("Add a size guide", "size-guide", 11, 6, false, true, true),
        (
            "Check the discount codes",
            "discount-codes",
            10,
            0,
            true,
            false,
            true,
        ),
        (
            "Update the shop footer",
            "shop-footer",
            9,
            2,
            false,
            false,
            true,
        ),
    ]
    .into_iter()
    .enumerate()
    .map(
        |(index, (title, branch, day, files, mac, claude, archived))| Row {
            number: 20 + index as u32,
            project: "shop",
            title,
            branch,
            files,
            mac,
            archived,
            agent: if claude { "claude-code" } else { "codex" },
            changed: at(day, if day == 25 { "12:00" } else { "10:00" }),
            state: Ready,
        },
    )
}

pub(super) fn machine(mac: bool, options: Options) -> Machine {
    let mut machine = Machine {
        projects: (if mac {
            &["shop", "billing"][..]
        } else {
            &["shop", "billing", "website", "newsletter"][..]
        })
        .iter()
        .map(|name| ProjectSettings {
            name: (*name).into(),
            folder: Default::default(),
            main_branch: Some("main".into()),
            copy: Vec::new(),
            setup: None,
            check: Some("npm test".into()),
        })
        .collect(),
        sessions: BTreeMap::new(),
        jobs: jobs(mac),
        removed_jobs: Default::default(),
        plans: Default::default(),
        watchers: Vec::new(),
        changed: None,
        next_start: None,
        messages: BTreeMap::new(),
        files: BTreeMap::new(),
        taken: BTreeMap::new(),
        next_say: None,
        next_take: None,
        next_queue: None,
        queue_page: super::MOST_QUEUED,
        queue_reads: 0,
        next_review: None,
        next_rename: None,
        agent_copy_stays: false,
        next_stop: None,
        line: Line::Up,
        settings_delay: super::VISIT,
        settings_problems: BTreeMap::new(),
        visits: Vec::new(),
    };
    for row in primary()
        .into_iter()
        .chain(shop())
        .filter(|row| row.mac == mac)
    {
        let mut story = row.story();
        match row.number {
            1 => login(&mut story),
            2 => translate(&mut story),
            3 => work(
                &mut story,
                row.changed,
                "Remove the old colour rules.",
                "legacy.css",
            ),
            4 => pdf(&mut story),
            5 => faster(&mut story),
            6 => formatted(&mut story, row.changed),
            7 => finished(
                &mut story,
                &row,
                "The invoice and the basket now use the same rounding rule.",
            ),
            8 => finished(
                &mut story,
                &row,
                "The contact form now checks the email before sending.",
            ),
            20 => finished(
                &mut story,
                &row,
                "The shop adds tax after it applies a discount.",
            ),
            22 => finished(
                &mut story,
                &row,
                "The payment library is up to date. The tests passed.",
            ),
            _ => finished(
                &mut story,
                &row,
                "I checked the change and ran the project tests.",
            ),
        }
        story.session.info.changed = row.changed;
        story.unmerged = row.number == 6;
        if let Some(entries) = options.entries {
            measurement(&mut story, &row, entries);
        }
        if options.writing && matches!(row.number, 1..=3 | 5) {
            for number in story.questions.keys().copied().collect::<Vec<_>>() {
                story.emit(
                    now(),
                    Item::Answered {
                        question: number,
                        choice: None,
                    },
                );
            }
            story.state(now(), Working, None);
            story.progress = Some(Progress {
                due: now(),
                stage: 0,
                writing: true,
                tool: 0,
                permission: None,
            });
        }
        machine.sessions.insert(id(row.number), story);
    }
    if !mac {
        let row = Row {
            number: 220,
            project: "shop",
            title: "Update packages",
            branch: "essorun/update-packages/2026-12-25-0400",
            agent: "codex",
            state: Failed,
            changed: at(26, "04:12"),
            files: 2,
            mac: false,
            archived: false,
        };
        let mut story = row.story();
        story.session.info.run = Some(id(120));
        user(
            &mut story,
            at(26, "04:00"),
            "Update the packages and run the tests.",
        );
        story.state(at(26, "04:00"), Working, None);
        story.emit(row.changed, check_output());
        story.state(row.changed, Failed, Some("npm test did not pass."));
        if let Some(entries) = options.entries {
            measurement(&mut story, &row, entries);
        }
        let reason = Some("The check failed 3 times.".into());
        story.run = Some(RunStory::ended(RunState::Failed, reason, row.changed));
        story.unmerged = true;
        machine.sessions.insert(id(220), story);
        for row in passed_runs() {
            let mut story = row.story();
            story.session.info.run = Some(id(row.number - 100));
            story.run = Some(RunStory::ended(RunState::Finished, None, row.changed));
            finished(
                &mut story,
                &row,
                "I fixed the checkout test. All 51 tests passed.",
            );
            machine.sessions.insert(id(row.number), story);
        }
    }
    machine
}

/// The passed runs that have a conversation and a number of changed files.
fn passed_runs() -> impl Iterator<Item = Row> {
    [
        (250, "run-tests-and-fix-errors", 26, "07:21", 1),
        (221, "update-packages", 25, "04:08", 6),
        (224, "update-packages", 21, "04:09", 3),
    ]
    .into_iter()
    .map(|(number, name, day, end, files)| Row {
        number,
        project: "shop",
        title: if number == 250 {
            "Run tests and fix errors"
        } else {
            "Update packages"
        },
        branch: name,
        agent: "codex",
        state: Ready,
        changed: at(day, end),
        files,
        mac: false,
        archived: false,
    })
}

fn user(story: &mut Story, at: Moment, text: &str) {
    story.emit(
        at,
        Item::User {
            text: text.into(),
            files: Vec::new(),
        },
    );
}

fn text(story: &mut Story, at: Moment, value: &str) {
    story.emit(at, Item::Text { text: value.into() });
}

fn tool(
    story: &mut Story,
    at: Moment,
    id: &str,
    kind: &str,
    title: &str,
    files: Vec<std::path::PathBuf>,
    state: ToolState,
) {
    story.emit(
        at,
        Item::Tool(ToolStep {
            id: id.into(),
            title: Some(title.into()),
            kind: Some(kind.into()),
            files,
            state: Some(state),
            ..ToolStep::default()
        }),
    );
}

fn read(story: &mut Story, at: Moment, id: &str, count: u32) {
    tool(
        story,
        at,
        id,
        "read",
        "Read the project",
        (0..count)
            .map(|file| format!("src/file-{file}.ts").into())
            .collect(),
        ToolState::Done,
    );
}

fn edit(story: &mut Story, at: Moment, id: &str, files: &[&str], state: ToolState) {
    tool(
        story,
        at,
        id,
        "edit",
        "Edit the project",
        files.iter().map(|file| (*file).into()).collect(),
        state,
    );
}

/// The agent names the step first. The question has only what is new about it.
fn question(story: &mut Story, at: Moment, title: &str, command: &str) {
    let step = step_id(story.session.info.newest + 1);
    story.emit(
        at,
        Item::Tool(ToolStep {
            id: step.clone(),
            title: Some(command.into()),
            kind: Some("execute".into()),
            state: Some(ToolState::Waiting),
            input: Some(command.into()),
            ..ToolStep::default()
        }),
    );
    story.emit(
        at,
        Item::Question {
            step: ToolStep {
                id: step,
                title: Some(title.into()),
                ..ToolStep::default()
            },
            choices: vec![
                AnswerChoice {
                    id: "no".into(),
                    name: "Deny".into(),
                    allows: false,
                },
                AnswerChoice {
                    id: "yes".into(),
                    name: "Allow".into(),
                    allows: true,
                },
            ],
        },
    );
    story.state(at, NeedsYou, None);
}

pub(super) fn sign_in_problem() -> Story {
    let at = at(26, "13:01");
    let mut story = Row {
        number: 90,
        project: "shop",
        title: "Show the right month",
        branch: "right-month",
        agent: "codex",
        state: Failed,
        changed: at,
        files: 0,
        mac: false,
        archived: false,
    }
    .story();
    user(&mut story, at, DRAWN_DRAFT);
    story.state(at, Working, None);
    story.waiting = Some(DRAWN_DRAFT.into());
    let waiting = super::still_waits(DRAWN_DRAFT);
    story.state(at, Failed, Some(&format!(
        "You are not signed in to this agent on this machine. Sign in with the agent's own program first.{waiting}"
    )));
    story.session.changed_files = None;
    story
}

fn login(story: &mut Story) {
    user(story, ago(11), "How does the login work in this project?");
    story.state(ago(11), Working, None);
    read(story, ago(11), "first-read", 9);
    text(
        story,
        ago(10),
        "The login page sends the email and password to `auth.ts`.",
    );
    text(
        story,
        ago(10),
        " When they are right, the server starts a session, and the browser keeps it in a cookie. A session should last 30 days.",
    );
    story.state(ago(10), Ready, None);
    user(
        story,
        ago(9),
        "People get logged out after a few minutes. Find out why and fix it.",
    );
    story.state(ago(9), Working, None);
    read(story, ago(9), "second-read", 12);
    edit(
        story,
        ago(5),
        "clock",
        &["src/auth/session.ts", "tests/login.test.ts"],
        ToolState::Done,
    );
    text(
        story,
        ago(5),
        "Found it. The session is renewed with the browser’s clock, so a computer whose clock runs a few minutes fast ends its own session. I now use the server’s time in `session.ts`, and `login.test.ts` checks a clock that is ten minutes fast.",
    );
    story.state(ago(5), Ready, None);
    user(
        story,
        ago(4),
        "Good. Please check the password reset too, it looks similar.",
    );
    story.state(ago(4), Working, None);
    edit(
        story,
        ago(2),
        "reset",
        &["src/auth/reset.ts", "tests/reset.test.ts"],
        ToolState::Done,
    );
    tool(
        story,
        ago(2),
        "tests",
        "execute",
        "Ran 51 tests",
        Vec::new(),
        ToolState::Done,
    );
    text(
        story,
        ago(2),
        "It had the same mistake, and I fixed it the same way. All 51 tests pass. I would like to push the branch, so that you can open a pull request.",
    );
    question(
        story,
        ago(2),
        "Push this branch to GitHub?",
        "git push -u origin fix-login-clock",
    );
}

fn translate(story: &mut Story) {
    user(
        story,
        ago(16),
        "Translate the checkout page into German and Polish.",
    );
    story.state(ago(16), Working, None);
    read(story, ago(16), "checkout", 14);
    edit(
        story,
        ago(13),
        "strings",
        &["de.json", "pl.json", "checkout.ts"],
        ToolState::Done,
    );
    text(
        story,
        ago(13),
        "The page has 42 texts. I moved them to `de.json` and `pl.json`, and the page now reads them from there. The address form needed more room, because the German words are longer.",
    );
    story.state(ago(13), Ready, None);
    work(
        story,
        ago(12),
        "Use the polite form in German, please.",
        "de.json",
    );
    story.session.mode = Some("YOLO".into());
}

fn pdf(story: &mut Story) {
    user(
        story,
        ago(14),
        "Add a button that saves an invoice as a PDF.",
    );
    story.state(ago(14), Working, None);
    read(story, ago(14), "invoice", 11);
    edit(
        story,
        ago(9),
        "pdf",
        &[
            "invoice.ts",
            "button.ts",
            "invoice.css",
            "invoice.test.ts",
            "en.json",
        ],
        ToolState::Done,
    );
    text(
        story,
        ago(9),
        "The button is on the page of the invoice. To make the PDF, I need one more package.",
    );
    question(
        story,
        ago(9),
        "Install the package pdf-lib?",
        "npm install pdf-lib",
    );
    story.goes_on_after_a_denial = true;
    story.stops_in = 2_000;
}

fn faster(story: &mut Story) {
    user(story, ago(9), "The product pages open slowly on a phone.");
    story.state(ago(9), Working, None);
    read(story, ago(9), "pictures", 21);
    text(
        story,
        ago(7),
        "The pictures are much larger than the screen of a phone. I am making a small version of each one, and phones load only that.",
    );
    story.state(ago(7), Ready, None);
    work(
        story,
        ago(6),
        "Keep the sharp ones for large screens.",
        "gallery.ts",
    );
    story.session.mode = Some("Build".into());
}

fn work(story: &mut Story, at: Moment, message: &str, file: &str) {
    user(story, at, message);
    story.state(at, Working, None);
    edit(story, at, "change", &[file], ToolState::Running);
}

fn formatted(story: &mut Story, at: Moment) {
    user(story, at, "Make the receipt emails readable in dark mode.");
    story.state(at, Working, None);
    text(
        story,
        at,
        "I changed the receipt template.\n\n- Use the email theme.\n- Keep the plain text copy.\n\n| Part | Colour |\n| --- | --- |\n| Receipt | Dark |\n| Link | Light |\n\n```css\n",
    );
    for i in 0..180 {
        text(
            story,
            at,
            &format!(".receipt .rule-{i} {{ color: var(--receipt-text); }}\n"),
        );
    }
    text(story, at, "```\n\nThe receipt tests passed.");
    story.state(at, Ready, None);
}

fn finished(story: &mut Story, row: &Row, answer: &str) {
    user(story, row.changed, row.title);
    story.state(row.changed, Working, None);
    text(story, row.changed, answer);
    story.state(row.changed, Ready, None);
}

fn measurement(story: &mut Story, row: &Row, entries: usize) {
    story.entries.clear();
    story.questions.clear();
    story.session.info.newest = 0;
    for number in 0..entries {
        let item = match number % 5 {
            0 => Item::User {
                files: Vec::new(),
                text: "Check the project tests.".into(),
            },
            4 => Item::State {
                state: Ready,
                reason: None,
            },
            _ => Item::Text {
                text: "The project tests passed.\n\n".into(),
            },
        };
        story.emit(row.changed, item);
    }
    story.session.info.state = row.state;
}

/// A run of a drawn job: when it was planned, how long it took, and its end.
type DrawnRun = (Moment, i64, RunState);

fn jobs(mac: bool) -> Vec<ExampleJob> {
    use RunState::{
        Failed, Finished, FinishedNotChecked as NotChecked, NothingChanged as Nothing, Skipped,
    };
    let clock = |text: &str| text.parse().expect("a job time");
    let sundays = |back: i64| Moment(at(20, "23:00").0 - back * 7 * DAY);
    if mac {
        let repeat = Repeat::Days {
            days: vec![Day::Sun],
            time: clock("23:00"),
        };
        let runs = [NotChecked, NotChecked, NotChecked, Skipped, NotChecked];
        let runs = (0..).zip(runs).map(|(back, end)| (sundays(back), 3, end));
        let mut job = job(104, "Write the weekly summary", repeat, runs.collect());
        job.job.project = "billing".into();
        job.job.agent = "claude-code".into();
        job.job.check = false;
        job.paused = true;
        job.next = None;
        return vec![job];
    }
    let mut links = job(
        101,
        "Check for broken links",
        Repeat::Hours {
            every: 6,
            start: at(20, "23:00"),
        },
        vec![
            (at(26, "11:00"), 2, Nothing),
            (at(26, "05:00"), 3, NotChecked),
            (at(25, "23:00"), 0, Skipped),
            (at(25, "17:00"), 2, Nothing),
            (at(25, "11:00"), 2, Nothing),
        ],
    );
    links.job.project = "website".into();
    links.job.agent = "claude-code".into();
    links.job.check = false;
    let mut packages = job(
        102,
        "Update packages",
        Repeat::Daily {
            time: clock("04:00"),
        },
        vec![
            (at(26, "04:00"), 12, Failed),
            (at(25, "04:00"), 8, Finished),
            (at(23, "04:00"), 2, Nothing),
            (at(22, "04:00"), 0, Skipped),
            (at(21, "04:00"), 9, Finished),
        ],
    );
    packages.job.message = "Update all packages to the newest small version. Run the tests after \
                            each one, and undo a package when they fail."
        .into();
    packages.job.permission = Some(Permission::FullAccess);
    packages.job.settings = [(MODEL, "gpt-6.3-astra"), (REASONING, "high")]
        .map(|(id, value)| (id.into(), value.into()))
        .into();
    let mut invoices = job(
        103,
        "Move old invoices",
        Repeat::Once {
            date: "2026-12-27".into(),
            time: clock("22:00"),
        },
        Vec::new(),
    );
    invoices.job.project = "billing".into();
    let mut tests = job(
        105,
        "Run tests and fix errors",
        Repeat::Days {
            days: vec![Day::Mon, Day::Tue, Day::Wed, Day::Thu, Day::Fri],
            time: clock("07:15"),
        },
        vec![
            (at(26, "07:15"), 6, Finished),
            (at(25, "07:15"), 9, Finished),
            (at(24, "07:15"), 14, Failed),
            (at(23, "07:15"), 7, Finished),
            (at(22, "07:15"), 8, Finished),
        ],
    );
    tests.job.message = "Run the tests. If one fails, find out why and fix it.".into();
    tests.job.result = JobResult::PullRequest;
    // Saturday is not in its plan, so somebody started it.
    tests.runs[0].planned = None;
    for run in &mut tests.runs {
        if run.state == Finished {
            run.pushed = true;
            run.branch = Some(format!(
                "essorun/run-tests-and-fix-errors/{}",
                run.id.short()
            ));
            run.pull_request = Some(pull_request(&run.id));
        }
    }
    for (job, runs) in [
        (&mut packages, &[(0, 220), (1, 221), (4, 224)][..]),
        (&mut tests, &[(0, 250)][..]),
    ] {
        for &(run, session) in runs {
            job.runs[run].session = Some(id(session));
        }
        job.seen.remove(&job.runs[0].id);
    }
    packages.runs[0].branch = Some("essorun/update-packages/2026-12-25-0400".into());
    packages.runs[0].commit = Some("c3d1f07b52e94a6688d0c3d1f07b52e94a6688d0".into());
    vec![links, packages, invoices, tests]
}

/// A job of Codex in the shop whose runs the user has seen.
fn job(number: u32, name: &str, repeat: Repeat, runs: Vec<DrawnRun>) -> ExampleJob {
    let settings = JobSettings {
        id: id(number),
        name: name.into(),
        project: "shop".into(),
        agent: "codex".into(),
        message: format!("{name}."),
        settings: BTreeMap::new(),
        schedule: Schedule {
            zone: "UTC".into(),
            repeat,
        },
        result: JobResult::Commit,
        check: true,
        permission: None,
    };
    let mut job = ExampleJob::new(settings, now());
    let first = 110 + (number - 101) * 10;
    job.runs = (first..)
        .zip(runs)
        .map(|(run, (planned, length, state))| RunInfo {
            id: id(run),
            job: id(number),
            planned: Some(planned),
            created: planned,
            ended: Some(Moment(planned.0 + length * MINUTE)),
            state,
            reason: match state {
                RunState::Failed => Some("The check failed 3 times.".into()),
                RunState::Skipped => Some("The VPS was off.".into()),
                _ => None,
            },
            session: None,
            branch: None,
            commit: None,
            pushed: false,
            pull_request: None,
        })
        .collect();
    job.seen = (job.runs.iter())
        .filter_map(|run| Some((run.id.clone(), run.ended?)))
        .collect();
    job
}

/// The four files in the Changed files drawing.
pub fn changed_files() -> Vec<essorun_core::api::FileDiff> {
    use essorun_core::api::FileDiff;
    let file = |path: &str, added, removed, patch| FileDiff {
        path: path.into(),
        added,
        removed,
        patch: Some(patch),
    };
    let tests = |count: u32, action: &str| {
        let mut patch = format!("@@ -0,0 +1,{count} @@\n");
        for i in 1..=count {
            patch.push_str(&format!("+testClockOffset({action}, {i});\n"));
        }
        patch
    };
    vec![
        file(
            "src/auth/session.ts",
            6,
            2,
            "@@ -38,7 +38,7 @@
 export async function renew(session: Session) {
-  const now = Date.now();
+  const now = await serverTime();
   const age = now - session.createdAt;
-  if (age > LIMIT) return end(session);
+  if (age > THIRTY_DAYS) return end(session);
   session.renewedAt = now;
   return save(session);
 }
@@ -60,0 +61,4 @@
+async function serverTime() {
+  const clock = await getClock();
+  return clock.now();
+}
"
            .into(),
        ),
        file(
            "src/auth/reset.ts",
            5,
            2,
            "@@ -17,5 +17,8 @@
 export async function reset(token: Token) {
-  const now = Date.now();
+  const now = await serverTime();
-  if (now - token.createdAt > LIMIT) return false;
+  if (now - token.createdAt > RESET_WINDOW) {
+    await expire(token);
+    return false;
+  }
   return consume(token);
 }
"
            .into(),
        ),
        file("tests/login.test.ts", 24, 0, tests(24, "renew")),
        file("tests/reset.test.ts", 21, 0, tests(21, "reset")),
    ]
}
