//! The index (design §10): per entity, each record's path, size, mtime, content hash and frontmatter values, kept in
//! `.flowmark/index/<entity>.idx`. It is derived (K1): any entry can be thrown away and read again from its file.
//!
//! A process that opens the store reads the index file once and stats every record; a file whose size or mtime
//! changed is read again, and so is a file whose mtime is not strictly before the scan that recorded it (the racy
//! rule of git), by its content hash. A long-lived process instead subscribes to the OS's change notifications
//! (`Watch`) and reads again only the paths they name; a notification that events were lost is itself an event,
//! and its consumer reads the whole tree again.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::doc;
use crate::error::{Error, Result};
use crate::fsio::{self, STATE_DIR};
use crate::record::{self, Malformed};
use crate::schema::{Entity, Place, Type, split_inside};
use crate::value::{self, Fields, Value};

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Relative to the store root, with `/`.
    pub path: String,
    pub size: u64,
    pub mtime_ns: u128,
    pub hash: u64,
    /// The file's identity on its volume (inode and device, or the Windows file index and volume), read when the
    /// file is read: it stays when the file is renamed or moved on its volume, so a file renamed by hand is known as
    /// the same record. `None` where the file system gives none.
    pub id: Option<file_id::FileId>,
    /// The frontmatter values, or why the file cannot be read.
    pub front: std::result::Result<Fields, Malformed>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EntityIndex {
    pub schema_hash: u64,
    /// When the scan that recorded these entries started.
    pub scanned_ns: u128,
    pub entries: BTreeMap<String, Entry>,
    /// Files whose key another file already holds: `(key, path)`.
    pub duplicates: Vec<(String, String)>,
    pub symlinks: Vec<String>,
    /// Derived from `entries`, for the write checks: each a single lookup instead of a pass over the entries.
    pub lookup: Lookup,
    /// The records whose file was renamed or moved since the last time they were taken (`Moves`).
    pub moves: Moves,
    /// For an entity kept inside documents (§4.4): each document, with its size and mtime when it was read and the
    /// keys it holds. Such a record's entry has no size, mtime or identity of its own; its hash is its text's.
    pub docs: BTreeMap<String, (u64, u128, Vec<String>)>,
}

/// What an update of the index saw come and go, and the renames it found in them: a key whose file is gone and a
/// new key whose file is the same file (§11). Not part of the index's meaning: two indexes of the same files are
/// equal whatever their moves.
#[derive(Debug, Clone, Default)]
pub struct Moves {
    gone: Vec<(String, Entry)>,
    came: Vec<String>,
    /// `(old key, new key)`, in the order found, until the store takes them to rewrite the links to the old key.
    pub renamed: Vec<(String, String)>,
    /// How each rename was known: `"id"` (the file's identity) or `"hash"` (its content), as `renamed` is.
    pub by: Vec<&'static str>,
    /// The keys whose file was read again, came or went since they were last taken: the files whose Links section
    /// the store reads again, and whether the problems may have changed.
    pub changed: Vec<String>,
    /// Every rename found, old key → its latest key, kept with the saved index: a link that an editor's stale
    /// buffer writes back to an old key is followed to the record's key now. An old key that a file holds again
    /// leaves it.
    pub history: BTreeMap<String, String>,
}

/// What `Cache::take_moves` hands the store for an entity.
#[derive(Debug, Clone, Default)]
pub struct Taken {
    /// `(old key, new key, how it was known)`.
    pub renamed: Vec<(String, String, &'static str)>,
    pub history: BTreeMap<String, String>,
    pub changed: Vec<String>,
}

impl Moves {
    /// Hand out what was found, keeping the history.
    pub fn take(&mut self) -> Taken {
        let r = std::mem::take(&mut self.renamed);
        let by = std::mem::take(&mut self.by);
        Taken {
            renamed: r.into_iter().zip(by).map(|((a, b), by)| (a, b, by)).collect(),
            history: self.history.clone(),
            changed: std::mem::take(&mut self.changed),
        }
    }
}

impl PartialEq for Moves {
    fn eq(&self, _: &Moves) -> bool {
        true
    }
}

/// The values the write checks look up (§8, §11), kept with the entries they come from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Lookup {
    /// `UK` field → value (as JSON) → the keys that hold it.
    pub unique: HashMap<String, HashMap<String, BTreeSet<String>>>,
    /// reference field → target key → the keys that point at it.
    pub refs: HashMap<String, HashMap<String, BTreeSet<String>>>,
    /// rank value → how many records hold it; the last is the greatest.
    pub ranks: BTreeMap<String, usize>,
    /// key folded (`key::fold`: NFC, lower case) → how many keys fold to it.
    pub folded: HashMap<String, usize>,
    /// The keys whose file is not at its template's path (`PROBLEMS.md`).
    pub misplaced: BTreeSet<String>,
    /// The keys whose file cannot be read (`PROBLEMS.md`).
    pub unreadable: BTreeSet<String>,
    /// frontmatter field → value (as JSON; each item of a list) → the keys that hold it: the records a filter's
    /// `in` or `contains` can match, so that a filtered read visits those alone.
    pub values: HashMap<String, HashMap<String, BTreeSet<String>>>,
}

/// A frontmatter value as it is compared for uniqueness: an empty list is no value.
pub fn unique_value(v: Option<&Value>) -> Option<String> {
    v.filter(|v| !matches!(v, Value::List(x) if x.is_empty())).map(|v| value::to_json(v).to_string())
}

/// The keys a reference value names.
pub fn ref_targets(v: Option<&Value>) -> Vec<&str> {
    match v {
        Some(Value::Str(s)) => vec![s.as_str()],
        Some(Value::List(v)) => {
            v.iter().filter_map(|x| if let Value::Str(s) = x { Some(s.as_str()) } else { None }).collect()
        }
        _ => Vec::new(),
    }
}

impl EntityIndex {
    fn note(&mut self, e: &Entity, key: &str, entry: &Entry, add: bool) {
        let folded = crate::key::fold(key);
        if add {
            *self.lookup.folded.entry(folded).or_default() += 1;
        } else if let Some(n) = self.lookup.folded.get_mut(&folded) {
            *n -= 1;
            if *n == 0 {
                self.lookup.folded.remove(&folded);
            }
        }
        let flag = |s: &mut BTreeSet<String>, on: bool| {
            if !on {
            } else if add {
                s.insert(key.to_string());
            } else {
                s.remove(key);
            }
        };
        let place = match &entry.front {
            Ok(f) => e.path_for(key, f),
            Err(_) => e.file.path_of(key),
        };
        // a file whose name is in NFD is at its place: its name is the key in another form (§5)
        flag(
            &mut self.lookup.misplaced,
            // a record inside a document is where its document is, and that is its owner's to report
            !e.is_inside()
                && place.is_none_or(|p| p != crate::key::nfc(&entry.path))
                && (e.file.owner().is_none() || entry.front.is_ok()),
        );
        flag(&mut self.lookup.unreadable, entry.front.is_err());
        let Ok(front) = &entry.front else { return };
        let set = |m: &mut HashMap<String, HashMap<String, BTreeSet<String>>>, field: &str, v: String| {
            let by = m.entry(field.to_string()).or_default();
            if add {
                by.entry(v).or_default().insert(key.to_string());
            } else if let Some(keys) = by.get_mut(&v) {
                keys.remove(key);
                if keys.is_empty() {
                    by.remove(&v);
                }
                if by.is_empty() {
                    m.remove(field);
                }
            }
        };
        for f in e.fields.iter().filter(|f| f.place == Place::Front) {
            match front.get(&f.name) {
                Some(Value::List(items)) => {
                    for x in items {
                        set(&mut self.lookup.values, &f.name, value::to_json(x).to_string());
                    }
                }
                Some(v) => set(&mut self.lookup.values, &f.name, value::to_json(v).to_string()),
                None => {}
            }
            if f.unique
                && let Some(v) = unique_value(front.get(&f.name))
            {
                set(&mut self.lookup.unique, &f.name, v);
            }
            if matches!(f.ty, Type::Ref(_)) {
                for t in ref_targets(front.get(&f.name)) {
                    set(&mut self.lookup.refs, &f.name, t.to_string());
                }
            }
            if f.ty == Type::Rank
                && let Some(Value::Str(r)) =
                    front.get(&f.name).filter(|v| matches!(v, Value::Str(r) if crate::key::is_rank(r)))
            {
                if add {
                    *self.lookup.ranks.entry(r.clone()).or_default() += 1;
                } else if let Some(n) = self.lookup.ranks.get_mut(r) {
                    *n -= 1;
                    if *n == 0 {
                        self.lookup.ranks.remove(r);
                    }
                }
            }
        }
    }

    /// Put `entry` under `key`, returning the entry it replaces.
    pub fn put(&mut self, e: &Entity, key: String, entry: Entry) -> Option<Entry> {
        let old = self.remove(e, &key);
        self.moves.changed.push(key.clone());
        match &old {
            None => self.moves.came.push(key.clone()),
            // the key's file is another file now (a save that writes a new file, or another file renamed onto it):
            // the old file may be under another key, and the new one may have been another key's
            Some(o) if o.id.is_some() && o.id != entry.id => {
                self.moves.gone.push((key.clone(), o.clone()));
                self.moves.came.push(key.clone());
            }
            Some(_) => {}
        }
        self.note(e, &key, &entry, true);
        self.entries.insert(key, entry);
        old
    }

    /// Take the entry of a key whose file is gone.
    pub fn take(&mut self, e: &Entity, key: &str) -> Option<Entry> {
        let old = self.remove(e, key)?;
        self.moves.changed.push(key.to_string());
        self.moves.gone.push((key.to_string(), old.clone()));
        Some(old)
    }

    fn remove(&mut self, e: &Entity, key: &str) -> Option<Entry> {
        let old = self.entries.remove(key)?;
        self.note(e, key, &old, false);
        Some(old)
    }

    /// Pair the keys that went with the keys that came, one to one: first by the file's identity, then by its
    /// content. A pair is a rename (`Moves::renamed`); what does not pair is no rename, and is not guessed.
    pub fn settle_moves(&mut self) {
        let gone = std::mem::take(&mut self.moves.gone);
        let came: Vec<String> =
            std::mem::take(&mut self.moves.came).into_iter().filter(|k| self.entries.contains_key(k)).collect();
        // a gone file is one whose key no longer holds it: the key is gone, or holds another file now
        let gone: Vec<(String, Entry)> =
            gone.into_iter().filter(|(k, x)| self.entries.get(k).is_none_or(|now| now.id != x.id)).collect();
        let mut used_came = vec![false; came.len()];
        let mut used_gone = vec![false; gone.len()];
        for (by, same) in [
            ("id", (&|a: &Entry, b: &Entry| a.id.is_some() && a.id == b.id) as &dyn Fn(&Entry, &Entry) -> bool),
            ("hash", &|a: &Entry, b: &Entry| a.hash == b.hash),
        ] {
            for (g, (old, ge)) in gone.iter().enumerate() {
                if used_gone[g] {
                    continue;
                }
                // a key is not renamed to itself: its file was saved anew
                let hits: Vec<usize> = (0..came.len())
                    .filter(|&c| !used_came[c] && came[c] != *old && same(ge, &self.entries[&came[c]]))
                    .collect();
                let [c] = hits[..] else { continue };
                // one to one: no other gone file is the same as the one that came
                let back =
                    gone.iter().enumerate().filter(|(g2, (_, x))| !used_gone[*g2] && same(x, &self.entries[&came[c]]));
                if back.count() != 1 {
                    continue;
                }
                used_gone[g] = true;
                used_came[c] = true;
                self.moves.renamed.push((old.clone(), came[c].clone()));
                self.moves.by.push(by);
            }
        }
        for (old, new) in self.moves.renamed.clone() {
            for v in self.moves.history.values_mut() {
                if *v == old {
                    *v = new.clone();
                }
            }
            self.moves.history.insert(old, new);
        }
        let entries = &self.entries;
        self.moves.history.retain(|o, n| !entries.contains_key(o) && o != n);
    }

    /// The greatest rank any record holds.
    pub fn last_rank(&self) -> Option<&str> {
        self.lookup.ranks.keys().next_back().map(String::as_str)
    }
}

/// FNV-1a, 64 bits: a content hash for the racy rule, not a security hash.
pub fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

fn now_ns() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
}

/// Changes to the entity's grammar make the old entries meaningless: the hash of the entity's schema and this
/// engine's version decides whether a saved index is used.
pub fn schema_hash(e: &Entity) -> u64 {
    fnv(format!("{}{e:?}", env!("CARGO_PKG_VERSION")).as_bytes())
}

fn stat(path: &Path) -> std::io::Result<(u64, u128)> {
    let m = fs::symlink_metadata(path)?;
    fsio::stat_of(&m).ok_or_else(|| std::io::Error::other("no mtime"))
}

fn front_of(e: &Entity, text: &str) -> std::result::Result<Fields, Malformed> {
    let mut f = record::parse(e, text)?;
    f.retain(|name, _| e.field(name).is_some_and(|x| x.place == Place::Front));
    Ok(f)
}

fn read_entry(root: &Path, e: &Entity, rel: &str) -> Result<Option<Entry>> {
    fsio::there(root, || read_entry_now(root, e, rel))
}

fn read_entry_now(root: &Path, e: &Entity, rel: &str) -> Result<Option<Entry>> {
    let p = root.join(rel);
    // stat before reading: a write after the stat makes the mtime newer, so the next scan reads the file again
    let (size, mtime_ns) = match stat(&p) {
        Ok(x) => x,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(Error::io(&p, "stat", err)),
    };
    let Some(bytes) = fsio::read(&p)? else { return Ok(None) };
    let id = file_id::get_file_id(&p).ok();
    Ok(Some(entry_of(e, rel, &bytes, size, mtime_ns, id)))
}

/// The entry of the record file at `rel` whose content is `bytes`.
fn entry_of(e: &Entity, rel: &str, bytes: &[u8], size: u64, mtime_ns: u128, id: Option<file_id::FileId>) -> Entry {
    let mut front = match std::str::from_utf8(bytes) {
        // the sections of records of other entities are not this record's
        Ok(t) if !e.holds.is_empty() => front_of(e, &doc::split(&e.holds, t).own),
        Ok(t) => front_of(e, t),
        Err(u) => Err(Malformed { line: 1, col: u.valid_up_to() + 1, rule: "utf8" }),
    };
    // the owner's key is the path's (§4.4)
    if let (Ok(f), Some(name)) = (&mut front, e.file.owner())
        && let Some((_, Some(owner))) = e.file.match_path(rel)
    {
        f.insert(name.to_string(), Value::Str(owner));
    }
    Entry { path: rel.to_string(), size, mtime_ns, hash: fnv(bytes), id, front }
}

/// The records of `e` inside a document.
struct Rows {
    size: u64,
    mtime_ns: u128,
    rows: Vec<(String, Entry)>,
}

/// The records of `e` in the text of the document at `rel`.
fn rows_of(e: &Entity, rel: &str, text: &str) -> Vec<(String, Entry)> {
    let Some(at) = e.file.section_at() else { return Vec::new() };
    let mut d = doc::split(e.titles(), text);
    let owner = e.file.owner_of_doc(rel);
    std::mem::take(&mut d.sections[at].rows)
        .into_iter()
        .map(|(k, t)| {
            let mut front = record::parse_inside(e, &t);
            if let Ok(f) = &mut front {
                f.retain(|name, _| e.field(name).is_some_and(|x| x.place == Place::Front));
                if let (Some(name), Some(o)) = (e.file.owner(), &owner) {
                    f.insert(name.to_string(), Value::Str(o.clone()));
                }
            }
            let path = format!("{rel}#{k}");
            (k, Entry { path, size: 0, mtime_ns: 0, hash: fnv(t.as_bytes()), id: None, front })
        })
        .collect()
}

/// Read the document at `rel`; `None` when it is gone. One that is not UTF-8 holds no record that can be read.
fn read_rows(root: &Path, e: &Entity, rel: &str) -> Result<Option<Rows>> {
    fsio::there(root, || read_rows_now(root, e, rel))
}

fn read_rows_now(root: &Path, e: &Entity, rel: &str) -> Result<Option<Rows>> {
    let p = root.join(rel);
    let gone = |err: &std::io::Error| err.kind() == std::io::ErrorKind::NotFound;
    let (size, mtime_ns) = match stat(&p) {
        Ok(x) => x,
        Err(err) if gone(&err) => return Ok(None),
        Err(err) => return Err(Error::io(&p, "stat", err)),
    };
    let Some(bytes) = fsio::read(&p)? else { return Ok(None) };
    let rows = std::str::from_utf8(&bytes).map(|t| rows_of(e, rel, t)).unwrap_or_default();
    Ok(Some(Rows { size, mtime_ns, rows }))
}

/// Bring the index to what the document at `rel` holds now (`None`: it is gone). Only the records that differ are put
/// or taken. `false`, with the index half done, when a key is held twice: a scan of every document settles it.
fn put_rows(root: &Path, e: &Entity, ix: &mut EntityIndex, rel: &str, now: Option<Rows>) -> bool {
    let had = ix.docs.remove(rel).map(|d| d.2).unwrap_or_default();
    let mut keys: Vec<String> = Vec::new();
    let (size, mtime_ns, rows) = now.map_or((0, 0, None), |r| (r.size, r.mtime_ns, Some(r.rows)));
    let here = rows.is_some();
    for (k, entry) in rows.into_iter().flatten() {
        if keys.contains(&k) {
            return false;
        }
        if let Some(x) = ix.entries.get(&k) {
            let other = split_inside(&x.path).0;
            // the other document may be this one before it was renamed
            if other != rel && root.join(other).exists() {
                return false;
            }
            if *x == entry {
                keys.push(k);
                continue;
            }
        }
        keys.push(k.clone());
        ix.put(e, k, entry);
    }
    for k in had {
        if !keys.contains(&k) && ix.entries.get(&k).is_some_and(|x| split_inside(&x.path).0 == rel) {
            ix.take(e, &k);
        }
    }
    if here {
        ix.docs.insert(rel.to_string(), (size, mtime_ns, keys));
    }
    true
}

/// `refresh` for an entity kept inside documents: the documents whose stat does not settle them are read again.
fn refresh_docs(root: &Path, e: &Entity, old: Option<EntityIndex>) -> Result<(EntityIndex, bool)> {
    let hash = schema_hash(e);
    let history = old.as_ref().map(|o| o.moves.history.clone()).unwrap_or_default();
    let old = old.filter(|o| o.schema_hash == hash && o.duplicates.is_empty());
    let fresh = old.is_none();
    let mut stale = fresh;
    let old_scanned = old.as_ref().map_or(0, |o| o.scanned_ns);
    let mut ix = old.unwrap_or_else(|| EntityIndex { schema_hash: hash, ..Default::default() });
    ix.moves.history = history.clone();
    ix.scanned_ns = now_ns();
    let scanned_ns = ix.scanned_ns;
    let (mut found, _) = fsio::walk_stat(root, e.file.folder())?;
    found.retain(|f| e.file.owner_of_doc(&f.rel).is_some());
    found.sort_by(|a, b| a.rel.cmp(&b.rel));
    let todo: Vec<&fsio::Found> = found
        .iter()
        .filter(|f| match (ix.docs.get(&f.rel), f.stat) {
            (Some(d), Some((size, mtime))) => !(d.0 == size && d.1 == mtime && mtime < old_scanned),
            _ => true,
        })
        .collect();
    let read = fsio::par_map(&todo, |f| read_rows(root, e, &f.rel));
    let mut clear = true;
    let gone: Vec<String> =
        ix.docs.keys().filter(|d| found.binary_search_by(|f| f.rel.as_str().cmp(d)).is_err()).cloned().collect();
    for (f, rows) in todo.into_iter().zip(read) {
        stale = true;
        clear &= put_rows(root, e, &mut ix, &f.rel, rows?);
    }
    for d in gone {
        stale = true;
        clear &= put_rows(root, e, &mut ix, &d, None);
    }
    if !clear {
        // a key held twice: from nothing, in the documents' order, the one at its owner's place or the first is the
        // record
        ix = EntityIndex { schema_hash: hash, scanned_ns, ..Default::default() };
        ix.moves.history = history;
        for f in &found {
            let Some(r) = read_rows(root, e, &f.rel)? else { continue };
            let mut keys = Vec::new();
            let placed = e.file.owner_of_doc(&f.rel).and_then(|o| e.file.doc_path(&o)).as_deref() == Some(&f.rel);
            for (k, entry) in r.rows {
                match ix.entries.get(&k).map(|x| x.path.clone()) {
                    Some(old) if !placed || split_inside(&old).0 == f.rel => ix.duplicates.push((k, entry.path)),
                    Some(old) => {
                        let at = e.file.match_path(&old).and_then(|(_, o)| e.file.doc_path(&o?));
                        if at.as_deref() == Some(split_inside(&old).0) {
                            ix.duplicates.push((k, entry.path));
                        } else {
                            ix.duplicates.push((k.clone(), old));
                            ix.put(e, k, entry);
                        }
                    }
                    None => {
                        keys.push(k.clone());
                        ix.put(e, k, entry);
                    }
                }
            }
            ix.docs.insert(f.rel.clone(), (r.size, r.mtime_ns, keys));
        }
        stale = true;
    }
    if fresh {
        ix.moves = Moves { history: std::mem::take(&mut ix.moves.history), ..Default::default() };
    }
    ix.settle_moves();
    Ok((ix, stale))
}

/// Bring the index to a file that is written but not yet on the disk (`Store::apply`): `rel` holds `text`, or is gone.
pub fn overlay(root: &Path, e: &Entity, ix: &mut EntityIndex, rel: &str, text: Option<&str>) {
    if e.is_inside() {
        if e.file.owner_of_doc(rel).is_some() {
            let now = text.map(|t| Rows { size: 0, mtime_ns: 0, rows: rows_of(e, rel, t) });
            put_rows(root, e, ix, rel, now);
        }
        return;
    }
    if rel.split('/').next() != Some(e.file.folder()) || !e.claims(rel) {
        return;
    }
    let Some(key) = rel.rsplit('/').next().and_then(|n| n.strip_suffix(".md")).map(crate::key::nfc) else { return };
    match text {
        Some(t) => {
            ix.put(e, key.into_owned(), entry_of(e, rel, t.as_bytes(), 0, 0, None));
        }
        None => {
            ix.take(e, &key);
        }
    }
}

fn insert(ix: &mut EntityIndex, e: &Entity, key: String, entry: Entry) {
    match ix.entries.get(&key) {
        // two files with one key: the one at the template's path is the record
        Some(old) if old.path != entry.path => {
            if e.file.match_path(&entry.path).is_some() {
                let old = ix.put(e, key.clone(), entry).map(|o| o.path).unwrap_or_default();
                ix.duplicates.push((key, old));
            } else {
                ix.duplicates.push((key, entry.path));
            }
        }
        _ => {
            ix.put(e, key, entry);
        }
    }
}

/// Scan an entity's folder, reusing the entries of `old` that the racy rule allows.
pub fn scan(root: &Path, e: &Entity, old: Option<&EntityIndex>) -> Result<EntityIndex> {
    refresh(root, e, old.cloned()).map(|(ix, _)| ix)
}

/// `scan` that takes the old index and changes it in place: an unchanged entry stays as it is, with its share of
/// the lookups, and only the files that changed, came or went are put or taken. Says whether the result differs
/// from `old` (an entry read again, added or gone, or a racy entry whose recheck moves the scan time).
pub fn refresh(root: &Path, e: &Entity, old: Option<EntityIndex>) -> Result<(EntityIndex, bool)> {
    if e.is_inside() {
        return refresh_docs(root, e, old);
    }
    let hash = schema_hash(e);
    // the old index is changed in place only when it holds no duplicate: which file of a key is the record then
    // depends on the order of the walk, which a scan from nothing settles
    let history = old.as_ref().map(|o| o.moves.history.clone()).unwrap_or_default();
    let old = old.filter(|o| o.schema_hash == hash && o.duplicates.is_empty());
    let mut stale = old.is_none();
    // a scan from nothing has nothing to compare with: what it finds came from no change
    let fresh = old.is_none();
    let old_scanned = old.as_ref().map_or(0, |o| o.scanned_ns);
    let mut ix = old.unwrap_or_else(|| EntityIndex { schema_hash: hash, ..Default::default() });
    ix.moves.history = history;
    ix.scanned_ns = now_ns();
    let (mut found, mut symlinks) = fsio::walk_stat(root, e.file.folder())?;
    found.retain(|f| e.claims(&f.rel));
    symlinks.sort();
    stale |= ix.symlinks != symlinks;
    ix.symlinks = symlinks;
    // the files the stat does not settle are read first, on several threads; the loop below applies them in the
    // walk's order, as it would read them
    let unsettled = |f: &fsio::Found| match (ix.entries.get(&f.key), f.stat) {
        (Some(x), Some((size, mtime))) => {
            !(x.path == f.rel && x.size == size && x.mtime_ns == mtime && mtime < old_scanned)
        }
        _ => true,
    };
    let todo: Vec<usize> = (0..found.len()).filter(|&i| unsettled(&found[i])).collect();
    let mut read: HashMap<usize, Result<Option<Entry>>> =
        todo.iter().copied().zip(fsio::par_map(&todo, |&i| read_entry(root, e, &found[i].rel))).collect();
    let mut seen: HashSet<&str> = HashSet::with_capacity(found.len());
    for (i, f) in found.iter().enumerate() {
        let first = seen.insert(f.key.as_str());
        let mut entry = read.remove(&i);
        let reuse = match (first.then(|| ix.entries.get(&f.key)).flatten(), f.stat) {
            (Some(x), Some((size, mtime))) if x.path == f.rel && x.size == size && x.mtime_ns == mtime => {
                if mtime < old_scanned {
                    true
                } else {
                    // racy: the file may have changed within the mtime's resolution after the old scan
                    stale = true;
                    let e2 = entry.take().unwrap_or_else(|| read_entry(root, e, &f.rel))?;
                    let same = e2.as_ref().is_some_and(|n| n.hash == x.hash);
                    entry = Some(Ok(e2));
                    same
                }
            }
            _ => false,
        };
        if reuse {
            continue;
        }
        stale = true;
        match entry.unwrap_or_else(|| read_entry(root, e, &f.rel))? {
            // a second file of a key goes through `insert`, which keeps the one at the template's path
            Some(entry) if !first => insert(&mut ix, e, f.key.clone(), entry),
            Some(entry) => {
                ix.put(e, f.key.clone(), entry);
            }
            None if first => {
                ix.take(e, &f.key);
                seen.remove(f.key.as_str());
            }
            None => {}
        }
    }
    // the entries that no file holds any more
    if ix.entries.len() != seen.len() {
        stale = true;
        let gone: Vec<String> = ix.entries.keys().filter(|k| !seen.contains(k.as_str())).cloned().collect();
        for k in gone {
            ix.take(e, &k);
        }
    }
    if fresh {
        ix.moves = Moves { history: std::mem::take(&mut ix.moves.history), ..Default::default() };
    }
    ix.settle_moves();
    Ok((ix, stale))
}

fn index_path(root: &Path, e: &Entity) -> PathBuf {
    root.join(STATE_DIR).join("index").join(format!("{}.idx", e.name))
}

/// The first bytes of an index file and the version of its layout.
const MAGIC: &[u8; 8] = b"FMIX\0\0\0\x04";

/// The index file: a flat binary layout, written and read in one pass (JSON took 180 ms to write and 145 ms to
/// read for 100,000 records). Integers are little-endian; a string is its length (u32) and its UTF-8 bytes.
struct Out(Vec<u8>);

impl Out {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u32(&mut self, v: usize) {
        self.0.extend_from_slice(&u32::try_from(v).unwrap_or(u32::MAX).to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u128(&mut self, v: u128) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn str(&mut self, v: &str) {
        self.u32(v.len());
        self.0.extend_from_slice(v.as_bytes());
    }
    fn value(&mut self, v: &Value) {
        match v {
            Value::Str(x) => {
                self.u8(0);
                self.str(x);
            }
            Value::Int(x) => {
                self.u8(1);
                self.0.extend_from_slice(&x.to_le_bytes());
            }
            Value::Real(x) => {
                self.u8(2);
                self.u64(x.to_bits());
            }
            Value::Bool(x) => {
                self.u8(3);
                self.u8(u8::from(*x));
            }
            Value::List(x) => {
                self.u8(4);
                self.u32(x.len());
                for v in x {
                    self.value(v);
                }
            }
        }
    }
}

/// Reads what `Out` wrote; `None` for anything else (a damaged or foreign file is read again from the records).
struct In<'a>(&'a [u8]);

impl<'a> In<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u32(&mut self) -> Option<usize> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?) as usize)
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn u128(&mut self) -> Option<u128> {
        Some(u128::from_le_bytes(self.take(16)?.try_into().ok()?))
    }
    fn str(&mut self) -> Option<&'a str> {
        let n = self.u32()?;
        std::str::from_utf8(self.take(n)?).ok()
    }
    fn value(&mut self) -> Option<Value> {
        Some(match self.u8()? {
            0 => Value::Str(self.str()?.to_string()),
            1 => Value::Int(i64::from_le_bytes(self.take(8)?.try_into().ok()?)),
            2 => Value::Real(f64::from_bits(self.u64()?)),
            3 => Value::Bool(self.u8()? != 0),
            4 => {
                let n = self.u32()?;
                let mut v = Vec::with_capacity(n.min(self.0.len()));
                for _ in 0..n {
                    v.push(self.value()?);
                }
                Value::List(v)
            }
            _ => return None,
        })
    }
}

fn to_disk(e: &Entity, ix: &EntityIndex) -> Vec<u8> {
    let mut o = Out(Vec::with_capacity(ix.entries.len() * 96));
    o.0.extend_from_slice(MAGIC);
    o.u64(ix.schema_hash);
    o.u128(ix.scanned_ns);
    o.u32(ix.entries.len());
    for (k, x) in &ix.entries {
        o.str(k);
        o.str(&x.path);
        o.u64(x.size);
        o.u128(x.mtime_ns);
        o.u64(x.hash);
        match x.id {
            None => o.u8(0),
            Some(file_id::FileId::Inode { device_id, inode_number }) => {
                o.u8(1);
                o.u64(device_id);
                o.u64(inode_number);
            }
            Some(file_id::FileId::LowRes { volume_serial_number, file_index }) => {
                o.u8(2);
                o.u64(u64::from(volume_serial_number));
                o.u64(file_index);
            }
            Some(file_id::FileId::HighRes { volume_serial_number, file_id }) => {
                o.u8(3);
                o.u64(volume_serial_number);
                o.u128(file_id);
            }
        }
        match &x.front {
            Ok(f) => {
                o.u8(0);
                o.u32(f.len());
                for (name, v) in f {
                    // a field is written as its place in the entity, which the schema hash pins
                    o.u32(e.fields.iter().position(|x| x.name == *name).unwrap_or(usize::MAX));
                    o.value(v);
                }
            }
            Err(m) => {
                o.u8(1);
                o.u32(m.line);
                o.u32(m.col);
                o.str(m.rule);
            }
        }
    }
    o.u32(ix.duplicates.len());
    for (k, p) in &ix.duplicates {
        o.str(k);
        o.str(p);
    }
    o.u32(ix.moves.history.len());
    for (a, b) in &ix.moves.history {
        o.str(a);
        o.str(b);
    }
    o.u32(ix.symlinks.len());
    for p in &ix.symlinks {
        o.str(p);
    }
    o.u32(ix.docs.len());
    for (p, (size, mtime, keys)) in &ix.docs {
        o.str(p);
        o.u64(*size);
        o.u128(*mtime);
        o.u32(keys.len());
        for k in keys {
            o.str(k);
        }
    }
    o.0
}

/// Rules are `&'static str`; an index read from disk can only name the rules this engine has.
fn known_rule(s: &str) -> &'static str {
    const RULES: &[&str] = &[
        "front_not_closed",
        "front_line",
        "undeclared_field",
        "field_twice",
        "undeclared_section",
        "section_twice",
        "text_before_section",
        "utf8",
        "string_not_closed",
        "string_escape",
        "type",
        "plain",
        "trailing",
        "list",
        "links_not_last",
        "link_line",
        "link_path",
        "link_label",
        "owner_in_links",
    ];
    RULES.iter().find(|r| **r == s).copied().unwrap_or("unknown")
}

fn from_disk(e: &Entity, bytes: &[u8]) -> Option<EntityIndex> {
    let mut i = In(bytes);
    if i.take(MAGIC.len())? != MAGIC {
        return None;
    }
    let mut ix = EntityIndex { schema_hash: i.u64()?, scanned_ns: i.u128()?, ..Default::default() };
    if ix.schema_hash != schema_hash(e) {
        return None;
    }
    for _ in 0..i.u32()? {
        let key = i.str()?.to_string();
        let path = i.str()?.to_string();
        let (size, mtime_ns, hash) = (i.u64()?, i.u128()?, i.u64()?);
        let id = match i.u8()? {
            0 => None,
            1 => Some(file_id::FileId::new_inode(i.u64()?, i.u64()?)),
            2 => Some(file_id::FileId::new_low_res(u32::try_from(i.u64()?).ok()?, i.u64()?)),
            3 => Some(file_id::FileId::new_high_res(i.u64()?, i.u128()?)),
            _ => return None,
        };
        let front = match i.u8()? {
            0 => {
                let mut f = Fields::new();
                for _ in 0..i.u32()? {
                    let name = &e.fields.get(i.u32()?)?.name;
                    f.insert(name.clone(), i.value()?);
                }
                Ok(f)
            }
            1 => Err(Malformed { line: i.u32()?, col: i.u32()?, rule: known_rule(i.str()?) }),
            _ => return None,
        };
        ix.put(e, key, Entry { path, size, mtime_ns, hash, id, front });
    }
    // a loaded index saw nothing come or go
    ix.moves = Moves::default();
    for _ in 0..i.u32()? {
        ix.duplicates.push((i.str()?.to_string(), i.str()?.to_string()));
    }
    for _ in 0..i.u32()? {
        let (a, b) = (i.str()?.to_string(), i.str()?.to_string());
        ix.moves.history.insert(a, b);
    }
    for _ in 0..i.u32()? {
        ix.symlinks.push(i.str()?.to_string());
    }
    for _ in 0..i.u32()? {
        let (p, size, mtime) = (i.str()?.to_string(), i.u64()?, i.u128()?);
        let n = i.u32()?;
        let keys = (0..n).map(|_| i.str().map(str::to_string)).collect::<Option<Vec<_>>>()?;
        ix.docs.insert(p, (size, mtime, keys));
    }
    i.0.is_empty().then_some(ix)
}

/// The saved index of an entity, if there is one this engine can use.
pub fn load(root: &Path, e: &Entity) -> Option<EntityIndex> {
    from_disk(e, &fs::read(index_path(root, e)).ok()?)
}

/// Save the index. A store whose `.flowmark/` cannot be made (read-only) keeps no index; that is not an error for
/// a read (§9), so the failure is returned for the caller to ignore.
pub fn save(root: &Path, e: &Entity, ix: &EntityIndex) -> Result<()> {
    let p = index_path(root, e);
    let dir = p.parent().unwrap_or(root);
    fs::create_dir_all(dir).map_err(|err| Error::io(dir, "create_dir", err))?;
    // the index is derived, so a plain temp-and-rename without the write lock is enough: two writers each write
    // a whole, correct index, and the later rename wins
    let tmp = dir.join(format!(".{}.{}", e.name, std::process::id()));
    fs::write(&tmp, to_disk(e, ix)).map_err(|err| Error::io(&tmp, "write", err))?;
    fs::rename(&tmp, &p).map_err(|err| Error::io(&p, "rename", err))?;
    // the JSON index of engines before the binary one
    let _ = fs::remove_file(p.with_extension("json"));
    Ok(())
}

/// What the change notifications have said since the cache last looked.
#[derive(Debug, Default)]
struct Dirty {
    /// Events were lost: every entity checks its files again, by stat and the racy rule.
    all: bool,
    /// How many times `all` was taken: an entity read before the latest one checks its files again.
    epoch: u64,
    /// The folders of the entities the cache holds: a notification outside them is no change of a held index (an
    /// entity read later starts from a full read), so it is not kept.
    folders: Vec<String>,
    /// The notified paths under those folders, relative to the root with `/` and the folder spelt as the schema
    /// spells it, each with whether a folder there must be walked (`Note::settle`).
    paths: HashMap<String, bool>,
    /// The entities held per folder, and for each entity the notified paths that another entity of its folder took
    /// first (entities share a folder when records are placed under their owner, §4.4): every entity of a folder
    /// sees each path.
    held: HashMap<String, Vec<String>>,
    later: HashMap<String, HashMap<String, bool>>,
    /// The cookies of `Cache::sync` whose notification has come.
    cookies: HashSet<PathBuf>,
}

/// One entity's index in the cache, and the `Dirty::epoch` it was read at. Each entity has its own lock, so
/// reading one entity's files waits for no other entity.
#[derive(Debug, Default)]
struct Slot {
    epoch: u64,
    ix: Option<EntityIndex>,
}

/// One notified path, and whether a folder at it is to be walked: true unless the notification says only that an
/// existing folder's content changed (Windows reports a folder whose entries changed as modified; each entry that
/// changed has a notification of its own). A folder made, moved or removed is walked, as are the kinds a stream
/// does not name.
#[derive(Debug, Clone)]
pub struct Note {
    pub path: PathBuf,
    pub settle: bool,
}

/// The in-memory index of a long-lived process, kept current by the OS's change notifications.
#[derive(Debug, Default)]
pub struct Cache {
    root: PathBuf,
    /// The file system folds case: a notification may spell a name as the disk does, not as the schema does.
    fold: bool,
    entities: Mutex<HashMap<String, Arc<Mutex<Slot>>>>,
    dirty: Mutex<Dirty>,
    /// Signalled by every notification, for a caller that waits for one.
    noted: Condvar,
    cookie: AtomicU64,
}

/// The name prefix of the cookies of `Cache::sync`. A cookie is a file in the root itself: the root is the
/// watched folder, so its notification never depends on a watch added later. (Linux's inotify watches a new folder
/// only once its creation is notified; a cookie written into a folder just made could come before that and never
/// be notified.) Watchman places its cookies the same way. A name that starts with a dot is no record (§3).
const COOKIE: &str = ".flowmark-cookie-";

/// How long a cookie is waited for. It comes in about 11 ms (measured, APFS).
const SILENT: std::time::Duration = std::time::Duration::from_secs(2);

/// `p` is a cookie of `Cache::sync` in `root`.
fn is_cookie(root: &Path, p: &Path) -> bool {
    p.parent() == Some(root) && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(COOKIE))
}

/// `a` and `b` name the same entry: equal, or equal but for case and normalization where the file system folds case.
fn same_name(a: &str, b: &str, fold: bool) -> bool {
    a == b || (fold && crate::key::fold(a) == crate::key::fold(b))
}

impl Cache {
    /// The cache of a watch of the store at `root` (canonical).
    fn new(root: &Path) -> Cache {
        // `.flowmark` exists (the watch made it), so its name in upper case finds it only where case folds
        let fold = root.join(STATE_DIR.to_ascii_uppercase()).exists();
        Cache { root: root.to_path_buf(), fold, ..Default::default() }
    }

    /// `p` relative to the root with `/`, its folder spelt as the held entity's, when it is under a held entity's
    /// folder.
    fn held_rel(&self, folders: &[String], p: &Path) -> Option<String> {
        let mut parts = p.components();
        for r in self.root.components() {
            let c = parts.next()?;
            if !same_name(&c.as_os_str().to_string_lossy(), &r.as_os_str().to_string_lossy(), self.fold) {
                return None;
            }
        }
        let mut rel: Vec<String> = parts.map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        let first = rel.first()?;
        let folder = folders.iter().find(|f| same_name(first, f, self.fold))?;
        rel[0] = folder.clone();
        Some(rel.join("/"))
    }

    fn note(&self, notes: Vec<Note>, rescan: bool, cookies: Vec<PathBuf>) {
        let mut d = self.dirty.lock().unwrap_or_else(|p| p.into_inner());
        d.all |= rescan;
        for n in notes {
            if let Some(rel) = self.held_rel(&d.folders, &n.path) {
                *d.paths.entry(rel).or_default() |= n.settle;
            }
        }
        d.cookies.extend(cookies);
        self.noted.notify_all();
    }

    /// Block until a notification has named `path`, under the folder of an entity the cache holds (or said events
    /// were lost). The notification wakes the waiter; `limit` is only the verdict for a notification that never
    /// comes, for a test that must end.
    pub fn wait_for(&self, path: &Path, limit: std::time::Duration) -> bool {
        let d = self.dirty.lock().unwrap_or_else(|p| p.into_inner());
        let Some(rel) = self.held_rel(&d.folders, path) else { return false };
        let (d, _) = self
            .noted
            .wait_timeout_while(d, limit, |d| !d.all && !d.paths.contains_key(&rel))
            .unwrap_or_else(|p| p.into_inner());
        d.all || d.paths.contains_key(&rel)
    }

    /// Say that events were lost, as the OS does on an overflow: the next read scans everything again.
    pub fn lost_events(&self) {
        self.note(Vec::new(), true, Vec::new());
    }

    /// Make every change made before this call known to the cache: write a cookie file and wait for its
    /// notification. A notification stream delivers in order, so the cookie's arrival means every earlier change
    /// has arrived (the cookie of watchman). A loss of events, which a full read settles, also ends the wait.
    ///
    /// The notification may never come (the folder is removed or moved away under the wait, or the OS drops it
    /// without a word), and no event says so. After `SILENT` that is taken as the loss it is: the next read checks
    /// every file by stat, so the answer is right either way, only slower. A store that is gone is an error.
    pub fn sync(&self, root: &Path) -> Result<()> {
        let n = self.cookie.fetch_add(1, Ordering::Relaxed);
        let p = root.join(format!("{COOKIE}{}-{n}", std::process::id()));
        let d = self.dirty.lock().unwrap_or_else(|p| p.into_inner());
        fs::write(&p, b"").map_err(|err| Error::io(&p, "write", err))?;
        let (mut d, silent) = self
            .noted
            .wait_timeout_while(d, SILENT, |d| !d.all && !d.cookies.contains(&p))
            .unwrap_or_else(|p| p.into_inner());
        d.all |= silent.timed_out();
        d.cookies.remove(&p);
        drop(d);
        let _ = fs::remove_file(&p);
        if silent.timed_out() {
            fs::metadata(root).map_err(|err| Error::io(root, "read_dir", err))?;
        }
        Ok(())
    }

    /// Run `f` on the current index of `e`, without copying it: the cached one with the notified paths read
    /// again, after a loss of events the cached one checked by stat, and at first the saved one checked by stat.
    pub fn with<T>(&self, root: &Path, e: &Entity, f: impl FnOnce(&EntityIndex) -> T) -> Result<T> {
        self.with_mut(root, e, |ix| f(ix))
    }

    fn with_mut<T>(&self, root: &Path, e: &Entity, f: impl FnOnce(&mut EntityIndex) -> T) -> Result<T> {
        let slot = self.entities.lock().unwrap_or_else(|p| p.into_inner()).entry(e.name.clone()).or_default().clone();
        let mut slot = slot.lock().unwrap_or_else(|p| p.into_inner());
        // the entity's notified paths are taken under its lock: a later caller finds them applied, not in flight
        let folder = e.file.folder();
        let (epoch, paths) = {
            let mut d = self.dirty.lock().unwrap_or_else(|p| p.into_inner());
            // held from now: a change after this is kept for the next read, and one before it is in the read below
            if !d.folders.iter().any(|f| f == folder) {
                d.folders.push(folder.to_string());
            }
            let names = d.held.entry(folder.to_string()).or_default();
            if !names.contains(&e.name) {
                names.push(e.name.clone());
            }
            if d.all {
                d.all = false;
                d.epoch += 1;
                d.paths.clear();
                d.later.clear();
            }
            let under = format!("{folder}/");
            let mut mine: Vec<(String, bool)> = d
                .paths
                .iter()
                .filter(|(p, _)| *p == folder || p.starts_with(&under))
                .map(|(p, s)| (p.clone(), *s))
                .collect();
            for (p, _) in &mine {
                d.paths.remove(p);
            }
            // kept for the other entities of the folder, and what they took first given to this one
            let others: Vec<String> = d.held[folder].iter().filter(|n| **n != e.name).cloned().collect();
            for o in others {
                let l = d.later.entry(o).or_default();
                for (p, settle) in &mine {
                    *l.entry(p.clone()).or_default() |= *settle;
                }
            }
            for (p, settle) in d.later.remove(&e.name).unwrap_or_default() {
                match mine.iter_mut().find(|(q, _)| *q == p) {
                    Some((_, s)) => *s |= settle,
                    None => mine.push((p, settle)),
                }
            }
            (d.epoch, mine)
        };
        let ix = match slot.ix.take().filter(|ix| ix.schema_hash == schema_hash(e)) {
            Some(mut ix) if slot.epoch == epoch => {
                if update_paths(root, e, &mut ix, &paths, self.fold)? {
                    ix
                } else {
                    refresh(root, e, Some(ix))?.0
                }
            }
            Some(ix) => refresh(root, e, Some(ix))?.0,
            None => {
                // a full read: saved, so that the next process that starts (a server, or a CLI) reads it
                // instead of every record
                let (ix, stale) = refresh(root, e, load(root, e))?;
                if stale {
                    let _ = save(root, e, &ix);
                }
                ix
            }
        };
        slot.epoch = epoch;
        Ok(f(slot.ix.insert(ix)))
    }

    /// The renames the index of `e` found since they were last taken (`Moves::renamed`), with how each was known,
    /// after the notified paths are applied.
    pub fn take_moves(&self, root: &Path, e: &Entity) -> Result<Taken> {
        self.with_mut(root, e, |ix| {
            let t = ix.moves.take();
            // the history is kept with the saved index, so that a process that starts after a rename has it
            if !t.renamed.is_empty() {
                let _ = save(root, e, ix);
            }
            t
        })
    }

    /// The current index of `e` (`with`), copied.
    pub fn get(&self, root: &Path, e: &Entity) -> Result<EntityIndex> {
        self.with(root, e, EntityIndex::clone)
    }
}

/// Bring the index up to the notified paths (relative, each with `Note::settle`). A record file is read again, or
/// its entry taken when it is gone. A folder is walked when it was made, moved or removed (or the path is gone and
/// may have been one): `refresh_under`. A folder whose content alone changed is left to the notifications of its
/// entries. `false` when a full scan of the entity must settle it (see `put_file` and `refresh_under`).
fn update_paths(root: &Path, e: &Entity, ix: &mut EntityIndex, paths: &[(String, bool)], fold: bool) -> Result<bool> {
    for (rel, settle) in paths {
        if rel.split('/').any(|s| s.starts_with('.')) {
            continue;
        }
        let name = rel.rsplit('/').next().unwrap_or("");
        let p = root.join(rel);
        if e.is_inside() {
            // a document is read again; a folder that came or went is settled by a scan, which stats the documents
            let doc = name.ends_with(".md") && name != "index.md";
            if doc && e.file.owner_of_doc(rel).is_none() {
                continue;
            }
            let twin = |d: &String| d != rel && crate::key::fold(d) == crate::key::fold(rel);
            let settled = if doc && !(fold && ix.docs.keys().any(twin)) {
                ix.duplicates.is_empty() && put_rows(root, e, ix, rel, read_rows(root, e, rel)?)
            } else {
                !doc && (p.is_file() || (!*settle && p.exists()))
            };
            if !settled {
                return Ok(false);
            }
            continue;
        }
        let settled = match name.strip_suffix(".md").filter(|_| name != "index.md") {
            Some(key) => put_file(root, e, ix, &crate::key::nfc(key), rel, fold)?,
            // a file that is not a record
            None if p.is_file() => true,
            None if *settle || !p.exists() => refresh_under(root, e, ix, rel)?,
            None => true,
        };
        if !settled {
            return Ok(false);
        }
    }
    ix.settle_moves();
    Ok(true)
}

/// Read the record file `rel` of `key` again, or take its entry when the file is gone. `false` when two files
/// hold the key (another path of it is in the index and its file is still there), or, where case folds, when the
/// key equals another indexed key but for case: the name the notification spells may be an old spelling that the
/// file system still opens, and only a walk reads names as the disk holds them.
fn put_file(root: &Path, e: &Entity, ix: &mut EntityIndex, key: &str, rel: &str, fold: bool) -> Result<bool> {
    // another entity's file in a shared folder
    if !e.claims(rel) {
        return Ok(true);
    }
    if ix.duplicates.iter().any(|(k, _)| k == key) {
        return Ok(false);
    }
    let folded = ix.lookup.folded.get(&crate::key::fold(key)).copied().unwrap_or(0);
    if fold && folded > usize::from(ix.entries.contains_key(key)) {
        return Ok(false);
    }
    match read_entry(root, e, rel)? {
        Some(entry) => {
            // the key's other file, unless it has moved here (its old path is gone)
            if ix.entries.get(key).is_some_and(|x| x.path != rel && root.join(&x.path).exists()) {
                return Ok(false);
            }
            ix.put(e, key.to_string(), entry);
        }
        None => {
            if ix.entries.get(key).is_some_and(|x| x.path == rel) {
                ix.take(e, key);
            }
        }
    }
    Ok(true)
}

/// `refresh` of the folder `rel` alone (gone or there): its files by stat and the racy rule, reading only those
/// that changed, came or that the rule doubts; the entries under it that no file of it holds are taken. `false`
/// when a full scan of the entity must settle it: a symbolic link under it (the scan reports it), or a key that two
/// files hold.
fn refresh_under(root: &Path, e: &Entity, ix: &mut EntityIndex, rel: &str) -> Result<bool> {
    let (mut found, symlinks) = fsio::walk_stat(root, rel)?;
    if !symlinks.is_empty() {
        return Ok(false);
    }
    found.retain(|f| e.claims(&f.rel));
    let keys: HashSet<&str> = found.iter().map(|f| f.key.as_str()).collect();
    if keys.len() != found.len() || found.iter().any(|f| ix.duplicates.iter().any(|(k, _)| *k == f.key)) {
        return Ok(false);
    }
    let old_scanned = ix.scanned_ns;
    let settled = |f: &fsio::Found| match (ix.entries.get(&f.key), f.stat) {
        (Some(x), Some((size, mtime))) => {
            x.path == f.rel && x.size == size && x.mtime_ns == mtime && mtime < old_scanned
        }
        _ => false,
    };
    let todo: Vec<&fsio::Found> = found.iter().filter(|f| !settled(f)).collect();
    let read = fsio::par_map(&todo, |f| read_entry(root, e, &f.rel));
    let under = format!("{rel}/");
    let gone: Vec<String> = ix
        .entries
        .iter()
        .filter(|(k, x)| x.path.starts_with(&under) && !keys.contains(k.as_str()))
        .map(|(k, _)| k.clone())
        .collect();
    for k in gone {
        ix.take(e, &k);
    }
    for (f, entry) in todo.into_iter().zip(read) {
        match entry? {
            Some(entry) => {
                if ix.entries.get(&f.key).is_some_and(|x| x.path != f.rel && root.join(&x.path).exists()) {
                    return Ok(false);
                }
                ix.put(e, f.key.clone(), entry);
            }
            None => {
                if ix.entries.get(&f.key).is_some_and(|x| x.path == f.rel) {
                    ix.take(e, &f.key);
                }
            }
        }
    }
    Ok(true)
}

/// A subscription to the OS's change notifications for a store (§10). Dropping it ends the subscription.
/// Told of the changes of a watched store: the changed paths, and whether events were lost.
pub type Listener = Box<dyn Fn(Vec<PathBuf>, bool) + Send + 'static>;

pub struct Watch {
    _watcher: notify::RecommendedWatcher,
    pub cache: Arc<Cache>,
}

impl Watch {
    /// Subscribe before the first scan, so no change between the two is missed.
    pub fn start(root: &Path) -> Result<Watch> {
        Watch::start_with(root, None)
    }

    /// `start`, and also tell `listener` of each change after the index has noted it: the changed paths outside
    /// `.flowmark/`, and whether events were lost (then every record may have changed).
    pub fn start_with(root: &Path, listener: Option<Listener>) -> Result<Watch> {
        use notify::Watcher;
        let state = root.join(STATE_DIR);
        fs::create_dir_all(&state).map_err(|err| Error::io(&state, "create_dir", err))?;
        let cache = Arc::new(Cache::new(root));
        let c = Arc::clone(&cache);
        let at = root.to_path_buf();
        let mut watcher = notify::recommended_watcher(move |ev: notify::Result<notify::Event>| match ev {
            Ok(ev) => {
                use notify::EventKind::{Access, Modify};
                use notify::event::AccessKind::Close;
                use notify::event::AccessMode::Write;
                use notify::event::ModifyKind::{Any, Data, Metadata};
                let rescan = ev.need_rescan();
                // an open or a read changes nothing (Linux's inotify reports them, the engine's own reads among
                // them, which would otherwise read folders again on every request); a file closed after writing
                // is a change
                if matches!(ev.kind, Access(_)) && !matches!(ev.kind, Access(Close(Write))) && !rescan {
                    return;
                }
                let settle = !matches!(ev.kind, Modify(Any | Data(_) | Metadata(_)));
                let (mine, paths): (Vec<PathBuf>, Vec<PathBuf>) =
                    ev.paths.into_iter().filter(|p| !p.starts_with(&state)).partition(|p| is_cookie(&at, p));
                let told = (rescan || !paths.is_empty()).then(|| paths.clone());
                if rescan || !paths.is_empty() || !mine.is_empty() {
                    let notes = paths.into_iter().map(|path| Note { path, settle }).collect();
                    c.note(notes, rescan, mine);
                }
                if let (Some(l), Some(paths)) = (&listener, told) {
                    l(paths, rescan);
                }
            }
            // an error of the notification stream means events may be lost: read everything again
            Err(_) => {
                c.note(Vec::new(), true, Vec::new());
                if let Some(l) = &listener {
                    l(Vec::new(), true);
                }
            }
        })
        .map_err(|e| Error::io(root, "watch", std::io::Error::other(e.to_string())))?;
        watcher
            .watch(root, notify::RecursiveMode::Recursive)
            .map_err(|e| Error::io(root, "watch", std::io::Error::other(e.to_string())))?;
        // a stream just started can deliver a cookie before changes made earlier than it (FSEvents, under load):
        // the start returns once a cookie has come back, and from then the cookie of `Cache::sync` is in order
        cache.sync(root)?;
        Ok(Watch { _watcher: watcher, cache })
    }
}

/// The current index of `e`, with or without a watch.
pub fn current(root: &Path, e: &Entity, cache: Option<&Cache>) -> Result<EntityIndex> {
    if let Some(c) = cache {
        return c.get(root, e);
    }
    let (ix, stale) = refresh(root, e, load(root, e))?;
    if stale {
        // a read-only store keeps no index (§9)
        let _ = save(root, e, &ix);
    }
    Ok(ix)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A notification that never comes does not hold the caller: everything is read again, and a store that is gone
    /// is an error.
    #[test]
    fn a_silent_stream_ends_the_wait() {
        let dir = tempfile::tempdir().unwrap();
        // a cache that no watch feeds
        let cache = Cache::new(dir.path());
        cache.sync(dir.path()).unwrap();
        assert!(cache.dirty.lock().unwrap().all);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0, "no cookie is left");
        let root = dir.path().join("store");
        fs::create_dir(&root).unwrap();
        let cache = Cache::new(&root);
        std::thread::scope(|sc| {
            let waiting = sc.spawn(|| cache.sync(&root));
            while fs::read_dir(&root).unwrap().count() == 0 {
                std::thread::yield_now();
            }
            fs::remove_dir_all(&root).unwrap();
            assert!(matches!(waiting.join().unwrap(), Err(Error::Io { .. })));
        });
    }
}
