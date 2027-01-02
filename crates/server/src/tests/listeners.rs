use super::*;
use crate::{
    limits,
    listeners::{Listeners, Listening},
};

fn on(folder: &Path, addresses: &[SocketAddr]) -> Config {
    let mut config = Config::for_tests(folder);
    config.listen = addresses.to_vec();
    config
}

fn free() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

async fn start(config: Config) -> (ServerAddress, Vec<Listening>, Running) {
    let server = Server::bind(config).await.unwrap();
    let address = server.address().unwrap();
    let list = server.listeners.list();
    let task = tokio::spawn(server.run());
    (address.clone(), list, Running { address, task })
}

/// The line for another address of the same server.
fn line_for(address: &ServerAddress, socket: SocketAddr) -> ServerAddress {
    let (pin, door) = address.require_keys().unwrap();
    ServerAddress::from(socket).with_keys(*pin, door.clone())
}

async fn status(folder: &Path) -> String {
    let mut text = String::new();
    let mut socket = admin(folder, "status").await;
    tokio::io::AsyncReadExt::read_to_string(&mut socket, &mut text)
        .await
        .unwrap();
    text
}

async fn until_status(folder: &Path, part: &str) {
    let wait = limits::LISTEN_RETRY + Duration::from_secs(5);
    tokio::time::timeout(wait, async {
        while !status(folder).await.contains(part) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the status never had: {part}"));
}

#[tokio::test]
async fn every_address_reaches_the_same_server_and_the_limits_count_over_all() {
    let folder = private_folder();
    let config = on(folder.path(), &[free(), free(), "[::1]:0".parse().unwrap()]);
    let (first, list, _running) = start(config).await;
    assert_eq!(first.socket().unwrap(), list[0].address);
    let shown = status(folder.path()).await;
    for one in &list {
        let line = format!("Address {}: open.", one.address);
        assert!(shown.contains(&line), "{shown}");
        Client::connect(line_for(&first, one.address), &SigningKey::random())
            .await
            .unwrap();
    }
    let mut named = admin(folder.path(), "address").await;
    let mut text = String::new();
    named.read_line(&mut text).await.unwrap();
    assert!(text.trim_end().parse::<ServerAddress>().unwrap() == first);

    // Both use 127.0.0.1, so they share the few places of one address.
    let mut strangers = Vec::new();
    for _ in 0..limits::UNKNOWN_PER_ADDRESS {
        for one in &list[..2] {
            let line = line_for(&first, one.address);
            strangers.extend(Client::connect(line, &SigningKey::random()).await);
        }
    }
    let mut live = 0;
    for stranger in &mut strangers {
        live += usize::from(stranger.ask(Frame::empty(Kind::Links)).await.is_ok());
    }
    assert_eq!(live, limits::UNKNOWN_PER_ADDRESS);
}

#[tokio::test]
async fn a_missing_address_opens_later_while_the_others_work() {
    let folder = private_folder();
    let taken = std::net::TcpListener::bind(free()).unwrap();
    let late = taken.local_addr().unwrap();
    let (first, list, _running) = start(on(folder.path(), &[free(), late])).await;
    assert!(list[0].open && !list[1].open);
    until_status(folder.path(), &format!("Address {late}: not open.")).await;
    Client::connect(&first, &SigningKey::random())
        .await
        .unwrap();

    drop(taken);
    until_status(folder.path(), &format!("Address {late}: open.")).await;
    for address in [line_for(&first, late), first] {
        Client::connect(address, &SigningKey::random())
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn the_first_address_names_the_server_even_while_it_is_missing() {
    let folder = private_folder();
    let taken = std::net::TcpListener::bind(free()).unwrap();
    let late = taken.local_addr().unwrap();
    let (first, list, _running) = start(on(folder.path(), &[late, free()])).await;
    assert_eq!(first.socket(), Some(late));
    Client::connect(line_for(&first, list[1].address), &SigningKey::random())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_server_without_any_address_ends_with_an_error() {
    let folder = private_folder();
    let taken = [free(), free()].map(|one| std::net::TcpListener::bind(one).unwrap());
    let addresses = taken.each_ref().map(|one| one.local_addr().unwrap());
    let error = Server::bind(on(folder.path(), &addresses)).await.err();
    let error = error.expect("no address can be used");
    assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
    assert!(error.to_string().contains("any private network address"));
    // No machine has an address of this documentation network.
    let absent = "192.0.2.1:7443".parse().unwrap();
    let error = Listeners::reserve(&[absent]).err().unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::AddrNotAvailable);
}

#[tokio::test]
async fn no_address_opens_before_there_is_a_server_key() {
    let folder = private_folder();
    drop(
        Server::bind(Config::for_tests(folder.path()))
            .await
            .unwrap(),
    );
    let database = folder.path().join("server.db");
    let old = fs::read(&database).unwrap();
    let server = Server::bind(Config::for_tests(folder.path()))
        .await
        .unwrap();
    server.service.lock().unwrap().rotate_identity().unwrap();
    drop(server);
    let _ = fs::remove_file(folder.path().join("server.db-wal"));
    fs::write(&database, old).unwrap();

    let taken = std::net::TcpListener::bind(free()).unwrap();
    let late = taken.local_addr().unwrap();
    let server = Server::bind(on(folder.path(), &[free(), free(), late]))
        .await
        .unwrap();
    let list = server.listeners.list();
    assert!(list.iter().all(|one| !one.open));
    let _running = Running {
        address: list[0].address.into(),
        task: tokio::spawn(server.run()),
    };
    // The late address is reserved as well now, but it stays closed.
    drop(taken);
    tokio::time::sleep(limits::LISTEN_RETRY + Duration::from_secs(1)).await;
    for one in &list {
        assert!(tokio::net::TcpStream::connect(one.address).await.is_err());
    }
    let shown = status(folder.path()).await;
    assert_eq!(shown.matches(": not open.").count(), 3, "{shown}");

    let mut local = admin(folder.path(), "new-server-key").await;
    local.get_mut().write_all(b"yes\n").await.unwrap();
    until_status(folder.path(), &format!("Address {late}: open.")).await;
    for one in &list {
        tokio::net::TcpStream::connect(one.address).await.unwrap();
    }
}

#[tokio::test]
async fn the_server_refuses_doubles_too_many_and_public_addresses() {
    let folder = private_folder();
    let same: SocketAddr = "10.0.0.1:7443".parse().unwrap();
    let public: SocketAddr = "1.1.1.1:443".parse().unwrap();
    for (config, part) in [
        (Config::new(folder.path(), vec![same; 2]), "twice"),
        (on(folder.path(), &[free(); 5]), "one to 4"),
        (Config::new(folder.path(), vec![same, public]), "--public"),
        (
            Config::new(folder.path(), vec![same, public]).public(),
            "not enabled yet",
        ),
    ] {
        let error = Server::bind(config).await.err().unwrap().to_string();
        assert!(error.contains(part), "{error}");
    }
    assert!(!folder.path().join("server.db").exists());
}
