//! Records inside a document (design §4.4 `%% in`, §6.1, §6.2): what a file holds, that every operation means the same
//! wherever a record is kept, and that `migrate` moves between the layouts both ways without a change of meaning.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use common::{fields, read, s, store_with};
use flowmark::index::Watch;
use flowmark::schema::Schema;
use flowmark::{Error, Fields, Patch, Query, Store, Value, api};
use proptest::prelude::*;
use serde_json::{Value as Json, json};

const REST: &str = r#"    card |o--o{ card : parent
    card ||--o{ question : card
    card ||--o{ decision : card
    question |o--o{ decision : question
    decision }o--o{ decision : after
    card ||--o{ event : card
    decision |o--o{ event : decision
```

```mermaid
---
title: question.state
---
stateDiagram-v2
    [*] --> asked
    asked --> answered
```
"#;

/// The same entities and relations, each kept where `places` says.
fn index(places: [&str; 3]) -> String {
    let [q, d, e] = places;
    format!(
        r#"# board

```mermaid
erDiagram
    card {{
        %% file cards/{{id}}.md
        key id PK
        text title "heading"
        text goal "optional, body"
        text result "optional, section 결과"
        text tag "optional"
    }}
    question {{
        %% {q}
        timekey id PK
        enum state
        text pair UK
        text text "optional, body"
        text answer "optional, section 답, required in answered"
        text[] words
    }}
    decision {{
        %% {d}
        key id PK
        text title "optional, heading"
        int n "optional"
        text text "optional, body"
    }}
    event {{
        %% {e}
        timekey id PK
        text by
        text text "optional, body"
    }}
{REST}"#
    )
}

fn apart() -> String {
    index(["file {card}/questions/{id}.md", "file {card}/decisions/{id}.md", "file {card}/events/{id}.md"])
}

fn inside() -> String {
    index(["in {card} section 질문", "in {card} section 결정", "in local/{card}.md section 이벤트"])
}

/// Questions and events in one flow, beside decisions in a section of the same document.
fn flow() -> String {
    index([
        "in {card} flow 흐름\n        %% line 답 받음 · {pair} when state = answered\n        %% line 질문 · {pair}",
        "in {card} section 결정",
        "in {card} flow 흐름\n        %% line 일어난 일\n        %% under {by}",
    ])
}

fn ask(st: &Store, card: &str, pair: &str, text: &str) -> String {
    st.insert("question", None, fields(&[("card", s(card)), ("pair", s(pair)), ("text", s(text))])).unwrap()
}

fn codes(st: &Store) -> Vec<String> {
    st.check().unwrap().problems.iter().map(|p| format!("{} {} {:?}", p.code, p.path, p.detail)).collect()
}

fn reopen(root: &Path, text: &str) -> Store {
    fs::write(root.join("index.md"), text).unwrap();
    Store::open(root).unwrap()
}

#[test]
fn a_card_is_one_document_and_what_is_local_another() {
    let (dir, st) = store_with(&inside());
    let root = dir.path();
    st.insert("card", Some("K.1"), fields(&[("title", s("Vault")), ("goal", s("Keep keys.")), ("result", s("Done."))]))
        .unwrap();
    let q = ask(&st, "K.1", "a b", "Which?\n\n### not a key\n\ntext");
    let p = Patch::from([("state".into(), Some(s("answered"))), ("answer".into(), Some(s("This one.")))]);
    st.update("question", &q, &p, &Patch::new()).unwrap();
    let mut d = fields(&[("card", s("K.1")), ("question", s(&q)), ("n", Value::Int(3)), ("title", s("Take it: yes"))]);
    st.insert("decision", Some("D.2"), d.clone()).unwrap();
    d.insert("after".into(), Value::List(vec![s("D.2")]));
    d.insert("text".into(), s("- a list\n- first"));
    st.insert("decision", Some("D.1"), d).unwrap();
    let e = st.insert("event", None, fields(&[("card", s("K.1")), ("by", s("lead")), ("decision", s("D.1"))])).unwrap();
    let a = q.replace('.', "");
    assert_eq!(
        read(root, "cards/K.1.md"),
        format!(
            "# Vault\n\nKeep keys.\n\n## 결과\n\nDone.\n\n## 질문\n\n### {q}\n\n- state: answered\n- pair: \"a b\"\n\nWhich?\n\n### not a key\n\ntext\n\n#### 답\n\nThis one.\n\n## 결정\n\n### D.1\n\n- title: \"Take it: yes\"\n- n: 3\n- question: [{q}](#{a})\n- after: [D.2](#d2)\n\n- a list\n- first\n\n### D.2\n\n- title: \"Take it: yes\"\n- n: 3\n- question: [{q}](#{a})\n"
        )
    );
    assert_eq!(
        read(root, "local/K.1.md"),
        format!(
            "[K.1](../cards/K.1.md)\n\n## 이벤트\n\n### {e}\n\n- by: lead\n- decision: [D.1](../cards/K.1.md#d1)\n"
        )
    );
    assert_eq!(codes(&st), Vec::<String>::new());
    // the owner's own write keeps its records, and its record does not say them
    st.update("card", "K.1", &Patch::from([("tag".into(), Some(s("x")))]), &Patch::new()).unwrap();
    assert_eq!(st.get("card", "K.1").unwrap().fields["result"], s("Done."));
    assert_eq!(st.count("decision", &[]).unwrap(), 2);
    assert!(matches!(st.delete("card", "K.1", &Patch::new()), Err(Error::Referenced { .. })));
    // the local document goes with its last record
    st.delete("event", &e, &Patch::new()).unwrap();
    assert!(!root.join("local/K.1.md").exists());
}

#[test]
fn schemas_that_cannot_be_kept_are_refused() {
    let refused = |text: &str| match Schema::from_index(text) {
        Err(e) => e.rule.code(),
        Ok(_) => "read",
    };
    let one = "in {card} section 질문";
    for (places, rule) in [
        ([one, one, one], "section_twice"),
        (["in {card} section 결과", "in {card} section b", "in {card} section c"], "section_twice"),
        (["in {card} section Links", "in {card} section b", "in {card} section c"], "section_reserved"),
        ([one, "in {question} section b", "in {card} section c"], "template_owner"),
        (["in {nope} section a", "in {card} section b", "in {card} section c"], "template_owner"),
        (["in cards/{card}.md section a", "in {card} section b", "in {card} section c"], "folder_shared"),
        (["in local/{card}.md section a", "in local/x/{card}.md section b", "in {card} section c"], "folder_shared"),
        (["in {card}", "in {card} section b", "in {card} section c"], "file_line"),
        (["in local/x.md section a", "in {card} section b", "in {card} section c"], "template"),
        (["in local/{card}.md section a", "in local/{card}.md section b", "in {card} section a"], "read"),
    ] {
        assert_eq!(refused(&index(places)), rule, "{places:?}");
    }
}

#[test]
fn a_text_that_would_break_the_document_is_refused_and_nothing_is_written() {
    let (dir, st) = store_with(&inside());
    st.insert("card", Some("K"), fields(&[("title", s("T"))])).unwrap();
    let q = ask(&st, "K", "p", "fine");
    let before = read(dir.path(), "cards/K.md");
    for bad in ["## a section", "```\nopen", &format!("### {q}"), "#### 답\n\nx", "~~~~\n~~~"] {
        let r = st.insert("question", None, fields(&[("card", s("K")), ("pair", s("z")), ("text", s(bad))]));
        assert!(
            matches!(&r, Err(Error::Invalid { rule: "not_representable", field, .. }) if field == "text"),
            "{bad}: {r:?}"
        );
        let goal = Patch::from([("goal".into(), Some(s(bad)))]);
        if bad.contains("~~~") || bad.contains("```") || bad.starts_with("## ") {
            assert!(st.update("card", "K", &goal, &Patch::new()).is_err(), "{bad}");
        }
    }
    assert!(st.update("card", "K", &Patch::from([("goal".into(), Some(s("## 질문")))]), &Patch::new()).is_err());
    assert_eq!(read(dir.path(), "cards/K.md"), before);
    // a closed block holds anything
    ask(&st, "K", "ok", "```\n## x\n### D\n#### 답\n```");
    assert_eq!(codes(&st), Vec::<String>::new());
}

#[test]
fn a_record_that_does_not_read_is_kept_and_its_neighbours_read() {
    let (dir, st) = store_with(&inside());
    st.insert("card", Some("K"), fields(&[("title", s("T"))])).unwrap();
    for k in ["A", "B", "C"] {
        st.insert("decision", Some(k), fields(&[("card", s("K")), ("text", s(k))])).unwrap();
    }
    let p = dir.path().join("cards/K.md");
    let broken = fs::read_to_string(&p).unwrap().replace("### B\n\nB", "### B\n\n- nope: 1\n\nB");
    fs::write(&p, broken.replace("## 결정\n", "## 결정\n\nhand text\n")).unwrap();
    assert!(matches!(st.get("decision", "B"), Err(Error::Malformed { line: 3, rule: "undeclared_field", .. })));
    assert_eq!(st.get("decision", "C").unwrap().fields["text"], s("C"));
    st.insert("decision", Some("D"), fields(&[("card", s("K")), ("n", Value::Int(1))])).unwrap();
    let now = fs::read_to_string(&p).unwrap();
    assert!(now.contains("- nope: 1") && now.contains("hand text") && now.contains("### D\n\n- n: 1"), "{now}");
    let c = codes(&st).join("\n");
    assert!(c.contains("undeclared_field") && c.contains("text_before_record"), "{c}");
    // its records cannot be read away with the card
    for k in ["A", "C", "D"] {
        st.delete("decision", k, &Patch::new()).unwrap();
    }
    assert!(matches!(st.delete("card", "K", &Patch::new()), Err(Error::Referenced { .. })));
}

#[test]
fn a_document_edited_moved_and_removed_by_hand_is_followed() {
    for watched in [false, true] {
        let (dir, st) = store_with(&inside());
        let root = fs::canonicalize(dir.path()).unwrap();
        st.insert("card", Some("K"), fields(&[("title", s("T"))])).unwrap();
        st.insert("card", Some("L"), fields(&[("title", s("L"))])).unwrap();
        st.insert("decision", Some("A"), fields(&[("card", s("K"))])).unwrap();
        st.insert("decision", Some("B"), fields(&[("card", s("L")), ("after", Value::List(vec![s("A")]))])).unwrap();
        let e = st.insert("event", None, fields(&[("card", s("K")), ("by", s("x")), ("decision", s("B"))])).unwrap();
        let w = watched.then(|| Watch::start(&root).unwrap());
        let st = match &w {
            Some(w) => Store::open_watched(&root, w.cache.clone()).unwrap(),
            None => Store::open(&root).unwrap(),
        };
        assert_eq!(st.count("decision", &[]).unwrap(), 2);
        let p = root.join("cards/K.md");
        fs::write(&p, fs::read_to_string(&p).unwrap().replace("### A\n", "### A\n\n- n: 7\n")).unwrap();
        assert_eq!(st.get("decision", "A").unwrap().fields["n"], Value::Int(7));
        // a renamed card takes its records along, its local document too, and the links to them follow
        fs::rename(&p, root.join("cards/N.md")).unwrap();
        for _ in 0..3 {
            st.count("card", &[]).unwrap();
        }
        assert_eq!(st.get("decision", "A").unwrap().fields["card"], s("N"), "watched {watched}");
        assert_eq!(st.get("event", &e).unwrap().fields["card"], s("N"));
        assert!(read(&root, "local/N.md").starts_with("[N](../cards/N.md)\n"));
        assert!(!root.join("local/K.md").exists());
        assert!(read(&root, "cards/L.md").contains("[A](N.md#a)"), "{}", read(&root, "cards/L.md"));
        assert_eq!(codes(&st), Vec::<String>::new());
        fs::remove_file(root.join("cards/L.md")).unwrap();
        assert!(matches!(st.get("decision", "B"), Err(Error::NotFound { .. })));
        assert_eq!(st.count("decision", &[]).unwrap(), 1);
    }
}

#[test]
fn a_key_held_by_two_documents_is_reported() {
    let (dir, st) = store_with(&inside());
    st.insert("card", Some("K"), fields(&[("title", s("T"))])).unwrap();
    st.insert("decision", Some("A"), fields(&[("card", s("K"))])).unwrap();
    fs::copy(dir.path().join("cards/K.md"), dir.path().join("cards/Z.md")).unwrap();
    assert_eq!(st.get("decision", "A").unwrap().fields["card"], s("K"));
    assert!(codes(&st).iter().any(|c| c.starts_with("duplicate_key cards/Z.md#A")), "{:?}", codes(&st));
    fs::remove_file(dir.path().join("cards/Z.md")).unwrap();
    assert_eq!(codes(&st), Vec::<String>::new());
}

#[test]
fn apply_writes_one_document_once_or_nothing() {
    for watched in [false, true] {
        for layout in [inside(), apart()] {
            let one_file = layout == inside();
            let (dir, st) = store_with(&layout);
            let root = fs::canonicalize(dir.path()).unwrap();
            let w = watched.then(|| Watch::start(&root).unwrap());
            let st = w.as_ref().map_or(st, |w| Store::open_watched(&root, w.cache.clone()).unwrap());
            let ops = json!({ "ops": [
                { "operation": "insert", "entity": "card", "key": "K", "fields": { "title": "T" } },
                { "operation": "insert", "entity": "question", "fields": { "card": { "op": 0 }, "pair": "p" } },
                { "operation": "insert", "entity": "question", "fields": { "card": "K", "pair": "q" } },
                { "operation": "insert", "entity": "decision", "key": "D", "fields": { "card": "K", "question": { "op": 1 } } },
                { "operation": "update", "entity": "question", "key": { "op": 1 }, "patch": { "state": "answered", "answer": "y" }, "expected": { "state": "asked" } },
            ]});
            let r = api::call(&st, "apply", &ops);
            if !one_file {
                assert!(matches!(r, Err(Error::Argument { rule: "one_document", .. })), "{r:?}");
                assert!(!root.join("cards").exists());
                continue;
            }
            let r = r.unwrap();
            let (a, b) = (r["results"][1]["key"].as_str().unwrap(), r["results"][2]["key"].as_str().unwrap());
            assert!(a < b);
            assert_eq!(st.get("decision", "D").unwrap().fields["question"], s(a));
            assert_eq!(st.get("question", a).unwrap().fields["state"], s("answered"));
            let before = read(&root, "cards/K.md");
            for (i, bad) in [
                json!({ "operation": "insert", "entity": "question", "fields": { "card": "K", "pair": "p" } }),
                json!({ "operation": "update", "entity": "question", "key": a, "patch": { "state": "asked" } }),
                json!({ "operation": "insert", "entity": "decision", "key": "d", "fields": { "card": "K" } }),
                json!({ "operation": "get", "entity": "question", "key": a }),
                json!({ "operation": "insert", "entity": "decision", "key": "E", "fields": { "card": "K", "question": { "op": 5 } } }),
            ]
            .into_iter()
            .enumerate()
            {
                let first = json!({ "operation": "update", "entity": "card", "key": "K", "patch": { "tag": "t" } });
                let err = api::call(&st, "apply", &json!({ "ops": [first, bad] })).unwrap_err();
                assert_eq!(err.to_json()["op"], 1, "{i}: {err}");
                assert_eq!(read(&root, "cards/K.md"), before, "{i}");
            }
            // two documents are not one
            let two = json!({ "ops": [
                { "operation": "update", "entity": "card", "key": "K", "patch": { "tag": "t" } },
                { "operation": "insert", "entity": "event", "fields": { "card": "K", "by": "x" } },
            ]});
            assert!(api::call(&st, "apply", &two).is_err());
            assert_eq!(read(&root, "cards/K.md"), before);
            assert!(!root.join("local").exists());
            assert_eq!(codes(&st), Vec::<String>::new());
        }
    }
}

/// Every record of the store by its entity and key, and every file by its path.
fn all(st: &Store) -> BTreeMap<(String, String), Fields> {
    let mut out = BTreeMap::new();
    for e in &st.schema.entities {
        let page = st.list(&e.name, &Query { limit: 10_000, ..Default::default() }).unwrap();
        for i in page.items {
            out.insert((e.name.clone(), i.key), i.record.unwrap());
        }
    }
    out
}

fn files(root: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for top in ["cards", "local"] {
        for (rel, _) in flowmark::fsio::walk(root, top).unwrap().records {
            let t = read(root, &rel);
            out.insert(rel, t);
        }
    }
    out
}

#[test]
fn migrate_goes_both_ways_and_resumes_at_every_step() {
    let (dir, st) = store_with(&apart());
    let root = dir.path();
    for c in ["K", "L"] {
        st.insert("card", Some(c), fields(&[("title", s(c)), ("goal", s("g"))])).unwrap();
        let q = ask(&st, c, c, "long\n\ntext");
        for d in 0..3 {
            let f = fields(&[("card", s(c)), ("question", s(&q)), ("text", s("## not here")), ("title", s("h"))]);
            let mut f = f.clone();
            f.insert("text".into(), s("body"));
            st.insert("decision", Some(&format!("{c}{d}")), f).unwrap();
        }
        st.insert("event", None, fields(&[("card", s(c)), ("by", s("x")), ("decision", s(&format!("{c}1")))])).unwrap();
    }
    st.migrate().unwrap();
    let (rows, first) = (all(&st), files(root));
    let there = reopen(root, &inside());
    let steps = there.migrate_plan().unwrap().steps.len();
    assert!(steps > 10, "{steps}");
    for stop in 0..steps {
        there.migrate_until(Some(stop)).unwrap();
        assert!(matches!(there.count("card", &[]), Err(Error::Locked { .. })));
    }
    there.migrate().unwrap();
    assert_eq!(all(&there), rows);
    assert_eq!(codes(&there), Vec::<String>::new());
    assert_eq!(
        files(root).keys().cloned().collect::<Vec<_>>(),
        ["cards/K.md", "cards/L.md", "local/K.md", "local/L.md"]
    );
    assert_eq!(there.migrate_plan().unwrap().steps.len(), 0);
    let back = reopen(root, &apart());
    back.migrate().unwrap();
    assert_eq!(files(root), first);
    assert_eq!(all(&back), rows);
    assert!(!root.join("local").exists());
}

#[test]
fn migrate_refuses_what_the_new_place_cannot_hold() {
    let (dir, st) = store_with(&apart());
    st.insert("card", Some("K"), fields(&[("title", s("T"))])).unwrap();
    st.insert("decision", Some("A"), fields(&[("card", s("K")), ("text", s("```\nleft open"))])).unwrap();
    st.migrate().unwrap();
    let before = files(dir.path());
    match reopen(dir.path(), &inside()).migrate() {
        Err(Error::Migrate { refusals }) => {
            assert_eq!((refusals[0].key.as_str(), refusals[0].rule.as_str()), ("A", "not_representable"));
        }
        x => panic!("{x:?}"),
    }
    assert_eq!(files(dir.path()), before);
}

/// A record that broke the schema before is moved as it is; the change is refused only for what it brings.
#[test]
fn migrate_moves_what_was_wrong_before() {
    let (dir, st) = store_with(&apart());
    let root = dir.path();
    st.insert("card", Some("K"), fields(&[("title", s("T"))])).unwrap();
    let q = ask(&st, "K", "p", "x");
    st.migrate().unwrap();
    let p = root.join(format!("cards/K/questions/{q}.md"));
    fs::write(&p, fs::read_to_string(&p).unwrap().replace("state: asked", "state: answered")).unwrap();
    let problems = |st: &Store| st.check().unwrap().problems.iter().map(|p| p.code).collect::<Vec<_>>();
    assert_eq!(problems(&st), ["invalid"]);
    let there = reopen(root, &inside());
    there.migrate().unwrap();
    assert_eq!(problems(&there), ["invalid"]);
    let harder = reopen(root, &inside().replace("text tag \"optional\"", "text tag"));
    assert!(matches!(harder.migrate(), Err(Error::Migrate { refusals }) if refusals[0].field == "tag"));
}

/// Two processes' worth of writers on one document lose nothing.
#[test]
fn writers_of_one_document_at_once_lose_nothing() {
    let (dir, st) = store_with(&inside());
    st.insert("card", Some("K"), fields(&[("title", s("T"))])).unwrap();
    std::thread::scope(|sc| {
        for t in 0..4 {
            let root = dir.path();
            sc.spawn(move || {
                let st = Store::open(root).unwrap();
                for i in 0..25 {
                    st.insert("decision", Some(&format!("T{t}x{i}")), fields(&[("card", s("K"))])).unwrap();
                    st.update("card", "K", &Patch::from([("tag".into(), Some(s(&format!("{t}-{i}"))))]), &Patch::new())
                        .unwrap();
                }
            });
        }
    });
    assert_eq!(st.count("decision", &[]).unwrap(), 100);
    assert_eq!(codes(&st), Vec::<String>::new());
}

/// A document changed by an editor after an operation read it and before it wrote: the operation is made again on it.
#[test]
fn a_document_changed_meanwhile_is_read_again() {
    let (dir, st) = store_with(&inside());
    let path = dir.path().join("cards/K.md");
    st.insert("card", Some("K"), fields(&[("title", s("T")), ("goal", s("before"))])).unwrap();
    let add = |key: &str| st.insert("decision", Some(key), fields(&[("card", s("K"))]));
    let save = |from: &str, to: &str| fs::write(&path, fs::read_to_string(&path).unwrap().replace(from, to)).unwrap();
    let goal = || st.get("card", "K").unwrap().fields.get("goal").cloned();
    let mut runs = 0;
    st.apply(|| {
        runs += 1;
        add("A")?;
        if runs == 1 {
            save("before", "by hand");
        }
        add("B")
    })
    .unwrap();
    assert_eq!((runs, goal(), st.count("decision", &[]).unwrap()), (2, Some(s("by hand")), 2));
    // deleted meanwhile: there is nothing to write into, and it is not brought back
    let gone = st.apply(|| {
        add("C")?;
        if path.exists() {
            fs::remove_file(&path).unwrap();
        }
        Ok(())
    });
    assert!(matches!(gone, Err(Error::At { .. } | Error::Dangling { .. } | Error::Changed { .. })), "{gone:?}");
    assert!(!path.exists());
    // one that never rests is given up, with nothing written
    st.insert("card", Some("K"), fields(&[("title", s("T")), ("goal", s("n0"))])).unwrap();
    let mut n = 0;
    let never = st.apply(|| {
        add("D")?;
        save(&format!("n{n}\n"), &format!("n{}\n", n + 1));
        n += 1;
        Ok(())
    });
    assert!(matches!(&never, Err(Error::Changed { path }) if path == "cards/K.md"), "{never:?}");
    assert_eq!((goal(), st.count("decision", &[]).unwrap()), (Some(s(&format!("n{n}"))), 0));
}

/// Lines that a writer could take for structure, and plain ones.
fn line() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("".into()),
        Just("- pair: x".into()),
        Just("- a".into()),
        Just("### D1".into()),
        Just("### other heading".into()),
        Just("#### 답".into()),
        Just("#### x".into()),
        Just("## 결정".into()),
        Just("## x".into()),
        Just("```".into()),
        Just("````md".into()),
        Just("~~~".into()),
        Just("---".into()),
        Just("# h".into()),
        "[a-z가-힣 .]{0,12}",
    ]
}

fn text() -> impl Strategy<Value = String> {
    prop::collection::vec(line(), 0..6).prop_map(|l| l.join("\n"))
}

#[derive(Debug, Clone)]
enum Op {
    Card(u8, String),
    Goal(u8, String),
    Ask(u8, u8, String),
    Answer(u8, String),
    Decide(u8, u8, Option<u8>, String, Vec<u8>),
    Retitle(u8, Option<String>),
    Event(u8, Option<u8>, String),
    Delete(u8, u8),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0..3u8, text()).prop_map(|(a, t)| Op::Card(a, t)),
        (0..3u8, text()).prop_map(|(a, t)| Op::Goal(a, t)),
        (0..3u8, 0..4u8, text()).prop_map(|(a, b, t)| Op::Ask(a, b, t)),
        (0..4u8, text()).prop_map(|(a, t)| Op::Answer(a, t)),
        (0..3u8, 0..5u8, prop::option::of(0..4u8), text(), prop::collection::vec(0..5u8, 0..3))
            .prop_map(|(a, b, q, t, l)| Op::Decide(a, b, q, t, l)),
        (0..5u8, prop::option::of("[a-z: \"#]{0,8}")).prop_map(|(a, t)| Op::Retitle(a, t)),
        (0..3u8, prop::option::of(0..5u8), text()).prop_map(|(a, d, t)| Op::Event(a, d, t)),
        (0..4u8, 0..5u8).prop_map(|(e, k)| Op::Delete(e, k)),
    ]
}

/// The operation as `api::call` takes it; a question or event is named by its place among the ones made.
fn call(o: &Op, qs: &[String], evs: &[String]) -> (&'static str, Json) {
    let q = |i: &u8| qs.get(*i as usize).cloned().unwrap_or("20260101-000000.000000-0000".into());
    match o {
        Op::Card(c, t) => {
            ("insert", json!({ "entity": "card", "key": format!("C{c}"), "fields": { "title": "t", "goal": t } }))
        }
        Op::Goal(c, t) => ("update", json!({ "entity": "card", "key": format!("C{c}"), "patch": { "result": t } })),
        Op::Ask(c, p, t) => (
            "insert",
            json!({ "entity": "question", "fields": { "card": format!("C{c}"), "pair": format!("{p}"), "text": t } }),
        ),
        Op::Answer(i, t) => {
            ("update", json!({ "entity": "question", "key": q(i), "patch": { "state": "answered", "answer": t } }))
        }
        Op::Decide(c, d, i, t, l) => (
            "insert",
            json!({ "entity": "decision", "key": format!("D{d}"), "fields": {
            "card": format!("C{c}"), "question": i.as_ref().map(q), "text": t, "after": l.iter().map(|x| format!("D{x}")).collect::<Vec<_>>() } }),
        ),
        Op::Retitle(d, t) => {
            ("update", json!({ "entity": "decision", "key": format!("D{d}"), "patch": { "title": t } }))
        }
        Op::Event(c, d, t) => (
            "insert",
            json!({ "entity": "event", "fields": { "card": format!("C{c}"), "by": "x", "decision": d.map(|d| format!("D{d}")), "text": t } }),
        ),
        Op::Delete(0, k) => ("delete", json!({ "entity": "card", "key": format!("C{k}") })),
        Op::Delete(1, k) => ("delete", json!({ "entity": "question", "key": q(k) })),
        Op::Delete(2, k) => ("delete", json!({ "entity": "decision", "key": format!("D{k}") })),
        Op::Delete(_, k) => (
            "delete",
            json!({ "entity": "event", "key": evs.get(*k as usize).cloned().unwrap_or("20260101-000000.000000-0000".into()) }),
        ),
    }
}

/// Keys the engine made differ between two stores: each by its place.
fn plain(st: &Store, qs: &[String], evs: &[String]) -> String {
    let mut t = format!("{:?}", all(st));
    for (i, k) in qs.iter().enumerate() {
        t = t.replace(k.as_str(), &format!("Q{i}"));
    }
    for (i, k) in evs.iter().enumerate() {
        t = t.replace(k.as_str(), &format!("E{i}"));
    }
    t
}

proptest! {
    #![proptest_config(ProptestConfig { cases: std::env::var("INSIDE_CASES").ok().and_then(|n| n.parse().ok()).unwrap_or(120), ..Default::default() })]
    #[test]
    fn the_same_operations_mean_the_same_in_either_place(ops in prop::collection::vec(op(), 1..25)) {
        for layout in [inside(), flow()] {
        let (a, far) = store_with(&apart());
        let (b, near) = store_with(&layout);
        let (mut qs, mut evs) = ([vec![], vec![]], [vec![], vec![]]);
        for o in &ops {
            let (name, args) = call(o, &qs[1], &evs[1]);
            let n = api::call(&near, name, &args);
            let (name, args) = call(o, &qs[0], &evs[0]);
            // only what a document cannot hold is refused more than by files
            if matches!(&n, Err(Error::Invalid { rule: "not_representable", .. })) {
                continue;
            }
            let f = api::call(&far, name, &args);
            match (&f, &n) {
                (Ok(f), Ok(n)) => {
                    let made = match o { Op::Ask(..) => Some(&mut qs), Op::Event(..) => Some(&mut evs), _ => None };
                    if let Some(m) = made {
                        m[0].push(f["key"].as_str().unwrap().to_string());
                        m[1].push(n["key"].as_str().unwrap().to_string());
                    }
                }
                // a file's text may hold less in another way: what files refuse is then taken back
                (Err(Error::Invalid { rule: "not_representable", .. }), Ok(n)) => {
                    let Some(k) = n["key"].as_str() else { break };
                    near.delete(args["entity"].as_str().unwrap(), k, &Patch::new()).unwrap();
                }
                (Err(x), Err(y)) => prop_assert_eq!(x.code(), y.code()),
                _ => prop_assert!(false, "{:?}: {:?} {:?}", o, f, n),
            }
        }
        prop_assert_eq!(plain(&far, &qs[0], &evs[0]), plain(&near, &qs[1], &evs[1]));
        prop_assert_eq!(codes(&near).into_iter().filter(|c| !c.starts_with("relative")).collect::<Vec<_>>(), Vec::<String>::new());
        // and there and back by migrate
        near.migrate().unwrap();
        let (rows, first) = (all(&near), files(b.path()));
        let moved = reopen(b.path(), &apart());
        if moved.migrate().is_ok() {
            prop_assert_eq!(all(&moved), rows.clone());
            let back = reopen(b.path(), &layout);
            back.migrate().unwrap();
            prop_assert_eq!(files(b.path()), first);
        }
        drop(a);
        }
    }
}

fn versioned(n: u64, text: &str) -> String {
    text.replace("erDiagram\n", &format!("erDiagram\n    %% version {n}\n"))
}

fn refused(r: Result<impl std::fmt::Debug, Error>, want: &str) {
    match r {
        Err(Error::Version { rule, .. }) if rule == want => {}
        x => panic!("{want}: {x:?}"),
    }
}

/// Programs of two versions on one store: the newer moves it, the older is refused and changes nothing, whatever it
/// writes over `index.md` by itself.
#[test]
fn a_schema_goes_up_and_never_down() {
    let (v1, v2) = (versioned(1, &apart()), versioned(2, &inside()));
    // from a store that said no version, too
    for first in [apart(), v1.clone()] {
        let (dir, st) = store_with(&first);
        let root = dir.path();
        st.insert("card", Some("K"), fields(&[("title", s("T"))])).unwrap();
        ask(&st, "K", "p", "x");
        st.insert("event", None, fields(&[("card", s("K")), ("by", s("x"))])).unwrap();
        let rows = all(&st);
        assert!(Store::adopt(root, &v2).unwrap());
        assert!(!Store::adopt(root, &v2).unwrap(), "the same again");
        let st = Store::open(root).unwrap();
        assert_eq!(all(&st), rows);
        assert_eq!(read(root, "index.md"), v2);
        let whole = files(root);

        refused(Store::adopt(root, &v1), "older");
        refused(Store::adopt(root, &apart()), "older");
        assert_eq!((read(root, "index.md"), files(root)), (v2.clone(), whole.clone()));

        // written over by hand, or by a program that does not ask
        for over in [&v1, &apart(), &versioned(2, &apart())] {
            let st = reopen(root, over);
            let rule = if over.contains("version 2") { "not_applied" } else { "older" };
            refused(st.count("card", &[]), rule);
            refused(st.insert("card", Some("N"), fields(&[("title", s("n"))])), rule);
            refused(st.check().map(|c| c.problems.len()), rule);
            if rule == "older" {
                refused(Store::adopt(root, over), "older");
            }
            assert_eq!(files(root), whole);
            assert!(Store::adopt(root, &v2).unwrap());
            assert_eq!((read(root, "index.md"), files(root)), (v2.clone(), whole.clone()));
        }
        assert_eq!(all(&Store::open(root).unwrap()), rows);
    }
}

/// A move cut at any step is finished by the same version, and a lower one cannot take it up.
#[test]
fn a_move_that_was_cut_is_not_taken_up_by_an_older_program() {
    let (v1, v2) = (versioned(1, &apart()), versioned(2, &inside()));
    let (dir, st) = store_with(&v1);
    let root = dir.path();
    Store::adopt(root, &v1).unwrap();
    st.insert("card", Some("K"), fields(&[("title", s("T"))])).unwrap();
    ask(&st, "K", "p", "x");
    let rows = all(&st);
    reopen(root, &v2).migrate_until(Some(1)).unwrap();
    fs::write(root.join("index.md"), &v1).unwrap();
    refused(Store::adopt(root, &v1), "older");
    Store::adopt(root, &v2).unwrap();
    assert_eq!(all(&Store::open(root).unwrap()), rows);
    assert_eq!(read(root, "index.md"), v2);
}

/// A pull brings a card already in the new place and the new `index.md`, while what is this machine's is in the old.
#[test]
fn a_store_whose_committed_half_was_moved_elsewhere_is_moved_whole() {
    for left in ["gone", "why", "other"] {
        let (v1, v2) = (versioned(1, &apart()), versioned(2, &inside()));
        let (dir, st) = store_with(&v1);
        let root = dir.path();
        Store::adopt(root, &v1).unwrap();
        st.insert("card", Some("K"), fields(&[("title", s("T"))])).unwrap();
        st.insert("decision", Some("D"), fields(&[("card", s("K")), ("text", s("why"))])).unwrap();
        st.insert("event", None, fields(&[("card", s("K")), ("by", s("x"))])).unwrap();
        let rows = all(&st);
        let (there, _) = store_with(&v1);
        Store::adopt(there.path(), &v1).unwrap();
        let o = Store::open(there.path()).unwrap();
        o.insert("card", Some("K"), fields(&[("title", s("T"))])).unwrap();
        o.insert("decision", Some("D"), fields(&[("card", s("K")), ("text", s("why"))])).unwrap();
        Store::adopt(there.path(), &v2).unwrap();
        fs::write(root.join("cards/K.md"), read(there.path(), "cards/K.md")).unwrap();
        if left != "gone" {
            // what was never committed here is still in the old place: the same, or another text
            let d = root.join("cards/K/decisions/D.md");
            fs::write(&d, fs::read_to_string(&d).unwrap().replace("why", left)).unwrap();
        } else {
            fs::remove_dir_all(root.join("cards/K/decisions")).unwrap();
        }
        fs::write(root.join("index.md"), &v2).unwrap();
        let before = files(root);
        if left == "other" {
            match Store::adopt(root, &v2) {
                Err(Error::Migrate { refusals }) => {
                    assert!(refusals[0].rule.starts_with("duplicate_key"), "{refusals:?}")
                }
                x => panic!("{x:?}"),
            }
            assert_eq!(files(root), before);
            continue;
        }
        Store::adopt(root, &v2).unwrap();
        let st = Store::open(root).unwrap();
        assert_eq!(all(&st), rows);
        assert_eq!(codes(&st), Vec::<String>::new());
    }
}

/// A file that does not read keeps no store from opening: it stays as it was, and only one that would have to move is
/// refused.
#[test]
fn what_does_not_read_and_need_not_move_stays() {
    let plain = |n: u64| {
        versioned(n, &apart().replace("text tag \"optional\"", "text tag \"optional\"\n        text more \"optional\""))
    };
    let (dir, st) = store_with(&versioned(1, &apart()));
    let root = dir.path();
    st.insert("card", Some("K"), fields(&[("title", s("T"))])).unwrap();
    st.insert("decision", Some("D"), fields(&[("card", s("K"))])).unwrap();
    let broken = "---\nnope: 1\n---\n\n# B\n";
    fs::write(root.join("cards/B.md"), broken).unwrap();
    let before = files(root);
    assert!(Store::adopt(root, &plain(2)).unwrap());
    assert_eq!(files(root), before);
    // to documents: the broken card stays, the rest is moved; then a broken row in a document stays in it
    assert!(Store::adopt(root, &versioned(3, &inside())).unwrap());
    assert_eq!(read(root, "cards/B.md"), broken);
    let k = read(root, "cards/K.md").replace("### D\n", "### D\n\n- nope: 1\n");
    fs::write(root.join("cards/K.md"), &k).unwrap();
    let titled = inside().replace("section 이벤트", "section 일어난일");
    assert!(Store::adopt(root, &versioned(4, &titled)).unwrap());
    assert_eq!((read(root, "cards/B.md"), read(root, "cards/K.md")), (broken.to_string(), k.clone()));
    // it would have to move: nothing is
    match Store::adopt(root, &versioned(5, &apart())) {
        Err(Error::Migrate { refusals }) => assert_eq!(refusals[0].key, "D", "{refusals:?}"),
        x => panic!("{x:?}"),
    }
    assert_eq!(read(root, "cards/K.md"), k);
    // a code block left open would take in the records that come to stand under it
    let (dir, st) = store_with(&versioned(1, &apart()));
    let root = dir.path();
    st.insert("card", Some("K"), fields(&[("title", s("T"))])).unwrap();
    st.insert("decision", Some("D"), fields(&[("card", s("K"))])).unwrap();
    fs::write(root.join("cards/K.md"), "---\nnope: 1\n---\n\n# B\n\n```\nopen\n").unwrap();
    let before = files(root);
    assert!(matches!(Store::adopt(root, &versioned(2, &inside())), Err(Error::Migrate { .. })));
    assert_eq!(files(root), before);
}

const STORY: &str = r#"# board

```mermaid
erDiagram
    card {
        %% file cards/{id}.md
        key id PK
        text title "heading"
        text result "optional, section 결과"
    }
    decision {
        %% in {card} flow 흐름
        %% line 검토 돌려보냄 · {title} when verdict = return
        %% line 결정 · {title}
        %% under {by} · {round}차 · 판정 {verdict} · [질문]({answers})에 대한 답
        %% words by person = 사람 | reviewer = 검토자
        %% words verdict pass = 통과 | return = 돌려보냄
        timekey id PK
        enum verdict "optional, one of pass | return"
        text title
        text by
        int round "optional"
        text text "optional, body"
        text left "optional, section 고르지 않은 것"
    }
    question {
        %% in {card} flow 흐름
        %% line 질문 · {title}
        %% under {by}
        timekey id PK
        text title
        text by
        text text "optional, body"
    }
    card ||--o{ decision : card
    card ||--o{ question : card
    question |o--o{ decision : answers
```
"#;

const TOLD: &str = r#"# 알림 끄기

## 결과

끌 수 있다.

## 흐름

### 질문 · 급한 알림은 보낼까요?
<a id="20261214-090000.000000-aaaa"></a>
리드

놓치면 일이 멈춘다.

### 결정 · 허가 알림만 남긴다
<a id="20261214-090400.000000-bbbb"></a>
사람 · [질문](#20261214-090000.000000-aaaa)에 대한 답

#### 고르지 않은 것

모두 끈다

### 검토 돌려보냄 · 허가 알림까지 꺼진다
<a id="20261214-094100.000000-cccc"></a>
검토자 · 1차

결정과 다르다.

### 결정 · 다시 본다
<a id="20261214-095600.000000-dddd"></a>
"검토 · 자" · 2차 · 판정 통과
"#;

/// A card's flow reads as a story, each record's values where they are read and nowhere else, and means what it would
/// in files of their own.
#[test]
fn a_flow_is_one_story_of_several_entities() {
    let (dir, st) = store_with(STORY);
    let root = dir.path();
    st.insert("card", Some("K"), fields(&[("title", s("알림 끄기")), ("result", s("끌 수 있다."))])).unwrap();
    let (q, d1, d2, d3) = (
        "20261214-090000.000000-aaaa",
        "20261214-090400.000000-bbbb",
        "20261214-094100.000000-cccc",
        "20261214-095600.000000-dddd",
    );
    // a key of the engine's own making is the host's to give only by writing the file
    fs::write(root.join("cards/K.md"), TOLD).unwrap();
    assert_eq!(codes(&st), Vec::<String>::new());
    let rows = all(&st);
    let of = |e: &str, k: &str| rows[&(e.to_string(), k.to_string())].clone();
    assert_eq!(
        of("question", q),
        fields(&[
            ("card", s("K")),
            ("title", s("급한 알림은 보낼까요?")),
            ("by", s("리드")),
            ("text", s("놓치면 일이 멈춘다."))
        ])
    );
    assert_eq!(
        of("decision", d1),
        fields(&[
            ("card", s("K")),
            ("title", s("허가 알림만 남긴다")),
            ("by", s("person")),
            ("answers", s(q)),
            ("left", s("모두 끈다"))
        ])
    );
    assert_eq!(
        of("decision", d2),
        fields(&[
            ("card", s("K")),
            ("title", s("허가 알림까지 꺼진다")),
            ("verdict", s("return")),
            ("by", s("reviewer")),
            ("round", Value::Int(1)),
            ("text", s("결정과 다르다."))
        ])
    );
    assert_eq!(
        of("decision", d3),
        fields(&[
            ("card", s("K")),
            ("title", s("다시 본다")),
            ("verdict", s("pass")),
            ("by", s("검토 · 자")),
            ("round", Value::Int(2))
        ])
    );
    // a write there and back leaves the same bytes
    let to = |v: &str| Patch::from([("verdict".into(), Some(s(v)))]);
    st.update("decision", d2, &to("pass"), &Patch::new()).unwrap();
    assert!(read(root, "cards/K.md").contains("### 결정 · 허가 알림까지 꺼진다\n"));
    st.update("decision", d2, &to("return"), &Patch::new()).unwrap();
    assert_eq!(read(root, "cards/K.md"), TOLD);
    assert!(matches!(st.delete("question", q, &Patch::new()), Err(Error::Referenced { .. })));
    // to files and back: the same records, then the same bytes
    let text = STORY
        .lines()
        .filter(|l| !l.contains("%% line") && !l.contains("%% under") && !l.contains("%% words"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut parts = text.splitn(3, "in {card} flow 흐름");
    let apart = format!(
        "{}file {{card}}/decisions/{{id}}.md{}file {{card}}/questions/{{id}}.md{}",
        parts.next().unwrap(),
        parts.next().unwrap(),
        parts.next().unwrap()
    );
    st.migrate().unwrap();
    assert_eq!(read(root, "cards/K.md"), TOLD);
    let far = reopen(root, &apart);
    far.migrate().unwrap();
    assert_eq!(all(&far), rows);
    let st = reopen(root, STORY);
    st.migrate().unwrap();
    assert_eq!(read(root, "cards/K.md"), TOLD);
    // other words for the same records
    let words = STORY.replace("line 결정 ·", "line 정함 ·");
    let st = reopen(root, &words);
    st.migrate().unwrap();
    assert_eq!(read(root, "cards/K.md"), TOLD.replace("### 결정 ·", "### 정함 ·"));
    assert_eq!(all(&st), rows);
}

/// What a person does to a flow by hand: entries out of order, a heading of their own, and a title that is none.
#[test]
fn a_flow_changed_by_hand_is_read_and_what_does_not_read_is_kept() {
    let (dir, st) = store_with(STORY);
    let root = dir.path();
    st.insert("card", Some("K"), fields(&[("title", s("알림 끄기"))])).unwrap();
    fs::write(root.join("cards/K.md"), TOLD).unwrap();
    let rows = all(&st);
    let parts: Vec<&str> = TOLD.split("\n### ").collect();
    let moved = format!("{}\n### {}\n### {}\n### {}\n### {}", parts[0], parts[4], parts[2], parts[1], parts[3]);
    fs::write(root.join("cards/K.md"), &moved).unwrap();
    assert_eq!(all(&st), rows);
    assert_eq!(codes(&st).len(), 1, "{:?}", codes(&st));
    let own = TOLD.replace("놓치면 일이 멈춘다.", "놓치면\n\n### 결정 · 제목만 같은 글\n\n일이 멈춘다.");
    fs::write(root.join("cards/K.md"), &own).unwrap();
    assert_eq!(all(&st).len(), rows.len());
    assert_eq!(codes(&st), Vec::<String>::new());
    let none = TOLD.replace("### 질문 · 급한", "### 물음 · 급한");
    fs::write(root.join("cards/K.md"), &none).unwrap();
    assert!(codes(&st).iter().any(|c| c.contains("flow_line")), "{:?}", codes(&st));
    let add = fields(&[("card", s("K")), ("title", s("나중")), ("by", s("리드"))]);
    st.insert("decision", None, add).unwrap();
    assert!(read(root, "cards/K.md").contains("### 물음 · 급한 알림은 보낼까요?\n<a id="));
}
