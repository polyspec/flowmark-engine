//! The operations (design §8): insert, get, update, delete, list, next. Each write changes one file (K2) under
//! the store's write lock (§9); reads take no lock.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use crate::doc;
use crate::error::{Error, Referrer, Result};
use crate::fsio::{self, Lock, STATE_DIR};
use crate::index::{self, Cache, EntityIndex, Entry};
use crate::key;
use crate::record;
use crate::schema::{Entity, KeyKind, Part, Place, Schema, Type, split_inside};
use crate::value::{self, Fields, Value};

/// How often an operation is run again because a document it read was changed meanwhile by an editor (§9).
const REDO: u32 = 50;

pub const PLAN: &str = "migrate.json";

/// The file at the store root that lists the problems the engine could not settle (`write_problems`).
pub const PROBLEMS: &str = "PROBLEMS.md";

/// `text` with its Links section (from its `## Links` line to the end) taken from `standard`, the record's standard
/// form; `None` when either has no Links section, or `text` has CR line ends, which a section in LF would mix.
fn with_links(text: &str, standard: &str) -> Option<String> {
    let start = |t: &str| {
        let head = format!("## {}\n", record::LINKS);
        if t.starts_with(&head) { Some(0) } else { t.find(&format!("\n{head}")).map(|i| i + 1) }
    };
    if text.contains('\r') {
        return None;
    }
    let (a, b) = (start(text)?, start(standard)?);
    Some(format!("{}{}", &text[..a], &standard[b..]))
}

/// A reference of a record (`Store::links`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub field: String,
    pub entity: String,
    pub key: String,
    /// Whether a record holds the key now; a link to none is dangling.
    pub exists: bool,
}

/// A link that `settle_links` wrote again: the record, its reference field, the old and the new key of the target,
/// and how the rename was known (`"id"` or `"hash"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relink {
    pub entity: String,
    pub key: String,
    pub field: String,
    pub from: String,
    pub to: String,
    pub by: &'static str,
}

/// An opened store: its root, and the schema read from the root's `index.md`.
pub struct Store {
    pub(crate) root: PathBuf,
    pub schema: Schema,
    pub(crate) schema_text: String,
    pub(crate) cache: Option<Arc<Cache>>,
    /// A store without a watch, during a write: the index of each entity, read at its first check, so that every
    /// check of one write sees one moment. Engine writers wait for the lock; a hand edit after that moment is as
    /// late for the write as one after its last check.
    held: Mutex<Option<HashMap<String, EntityIndex>>>,
    /// A store for one request (`open_request`): its reads catch up once, then again after each of its writes.
    once: bool,
    /// A store for one request has caught up since its last write.
    synced: AtomicBool,
    /// During `apply`: each file the operations so far have written, with its text, or `None` when they removed it.
    /// Nothing of it is on the disk, and every read and check of the operations after sees it.
    staged: Mutex<Option<BTreeMap<String, Option<String>>>>,
    /// Each document an operation read, as it first read it, while it holds the write lock: what it writes is made of
    /// that, so a document that is another by then is not written over (§9).
    read: Mutex<Option<HashMap<String, Option<String>>>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub key: String,
    pub fields: Fields,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Changed,
    /// The stored record already had the patch's values: nothing was written (§4.5, retry).
    Unchanged,
}

/// A patch or an `expected` set: a field and its value, `None` for "no value".
pub type Patch = BTreeMap<String, Option<Value>>;

#[derive(Debug, Clone, PartialEq)]
pub enum Pred {
    /// The value is one of these.
    In(Vec<Value>),
    /// The list holds this value.
    Contains(Value),
    /// The field has no value.
    Missing,
    /// Within the bounds, both inclusive; a missing bound does not limit.
    Range(Option<Value>, Option<Value>),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Query {
    /// AND of one predicate per field.
    pub filter: Vec<(String, Pred)>,
    /// A frontmatter field and whether descending; `None` is the key, ascending.
    pub order: Option<(String, bool)>,
    pub offset: usize,
    pub limit: usize,
}

/// One record of a page: its fields, or why its file cannot be read (it keeps its place, §8).
#[derive(Debug)]
pub struct Item {
    pub key: String,
    pub record: Result<Fields>,
}

#[derive(Debug)]
pub struct Page {
    pub items: Vec<Item>,
    pub has_more: bool,
}

/// Where a state field can go from a record's current state (§4.5).
#[derive(Debug, Clone, PartialEq)]
pub struct Next {
    pub field: String,
    pub from: Option<String>,
    /// `(state, label, the fields that state requires and the record lacks)`.
    pub to: Vec<(String, Option<String>, Vec<String>)>,
}

fn invalid(key: &str, field: &str, rule: &'static str) -> Error {
    Error::Invalid { key: key.to_string(), field: field.to_string(), rule }
}

fn cmp_value(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Str(x), Value::Str(y)) => x.cmp(y),
        (Value::Int(x), Value::Int(y)) => x.cmp(y),
        (Value::Real(x), Value::Real(y)) => x.total_cmp(y),
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        _ => Ordering::Equal,
    }
}

/// Absent and the empty list are one thing (§4.1).
/// The keys, in key order, of the only records that can pass `filter`, from the index's values: those of the
/// filter's `in` (on a field of one value) or `contains` that names the fewest. Each key still has to pass the
/// whole filter; a value equal to one the filter names has the same JSON, so no record that passes is left out.
///
/// A plan by cost, as a query planner makes one: a candidate costs a lookup in the entries, about twice a step of
/// a pass over them (measured on 50,000 posts: 6.3 ms by the candidates against 3.7 ms by the pass when every
/// record is a candidate), so `None`, a pass over every entry, when the candidates are more than half the entries
/// or no predicate can be looked up.
fn candidates<'a>(ix: &'a EntityIndex, e: &Entity, filter: &[(String, Pred)]) -> Option<Vec<&'a String>> {
    let mut best: Option<(usize, Vec<&'a BTreeSet<String>>)> = None;
    for (name, p) in filter {
        let list = e.field(name).is_some_and(|f| f.list);
        let vals: Vec<&Value> = match p {
            Pred::In(vals) if !list => vals.iter().collect(),
            Pred::Contains(x) if list => vec![x],
            _ => continue,
        };
        let by = ix.lookup.values.get(name);
        let sets: Vec<&'a BTreeSet<String>> =
            vals.iter().filter_map(|v| by.and_then(|m| m.get(&crate::value::to_json(v).to_string()))).collect();
        let n = sets.iter().map(|s| s.len()).sum();
        if best.as_ref().is_none_or(|(b, _)| n < *b) {
            best = Some((n, sets));
        }
    }
    let (n, sets) = best?;
    if n * 2 > ix.entries.len() {
        return None;
    }
    let mut keys: Vec<&'a String> = sets.into_iter().flatten().collect();
    if keys.len() > 1 {
        keys.sort_unstable();
        keys.dedup();
    }
    Some(keys)
}

/// The entries that pass `filter`, in key order: the candidates alone when there are any, else every entry.
fn passing<'a>(
    ix: &'a EntityIndex,
    e: &Entity,
    filter: &'a [(String, Pred)],
) -> Box<dyn DoubleEndedIterator<Item = (&'a String, &'a Entry)> + 'a> {
    let ok = move |x: &Entry| {
        filter.is_empty() || x.front.as_ref().is_ok_and(|f| filter.iter().all(|(n, p)| matches(f.get(n), p)))
    };
    match candidates(ix, e, filter) {
        Some(keys) => {
            Box::new(keys.into_iter().filter_map(move |k| ix.entries.get_key_value(k)).filter(move |(_, x)| ok(x)))
        }
        None => Box::new(ix.entries.iter().filter(move |(_, x)| ok(x))),
    }
}

fn norm(v: Option<&Value>) -> Option<&Value> {
    v.filter(|v| !matches!(v, Value::List(x) if x.is_empty()))
}

impl Store {
    /// Open the store whose root `index.md` holds the schema.
    pub fn open(root: impl AsRef<Path>) -> Result<Store> {
        let root = root.as_ref();
        let root = fs::canonicalize(root).map_err(|e| Error::io(root, "open", e))?;
        let p = root.join("index.md");
        let text = fs::read_to_string(&p).map_err(|e| Error::io(&p, "read", e))?;
        Store::with_schema(&root, text)
    }

    /// The store at `root` read by the schema `text`, whatever its `index.md` holds.
    pub(crate) fn with_schema(root: &Path, text: String) -> Result<Store> {
        let root = fs::canonicalize(root).map_err(|e| Error::io(root, "open", e))?;
        let schema = Schema::from_index(&text).map_err(|e| Error::Schema {
            path: "index.md".into(),
            line: e.line,
            col: e.col,
            rule: e.rule.code(),
            subject: e.subject,
        })?;
        Ok(Store {
            root,
            schema,
            schema_text: text,
            cache: None,
            held: Mutex::new(None),
            once: false,
            synced: AtomicBool::new(false),
            staged: Mutex::new(None),
            read: Mutex::new(None),
        })
    }

    /// Open the store with the in-memory index of a watch (§10). Each read catches up first (`Cache::sync`), so
    /// it sees every change made before it, by hand too, however long the store value lives.
    pub fn open_watched(root: impl AsRef<Path>, cache: Arc<Cache>) -> Result<Store> {
        let mut s = Store::open(root)?;
        s.cache = Some(cache);
        Ok(s)
    }

    /// `open_watched` for one request: its first read catches up and so does the first read after each of its
    /// writes; the reads between do not wait again. Each sees every change made before the request's first read,
    /// and its own writes. A server opens one for each request it answers (§10): a request is one moment's
    /// question, and its reads cost one wait for a notification, not one each.
    pub fn open_request(root: impl AsRef<Path>, cache: Arc<Cache>) -> Result<Store> {
        let mut s = Store::open_watched(root, cache)?;
        s.once = true;
        Ok(s)
    }

    /// The nearest folder at or above `start` whose `index.md` holds an erDiagram block (§8.1).
    pub fn find(start: impl AsRef<Path>) -> Option<PathBuf> {
        let mut dir = fs::canonicalize(start.as_ref()).ok();
        while let Some(d) = dir {
            if fs::read_to_string(d.join("index.md")).is_ok_and(|t| t.lines().any(|l| l.trim() == "erDiagram")) {
                return Some(d);
            }
            dir = d.parent().map(Path::to_path_buf);
        }
        None
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn entity(&self, name: &str) -> Result<&Entity> {
        self.schema.entity(name).ok_or_else(|| invalid("", name, "unknown_entity"))
    }

    pub(crate) fn plan_path(&self) -> PathBuf {
        self.root.join(STATE_DIR).join(PLAN)
    }

    /// An unfinished migrate plan holds the store: every other operation waits for `migrate` (§12).
    pub(crate) fn not_migrating(&self) -> Result<()> {
        if self.plan_path().exists() {
            return Err(Error::Locked { holder: "migrate" });
        }
        // an index.md written over by another program: its records are still of the schema last applied (§12.1)
        match self.applied_schema() {
            Some(a) if a.version > self.schema.version || !a.places_as(&self.schema) => {
                let rule = if a.version > self.schema.version { "older" } else { "not_applied" };
                Err(Error::Version { rule, schema: self.schema.version, store: a.version })
            }
            _ => Ok(()),
        }
    }

    /// The schema the records were last moved to, when `index.md` is not that one any more.
    pub(crate) fn applied_schema(&self) -> Option<Schema> {
        let text = fs::read_to_string(self.root.join(STATE_DIR).join("applied").join("schema")).ok()?;
        if text == self.schema_text { None } else { Schema::from_index(&text).ok() }
    }

    /// Run `f` holding the write lock, after removing what a crashed writer left (§9). The lock keeps other engines
    /// out, not a person's editor: when a document changed since `f` read it, `f` is run again on what it is now.
    pub(crate) fn locked<T>(&self, mut f: impl FnMut() -> Result<T>) -> Result<T> {
        // an operation of `apply` runs under the lock it holds
        if self.is_staged() {
            return f();
        }
        self.not_migrating()?;
        let _lock = Lock::acquire(&self.root)?;
        self.not_migrating()?;
        fsio::clean_tmp(&self.root)?;
        let hold = |v| *self.held.lock().unwrap_or_else(|p| p.into_inner()) = v;
        let read = |v| *self.read.lock().unwrap_or_else(|p| p.into_inner()) = v;
        let mut left = REDO;
        loop {
            // a watched store's checks look up its cache: first every change before the lock reaches it, once per write
            if let Some(c) = self.cache.as_deref() {
                c.sync(&self.root)?;
            }
            hold(Some(HashMap::new()));
            read(Some(HashMap::new()));
            let out = f();
            hold(None);
            read(None);
            // the next read catches up again, so that it sees this write
            self.synced.store(false, AtomicOrdering::SeqCst);
            match out {
                Err(Error::Changed { .. }) if left > 0 => left -= 1,
                out => return out,
            }
        }
    }

    fn is_staged(&self) -> bool {
        self.staged.lock().unwrap_or_else(|p| p.into_inner()).is_some()
    }

    /// Run the writes of `f` as one (§8): each is checked as it comes and sees those before it, and what they change,
    /// one file, is written once at the end. An error leaves the store as it was. `f` is run again when a person changed
    /// the file meanwhile.
    pub fn apply<T>(&self, mut f: impl FnMut() -> Result<T>) -> Result<T> {
        if self.is_staged() {
            return Err(Error::Argument { name: "apply".into(), rule: "nested" });
        }
        self.locked(|| {
            let stage = |v| std::mem::replace(&mut *self.staged.lock().unwrap_or_else(|p| p.into_inner()), v);
            stage(Some(BTreeMap::new()));
            let out = f();
            let files = stage(None).unwrap_or_default();
            let out = out?;
            let mut changes = Vec::new();
            for (rel, text) in files {
                if self.file_text(&rel)? != text {
                    changes.push((rel, text));
                }
            }
            if changes.len() > 1 {
                return Err(Error::Argument { name: "ops".into(), rule: "one_document" });
            }
            for (rel, text) in changes {
                self.put_file(&rel, text)?;
            }
            Ok(out)
        })
    }

    /// The text of a file of the store as it is now, what `apply` holds back included; `None` when there is none.
    pub(crate) fn file_text(&self, rel: &str) -> Result<Option<String>> {
        if let Some(s) = self.staged.lock().unwrap_or_else(|p| p.into_inner()).as_ref()
            && let Some(t) = s.get(rel)
        {
            return Ok(t.clone());
        }
        let text = self.disk_text(rel)?;
        if let Some(read) = self.read.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
            read.entry(rel.to_string()).or_insert_with(|| text.clone());
        }
        Ok(text)
    }

    fn disk_text(&self, rel: &str) -> Result<Option<String>> {
        let p = self.root.join(rel);
        let Some(bytes) = fsio::there(&self.root, || fsio::read(&p))? else { return Ok(None) };
        String::from_utf8(bytes).map(Some).map_err(|u| Error::Malformed {
            path: rel.to_string(),
            line: 1,
            col: u.utf8_error().valid_up_to() + 1,
            rule: "utf8",
        })
    }

    /// Put a document in place of the one this operation read, or remove it (`None`): refused with `Changed`, with
    /// nothing written, when it is not that one any more.
    fn put_file(&self, rel: &str, text: Option<String>) -> Result<()> {
        let read = self.read.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|m| m.get(rel).cloned());
        let p = self.root.join(rel);
        let same = match (&text, &read) {
            (Some(t), Some(Some(was))) => fsio::replace_same(&self.root, &p, t.as_bytes(), was.as_bytes())?,
            (Some(t), Some(None)) => fsio::create_new(&self.root, &p, t.as_bytes())?,
            (Some(t), None) => fsio::replace(&self.root, &p, t.as_bytes()).map(|()| true)?,
            (None, Some(Some(was))) => {
                fsio::remove_same(&self.root, &p, self.folder_of(rel).as_path(), was.as_bytes())?
            }
            (None, _) => fsio::remove(&p, &self.folder_of(rel)).map(|()| true)?,
        };
        if !same {
            return Err(Error::Changed { path: rel.to_string() });
        }
        if let Some(m) = self.read.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
            m.insert(rel.to_string(), text);
        }
        Ok(())
    }

    /// The collection folder a file of the store is in.
    fn folder_of(&self, rel: &str) -> PathBuf {
        self.root.join(rel.split('/').next().unwrap_or_default())
    }

    /// Hold a file of `apply` back, and bring the indexes of its checks to it.
    fn stage(&self, rel: &str, text: Option<String>) -> bool {
        // the locks in the order `with_index_now` takes them
        let mut held = self.held.lock().unwrap_or_else(|p| p.into_inner());
        let mut s = self.staged.lock().unwrap_or_else(|p| p.into_inner());
        let Some(files) = s.as_mut() else { return false };
        if let Some(h) = held.as_mut() {
            for (name, ix) in h.iter_mut() {
                if let Some(e) = self.schema.entity(name) {
                    index::overlay(&self.root, e, ix, rel, text.as_deref());
                }
            }
        }
        files.insert(rel.to_string(), text);
        true
    }

    /// Write a file of the store: `None` removes it. With `new`, `false` when it is there already.
    fn write_file(&self, rel: &str, text: Option<String>, new: bool) -> Result<bool> {
        if self.is_staged() {
            if new && self.file_text(rel)?.is_some() {
                return Ok(false);
            }
            return Ok(self.stage(rel, text));
        }
        match text {
            Some(t) if new => fsio::create_new(&self.root, &self.root.join(rel), t.as_bytes()),
            text => self.put_file(rel, text).map(|()| true),
        }
    }

    /// Write the record of `e` at `rel` (§4.4): its file, its file's own text when the file holds records of others,
    /// or its place in the document it is kept in. `None` removes it. With `new`, `false` when its key is taken.
    fn write_record(&self, e: &Entity, rel: &str, text: Option<&str>, new: bool) -> Result<bool> {
        let titles = e.titles();
        if titles.is_empty() {
            return self.write_file(rel, text.map(str::to_string), new);
        }
        let (file, key) = split_inside(rel);
        let had = self.file_text(file)?;
        let mut d = doc::split(titles, had.as_deref().unwrap_or(""));
        match (e.file.section_at(), key) {
            (Some(at), Some(key)) => {
                if new && d.row(at, key).is_some() {
                    return Ok(false);
                }
                match text {
                    Some(t) => d.put(at, key, t),
                    None => d.take(at, key),
                }
                if let Some(own) = self.beside_own(e, file, &d.own) {
                    // a document beside an owner goes with its last record, unless a person wrote in it
                    if d.is_bare() && doc::split(titles, &own).own == own {
                        return self.write_file(file, None, false);
                    }
                    d.own = own;
                }
            }
            _ => match text {
                Some(_) if new && had.is_some() => return Ok(false),
                Some(t) => d.own = t.to_string(),
                None if d.is_bare() => return self.write_file(file, None, false),
                // its records point at it, so it is not deleted while it holds one; this is one that does not read
                None => {
                    let key = file.rsplit('/').next().unwrap_or(file).trim_end_matches(".md").to_string();
                    return Err(Error::Referenced { key, by: Vec::new() });
                }
            },
        }
        let next = doc::join(titles, &d);
        // what is written must read back as what was meant: text a person left open may take in what follows it
        // (blank lines between the parts may go)
        if doc::split(titles, &next).sections != d.sections {
            return Err(Error::Malformed { path: file.to_string(), line: 1, col: 1, rule: "document" });
        }
        self.write_file(file, Some(next), had.is_none())
    }

    /// The own text of the document beside an owner: the link to the owner, which the engine writes, when there is
    /// nothing else. `None` for an owner's own document and for one a person wrote in.
    pub(crate) fn beside_own(&self, e: &Entity, file: &str, own: &str) -> Option<String> {
        e.file.inside.as_ref()?.beside.as_ref()?;
        let line = own.trim();
        let link = line.starts_with('[') && line.ends_with(')') && line.contains("](") && !line.contains('\n');
        if !line.is_empty() && !link {
            return None;
        }
        let owner = e.file.owner_of_doc(file)?;
        let at = e.file.under.as_ref()?.path_of(&owner)?;
        Some(format!("[{owner}]({})\n", record::link_from(file, &format!("/{at}"))))
    }

    /// The text of the record of `e` whose path is `rel`, from its file or its document.
    pub(crate) fn record_text(&self, e: &Entity, rel: &str) -> Result<Option<String>> {
        let (file, key) = split_inside(rel);
        let Some(text) = self.file_text(file)? else { return Ok(None) };
        if e.titles().is_empty() {
            return Ok(Some(text));
        }
        let d = doc::split(e.titles(), &text);
        Ok(match (e.file.section_at(), key) {
            (Some(at), Some(k)) => d.row(at, k).map(str::to_string),
            _ => Some(d.own),
        })
    }

    /// Bring a watched store's cache up to now (`Cache::sync`), so that a read sees every change made before it,
    /// by hand too: an agent that edits a file and then lists sees its edit. A store for one request
    /// (`open_request`) does it once, and again after each of its writes. Nothing for a store without a watch,
    /// whose reads stat the files.
    pub(crate) fn caught_up(&self) -> Result<()> {
        if self.is_staged() {
            return Ok(());
        }
        match self.cache.as_deref() {
            Some(c) if !(self.once && self.synced.load(AtomicOrdering::SeqCst)) => {
                c.sync(&self.root)?;
                self.synced.store(true, AtomicOrdering::SeqCst);
                self.settle_links().map(|_| ())
            }
            Some(_) => Ok(()),
            None => self.settle_links().map(|_| ()),
        }
    }

    /// Follow the records renamed or moved by hand (§11): every link to a renamed record's old key is written again
    /// to its new key, under the write lock. A rename is known by the file's identity or its content, one to one
    /// (`EntityIndex::settle_moves`); nothing is guessed. A link already right is not written, so a second call
    /// changes nothing. Says what it wrote.
    pub fn settle_links(&self) -> Result<Vec<Relink>> {
        // what each entity's index saw since the last settle
        let mut taken: Vec<(&Entity, index::Taken)> = Vec::new();
        for e in &self.schema.entities {
            let t = match self.cache.as_deref() {
                Some(c) => c.take_moves(&self.root, e)?,
                None => {
                    let mut ix = index::current(&self.root, e, None)?;
                    let t = ix.moves.take();
                    if !t.renamed.is_empty() {
                        let _ = index::save(&self.root, e, &ix);
                    }
                    t
                }
            };
            taken.push((e, t));
        }
        let refs_to = |t: &Entity| {
            self.schema.entities.iter().any(|x| x.fields.iter().any(|f| f.ty == Type::Ref(t.name.clone())))
        };
        let has_refs = |x: &Entity| x.fields.iter().any(|f| matches!(f.ty, Type::Ref(_)));
        let work = taken.iter().any(|(e, t)| {
            (refs_to(e) && (!t.renamed.is_empty() || !t.history.is_empty())) || (has_refs(e) && !t.changed.is_empty())
        });
        let touched = taken.iter().any(|(_, t)| !t.changed.is_empty());
        if !work && !touched {
            return Ok(Vec::new());
        }
        // a pass that writes nothing says whether the locked one has anything to do: taking the write lock
        // catches up with the notifications again, which a read that changes nothing need not wait for
        if !self.settle_pass(&taken, touched, true)?.0 {
            return Ok(Vec::new());
        }
        self.locked(|| self.settle_pass(&taken, touched, false).map(|(_, out)| out))
    }

    /// `settle_links`'s work on what the indexes saw (`taken`). With `dry`, nothing is written, and the first
    /// `true` says that something would be.
    fn settle_pass(&self, taken: &[(&Entity, index::Taken)], touched: bool, dry: bool) -> Result<(bool, Vec<Relink>)> {
        let refs_to = |t: &Entity| {
            self.schema.entities.iter().any(|x| x.fields.iter().any(|f| f.ty == Type::Ref(t.name.clone())))
        };
        let has_refs = |x: &Entity| x.fields.iter().any(|f| matches!(f.ty, Type::Ref(_)));
        let mut out = Vec::new();
        for (t, tk) in taken.iter().filter(|(t, _)| refs_to(t)) {
            // the renames found now, and the older ones a link may still name (a stale editor buffer)
            let mut map: HashMap<&str, (&str, &'static str)> =
                tk.history.iter().map(|(o, n)| (o.as_str(), (n.as_str(), "history"))).collect();
            for (old, new, by) in &tk.renamed {
                map.insert(old.as_str(), (new.as_str(), *by));
            }
            // a record placed under its owner moves with it: the links to it are written again where they differ
            if t.file.owner().is_some() {
                for k in &tk.changed {
                    map.entry(k.as_str()).or_insert((k.as_str(), "moved"));
                }
            }
            if map.is_empty() {
                continue;
            }
            // the records placed under a renamed owner: their folder follows it (§4.4, §11.2)
            for x in
                self.schema.entities.iter().filter(|x| {
                    x.file.owner().and_then(|o| x.field(o)).is_some_and(|f| f.ty == Type::Ref(t.name.clone()))
                })
            {
                for (old, new, by) in &tk.renamed {
                    let (Some(from), Some(to)) = (x.file.owner_place(old), x.file.owner_place(new)) else { continue };
                    let (pf, pt) = (self.root.join(&from), self.root.join(&to));
                    // something already at the new place is not merged into: the records stay, and are reported
                    if !pf.exists() || pt.exists() {
                        continue;
                    }
                    if dry {
                        return Ok((true, out));
                    }
                    if let Some(up) = pt.parent() {
                        fs::create_dir_all(up).map_err(|err| Error::io(up, "create_dir", err))?;
                    }
                    fs::rename(&pf, &pt).map_err(|err| Error::io(&pf, "rename", err))?;
                    // the document beside an owner says whose it is
                    if x.is_inside()
                        && let Some(text) = self.file_text(&to)?
                    {
                        let mut d = doc::split(x.titles(), &text);
                        if let Some(own) = self.beside_own(x, &to, &d.own).filter(|o| *o != d.own) {
                            d.own = own;
                            self.write_file(&to, Some(doc::join(x.titles(), &d)), false)?;
                        }
                    }
                    out.push(Relink {
                        entity: x.name.clone(),
                        key: to.clone(),
                        field: x.file.owner().unwrap_or_default().to_string(),
                        from: old.clone(),
                        to: new.clone(),
                        by,
                    });
                }
            }
            for x in &self.schema.entities {
                // an owner's key is the path's, which the folder's move above settles
                for f in x
                    .fields
                    .iter()
                    .filter(|f| f.ty == Type::Ref(t.name.clone()) && x.file.owner() != Some(f.name.as_str()))
                {
                    let mut keys: Vec<String> = self.with_index_now(x, |ix| {
                        let by = ix.lookup.refs.get(&f.name);
                        map.keys().flat_map(|old| by.and_then(|m| m.get(*old)).into_iter().flatten().cloned()).collect()
                    })?;
                    keys.sort();
                    keys.dedup();
                    for k in keys {
                        // a file whose name is no key of the entity is `check`'s to report
                        let Some((rel, text)) = (match self.read_text(x, &k) {
                            Err(Error::Invalid { .. }) => None,
                            r => r?,
                        }) else {
                            continue;
                        };
                        let Ok(mut fields) = record::parse_at(x, &rel, &text) else { continue };
                        let Some(v) = fields.get_mut(&f.name) else { continue };
                        let mut moved = Vec::new();
                        let mut relink = |s: &mut String| {
                            if let Some((new, by)) = map.get(s.as_str())
                                && s != new
                            {
                                moved.push((s.clone(), new.to_string(), *by));
                                *s = new.to_string();
                            }
                        };
                        match v {
                            Value::Str(s) => relink(s),
                            Value::List(items) => {
                                for i in items.iter_mut() {
                                    if let Value::Str(s) = i {
                                        relink(s);
                                    }
                                }
                            }
                            _ => continue,
                        }
                        let standard = self.emit(x, &rel, &fields)?;
                        let text2 = if x.is_inside() {
                            record::with_list(&text, &standard)
                        } else {
                            with_links(&text, &standard).unwrap_or(standard)
                        };
                        if text2 != text {
                            if dry {
                                return Ok((true, out));
                            }
                            self.write_record(x, &rel, Some(&text2), false)?;
                            for (from, to, by) in moved {
                                out.push(Relink {
                                    entity: x.name.clone(),
                                    key: k.clone(),
                                    field: f.name.clone(),
                                    from,
                                    to,
                                    by,
                                });
                            }
                        }
                    }
                }
            }
        }
        // the Links section is the engine's (§11): a changed file whose links are not the ones its keys make
        // has that section written again, and the rest of the file is left as the person wrote it
        for (x, tk) in taken.iter().filter(|(x, _)| has_refs(x)) {
            let mut keys = tk.changed.clone();
            keys.sort();
            keys.dedup();
            for k in keys {
                // a file whose name is no key of the entity is `check`'s to report
                let Some((rel, text)) = (match self.read_text(x, &k) {
                    Err(Error::Invalid { .. }) => None,
                    r => r?,
                }) else {
                    continue;
                };
                let Ok(fields) = record::parse_at(x, &rel, &text) else { continue };
                let standard = self.emit(x, &rel, &fields)?;
                let text2 = if x.is_inside() {
                    record::with_list(&text, &standard)
                } else {
                    let Some(t) = with_links(&text, &standard) else { continue };
                    t
                };
                if text2 != text {
                    if dry {
                        return Ok((true, out));
                    }
                    self.write_record(x, &rel, Some(&text2), false)?;
                }
            }
        }
        let problems = (touched || !out.is_empty()) && self.write_problems(dry)?;
        if dry {
            return Ok((problems, out));
        }
        Ok((!out.is_empty(), out))
    }

    /// Write `PROBLEMS.md` at the store root (§11): what the engine found and could not settle itself, each with
    /// its file, as a link, and how to fix it. Computed from the indexes alone; removed when there is nothing to
    /// say, so that the file being there is the signal; written only when its content changes.
    fn write_problems(&self, dry: bool) -> Result<bool> {
        type Row = (String, &'static str, String, &'static str);
        let mut rows: Vec<Row> = Vec::new();
        for e in &self.schema.entities {
            // the referenced keys of each reference field, to look up in the target's index below
            let mut targets: Vec<(&str, &str, Vec<String>)> = Vec::new();
            self.with_index_now(e, |ix| {
                for p in &ix.symlinks {
                    rows.push((p.clone(), "symlink", String::new(), "replace the link by the file, or remove it"));
                }
                for (k, p) in &ix.duplicates {
                    rows.push((
                        p.clone(),
                        "duplicate key",
                        format!("`{k}` is held by another file too"),
                        "rename or remove one of the files",
                    ));
                }
                for k in &ix.lookup.unreadable {
                    if let Some(x) = ix.entries.get(k)
                        && let Err(m) = &x.front
                    {
                        rows.push((
                            x.path.clone(),
                            "unreadable",
                            format!("line {}, col {}: `{}`", m.line, m.col, m.rule),
                            "fix the file as the rule says",
                        ));
                    }
                }
                for k in &ix.lookup.misplaced {
                    if let Some(x) = ix.entries.get(k) {
                        let want = x.front.as_ref().ok().and_then(|f| e.path_for(k, f)).unwrap_or_default();
                        rows.push((
                            x.path.clone(),
                            "misplaced",
                            format!("its place is `{want}`"),
                            "move the file there",
                        ));
                    }
                }
                for f in &e.fields {
                    let Type::Ref(t) = &f.ty else { continue };
                    let to: Vec<String> =
                        ix.lookup.refs.get(&f.name).into_iter().flatten().map(|(to, _)| to.clone()).collect();
                    targets.push((f.name.as_str(), t.as_str(), to));
                }
            })?;
            for (field, t, to) in targets {
                let te = self.entity(t)?;
                let gone: Vec<String> =
                    self.with_index_now(te, |tx| to.into_iter().filter(|k| !tx.entries.contains_key(k)).collect())?;
                if gone.is_empty() {
                    continue;
                }
                self.with_index_now(e, |ix| {
                    for to in gone {
                        let from = ix.lookup.refs.get(field).and_then(|m| m.get(&to)).into_iter().flatten();
                        for path in from.filter_map(|k| ix.entries.get(k).map(|x| x.path.clone())) {
                            rows.push((
                                path,
                                "dangling link",
                                format!("`{field}` → {t} `{to}`, which no file holds"),
                                "point it at a record that exists, or restore the record",
                            ));
                        }
                    }
                })?;
            }
        }
        let p = self.root.join(PROBLEMS);
        if rows.is_empty() {
            if !p.exists() {
                return Ok(false);
            }
            if dry {
                return Ok(true);
            }
            return match fs::remove_file(&p) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(Error::io(&p, "remove", err)),
                _ => Ok(true),
            };
        }
        rows.sort();
        let mut text = String::from(
            "# Problems\n\nflowmark found these in the store and could not settle them itself. It writes this file, and \
             removes it when nothing is left.\n\n| file | problem | detail | fix |\n|---|---|---|---|\n",
        );
        for (path, what, detail, fix) in rows {
            let to = match split_inside(&path) {
                (file, Some(k)) => {
                    let flow = self.file_text(file)?.is_some_and(|t| t.contains(&doc::mark(k)));
                    format!("{file}#{}", if flow { k.to_string() } else { record::anchor(k) })
                }
                _ => path.clone(),
            };
            let link = if to.contains([' ', '(', ')']) { format!("<{to}>") } else { to };
            text.push_str(&format!("| [{path}]({link}) | {what} | {detail} | {fix} |\n"));
        }
        if fs::read_to_string(&p).ok().as_deref() == Some(text.as_str()) {
            return Ok(false);
        }
        if !dry {
            fsio::replace(&self.root, &p, text.as_bytes())?;
        }
        Ok(true)
    }

    /// The index for a read, as of the last `caught_up`: a watched store answers from its notification-fed cache.
    pub fn index(&self, e: &Entity) -> Result<EntityIndex> {
        index::current(&self.root, e, self.cache.as_deref())
    }

    /// Run `f` on the index for a read without copying it: a watched store lends its cache.
    fn with_index<T>(&self, e: &Entity, f: impl FnOnce(&EntityIndex) -> T) -> Result<T> {
        match self.cache.as_deref() {
            Some(c) => c.with(&self.root, e, f),
            None => Ok(f(&index::current(&self.root, e, None)?)),
        }
    }

    /// Run a write's check on the index as it is now, under the lock. A watched store looks up its cache, which
    /// `locked` has brought up to the lock by `Cache::sync`; a store without a watch reads the files (by stat and
    /// the racy rule). Either way the check never depends on when a notification arrives.
    fn with_index_now<T>(&self, e: &Entity, f: impl FnOnce(&EntityIndex) -> T) -> Result<T> {
        match self.cache.as_deref() {
            Some(c) if !self.is_staged() => c.with(&self.root, e, f),
            cache => {
                let mut held = self.held.lock().unwrap_or_else(|p| p.into_inner());
                match held.as_mut() {
                    // a write reads the index once, for all its checks
                    Some(h) => {
                        if !h.contains_key(&e.name) {
                            let mut ix = index::current(&self.root, e, cache)?;
                            let staged = self.staged.lock().unwrap_or_else(|p| p.into_inner()).clone();
                            for (rel, text) in staged.into_iter().flatten() {
                                index::overlay(&self.root, e, &mut ix, &rel, text.as_deref());
                            }
                            h.insert(e.name.clone(), ix);
                        }
                        Ok(f(&h[&e.name]))
                    }
                    None => Ok(f(&index::current(&self.root, e, cache)?)),
                }
            }
        }
    }

    /// The path of a record, after checking the key (a key is a file name, so it is checked before any path use).
    pub(crate) fn path_of(&self, e: &Entity, key: &str) -> Result<(String, PathBuf)> {
        key::check(e.key_kind, key).map_err(|rule| invalid(key, &e.key_name, rule))?;
        // a record placed under its owner is found where the index has it: its key alone does not place it
        let rel = if e.file.owner().is_some() {
            self.with_index_now(e, |ix| ix.entries.get(key).map(|x| x.path.clone()))?
                .ok_or_else(|| Error::NotFound { entity: e.name.clone(), key: key.to_string() })?
        } else {
            let rel = e.file.path_of(key).ok_or_else(|| invalid(key, &e.key_name, "key_template"))?;
            // the file as the disk spells its name, so that a write replaces it rather than making a twin (§5)
            fsio::on_disk(&self.root, &rel)
        };
        let p = self.root.join(&rel);
        Ok((rel, p))
    }

    /// The text of a record, or `None` when there is no file of exactly that name (a case-insensitive file system
    /// would open `f1234.md` for `F1234.md`).
    fn read_text(&self, e: &Entity, key: &str) -> Result<Option<(String, String)>> {
        let (rel, p) = match self.path_of(e, key) {
            Err(Error::NotFound { .. }) => return Ok(None),
            r => r?,
        };
        let Some(text) = self.record_text(e, &rel)? else { return Ok(None) };
        // a record in a document is the one of exactly that key, and `apply` holds its files by their exact names
        if e.is_inside() || self.is_staged_file(&rel) {
            return Ok(Some((rel, text)));
        }
        // a watched store knows the exact names from its cache; otherwise, or for a name the cache has not seen
        // yet, the folder is read
        let known = match self.cache.as_deref() {
            Some(c) => c.with(&self.root, e, |ix| ix.entries.get(key).is_some_and(|x| x.path == rel))?,
            None => false,
        };
        let name = format!("{key}.md");
        let dir = p.parent().unwrap_or(&self.root);
        // exact but for normalization: a name in NFD is the key's (§5)
        let exact = known
            || fs::read_dir(dir)
                .map_err(|err| Error::io(dir, "read_dir", err))?
                .filter_map(|x| x.ok())
                .any(|x| x.file_name().to_str().is_some_and(|n| key::nfc(n) == name));
        Ok(exact.then_some((rel, text)))
    }

    fn is_staged_file(&self, rel: &str) -> bool {
        self.staged.lock().unwrap_or_else(|p| p.into_inner()).as_ref().is_some_and(|s| s.contains_key(rel))
    }

    fn read_fields(&self, e: &Entity, key: &str) -> Result<Fields> {
        let Some((rel, text)) = self.read_text(e, key)? else {
            return Err(Error::NotFound { entity: e.name.clone(), key: key.to_string() });
        };
        record::parse_at(e, &rel, &text).map_err(|m| Error::Malformed {
            path: rel,
            line: m.line,
            col: m.col,
            rule: m.rule,
        })
    }

    pub fn get(&self, entity: &str, key: &str) -> Result<Record> {
        self.not_migrating()?;
        self.caught_up()?;
        let e = self.entity(entity)?;
        Ok(Record { key: key.to_string(), fields: self.read_fields(e, key)? })
    }

    /// The text of the record at `rel` (`record::emit_with`): a reference's link goes to where the index has its
    /// target when the target is placed under its owner.
    pub(crate) fn emit(&self, e: &Entity, rel: &str, fields: &Fields) -> Result<String> {
        let mut placed: HashMap<(String, String), Option<String>> = HashMap::new();
        for f in &e.fields {
            let Type::Ref(t) = &f.ty else { continue };
            let te = self.entity(t)?;
            if te.file.owner().is_none() {
                continue;
            }
            let keys: Vec<String> = match fields.get(&f.name) {
                Some(Value::Str(k)) => vec![k.clone()],
                Some(Value::List(x)) => {
                    x.iter().filter_map(|v| if let Value::Str(k) = v { Some(k.clone()) } else { None }).collect()
                }
                _ => continue,
            };
            let paths = self.with_index_now(te, |ix| {
                keys.iter().map(|k| ix.entries.get(k).map(|x| x.path.clone())).collect::<Vec<_>>()
            })?;
            for (k, p) in keys.into_iter().zip(paths) {
                placed.insert((f.name.clone(), k), p);
            }
        }
        Ok(record::emit_with(e, rel, fields, &|f, k| match placed.get(&(f.name.clone(), k.to_string())) {
            Some(p) => p.clone(),
            None => f.target_file.as_ref().and_then(|t| t.path_of(k)),
        }))
    }

    /// The file text of fields, refused when reading it back would not give the same fields (K5): a section text
    /// that holds a declared `## ` title, a body that starts with `# `, blank lines at either end of a text.
    fn render(&self, e: &Entity, key: &str, f: &Fields) -> Result<String> {
        if let Some((field, rule)) = value::validate(&self.schema, e, f).into_iter().next() {
            return Err(Error::Invalid { key: key.to_string(), field, rule });
        }
        let path = e.path_for(key, f).ok_or_else(|| invalid(key, "", "key_template"))?;
        let text = self.emit(e, &path, f)?;
        match record::parse_at(e, &path, &text) {
            Ok(back) if back == *f => match self.swallows(e, key, f, &text) {
                Some(field) => Err(invalid(key, &field, "not_representable")),
                None => Ok(text),
            },
            back => {
                // the field that does not come back as it went in
                let back = back.unwrap_or_default();
                let field =
                    e.fields.iter().find(|x| f.get(&x.name) != back.get(&x.name)).map_or("", |x| x.name.as_str());
                Err(invalid(key, field, "not_representable"))
            }
        }
    }

    /// The field whose text would not stay this record's among the others of its file (§6.1): a heading that starts
    /// another, or a code block left open. `None` when the text stands.
    pub(crate) fn swallows(&self, e: &Entity, key: &str, f: &Fields, text: &str) -> Option<String> {
        let stands = |t: &str| match &e.file.inside {
            Some(i) => e.file.section_at().is_some_and(|at| doc::row_stands(&i.titles[at], t)),
            None => e.holds.is_empty() || doc::own_stands(&e.holds, t),
        };
        if stands(text) {
            return None;
        }
        let alone = |t: &str| match &e.file.inside {
            Some(i) if i.flow.is_some() => format!("### {key}\n{}\n\n{t}\n", doc::mark(key)),
            Some(_) => format!("### {key}\n\n{t}\n"),
            None => format!("{t}\n"),
        };
        let of = e.fields.iter().find(|x| matches!(f.get(&x.name), Some(Value::Str(t)) if !stands(&alone(t))));
        Some(of.map_or(String::new(), |x| x.name.clone()))
    }

    /// Whether a record whose key equals `key` but for ASCII case exists where the template would put it. Only the
    /// folders on that path are read: a key's case variants differ from it in the path only by case, since the path
    /// is the key's slices, its bucket (letters, then digits) and literal text (§4.4).
    fn key_taken(&self, e: &Entity, key: &str) -> Result<bool> {
        // a watched store looks the folded key up: the index holds the key of every record file in the entity's
        // folder, so this finds what the folders on the path would, and a case variant held elsewhere besides
        if self.cache.is_some() || e.file.owner().is_some() || self.is_staged() {
            let folded = key::fold(key);
            return self.with_index_now(e, |ix| ix.lookup.folded.contains_key(&folded));
        }
        let Some(rel) = e.file.path_of(key) else { return Ok(false) };
        let segs: Vec<&str> = rel.split('/').collect();
        let mut dirs = vec![self.root.clone()];
        for (i, seg) in segs.iter().enumerate() {
            let last = i + 1 == segs.len();
            let mut next = Vec::new();
            for d in &dirs {
                let entries = match fs::read_dir(d) {
                    Ok(x) => x,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(err) => return Err(Error::io(d, "read_dir", err)),
                };
                for entry in entries {
                    let entry = entry.map_err(|err| Error::io(d, "read_dir", err))?;
                    if entry.file_name().to_str().is_some_and(|n| key::fold(n) == key::fold(seg)) {
                        if last {
                            return Ok(true);
                        }
                        next.push(entry.path());
                    }
                }
            }
            dirs = next;
        }
        Ok(false)
    }

    /// Refuse a value of a `UK` field or a unique reference (`o|`) that another record holds.
    fn check_unique(&self, e: &Entity, key: &str, f: &Fields, only: Option<&[String]>) -> Result<()> {
        let uniq: Vec<(&str, String)> = e
            .fields
            .iter()
            .filter(|x| x.unique && x.place == Place::Front)
            .filter(|x| only.is_none_or(|o| o.contains(&x.name)))
            .filter_map(|x| Some((x.name.as_str(), index::unique_value(f.get(&x.name))?)))
            .collect();
        if uniq.is_empty() {
            return Ok(());
        }
        let taken = self.with_index_now(e, |ix| {
            uniq.iter().find(|(name, v)| {
                ix.lookup.unique.get(*name).and_then(|m| m.get(v)).is_some_and(|keys| keys.iter().any(|k| k != key))
            })
        })?;
        match taken {
            Some((name, _)) => Err(invalid(key, name, "unique")),
            None => Ok(()),
        }
    }

    /// Refuse a reference to a record that does not exist (§11). `before` holds the values already stored, which
    /// are not checked again: a dangling reference a person wrote is reported by `check`, and does not block an
    /// unrelated update.
    fn check_refs(&self, e: &Entity, key: &str, f: &Fields, before: Option<&Fields>) -> Result<()> {
        for x in &e.fields {
            let Type::Ref(target) = &x.ty else { continue };
            let vals = match norm(f.get(&x.name)) {
                Some(Value::List(v)) => v.iter().collect::<Vec<_>>(),
                Some(v) => vec![v],
                None => continue,
            };
            let old: Vec<&Value> = match before.and_then(|b| norm(b.get(&x.name))) {
                Some(Value::List(v)) => v.iter().collect(),
                Some(v) => vec![v],
                None => vec![],
            };
            let te = self.entity(target)?;
            for v in vals {
                if old.contains(&v) {
                    continue;
                }
                let Value::Str(t) = v else { continue };
                if self.read_text(te, t)?.is_none() {
                    return Err(Error::Dangling { key: key.to_string(), field: x.name.clone(), target: t.clone() });
                }
            }
        }
        Ok(())
    }

    /// Insert a record. `key` is the user key, or `None` for an entity whose key is a timekey. Returns the key.
    pub fn insert(&self, entity: &str, key: Option<&str>, mut fields: Fields) -> Result<String> {
        let e = self.entity(entity)?;
        let shown = key.unwrap_or("");
        fields.retain(|_, v| !matches!(v, Value::List(x) if x.is_empty()));
        if fields.contains_key(&e.key_name) {
            return Err(invalid(shown, &e.key_name, "key_in_fields"));
        }
        for f in &e.fields {
            if let (Some(d), false) = (&f.default, fields.contains_key(&f.name)) {
                let v = value::parse_front(f, d).map_err(|_| invalid(shown, &f.name, "default"))?;
                fields.insert(f.name.clone(), v);
            }
        }
        for m in self.schema.machines.iter().filter(|m| m.entity == e.name) {
            match fields.get(&m.field) {
                Some(Value::Str(s)) if !m.starts.contains(s) => return Err(invalid(shown, &m.field, "start")),
                None if m.starts.len() == 1 => {
                    fields.insert(m.field.clone(), Value::Str(m.starts[0].clone()));
                }
                _ => {}
            }
        }
        match (e.key_kind, key) {
            (KeyKind::User, None) => return Err(invalid("", &e.key_name, "required")),
            (KeyKind::Time, Some(k)) => return Err(invalid(k, &e.key_name, "key_generated")),
            (KeyKind::User | KeyKind::Slug, Some(k)) => {
                key::check_user(k).map_err(|rule| invalid(k, &e.key_name, rule))?;
            }
            (KeyKind::Time | KeyKind::Slug, None) => {}
        }
        self.locked(|| {
            let mut fields = fields.clone();
            let rank = e.fields.iter().find(|f| f.ty == Type::Rank);
            if let Some(r) = rank.filter(|r| !fields.contains_key(&r.name)) {
                let last = self.with_index_now(e, |ix| ix.last_rank().map(str::to_string))?;
                let v = key::rank_between(last.as_deref(), None).ok_or_else(|| invalid(shown, &r.name, "rank"))?;
                fields.insert(r.name.clone(), Value::Str(v));
            }
            // a reference's link is relative to the record's own folder, so the text is made at its key
            if let Some((field, rule)) = value::validate(&self.schema, e, &fields).into_iter().next() {
                return Err(Error::Invalid { key: shown.to_string(), field, rule });
            }
            self.check_unique(e, shown, &fields, None)?;
            self.check_refs(e, shown, &fields, None)?;
            match key {
                Some(k) => {
                    if self.key_taken(e, k)? {
                        return Err(invalid(k, &e.key_name, "unique"));
                    }
                    let text = self.render(e, k, &fields)?;
                    if !self.write_record(e, &self.new_path(e, k, &fields)?, Some(&text), true)? {
                        return Err(invalid(k, &e.key_name, "unique"));
                    }
                    Ok(k.to_string())
                }
                None if e.key_kind == KeyKind::Slug => {
                    // the heading's slug, numbered from 2 while another record holds it (or its case)
                    let heading = e.fields.iter().find(|f| f.place == Place::Heading).and_then(|f| fields.get(&f.name));
                    let base = key::slug(match heading {
                        Some(Value::Str(h)) => h,
                        _ => "",
                    });
                    let mut n = 1;
                    loop {
                        let k = if n == 1 { base.clone() } else { format!("{base}-{n}") };
                        n += 1;
                        if self.key_taken(e, &k)? {
                            continue;
                        }
                        let text = self.render(e, &k, &fields)?;
                        if self.write_record(e, &self.new_path(e, &k, &fields)?, Some(&text), true)? {
                            break Ok(k);
                        }
                    }
                }
                None => {
                    // under the lock, so every key the engine makes in this store comes after the ones before it
                    let mut after = self.last_timekey(e)?;
                    loop {
                        let k = key::new_timekey(SystemTime::now(), after.as_deref())
                            .map_err(|err| Error::io(&self.root, "random", std::io::Error::other(err.to_string())))?;
                        let text = self.render(e, &k, &fields)?;
                        // a taken key is drawn again, after it (§5)
                        if self.write_record(e, &self.new_path(e, &k, &fields)?, Some(&text), true)? {
                            break Ok(k);
                        }
                        after = Some(k);
                    }
                }
            }
        })
    }

    /// Where a new record goes. One kept inside its owner's own document goes where that file is now, which a person
    /// may have moved.
    fn new_path(&self, e: &Entity, key: &str, fields: &Fields) -> Result<String> {
        let rel = e.path_for(key, fields).ok_or_else(|| invalid(key, &e.key_name, "key_template"))?;
        let Some(i) = &e.file.inside else { return Ok(rel) };
        let (file, _) = split_inside(&rel);
        if i.beside.is_none()
            && let Some(o) = e.file.owner()
            && let (Some(Type::Ref(t)), Some(Value::Str(k))) = (e.field(o).map(|f| &f.ty), fields.get(o))
        {
            let at = self.with_index_now(self.entity(t)?, |ix| ix.entries.get(k).map(|x| x.path.clone()))?;
            return Ok(format!("{}#{key}", at.as_deref().unwrap_or(file)));
        }
        Ok(format!("{}#{key}", fsio::on_disk(&self.root, file)))
    }

    /// Change the fields of `patch` (a `None` value removes the field's value), if the stored fields of `expected`
    /// still hold the expected values (§8).
    pub fn update(&self, entity: &str, key: &str, patch: &Patch, expected: &Patch) -> Result<Outcome> {
        let e = self.entity(entity)?;
        for name in patch.keys().chain(expected.keys()) {
            if *name == e.key_name {
                return Err(invalid(key, name, "key_immutable"));
            }
            if e.field(name).is_none() {
                return Err(invalid(key, name, "unknown_field"));
            }
        }
        self.locked(|| {
            let cur = self.read_fields(e, key)?;
            if patch.iter().all(|(k, v)| norm(cur.get(k)) == norm(v.as_ref())) {
                return Ok(Outcome::Unchanged);
            }
            for (k, v) in expected {
                if norm(cur.get(k)) != norm(v.as_ref()) {
                    return Err(Error::Conflict {
                        key: key.to_string(),
                        field: k.clone(),
                        expected: v.clone(),
                        actual: cur.get(k).cloned(),
                    });
                }
            }
            // the owner's key is the record's path: changing it would move the file (K3, §4.4)
            if let Some(o) = e.file.owner()
                && patch.get(o).is_some_and(|v| norm(v.as_ref()) != norm(cur.get(o)))
            {
                return Err(invalid(key, o, "owner_fixed"));
            }
            let mut new = cur.clone();
            for (k, v) in patch {
                match norm(v.as_ref()) {
                    Some(v) => new.insert(k.clone(), v.clone()),
                    None => new.remove(k),
                };
            }
            for m in self.schema.machines.iter().filter(|m| m.entity == e.name) {
                let (from, to) = (norm(cur.get(&m.field)), norm(new.get(&m.field)));
                if from == to {
                    continue;
                }
                if let (Some(Value::Str(a)), Some(Value::Str(b))) = (from, to)
                    && !m.allows(a, b)
                {
                    return Err(Error::Transition {
                        key: key.to_string(),
                        field: m.field.clone(),
                        from: a.clone(),
                        to: b.clone(),
                        allowed: m.next(a).into_iter().map(String::from).collect(),
                    });
                }
            }
            let text = self.render(e, key, &new)?;
            let changed: Vec<String> = patch.keys().cloned().collect();
            self.check_unique(e, key, &new, Some(&changed))?;
            self.check_refs(e, key, &new, Some(&cur))?;
            let (rel, _) = self.path_of(e, key)?;
            self.write_record(e, &rel, Some(&text), false)?;
            Ok(Outcome::Changed)
        })
    }

    /// The records that `entity`/`key` points at (§11), in the order of its Links section: each with its field,
    /// the target entity and key, and whether a record holds that key now.
    pub fn links(&self, entity: &str, key: &str) -> Result<Vec<Link>> {
        let e = self.entity(entity)?;
        let rec = self.get(entity, key)?;
        let mut out = Vec::new();
        for f in &e.fields {
            let Type::Ref(t) = &f.ty else { continue };
            let te = self.entity(t)?;
            let keys: Vec<String> = match rec.fields.get(&f.name) {
                Some(Value::Str(k)) => vec![k.clone()],
                Some(Value::List(items)) => {
                    items.iter().filter_map(|v| if let Value::Str(k) = v { Some(k.clone()) } else { None }).collect()
                }
                _ => continue,
            };
            let held =
                self.with_index_now(te, |ix| keys.iter().map(|k| ix.entries.contains_key(k)).collect::<Vec<_>>())?;
            for (k, exists) in keys.into_iter().zip(held) {
                out.push(Link { field: f.name.clone(), entity: t.clone(), key: k, exists });
            }
        }
        Ok(out)
    }

    /// The records under `entity`/`key` through the reference field `field` of the same entity (a parent field):
    /// each with its depth (1 for a child), depth first, children in key order. A cycle that a person wrote is cut
    /// where a record would come again.
    pub fn tree(&self, entity: &str, key: &str, field: &str) -> Result<Vec<(usize, String)>> {
        self.caught_up()?;
        let e = self.entity(entity)?;
        let f = e
            .fields
            .iter()
            .find(|f| f.name == field)
            .ok_or_else(|| Error::Argument { name: "field".into(), rule: "unknown_field" })?;
        if f.ty != Type::Ref(entity.to_string()) {
            return Err(Error::Argument { name: "field".into(), rule: "not_a_parent" });
        }
        let children = self.with_index_now(e, |ix| ix.lookup.refs.get(field).cloned().unwrap_or_default())?;
        let mut out = Vec::new();
        let mut seen: HashSet<String> = HashSet::from([key.to_string()]);
        let mut stack: Vec<(usize, String)> =
            children.get(key).into_iter().flatten().rev().map(|k| (1, k.clone())).collect();
        while let Some((d, k)) = stack.pop() {
            if !seen.insert(k.clone()) {
                continue;
            }
            stack.extend(children.get(&k).into_iter().flatten().rev().map(|c| (d + 1, c.clone())));
            out.push((d, k));
        }
        Ok(out)
    }

    /// The records that point at `entity`/`key` (§11), from the index.
    pub fn referrers(&self, entity: &str, key: &str) -> Result<Vec<Referrer>> {
        let mut by = Vec::new();
        for x in &self.schema.entities {
            let fields: Vec<_> = x.fields.iter().filter(|f| f.ty == Type::Ref(entity.to_string())).collect();
            if fields.is_empty() {
                continue;
            }
            self.with_index_now(x, |ix| {
                for f in &fields {
                    for k in ix.lookup.refs.get(&f.name).and_then(|m| m.get(key)).into_iter().flatten() {
                        by.push(Referrer { entity: x.name.clone(), key: k.clone(), field: f.name.clone() });
                    }
                }
            })?;
        }
        Ok(by)
    }

    /// Delete a record that no record points at (restrict, §11), if `expected` still holds.
    pub fn delete(&self, entity: &str, key: &str, expected: &Patch) -> Result<()> {
        let e = self.entity(entity)?;
        self.locked(|| {
            let (rel, _) = self.path_of(e, key)?;
            if self.read_text(e, key)?.is_none() {
                return Err(Error::NotFound { entity: e.name.clone(), key: key.to_string() });
            }
            if !expected.is_empty() {
                let cur = self.read_fields(e, key)?;
                for (k, v) in expected {
                    if norm(cur.get(k)) != norm(v.as_ref()) {
                        return Err(Error::Conflict {
                            key: key.to_string(),
                            field: k.clone(),
                            expected: v.clone(),
                            actual: cur.get(k).cloned(),
                        });
                    }
                }
            }
            let by = self.referrers(&e.name, key)?;
            if !by.is_empty() {
                return Err(Error::Referenced { key: key.to_string(), by });
            }
            self.write_record(e, &rel, None, false).map(|_| ())
        })
    }

    /// True when walking the template's folders in name order visits keys in key order (§10): no bucket, and slices
    /// that follow each other from the key's start (a timekey may skip its fixed `-` at 8 and 15).
    fn key_ordered(e: &Entity) -> bool {
        // a folder that holds another entity's records too is read through the index
        if e.shares_folder() {
            return false;
        }
        let mut end = 0;
        for p in &e.file.parts {
            match p {
                Part::Bucket | Part::Owner(_) => return false,
                Part::Slice(a, b) => {
                    let gap_ok = *a == end || (e.key_kind == KeyKind::Time && (end..*a).all(|i| i == 8 || i == 15));
                    if !gap_ok {
                        return false;
                    }
                    end = *b;
                }
                Part::Lit(_) | Part::Key => {}
            }
        }
        true
    }

    /// The greatest timekey of an entity: from the end of its folders when its template is in key order, else from
    /// its index. A file whose name is not a timekey is passed over.
    fn last_timekey(&self, e: &Entity) -> Result<Option<String>> {
        if Self::key_ordered(e) && !self.is_staged() {
            let mut skip = 0;
            let mut out = Vec::new();
            Self::visit(&self.root.join(e.file.folder()), &mut skip, 1, true, &key::is_timekey, &mut out)?;
            return Ok(out.pop());
        }
        self.with_index_now(e, |ix| ix.entries.keys().rev().find(|k| key::is_timekey(k)).cloned())
    }

    /// Keys in key order, or its reverse, from `offset`, `limit + 1` at most, reading only folder and file names
    /// (§10). A key-ordered template puts records only in its deepest folders, so a folder's files and its
    /// subfolders never interleave.
    fn walk_keys(&self, e: &Entity, offset: usize, want: usize, desc: bool) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let mut skip = offset;
        Self::visit(&self.root.join(e.file.folder()), &mut skip, want, desc, &|_| true, &mut out)?;
        Ok(out)
    }

    fn visit(
        dir: &Path,
        skip: &mut usize,
        want: usize,
        desc: bool,
        accept: &dyn Fn(&str) -> bool,
        out: &mut Vec<String>,
    ) -> Result<()> {
        let mut dirs = Vec::new();
        let mut keys = Vec::new();
        let entries = match fs::read_dir(dir) {
            Ok(x) => x,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(Error::io(dir, "read_dir", e)),
        };
        for entry in entries {
            let entry = entry.map_err(|e| Error::io(dir, "read_dir", e))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let ty = entry.file_type().map_err(|e| Error::io(&entry.path(), "stat", e))?;
            if ty.is_dir() {
                dirs.push(name);
            } else if ty.is_file()
                && name != "index.md"
                && let Some(k) = name.strip_suffix(".md")
            {
                keys.push(key::nfc(k).into_owned());
            }
        }
        keys.sort();
        // the two forms of one name (NFC and NFD, which Linux keeps as two files) are one key: counted once, the
        // other file reported by check (§5)
        keys.dedup();
        dirs.sort();
        if desc {
            keys.reverse();
            dirs.reverse();
        }
        for k in keys {
            if out.len() >= want {
                return Ok(());
            }
            if !accept(&k) {
                continue;
            }
            if *skip > 0 {
                *skip -= 1;
            } else {
                out.push(k);
            }
        }
        for d in dirs {
            if out.len() >= want {
                return Ok(());
            }
            Self::visit(&dir.join(d), skip, want, desc, accept, out)?;
        }
        Ok(())
    }

    /// How many records `list` would page through with this filter (§8): the records whose file does not read
    /// count too, as they keep their place in a list. Without a filter, a key-ordered template is counted by its
    /// file names, and a watched store by its index in memory.
    pub fn count(&self, entity: &str, filter: &[(String, Pred)]) -> Result<usize> {
        self.not_migrating()?;
        self.caught_up()?;
        let e = self.entity(entity)?;
        Self::check_filter(e, filter)?;
        if filter.is_empty() && self.cache.is_none() && Self::key_ordered(e) {
            let mut skip = 0;
            let mut out = Vec::new();
            Self::visit(&self.root.join(e.file.folder()), &mut skip, usize::MAX, false, &|_| true, &mut out)?;
            return Ok(out.len());
        }
        self.with_index(e, |ix| {
            if filter.is_empty() {
                return ix.entries.len();
            }
            passing(ix, e, filter).count()
        })
    }

    /// `count`, split by the value of one frontmatter field that holds one value, in one pass: each value with
    /// its count, in the field's order, and last the records with no value (a file that does not read has none).
    /// The counts add up to `count` with the same filter.
    pub fn count_by(&self, entity: &str, filter: &[(String, Pred)], by: &str) -> Result<Vec<(Option<Value>, usize)>> {
        self.not_migrating()?;
        self.caught_up()?;
        let e = self.entity(entity)?;
        Self::check_filter(e, filter)?;
        match e.field(by) {
            Some(f) if f.place == Place::Front && !f.list => {}
            Some(f) if f.place == Place::Front => return Err(invalid("", by, "count_by_list")),
            _ => return Err(invalid("", by, "count_by_field")),
        }
        // a value as a hash key: a real by its bits, so that each value is one group
        #[derive(PartialEq, Eq, Hash)]
        enum K<'a> {
            Str(&'a str),
            Int(i64),
            Real(u64),
            Bool(bool),
            None,
        }
        self.with_index(e, |ix| {
            let mut groups: HashMap<K, (Option<&Value>, usize)> = HashMap::new();
            for (_, x) in passing(ix, e, filter) {
                let front = x.front.as_ref().ok();
                let v = norm(front.and_then(|f| f.get(by)));
                let k = match v {
                    Some(Value::Str(x)) => K::Str(x),
                    Some(Value::Int(x)) => K::Int(*x),
                    Some(Value::Real(x)) => K::Real(x.to_bits()),
                    Some(Value::Bool(x)) => K::Bool(*x),
                    // a field that holds one value holds no list
                    Some(Value::List(_)) | None => K::None,
                };
                groups.entry(k).or_insert((v, 0)).1 += 1;
            }
            let mut counts: Vec<(Option<&Value>, usize)> = groups.into_values().collect();
            counts.sort_by(|(a, _), (b, _)| match (a, b) {
                (Some(x), Some(y)) => cmp_value(x, y),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            });
            counts.into_iter().map(|(v, n)| (v.cloned(), n)).collect()
        })
    }

    /// A filter's fields are frontmatter fields, each with a predicate its type takes.
    fn check_filter(e: &Entity, filter: &[(String, Pred)]) -> Result<()> {
        for (name, pred) in filter {
            let f =
                e.field(name).filter(|f| f.place == Place::Front).ok_or_else(|| invalid("", name, "filter_field"))?;
            let ordered =
                matches!(f.ty, Type::Int | Type::Real | Type::Date | Type::Datetime | Type::Rank | Type::Text);
            match pred {
                Pred::Contains(_) if !f.list => return Err(invalid("", name, "filter_contains")),
                Pred::Range(..) if !ordered || f.list => return Err(invalid("", name, "filter_range")),
                _ => {}
            }
        }
        Ok(())
    }

    /// A page of records (§8): filter and order on frontmatter fields, `has_more` from one record more.
    pub fn list(&self, entity: &str, q: &Query) -> Result<Page> {
        self.not_migrating()?;
        self.caught_up()?;
        let e = self.entity(entity)?;
        Self::check_filter(e, &q.filter)?;
        // the key's own field orders by the key, in either direction
        let by_key = match &q.order {
            None => Some(false),
            Some((name, desc)) if *name == e.key_name => Some(*desc),
            Some(_) => None,
        };
        if let Some((name, _)) = &q.order
            && by_key.is_none()
            && e.field(name).is_none_or(|f| f.place != Place::Front || f.list)
        {
            return Err(invalid("", name, "order_field"));
        }
        let want = q.limit.saturating_add(1);
        let keys: Vec<String> = if let Some(desc) = by_key
            && q.filter.is_empty()
            && Self::key_ordered(e)
        {
            self.walk_keys(e, q.offset, want, desc)?
        } else {
            self.with_index(e, |ix| {
                let rows = passing(ix, e, &q.filter).map(|(k, x)| (k, x.front.as_ref().ok()));
                let page = |rows: &mut dyn Iterator<Item = (&String, Option<&Fields>)>| -> Vec<String> {
                    rows.skip(q.offset).take(want).map(|(k, _)| k.clone()).collect()
                };
                match (by_key, &q.order) {
                    // the index is in key order: the page is read off it, from the end when descending
                    (Some(true), _) => page(&mut rows.rev()),
                    (None, Some((name, desc))) => {
                        let mut rows: Vec<(&String, Option<&Fields>)> = rows.collect();
                        rows.sort_by(|(ka, a), (kb, b)| {
                            let va = a.and_then(|f| f.get(name));
                            let vb = b.and_then(|f| f.get(name));
                            let o = match (va, vb) {
                                (Some(x), Some(y)) if *desc => cmp_value(y, x),
                                (Some(x), Some(y)) => cmp_value(x, y),
                                // no value goes last in both directions
                                (Some(_), None) => Ordering::Less,
                                (None, Some(_)) => Ordering::Greater,
                                (None, None) => Ordering::Equal,
                            };
                            o.then_with(|| ka.cmp(kb))
                        });
                        page(&mut rows.into_iter())
                    }
                    _ => page(&mut rows.into_iter()),
                }
            })?
        };
        let has_more = keys.len() > q.limit;
        let keys = keys.into_iter().take(q.limit);
        if !e.is_inside() {
            let items = keys.map(|k| Item { record: self.read_fields(e, &k), key: k }).collect();
            return Ok(Page { items, has_more });
        }
        // a document is read and cut once for the records of the page that it holds
        let at = e.file.section_at().unwrap_or_default();
        let keys: Vec<String> = keys.collect();
        let paths: Vec<Option<String>> =
            self.with_index(e, |ix| keys.iter().map(|k| ix.entries.get(k).map(|x| x.path.clone())).collect())?;
        let mut docs: HashMap<String, doc::Doc> = HashMap::new();
        let mut items = Vec::with_capacity(keys.len());
        for (key, rel) in keys.into_iter().zip(paths) {
            let gone = || Error::NotFound { entity: e.name.clone(), key: key.clone() };
            let record = rel.ok_or_else(gone).and_then(|rel| {
                let (file, _) = split_inside(&rel);
                if !docs.contains_key(file) {
                    let text = self.file_text(file)?.ok_or_else(gone)?;
                    docs.insert(file.to_string(), doc::split(e.titles(), &text));
                }
                let text = docs[file].row(at, &key).ok_or_else(gone)?;
                record::parse_at(e, &rel, text).map_err(|m| Error::Malformed {
                    path: rel.clone(),
                    line: m.line,
                    col: m.col,
                    rule: m.rule,
                })
            });
            items.push(Item { key, record });
        }
        Ok(Page { items, has_more })
    }

    /// Where each state field of a record can go, and what each state requires that the record lacks (§4.5).
    pub fn next(&self, entity: &str, key: &str) -> Result<Vec<Next>> {
        self.not_migrating()?;
        self.caught_up()?;
        let e = self.entity(entity)?;
        let f = self.read_fields(e, key)?;
        let mut out = Vec::new();
        for m in self.schema.machines.iter().filter(|m| m.entity == e.name) {
            let from = match f.get(&m.field) {
                Some(Value::Str(s)) => Some(s.clone()),
                _ => None,
            };
            let targets: Vec<(String, Option<String>)> = match &from {
                Some(s) => m.edges.iter().filter(|x| x.from == *s).map(|x| (x.to.clone(), x.label.clone())).collect(),
                None => m.starts.iter().map(|s| (s.clone(), None)).collect(),
            };
            let to = targets
                .into_iter()
                .map(|(state, label)| {
                    let lacks = e
                        .fields
                        .iter()
                        .filter(|x| x.required_in.contains(&state) && norm(f.get(&x.name)).is_none())
                        .map(|x| x.name.clone())
                        .collect();
                    (state, label, lacks)
                })
                .collect();
            out.push(Next { field: m.field.clone(), from, to });
        }
        Ok(out)
    }
}

fn matches(v: Option<&Value>, p: &Pred) -> bool {
    let v = norm(v);
    match p {
        Pred::Missing => v.is_none(),
        Pred::In(vals) => v.is_some_and(|v| vals.contains(v)),
        Pred::Contains(x) => matches!(v, Some(Value::List(items)) if items.contains(x)),
        Pred::Range(lo, hi) => v.is_some_and(|v| {
            lo.as_ref().is_none_or(|lo| cmp_value(v, lo) != Ordering::Less)
                && hi.as_ref().is_none_or(|hi| cmp_value(v, hi) != Ordering::Greater)
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INDEX: &str = r#"# b

```mermaid
erDiagram
    card {
        %% file cards/{id}.md
        key id PK
        int n
    }
    decision {
        %% in {card} section 결정
        key id PK
    }
    card ||--o{ decision : card
```
"#;

    /// A person's editor saves `next` over `was`: whether it did. Where it can only look and then put, as any editor
    /// does on Windows, it may put its file over a write of the engine it has not seen.
    fn save(mine: &Path, path: &Path, next: &str, was: &str) -> bool {
        if cfg!(windows) {
            let tmp = mine.join("tmp");
            fs::write(&tmp, next).unwrap();
            return fs::read_to_string(path).is_ok_and(|t| t == was) && fs::rename(&tmp, path).is_ok();
        }
        fsio::replace_same(mine, path, next.as_bytes(), was.as_bytes()).unwrap()
    }

    #[test]
    fn saves_by_hand_and_writes_of_the_engine_lose_nothing() {
        saves_and_writes();
    }

    #[test]
    fn nor_where_two_files_cannot_change_places() {
        fsio::NO_EXCHANGE.set(true);
        saves_and_writes();
    }

    /// A person saves into the document during every write of the engine, each time at another moment of it: every
    /// save and every write is there at the end.
    fn saves_and_writes() {
        use std::sync::atomic::AtomicUsize;
        const WRITES: usize = 200;
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("index.md"), INDEX).unwrap();
        let st = Store::open(dir.path()).unwrap();
        st.insert("card", Some("K"), Fields::from([("n".into(), Value::Int(0))])).unwrap();
        let path = dir.path().join("cards/K.md");
        // the hand's own temporary file, on the same disk
        let mine = tempfile::tempdir().unwrap();
        // the writes begun, and the saves made: one save to a write, and no write begins before the save of the last
        let (begun, saved) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let reached = |of: &AtomicUsize, n: usize| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while of.load(AtomicOrdering::SeqCst) < n {
                assert!(std::time::Instant::now() < end, "the other side ended before {n}");
                std::thread::yield_now();
            }
        };
        std::thread::scope(|sc| {
            sc.spawn(|| {
                for n in 0..WRITES {
                    reached(&begun, n + 1);
                    std::thread::sleep(std::time::Duration::from_micros((n as u64 * 397) % 9000));
                    loop {
                        // the engine may hold it aside for an instant
                        let Ok(text) = fs::read_to_string(&path) else { continue };
                        let next = text.replacen(&format!("n: {n}\n"), &format!("n: {}\n", n + 1), 1);
                        assert_ne!(next, text, "save {n} is gone");
                        if save(mine.path(), &path, &next, &text) {
                            break;
                        }
                    }
                    saved.store(n + 1, AtomicOrdering::SeqCst);
                }
            });
            for i in 0..WRITES {
                reached(&saved, i);
                begun.store(i + 1, AtomicOrdering::SeqCst);
                st.insert("decision", Some(&format!("D{i}")), Fields::from([("card".into(), Value::Str("K".into()))]))
                    .unwrap();
            }
        });
        assert_eq!(st.get("card", "K").unwrap().fields["n"], Value::Int(WRITES as i64));
        let left = st.count("decision", &[]).unwrap();
        assert!(cfg!(windows) || left == WRITES, "{left} writes are left");
    }
    /// A save and a delete of one document at once: one of them wins, and the other is told. A delete never takes a
    /// save that it has not seen.
    #[test]
    fn a_delete_does_not_take_a_save_it_has_not_seen() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("index.md"), INDEX).unwrap();
        let st = Store::open(dir.path()).unwrap();
        let mine = tempfile::tempdir().unwrap();
        let n = |v: i64| Patch::from([("n".into(), Some(Value::Int(v)))]);
        let (mut saves, mut deletes) = (0, 0);
        // how long the hand waits: longer after a save that won, shorter after one that lost, so that the two meet
        let mut wait = 0i64;
        for i in 0..400 {
            let key = format!("K{i}");
            st.insert("card", Some(&key), Fields::from([("n".into(), Value::Int(0))])).unwrap();
            let path = dir.path().join(format!("cards/{key}.md"));
            let was = fs::read_to_string(&path).unwrap();
            let next = was.replacen("n: 0\n", "n: 1\n", 1);
            let start = std::sync::Barrier::new(2);
            let (saved, deleted) = std::thread::scope(|sc| {
                let hand = sc.spawn(|| {
                    start.wait();
                    let from = std::time::Instant::now();
                    while (from.elapsed().as_nanos() as i64) < wait {
                        std::hint::spin_loop();
                    }
                    save(mine.path(), &path, &next, &was)
                });
                start.wait();
                let deleted = match st.delete("card", &key, &n(0)) {
                    Ok(()) => true,
                    Err(Error::Conflict { .. }) => false,
                    Err(e) => panic!("{e}"),
                };
                (hand.join().unwrap(), deleted)
            });
            let left = fs::read_to_string(&path).ok();
            assert!(!saved || left.as_ref() == Some(&next), "{key}: the save is gone");
            assert!(saved || (deleted && left.is_none()), "{key}: saved {saved}, deleted {deleted}");
            // where the hand cannot look and put in one step, it may put its file after the delete
            assert!(cfg!(windows) || saved != deleted, "{key}: both were told they won");
            wait = (wait + if saved { 7_000 } else { -5_000 }).max(0);
            saves += u32::from(saved);
            deletes += u32::from(deleted);
        }
        println!("saves {saves} deletes {deletes} wait {wait}");
    }

    /// A writer that died with a document aside: the next look finds it, put back, unless a later one is there.
    #[test]
    fn a_document_left_aside_is_put_back() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("index.md"), INDEX).unwrap();
        let st = Store::open(dir.path()).unwrap();
        st.insert("card", Some("K"), Fields::from([("n".into(), Value::Int(7))])).unwrap();
        let path = st.root.join("cards/K.md");
        let text = fs::read_to_string(&path).unwrap();
        let n = || st.get("card", "K").unwrap().fields["n"].clone();
        for later in [false, true] {
            assert_eq!(fsio::take(&st.root, &path, text.as_bytes()).unwrap(), Some(true));
            assert!(!path.exists());
            if later {
                fs::write(&path, text.replace("n: 7", "n: 8")).unwrap();
            }
            assert_eq!(Store::open(dir.path()).unwrap().count("card", &[]).unwrap(), 1);
            assert_eq!(n(), Value::Int(if later { 8 } else { 7 }));
            assert!(path.exists());
        }
        st.delete("card", "K", &Patch::new()).unwrap();
        assert_eq!((path.exists(), st.count("card", &[]).unwrap()), (false, 0));
    }
}
