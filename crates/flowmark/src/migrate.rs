//! `migrate` (design §12): compare the last applied schema with the current one, plan the change of every record,
//! refuse the plan while any record cannot follow, and run it through a plan file so that a crash resumes.

use std::fs;

use serde_json::{Value as Json, json};

use crate::error::{Error, Refusal, Result};
use crate::fsio::{self, Lock, STATE_DIR};
use crate::record;
use crate::schema::{Entity, Field, Place, Schema};
use crate::store::Store;
use crate::value::{self, Fields, Value};

/// One record's change: write `text` at `to`, then remove `from` when it is another path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub from: String,
    pub to: String,
    pub text: String,
}

/// Which schema the plan compares with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base {
    /// `.flowmark/applied/schema`, written by the last migrate.
    Applied,
    /// The root `index.md` at git HEAD (a new clone).
    Head,
    /// No earlier schema: the records are only checked against the current one.
    None,
    /// An unfinished plan file is being resumed.
    Resume,
}

impl Base {
    pub fn code(self) -> &'static str {
        match self {
            Base::Applied => "applied",
            Base::Head => "head",
            Base::None => "none",
            Base::Resume => "resume",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub base: Base,
    pub steps: Vec<Step>,
    pub refusals: Vec<Refusal>,
}

impl Plan {
    pub fn to_json(&self) -> Json {
        json!({
            "base": self.base.code(),
            "steps": self.steps.iter().map(|s| json!({ "from": s.from, "to": s.to })).collect::<Vec<_>>(),
            "refusals": self.refusals.iter().map(|r| json!({
                "entity": r.entity, "key": r.key, "field": r.field, "rule": r.rule,
            })).collect::<Vec<_>>(),
        })
    }
}

fn refusal(entity: &str, key: &str, field: &str, rule: &str) -> Refusal {
    Refusal { entity: entity.into(), key: key.into(), field: field.into(), rule: rule.into() }
}

fn applied_path(s: &Store) -> std::path::PathBuf {
    s.root.join(STATE_DIR).join("applied").join("schema")
}

/// The root `index.md` at git HEAD, if the store is in a work tree with a commit that has it.
fn head_index(s: &Store) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["show", "HEAD:./index.md"])
        .current_dir(&s.root)
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    String::from_utf8(out.stdout).ok()
}

/// A value of `old` read as a value of `new`: the same value when the shape did not change, else its text read by
/// the new type (§12: a type change applies only when every value reads as the new type).
fn convert(old: &Field, new: &Field, v: &Value) -> Option<Value> {
    if old.ty == new.ty && old.list == new.list {
        return Some(v.clone());
    }
    let text = match (v, old.place == Place::Front) {
        (Value::Str(s), false) => s.clone(),
        _ => value::emit_front(&old.ty, v),
    };
    if new.place != Place::Front {
        return match v {
            Value::Str(s) => Some(Value::Str(s.clone())),
            _ => Some(Value::Str(text)),
        };
    }
    value::parse_front(new, &text).ok()
}

fn plan_entity(s: &Store, old_schema: &Schema, oe: &Entity, ne: &Entity, plan: &mut Plan) -> Result<()> {
    let w = fsio::walk(&s.root, oe.file.folder())?;
    let removed: Vec<&Field> = oe
        .fields
        .iter()
        .filter(|f| ne.field(&f.name).is_none() && !ne.fields.iter().any(|n| n.was.as_deref() == Some(&f.name)))
        .collect();
    let renames: Vec<(&str, &str, &str)> = s
        .schema
        .machines
        .iter()
        .filter(|m| m.entity == ne.name)
        .flat_map(|m| m.renames.iter().map(move |(o, n)| (m.field.as_str(), o.as_str(), n.as_str())))
        .collect();
    let _ = old_schema;
    // in a folder that entities share, only this entity's files
    let mut rows: Vec<(String, String)> = w.records.into_iter().filter(|(rel, _)| oe.claims(rel)).collect();
    rows.sort();
    for (rel, key) in rows {
        let p = s.root.join(&rel);
        let text = fs::read_to_string(&p).map_err(|e| Error::io(&p, "read", e))?;
        let old = match record::parse_at(oe, &rel, &text) {
            Ok(f) => f,
            Err(m) => {
                plan.refusals.push(refusal(&ne.name, &key, "", &format!("malformed:{}:{}", m.line, m.rule)));
                continue;
            }
        };
        let mut new = Fields::new();
        let mut ok = true;
        for nf in &ne.fields {
            let src = if oe.field(&nf.name).is_some() {
                Some(nf.name.as_str())
            } else {
                nf.was.as_deref().filter(|w| oe.field(w).is_some())
            };
            let v = src.and_then(|x| old.get(x).map(|v| (oe.field(x), v)));
            if nf.drop {
                continue;
            }
            match v {
                Some((Some(of), v)) => match convert(of, nf, v) {
                    Some(mut v) => {
                        for (field, from, to) in &renames {
                            if *field == nf.name && v == Value::Str((*from).into()) {
                                v = Value::Str((*to).into());
                            }
                        }
                        new.insert(nf.name.clone(), v);
                    }
                    None => {
                        plan.refusals.push(refusal(&ne.name, &key, &nf.name, "type"));
                        ok = false;
                    }
                },
                _ => {
                    if let (Some(d), false, false) = (&nf.default, nf.optional, nf.list)
                        && let Ok(v) = value::parse_front(nf, d)
                    {
                        new.insert(nf.name.clone(), v);
                    }
                }
            }
        }
        for rf in &removed {
            if old.contains_key(&rf.name) {
                plan.refusals.push(refusal(&ne.name, &key, &rf.name, "field_removed"));
                ok = false;
            }
        }
        for (field, rule) in value::validate(&s.schema, ne, &new) {
            plan.refusals.push(refusal(&ne.name, &key, &field, rule));
            ok = false;
        }
        if !ok {
            continue;
        }
        let Some(to) = ne.path_for(&key, &new) else {
            plan.refusals.push(refusal(&ne.name, &key, "", "key_template"));
            continue;
        };
        let new_text = s.emit(ne, &to, &new)?;
        if to != rel {
            let linked = ne.fields.iter().any(|f| {
                matches!(f.place, Place::Section(_) | Place::Body)
                    && matches!(new.get(&f.name), Some(Value::Str(t)) if !record::relative_links(t).is_empty())
            });
            if linked {
                plan.refusals.push(refusal(&ne.name, &key, "", "relative_link"));
                continue;
            }
        }
        if to != rel || new_text != text {
            plan.steps.push(Step { from: rel, to, text: new_text });
        }
    }
    Ok(())
}

fn read_plan(s: &Store) -> Result<Option<(Vec<Step>, String)>> {
    let p = s.plan_path();
    let text = match fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::io(&p, "read", e)),
    };
    let bad =
        || Error::Malformed { path: format!("{STATE_DIR}/{}", crate::store::PLAN), line: 1, col: 1, rule: "plan" };
    let j: Json = serde_json::from_str(&text).map_err(|_| bad())?;
    let steps = j["steps"]
        .as_array()
        .ok_or_else(bad)?
        .iter()
        .map(|x| {
            Some(Step {
                from: x["from"].as_str()?.into(),
                to: x["to"].as_str()?.into(),
                text: x["text"].as_str()?.into(),
            })
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(bad)?;
    Ok(Some((steps, j["schema"].as_str().ok_or_else(bad)?.to_string())))
}

impl Store {
    /// The plan of `migrate`, without running it.
    pub fn migrate_plan(&self) -> Result<Plan> {
        if let Some((steps, _)) = read_plan(self)? {
            return Ok(Plan { base: Base::Resume, steps, refusals: Vec::new() });
        }
        let (old_text, base) = match fs::read_to_string(applied_path(self)) {
            Ok(t) => (Some(t), Base::Applied),
            Err(_) => match head_index(self) {
                Some(t) => (Some(t), Base::Head),
                None => (None, Base::None),
            },
        };
        let mut plan = Plan { base, steps: Vec::new(), refusals: Vec::new() };
        let old = match old_text.as_deref().map(Schema::from_index) {
            Some(Ok(s)) => s,
            // an earlier schema that does not read is no base: the records are checked against the current one
            Some(Err(_)) | None => {
                plan.base = Base::None;
                self.schema.clone()
            }
        };
        for oe in &old.entities {
            if self.schema.entity(&oe.name).is_none() && !fsio::walk(&self.root, oe.file.folder())?.records.is_empty() {
                plan.refusals.push(refusal(&oe.name, "", "", "entity_removed"));
            }
        }
        for ne in &self.schema.entities {
            let oe = old.entity(&ne.name).unwrap_or(ne);
            plan_entity(self, &old, oe, ne, &mut plan)?;
        }
        Ok(plan)
    }

    /// Run `migrate` (§12): refuse while a record cannot follow; else write the plan file, apply each step, record
    /// the schema as applied, and remove the plan file. An unfinished plan is resumed.
    pub fn migrate(&self) -> Result<Plan> {
        self.migrate_until(None)
    }

    /// `migrate` that stops after `stop` steps, leaving the plan file as a crash would. For tests of resumption.
    #[doc(hidden)]
    pub fn migrate_until(&self, stop: Option<usize>) -> Result<Plan> {
        let _lock = Lock::acquire(&self.root)?;
        fsio::clean_tmp(&self.root)?;
        let plan_path = self.plan_path();
        let (steps, schema_text, plan) = match read_plan(self)? {
            Some((steps, schema)) => (steps.clone(), schema, Plan { base: Base::Resume, steps, refusals: Vec::new() }),
            None => {
                let plan = self.migrate_plan()?;
                if !plan.refusals.is_empty() {
                    return Err(Error::Migrate { refusals: plan.refusals });
                }
                let j = json!({
                    "schema": self.schema_text,
                    "steps": plan.steps.iter().map(|s| json!({ "from": s.from, "to": s.to, "text": s.text })).collect::<Vec<_>>(),
                });
                fsio::replace(&self.root, &plan_path, j.to_string().as_bytes())?;
                (plan.steps.clone(), self.schema_text.clone(), plan)
            }
        };
        for (i, step) in steps.iter().enumerate() {
            if stop == Some(i) {
                return Ok(plan);
            }
            let to = self.root.join(&step.to);
            // each step is idempotent: the new file is written unless it already holds the text, then the old one
            // is removed if it is still there
            if fs::read_to_string(&to).ok().as_deref() != Some(step.text.as_str()) {
                fsio::replace(&self.root, &to, step.text.as_bytes())?;
            }
            if step.from != step.to {
                let from = self.root.join(&step.from);
                if from.exists() {
                    // a move may empty the old collection folder too: remove empty folders up to the root
                    fsio::remove(&from, &self.root)?;
                }
            }
        }
        fsio::replace(&self.root, &applied_path(self), schema_text.as_bytes())?;
        fs::remove_file(&plan_path).map_err(|e| Error::io(&plan_path, "remove", e))?;
        Ok(plan)
    }
}
