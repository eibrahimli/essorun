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

const SERVER_LINE_HINT: &str = "Give the server line after --server.";

#[doc(hidden)]
pub fn run(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let mut args = args.into_iter();
    let executable = args.next();
    let arguments =
        match arguments::Arguments::try_parse_from(executable.iter().cloned().chain(args)) {
            Ok(arguments) => arguments,
            Err(mut error) => {
                // This is also the way of `--help`.
                if error.use_stderr() {
                    if let Some(message) =
                        arguments::private_argument_error(&mut error, executable.as_deref())
                    {
                        screen::error(&message);
                    } else {
                        print_error(clean::text(&error.render().to_string()).trim_end());
                    }
                } else {
                    screen::piece(&clean::text(&error.render().to_string()));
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
            print_error(&clean::text(&sentence(&trouble.to_string())));
            ExitCode::FAILURE
        }
    }
}

fn print_error(text: &str) {
    if let Some(hidden) = keys::hide(text) {
        screen::error(&hidden);
        screen::error(SERVER_LINE_HINT);
    } else {
        screen::error(text);
    }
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
