//! Every rule of the schema (design §4, §4.5): one accepting case and the rejecting cases, each naming the rule
//! it must be refused by (§19 E, F). The erDiagram cases are those of `tests/test_schema.py`, the reference.

mod common;

use flowmark::schema::{KeyKind, Place, Rule, Schema, Type, bucket};

const BASE: &str = r#"erDiagram
    item {
        %% file items/{id}.md
        key id PK
        enum state "one of open | done"
        text note "optional"
        text[] tags
        rank rank
        text task "section Task"
    }
    item |o--o{ item : parent
    item }o--o{ item : follows
"#;

fn body(fields: &str, rels: &str) -> String {
    format!("erDiagram\n    item {{\n        %% file items/{{id}}.md\n        key id PK\n{fields}    }}\n{rels}")
}

fn index(er: &str, states: &[&str]) -> String {
    let mut s = format!("# store\n\n```mermaid\n{er}```\n");
    for st in states {
        s.push_str(&format!("\n```mermaid\n{st}```\n"));
    }
    s
}

#[test]
fn accepts_the_base_schema() {
    let s = Schema::from_er(BASE, 1).unwrap();
    let item = s.entity("item").unwrap();
    assert_eq!(item.key_name, "id");
    assert_eq!(item.key_kind, KeyKind::User);
    let names: Vec<&str> = item.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["state", "note", "tags", "rank", "task", "parent", "follows"]);
    let parent = item.field("parent").unwrap();
    assert_eq!(parent.ty, Type::Ref("item".into()));
    assert!(parent.optional && !parent.list);
    assert!(item.field("follows").unwrap().list);
    assert_eq!(item.field("task").unwrap().place, Place::Section("Task".into()));
    assert_eq!(item.field("state").unwrap().ty, Type::Enum(vec!["open".into(), "done".into()]));
    assert_eq!(item.file.path_of("T14-1").unwrap(), "items/T14-1.md");
}

/// A board, and a notice whose template is `tpl` and whose reference to its board is drawn as `rel`.
fn owned(rel: &str, tpl: &str) -> String {
    format!(
        "erDiagram\n    board {{\n        %% file boards/{{id}}.md\n        key id PK\n    }}\n    notice {{\n        %% file {tpl}\n        key id PK\n    }}\n    board {rel} notice : board\n"
    )
}

#[test]
fn a_record_may_be_placed_under_its_owner() {
    // a post placed by its time, and its comments beside its file
    let er = "erDiagram\n    post {\n        %% file posts/{id:0..4}/{id}.md\n        key id PK\n    }\n    comment {\n        %% file {post}/comments/{id}.md\n        key id PK\n    }\n    post ||--o{ comment : post\n";
    let s = Schema::from_er(er, 1).unwrap();
    let (post, comment) = (s.entity("post").unwrap(), s.entity("comment").unwrap());
    assert_eq!(comment.file.owner(), Some("post"));
    assert_eq!(comment.file.folder(), "posts");
    assert_eq!(post.file.path_of("2026-a").as_deref(), Some("posts/2026/2026-a.md"));
    assert_eq!(comment.file.path_with("C1", Some("2026-a")).as_deref(), Some("posts/2026/2026-a/comments/C1.md"));
    assert_eq!(comment.file.path_of("C1"), None, "the owner is needed");
    assert_eq!(comment.file.owner_dir("2026-a").as_deref(), Some("posts/2026/2026-a"));
    // each path is one entity's
    assert_eq!(comment.file.match_path("posts/2026/2026-a/comments/C1.md"), Some(("C1".into(), Some("2026-a".into()))));
    assert_eq!(post.file.match_path("posts/2026/2026-a/comments/C1.md"), None);
    assert_eq!(post.file.match_path("posts/2026/2026-a.md"), Some(("2026-a".into(), None)));
    assert_eq!(comment.file.match_path("posts/2026/2026-a.md"), None);
    assert_eq!(comment.file.match_path("posts/2026/2026-a/other/C1.md"), None);
    assert_eq!(comment.file.match_path("posts/1999/2026-a/comments/C1.md"), None, "not where the post is");
}

#[test]
fn a_slugkey_entity_takes_its_keys_from_its_heading() {
    let s = Schema::from_er(&body("        text title \"heading\"\n", "").replace("key id PK", "slugkey id PK"), 1)
        .unwrap();
    assert_eq!(s.entities[0].key_kind, KeyKind::Slug);
}

#[test]
fn templates_place_keys() {
    let s = Schema::from_er(&body("", "").replace("items/{id}.md", "i/{id:bucket}/{id}.md"), 1).unwrap();
    assert_eq!(s.entities[0].file.path_of("F1234").unwrap(), "i/F12xx/F1234.md");
    let s = Schema::from_er(&body("", "").replace("items/{id}.md", "c/{id:0..4}/{id:9..11}/{id}.md"), 1).unwrap();
    assert_eq!(s.entities[0].file.path_of("20260102-4237").unwrap(), "c/2026/42/20260102-4237.md");
    assert_eq!(s.entities[0].file.path_of("2026"), None, "a slice past the end of the key");
    assert_eq!(bucket("T14-1"), "T0xx");
    assert_eq!(bucket("index"), "i");
}

#[test]
fn rejects_each_er_rule() {
    let other_folder =
        format!("{}    other {{\n        %% file items/{{id}}.md\n        key id PK\n    }}\n", body("", ""));
    let twice = format!("{}    item {{\n        %% file x/{{id}}.md\n        key id PK\n    }}\n", body("", ""));
    let cases: Vec<(&str, String, Rule)> = vec![
        ("no erDiagram", "graph TD\n".into(), Rule::ErBlockCount),
        ("unknown type", body("        string name\n", ""), Rule::UnknownType),
        ("reference as attribute", body("        item parent\n", ""), Rule::UnknownType),
        ("two PK", body("        key other PK\n", ""), Rule::KeyField),
        (
            "PK with clauses",
            "erDiagram\n    item {\n        %% file items/{id}.md\n        key id PK \"optional\"\n    }\n".into(),
            Rule::KeyField,
        ),
        ("key type elsewhere", body("        key other\n", ""), Rule::KeyTypeElsewhere),
        ("no PK", "erDiagram\n    item {\n        %% file items/{id}.md\n        text a\n    }\n".into(), Rule::NoKey),
        ("no file line", "erDiagram\n    item {\n        key id PK\n    }\n".into(), Rule::FileLine),
        ("two file lines", body("        %% file items/{id}.md\n", ""), Rule::FileLine),
        ("other %% inside", body("        %% a remark\n", ""), Rule::FileLine),
        ("index clause", body("        text a \"index\"\n", ""), Rule::UnknownClause),
        ("unknown clause", body("        text a \"optinal\"\n", ""), Rule::UnknownClause),
        ("clause twice", body("        text a \"optional, optional\"\n", ""), Rule::ClauseTwice),
        ("enum without values", body("        enum a\n", ""), Rule::EnumValues),
        ("values without enum", body("        text a \"one of x | y\"\n", ""), Rule::EnumValues),
        ("enum values repeat", body("        enum a \"one of x | x\"\n", ""), Rule::EnumValues),
        ("section on int", body("        int a \"section A\"\n", ""), Rule::PlaceNotText),
        ("section on list", body("        text[] a \"section A\"\n", ""), Rule::PlaceNotText),
        ("optional list", body("        text[] a \"optional\"\n", ""), Rule::OptionalList),
        ("two rank", body("        rank a\n        rank b\n", ""), Rule::RankTwice),
        (
            "two sections one title",
            body("        text a \"section A\"\n        text b \"section A\"\n", ""),
            Rule::SectionTwice,
        ),
        ("two heading", body("        text a \"heading\"\n        text b \"heading\"\n", ""), Rule::HeadingTwice),
        (
            "slugkey without a heading",
            body("        text a\n", "").replace("key id PK", "slugkey id PK"),
            Rule::SlugWithoutHeading,
        ),
        ("slugkey as an attribute", body("        slugkey other\n", ""), Rule::KeyTypeElsewhere),
        ("two body", body("        text a \"body\"\n        text b \"body\"\n", ""), Rule::BodyTwice),
        ("field twice", body("        text a\n        text a\n", ""), Rule::FieldTwice),
        ("ref name of a field", body("        text parent\n", "    item |o--o{ item : parent\n"), Rule::FieldTwice),
        ("unknown entity in rel", body("", "    release |o--o{ item : release\n"), Rule::UnknownEntity),
        ("unsupported marker", body("", "    item }|--o{ item : parent\n"), Rule::Syntax),
        ("dotted line", body("", "    item |o..o{ item : parent\n"), Rule::Syntax),
        ("list unique", body("", "    item }o--o| item : follows\n"), Rule::ListUnique),
        ("rel clause not allowed", body("", "    item |o--o{ item : \"parent, optional\"\n"), Rule::ClauseNotAllowed),
        (
            "template not ending with key",
            "erDiagram\n    item {\n        %% file items/{id}/x.md\n        key id PK\n    }\n".into(),
            Rule::Template,
        ),
        (
            "template with a field",
            "erDiagram\n    item {\n        %% file items/{state}/{id}.md\n        key id PK\n    }\n".into(),
            Rule::Template,
        ),
        (
            "template at the root",
            "erDiagram\n    item {\n        %% file {id}.md\n        key id PK\n    }\n".into(),
            Rule::Template,
        ),
        (
            "template slice backwards",
            "erDiagram\n    item {\n        %% file items/{id:4..2}/{id}.md\n        key id PK\n    }\n".into(),
            Rule::Template,
        ),
        (
            "unclosed entity",
            "erDiagram\n    item {\n        %% file items/{id}.md\n        key id PK\n".into(),
            Rule::EntityNotClosed,
        ),
        ("trailing remark", body("        text a %% x\n", ""), Rule::Syntax),
        ("two entities one folder", other_folder, Rule::FolderShared),
        ("owner optional", owned("|o--o{", "{board}/notices/{id}.md"), Rule::Owner),
        ("owner a list", owned("}o--o{", "{board}/notices/{id}.md"), Rule::Owner),
        ("owner within a segment", owned("||--o{", "x{board}/notices/{id}.md"), Rule::Template),
        ("owner not first", owned("||--o{", "boards/{board}/notices/{id}.md"), Rule::Template),
        ("owner as the file", owned("||--o{", "{board}.md"), Rule::Template),
        ("owner twice", owned("||--o{", "{board}/{board}/{id}.md"), Rule::Template),
        (
            "owner under an owner",
            format!("{}    top {{\n        %% file tops/{{id}}.md\n        key id PK\n    }}\n    sub {{\n        %% file {{board}}/subs/{{id}}.md\n        key id PK\n    }}\n    board ||--o{{ sub : board\n", owned("||--o{", "{board}/notices/{id}.md")).replace("%% file tops/{id}.md", "%% file tops/{id}.md").replace("    sub {\n        %% file {board}/subs/{id}.md", "    sub {\n        %% file {notice}/subs/{id}.md").replace("board ||--o{ sub : board", "notice ||--o{ sub : notice"),
            Rule::Owner,
        ),
        (
            "a path of both entities",
            format!("{}    other {{\n        %% file boards/{{id}}/x/{{id}}.md\n        key id PK\n    }}\n", owned("||--o{", "{board}/x/{id}.md")),
            Rule::FolderShared,
        ),
        ("entity twice", twice, Rule::EntityTwice),
        ("quote inside a comment", body("        text a \"x \"y\" z\"\n", ""), Rule::Syntax),
        ("upper-case name", body("        text Name\n", ""), Rule::Syntax),
        ("unique on a section", body("        text a UK \"section A\"\n", ""), Rule::UniquePlaced),
        ("default not of its type", body("        int a \"optional, default x\"\n", ""), Rule::Default),
        ("default not of its enum", body("        enum a \"one of x | y, default z\"\n", ""), Rule::Default),
        (
            "default reference",
            body("        text b\n", "    item |o--o{ item : \"parent\"\n")
                .replace("text b", "date b \"default 2026-02-30\""),
            Rule::Default,
        ),
    ];
    let mut wrong = Vec::new();
    for (name, text, rule) in &cases {
        match Schema::from_er(text, 1) {
            Ok(_) => wrong.push(format!("{name}: accepted")),
            Err(e) if e.rule != *rule => wrong.push(format!("{name}: {e}, expected {}", rule.code())),
            Err(_) => {}
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

const MACHINE: &str = "---\ntitle: item.state\n---\nstateDiagram-v2\n    [*] --> waiting\n    waiting --> active\n    active --> verifying\n    verifying --> done\n    verifying --> active : rejected\n";

fn machine_er(extra: &str) -> String {
    body(&format!("        enum state\n{extra}"), "")
}

#[test]
fn binds_a_state_diagram() {
    let er = machine_er("        text evidence \"optional, section Evidence, required in done\"\n");
    let s = Schema::from_index(&index(&er, &[MACHINE])).unwrap();
    let m = s.machine("item", "state").unwrap();
    assert_eq!(m.starts, ["waiting"]);
    assert_eq!(m.states, ["waiting", "active", "verifying", "done"]);
    assert!(m.allows("verifying", "active") && !m.allows("active", "done"));
    assert_eq!(m.edges[3].label.as_deref(), Some("rejected"));
    assert_eq!(m.next("verifying"), ["done", "active"]);
    assert!(m.reachable("waiting").contains("done"));
    assert!(m.next("done").is_empty(), "a state with no edge out is final");
    let item = s.entity("item").unwrap();
    assert_eq!(item.field("state").unwrap().ty, Type::Enum(m.states.clone()));
    assert_eq!(item.field("evidence").unwrap().required_in, ["done"]);
}

#[test]
fn rejects_each_state_rule() {
    let st = |lines: &str| format!("---\ntitle: item.state\n---\nstateDiagram-v2\n{lines}");
    let er = machine_er("");
    let cases: Vec<(&str, String, Vec<String>, Rule)> = vec![
        ("no erDiagram", "# x\n".into(), vec![], Rule::ErBlockCount),
        ("two erDiagram", format!("```mermaid\n{er}```\n```mermaid\n{er}```\n"), vec![], Rule::ErBlockCount),
        ("state diagram v1", er.clone(), vec!["stateDiagram\n    [*] --> a\n".into()], Rule::Syntax),
        ("no title", er.clone(), vec!["stateDiagram-v2\n    [*] --> a\n".into()], Rule::StateTitle),
        (
            "title of no field",
            er.clone(),
            vec![st("    [*] --> a\n").replace("item.state", "item.colour")],
            Rule::StateTitle,
        ),
        ("title of a text field", body("        text state\n", ""), vec![st("    [*] --> a\n")], Rule::StateTitle),
        ("machine twice", er.clone(), vec![st("    [*] --> a\n"), st("    [*] --> a\n")], Rule::MachineTwice),
        (
            "enum and machine",
            body("        enum state \"one of a | b\"\n", ""),
            vec![st("    [*] --> a\n")],
            Rule::EnumAndMachine,
        ),
        ("enum with no machine", er.clone(), vec![], Rule::EnumValues),
        ("state name with a hyphen", er.clone(), vec![st("    [*] --> in-progress\n")], Rule::StateName),
        ("self edge", er.clone(), vec![st("    [*] --> a\n    a --> a\n")], Rule::SelfEdge),
        ("edge twice", er.clone(), vec![st("    [*] --> a\n    a --> b\n    a --> b : again\n")], Rule::EdgeTwice),
        ("end marker", er.clone(), vec![st("    [*] --> a\n    a --> [*]\n")], Rule::EndMarker),
        ("no start", er.clone(), vec![st("    a --> b\n")], Rule::NoStart),
        ("unreachable", er.clone(), vec![st("    [*] --> a\n    b --> c\n")], Rule::Unreachable),
        ("unknown line", er.clone(), vec![st("    [*] --> a\n    state a\n")], Rule::Syntax),
        ("empty label", er.clone(), vec![st("    [*] --> a\n    a --> b : \n")], Rule::Syntax),
        ("rename to no state", er.clone(), vec![st("    %% was old new\n    [*] --> a\n")], Rule::StateRename),
        (
            "rename from a state",
            er.clone(),
            vec![st("    %% was a b\n    [*] --> a\n    a --> b\n")],
            Rule::StateRename,
        ),
        (
            "required in no state",
            machine_er("        text e \"optional, required in gone\"\n"),
            vec![MACHINE.into()],
            Rule::RequiredIn,
        ),
        (
            "required in without machine",
            body("        text e \"optional, required in done\"\n", ""),
            vec![],
            Rule::RequiredIn,
        ),
    ];
    let mut wrong = Vec::new();
    for (name, er, states, rule) in &cases {
        let text = if er.starts_with("```") || er.starts_with('#') {
            er.clone()
        } else {
            index(er, &states.iter().map(String::as_str).collect::<Vec<_>>())
        };
        match Schema::from_index(&text) {
            Ok(_) => wrong.push(format!("{name}: accepted")),
            Err(e) if e.rule != *rule => wrong.push(format!("{name}: {e}, expected {}", rule.code())),
            Err(_) => {}
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn reports_the_line_and_column() {
    let text = index(&body("        text a \"optinal\"\n", ""), &[]);
    let e = Schema::from_index(&text).unwrap_err();
    // line 1 "# store", 2 blank, 3 fence, 4 erDiagram, 5 item {, 6 %% file, 7 key, 8 the bad line
    assert_eq!((e.line, e.col, e.rule, e.subject.as_str()), (8, 9, Rule::UnknownClause, "optinal"));
}

/// §19 E: the mermaid blocks of the design document parse as the document says.
#[test]
fn design_document_examples_parse() {
    let doc = include_str!("../../../docs/design.ko.md");
    let blocks: Vec<&str> = doc.split("```mermaid\n").skip(1).map(|b| b.split("\n```").next().unwrap_or("")).collect();
    assert!(blocks.len() >= 2, "the design shows an erDiagram and a state diagram");
    for b in blocks {
        let text = format!("{b}\n");
        if b.starts_with("erDiagram") {
            Schema::from_er(&text, 1).unwrap_or_else(|e| panic!("design erDiagram: {e}"));
        } else {
            // a state diagram alone: bind it to a neutral entity whose field it names
            let er = machine_er("");
            Schema::from_index(&index(&er, &[&text])).unwrap_or_else(|e| panic!("design state diagram: {e}"));
        }
    }
}

/// The real-data copies under `private/` (§19 I): their schemas read. Optional, since the copies are private.
#[test]
#[ignore]
fn real_fixture_schemas_parse() {
    let stores = common::example_stores();
    assert!(!stores.is_empty(), "no store under private/");
    for p in stores {
        let text = std::fs::read_to_string(p.join("index.md")).unwrap();
        Schema::from_index(&text).unwrap_or_else(|e| panic!("{p:?}: {e}"));
    }
}

/// §19 E: the README's schema and its record example read as the README says.
#[test]
fn readme_examples_parse() {
    let doc = include_str!("../../../README.md");
    let blocks: Vec<&str> = doc.split("```mermaid\n").skip(1).map(|b| b.split("```").next().unwrap_or("")).collect();
    let index: String = blocks.iter().map(|b| format!("```mermaid\n{b}```\n\n")).collect();
    let schema = Schema::from_index(&index).unwrap_or_else(|e| panic!("README schema: {e}"));
    let task = schema.entity("task").unwrap();
    let record = doc.split("```markdown\n").nth(1).and_then(|b| b.split("```").next()).unwrap();
    let fields = flowmark::record::parse(task, record).unwrap();
    assert_eq!(flowmark::record::emit(task, "tasks/T1.md", &fields), record);
    assert!(flowmark::value::validate(&schema, task, &fields).is_empty());
}

/// A card's flow: decisions and events under one title, each with its own patterns.
fn flow(decision: &str, event: &str) -> String {
    format!(
        r#"erDiagram
    card {{
        %% file cards/{{id}}.md
        key id PK
        text title "heading"
    }}
    decision {{
        %% in {{card}} {decision}
        timekey id PK
        enum verdict "optional, one of pass | return"
        text title
        text by
        text to "optional"
        int round "optional"
        text[] files
        text text "optional, body"
    }}
    event {{
        %% in {{card}} {event}
        timekey id PK
        text title
        text by
    }}
    card ||--o{{ decision : card
    card ||--o{{ event : card
    decision |o--o{{ decision : answers
"#
    )
}

#[test]
fn the_records_of_a_flow_say_how_they_read() {
    let code = |d: &str, e: &str| match Schema::from_er(&flow(d, e), 1) {
        Err(e) => e.rule.code(),
        Ok(_) => "read",
    };
    let d = "flow 흐름\n%% line 돌려보냄 · {title} when verdict = return\n%% line 결정 · {title}\n%% under {by} · [앞]({answers})에 대한 답 · {round}차";
    let e = "flow 흐름\n%% line 메모 · {title}\n%% under {by}";
    assert_eq!(code(d, e), "read");
    assert_eq!(code(d, "section 이벤트"), "read");
    assert_eq!(code("flow 흐름\n%% line 결정 · {to}", e), "read", "a title that stands without its value");
    assert_eq!(code(d, "section 흐름"), "section_twice");
    assert_eq!(code("section 흐름", e), "section_twice");
    assert_eq!(
        code("flow 흐름\n%% line 결정 · {title}\n%% line 끝", e),
        "flow_line",
        "only the last is of all the rest"
    );
    for (d, e, why) in [
        ("flow 흐름", e, "no title"),
        (d, "flow 흐름\n%% line 결정 · 뜻 · {title}", "two entities' titles that one text reads as"),
        (d, "section 이벤트\n%% line 메모 · {title}", "a line where there is no flow"),
        (d, "flow 흐름\n%% line 메모 · {title}\n%% words by lead = 리드", "words for what is not shown"),
        (
            "flow 흐름\n%% line 결정 · {title}\n%% under {verdict}\n%% words verdict no = 아니오",
            e,
            "a word for no value",
        ),
        ("flow 흐름\n%% line 결정 · {title} when verdict = return", e, "a record with no title"),
        ("flow 흐름\n%% line 가 when verdict = no\n%% line 결정 · {title}", e, "a value that is none"),
        ("flow 흐름\n%% line 가 when by = a\n%% line 결정 · {title}", e, "a field whose values are not known"),
        ("flow 흐름\n%% line {to}", e, "a title that may be absent"),
        ("flow 흐름\n%% line 결정 · {text}", e, "the body"),
        ("flow 흐름\n%% line 결정 · {nope}", e, "no field"),
        ("flow 흐름\n%% line 결정 · {title}\n%% under {title}", e, "a value in two places"),
        ("flow 흐름\n%% line 결정 · {title}\n%% under {files}", e, "a list"),
        ("flow 흐름\n%% line 결정 · {title}\n%% under {answers}", e, "a reference that is no link"),
        ("flow 흐름\n%% line 결정 · {title}\n%% under [a]({by})", e, "a link that is no reference"),
        ("flow 흐름\n%% line 결정 · {title}\n%% under {card}", e, "the owner, which is the document's"),
        ("flow 흐름\n%% line 결정 · {title}\n%% under {to} · {by}", e, "a part that may be absent, read as the next"),
        ("flow 흐름\n%% line 결정 · {title}\n%% under {by}\n%% under {by}", e, "two lines under"),
    ] {
        assert_eq!(code(d, e), "flow_line", "{why}");
    }
    assert_eq!(
        Schema::from_er(
            &flow(d, e).replacen(
                "timekey id PK\n        text title\n        text by\n    }",
                "key id PK\n        text title\n        text by\n    }",
                1
            ),
            1
        )
        .unwrap_err()
        .rule
        .code(),
        "flow_line",
        "a key that is not of time"
    );
}
