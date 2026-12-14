//! `check` (design §8, §4.5): read the whole store and report every problem; change nothing (K6).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value as Json, json};

use crate::doc;
use crate::error::Result;
use crate::key;
use crate::record;
use crate::schema::{Place, Type, split_inside};
use crate::store::Store;
use crate::value::{self, Value};

/// GitHub's recommended largest number of entries in one directory (Repository limits).
pub const FOLDER_WIDTH: usize = 3000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub code: &'static str,
    pub path: String,
    /// The field, the rule, the target: what the code needs to be understood.
    pub detail: BTreeMap<&'static str, String>,
}

/// How the states were compared with git HEAD (§4.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Head {
    Compared,
    /// The store is not in a git work tree: no comparison was made.
    NotGit,
    /// The work tree has no commit yet.
    NoHead,
    /// The schema has no state diagram: nothing to compare.
    NoMachine,
}

impl Head {
    pub fn code(self) -> &'static str {
        match self {
            Head::Compared => "compared",
            Head::NotGit => "not_git",
            Head::NoHead => "no_head",
            Head::NoMachine => "no_machine",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Report {
    pub records: usize,
    pub problems: Vec<Problem>,
    pub head: Head,
}

impl Report {
    pub fn to_json(&self) -> Json {
        json!({
            "records": self.records,
            "head": self.head.code(),
            "problems": self.problems.iter().map(|p| {
                let mut o = serde_json::Map::new();
                o.insert("code".into(), p.code.into());
                o.insert("path".into(), p.path.clone().into());
                for (k, v) in &p.detail {
                    o.insert((*k).into(), v.clone().into());
                }
                Json::Object(o)
            }).collect::<Vec<_>>(),
        })
    }
}

fn problem(code: &'static str, path: &str, detail: &[(&'static str, String)]) -> Problem {
    Problem { code, path: path.to_string(), detail: detail.iter().cloned().collect() }
}

/// The files of `paths` at git HEAD, relative to the store root: `Ok(None)` when the store is not in a work tree
/// or has no HEAD. One `git cat-file --batch` reads them all; its output ends when its input does.
fn head_texts(root: &Path, paths: &[String]) -> std::result::Result<HashMap<String, String>, Head> {
    let prefix = Command::new("git")
        .args(["rev-parse", "--show-prefix"])
        .current_dir(root)
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .ok_or(Head::NotGit)?;
    let prefix = String::from_utf8_lossy(&prefix.stdout).trim().to_string();
    let has_head = Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", "HEAD"])
        .current_dir(root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !has_head {
        return Err(Head::NoHead);
    }
    let mut child = Command::new("git")
        .args(["cat-file", "--batch"])
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Head::NotGit)?;
    let mut stdin = child.stdin.take().ok_or(Head::NotGit)?;
    let input: String = paths.iter().map(|p| format!("HEAD:{prefix}{p}\n")).collect();
    // write from another thread: git answers while it reads, and a full pipe would stop both sides
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    let mut out = Vec::new();
    child.stdout.take().ok_or(Head::NotGit)?.read_to_end(&mut out).map_err(|_| Head::NotGit)?;
    let _ = writer.join();
    let _ = child.wait();
    let mut texts = HashMap::new();
    let mut pos = 0;
    for p in paths {
        let Some(nl) = out[pos..].iter().position(|&c| c == b'\n') else { break };
        let header = String::from_utf8_lossy(&out[pos..pos + nl]).to_string();
        pos += nl + 1;
        let parts: Vec<&str> = header.split(' ').collect();
        if let [_, "blob", size] = parts.as_slice()
            && let Ok(n) = size.parse::<usize>()
        {
            let end = (pos + n).min(out.len());
            texts.insert(p.clone(), String::from_utf8_lossy(&out[pos..end]).into_owned());
            pos = end + 1;
        }
    }
    Ok(texts)
}

impl Store {
    /// Report every problem of the store (§8). Nothing is changed.
    pub fn check(&self) -> Result<Report> {
        self.not_migrating()?;
        self.caught_up()?;
        let mut problems = Vec::new();
        let mut records = 0;
        // every key of every entity, for references
        let mut keys: HashMap<&str, HashMap<String, ()>> = HashMap::new();
        let mut indexes = Vec::new();
        for e in &self.schema.entities {
            let ix = self.index(e)?;
            keys.insert(e.name.as_str(), ix.entries.keys().map(|k| (k.clone(), ())).collect());
            indexes.push((e, ix));
        }
        let mut machine_records: Vec<(String, &str, &str, String)> = Vec::new(); // (path, entity, field, state)
        for (e, ix) in &indexes {
            records += ix.entries.len();
            for s in &ix.symlinks {
                problems.push(problem("symlink", s, &[]));
            }
            for (k, p) in &ix.duplicates {
                problems.push(problem("duplicate_key", p, &[("key", k.clone())]));
            }
            let mut lower: HashMap<String, &str> = HashMap::new();
            let mut folders: HashMap<&str, usize> = HashMap::new();
            let mut held: HashMap<(&str, String), &str> = HashMap::new();
            // every file is read, parsed, written back and validated on several threads; the problems are then
            // reported in key order, as one thread would
            let entries: Vec<(&String, &crate::index::Entry)> = ix.entries.iter().collect();
            let read = crate::fsio::par_map(&entries, |(_, entry)| {
                let text = self.record_text(e, &entry.path).ok()??;
                Some(record::parse_at(e, &entry.path, &text).map(|fields| {
                    let standard = self.emit(e, &entry.path, &fields).is_ok_and(|t| t == text);
                    let invalid = value::validate(&self.schema, e, &fields);
                    (fields, standard, invalid)
                }))
            });
            for ((k, entry), read) in entries.into_iter().zip(read) {
                let path = entry.path.as_str();
                if !e.is_inside() {
                    *folders.entry(path.rsplit_once('/').map_or("", |x| x.0)).or_default() += 1;
                }
                if let Err(rule) = key::check(e.key_kind, k) {
                    problems.push(problem("key", path, &[("rule", rule.into())]));
                }
                if let Some(other) = lower.insert(crate::key::fold(k), path) {
                    problems.push(problem("key_case", path, &[("other", other.into())]));
                }
                if ix.lookup.misplaced.contains(k) {
                    let want = entry.front.as_ref().ok().and_then(|f| e.path_for(k, f)).unwrap_or_default();
                    problems.push(problem("misplaced", path, &[("expected", want)]));
                }
                let (fields, standard, invalid) = match read {
                    None => {
                        problems.push(problem("malformed", path, &[("rule", "utf8".into())]));
                        continue;
                    }
                    Some(Ok(x)) => x,
                    Some(Err(m)) => {
                        problems.push(problem(
                            "malformed",
                            path,
                            &[("line", m.line.to_string()), ("col", m.col.to_string()), ("rule", m.rule.into())],
                        ));
                        continue;
                    }
                };
                if !standard {
                    problems.push(problem("not_standard_form", path, &[]));
                }
                for (field, rule) in invalid {
                    problems.push(problem("invalid", path, &[("field", field), ("rule", rule.into())]));
                }
                for f in &e.fields {
                    if let (Place::Section(_) | Place::Body, Some(Value::Str(t))) = (&f.place, fields.get(&f.name)) {
                        for link in record::relative_links(t) {
                            problems.push(problem("relative_link", path, &[("field", f.name.clone()), ("link", link)]));
                        }
                    }
                    let vals: Vec<&Value> = match fields.get(&f.name) {
                        Some(Value::List(v)) => v.iter().collect(),
                        Some(v) => vec![v],
                        None => vec![],
                    };
                    if let Type::Ref(target) = &f.ty {
                        for v in &vals {
                            let Value::Str(t) = v else { continue };
                            if !keys.get(target.as_str()).is_some_and(|m| m.contains_key(t)) {
                                problems.push(problem(
                                    "dangling",
                                    path,
                                    &[("field", f.name.clone()), ("target", t.clone())],
                                ));
                            }
                        }
                    }
                    if f.unique && f.place == Place::Front {
                        for v in &vals {
                            let v = value::emit_front(&f.ty, v);
                            if let Some(other) = held.insert((f.name.as_str(), v.clone()), path) {
                                problems.push(problem(
                                    "unique",
                                    path,
                                    &[("field", f.name.clone()), ("value", v), ("other", other.into())],
                                ));
                            }
                        }
                    }
                }
                for m in self.schema.machines.iter().filter(|m| m.entity == e.name) {
                    if let Some(Value::Str(s)) = fields.get(&m.field) {
                        machine_records.push((path.to_string(), e.name.as_str(), m.field.as_str(), s.clone()));
                    }
                }
            }
            for (dir, n) in folders {
                if n > FOLDER_WIDTH {
                    problems.push(problem("folder_width", dir, &[("entries", n.to_string())]));
                }
            }
        }
        self.check_docs(&mut problems)?;
        let head = if self.schema.machines.is_empty() {
            Head::NoMachine
        } else {
            // the records of a document are in one file
            let mut paths: Vec<String> = machine_records.iter().map(|r| split_inside(&r.0).0.to_string()).collect();
            paths.sort();
            paths.dedup();
            match head_texts(&self.root, &paths) {
                Err(h) => h,
                Ok(texts) => {
                    for (path, entity, field, now) in &machine_records {
                        let (file, key) = split_inside(path);
                        let Some(old_text) = texts.get(file) else { continue }; // new since HEAD: not compared
                        let Some(e) = self.schema.entity(entity) else { continue };
                        let old_text = match (e.titles().is_empty(), e.file.section_at(), key) {
                            (true, ..) => old_text.clone(),
                            (_, Some(at), Some(k)) => {
                                let Some(t) = doc::split(e.titles(), old_text).row(at, k).map(str::to_string) else {
                                    continue;
                                };
                                t
                            }
                            _ => doc::split(e.titles(), old_text).own,
                        };
                        let Ok(old) = record::parse_at(e, path, &old_text) else { continue };
                        let Some(Value::Str(was)) = old.get(*field) else { continue };
                        let Some(m) = self.schema.machine(entity, field) else { continue };
                        if was != now && !m.reachable(was).contains(now) {
                            problems.push(problem(
                                "unreachable_state",
                                path,
                                &[("field", (*field).to_string()), ("head", was.clone()), ("now", now.clone())],
                            ));
                        }
                    }
                    Head::Compared
                }
            }
        };
        Ok(Report { records, problems, head })
    }

    /// The files that hold records of other entities, as files (§6.1): text before the first record of a section,
    /// parts out of the standard order or spacing, and, beside an owner, a section the schema does not declare.
    fn check_docs(&self, problems: &mut Vec<Problem>) -> Result<()> {
        let mut seen: HashSet<String> = HashSet::new();
        for e in self.schema.entities.iter().filter(|e| e.is_inside()) {
            let beside = e.file.inside.as_ref().is_some_and(|i| i.beside.is_some());
            let mut w = crate::fsio::walk(&self.root, e.file.folder())?;
            w.records.sort();
            for (rel, _) in w.records {
                let Some(owner) = e.file.owner_of_doc(&rel) else { continue };
                if !seen.insert(rel.clone()) {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(self.root.join(&rel)) else {
                    if beside {
                        problems.push(problem("malformed", &rel, &[("rule", "utf8".into())]));
                    }
                    continue;
                };
                let d = doc::split(e.titles(), &text);
                for ((title, _), s) in e.titles().iter().zip(&d.sections) {
                    if !s.stray.is_empty() {
                        problems.push(problem(
                            "malformed",
                            &rel,
                            &[("section", title.clone()), ("rule", "text_before_record".into())],
                        ));
                    }
                }
                if beside {
                    if e.file.doc_path(&owner).as_deref() != Some(rel.as_str()) {
                        let want = e.file.doc_path(&owner).unwrap_or_default();
                        problems.push(problem("misplaced", &rel, &[("expected", want)]));
                    }
                    if d.own.lines().any(|l| l.starts_with("## ")) {
                        problems.push(problem("malformed", &rel, &[("rule", "undeclared_section".into())]));
                    }
                }
                if doc::join(e.titles(), &d) != text {
                    problems.push(problem("not_standard_form", &rel, &[]));
                }
            }
        }
        Ok(())
    }
}
