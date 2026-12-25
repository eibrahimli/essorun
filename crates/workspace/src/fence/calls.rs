//! Which sockets a program in the fence can make, on Linux.
//!
//! Hiding files is not enough. Some sockets have no file ("abstract"), and other
//! programs can make new ones while the command runs. So Linux itself refuses to
//! make a Unix socket, with a filter for system calls (seccomp). bubblewrap loads
//! it. Two connected ends for a program and its own child (`socketpair`) are
//! still allowed.
//!
//! The filter is a small program for the "classic" BPF machine: a list of steps
//! of 8 bytes. It is written here by hand, so no library is needed.

/// One step: what to do, how many steps to skip if it is true or not, and a
/// number to work with.
#[derive(Debug, Clone, Copy)]
struct Step(u16, u8, u8, u32);

const LOAD: u16 = 0x20;
const IF_EQUAL: u16 = 0x15;
const IF_AT_LEAST: u16 = 0x35;
const RETURN: u16 = 0x06;

/// Where Linux puts the number of the call, the kind of processor, and the lower
/// half of the first argument.
const CALL: Step = Step(LOAD, 0, 0, 0);
const PROCESSOR: Step = Step(LOAD, 0, 0, 4);
const FIRST_ARGUMENT: Step = Step(LOAD, 0, 0, 16);

const ALLOW: Step = Step(RETURN, 0, 0, 0x7fff_0000);
/// "Operation not permitted", and "this call does not exist". Programs go on
/// without `io_uring` when they see the second one.
const REFUSE: Step = Step(RETURN, 0, 0, 0x0005_0000 | 1);
const UNKNOWN: Step = Step(RETURN, 0, 0, 0x0005_0000 | 38);

/// Unix sockets. Then internet 4 and 6, and questions to Linux about the network.
const UNIX: u32 = 1;
const FAMILIES: [u32; 3] = [2, 10, 16];

struct Processor {
    name: u32,
    socket: u32,
    /// An older call that does everything with sockets. 1 makes a new one, and
    /// the filter cannot see of which kind.
    all_in_one: Option<u32>,
}

/// It could make a socket without the call for it. The number is the same on all
/// processors.
const IO_URING: u32 = 425;
/// Another way to number the calls on the first processor.
const X32: u32 = 0x4000_0000;

const PROCESSORS: [Processor; 5] = [
    // x86-64, and 32-bit programs on it.
    Processor {
        name: 0xC000_003E,
        socket: 41,
        all_in_one: None,
    },
    Processor {
        name: 0x4000_0003,
        socket: 359,
        all_in_one: Some(102),
    },
    // ARM with 64 and 32 bits, and RISC-V.
    Processor {
        name: 0xC000_00B7,
        socket: 198,
        all_in_one: None,
    },
    Processor {
        name: 0x4000_0028,
        socket: 281,
        all_in_one: None,
    },
    Processor {
        name: 0xC000_00F3,
        socket: 198,
        all_in_one: None,
    },
];

/// `then` runs when the loaded value is the number. It ends with a `RETURN`.
fn when(number: u32, then: Vec<Step>) -> Vec<Step> {
    let skip = u8::try_from(then.len()).expect("the filter is short");
    [vec![Step(IF_EQUAL, 0, skip, number)], then].concat()
}

fn steps(own_sockets: bool) -> Vec<Step> {
    let mut all = vec![PROCESSOR];
    for processor in PROCESSORS {
        let mut calls = vec![CALL, Step(IF_AT_LEAST, 0, 1, X32), UNKNOWN];
        calls.extend(when(IO_URING, vec![UNKNOWN]));
        let mut socket = vec![FIRST_ARGUMENT];
        for family in FAMILIES.into_iter().chain(own_sockets.then_some(UNIX)) {
            socket.extend(when(family, vec![ALLOW]));
        }
        socket.push(REFUSE);
        calls.extend(when(processor.socket, socket));
        if let Some(call) = processor.all_in_one.filter(|_| !own_sockets) {
            let new = [vec![FIRST_ARGUMENT], when(1, vec![REFUSE]), vec![ALLOW]];
            calls.extend(when(call, new.concat()));
        }
        calls.push(ALLOW);
        all.extend(when(processor.name, calls));
    }
    // A processor that we do not know. Nothing works, so the fence says so.
    all.push(UNKNOWN);
    all
}

/// The filter as bubblewrap reads it. With `own_sockets`, Unix sockets are
/// allowed.
pub fn filter(own_sockets: bool) -> Vec<u8> {
    let bytes = |Step(what, yes, no, number): Step| {
        let ([a, b], [c, d, e, f]) = (what.to_ne_bytes(), number.to_ne_bytes());
        [a, b, yes, no, c, d, e, f]
    };
    steps(own_sockets).into_iter().flat_map(bytes).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Does what Linux does with the filter.
    fn answer(own_sockets: bool, processor: u32, call: u32, argument: u32) -> u32 {
        let steps = steps(own_sockets);
        let (mut at, mut value) = (0, 0);
        loop {
            let Step(what, yes, no, number) = steps[at];
            at += 1;
            let is_true = match what {
                LOAD => {
                    value = match number {
                        0 => call,
                        4 => processor,
                        16 => argument,
                        _ => panic!("{number}"),
                    };
                    continue;
                }
                RETURN => return number,
                IF_EQUAL => value == number,
                IF_AT_LEAST => value >= number,
                _ => panic!("{what}"),
            };
            at += usize::from(if is_true { yes } else { no });
        }
    }

    #[test]
    fn only_sockets_for_the_internet_can_be_made() {
        for Processor {
            name,
            socket,
            all_in_one,
        } in PROCESSORS
        {
            for (family, own, expected) in [
                (UNIX, false, REFUSE.3),
                (UNIX, true, ALLOW.3),
                (2, false, ALLOW.3),
                (10, false, ALLOW.3),
                (16, false, ALLOW.3),
                // To the machine around a virtual one.
                (40, true, REFUSE.3),
            ] {
                assert_eq!(answer(own, name, socket, family), expected);
            }
            assert_eq!(answer(true, name, IO_URING, 0), UNKNOWN.3);
            assert_eq!(answer(false, name, X32 + socket, UNIX), UNKNOWN.3);
            assert_eq!(answer(false, name, 0, UNIX), ALLOW.3);
            if let Some(call) = all_in_one {
                assert_eq!(answer(false, name, call, 1), REFUSE.3);
                assert_eq!(answer(false, name, call, 3), ALLOW.3);
            }
        }
        assert_eq!(answer(true, 7, 0, 0), UNKNOWN.3);
    }
}
