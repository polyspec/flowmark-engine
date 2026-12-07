//! The index (design §10): per entity, each record's path, size, mtime, content hash and frontmatter values, kept in
//! `.flowmark/index/<entity>.json`. It is derived (K1): any entry can be thrown away and read again from its file.
//!
//! A process that opens the store reads the index file once and stats every record; a file whose size or mtime
//! changed is read again, and so is a file whose mtime is not strictly before the scan that recorded it (the racy
//! rule of git), by its content hash. A long-lived process instead subscribes to the OS's change notifications
//! (`Watch`) and reads again only the paths they name; a notification that events were lost is itself an event,
//! and its consumer reads the whole tree again.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value as Json, json};

use crate::error::{Error, Result};
use crate::fsio::{self, STATE_DIR};
use crate::record::{self, Malformed};
use crate::schema::{Entity, Place};
use crate::value::{self, Fields};

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Relative to the store root, with `/`.
    pub path: String,
    pub size: u64,
    pub mtime_ns: u128,
    pub hash: u64,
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
    let mtime = m.modified()?.duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    Ok((m.len(), mtime))
}

fn front_of(e: &Entity, text: &str) -> std::result::Result<Fields, Malformed> {
    let mut f = record::parse(e, text)?;
    f.retain(|name, _| e.field(name).is_some_and(|x| x.place == Place::Front));
    Ok(f)
}

fn read_entry(root: &Path, e: &Entity, rel: &str) -> Result<Option<Entry>> {
    let p = root.join(rel);
    // stat before reading: a write after the stat makes the mtime newer, so the next scan reads the file again
    let (size, mtime_ns) = match stat(&p) {
        Ok(x) => x,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(Error::io(&p, "stat", err)),
    };
    let bytes = match fs::read(&p) {
        Ok(b) => b,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(Error::io(&p, "read", err)),
    };
    let front = match std::str::from_utf8(&bytes) {
        Ok(t) => front_of(e, t),
        Err(u) => Err(Malformed { line: 1, col: u.valid_up_to() + 1, rule: "utf8" }),
    };
    Ok(Some(Entry { path: rel.to_string(), size, mtime_ns, hash: fnv(&bytes), front }))
}

fn insert(ix: &mut EntityIndex, e: &Entity, key: String, entry: Entry) {
    match ix.entries.get(&key) {
        // two files with one key: the one at the template's path is the record
        Some(old) if old.path != entry.path => {
            if e.file.path_of(&key).as_deref() == Some(entry.path.as_str()) {
                let old = ix.entries.insert(key.clone(), entry).map(|o| o.path).unwrap_or_default();
                ix.duplicates.push((key, old));
            } else {
                ix.duplicates.push((key, entry.path));
            }
        }
        _ => {
            ix.entries.insert(key, entry);
        }
    }
}

/// Scan an entity's folder, reusing the entries of `old` that the racy rule allows.
pub fn scan(root: &Path, e: &Entity, old: Option<&EntityIndex>) -> Result<EntityIndex> {
    refresh(root, e, old.cloned()).map(|(ix, _)| ix)
}

/// `scan` that takes the old index, moving its entries instead of copying them, and says whether the result
/// differs from it (an entry read again, added or gone, or a racy entry whose recheck moves the scan time).
pub fn refresh(root: &Path, e: &Entity, old: Option<EntityIndex>) -> Result<(EntityIndex, bool)> {
    let hash = schema_hash(e);
    let mut old = old.filter(|o| o.schema_hash == hash);
    let old_scanned = old.as_ref().map_or(0, |o| o.scanned_ns);
    let scanned_ns = now_ns();
    let w = fsio::walk(root, e.file.folder())?;
    let mut symlinks = w.symlinks;
    symlinks.sort();
    let mut stale = old.as_ref().is_none_or(|o| o.symlinks != symlinks || !o.duplicates.is_empty());
    let mut ix = EntityIndex { schema_hash: hash, scanned_ns, symlinks, ..Default::default() };
    for (rel, key) in w.records {
        let p = root.join(&rel);
        let prior = old.as_mut().and_then(|o| o.entries.remove(&key));
        let reuse = match (prior, stat(&p)) {
            (Some(x), Ok((size, mtime))) if x.path == rel && x.size == size && x.mtime_ns == mtime => {
                if mtime < old_scanned {
                    Some(x)
                } else {
                    // racy: the file may have changed within the mtime's resolution after the old scan
                    stale = true;
                    let bytes = fs::read(&p).map_err(|err| Error::io(&p, "read", err))?;
                    (fnv(&bytes) == x.hash).then_some(x)
                }
            }
            _ => None,
        };
        let entry = match reuse {
            Some(x) => Some(x),
            None => {
                stale = true;
                read_entry(root, e, &rel)?
            }
        };
        if let Some(entry) = entry {
            insert(&mut ix, e, key, entry);
        }
    }
    // an entry of the old index that no file holds any more
    stale |= old.is_some_and(|o| !o.entries.is_empty()) || !ix.duplicates.is_empty();
    Ok((ix, stale))
}

fn index_path(root: &Path, e: &Entity) -> PathBuf {
    root.join(STATE_DIR).join("index").join(format!("{}.json", e.name))
}

fn to_disk(ix: &EntityIndex) -> Json {
    let entries: serde_json::Map<String, Json> = ix
        .entries
        .iter()
        .map(|(k, x)| {
            let front = match &x.front {
                Ok(f) => json!({ "ok": value::fields_to_json(f) }),
                Err(m) => json!({ "err": [m.line, m.col, m.rule] }),
            };
            (k.clone(), json!([x.path, x.size, x.mtime_ns.to_string(), x.hash.to_string(), front]))
        })
        .collect();
    json!({
        "schema": ix.schema_hash.to_string(),
        "scanned_ns": ix.scanned_ns.to_string(),
        "entries": entries,
        "duplicates": ix.duplicates,
        "symlinks": ix.symlinks,
    })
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
    ];
    RULES.iter().find(|r| **r == s).copied().unwrap_or("unknown")
}

fn from_disk(e: &Entity, j: &Json) -> Option<EntityIndex> {
    let num = |v: &Json| v.as_str()?.parse::<u128>().ok();
    let mut ix = EntityIndex {
        schema_hash: j["schema"].as_str()?.parse().ok()?,
        scanned_ns: num(&j["scanned_ns"])?,
        ..Default::default()
    };
    for (k, x) in j["entries"].as_object()? {
        let front = if let Some(m) = x[4].get("err") {
            Err(Malformed {
                line: m[0].as_u64()? as usize,
                col: m[1].as_u64()? as usize,
                rule: known_rule(m[2].as_str()?),
            })
        } else {
            let mut f = Fields::new();
            for (name, v) in x[4].get("ok")?.as_object()? {
                f.insert(name.clone(), value::from_json(e.field(name)?, v).ok()?);
            }
            Ok(f)
        };
        let entry = Entry {
            path: x[0].as_str()?.to_string(),
            size: x[1].as_u64()?,
            mtime_ns: num(&x[2])?,
            hash: x[3].as_str()?.parse().ok()?,
            front,
        };
        ix.entries.insert(k.clone(), entry);
    }
    let pairs = |v: &Json| -> Option<Vec<(String, String)>> {
        v.as_array()?.iter().map(|p| Some((p[0].as_str()?.to_string(), p[1].as_str()?.to_string()))).collect()
    };
    ix.duplicates = pairs(&j["duplicates"])?;
    ix.symlinks = j["symlinks"].as_array()?.iter().map(|s| s.as_str().map(String::from)).collect::<Option<_>>()?;
    Some(ix)
}

/// The saved index of an entity, if there is one this engine can use.
pub fn load(root: &Path, e: &Entity) -> Option<EntityIndex> {
    let text = fs::read_to_string(index_path(root, e)).ok()?;
    let j: Json = serde_json::from_str(&text).ok()?;
    from_disk(e, &j).filter(|ix| ix.schema_hash == schema_hash(e))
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
    fs::write(&tmp, to_disk(ix).to_string()).map_err(|err| Error::io(&tmp, "write", err))?;
    fs::rename(&tmp, &p).map_err(|err| Error::io(&p, "rename", err))
}

/// What the change notifications have said since the cache last looked.
#[derive(Debug, Default)]
struct Dirty {
    /// Events were lost, or the schema file changed: read everything again.
    all: bool,
    paths: HashSet<PathBuf>,
}

/// The in-memory index of a long-lived process, kept current by the OS's change notifications.
#[derive(Debug, Default)]
pub struct Cache {
    entities: Mutex<HashMap<String, EntityIndex>>,
    dirty: Mutex<Dirty>,
    /// Signalled by every notification, for a caller that waits for one.
    noted: Condvar,
}

impl Cache {
    fn note(&self, paths: impl IntoIterator<Item = PathBuf>, rescan: bool) {
        let mut d = self.dirty.lock().unwrap_or_else(|p| p.into_inner());
        d.all |= rescan;
        d.paths.extend(paths);
        self.noted.notify_all();
    }

    /// Block until a notification has named `path` (or said events were lost). The notification wakes the waiter;
    /// `limit` is only the verdict for a notification that never comes, for a test that must end.
    pub fn wait_for(&self, path: &Path, limit: std::time::Duration) -> bool {
        let d = self.dirty.lock().unwrap_or_else(|p| p.into_inner());
        let (d, _) = self
            .noted
            .wait_timeout_while(d, limit, |d| !d.all && !d.paths.iter().any(|p| p == path))
            .unwrap_or_else(|p| p.into_inner());
        d.all || d.paths.iter().any(|p| p == path)
    }

    /// Say that events were lost, as the OS does on an overflow: the next read scans everything again.
    pub fn lost_events(&self) {
        self.note([], true);
    }

    /// The current index of `e`: the cached one with the notified paths read again, or a full scan.
    pub fn get(&self, root: &Path, e: &Entity) -> Result<EntityIndex> {
        let folder = root.join(e.file.folder());
        let (all, paths) = {
            let mut d = self.dirty.lock().unwrap_or_else(|p| p.into_inner());
            let mine: Vec<PathBuf> = d.paths.iter().filter(|p| p.starts_with(&folder)).cloned().collect();
            for p in &mine {
                d.paths.remove(p);
            }
            let all = d.all;
            if all {
                d.all = false;
                d.paths.clear();
                self.entities.lock().unwrap_or_else(|p| p.into_inner()).clear();
            }
            (all, mine)
        };
        let mut ents = self.entities.lock().unwrap_or_else(|p| p.into_inner());
        let cached = ents.get(&e.name).filter(|ix| !all && ix.schema_hash == schema_hash(e)).cloned();
        let ix = match cached {
            Some(mut ix) => {
                if update_paths(root, e, &mut ix, &paths)? {
                    ix
                } else {
                    refresh(root, e, Some(ix))?.0
                }
            }
            None => refresh(root, e, load(root, e))?.0,
        };
        ents.insert(e.name.clone(), ix.clone());
        Ok(ix)
    }
}

/// Read again the files a notification named. `false` when a named path is a folder, or names no record and no
/// file: a moved or removed folder, which a full scan of the entity settles.
fn update_paths(root: &Path, e: &Entity, ix: &mut EntityIndex, paths: &[PathBuf]) -> Result<bool> {
    for p in paths {
        let Ok(rel) = p.strip_prefix(root) else { continue };
        let rel = rel.to_string_lossy().replace('\\', "/");
        let name = rel.rsplit('/').next().unwrap_or("");
        if name.starts_with('.') || rel.split('/').any(|s| s.starts_with('.')) {
            continue;
        }
        let Some(key) = name.strip_suffix(".md").filter(|_| name != "index.md") else {
            if p.is_dir() || !p.exists() {
                return Ok(false);
            }
            continue;
        };
        match read_entry(root, e, &rel)? {
            Some(entry) => {
                ix.duplicates.retain(|(_, d)| *d != rel);
                insert(ix, e, key.to_string(), entry);
            }
            None => {
                if ix.entries.get(key).is_some_and(|x| x.path == rel) {
                    ix.entries.remove(key);
                }
                ix.duplicates.retain(|(_, d)| *d != rel);
            }
        }
    }
    Ok(true)
}

/// A subscription to the OS's change notifications for a store (§10). Dropping it ends the subscription.
pub struct Watch {
    _watcher: notify::RecommendedWatcher,
    pub cache: Arc<Cache>,
}

impl Watch {
    /// Subscribe before the first scan, so no change between the two is missed.
    pub fn start(root: &Path) -> Result<Watch> {
        use notify::Watcher;
        let cache = Arc::new(Cache::default());
        let c = Arc::clone(&cache);
        let state = root.join(STATE_DIR);
        let mut watcher = notify::recommended_watcher(move |ev: notify::Result<notify::Event>| match ev {
            Ok(ev) => {
                let rescan = ev.need_rescan();
                let paths: Vec<PathBuf> = ev.paths.into_iter().filter(|p| !p.starts_with(&state)).collect();
                if rescan || !paths.is_empty() {
                    c.note(paths, rescan);
                }
            }
            // an error of the notification stream means events may be lost: read everything again
            Err(_) => c.note([], true),
        })
        .map_err(|e| Error::io(root, "watch", std::io::Error::other(e.to_string())))?;
        watcher
            .watch(root, notify::RecursiveMode::Recursive)
            .map_err(|e| Error::io(root, "watch", std::io::Error::other(e.to_string())))?;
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
