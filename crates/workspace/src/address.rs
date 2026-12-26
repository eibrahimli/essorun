//! How Git gets to a remote with the login of the user, without showing it.
//!
//! Every user of a machine can see the arguments of all programs. Git itself gives
//! the address of a remote to its helpers as an argument, also when it holds a
//! password: `https://me:secret@example.org/x.git`. So we take the login out of the
//! address and give it to Git in the environment, which only the user can see.

use std::{
    ffi::{OsStr, OsString},
    hash::{BuildHasher, Hasher, RandomState},
};

use tokio::process::Command;

use crate::{
    Error, Result,
    git::{Git, Input, line, run},
};

/// Stands for the address in the arguments for [`Way::command`].
pub const TARGET: &str = "essorun-target";

const USER: &str = "ESSORUN_GIT_USER";
const PASSWORD: &str = "ESSORUN_GIT_PASSWORD";
/// Git asks this for the login, and asks no other program then. It reads the
/// variables itself, so nothing secret is in its own arguments either.
const HELPER: &str = r#"!f() { test "$1" = get && printf 'username=%s\npassword=%s\n' "$ESSORUN_GIT_USER" "$ESSORUN_GIT_PASSWORD"; }; f"#;

/// What Git has to know to use one address under a name.
pub struct Way {
    /// A new one each time. When a remote of the user had the same name, Git would
    /// push to both.
    name: String,
    /// Without the login.
    address: String,
    settings: Vec<(String, OsString)>,
    environment: Vec<(&'static str, OsString)>,
}

impl Way {
    /// `address` is used exactly as it is: the rules of the user, such as
    /// `insteadOf`, were followed before.
    pub fn to(address: &str) -> Self {
        let (address, login) = without_login(address);
        let name = format!(
            "essorun-{:016x}",
            RandomState::new().build_hasher().finish()
        );
        let mut settings: Vec<(String, OsString)> = vec![
            (format!("remote.{name}.url"), (&address).into()),
            // Without this one, the rules for pushing would count.
            (format!("remote.{name}.pushurl"), (&address).into()),
            // The longest rule counts, and none is longer than the whole address.
            (format!("url.{address}.insteadOf"), (&address).into()),
        ];
        let mut environment = Vec::new();
        // The login is only for this machine: the remote can send Git to another one.
        let machine = machine_of(&address);
        match login {
            Some((user, Some(password))) => {
                settings.push(("credential.helper".into(), "".into()));
                settings.push((format!("credential.{machine}.helper"), HELPER.into()));
                environment = vec![(USER, user.into()), (PASSWORD, password.into())];
            }
            Some((user, None)) => {
                settings.push((format!("credential.{machine}.username"), user.into()));
            }
            None => {}
        }
        Self {
            name,
            address,
            settings,
            environment,
        }
    }

    /// Git can apply a second insteadOf rule to the address we already resolved.
    pub async fn checked_command(&self, git: &Git, args: &[&str]) -> Result<Command> {
        let ask = self.command(git, &["ls-remote", "--get-url", TARGET])?;
        let real = run(ask, Input::Nothing).await?;
        if !real.status.success() || line(&real.output) != self.address {
            return Err(Error::NotPublished(
                "The insteadOf settings of Git lead from the address of this remote to another one. \
                 Change them with git config."
                    .into(),
            ));
        }
        self.command(git, args)
    }

    fn command(&self, git: &Git, args: &[&str]) -> Result<Command> {
        let settings = self.settings.iter();
        let settings: Vec<(&str, &OsStr)> = settings
            .map(|(name, value)| (name.as_str(), value.as_os_str()))
            .collect();
        let args: Vec<&OsStr> = args
            .iter()
            .map(|&arg| match arg {
                TARGET => self.name.as_ref(),
                arg => OsStr::new(arg),
            })
            .collect();
        let mut command = git.command_with(&args, &settings)?;
        command.envs(self.environment.iter().cloned());
        Ok(command)
    }
}

/// The beginning of an address, such as `https://example.org:8080`.
fn machine_of(address: &str) -> &str {
    let start = address.find("://").map_or(0, |at| at + 3);
    let end = address[start..].find(['/', '?', '#']);
    end.map_or(address, |end| &address[..start + end])
}

type Login = (String, Option<String>);

/// The address without the login that it holds. Only addresses for the web can
/// have a password.
pub fn without_login(address: &str) -> (String, Option<Login>) {
    let as_it_is = || (address.to_owned(), None);
    let Some((scheme, rest)) = address.split_once("://") else {
        return as_it_is();
    };
    let is_web = ["http", "https"].contains(&scheme.to_ascii_lowercase().as_str());
    let (place, _) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let Some((login, _)) = place.rsplit_once('@').filter(|_| is_web) else {
        return as_it_is();
    };
    let without = format!("{scheme}://{}", &rest[login.len() + 1..]);
    let login = match login.split_once(':') {
        Some((user, password)) => (decoded(user), Some(decoded(password))),
        None => (decoded(login), None),
    };
    (without, Some(login))
}

/// Turns `%40` into `@`. Letters that would break the answer to Git are left out.
fn decoded(text: &str) -> String {
    let (bytes, mut at) = (text.as_bytes(), 0);
    let mut found = Vec::new();
    while at < bytes.len() {
        let two = text.get(at + 1..at + 3).filter(|two| {
            bytes[at] == b'%' && two.bytes().all(|letter| letter.is_ascii_hexdigit())
        });
        match two.and_then(|two| u8::from_str_radix(two, 16).ok()) {
            Some(byte) => {
                found.push(byte);
                at += 3;
            }
            None => {
                found.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&found).replace(char::is_control, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_is_taken_out_of_an_address() {
        let login = |user: &str, password: Option<&str>| {
            Some((user.to_owned(), password.map(str::to_owned)))
        };
        for (address, expected, found) in [
            (
                "https://me:s%40cret@example.org/x.git",
                "https://example.org/x.git",
                login("me", Some("s@cret")),
            ),
            (
                "HTTP://me:a@b:c@example.org:8080/x@y",
                "HTTP://example.org:8080/x@y",
                login("me", Some("a@b:c")),
            ),
            (
                "https://me@example.org/x",
                "https://example.org/x",
                login("me", None),
            ),
            (
                "https://me:100%@example.org",
                "https://example.org",
                login("me", Some("100%")),
            ),
        ] {
            assert_eq!(without_login(address), (expected.to_owned(), found));
        }
        for (address, machine) in [
            ("https://example.org:8080/x.git", "https://example.org:8080"),
            ("http://example.org", "http://example.org"),
        ] {
            assert_eq!(machine_of(address), machine);
        }
        for address in [
            "https://example.org/a@b",
            "git@github.com:ada/x.git",
            "ssh://git@github.com/ada/x.git",
            "../remote.git",
            "/home/ada/a@b",
        ] {
            assert_eq!(without_login(address), (address.to_owned(), None));
        }
    }
}
