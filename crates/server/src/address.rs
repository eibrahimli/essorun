//! Decides at which addresses the server may listen.

use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};

use crate::limits;

/// Public addresses stay refused, also with `--public`, until the whole server
/// had its last test and review. Only this line changes then.
const PUBLIC_ENABLED: bool = false;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
    Private,
    Public,
    /// No server of a user has such an address for its devices.
    Never,
}

fn reach(ip: IpAddr) -> Reach {
    match ip.to_canonical() {
        IpAddr::V4(ip) => reach_v4(ip),
        IpAddr::V6(ip) => reach_v6(ip),
    }
}

fn reach_v4(ip: Ipv4Addr) -> Reach {
    match ip.octets() {
        [10, ..] | [172, 16..=31, ..] | [192, 168, ..] | [100, 64..=127, ..] => Reach::Private,
        // This network, loopback, link-local, multicast and reserved.
        [0 | 127, ..] | [169, 254, ..] | [224..=255, ..] => Reach::Never,
        // Protocols, documentation, the old 6to4 relays and speed tests.
        [192, 0, 0 | 2, _] | [198, 51, 100, _] | [203, 0, 113, _] => Reach::Never,
        [192, 88, 99, _] | [198, 18..=19, ..] => Reach::Never,
        _ => Reach::Public,
    }
}

fn reach_v6(ip: Ipv6Addr) -> Reach {
    match ip.segments() {
        [0xfc00..=0xfdff, ..] => Reach::Private,
        // Protocols such as Teredo, documentation and 6to4. Teredo and 6to4
        // carry an IPv4 address inside.
        [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, 0..=0xfff, ..] => Reach::Never,
        [0x2000..=0x3fff, ..] => Reach::Public,
        // Loopback, unspecified, link-local, multicast and every other range,
        // also the remaining ones with an IPv4 address inside.
        _ => Reach::Never,
    }
}

/// Whether an address is in a private network. `loopback` is for a test server.
pub(crate) fn is_private(ip: IpAddr, loopback: bool) -> bool {
    reach(ip) == Reach::Private || (loopback && ip.is_loopback())
}

fn judge(ip: IpAddr, public: bool, enabled: bool) -> Result<(), &'static str> {
    if ip.to_canonical() != ip {
        return Err("Write it as a plain IPv4 address.");
    }
    match (reach(ip), public) {
        (Reach::Private, _) => Ok(()),
        (Reach::Public, true) if enabled => Ok(()),
        (Reach::Public, true) => Err(
            "Public addresses are not enabled yet, also with --public. Listen on a private network address.",
        ),
        (Reach::Public, false) => Err(
            "This address is public. Listen on a private network address. A public address needs --public.",
        ),
        (Reach::Never, _) => Err(
            "Listen on a private network address. Loopback, all-address, link-local, multicast, documentation and reserved addresses are refused.",
        ),
    }
}

/// Checks what the user asked for. The answer has no scope or flow numbers.
pub(crate) fn checked(
    addresses: &[SocketAddr],
    public: bool,
    loopback: bool,
) -> io::Result<Vec<SocketAddr>> {
    let refused = |text: String| io::Error::new(io::ErrorKind::InvalidInput, text);
    if addresses.is_empty() || addresses.len() > limits::LISTENERS {
        return Err(refused(format!(
            "Give one to {} addresses with --listen.",
            limits::LISTENERS
        )));
    }
    let mut checked = Vec::with_capacity(addresses.len());
    for address in addresses {
        let (ip, port) = (address.ip(), address.port());
        let test = loopback && ip.is_loopback();
        if !test {
            judge(ip, public, PUBLIC_ENABLED)
                .map_err(|why| refused(format!("Cannot use {address}. {why}")))?;
            if port == 0 {
                return Err(refused(format!(
                    "Cannot use {address}. Give a port from 1."
                )));
            }
        }
        let address = SocketAddr::new(ip, port);
        // A test may ask the system for a free port more than once.
        if port != 0 && checked.contains(&address) {
            return Err(refused(format!("The address {address} is given twice.")));
        }
        checked.push(address);
    }
    Ok(checked)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIVATE: [&str; 8] = [
        "10.0.0.1",
        "172.16.0.1",
        "172.31.255.254",
        "192.168.1.1",
        "100.64.0.1",
        "100.127.255.254",
        "fc00::1",
        "fd12:3456::1",
    ];
    const PUBLIC: [&str; 8] = [
        "1.1.1.1",
        "9.255.255.255",
        "100.63.255.255",
        "100.128.0.1",
        "172.32.0.1",
        "192.169.0.1",
        "2600::1",
        "2a00:1::1",
    ];
    const NEVER: [&str; 32] = [
        "0.0.0.0",
        "0.1.2.3",
        "127.0.0.1",
        "127.9.9.9",
        "169.254.1.1",
        "192.0.0.1",
        "192.0.2.1",
        "192.88.99.1",
        "198.18.0.1",
        "198.51.100.1",
        "203.0.113.1",
        "224.0.0.1",
        "239.1.1.1",
        "240.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "::7f00:1",
        "::ffff:0:1.1.1.1",
        "64:ff9b::1.1.1.1",
        "64:ff9b:1::1",
        "100::1",
        "2001::1",
        "2001:2::1",
        "2001:db8::1",
        "2002:101:101::1",
        "3fff::1",
        "4000::1",
        "fe80::1",
        "febf::1",
        "fec0::1",
        "ff02::1",
    ];

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn only_private_addresses_work_without_the_flag() {
        for one in PRIVATE {
            for (public, enabled) in [(false, false), (true, false), (false, true), (true, true)] {
                assert_eq!(judge(ip(one), public, enabled), Ok(()), "{one}");
            }
        }
        for enabled in [false, true] {
            for one in PUBLIC {
                let hint = judge(ip(one), false, enabled).unwrap_err();
                assert!(hint.contains("--public"), "{one}: {hint}");
            }
        }
    }

    #[test]
    fn a_public_address_needs_the_flag_and_the_constant() {
        for one in PUBLIC {
            let why = judge(ip(one), true, false).unwrap_err();
            assert!(why.contains("not enabled yet"), "{one}: {why}");
            assert_eq!(judge(ip(one), true, true), Ok(()), "{one}");
        }
    }

    #[test]
    fn special_addresses_stay_refused_also_when_public_ones_are_enabled() {
        for one in NEVER {
            for (public, enabled) in [(false, false), (true, false), (true, true)] {
                let why = judge(ip(one), public, enabled).unwrap_err();
                assert!(why.contains("reserved"), "{one}: {why}");
            }
        }
    }

    #[test]
    fn an_ipv4_address_inside_ipv6_is_judged_as_ipv4_and_refused_for_listening() {
        let v4 = |text: &&&str| text.contains('.') && !text.contains(':');
        for (list, expected) in [
            (&PRIVATE[..], Reach::Private),
            (&PUBLIC[..], Reach::Public),
            (&NEVER[..], Reach::Never),
        ] {
            for one in list.iter().filter(v4) {
                let mapped = ip(&format!("::ffff:{one}"));
                assert_eq!(reach(mapped), expected, "{mapped}");
                assert!(judge(mapped, true, true).is_err(), "{mapped}");
                assert_eq!(is_private(mapped, false), expected == Reach::Private);
            }
        }
    }

    #[test]
    fn this_build_refuses_public_addresses_with_and_without_the_flag() {
        for one in PUBLIC {
            for public in [false, true] {
                let address = SocketAddr::new(ip(one), 443);
                let error = checked(&[address], public, false).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
                assert!(error.to_string().contains(&address.to_string()), "{error}");
            }
        }
    }

    #[test]
    fn doubles_too_many_and_a_missing_port_are_refused() {
        let list = |texts: &[&str]| {
            let addresses: Vec<SocketAddr> = texts.iter().map(|one| one.parse().unwrap()).collect();
            checked(&addresses, false, false).map_err(|error| error.to_string())
        };
        let four = ["10.0.0.1:1", "10.0.0.1:2", "10.0.0.2:1", "[fd00::1]:1"];
        assert_eq!(list(&four).unwrap().len(), 4);
        assert!(list(&[]).unwrap_err().contains("one to 4"));
        let five = [&four[..], &["10.0.0.3:1"]].concat();
        assert!(list(&five).unwrap_err().contains("one to 4"));
        for twice in [
            ["10.0.0.1:1", "10.0.0.1:1"],
            ["[fd00::1]:1", "[fd00:0::1%7]:1"],
        ] {
            assert!(list(&twice).unwrap_err().contains("twice"));
        }
        assert!(list(&["10.0.0.1:0"]).unwrap_err().contains("port"));
        assert_eq!(
            list(&["[fd00::1%7]:1"]).unwrap()[0].to_string(),
            "[fd00::1]:1"
        );
    }
}
