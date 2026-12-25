//! The program that runs in the background. `essorun daemon install` starts it
//! together with the machine.

use std::process::ExitCode;

use clap::Parser;

/// Runs Essorun in the background and starts the agents. Use the program
/// "essorun" to talk to it.
#[derive(Parser)]
#[command(version)]
struct Arguments {}

fn main() -> ExitCode {
    let Arguments {} = Arguments::parse();
    essorun_daemon::run_until_stopped()
}
