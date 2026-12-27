use std::{
    io::{self, BufRead, Write},
    net::SocketAddr,
    os::unix::net::UnixStream,
    path::PathBuf,
};

use clap::{Parser, Subcommand};
use essorun_server::{Config, Server};

#[derive(Parser)]
#[command(about = "Keep and pass locked Essorun messages on a private network")]
struct Args {
    #[arg(long, global = true)]
    folder: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Listen on the private network.
    Run {
        #[arg(long)]
        listen: SocketAddr,
        /// Keep a restored database closed until the list is approved.
        #[arg(long)]
        restore: bool,
    },
    /// Approve the first device for an empty server.
    FirstStart,
    /// Approve a replacement list of devices.
    NewStart,
    /// Close access and review a list after restoring a backup.
    Restore,
    /// Show whether the server is ready.
    Status,
}

fn main() -> std::process::ExitCode {
    if let Err(error) = run(Args::parse()) {
        let _ = writeln!(io::stderr(), "{error}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

fn run(args: Args) -> io::Result<()> {
    let folder = args
        .folder
        .ok_or_else(|| io::Error::other("Give the server folder with --folder."))?;
    let command = match args.command {
        Command::Run { listen, restore } => {
            return tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(async {
                    let config = Config::new(&folder, listen);
                    let config = if restore { config.restoring() } else { config };
                    Server::bind(config).await?.run().await
                });
        }
        Command::FirstStart => "first-start",
        Command::NewStart => "new-start",
        Command::Restore => "restore",
        Command::Status => "status",
    };
    let mut socket = UnixStream::connect(folder.join("server.sock")).map_err(|error| {
        io::Error::new(error.kind(), "Could not reach the server in that folder.")
    })?;
    writeln!(socket, "{command}")?;
    let mut reader = io::BufReader::new(socket.try_clone()?);
    let mut line = String::new();
    let mut accepted = false;
    while reader.read_line(&mut line)? != 0 {
        accepted |= line.starts_with("Saved.")
            || (command == "status"
                && ["Ready.", "Empty.", "Closed for restore."]
                    .iter()
                    .any(|prefix| line.starts_with(prefix)));
        print!("{line}");
        if line.starts_with("Type ") {
            let mut answer = String::new();
            io::stdout().flush()?;
            if io::stdin().read_line(&mut answer)? == 0 {
                break;
            }
            socket.write_all(answer.as_bytes())?;
        }
        line.clear();
    }
    if accepted {
        Ok(())
    } else {
        Err(io::Error::other("The local command did not finish."))
    }
}
