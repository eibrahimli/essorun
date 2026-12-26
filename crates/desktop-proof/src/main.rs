//! Step M1 of the plan for the Mac app: a small program that answers four
//! questions about look and speed, terminals, writing and resources.
//! It is removed when M3 has replaced it.

#[cfg(target_os = "macos")]
mod app;
#[cfg(target_os = "macos")]
mod look;
#[cfg(target_os = "macos")]
mod report;
#[cfg(target_os = "macos")]
mod terminal;
#[cfg(all(test, target_os = "macos"))]
mod testing;
#[cfg(target_os = "macos")]
mod window;
#[cfg(target_os = "macos")]
mod writing;

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    let start = std::time::Instant::now();
    match app::Options::read(std::env::args().skip(1)) {
        Ok(options) => {
            app::run(options, start);
            std::process::ExitCode::SUCCESS
        }
        Err(problem) => {
            eprintln!("{problem}\n\n{}", app::HELP);
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("This program runs only on a Mac.");
}
