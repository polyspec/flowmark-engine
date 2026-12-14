//! `migrate` (design §12): compare the last applied schema with the current one, plan the change of every record,
//! refuse the plan while any record cannot follow, and run it through a plan file so that a crash resumes.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;

use serde_json::{Value as Json, json};

use crate::doc;
use crate::error::{Error, Refusal, Result};
use crate::fsio::{self, Lock, STATE_DIR};
use crate::record;
use crate::schema::{Entity, Field, Place, Schema, Type, split_inside};
use crate::store::Store;
use crate::value::{self, Fields, Value};

/// One file's change: write `text` at `to`, then remove `from` when it is another path. With no `to`, only remove.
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

fn plan_entity(s: &Store, was: &Schema, oe: &Entity, ne: &Entity, plan: &mut Plan) -> Result<()> {
    let w = fsio::walk(&s.root, oe.file.folder())?;
    // in a folder that entities share, only this entity's files
    let mut rows: Vec<(String, String)> = w.records.into_iter().filter(|(rel, _)| oe.claims(rel)).collect();
    rows.sort();
    for (rel, key) in rows {
        let p = s.root.join(&rel);
        let text = fs::read_to_string(&p).map_err(|e| Error::io(&p, "read", e))?;
        let old = match record::parse_at(oe, &rel, &text) {
            Ok(f) => f,
            // one that does not read and need not move stays as it is, `check`'s to report
            Err(_) if plan.base != Base::None && oe.file.raw == ne.file.raw => continue,
            Err(m) => {
                plan.refusals.push(refusal(&ne.name, &key, "", &format!("malformed:{}:{}", m.line, m.rule)));
                continue;
            }
        };
        let Some(new) = follow(s, was, oe, ne, &key, &old, plan) else { continue };
        let Some(to) = ne.path_for(&key, &new) else {
            plan.refusals.push(refusal(&ne.name, &key, "", "key_template"));
            continue;
        };
        let new_text = s.emit(ne, &to, &new)?;
        if to != rel && has_relative_links(ne, &new) {
            plan.refusals.push(refusal(&ne.name, &key, "", "relative_link"));
            continue;
        }
        if to != rel || new_text != text {
            plan.steps.push(Step { from: rel, to, text: new_text });
        }
    }
    Ok(())
}

/// The fields of a record of `oe` as a record of `ne` (§12), or the plan's refusals say why it cannot follow.
fn follow(
    s: &Store,
    was: &Schema,
    oe: &Entity,
    ne: &Entity,
    key: &str,
    old: &Fields,
    plan: &mut Plan,
) -> Option<Fields> {
    let renames: Vec<(&str, &str, &str)> = s
        .schema
        .machines
        .iter()
        .filter(|m| m.entity == ne.name)
        .flat_map(|m| m.renames.iter().map(move |(o, n)| (m.field.as_str(), o.as_str(), n.as_str())))
        .collect();
    let removed = oe
        .fields
        .iter()
        .filter(|f| ne.field(&f.name).is_none() && !ne.fields.iter().any(|n| n.was.as_deref() == Some(&f.name)));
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
                    plan.refusals.push(refusal(&ne.name, key, &nf.name, "type"));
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
    for rf in removed {
        if old.contains_key(&rf.name) {
            plan.refusals.push(refusal(&ne.name, key, &rf.name, "field_removed"));
            ok = false;
        }
    }
    // what the record breaks already is `check`'s to report: the change does not bring it
    let had = if plan.base == Base::None { Vec::new() } else { value::validate(was, oe, old) };
    for (field, rule) in value::validate(&s.schema, ne, &new) {
        let from = ne.field(&field).and_then(|f| f.was.clone()).unwrap_or_else(|| field.clone());
        if had.iter().any(|(f, r)| (*f == field || *f == from) && *r == rule) {
            continue;
        }
        plan.refusals.push(refusal(&ne.name, key, &field, rule));
        ok = false;
    }
    ok.then_some(new)
}

fn has_relative_links(e: &Entity, f: &Fields) -> bool {
    e.fields.iter().any(|x| {
        matches!(x.place, Place::Section(_) | Place::Body)
            && matches!(f.get(&x.name), Some(Value::Str(t)) if !record::relative_links(t).is_empty())
    })
}

/// The records of `e` on the disk: each with its path, key and text. A document is cut once for each section.
fn records(s: &Store, e: &Entity) -> Result<Vec<(String, String, String)>> {
    let mut files = fsio::walk(&s.root, e.file.folder())?.records;
    files.sort();
    let mut out = Vec::new();
    for (rel, key) in files {
        let ours = if e.is_inside() { e.file.owner_of_doc(&rel).is_some() } else { e.claims(&rel) };
        if !ours {
            continue;
        }
        let p = s.root.join(&rel);
        let text = fs::read_to_string(&p).map_err(|err| Error::io(&p, "read", err))?;
        match e.file.section_at() {
            Some(at) => {
                let mut d = doc::split(e.titles(), &text);
                out.extend(
                    std::mem::take(&mut d.sections[at].rows).into_iter().map(|(k, t)| (format!("{rel}#{k}"), k, t)),
                );
            }
            None if e.holds.is_empty() => out.push((rel, key, text)),
            None => out.push((rel, key, doc::split(&e.holds, &text).own)),
        }
    }
    Ok(out)
}

/// The record of the file `rel` when it is written by the new schema already: an owner whose document holds sections
/// the old schema does not know.
fn as_new(s: &Store, ne: &Entity, rel: &str, there: bool) -> Result<Option<Fields>> {
    if there || ne.is_inside() || !ne.claims(rel) {
        return Ok(None);
    }
    let text = s.file_text(rel)?.unwrap_or_default();
    let own = if ne.holds.is_empty() { text } else { doc::split(&ne.holds, &text).own };
    Ok(record::parse_at(ne, rel, &own).ok())
}

/// The plan when either schema keeps records inside documents (§4.4): every file is made whole from the records it
/// will hold, all are written, and then the files that hold nothing any more are removed. A crash between leaves the
/// steps to run again.
fn plan_documents(s: &Store, old: &Schema, plan: &mut Plan) -> Result<()> {
    let mut before: BTreeSet<String> = BTreeSet::new();
    let mut moved: Vec<(&Entity, String, String, Fields)> = Vec::new();
    let mut place: HashMap<(&str, String), String> = HashMap::new();
    let mut seen: HashMap<(&str, String), Fields> = HashMap::new();
    // what does not read and need not move: kept as it is, `check`'s to report
    let mut left: Vec<(&Entity, String, String, String)> = Vec::new();
    for ne in &s.schema.entities {
        let oe = old.entity(&ne.name).unwrap_or(ne);
        // Each record is taken from where it is. What another program moved and committed is in the new place
        // already, beside what is this machine's alone, still in the old one (§12.1).
        for (e, there) in [(oe, false), (ne, true)] {
            if there && oe.file.raw == ne.file.raw {
                continue;
            }
            for (rel, key, text) in records(s, e)? {
                if there && !e.is_inside() && old.entities.iter().any(|o| !o.is_inside() && o.claims(&rel)) {
                    continue;
                }
                before.insert(split_inside(&rel).0.to_string());
                let mut is_new = there;
                let fields = match record::parse_at(e, &rel, &text) {
                    Ok(f) => f,
                    Err(m) => match as_new(s, ne, &rel, there)? {
                        Some(f) => {
                            is_new = true;
                            f
                        }
                        None if plan.base != Base::None && oe.file.raw == ne.file.raw => {
                            left.push((ne, rel, key, text));
                            continue;
                        }
                        None => {
                            let rule = format!("malformed:{}:{}", m.line, m.rule);
                            plan.refusals.push(refusal(&ne.name, &key, "", &rule));
                            continue;
                        }
                    },
                };
                let new = if is_new { Some(fields) } else { follow(s, old, oe, ne, &key, &fields, plan) };
                let Some(new) = new else { continue };
                let Some(to) = ne.path_for(&key, &new) else {
                    plan.refusals.push(refusal(&ne.name, &key, "", "key_template"));
                    continue;
                };
                let folder = |p: &str| split_inside(p).0.rsplit_once('/').map(|x| x.0.to_string());
                if folder(&to) != folder(&rel) && has_relative_links(ne, &new) {
                    plan.refusals.push(refusal(&ne.name, &key, "", "relative_link"));
                    continue;
                }
                let id = (ne.name.as_str(), key.clone());
                if let Some(had) = seen.get(&id) {
                    // the same record in both places is one; two that differ are the person's to choose between
                    if !(there && *had == new) {
                        plan.refusals.push(refusal(&ne.name, &key, "", &format!("duplicate_key:{}", place[&id])));
                    }
                    continue;
                }
                place.insert(id.clone(), to.clone());
                seen.insert(id, new.clone());
                moved.push((ne, key, to, new));
            }
            // text in a document that is no record's, or a person's beside an owner, has no place to go
            if let Some(at) = e.file.section_at() {
                let beside = e.file.inside.as_ref().is_some_and(|i| i.beside.is_some());
                for (rel, _) in fsio::walk(&s.root, e.file.folder())?.records {
                    let Some(owner) = e.file.owner_of_doc(&rel) else { continue };
                    let d = doc::split(e.titles(), &s.file_text(&rel)?.unwrap_or_default());
                    if !d.sections[at].stray.is_empty() || (beside && s.beside_own(e, &rel, &d.own).is_none()) {
                        plan.refusals.push(refusal(&ne.name, &owner, "", "text_before_record"));
                    }
                }
            }
        }
    }
    let mut after: BTreeMap<String, (&Entity, doc::Doc)> = BTreeMap::new();
    for (e, key, to, fields) in &moved {
        let text = record::emit_with(e, to, fields, &|f, k| match &f.ty {
            Type::Ref(t) => {
                place.get(&(t.as_str(), k.to_string())).cloned().or_else(|| f.target_file.as_ref()?.path_of(k))
            }
            _ => None,
        });
        let stands = record::parse_at(e, to, &text).is_ok_and(|b| b == *fields);
        if let Some(field) = if stands { s.swallows(e, key, fields, &text) } else { Some(String::new()) } {
            plan.refusals.push(refusal(&e.name, key, &field, "not_representable"));
            continue;
        }
        let (file, _) = split_inside(to);
        let (_, d) = after.entry(file.to_string()).or_insert_with(|| {
            let sections = vec![doc::Section::default(); e.titles().len()];
            (e, doc::Doc { own: String::new(), sections })
        });
        match e.file.section_at() {
            Some(at) => {
                d.put(at, key, &text);
                if let Some(own) = s.beside_own(e, file, &d.own) {
                    d.own = own;
                }
            }
            None => d.own = text,
        }
    }
    let mut kept: BTreeSet<String> = BTreeSet::new();
    for (e, rel, key, text) in left {
        let (file, _) = split_inside(&rel);
        kept.insert(file.to_string());
        let (_, d) = after.entry(file.to_string()).or_insert_with(|| {
            (e, doc::Doc { own: String::new(), sections: vec![doc::Section::default(); e.titles().len()] })
        });
        match e.file.section_at() {
            Some(at) => {
                d.put(at, &key, &text);
                if let Some(own) = s.beside_own(e, file, &d.own) {
                    d.own = own;
                }
            }
            None => d.own = text,
        }
    }
    for (file, (e, d)) in &after {
        let text = doc::join(e.titles(), d);
        // one that does not read must not take in the records that come to stand beside it
        if kept.contains(file) && doc::split(e.titles(), &text) != *d {
            let key = file.rsplit('/').next().unwrap_or(file).trim_end_matches(".md");
            plan.refusals.push(refusal(&e.name, key, "", "malformed"));
            continue;
        }
        // a file whose name is spelt in NFD takes the key's form (§5)
        let from = before.iter().find(|f| *f != file && *crate::key::nfc(f) == *file).unwrap_or(file).clone();
        if from != *file || s.file_text(file)?.as_deref() != Some(text.as_str()) {
            plan.steps.push(Step { from, to: file.clone(), text });
        }
    }
    for file in before.into_iter().filter(|f| !after.contains_key(&*crate::key::nfc(f))) {
        plan.steps.push(Step { from: file, to: String::new(), text: String::new() });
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
        self.plan_from(None)
    }

    /// `from`: the schema the records are of when none was applied.
    fn plan_from(&self, from: Option<&str>) -> Result<Plan> {
        if let Some((steps, _)) = read_plan(self)? {
            return Ok(Plan { base: Base::Resume, steps, refusals: Vec::new() });
        }
        let (old_text, base) = match fs::read_to_string(applied_path(self)) {
            Ok(t) => (Some(t), Base::Applied),
            Err(_) => match from.map(str::to_string).or_else(|| head_index(self)) {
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
            let left = || -> Result<bool> {
                if oe.is_inside() {
                    return Ok(!records(self, oe)?.is_empty());
                }
                Ok(!fsio::walk(&self.root, oe.file.folder())?.records.is_empty())
            };
            if self.schema.entity(&oe.name).is_none() && left()? {
                plan.refusals.push(refusal(&oe.name, "", "", "entity_removed"));
            }
        }
        if old.entities.iter().chain(&self.schema.entities).any(Entity::is_inside) {
            plan_documents(self, &old, &mut plan)?;
            return Ok(plan);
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
        self.migrate_held(None, stop)
    }

    /// Give the store at `root` the schema `text` of a host (§12.1), moving its records to it. A schema with a
    /// version is the host's word on what the records are to be: the same one changes nothing, a higher one is
    /// applied, and a lower one is refused, with nothing written. A schema without one only makes new stores.
    /// Whether anything was changed.
    pub fn adopt(root: &std::path::Path, text: &str) -> Result<bool> {
        let given = Store::with_schema(root, text.to_string())?;
        let _lock = Lock::acquire(&given.root)?;
        let index = given.root.join("index.md");
        let now = fs::read_to_string(&index).map_err(|e| Error::io(&index, "read", e))?;
        let applied = fs::read_to_string(applied_path(&given)).ok();
        let plan = read_plan(&given)?.map(|(_, schema)| schema);
        let version = |t: &str| Schema::from_index(t).map_or(0, |s| s.version);
        // what the records are, or are being moved to
        let store = [Some(now.as_str()), applied.as_deref(), plan.as_deref()].into_iter().flatten().map(version).max();
        let store = store.unwrap_or(0);
        if given.schema.version < store {
            return Err(Error::Version { rule: "older", schema: given.schema.version, store });
        }
        if given.schema.version == 0 {
            return Ok(false);
        }
        if plan.is_some() {
            given.migrate_held(None, None)?;
        } else if now == text && applied.as_deref() == Some(text) {
            return Ok(false);
        }
        given.migrate_held(Some(&now), None)?;
        Ok(true)
    }

    /// `migrate` under the lock.
    fn migrate_held(&self, from: Option<&str>, stop: Option<usize>) -> Result<Plan> {
        fsio::clean_tmp(&self.root)?;
        let plan_path = self.plan_path();
        let (steps, schema_text, plan) = match read_plan(self)? {
            Some((steps, schema)) => (steps.clone(), schema, Plan { base: Base::Resume, steps, refusals: Vec::new() }),
            None => {
                let plan = self.plan_from(from)?;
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
            if step.to.is_empty() {
                let from = self.root.join(&step.from);
                if from.exists() {
                    fsio::remove(&from, &self.root)?;
                }
                continue;
            }
            let to = self.root.join(&step.to);
            // each step is idempotent: the new file is written unless it already holds the text, then the old one
            // is removed if it is still there
            if fs::read_to_string(&to).ok().as_deref() != Some(step.text.as_str()) {
                fsio::replace(&self.root, &to, step.text.as_bytes())?;
            }
            if step.from != step.to {
                let from = self.root.join(&step.from);
                // (a file system that takes two spellings of a name for one has the new file there)
                let same = file_id::get_file_id(&from).ok().is_some_and(|f| file_id::get_file_id(&to).ok() == Some(f));
                if from.exists() && !same {
                    // a move may empty the old collection folder too: remove empty folders up to the root
                    fsio::remove(&from, &self.root)?;
                }
            }
        }
        let index = self.root.join("index.md");
        if fs::read_to_string(&index).ok().as_deref() != Some(schema_text.as_str()) {
            fsio::replace(&self.root, &index, schema_text.as_bytes())?;
        }
        fsio::replace(&self.root, &applied_path(self), schema_text.as_bytes())?;
        fs::remove_file(&plan_path).map_err(|e| Error::io(&plan_path, "remove", e))?;
        Ok(plan)
    }
}
