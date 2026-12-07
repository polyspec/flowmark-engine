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
    HandWrite(u8, String),
    HandRemove(u8),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0u8..6, any::<i64>()).prop_map(|(k, p)| Op::Insert(k, p)),
        (0u8..6, any::<i64>()).prop_map(|(k, p)| Op::Update(k, p)),
        (0u8..6).prop_map(Op::Delete),
        (0u8..6, "(---\nstate: open\n---\n\n)?# [a-z]{1,8}\n").prop_map(|(k, t)| Op::HandWrite(k, t)),
        (0u8..6).prop_map(Op::HandRemove),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// The saved index, kept by the stat and racy rules through writes by the engine and by hand, is the index a
    /// scan from nothing builds.
    #[test]
    fn index_equals_a_fresh_scan(ops in proptest::collection::vec(op(), 1..25)) {
        let (dir, st) = store();
        let e = st.schema.entity("task").unwrap().clone();
        for o in ops {
            let key = |k: u8| format!("T{k}");
            let _ = match o {
                Op::Insert(k, p) => {
                    let mut f = task("t");
                    f.insert("points".into(), Value::Int(p));
                    st.insert("task", Some(&key(k)), f).map(|_| ())
                }
                Op::Update(k, p) => {
                    let patch: Patch = [("points".to_string(), Some(Value::Int(p)))].into();
                    st.update("task", &key(k), &patch, &Patch::new()).map(|_| ())
                }
                Op::Delete(k) => st.delete("task", &key(k), &Patch::new()),
                Op::HandWrite(k, t) => {
                    fs::create_dir_all(dir.path().join("tasks")).unwrap();
                    fs::write(dir.path().join(format!("tasks/{}.md", key(k))), t).unwrap();
                    Ok(())
                }
                Op::HandRemove(k) => {
                    let _ = fs::remove_file(dir.path().join(format!("tasks/{}.md", key(k))));
                    Ok(())
                }
            };
            let kept = st.index(&e).unwrap();
            let fresh = index::scan(dir.path(), &e, None).unwrap();
            prop_assert_eq!(&kept.entries, &fresh.entries);
        }
    }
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
