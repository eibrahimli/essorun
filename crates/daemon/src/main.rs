//! The program that runs in the background. `essorun daemon install` starts it
//! together with the machine.

use std::process::ExitCode;

use clap::Parser;
use nix::sys::stat::{Mode, umask};

/// Runs Essorun in the background and starts the agents. Use the program
/// "essorun" to talk to it.
#[derive(Parser)]
#[command(version)]
struct Arguments {}

fn main() -> ExitCode {
    let Arguments {} = Arguments::parse();
    essorun_daemon::log::only_places_of_faults();
    // Everything that is made here is only for the user.
    umask(Mode::from_bits_truncate(0o077));
    essorun_daemon::own_group::enter();
    // The daemon mostly waits, so two threads are enough.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(8)
        .enable_all()
        .build();
    let ended = match runtime {
        Ok(runtime) => {
            let ended = runtime.block_on(essorun_daemon::run());
            runtime.shutdown_timeout(essorun_daemon::LAST_WAIT);
            ended.map_err(|error| error.to_string())
        }
        Err(error) => Err(error.to_string()),
    };
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("essorun: {error}");
            ExitCode::FAILURE
        }
    }
}
