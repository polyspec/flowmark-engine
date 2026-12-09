//! Records placed under their owner (design §4.4): a notice lives in its board's folder, `boards/{board}/notices/`,
//! beside posts that link to their board as before. Both layouts are declared in one schema.

mod common;

use std::fs;
use std::path::Path;

use common::{s, store_with};
use flowmark::index::Watch;
use flowmark::{Error, Fields, Patch, Store};

const INDEX: &str = r#"# board

```mermaid
erDiagram
    board {
        %% file boards/{id}.md
        key id PK
        text name
    }
    notice {
        %% file boards/{board}/notices/{id}.md
        slugkey id PK
        text title "heading"
        text body "optional, body"
    }
    post {
        %% file posts/{id}.md
        key id PK
        text title "heading"
    }
    board ||--o{ notice : board
    board ||--o{ post : board
    notice |o--o{ post : about
```
"#;

fn fields(pairs: &[(&str, &str)]) -> Fields {
    pairs.iter().map(|(k, v)| (k.to_string(), s(v))).collect()
}

fn setup() -> (tempfile::TempDir, Store) {
    let (dir, st) = store_with(INDEX);
    st.insert("board", Some("free"), fields(&[("name", "Free")])).unwrap();
    st.insert("board", Some("qna"), fields(&[("name", "Q&A")])).unwrap();
    (dir, st)
}

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn a_notice_is_written_under_its_board_and_its_owner_is_its_path() {
    let (dir, st) = setup();
    let k = st.insert("notice", None, fields(&[("board", "free"), ("title", "House rules")])).unwrap();
    assert_eq!(k, "house-rules");
    // the board is the path; the file does not say it again
    assert_eq!(read(dir.path(), "boards/free/notices/house-rules.md"), "# House rules\n");
    let got = st.get("notice", &k).unwrap().fields;
    assert_eq!(got["board"], s("free"));
    // the boards share their folder with the notices, and each entity counts its own
    assert_eq!(st.count("board", &[]).unwrap(), 2);
    assert_eq!(st.count("notice", &[]).unwrap(), 1);
    let free = vec![("board".to_string(), flowmark::Pred::In(vec![s("free")]))];
    assert_eq!(st.count("notice", &free).unwrap(), 1);
    assert_eq!(st.referrers("board", "free").unwrap()[0].key, "house-rules");
}

#[test]
fn a_flat_record_links_to_a_notice_where_it_is() {
    let (dir, st) = setup();
    st.insert("notice", None, fields(&[("board", "qna"), ("title", "How to ask")])).unwrap();
    st.insert("post", Some("P1"), fields(&[("board", "qna"), ("title", "A question"), ("about", "how-to-ask")]))
        .unwrap();
    let text = read(dir.path(), "posts/P1.md");
    assert!(
        text.ends_with(
            "## Links\n\n- board: [qna](../boards/qna.md)\n- about: [how-to-ask](../boards/qna/notices/how-to-ask.md)\n"
        ),
        "{text}"
    );
    let links = st.links("post", "P1").unwrap();
    assert!(links.iter().all(|l| l.exists), "{links:?}");
}

#[test]
fn the_owner_cannot_change_and_cannot_be_deleted() {
    let (_dir, st) = setup();
    let k = st.insert("notice", None, fields(&[("board", "free"), ("title", "Rules")])).unwrap();
    let mut p = Patch::new();
    p.insert("board".into(), Some(s("qna")));
    assert!(matches!(st.update("notice", &k, &p, &Patch::new()), Err(Error::Invalid { rule: "owner_fixed", .. })));
    // the same board is no change
    p.insert("board".into(), Some(s("free")));
    p.insert("body".into(), Some(s("Be kind.")));
    st.update("notice", &k, &p, &Patch::new()).unwrap();
    assert_eq!(st.get("notice", &k).unwrap().fields["body"], s("Be kind."));
    assert!(matches!(st.delete("board", "free", &Patch::new()), Err(Error::Referenced { .. })));
    // a notice needs its board
    assert!(st.insert("notice", None, fields(&[("title", "Orphan")])).is_err());
    assert!(st.insert("notice", None, fields(&[("board", "nope"), ("title", "Orphan")])).is_err());
}

#[test]
fn an_owner_written_in_the_file_is_reported() {
    let (dir, st) = setup();
    let k = st.insert("notice", None, fields(&[("board", "free"), ("title", "Rules")])).unwrap();
    let p = dir.path().join(format!("boards/free/notices/{k}.md"));
    fs::write(&p, "# Rules\n\n## Links\n\n- board: [qna](../../qna.md)\n").unwrap();
    let st = Store::open(dir.path()).unwrap();
    let problems: Vec<String> = st.check().unwrap().problems.iter().map(|p| p.code.to_string()).collect();
    assert!(problems.iter().any(|c| c == "malformed"), "{problems:?}");
}

#[test]
fn a_board_renamed_by_hand_takes_its_notices_and_the_links_follow() {
    let (dir, st) = setup();
    st.insert("notice", None, fields(&[("board", "free"), ("title", "Rules")])).unwrap();
    st.insert("post", Some("P1"), fields(&[("board", "free"), ("title", "Hi"), ("about", "rules")])).unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let w = Watch::start(&root).unwrap();
    let st = Store::open_watched(&root, w.cache.clone()).unwrap();
    st.count("board", &[]).unwrap();
    st.count("notice", &[]).unwrap();
    fs::rename(root.join("boards/free.md"), root.join("boards/talk.md")).unwrap();
    // two catch-ups: the board's rename moves its folder, and the notices found there move the links to them
    for _ in 0..3 {
        w.cache.sync(&root).unwrap();
        st.settle_links().unwrap();
    }
    assert!(root.join("boards/talk/notices/rules.md").is_file());
    assert!(!root.join("boards/free").exists());
    assert_eq!(st.get("notice", "rules").unwrap().fields["board"], s("talk"));
    let text = read(&root, "posts/P1.md");
    assert!(
        text.ends_with("- board: [talk](../boards/talk.md)\n- about: [rules](../boards/talk/notices/rules.md)\n"),
        "{text}"
    );
    // settled: nothing more to write, and nothing left to report
    w.cache.sync(&root).unwrap();
    assert!(st.settle_links().unwrap().is_empty());
    assert!(!root.join("PROBLEMS.md").exists(), "{}", fs::read_to_string(root.join("PROBLEMS.md")).unwrap_or_default());
}

#[test]
fn a_file_out_of_every_place_in_a_shared_folder_is_misplaced_once() {
    let (dir, st) = setup();
    fs::create_dir_all(dir.path().join("boards/free/other")).unwrap();
    fs::write(dir.path().join("boards/free/other/stray.md"), "---\nname: x\n---\n").unwrap();
    let st2 = Store::open(dir.path()).unwrap();
    let misplaced: Vec<String> =
        st2.check().unwrap().problems.iter().filter(|p| p.code == "misplaced").map(|p| p.path.clone()).collect();
    assert_eq!(misplaced, ["boards/free/other/stray.md"]);
    drop(st);
}
