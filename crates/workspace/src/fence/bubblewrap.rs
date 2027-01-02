//! The oldest bubblewrap that can prevent new user namespaces inside the fence.

use std::{path::Path, time::Instant};

use super::query::{LONGEST, output};

pub fn version_problem(program: &Path) -> Option<String> {
    let output = output(program, &["--version"], Instant::now() + LONGEST);
    let version = output
        .as_deref()
        .and_then(|text| text.trim().strip_prefix("bubblewrap "))
        .and_then(|version| {
            let mut numbers = version.split('.');
            Some((
                numbers.next()?.parse::<u32>().ok()?,
                numbers.next()?.parse::<u32>().ok()?,
            ))
        });
    let Some(version) = version else {
        return Some("Essorun could not check the version of bubblewrap".into());
    };
    (version < (0, 8)).then(|| {
        "Essorun needs bubblewrap 0.8 or newer to prevent new user namespaces inside the sandbox".into()
    })
}
