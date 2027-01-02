//! The line to the daemon for devices on the same machine: a Unix socket in the
//! private folder. Each request is one line of JSON, and so is each reply.

use std::{io::ErrorKind, os::unix::fs::PermissionsExt, path::Path, sync::Arc};

use essorun_core::{
    api::{LocalRequest, News, Problem, Reply, Request},
    devices::Kind,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{
        UnixListener, UnixStream,
        unix::{OwnedReadHalf, OwnedWriteHalf},
    },
    sync::Semaphore,
    time::{Duration, sleep, timeout},
};

use crate::{daemon::Daemon, log};

/// A longer line ends the connection.
const LONGEST_LINE: u64 = 16 * 1024 * 1024;
/// Lines that can be open at the same time.
const MOST_DEVICES: usize = 100;

/// Opens the socket. Call this only with the lock, because it removes the
/// socket of an earlier daemon.
pub fn open(socket: &Path) -> std::io::Result<UnixListener> {
    match std::fs::remove_file(socket) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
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
        if !may_talk(stream.peer_cred().map(|peer| peer.uid()), me) {
            log::line("a device was refused, because it is not known to belong to the user");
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

/// Nobody else can open the private folder or the socket. This is one more wall:
/// the system says which user is at the other end.
///
/// A Mac says this only as long as the device is there. A device can send its
/// request and hang up at once, for example because the user closes the terminal.
/// Its request is carried out like any other, so it relies on the other walls.
fn may_talk(user: std::io::Result<u32>, me: u32) -> bool {
    match user {
        Ok(user) => user == me,
        Err(error) => cfg!(target_os = "macos") && error.kind() == ErrorKind::NotConnected,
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
        let local = request
            .is_err()
            .then(|| serde_json::from_slice::<LocalRequest>(&line));
        drop(line);
        let reply = match request {
            Ok(Request::Follow { session, after }) => {
                let mut follower = daemon.follow(session, after);
                return streaming(reader, async move {
                    while let Some(reply) = follower.next().await {
                        write(&mut writer, &reply).await?;
                    }
                    Ok(())
                })
                .await;
            }
            Ok(Request::Watch) => {
                let mut watch = daemon.watch();
                return streaming(reader, async move {
                    while let Some(reply) = watch.next().await {
                        let mut line = serde_json::to_vec(&reply)?;
                        if line.len() as u64 >= LONGEST_LINE {
                            timeout(
                                Duration::from_secs(15),
                                write(&mut writer, &refused("a row of machine news is too long")),
                            )
                            .await??;
                            break;
                        }
                        line.push(b'\n');
                        timeout(Duration::from_secs(15), writer.write_all(&line)).await??;
                        if matches!(reply, Reply::News(News::SnapshotDone | News::Status(_))) {
                            daemon.remote.lost_commands_shown(&daemon.hub).await;
                        }
                        if matches!(reply, Reply::Problem(_)) {
                            break;
                        }
                    }
                    Ok(())
                })
                .await;
            }
            // It is carried out also when the device hangs up now.
            // Whoever can use the socket works on this machine, so it is no phone.
            Ok(request) => daemon.handle(Kind::Computer, request).await,
            // The text is not repeated, because it could be private.
            Err(_) => match local {
                Some(Ok(request @ LocalRequest::PairWait { .. })) => {
                    let waiting = daemon.remote.local(&daemon.hub.database, request);
                    tokio::pin!(waiting);
                    tokio::select! {
                        biased;
                        reply = &mut waiting => reply,
                        next = reader.fill_buf() => {
                            if next?.is_empty() {
                                return Ok(());
                            }
                            // Leave any pipelined request for the next iteration.
                            waiting.await
                        }
                    }
                }
                Some(Ok(request)) => daemon.remote.local(&daemon.hub.database, request).await,
                _ => refused("Essorun does not understand this request"),
            },
        };
        write(&mut writer, &reply).await?;
        if matches!(reply, Reply::Status(_)) {
            daemon.remote.lost_commands_shown(&daemon.hub).await;
        }
    }
}

async fn streaming(
    mut reader: BufReader<OwnedReadHalf>,
    send: impl Future<Output = std::io::Result<()>>,
) -> std::io::Result<()> {
    let hung_up = async move {
        let mut ignored = [0; 1024];
        while reader.read(&mut ignored).await.is_ok_and(|size| size > 0) {}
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_user_may_talk() {
        assert!(may_talk(Ok(501), 501));
        assert!(!may_talk(Ok(0), 501) && !may_talk(Ok(502), 501));
        let error = |kind| may_talk(Err(std::io::Error::from(kind)), 501);
        assert!(!error(ErrorKind::PermissionDenied) && !error(ErrorKind::Other));
        // It has hung up already. Linux can still tell who it was.
        assert_eq!(error(ErrorKind::NotConnected), cfg!(target_os = "macos"));
    }
}
