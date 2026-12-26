//! What time it is. The jobs ask only this clock, so a test can move it.

use essorun_core::api::Moment;

pub trait Clock: Send + Sync {
    fn now(&self) -> Moment;
}

/// The clock of this machine.
pub struct RealClock;

impl Clock for RealClock {
    fn now(&self) -> Moment {
        Moment::now()
    }
}
