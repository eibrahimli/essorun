//! The keys, the lists and the sessions, against a bad server, a phone in the
//! wrong hands, and a machine that somebody took over. All of it is in memory.
//!
//! [`forge`] builds and changes the formats with its own code, from the tables
//! in the comments of the crate. So it is also a second reader of them.

mod chain;
mod commands;
mod crashes;
mod floods;
mod forge;
mod honest;
mod new_start;
mod phone;
mod private_parts;
mod random;
mod sessions;
mod strange_bytes;
mod time;
mod words;
mod world;
