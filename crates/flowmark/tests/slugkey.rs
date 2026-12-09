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
        ("첫 번째 글", "ceos-beonjjae-geul"),
        ("Café déjà vu", "cafe-deja-vu"),
        ("東京", "dong-jing"),
        ("", "untitled"),
        ("!!!", "untitled"),
        ("🙂", "slight-smile"),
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
fn the_key_stays_when_the_heading_changes() {
    let (_dir, st) = store_with(INDEX);
    let k = st.insert("post", None, post("First title")).unwrap();
    let mut p = flowmark::Patch::new();
    p.insert("title".into(), Some(s("Second title")));
    st.update("post", &k, &p, &flowmark::Patch::new()).unwrap();
    assert_eq!(st.get("post", "first-title").unwrap().fields["title"], s("Second title"));
}
