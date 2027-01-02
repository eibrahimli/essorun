//! Agents that work in a folder of Essorun: OpenCode, Antigravity CLI and Gemini
//! CLI. They find none of the user's own settings, hooks, rules and servers there,
//! only a link to the login.
//!
//! Antigravity CLI and Gemini CLI get a folder for each session. So no session can
//! read the conversation of another one, and deleting the folder deletes the
//! conversation. OpenCode keeps its login in the same database as all
//! conversations, so its sessions share one folder.

use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs,
    io::{self, ErrorKind},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, symlink},
    },
    path::{Path, PathBuf},
};

use essorun_core::permission::Permission;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{AgentKind, Error, Result, SessionLimits, StartOptions, fence, session};

/// Everything that belongs to these agents, in the folder for all agents.
pub(crate) const FENCED: &str = "fenced";

/// What the agent gets at its start.
#[derive(Debug)]
pub(crate) struct Own {
    /// The agent keeps its conversations here. It can change everything in it.
    pub folder: PathBuf,
    /// Files that the agent needs and must not change.
    pub fixed: Option<PathBuf>,
    /// The files behind the links to logins that the agent may refresh in place.
    pub logins: Vec<PathBuf>,
    /// The files behind links that the agent only needs to read.
    pub read_only_logins: Vec<PathBuf>,
    /// The links themselves.
    links: Vec<PathBuf>,
    /// Folders of a project whose files could start programs without a question.
    pub covered: &'static [&'static str],
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
    /// The name of the session's folder.
    pub key: String,
    /// What to delete together with the conversation.
    of_session: PathBuf,
    is_new: bool,
}

fn name(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::OpenCode => "opencode",
        AgentKind::Antigravity => "antigravity",
        AgentKind::Gemini => "gemini",
        AgentKind::Codex | AgentKind::ClaudeCode => unreachable!("it has no folder here"),
    }
}

const SESSION_ROOTS: [&str; 3] = ["antigravity", "gemini", "opencode-sessions"];

fn session_root(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::OpenCode => "opencode-sessions",
        _ => name(kind),
    }
}

/// The folder of one session, by the name of the session's folder.
fn of_session(kind: AgentKind, fenced: &Path, key: &str) -> PathBuf {
    fenced.join(session_root(kind)).join(key)
}

/// A delete has the same temporary path even when no conversation was saved.
pub fn delete_fenced_session(kind: AgentKind, state: &Path, temp: &Path) -> io::Result<()> {
    if kind.needs_fence() {
        let path = of_session(kind, &state.join(FENCED), &key(temp));
        remove_session(&path)?;
    }
    Ok(())
}

/// Only the per-session roots contain folders that can be removed this way.
pub fn clean_fenced_sessions(state: &Path, temps: &[PathBuf]) -> io::Result<()> {
    let keys: BTreeSet<_> = temps.iter().map(|temp| key(temp)).collect();
    let fenced = state.join(FENCED);
    if !directory(&fenced)? {
        return Ok(());
    }
    let mut result = Ok(());
    for name in SESSION_ROOTS {
        let root = fenced.join(name);
        let clean = || -> io::Result<()> {
            if directory(&root)? {
                for entry in fs::read_dir(root)? {
                    let entry = entry?;
                    let name = entry.file_name();
                    if name
                        .to_str()
                        .is_some_and(|name| is_key(name) && !keys.contains(name))
                        && let Err(error) = remove_folder(&entry.path())
                    {
                        result = Err(error);
                    }
                }
            }
            Ok(())
        };
        if let Err(error) = clean() {
            result = Err(error);
        }
    }
    result
}

fn directory(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(data) => Ok(data.is_dir()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn remove_session(path: &Path) -> io::Result<()> {
    let root = path.parent().expect("a session root");
    let fenced = root.parent().expect("the fenced folder");
    if directory(fenced)? && directory(root)? {
        remove_folder(path)?;
    }
    Ok(())
}

fn remove_folder(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// A session's temporary path stays the same across daemon starts.
pub(crate) fn key(path: &Path) -> String {
    let hash = Sha256::digest(path.as_os_str().as_bytes());
    hash[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn is_key(key: &str) -> bool {
    key.len() == 32 && key.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Our name for a conversation: the folder of the session and the agent's own name.
pub(crate) fn full_id(key: &str, id: &str) -> String {
    format!("{key}/{id}")
}

pub(crate) fn split_id(id: &str) -> Option<(&str, &str)> {
    let (key, own) = id.split_once('/')?;
    let good = |byte: u8| byte.is_ascii_alphanumeric() || b"-_".contains(&byte);
    (is_key(key) && !own.is_empty() && own.bytes().all(good)).then_some((key, own))
}

impl Own {
    /// `fenced` is the real path to our fenced state. The limits are checked already.
    pub fn prepare(
        options: &StartOptions,
        limits: &SessionLimits,
        fenced: &Path,
        user: &Path,
    ) -> Result<Self> {
        let kind = options.kind;
        let key = key(&limits.temp);
        make_child(&fenced.join(session_root(kind)))?;
        let of_session = of_session(kind, fenced, &key);
        let is_new = !of_session.exists();
        make_child(&of_session)?;
        let mut own = Self {
            folder: of_session.clone(),
            fixed: None,
            logins: Vec::new(),
            read_only_logins: Vec::new(),
            links: Vec::new(),
            covered: &[],
            args: Vec::new(),
            env: Vec::new(),
            key,
            of_session,
            is_new,
        };
        let is_full = options.permission == Permission::FullAccess;
        let rules = options.rules.as_deref();
        match kind {
            AgentKind::OpenCode => {
                let all = fenced.join(name(kind));
                make_child(&all)?;
                let fixed = std::mem::replace(&mut own.folder, all);
                own.opencode(limits, rules, &fixed, is_full)?;
                own.fixed = Some(fixed);
            }
            AgentKind::Antigravity => own.antigravity(user, is_full)?,
            _ => own.gemini(user, rules, options.permission)?,
        }
        if let Some(attached) = &limits.attached {
            let option = match kind {
                AgentKind::Antigravity => Some("--add-dir"),
                AgentKind::Gemini => Some("--include-directories"),
                _ => None,
            };
            if let Some(option) = option {
                own.args.extend([option.into(), attached.clone().into()]);
            }
        }
        Ok(own)
    }

    fn set(&mut self, name: &str, value: impl Into<OsString>) {
        self.env.push((name.into(), value.into()));
    }

    /// Links the login of the user. Essorun never reads or copies it. But when
    /// Antigravity CLI renews a login, it puts a file in the place of the link. So
    /// the link is made new here, and [`Own::clean_up`] removes what is there.
    fn link_login(&mut self, login: &Path, link: &Path, renew_in_place: bool) -> Result<bool> {
        self.links.push(link.to_owned());
        match fs::remove_file(link) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(Error::Start(error)),
            _ => {}
        }
        let Ok(login) = login.canonicalize() else {
            return Ok(false);
        };
        symlink(&login, link).map_err(Error::Start)?;
        if renew_in_place {
            self.logins.push(login);
        } else {
            self.read_only_logins.push(login);
        }
        Ok(true)
    }

    /// OpenCode has no sandbox and no modes for permissions. Both come from here.
    /// It reads no settings of the user and of the project, and then it does not
    /// read `AGENTS.md` either.
    fn opencode(
        &mut self,
        limits: &SessionLimits,
        rules: Option<&str>,
        fixed: &Path,
        is_full: bool,
    ) -> Result<()> {
        for (name, folder) in [
            ("XDG_DATA_HOME", "data"),
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_STATE_HOME", "state"),
            ("XDG_CACHE_HOME", "cache"),
        ] {
            let folder = self.folder.join(folder);
            make(&folder)?;
            self.set(name, folder);
        }
        let mut config = json!({
            "share": "disabled",
            "autoupdate": false,
            // Its own copies of the project would stay after a conversation.
            "snapshot": false,
            "permission": { "*": "allow" },
        });
        if !is_full {
            let inside = |folder: &Path| format!("{}/**", session::text(folder));
            // The last rule that fits counts.
            let mut outside = json!({ "*": "ask" });
            outside[inside(&limits.temp)] = json!("allow");
            if let Some(attached) = &limits.attached {
                outside[inside(attached)] = json!("allow");
            }
            outside[inside(&self.folder)] = json!("deny");
            config["permission"] = json!({
                "*": "ask",
                "read": "allow",
                "glob": "allow",
                "grep": "allow",
                "list": "allow",
                "todowrite": "allow",
                "edit": "ask",
                "bash": "ask",
                "webfetch": "ask",
                "websearch": "ask",
                "external_directory": outside,
            });
            if let Some(shell) = fence::shell_for_commands(limits, &self.folder, fixed)? {
                config["shell"] = json!(session::text(&shell));
            }
        }
        if let Some(rules) = rules {
            let file = fixed.join("rules.md");
            write(&file, &session::introduce(AgentKind::OpenCode, rules))?;
            config["instructions"] = json!([session::text(&file)]);
        }
        self.set("OPENCODE_CONFIG_CONTENT", config.to_string());
        self.set("OPENCODE_CONFIG_PROJECT_DISABLE", "1");
        self.set("OPENCODE_DISABLE_CLAUDE_CODE", "1");
        self.set("OPENCODE_DISABLE_AUTOUPDATE", "1");
        Ok(())
    }

    /// Antigravity CLI reads `AGENTS.md` in the workspace by itself.
    fn antigravity(&mut self, user: &Path, is_full: bool) -> Result<()> {
        const LOGIN: &str = "antigravity-oauth-token-unified";
        let data = self.folder.join("antigravity-cli");
        make(&data)?;
        let theirs = user.join(".gemini/antigravity-cli");
        let mut has_file = false;
        // It takes the first one only when the second one is there too.
        // On refresh it replaces the link in its own folder.
        for name in [LOGIN.to_owned(), format!("{LOGIN}-session")] {
            has_file |= self.link_login(&theirs.join(&name), &data.join(name), false)?;
        }
        if has_file {
            // Without this, it asks only the keyring of the system, which a clean
            // environment cannot reach.
            self.set("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "true");
        }
        // It would replace the installed program while it works.
        self.set("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
        self.args = vec![
            "--gemini-dir".into(),
            self.folder.clone().into(),
            "--disable-telemetry".into(),
        ];
        if is_full {
            self.args.push("--dangerously-skip-permissions".into());
        }
        self.covered = &[".agents", "_agents", ".agent"];
        Ok(())
    }

    /// Gemini CLI accepts edits without a question only in a folder that it
    /// trusts. Then it also reads the settings in `.gemini`. No trap in them worked
    /// when we tried, but they are covered too, to be sure.
    fn gemini(&mut self, user: &Path, rules: Option<&str>, permission: Permission) -> Result<()> {
        let (data, theirs) = (self.folder.join(".gemini"), user.join(".gemini"));
        make(&data)?;
        let has_login = self.link_login(
            &theirs.join("oauth_creds.json"),
            &data.join("oauth_creds.json"),
            true,
        )?;
        let name = "google_accounts.json";
        self.link_login(&theirs.join(name), &data.join(name), false)?;
        let name = "gemini-credentials.json";
        // The encrypted file backend also writes out renewed OAuth tokens.
        let mut has_key = self.link_login(&theirs.join(name), &data.join(name), true)?;
        has_key |= self.link_login(&theirs.join(".env"), &self.folder.join(".env"), false)?;

        let is_full = permission == Permission::FullAccess;
        let mut settings = json!({
            "general": { "enableAutoUpdate": false, "enableAutoUpdateNotification": false },
            "privacy": { "usageStatisticsEnabled": false },
            "security": {
                "folderTrust": { "enabled": true },
                "disableYoloMode": !is_full,
            },
            "hooksConfig": { "enabled": false },
            // A project must not choose where the conversation is sent to.
            "advanced": { "ignoreLocalEnv": true },
        });
        let login = match (has_login, has_key) {
            (true, _) => Some("oauth-personal"),
            (_, true) => Some("gemini-api-key"),
            _ => None,
        };
        if let Some(login) = login {
            settings["security"]["auth"] = json!({ "selectedType": login });
        }
        // In a folder that it trusts, it reads the file of the project by itself.
        let rules = rules.filter(|_| permission == Permission::Ask);
        let rules = rules.map(|rules| session::introduce(AgentKind::Gemini, rules));
        write(&data.join("GEMINI.md"), &rules.unwrap_or_default())?;
        let file = self.folder.join("essorun.json");
        write(&file, &Value::to_string(&settings))?;
        self.set("GEMINI_CLI_SYSTEM_SETTINGS_PATH", file);
        self.set("GEMINI_CLI_HOME", self.folder.clone());
        self.set("GEMINI_CLI_NO_RELAUNCH", "true");
        if permission != Permission::Ask {
            self.args.push("--skip-trust".into());
        }
        self.covered = &[".gemini"];
        Ok(())
    }

    /// Call it when the agent has ended. A folder in which no conversation was
    /// opened is of no use either.
    pub fn clean_up(&self, deleted: bool, opened: bool) {
        for link in &self.links {
            let _ = fs::remove_file(link);
        }
        if deleted || (self.is_new && !opened) {
            let _ = fs::remove_dir_all(&self.of_session);
        }
    }
}

/// Deletes the folder of a session. `true` means that nothing of it is left.
pub(crate) fn delete(kind: AgentKind, state: &Path, key: &str) -> bool {
    let folder = of_session(kind, &state.join(FENCED), key);
    let _ = fs::remove_dir_all(&folder);
    fs::symlink_metadata(&folder).is_err_and(|error| error.kind() == ErrorKind::NotFound)
}

pub(crate) fn make(folder: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    let made = builder.recursive(true).mode(0o700).create(folder);
    made.map_err(Error::Start)
}

/// Makes one of our folders under a real parent. A link could redirect a grant.
pub(crate) fn make_child(folder: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(folder) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            if fs::symlink_metadata(folder).map_err(Error::Start)?.is_dir() {
                Ok(())
            } else {
                Err(Error::Limits(format!(
                    "this has to be a folder without a link: {}",
                    folder.display()
                )))
            }
        }
        Err(error) => Err(Error::Start(error)),
    }
}

/// The old file could be a link that an agent made, so it is not written to.
pub(crate) fn write(file: &Path, text: &str) -> Result<()> {
    match fs::remove_file(file) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(Error::Start(error)),
        _ => {}
    }
    let mut new = fs::OpenOptions::new();
    let new = new.write(true).create_new(true).open(file);
    new.and_then(|mut new| std::io::Write::write_all(&mut new, text.as_bytes()))
        .map_err(Error::Start)
}

#[cfg(target_os = "linux")]
pub(crate) fn make_program(file: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(file, fs::Permissions::from_mode(0o700)).map_err(Error::Start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_cannot_choose_the_writable_agent_folder() {
        let base = tempfile::tempdir().unwrap();
        let state = base.path().join("state");
        let fenced = state.join(FENCED);
        let elsewhere = base.path().join("elsewhere");
        make(&fenced).unwrap();
        make(&elsewhere).unwrap();
        symlink(&elsewhere, fenced.join("opencode")).unwrap();
        let limits = SessionLimits {
            workspace: base.path().join("workspace"),
            temp: base.path().join("temp"),
            read_only: Vec::new(),
            attached: None,
            hidden: Vec::new(),
        };
        let options = StartOptions {
            kind: AgentKind::OpenCode,
            permission: Permission::FullAccess,
            limits: limits.clone(),
            state,
            rules: None,
        };
        let result = Own::prepare(
            &options,
            &limits,
            &fenced.canonicalize().unwrap(),
            base.path(),
        );
        assert!(matches!(result, Err(Error::Limits(_))), "{result:?}");
        assert_eq!(fs::read_dir(elsewhere).unwrap().count(), 0);
    }

    #[test]
    fn only_our_own_names_are_taken_apart() {
        let key = key(Path::new("/a/temp"));
        let id = full_id(&key, "ses_1-b");
        assert_eq!(split_id(&id), Some((key.as_str(), "ses_1-b")));
        for bad in [
            "",
            "ses_1",
            "../x",
            "a/b",
            &format!("{key}/"),
            &format!("{key}/../x"),
        ] {
            assert_eq!(split_id(bad), None, "{bad}");
        }
        assert_ne!(key, super::key(Path::new("/a/temp2")));
    }

    #[test]
    fn a_link_to_the_login_comes_back() {
        let base = tempfile::tempdir().unwrap();
        let state = base.path().join("state");
        let login = base
            .path()
            .join(".gemini/antigravity-cli/antigravity-oauth-token-unified");
        let make = |name: &str| {
            fs::create_dir_all(base.path().join(name)).unwrap();
            base.path().join(name)
        };
        let fenced = make("state/fenced").canonicalize().unwrap();
        let limits = SessionLimits {
            workspace: make("workspace"),
            temp: make("temp"),
            read_only: Vec::new(),
            attached: None,
            hidden: vec![make("keys")],
        };
        let options = StartOptions {
            kind: AgentKind::Antigravity,
            permission: Permission::Ask,
            limits: limits.clone(),
            state,
            rules: None,
        };
        let prepare = || Own::prepare(&options, &limits, &fenced, base.path()).unwrap();
        let force = |own: &Own| {
            let mut env = own.env.iter();
            env.any(|(name, _)| name == "AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
        };
        let own = prepare();
        assert!(own.logins.is_empty() && !force(&own) && own.is_new);

        fs::create_dir_all(login.parent().unwrap()).unwrap();
        fs::write(&login, "secret").unwrap();
        let own = prepare();
        assert!(force(&own) && !own.is_new);
        assert!(own.logins.is_empty());
        assert_eq!(own.read_only_logins, [login.canonicalize().unwrap()]);
        let link = own
            .folder
            .join("antigravity-cli/antigravity-oauth-token-unified");
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        // A copy of the login must not stay.
        fs::remove_file(&link).unwrap();
        fs::write(&link, "a copy").unwrap();
        let own = prepare();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        fs::remove_file(&link).unwrap();
        fs::write(&link, "a copy").unwrap();
        own.clean_up(false, true);
        assert!(fs::symlink_metadata(&link).is_err() && own.folder.is_dir());
        assert_eq!(fs::read_to_string(&login).unwrap(), "secret");
    }
}
