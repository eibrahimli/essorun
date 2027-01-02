//! What an agent may do in a conversation, written the way each agent
//! understands it.

use std::{
    ffi::OsString,
    fs,
    io::ErrorKind,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use agent_client_protocol::v1::schema::Meta;
use essorun_core::permission::Permission;
use serde_json::{Value, json};

use crate::{
    AgentKind, Error, Result, Setting,
    folder::{Folder, real_folder},
    mode::Mode,
    own::{self, FENCED},
};

/// The folders of one session, and what the agent may do with them.
#[derive(Debug, Clone)]
pub struct SessionLimits {
    /// The agent may change files here and nowhere else.
    pub workspace: PathBuf,
    /// A folder for temporary files that belongs to this session only. The
    /// shared `/tmp` stays closed, because other sessions use it too.
    pub temp: PathBuf,
    /// Folders that the agent may read but never change, although its own rules
    /// would allow it. This is the Git folder of the project: with it, an agent
    /// could change the user's own branches. Essorun makes the commits.
    pub read_only: Vec<PathBuf>,
    /// The folder with the files that the user attached to messages. The agent
    /// may read them without a question, and never change them.
    pub attached: Option<PathBuf>,
    /// Folders that the agent may not read, such as the keys of the daemon.
    pub hidden: Vec<PathBuf>,
}

impl SessionLimits {
    /// Makes sure that every limit means what it says. A limit that an agent
    /// understands in another way would be worse than none.
    pub(crate) fn checked(&self, kind: AgentKind, home: &Home) -> Result<Self> {
        let all = |paths: &[PathBuf]| {
            paths
                .iter()
                .map(|path| real(path))
                .collect::<Result<Vec<_>>>()
        };
        let mut limits = Self {
            // The agent can change these, and the last one may have put a link there.
            workspace: understood(&self.workspace, real_folder(&self.workspace)?)?,
            temp: understood(&self.temp, real_folder(&self.temp)?)?,
            read_only: all(&self.read_only)?,
            attached: self.attached.as_deref().map(real).transpose()?,
            hidden: all(&self.hidden)?,
        };
        limits.read_only.extend(limits.attached.clone());
        if limits.hidden.is_empty() {
            return Err(Error::Limits("there is no hidden folder".into()));
        }
        for path in &home.private {
            limits.hidden.push(real(path)?);
        }
        let overlaps = |one: &Path, other: &Path| one.starts_with(other) || other.starts_with(one);
        for closed in &limits.hidden {
            if overlaps(closed, &limits.workspace) || overlaps(closed, &limits.temp) {
                return Err(wrong(
                    closed,
                    "this path and the workspace or temporary folder overlap",
                ));
            }
        }
        for closed in &limits.read_only {
            if limits.workspace.starts_with(closed) || overlaps(closed, &limits.temp) {
                return Err(wrong(
                    closed,
                    "this path would make a writable folder read only",
                ));
            }
        }
        if kind == AgentKind::ClaudeCode {
            for path in limits
                .protected_inside_workspace()
                .chain(limits.attached.as_deref())
            {
                if text(path).contains(['(', ')']) {
                    return Err(wrong(
                        path,
                        "Claude Code cannot have a safe rule for this path",
                    ));
                }
            }
        }
        Ok(limits)
    }

    /// True when the agent may not change something in its own workspace.
    pub(crate) fn protects_the_workspace(&self) -> bool {
        self.protected_inside_workspace().next().is_some()
    }

    pub(crate) fn protected_inside_workspace(&self) -> impl Iterator<Item = &Path> {
        self.read_only
            .iter()
            .map(PathBuf::as_path)
            .filter(|path| path.starts_with(&self.workspace))
    }
}

/// The real path, without links, if every agent understands it.
fn real(path: &Path) -> Result<PathBuf> {
    let found = path.canonicalize();
    understood(
        path,
        found.map_err(|_| wrong(path, "this folder does not exist"))?,
    )
}

fn understood(path: &Path, found: PathBuf) -> Result<PathBuf> {
    let text = found.to_str().ok_or_else(|| {
        wrong(
            path,
            "the name of this folder has letters that are not valid",
        )
    })?;
    // The agents read these as a pattern or as the end of the name.
    if text.contains(['*', '?', '[', ']', '{', '}', '\\', '"', '\n', '\r']) {
        return Err(wrong(path, "the name of this folder has a special sign"));
    }
    Ok(found)
}

fn wrong(path: &Path, reason: &str) -> Error {
    Error::Limits(format!("{reason}: {}", path.display()))
}

/// A conversation that is ready for a message.
#[derive(Debug, Clone)]
pub struct OpenedSession {
    /// The agent's own name for the conversation. It is needed to continue it.
    pub id: String,
    pub settings: Vec<Setting>,
    /// What the user can choose for this agent on this machine, from careful to
    /// free. The one that counts now is [`crate::Agent::permission`].
    pub permissions: Vec<Permission>,
}

/// Codex gets the rules in a variable, and Linux limits the size of those.
const MOST_RULES: usize = 48 * 1024;

pub(crate) const CODEX_PROFILE: &str = "permission-profile:essorun";

/// The connector offers a mode only for a profile that is in the settings file of
/// Codex. What the profile really allows comes with each conversation, see
/// [`codex`]. If that were missing one day, this one lets the agent change nothing.
/// Codex refuses the file when it does not name a profile to start with.
const CODEX_FILE: &str = "\
default_permissions = \"essorun\"

[permissions.essorun]
extends = \":read-only\"
";

/// Where an agent keeps what it needs for all of its sessions.
pub(crate) struct Home {
    env: Vec<(OsString, OsString)>,
    /// Files and folders that commands of the agent may not read: its login and
    /// the conversations of other sessions.
    private: Vec<PathBuf>,
    /// The home folder of the user.
    pub user: PathBuf,
    /// The real path to Essorun's agent state.
    pub state: PathBuf,
}

impl Home {
    /// `env` is the environment that the agent gets.
    pub fn prepare(kind: AgentKind, state: &Path, env: &[(OsString, OsString)]) -> Result<Self> {
        let find = |name: &str| {
            let mut all = env.iter().rev();
            Some(PathBuf::from(&all.find(|(one, _)| one == name)?.1))
        };
        let user = find("HOME").ok_or_else(|| Error::Limits("there is no home folder".into()))?;
        let theirs = std::env::var_os("CODEX_HOME").map(PathBuf::from);
        let codex_login = theirs.unwrap_or(user.join(".codex")).join("auth.json");
        // An agent needs no login in its commands, neither its own nor another one.
        // On a Mac, Claude Code keeps its login in the Keychain. Its sandbox lets
        // commands ask for passwords there, so the files of it are hidden.
        let logins = [
            user.join(".claude/.credentials.json"),
            user.join("Library/Keychains"),
            codex_login.clone(),
            user.join(".gemini/oauth_creds.json"),
            user.join(".gemini/google_accounts.json"),
            user.join(".gemini/gemini-credentials.json"),
            user.join(".gemini/.env"),
            user.join(".gemini/antigravity-cli/antigravity-oauth-token-unified"),
            user.join(".gemini/antigravity-cli/antigravity-oauth-token-unified-session"),
            // Its logins are in a database together with its conversations.
            user.join(".local/share/opencode"),
        ];
        let mut private = existing_paths(logins)?;
        // Codex writes the text of conversations into several files in its
        // folder. Some are databases that come later, with a number in the name.
        // So the whole folder is hidden, and from the other agents too. Codex
        // itself runs outside of its sandbox and still reads it.
        own::make(state)?;
        let state = state.canonicalize().map_err(Error::Start)?;
        let ours = state.join("codex");
        own::make(&ours)?;
        let ours = real(&ours)?;
        private.push(ours.clone());
        private.push(real(&Folder::open(&state)?.inside(FENCED)?.path)?);
        let mut env = Vec::new();
        if kind == AgentKind::Codex {
            link_login(&codex_login, &ours.join("auth.json"))?;
            write_settings(&ours.join("config.toml")).map_err(Error::Start)?;
            env.push(("CODEX_HOME".into(), ours.into()));
        }
        Ok(Self {
            env,
            private,
            user,
            state,
        })
    }

    /// What a fence closes in addition. An agent behind a fence works in a folder
    /// of Essorun, so it needs nothing from those of the user.
    pub fn closed(&self) -> Result<Vec<PathBuf>> {
        let theirs = [
            ".codex",
            ".claude",
            ".claude.json",
            ".gemini",
            ".config/antigravity",
            ".config/opencode",
            ".local/share/opencode",
            ".local/state/opencode",
        ];
        let mut closed = existing_paths(theirs.map(|name| self.user.join(name)))?;
        closed.push(self.state.clone());
        Ok(closed)
    }
}

/// A place that does not exist can be skipped. Other errors could leave it open.
fn existing_paths(paths: impl IntoIterator<Item = PathBuf>) -> Result<Vec<PathBuf>> {
    let mut existing = Vec::new();
    for path in paths {
        match path.canonicalize() {
            Ok(path) => existing.push(path),
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(error) => return Err(Error::Start(error)),
        }
    }
    Ok(existing)
}

impl Home {
    /// What an agent needs to find this folder.
    pub fn environment(&self) -> impl Iterator<Item = (OsString, OsString)> {
        self.env.iter().cloned()
    }
}

/// Codex can write into this file too, for example that it trusts a project. So
/// each start makes it new. Another session may read it at the same moment.
fn write_settings(file: &Path) -> std::io::Result<()> {
    if fs::read(file).is_ok_and(|text| text == CODEX_FILE.as_bytes()) {
        return Ok(());
    }
    static NUMBER: AtomicU64 = AtomicU64::new(0);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    let new = file.with_extension(format!("{}-{number}", std::process::id()));
    fs::write(&new, CODEX_FILE)?;
    fs::rename(new, file)?;
    Ok(())
}

/// Codex writes a new login through the link into the user's own file, and
/// locks that file. Essorun never reads or copies it.
fn link_login(login: &Path, link: &Path) -> Result<()> {
    match fs::read_link(link) {
        Ok(target) if target == login => return Ok(()),
        // The user moved the settings folder of Codex.
        Ok(_) => fs::remove_file(link).map_err(Error::Start)?,
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(_) => {
            return Err(Error::Limits(format!(
                "there is a file where a link to the login of Codex should be: {}",
                link.display()
            )));
        }
    }
    match symlink(login, link) {
        // Another session was faster.
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        result => result.map_err(Error::Start),
    }
}

/// Settings that an agent reads when it starts. They come on top of the clean
/// environment.
pub(crate) fn environment(
    kind: AgentKind,
    permission: Permission,
    limits: &SessionLimits,
    rules: Option<&str>,
    home: &Home,
) -> Vec<(OsString, OsString)> {
    let mut environment = home.env.clone();
    match kind {
        AgentKind::Codex => {
            let config = codex(permission, limits, rules).to_string();
            if let Some(mode) = Mode::of(kind, permission, limits) {
                environment.push(("INITIAL_AGENT_MODE".into(), mode.id.into()));
            }
            environment.push(("CODEX_CONFIG".into(), config.into()));
        }
        AgentKind::ClaudeCode => {
            environment.push(("CLAUDE_CODE_TMPDIR".into(), limits.temp.clone().into()));
            // Its own notes would be written outside the workspace.
            environment.push(("CLAUDE_CODE_DISABLE_AUTO_MEMORY".into(), "1".into()));
        }
        // See `own.rs`.
        AgentKind::OpenCode | AgentKind::Antigravity | AgentKind::Gemini => {}
    }
    environment
}

/// Parts of Codex that start programs or act outside the sandbox.
const CODEX_WITHOUT: [&str; 13] = [
    "apps",
    "browser_use",
    "browser_use_external",
    "browser_use_full_cdp_access",
    "computer_use",
    "hooks",
    "in_app_browser",
    "in_app_local_automation",
    "plugins",
    "remote_plugin",
    "skill_mcp_dependency_install",
    "tool_suggest",
    "workspace_dependencies",
];

/// Codex itself allows more than we want, so every value that decides about the
/// sandbox is set here:
///
/// - The settings of the user could open the sandbox and start programs outside
///   of it: servers, hooks, rules that allow a command, and `notify`. Codex gets
///   a settings folder of its own instead ([`Home`]).
/// - For a separate worktree the connector sends `sandbox_workspace_write`.
/// - When the workspace contains protected paths, the named mode sends its
///   permission profile with every turn. The legacy mode has no such path rules.
/// - Its connector trusts every project. A `.codex` folder in the project could
///   then start programs outside the sandbox. "untrusted" turns that off.
/// - Everybody can use `/tmp`. The session gets a folder of its own instead.
/// - Plugins and apps come with the account and not only with the settings.
///
/// Codex does not read `AGENTS.md` in an "untrusted" project, so Essorun sends
/// the text of it.
fn codex(permission: Permission, limits: &SessionLimits, rules: Option<&str>) -> Value {
    let table = |entries: Vec<(String, Value)>| Value::Object(entries.into_iter().collect());
    let mut files = vec![(text(&limits.temp), json!("write"))];
    files.extend(
        limits
            .read_only
            .iter()
            .map(|one| (text(one), json!("read"))),
    );
    files.extend(limits.hidden.iter().map(|one| (text(one), json!("deny"))));
    let untrusted = json!({ "trust_level": "untrusted" });
    let off = |name: &&str| ((*name).to_owned(), json!(false));
    let mut config = json!({
        "default_permissions": "essorun",
        "permissions": {
            "essorun": { "extends": ":workspace", "filesystem": table(files) },
        },
        "approval_policy": "on-request",
        "approvals_reviewer": match permission {
            Permission::ApproveForMe => "auto_review",
            _ => "user",
        },
        "sandbox_workspace_write": {
            "writable_roots": [text(&limits.temp)],
            "network_access": false,
            "exclude_slash_tmp": true,
            "exclude_tmpdir_env_var": true,
        },
        "projects": table(vec![(text(&limits.workspace), untrusted)]),
        "features": table(CODEX_WITHOUT.iter().map(off).collect()),
    });
    if limits.protected_inside_workspace().next().is_some() {
        config
            .as_object_mut()
            .unwrap()
            .remove("sandbox_workspace_write");
        let profile = &mut config["permissions"]["essorun"];
        profile["filesystem"][":slash_tmp"] = json!("read");
        profile["filesystem"][":tmpdir"] = json!("read");
        profile["network"]["enabled"] = json!(false);
    }
    if let Some(rules) = rules {
        config["developer_instructions"] = json!(introduce(AgentKind::Codex, rules));
    }
    config
}

pub(crate) fn introduce(kind: AgentKind, rules: &str) -> String {
    let file = kind.rules_file();
    let mut end = rules.len().min(MOST_RULES);
    while !rules.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "The rules of this project, from its {file}:\n\n{}",
        &rules[..end]
    )
}

/// Extra settings that go with opening and with continuing a conversation.
pub(crate) fn meta(
    kind: AgentKind,
    permission: Permission,
    limits: &SessionLimits,
    rules: Option<&str>,
) -> Option<Meta> {
    let mut meta = match kind {
        AgentKind::ClaudeCode => claude_code(permission, limits),
        _ => return None,
    };
    if let Some(rules) = rules {
        meta["systemPrompt"] = json!({ "append": introduce(kind, rules) });
    }
    meta.as_object().cloned()
}

/// Claude Code reads settings from the user and from the project. Both could
/// open the sandbox or start programs outside of it. The agent can even write
/// the file in the project itself, and it would count at the next start. So no
/// settings file is read at all.
///
/// The price is that Claude Code does not find `CLAUDE.md` by itself any more.
/// That is why Essorun sends the text of it.
fn claude_code(permission: Permission, limits: &SessionLimits) -> Value {
    if permission == Permission::FullAccess {
        return json!({
            "claudeCode": { "options": {
                "settingSources": [],
                "strictMcpConfig": true,
                "allowDangerouslySkipPermissions": true,
                "settings": { "disableAllHooks": true, "sandbox": { "enabled": false } },
            } },
        });
    }
    let hidden = limits.hidden.iter().map(|folder| text(folder));
    let rule = |tool: &str, path: &Path| {
        // Two slashes mean "from the root of the disk".
        [
            format!("{tool}(/{})", text(path)),
            format!("{tool}(/{}/**)", text(path)),
        ]
    };
    let no_reading = limits.hidden.iter().flat_map(|path| rule("Read", path));
    let no_editing = limits
        .protected_inside_workspace()
        .flat_map(|path| rule("Edit", path));
    let reading = limits.attached.iter().flat_map(|path| rule("Read", path));
    let read_only = limits.read_only.iter().map(|folder| text(folder));
    // Claude Code itself opens this folder, which belongs to all projects.
    let read_only = read_only.chain(["~/.npm/_logs".into()]);
    json!({
        "claudeCode": { "options": {
            "settingSources": [],
            "strictMcpConfig": true,
            "allowDangerouslySkipPermissions": false,
            "settings": {
                "disableAllHooks": true,
                "sandbox": {
                    "enabled": true,
                    // A command can change files in the workspace too.
                    "autoAllowBashIfSandboxed": permission != Permission::Ask,
                    "allowUnsandboxedCommands": false,
                    "failIfUnavailable": true,
                    "filesystem": {
                        "allowWrite": [text(&limits.temp)],
                        "denyWrite": read_only.collect::<Vec<_>>(),
                        "denyRead": hidden.collect::<Vec<_>>(),
                    },
                },
                "permissions": {
                    "blockWritesOutsideWorkingDirectories": true,
                    "allow": reading.collect::<Vec<_>>(),
                    "deny": no_reading.chain(no_editing).collect::<Vec<_>>(),
                },
            },
        } },
    })
}

pub(crate) fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logins_linked_outside_the_home_are_still_hidden() {
        let base = tempfile::tempdir().unwrap();
        let user = base.path().join("user");
        let gemini = user.join(".gemini");
        let agy = gemini.join("antigravity-cli");
        fs::create_dir_all(&agy).unwrap();
        let links = [
            gemini.join("google_accounts.json"),
            agy.join("antigravity-oauth-token-unified-session"),
        ];
        let targets = [base.path().join("account"), base.path().join("session")];
        for (link, target) in links.iter().zip(&targets) {
            fs::write(target, "made-up login state").unwrap();
            symlink(target, link).unwrap();
        }
        let env = [("HOME".into(), user.into_os_string())];
        let home = Home::prepare(AgentKind::OpenCode, &base.path().join("state"), &env).unwrap();
        for target in targets {
            assert!(home.private.contains(&target.canonicalize().unwrap()));
        }
    }

    #[test]
    fn limits_that_would_mean_something_else_are_refused() {
        let base = tempfile::tempdir().unwrap();
        let make = |name: &str| {
            let folder = base.path().join(name);
            std::fs::create_dir_all(&folder).unwrap();
            folder
        };
        let good = SessionLimits {
            workspace: make("workspace"),
            temp: make("temp"),
            read_only: vec![make("project/.git")],
            attached: None,
            hidden: vec![make("keys")],
        };
        let home = Home {
            env: Vec::new(),
            private: vec![make("login")],
            user: base.path().into(),
            state: base.path().into(),
        };
        let checked = |limits: &SessionLimits| limits.checked(AgentKind::Codex, &home);
        assert_eq!(checked(&good).unwrap().hidden.len(), 2);

        let link = base.path().join("link");
        std::os::unix::fs::symlink(base.path().join("keys"), &link).unwrap();
        let through_link = SessionLimits {
            hidden: vec![link],
            ..good.clone()
        };
        assert_eq!(
            checked(&through_link).unwrap().hidden,
            checked(&good).unwrap().hidden
        );

        let bad = |change: &dyn Fn(&mut SessionLimits)| {
            let mut limits = good.clone();
            change(&mut limits);
            assert!(
                matches!(checked(&limits), Err(Error::Limits(_))),
                "{limits:?}"
            );
        };
        bad(&|limits| limits.hidden.clear());
        bad(&|limits| limits.hidden = vec![base.path().join("nothing")]);
        bad(&|limits| limits.hidden = vec![make("keys[1]")]);
        bad(&|limits| limits.hidden = vec![make("workspace/keys")]);
        bad(&|limits| limits.hidden = vec![base.path().into()]);
        bad(&|limits| limits.read_only = vec![make("workspace")]);
        bad(&|limits| limits.read_only = vec![make("temp/fixed")]);
    }

    #[test]
    fn codex_gets_its_own_settings_and_only_a_link_to_the_login() {
        let base = tempfile::tempdir().unwrap();
        let user = base.path().join("user");
        let state = base.path().join("state");
        fs::create_dir_all(user.join(".codex")).unwrap();
        let login = user.join(".codex/auth.json");
        let env = [("HOME".into(), user.clone().into_os_string())];
        let prepare = || Home::prepare(AgentKind::Codex, &state, &env);

        // Without a login there is nothing to hide, and no error yet.
        assert_eq!(prepare().unwrap().private.len(), 2);
        fs::write(&login, "secret").unwrap();
        let home = prepare().unwrap();
        assert!(home.private.contains(&login.canonicalize().unwrap()));
        let link = state.join("codex/auth.json");
        assert_eq!(fs::read_link(&link).unwrap(), login);
        assert_eq!(home.env[0].0, "CODEX_HOME");
        // Whatever Codex wrote into its settings is gone at the next start.
        let settings = state.join("codex/config.toml");
        assert_eq!(fs::read_to_string(&settings).unwrap(), CODEX_FILE);
        fs::write(&settings, "[projects.\"/p\"]\ntrust_level = \"trusted\"\n").unwrap();
        prepare().unwrap();
        assert_eq!(fs::read_to_string(&settings).unwrap(), CODEX_FILE);
        assert_eq!(fs::read_dir(state.join("codex")).unwrap().count(), 2);

        // A real file there would be a copy of the login. That must not happen.
        fs::remove_file(&link).unwrap();
        fs::write(&link, "copy").unwrap();
        assert!(matches!(prepare(), Err(Error::Limits(_))));
    }
}
