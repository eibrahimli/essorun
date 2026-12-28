//! The action and fields a tool asks the user to review.

use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, Visitor},
};
use serde_json::value::RawValue;
use std::{
    collections::{BTreeMap, HashSet},
    fmt,
    path::Path,
};

pub(super) struct Input {
    pub command: String,
    pub fields: Vec<Field>,
    pub host: Option<String>,
}

pub(super) struct Field {
    pub text: String,
    pub folder: bool,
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
                            text: format!("in {folder}"),
                            folder: true,
                        });
                    }
                }
                (_, text) => shown.fields.push(Field {
                    text: format!(
                        "{}: {}",
                        name.replace('_', " "),
                        text.unwrap_or_else(|| one_line(raw)),
                    ),
                    folder: false,
                }),
            }
        }
        shown
    }
}

fn one_line(json: &str) -> String {
    // A JSON string can contain escaped line breaks only.
    json.replace(['\n', '\r'], "")
}

/// Keep output unless it is another copy of the input.
pub(super) fn distinct_output<'a>(input: Option<&str>, output: &'a str) -> Option<&'a str> {
    let repeated = input.is_some_and(|input| {
        let body = output.trim();
        let body = body
            .strip_prefix("```")
            .and_then(|body| body.split_once('\n'))
            .filter(|(tag, _)| tag.trim().is_empty() || tag.trim().eq_ignore_ascii_case("json"))
            .and_then(|(_, body)| {
                let (json, fence) = body.rsplit_once('\n')?;
                (fence.trim() == "```").then_some(json)
            })
            .unwrap_or(body);
        Json::parse(input).is_some_and(|value| Json::parse(body) == Some(value))
    });
    (!repeated).then_some(output)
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
