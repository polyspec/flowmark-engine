//! Experiments (design §11): what happens to the links of a record that a person renames, moves, copies, deletes or
//! saves by hand, on this platform, with and without a watch. Each scenario reports a row: whether the engine
//! followed the rename, by which evidence, whether a second settle changes nothing (idempotence), and what `check`
//! reports afterwards. The rows are printed, and written to `$FLOWMARK_HAND_LINKS_REPORT` when it is set, which CI
//! puts in each platform's run summary.
//!
//! Only the invariants that must hold everywhere are asserted: a settle that writes nothing the second time, and
//! no link that points at a key that is neither the old nor the new one. The rest is observed, not presumed.

mod common;

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use common::{s, store, task};
use flowmark::index::Watch;
use flowmark::store::Store;

/// What one scenario showed.
struct Row {
    case: &'static str,
    mode: &'static str,
    link: String,
    relinks: String,
    second: usize,
    unchanged: bool,
    problems: String,
    file: String,
}

/// The link field of `T2`, as its file says it.
fn parent_of(root: &Path) -> String {
    let text = fs::read_to_string(root.join("tasks/T2.md")).unwrap_or_default();
    text.lines().find_map(|l| l.strip_prefix("- parent: ")).unwrap_or("(none)").to_string()
}

fn snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.join("tasks")];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push((p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"), fs::read(&p).unwrap()));
            }
        }
    }
    out.sort();
    out
}

/// T1, and T2 whose parent is T1, written through the engine; then `hand` changes files under the store root; then
/// a store settles the links, twice.
fn run(case: &'static str, watched: bool, hand: impl FnOnce(&Path)) -> Row {
    run_then(case, watched, hand, |_| {})
}

/// `run`, with `after` changing files once more after the first settle (and that settle's notifications).
fn run_then(case: &'static str, watched: bool, hand: impl FnOnce(&Path), after: impl FnOnce(&Path)) -> Row {
    let (dir, st) = store();
    st.insert("task", Some("T1"), task("one")).unwrap();
    let mut two = task("two");
    two.insert("parent".into(), s("T1"));
    st.insert("task", Some("T2"), two).unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    // the index saved as the engine last saw the store, as a process that stopped leaves it
    st.count("task", &[]).unwrap();
    let watch = watched.then(|| Watch::start(&root).unwrap());
    let st = match &watch {
        Some(w) => {
            let st = Store::open_watched(&root, w.cache.clone()).unwrap();
            st.count("task", &[]).unwrap();
            st
        }
        None => Store::open(&root).unwrap(),
    };
    hand(&root);
    if let Some(w) = &watch {
        w.cache.sync(&root).unwrap();
    }
    let mut first = st.settle_links().unwrap();
    // the engine's own writes come back as notifications: they must settle to nothing
    if let Some(w) = &watch {
        w.cache.sync(&root).unwrap();
    }
    after(&root);
    if let Some(w) = &watch {
        w.cache.sync(&root).unwrap();
    }
    first.extend(st.settle_links().unwrap());
    if let Some(w) = &watch {
        w.cache.sync(&root).unwrap();
    }
    let before = snapshot(&root);
    let second = st.settle_links().unwrap();
    if let Some(w) = &watch {
        w.cache.sync(&root).unwrap();
    }
    let third = st.settle_links().unwrap();
    let after = snapshot(&root);
    let problems = st.check().map(|r| {
        let mut p: Vec<String> = r.problems.iter().map(|p| format!("{} {}", p.code, p.path)).collect();
        p.sort();
        p.join(", ")
    });
    let file = problems_file(&root);
    Row {
        file,
        case,
        mode: if watched { "watched" } else { "no watch" },
        link: parent_of(&root),
        relinks: first.iter().map(|r| format!("{}→{} by {}", r.from, r.to, r.by)).collect::<Vec<_>>().join(", "),
        second: second.len() + third.len(),
        unchanged: before == after,
        problems: problems.unwrap_or_else(|e| format!("check failed: {e}")),
    }
}

/// What `PROBLEMS.md` says, one `problem: file` per row, or `(none)` when there is no such file.
fn problems_file(root: &Path) -> String {
    match fs::read_to_string(root.join("PROBLEMS.md")) {
        Err(_) => "(none)".into(),
        Ok(t) => t
            .lines()
            .filter(|l| l.starts_with("| ["))
            .map(|l| {
                let c: Vec<&str> = l.split(" | ").collect();
                format!("{}: {}", c[1], c[0].trim_start_matches("| [").split(']').next().unwrap_or(""))
            })
            .collect::<Vec<_>>()
            .join(", "),
    }
}

fn rename(root: &Path, from: &str, to: &str) {
    let to = root.join(to);
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    fs::rename(root.join(from), to).unwrap();
}

/// An editor's save: a new file written beside the old, then renamed over it.
fn atomic_save(root: &Path, rel: &str, text: &str) {
    let tmp = root.join("tasks/.T1.md.swp");
    fs::write(&tmp, text).unwrap();
    fs::rename(&tmp, root.join(rel)).unwrap();
}

#[test]
fn hand_edits_and_links() {
    type Hand = fn(&Path);
    let cases: &[(&'static str, Hand)] = &[
        ("1 rename, same content", |r| rename(r, "tasks/T1.md", "tasks/T9.md")),
        ("2 move to another folder", |r| rename(r, "tasks/T1.md", "tasks/sub/T9.md")),
        ("3 rename and edit", |r| {
            rename(r, "tasks/T1.md", "tasks/T9.md");
            let p = r.join("tasks/T9.md");
            let t = fs::read_to_string(&p).unwrap().replace("# one", "# one, edited");
            fs::OpenOptions::new().write(true).truncate(true).open(&p).unwrap();
            let mut f = fs::OpenOptions::new().write(true).open(&p).unwrap();
            std::io::Write::write_all(&mut f, t.as_bytes()).unwrap();
        }),
        ("4 delete", |r| fs::remove_file(r.join("tasks/T1.md")).unwrap()),
        ("5 copy twice, delete the first", |r| {
            fs::copy(r.join("tasks/T1.md"), r.join("tasks/T8.md")).unwrap();
            fs::copy(r.join("tasks/T1.md"), r.join("tasks/T9.md")).unwrap();
            fs::remove_file(r.join("tasks/T1.md")).unwrap();
        }),
        ("7a chain T1→T8→T9", |r| {
            rename(r, "tasks/T1.md", "tasks/T8.md");
            rename(r, "tasks/T8.md", "tasks/T9.md");
        }),
        ("7b swap T1 and T3", |r| {
            fs::write(r.join("tasks/T3.md"), "---\nstate: open\nrank: z\n---\n\n# three\n").unwrap();
            rename(r, "tasks/T1.md", "tasks/tmp.md");
            rename(r, "tasks/T3.md", "tasks/T1.md");
            rename(r, "tasks/tmp.md", "tasks/T3.md");
        }),
        ("8 rename by case", |r| rename(r, "tasks/T1.md", "tasks/t1.md")),
        ("11 editor's atomic save", |r| {
            let t = fs::read_to_string(r.join("tasks/T1.md")).unwrap().replace("# one", "# one, saved");
            atomic_save(r, "tasks/T1.md", &t);
        }),
        ("13 link path written wrong", |r| {
            let p = r.join("tasks/T2.md");
            let t = fs::read_to_string(&p).unwrap().replace("[T1](T1.md)", "[T1](../elsewhere/T1.md)");
            fs::write(&p, t).unwrap();
        }),
        ("14 rename with CRLF line ends", |r| {
            rename(r, "tasks/T1.md", "tasks/T9.md");
            let p = r.join("tasks/T9.md");
            let t = fs::read_to_string(&p).unwrap().replace('\n', "\r\n");
            let mut f = fs::OpenOptions::new().write(true).truncate(true).open(&p).unwrap();
            std::io::Write::write_all(&mut f, t.as_bytes()).unwrap();
        }),
    ];
    let mut rows = Vec::new();
    for (case, hand) in cases {
        for watched in [false, true] {
            rows.push(run(case, watched, hand));
        }
    }
    rows.push(stale_buffer());
    rows.push(many_at_once(500));
    let mut table = format!(
        "### hand edits and links: {} {}\n\n| case | mode | T2's link after | relinked | 2nd/3rd settle wrote | files unchanged | check | PROBLEMS.md |\n|---|---|---|---|---:|---|---|---|\n",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    for r in &rows {
        writeln!(
            table,
            "| {} | {} | `{}` | {} | {} | {} | {} | {} |",
            r.case, r.mode, r.link, r.relinks, r.second, r.unchanged, r.problems, r.file
        )
        .unwrap();
    }
    println!("{table}");
    if let Ok(p) = std::env::var("FLOWMARK_HAND_LINKS_REPORT") {
        fs::write(p, &table).unwrap();
    }
    for r in &rows {
        assert_eq!((r.second, r.unchanged), (0, true), "{}, {}: a settle after the first wrote again", r.case, r.mode);
        assert!(
            ["T1", "T3", "T8", "T9", "t1", "(none)", "F0", "F499"]
                .iter()
                .any(|k| r.link.starts_with(&format!("[{k}]")))
                || r.link == "(none)",
            "{}, {}: a link to an unknown key: {}",
            r.case,
            r.mode,
            r.link
        );
    }
}

/// 12: an editor that still holds T2 as it was writes it back after the engine relinked it: the link names T1
/// again, which no file holds now.
fn stale_buffer() -> Row {
    let old = std::cell::RefCell::new(String::new());
    run_then(
        "12 stale buffer writes the old link back",
        true,
        |r| {
            *old.borrow_mut() = fs::read_to_string(r.join("tasks/T2.md")).unwrap();
            rename(r, "tasks/T1.md", "tasks/T9.md");
        },
        |r| fs::write(r.join("tasks/T2.md"), old.borrow().as_str()).unwrap(),
    )
}

/// 10: many records renamed at once, as a checkout does: each of `n` targets has one record that points at it.
fn many_at_once(n: usize) -> Row {
    let (dir, st) = store();
    for i in 0..n {
        st.insert("task", Some(&format!("F{i}")), task("f")).unwrap();
        let mut x = task("x");
        x.insert("parent".into(), s(&format!("F{i}")));
        st.insert("task", Some(&format!("R{i}")), x).unwrap();
    }
    let root = fs::canonicalize(dir.path()).unwrap();
    let w = Watch::start(&root).unwrap();
    let st = Store::open_watched(&root, w.cache.clone()).unwrap();
    st.count("task", &[]).unwrap();
    for i in 0..n {
        rename(&root, &format!("tasks/F{i}.md"), &format!("tasks/G{i}.md"));
    }
    w.cache.sync(&root).unwrap();
    let first = st.settle_links().unwrap();
    w.cache.sync(&root).unwrap();
    let before = snapshot(&root);
    let second = st.settle_links().unwrap();
    let after = snapshot(&root);
    let followed = (0..n)
        .filter(|i| {
            fs::read_to_string(root.join(format!("tasks/R{i}.md"))).unwrap().contains(&format!("[G{i}](G{i}.md)"))
        })
        .count();
    Row {
        case: "10 many renamed at once",
        mode: "watched",
        link: format!("[F0] … {followed} of {n} followed"),
        relinks: format!("{} relinks", first.len()),
        second: second.len(),
        unchanged: before == after,
        problems: st.check().map(|r| format!("{} problems", r.problems.len())).unwrap_or_default(),
        file: problems_file(&root),
    }
}
