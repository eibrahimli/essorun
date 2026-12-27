//! How many agents may work and be open at the same time.
//!
//! An agent that waits for the user does not take one of the places for working
//! agents, but it stays open and needs memory, so there are two limits
//! (decision 0027).
//!
//! A session has a [`Seat`] while its agent is open or waits to be opened:
//!
//! ```text
//! first in line ──► working ──► asking or idle ──► in line again ──► working
//! ```
//!
//! Sessions with an open agent go first. When all seats are taken and somebody
//! waits, the agent that is idle for the longest time has to leave.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{Notify, watch};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Its agent is not open yet.
    New,
    Working,
    /// The agent waits for the user.
    Asking,
    Idle,
    /// Its agent is open and wants to work again.
    Again,
}

/// Why an open agent does not work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rest {
    Asking,
    Idle,
}

struct One {
    number: u64,
    stage: Stage,
    /// Counts up with every change, so the smallest one is the longest there.
    since: u64,
    must_leave: bool,
    bell: Arc<Notify>,
}

struct State {
    seats: Vec<One>,
    count: u64,
}

pub struct Places {
    working: usize,
    open: usize,
    state: Mutex<State>,
    counts: watch::Sender<(usize, usize)>,
}

impl Places {
    pub fn new(working: usize, open: usize) -> Arc<Self> {
        Arc::new(Self {
            working,
            open,
            state: Mutex::new(State {
                seats: Vec::new(),
                count: 0,
            }),
            counts: watch::Sender::new((0, 0)),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Gets in line. The seat may be working at once.
    pub fn queue(self: &Arc<Self>) -> Seat {
        let mut state = self.state();
        state.count += 1;
        let number = state.count;
        let bell = Arc::new(Notify::new());
        state.seats.push(One {
            number,
            stage: Stage::New,
            since: number,
            must_leave: false,
            bell: bell.clone(),
        });
        self.settle(&mut state);
        drop(state);
        Seat {
            places: self.clone(),
            number,
            bell,
        }
    }

    /// How many agents work, and how many are open.
    pub fn count(&self) -> (usize, usize) {
        let state = self.state();
        (state.working(), state.open())
    }

    pub(crate) fn watch(&self) -> watch::Receiver<(usize, usize)> {
        self.counts.subscribe()
    }

    fn settle(&self, state: &mut State) {
        state.settle(self.working, self.open);
        self.counts.send_if_modified(|counts| {
            let now = (state.working(), state.open());
            let changed = *counts != now;
            *counts = now;
            changed
        });
    }
}

impl State {
    fn working(&self) -> usize {
        let working = |one: &&One| one.stage == Stage::Working;
        self.seats.iter().filter(working).count()
    }

    fn open(&self) -> usize {
        let open = |one: &&One| one.stage != Stage::New;
        self.seats.iter().filter(open).count()
    }

    /// The one that is longest in this stage.
    fn first(&mut self, stage: Stage) -> Option<&mut One> {
        let all = self.seats.iter_mut();
        all.filter(|one| one.stage == stage && !one.must_leave)
            .min_by_key(|one| one.since)
    }

    fn change(&mut self, number: u64, stage: Stage) {
        self.count += 1;
        let since = self.count;
        if let Some(one) = self.seats.iter_mut().find(|one| one.number == number) {
            one.stage = stage;
            one.since = since;
            one.must_leave = false;
        }
    }

    /// Gives free places to those who wait.
    fn settle(&mut self, most_working: usize, most_open: usize) {
        while self.working() < most_working {
            let has_room = self.open() < most_open;
            let next = match self.first(Stage::Again) {
                Some(next) => next.number,
                None if has_room => match self.first(Stage::New) {
                    Some(next) => next.number,
                    None => return,
                },
                None => break,
            };
            self.change(next, Stage::Working);
            let next = self.seats.iter().find(|one| one.number == next);
            next.inspect(|next| next.bell.notify_one());
        }
        // Somebody could work if there were a seat.
        let free = most_working.saturating_sub(self.working());
        let new = self.seats.iter().filter(|one| one.stage == Stage::New);
        let wanted = new.count().min(free);
        let leaving = self.seats.iter().filter(|one| one.must_leave).count();
        for _ in leaving..wanted {
            let Some(idle) = self.first(Stage::Idle) else {
                return;
            };
            idle.must_leave = true;
            idle.bell.notify_one();
        }
    }
}

/// The right to have an agent open. Dropping it gives everything back, so drop
/// it only after the agent has ended.
pub struct Seat {
    places: Arc<Places>,
    number: u64,
    bell: Arc<Notify>,
}

impl Seat {
    fn find<T>(&self, look: impl FnOnce(&One) -> T) -> Option<T> {
        let state = self.places.state();
        let mut seats = state.seats.iter();
        seats.find(|one| one.number == self.number).map(look)
    }

    pub fn is_working(&self) -> bool {
        self.find(|one| one.stage == Stage::Working) == Some(true)
    }

    /// Waits until the agent may work. Dropping the wait keeps the place in line.
    pub async fn working(&self) {
        while !self.is_working() {
            self.bell.notified().await;
        }
    }

    /// Waits until this idle agent has to leave, because somebody else needs
    /// the seat.
    pub async fn must_leave(&self) {
        while self.find(|one| one.must_leave) != Some(true) {
            self.bell.notified().await;
        }
    }

    /// Gives the place for working back. The agent stays open.
    pub fn rest(&self, why: Rest) {
        let stage = match why {
            Rest::Asking => Stage::Asking,
            Rest::Idle => Stage::Idle,
        };
        self.change(stage);
    }

    /// Gets in line again, unless it works already.
    pub fn work_again(&self) {
        if self.find(|one| matches!(one.stage, Stage::Asking | Stage::Idle)) == Some(true) {
            self.change(Stage::Again);
        }
    }

    fn change(&self, stage: Stage) {
        let mut state = self.places.state();
        state.change(self.number, stage);
        self.places.settle(&mut state);
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut state = self.places.state();
        state.seats.retain(|one| one.number != self.number);
        self.places.settle(&mut state);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::timeout;

    use super::*;

    #[test]
    fn the_first_ones_work_and_the_others_wait_in_order() {
        let places = Places::new(2, 6);
        let one = places.queue();
        let two = places.queue();
        let three = places.queue();
        let four = places.queue();
        assert!(one.is_working() && two.is_working());
        assert!(!three.is_working() && !four.is_working());
        assert_eq!(places.count(), (2, 2));
        two.rest(Rest::Idle);
        assert!(three.is_working() && !four.is_working());
        drop(one);
        assert!(four.is_working());
        assert_eq!(places.count(), (2, 3));
    }

    #[test]
    fn an_open_agent_goes_before_a_new_one() {
        let places = Places::new(1, 6);
        let asks = places.queue();
        asks.rest(Rest::Asking);
        let works = places.queue();
        let new = places.queue();
        asks.work_again();
        assert!(works.is_working() && !asks.is_working());
        drop(works);
        assert!(asks.is_working() && !new.is_working());
    }

    #[tokio::test]
    async fn the_longest_idle_agent_makes_room() {
        let places = Places::new(2, 3);
        let [one, two, asks] = [places.queue(), places.queue(), places.queue()];
        two.rest(Rest::Idle);
        one.rest(Rest::Idle);
        asks.rest(Rest::Asking);
        assert_eq!(places.count(), (0, 3));
        let new = places.queue();
        assert!(!new.is_working());
        two.must_leave().await;
        let soon = Duration::from_millis(20);
        assert!(timeout(soon, one.must_leave()).await.is_err());
        drop(two);
        timeout(soon, new.working()).await.unwrap();
        assert_eq!(places.count(), (1, 3));
    }

    /// It got a message just before it left, so another one has to go.
    #[tokio::test]
    async fn an_agent_that_works_again_does_not_leave() {
        let places = Places::new(2, 2);
        let [one, two] = [places.queue(), places.queue()];
        one.rest(Rest::Idle);
        two.rest(Rest::Idle);
        let new = places.queue();
        one.must_leave().await;
        one.work_again();
        assert!(one.is_working());
        let soon = Duration::from_millis(20);
        assert!(timeout(soon, one.must_leave()).await.is_err());
        timeout(soon, two.must_leave()).await.unwrap();
        drop(two);
        assert!(new.is_working());
    }

    #[tokio::test]
    async fn a_wait_that_is_given_up_keeps_its_place() {
        let places = Places::new(1, 6);
        let works = places.queue();
        let waits = places.queue();
        let later = places.queue();
        for _ in 0..3 {
            let short = Duration::from_millis(5);
            assert!(timeout(short, waits.working()).await.is_err());
        }
        drop(works);
        waits.working().await;
        assert!(!later.is_working());
    }

    #[test]
    fn a_seat_that_is_dropped_in_the_line_is_forgotten() {
        let places = Places::new(1, 1);
        let works = places.queue();
        drop(places.queue());
        drop(works);
        assert_eq!(places.count(), (0, 0));
        assert!(places.queue().is_working());
    }
}
