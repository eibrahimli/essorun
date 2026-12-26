//! Numbers from the running app, for the option `--report`: when the window
//! was there, and how regularly the screen got a new picture.

use crate::terminal;
use gpui_kit::{App, Global, Window};
use std::time::{Duration, Instant};

/// The times of the pictures that the screen asked for.
pub struct Report {
    start: Instant,
    last: Option<Instant>,
    gaps: Vec<Duration>,
}

impl Global for Report {}

impl Report {
    pub fn new(start: Instant) -> Self {
        Self {
            start,
            last: None,
            gaps: Vec::new(),
        }
    }

    /// The window is there and has drawn its first picture.
    pub fn window_is_ready(&self) {
        println!("Window ready after {} ms", self.start.elapsed().as_millis());
    }

    fn picture(&mut self, now: Instant) {
        if let Some(last) = self.last.replace(now) {
            self.gaps.push(now - last);
        }
    }
}

/// Notes every picture from now on, until the window closes.
pub fn watch(window: &Window) {
    window.on_next_frame(|window, cx| {
        cx.global_mut::<Report>().picture(Instant::now());
        watch(window);
    });
}

/// Prints the numbers. It never prints anything that the user wrote.
pub fn print(cx: &App) {
    let Some(report) = cx.try_global::<Report>() else {
        return;
    };
    match Summary::of(&report.gaps) {
        Some(summary) => println!("Time between two pictures: {summary}"),
        None => println!("The screen asked for no pictures, because the window was hidden."),
    }
    print_keys(cx);
}

/// Prints how long the terminals needed to show a typed letter.
fn print_keys(cx: &App) {
    let delays = terminal::delays(cx);
    let answered: Vec<_> = delays.keys.iter().copied().flatten().collect();
    if let Some(summary) = Summary::of(&answered) {
        println!("From a key in the terminal to its picture: {summary}");
        println!(
            "Not counted, because other keys or output came at the same time: {}. \
             Over 2 seconds: {}. Without an answer: {}",
            delays.skipped,
            delays.late.len(),
            delays.unanswered
        );
    }
}

/// The middle value, the slow ones and the slowest one of many times.
#[derive(Debug, PartialEq, Eq)]
pub struct Summary {
    pub count: usize,
    pub median: Duration,
    pub slow: Duration,
    pub very_slow: Duration,
    pub worst: Duration,
    /// How many were longer than one and a half times the median.
    pub late: usize,
}

impl Summary {
    pub fn of(times: &[Duration]) -> Option<Self> {
        let mut times = times.to_vec();
        times.sort_unstable();
        let at = |part: usize| times[(times.len() - 1) * part / 100];
        let worst = *times.last()?;
        let median = at(50);
        Some(Self {
            count: times.len(),
            median,
            slow: at(95),
            very_slow: at(99),
            worst,
            late: times.iter().filter(|time| **time > median * 3 / 2).count(),
        })
    }
}

impl std::fmt::Display for Summary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ms = |time: Duration| time.as_secs_f64() * 1000.;
        write!(
            f,
            "median {:.2} ms, 95 of 100 below {:.2} ms, 99 of 100 below {:.2} ms, \
             worst {:.2} ms, {} of {} late",
            ms(self.median),
            ms(self.slow),
            ms(self.very_slow),
            ms(self.worst),
            self.late,
            self.count
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_summary_names_the_slow_times() {
        assert_eq!(Summary::of(&[]), None);
        let mut times = vec![Duration::from_millis(8); 99];
        times.push(Duration::from_millis(40));
        let summary = Summary::of(&times).unwrap();
        assert_eq!(summary.median, Duration::from_millis(8));
        assert_eq!(summary.very_slow, Duration::from_millis(8));
        assert_eq!(summary.worst, Duration::from_millis(40));
        assert_eq!((summary.late, summary.count), (1, 100));
    }

    #[test]
    fn the_first_picture_has_no_gap() {
        let start = Instant::now();
        let mut report = Report::new(start);
        report.picture(start);
        report.picture(start + Duration::from_millis(8));
        report.picture(start + Duration::from_millis(16));
        assert_eq!(report.gaps, [Duration::from_millis(8); 2]);
    }
}
