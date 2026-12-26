#[cfg(target_os = "macos")]
mod app;
#[cfg(target_os = "macos")]
mod buttons;
#[cfg(target_os = "macos")]
mod cards;
#[cfg(target_os = "macos")]
mod controls;
#[cfg(target_os = "macos")]
mod drawings;
#[cfg(target_os = "macos")]
mod list_on_the_left;
#[cfg(target_os = "macos")]
mod look;
#[cfg(target_os = "macos")]
mod menus_and_windows;
#[cfg(target_os = "macos")]
mod message_boxes;
#[cfg(target_os = "macos")]
mod rows_of_a_page;
#[cfg(target_os = "macos")]
mod status_marks;
#[cfg(target_os = "macos")]
mod tabs;

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    app::run()
}

#[cfg(not(target_os = "macos"))]
fn main() {}
