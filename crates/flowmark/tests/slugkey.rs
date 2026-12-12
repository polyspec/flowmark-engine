//! Keys made from the heading (design §5): `slugkey`.

mod common;

use common::{s, store_with};
use flowmark::key::{SLUG_MAX, check_user, slug};
use flowmark::{Error, Fields};

#[test]
fn a_slug_is_a_valid_key_for_any_heading() {
    let long = "word ".repeat(40);
    let cases: &[(&str, &str)] = &[
        ("Write the parser", "write-the-parser"),
        ("  Hello,   World!  ", "hello-world"),
        ("v1.2 release (final)", "v1-2-release-final"),
        ("첫 번째 글", "첫-번째-글"),
        ("Café déjà vu", "café-déjà-vu"),
        ("Cafe\u{301} NFD", "café-nfd"),
        ("東京", "東京"),
        ("키: 포맷 / 재시도?", "키-포맷-재시도"),
        ("a<b>c|d*e\"f", "a-b-c-d-e-f"),
        ("탭\t과\u{0}제어", "탭-과-제어"),
        ("끝에 점.", "끝에-점"),
        ("ΣΊΣΥΦΟΣ", "σίσυφος"),
        ("", "untitled"),
        ("!!!", "untitled"),
        ("🙂", "untitled"),
        ("메모 🙂 하나", "메모-하나"),
        ("CON", "con-1"),
        ("nul", "nul-1"),
    ];
    for (heading, want) in cases {
        let got = slug(heading);
        assert_eq!(got, *want, "{heading:?}");
        assert_eq!(check_user(&got), Ok(()), "{heading:?}");
    }
    let got = slug(&long);
    assert!(got.len() <= SLUG_MAX && !got.ends_with('-'), "{got}");
    assert_eq!(check_user(&got), Ok(()));
    // a long Korean title is cut on a character's boundary (each syllable is 3 bytes), at a `-` where it can be
    for title in ["가".repeat(40), "가나다 ".repeat(20), format!("a{}", "한".repeat(30))] {
        let got = slug(&title);
        assert!(got.len() <= SLUG_MAX && !got.ends_with('-'), "{got}");
        assert_eq!(check_user(&got), Ok(()), "{got}");
    }
    assert_eq!(slug(&"가나다 ".repeat(20)), "가나다-".repeat(6).trim_end_matches('-'));
}

const INDEX: &str = "# posts\n\n```mermaid\nerDiagram\n    post {\n        %% file posts/{id}.md\n        slugkey id PK\n        text title \"heading\"\n        text body \"optional, body\"\n    }\n```\n";

fn post(title: &str) -> Fields {
    let mut f = Fields::new();
    f.insert("title".into(), s(title));
    f
}

#[test]
fn a_taken_slug_is_numbered() {
    let (dir, st) = store_with(INDEX);
    assert_eq!(st.insert("post", None, post("Hello world")).unwrap(), "hello-world");
    assert_eq!(st.insert("post", None, post("Hello, World")).unwrap(), "hello-world-2");
    assert_eq!(st.insert("post", None, post("hello world!")).unwrap(), "hello-world-3");
    assert!(dir.path().join("posts/hello-world-2.md").is_file());
    // a key held but for case is taken too, as the file systems that fold case would have it
    assert_eq!(st.insert("post", Some("Other"), post("x")).unwrap(), "Other");
    assert_eq!(st.insert("post", None, post("other")).unwrap(), "other-2");
}

#[test]
fn a_slugkey_may_be_given_and_is_checked() {
    let (_dir, st) = store_with(INDEX);
    assert_eq!(st.insert("post", Some("my-key"), post("Whatever")).unwrap(), "my-key");
    assert!(matches!(st.insert("post", Some("my key"), post("x")), Err(Error::Invalid { rule: "key_syntax", .. })));
    assert!(matches!(st.insert("post", Some("my-key"), post("x")), Err(Error::Invalid { rule: "unique", .. })));
}

#[test]
fn a_korean_title_is_the_file_name() {
    let (dir, st) = store_with(INDEX);
    assert_eq!(st.insert("post", None, post("키 포맷 정리")).unwrap(), "키-포맷-정리");
    assert!(dir.path().join("posts/키-포맷-정리.md").is_file());
    assert_eq!(st.get("post", "키-포맷-정리").unwrap().fields["title"], s("키 포맷 정리"));
    // the same title again, and one that differs only by case or by normalization, are numbered
    assert_eq!(st.insert("post", None, post("키 포맷 정리")).unwrap(), "키-포맷-정리-2");
    assert_eq!(st.insert("post", None, post("Café")).unwrap(), "café");
    assert_eq!(st.insert("post", None, post("CAFE\u{301}")).unwrap(), "café-2");
    assert_eq!(st.insert("post", None, post("cafe\u{301}")).unwrap(), "café-3");
    // a given key is NFC and refused when it folds to one held
    assert!(matches!(st.insert("post", Some("CAFÉ"), post("x")), Err(Error::Invalid { rule: "unique", .. })));
    // σ and ς are one letter where case folds
    assert_eq!(st.insert("post", Some("σοφος"), post("x")).unwrap(), "σοφος");
    assert!(matches!(st.insert("post", Some("σοφοσ"), post("x")), Err(Error::Invalid { rule: "unique", .. })));
    assert!(matches!(st.insert("post", Some("cafe\u{301}"), post("x")), Err(Error::Invalid { rule: "key_nfc", .. })));
}

#[test]
fn the_key_stays_when_the_heading_changes() {
    let (_dir, st) = store_with(INDEX);
    let k = st.insert("post", None, post("First title")).unwrap();
    let mut p = flowmark::Patch::new();
    p.insert("title".into(), Some(s("Second title")));
    st.update("post", &k, &p, &flowmark::Patch::new()).unwrap();
    assert_eq!(st.get("post", "first-title").unwrap().fields["title"], s("Second title"));
}
