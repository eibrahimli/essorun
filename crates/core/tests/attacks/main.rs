//! Attacks on the whole core, written by somebody who wrote none of its code.
//! `faults` tries the faults of an earlier review again, in other ways than
//! `tests/keys`. `places` looks at sessions, lists that are closed, new starts and
//! repeated commands, `steps` at crashes and long pauses, and `attacks` at
//! everything else.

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
