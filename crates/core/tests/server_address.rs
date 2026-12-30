use std::net::SocketAddr;

use essorun_core::{
    address::{DoorKey, ServerAddress, ServerKey},
    api::ServerStatus,
    pairing::PairingCode,
};

fn keyed() -> ServerAddress {
    "Relay.Example:443"
        .parse::<ServerAddress>()
        .unwrap()
        .with_keys(ServerKey::from_bytes([7; 16]), DoorKey::from_bytes([8; 16]))
}

#[test]
fn reads_and_writes_server_addresses() {
    for (given, canonical) in [
        ("Relay.Example:7443", "relay.example:7443"),
        ("relay.example.:7443", "relay.example.:7443"),
        ("3rd-relay:80", "3rd-relay:80"),
        ("192.0.2.1:7443", "192.0.2.1:7443"),
        ("[FD00:0::1]:7443", "[fd00::1]:7443"),
        ("[fe80::1%2]:7443", "[fe80::1%2]:7443"),
    ] {
        let address: ServerAddress = given.parse().unwrap();
        assert_eq!(address.to_string(), canonical);
        assert_eq!(address.to_secret_text().as_str(), canonical);
        assert_eq!(canonical.parse::<ServerAddress>().unwrap(), address);
    }
    let address = keyed();
    let line = address.to_secret_text();
    let keys = line.split_once('/').unwrap().1;
    assert_eq!(
        format!("RELAY.EXAMPLE/{keys}")
            .parse::<ServerAddress>()
            .unwrap(),
        address
    );
    for host in ["192.0.2.1", "[fd00::1]", "[fe80::1%2]"] {
        let parsed: ServerAddress = format!("{host}/{keys}").parse().unwrap();
        assert_eq!(parsed.to_string(), format!("{host}:443"));
    }
}

#[test]
fn port_zero_is_only_read_from_old_numeric_profiles() {
    for socket in ["127.0.0.1:0", "[fd00::1]:0"] {
        let error = socket.parse::<ServerAddress>().unwrap_err();
        assert!(error.to_string().contains("from 1 to 65535"));
        let old: SocketAddr = socket.parse().unwrap();
        let json = serde_json::to_string(&old).unwrap();
        let loaded: ServerAddress = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded, ServerAddress::from(old));
        assert_eq!(serde_json::to_string(&loaded).unwrap(), json);
    }
    assert!("relay.example:0".parse::<ServerAddress>().is_err());
}

#[test]
fn refuses_bad_or_misleading_addresses() {
    for bad in [
        "",
        "relay.example",
        "192.0.2.1",
        "[::1]",
        "::1:443",
        "relay:",
        "relay:+443",
        "relay:65536",
        ":443",
        "https://relay:443",
        "me@relay:443",
        "relay:443/path",
        "relay:443?query",
        "relay:443#fragment",
        " relay:443",
        "relay:443\n",
        "relay\u{0}:443",
        "reläy:443",
        "_relay:443",
        "-relay:443",
        "relay-:443",
        "relay..example:443",
        ".relay:443",
        "999.1.1.1:443",
        "127.1:443",
        "[::1%2]:443",
        "[fd00::1%5]:7443",
        "[fe80::1%eth0]:443",
        "[127.0.0.1]:443",
    ] {
        assert!(bad.parse::<ServerAddress>().is_err(), "{bad:?}");
    }
    let label = "a".repeat(63);
    assert!(format!("{label}:443").parse::<ServerAddress>().is_ok());
    assert!(format!("{label}a:443").parse::<ServerAddress>().is_err());
    assert!(
        format!("{label}.{label}.{label}.{label}:443")
            .parse::<ServerAddress>()
            .is_err()
    );
}

#[test]
fn the_two_keys_cannot_be_swapped_or_mistyped() {
    let line = keyed().to_secret_text();
    let [host, server, door]: [&str; 3] = line.split('/').collect::<Vec<_>>().try_into().unwrap();
    let code = PairingCode::random().to_secret_text();
    let code = code.as_str();
    assert_eq!(server.replace('-', "").len(), 28);
    assert_eq!(door.replace('-', "").len(), 28);
    for invalid in [
        format!("{host}/{door}/{server}"),
        format!("{host}/{code}/{door}"),
        format!("{host}/{server}/{code}"),
        format!("{host}/{server}"),
        format!("{host}/{server}/{door}/extra"),
        format!("{host}/{server}/ {door}"),
    ] {
        assert!(invalid.parse::<ServerAddress>().is_err());
    }
    let typo = |key: &str| {
        format!(
            "{}{}",
            if key.starts_with('0') { '2' } else { '0' },
            &key[1..]
        )
    };
    let bad_server = format!("{host}/{}/{door}", typo(server))
        .parse::<ServerAddress>()
        .unwrap_err();
    let bad_door = format!("{host}/{server}/{}", typo(door))
        .parse::<ServerAddress>()
        .unwrap_err();
    assert!(bad_server.to_string().contains("server key"));
    assert!(bad_door.to_string().contains("door key"));
    assert!(PairingCode::from_text(server).is_err());
    assert!(PairingCode::from_text(door).is_err());
}

#[test]
fn numeric_json_stays_compatible_and_status_hides_the_door_key() {
    for socket in ["127.0.0.1:7443", "[fd00::1]:7443"] {
        let old: SocketAddr = socket.parse().unwrap();
        let json = serde_json::to_string(&old).unwrap();
        let new: ServerAddress = serde_json::from_str(&json).unwrap();
        assert_eq!(new, ServerAddress::from(old));
        assert_eq!(serde_json::to_string(&new).unwrap(), json);
    }
    let address = keyed();
    let line = address.to_secret_text();
    let door = line.rsplit_once('/').unwrap().1;
    let status = ServerStatus {
        address,
        connected: false,
        pending: None,
    };
    assert!(!format!("{status:?}").contains(door));
    assert_eq!(status.address.to_string(), "relay.example:443");
    assert_eq!(
        serde_json::to_value(&status).unwrap()["address"],
        "relay.example:443"
    );
}

#[test]
fn random_input_and_random_addresses_round_trip() {
    let mut state = 0x7d13_af35_u32;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    for _ in 0..2000 {
        let input: String = (0..next() % 360)
            .map(|_| char::from_u32(next() % 512).unwrap())
            .collect();
        if let Ok(parsed) = input.parse::<ServerAddress>() {
            assert_eq!(
                parsed.to_secret_text().parse::<ServerAddress>().unwrap(),
                parsed
            );
        }
        let address = format!("node-{:x}.example:{}", next(), next() % 65535 + 1)
            .parse::<ServerAddress>()
            .unwrap()
            .with_keys(
                ServerKey::from_bytes(std::array::from_fn(|_| next() as u8)),
                DoorKey::from_bytes(std::array::from_fn(|_| next() as u8)),
            );
        assert_eq!(
            address.to_secret_text().parse::<ServerAddress>().unwrap(),
            address
        );
    }
}
