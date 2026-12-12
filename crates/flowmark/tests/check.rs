//! `check` (design §8, §4.5): one violation of each rule, each reported with its code, and a clean store.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

use common::{s, store, task};
use flowmark::check::Head;
use flowmark::{Patch, Store};

fn codes(st: &Store) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> =
        st.check().unwrap().problems.into_iter().map(|p| (p.code.to_string(), p.path)).collect();
    v.sort();
    v
}

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

#[test]
fn a_clean_store_has_no_problem() {
    let (_dir, st) = store();
    st.insert("task", Some("T1"), task("a")).unwrap();
    let r = st.check().unwrap();
    assert_eq!((r.records, r.problems.len(), r.head), (1, 0, Head::NotGit));
}

#[test]
fn each_rule_is_reported() {
    let (dir, st) = store();
    let root = dir.path();
    st.insert("task", Some("T1"), task("a")).unwrap();
    let ok = "---\nstate: open\nrank: i\n---\n\n# x\n";
    write(root, "tasks/M1.md", "---\ncolour: red\n---\n");
    write(root, "tasks/E1.md", "---\nstate: lost\nrank: i\n---\n\n# x\n");
    write(root, "tasks/D1.md", "---\nstate: open\nrank: i\n---\n\n# x\n\n## Links\n\n- parent: [T9](T9.md)\n");
    write(root, "tasks/sub/P1.md", ok);
    write(root, "tasks/x/T1.md", ok);
    write(root, "tasks/L1.md", "---\nstate: open\nrank: i\n---\n\n# x\n\nsee [the spec](../spec.md)\n");
    write(root, "tasks/N1.md", "---\nstate: open\nrank: i\n---\n# x\n");
    write(root, "tasks/U1.md", "---\nstate: open\nslug: same\nrank: i\n---\n\n# x\n");
    write(root, "tasks/U2.md", "---\nstate: open\nslug: same\nrank: i\n---\n\n# x\n");
    write(root, "tasks/con.md", ok);
    write(root, "tasks/I1.md", "---\nstate: done\nrank: i\n---\n\n# x\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("tasks/T1.md"), root.join("tasks/S1.md")).unwrap();
    let got = codes(&st);
    let want: Vec<(String, String)> = [
        ("dangling", "tasks/D1.md"),
        ("duplicate_key", "tasks/x/T1.md"),
        ("invalid", "tasks/E1.md"),
        ("invalid", "tasks/I1.md"),
        ("key", "tasks/con.md"),
        ("malformed", "tasks/M1.md"),
        ("misplaced", "tasks/sub/P1.md"),
        ("not_standard_form", "tasks/N1.md"),
        ("relative_link", "tasks/L1.md"),
        #[cfg(unix)]
        ("symlink", "tasks/S1.md"),
        ("unique", "tasks/U2.md"),
    ]
    .iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect();
    assert_eq!(got, want);
    // the invalid rules: an enum value, and a state's invariant
    let r = st.check().unwrap();
    let rules: Vec<_> = r.problems.iter().filter(|p| p.code == "invalid").map(|p| p.detail["rule"].clone()).collect();
    assert_eq!(rules, ["enum", "required_in"]);
}

#[test]
fn keys_equal_but_for_case() {
    let (dir, st) = store();
    write(dir.path(), "tasks/K1.md", "---\nstate: open\nrank: i\n---\n\n# x\n");
    // a second spelling in another folder (a case-insensitive file system cannot hold both in one)
    write(dir.path(), "tasks/b/k1.md", "---\nstate: open\nrank: i\n---\n\n# x\n");
    let got = codes(&st);
    assert!(
        got.contains(&("key_case".into(), "tasks/b/k1.md".into()))
            || got.contains(&("key_case".into(), "tasks/K1.md".into())),
        "{got:?}"
    );
}

#[test]
fn a_folder_wider_than_github_recommends() {
    let (dir, st) = store();
    for i in 0..=flowmark::check::FOLDER_WIDTH {
        write(dir.path(), &format!("tasks/W{i}.md"), "---\nstate: open\nrank: i\n---\n\n# x\n");
    }
    let r = st.check().unwrap();
    let wide: Vec<_> = r.problems.iter().filter(|p| p.code == "folder_width").collect();
    assert_eq!((wide.len(), wide[0].path.as_str(), wide[0].detail["entries"].as_str()), (1, "tasks", "3001"));
}

fn git(root: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(root)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?}");
}

#[test]
fn states_are_compared_with_head() {
    let (dir, st) = store();
    let root = dir.path();
    git(root, &["init", "-q"]);
    assert_eq!(st.check().unwrap().head, Head::NoHead);
    st.insert("task", Some("T1"), task("a")).unwrap();
    st.insert("task", Some("T2"), task("b")).unwrap();
    let to = |k: &str, state: &str, evidence: Option<&str>| {
        let mut p: Patch = [("state".to_string(), Some(s(state)))].into();
        if let Some(e) = evidence {
            p.insert("evidence".into(), Some(s(e)));
        }
        st.update("task", k, &p, &Patch::new()).unwrap();
    };
    to("T1", "active", None);
    to("T1", "done", Some("ran"));
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "x"]);
    // by hand: done back to open (no path leads out of done); open to done over two engine steps is fine
    let p = root.join("tasks/T1.md");
    fs::write(&p, fs::read_to_string(&p).unwrap().replace("state: done", "state: open")).unwrap();
    to("T2", "active", None);
    to("T2", "done", Some("ran"));
    // a record new since HEAD is not compared
    st.insert("task", Some("T3"), task("c")).unwrap();
    let r = st.check().unwrap();
    assert_eq!(r.head, Head::Compared);
    let found: Vec<_> = r.problems.iter().map(|p| (p.code, p.path.as_str(), p.detail.get("head").cloned())).collect();
    assert_eq!(found, [("unreachable_state", "tasks/T1.md", Some("done".to_string()))]);
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap().flatten() {
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if e.file_type().unwrap().is_dir() {
            copy_dir(&src, &dst);
        } else {
            fs::copy(&src, &dst).unwrap();
        }
    }
}

/// The report of `check` on a copy of each real-data store under `private/` matches the reference checker
/// `tools/check_store.py` (§15 step 6, §19 F): the same records, the same dangling references by entity and field,
/// and nothing else from either. Optional, since the copies are private and the reference needs python3:
/// `cargo test -- --ignored` where they are present. `check` writes its index, so it runs on a copy.
#[test]
#[ignore]
fn real_fixtures_check_like_the_reference() {
    use std::collections::BTreeMap;
    let stores = common::example_stores();
    assert!(!stores.is_empty(), "no store under private/");
    let reference = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/check_store.py");
    for src in stores {
        let dir = tempfile::tempdir().unwrap();
        copy_dir(&src, dir.path());
        let _ = fs::remove_dir_all(dir.path().join(".flowmark"));

        let out = Command::new("python3").arg(&reference).arg(dir.path()).output().expect("run python3");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(out.status.success(), "{src:?}: the reference reports a problem:\n{text}");
        let mut lines = text.lines();
        let head = lines.next().unwrap();
        let want_records: usize = head.split(" records").next().unwrap().rsplit(' ').next().unwrap().parse().unwrap();
        let mut want = BTreeMap::new();
        for l in lines {
            if let Some(rest) = l.trim().strip_prefix("dangling ") {
                let (what, n) = rest.rsplit_once(": ").unwrap();
                let field = what.split(" -> ").next().unwrap().to_string();
                want.insert(field, n.parse::<usize>().unwrap());
            }
        }

        let st = Store::open(dir.path()).unwrap();
        let r = st.check().unwrap();
        let mut got = BTreeMap::new();
        for p in &r.problems {
            assert_eq!(p.code, "dangling", "{src:?}: {p:?}");
            let e = st.schema.entities.iter().find(|e| p.path.starts_with(&format!("{}/", e.file.folder()))).unwrap();
            *got.entry(format!("{}.{}", e.name, p.detail["field"])).or_insert(0) += 1;
        }
        assert_eq!(r.records, want_records, "{src:?}");
        assert_eq!(got, want, "{src:?}");
    }
}
