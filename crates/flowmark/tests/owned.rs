//! Records placed under their owner (design §4.4): a notice's comments live in the notice's folder,
//! `notices/{notice}/comments/`, while a post's comments stay apart and link to their post. Both layouts are
//! declared in one schema.

mod common;

use std::fs;
use std::path::Path;

use common::{s, store_with};
use flowmark::index::Watch;
use flowmark::{Error, Fields, Patch, Store};

const INDEX: &str = r#"# board

```mermaid
erDiagram
    post {
        %% file posts/{id}.md
        key id PK
        text title "heading"
    }
    comment {
        %% file comments/{id}.md
        key id PK
        text body "body"
    }
    notice {
        %% file notices/{id}.md
        slugkey id PK
        text title "heading"
    }
    notice_comment {
        %% file notices/{notice}/comments/{id}.md
        key id PK
        text body "body"
    }
    post ||--o{ comment : post
    notice ||--o{ notice_comment : notice
    notice_comment |o--o{ notice_comment : parent
```
"#;

fn fields(pairs: &[(&str, &str)]) -> Fields {
    pairs.iter().map(|(k, v)| (k.to_string(), s(v))).collect()
}

/// A notice `rules` with comments C1 and its reply C2, and a post P1 with a comment K1.
fn setup() -> (tempfile::TempDir, Store) {
    let (dir, st) = store_with(INDEX);
    assert_eq!(st.insert("notice", None, fields(&[("title", "Rules")])).unwrap(), "rules");
    st.insert("notice_comment", Some("C1"), fields(&[("notice", "rules"), ("body", "First.")])).unwrap();
    st.insert("notice_comment", Some("C2"), fields(&[("notice", "rules"), ("body", "Reply."), ("parent", "C1")]))
        .unwrap();
    st.insert("post", Some("P1"), fields(&[("title", "Hello")])).unwrap();
    st.insert("comment", Some("K1"), fields(&[("post", "P1"), ("body", "Hi.")])).unwrap();
    (dir, st)
}

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn a_notices_comments_are_under_it_and_a_posts_apart() {
    let (dir, st) = setup();
    let root = dir.path();
    // under the notice: the notice is the path, and the file does not say it again; the reply links its parent
    assert_eq!(read(root, "notices/rules/comments/C1.md"), "First.\n");
    assert_eq!(read(root, "notices/rules/comments/C2.md"), "Reply.\n\n## Links\n\n- parent: [C1](C1.md)\n");
    // apart: the post's comment links its post
    assert_eq!(read(root, "comments/K1.md"), "Hi.\n\n## Links\n\n- post: [P1](../posts/P1.md)\n");
    assert_eq!(st.get("notice_comment", "C2").unwrap().fields["notice"], s("rules"));
    // the notices share their folder with their comments, and each entity counts its own
    assert_eq!(st.count("notice", &[]).unwrap(), 1);
    assert_eq!(st.count("notice_comment", &[]).unwrap(), 2);
    let under: Vec<String> = st.referrers("notice", "rules").unwrap().into_iter().map(|r| r.key).collect();
    assert_eq!(under, ["C1", "C2"]);
    let tree = st.tree("notice_comment", "C1", "parent").unwrap();
    assert_eq!(tree, [(1, "C2".to_string())]);
}

#[test]
fn a_comments_notice_cannot_change_and_a_notice_with_comments_cannot_go() {
    let (_dir, st) = setup();
    st.insert("notice", None, fields(&[("title", "Other")])).unwrap();
    let mut p = Patch::new();
    p.insert("notice".into(), Some(s("other")));
    assert!(matches!(
        st.update("notice_comment", "C1", &p, &Patch::new()),
        Err(Error::Invalid { rule: "owner_fixed", .. })
    ));
    p.insert("notice".into(), Some(s("rules")));
    p.insert("body".into(), Some(s("Edited.")));
    st.update("notice_comment", "C1", &p, &Patch::new()).unwrap();
    assert_eq!(st.get("notice_comment", "C1").unwrap().fields["body"], s("Edited."));
    assert!(matches!(st.delete("notice", "rules", &Patch::new()), Err(Error::Referenced { .. })));
    // a comment needs its notice
    assert!(st.insert("notice_comment", Some("C9"), fields(&[("body", "x")])).is_err());
    assert!(st.insert("notice_comment", Some("C9"), fields(&[("notice", "nope"), ("body", "x")])).is_err());
}

#[test]
fn a_notice_written_in_its_comment_is_reported() {
    let (dir, _st) = setup();
    fs::write(
        dir.path().join("notices/rules/comments/C1.md"),
        "First.\n\n## Links\n\n- notice: [rules](../../rules.md)\n",
    )
    .unwrap();
    let st = Store::open(dir.path()).unwrap();
    let problems: Vec<String> = st.check().unwrap().problems.iter().map(|p| p.code.to_string()).collect();
    assert!(problems.iter().any(|c| c == "malformed"), "{problems:?}");
}

#[test]
fn a_notice_renamed_by_hand_takes_its_comments() {
    let (dir, _st) = setup();
    let root = fs::canonicalize(dir.path()).unwrap();
    let w = Watch::start(&root).unwrap();
    let st = Store::open_watched(&root, w.cache.clone()).unwrap();
    st.count("notice", &[]).unwrap();
    st.count("notice_comment", &[]).unwrap();
    fs::rename(root.join("notices/rules.md"), root.join("notices/house-rules.md")).unwrap();
    for _ in 0..3 {
        w.cache.sync(&root).unwrap();
        st.settle_links().unwrap();
    }
    assert!(root.join("notices/house-rules/comments/C1.md").is_file());
    assert!(!root.join("notices/rules").exists());
    assert_eq!(st.get("notice_comment", "C2").unwrap().fields["notice"], s("house-rules"));
    // the reply's link to its parent is relative within the folder, so it stays as it was
    assert_eq!(read(&root, "notices/house-rules/comments/C2.md"), "Reply.\n\n## Links\n\n- parent: [C1](C1.md)\n");
    w.cache.sync(&root).unwrap();
    assert!(st.settle_links().unwrap().is_empty());
    assert!(!root.join("PROBLEMS.md").exists(), "{}", fs::read_to_string(root.join("PROBLEMS.md")).unwrap_or_default());
}

#[test]
fn a_file_out_of_every_place_in_a_shared_folder_is_misplaced_once() {
    let (dir, _st) = setup();
    fs::create_dir_all(dir.path().join("notices/rules/other")).unwrap();
    fs::write(dir.path().join("notices/rules/other/stray.md"), "# Stray\n").unwrap();
    let st = Store::open(dir.path()).unwrap();
    let misplaced: Vec<String> =
        st.check().unwrap().problems.iter().filter(|p| p.code == "misplaced").map(|p| p.path.clone()).collect();
    assert_eq!(misplaced, ["notices/rules/other/stray.md"]);
}
