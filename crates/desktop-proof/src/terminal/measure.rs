//! Measures terminal input and changed frames in hidden windows.

use super::{
    Terminal,
    pictures::{open, output, wait},
};
use crate::{look::Theme, testing::Hidden};
use gpui_kit::{Entity, Keystroke, test::TestWindowExt as _};
use std::{
    thread,
    time::{Duration, Instant},
};

/// Looks for something to draw so often that the pace hides no delay.
const AT_ONCE: Duration = Duration::from_micros(200);
/// The pace of the screen in the maintainer's Mac.
const SCREEN_120: Duration = Duration::from_micros(8_333);

#[test]
#[ignore = "takes about 80 seconds and reports real-time measurements"]
fn measure_keys() {
    let quiet_interval = Duration::from_millis(600);
    let quiet_keys = 60;
    let quiet_duration = quiet_interval * quiet_keys;
    let (mut hidden, terminal) = open(
        Theme::Dark,
        "/bin/stty raw -echo; printf 'ready'; exec /bin/cat",
    );
    wait(&mut hidden, |cx| output(&terminal, cx).contains("ready"));
    thread::sleep(quiet_interval);
    let quiet = measure(
        &mut hidden,
        &terminal,
        quiet_duration,
        quiet_keys as usize,
        quiet_interval,
        AT_ONCE,
    );
    report_measurement("cat, drawn at once", &quiet);
    assert_eq!(quiet.sent, quiet_keys as usize);
    assert!(quiet.delays.keys.iter().any(Option::is_some));
    drop(terminal);
    drop(hidden);

    let (mut hidden, terminal) = open(
        Theme::Dark,
        "/bin/stty raw -echo; printf 'ready'; exec /bin/cat",
    );
    wait(&mut hidden, |cx| output(&terminal, cx).contains("ready"));
    thread::sleep(quiet_interval);
    let paced = measure(
        &mut hidden,
        &terminal,
        quiet_duration,
        quiet_keys as usize,
        quiet_interval,
        SCREEN_120,
    );
    report_measurement("cat, drawn 120 times a second", &paced);
    assert_eq!(paced.sent, quiet_keys as usize);
    assert!(paced.delays.keys.iter().any(Option::is_some));
    drop(terminal);
    drop(hidden);

    let (mut hidden, terminal) = open(
        Theme::Dark,
        r#"
        /bin/stty raw echo
        printf ready
        IFS= read -r line
        i=0
        while :; do
            printf '\r\n\033[3%smScrolling coloured output %s\033[0m' "$((i % 7 + 1))" "$i"
            i=$((i + 1))
            if [ "$((i % 256))" -eq 0 ]; then /bin/sleep 0.01; fi
        done
        "#,
    );
    wait(&mut hidden, |cx| output(&terminal, cx).contains("ready"));
    hidden.update(|_, cx| {
        assert!(
            terminal
                .read(cx)
                .session
                .as_ref()
                .unwrap()
                .write(vec![b'\n'])
        );
    });
    wait(&mut hidden, |cx| {
        output(&terminal, cx).contains("Scrolling")
    });
    let busy = measure(
        &mut hidden,
        &terminal,
        Duration::from_secs(5),
        42,
        Duration::from_millis(120),
        SCREEN_120,
    );
    println!("scrolling output");
    report_pictures(&busy);
    assert!(busy.pictures > 0);
}

struct Measurement {
    sent: usize,
    delays: super::Delays,
    longest_gap: Duration,
    pictures: usize,
    duration: Duration,
}

fn measure(
    hidden: &mut Hidden,
    terminal: &Entity<Terminal>,
    duration: Duration,
    keys: usize,
    key_interval: Duration,
    frame_interval: Duration,
) -> Measurement {
    let start = Instant::now();
    let deadline = start + duration;
    let mut next_key = start;
    let mut last_picture = start;
    let mut longest_gap = Duration::ZERO;
    let mut frames = Vec::new();
    let mut sent = 0;
    while Instant::now() < deadline {
        let tick = Instant::now();
        let picture = hidden.update(|window, cx| {
            if sent < keys && tick >= next_key {
                assert!(window.dispatch_keystroke(Keystroke::parse("x").unwrap(), cx));
                sent += 1;
                next_key += key_interval;
            }
            window.render_frame(cx);
            terminal.read(cx).timing.last_picture
        });
        if let Some((picture, frame)) = picture.filter(|(picture, _)| *picture > last_picture) {
            longest_gap = longest_gap.max(picture - last_picture);
            last_picture = picture;
            frames.push(frame);
        }
        let next = if sent < keys {
            (tick + frame_interval).min(next_key)
        } else {
            tick + frame_interval
        };
        thread::sleep(next.min(deadline).saturating_duration_since(Instant::now()));
    }
    let end = Instant::now();
    let mut delays = hidden.update(|_, cx| super::delays(cx));
    delays.frames = frames;
    Measurement {
        sent,
        pictures: delays.frames.len(),
        delays,
        longest_gap: longest_gap.max(end - last_picture),
        duration: end - start,
    }
}

fn percentiles(label: &str, durations: impl Iterator<Item = Duration>) {
    let mut ms: Vec<_> = durations.map(|value| value.as_secs_f64() * 1000.).collect();
    ms.sort_by(f64::total_cmp);
    if ms.is_empty() {
        println!("  {label}: no samples");
        return;
    }
    let rank = |percent: usize| ms[(ms.len() * percent).div_ceil(100) - 1];
    let median = f64::midpoint(ms[(ms.len() - 1) / 2], ms[ms.len() / 2]);
    println!(
        "  {label} (n={}): median {:.3}, p95 {:.3}, p99 {:.3}, worst {:.3} ms",
        ms.len(),
        median,
        rank(95),
        rank(99),
        rank(100),
    );
}

fn report_measurement(name: &str, measurement: &Measurement) {
    let delays = &measurement.delays;
    println!(
        "{name}: {} keys, {} skipped, {} late, {} unanswered, {} pending",
        measurement.sent,
        delays.skipped,
        delays.late.len(),
        delays.unanswered,
        delays.pending,
    );
    percentiles(
        "key handler to end of paint",
        delays
            .keys
            .iter()
            .copied()
            .flatten()
            .chain(delays.late.iter().copied()),
    );
    report_pictures(measurement);
}

fn report_pictures(measurement: &Measurement) {
    println!(
        "  {} changed pictures in {:.2}s",
        measurement.pictures,
        measurement.duration.as_secs_f64()
    );
    let frames = &measurement.delays.frames;
    percentiles(
        "prepare changed picture",
        frames.iter().map(|frame| frame.prepare),
    );
    percentiles(
        "paint changed picture",
        frames.iter().map(|frame| frame.paint),
    );
    percentiles(
        "prepare plus paint",
        frames.iter().map(|frame| frame.prepare + frame.paint),
    );
    println!(
        "  longest gap between changed pictures: {:.3} ms",
        measurement.longest_gap.as_secs_f64() * 1000.
    );
}
