//! Keeps a bounded sample of key and frame timings without recording input.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const SAMPLES: usize = 4096;
const RESPONSE_WINDOW: Duration = Duration::from_secs(2);

/// How long a frame spent in the terminal's prepaint and paint callbacks.
#[allow(dead_code, reason = "Read by the proof's measurement caller")]
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameTime {
    pub prepare: Duration,
    pub paint: Duration,
}

/// Recent timings in order. An empty key sample has no observed screen change.
#[allow(dead_code, reason = "Read by the proof's measurement caller")]
#[derive(Clone, Debug, Default)]
pub struct Delays {
    pub keys: Vec<Option<Duration>>,
    pub frames: Vec<FrameTime>,
}

#[derive(Default)]
pub(super) struct Timing {
    keys: VecDeque<(Instant, Option<Duration>)>,
    frames: VecDeque<FrameTime>,
}

impl Timing {
    pub fn key(&mut self, time: Instant) {
        push(&mut self.keys, (time, None));
    }

    pub fn painted(&mut self, time: Instant, frame: FrameTime, response: bool) {
        if response {
            for (start, delay) in self.keys.iter_mut().rev() {
                let elapsed = time.saturating_duration_since(*start);
                if delay.is_some() || elapsed > RESPONSE_WINDOW {
                    break;
                }
                *delay = Some(elapsed);
            }
        }
        push(&mut self.frames, frame);
    }

    #[allow(dead_code, reason = "Read through the proof's measurement API")]
    pub fn read(&self) -> Delays {
        Delays {
            keys: self.keys.iter().map(|(_, delay)| *delay).collect(),
            frames: self.frames.iter().copied().collect(),
        }
    }
}

fn push<T>(samples: &mut VecDeque<T>, value: T) {
    if samples.len() == SAMPLES {
        samples.pop_front();
    }
    samples.push_back(value);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_changed_output_frame_finishes_pending_keys() {
        let start = Instant::now();
        let mut samples = Timing::default();
        samples.key(start);
        samples.painted(
            start + Duration::from_millis(8),
            FrameTime::default(),
            false,
        );
        assert_eq!(samples.read().keys, [None]);
        samples.key(start + Duration::from_millis(9));
        samples.painted(
            start + Duration::from_millis(12),
            FrameTime::default(),
            true,
        );
        assert_eq!(
            samples.read().keys,
            [
                Some(Duration::from_millis(12)),
                Some(Duration::from_millis(3))
            ]
        );
        samples.key(start + Duration::from_millis(20));
        samples.painted(start + Duration::from_secs(3), FrameTime::default(), true);
        assert_eq!(samples.read().keys[2], None);
    }
}
