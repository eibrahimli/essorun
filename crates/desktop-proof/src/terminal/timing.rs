//! Records key and frame timings without recording input.

use gpui_kit::{App, Global};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

const QUIET: Duration = Duration::from_millis(500);
const OVERLAP_GRACE: Duration = Duration::from_millis(100);
const RESPONSE_WINDOW: Duration = Duration::from_secs(2);

/// How long a frame spent in the terminal's prepaint and paint callbacks.
#[allow(dead_code, reason = "Read by the proof's measurement caller")]
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameTime {
    pub prepare: Duration,
    pub paint: Duration,
}

/// Key timings from the handler to the end of painting changed output.
///
/// This proxy excludes the event queue before the handler, the GPU, the next
/// screen refresh and the display. Only keys sent after quiet output and
/// without overlapping input are sampled.
#[allow(dead_code, reason = "Read by the proof's measurement caller")]
#[derive(Clone, Debug, Default)]
pub struct Delays {
    /// Completed samples have a delay here if they finished within two seconds.
    pub keys: Vec<Option<Duration>>,
    pub frames: Vec<FrameTime>,
    pub late: Vec<Duration>,
    pub unanswered: usize,
    pub pending: usize,
    pub skipped: usize,
}

#[derive(Clone, Default)]
pub(super) struct Samples(Rc<RefCell<Log>>);

impl Global for Samples {}

enum KeySample {
    Pending(Instant),
    Answered(Duration),
    Unanswered,
    Skipped,
}

#[derive(Default)]
struct Log {
    terminals: usize,
    keys: Vec<(usize, KeySample)>,
    frames: Vec<(usize, FrameTime)>,
}

impl Samples {
    pub fn all(&self) -> Delays {
        self.read(None, Instant::now())
    }

    fn read(&self, terminal: Option<usize>, now: Instant) -> Delays {
        let log = self.0.borrow();
        let includes = |id| terminal.is_none_or(|terminal| terminal == id);
        let mut delays = Delays::default();
        for (id, sample) in &log.keys {
            if !includes(*id) {
                continue;
            }
            match *sample {
                KeySample::Answered(delay) if delay <= RESPONSE_WINDOW => {
                    delays.keys.push(Some(delay));
                    continue;
                }
                KeySample::Answered(delay) => delays.late.push(delay),
                KeySample::Unanswered => delays.unanswered += 1,
                KeySample::Pending(start) if now - start > RESPONSE_WINDOW => {
                    delays.unanswered += 1
                }
                KeySample::Pending(_) => delays.pending += 1,
                KeySample::Skipped => {
                    delays.skipped += 1;
                    continue;
                }
            }
            delays.keys.push(None);
        }
        delays.frames = log
            .frames
            .iter()
            .filter_map(|(id, frame)| includes(*id).then_some(*frame))
            .collect();
        delays
    }
}

struct Waiting {
    sent: Instant,
    sample: Option<usize>,
}

pub(super) struct Timing {
    samples: Samples,
    id: usize,
    waiting: Option<Waiting>,
    #[cfg(test)]
    pub last_picture: Option<(Instant, FrameTime)>,
}

impl Timing {
    pub fn new(cx: &App) -> Self {
        Self::register(cx.global::<Samples>().clone())
    }

    fn register(samples: Samples) -> Self {
        let mut log = samples.0.borrow_mut();
        let id = log.terminals;
        log.terminals += 1;
        drop(log);
        Self {
            samples,
            id,
            waiting: None,
            #[cfg(test)]
            last_picture: None,
        }
    }

    pub fn key(&mut self, start: Instant, sent: Instant, output: Option<Instant>) {
        let mut log = self.samples.0.borrow_mut();
        let mut busy = output.is_some_and(|output| start.saturating_duration_since(output) < QUIET);
        if let Some(waiting) = self.waiting.take() {
            let elapsed = sent - waiting.sent;
            if let Some(index) = waiting.sample {
                log.keys[index].1 = if elapsed <= OVERLAP_GRACE {
                    KeySample::Skipped
                } else {
                    KeySample::Unanswered
                };
            }
            busy |= elapsed <= RESPONSE_WINDOW;
        }

        let sample = log.keys.len();
        let status = if busy {
            KeySample::Skipped
        } else {
            KeySample::Pending(start)
        };
        log.keys.push((self.id, status));
        self.waiting = Some(Waiting {
            sent,
            sample: (!busy).then_some(sample),
        });
    }

    pub fn painted(&mut self, time: Instant, frame: FrameTime, output: Option<Instant>) {
        #[cfg(test)]
        if output.is_some() {
            self.last_picture = Some((time, frame));
        }
        let mut log = self.samples.0.borrow_mut();
        if self
            .waiting
            .as_ref()
            .is_some_and(|waiting| output.is_some_and(|output| output >= waiting.sent))
            && let Some(index) = self.waiting.take().and_then(|waiting| waiting.sample)
            && let KeySample::Pending(start) = log.keys[index].1
        {
            log.keys[index].1 = KeySample::Answered(time - start);
        }
        log.frames.push((self.id, frame));
    }

    #[allow(dead_code, reason = "Read through the proof's measurement API")]
    pub fn read(&self) -> Delays {
        self.samples.read(Some(self.id), Instant::now())
    }
}

impl Drop for Timing {
    fn drop(&mut self) {
        if let Some(index) = self.waiting.take().and_then(|waiting| waiting.sample) {
            self.samples.0.borrow_mut().keys[index].1 = KeySample::Unanswered;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_quiet_keys_overlaps_late_replies_and_missing_replies() {
        let zero = Instant::now();
        let at = |ms| zero + Duration::from_millis(ms);
        let frame = FrameTime::default();
        let samples = Samples::default();
        let mut timing = Timing::register(samples.clone());
        timing.key(at(500), at(501), Some(zero));
        timing.painted(at(505), frame, None);
        timing.painted(at(506), frame, Some(at(500))); // Earlier output reached paint late.
        assert_eq!(samples.read(None, at(506)).pending, 1);
        timing.painted(at(508), frame, Some(at(507)));

        timing.key(at(1006), at(1006), Some(at(507))); // Output 499 ms ago.
        timing.painted(at(1008), frame, Some(at(1007)));
        timing.key(at(1507), at(1507), Some(at(1007)));
        timing.key(at(1508), at(1508), Some(at(1007))); // Two keys waiting.
        timing.painted(at(1509), frame, Some(at(1508)));

        timing.key(at(2008), at(2008), Some(at(1508)));
        assert_eq!(samples.read(None, at(4058)).unanswered, 1);
        timing.painted(at(4059), frame, Some(at(4058)));
        timing.key(at(4558), at(4558), Some(at(4058)));
        timing.key(at(6658), at(6658), Some(at(4058)));
        drop(timing);

        let mut another = Timing::register(samples.clone());
        another.key(at(7000), at(7000), None);
        another.painted(at(7004), frame, Some(at(7003)));
        let totals = samples.read(None, at(7004));
        assert_eq!(
            totals.keys,
            [
                Some(Duration::from_millis(8)),
                None,
                None,
                None,
                Some(Duration::from_millis(4)),
            ]
        );
        assert_eq!(totals.late, [Duration::from_millis(2051)]);
        assert_eq!(totals.unanswered, 2);
        assert_eq!(totals.skipped, 3);
        assert_eq!(totals.pending, 0);
        assert_eq!(totals.frames.len(), 7);
    }

    #[test]
    fn an_overlapping_key_keeps_a_slow_missing_reply_in_the_totals() {
        let first = Instant::now();
        for (elapsed, unanswered, skipped) in [(100, 0, 2), (101, 1, 1)] {
            let second = first + Duration::from_millis(elapsed);
            let samples = Samples::default();
            let mut timing = Timing::register(samples.clone());
            timing.key(first, first, None);
            timing.key(second, second, None);
            timing.painted(second, FrameTime::default(), Some(second));

            let totals = samples.read(None, second);
            assert_eq!(totals.unanswered, unanswered);
            assert_eq!(totals.skipped, skipped);
            assert_eq!(totals.keys, vec![None; unanswered]);
            assert_eq!(totals.pending, 0);
        }
    }
}
