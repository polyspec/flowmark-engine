//! The index (design §10): the racy rule, the index after any sequence of writes equals one built from nothing,
//! and the watch follows the OS's notifications.

mod common;

use std::fs;
use std::time::{Duration, SystemTime};

use common::{read, s, store, task};
use flowmark::index::{self, Watch};
use flowmark::{Patch, Store, Value};
use proptest::prelude::*;

fn entries(st: &Store) -> Vec<(String, String)> {
    let ix = st.index(st.schema.entity("task").unwrap()).unwrap();
    ix.entries.iter().map(|(k, x)| (k.clone(), format!("{:?}", x.front))).collect()
}

#[test]
fn racy_entries_are_read_again() {
    let (dir, st) = store();
    st.insert("task", Some("T1"), task("aaaa")).unwrap();
    let p = dir.path().join("tasks/T1.md");
    // an mtime not before the scan: the file may change again within the clock's resolution
    let later = SystemTime::now() + Duration::from_secs(60);
    fs::File::options().write(true).open(&p).unwrap().set_modified(later).unwrap();
    let before = entries(&st);
    // same size, same mtime, other content
    fs::write(&p, read(dir.path(), "tasks/T1.md").replace("state: open", "state: done")).unwrap();
    fs::File::options().write(true).open(&p).unwrap().set_modified(later).unwrap();
    let after = entries(&st);
    assert_ne!(before, after);
    assert!(after[0].1.contains("done"), "{after:?}");
    assert_eq!(st.get("task", "T1").unwrap().fields["state"], s("done"));
}

#[derive(Debug, Clone)]
enum Op {
    Insert(u8, i64),
    Update(u8, i64),
    Delete(u8),
    /// By hand, in `tasks/` or in `tasks/sub/`: the second makes a key that two files hold.
    HandWrite(bool, u8, String),
    HandRemove(bool, u8),
    /// By hand: `tasks/sub` moved to `tasks/moved` or back, its files with it.
    HandMoveFolder,
    /// By hand: `tasks/sub` removed with its files.
    HandRemoveFolder,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0u8..6, any::<i64>()).prop_map(|(k, p)| Op::Insert(k, p)),
        (0u8..6, any::<i64>()).prop_map(|(k, p)| Op::Update(k, p)),
        (0u8..6).prop_map(Op::Delete),
        (0u8..6, "(---\nstate: open\n(slug: s[0-2]\n)?(rank: [a-c]\n)?(parent: T[0-5]\n)?---\n\n)?# [a-z]{1,8}\n")
            .prop_map(|(k, t)| Op::HandWrite(false, k, t)),
        (0u8..6, "---\nstate: open\n---\n\n# [a-z]{1,8}\n").prop_map(|(k, t)| Op::HandWrite(true, k, t)),
        (0u8..6).prop_map(|k| Op::HandRemove(false, k)),
        (0u8..6).prop_map(|k| Op::HandRemove(true, k)),
        Just(Op::HandMoveFolder),
        Just(Op::HandRemoveFolder),
    ]
}

/// Apply one operation, by the engine through `st` or by hand in `root`.
fn apply(st: &Store, root: &std::path::Path, o: Op) {
    let key = |k: u8| format!("T{k}");
    let _ = match o {
        Op::Insert(k, p) => {
            let mut f = task("t");
            f.insert("points".into(), Value::Int(p));
            f.insert("slug".into(), s(&format!("s{}", p.rem_euclid(3))));
            if p % 2 == 0 {
                f.insert("parent".into(), s(&key((p.rem_euclid(6)) as u8)));
            }
            st.insert("task", Some(&key(k)), f).map(|_| ())
        }
        Op::Update(k, p) => {
            let patch: Patch = [
                ("points".to_string(), Some(Value::Int(p))),
                ("slug".to_string(), (p % 2 == 0).then(|| s(&format!("s{}", p.rem_euclid(3))))),
            ]
            .into();
            st.update("task", &key(k), &patch, &Patch::new()).map(|_| ())
        }
        Op::Delete(k) => st.delete("task", &key(k), &Patch::new()),
        Op::HandWrite(sub, k, t) => {
            let dir = root.join(if sub { "tasks/sub" } else { "tasks" });
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(format!("{}.md", key(k))), t).unwrap();
            Ok(())
        }
        Op::HandRemove(sub, k) => {
            let dir = root.join(if sub { "tasks/sub" } else { "tasks" });
            let _ = fs::remove_file(dir.join(format!("{}.md", key(k))));
            Ok(())
        }
        Op::HandMoveFolder => {
            let (a, b) = (root.join("tasks/sub"), root.join("tasks/moved"));
            let _ = if a.exists() && !b.exists() { fs::rename(&a, &b) } else { fs::rename(&b, &a) };
            Ok(())
        }
        Op::HandRemoveFolder => {
            let _ = fs::remove_dir_all(root.join("tasks/sub"));
            Ok(())
        }
    };
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// The saved index, kept by the stat and racy rules through writes by the engine and by hand, is the index a
    /// scan from nothing builds, its lookups included.
    #[test]
    fn index_equals_a_fresh_scan(ops in proptest::collection::vec(op(), 1..25)) {
        let (dir, st) = store();
        let e = st.schema.entity("task").unwrap().clone();
        for o in ops {
            apply(&st, dir.path(), o);
            let kept = st.index(&e).unwrap();
            let fresh = index::scan(dir.path(), &e, None).unwrap();
            prop_assert_eq!(&kept.entries, &fresh.entries);
            prop_assert_eq!(&kept.lookup, &fresh.lookup);
            prop_assert_eq!(&kept.duplicates, &fresh.duplicates);
        }
    }

    /// The same through a watch: after `sync`, the cache kept by notifications alone equals a fresh scan.
    #[test]
    fn the_watched_index_equals_a_fresh_scan(ops in proptest::collection::vec(op(), 1..25)) {
        let (dir, _) = store();
        let root = fs::canonicalize(dir.path()).unwrap();
        let watch = Watch::start(&root).unwrap();
        let ws = Store::open_watched(&root, watch.cache.clone()).unwrap();
        let e = ws.schema.entity("task").unwrap().clone();
        for o in ops {
            apply(&ws, &root, o);
            watch.cache.sync(&root).unwrap();
            let kept = ws.index(&e).unwrap();
            let fresh = index::scan(&root, &e, None).unwrap();
            prop_assert_eq!(&kept.entries, &fresh.entries);
            prop_assert_eq!(&kept.lookup, &fresh.lookup);
            prop_assert_eq!(&kept.duplicates, &fresh.duplicates);
        }
    }
}

/// A hand edit just before a write of a watched store: the write's checks see it without waiting for anything
/// but the notifications (`Cache::sync`).
#[test]
fn a_watched_write_sees_the_hand_edit_before_it() {
    let (dir, st) = store();
    st.insert("task", Some("T1"), task("one")).unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let watch = Watch::start(&root).unwrap();
    let ws = Store::open_watched(&root, watch.cache.clone()).unwrap();
    ws.index(ws.schema.entity("task").unwrap()).unwrap();
    for i in 0..20 {
        fs::write(
            root.join(format!("tasks/H{i}.md")),
            format!("---\nstate: open\nslug: u{i}\nrank: r\nparent: T1\n---\n\n# x\n"),
        )
        .unwrap();
        let mut f = task("t");
        f.insert("slug".into(), s(&format!("u{i}")));
        let err = ws.insert("task", Some(&format!("N{i}")), f).unwrap_err();
        assert_eq!(err.code(), "invalid", "{err:?}");
    }
    // a key equal but for case, written by hand in another folder of the entity
    fs::create_dir_all(root.join("tasks/b")).unwrap();
    fs::write(root.join("tasks/b/k1.md"), "---\nstate: open\nrank: r\n---\n\n# x\n").unwrap();
    let err = ws.insert("task", Some("K1"), task("t")).unwrap_err();
    assert_eq!(err.code(), "invalid", "{err:?}");
    let err = ws.delete("task", "T1", &Patch::new()).unwrap_err();
    assert_eq!(err.code(), "referenced", "{err:?}");
    // the last rank by hand is the one the next insert follows
    fs::write(root.join("tasks/Z.md"), "---\nstate: open\nrank: y\n---\n\n# x\n").unwrap();
    ws.insert("task", Some("Z2"), task("t")).unwrap();
    assert_eq!(ws.get("task", "Z2").unwrap().fields["rank"], s("z"));
}

#[test]
fn the_watch_follows_notifications() {
    let (dir, st) = store();
    st.insert("task", Some("T1"), task("one")).unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let watch = Watch::start(&root).unwrap();
    let ws = Store::open_watched(&root, watch.cache.clone()).unwrap();
    let e = ws.schema.entity("task").unwrap().clone();
    assert_eq!(ws.index(&e).unwrap().entries.len(), 1);
    // a hand edit: the notification names the file, and only that file is read again
    let p = root.join("tasks/T1.md");
    fs::write(&p, "# changed\n").unwrap();
    assert!(watch.cache.wait_for(&p, Duration::from_secs(30)), "no notification for {p:?}");
    let ix = ws.index(&e).unwrap();
    assert_eq!(
        format!("{:?}", ix.entries["T1"].front),
        format!("{:?}", index::scan(&root, &e, None).unwrap().entries["T1"].front)
    );
    // a new file
    let p2 = root.join("tasks/T2.md");
    fs::write(&p2, "# two\n").unwrap();
    assert!(watch.cache.wait_for(&p2, Duration::from_secs(30)), "no notification for {p2:?}");
    assert_eq!(ws.index(&e).unwrap().entries.len(), 2);
    // lost events: the next read is a full scan
    fs::remove_file(&p2).unwrap();
    watch.cache.lost_events();
    assert_eq!(ws.index(&e).unwrap().entries.len(), 1);
}

/// A file made, edited or deleted by hand counts at once: a store opened after it (one per request, as the servers
/// open it) catches up at its first read and lists and counts it, without waiting for anything but the
/// notifications. A store value sees its own writes.
#[test]
fn a_hand_change_counts_at_the_next_store() {
    use flowmark::{Pred, Query};
    let (dir, st) = store();
    st.insert("task", Some("T1"), task("one")).unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let watch = Watch::start(&root).unwrap();
    let open = || Store::open_request(&root, watch.cache.clone()).unwrap();
    let done = || vec![("state".to_string(), Pred::In(vec![s("done")]))];
    let keys = |st: &Store| -> Vec<String> {
        st.list("task", &Query { limit: 10, ..Default::default() }).unwrap().items.into_iter().map(|i| i.key).collect()
    };
    let first = open();
    assert_eq!(first.count("task", &[]).unwrap(), 1);
    // made by hand
    fs::write(root.join("tasks/T2.md"), "---\nstate: done\nrank: s\n---\n\n# by hand\n\n## Evidence\n\nyes\n").unwrap();
    let st = open();
    assert_eq!((st.count("task", &[]).unwrap(), st.count("task", &done()).unwrap()), (2, 1));
    assert_eq!(keys(&st), ["T1", "T2"]);
    // edited by hand: its state is counted as it is now
    let p = root.join("tasks/T2.md");
    fs::write(&p, read(&root, "tasks/T2.md").replace("state: done", "state: open")).unwrap();
    assert_eq!(open().count("task", &done()).unwrap(), 0);
    // deleted by hand
    fs::remove_file(&p).unwrap();
    let st = open();
    assert_eq!(st.count("task", &[]).unwrap(), 1);
    assert_eq!(keys(&st), ["T1"]);
    // a store value that has read sees its own write
    st.insert("task", Some("T3"), task("three")).unwrap();
    assert_eq!(st.count("task", &[]).unwrap(), 2);
    assert_eq!(keys(&st), ["T1", "T3"]);
}

/// A store value kept across requests (`open_watched`) catches up at every read: a hand edit counts at once.
#[test]
fn a_long_lived_store_sees_each_hand_change() {
    let (dir, st) = store();
    st.insert("task", Some("T1"), task("one")).unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let watch = Watch::start(&root).unwrap();
    let ws = Store::open_watched(&root, watch.cache.clone()).unwrap();
    for i in 2..12 {
        fs::write(root.join(format!("tasks/T{i}.md")), "---\nstate: open\nrank: s\n---\n\n# by hand\n").unwrap();
        assert_eq!(ws.count("task", &[]).unwrap(), i, "the write of T{i}");
    }
    for i in 2..12 {
        fs::remove_file(root.join(format!("tasks/T{i}.md"))).unwrap();
        assert_eq!(ws.count("task", &[]).unwrap(), 12 - i, "the removal of T{i}");
    }
}

/// A folder moved in by hand, with records in it, is walked alone: its records have no notification of their
/// own, and the entity is not scanned again (a full scan moves the index's scan time). The index equals a fresh
/// scan.
#[test]
fn a_folder_moved_in_is_read_alone() {
    let (dir, st) = store();
    st.insert("note", None, flowmark::Fields::new()).ok();
    let root = fs::canonicalize(dir.path()).unwrap();
    let watch = Watch::start(&root).unwrap();
    let ws = Store::open_watched(&root, watch.cache.clone()).unwrap();
    let e = ws.schema.entity("note").unwrap().clone();
    let before = ws.index(&e).unwrap();
    let key = "20260101-000000.000001-aaaa";
    // made outside every entity's folder, then moved in
    let folder = root.join("staging/2026/01");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(format!("{key}.md")), "## Body\n\nhand\n").unwrap();
    fs::create_dir_all(root.join("notes")).unwrap();
    fs::rename(root.join("staging/2026"), root.join("notes/2026")).unwrap();
    // `index` answers as of the last catch-up
    watch.cache.sync(&root).unwrap();
    let after = ws.index(&e).unwrap();
    assert!(after.entries.contains_key(key));
    assert_eq!(after.scanned_ns, before.scanned_ns, "no full scan");
    assert_eq!(after.entries, index::scan(&root, &e, None).unwrap().entries);
    // and the folder removed by hand
    fs::remove_dir_all(root.join("notes/2026")).unwrap();
    watch.cache.sync(&root).unwrap();
    let gone = ws.index(&e).unwrap();
    assert!(!gone.entries.contains_key(key));
    assert_eq!(gone.scanned_ns, before.scanned_ns, "no full scan");
}

/// A record renamed by hand to another case of its name: one record, as the walk of a fresh scan finds it, on a
/// file system that folds case and on one that does not.
#[test]
fn a_rename_by_case_leaves_one_record() {
    let (dir, st) = store();
    st.insert("task", Some("k1"), task("one")).unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let watch = Watch::start(&root).unwrap();
    let ws = Store::open_watched(&root, watch.cache.clone()).unwrap();
    let e = ws.schema.entity("task").unwrap().clone();
    assert_eq!(ws.count("task", &[]).unwrap(), 1);
    fs::rename(root.join("tasks/k1.md"), root.join("tasks/K1.md")).unwrap();
    assert_eq!(ws.count("task", &[]).unwrap(), 1);
    let keys: Vec<String> = ws.index(&e).unwrap().entries.into_keys().collect();
    assert_eq!(keys, ["K1"]);
    assert_eq!(ws.index(&e).unwrap().entries, index::scan(&root, &e, None).unwrap().entries);
}

/// Where case folds, an entity folder whose name on disk differs from the schema's in case is the entity's folder:
/// the notifications spell it as the disk does, and still reach the index.
#[test]
fn a_folder_spelt_in_another_case_is_followed() {
    let (dir, st) = store();
    st.insert("task", Some("T1"), task("one")).unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let watch = Watch::start(&root).unwrap();
    if !root.join(".FLOWMARK").exists() {
        return; // the file system does not fold case: `Tasks` is another folder
    }
    fs::rename(root.join("tasks"), root.join("Tasks")).unwrap();
    let ws = Store::open_watched(&root, watch.cache.clone()).unwrap();
    assert_eq!(ws.count("task", &[]).unwrap(), 1);
    fs::write(root.join("Tasks/T2.md"), "---\nstate: open\nrank: s\n---\n\n# by hand\n").unwrap();
    assert_eq!(ws.count("task", &[]).unwrap(), 2);
    fs::remove_file(root.join("Tasks/T1.md")).unwrap();
    assert_eq!(ws.count("task", &[]).unwrap(), 1);
}

/// Reading changes nothing: the engine's own reads of records and folders (Linux's inotify reports every open)
/// reach no listener as a change, while an edit by hand does.
#[test]
fn reads_are_no_change() {
    use std::sync::{Arc, Mutex};
    let (dir, st) = store();
    st.insert("task", Some("T1"), task("one")).unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let heard: Arc<Mutex<Vec<std::path::PathBuf>>> = Arc::default();
    let h = Arc::clone(&heard);
    let watch = Watch::start_with(&root, Some(Box::new(move |paths, _| h.lock().unwrap().extend(paths)))).unwrap();
    let ws = Store::open_watched(&root, watch.cache.clone()).unwrap();
    // the insert's own notifications can arrive after the watch starts (FSEvents delivers them late): they are
    // taken first, so that only what the reads below cause is heard
    watch.cache.sync(&root).unwrap();
    heard.lock().unwrap().clear();
    for _ in 0..3 {
        ws.get("task", "T1").unwrap();
        ws.list("task", &flowmark::Query { limit: 10, ..Default::default() }).unwrap();
        ws.check().unwrap();
    }
    watch.cache.sync(&root).unwrap();
    assert_eq!(*heard.lock().unwrap(), Vec::<std::path::PathBuf>::new(), "reads were heard as changes");
    let p = root.join("tasks/T1.md");
    fs::write(&p, read(&root, "tasks/T1.md").replace("# one", "# one, by hand")).unwrap();
    watch.cache.sync(&root).unwrap();
    assert!(heard.lock().unwrap().contains(&p), "the edit was not heard");
}
