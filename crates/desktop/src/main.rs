//! The Mac window. `list` shows the machines and sessions, and `parts` holds
//! the tabs and splits. Each folder in `pages` owns one kind of tab.
//! Pages read the AppState entity, call its actions and subscribe to Change
//! events for what they show. The daemon is only reached through AppState.

#[cfg(target_os = "macos")]
mod app;
#[cfg(target_os = "macos")]
mod dialogs;
#[cfg(target_os = "macos")]
mod list;
#[cfg(target_os = "macos")]
mod pages;
#[cfg(target_os = "macos")]
mod parts;
#[cfg(all(test, target_os = "macos"))]
mod testing;

#[cfg(target_os = "macos")]
fn main() {
    match app::Options::read(std::env::args().skip(1)) {
        Ok(Some(options)) => app::run(options),
        Ok(None) => println!("essorun-desktop [--light | --dark] [--entries N] [--writing]"),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}
