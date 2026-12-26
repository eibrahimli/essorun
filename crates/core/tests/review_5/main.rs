//! Fifth review of the keys, by somebody who wrote none of the code. A test that
//! fails shows a fault, and its name says what should be true. `faults` tries the
//! 19 faults of the fourth review again, in other ways than the tests of the
//! builder. `places` looks at the five changes that go further than the design,
//! and `attacks` at everything else.

mod attacks;
mod faults;
mod places;
mod steps;

#[allow(dead_code)]
#[path = "../keys/forge.rs"]
mod forge;
#[allow(dead_code)]
#[path = "../keys/world.rs"]
mod world;
