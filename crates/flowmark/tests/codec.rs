//! The record codec (design §6): golden forms of every type and placement, both the no-value and the empty forms,
//! a rejecting case per rule, the readable non-standard forms, and a property round trip (K5).

mod common;

use common::{INDEX, fields, s};
use flowmark::record::{self, Malformed};
use flowmark::schema::{Entity, Schema};
use flowmark::value::{Fields, Value};
use proptest::prelude::*;

fn task() -> Entity {
    Schema::from_index(INDEX).unwrap().entity("task").unwrap().clone()
}

const FULL: &str = r#"---
state: active
points: -12
weight: 0.25
urgent: true
due: 2026-02-28
seen: 2026-12-07T15:30:12Z
slug: "two words"
tags: [a, "b c", "d,e"]
rank: 0i
---

# Write the parser

The body, with a [root link](/docs/x.md).

It has two paragraphs.

## Evidence

```
## Evidence inside a fence is text
```

### a sub heading is text too

## Links

- parent: [T1](T1.md)
- notes: [20261207-153012-k3f9q2](../notes/2026/12/20261207-153012-k3f9q2.md)
- notes: [20261207-153013-aaaaaa](../notes/2026/12/20261207-153013-aaaaaa.md)
- pinned: [20261207-153012-k3f9q2](../notes/2026/12/20261207-153012-k3f9q2.md)
"#;

fn full_fields() -> Fields {
    fields(&[
        ("state", s("active")),
        ("points", Value::Int(-12)),
        ("weight", Value::Real(0.25)),
        ("urgent", Value::Bool(true)),
        ("due", s("2026-02-28")),
        ("seen", s("2026-12-07T15:30:12Z")),
        ("slug", s("two words")),
        ("tags", Value::List(vec![s("a"), s("b c"), s("d,e")])),
        ("rank", s("0i")),
        ("parent", s("T1")),
        ("notes", Value::List(vec![s("20261207-153012-k3f9q2"), s("20261207-153013-aaaaaa")])),
        ("pinned", s("20261207-153012-k3f9q2")),
        ("title", s("Write the parser")),
        ("note", s("The body, with a [root link](/docs/x.md).\n\nIt has two paragraphs.")),
        ("evidence", s("```\n## Evidence inside a fence is text\n```\n\n### a sub heading is text too")),
    ])
}

#[test]
fn golden_full_record() {
    let e = task();
    let f = record::parse(&e, FULL).unwrap();
    assert_eq!(f, full_fields());
    assert_eq!(record::emit(&e, "tasks/T1.md", &f), FULL);
}

#[test]
fn golden_no_value_and_empty_forms() {
    let e = task();
    // no frontmatter at all, no body, an empty section: the title alone
    let text = "# T\n\n## Evidence\n";
    let f = record::parse(&e, text).unwrap();
    assert_eq!(f, fields(&[("title", s("T")), ("evidence", s(""))]));
    assert_eq!(record::emit(&e, "tasks/T1.md", &f), text);
    // nothing at all
    assert_eq!(record::parse(&e, "").unwrap(), Fields::new());
    assert_eq!(record::emit(&e, "tasks/T1.md", &Fields::new()), "");
    // an empty list is no value: not written, and `[]` reads as no value
    let f = fields(&[("title", s("T")), ("tags", Value::List(vec![]))]);
    assert_eq!(record::emit(&e, "tasks/T1.md", &f), "# T\n");
    assert_eq!(record::parse(&e, "---\ntags: []\n---\n\n# T\n").unwrap(), fields(&[("title", s("T"))]));
    // the empty string in the frontmatter is a JSON string
    let f = fields(&[("slug", s("")), ("title", s("T"))]);
    let text = record::emit(&e, "tasks/T1.md", &f);
    assert_eq!(text, "---\nslug: \"\"\n---\n\n# T\n");
    assert_eq!(record::parse(&e, &text).unwrap(), f);
}

#[test]
fn plain_words_and_json_strings() {
    let e = task();
    for (v, form) in [
        ("T1.4-2", "T1.4-2"),
        ("029", "029"),
        ("no", "no"),
        ("a b", "\"a b\""),
        ("-x", "\"-x\""),
        ("한글", "\"한글\""),
        ("quote \" and \\", "\"quote \\\" and \\\\\""),
    ] {
        let f = fields(&[("slug", s(v))]);
        let text = record::emit(&e, "tasks/T1.md", &f);
        assert_eq!(text, format!("---\nslug: {form}\n---\n"), "{v}");
        assert_eq!(record::parse(&e, &text).unwrap(), f, "{v}");
    }
}

#[test]
fn rejects_each_rule() {
    let e = task();
    let cases: &[(&str, &str, (usize, usize, &str))] = &[
        ("front not closed", "---\nstate: open\n", (1, 1, "front_not_closed")),
        ("front line", "---\nstate open\n---\n", (2, 1, "front_line")),
        ("undeclared field", "---\ncolour: red\n---\n", (2, 1, "undeclared_field")),
        ("placed field in front", "---\ntitle: x\n---\n", (2, 1, "undeclared_field")),
        ("field twice", "---\nstate: open\nstate: done\n---\n", (3, 1, "field_twice")),
        ("int with plus", "---\npoints: +1\n---\n", (2, 9, "type")),
        ("int leading zero", "---\npoints: 01\n---\n", (2, 9, "type")),
        ("int overflow", "---\npoints: 99999999999999999999\n---\n", (2, 9, "type")),
        ("real NaN", "---\nweight: NaN\n---\n", (2, 9, "type")),
        ("real inf", "---\nweight: inf\n---\n", (2, 9, "type")),
        ("real dot", "---\nweight: 1.\n---\n", (2, 9, "type")),
        ("bool yes", "---\nurgent: yes\n---\n", (2, 9, "type")),
        ("bool quoted", "---\nurgent: \"true\"\n---\n", (2, 9, "type")),
        ("plain with space", "---\nslug: a b\n---\n", (2, 7, "plain")),
        ("string not closed", "---\nslug: \"a\n---\n", (2, 7, "string_not_closed")),
        ("string escape", "---\nslug: \"\\q\"\n---\n", (2, 7, "string_escape")),
        ("trailing", "---\nslug: \"a\"b\n---\n", (2, 10, "trailing")),
        ("scalar as list", "---\ntags: a\n---\n", (2, 7, "list")),
        ("list without space", "---\ntags: [a,b]\n---\n", (2, 9, "list")),
        ("list trailing comma", "---\ntags: [a, ]\n---\n", (2, 11, "list")),
        ("undeclared section", "# T\n\n## Notes\n\nx\n", (3, 1, "undeclared_section")),
        ("section twice", "## Evidence\n\na\n\n## Evidence\n\nb\n", (5, 1, "section_twice")),
        ("links twice", "## Links\n\n## Links\n", (3, 1, "section_twice")),
        ("section after links", "## Links\n\n## Evidence\n\nx\n", (3, 1, "links_not_last")),
        ("link not a list item", "## Links\n\nparent: [T1](T1.md)\n", (3, 1, "link_line")),
        ("link without a target", "## Links\n\n- parent: [T1]\n", (3, 1, "link_line")),
        ("link to no file", "## Links\n\n- parent: [T1](T1)\n", (3, 11, "link_path")),
        ("link label not its key", "## Links\n\n- parent: [T2](T1.md)\n", (3, 11, "link_label")),
        ("link of a non-reference", "## Links\n\n- state: [T1](T1.md)\n", (3, 3, "undeclared_field")),
        ("one reference twice", "## Links\n\n- parent: [T1](T1.md)\n- parent: [T2](T2.md)\n", (4, 1, "field_twice")),
    ];
    let mut wrong = Vec::new();
    for (name, text, (line, col, rule)) in cases {
        match record::parse(&e, text) {
            Err(Malformed { line: l, col: c, rule: r }) if (l, c, r) == (*line, *col, *rule) => {}
            other => wrong.push(format!("{name}: {other:?}")),
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn text_before_a_section_without_a_body_field() {
    let e = Schema::from_index(&INDEX.replace("        text note \"optional, body\"\n", "")).unwrap();
    let e = e.entity("task").unwrap();
    let r = record::parse(e, "# T\n\nstray\n\n## Evidence\n\nx\n");
    assert_eq!(r, Err(Malformed { line: 3, col: 1, rule: "text_before_section" }));
}

#[test]
fn reads_clear_non_standard_forms() {
    let e = task();
    let f = fields(&[("state", s("open")), ("points", Value::Int(1)), ("title", s("T")), ("evidence", s("x"))]);
    for text in [
        "---\r\nstate: open\r\npoints: 1\r\n---\r\n\r\n# T\r\n\r\n## Evidence\r\n\r\nx\r\n",
        "---\npoints: 1\nstate: open\n---\n# T\n## Evidence\nx",
        "---\nstate: open\npoints: 1\n---\n\n\n# T\n\n\n## Evidence\n\n\nx\n\n\n",
        "---\nstate: \"open\"\npoints: 1\n---\n\n# T\n\n## Evidence\n\nx\n",
    ] {
        assert_eq!(record::parse(&e, text).unwrap(), f, "{text:?}");
        assert_ne!(record::emit(&e, "tasks/T1.md", &f), text);
    }
    assert_eq!(record::emit(&e, "tasks/T1.md", &f), "---\nstate: open\npoints: 1\n---\n\n# T\n\n## Evidence\n\nx\n");
}

#[test]
fn relative_links() {
    let t = "[a](/root.md) [b](../up.md) [c](https://x.y) [d](#frag) [e](same.md \"t\")\n\
             `[f](code.md)`\n```\n[g](fenced.md)\n```\n[h]: ref.md\n[i]: /ok.md\n[j](mailto:x@y.z)";
    assert_eq!(record::relative_links(t), ["../up.md", "same.md", "ref.md"]);
}

/// Text that reads back as itself: no blank line at either end, no line that is a heading of level 1 or 2 or a
/// fence.
fn text() -> impl Strategy<Value = String> {
    proptest::collection::vec("[a-z가-힣][a-z가-힣 .,]{0,12}", 1..6).prop_map(|lines| lines.join("\n"))
}

fn word() -> impl Strategy<Value = String> {
    "[ -~가-힣]{0,12}"
}

prop_compose! {
    fn any_fields()(
        state in proptest::option::of(prop_oneof![Just("open"), Just("active"), Just("done")]),
        points in proptest::option::of(any::<i64>()),
        weight in proptest::option::of(-1e12f64..1e12),
        urgent in proptest::option::of(any::<bool>()),
        slug in proptest::option::of(word()),
        tags in proptest::collection::vec(word(), 0..4),
        title in proptest::option::of("[ -~]{0,20}"),
        note in proptest::option::of(text()),
        evidence in proptest::option::of(proptest::option::of(text())),
    ) -> Fields {
        let mut f = Fields::new();
        if let Some(v) = state { f.insert("state".into(), s(v)); }
        if let Some(v) = points { f.insert("points".into(), Value::Int(v)); }
        if let Some(v) = weight { f.insert("weight".into(), Value::Real(v)); }
        if let Some(v) = urgent { f.insert("urgent".into(), Value::Bool(v)); }
        if let Some(v) = slug { f.insert("slug".into(), s(&v)); }
        if !tags.is_empty() { f.insert("tags".into(), Value::List(tags.iter().map(|t| s(t)).collect())); }
        // a heading is one line, so it cannot start with a blank or end in one
        if let Some(v) = title.filter(|t| t.trim() == t && !t.is_empty()) { f.insert("title".into(), s(&v)); }
        if let Some(v) = note { f.insert("note".into(), s(&v)); }
        if let Some(v) = evidence { f.insert("evidence".into(), s(&v.unwrap_or_default())); }
        f
    }
}

proptest! {
    #[test]
    fn round_trip(f in any_fields()) {
        let e = task();
        let text = record::emit(&e, "tasks/T1.md", &f);
        let back = record::parse(&e, &text).unwrap();
        prop_assert_eq!(&back, &f);
        prop_assert_eq!(record::emit(&e, "tasks/T1.md", &back), text);
    }

    /// Parsing never panics, whatever the bytes.
    #[test]
    fn parse_any_text(t in "(---|\n|## Evidence|# |```|[a-z: \\[\\],\"])*") {
        let _ = record::parse(&task(), &t);
    }
}

/// The real-data copies under `private/` (§19 I): every record reads and writes back to the same bytes. Optional,
/// since the copies are private: `cargo test -- --ignored` where they are present.
#[test]
#[ignore]
fn real_fixtures_round_trip() {
    let stores = common::example_stores();
    assert!(!stores.is_empty(), "no store under private/");
    for store in stores {
        let schema = Schema::from_index(&std::fs::read_to_string(store.join("index.md")).unwrap()).unwrap();
        let mut n = 0;
        for e in &schema.entities {
            let w = flowmark::fsio::walk(&store, e.file.folder()).unwrap();
            for (rel, _) in w.records {
                let text = std::fs::read_to_string(store.join(&rel)).unwrap();
                let f = record::parse(e, &text).unwrap_or_else(|m| panic!("{rel}: {m:?}"));
                assert_eq!(record::emit(e, &rel, &f), text, "{rel}");
                n += 1;
            }
        }
        assert!(n > 0, "{store:?} holds no record");
    }
}

#[test]
fn links_relative_to_a_view() {
    use flowmark::record::link_from;
    let cases = [
        ("CHANGELOG.md", "/docs/spec/x.md#a", "docs/spec/x.md#a"),
        ("docs/features/v1/features.md", "/docs/spec/x.md", "../../spec/x.md"),
        ("docs/features/v1/features.md", "/docs/features/v1/notes.md?plain=1#L3", "notes.md?plain=1#L3"),
        ("docs/features/v1/features.md", "/docs/features/v1/features.md#top", "features.md#top"),
        ("docs/a.md", "/README.md", "../README.md"),
        ("docs/a.md", "/docs/", "./"),
        ("docs/a.md", "/src/", "../src/"),
        ("a/b/c.md", "/a/b/d/e.md", "d/e.md"),
        ("a/b/c.md", "https://example.com/x", "https://example.com/x"),
        ("a/b/c.md", "#frag", "#frag"),
        ("a/b/c.md", "same.md", "same.md"),
    ];
    for (from, link, want) in cases {
        assert_eq!(link_from(from, link), want, "{from} {link}");
    }
}

/// A reference written in the frontmatter, as before the references' section, still reads; it is not the standard
/// form, so `check` reports it and the next write moves it into `## Links`.
#[test]
fn a_reference_in_the_frontmatter_reads_and_is_not_standard() {
    let e = task();
    let old = "---\nstate: open\nparent: T1\n---\n\n# T\n";
    let f = record::parse(&e, old).unwrap();
    assert_eq!(f, fields(&[("state", s("open")), ("parent", s("T1")), ("title", s("T"))]));
    assert_eq!(
        record::emit(&e, "tasks/T2.md", &f),
        "---\nstate: open\n---\n\n# T\n\n## Links\n\n- parent: [T1](T1.md)\n"
    );
}

/// A link's path is relative to the record's own folder; a target in `<…>` reads as well.
#[test]
fn links_are_relative_to_the_record() {
    let e = task();
    let f = fields(&[("pinned", s("20261207-153012-k3f9q2"))]);
    let text = record::emit(&e, "tasks/T1.md", &f);
    assert!(
        text.ends_with("- pinned: [20261207-153012-k3f9q2](../notes/2026/12/20261207-153012-k3f9q2.md)\n"),
        "{text}"
    );
    let schema = Schema::from_index(INDEX).unwrap();
    let note = schema.entity("note").unwrap();
    let f = fields(&[("body", s("b"))]);
    assert!(!record::emit(note, "notes/2026/12/x.md", &f).contains("## Links"));
    // a target in `<…>` (a path with a space) reads as the same link
    let text = "---\nstate: open\n---\n\n## Links\n\n- parent: [T1](<../my tasks/T1.md>)\n";
    assert_eq!(record::parse(&e, text).unwrap().get("parent"), Some(&s("T1")));
}

/// No section of an entity takes the references' title.
#[test]
fn the_links_title_is_reserved() {
    let r = Schema::from_index(&INDEX.replace("section Evidence", "section Links"));
    assert!(matches!(&r, Err(e) if e.to_string().contains("section_reserved")), "{r:?}");
}
