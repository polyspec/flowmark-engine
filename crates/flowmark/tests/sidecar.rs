//! `flowmark sidecar`: a surface opens a store under its root, calls the operations, is told of every change of
//! the store's files, and is closed.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::{Value as Json, json};

const BIN: &str = env!("CARGO_BIN_EXE_flowmark");

struct Sidecar {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<Json>,
}

impl Sidecar {
    fn start() -> Sidecar {
        let mut child = Command::new(BIN).arg("sidecar").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines() {
                let Ok(line) = line else { return };
                if tx.send(serde_json::from_str(&line).unwrap()).is_err() {
                    return;
                }
            }
        });
        Sidecar { child, stdin, lines }
    }

    fn send(&mut self, msg: Json) {
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
    }

    /// The next message that is not a change event; the limit only ends a test whose answer never comes.
    fn answer(&self) -> Json {
        loop {
            let m = self.lines.recv_timeout(Duration::from_secs(10)).expect("an answer");
            if m["body"]["event"] != "changed" {
                return m;
            }
        }
    }

    fn call(&mut self, surface: &str, root: &str, body: Json) -> Json {
        self.send(json!({ "surface": surface, "root": root, "cids": ["c1"], "body": body }));
        let m = self.answer();
        assert_eq!((m["surface"].as_str(), m["cids"].clone()), (Some(surface), json!(["c1"])));
        m["body"].clone()
    }

    /// Wait for a change event of `surface` naming `path`.
    fn changed(&self, surface: &str, path: &str) -> bool {
        while let Ok(m) = self.lines.recv_timeout(Duration::from_secs(10)) {
            if m["surface"] == surface
                && m["body"]["event"] == "changed"
                && m["body"]["paths"].as_array().is_some_and(|p| p.iter().any(|x| x == path))
            {
                return true;
            }
        }
        false
    }
}

#[test]
fn a_surface_opens_calls_hears_changes_and_closes() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let root_s = root.to_str().unwrap();
    let mut sc = Sidecar::start();

    // before open, an operation has no store
    let out = sc.call("s1", root_s, json!({ "operation": "schema" }));
    assert_eq!((out["error"]["code"].as_str(), out["error"]["name"].as_str()), (Some("argument"), Some("store")));

    // a new store needs its schema; a path out of the root is refused
    let out = sc.call("s1", root_s, json!({ "operation": "open", "store": ".board" }));
    assert_eq!(out["error"]["name"], "schema");
    let out = sc.call("s1", root_s, json!({ "operation": "open", "store": "../x", "schema": common::INDEX }));
    assert_eq!(out["error"]["name"], "store");

    let out = sc.call("s1", root_s, json!({ "operation": "open", "store": ".board", "schema": common::INDEX }));
    assert_eq!(out["store"].as_str(), root.join(".board").to_str());
    assert!(root.join(".board/index.md").is_file());

    let out = sc.call(
        "s1",
        root_s,
        json!({ "operation": "insert", "entity": "task", "key": "T1", "fields": { "title": "One" } }),
    );
    assert_eq!(out, json!({ "key": "T1" }));
    let out = sc.call("s1", root_s, json!({ "operation": "get", "entity": "task", "key": "T1" }));
    assert_eq!(out["fields"]["title"], "One");

    // a second surface on the same store hears a hand edit
    let out = sc.call("s2", root_s, json!({ "operation": "open", "store": ".board" }));
    assert!(out.get("error").is_none(), "{out}");
    let file = root.join(".board/tasks/T1.md");
    let text = std::fs::read_to_string(&file).unwrap().replace("# One", "# One, by hand");
    std::fs::write(&file, text).unwrap();
    assert!(sc.changed("s2", "tasks/T1.md"));
    let out = sc.call("s2", root_s, json!({ "operation": "get", "entity": "task", "key": "T1" }));
    assert_eq!(out["fields"]["title"], "One, by hand");

    // a stale expectation is refused
    let out = sc.call(
        "s1",
        root_s,
        json!({ "operation": "update", "entity": "task", "key": "T1", "patch": { "title": "Two" }, "expected": { "title": "One" } }),
    );
    assert_eq!(out["error"]["code"], "conflict");

    sc.send(json!({ "surface": "s1", "root": root_s, "closed": true }));
    assert_eq!(sc.answer(), json!({ "surface": "s1", "closed": true }));
    let out = sc.call("s1", root_s, json!({ "operation": "schema" }));
    assert_eq!(out["error"]["name"], "store");

    drop(sc.stdin);
    assert!(sc.child.wait().unwrap().success());
}

#[test]
fn the_sidecar_executable_needs_no_arguments() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_flowmark-sidecar"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{}", json!({ "surface": 7, "root": "/", "body": { "operation": "schema" } })).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let m: Json = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!((m["surface"].clone(), m["body"]["error"]["name"].clone()), (json!(7), json!("store")));
    assert!(out.status.success());
}

#[test]
fn a_korean_key_is_made_from_the_title_and_taken_in_either_form() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let root_s = root.to_str().unwrap();
    let schema = "# memos\n\n```mermaid\nerDiagram\n    memo {\n        %% file memos/{id}.md\n        slugkey id PK\n        text title \"heading\"\n    }\n    memo }o--o{ memo : related\n```\n";
    let mut sc = Sidecar::start();
    let out = sc.call("m", root_s, json!({ "operation": "open", "store": ".memos", "schema": schema }));
    assert!(out.get("error").is_none(), "{out}");
    let out =
        sc.call("m", root_s, json!({ "operation": "insert", "entity": "memo", "fields": { "title": "키 포맷" } }));
    assert_eq!(out, json!({ "key": "키-포맷" }));
    assert!(root.join(".memos/memos/키-포맷.md").is_file());
    // the key and a reference given in NFD (as a name read on macOS) are the NFC key
    let nfd = "\u{110f}\u{1175}-\u{1111}\u{1169}\u{1106}\u{1162}\u{11ba}";
    let out = sc.call("m", root_s, json!({ "operation": "get", "entity": "memo", "key": nfd }));
    assert_eq!(out["key"], "키-포맷", "{out}");
    let out = sc.call(
        "m",
        root_s,
        json!({ "operation": "insert", "entity": "memo", "fields": { "title": "다른", "related": [nfd] } }),
    );
    assert_eq!(out, json!({ "key": "다른" }));
    let out = sc.call("m", root_s, json!({ "operation": "get", "entity": "memo", "key": "다른" }));
    assert_eq!(out["fields"]["related"], json!(["키-포맷"]), "{out}");
    let out = sc.call(
        "m",
        root_s,
        json!({ "operation": "insert", "entity": "memo", "key": "키-포맷", "fields": { "title": "x" } }),
    );
    assert_eq!(out["error"]["rule"], "unique", "{out}");
}
