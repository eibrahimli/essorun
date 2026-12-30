//! The command-line tool `essorun`.
//!
//! - `arguments`: the commands. `commands`: what they do.
//! - `line`: talks to the daemon on this machine.
//! - `open` and `story`: show and follow a session. `question`: its questions.
//! - `typing`: reads what the user types into a terminal.
//! - `screen` and `clean`: the only way to the terminal, which makes every text
//!   safe.
//! - `jobs`: the commands for work that starts by itself.
//! - `connectors`: installs what Essorun needs to talk to the agents.
//! - `service`: starts the daemon together with the machine.

mod arguments;
mod attachments;
mod clean;
mod commands;
mod computer;
mod connectors;
mod jobs;
mod line;
mod open;
mod question;
mod screen;
mod service;
mod story;
mod typing;

use std::{
    ffi::{OsStr, OsString},
    process::ExitCode,
};

use clap::Parser;
use essorun_core::address::ServerAddress;

const SERVER_LINE_HINT: &str = "Give the server line after --server.";

#[doc(hidden)]
pub fn run(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let args: Vec<_> = args.into_iter().collect();
    let parsed = arguments::Arguments::try_parse_from(&args);
    // Clap can echo an argument before its value parser runs, including in
    // suggestions. Suppress that diagnostic for a misplaced server line.
    let mut secret_args = args
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, arg)| may_hold_server_keys(arg));
    let mut misplaced = false;
    if let Some((index, arg)) = secret_args.next() {
        let server_value = arg.to_str().and_then(|arg| {
            arg.strip_prefix("--server=")
                .or_else(|| (args[index - 1] == "--server").then_some(arg))
        });
        let only_server_value = secret_args.next().is_none() && server_value.is_some();
        let server = parsed
            .as_ref()
            .ok()
            .and_then(|parsed| match &parsed.command {
                arguments::Command::Setup(setup) => Some(&setup.server),
                arguments::Command::Pair { server, .. } => Some(server),
                _ => None,
            });
        misplaced = !only_server_value || !server.is_some_and(|server| server.keys().is_some());
        if misplaced && parsed.is_err() {
            if only_server_value
                && let Some(error) =
                    server_value.and_then(|value| value.parse::<ServerAddress>().err())
            {
                screen::error(&sentence(&error.to_string()));
            }
            screen::error(SERVER_LINE_HINT);
            return ExitCode::from(2);
        }
    }
    let arguments = match parsed {
        Ok(arguments) => arguments,
        Err(error) => {
            // This is also the way of `--help`. It can repeat what was typed.
            let text = error.render().to_string();
            if error.use_stderr() {
                screen::error(text.trim_end());
            } else {
                screen::piece(&text);
            }
            return ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(2));
        }
    };
    // A selector or a pairing name can be printed or persisted as an identity.
    // Free text and paths go through their normal commands after parsing.
    let pairing_name = match &arguments.command {
        arguments::Command::Setup(setup) => setup.name.as_ref(),
        arguments::Command::Pair { name, .. } => name.as_ref(),
        _ => None,
    };
    if arguments
        .machine
        .as_deref()
        .is_some_and(|name| may_hold_server_keys(OsStr::new(name)))
        || pairing_name.is_some_and(|name| may_hold_server_keys(OsStr::new(name.as_str())))
    {
        screen::error(SERVER_LINE_HINT);
        return ExitCode::from(2);
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let ended = match runtime {
        Ok(runtime) => runtime.block_on(commands::run(arguments)),
        Err(error) => Err(line::Trouble::text(error)),
    };
    // A thread may still wait for the terminal, so nothing waits for it here.
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        // A command can repeat the offending value after parsing, for example
        // when a session selector does not match anything.
        Err(_) if misplaced => {
            screen::error(SERVER_LINE_HINT);
            ExitCode::FAILURE
        }
        Err(trouble) => {
            screen::error(&sentence(&trouble.to_string()));
            ExitCode::FAILURE
        }
    }
}

fn may_hold_server_keys(value: &OsStr) -> bool {
    let resembles_key = |part: &str| {
        let part = part.trim_end_matches(['\'', '"', ')', ']', ',', '.', ';']);
        part.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && (27..=29).contains(&part.bytes().filter(|byte| *byte != b'-').count())
    };
    value.to_string_lossy().split_whitespace().any(|word| {
        let parts = word.split('/').skip(1);
        parts
            .clone()
            .zip(parts.skip(1))
            .any(|(server, door)| resembles_key(server) && resembles_key(door))
    })
}

/// The errors begin with a small letter, so that they fit into longer ones.
fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(|first| first.to_uppercase().to_string());
    let text = first.unwrap_or_default() + letters.as_str();
    if text.ends_with(['.', '!', '?']) || text.contains('\n') {
        text
    } else {
        text + "."
    }
}
