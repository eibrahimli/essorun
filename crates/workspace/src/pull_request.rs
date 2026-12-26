//! Pull requests, made with GitHub's own program `gh` and its login.
//!
//! `gh` cannot run in the fence. So everything that says what it does comes from
//! the daemon: the repository, both branches and the title. It runs in an empty
//! place and not in a project, asks nothing, and has a time limit. Only the text
//! comes from an agent, and [`quoted`] takes away everything that this text
//! could do. The title and the text are private, so they are never arguments.

use std::{process::ExitStatus, time::Duration};

use tokio::process::Command;

use crate::{
    Error, Remote, Result,
    git::{Input, clean_command, run_alone},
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
    /// Such as `github.com`.
    host: String,
    /// `owner/name`
    path: String,
    branch: String,
    base: String,
}

/// The project on its Git host, such as `github.com/owner/name`. `None` when this is
/// not the address of a Git host.
pub async fn repository(address: &str) -> Option<String> {
    let address = Address::read(address)?;
    let mut host = address.host;
    if address.by_ssh && host != "github.com" {
        host = real_host(&host).await.unwrap_or(host);
    }
    // GitHub also listens there, for networks that close the port of SSH.
    if host == "ssh.github.com" {
        host = "github.com".into();
    }
    Some(format!("{host}/{}", address.path))
}

impl PullRequest {
    /// `None` when no pull request can be made there.
    pub fn new(remote: &Remote, branch: &str) -> Option<Self> {
        let (host, path) = remote.repository.as_deref()?.split_once('/')?;
        Some(Self {
            host: host.into(),
            path: path.into(),
            branch: branch.into(),
            base: remote.main_branch.clone(),
        })
    }

    /// Can `gh` make pull requests there? It shows its login only with stars, and we
    /// look only at how it ends.
    pub async fn check_login(&self) -> Result<()> {
        let host = &self.host;
        let args = ["auth", "status", "--hostname", host].map(String::from);
        let answer = run_alone(LONGEST, self.command(&args)?, Input::Nothing).await?;
        match answer {
            Some(answer) if answer.status.success() => Ok(()),
            _ => Err(Error::NotPublished(format!(
                "GitHub's program gh cannot use {host}. Run gh auth status --hostname {host} to \
                 see why, or gh auth login --hostname {host} to sign in. Pull requests work only \
                 on GitHub"
            ))),
        }
    }

    /// The web address of the pull request, when somebody made it already. It
    /// may be closed or merged.
    pub async fn find(&self) -> Result<Option<String>> {
        let args = [
            "pr".into(),
            "list".into(),
            format!("--repo={}/{}", self.host, self.path),
            format!("--head={}", self.branch),
            "--state=all".into(),
            // Somebody else can use the same name in a copy of the project.
            "--json=url,isCrossRepository".into(),
            "--jq=.[] | select(.isCrossRepository | not) | .url".into(),
        ];
        let answer = self.gh(&args, Input::Nothing).await?;
        Ok(answer.lines().next().and_then(web_address))
    }

    /// Open pull requests from this branch, and whether its commit was merged.
    pub async fn before_removal(&self, commit: &str) -> Result<(Vec<String>, bool)> {
        let args = [
            "pr".into(),
            "list".into(),
            format!("--repo={}/{}", self.host, self.path),
            format!("--head={}", self.branch),
            "--state=all".into(),
            "--limit=1000".into(),
            "--json=url,state,headRefOid,isCrossRepository".into(),
            "--jq=map(select(.isCrossRepository | not))".into(),
        ];
        let answer = self.gh_for_removal(&args).await?;
        let pulls: Vec<serde_json::Value> = serde_json::from_str(&answer)
            .map_err(|_| Error::NotPublished("GitHub did not list the pull requests.".into()))?;
        let mut open = Vec::new();
        let mut merged = false;
        for pull in pulls {
            match pull["state"].as_str() {
                Some("OPEN") => {
                    let url = pull["url"].as_str().and_then(web_address).ok_or_else(|| {
                        Error::NotPublished("GitHub did not say where a pull request is.".into())
                    })?;
                    open.push(url);
                }
                Some("MERGED") => merged |= pull["headRefOid"].as_str() == Some(commit),
                Some("CLOSED") => {}
                _ => {
                    return Err(Error::NotPublished(
                        "GitHub did not say if a pull request is open.".into(),
                    ));
                }
            }
        }
        Ok((open, merged))
    }

    /// The main commit might be too new to be in the local repository.
    pub async fn is_on_main(&self, main: &str, commit: &str) -> Result<bool> {
        let args = [
            "api".into(),
            format!("repos/{}/compare/{main}...{commit}", self.path),
            format!("--hostname={}", self.host),
            "--jq=.status".into(),
        ];
        match self.gh_for_removal(&args).await?.trim() {
            "identical" | "behind" => Ok(true),
            "ahead" | "diverged" => Ok(false),
            _ => Err(Error::NotPublished(
                "GitHub did not compare the commits.".into(),
            )),
        }
    }

    /// Makes it and returns its web address. Look with [`Self::find`] first.
    pub async fn create(&self, title: &str, text: &str) -> Result<String> {
        let args = [
            "api".into(),
            format!("repos/{}/pulls", self.path),
            format!("--hostname={}", self.host),
            "--method=POST".into(),
            "--jq=.html_url".into(),
            // The other users of this machine can see the arguments.
            "--input=-".into(),
        ];
        let new = serde_json::json!({
            "title": title,
            "body": text,
            "head": self.branch,
            "base": self.base,
        });
        let input = Input::Text(new.to_string().into_bytes());
        let answer = self.gh(&args, input).await?;
        let found = answer.lines().rev().find_map(web_address);
        found.ok_or_else(|| {
            Error::NotPublished(
                "GitHub's program gh did not say where the pull request is. Try again, and Essorun \
                 looks for it."
                    .into(),
            )
        })
    }

    async fn gh(&self, args: &[String], input: Input) -> Result<String> {
        run_gh(self.command(args)?, input, |status, errors| {
            reason(&self.host, status, errors)
        })
        .await
    }

    async fn gh_for_removal(&self, args: &[String]) -> Result<String> {
        let command = self.command(args).map_err(|_| {
            Error::NotPublished("GitHub's program gh is not installed on this machine.".into())
        })?;
        run_gh(command, Input::Nothing, removal_reason).await
    }

    fn command(&self, args: &[String]) -> Result<Command> {
        let Some(path) = program("gh") else {
            return Err(Error::NotPublished(format!(
                "GitHub's program gh is not installed on this machine. It is on cli.github.com. \
                 Then run gh auth login --hostname {}",
                self.host
            )));
        };
        let mut command = clean_command(&path);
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
        Ok(command)
    }
}

async fn run_gh(
    command: Command,
    input: Input,
    reason: impl FnOnce(ExitStatus, &str) -> String,
) -> Result<String> {
    let answer = run_alone(LONGEST, command, input).await?;
    let late = || Error::NotPublished("GitHub did not answer in time.".into());
    let answer = answer.ok_or_else(late)?;
    if answer.status.success() {
        return Ok(String::from_utf8_lossy(&answer.output).into_owned());
    }
    let errors = String::from_utf8_lossy(&answer.errors);
    Err(Error::NotPublished(reason(answer.status, &errors)))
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

fn reason(host: &str, status: ExitStatus, errors: &str) -> String {
    // The number is in `gh help exit-codes`.
    if status.code() == Some(4) || errors.contains("gh auth login") {
        return format!(
            "GitHub's program gh is not signed in on this machine. Run gh auth login --hostname \
             {host}"
        );
    }
    // The first line is often only a number, and the next one says what is wrong.
    let lines: Vec<String> = errors.lines().map(harmless).collect();
    let short: String = match lines.join(" ").trim() {
        "" => "it gave no reason".into(),
        all => all.chars().take(300).collect(),
    };
    format!("The pull request could not be made. GitHub's program gh says: {short}")
}

/// The program can repeat an address or password. Show only known reasons.
fn removal_reason(status: ExitStatus, errors: &str) -> String {
    if status.code() == Some(4) || errors.contains("gh auth login") {
        return "GitHub's program gh is not signed in on this machine. Run gh auth login.".into();
    }
    let http = errors.split_once("HTTP ").and_then(|(_, rest)| {
        rest.split(|letter: char| !letter.is_ascii_digit())
            .next()?
            .parse::<u16>()
            .ok()
    });
    match http.filter(|code| (100..=599).contains(code)) {
        Some(code) => format!("GitHub replied with HTTP {code}."),
        None => "GitHub's program gh could not check the branch.".into(),
    }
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
