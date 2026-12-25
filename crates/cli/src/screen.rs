//! The only place that prints. Everything is made safe for the terminal first.

use std::io::{ErrorKind, Write};

use essorun_core::api::Reply;

use crate::clean;

/// Prints text without a line break at the end.
pub fn piece(text: &str) {
    print(&clean::text(text));
}

pub fn line(text: &str) {
    print(&(clean::text(text) + "\n"));
}

/// One line for programs. It is the same JSON that the daemon sends.
pub fn json(reply: &Reply) {
    // The words of the daemon can always be written as JSON.
    let text = serde_json::to_string(reply).unwrap_or_default();
    print(&(clean::json(&text) + "\n"));
}

pub fn error(text: &str) {
    let _ = writeln!(std::io::stderr(), "{}", clean::text(text));
}

fn print(text: &str) {
    let mut out = std::io::stdout().lock();
    let printed = out.write_all(text.as_bytes()).and_then(|()| out.flush());
    if let Err(error) = printed {
        // Nobody reads it any more, as in `essorun list | head -1`.
        let code = if error.kind() == ErrorKind::BrokenPipe {
            0
        } else {
            1
        };
        crate::typing::put_back();
        std::process::exit(code);
    }
}
