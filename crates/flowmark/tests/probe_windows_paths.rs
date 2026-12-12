//! Probe (not to merge): the paths a watch reports on each platform, against the canonical root, and whether the
//! sidecar names a hand edit when the surface gives a root that is not canonical.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flowmark::index::Watch;
use serde_json::{Value as Json, json};

#[test]
fn probe_watch_paths() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let heard: Arc<Mutex<Vec<std::path::PathBuf>>> = Arc::default();
    let h = Arc::clone(&heard);
    let watch = Watch::start_with(&root, Some(Box::new(move |p, _| h.lock().unwrap().extend(p)))).unwrap();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::write(root.join("tasks/T1.md"), "x").unwrap();
    watch.cache.sync(&root).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let heard = heard.lock().unwrap().clone();
    println!("PROBE given    {:?}", dir.path());
    println!("PROBE canon    {:?}", root);
    for p in &heard {
        println!("PROBE heard    {:?} under_canon={}", p, p.strip_prefix(&root).is_ok());
    }
    assert!(!heard.is_empty());
}

fn sidecar_hears(root_s: &str) -> Vec<Json> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_flowmark"))
        .arg("sidecar")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    let (tx, rx) = std::sync::mpsc::channel::<Json>();
    std::thread::spawn(move || {
        for line in stdout.lines().map_while(Result::ok) {
            let _ = tx.send(serde_json::from_str(&line).unwrap());
        }
    });
    let mut send = |m: Json| {
        writeln!(stdin, "{m}").unwrap();
        stdin.flush().unwrap();
    };
    send(
        json!({ "surface": "s", "root": root_s, "cids": ["c"], "body": { "operation": "open", "store": ".board", "schema": common::INDEX } }),
    );
    let open = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    println!("PROBE open     {open}");
    let file = std::path::Path::new(root_s).join(".board/tasks/T1.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "---\nstate: open\nrank: s\n---\n\n# by hand\n").unwrap();
    let mut events = Vec::new();
    while let Ok(m) = rx.recv_timeout(Duration::from_secs(5)) {
        println!("PROBE event    {m}");
        events.push(m);
    }
    let _ = child.kill();
    let _ = child.wait();
    events
}

fn names(events: &[Json], path: &str) -> bool {
    events.iter().any(|m| m["body"]["paths"].as_array().is_some_and(|p| p.iter().any(|x| x == path)))
}

#[test]
fn probe_sidecar_root_not_canonical() {
    let dir = tempfile::tempdir().unwrap();
    let given = dir.path().to_str().unwrap().to_string();
    println!("PROBE root     {given}");
    let ev = sidecar_hears(&given);
    assert!(names(&ev, "tasks/T1.md"), "not named with the root as given");
}

#[test]
fn probe_sidecar_root_canonical() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let given = root.to_str().unwrap().to_string();
    println!("PROBE root     {given}");
    let ev = sidecar_hears(&given);
    assert!(names(&ev, "tasks/T1.md"), "not named with the canonical root");
}
