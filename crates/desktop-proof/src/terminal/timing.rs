//! Records key and frame timings without recording input.

use gpui_kit::{App, Global};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

const QUIET: Duration = Duration::from_millis(100);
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
            let overlapping = sent - waiting.sent <= RESPONSE_WINDOW;
            if let Some(index) = waiting.sample {
                log.keys[index].1 = if overlapping {
                    KeySample::Skipped
                } else {
                    KeySample::Unanswered
                };
            }
            busy |= overlapping;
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
        timing.key(at(100), at(101), Some(zero));
        timing.painted(at(105), frame, None);
        timing.painted(at(106), frame, Some(at(100))); // Earlier output reached paint late.
        assert_eq!(samples.read(None, at(106)).pending, 1);
        timing.painted(at(108), frame, Some(at(107)));

        timing.key(at(160), at(160), Some(at(107))); // Recent output.
        timing.painted(at(162), frame, Some(at(161)));
        timing.key(at(300), at(300), Some(at(161)));
        timing.key(at(301), at(301), Some(at(161))); // Two keys waiting.
        timing.painted(at(302), frame, Some(at(301)));

        timing.key(at(450), at(450), Some(at(301)));
        assert_eq!(samples.read(None, at(2500)).unanswered, 1);
        timing.painted(at(2501), frame, Some(at(2500)));
        timing.key(at(2700), at(2700), Some(at(2500)));
        timing.key(at(4800), at(4800), Some(at(2500)));
        drop(timing);

        let mut another = Timing::register(samples.clone());
        another.key(at(5000), at(5000), None);
        another.painted(at(5004), frame, Some(at(5003)));
        let totals = samples.read(None, at(5004));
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
}
