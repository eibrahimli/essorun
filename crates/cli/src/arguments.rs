//! The commands and their options. The comments are the help for the user.

use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

use clap::{
    Args, Parser, Subcommand,
    builder::{PossibleValuesParser, TypedValueParser},
    error::{ContextKind, ContextValue, ErrorKind},
};
use essorun_core::{address::ServerAddress, id::Id, name::Name, permission::Permission};

#[derive(Clone)]
struct ServerAddressParser;

impl TypedValueParser for ServerAddressParser {
    type Value = ServerAddress;

    fn parse_ref(
        &self,
        command: &clap::Command,
        _: Option<&clap::Arg>,
        value: &OsStr,
    ) -> Result<Self::Value, clap::Error> {
        // Clap's default value error prints the input, which can include a door key.
        let invalid =
            |message| clap::Error::raw(ErrorKind::ValueValidation, message).with_cmd(command);
        value
            .to_str()
            .ok_or_else(|| invalid("give the server address as text".to_owned()))?
            .parse::<ServerAddress>()
            .map_err(|error| invalid(error.to_string()))
    }
}

#[derive(Clone)]
struct PrivateNameParser;

impl TypedValueParser for PrivateNameParser {
    type Value = Name;

    fn parse_ref(
        &self,
        command: &clap::Command,
        _: Option<&clap::Arg>,
        value: &OsStr,
    ) -> Result<Self::Value, clap::Error> {
        let invalid =
            |message| clap::Error::raw(ErrorKind::ValueValidation, message).with_cmd(command);
        let text = value
            .to_str()
            .ok_or_else(|| invalid("give the name as text".to_owned()))?;
        Name::new(text).map_err(|error| invalid(format!("invalid value for --name: {error}")))
    }
}

/// Setup and pair take no positional values. Keep their option diagnostics,
/// but leave out the values, which may be pieces of a pasted server line.
pub fn private_argument_error(error: &mut clap::Error, args: &[OsString]) -> Option<String> {
    let Some(ContextValue::StyledStr(usage)) = error.get(ContextKind::Usage) else {
        return None;
    };
    let usage = usage.to_string();
    let usage = usage.strip_prefix("Usage: ")?;
    let program = args.first().and_then(|path| Path::new(path).file_name());
    // Clap leaves the executable off a subcommand's usage if its name is not UTF-8.
    let usage = match program.and_then(OsStr::to_str) {
        Some(program) => usage.strip_prefix(program)?.strip_prefix(' ')?,
        None => usage,
    };
    let command = usage.split_whitespace().next()?;
    if !matches!(command, "setup" | "pair") {
        return None;
    }

    if error.kind() == ErrorKind::UnknownArgument {
        let Some(ContextValue::String(argument)) = error.get(ContextKind::InvalidArg) else {
            return None;
        };
        let positional = args
            .iter()
            .skip(1)
            .skip_while(|arg| arg.as_os_str() != "--")
            .skip(1)
            .any(|arg| arg.as_os_str() == argument.as_str());
        let option = argument.split('=').next().unwrap_or_default();
        if positional
            || !option.starts_with('-')
            || !option.bytes().any(|letter| letter.is_ascii_alphabetic())
            || !option
                .bytes()
                .all(|letter| letter == b'-' || letter.is_ascii_alphabetic())
        {
            return Some(format!(
                "error: {command} does not take a value here. {}",
                super::SERVER_LINE_HINT
            ));
        }
        if option != argument {
            let option = option.to_owned();
            error.insert(ContextKind::InvalidArg, ContextValue::String(option));
            error.remove(ContextKind::Suggested);
        }
    }
    if let Some(ContextValue::String(value)) = error.get(ContextKind::InvalidValue)
        && !value.is_empty()
    {
        error.insert(
            ContextKind::InvalidValue,
            ContextValue::String("...".into()),
        );
        error.remove(ContextKind::SuggestedValue);
    }
    None
}

/// Runs coding agents on this machine and lets you talk to them.
///
/// A session can be named by the first letters of its id. A run of a job has a
/// session with the same id.
#[derive(Debug, Parser)]
#[command(name = "essorun", version)]
pub struct Arguments {
    /// Print JSON for other programs
    #[arg(long, global = true)]
    pub json: bool,
    /// Use a machine from the signed list through the server
    #[arg(long, global = true)]
    pub machine: Option<String>,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Add, list or remove the projects on this machine
    #[command(subcommand)]
    Project(ProjectCommand),
    /// Start a session: a new workspace, an agent and your first message
    Start(Start),
    /// List, retry, or forget saved requests
    RetrySaved {
        #[arg(value_parser = id)]
        id: Option<Id>,
        /// Ask before forgetting the saved text
        #[arg(long)]
        forget: bool,
        /// Show saved requests for previous pairings or removed machines
        #[arg(long)]
        old: bool,
    },
    /// List the sessions
    List {
        /// List the archived sessions instead
        #[arg(long)]
        archived: bool,
    },
    /// Show a session and follow it. You can type messages and answers
    Open {
        session: String,
        /// Show the history from the beginning
        #[arg(long)]
        all: bool,
        /// Show the whole output of commands
        #[arg(long)]
        full: bool,
    },
    /// Print the folder of a session, for: cd "$(essorun where <session>)"
    Where { session: String },
    /// Send another message to a session
    Say {
        session: String,
        message: String,
        /// Save the message to send when the agent is done
        #[arg(long)]
        queue: bool,
        /// Attach a file. You can use this more than once
        #[arg(long = "file", value_name = "PATH")]
        files: Vec<PathBuf>,
        /// Send a message again that was cut off, with the id that was shown then.
        /// It arrives only once
        #[arg(long, value_name = "ID", value_parser = id)]
        repeat: Option<Id>,
    },
    /// See waiting messages, or take one back to edit it
    Queue {
        session: String,
        #[arg(long, value_name = "ID")]
        take_back: Option<String>,
        /// Repeat a take-back using the same request ID
        #[arg(long, value_name = "ID", value_parser = id, requires = "take_back")]
        repeat: Option<Id>,
    },
    /// Send the messages that still wait, for example after a failure, or let the run
    /// of a job go on
    Continue { session: String },
    /// Answer a question of an agent. "essorun open" shows its number
    Answer {
        session: String,
        question: u64,
        /// The number or the name of a choice
        choice: String,
    },
    /// Choose the model or another setting, from the next message on
    Set {
        session: String,
        /// Such as model=...
        #[arg(value_parser = setting)]
        setting: (String, String),
    },
    /// Choose what the agent of a session may do without asking, from the next
    /// message on
    Permission {
        session: String,
        /// Full access is what some agents call YOLO
        #[arg(value_name = "MODE", value_parser = modes())]
        permission: Permission,
    },
    /// Stop what the agent does now. The session stays, and messages that were
    /// not sent yet still wait. When nothing is done now, they are dropped
    Cancel { session: String },
    /// Change the name shown in Essorun
    Rename { session: String, name: String },
    /// Take a session out of the list. Everything is kept
    Archive { session: String },
    /// Put an archived session back into the list
    Unarchive { session: String },
    /// Remove a session and any separate workspace for good
    Delete {
        session: String,
        /// Also when the workspace has work that is not merged yet
        #[arg(long)]
        anyway: bool,
    },
    /// Add a job: work that starts by itself at the times that you choose
    Schedule(Schedule),
    /// List the jobs, with their next time and their last run
    Jobs,
    /// List all runs of a job
    Runs {
        /// The name of the job
        job: String,
    },
    /// Start, change, pause or remove a job
    #[command(subcommand)]
    Job(JobCommand),
    /// Show which agents work here, with their models and settings
    Agents,
    /// Show whether everything is all right on this machine
    Status,
    /// Set up a computer for use with a server
    Setup(Setup),
    /// List the machines in your signed list
    Machines,
    /// List the computers and phones in your signed list
    Devices,
    /// Add a machine or computer using its pairing code
    #[command(subcommand)]
    Add(AddMember),
    /// Remove a device or machine from your signed list
    Remove { name: String },
    /// Delete the server copies of a machine that left the signed list
    ForgetCopies {
        #[arg(value_name = "MACHINE")]
        name: String,
    },
    /// Replace the 24 recovery words
    NewWords,
    /// Forget a saved setup, pairing or list change on this computer
    ForgetPending,
    /// Pair this machine with a server and compare the six words
    Pair {
        /// Full server line. Without it, paste the line when asked
        #[arg(long, value_name = "SERVER_LINE", value_parser = ServerAddressParser)]
        server: Option<ServerAddress>,
        /// How your devices show this machine. Without it, its host name counts
        #[arg(long, value_parser = PrivateNameParser)]
        name: Option<Name>,
    },
    /// Take a full server line and keep the saved pairings on this machine
    Move {
        #[arg(value_name = "SERVER_LINE", value_parser = ServerAddressParser)]
        server: Option<ServerAddress>,
    },
    /// Forget the pairing on this machine. A computer still has to remove the
    /// machine from the list of your devices
    Unpair,
    /// Install the connectors, with which Essorun talks to the agents
    #[command(subcommand)]
    Connectors(ConnectorsCommand),
    /// Set up the program that runs in the background
    #[command(subcommand)]
    Daemon(DaemonCommand),
}

#[derive(Debug, Args)]
pub struct Setup {
    /// Full server line. Without it, paste the line when asked
    #[arg(long, value_name = "SERVER_LINE", value_parser = ServerAddressParser)]
    pub server: Option<ServerAddress>,
    /// How your devices show this computer. The host name is used by default
    #[arg(long, value_parser = PrivateNameParser)]
    pub name: Option<Name>,
    /// Type the old recovery words and make a new start
    #[arg(long, conflicts_with_all = ["join", "new_start"])]
    pub with_words: bool,
    /// Show a code for a connected computer to add this one
    #[arg(long, conflicts_with = "new_start")]
    pub join: bool,
    /// Make a new start using the list and keys saved on this computer
    #[arg(long)]
    pub new_start: bool,
}

#[derive(Debug, Subcommand)]
pub enum AddMember {
    /// Add a daemon that is waiting after essorun pair
    Machine { code: String },
    /// Add a computer that is waiting after essorun setup --join
    Computer { code: String },
}

#[derive(Debug, Subcommand)]
pub enum ProjectCommand {
    /// Add a folder with a Git project
    Add(AddProject),
    /// Change the settings of an existing project
    Change(ChangeProject),
    /// List the projects
    List,
    /// Forget a project. Its folder stays
    Remove { name: String },
}

#[derive(Debug, Args)]
pub struct AddProject {
    pub folder: PathBuf,
    /// The name of the folder is used when you leave this out
    #[arg(long)]
    pub name: Option<String>,
    /// The branch from which sessions start
    #[arg(long)]
    pub main_branch: Option<String>,
    /// An ignored file that every workspace needs, such as .env. You can use
    /// this more than once
    #[arg(long, value_name = "FILE")]
    pub copy: Vec<PathBuf>,
    /// A command that prepares a new workspace, such as "npm install"
    #[arg(long, value_name = "COMMAND")]
    pub setup: Option<String>,
    /// A command that checks the result of a job, such as "npm test"
    #[arg(long, value_name = "COMMAND")]
    pub check: Option<String>,
}

#[derive(Debug, Args)]
pub struct ChangeProject {
    pub name: String,
    /// Choose the branch from which new worktrees start
    #[arg(long, conflicts_with = "no_main_branch")]
    pub main_branch: Option<String>,
    /// Find the main branch again, as when adding a project
    #[arg(long)]
    pub no_main_branch: bool,
    /// Replace the list of ignored files to copy. Use once for each file
    #[arg(long, value_name = "FILE", conflicts_with = "no_copy")]
    pub copy: Vec<PathBuf>,
    /// Stop copying ignored files into new workspaces
    #[arg(long)]
    pub no_copy: bool,
    /// Set the command that prepares a new workspace
    #[arg(long, value_name = "COMMAND", conflicts_with = "no_setup")]
    pub setup: Option<String>,
    /// Remove the setup command
    #[arg(long)]
    pub no_setup: bool,
    /// Set the command that checks the result of a job
    #[arg(long, value_name = "COMMAND", conflicts_with = "no_check")]
    pub check: Option<String>,
    /// Remove the check command
    #[arg(long)]
    pub no_check: bool,
}

#[derive(Debug, Args)]
pub struct Start {
    #[arg(long)]
    pub project: String,
    /// codex, claude-code, opencode, antigravity or gemini
    #[arg(long)]
    pub agent: String,
    /// Attach a file. You can use this more than once
    #[arg(long = "file", value_name = "PATH")]
    pub files: Vec<PathBuf>,
    /// What the agent may do without asking. "essorun agents" shows the choices of
    /// each agent and the one that counts when you leave this out. Full access is
    /// what some agents call YOLO
    #[arg(long, value_name = "MODE", value_parser = modes())]
    pub permission: Option<Permission>,
    /// A setting of the agent, such as model=... You can use this more than once
    #[arg(long, value_name = "SETTING=VALUE", value_parser = setting)]
    pub set: Vec<(String, String)>,
    /// Work in the project's folder
    #[arg(long)]
    pub no_new_worktree: bool,
    /// Show the session at once, as "essorun open" does
    #[arg(long)]
    pub open: bool,
    /// Start a session again that was cut off, with the id that was shown then.
    /// It starts only once
    #[arg(long, value_name = "ID", value_parser = id)]
    pub repeat: Option<Id>,
    pub message: String,
}

#[derive(Debug, Args)]
pub struct Schedule {
    #[arg(long)]
    pub project: String,
    /// codex, claude-code, opencode, antigravity or gemini
    #[arg(long)]
    pub agent: String,
    #[command(flatten)]
    pub when: When,
    /// The first words of the message are used when you leave this out
    #[arg(long)]
    pub name: Option<String>,
    /// Run the check command of the project when the agent is done
    #[arg(long)]
    pub check: bool,
    /// Push the branch and make a pull request with GitHub's program gh. Without
    /// this, the work is only committed on a branch of its own
    #[arg(long)]
    pub pull_request: bool,
    /// What the agent may do without asking. "essorun agents" shows the choices of
    /// each agent and the one that counts when you leave this out. Full access is
    /// what some agents call YOLO
    #[arg(long, value_name = "MODE", value_parser = modes())]
    pub permission: Option<Permission>,
    /// A setting of the agent, such as model=... You can use this more than once
    #[arg(long, value_name = "SETTING=VALUE", value_parser = setting)]
    pub set: Vec<(String, String)>,
    /// Save a job with Full access without a question
    #[arg(long)]
    pub anyway: bool,
    pub message: String,
}

#[derive(Debug, Args)]
pub struct When {
    #[command(flatten)]
    pub days: Days,
    /// The time of the day, such as 07:15
    #[arg(long)]
    pub time: Option<String>,
    /// The time zone, such as Europe/Berlin. That of this machine is used when
    /// you leave this out
    #[arg(long)]
    pub zone: Option<String>,
}

/// Exactly one of these.
#[derive(Debug, Args)]
#[group(required = true, multiple = false)]
pub struct Days {
    /// Every day
    #[arg(long, requires = "time")]
    pub daily: bool,
    /// On these days, such as mon-fri or mon,wed,sat
    #[arg(long, requires = "time")]
    pub days: Option<String>,
    /// Only once, on this date, such as 2026-12-24
    #[arg(long, value_name = "DATE", requires = "time")]
    pub once: Option<String>,
    /// Every 1 to 24 hours from now on, such as 6h
    #[arg(long, value_name = "HOURS", conflicts_with = "time")]
    pub every: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum JobCommand {
    /// Start a job now. Its next time stays the same
    Run { job: String },
    /// Change what the agent of a job may do without asking. A run that already
    /// started keeps its mode
    Change {
        job: String,
        /// Full access is what some agents call YOLO
        #[arg(long, value_name = "MODE", value_parser = modes())]
        permission: Permission,
        /// Save a job with Full access without a question
        #[arg(long)]
        anyway: bool,
    },
    /// Start no new runs until you resume it
    Pause { job: String },
    /// Start new runs again, from the next time on
    Resume { job: String },
    /// Remove a job and stop its active run
    Remove {
        job: String,
        /// Delete the job's sessions, workspaces and branches on this machine
        #[arg(long)]
        delete_here: bool,
        /// Delete unchanged branches that Essorun pushed for this job
        #[arg(long)]
        delete_on_github: bool,
        /// Skip warnings about work that can be lost
        #[arg(long)]
        anyway: bool,
    },
    /// Retry a failed step. If all checks failed, check the saved commit once
    Retry {
        /// The name of the job, or the first letters of a run
        job: String,
        /// One of the runs of the job, by its first letters. The newest one is used
        /// when you leave this out
        #[arg(long)]
        run: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, Subcommand)]
pub enum ConnectorsCommand {
    /// Install or update them. This needs Node.js and the internet
    Install,
}

#[derive(Debug, Clone, Copy, Subcommand)]
pub enum DaemonCommand {
    /// Install the connectors, and start Essorun together with this machine
    Install,
    /// Stop it and do not start it any more. Your sessions stay
    Uninstall,
    Start,
    Stop,
    /// Show whether it runs
    Status,
}

fn id(text: &str) -> Result<Id, String> {
    Id::try_from(text.to_owned()).map_err(|error| error.to_string())
}

/// The help and the errors list the words.
fn modes() -> impl TypedValueParser<Value = Permission> {
    PossibleValuesParser::new(Permission::ALL.map(Permission::word))
        .map(|word| Permission::from_word(&word).expect("only these words are possible"))
}

fn setting(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        // The agents call it a setting too, but Essorun keeps it apart.
        Some(("mode", _)) => Err(
            "choose what the agent may do with --permission at the start, or later with \
             \"essorun permission\" or \"essorun job change\""
                .into(),
        ),
        Some((name, value)) if !name.is_empty() && !value.is_empty() => {
            Ok((name.into(), value.into()))
        }
        _ => Err(format!("write it like this: {text}=...")),
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn the_commands_fit_together() {
        Arguments::command().debug_assert();
    }

    #[test]
    fn a_former_machine_is_the_subject_of_forget_copies() {
        let args =
            Arguments::try_parse_from(["essorun", "forget-copies", "Former machine"]).unwrap();
        assert!(args.machine.is_none());
        assert!(matches!(args.command, Command::ForgetCopies { name } if name == "Former machine"));
    }

    #[test]
    fn a_setting_has_a_name_and_a_value() {
        assert_eq!(setting("a=b=c"), Ok(("a".into(), "b=c".into())));
        assert!(setting("a").is_err() && setting("=b").is_err());
        assert!(
            setting("mode=full-access")
                .unwrap_err()
                .contains("--permission")
        );
    }
}
