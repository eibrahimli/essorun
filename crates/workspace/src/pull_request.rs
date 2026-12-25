//! Pull requests, made with GitHub's own program `gh` and its login.
//!
//! `gh` cannot run in the fence. So everything that says what it does comes from
//! the daemon: the repository, both branches and the title. It runs in an empty
//! place and not in a project, asks nothing, and has a time limit. Only the text
//! comes from an agent, and [`quoted`] takes away everything that this text
//! could do.

use std::{ffi::OsString, path::Path, process::ExitStatus, time::Duration};

use crate::{
    Error, Remote, Result,
    git::{Input, clean_command, run_alone, status_alone},
    program,
};

/// For one answer of the Git host.
const LONGEST: Duration = Duration::from_secs(60);
/// GitHub takes 65,536 letters. Nobody reads that much.
const LONGEST_TEXT: usize = 20_000;
/// A quoted text has no line breaks of its own on the page.
const WIDTH: usize = 100;

/// Which pull request it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    /// Written as `github.com/owner/name`.
    repository: String,
    branch: String,
    base: String,
}

impl Remote {
    pub async fn pull_request(&self, branch: &str) -> Option<PullRequest> {
        // A local mirror can stand in for the repository that hosts pull requests.
        let address = if Address::read(&self.endpoint).is_some() {
            &self.endpoint
        } else {
            &self.address
        };
        PullRequest::new(address, branch, &self.main_branch).await
    }
}

impl PullRequest {
    /// `address` is that of the remote. `None` when it is not one of a Git host.
    pub async fn new(address: &str, branch: &str, base: &str) -> Option<Self> {
        let address = Address::read(address)?;
        let mut host = address.host;
        if address.by_ssh && host != "github.com" {
            host = real_host(&host).await.unwrap_or(host);
        }
        // GitHub also listens there, for networks that close the port of SSH.
        if host == "ssh.github.com" {
            host = "github.com".into();
        }
        Some(Self {
            repository: format!("{host}/{}", address.path),
            branch: branch.into(),
            base: base.into(),
        })
    }

    fn host_and_path(&self) -> (&str, &str) {
        self.repository
            .split_once('/')
            .expect("a host and path were checked")
    }

    /// Checks the login for this host. Exit status is all that we read.
    pub async fn check_login(&self) -> Result<()> {
        let (host, _) = self.host_and_path();
        let path = gh_path(host)?;
        let args = ["auth", "status", "--hostname", host].map(OsString::from);
        let status = status_alone(LONGEST, command(&path, &args)).await?;
        if status.is_some_and(|status| status.success()) {
            return Ok(());
        }
        Err(Error::NotPublished(sign_in(host)))
    }

    /// The web address of the pull request, when somebody made it already. It
    /// may be closed or merged.
    pub async fn find(&self) -> Result<Option<String>> {
        let args = [
            "pr".into(),
            "list".into(),
            format!("--repo={}", self.repository),
            format!("--head={}", self.branch),
            "--state=all".into(),
            // Somebody else can use the same name in a copy of the project.
            "--json=url,isCrossRepository".into(),
            "--jq=.[] | select(.isCrossRepository | not) | .url".into(),
        ];
        let answer = gh(self.host_and_path().0, &args, Input::Nothing).await?;
        Ok(answer.lines().next().and_then(web_address))
    }

    /// Makes it and returns its web address. Look with [`Self::find`] first.
    pub async fn create(&self, title: &str, text: &str) -> Result<String> {
        let (host, path) = self.host_and_path();
        let args = [
            "api".into(),
            format!("repos/{path}/pulls"),
            "--hostname".into(),
            host.into(),
            "--input".into(),
            "-".into(),
            "--jq".into(),
            ".html_url".into(),
        ];
        let input = serde_json::json!({
            "head": self.branch, "base": self.base, "title": title, "body": text,
        });
        let input = Input::Text(input.to_string().into_bytes());
        let answer = gh(host, &args, input).await?;
        let found = answer.lines().rev().find_map(web_address);
        found.ok_or_else(|| {
            Error::NotPublished(
                "GitHub's program gh did not say where the pull request is. Try again, and Essorun \
                 looks for it."
                    .into(),
            )
        })
    }
}

/// Where a remote is, as far as `gh` needs it.
struct Address {
    host: String,
    /// `owner/name`
    path: String,
    by_ssh: bool,
}

impl Address {
    fn read(address: &str) -> Option<Self> {
        let (place, path, by_ssh) = match address.split_once("://") {
            Some((kind, rest)) => {
                let (place, path) = rest.split_once('/')?;
                (place, path, kind.contains("ssh"))
            }
            // The short form: `git@github.com:owner/name.git`
            None => {
                let (place, path) = address.split_once(':')?;
                (place, path, true)
            }
        };
        let host = place.rsplit('@').next()?;
        let host = host.split(':').next()?.to_ascii_lowercase();
        let path = path.trim_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        let good = |part: &str, more: &str| {
            let good = |letter: char| letter.is_ascii_alphanumeric() || more.contains(letter);
            !part.is_empty() && !part.starts_with(['-', '.']) && part.chars().all(good)
        };
        let (owner, name) = path.split_once('/')?;
        let is_good = good(&host, "-.") && good(owner, "-_.") && good(name, "-_.");
        is_good.then(|| Self {
            host,
            path: path.into(),
            by_ssh,
        })
    }
}

/// People with several logins give GitHub other names in their SSH settings,
/// such as `github.com-work`. SSH knows what they mean.
async fn real_host(name: &str) -> Option<String> {
    let mut ssh = clean_command(&program("ssh")?);
    ssh.args(["-G", "--", name]).current_dir("/");
    let answer = run_alone(Duration::from_secs(5), ssh, Input::Nothing).await;
    let answer = answer.ok()??;
    let text = String::from_utf8_lossy(&answer.output).into_owned();
    let host = text.lines().find_map(|line| line.strip_prefix("hostname "));
    let good = |letter: char| letter.is_ascii_alphanumeric() || "-.".contains(letter);
    host.filter(|host| host.chars().all(good))
        .map(str::to_ascii_lowercase)
}

fn web_address(line: &str) -> Option<String> {
    let line = line.trim();
    let good = line.starts_with("https://") && line.len() < 500;
    (good && line.bytes().all(|byte| byte.is_ascii_graphic())).then(|| line.to_owned())
}

fn gh_path(host: &str) -> Result<std::path::PathBuf> {
    program("gh").ok_or_else(|| Error::NotPublished(format!(
        "Install GitHub's program gh from cli.github.com and run gh auth login --hostname {host}."
    )))
}

fn sign_in(host: &str) -> String {
    format!(
        "GitHub's program gh is not signed in on this machine. Run gh auth login --hostname {host}."
    )
}

async fn gh(host: &str, args: &[String], input: Input) -> Result<String> {
    let path = gh_path(host)?;
    let args: Vec<OsString> = args.iter().map(OsString::from).collect();
    let answer = run_alone(LONGEST, command(&path, &args), input).await?;
    let answer =
        answer.ok_or_else(|| Error::NotPublished("GitHub did not answer in time.".into()))?;
    if answer.status.success() {
        return Ok(String::from_utf8_lossy(&answer.output).into_owned());
    }
    let errors = String::from_utf8_lossy(&answer.errors).into_owned();
    Err(Error::NotPublished(reason(host, answer.status, &errors)))
}

fn command(path: &Path, args: &[OsString]) -> tokio::process::Command {
    let mut command = clean_command(path);
    // These could lead it somewhere else, or make it write its login.
    for name in ["GH_REPO", "GH_HOST", "GH_DEBUG", "DEBUG", "GH_FORCE_TTY"] {
        command.env_remove(name);
    }
    for (name, value) in [
        ("GH_PROMPT_DISABLED", "1"),
        ("GH_NO_UPDATE_NOTIFIER", "1"),
        ("GH_SPINNER_DISABLED", "1"),
        ("GH_PAGER", "cat"),
        ("GH_BROWSER", "false"),
        ("GH_EDITOR", "false"),
        ("NO_COLOR", "1"),
    ] {
        command.env(name, value);
    }
    // There is no project here from which it could guess something.
    command.args(args).current_dir("/");
    command
}

fn reason(host: &str, status: ExitStatus, errors: &str) -> String {
    // The number is in `gh help exit-codes`.
    if status.code() == Some(4) || errors.contains("gh auth login") {
        return sign_in(host);
    }
    let line = errors.lines().map(harmless).find(|line| !line.is_empty());
    let line = line.unwrap_or_else(|| "it gave no reason".into());
    let short: String = line.chars().take(300).collect();
    format!("The pull request could not be made. GitHub's program gh says: {short}")
}

/// Letters that change how the others look, or that nobody can see.
fn is_hidden(letter: char) -> bool {
    letter.is_control()
        || matches!(letter,
            '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e0fff}')
}

/// One line without anything that cannot be seen.
pub fn harmless(text: &str) -> String {
    let shown = text.trim().chars().filter(|letter| !is_hidden(*letter));
    shown.collect()
}

/// A text of an agent for a page on the web. It becomes a block of code, in
/// which nothing has a meaning: no "@name" tells a stranger something, no "#12"
/// or "fixes" touches an issue, and no picture is loaded.
pub fn quoted(text: &str) -> String {
    let mut lines = Vec::new();
    let mut left = LONGEST_TEXT;
    for line in text.trim().lines() {
        let line = harmless_line(line);
        let length = line.chars().count() + 1;
        if length > left {
            lines.push("[The rest is left out here]".to_owned());
            break;
        }
        left -= length;
        wrap(&line, &mut lines);
    }
    // A longer row of the same sign than any inside, so the text cannot end it.
    let longest = lines.iter().map(|line| longest_row(line)).max();
    let fence = "`".repeat(longest.unwrap_or(0).max(2) + 1);
    format!("{fence}text\n{}\n{fence}\n", lines.join("\n"))
}

/// Keeps the spaces at the beginning.
fn harmless_line(line: &str) -> String {
    let line = line.replace('\t', "    ");
    let shown = line.trim_end().chars().filter(|letter| !is_hidden(*letter));
    shown.collect()
}

fn longest_row(line: &str) -> usize {
    let rows = line.split(|letter| letter != '`').map(str::len);
    rows.max().unwrap_or(0)
}

/// Breaks a long line between two words. A word is never broken.
fn wrap(line: &str, lines: &mut Vec<String>) {
    let text = line.trim_start();
    // It begins with the spaces of the line.
    let mut now = line[..line.len() - text.len()].to_owned();
    let mut has_word = false;
    for word in text.split(' ') {
        if has_word && now.chars().count() + 1 + word.chars().count() > WIDTH {
            lines.push(std::mem::take(&mut now));
        } else if has_word {
            now.push(' ');
        }
        now.push_str(word);
        has_word = true;
    }
    lines.push(now);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(address: &str) -> Option<String> {
        let address = Address::read(address)?;
        let how = if address.by_ssh { "ssh" } else { "web" };
        Some(format!("{how} {} {}", address.host, address.path))
    }

    #[test]
    fn the_repository_is_found_in_every_usual_address() {
        for (address, expected) in [
            (
                "https://github.com/ada/my-app.git",
                "web github.com ada/my-app",
            ),
            (
                "https://me:secret@GitHub.com/ada/my.app/",
                "web github.com ada/my.app",
            ),
            ("git@github.com:ada/my-app.git", "ssh github.com ada/my-app"),
            (
                "github.com-work:ada/my-app",
                "ssh github.com-work ada/my-app",
            ),
            (
                "ssh://git@ssh.github.com:443/ada/my-app.git",
                "ssh ssh.github.com ada/my-app",
            ),
        ] {
            assert_eq!(read(address).as_deref(), Some(expected), "{address}");
        }
        for address in [
            "../remote.git",
            "/home/ada/remote.git",
            "file:///home/ada/remote.git",
            "https://github.com/ada",
            "https://github.com/ada/my-app/more",
            "https://github.com/ada/--web",
            "https://github.com/../x",
            "git@github.com:ada/a b",
        ] {
            assert_eq!(read(address), None, "{address}");
        }
    }

    #[test]
    fn a_quoted_text_cannot_do_anything() {
        let text =
            "Hello @ada, fixes #1\n```\nstill `` inside ````\n\u{202e}back\u{1b}[31m\n\n  a\tb";
        let quoted = quoted(text);
        assert_eq!(
            quoted,
            "`````text\nHello @ada, fixes #1\n```\nstill `` inside ````\nback[31m\n\n  a    \
             b\n`````\n"
        );
    }

    #[test]
    fn a_long_text_is_wrapped_and_cut() {
        let line = "word ".repeat(50);
        let quoted = super::quoted(&line);
        assert!(quoted.lines().all(|line| line.len() <= WIDTH), "{quoted}");
        assert_eq!(quoted.matches("word").count(), 50);
        let word = "x".repeat(300);
        assert!(super::quoted(&word).contains(&word));
        let quoted = super::quoted(&"a line\n".repeat(10_000));
        assert!(quoted.len() < LONGEST_TEXT + 100 && quoted.contains("left out"));
    }

    #[test]
    fn only_a_web_address_counts() {
        let good = "https://github.com/ada/my-app/pull/1";
        assert_eq!(web_address(&format!("{good}\r")), Some(good.into()));
        assert_eq!(web_address("http://github.com/x"), None);
        assert_eq!(web_address("https://github.com/x y"), None);
    }
}
