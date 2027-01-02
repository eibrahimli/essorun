use std::{
    io::{self, BufRead, IsTerminal, Write},
    net::SocketAddr,
    os::unix::net::UnixStream,
    path::PathBuf,
};

use clap::{Parser, Subcommand};
use essorun_core::address::ServerAddress;
use essorun_server::{Config, Server, install};
use zeroize::{Zeroize, Zeroizing};

#[derive(Parser)]
#[command(about = "Keep and pass locked Essorun messages on a private network")]
struct Args {
    /// The private folder of the server. Without it, /var/lib/essorun-server.
    #[arg(long, global = true)]
    folder: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Args)]
struct Listen {
    /// A private address with its port. Give this up to four times.
    #[arg(long = "listen", value_name = "ADDRESS:PORT", required = true)]
    addresses: Vec<SocketAddr>,
    /// Allow public addresses, in a version that has them enabled.
    #[arg(long)]
    public: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Listen on the private network.
    Run {
        #[command(flatten)]
        listen: Listen,
        /// Keep a restored database closed until the list is approved.
        #[arg(long)]
        restore: bool,
    },
    /// Run the server as a strict service of systemd, now and after a restart.
    Install {
        #[command(flatten)]
        listen: Listen,
        /// Print the service and change nothing.
        #[arg(long)]
        print: bool,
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

impl Args {
    fn folder(&self) -> PathBuf {
        self.folder
            .clone()
            .unwrap_or_else(|| install::FOLDER.into())
    }
}

fn main() -> std::process::ExitCode {
    if let Err(error) = run(Args::parse()) {
        let _ = writeln!(io::stderr(), "{error}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

fn run(args: Args) -> io::Result<()> {
    if args.folder.is_some() && matches!(args.command, Command::Install { .. }) {
        return Err(io::Error::other(format!(
            "The service always uses {}. Leave out --folder.",
            install::FOLDER
        )));
    }
    let folder = args.folder();
    if matches!(
        args.command,
        Command::FirstStart
            | Command::NewStart
            | Command::Restore
            | Command::Install { print: false, .. }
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
                    let mut config = Config::new(&folder, listen.addresses);
                    if listen.public {
                        config = config.public();
                    }
                    if restore {
                        config = config.restoring();
                    }
                    Server::bind(config).await?.run().await
                });
        }
        Command::Install { listen, print } => {
            let plan = install::Plan::new(&listen.addresses, listen.public)?;
            if print {
                return io::stdout().write_all(plan.unit().as_bytes());
            }
            return plan.install();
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
        let hint = if error.kind() == io::ErrorKind::PermissionDenied {
            " Try it with sudo."
        } else {
            ""
        };
        io::Error::new(
            error.kind(),
            format!("Could not reach the server in {}.{hint}", folder.display()),
        )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_uses_the_folder_of_the_service_without_the_option() {
        for words in [
            &["status"][..],
            &["run", "--listen", "10.0.0.1:443"],
            &["first-start"],
        ] {
            let args = Args::try_parse_from([&["essorun-server"], words].concat()).unwrap();
            assert_eq!(args.folder(), PathBuf::from("/var/lib/essorun-server"));
        }
        let own = ["essorun-server", "status", "--folder", "/srv/own"];
        let args = Args::try_parse_from(own).unwrap();
        assert_eq!(args.folder(), PathBuf::from("/srv/own"));
    }
}
