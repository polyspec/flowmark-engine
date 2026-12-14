//! `flowmark sidecar`: the library's operations for a host that runs a native process per domain and talks to it
//! in lines of JSON over stdio. Like the MCP server, it only turns its input into a call of `api::call`.
//!
//! A request is `{"surface": id, "root": dir, "cids"?: [..], "body": {"operation": op, ..}}`; the answer is
//! `{"surface": id, "cids"?: [..], "body": result}`, and a failed request answers `{"error": {..}}` as its body.
//! A surface first opens one store, a folder relative to its root: `{"operation": "open", "store": ".kanban",
//! "schema"?: text}`. A store without an `index.md` is created with `schema` as its `index.md`; one that has records is moved to a `schema` of a higher version, and
//! refuses one of a lower (`schema_version`, §12.1). From then on the
//! surface's operations act on that store, and each change of its files, by anyone, is told to the surface as
//! `{"surface": id, "body": {"event": "changed", "paths": [..], "entities": [..], "lost": bool}}`: the entities whose
//! records the files at the paths hold; a path that is a folder, or no entity's, makes it null, which is any. `{"surface", "root", "closed":
//! true}` ends the surface; its watch ends with the last surface of the store, and the answer is
//! `{"surface": id, "closed": true}`.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::api::{self, OPERATIONS};
use crate::index::Watch;
use crate::schema::Schema;
use crate::{Error, Store};
use serde_json::{Map, Value as Json, json};

type Out = Arc<Mutex<std::io::Stdout>>;
/// The surfaces of a store, each with its key in `Sidecar::surfaces`.
type Subscribers = Arc<Mutex<Vec<(String, Json)>>>;

/// One opened store: its watch, and the surfaces it tells of changes.
struct Opened {
    watch: Watch,
    surfaces: Subscribers,
    /// Names the entities of a changed file.
    schema: Arc<Mutex<Schema>>,
}

#[derive(Default)]
struct Sidecar {
    /// The store each surface opened, by surface id (as JSON text, since a host may use a number or a string).
    surfaces: HashMap<String, PathBuf>,
    stores: HashMap<PathBuf, Opened>,
}

fn write(out: &Out, msg: &Json) {
    let mut o = out.lock().unwrap_or_else(|p| p.into_inner());
    // a host that is gone cannot be told; the end of stdin ends the loop
    let _ = writeln!(o, "{msg}").and_then(|_| o.flush());
}

fn arg(name: &str, rule: &'static str) -> Error {
    Error::Argument { name: name.to_string(), rule }
}

/// The store folder of `store` under `root`: a relative path that stays inside the root.
fn store_dir(root: &str, store: &str) -> Result<PathBuf, Error> {
    let root = Path::new(root);
    if !root.is_absolute() {
        return Err(arg("root", "absolute"));
    }
    let rel = Path::new(store);
    if store.is_empty() || !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(arg("store", "relative_inside_root"));
    }
    Ok(root.join(rel))
}

impl Sidecar {
    fn open(&mut self, out: &Out, surface: &Json, root: &str, body: &Json) -> Result<Json, Error> {
        let store = body.get("store").and_then(Json::as_str).ok_or_else(|| arg("store", "required_string"))?;
        let dir = store_dir(root, store)?;
        let index = dir.join("index.md");
        if !index.exists() {
            let schema =
                body.get("schema").and_then(Json::as_str).ok_or_else(|| arg("schema", "required_for_new_store"))?;
            std::fs::create_dir_all(&dir).map_err(|e| Error::io(&dir, "create", e))?;
            std::fs::write(&index, schema).map_err(|e| Error::io(&index, "write", e))?;
        }
        let dir = std::fs::canonicalize(&dir).map_err(|e| Error::io(&dir, "open", e))?;
        // the host's schema, when it says its version, is what the records are to be of (§12.1)
        let migrated = match body.get("schema").and_then(Json::as_str) {
            Some(schema) => Store::adopt(&dir, schema)?,
            None => false,
        };
        // the schema must read before the surface is bound to the store
        let schema = Store::open(&dir)?.schema;
        if let Some(o) = self.stores.get(&dir) {
            *o.schema.lock().unwrap_or_else(|p| p.into_inner()) = schema.clone();
        }
        let key = surface.to_string();
        if self.surfaces.get(&key) != Some(&dir) {
            self.leave(&key);
            if !self.stores.contains_key(&dir) {
                let surfaces: Subscribers = Arc::default();
                let schema = Arc::new(Mutex::new(schema));
                let names = Arc::clone(&schema);
                let (subs, o, base) = (Arc::clone(&surfaces), Arc::clone(out), dir.clone());
                let listener = Box::new(move |paths: Vec<PathBuf>, lost: bool| {
                    let rel: Vec<String> = paths
                        .iter()
                        .filter_map(|p| p.strip_prefix(&base).ok())
                        // relative with `/` on every platform, as the protocol names paths
                        .map(|p| p.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
                        .collect();
                    if rel.is_empty() && !lost {
                        return;
                    }
                    let schema = names.lock().unwrap_or_else(|p| p.into_inner());
                    for (_, s) in subs.lock().unwrap_or_else(|p| p.into_inner()).iter() {
                        let body = json!({
                            "event": "changed", "paths": rel, "entities": schema.entities_at(&rel), "lost": lost,
                        });
                        write(&o, &json!({ "surface": s, "body": body }));
                    }
                });
                let watch = Watch::start_with(&dir, Some(listener))?;
                self.stores.insert(dir.clone(), Opened { watch, surfaces, schema });
            }
            self.stores[&dir].surfaces.lock().unwrap_or_else(|p| p.into_inner()).push((key.clone(), surface.clone()));
            self.surfaces.insert(key, dir.clone());
        }
        Ok(json!({ "store": dir.to_string_lossy(), "migrated": migrated }))
    }

    /// Unbind a surface from its store; the store's watch ends with its last surface.
    fn leave(&mut self, key: &str) {
        let Some(dir) = self.surfaces.remove(key) else { return };
        let empty = self.stores.get(&dir).is_none_or(|o| {
            let mut subs = o.surfaces.lock().unwrap_or_else(|p| p.into_inner());
            subs.retain(|(k, _)| k != key);
            subs.is_empty()
        });
        if empty {
            self.stores.remove(&dir);
        }
    }

    fn call(&mut self, out: &Out, surface: &Json, root: &str, body: &Json) -> Result<Json, Error> {
        let op = body.get("operation").and_then(Json::as_str).ok_or_else(|| arg("operation", "required_string"))?;
        if op == "open" {
            return self.open(out, surface, root, body);
        }
        if !OPERATIONS.iter().any(|(n, ..)| *n == op) {
            return Err(arg(op, "unknown_operation"));
        }
        let dir = self.surfaces.get(&surface.to_string()).ok_or_else(|| arg("store", "not_open"))?;
        let mut args: Map<String, Json> = body.as_object().cloned().unwrap_or_default();
        args.remove("operation");
        let s = Store::open_request(dir, self.stores[dir].watch.cache.clone())?;
        api::call(&s, op, &Json::Object(args))
    }

    fn handle(&mut self, out: &Out, msg: &Json) {
        let surface = msg.get("surface").cloned().unwrap_or(Json::Null);
        if msg.get("closed").and_then(Json::as_bool) == Some(true) {
            self.leave(&surface.to_string());
            write(out, &json!({ "surface": surface, "closed": true }));
            return;
        }
        // a process query is for a sidecar that starts processes; this one starts none
        if let (Some(p), Some(n)) = (msg.get("process"), msg.get("request")) {
            write(out, &json!({ "process": p, "request": n, "surface": null }));
            return;
        }
        let root = msg.get("root").and_then(Json::as_str).unwrap_or("");
        let body = msg.get("body").cloned().unwrap_or(Json::Null);
        let result = match self.call(out, &surface, root, &body) {
            Ok(j) => j,
            Err(e) => json!({ "error": e.to_json() }),
        };
        let mut reply = json!({ "surface": surface, "body": result });
        if let Some(c) = msg.get("cids") {
            reply["cids"] = c.clone();
        }
        write(out, &reply);
    }
}

/// The sidecar over stdio: one JSON message per line; it ends at the input's end, and its watches with it.
pub fn run() -> Result<(), Error> {
    let out: Out = Arc::new(Mutex::new(std::io::stdout()));
    let mut sc = Sidecar::default();
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| Error::io(Path::new("."), "stdin", e))?;
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Json>(&line) {
            Ok(msg) => sc.handle(&out, &msg),
            Err(_) => write(
                &out,
                &json!({ "surface": null, "body": { "error": { "code": "argument", "name": "line", "rule": "json" } } }),
            ),
        }
    }
    Ok(())
}
