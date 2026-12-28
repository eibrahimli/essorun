use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixListener,
    process::Command,
};

#[test]
fn the_program_exits_with_an_error_when_a_local_request_is_refused() {
    let area = tempfile::tempdir_in("/tmp").unwrap();
    let socket = UnixListener::bind(area.path().join("server.sock")).unwrap();
    let responder = std::thread::spawn(move || {
        let (mut client, _) = socket.accept().unwrap();
        let mut line = String::new();
        BufReader::new(&client).read_line(&mut line).unwrap();
        assert_eq!(line, "restore\n");
        writeln!(client, "Use first-start on an empty server.").unwrap();
    });
    let outcome = Command::new(env!("CARGO_BIN_EXE_essorun-server"))
        .arg("--folder")
        .arg(area.path())
        .arg("restore")
        .output()
        .unwrap();
    responder.join().unwrap();
    assert!(!outcome.status.success());
    assert!(String::from_utf8_lossy(&outcome.stdout).contains("Use first-start"));
}
