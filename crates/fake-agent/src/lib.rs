//! A made-up agent for automatic tests. It speaks ACP like the real
//! connectors, costs nothing and never uses the internet.
//!
//! Every line of a message is one order:
//!
//! | Order | What it does |
//! | --- | --- |
//! | `say <text>` | answers with the text |
//! | `think <text>` | sends a thought |
//! | `remember <word>` | keeps the word in this conversation |
//! | `recall` | answers with the word |
//! | `wait <milliseconds>` | works for that long, and can be cancelled |
//! | `ask <title>` | asks for permission, then says `allowed` or `refused` |
//! | `ask-late <host>` | asks for network access and ends the turn without waiting |
//! | `on-late <order>` | runs this order when Essorun sends its late-answer message |
//! | `ask-network <tool> <host> <choice>` | asks with the given tool, input and Yes option |
//! | `ask-elsewhere <tool> <host> <choice>` | like `ask-network`, with a different ACP session id |
//! | `write <path> <text>` | writes a file, relative to the workspace |
//! | `run <command>` | runs a command and sends its output, the way Claude Code does |
//! | `read <path>` | reads a file and sends its text |
//! | `leave <seconds>` | starts a program in a group of its own and forgets it |
//! | `notice <text>` | sends a notice |
//! | `garbage` | writes a line that is not JSON |
//! | `strange` | sends a message that no protocol knows |
//! | `mode <id>` | says that it changed its own mode |
//! | `crash` | ends the program at once |
//! | `fail <text>` | answers the message with an error |
//!
//! Anything else is repeated as `you said: ...`.
//!
//! The output of a command comes in pieces and with its exit code only when the
//! client said at the start that it wants that. Otherwise it is a normal text.
//!
//! Start it with `--state <folder>`. There it keeps its conversations, so that
//! they can be continued, and `messages.log` with one line for each message
//! that really reached it. A conversation without a message is not kept, as with
//! the real agents. Other options: `--no-continue` (cannot continue
//! conversations), `--forgetful` (does not know old conversations),
//! `--signed-out` (asks for a login), `--no-images` (accepts only links),
//! `--no-delete` (cannot delete conversations), `--old-style` (speaks like Gemini
//! CLI: modes and models are not settings, a new mode is a part of the answer, and a
//! conversation continues only with its whole history), `--without-mode <id>` (does not offer this mode), and
//! `--no-auto-with <model>` (leaves the mode `auto` when this model is chosen).
//!
//! It offers the modes of all agents together, so it can stand in for each one.
//! `bypassPermissions` is there only when the client allowed it, as with the real one.
//!
//! It answers each attachment with its kind, byte count and SHA-256.

use std::{
    collections::VecDeque,
    fmt::Write as _,
    io::{BufRead, Write},
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{Receiver, RecvTimeoutError, channel},
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Builds the fake agent when needed and says where it is. Only for tests.
pub fn path() -> PathBuf {
    use std::sync::OnceLock;
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT
        .get_or_init(|| {
            let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
            let output = Command::new(cargo)
                .args(["build", "--quiet", "--package", "essorun-fake-agent"])
                .args(["--message-format", "json-render-diagnostics"])
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .stderr(Stdio::inherit())
                .output()
                .expect("cargo can be started");
            assert!(output.status.success(), "the fake agent could not be built");
            let text = String::from_utf8(output.stdout).expect("cargo writes text");
            text.lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .find_map(|line| Some(PathBuf::from(line["executable"].as_str()?)))
                .expect("cargo names the program")
        })
        .clone()
}

/// The messages that really reached the fake agent, oldest first.
pub fn messages(state: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(state.join("messages.log")).unwrap_or_default();
    text.lines().map(str::to_owned).collect()
}

#[derive(Default)]
struct Options {
    state: PathBuf,
    no_continue: bool,
    forgetful: bool,
    signed_out: bool,
    no_images: bool,
    no_delete: bool,
    old_style: bool,
    without_modes: Vec<String>,
    no_auto_with: Option<String>,
}

/// The modes of Codex, Claude Code, OpenCode, Antigravity CLI and Gemini CLI.
const MODES: [(&str, &str); 14] = [
    ("read-only", "Read only"),
    ("workspace-write", "Work in the workspace"),
    ("agent", "Auto review"),
    ("agent-full-access", "Full access"),
    ("default", "Default"),
    ("acceptEdits", "Accept edits"),
    ("auto", "Auto"),
    ("bypassPermissions", "Bypass permissions"),
    ("plan", "Plan"),
    ("build", "Build"),
    ("accept-edits", "Accept edits"),
    ("autoEdit", "Auto Edit"),
    ("yolo", "YOLO"),
    ("permission-profile:essorun", "Essorun sandbox"),
];

pub fn run() {
    let mut options = Options::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--state" => options.state = args.next().expect("--state needs a folder").into(),
            "--no-continue" => options.no_continue = true,
            "--forgetful" => options.forgetful = true,
            "--signed-out" => options.signed_out = true,
            "--no-images" => options.no_images = true,
            "--no-delete" => options.no_delete = true,
            "--old-style" => options.old_style = true,
            "--without-mode" => {
                let mode = args.next().expect("--without-mode needs a mode");
                options.without_modes.push(mode);
            }
            "--no-auto-with" => options.no_auto_with = args.next(),
            // What only the real agents understand.
            "--gemini-dir" | "--add-dir" | "--include-directories" => drop(args.next()),
            "--disable-telemetry" | "--dangerously-skip-permissions" | "--skip-trust" => {}
            other => panic!("unknown option {other}"),
        }
    }
    assert!(options.state.is_dir(), "--state needs an existing folder");
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if let Ok(message) = serde_json::from_str::<Value>(&line)
                && sender.send(message).is_err()
            {
                break;
            }
        }
    });
    Fake {
        options,
        receiver,
        later: VecDeque::new(),
        next_id: 0,
        cwd: PathBuf::new(),
        wants_pieces: false,
    }
    .serve();
}

struct Fake {
    options: Options,
    receiver: Receiver<Value>,
    later: VecDeque<Value>,
    next_id: u64,
    cwd: PathBuf,
    /// The client understands `terminal_output_delta` and `terminal_exit`.
    wants_pieces: bool,
}

/// How an order ended.
enum Next {
    Go,
    Cancelled,
    Fail(String),
}

impl Fake {
    fn serve(mut self) {
        while let Some(message) = self.next() {
            let Some(method) = message["method"].as_str() else {
                continue;
            };
            let id = message["id"].clone();
            if id.is_null() {
                continue;
            }
            match self.answer(method, &message["params"]) {
                Ok(result) => write(&json!({"jsonrpc": "2.0", "id": id, "result": result})),
                Err((code, text)) if self.options.old_style && code == -32603 => write(&json!({
                    "jsonrpc": "2.0", "id": id, "error": {"code": code,
                        "message": "Internal error", "data": {"details": text}}
                })),
                Err((code, text)) => write(&json!({
                    "jsonrpc": "2.0", "id": id, "error": {"code": code, "message": text}
                })),
            }
        }
    }

    fn next(&mut self) -> Option<Value> {
        self.later.pop_front().or_else(|| self.receiver.recv().ok())
    }

    fn answer(&mut self, method: &str, params: &Value) -> Result<Value, (i64, String)> {
        let session = params["sessionId"].as_str().unwrap_or_default().to_owned();
        match method {
            "initialize" => {
                let theirs = &params["clientCapabilities"]["_meta"];
                self.wants_pieces = theirs["terminal_output_delta"] == json!(true);
                let mut can = json!({"close": {}, "list": {}});
                if !self.options.no_delete && !self.options.old_style {
                    can["delete"] = json!({});
                }
                if !self.options.no_continue && !self.options.old_style {
                    can["resume"] = json!({});
                }
                Ok(json!({
                    "protocolVersion": 1,
                    "agentInfo": {"name": "fake-agent", "version": "1.0.0"},
                    "agentCapabilities": {
                        "loadSession": !self.options.no_continue,
                        "promptCapabilities": {"image": !self.options.no_images},
                        "sessionCapabilities": can,
                    },
                    "authMethods": [],
                }))
            }
            "session/new" if self.options.signed_out => {
                Err((-32000, "Authentication required".into()))
            }
            "session/new" => {
                let number = std::fs::read_dir(&self.options.state).map_or(0, Iterator::count);
                let id = format!("fake-{}-{number}", std::process::id());
                self.save(
                    &id,
                    &json!({"mode": "read-only", "model": "small", "meta": params["_meta"],
                        "args": std::env::args().skip(1).collect::<Vec<_>>()}),
                );
                self.cwd = params["cwd"].as_str().unwrap_or_default().into();
                Ok(self.opened(&id, true))
            }
            "session/resume" | "session/load" => {
                if self.options.old_style && !self.file(&session).is_file() {
                    return Err((-32603, "Invalid session identifier \"x\".".into()));
                }
                if self.options.forgetful || !self.file(&session).is_file() {
                    return Err((-32002, "Resource not found".into()));
                }
                let mut state = self.load(&session);
                // The real agents do not keep a conversation without a message.
                if state["talked"].is_null() {
                    return Err((-32002, "Resource not found".into()));
                }
                self.cwd = params["cwd"].as_str().unwrap_or_default().into();
                state["mode"] = json!("read-only");
                state["meta"] = params["_meta"].clone();
                self.save(&session, &state);
                if method == "session/load" {
                    self.chunk(&session, "user_message_chunk", "an old question");
                    self.say(&session, "an old answer");
                }
                Ok(self.opened(&session, false))
            }
            "session/set_mode" => {
                let mut state = self.load(&session);
                let wanted = params["modeId"].as_str().unwrap_or_default();
                if !self.modes(&state).iter().any(|(id, _)| *id == wanted) {
                    return Err((-32602, format!("Invalid mode: {wanted}")));
                }
                state["mode"] = params["modeId"].clone();
                self.save(&session, &state);
                if self.options.old_style {
                    let wanted = wanted.to_owned();
                    self.say(&session, &format!("[MODE_UPDATE] {wanted}"));
                }
                Ok(json!({}))
            }
            "session/set_config_option" => {
                let mut state = self.load(&session);
                let name = params["configId"].as_str().unwrap_or_default();
                state[name] = params["value"].clone();
                // The real one answers without an error and stays as it is.
                let without_auto = self.options.no_auto_with.as_deref();
                if without_auto.is_some_and(|model| state["model"] == model)
                    && state["mode"] == "auto"
                {
                    state["mode"] = json!("acceptEdits");
                }
                self.save(&session, &state);
                Ok(json!({"configOptions": self.settings(&session)}))
            }
            "session/set_model" if self.options.old_style => {
                let mut state = self.load(&session);
                state["model"] = params["modelId"].clone();
                self.save(&session, &state);
                Ok(json!({}))
            }
            "session/close" => Ok(json!({})),
            "session/delete" => {
                let _ = std::fs::remove_file(self.file(&session));
                Ok(json!({}))
            }
            "session/prompt" => self.prompt(&session, params),
            _ => Err((-32601, "Method not found".into())),
        }
    }

    fn prompt(&mut self, session: &str, params: &Value) -> Result<Value, (i64, String)> {
        let prompt = params["prompt"]
            .as_array()
            .expect("a prompt has content blocks");
        let (text, files) = match prompt.split_first() {
            Some((first, rest)) if first["type"] == "text" => {
                let text = first["text"].as_str().unwrap_or_default();
                if text.is_empty() && !rest.is_empty() {
                    return Err((-32602, "an empty text block cannot accompany files".into()));
                }
                (text, rest)
            }
            _ => ("", prompt.as_slice()),
        };
        let mut log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.options.state.join("messages.log"))
            .expect("the log can be opened");
        // One single write, because several fake agents can share this file.
        let line = text.replace('\n', " | ") + "\n";
        log.write_all(line.as_bytes())
            .expect("the log can be written");
        let mut state = self.load(session);
        state["talked"] = json!(true);
        self.save(session, &state);
        for block in files {
            let Some((kind, bytes)) = attachment(block, self.options.no_images) else {
                return Err((-32603, "the fake agent could not read an attachment".into()));
            };
            let mut answer = format!("{kind} {} ", bytes.len());
            for byte in Sha256::digest(bytes) {
                write!(answer, "{byte:02x}").expect("writing to a string works");
            }
            answer.push('\n');
            self.say(session, &answer);
        }
        let retry = self.load(session)["on-late"].clone();
        let orders = if text.starts_with("The user answered after your turn ended.") {
            retry.as_str().unwrap_or_default()
        } else {
            text
        };
        for line in orders.lines() {
            match self.order(session, line) {
                Next::Go => {}
                Next::Cancelled => return Ok(json!({"stopReason": "cancelled"})),
                Next::Fail(text) => return Err((-32603, text)),
            }
        }
        Ok(json!({"stopReason": "end_turn"}))
    }

    fn order(&mut self, session: &str, line: &str) -> Next {
        let (order, rest) = line.split_once(' ').unwrap_or((line, ""));
        match order {
            "say" => self.say(session, rest),
            "think" => self.chunk(session, "agent_thought_chunk", rest),
            "remember" => {
                let mut state = self.load(session);
                state["word"] = json!(rest);
                self.save(session, &state);
                self.say(session, "I will remember it");
            }
            "recall" => {
                let word = self.load(session)["word"].clone();
                self.say(session, word.as_str().unwrap_or("I know no word"));
            }
            "wait" => {
                let time = Duration::from_millis(rest.parse().unwrap_or(0));
                if self.wait(session, time) {
                    return Next::Cancelled;
                }
            }
            "ask" => match self.ask(session, rest) {
                None => return Next::Cancelled,
                Some(true) => self.say(session, "allowed"),
                Some(false) => self.say(session, "refused"),
            },
            "ask-late" => {
                self.network_ask(session, "SandboxNetworkAccess", rest, "yes");
            }
            "on-late" => {
                let mut state = self.load(session);
                let mut orders = state["on-late"].as_str().unwrap_or_default().to_owned();
                orders.push_str(rest);
                orders.push('\n');
                state["on-late"] = json!(orders);
                self.save(session, &state);
            }
            "ask-network" | "ask-elsewhere" => {
                let mut words = rest.split_whitespace();
                let (tool, host, choice) = (
                    words.next().unwrap(),
                    words.next().unwrap(),
                    words.next().unwrap(),
                );
                let asked_in = if order == "ask-network" {
                    session
                } else {
                    "another-session"
                };
                let id = self.network_ask(asked_in, tool, host, choice);
                let Some(answer) = self.wait_for_answer(session, &id) else {
                    return Next::Cancelled;
                };
                self.say(session, &format!("{host}: {answer}\n"));
            }
            "write" => {
                let (path, text) = rest.split_once(' ').unwrap_or((rest, ""));
                let step = self.step(session, "Write a file", "edit");
                let done = std::fs::write(self.cwd.join(path), format!("{text}\n")).is_ok();
                self.step_done(session, &step, done, path);
            }
            "run" => {
                let step = self.step(session, rest, "execute");
                let output = Command::new("/bin/sh")
                    .args(["-c", rest])
                    .current_dir(&self.cwd)
                    .stdin(Stdio::null())
                    .output();
                let (code, text) = match output {
                    Ok(output) => {
                        let all = [output.stdout, output.stderr].concat();
                        let text = String::from_utf8_lossy(&all).into_owned();
                        (output.status.code().unwrap_or(-1), text)
                    }
                    Err(error) => (-1, error.to_string()),
                };
                if !self.wants_pieces {
                    let text = format!("```console\n{}\n```", text.trim_end());
                    self.step_done(session, &step, code == 0, &text);
                    return Next::Go;
                }
                let change = |status: Option<&str>, meta: Value| {
                    let mut update = json!({"sessionUpdate": "tool_call_update",
                        "toolCallId": step, "_meta": meta});
                    if let Some(status) = status {
                        update["status"] = json!(status);
                    }
                    self.update(session, update);
                };
                for piece in text.split_inclusive('\n') {
                    change(None, json!({"terminal_output_delta": {"data": piece}}));
                }
                let status = if code == 0 { "completed" } else { "failed" };
                change(Some(status), json!({"terminal_exit": {"exit_code": code}}));
            }
            "read" => {
                let step = self.step(session, rest, "read");
                let text = std::fs::read_to_string(self.cwd.join(rest));
                let done = text.is_ok();
                self.step_done(session, &step, done, &text.unwrap_or_default());
            }
            "leave" => {
                use std::os::unix::process::CommandExt;
                let child = Command::new("/bin/sleep")
                    .arg(rest)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .process_group(0)
                    .spawn();
                let pid = child.map_or(0, |child| child.id());
                self.say(session, &pid.to_string());
            }
            "notice" => self.update(
                session,
                json!({"sessionUpdate": "notice", "severity": "info", "title": rest}),
            ),
            "garbage" => println!("this is not JSON"),
            "strange" => write(&json!({
                "jsonrpc": "2.0", "method": "_auth/status_update", "params": {"account": "me"}
            })),
            "mode" => {
                let mut state = self.load(session);
                state["mode"] = json!(rest);
                self.save(session, &state);
                if self.options.old_style {
                    self.say(session, &format!("[MODE_UPDATE] {rest}"));
                    return Next::Go;
                }
                self.update(
                    session,
                    json!({"sessionUpdate": "current_mode_update", "currentModeId": rest}),
                );
            }
            "crash" => std::process::exit(7),
            "fail" => return Next::Fail(rest.into()),
            _ => self.say(session, &format!("you said: {line}")),
        }
        Next::Go
    }

    /// Returns true when the user cancelled.
    fn wait(&mut self, session: &str, time: Duration) -> bool {
        let end = Instant::now() + time;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match self.receiver.recv_timeout(left) {
                Ok(message) if is_cancel(&message, session) => return true,
                Ok(message) => self.later.push_back(message),
                Err(RecvTimeoutError::Timeout) => return false,
                Err(RecvTimeoutError::Disconnected) => std::process::exit(0),
            }
        }
    }

    /// `None` means that the user cancelled.
    fn ask(&mut self, session: &str, title: &str) -> Option<bool> {
        let id = self.send_ask(
            session,
            "Bash",
            title,
            json!({"command": title}),
            "yes",
            "allow_once",
        );
        self.wait_for_answer(session, &id)
            .map(|choice| matches!(choice.as_str(), "yes" | "always"))
    }

    fn network_ask(&mut self, session: &str, tool: &str, host: &str, choice: &str) -> String {
        let (choice, kind) = choice
            .strip_prefix("refuse-")
            .map_or((choice, "allow_once"), |choice| (choice, "reject_once"));
        self.send_ask(
            session,
            tool,
            "Website access",
            json!({"host": host}),
            choice,
            kind,
        )
    }

    fn send_ask(
        &mut self,
        session: &str,
        tool: &str,
        title: &str,
        input: Value,
        choice: &str,
        kind: &str,
    ) -> String {
        self.next_id += 1;
        let id = format!("ask-{}", self.next_id);
        write(&json!({
            "jsonrpc": "2.0", "id": id, "method": "session/request_permission",
            "params": {
                "sessionId": session,
                "toolCall": {"toolCallId": id, "name": tool, "title": title, "kind": "execute",
                    "status": "pending", "rawInput": input},
                "options": [
                    {"optionId": choice, "name": "Allow", "kind": kind},
                    {"optionId": "always", "name": "Always allow", "kind": "allow_always"},
                    {"optionId": "no", "name": "Refuse", "kind": "reject_once"},
                ],
            },
        }));
        id
    }

    fn wait_for_answer(&mut self, session: &str, id: &str) -> Option<String> {
        loop {
            let Ok(message) = self.receiver.recv() else {
                std::process::exit(0);
            };
            if message["id"] == json!(id) && message["method"].is_null() {
                let outcome = &message["result"]["outcome"];
                return match outcome["outcome"].as_str() {
                    Some("selected") => outcome["optionId"].as_str().map(str::to_owned),
                    _ => None,
                };
            }
            if is_cancel(&message, session) {
                return None;
            }
            self.later.push_back(message);
        }
    }

    fn say(&self, session: &str, text: &str) {
        self.chunk(session, "agent_message_chunk", text);
    }

    fn chunk(&self, session: &str, kind: &str, text: &str) {
        let content = json!({"type": "text", "text": text});
        self.update(session, json!({"sessionUpdate": kind, "content": content}));
    }

    fn step(&mut self, session: &str, title: &str, kind: &str) -> String {
        self.next_id += 1;
        let id = format!("step-{}", self.next_id);
        self.update(
            session,
            json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": title,
                "kind": kind, "status": "in_progress"}),
        );
        id
    }

    fn step_done(&self, session: &str, id: &str, done: bool, output: &str) {
        let content = json!({"type": "text", "text": output});
        self.update(
            session,
            json!({"sessionUpdate": "tool_call_update", "toolCallId": id,
                "status": if done { "completed" } else { "failed" },
                "content": [{"type": "content", "content": content}]}),
        );
    }

    fn update(&self, session: &str, update: Value) {
        write(&json!({
            "jsonrpc": "2.0", "method": "session/update",
            "params": {"sessionId": session, "update": update},
        }));
    }

    fn opened(&self, session: &str, new: bool) -> Value {
        let mut answer = if self.options.old_style {
            let state = self.load(session);
            let modes = self.modes(&state).into_iter();
            let modes = modes.map(|(id, name)| json!({"id": id, "name": name}));
            json!({
                "modes": {"currentModeId": state["mode"],
                    "availableModes": modes.collect::<Vec<_>>()},
                "models": {"currentModelId": state["model"], "availableModels": [
                    {"modelId": "small", "name": "Small"},
                    {"modelId": "large", "name": "Large"},
                ]},
            })
        } else {
            json!({"configOptions": self.settings(session)})
        };
        if new {
            answer["sessionId"] = json!(session);
        }
        answer
    }

    fn modes(&self, state: &Value) -> Vec<(&'static str, &'static str)> {
        // Codex knows only the profiles in its settings file.
        let file = std::env::var_os("CODEX_HOME").map(|home| Path::new(&home).join("config.toml"));
        let file = file.and_then(|file| std::fs::read_to_string(file).ok());
        let has_profile = file.is_some_and(|text| text.contains("[permissions.essorun]"));
        let claude = &state["meta"]["claudeCode"]["options"];
        let may_bypass = claude["allowDangerouslySkipPermissions"] == json!(true);
        let offered = |id: &str| match id {
            "permission-profile:essorun" => has_profile,
            "bypassPermissions" => may_bypass,
            _ => !self.options.without_modes.iter().any(|mode| mode == id),
        };
        MODES.into_iter().filter(|(id, _)| offered(id)).collect()
    }

    fn settings(&self, session: &str) -> Value {
        let state = self.load(session);
        let modes = self.modes(&state).into_iter();
        let modes = modes.map(|(id, name)| json!({"value": id, "name": name}));
        let modes: Vec<Value> = modes.collect();
        json!([
            {"id": "mode", "name": "Mode", "category": "mode", "type": "select",
                "currentValue": state["mode"],
                "options": modes},
            {"id": "model", "name": "Model", "category": "model", "type": "select",
                "currentValue": state["model"],
                "options": [
                    {"value": "small", "name": "Small"},
                    {"value": "large", "name": "Large"},
                ]},
        ])
    }

    fn file(&self, session: &str) -> PathBuf {
        let name: String = session
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == '-')
            .collect();
        self.options.state.join(format!("{name}.json"))
    }

    fn load(&self, session: &str) -> Value {
        std::fs::read_to_string(self.file(session))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_else(|| json!({}))
    }

    fn save(&self, session: &str, state: &Value) {
        std::fs::write(self.file(session), state.to_string()).expect("the state can be saved");
    }
}

fn attachment(block: &Value, no_images: bool) -> Option<(&str, Vec<u8>)> {
    match block["type"].as_str()? {
        "image" if !no_images => Some((
            block["mimeType"].as_str()?,
            STANDARD.decode(block["data"].as_str()?).ok()?,
        )),
        "resource_link" => {
            let uri = block["uri"].as_str()?.strip_prefix("file://")?;
            let mut input = uri.as_bytes().iter().copied();
            let mut path = Vec::new();
            while let Some(byte) = input.next() {
                if byte == b'%' {
                    let hex = [input.next()?, input.next()?];
                    path.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
                } else {
                    path.push(byte);
                }
            }
            let path = PathBuf::from(std::ffi::OsString::from_vec(path));
            Some(("file", std::fs::read(path).ok()?))
        }
        _ => None,
    }
}

fn is_cancel(message: &Value, session: &str) -> bool {
    message["method"] == "session/cancel" && message["params"]["sessionId"] == json!(session)
}

fn write(message: &Value) {
    let mut out = std::io::stdout().lock();
    // This fails only when Essorun is gone.
    if writeln!(out, "{message}")
        .and_then(|()| out.flush())
        .is_err()
    {
        std::process::exit(0);
    }
}
