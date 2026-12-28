//! The actions, fields and output shown for a tool.

use essorun_core::api::{ToolState, ToolStep};
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, Visitor},
};
use serde_json::value::RawValue;
use std::{
    collections::{BTreeMap, HashSet},
    fmt,
    path::{Component, Path},
};

pub(super) struct Input {
    pub command: String,
    pub fields: Vec<Field>,
    pub host: Option<String>,
}

pub(super) struct Field {
    name: String,
    value: String,
    pub folder: bool,
}

impl Field {
    pub fn text(&self) -> String {
        if self.folder {
            format!("in {}", self.value)
        } else {
            format!("{}: {}", self.name.replace('_', " "), self.value)
        }
    }
}

impl Input {
    /// Keep every field in order, or show the original input if it is ambiguous.
    pub fn new(input: &str, workspace: Option<&Path>) -> Self {
        let mut shown = Self {
            command: String::new(),
            fields: Vec::new(),
            host: None,
        };
        let Ok(Object(fields)) = serde_json::from_str(input) else {
            shown.command = input.into();
            return shown;
        };
        if !fields
            .iter()
            .all(|(_, value)| Json::read(value.get(), 1).is_some())
        {
            shown.command = input.into();
            return shown;
        }
        if let [(name, value)] = fields.as_slice()
            && name == "host"
        {
            shown.host = serde_json::from_str::<String>(value.get())
                .ok()
                .filter(|host| !host.trim().is_empty());
        }
        for (name, value) in fields {
            let raw = value.get();
            let text = serde_json::from_str::<String>(raw).ok();
            match (name.as_str(), text) {
                ("command", text) => shown.command = text.unwrap_or_else(|| one_line(raw)),
                ("cwd", Some(folder)) => {
                    if workspace.is_none_or(|path| path.as_os_str() != folder.as_str()) {
                        shown.fields.push(Field {
                            name,
                            value: folder,
                            folder: true,
                        });
                    }
                }
                (_, text) => shown.fields.push(Field {
                    name,
                    value: text.unwrap_or_else(|| one_line(raw)),
                    folder: false,
                }),
            }
        }
        shown
    }
}

/// Shows each value once in the opened steps.
pub(super) struct StepText {
    pub title: String,
    pub files: Vec<String>,
    pub input: Input,
}

impl StepText {
    pub fn new(tool: &ToolStep, workspace: Option<&Path>, network_access: bool) -> Self {
        let mut input = Input::new(tool.input.as_deref().unwrap_or_default(), workspace);
        let raw_title = tool
            .title
            .as_deref()
            .or(tool.kind.as_deref())
            .unwrap_or("Step");
        let (prefix, value) = match &input.host {
            Some(host) if network_access => ("Connect to ", host.as_str()),
            _ if Path::new(raw_title).is_absolute() => ("", raw_title),
            _ => raw_title
                .split_once(' ')
                .map_or(("", raw_title), |(verb, value)| {
                    (&raw_title[..verb.len() + 1], value)
                }),
        };
        let value = workspace_path(value, workspace);
        let mut title = format!("{prefix}{value}");
        let mut seen = HashSet::from([title.clone(), value]);
        let files = tool
            .files
            .iter()
            .map(|file| workspace_path(&file.to_string_lossy(), workspace))
            .filter(|file| seen.insert(file.clone()))
            .collect();
        if input.command == raw_title
            || (!input.command.is_empty() && !seen.insert(input.command.clone()))
        {
            input.command.clear();
        }
        input.fields.retain_mut(|field| {
            field.value = workspace_path(&field.value, workspace);
            seen.insert(field.value.clone())
        });
        if let Some(state) = tool.state {
            title.push_str(match state {
                ToolState::Waiting => " · Waiting",
                ToolState::Running => " · Working",
                ToolState::Done => " · Done",
                ToolState::Failed => " · Failed",
            });
        }
        Self {
            title,
            files,
            input,
        }
    }
}

fn workspace_path(value: &str, workspace: Option<&Path>) -> String {
    let path = Path::new(value);
    if let Some(workspace) = workspace.filter(|path| path.is_absolute())
        && let Ok(relative) = path.strip_prefix(workspace)
        && !relative
            .components()
            .any(|part| part == Component::ParentDir)
    {
        if relative.as_os_str().is_empty() {
            return ".".into();
        }
        return relative.to_string_lossy().into_owned();
    }
    value.into()
}

fn one_line(json: &str) -> String {
    // A JSON string can contain escaped line breaks only.
    json.replace(['\n', '\r'], "")
}

/// Keep output unless it is another copy of the input.
pub(super) fn distinct_output<'a>(input: Option<&str>, output: &'a str) -> Option<&'a str> {
    let repeated = input.is_some_and(|input| {
        let body = output.trim();
        let body = fenced_body(body)
            .filter(|(tag, _)| tag.is_empty() || tag.eq_ignore_ascii_case("json"))
            .map_or(body, |(_, body)| body);
        Json::parse(input).is_some_and(|value| Json::parse(body) == Some(value))
    });
    (!repeated).then_some(output)
}

/// Strips the fences around a single block of output.
pub(super) fn unfence(output: &str) -> &str {
    fenced_body(output.trim()).map_or(output, |(_, body)| body)
}

fn fenced_body(output: &str) -> Option<(&str, &str)> {
    let (tag, body) = output.strip_prefix("```")?.split_once('\n')?;
    let tag = tag.trim();
    if tag.contains(|ch: char| ch.is_whitespace() || ch == '`') {
        return None;
    }
    let (body, end) = body.rsplit_once('\n').unwrap_or(("", body));
    if end.trim() != "```" || body.lines().any(|line| line.trim() == "```") {
        return None;
    }
    Some((tag, body.strip_suffix('\r').unwrap_or(body)))
}

/// JSON values for comparison, with numbers kept as written.
#[derive(PartialEq)]
enum Json<'a> {
    Text(String),
    Object(BTreeMap<String, Self>),
    Array(Vec<Self>),
    Literal(&'a str),
}

impl<'a> Json<'a> {
    fn parse(json: &'a str) -> Option<Self> {
        Self::read(serde_json::from_str::<&RawValue>(json).ok()?.get(), 0)
    }

    fn read(json: &'a str, depth: usize) -> Option<Self> {
        if depth >= 128 {
            return None;
        }
        let child = |value: &'a RawValue| Self::read(value.get(), depth + 1);
        match json.as_bytes().first()? {
            b'"' => serde_json::from_str(json).ok().map(Self::Text),
            b'{' => {
                let Object(fields) = serde_json::from_str(json).ok()?;
                fields
                    .into_iter()
                    .map(|(name, value)| Some((name, child(value)?)))
                    .collect::<Option<_>>()
                    .map(Self::Object)
            }
            b'[' => serde_json::from_str::<Vec<&RawValue>>(json)
                .ok()?
                .into_iter()
                .map(child)
                .collect::<Option<_>>()
                .map(Self::Array),
            _ => Some(Self::Literal(json)),
        }
    }
}

struct Object<'a>(Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for Object<'de> {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Fields;

        impl<'de> Visitor<'de> for Fields {
            type Value = Object<'de>;

            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut fields = Vec::new();
                let mut seen = HashSet::new();
                while let Some((name, value)) = map.next_entry::<String, &RawValue>()? {
                    if !seen.insert(name.clone()) {
                        return Err(de::Error::custom("duplicate field"));
                    }
                    fields.push((name, value));
                }
                Ok(Object(fields))
            }
        }

        input.deserialize_map(Fields)
    }
}
