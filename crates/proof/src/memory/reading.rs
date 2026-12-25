//! Reads how much memory programs use, and adds it up in three groups. All
//! numbers are in kB, as Linux writes them (1 kB is 1024 bytes).

use std::io::ErrorKind;

use serde::Serialize;

/// The error number for "no such process".
const NO_PROCESS: i32 = 3;

/// The memory of one program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// `kb` is the PSS: memory that several programs share is divided among
    /// them, so nothing is counted twice. `swap_kb` is what Linux moved to disk.
    Known {
        kb: u64,
        swap_kb: u64,
    },
    /// The program ended before we could look at it.
    Gone,
    Unknown,
}

pub fn read(pid: i32) -> Reading {
    match std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")) {
        Ok(text) => parse(&text),
        Err(error)
            if error.kind() == ErrorKind::NotFound || error.raw_os_error() == Some(NO_PROCESS) =>
        {
            Reading::Gone
        }
        Err(_) => Reading::Unknown,
    }
}

fn parse(rollup: &str) -> Reading {
    match field(rollup, "Pss:") {
        Some(kb) => Reading::Known {
            kb,
            swap_kb: field(rollup, "SwapPss:").unwrap_or(0),
        },
        None => Reading::Unknown,
    }
}

/// All memory of this machine.
pub fn machine_kb() -> Option<u64> {
    field(&std::fs::read_to_string("/proc/meminfo").ok()?, "MemTotal:")
}

/// Finds a line such as `Pss:   120 kB`.
fn field(text: &str, name: &str) -> Option<u64> {
    let rest = text.lines().find_map(|line| line.strip_prefix(name))?;
    rest.trim().strip_suffix("kB")?.trim().parse().ok()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Group {
    pub programs: usize,
    /// How many of the programs could not be read. Their memory is missing.
    pub unknown: usize,
    pub kb: u64,
    pub swap_kb: u64,
}

impl Group {
    fn add(&mut self, reading: Reading) {
        match reading {
            Reading::Known { kb, swap_kb } => {
                self.kb += kb;
                self.swap_kb += swap_kb;
            }
            Reading::Gone => return,
            Reading::Unknown => self.unknown += 1,
        }
        self.programs += 1;
    }

    fn plus(self, other: Self) -> Self {
        Self {
            programs: self.programs + other.programs,
            unknown: self.unknown + other.unknown,
            kb: self.kb + other.kb,
            swap_kb: self.swap_kb + other.swap_kb,
        }
    }

    /// Memory on disk was needed too, only not at this moment.
    pub fn needed_kb(self) -> u64 {
        self.kb + self.swap_kb
    }
}

/// The memory of everything at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Memory {
    pub own: Group,
    pub connector: Group,
    pub agent: Group,
    pub total: Group,
}

impl Memory {
    /// Each family is the number of a connector and the numbers of all
    /// programs that belong to it.
    pub fn add_up(own: i32, families: &[(i32, Vec<i32>)], read: impl Fn(i32) -> Reading) -> Self {
        // Our program and the connectors run for the whole time. When they
        // seem to be gone, something is wrong, and that must not look like zero.
        let must = |pid| match read(pid) {
            Reading::Gone => Reading::Unknown,
            reading => reading,
        };
        let [mut ours, mut connector, mut agent] = [Group::default(); 3];
        ours.add(must(own));
        for (root, family) in families {
            connector.add(must(*root));
            for pid in family.iter().filter(|pid| *pid != root) {
                agent.add(read(*pid));
            }
        }
        Self {
            own: ours,
            connector,
            agent,
            total: ours.plus(connector).plus(agent),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROLLUP: &str = "\
5581a0000000-7ffd1b9ff000 ---p 00000000 00:00 0                    [rollup]
Rss:               90000 kB
Pss:               61234 kB
Pss_Dirty:         50000 kB
Pss_Anon:          40000 kB
Swap:                700 kB
SwapPss:             512 kB
Locked:                0 kB
";

    #[test]
    fn the_shared_part_is_counted_only_once() {
        let known = |kb, swap_kb| Reading::Known { kb, swap_kb };
        assert_eq!(parse(ROLLUP), known(61234, 512));
        assert_eq!(parse("Pss: 5 kB\n"), known(5, 0));
    }

    #[test]
    fn a_text_without_the_number_is_unknown() {
        for text in ["", "Rss: 5 kB\n", "Pss_Anon: 5 kB\n", "Pss: many kB\n"] {
            assert_eq!(parse(text), Reading::Unknown, "{text}");
        }
    }

    #[test]
    fn the_memory_of_the_machine_is_found() {
        let text = "MemTotal:        8131072 kB\nMemFree:          200000 kB\n";
        assert_eq!(field(text, "MemTotal:"), Some(8131072));
        assert_eq!(field("MemFree: 1 kB\n", "MemTotal:"), None);
    }

    #[test]
    fn programs_are_added_up_in_three_groups() {
        let read = |pid| match pid {
            13 => Reading::Gone,
            22 => Reading::Unknown,
            pid => Reading::Known {
                kb: pid as u64,
                swap_kb: 1,
            },
        };
        let families = [(10, vec![10, 11, 12, 13]), (20, vec![20, 21, 22])];
        let memory = Memory::add_up(1, &families, read);
        let group = |programs, unknown, kb, swap_kb| Group {
            programs,
            unknown,
            kb,
            swap_kb,
        };
        assert_eq!(memory.own, group(1, 0, 1, 1));
        assert_eq!(memory.connector, group(2, 0, 30, 2));
        assert_eq!(memory.agent, group(4, 1, 44, 3));
        assert_eq!(memory.total, group(7, 1, 75, 6));
        assert_eq!(memory.total.needed_kb(), 81);
    }

    #[test]
    fn a_missing_connector_is_unknown_and_not_zero() {
        let memory = Memory::add_up(1, &[(10, vec![])], |_| Reading::Gone);
        assert_eq!((memory.own.unknown, memory.connector.unknown), (1, 1));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn we_can_read_ourselves() {
        let own = read(std::process::id() as i32);
        assert!(matches!(own, Reading::Known { kb, .. } if kb > 0));
        assert!(machine_kb().unwrap() > 0);
        assert_eq!(read(i32::MAX), Reading::Gone);
    }
}
