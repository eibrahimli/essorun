//! `essorun-server install`: runs the server as a strict service of systemd.

use std::{
    fmt::Write as _,
    fs::{self, File, OpenOptions, Permissions},
    io::{self, BufRead, Read, Write},
    net::SocketAddr,
    num::NonZeroU32,
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::{address, admin::address_status};

/// Every command uses this folder without `--folder`.
pub const FOLDER: &str = "/var/lib/essorun-server";
/// The name of the system user.
const USER: &str = "essorun-server";
const SERVICE: &str = "essorun-server.service";
const PROGRAM: &str = "/usr/local/bin/essorun-server";
const UNITS: &str = "/etc/systemd/system";
/// systemd also reads services from here. We never write there.
const OTHER_UNITS: [&str; 4] = [
    "/run/systemd/system",
    "/usr/local/lib/systemd/system",
    "/usr/lib/systemd/system",
    "/lib/systemd/system",
];
/// The rest of the system unit search path in systemd.unit(5).
const OTHER_DROP_INS: [&str; 8] = [
    "/etc/systemd/system.control",
    "/run/systemd/system.control",
    "/run/systemd/transient",
    "/run/systemd/generator.early",
    "/etc/systemd/system.attached",
    "/run/systemd/system.attached",
    "/run/systemd/generator",
    "/run/systemd/generator.late",
];
/// The first line of our own unit. Do not change it: older units have it too.
const MARK: &str = "# Written by \"essorun-server install\". It is written again the next time.";

const GETENT: &str = "/usr/bin/getent";
const USERADD: &str = "/usr/sbin/useradd";
const SYSTEMCTL: &str = "/usr/bin/systemctl";
/// A first start makes the database and its reserve.
const ANSWER_WAIT: Duration = Duration::from_secs(30);

/// Checked addresses. Nothing else of the user gets into the unit.
pub struct Plan {
    listen: Vec<SocketAddr>,
    public: bool,
}

impl Plan {
    pub fn new(listen: &[SocketAddr], public: bool) -> io::Result<Self> {
        Ok(Self {
            listen: address::checked(listen, public, false)?,
            public,
        })
    }

    pub fn unit(&self) -> String {
        let mut command = format!("{PROGRAM} --folder {FOLDER} run");
        for address in &self.listen {
            let _ = write!(command, " --listen {address}");
        }
        if self.public {
            command.push_str(" --public");
        }
        // Only these ports need a right of the administrator.
        let capability = if self.listen.iter().any(|one| one.port() < 1024) {
            "CAP_NET_BIND_SERVICE"
        } else {
            ""
        };
        format!(
            "{MARK}
[Unit]
Description=Essorun server
After=network.target
# Try again for ever, for example until a private network is there.
StartLimitIntervalSec=0

[Service]
Type=exec
ExecStart={command}
User={USER}
StateDirectory={USER}
StateDirectoryMode=0700
UMask=0077
Restart=always
RestartSec=5

# A crash writes no memory into a file.
LimitCORE=0
LimitNOFILE=1024
MemoryMax=512M
TasksMax=32

CapabilityBoundingSet={capability}
AmbientCapabilities={capability}
NoNewPrivileges=yes
ProtectSystem=strict
# With the other sandbox settings, ProtectSystem=strict leaves these paths writable.
ReadOnlyPaths=/run
PrivateIPC=yes
InaccessiblePaths=/dev/shm /dev/mqueue
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
DevicePolicy=closed
ProtectProc=invisible
ProcSubset=pid
ProtectClock=yes
ProtectControlGroups=yes
ProtectHostname=yes
ProtectKernelLogs=yes
ProtectKernelModules=yes
ProtectKernelTunables=yes
RestrictNamespaces=yes
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
RestrictRealtime=yes
RestrictSUIDSGID=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes
RemoveIPC=yes
KeyringMode=private
SystemCallArchitectures=native
SystemCallFilter=@system-service
SystemCallFilter=~@privileged @resources
SystemCallErrorNumber=EPERM

[Install]
WantedBy=multi-user.target
"
        )
    }

    /// Installs on this machine, after the administrator typed `yes`.
    pub fn install(&self) -> io::Result<()> {
        if !Path::new("/run/systemd/system").is_dir() {
            return Err(io::Error::other(
                "This needs Linux with systemd. Nothing was changed.",
            ));
        }
        if !nix::unistd::geteuid().is_root() {
            return Err(io::Error::other(
                "Run this as the administrator, with sudo. Nothing was changed.",
            ));
        }
        Installer {
            root: Path::new("/"),
            // The running program itself, also when its file was replaced.
            running: Path::new("/proc/self/exe"),
            administrator: 0,
            system: &mut Programs,
            wait: ANSWER_WAIT,
        }
        .install(self, &mut io::stdin().lock(), &mut io::stdout())
    }
}

/// The programs of the system. Tests write the calls down instead.
trait System {
    fn call(&mut self, program: &'static str, words: &[&str]) -> io::Result<Output>;
}

struct Programs;

impl System for Programs {
    fn call(&mut self, program: &'static str, words: &[&str]) -> io::Result<Output> {
        Command::new(program)
            .args(words)
            .env_clear()
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .env("LC_ALL", "C")
            .current_dir("/")
            .stdin(Stdio::null())
            .output()
    }
}

struct Installer<'a> {
    /// `/`, or a temporary folder in tests.
    root: &'a Path,
    running: &'a Path,
    /// The number of the user who has to own the program.
    administrator: u32,
    system: &'a mut dyn System,
    wait: Duration,
}

/// What is there already, all of it our own.
struct Found {
    user: bool,
    program: bool,
    unit: bool,
    folder: bool,
}

#[derive(Clone, Copy)]
enum Step {
    User,
    Program,
    Unit,
    Reload,
    Enable,
    Restart,
    Answer,
}

impl Step {
    fn text(self) -> String {
        match self {
            Self::User => format!("Make the system user {USER} without a login shell."),
            Self::Program => format!("Put this program at {PROGRAM}."),
            Self::Unit => format!("Write the service {UNITS}/{SERVICE}."),
            Self::Reload => "Let systemd read the service.".into(),
            Self::Enable => "Start the server together with the machine.".into(),
            Self::Restart => "Start the server now. A running one starts again.".into(),
            Self::Answer => "Wait until the server answers.".into(),
        }
    }
}

impl Installer<'_> {
    fn install(
        &mut self,
        plan: &Plan,
        input: &mut dyn BufRead,
        output: &mut dyn Write,
    ) -> io::Result<()> {
        let found = self
            .look()
            .map_err(|error| io::Error::other(format!("{error} Nothing was changed.")))?;
        let steps: Vec<Step> = [
            (!found.user).then_some(Step::User),
            (!found.program).then_some(Step::Program),
            Some(Step::Unit),
            Some(Step::Reload),
            Some(Step::Enable),
            Some(Step::Restart),
            Some(Step::Answer),
        ]
        .into_iter()
        .flatten()
        .collect();

        writeln!(output, "This installs the Essorun server as a service:")?;
        list(output, &steps)?;
        for address in &plan.listen {
            writeln!(output, "It listens on {address}.")?;
        }
        if found.unit {
            writeln!(output, "The addresses of the present service are replaced.")?;
        }
        let kept = if found.folder { " and stay there" } else { "" };
        writeln!(output, "Its data are in {FOLDER}{kept}.")?;
        writeln!(output, "It does not change a firewall.")?;
        writeln!(output, "Type yes to go on.")?;
        output.flush()?;
        let mut answer = String::new();
        input.read_line(&mut answer)?;
        if answer.trim_end() != "yes" {
            return Err(io::Error::other("Nothing was changed."));
        }

        let mut status = String::new();
        for (at, &step) in steps.iter().enumerate() {
            let result = match step {
                Step::User => self.make_user(),
                Step::Program => File::open(self.running)
                    .and_then(|mut program| self.put(PROGRAM, 0o755, &mut program)),
                Step::Unit => self.put(
                    &format!("{UNITS}/{SERVICE}"),
                    0o644,
                    &mut plan.unit().as_bytes(),
                ),
                Step::Reload => self.systemctl(&["daemon-reload"]),
                Step::Enable => self.systemctl(&["enable", SERVICE]),
                Step::Restart => self.systemctl(&["restart", SERVICE]),
                Step::Answer => self.wait_for_answer().map(|text| status = text),
            };
            if let Err(error) = result {
                writeln!(output, "This did not work: {}", step.text())?;
                writeln!(output, "Done before:")?;
                list(output, &steps[..at])?;
                writeln!(output, "Not done:")?;
                list(output, &steps[at..])?;
                writeln!(output, "No data were deleted.")?;
                return Err(io::Error::other(format!(
                    "{error}\nRepair the cause, then run the same command again to finish."
                )));
            }
        }

        writeln!(output, "The server is running as a service.")?;
        let mut ports: Vec<u16> = plan.listen.iter().map(SocketAddr::port).collect();
        ports.sort_unstable();
        ports.dedup();
        for port in ports {
            writeln!(
                output,
                "If a firewall blocks TCP port {port}, open the port yourself."
            )?;
        }
        if status.starts_with("Empty.") {
            writeln!(output, "Next, run: sudo essorun-server first-start")?;
        } else {
            let state = status.lines().next().unwrap_or_default();
            writeln!(output, "{state}\nSee more with: sudo essorun-server status")?;
        }
        for (index, &address) in plan.listen.iter().enumerate() {
            let missing = address_status(address, false);
            if status.lines().any(|line| line == missing) {
                writeln!(output, "{missing} The server keeps trying.")?;
                if index == 0 {
                    writeln!(
                        output,
                        "first-start and address print the first address. Devices cannot connect with that line until it is open."
                    )?;
                }
            }
        }
        Ok(())
    }

    fn at(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }

    /// Changes nothing. Everything that is not our own ends the work.
    fn look(&mut self) -> io::Result<Found> {
        let user = self.user()?;
        let folder = match entry(&self.at(FOLDER))? {
            None => false,
            Some(data) if data.is_dir() && user == Some(data.uid()) => true,
            Some(data) if data.is_dir() => {
                return Err(io::Error::other(format!(
                    "The folder {FOLDER} belongs to the user with the number {}, not to {USER}.",
                    data.uid()
                )));
            }
            Some(_) => return Err(io::Error::other(format!("{FOLDER} is not a folder."))),
        };
        for folder in [UNITS].into_iter().chain(OTHER_UNITS).chain(OTHER_DROP_INS) {
            let path = format!("{folder}/{SERVICE}.d");
            if entry(&self.at(&path))?.is_some() {
                return Err(io::Error::other(format!("There is a drop-in at {path}.")));
            }
        }
        for folder in OTHER_UNITS {
            let path = format!("{folder}/{SERVICE}");
            if entry(&self.at(&path))?.is_some() {
                return Err(foreign(&path));
            }
        }
        let path = format!("{UNITS}/{SERVICE}");
        let unit = match entry(&self.at(&path))? {
            None => false,
            Some(data)
                if data.is_file()
                    && fs::read(self.at(&path))?
                        .split(|&byte| byte == b'\n')
                        .next()
                        == Some(MARK.as_bytes()) =>
            {
                true
            }
            Some(_) => return Err(foreign(&path)),
        };
        let running = fs::metadata(self.running)?;
        // Nobody else may be able to change what the administrator starts.
        let program = entry(&self.at(PROGRAM))?.is_some_and(|data| {
            (data.dev(), data.ino()) == (running.dev(), running.ino())
                && data.uid() == self.administrator
                && data.mode() & 0o7777 == 0o755
        });
        Ok(Found {
            user: user.is_some(),
            program,
            unit,
            folder,
        })
    }

    /// The number of our system user, when there is one.
    fn user(&mut self) -> io::Result<Option<u32>> {
        let output = self.system.call(GETENT, &["passwd", USER])?;
        match output.status.code() {
            Some(0) => {}
            Some(2) => return Ok(None),
            _ => return Err(failed(GETENT, &output)),
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let fields: Vec<&str> = text.trim_end_matches('\n').split(':').collect();
        let [name, _, user, group, _, _, shell] = fields[..] else {
            return Err(io::Error::other(format!(
                "The system gave a strange answer about the user {USER}."
            )));
        };
        let (Ok(user), Ok(group), true) = (user.parse(), group.parse::<u32>(), name == USER) else {
            return Err(io::Error::other(format!(
                "The system gave a strange answer about the user {USER}."
            )));
        };
        if user == 0 || group == 0 {
            return Err(io::Error::other(format!(
                "The user {USER} has the rights of the administrator."
            )));
        }
        // An empty field means the normal shell.
        if !shell.ends_with("/nologin") && !shell.ends_with("/false") {
            return Err(io::Error::other(format!(
                "There is a user {USER} with the login shell \"{shell}\"."
            )));
        }
        Ok(Some(user))
    }

    fn make_user(&mut self) -> io::Result<()> {
        // systemd makes the folder, with the right owner.
        let words = [
            "--system",
            "--user-group",
            "-K",
            "SYS_UID_MAX=899",
            "-K",
            "SYS_GID_MAX=899",
            "--no-create-home",
            "--home-dir",
            FOLDER,
            "--shell",
            "/usr/sbin/nologin",
            USER,
        ];
        self.succeed(USERADD, &words)
    }

    fn systemctl(&mut self, words: &[&str]) -> io::Result<()> {
        self.succeed(SYSTEMCTL, words)
    }

    fn succeed(&mut self, program: &'static str, words: &[&str]) -> io::Result<()> {
        let output = self.system.call(program, words).map_err(|error| {
            io::Error::new(error.kind(), format!("Could not start {program}. {error}"))
        })?;
        if output.status.success() {
            Ok(())
        } else {
            Err(failed(program, &output))
        }
    }

    /// Writes beside the file first, so that it is never there by half.
    fn put(&self, path: &str, mode: u32, from: &mut dyn Read) -> io::Result<()> {
        let target = self.at(path);
        let name = target.file_name().unwrap_or_default().to_string_lossy();
        let new = target.with_file_name(format!(".{name}.new"));
        let mut write = || {
            // An earlier try may have ended before it could remove this.
            match fs::remove_file(&new) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&new)?;
            io::copy(from, &mut file)?;
            file.set_permissions(Permissions::from_mode(mode))?;
            file.sync_all()?;
            fs::rename(&new, &target)
        };
        write().map_err(|error| {
            let _ = fs::remove_file(&new);
            io::Error::new(error.kind(), format!("Could not write {path}. {error}"))
        })
    }

    fn wait_for_answer(&mut self) -> io::Result<String> {
        let until = Instant::now() + self.wait;
        let socket = self.at(FOLDER).join("server.sock");
        let stable = Duration::from_secs(1);
        while Instant::now() < until {
            // Another program may have the folder open while the service fails.
            if let Ok(status) = ask_status(&socket)
                && Instant::now() < until
                && let Some(pid) = self.active_pid()
            {
                if until.saturating_duration_since(Instant::now()) <= stable {
                    break;
                }
                thread::sleep(stable);
                if Instant::now() < until
                    && self.active_pid() == Some(pid)
                    && Instant::now() < until
                {
                    return Ok(status);
                }
            }
            thread::sleep(
                Duration::from_millis(200).min(until.saturating_duration_since(Instant::now())),
            );
        }
        Err(io::Error::other(format!(
            "The server did not answer. Read its log with: sudo journalctl -u {USER}"
        )))
    }

    fn active_pid(&mut self) -> Option<NonZeroU32> {
        self.systemctl(&["is-active", "--quiet", SERVICE]).ok()?;
        let output = self
            .system
            .call(SYSTEMCTL, &["show", "-p", "MainPID", "--value", SERVICE])
            .ok()?;
        if !output.status.success() {
            return None;
        }
        std::str::from_utf8(&output.stdout)
            .ok()?
            .trim()
            .parse()
            .ok()
    }
}

fn list(output: &mut dyn Write, steps: &[Step]) -> io::Result<()> {
    for step in steps {
        writeln!(output, "- {}", step.text())?;
    }
    Ok(())
}

/// The entry itself, also when it is a link.
fn entry(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(data) => Ok(Some(data)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn foreign(path: &str) -> io::Error {
    io::Error::other(format!(
        "There is a service {path} that this command did not write."
    ))
}

fn failed(program: &str, output: &Output) -> io::Error {
    let said = String::from_utf8_lossy(&output.stderr);
    io::Error::other(format!(
        "{program} ended with an error. {}",
        said.trim_end()
    ))
}

fn ask_status(socket: &Path) -> io::Result<String> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(b"status\n")?;
    let mut text = String::new();
    stream.take(4096).read_to_string(&mut text)?;
    if text.is_empty() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(text)
}

#[cfg(test)]
mod tests;
