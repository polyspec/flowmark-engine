//! A neutral store for the tests (§19 I): every field type and placement, a user key, a timekey, references of
//! each kind and a state diagram.

#![allow(dead_code)]

use std::fs;
use std::path::Path;

use flowmark::{Fields, Store, Value};

pub const INDEX: &str = r#"# tasks

A neutral store for the tests.

```mermaid
erDiagram
    task {
        %% file tasks/{id}.md
        key id PK
        enum state
        int points "optional"
        real weight "optional"
        bool urgent "optional"
        date due "optional"
        datetime seen "optional"
        text slug UK "optional"
        text[] tags
        rank rank
        text title "heading"
        text note "optional, body"
        text evidence "optional, section Evidence, required in done"
    }
    note {
        %% file notes/{id:0..4}/{id:4..6}/{id}.md
        timekey id PK
        text body "section Body"
    }
    task |o--o{ task : parent
    note }o--o{ task : notes
    note |o--o| task : pinned
```

```mermaid
---
title: task.state
---
stateDiagram-v2
    [*] --> open
    open --> active
    active --> done
    active --> open : back
```
"#;

pub fn store_with(index: &str) -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().expect("temp dir");
    fs::write(dir.path().join("index.md"), index).expect("write index");
    let s = Store::open(dir.path()).expect("open");
    (dir, s)
}

pub fn store() -> (tempfile::TempDir, Store) {
    store_with(INDEX)
}

pub fn s(v: &str) -> Value {
    Value::Str(v.to_string())
}

pub fn fields(pairs: &[(&str, Value)]) -> Fields {
    pairs.iter().map(|(k, v)| ((*k).to_string(), v.clone())).collect()
}

/// A task with only its required fields.
pub fn task(title: &str) -> Fields {
    fields(&[("title", s(title))])
}

/// The stores under `examples/` (copies of private real data, never committed: §19 I): every folder whose
/// `index.md` holds an erDiagram. Empty where the copies are not present.
pub fn example_stores() -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples")];
    while let Some(d) = stack.pop() {
        let Ok(entries) = fs::read_dir(&d) else { continue };
        if fs::read_to_string(d.join("index.md")).is_ok_and(|t| t.lines().any(|l| l.trim() == "erDiagram")) {
            out.push(d.clone());
        }
        for e in entries.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) && !e.file_name().to_string_lossy().starts_with('.') {
                stack.push(e.path());
            }
        }
    }
    out.sort();
    out
}

pub fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).expect("read")
}
