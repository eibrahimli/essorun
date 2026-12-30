//! The command-line tool `essorun`.
//!
//! - `arguments`: the commands. `commands`: what they do.
//! - `line`: talks to the daemon on this machine.
//! - `open` and `story`: show and follow a session. `question`: its questions.
//! - `typing`: reads what the user types into a terminal.
//! - `screen` and `clean`: the only way to the terminal, which makes every text
//!   safe. `keys`: keeps server keys out of the errors.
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
mod keys;
mod line;
mod open;
mod question;
mod screen;
mod service;
mod story;
mod typing;

use std::{ffi::OsString, process::ExitCode};

use clap::Parser;
use essorun_core::address::ServerAddress;

const SERVER_LINE_HINT: &str = "Give the server line after --server.";

#[doc(hidden)]
pub fn run(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let args: Vec<_> = args.into_iter().collect();
    let arguments = match arguments::Arguments::try_parse_from(&args) {
        Ok(arguments) => arguments,
        Err(error) => {
            // This is also the way of `--help`.
            let text = clean::text(&error.render().to_string());
            if error.use_stderr() {
                screen::error(key_error(&args, &text).unwrap_or(text).trim_end());
            } else {
                screen::piece(&text);
            }
            return ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(2));
        }
    };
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
        Err(trouble) => {
            let text = clean::text(&sentence(&trouble.to_string()));
            match keys::hide(&text) {
                // The rest can hold a saved ID, or say what may have happened.
                Some(text) => {
                    screen::error(&text);
                    screen::error(SERVER_LINE_HINT);
                }
                None => screen::error(&text),
            }
            ExitCode::FAILURE
        }
    }
}

/// What to print instead of an error of clap that repeats a piece of a key.
fn key_error(args: &[OsString], text: &str) -> Option<String> {
    let args: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let after = |place: usize| place > 0 && args[place - 1] == "--server";
    let mut broken = None;
    let mut rest_is_shown = false;
    for (place, arg) in args.iter().enumerate() {
        let server = arg
            .strip_prefix("--server=")
            .or_else(|| after(place).then_some(arg));
        let wrong = server.and_then(|line| line.parse::<ServerAddress>().err());
        if server.is_some() && wrong.is_none() || keys::hide(arg).is_none() {
            continue;
        }
        broken = broken.or(wrong);
        // A space in the line cuts it, and its end can be too short to be known.
        rest_is_shown |= args.get(place + 1).is_some_and(|next| {
            !next.starts_with("--") && keys::has_group(next) && text.contains(next.as_ref())
        });
    }
    if let Some(error) = broken {
        return Some(sentence(&error.to_string()));
    }
    (rest_is_shown || keys::hide(text).is_some()).then(|| SERVER_LINE_HINT.to_owned())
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
