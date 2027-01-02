use std::{fmt::Write as _, io, net::SocketAddr};

use essorun_connection::limits::APPROVAL;
use essorun_core::address::ServerAddress;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::{Instant, timeout, timeout_at},
};

use crate::{
    Shared, limits,
    listeners::Listening,
    service::{KEY_MISMATCH, StartMode},
};

pub(crate) fn address_status(address: SocketAddr, open: bool) -> String {
    let state = if open { "open" } else { "not open" };
    format!("Address {address}: {state}.")
}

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

pub(crate) async fn serve(service: Shared, mut stream: UnixStream, addresses: Vec<Listening>) {
    let listen = addresses[0].address;
    let Ok(Ok(command)) = timeout(essorun_connection::limits::LOGIN, line(&mut stream)).await
    else {
        return;
    };
    let mode = match command.as_slice() {
        b"status" => {
            let mut status = {
                let service = service.lock().unwrap();
                if service.identity().is_some() {
                    service.status()
                } else {
                    format!("Closed for key recovery.\n{KEY_MISMATCH}Refused start proofs: 0.\n")
                }
            };
            for one in &addresses {
                let _ = writeln!(status, "{}", address_status(one.address, one.open));
            }
            let _ = stream.write_all(status.as_bytes()).await;
            return;
        }
        b"first-start" => StartMode::First,
        b"new-door-key" => {
            let message = {
                let mut service = service.lock().unwrap();
                if service.identity().is_none() {
                    KEY_MISMATCH
                } else if service.rotate_door().is_ok() {
                    "Saved. The door key changed. Run essorun-server address for the new line.\n"
                } else {
                    "Could not save the new door key.\n"
                }
            };
            let _ = stream.write_all(message.as_bytes()).await;
            return;
        }
        b"new-server-key" => {
            let _ = timeout(APPROVAL, rotate_identity(&service, &mut stream, listen)).await;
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
                    write_address(&service, &mut stream, endpoint),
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
    let approval = {
        let mut service = service.lock().unwrap();
        if service.identity().is_none() {
            Err(KEY_MISMATCH)
        } else {
            service.open_approval(mode)
        }
    };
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
            write_address(&guard.service, &mut stream, listen.into()).await?;
        }
        let code = guard.service.lock().unwrap().start_code(ticket);
        let Some(code) = code else {
            return Ok(());
        };
        stream.write_all(b"Start code: ").await?;
        stream.write_all(code.as_bytes()).await?;
        stream.write_all(b"\n").await?;
        drop(code);
        review(&guard, mode, &mut stream, receiver, notices).await
    })
    .await;
}

const ADDRESS_WRITE: std::time::Duration = std::time::Duration::from_secs(2);

async fn write_address(
    service: &Shared,
    stream: &mut UnixStream,
    endpoint: ServerAddress,
) -> io::Result<()> {
    let address = service.lock().unwrap().address(endpoint);
    let Some(address) = address else {
        return stream.write_all(KEY_MISMATCH.as_bytes()).await;
    };
    write_line(stream, address).await
}

async fn write_line(stream: &mut UnixStream, address: ServerAddress) -> io::Result<()> {
    let line = address.to_secret_text();
    stream.write_all(line.as_bytes()).await?;
    stream.write_all(b"\n").await
}

async fn rotate_identity(
    service: &Shared,
    stream: &mut UnixStream,
    listen: SocketAddr,
) -> io::Result<()> {
    let before = service.lock().unwrap().identity().map(|one| one.pin);
    stream.write_all(b"Every device and machine will be cut off until it gets the new server line. Share the new line privately from this terminal.\nType yes to replace the server key.\n").await?;
    if line(stream).await? != b"yes" {
        return stream.write_all(b"The server key was not changed.\n").await;
    }
    let updated = {
        let mut service = service.lock().unwrap();
        if service.identity().map(|one| one.pin) != before {
            Err(io::Error::other(
                "Another terminal already replaced the key. Run essorun-server address for the current line.",
            ))
        } else {
            service
                .rotate_identity()
                .map(|()| service.address(listen.into()).unwrap())
        }
    };
    let address = match updated {
        Ok(address) => address,
        Err(error) => {
            return stream
                .write_all(format!("Could not change the server key. {error}\n").as_bytes())
                .await;
        }
    };
    stream
        .write_all(b"Saved. The server key and the door key changed.\n")
        .await?;
    write_line(stream, address).await
}

async fn review(
    guard: &ApprovalGuard,
    mode: StartMode,
    stream: &mut UnixStream,
    mut receiver: tokio::sync::mpsc::Receiver<String>,
    mut notices: tokio::sync::watch::Receiver<()>,
) -> io::Result<()> {
    let waiting = match mode {
        StartMode::First => "Waiting for a device.\n",
        StartMode::New => {
            "Waiting for a device. If the server came back from a backup, run essorun setup --new-start on the computer with the latest list.\n"
        }
        // The essorun tool sends nothing that this mode takes.
        StartMode::Restore => {
            "Waiting for a device. To open the server with the essorun tool, end this command and run new-start.\n"
        }
    };
    stream.write_all(waiting.as_bytes()).await?;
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
