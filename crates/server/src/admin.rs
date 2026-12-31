use std::{io, net::SocketAddr};

use essorun_connection::limits::APPROVAL;
use essorun_core::address::{ServerAddress, ServerKey};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::{Instant, timeout, timeout_at},
};

use crate::{Shared, limits, service::StartMode};

async fn line(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for _ in 0..limits::ADMIN_LINE {
        let next = stream.read_u8().await?;
        if next == b'\n' {
            return Ok(bytes);
        }
        bytes.push(next);
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "The local command is too long.",
    ))
}

pub(crate) async fn serve(
    service: Shared,
    mut stream: UnixStream,
    listen: SocketAddr,
    pin: ServerKey,
) {
    let Ok(Ok(command)) = timeout(essorun_connection::limits::LOGIN, line(&mut stream)).await
    else {
        return;
    };
    let mode = match command.as_slice() {
        b"status" => {
            let status = service.lock().unwrap().status();
            let _ = stream.write_all(status.as_bytes()).await;
            return;
        }
        b"first-start" => StartMode::First,
        b"new-door-key" => {
            let result = service.lock().unwrap().rotate_door();
            let message = if result.is_ok() {
                b"Saved. The door key changed. Run essorun-server address for the new line.\n"
                    .as_slice()
            } else {
                b"Could not save the new door key.\n".as_slice()
            };
            let _ = stream.write_all(message).await;
            return;
        }
        b"new-start" => StartMode::New,
        b"restore" => StartMode::Restore,
        line if line == b"address" || line.starts_with(b"address ") => {
            let endpoint = if line == b"address" {
                Some(ServerAddress::from(listen))
            } else {
                std::str::from_utf8(&line[8..])
                    .ok()
                    .and_then(|host| host.parse::<ServerAddress>().ok())
                    .filter(|address| address.keys().is_none())
            };
            if let Some(endpoint) = endpoint {
                let _ = timeout(
                    ADDRESS_WRITE,
                    write_address(&service, &mut stream, endpoint, pin),
                )
                .await;
            } else {
                let _ = stream.write_all(b"Give a host and port.\n").await;
            }
            return;
        }
        _ => {
            let _ = stream.write_all(b"Unknown local command.\n").await;
            return;
        }
    };
    let approval = service.lock().unwrap().open_approval(mode);
    let (ticket, receiver, notices) = match approval {
        Ok(approval) => approval,
        Err(message) => {
            let _ = stream.write_all(message.as_bytes()).await;
            return;
        }
    };
    let guard = ApprovalGuard { service, ticket };
    let deadline = Instant::now() + APPROVAL;
    let _ = timeout_at(deadline, async {
        if mode == StartMode::First {
            write_address(&guard.service, &mut stream, listen.into(), pin).await?;
        }
        review(&guard, &mut stream, receiver, notices).await
    })
    .await;
}

const ADDRESS_WRITE: std::time::Duration = std::time::Duration::from_secs(2);

async fn write_address(
    service: &Shared,
    stream: &mut UnixStream,
    endpoint: ServerAddress,
    pin: ServerKey,
) -> io::Result<()> {
    let updates = service.lock().unwrap().door_updates();
    let address = endpoint.with_keys(pin, updates.borrow().key.clone());
    let line = address.to_secret_text();
    stream.write_all(line.as_bytes()).await?;
    stream.write_all(b"\n").await
}

async fn review(
    guard: &ApprovalGuard,
    stream: &mut UnixStream,
    mut receiver: tokio::sync::mpsc::Receiver<String>,
    mut notices: tokio::sync::watch::Receiver<()>,
) -> io::Result<()> {
    stream
        .write_all(b"Waiting for a device. Connect a computer first when restoring.\n")
        .await?;
    loop {
        let review = tokio::select! {
            result = receiver.recv() => result.ok_or(io::ErrorKind::BrokenPipe)?,
            result = notices.changed() => {
                result.map_err(io::Error::other)?;
                turned_away(stream).await?;
                continue;
            }
            _ = stream.read_u8() => return Ok(()),
        };
        if notices.has_changed().unwrap_or(false) {
            notices.borrow_and_update();
            turned_away(stream).await?;
        }
        stream.write_all(review.as_bytes()).await?;
        let consent = line(stream).await?;
        let (result, another) = guard
            .service
            .lock()
            .unwrap()
            .approve(guard.ticket, &consent);
        stream.write_all(result.as_bytes()).await?;
        if !another {
            return Ok(());
        }
    }
}

async fn turned_away(stream: &mut UnixStream) -> io::Result<()> {
    stream
        .write_all(b"A device was turned away while staging its list.\n")
        .await
}

struct ApprovalGuard {
    service: Shared,
    ticket: u64,
}

impl Drop for ApprovalGuard {
    fn drop(&mut self) {
        if let Ok(mut service) = self.service.lock() {
            service.cancel_approval(self.ticket);
        }
    }
}
