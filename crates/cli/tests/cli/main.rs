//! Runs both real programs, `essorun` and `essorun-daemon`, with the fake agent.

mod connectors;
mod jobs;
mod machine;
mod programs;

#[test]
fn pair_takes_a_server_address() {
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_essorun"))
        .args(["pair", "--help"])
        .output()
        .unwrap();
    assert!(result.status.success());
    assert!(String::from_utf8_lossy(&result.stdout).contains("--server"));
}
mod questions;
mod service;
mod sessions;
mod terminal;
