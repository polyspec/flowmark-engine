//! The JSON face of the library (design §8.1): one operation name and one JSON object of arguments in, one JSON
//! value out. The CLI and the MCP server both call `call`, so each operation has one meaning for both.

use serde_json::{Map, Value as Json, json};

use crate::error::{Error, Result};
use crate::schema::{Entity, Field, KeyKind, Place, Schema, Type};
use crate::store::{Outcome, Patch, Pred, Query, Store};
use crate::value::{self, Fields, Value};

/// The operations, with the arguments each takes: the MCP tool list and the CLI usage are made from this.
/// An argument: name, JSON type, required.
pub type Param = (&'static str, &'static str, bool);
/// An operation: name, description, arguments.
pub type Operation = (&'static str, &'static str, &'static [Param]);

pub const OPERATIONS: &[Operation] = &[
    ("schema", "The entities, fields and state diagrams of the store.", &[]),
    ("get", "Read one record.", &[("entity", "string", true), ("key", "string", true)]),
    (
        "list",
        "A page of records. `where` maps a frontmatter field to a value, or to {\"in\": [..]}, {\"contains\": v}, {\"missing\": true} or {\"min\": v, \"max\": v}.",
        &[
            ("entity", "string", true),
            ("where", "object", false),
            ("order", "string", false),
            ("desc", "boolean", false),
            ("offset", "integer", false),
            ("limit", "integer", false),
        ],
    ),
    (
        "count",
        "How many records `list` pages through with this `where` (the same as list's). With `by`, a field that holds one value, also how many hold each value of it, counted in the same pass; `value` null counts the records without one.",
        &[("entity", "string", true), ("where", "object", false), ("by", "string", false)],
    ),
    (
        "insert",
        "Create a record; returns its key. `key` is required for a user key, refused for a timekey, and made from the heading for a slugkey when it is not given.",
        &[("entity", "string", true), ("key", "string", false), ("fields", "object", true)],
    ),
    (
        "update",
        "Change the fields of `patch` (null removes a value) if the fields of `expected` still hold those values. A state field moves only along an edge of its state diagram.",
        &[
            ("entity", "string", true),
            ("key", "string", true),
            ("patch", "object", true),
            ("expected", "object", false),
        ],
    ),
    (
        "delete",
        "Delete a record that no record points at, if `expected` still holds.",
        &[("entity", "string", true), ("key", "string", true), ("expected", "object", false)],
    ),
    (
        "apply",
        "Several writes to one document, all or none. `ops` is a list of {\"operation\": \"insert\" | \"update\" | \"delete\", ..} with that operation's arguments; each sees those before it, and {\"op\": n} stands for the key that the op n (from 0) returned. Returns each one's result; an error names its `op`.",
        &[("ops", "array", true)],
    ),
    (
        "links",
        "The records a record points at, in its Links section's order: field, entity, key, and whether the record exists.",
        &[("entity", "string", true), ("key", "string", true)],
    ),
    (
        "referrers",
        "The records that point at a record: entity, key and field.",
        &[("entity", "string", true), ("key", "string", true)],
    ),
    (
        "tree",
        "The records under a record through a parent field of its own entity, depth first: key and depth.",
        &[("entity", "string", true), ("key", "string", true), ("field", "string", true)],
    ),
    (
        "next",
        "The states each state field of a record can move to, and the fields each of those states requires that the record lacks.",
        &[("entity", "string", true), ("key", "string", true)],
    ),
    ("check", "Report every problem of the store; nothing is changed.", &[]),
    (
        "migrate",
        "Move the records to the current schema; with `plan` true, only show the plan.",
        &[("plan", "boolean", false)],
    ),
];

fn arg_err(name: &str, rule: &'static str) -> Error {
    Error::Argument { name: name.to_string(), rule }
}

fn s<'a>(args: &'a Json, name: &str) -> Result<&'a str> {
    args.get(name).and_then(Json::as_str).ok_or_else(|| arg_err(name, "required_string"))
}

/// A key argument in NFC: a caller on macOS may spell a key as a file name it read there, in NFD (§5).
fn key_arg<'a>(args: &'a Json, name: &str) -> Result<std::borrow::Cow<'a, str>> {
    s(args, name).map(crate::key::nfc)
}

fn obj<'a>(args: &'a Json, name: &str, required: bool) -> Result<Option<&'a Map<String, Json>>> {
    match args.get(name) {
        None | Some(Json::Null) if !required => Ok(None),
        Some(Json::Object(m)) => Ok(Some(m)),
        _ => Err(arg_err(name, "object")),
    }
}

fn field_of<'a>(e: &'a Entity, key: &str, name: &str) -> Result<&'a Field> {
    e.field(name).ok_or_else(|| Error::Invalid { key: key.into(), field: name.into(), rule: "unknown_field" })
}

fn read_value(f: &Field, key: &str, j: &Json) -> Result<Value> {
    value::from_json(f, j).map_err(|rule| Error::Invalid { key: key.into(), field: f.name.clone(), rule })
}

fn read_fields(e: &Entity, key: &str, m: &Map<String, Json>) -> Result<Fields> {
    let mut out = Fields::new();
    for (k, v) in m {
        if v.is_null() {
            continue;
        }
        out.insert(k.clone(), read_value(field_of(e, key, k)?, key, v)?);
    }
    Ok(out)
}

fn read_patch(e: &Entity, key: &str, m: Option<&Map<String, Json>>) -> Result<Patch> {
    let mut out = Patch::new();
    for (k, v) in m.into_iter().flatten() {
        if *k == e.key_name {
            return Err(Error::Invalid { key: key.into(), field: k.clone(), rule: "key_immutable" });
        }
        let f = field_of(e, key, k)?;
        out.insert(k.clone(), if v.is_null() { None } else { Some(read_value(f, key, v)?) });
    }
    Ok(out)
}

fn scalar(f: &Field) -> Field {
    Field { list: false, ..f.clone() }
}

fn read_where(e: &Entity, m: &Map<String, Json>) -> Result<Vec<(String, Pred)>> {
    let mut out = Vec::new();
    for (name, p) in m {
        let f = scalar(field_of(e, "", name)?);
        let v = |j: &Json| read_value(&f, "", j);
        let pred = match p {
            Json::Object(o) if o.contains_key("in") => {
                let items = o["in"].as_array().ok_or_else(|| arg_err("where", "in_array"))?;
                Pred::In(items.iter().map(v).collect::<Result<_>>()?)
            }
            Json::Object(o) if o.contains_key("contains") => Pred::Contains(v(&o["contains"])?),
            Json::Object(o) if o.get("missing") == Some(&Json::Bool(true)) => Pred::Missing,
            Json::Object(o) if o.contains_key("min") || o.contains_key("max") => {
                Pred::Range(o.get("min").map(v).transpose()?, o.get("max").map(v).transpose()?)
            }
            Json::Object(_) | Json::Array(_) | Json::Null => return Err(arg_err("where", "predicate")),
            x => Pred::In(vec![v(x)?]),
        };
        out.push((name.clone(), pred));
    }
    Ok(out)
}

fn usize_arg(args: &Json, name: &str, default: usize) -> Result<usize> {
    match args.get(name) {
        None | Some(Json::Null) => Ok(default),
        Some(j) => j.as_u64().map(|n| n as usize).ok_or_else(|| arg_err(name, "integer")),
    }
}

/// A record as JSON, its fields in schema order.
fn record_json(e: &Entity, key: &str, f: &Fields) -> Json {
    let fields: Map<String, Json> =
        e.fields.iter().filter_map(|x| Some((x.name.clone(), value::to_json(f.get(&x.name)?)))).collect();
    json!({ "key": key, "fields": fields })
}

fn entity<'a>(store: &'a Store, name: &str, key: &str) -> Result<&'a Entity> {
    store.schema.entity(name).ok_or_else(|| Error::Invalid {
        key: key.into(),
        field: name.into(),
        rule: "unknown_entity",
    })
}

pub fn schema_json(schema: &Schema) -> Json {
    let field = |f: &Field| {
        let mut o = Map::new();
        o.insert("name".into(), f.name.clone().into());
        let (ty, extra) = match &f.ty {
            Type::Text => ("text", None),
            Type::Int => ("int", None),
            Type::Real => ("real", None),
            Type::Bool => ("bool", None),
            Type::Date => ("date", None),
            Type::Datetime => ("datetime", None),
            Type::Rank => ("rank", None),
            Type::Enum(v) => ("enum", Some(("values", json!(v)))),
            Type::Ref(t) => ("ref", Some(("target", json!(t)))),
        };
        o.insert("type".into(), ty.into());
        if let Some((k, v)) = extra {
            o.insert(k.into(), v);
        }
        o.insert("list".into(), f.list.into());
        o.insert("optional".into(), f.optional.into());
        o.insert("unique".into(), f.unique.into());
        let place = match &f.place {
            Place::Front => json!("front"),
            Place::Heading => json!("heading"),
            Place::Body => json!("body"),
            Place::Section(t) => json!({ "section": t }),
        };
        o.insert("place".into(), place);
        if let Some(d) = &f.default {
            o.insert("default".into(), d.clone().into());
        }
        if !f.required_in.is_empty() {
            o.insert("required_in".into(), json!(f.required_in));
        }
        Json::Object(o)
    };
    json!({
        "entities": schema.entities.iter().map(|e| {
            let mut o = json!({
                "name": e.name,
                "file": e.file.raw,
                "key": { "name": e.key_name, "kind": match e.key_kind { KeyKind::User => "key", KeyKind::Time => "timekey", KeyKind::Slug => "slugkey" } },
                "fields": e.fields.iter().map(field).collect::<Vec<_>>(),
            });
            if let Some(i) = &e.file.inside {
                o["section"] = i.section.clone().into();
            }
            o
        }).collect::<Vec<_>>(),
        "machines": schema.machines.iter().map(|m| json!({
            "entity": m.entity,
            "field": m.field,
            "states": m.states,
            "starts": m.starts,
            "edges": m.edges.iter().map(|x| json!({ "from": x.from, "to": x.to, "label": x.label })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

/// The default and largest page when `limit` is not given.
pub const DEFAULT_LIMIT: usize = 100;

/// One write of `apply`, with the keys that the ones before it returned in the places that ask for them.
fn one(store: &Store, op: &Json, done: &[Json]) -> Result<Json> {
    fn named(j: &Json, done: &[Json]) -> Result<Json> {
        Ok(match j {
            Json::Object(m) if m.len() == 1 && m.contains_key("op") => {
                let n = m["op"].as_u64().and_then(|n| done.get(n as usize));
                n.and_then(|r| r.get("key")).cloned().ok_or_else(|| arg_err("op", "earlier_insert"))?
            }
            Json::Object(m) => {
                Json::Object(m.iter().map(|(k, v)| Ok((k.clone(), named(v, done)?))).collect::<Result<_>>()?)
            }
            Json::Array(a) => Json::Array(a.iter().map(|v| named(v, done)).collect::<Result<_>>()?),
            x => x.clone(),
        })
    }
    let mut args = named(op, done)?;
    let name = match args.as_object_mut().and_then(|m| m.shift_remove("operation")) {
        Some(Json::String(n)) if matches!(n.as_str(), "insert" | "update" | "delete") => n,
        _ => return Err(arg_err("operation", "write")),
    };
    call(store, &name, &args)
}

/// Run one operation. `args` is a JSON object.
pub fn call(store: &Store, op: &str, args: &Json) -> Result<Json> {
    if !args.is_object() && !args.is_null() {
        return Err(arg_err("arguments", "object"));
    }
    if let Some((_, _, params)) = OPERATIONS.iter().find(|(name, ..)| *name == op) {
        for k in args.as_object().into_iter().flat_map(|m| m.keys()) {
            if !params.iter().any(|(p, ..)| p == k) {
                return Err(arg_err(k, "unknown_argument"));
            }
        }
    }
    match op {
        "schema" => Ok(schema_json(&store.schema)),
        "get" => {
            let (entity, key) = (s(args, "entity")?, &*key_arg(args, "key")?);
            let r = store.get(entity, key)?;
            Ok(record_json(self::entity(store, entity, key)?, &r.key, &r.fields))
        }
        "list" => {
            let entity = s(args, "entity")?;
            let e = store.schema.entity(entity).ok_or_else(|| Error::Invalid {
                key: String::new(),
                field: entity.into(),
                rule: "unknown_entity",
            })?;
            let filter = match obj(args, "where", false)? {
                Some(m) => read_where(e, m)?,
                None => Vec::new(),
            };
            let order = match args.get("order") {
                None | Some(Json::Null) => None,
                Some(Json::String(f)) => Some((f.clone(), args.get("desc").and_then(Json::as_bool).unwrap_or(false))),
                _ => return Err(arg_err("order", "string")),
            };
            let q = Query {
                filter,
                order,
                offset: usize_arg(args, "offset", 0)?,
                limit: usize_arg(args, "limit", DEFAULT_LIMIT)?,
            };
            let page = store.list(entity, &q)?;
            Ok(json!({
                "records": page.items.iter().map(|it| match &it.record {
                    Ok(f) => record_json(e, &it.key, f),
                    Err(err) => json!({ "key": it.key, "error": err.to_json() }),
                }).collect::<Vec<_>>(),
                "has_more": page.has_more,
            }))
        }
        "count" => {
            let entity = s(args, "entity")?;
            let e = store.schema.entity(entity).ok_or_else(|| Error::Invalid {
                key: String::new(),
                field: entity.into(),
                rule: "unknown_entity",
            })?;
            let filter = match obj(args, "where", false)? {
                Some(m) => read_where(e, m)?,
                None => Vec::new(),
            };
            match args.get("by") {
                None | Some(Json::Null) => Ok(json!({ "count": store.count(entity, &filter)? })),
                Some(Json::String(by)) => {
                    let groups = store.count_by(entity, &filter, by)?;
                    let total: usize = groups.iter().map(|(_, n)| n).sum();
                    let by: Vec<Json> = groups
                        .into_iter()
                        .map(|(v, n)| json!({ "value": v.as_ref().map_or(Json::Null, value::to_json), "count": n }))
                        .collect();
                    Ok(json!({ "count": total, "by": by }))
                }
                _ => Err(arg_err("by", "string")),
            }
        }
        "insert" => {
            let entity = s(args, "entity")?;
            let e = store.schema.entity(entity).ok_or_else(|| Error::Invalid {
                key: String::new(),
                field: entity.into(),
                rule: "unknown_entity",
            })?;
            let key = match args.get("key") {
                None | Some(Json::Null) => None,
                Some(Json::String(k)) => Some(crate::key::nfc(k)),
                _ => return Err(arg_err("key", "string")),
            };
            let m = obj(args, "fields", true)?.ok_or_else(|| arg_err("fields", "object"))?;
            let fields = read_fields(e, key.as_deref().unwrap_or(""), m)?;
            let key = store.insert(entity, key.as_deref(), fields)?;
            Ok(json!({ "key": key }))
        }
        "update" => {
            let (entity, key) = (s(args, "entity")?, &*key_arg(args, "key")?);
            let e = store.schema.entity(entity).ok_or_else(|| Error::Invalid {
                key: key.into(),
                field: entity.into(),
                rule: "unknown_entity",
            })?;
            let patch = read_patch(e, key, obj(args, "patch", true)?)?;
            let expected = read_patch(e, key, obj(args, "expected", false)?)?;
            let out = store.update(entity, key, &patch, &expected)?;
            Ok(json!({ "outcome": if out == Outcome::Changed { "changed" } else { "unchanged" } }))
        }
        "delete" => {
            let (entity, key) = (s(args, "entity")?, &*key_arg(args, "key")?);
            let e = store.schema.entity(entity).ok_or_else(|| Error::Invalid {
                key: key.into(),
                field: entity.into(),
                rule: "unknown_entity",
            })?;
            let expected = read_patch(e, key, obj(args, "expected", false)?)?;
            store.delete(entity, key, &expected)?;
            Ok(json!({ "deleted": key }))
        }
        "apply" => {
            let ops = args.get("ops").and_then(Json::as_array).ok_or_else(|| arg_err("ops", "array"))?;
            let done = store.apply(|| {
                let mut done: Vec<Json> = Vec::new();
                for (i, op) in ops.iter().enumerate() {
                    let at = |error: Error| Error::At { op: i, error: Box::new(error) };
                    done.push(one(store, op, &done).map_err(at)?);
                }
                Ok(done)
            })?;
            Ok(json!({ "results": done }))
        }
        "links" => {
            let (entity, key) = (s(args, "entity")?, &*key_arg(args, "key")?);
            Ok(json!(
                store
                    .links(entity, key)?
                    .iter()
                    .map(|l| json!({"field": l.field, "entity": l.entity, "key": l.key, "exists": l.exists}))
                    .collect::<Vec<_>>()
            ))
        }
        "referrers" => {
            let (entity, key) = (s(args, "entity")?, &*key_arg(args, "key")?);
            Ok(json!(
                store
                    .referrers(entity, key)?
                    .iter()
                    .map(|r| json!({"entity": r.entity, "key": r.key, "field": r.field}))
                    .collect::<Vec<_>>()
            ))
        }
        "tree" => {
            let (entity, key, field) = (s(args, "entity")?, &*key_arg(args, "key")?, s(args, "field")?);
            Ok(json!(
                store
                    .tree(entity, key, field)?
                    .iter()
                    .map(|(depth, k)| json!({"key": k, "depth": depth}))
                    .collect::<Vec<_>>()
            ))
        }
        "next" => {
            let (entity, key) = (s(args, "entity")?, &*key_arg(args, "key")?);
            let next = store.next(entity, key)?;
            Ok(json!(
                next.iter()
                    .map(|n| json!({
                        "field": n.field,
                        "from": n.from,
                        "to": n.to.iter().map(|(state, label, lacks)| json!({
                            "state": state, "label": label, "requires": lacks,
                        })).collect::<Vec<_>>(),
                    }))
                    .collect::<Vec<_>>()
            ))
        }
        "check" => Ok(store.check()?.to_json()),
        "migrate" => {
            let plan = match args.get("plan") {
                None | Some(Json::Null) => false,
                Some(Json::Bool(b)) => *b,
                _ => return Err(arg_err("plan", "boolean")),
            };
            Ok(if plan { store.migrate_plan()?.to_json() } else { store.migrate()?.to_json() })
        }
        _ => Err(arg_err(op, "unknown_operation")),
    }
}
