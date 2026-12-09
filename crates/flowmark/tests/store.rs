//! The operations (design §8, §4.5, §9, §11) on the neutral store.

mod common;

use std::fs;
use std::sync::Arc;

use common::{fields, read, s, store, task};
use flowmark::store::Item;
use flowmark::{Error, Outcome, Patch, Pred, Query, Store, Value};

fn patch(pairs: &[(&str, Option<Value>)]) -> Patch {
    pairs.iter().map(|(k, v)| ((*k).to_string(), v.clone())).collect()
}

fn rule(r: flowmark::Result<impl std::fmt::Debug>) -> (String, String) {
    match r {
        Err(Error::Invalid { field, rule, .. }) => (field, rule.to_string()),
        other => panic!("expected invalid, got {other:?}"),
    }
}

#[test]
fn insert_and_get() {
    let (dir, st) = store();
    let mut f = task("Write the parser");
    f.insert("points".into(), Value::Int(3));
    f.insert("tags".into(), Value::List(vec![s("io")]));
    assert_eq!(st.insert("task", Some("T1"), f).unwrap(), "T1");
    // the start state is filled because there is one start, and the rank is the first one
    assert_eq!(
        read(dir.path(), "tasks/T1.md"),
        "---\nstate: open\npoints: 3\ntags: [io]\nrank: i\n---\n\n# Write the parser\n"
    );
    let r = st.get("task", "T1").unwrap();
    assert_eq!(r.fields["state"], s("open"));
    st.insert("task", Some("T2"), task("Second")).unwrap();
    assert_eq!(st.get("task", "T2").unwrap().fields["rank"], s("r"), "after the last rank");
    assert!(matches!(st.get("task", "T3"), Err(Error::NotFound { .. })));
    assert!(matches!(st.get("task", "t1"), Err(Error::NotFound { .. })), "exact case only");
    assert!(matches!(st.get("task", "../x"), Err(Error::Invalid { rule: "key_syntax", .. })));
}

#[test]
fn insert_refusals() {
    let (_dir, st) = store();
    st.insert("task", Some("T1"), task("a")).unwrap();
    assert_eq!(rule(st.insert("task", Some("T1"), task("b"))), ("id".into(), "unique".into()));
    assert_eq!(rule(st.insert("task", Some("t1"), task("b"))), ("id".into(), "unique".into()), "case-insensitive");
    assert_eq!(rule(st.insert("task", Some("con.x"), task("b"))), ("id".into(), "key_reserved".into()));
    assert_eq!(rule(st.insert("task", None, task("b"))), ("id".into(), "required".into()));
    assert_eq!(rule(st.insert("note", Some("x"), fields(&[("body", s("b"))]))), ("id".into(), "key_generated".into()));
    assert_eq!(rule(st.insert("task", Some("T2"), fields(&[]))), ("title".into(), "required".into()));
    let mut f = task("b");
    f.insert("state".into(), s("done"));
    assert_eq!(rule(st.insert("task", Some("T2"), f)), ("state".into(), "start".into()));
    let mut f = task("b");
    f.insert("colour".into(), s("red"));
    assert_eq!(rule(st.insert("task", Some("T2"), f)), ("colour".into(), "unknown_field".into()));
    let mut f = task("b");
    f.insert("due".into(), s("2026-02-30"));
    assert_eq!(rule(st.insert("task", Some("T2"), f)), ("due".into(), "date".into()));
    let mut f = task("two\nlines");
    f.insert("points".into(), Value::Int(1));
    assert_eq!(rule(st.insert("task", Some("T2"), f)), ("title".into(), "multiline".into()));
    // a section text that would read back as two sections
    let mut f = task("b");
    f.insert("note".into(), s("text\n\n## Evidence\n\nfake"));
    assert_eq!(rule(st.insert("task", Some("T2"), f)), ("note".into(), "not_representable".into()));
    let mut f = task("b");
    f.insert("parent".into(), s("T9"));
    assert!(matches!(st.insert("task", Some("T2"), f), Err(Error::Dangling { target, .. }) if target == "T9"));
    let mut f = task("b");
    f.insert("slug".into(), s("x"));
    st.insert("task", Some("T2"), f.clone()).unwrap();
    assert_eq!(rule(st.insert("task", Some("T3"), f)), ("slug".into(), "unique".into()));
    assert!(matches!(st.insert("thing", Some("T3"), task("b")), Err(Error::Invalid { rule: "unknown_entity", .. })));
}

#[test]
fn timekeys_and_unique_references() {
    let (dir, st) = store();
    let n = st.insert("note", None, fields(&[("body", s("hello"))])).unwrap();
    assert!(flowmark::key::is_timekey(&n), "{n}");
    let rel = format!("notes/{}/{}/{n}.md", &n[0..4], &n[4..6]);
    assert_eq!(read(dir.path(), &rel), "## Body\n\nhello\n");
    let mut f = task("a");
    f.insert("pinned".into(), s(&n));
    st.insert("task", Some("T1"), f.clone()).unwrap();
    assert_eq!(rule(st.insert("task", Some("T2"), f)), ("pinned".into(), "unique".into()), "o| holds one record");
}

#[test]
fn transitions_and_invariants() {
    let (_dir, st) = store();
    st.insert("task", Some("T1"), task("a")).unwrap();
    let to = |state: &str| patch(&[("state", Some(s(state)))]);
    match st.update("task", "T1", &to("done"), &Patch::new()) {
        Err(Error::Transition { from, to, allowed, .. }) => {
            assert_eq!((from.as_str(), to.as_str(), allowed), ("open", "done", vec!["active".to_string()]));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(st.update("task", "T1", &to("active"), &Patch::new()).unwrap(), Outcome::Changed);
    assert_eq!(rule(st.update("task", "T1", &to("done"), &Patch::new())), ("evidence".into(), "required_in".into()));
    let done = patch(&[("state", Some(s("done"))), ("evidence", Some(s("the run passed")))]);
    assert_eq!(st.update("task", "T1", &done, &Patch::new()).unwrap(), Outcome::Changed);
    // done is final: no edge leaves it
    assert!(
        matches!(st.update("task", "T1", &to("open"), &Patch::new()), Err(Error::Transition { allowed, .. }) if allowed.is_empty())
    );
    // a state field cannot lose its value
    assert_eq!(
        rule(st.update("task", "T1", &patch(&[("state", None)]), &Patch::new())),
        ("state".into(), "required".into())
    );
}

#[test]
fn next_lists_moves_and_their_needs() {
    let (_dir, st) = store();
    st.insert("task", Some("T1"), task("a")).unwrap();
    st.update("task", "T1", &patch(&[("state", Some(s("active")))]), &Patch::new()).unwrap();
    let n = st.next("task", "T1").unwrap();
    assert_eq!(n.len(), 1);
    assert_eq!(n[0].from.as_deref(), Some("active"));
    assert_eq!(
        n[0].to,
        vec![
            ("done".to_string(), None, vec!["evidence".to_string()]),
            ("open".to_string(), Some("back".to_string()), vec![]),
        ]
    );
}

#[test]
fn retries_and_conflicts() {
    let (_dir, st) = store();
    st.insert("task", Some("T1"), task("a")).unwrap();
    let p = patch(&[("state", Some(s("active")))]);
    let exp = patch(&[("state", Some(s("open")))]);
    assert_eq!(st.update("task", "T1", &p, &exp).unwrap(), Outcome::Changed);
    // the same call again, its answer lost: the patch is already there
    assert_eq!(st.update("task", "T1", &p, &exp).unwrap(), Outcome::Unchanged);
    // a stale expectation for another change is a conflict
    let p2 = patch(&[("points", Some(Value::Int(2)))]);
    match st.update("task", "T1", &p2, &exp) {
        Err(Error::Conflict { field, expected, actual, .. }) => {
            assert_eq!((field.as_str(), expected, actual), ("state", Some(s("open")), Some(s("active"))));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        rule(st.update("task", "T1", &patch(&[("id", Some(s("x")))]), &Patch::new())),
        ("id".into(), "key_immutable".into())
    );
}

#[test]
fn update_keeps_a_concurrent_hand_edit() {
    let (dir, st) = store();
    st.insert("task", Some("T1"), task("a")).unwrap();
    // a person changes another field between the caller's read and its update
    let p = dir.path().join("tasks/T1.md");
    fs::write(&p, read(dir.path(), "tasks/T1.md").replace("# a", "# a, renamed")).unwrap();
    st.update("task", "T1", &patch(&[("points", Some(Value::Int(5)))]), &Patch::new()).unwrap();
    let f = st.get("task", "T1").unwrap().fields;
    assert_eq!((f["title"].clone(), f["points"].clone()), (s("a, renamed"), Value::Int(5)));
    // a file that does not read is not overwritten
    fs::write(&p, "---\ncolour: red\n---\n").unwrap();
    assert!(matches!(
        st.update("task", "T1", &patch(&[("points", Some(Value::Int(6)))]), &Patch::new()),
        Err(Error::Malformed { rule: "undeclared_field", .. })
    ));
    assert_eq!(read(dir.path(), "tasks/T1.md"), "---\ncolour: red\n---\n");
}

#[test]
fn delete_restricts_and_cleans_folders() {
    let (dir, st) = store();
    st.insert("task", Some("T1"), task("parent")).unwrap();
    let mut f = task("child");
    f.insert("parent".into(), s("T1"));
    st.insert("task", Some("T2"), f).unwrap();
    let n = st.insert("note", None, fields(&[("body", s("b"))])).unwrap();
    st.update("task", "T1", &patch(&[("notes", Some(Value::List(vec![s(&n)])))]), &Patch::new()).unwrap();
    match st.delete("task", "T1", &Patch::new()) {
        Err(Error::Referenced { by, .. }) => {
            let by: Vec<(String, String, String)> = by.into_iter().map(|r| (r.entity, r.key, r.field)).collect();
            assert_eq!(by, vec![("task".into(), "T2".into(), "parent".into())]);
        }
        other => panic!("{other:?}"),
    }
    match st.delete("note", &n, &Patch::new()) {
        Err(Error::Referenced { by, .. }) => assert_eq!((by[0].key.as_str(), by[0].field.as_str()), ("T1", "notes")),
        other => panic!("{other:?}"),
    }
    assert!(matches!(st.delete("task", "T2", &patch(&[("state", Some(s("done")))])), Err(Error::Conflict { .. })));
    st.delete("task", "T2", &patch(&[("state", Some(s("open")))])).unwrap();
    st.delete("task", "T1", &Patch::new()).unwrap();
    st.delete("note", &n, &Patch::new()).unwrap();
    assert!(matches!(st.delete("task", "T1", &Patch::new()), Err(Error::NotFound { .. })));
    // the emptied date folders of the note went with it; the collection folder stays
    assert!(dir.path().join("notes").exists());
    assert_eq!(fs::read_dir(dir.path().join("notes")).unwrap().count(), 0);
}

fn keys(items: &[Item]) -> Vec<&str> {
    items.iter().map(|i| i.key.as_str()).collect()
}

#[test]
fn list_filters_orders_and_pages() {
    let (dir, st) = store();
    for (k, points, tags) in
        [("A", Some(3), vec!["x"]), ("B", None, vec![]), ("C", Some(1), vec!["x", "y"]), ("D", Some(2), vec!["y"])]
    {
        let mut f = task(k);
        if let Some(p) = points {
            f.insert("points".into(), Value::Int(p));
        }
        f.insert("tags".into(), Value::List(tags.into_iter().map(s).collect()));
        st.insert("task", Some(k), f).unwrap();
    }
    let q = |filter: Vec<(&str, Pred)>, order: Option<(&str, bool)>, offset, limit| Query {
        filter: filter.into_iter().map(|(k, p)| (k.to_string(), p)).collect(),
        order: order.map(|(k, d)| (k.to_string(), d)),
        offset,
        limit,
    };
    let page = st.list("task", &q(vec![], None, 0, 10)).unwrap();
    assert_eq!((keys(&page.items), page.has_more), (vec!["A", "B", "C", "D"], false));
    let page = st.list("task", &q(vec![], None, 1, 2)).unwrap();
    assert_eq!((keys(&page.items), page.has_more), (vec!["B", "C"], true));
    let page = st.list("task", &q(vec![("tags", Pred::Contains(s("x")))], None, 0, 10)).unwrap();
    assert_eq!(keys(&page.items), ["A", "C"]);
    let page = st.list("task", &q(vec![("points", Pred::Missing)], None, 0, 10)).unwrap();
    assert_eq!(keys(&page.items), ["B"]);
    let page = st.list("task", &q(vec![("points", Pred::Range(Some(Value::Int(2)), None))], None, 0, 10)).unwrap();
    assert_eq!(keys(&page.items), ["A", "D"]);
    let page =
        st.list("task", &q(vec![("points", Pred::In(vec![Value::Int(1), Value::Int(3)]))], None, 0, 10)).unwrap();
    assert_eq!(keys(&page.items), ["A", "C"]);
    // no value goes last in both directions
    let page = st.list("task", &q(vec![], Some(("points", true)), 0, 10)).unwrap();
    assert_eq!(keys(&page.items), ["A", "D", "C", "B"]);
    let page = st.list("task", &q(vec![], Some(("points", false)), 0, 10)).unwrap();
    assert_eq!(keys(&page.items), ["C", "D", "A", "B"]);
    let page = st.list("task", &q(vec![], Some(("rank", false)), 2, 1)).unwrap();
    assert_eq!((keys(&page.items), page.has_more), (vec!["C"], true));
    // the key's own field, through the index when a filter is given
    let page = st.list("task", &q(vec![], Some(("id", true)), 1, 2)).unwrap();
    assert_eq!((keys(&page.items), page.has_more), (vec!["C", "B"], true));
    let page = st.list("task", &q(vec![("tags", Pred::Contains(s("y")))], Some(("id", true)), 0, 10)).unwrap();
    assert_eq!(keys(&page.items), ["D", "C"]);
    // count: what list pages through, with or without a filter
    assert_eq!(st.count("task", &[]).unwrap(), 4);
    assert_eq!(st.count("task", &[("tags".into(), Pred::Contains(s("x")))]).unwrap(), 2);
    assert_eq!(st.count("task", &[("points".into(), Pred::Missing)]).unwrap(), 1);
    assert!(st.count("task", &[("title".into(), Pred::Missing)]).is_err());
    // count by a field: each value in its order, no value last, in one pass; the counts add up to count
    let by = |f: Vec<(String, Pred)>, field: &str| st.count_by("task", &f, field);
    let int = |n| Some(Value::Int(n));
    assert_eq!(by(vec![], "points").unwrap(), [(int(1), 1), (int(2), 1), (int(3), 1), (None, 1)]);
    assert_eq!(by(vec![("tags".into(), Pred::Contains(s("x")))], "points").unwrap(), [(int(1), 1), (int(3), 1)]);
    assert_eq!(by(vec![("points".into(), Pred::Missing)], "points").unwrap(), [(None, 1)]);
    assert_eq!(by(vec![("points".into(), Pred::In(vec![Value::Int(9)]))], "points").unwrap(), []);
    assert_eq!(by(vec![], "tags").unwrap_err().to_json()["rule"], "count_by_list");
    assert_eq!(by(vec![], "title").unwrap_err().to_json()["rule"], "count_by_field");
    assert_eq!(by(vec![], "nope").unwrap_err().to_json()["rule"], "count_by_field");
    assert!(by(vec![("title".into(), Pred::Missing)], "points").is_err(), "the filter is checked as count's");
    // refused queries
    assert!(st.list("task", &q(vec![("title", Pred::Missing)], None, 0, 1)).is_err(), "a placed field is not indexed");
    assert!(st.list("task", &q(vec![("points", Pred::Contains(Value::Int(1)))], None, 0, 1)).is_err());
    assert!(st.list("task", &q(vec![("urgent", Pred::Range(None, None))], None, 0, 1)).is_err());
    // a file that does not read keeps its place, as an error
    fs::write(dir.path().join("tasks/B.md"), "---\nnope\n---\n").unwrap();
    let page = st.list("task", &q(vec![], None, 0, 10)).unwrap();
    assert_eq!(keys(&page.items), ["A", "B", "C", "D"]);
    assert!(matches!(page.items[1].record, Err(Error::Malformed { .. })));
    assert_eq!(st.count("task", &[]).unwrap(), 4, "it counts, as it keeps its place");
    assert_eq!(
        st.count_by("task", &[], "points").unwrap(),
        [(Some(Value::Int(1)), 1), (Some(Value::Int(2)), 1), (Some(Value::Int(3)), 1), (None, 1)],
        "with no value"
    );
}

#[test]
fn key_order_walk_matches_the_index() {
    let (_dir, st) = store();
    let mut made = Vec::new();
    for i in 0..25 {
        made.push(st.insert("note", None, fields(&[("body", s(&format!("n{i}")))])).unwrap());
    }
    // made within a second or two, the keys are still in the order they were made (§5)
    assert!(made.is_sorted(), "{made:?}");
    let mut walked = Vec::new();
    let mut offset = 0;
    loop {
        let page = st.list("note", &Query { offset, limit: 7, ..Default::default() }).unwrap();
        walked.extend(page.items.iter().map(|i| i.key.clone()));
        offset += 7;
        if !page.has_more {
            break;
        }
    }
    assert_eq!(walked, made);
    assert_eq!(st.count("note", &[]).unwrap(), 25, "counted by file names");
    let ix = st.index(st.schema.entity("note").unwrap()).unwrap();
    assert_eq!(ix.entries.keys().cloned().collect::<Vec<_>>(), made);
    // the key's own field orders by the key in either direction; descending walks the folders backwards
    let order = |desc| Some(("id".to_string(), desc));
    let mut back = Vec::new();
    let mut offset = 0;
    loop {
        let page = st.list("note", &Query { order: order(true), offset, limit: 7, ..Default::default() }).unwrap();
        back.extend(page.items.iter().map(|i| i.key.clone()));
        offset += 7;
        if !page.has_more {
            break;
        }
    }
    made.reverse();
    assert_eq!(back, made);
    let page = st.list("note", &Query { order: order(false), limit: 3, ..Default::default() }).unwrap();
    assert_eq!(keys(&page.items), made.iter().rev().take(3).cloned().collect::<Vec<_>>());
}

#[test]
fn concurrent_writers_take_turns() {
    let (dir, st) = store();
    let root = Arc::new(dir.path().to_path_buf());
    drop(st);
    // eight writers race for one key: exactly one wins
    let handles: Vec<_> = (0..8)
        .map(|i| {
            let root = Arc::clone(&root);
            std::thread::spawn(move || {
                Store::open(&*root).unwrap().insert("task", Some("T1"), task(&format!("w{i}"))).is_ok()
            })
        })
        .collect();
    let won: usize = handles.into_iter().map(|h| usize::from(h.join().unwrap())).sum();
    assert_eq!(won, 1);
    // eight writers race for one unique value under different keys: exactly one wins
    let handles: Vec<_> = (0..8)
        .map(|i| {
            let root = Arc::clone(&root);
            std::thread::spawn(move || {
                let mut f = task("x");
                f.insert("slug".into(), s("same"));
                Store::open(&*root).unwrap().insert("task", Some(&format!("U{i}")), f).is_ok()
            })
        })
        .collect();
    let won: usize = handles.into_iter().map(|h| usize::from(h.join().unwrap())).sum();
    assert_eq!(won, 1);
    // eight writers append ranks: every rank distinct
    let handles: Vec<_> = (0..8)
        .map(|i| {
            let root = Arc::clone(&root);
            std::thread::spawn(move || {
                Store::open(&*root).unwrap().insert("task", Some(&format!("R{i}")), task("r")).unwrap()
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let st = Store::open(&*root).unwrap();
    let ix = st.index(st.schema.entity("task").unwrap()).unwrap();
    let ranks: std::collections::HashSet<String> = ix
        .entries
        .values()
        .map(|x| match &x.front.as_ref().unwrap()["rank"] {
            Value::Str(r) => r.clone(),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(ranks.len(), ix.entries.len());
}

#[test]
fn a_crashed_writer_leaves_nothing_behind() {
    let (dir, st) = store();
    st.insert("task", Some("T1"), task("a")).unwrap();
    // what a writer that died between its temporary file and its rename leaves
    let tmp = dir.path().join(".flowmark/tmp");
    fs::create_dir_all(&tmp).unwrap();
    fs::write(tmp.join("999-dead"), "---\nstate: done\n---\n").unwrap();
    // readers do not see it
    assert_eq!(keys(&st.list("task", &Query { limit: 10, ..Default::default() }).unwrap().items), ["T1"]);
    // the next writer, holding the lock, removes it
    st.update("task", "T1", &patch(&[("points", Some(Value::Int(1)))]), &Patch::new()).unwrap();
    assert_eq!(fs::read_dir(&tmp).unwrap().count(), 0);
    assert_eq!(st.get("task", "T1").unwrap().fields["state"], s("open"));
}

#[test]
fn a_read_only_store_reads() {
    let (dir, st) = store();
    st.insert("task", Some("T1"), task("a")).unwrap();
    fs::remove_dir_all(dir.path().join(".flowmark")).unwrap();
    // `.flowmark` cannot be created where a file holds its name: reads go on without an index, writes are refused
    fs::write(dir.path().join(".flowmark"), "").unwrap();
    let st = Store::open(dir.path()).unwrap();
    assert_eq!(
        keys(
            &st.list("task", &Query { order: Some(("rank".into(), false)), limit: 10, ..Default::default() })
                .unwrap()
                .items
        ),
        ["T1"]
    );
    assert!(matches!(st.insert("task", Some("T2"), task("b")), Err(Error::Io { .. })));
}

/// A large index: count, count by a field and pages in key order, both ways and with a filter, at many offsets,
/// equal what one pass over the entries gives.
#[test]
fn a_large_index_pages_and_counts_as_one_pass() {
    use flowmark::{Query, record};
    let (dir, st) = store();
    let root = dir.path();
    let task = st.schema.entity("task").unwrap().clone();
    let n = 20_000;
    for i in 0..n {
        let mut f = flowmark::Fields::new();
        f.insert("state".into(), s(["open", "active", "done"][i % 3]));
        f.insert("rank".into(), s("m"));
        f.insert("title".into(), Value::Str(format!("t{i}")));
        if i % 3 == 2 {
            f.insert("evidence".into(), s("yes"));
        }
        if i % 7 == 0 {
            f.insert("points".into(), Value::Int((i % 5) as i64));
        }
        let key = format!("K{i:05}");
        let rel = task.file.path_of(&key).unwrap();
        let p = root.join(&rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, record::emit(&task, &rel, &f)).unwrap();
    }
    // a watched store: its calls read the index in memory, not 20,000 stats each
    let root = fs::canonicalize(root).unwrap();
    let watch = flowmark::index::Watch::start(&root).unwrap();
    let st = Store::open_request(&root, watch.cache.clone()).unwrap();
    st.count("task", &[]).unwrap();
    let ix = st.index(&task).unwrap();
    let open = |x: &flowmark::index::Entry| x.front.as_ref().is_ok_and(|f| f.get("state") == Some(&s("open")));
    let all: Vec<&String> = ix.entries.keys().collect();
    let opens: Vec<&String> = ix.entries.iter().filter(|(_, x)| open(x)).map(|(k, _)| k).collect();
    let filter = || vec![("state".to_string(), Pred::In(vec![s("open")]))];
    assert_eq!(st.count("task", &[]).unwrap(), n);
    assert_eq!(st.count("task", &filter()).unwrap(), opens.len());
    let by = st.count_by("task", &[], "points").unwrap();
    assert_eq!(by.iter().map(|(_, c)| c).sum::<usize>(), n);
    assert_eq!(by.last(), Some(&(None, n - n.div_ceil(7))));
    let page = |f: Vec<(String, Pred)>, desc: bool, offset: usize| -> Vec<String> {
        let q = Query { filter: f, order: Some(("id".into(), desc)), offset, limit: 20 };
        st.list("task", &q).unwrap().items.into_iter().map(|i| i.key).collect()
    };
    let naive = |keys: &[&String], desc: bool, offset: usize| -> Vec<String> {
        let it: Box<dyn Iterator<Item = &&String>> =
            if desc { Box::new(keys.iter().rev()) } else { Box::new(keys.iter()) };
        it.skip(offset).take(20).map(|k| (*k).clone()).collect()
    };
    for offset in [0, 1, 19, 2499, 2500, 2501, 4095, 4096, 5000, 6665, 6666, 6667, 9999, 10_000, 19_990, 19_999, 20_000]
    {
        for desc in [false, true] {
            assert_eq!(
                page(vec![("rank".into(), Pred::In(vec![s("m")]))], desc, offset),
                naive(&all, desc, offset),
                "all {desc} {offset}"
            );
            assert_eq!(page(filter(), desc, offset), naive(&opens, desc, offset), "open {desc} {offset}");
        }
    }
}

/// A filtered read visits only the records the index's values name: count, count by a field and pages, under
/// every kind of predicate and their mixes, equal a check of every record, before and after writes change values.
#[test]
fn filtered_reads_by_the_value_index_equal_a_full_check() {
    use flowmark::Query;
    let (dir, st) = store();
    let root = fs::canonicalize(dir.path()).unwrap();
    fs::create_dir_all(root.join("tasks")).unwrap();
    let watch = flowmark::index::Watch::start(&root).unwrap();
    let st2 = Store::open_watched(&root, watch.cache.clone()).unwrap();
    let states = ["open", "active", "done"];
    let tagset = ["a", "b", "c"];
    for i in 0..300usize {
        let mut f = task(&format!("t{i}"));
        f.insert("state".into(), s(states[i % 3]));
        f.insert("rank".into(), s("m"));
        if i % 3 == 2 {
            f.insert("evidence".into(), s("yes"));
        }
        if i % 4 != 0 {
            f.insert("points".into(), Value::Int((i % 5) as i64));
        }
        if i % 5 == 0 {
            f.insert("weight".into(), Value::Real((i % 3) as f64));
        }
        let tags: Vec<Value> =
            tagset.iter().enumerate().filter(|(j, _)| (i >> j) & 1 == 1).map(|(_, t)| s(t)).collect();
        f.insert("tags".into(), Value::List(tags));
        let task = st.schema.entity("task").unwrap();
        let key = format!("K{i:03}");
        let rel = task.file.path_of(&key).unwrap();
        fs::write(root.join(&rel), flowmark::record::emit(task, &rel, &f)).unwrap();
    }
    watch.cache.sync(&root).unwrap();
    let filters: Vec<Vec<(String, Pred)>> = vec![
        vec![("state".into(), Pred::In(vec![s("open")]))],
        vec![("state".into(), Pred::In(vec![s("open"), s("done")]))],
        vec![("state".into(), Pred::In(vec![s("nothing")]))],
        vec![("tags".into(), Pred::Contains(s("b")))],
        vec![("tags".into(), Pred::Contains(s("a"))), ("state".into(), Pred::In(vec![s("active")]))],
        vec![("points".into(), Pred::In(vec![Value::Int(2), Value::Int(3)]))],
        vec![("points".into(), Pred::Missing)],
        vec![("points".into(), Pred::Range(Some(Value::Int(1)), Some(Value::Int(3))))],
        vec![("weight".into(), Pred::In(vec![Value::Real(1.0)]))],
        vec![("state".into(), Pred::In(vec![s("done")])), ("points".into(), Pred::Missing)],
    ];
    let check = |round: &str| {
        let ix = st2.index(st2.schema.entity("task").unwrap()).unwrap();
        for f in &filters {
            let want: Vec<&String> = ix
                .entries
                .iter()
                .filter(|(_, x)| {
                    x.front.as_ref().is_ok_and(|fr| {
                        f.iter().all(|(n, p)| {
                            let v = fr.get(n).filter(|v| !matches!(v, Value::List(l) if l.is_empty()));
                            match p {
                                Pred::Missing => v.is_none(),
                                Pred::In(vals) => v.is_some_and(|v| vals.contains(v)),
                                Pred::Contains(x) => matches!(v, Some(Value::List(l)) if l.contains(x)),
                                Pred::Range(lo, hi) => matches!(v, Some(Value::Int(n))
                                    if lo.as_ref().is_none_or(|l| matches!(l, Value::Int(l) if n >= l))
                                    && hi.as_ref().is_none_or(|h| matches!(h, Value::Int(h) if n <= h))),
                            }
                        })
                    })
                })
                .map(|(k, _)| k)
                .collect();
            assert_eq!(st2.count("task", f).unwrap(), want.len(), "{round} count {f:?}");
            let by = st2.count_by("task", f, "state").unwrap();
            assert_eq!(by.iter().map(|(_, n)| n).sum::<usize>(), want.len(), "{round} count_by {f:?}");
            for desc in [false, true] {
                for offset in [0, 7, 40] {
                    let q = Query { filter: f.clone(), order: Some(("id".into(), desc)), offset, limit: 10 };
                    let got: Vec<String> = st2.list("task", &q).unwrap().items.into_iter().map(|i| i.key).collect();
                    let it: Box<dyn Iterator<Item = &&String>> =
                        if desc { Box::new(want.iter().rev()) } else { Box::new(want.iter()) };
                    let exp: Vec<String> = it.skip(offset).take(10).map(|k| (*k).clone()).collect();
                    assert_eq!(got, exp, "{round} list {f:?} {desc} {offset}");
                }
            }
        }
    };
    check("first");
    // writes move records between values, one by hand
    for i in (0..300).step_by(7) {
        let mut p = Patch::new();
        p.insert("points".into(), Some(Value::Int(3)));
        st2.update("task", &format!("K{i:03}"), &p, &Patch::new()).unwrap();
    }
    st2.delete("task", "K001", &Patch::new()).unwrap();
    let path = root.join("tasks/K004.md");
    fs::write(&path, read(&root, "tasks/K004.md").replace("state: open", "state: active")).unwrap();
    watch.cache.sync(&root).unwrap();
    check("after writes");
}
