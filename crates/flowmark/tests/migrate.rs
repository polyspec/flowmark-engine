//! `migrate` (design §12): each kind of schema difference, the refusals, and resumption after a crash at every
//! step.

mod common;

use std::fs;
use std::path::Path;

use common::{fields, read, s};
use flowmark::migrate::Base;
use flowmark::{Error, Store, Value};

const BASE: &str = r#"# store

```mermaid
erDiagram
    item {
        %% file items/{id}.md
        key id PK
        enum state "one of open | shut"
        text size "optional"
        text note "optional"
        text task "section Task"
    }
```
"#;

fn setup() -> (tempfile::TempDir, Store) {
    let (dir, st) = common::store_with(BASE);
    for (k, size, note) in [("A", Some("3"), Some("x")), ("B", None, None), ("C", Some("12"), None)] {
        let mut f = fields(&[("state", s("open")), ("task", s(&format!("do {k}")))]);
        if let Some(v) = size {
            f.insert("size".into(), s(v));
        }
        if let Some(v) = note {
            f.insert("note".into(), s(v));
        }
        st.insert("item", Some(k), f).unwrap();
    }
    let plan = st.migrate().unwrap();
    assert_eq!((plan.base, plan.steps.len()), (Base::None, 0));
    (dir, st)
}

/// Change the schema by text replacements and open the store again.
fn with(dir: &Path, edits: &[(&str, &str)]) -> Store {
    let mut text = BASE.to_string();
    for (a, b) in edits {
        assert!(text.contains(a), "{a}");
        text = text.replace(a, b);
    }
    fs::write(dir.join("index.md"), text).unwrap();
    Store::open(dir).unwrap()
}

fn refusals(r: flowmark::Result<flowmark::migrate::Plan>) -> Vec<(String, String, String)> {
    match r {
        Err(Error::Migrate { refusals }) => refusals.into_iter().map(|r| (r.key, r.field, r.rule)).collect(),
        other => panic!("expected refusals, got {other:?}"),
    }
}

#[test]
fn nothing_changes_twice() {
    let (_dir, st) = setup();
    let plan = st.migrate().unwrap();
    assert_eq!((plan.base, plan.steps.len()), (Base::Applied, 0));
}

#[test]
fn an_optional_field_changes_no_file() {
    let (dir, _) = setup();
    let st = with(
        dir.path(),
        &[("        text note \"optional\"\n", "        text note \"optional\"\n        int votes \"optional\"\n")],
    );
    assert_eq!(st.migrate().unwrap().steps.len(), 0);
}

#[test]
fn a_required_field_needs_a_default() {
    let (dir, _) = setup();
    let st = with(
        dir.path(),
        &[("        text note \"optional\"\n", "        text note \"optional\"\n        int votes\n")],
    );
    assert_eq!(
        refusals(st.migrate()),
        [
            ("A".into(), "votes".into(), "required".into()),
            ("B".into(), "votes".into(), "required".into()),
            ("C".into(), "votes".into(), "required".into())
        ]
    );
    let st = with(
        dir.path(),
        &[("        text note \"optional\"\n", "        text note \"optional\"\n        int votes \"default 0\"\n")],
    );
    assert_eq!(st.migrate().unwrap().steps.len(), 3);
    assert_eq!(read(dir.path(), "items/B.md"), "---\nstate: open\nvotes: 0\n---\n\n## Task\n\ndo B\n");
}

#[test]
fn renames_drops_and_removals() {
    let (dir, _) = setup();
    // removing a field that holds values needs `drop`
    let st = with(dir.path(), &[("        text note \"optional\"\n", "")]);
    assert_eq!(refusals(st.migrate()), [("A".into(), "note".into(), "field_removed".into())]);
    let st = with(dir.path(), &[("text note \"optional\"", "text note \"optional, drop\"")]);
    st.migrate().unwrap();
    assert!(!read(dir.path(), "items/A.md").contains("note"));
    // a rename moves the values
    let st = with(
        dir.path(),
        &[
            ("text size \"optional\"", "text length \"optional, was size\""),
            ("text note \"optional\"", "text note \"optional, drop\""),
        ],
    );
    st.migrate().unwrap();
    assert_eq!(st.get("item", "C").unwrap().fields["length"], s("12"));
}

#[test]
fn placement_type_and_template_changes() {
    let (dir, _) = setup();
    // frontmatter to a section
    let st = with(dir.path(), &[("text note \"optional\"", "text note \"optional, section Note\"")]);
    st.migrate().unwrap();
    assert_eq!(read(dir.path(), "items/A.md"), "---\nstate: open\nsize: 3\n---\n\n## Note\n\nx\n\n## Task\n\ndo A\n");
    // a type change applies when every value reads as the new type
    let st = with(
        dir.path(),
        &[
            ("text size \"optional\"", "int size \"optional\""),
            ("text note \"optional\"", "text note \"optional, section Note\""),
        ],
    );
    st.migrate().unwrap();
    assert_eq!(st.get("item", "C").unwrap().fields["size"], Value::Int(12));
    // and is refused when one does not
    let st = with(
        dir.path(),
        &[
            ("text size \"optional\"", "bool size \"optional\""),
            ("text note \"optional\"", "text note \"optional, section Note\""),
        ],
    );
    assert_eq!(
        refusals(st.migrate()),
        [("A".into(), "size".into(), "type".into()), ("C".into(), "size".into(), "type".into())]
    );
    // a new template moves the files
    let edits = [
        ("items/{id}.md", "things/all/{id}.md"),
        ("text size \"optional\"", "int size \"optional\""),
        ("text note \"optional\"", "text note \"optional, section Note\""),
    ];
    let st = with(dir.path(), &edits);
    let plan = st.migrate().unwrap();
    assert_eq!(plan.steps.len(), 3);
    assert!(dir.path().join("things/all/A.md").exists() && !dir.path().join("items").exists());
    // a record with a relative link does not move
    let p = dir.path().join("things/all/B.md");
    fs::write(&p, read(dir.path(), "things/all/B.md").replace("do B", "see [x](../x.md)")).unwrap();
    let st = with(
        dir.path(),
        &[
            ("items/{id}.md", "things/{id}.md"),
            ("text size \"optional\"", "int size \"optional\""),
            ("text note \"optional\"", "text note \"optional, section Note\""),
        ],
    );
    assert_eq!(refusals(st.migrate()), [("B".into(), "".into(), "relative_link".into())]);
}

#[test]
fn states_follow_their_diagram() {
    const MACHINE: &str =
        "erDiagram\n    item {\n        %% file items/{id}.md\n        key id PK\n        enum state\n";
    let (dir, _) = setup();
    let index = |states: &str| {
        BASE.replace("erDiagram\n    item {\n        %% file items/{id}.md\n        key id PK\n        enum state \"one of open | shut\"\n", MACHINE)
            + &format!("\n```mermaid\n---\ntitle: item.state\n---\nstateDiagram-v2\n{states}```\n")
    };
    // removing a state that records hold is refused
    fs::write(dir.path().join("index.md"), index("    [*] --> shut\n")).unwrap();
    let st = Store::open(dir.path()).unwrap();
    assert_eq!(refusals(st.migrate()).len(), 3);
    // a rename moves the records with it
    fs::write(dir.path().join("index.md"), index("    %% was open ready\n    [*] --> ready\n    ready --> shut\n"))
        .unwrap();
    let st = Store::open(dir.path()).unwrap();
    st.migrate().unwrap();
    assert_eq!(st.get("item", "A").unwrap().fields["state"], s("ready"));
}

#[test]
fn a_crash_at_any_step_resumes() {
    let edits =
        [("items/{id}.md", "moved/{id}.md"), ("text note \"optional\"", "text note \"optional, section Note\"")];
    // the store as an uninterrupted migrate leaves it
    let (want_dir, _) = setup();
    with(want_dir.path(), &edits).migrate().unwrap();
    let want: Vec<String> = ["A", "B", "C"].iter().map(|k| read(want_dir.path(), &format!("moved/{k}.md"))).collect();
    for stop in 0..3 {
        let (dir, _) = setup();
        let st = with(dir.path(), &edits);
        st.migrate_until(Some(stop)).unwrap();
        assert!(dir.path().join(".flowmark/migrate.json").exists());
        // the store is held by the plan
        assert!(matches!(st.get("item", "A"), Err(Error::Locked { holder: "migrate" })));
        assert!(matches!(
            st.insert("item", Some("Z"), fields(&[("state", s("open")), ("task", s("z"))])),
            Err(Error::Locked { .. })
        ));
        let plan = Store::open(dir.path()).unwrap().migrate().unwrap();
        assert_eq!(plan.base, Base::Resume);
        let got: Vec<String> = ["A", "B", "C"].iter().map(|k| read(dir.path(), &format!("moved/{k}.md"))).collect();
        assert_eq!(got, want, "stopped after {stop}");
        assert!(!dir.path().join("items").exists());
        assert_eq!(Store::open(dir.path()).unwrap().migrate().unwrap().steps.len(), 0);
    }
}

#[test]
fn a_new_clone_compares_with_head() {
    let (dir, _) = setup();
    fs::remove_dir_all(dir.path().join(".flowmark")).unwrap();
    let git = |args: &[&str]| {
        assert!(
            std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap()
                .status
                .success()
        );
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "x"]);
    let st = with(dir.path(), &[("text size \"optional\"", "text length \"optional, was size\"")]);
    let plan = st.migrate().unwrap();
    assert_eq!((plan.base, plan.steps.len()), (Base::Head, 2));
}
