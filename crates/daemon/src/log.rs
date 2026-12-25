//! What the daemon writes to its log. A session never gets into it: these
//! functions only take texts that are written in our own code, names that are
//! made up by chance, and errors that are known to hold no text of a session.

use essorun_core::id::Id;
use tokio::sync::Notify;

static FAULT: Notify = Notify::const_new();

pub fn line(what: &'static str) {
    eprintln!("essorun: {what}");
}

pub fn session(id: &Id, what: &'static str) {
    eprintln!("essorun: session {id}: {what}");
}

/// The errors of the store say nothing about the content.
pub fn store(what: &'static str, error: &essorun_store::Error) {
    eprintln!("essorun: {what}: {error}");
}

/// A fault in our own code. The normal message could quote a text, so only the
/// place is written. [`fault`] tells the rest of the daemon.
pub fn only_places_of_faults() {
    std::panic::set_hook(Box::new(|fault| {
        match fault.location() {
            Some(place) => eprintln!(
                "essorun: there is a fault in the program at {}:{}",
                place.file(),
                place.line()
            ),
            None => eprintln!("essorun: there is a fault in the program"),
        }
        FAULT.notify_one();
    }));
}

/// Waits until there was a fault in any thread, also when it was earlier.
pub async fn fault() {
    FAULT.notified().await;
}
