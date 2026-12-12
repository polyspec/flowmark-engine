//! Field values and their frontmatter form (design §6).
//!
//! A value is read by the type the schema gives its field, never by guessing (no YAML type inference): `029` in a
//! `rank` field is the string `029`. The text form is the one of §6: a plain word as it is, anything else as a
//! JSON string, a list as `[a, b]`.

use std::collections::BTreeMap;

use crate::key;
use crate::schema::{Entity, Field, KeyKind, Place, Schema, Type};

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// text, enum, reference, date, datetime and rank values.
    Str(String),
    Int(i64),
    Real(f64),
    Bool(bool),
    List(Vec<Value>),
}

/// The fields of a record, by name. A field that has no value is absent; an empty list is absent too (§4.1).
pub type Fields = BTreeMap<String, Value>;

/// `[0-9A-Za-z][0-9A-Za-z.-]*`: written as it is; any other text is written as a JSON string.
pub fn is_plain(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some(c) if c.is_ascii_alphanumeric())
        && c.all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

fn emit_scalar(ty: &Type, v: &Value, out: &mut String) {
    match v {
        Value::Str(s) if is_plain(s) || (*ty == Type::Datetime && is_datetime(s)) => out.push_str(s),
        Value::Str(s) => out.push_str(&serde_json::to_string(s).unwrap_or_default()),
        Value::Int(i) => out.push_str(&i.to_string()),
        // Rust's Display of f64 is the shortest decimal that reads back to the same number.
        Value::Real(r) => out.push_str(&r.to_string()),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::List(_) => {}
    }
}

/// The frontmatter text of a value of type `ty` (the part after `name: `). A datetime is written as it is, `:`
/// and all (§6).
pub fn emit_front(ty: &Type, v: &Value) -> String {
    let mut out = String::new();
    match v {
        Value::List(items) => {
            out.push('[');
            for (i, x) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                emit_scalar(ty, x, &mut out);
            }
            out.push(']');
        }
        _ => emit_scalar(ty, v, &mut out),
    }
    out
}

/// Read one scalar from the start of `s`: (value, bytes used). `Err((column offset, rule))`.
fn parse_scalar(ty: &Type, s: &str, in_list: bool) -> Result<(Value, usize), (usize, &'static str)> {
    if s.starts_with('"') {
        // a JSON string: find its closing quote, honouring escapes
        let b = s.as_bytes();
        let mut i = 1;
        while i < b.len() && b[i] != b'"' {
            i += if b[i] == b'\\' { 2 } else { 1 };
        }
        if i >= b.len() {
            return Err((0, "string_not_closed"));
        }
        let text: String = serde_json::from_str(&s[..=i]).map_err(|_| (0, "string_escape"))?;
        return match ty {
            Type::Int | Type::Real | Type::Bool => Err((0, "type")),
            _ => Ok((Value::Str(text), i + 1)),
        };
    }
    let end = if in_list { s.find([',', ']']).unwrap_or(s.len()) } else { s.len() };
    let tok = &s[..end];
    let v = match ty {
        Type::Int => {
            let ok = tok == "0" || {
                let d = tok.strip_prefix('-').unwrap_or(tok);
                d.starts_with(|c: char| ('1'..='9').contains(&c)) && d.bytes().all(|c| c.is_ascii_digit())
            };
            Value::Int(if ok { tok.parse().map_err(|_| (0, "type"))? } else { return Err((0, "type")) })
        }
        Type::Real => {
            let r: f64 = real_syntax(tok).then(|| tok.parse().ok()).flatten().ok_or((0, "type"))?;
            if !r.is_finite() {
                return Err((0, "type"));
            }
            Value::Real(r)
        }
        Type::Bool => match tok {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => return Err((0, "type")),
        },
        _ if is_plain(tok) || (*ty == Type::Datetime && is_datetime(tok)) => Value::Str(tok.to_string()),
        _ => return Err((0, "plain")),
    };
    Ok((v, end))
}

/// `-?digits[.digits][e[-]digits]`: the decimal forms only, no `inf`, `NaN` or `+`.
fn real_syntax(s: &str) -> bool {
    let s = s.strip_prefix('-').unwrap_or(s);
    let (mant, exp) = match s.split_once(['e', 'E']) {
        Some((m, e)) => (m, Some(e.strip_prefix('-').unwrap_or(e))),
        None => (s, None),
    };
    let digits = |x: &str| !x.is_empty() && x.bytes().all(|c| c.is_ascii_digit());
    let mant_ok = match mant.split_once('.') {
        Some((a, b)) => digits(a) && digits(b),
        None => digits(mant),
    };
    mant_ok && exp.is_none_or(digits)
}

/// Read the frontmatter text of field `f`. `Err((column offset within the text, rule))`.
pub fn parse_front(f: &Field, text: &str) -> Result<Value, (usize, &'static str)> {
    if !f.list {
        let (v, used) = parse_scalar(&f.ty, text, false)?;
        return if used == text.len() { Ok(v) } else { Err((used, "trailing")) };
    }
    let Some(inner) = text.strip_prefix('[').and_then(|t| t.strip_suffix(']')) else {
        return Err((0, "list"));
    };
    let mut items = Vec::new();
    let mut pos = 0;
    while pos < inner.len() {
        let (v, used) = parse_scalar(&f.ty, &inner[pos..], true).map_err(|(c, r)| (1 + pos + c, r))?;
        items.push(v);
        pos += used;
        if pos < inner.len() {
            if !inner[pos..].starts_with(", ") {
                return Err((1 + pos, "list"));
            }
            pos += 2;
            if pos == inner.len() {
                return Err((1 + pos, "list"));
            }
        }
    }
    Ok(Value::List(items))
}

/// A real calendar date `YYYY-MM-DD`.
pub fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let num =
        |r: std::ops::Range<usize>| s.get(r).filter(|x| x.bytes().all(|c| c.is_ascii_digit()))?.parse::<u32>().ok();
    let (Some(y), Some(m), Some(d)) = (num(0..4), num(5..7), num(8..10)) else { return false };
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&d)
}

/// `YYYY-MM-DDTHH:MM:SSZ` in UTC.
pub fn is_datetime(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 20 || b[10] != b'T' || b[13] != b':' || b[16] != b':' || b[19] != b'Z' || !is_date(&s[..10]) {
        return false;
    }
    let two = |a: usize| {
        let t = &s[a..a + 2];
        if t.bytes().all(|c| c.is_ascii_digit()) { t.parse::<u32>().ok() } else { None }
    };
    matches!((two(11), two(14), two(17)), (Some(h), Some(m), Some(x)) if h < 24 && m < 60 && x < 60)
}

/// Why one value does not fit its field, if it does not: the rules of the `invalid` error.
fn check_scalar(schema: &Schema, f: &Field, v: &Value) -> Option<&'static str> {
    match (&f.ty, v) {
        (Type::Int, Value::Int(_)) | (Type::Bool, Value::Bool(_)) => None,
        (Type::Real, Value::Real(r)) => (!r.is_finite()).then_some("type"),
        (Type::Text, Value::Str(s)) => {
            (!matches!(f.place, Place::Section(_) | Place::Body) && s.contains(['\n', '\r'])).then_some("multiline")
        }
        (Type::Enum(values), Value::Str(s)) => (!values.contains(s)).then_some("enum"),
        (Type::Date, Value::Str(s)) => (!is_date(s)).then_some("date"),
        (Type::Datetime, Value::Str(s)) => (!is_datetime(s)).then_some("datetime"),
        (Type::Rank, Value::Str(s)) => (!key::is_rank(s)).then_some("rank"),
        (Type::Ref(target), Value::Str(s)) => {
            let kind = schema.entity(target).map(|e| e.key_kind).unwrap_or(KeyKind::User);
            key::check(kind, s).err().map(|_| "ref")
        }
        _ => Some("type"),
    }
}

/// Every way the fields break the schema of their entity: (field, rule). It does not look at other records.
pub fn validate(schema: &Schema, e: &Entity, fields: &Fields) -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    for name in fields.keys() {
        if e.field(name).is_none() {
            out.push((name.clone(), "unknown_field"));
        }
    }
    let state = schema.machines.iter().find(|m| m.entity == e.name).and_then(|m| match fields.get(&m.field) {
        Some(Value::Str(s)) => Some(s.as_str()),
        _ => None,
    });
    for f in &e.fields {
        let v = fields.get(&f.name).filter(|v| !matches!(v, Value::List(x) if x.is_empty()));
        let Some(v) = v else {
            if !f.optional && !f.list && !f.drop {
                out.push((f.name.clone(), "required"));
            } else if state.is_some_and(|s| f.required_in.iter().any(|r| r == s)) {
                out.push((f.name.clone(), "required_in"));
            }
            continue;
        };
        match (f.list, v) {
            (true, Value::List(items)) => {
                if let Some(rule) = items.iter().find_map(|x| check_scalar(schema, f, x)) {
                    out.push((f.name.clone(), rule));
                }
            }
            (false, Value::List(_)) | (true, _) => out.push((f.name.clone(), "list")),
            (false, x) => {
                if let Some(rule) = check_scalar(schema, f, x) {
                    out.push((f.name.clone(), rule));
                }
            }
        }
    }
    out
}

/// A value as JSON: strings, numbers, booleans, arrays.
pub fn to_json(v: &Value) -> serde_json::Value {
    match v {
        Value::Str(s) => serde_json::Value::String(s.clone()),
        Value::Int(i) => (*i).into(),
        Value::Real(r) => serde_json::Number::from_f64(*r).map(serde_json::Value::Number).unwrap_or_default(),
        Value::Bool(b) => (*b).into(),
        Value::List(items) => items.iter().map(to_json).collect(),
    }
}

pub fn fields_to_json(f: &Fields) -> serde_json::Value {
    serde_json::Value::Object(f.iter().map(|(k, v)| (k.clone(), to_json(v))).collect())
}

/// A JSON value read as a value of field `f`; `Err(rule)` when it has another shape. `null` is not a value.
pub fn from_json(f: &Field, j: &serde_json::Value) -> Result<Value, &'static str> {
    let scalar = |j: &serde_json::Value| -> Result<Value, &'static str> {
        match (&f.ty, j) {
            (Type::Int, serde_json::Value::Number(n)) => n.as_i64().map(Value::Int).ok_or("type"),
            (Type::Real, serde_json::Value::Number(n)) => n.as_f64().map(Value::Real).ok_or("type"),
            (Type::Bool, serde_json::Value::Bool(b)) => Ok(Value::Bool(*b)),
            (Type::Int | Type::Real | Type::Bool, _) => Err("type"),
            // a reference names a key, which is NFC (§5)
            (Type::Ref(_), serde_json::Value::String(s)) => Ok(Value::Str(crate::key::nfc(s).into_owned())),
            (_, serde_json::Value::String(s)) => Ok(Value::Str(s.clone())),
            _ => Err("type"),
        }
    };
    match (f.list, j) {
        (true, serde_json::Value::Array(items)) => items.iter().map(scalar).collect::<Result<_, _>>().map(Value::List),
        (true, _) => Err("list"),
        (false, serde_json::Value::Array(_)) => Err("list"),
        (false, x) => scalar(x),
    }
}
