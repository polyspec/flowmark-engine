//! `flowmark`: the CLI and the MCP server (design §8.1). Both only turn their input into a call of `api::call`;
//! every rule lives in the library.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use flowmark::api::{self, OPERATIONS};
use flowmark::index::Watch;
use flowmark::{Error, Store, serve};
use serde_json::{Map, Value as Json, json};

const USAGE: &str = "usage: flowmark [--store <dir>] <operation> …
  schema
  get <entity> <key>
  list <entity> [--where <json>] [--order <field>] [--desc] [--offset <n>] [--limit <n>]
  insert <entity> <fields-json> [--key <key>]
  update <entity> <key> <patch-json> [--expected <json>]
  delete <entity> <key> [--expected <json>]
  next <entity> <key>
  check
  migrate [--plan]
  mcp      the MCP server over stdio; it also serves the CLI while it runs
  serve [--auto]
           serve the CLI: answer it from a watched index until ended; with --auto (how the CLI starts it) only if
           no one else serves the store, until the store is gone or a CLI of another version asks

A CLI call is answered by the store's server. When none runs, the CLI starts one with `serve --auto` and asks
it; with FLOWMARK_NO_AUTOSERVE set, it runs the operation itself instead.";

fn usage(name: &str, rule: &'static str) -> Error {
    Error::Argument { name: name.to_string(), rule }
}

fn parse_json(name: &str, text: &str) -> Result<Json, Error> {
    serde_json::from_str(text).map_err(|_| usage(name, "json"))
}

/// The CLI's words turned into the operation's JSON arguments.
fn cli_args(op: &str, pos: &[String], flags: &Map<String, Json>) -> Result<Json, Error> {
    let positional: &[&str] = match op {
        "schema" | "check" | "migrate" => &[],
        "get" | "next" | "delete" => &["entity", "key"],
        "list" => &["entity"],
        "insert" => &["entity", "fields"],
        "update" => &["entity", "key", "patch"],
        _ => return Err(usage(op, "unknown_operation")),
    };
    if pos.len() != positional.len() {
        return Err(usage(op, "positional_count"));
    }
    let mut args = Map::new();
    for (name, v) in positional.iter().zip(pos) {
        let j = if matches!(*name, "fields" | "patch") { parse_json(name, v)? } else { Json::String(v.clone()) };
        args.insert((*name).into(), j);
    }
    for (k, v) in flags {
        args.insert(k.clone(), v.clone());
    }
    Ok(Json::Object(args))
}

fn parse_flag(name: &str, value: Option<String>) -> Result<Json, Error> {
    match name {
        "desc" | "plan" | "auto" => Ok(Json::Bool(true)),
        "where" | "expected" => parse_json(name, &value.ok_or_else(|| usage(name, "value"))?),
        "offset" | "limit" => value
            .ok_or_else(|| usage(name, "value"))?
            .parse::<u64>()
            .map(Json::from)
            .map_err(|_| usage(name, "integer")),
        "order" | "key" => Ok(Json::String(value.ok_or_else(|| usage(name, "value"))?)),
        _ => Err(usage(name, "unknown_flag")),
    }
}

fn store_root(explicit: Option<PathBuf>) -> Result<PathBuf, Error> {
    match explicit {
        Some(p) => Ok(p),
        None => {
            let cwd = std::env::current_dir().map_err(|e| Error::io(std::path::Path::new("."), "cwd", e))?;
            Store::find(cwd).ok_or_else(|| usage("store", "not_found"))
        }
    }
}

fn run_cli(argv: Vec<String>) -> Result<(Json, i32), Error> {
    let mut store = None;
    let mut pos = Vec::new();
    let mut flags = Map::new();
    let mut it = argv.into_iter();
    while let Some(a) = it.next() {
        if let Some(name) = a.strip_prefix("--") {
            if name == "store" {
                store = Some(PathBuf::from(it.next().ok_or_else(|| usage("store", "value"))?));
                continue;
            }
            let takes = !matches!(name, "desc" | "plan" | "auto");
            let v = if takes { it.next() } else { None };
            flags.insert(name.to_string(), parse_flag(name, v)?);
        } else {
            pos.push(a);
        }
    }
    let Some(op) = pos.first().cloned() else { return Err(usage("operation", "required")) };
    let root = store_root(store)?;
    if op == "mcp" || op == "serve" {
        let auto = op == "serve" && flags.remove("auto").is_some();
        if pos.len() != 1 || !flags.is_empty() {
            return Err(usage(&op, "positional_count"));
        }
        let root = std::fs::canonicalize(&root).map_err(|e| Error::io(&root, "open", e))?;
        let watch = Arc::new(Watch::start(&root)?);
        if auto {
            // one line for the CLI that started it, and nothing after: that CLI has ended by then
            serve::serve(&root, watch, serve::Mode::Auto, |sock| match sock {
                Some(sock) => println!("{}", json!({ "serving": sock.to_string_lossy() })),
                None => println!("{}", json!({ "served": "by another" })),
            })?;
        } else if op == "serve" {
            println!("{}", json!({ "waiting": root.to_string_lossy() }));
            serve::serve(&root, watch, serve::Mode::Wait, |sock| {
                println!("{}", json!({ "serving": sock.map(|s| s.to_string_lossy().into_owned()) }));
            })?;
        } else {
            let (r, w) = (root.clone(), watch.clone());
            // the CLI's server, once no other process serves the store; it ends with this process
            std::thread::spawn(move || serve::serve(&r, w, serve::Mode::Wait, |_| {}));
            mcp(&root, &watch)?;
        }
        return Ok((Json::Null, 0));
    }
    let args = cli_args(&op, &pos[1..], &flags)?;
    let root = std::fs::canonicalize(&root).map_err(|e| Error::io(&root, "open", e))?;
    if let Some(answer) = serve::request(&root, &op, &args) {
        return answer;
    }
    if std::env::var_os("FLOWMARK_NO_AUTOSERVE").is_none()
        && start_server(&root)
        && let Some(answer) = serve::request(&root, &op, &args)
    {
        return answer;
    }
    let s = Store::open(&root)?;
    Ok(serve::run(&s, &op, &args))
}

/// Start the store's server (`serve --auto`) and wait for its line: `true` once a server serves the store, by this
/// one or another. The line is the event; a server that cannot start ends, and the end of its output is the event.
fn start_server(root: &std::path::Path) -> bool {
    use std::process::{Command, Stdio};
    let Ok(exe) = std::env::current_exe() else { return false };
    let mut cmd = Command::new(exe);
    cmd.arg("--store").arg(root).args(["serve", "--auto"]);
    // no handle on the CLI's terminal or folder: the server outlives the CLI, and a process's folder cannot be
    // removed on Windows
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).current_dir(std::env::temp_dir());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // its own process group: the terminal's interrupt of the CLI does not reach it
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    let Ok(mut child) = cmd.spawn() else { return false };
    let mut line = String::new();
    let read = child.stdout.take().map(|o| std::io::BufReader::new(o).read_line(&mut line));
    matches!(read, Some(Ok(n)) if n > 0)
}

fn tools() -> Json {
    Json::Array(
        OPERATIONS
            .iter()
            .map(|(name, doc, params)| {
                let props: Map<String, Json> =
                    params.iter().map(|(p, ty, _)| ((*p).to_string(), json!({ "type": ty }))).collect();
                let required: Vec<&str> = params.iter().filter(|(.., r)| *r).map(|(p, ..)| *p).collect();
                json!({
                    "name": name,
                    "description": doc,
                    "inputSchema": {
                        "type": "object",
                        "properties": props,
                        "required": required,
                        "additionalProperties": false,
                    },
                })
            })
            .collect(),
    )
}

/// One JSON-RPC request of MCP: the response, or `None` for a notification.
fn handle(root: &std::path::Path, watch: &Watch, req: &Json) -> Option<Json> {
    let id = req.get("id").cloned()?;
    let method = req["method"].as_str().unwrap_or("");
    let result = match method {
        "initialize" => {
            let version = req["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18");
            json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "flowmark", "version": env!("CARGO_PKG_VERSION") },
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => {
            let name = req["params"]["name"].as_str().unwrap_or("");
            if !OPERATIONS.iter().any(|(n, ..)| *n == name) {
                return Some(
                    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32602, "message": "unknown tool" } }),
                );
            }
            let args = req["params"].get("arguments").cloned().unwrap_or(json!({}));
            // the schema is read again for each call, so a changed index.md is seen; the index is the watch's
            let out = Store::open_watched(root, watch.cache.clone()).and_then(|s| api::call(&s, name, &args));
            let (body, is_error) = match out {
                Ok(j) => (j, false),
                Err(e) => (json!({ "error": e.to_json() }), true),
            };
            let mut r = json!({ "content": [{ "type": "text", "text": body.to_string() }], "isError": is_error });
            if body.is_object() {
                r["structuredContent"] = body;
            }
            r
        }
        _ => {
            return Some(
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "method not found" } }),
            );
        }
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// The MCP server over stdio: one JSON-RPC message per line. It waits on its input, which wakes it; it ends at
/// the input's end.
fn mcp(root: &std::path::Path, watch: &Watch) -> Result<(), Error> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| Error::io(root, "stdin", e))?;
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Json>(&line) {
            Ok(req) => handle(root, watch, &req),
            Err(_) => {
                Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "parse error" } }))
            }
        };
        if let Some(r) = resp {
            writeln!(stdout, "{r}").and_then(|_| stdout.flush()).map_err(|e| Error::io(root, "stdout", e))?;
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.is_empty() || argv.iter().any(|a| a == "--help" || a == "-h") {
        eprintln!("{USAGE}");
        return ExitCode::from(if argv.is_empty() { 2 } else { 0 });
    }
    let (out, code) = match run_cli(argv) {
        Ok(x) => x,
        Err(e) => (json!({ "error": e.to_json() }), e.exit_code()),
    };
    if !out.is_null() {
        println!("{out}");
    }
    ExitCode::from(code as u8)
}
