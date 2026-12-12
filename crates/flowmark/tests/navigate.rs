//! Following references (design §11): the records a record points at, the records that point at it, and the tree
//! under it through a parent field.

mod common;

use std::fs;

use common::{s, store, task};
use flowmark::Error;
use flowmark::value::Value;

fn child(st: &flowmark::Store, key: &str, parent: &str) {
    let mut f = task(key);
    f.insert("parent".into(), s(parent));
    st.insert("task", Some(key), f).unwrap();
}

#[test]
fn links_name_each_target_and_whether_it_exists() {
    let (dir, st) = store();
    let note = |b: &str| {
        let mut n = flowmark::Fields::new();
        n.insert("body".into(), s(b));
        st.insert("note", None, n).unwrap()
    };
    let (n1, n2) = (note("one"), note("two"));
    let mut t = task("t");
    t.insert("notes".into(), Value::List(vec![s(&n1), s(&n2)]));
    t.insert("pinned".into(), s(&n2));
    st.insert("task", Some("T1"), t).unwrap();
    let got: Vec<(String, String, bool)> =
        st.links("task", "T1").unwrap().into_iter().map(|l| (l.field, l.key, l.exists)).collect();
    assert_eq!(
        got,
        [("notes".into(), n1.clone(), true), ("notes".into(), n2.clone(), true), ("pinned".into(), n2, true)]
    );
    // a target removed by hand: the link stays, and says so
    let path = format!("notes/{}/{}/{n1}.md", &n1[0..4], &n1[4..6]);
    fs::remove_file(dir.path().join(path)).unwrap();
    let st = flowmark::Store::open(dir.path()).unwrap();
    assert!(!st.links("task", "T1").unwrap()[0].exists);
    // a record with no references has no links
    st.insert("task", Some("T2"), task("two")).unwrap();
    assert!(st.links("task", "T2").unwrap().is_empty());
}

#[test]
fn referrers_name_each_record_that_points() {
    let (_dir, st) = store();
    st.insert("task", Some("T1"), task("one")).unwrap();
    child(&st, "T2", "T1");
    child(&st, "T3", "T1");
    let got: Vec<(String, String)> =
        st.referrers("task", "T1").unwrap().into_iter().map(|r| (r.key, r.field)).collect();
    assert_eq!(got, [("T2".into(), "parent".into()), ("T3".into(), "parent".into())]);
    assert!(st.referrers("task", "T2").unwrap().is_empty());
}

#[test]
fn the_tree_is_depth_first_in_key_order() {
    let (_dir, st) = store();
    st.insert("task", Some("T1"), task("root")).unwrap();
    child(&st, "T2", "T1");
    child(&st, "T3", "T1");
    child(&st, "T4", "T2");
    child(&st, "T5", "T4");
    let got = st.tree("task", "T1", "parent").unwrap();
    let want: Vec<(usize, String)> =
        [(1, "T2"), (2, "T4"), (3, "T5"), (1, "T3")].iter().map(|(d, k)| (*d, k.to_string())).collect();
    assert_eq!(got, want);
    assert!(st.tree("task", "T5", "parent").unwrap().is_empty());
}

#[test]
fn a_cycle_written_by_hand_is_cut() {
    let (dir, st) = store();
    st.insert("task", Some("T1"), task("a")).unwrap();
    child(&st, "T2", "T1");
    // T1's parent set to T2 by hand: T1 → T2 → T1
    let p = dir.path().join("tasks/T1.md");
    let t = fs::read_to_string(&p).unwrap();
    fs::write(&p, format!("{t}\n## Links\n\n- parent: [T2](T2.md)\n")).unwrap();
    let st = flowmark::Store::open(dir.path()).unwrap();
    let got = st.tree("task", "T1", "parent").unwrap();
    assert_eq!(got, [(1, "T2".to_string())]);
}

#[test]
fn a_tree_needs_a_parent_field_of_the_entity() {
    let (_dir, st) = store();
    st.insert("task", Some("T1"), task("a")).unwrap();
    for (field, rule) in [("nope", "unknown_field"), ("title", "not_a_parent")] {
        match st.tree("task", "T1", field) {
            Err(Error::Argument { name, rule: r }) => assert_eq!((name.as_str(), r), ("field", rule)),
            other => panic!("{field}: {other:?}"),
        }
    }
    // `pinned` points from a task at a note: no parent field
    assert!(matches!(st.tree("task", "T1", "pinned"), Err(Error::Argument { rule: "not_a_parent", .. })));
}
