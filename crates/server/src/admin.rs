use std::io;

use essorun_connection::limits::APPROVAL;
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

pub(crate) async fn serve(service: Shared, mut stream: UnixStream) {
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
        b"new-start" => StartMode::New,
        b"restore" => StartMode::Restore,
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
    let _ = timeout_at(deadline, review(&guard, &mut stream, receiver, notices)).await;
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
