//! The line to the daemon for devices on the same machine: a Unix socket in the
//! private folder. Each request is one line of JSON, and so is each reply.

use std::{os::unix::fs::PermissionsExt, path::Path, sync::Arc};

use essorun_core::api::{Problem, Reply, Request};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{
        UnixListener, UnixStream,
        unix::{OwnedReadHalf, OwnedWriteHalf},
    },
    sync::Semaphore,
    time::{Duration, sleep},
};

use crate::daemon::{Daemon, Follower};

/// A longer line ends the connection.
const LONGEST_LINE: u64 = 16 * 1024 * 1024;
/// Lines that can be open at the same time.
const MOST_DEVICES: usize = 100;

/// Opens the socket. Call this only with the lock, because it removes the
/// socket of an earlier daemon.
pub fn open(socket: &Path) -> std::io::Result<UnixListener> {
    match std::fs::remove_file(socket) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = UnixListener::bind(socket)?;
    // Until now, the private folder protected it.
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Serves devices until it is dropped.
pub async fn serve(daemon: Arc<Daemon>, listener: UnixListener) {
    let places = Arc::new(Semaphore::new(MOST_DEVICES));
    let me = nix::unistd::getuid().as_raw();
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            // For example when too many files are open. Do not try too fast.
            sleep(Duration::from_millis(100)).await;
            continue;
        };
        // Nobody else can open the folder. This is a second wall.
        if stream.peer_cred().map(|peer| peer.uid()).ok() != Some(me) {
            continue;
        }
        let Ok(place) = places.clone().try_acquire_owned() else {
            continue;
        };
        let daemon = daemon.clone();
        tokio::spawn(async move {
            // An error means that the device has hung up.
            let _ = talk(&daemon, stream).await;
            drop(place);
        });
    }
}

async fn talk(daemon: &Arc<Daemon>, stream: UnixStream) -> std::io::Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let refused = |text: &str| Reply::Problem(Problem::other(text));
    loop {
        let mut line = Vec::new();
        let limited = (&mut reader).take(LONGEST_LINE);
        let length = { limited }.read_until(b'\n', &mut line).await?;
        if length == 0 {
            return Ok(());
        }
        if line.pop_if(|last| *last == b'\n').is_none() {
            // It is too long, or the device hung up in the middle of it.
            return write(&mut writer, &refused("this request is too long")).await;
        }
        let request = serde_json::from_slice(&line);
        drop(line);
        let reply = match request {
            Ok(Request::Follow { session, after }) => {
                return follow(daemon.follow(session, after), reader, writer).await;
            }
            // It is carried out also when the device hangs up now.
            Ok(request) => daemon.handle(request).await,
            // The text is not repeated, because it could be private.
            Err(_) => refused("Essorun does not understand this request"),
        };
        write(&mut writer, &reply).await?;
    }
}

async fn follow(
    mut follower: Follower,
    mut reader: BufReader<OwnedReadHalf>,
    mut writer: OwnedWriteHalf,
) -> std::io::Result<()> {
    let hung_up = async move {
        let mut ignored = [0; 1024];
        while reader.read(&mut ignored).await.is_ok_and(|size| size > 0) {}
    };
    let send = async move {
        while let Some(reply) = follower.next().await {
            write(&mut writer, &reply).await?;
        }
        Ok(())
    };
    tokio::select! {
        () = hung_up => Ok(()),
        sent = send => sent,
    }
}

async fn write(writer: &mut OwnedWriteHalf, reply: &Reply) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(reply)?;
    line.push(b'\n');
    writer.write_all(&line).await
}
