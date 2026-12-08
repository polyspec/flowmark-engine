//! The two faces of `flowmark` (design §8.1): every operation through the CLI, with its JSON and exit code, and
//! through the MCP server over stdio.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value as Json, json};

const BIN: &str = env!("CARGO_BIN_EXE_flowmark");

fn cli(root: &Path, args: &[&str]) -> (Json, i32) {
    let out = Command::new(BIN).arg("--store").arg(root).args(args).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    (serde_json::from_str(&text).unwrap_or(Json::Null), out.status.code().unwrap())
}

#[test]
fn every_operation_through_the_cli() {
    let (dir, _st) = common::store();
    let root = dir.path();
    let (out, code) = cli(root, &["schema"]);
    assert_eq!((code, out["entities"][0]["name"].as_str()), (0, Some("task")));
    assert_eq!(out["machines"][0]["starts"], json!(["open"]));

    let (out, code) = cli(root, &["insert", "task", r#"{"title":"Write it","points":2,"tags":["a"]}"#, "--key", "T1"]);
    assert_eq!((code, out), (0, json!({ "key": "T1" })));
    let (out, code) = cli(root, &["get", "task", "T1"]);
    assert_eq!(code, 0);
    assert_eq!(out["fields"], json!({ "state": "open", "points": 2, "tags": ["a"], "rank": "i", "title": "Write it" }));
    let keys: Vec<&String> = out["fields"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["state", "points", "tags", "rank", "title"], "schema order");

    let (out, code) = cli(root, &["update", "task", "T1", r#"{"state":"done"}"#]);
    assert_eq!(
        (code, out["error"]["code"].as_str(), out["error"]["allowed"].clone()),
        (5, Some("transition"), json!(["active"]))
    );
    let (out, code) =
        cli(root, &["update", "task", "T1", r#"{"state":"active"}"#, "--expected", r#"{"state":"open"}"#]);
    assert_eq!((code, out), (0, json!({ "outcome": "changed" })));
    let (out, code) =
        cli(root, &["update", "task", "T1", r#"{"state":"active"}"#, "--expected", r#"{"state":"open"}"#]);
    assert_eq!((code, out), (0, json!({ "outcome": "unchanged" })));
    let (out, code) = cli(root, &["update", "task", "T1", r#"{"points":3}"#, "--expected", r#"{"state":"open"}"#]);
    assert_eq!((code, out["error"]["code"].as_str()), (4, Some("conflict")));

    let (out, code) = cli(root, &["next", "task", "T1"]);
    assert_eq!(code, 0);
    assert_eq!(out[0]["to"][0], json!({ "state": "done", "label": null, "requires": ["evidence"] }));

    cli(root, &["insert", "task", r#"{"title":"Child","parent":"T1"}"#, "--key", "T2"]);
    let (out, code) = cli(root, &["list", "task", "--where", r#"{"parent":"T1"}"#]);
    assert_eq!((code, out["records"][0]["key"].as_str(), out["has_more"].as_bool()), (0, Some("T2"), Some(false)));
    let (out, _) = cli(root, &["list", "task", "--order", "points", "--desc", "--limit", "1"]);
    assert_eq!((out["records"][0]["key"].as_str(), out["has_more"].as_bool()), (Some("T1"), Some(true)));

    let (out, code) = cli(root, &["delete", "task", "T1"]);
    assert_eq!((code, out["error"]["code"].as_str()), (5, Some("referenced")));
    let (_, code) = cli(root, &["get", "task", "T9"]);
    assert_eq!(code, 3);

    let (out, code) = cli(root, &["check"]);
    assert_eq!((code, out["problems"].as_array().map(Vec::len)), (0, Some(0)));
    std::fs::write(root.join("tasks/T3.md"), "---\nnope\n---\n").unwrap();
    let (out, code) = cli(root, &["check"]);
    assert_eq!((code, out["problems"][0]["code"].as_str()), (9, Some("malformed")));
    let (_, code) = cli(root, &["get", "task", "T3"]);
    assert_eq!(code, 6);
    std::fs::remove_file(root.join("tasks/T3.md")).unwrap();

    let (out, code) = cli(root, &["migrate", "--plan"]);
    assert_eq!((code, out["base"].as_str()), (0, Some("none")));
    let (_, code) = cli(root, &["migrate"]);
    assert_eq!(code, 0);
    let (out, code) = cli(root, &["delete", "task", "T2"]);
    assert_eq!((code, out), (0, json!({ "deleted": "T2" })));

    // usage errors
    for args in
        [&["get", "task"][..], &["frobnicate"], &["insert", "task", "{not json"], &["list", "task", "--limit", "x"]]
    {
        let (out, code) = cli(root, args);
        assert_eq!((code, out["error"]["code"].as_str()), (2, Some("argument")), "{args:?}");
    }
    // a store found from the working folder
    let out = Command::new(BIN).args(["get", "task", "T1"]).current_dir(root.join("tasks")).output().unwrap();
    assert!(out.status.success());
}

struct Mcp {
    child: std::process::Child,
    out: BufReader<std::process::ChildStdout>,
    id: u64,
}

impl Mcp {
    fn start(root: &Path) -> Mcp {
        let mut child = Command::new(BIN)
            .arg("--store")
            .arg(root)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Mcp { child, out, id: 0 }
    }

    /// Send a request and read its answer: the read blocks until the server writes it.
    fn call(&mut self, method: &str, params: Json) -> Json {
        self.id += 1;
        let req = json!({ "jsonrpc": "2.0", "id": self.id, "method": method, "params": params });
        writeln!(self.child.stdin.as_mut().unwrap(), "{req}").unwrap();
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        let resp: Json = serde_json::from_str(&line).unwrap();
        assert_eq!(resp["id"], json!(self.id));
        resp
    }

    fn tool(&mut self, name: &str, args: Json) -> (Json, bool) {
        let r = self.call("tools/call", json!({ "name": name, "arguments": args }));
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        (serde_json::from_str(text).unwrap(), r["result"]["isError"].as_bool().unwrap())
    }
}

#[test]
fn every_operation_through_mcp() {
    let (dir, _st) = common::store();
    let mut m = Mcp::start(dir.path());
    let init = m.call(
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "0" } }),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "flowmark");
    writeln!(m.child.stdin.as_mut().unwrap(), "{}", json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .unwrap();
    let tools = m.call("tools/list", json!({}));
    let names: Vec<&str> =
        tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["schema", "get", "list", "insert", "update", "delete", "next", "check", "migrate"]);

    let (out, err) = m.tool("schema", json!({}));
    assert!(!err && out["entities"].is_array());
    let (out, err) = m.tool("insert", json!({ "entity": "task", "key": "T1", "fields": { "title": "a" } }));
    assert_eq!((out, err), (json!({ "key": "T1" }), false));
    let (out, _) = m.tool("get", json!({ "entity": "task", "key": "T1" }));
    assert_eq!(out["fields"]["state"], "open");
    let (out, err) = m.tool("update", json!({ "entity": "task", "key": "T1", "patch": { "state": "done" } }));
    assert_eq!((out["error"]["code"].as_str(), err), (Some("transition"), true));
    let (out, _) = m.tool(
        "update",
        json!({ "entity": "task", "key": "T1", "patch": { "state": "active" }, "expected": { "state": "open" } }),
    );
    assert_eq!(out["outcome"], "changed");
    let (out, _) = m.tool("next", json!({ "entity": "task", "key": "T1" }));
    assert_eq!(out[0]["from"], "active");
    // a change by hand reaches the server's index through the OS's notification
    std::fs::write(dir.path().join("tasks/T2.md"), "---\nstate: open\nrank: r\n---\n\n# by hand\n").unwrap();
    let (out, _) = m.tool("list", json!({ "entity": "task", "order": "rank" }));
    let keys: Vec<&str> = out["records"].as_array().unwrap().iter().map(|r| r["key"].as_str().unwrap()).collect();
    assert_eq!(keys, ["T1", "T2"]);
    let (out, _) = m.tool("check", json!({}));
    assert_eq!(out["records"], 2);
    let (out, _) = m.tool("migrate", json!({ "plan": true }));
    assert_eq!(out["base"], "none");
    let (out, _) = m.tool("delete", json!({ "entity": "task", "key": "T2" }));
    assert_eq!(out["deleted"], "T2");
    let (out, err) = m.tool("get", json!({ "entity": "task", "key": "T1", "extra": 1 }));
    assert_eq!((out["error"]["code"].as_str(), err), (Some("argument"), true));
    let bad = m.call("tools/call", json!({ "name": "nope", "arguments": {} }));
    assert_eq!(bad["error"]["code"], -32602);
    // the server ends when its input ends
    drop(m.child.stdin.take());
    assert!(m.child.wait().unwrap().success());
}

/// `flowmark serve`: its first line says it waits for the store's serve lock, the next that it serves.
struct Server {
    child: std::process::Child,
    out: BufReader<std::process::ChildStdout>,
}

impl Server {
    fn start(root: &Path) -> Server {
        let mut child = Command::new(BIN).arg("--store").arg(root).arg("serve").stdout(Stdio::piped()).spawn().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        assert!(line.contains("waiting"), "{line}");
        Server { child, out }
    }

    /// Block until the server says it serves: the line is the event.
    fn serving(&mut self) {
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        assert!(line.contains("serving"), "{line}");
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn the_cli_is_answered_by_the_server() {
    let (dir, _st) = common::store();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    assert!(flowmark::serve::request(&root, "schema", &json!({})).is_none(), "no server yet");

    let mut a = Server::start(&root);
    a.serving();
    let (out, code) = flowmark::serve::request(&root, "schema", &json!({})).unwrap().unwrap();
    assert_eq!((code, out["entities"][0]["name"].as_str()), (0, Some("task")));

    // the CLI through the server: a hand edit just before a call is seen, errors keep their exit codes
    let (out, code) = cli(&root, &["insert", "task", r#"{"title":"a"}"#, "--key", "T1"]);
    assert_eq!((code, out), (0, json!({ "key": "T1" })));
    std::fs::write(root.join("tasks/T2.md"), "---\nstate: open\nslug: s\nrank: z\n---\n\n# by hand\n").unwrap();
    let (out, code) = cli(&root, &["insert", "task", r#"{"title":"b","slug":"s"}"#, "--key", "T3"]);
    assert_eq!((code, out["error"]["rule"].as_str()), (5, Some("unique")));
    let (out, code) = cli(&root, &["insert", "task", r#"{"title":"c"}"#, "--key", "T4"]);
    assert_eq!((code, out), (0, json!({ "key": "T4" })));
    let (out, _) = cli(&root, &["get", "task", "T4"]);
    assert_eq!(out["fields"]["rank"], "zi", "the rank after the hand-written last one");
    let (_, code) = cli(&root, &["get", "task", "T9"]);
    assert_eq!(code, 3);

    // a second server waits on the serve lock, and takes over when the first ends
    let mut b = Server::start(&root);
    drop(a);
    b.serving();
    assert!(flowmark::serve::request(&root, "schema", &json!({})).is_some());
    let (out, code) = cli(&root, &["get", "task", "T1"]);
    assert_eq!((code, out["key"].as_str()), (0, Some("T1")));

    // no server: the socket it left answers nothing; with auto-start off the CLI runs the operation itself
    drop(b);
    assert!(flowmark::serve::request(&root, "schema", &json!({})).is_none());
    let out = Command::new(BIN)
        .arg("--store")
        .arg(&root)
        .args(["get", "task", "T4"])
        .env("FLOWMARK_NO_AUTOSERVE", "1")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("T4"));
    assert!(flowmark::serve::request(&root, "schema", &json!({})).is_none(), "no server was started");
    // otherwise the CLI starts a server and asks it; the server ends when the store is gone (the temp dir's drop)
    let (out, code) = cli(&root, &["get", "task", "T4"]);
    assert_eq!((code, out["key"].as_str()), (0, Some("T4")));
    assert!(flowmark::serve::request(&root, "schema", &json!({})).is_some(), "the server the CLI started");
}

/// `serve --auto`, as the CLI starts it: one line, then it serves until the store is gone or a CLI of another
/// version asks. Its end is awaited by `wait`, the OS's event of a child's end.
#[cfg(unix)]
#[test]
fn a_started_server_ends_with_its_store_or_for_another_version() {
    let auto = |root: &Path| {
        let mut child = Command::new(BIN)
            .arg("--store")
            .arg(root)
            .args(["serve", "--auto"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        (child, line)
    };
    let (dir, _st) = common::store();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let (mut a, line) = auto(&root);
    assert!(line.contains("serving"), "{line}");
    // a second one finds the store served and ends
    let (mut b, line) = auto(&root);
    assert!(line.contains("served"), "{line}");
    assert!(b.wait().unwrap().success());
    // the store removed: the watch reports it, and the server ends and takes its socket with it
    let sock = flowmark::serve::socket_path(&root).unwrap();
    drop(dir);
    assert!(a.wait().unwrap().success());
    assert!(!sock.exists());

    // a request of another engine version: refused, and the server ends
    let (dir, _st) = common::store();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let (mut a, line) = auto(&root);
    assert!(line.contains("serving"), "{line}");
    let mut s = std::os::unix::net::UnixStream::connect(flowmark::serve::socket_path(&root).unwrap()).unwrap();
    let req = json!({ "flowmark": "0.0.0-other", "root": root.to_string_lossy(), "op": "schema", "args": {} });
    writeln!(s, "{req}").unwrap();
    let mut line = String::new();
    BufReader::new(&s).read_line(&mut line).unwrap();
    assert!(line.contains("refused"), "{line}");
    assert!(a.wait().unwrap().success());
}

/// A server answers only a request for its own store and engine.
#[cfg(unix)]
#[test]
fn a_server_refuses_another_store() {
    let (dir, _st) = common::store();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let mut a = Server::start(&root);
    a.serving();
    let sock = flowmark::serve::socket_path(&root).unwrap();
    for req in [
        json!({ "flowmark": "0.0.0-other", "root": root.to_string_lossy(), "op": "schema", "args": {} }),
        json!({ "flowmark": env!("CARGO_PKG_VERSION"), "root": "/elsewhere", "op": "schema", "args": {} }),
    ] {
        let mut s = std::os::unix::net::UnixStream::connect(&sock).unwrap();
        writeln!(s, "{req}").unwrap();
        let mut line = String::new();
        BufReader::new(&s).read_line(&mut line).unwrap();
        assert!(line.contains("refused"), "{line}");
    }
}
