//! Short labels for the project and its session counts.

pub fn summary(machines: &[&str], open: usize, earlier: usize) -> String {
    let places = match machines.split_last() {
        None => String::new(),
        Some((last, [])) => format!("On {last}. "),
        Some((last, rest)) => format!("On {} and {last}. ", rest.join(", ")),
    };
    let open = match open {
        0 => "No open sessions".into(),
        1 => "1 open session".into(),
        n => format!("{n} open sessions"),
    };
    let earlier = match earlier {
        0 => "no earlier ones".into(),
        1 => "1 earlier one".into(),
        n => format!("{n} earlier ones"),
    };
    format!("{places}{open}, {earlier}.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_summary_uses_the_project_machines_and_the_right_number_of_sessions() {
        assert_eq!(summary(&[], 0, 0), "No open sessions, no earlier ones.");
        assert_eq!(
            summary(&["Mac"], 1, 1),
            "On Mac. 1 open session, 1 earlier one."
        );
        assert_eq!(
            summary(&["VPS", "Mac"], 3, 12),
            "On VPS and Mac. 3 open sessions, 12 earlier ones."
        );
    }
}
