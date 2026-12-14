//! The errors of every operation (design §8). Each has a stable code and fields; the words a person reads are
//! the client's, not the library's (§19 A).

use std::fmt;
use std::io;

use serde_json::{Value as Json, json};

use crate::value::{Value, to_json};

/// A record that points at the record being deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Referrer {
    pub entity: String,
    pub key: String,
    pub field: String,
}

/// One reason `migrate` refuses its plan (§12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub entity: String,
    /// Empty when the refusal is about the whole entity or field.
    pub key: String,
    pub field: String,
    pub rule: String,
}

#[derive(Debug)]
pub enum Error {
    NotFound {
        entity: String,
        key: String,
    },
    Conflict {
        key: String,
        field: String,
        expected: Option<Value>,
        actual: Option<Value>,
    },
    /// A document kept being changed by another program while the engine wrote it (§9): nothing was written.
    Changed {
        path: String,
    },
    Transition {
        key: String,
        field: String,
        from: String,
        to: String,
        allowed: Vec<String>,
    },
    Invalid {
        key: String,
        field: String,
        rule: &'static str,
    },
    Referenced {
        key: String,
        by: Vec<Referrer>,
    },
    Dangling {
        key: String,
        field: String,
        target: String,
    },
    Malformed {
        path: String,
        line: usize,
        col: usize,
        rule: &'static str,
    },
    Schema {
        path: String,
        line: usize,
        col: usize,
        rule: &'static str,
        subject: String,
    },
    /// An unfinished migrate plan holds the store (§12).
    Locked {
        holder: &'static str,
    },
    /// The records of the store are not of the schema in hand (§12.1): `older`, the store is of a newer version;
    /// `not_applied`, its `index.md` is not the schema its records were last moved to.
    Version {
        rule: &'static str,
        schema: u64,
        store: u64,
    },
    Io {
        path: String,
        op: &'static str,
        kind: io::ErrorKind,
        source: io::Error,
    },
    Migrate {
        refusals: Vec<Refusal>,
    },
    /// What one operation of `apply` was refused for, and which (from 0): nothing of it was written (§8).
    At {
        op: usize,
        error: Box<Error>,
    },
    /// An argument of the CLI or MCP call is missing or of the wrong shape.
    Argument {
        name: String,
        rule: &'static str,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn code(&self) -> &'static str {
        match self {
            Error::NotFound { .. } => "not_found",
            Error::Conflict { .. } => "conflict",
            Error::Changed { .. } => "changed",
            Error::Transition { .. } => "transition",
            Error::Invalid { .. } => "invalid",
            Error::Referenced { .. } => "referenced",
            Error::Dangling { .. } => "dangling",
            Error::Malformed { .. } => "malformed",
            Error::Schema { .. } => "schema",
            Error::Locked { .. } => "locked",
            Error::Version { .. } => "schema_version",
            Error::Io { .. } => "io",
            Error::Migrate { .. } => "migrate",
            Error::Argument { .. } => "argument",
            Error::At { error, .. } => error.code(),
        }
    }

    /// The process exit code of the CLI (§8.1).
    pub fn exit_code(&self) -> i32 {
        match self {
            Error::NotFound { .. } => 3,
            Error::Conflict { .. } | Error::Changed { .. } => 4,
            Error::Transition { .. }
            | Error::Invalid { .. }
            | Error::Referenced { .. }
            | Error::Dangling { .. }
            | Error::Migrate { .. } => 5,
            Error::Malformed { .. } | Error::Schema { .. } => 6,
            Error::Locked { .. } | Error::Version { .. } => 7,
            Error::Io { .. } => 8,
            Error::Argument { .. } => 2,
            Error::At { error, .. } => error.exit_code(),
        }
    }

    pub fn to_json(&self) -> Json {
        if let Error::At { op, error } = self {
            let mut j = error.to_json();
            j["op"] = (*op).into();
            return j;
        }
        let opt = |v: &Option<Value>| v.as_ref().map_or(Json::Null, to_json);
        let mut j = match self {
            Error::NotFound { entity, key } => json!({ "entity": entity, "key": key }),
            Error::Conflict { key, field, expected, actual } => {
                json!({ "key": key, "field": field, "expected": opt(expected), "actual": opt(actual) })
            }
            Error::Changed { path } => json!({ "path": path }),
            Error::Transition { key, field, from, to, allowed } => {
                json!({ "key": key, "field": field, "from": from, "to": to, "allowed": allowed })
            }
            Error::Invalid { key, field, rule } => json!({ "key": key, "field": field, "rule": rule }),
            Error::Referenced { key, by } => json!({
                "key": key,
                "by": by.iter().map(|r| json!({ "entity": r.entity, "key": r.key, "field": r.field })).collect::<Vec<_>>(),
            }),
            Error::Dangling { key, field, target } => json!({ "key": key, "field": field, "target": target }),
            Error::Malformed { path, line, col, rule } => {
                json!({ "path": path, "line": line, "col": col, "rule": rule })
            }
            Error::Schema { path, line, col, rule, subject } => {
                json!({ "path": path, "line": line, "col": col, "rule": rule, "subject": subject })
            }
            Error::Locked { holder } => json!({ "holder": holder }),
            Error::Version { rule, schema, store } => json!({ "rule": rule, "schema": schema, "store": store }),
            Error::Io { path, op, kind, .. } => json!({ "path": path, "op": op, "kind": format!("{kind:?}") }),
            Error::Argument { name, rule } => json!({ "name": name, "rule": rule }),
            Error::At { .. } => Json::Null, // above
            Error::Migrate { refusals } => json!({
                "refusals": refusals
                    .iter()
                    .map(|r| json!({ "entity": r.entity, "key": r.key, "field": r.field, "rule": r.rule }))
                    .collect::<Vec<_>>(),
            }),
        };
        let mut out = serde_json::Map::new();
        out.insert("code".into(), self.code().into());
        if let Json::Object(m) = &mut j {
            out.append(m);
        }
        Json::Object(out)
    }

    pub fn io(path: &std::path::Path, op: &'static str, source: io::Error) -> Error {
        Error::Io { path: path.display().to_string(), op, kind: source.kind(), source }
    }
}

impl fmt::Display for Error {
    /// For developers: the JSON form, which names the code and every field (§19 A).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_json())
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            Error::At { error, .. } => Some(&**error),
            _ => None,
        }
    }
}
