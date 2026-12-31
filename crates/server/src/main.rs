use std::{
    io::{self, BufRead, IsTerminal, Write},
    net::SocketAddr,
    os::unix::net::UnixStream,
    path::PathBuf,
};

use clap::{Parser, Subcommand};
use essorun_core::address::ServerAddress;
use essorun_server::{Config, Server};
use zeroize::{Zeroize, Zeroizing};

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
    /// Print the full server line. Supply the host and port your devices use.
    Address { endpoint: Option<String> },
    /// Change the door key.
    NewDoorKey,
    /// Replace the server key and the door key.
    NewServerKey,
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
    if matches!(
        args.command,
        Command::FirstStart | Command::NewStart | Command::Restore
    ) && !(io::stdin().is_terminal() && io::stdout().is_terminal())
    {
        return Err(io::Error::other(
            "Run this command in an interactive terminal.",
        ));
    }
    let mut address = false;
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
        Command::FirstStart => "first-start".to_owned(),
        Command::NewStart => "new-start".to_owned(),
        Command::Restore => "restore".to_owned(),
        Command::Status => "status".to_owned(),
        Command::NewDoorKey => "new-door-key".to_owned(),
        Command::NewServerKey => "new-server-key".to_owned(),
        Command::Address { endpoint } => {
            address = true;
            match endpoint {
                Some(endpoint) => {
                    let endpoint = Zeroizing::new(endpoint);
                    let endpoint = endpoint
                        .parse::<ServerAddress>()
                        .ok()
                        .filter(|endpoint| endpoint.keys().is_none())
                        .ok_or_else(|| io::Error::other("Give only a host and port."))?;
                    format!("address {endpoint}")
                }
                None => "address".to_owned(),
            }
        }
    };
    let mut socket = UnixStream::connect(folder.join("server.sock")).map_err(|error| {
        io::Error::new(error.kind(), "Could not reach the server in that folder.")
    })?;
    writeln!(socket, "{command}")?;
    let mut reader = io::BufReader::new(socket.try_clone()?);
    let mut line = Zeroizing::new(String::new());
    let mut accepted = false;
    while reader.read_line(&mut line)? != 0 {
        accepted |= line.starts_with("Saved.")
            || (address
                && line
                    .trim_end()
                    .parse::<ServerAddress>()
                    .is_ok_and(|line| line.keys().is_some()))
            || (command == "status"
                && [
                    "Ready.",
                    "Empty.",
                    "Closed for restore.",
                    "Closed for key recovery.",
                ]
                .iter()
                .any(|prefix| line.starts_with(prefix)));
        print!("{}", *line);
        if line.starts_with("Type ") {
            let mut answer = String::new();
            io::stdout().flush()?;
            if io::stdin().read_line(&mut answer)? == 0 {
                break;
            }
            socket.write_all(answer.as_bytes())?;
        }
        line.zeroize();
    }
    if accepted {
        Ok(())
    } else {
        Err(io::Error::other("The local command did not finish."))
    }
}
