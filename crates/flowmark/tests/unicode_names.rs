//! Keys in any script, and a store moved between macOS, Linux and Windows (design §5, K8). Each case is made on
//! the platform the test runs on, by writing the names another platform would have written: a name in NFD (as a
//! copy from macOS, a zip or rsync leaves it), a pair that differs only by normalization (two files on Linux, one
//! on macOS), a pair that differs only by case (two files on Linux, one on macOS and Windows). What must hold is
//! the same on all three: no record lost, none made twice, and every pair the disk holds reported, never resolved
//! by picking one. A case a platform's file system cannot hold says so and checks what that platform does.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

use common::{s, store_with};
use flowmark::index::Watch;
use flowmark::{Error, Fields, Store};

const INDEX: &str = "# memos\n\n```mermaid\nerDiagram\n    memo {\n        %% file memos/{id}.md\n        slugkey id PK\n        text title \"heading\"\n        text body \"optional, body\"\n    }\n    memo }o--o{ memo : related\n```\n";

/// 한 in NFC (one code point) and in NFD (three conjoining jamo).
const HAN_NFC: &str = "\u{d55c}";
const HAN_NFD: &str = "\u{1112}\u{1161}\u{11ab}";

fn memo(title: &str) -> Fields {
    let mut f = Fields::new();
    f.insert("title".into(), s(title));
    f
}

fn keys_of(st: &Store) -> Vec<String> {
    let q = flowmark::Query { limit: 100, ..Default::default() };
    st.list("memo", &q).unwrap().items.into_iter().map(|i| i.key).collect()
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> =
        fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    v.sort();
    v
}

fn problems(st: &Store) -> Vec<(String, String)> {
    st.check().unwrap().problems.iter().map(|p| (p.code.to_string(), p.path.clone())).collect()
}

/// Whether this file system keeps two names that differ only by normalization as two files (Linux; macOS and
/// Windows' NTFS do too for NFC/NFD on NTFS, APFS does not).
fn keeps_both_forms(dir: &Path) -> bool {
    let a = dir.join(format!("probe-{HAN_NFC}"));
    let b = dir.join(format!("probe-{HAN_NFD}"));
    fs::write(&a, "a").unwrap();
    let both = fs::OpenOptions::new().write(true).create_new(true).open(&b).is_ok();
    let _ = fs::remove_file(&a);
    let _ = fs::remove_file(&b);
    both
}

/// Whether this file system keeps two names that differ only by case as two files.
fn keeps_both_cases(dir: &Path) -> bool {
    let a = dir.join("probe-case");
    let b = dir.join("PROBE-CASE");
    fs::write(&a, "a").unwrap();
    let both = fs::OpenOptions::new().write(true).create_new(true).open(&b).is_ok();
    let _ = fs::remove_file(&a);
    let _ = fs::remove_file(&b);
    both
}

#[test]
fn a_file_named_in_nfd_is_the_nfc_key() {
    let (dir, _) = store_with(INDEX);
    let root = dir.path();
    fs::create_dir_all(root.join("memos")).unwrap();
    // written as a copy from macOS writes it: the name in NFD
    fs::write(root.join(format!("memos/{HAN_NFD}글.md")), "# 한글\n\nNFD로 온 파일\n").unwrap();
    let mut body = "NFD로 온 파일";
    for watched in [false, true] {
        let canon = fs::canonicalize(root).unwrap();
        let w = watched.then(|| Watch::start(&canon).unwrap());
        let st = match &w {
            Some(w) => Store::open_watched(&canon, w.cache.clone()).unwrap(),
            None => Store::open(&canon).unwrap(),
        };
        let listed = keys_of(&st);
        assert_eq!(listed, [format!("{HAN_NFC}글")], "watched {watched}");
        // found by the NFC key; the library says why an NFD spelling is not a key (the sidecar, CLI and MCP take
        // it, in NFC)
        assert_eq!(st.get("memo", &format!("{HAN_NFC}글")).unwrap().fields["body"], s(body));
        assert!(matches!(st.get("memo", &format!("{HAN_NFD}글")), Err(Error::Invalid { rule: "key_nfc", .. })));
        assert!(problems(&st).is_empty(), "{:?}", problems(&st));
        // its title again is numbered, not a second file of the same name
        assert_eq!(st.insert("memo", None, memo("한글")).unwrap(), "한글-2");
        let mut p = flowmark::Patch::new();
        p.insert("body".into(), Some(s("고침")));
        st.update("memo", "한글", &p, &flowmark::Patch::new()).unwrap();
        // the write went to the file the disk has, and made no twin
        let held = names(&root.join("memos"));
        assert_eq!(held.len(), 2, "{held:?}");
        assert_eq!(st.get("memo", "한글").unwrap().fields["body"], s("고침"));
        st.delete("memo", "한글-2", &flowmark::Patch::new()).unwrap();
        body = "고침";
        drop(w);
    }
}

#[test]
fn both_forms_of_a_name_on_disk_are_reported_never_picked() {
    let (dir, _) = store_with(INDEX);
    let root = dir.path();
    fs::create_dir_all(root.join("memos")).unwrap();
    if !keeps_both_forms(&root.join("memos")) {
        // macOS: the two forms are one name; the second write is the same file
        fs::write(root.join(format!("memos/{HAN_NFC}.md")), "# 한\n").unwrap();
        fs::write(root.join(format!("memos/{HAN_NFD}.md")), "# 한\n\nsecond\n").unwrap();
        let st = Store::open(root).unwrap();
        assert_eq!(st.count("memo", &[]).unwrap(), 1);
        assert_eq!(st.get("memo", HAN_NFC).unwrap().fields["body"], s("second"));
        eprintln!("this file system holds one name for both forms");
        return;
    }
    // Linux (and NTFS): a store copied from macOS next to one made here can hold both
    fs::write(root.join(format!("memos/{HAN_NFC}.md")), "# 한\n\nNFC\n").unwrap();
    fs::write(root.join(format!("memos/{HAN_NFD}.md")), "# 한\n\nNFD\n").unwrap();
    let st = Store::open(root).unwrap();
    // one key, its other file reported
    assert_eq!(st.count("memo", &[]).unwrap(), 1);
    let p = problems(&st);
    assert!(p.iter().any(|(c, _)| c == "duplicate_key"), "{p:?}");
    // no third file is made for the key, nor its title
    assert!(matches!(st.insert("memo", Some(HAN_NFC), memo("한")), Err(Error::Invalid { rule: "unique", .. })));
    assert_eq!(st.insert("memo", None, memo("한")).unwrap(), "한-2");
    assert_eq!(names(&root.join("memos")).len(), 3);
}

#[test]
fn a_case_pair_on_disk_is_reported_and_no_second_is_made() {
    let (dir, st) = store_with(INDEX);
    let root = dir.path();
    assert_eq!(st.insert("memo", Some("Memo"), memo("x")).unwrap(), "Memo");
    // the engine refuses the second of a pair on every platform
    assert!(matches!(st.insert("memo", Some("memo"), memo("x")), Err(Error::Invalid { rule: "unique", .. })));
    assert_eq!(st.insert("memo", Some("Mémo"), memo("x")).unwrap(), "Mémo");
    assert!(matches!(st.insert("memo", Some("MÉMO"), memo("x")), Err(Error::Invalid { rule: "unique", .. })));
    assert!(matches!(st.insert("memo", Some("mémo"), memo("x")), Err(Error::Invalid { rule: "unique", .. })));
    if !keeps_both_cases(&root.join("memos")) {
        eprintln!("this file system folds case");
        return;
    }
    // Linux: a pair made by hand (or checked out from a commit made on Linux) is two files, reported
    fs::write(root.join("memos/mémo.md"), "# y\n").unwrap();
    let st = Store::open(root).unwrap();
    let p = problems(&st);
    assert!(
        p.iter().any(|(c, path)| c == "key_case" && (path.ends_with("mémo.md") || path.ends_with("Mémo.md"))),
        "{p:?}"
    );
    assert_eq!(st.count("memo", &[]).unwrap(), 3);
}

#[test]
fn windows_names_are_refused_everywhere() {
    let (_dir, st) = store_with(INDEX);
    for k in [
        "con", "CON.md", "nul.txt", "Com1", "lpt9.x", "a:b", "a?b", "a*b", "a<b", "a>b", "a|b", "a\"b", "a.", "a\\b",
        "a/b", "a b", " a", "a\u{1}b",
    ] {
        let refused = st.insert("memo", Some(k), memo("x"));
        assert!(matches!(refused, Err(Error::Invalid { .. })), "{k:?}: {refused:?}");
    }
    // the same names as titles become keys a Windows file system takes
    for (title, key) in [("con", "con-1"), ("CON.md", "con-md"), ("a:b?c", "a-b-c"), ("끝.", "끝"), (" 앞 ", "앞")]
    {
        assert_eq!(st.insert("memo", None, memo(title)).unwrap(), key, "{title:?}");
    }
}

#[test]
fn a_korean_link_is_written_as_it_is_and_read_in_any_form() {
    let (dir, st) = store_with(INDEX);
    let root = dir.path();
    st.insert("memo", None, memo("키 포맷")).unwrap();
    let mut f = memo("다른 메모");
    f.insert("related".into(), flowmark::Value::List(vec![s("키-포맷")]));
    assert_eq!(st.insert("memo", None, f).unwrap(), "다른-메모");
    // NFC, not percent-encoded: GitHub and editors open it as it is
    let text = fs::read_to_string(root.join("memos/다른-메모.md")).unwrap();
    assert!(text.contains("- related: [키-포맷](키-포맷.md)"), "{text}");
    // a link written percent-encoded or in NFD (an editor on macOS) reads as the same key
    for target in ["%ED%82%A4-%ED%8F%AC%EB%A7%B7.md", "\u{110f}\u{1175}-\u{1111}\u{1169}\u{1106}\u{1162}\u{11ba}.md"] {
        fs::write(
            root.join("memos/다른-메모.md"),
            format!("# 다른 메모\n\n## Links\n\n- related: [키-포맷]({target})\n"),
        )
        .unwrap();
        let st = Store::open(root).unwrap();
        assert_eq!(st.get("memo", "다른-메모").unwrap().fields["related"], flowmark::Value::List(vec![s("키-포맷")]));
        assert!(!problems(&st).iter().any(|(c, _)| c == "dangling"), "{target}: {:?}", problems(&st));
    }
}

#[test]
fn a_memo_renamed_by_hand_to_a_korean_name_takes_its_links() {
    let (dir, st) = store_with(INDEX);
    let root = fs::canonicalize(dir.path()).unwrap();
    st.insert("memo", None, memo("원래 제목")).unwrap();
    let mut f = memo("가리키는 메모");
    f.insert("related".into(), flowmark::Value::List(vec![s("원래-제목")]));
    st.insert("memo", None, f).unwrap();
    let w = Watch::start(&root).unwrap();
    let st = Store::open_watched(&root, w.cache.clone()).unwrap();
    st.count("memo", &[]).unwrap();
    fs::rename(root.join("memos/원래-제목.md"), root.join("memos/새-제목.md")).unwrap();
    for _ in 0..3 {
        w.cache.sync(&root).unwrap();
        st.settle_links().unwrap();
    }
    let text = fs::read_to_string(root.join("memos/가리키는-메모.md")).unwrap();
    assert!(text.contains("- related: [새-제목](새-제목.md)"), "{text}");
    assert!(!root.join("PROBLEMS.md").exists());
}

fn git(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git").args(args).current_dir(dir).output().expect("git")
}

#[test]
fn a_korean_name_committed_checks_out_as_the_same_key() {
    if Command::new("git").arg("--version").output().is_err() {
        eprintln!("no git");
        return;
    }
    let a = tempfile::tempdir().unwrap();
    let ra = a.path();
    for args in [&["init", "-q"][..], &["config", "user.email", "t@t"], &["config", "user.name", "t"]] {
        assert!(git(ra, args).status.success());
    }
    fs::write(ra.join("index.md"), INDEX).unwrap();
    fs::write(ra.join(".gitignore"), ".flowmark/\n").unwrap();
    // records are LF (§6): Windows' git (core.autocrlf true by default) would check them out with CRLF, which
    // reads but is not the standard form
    fs::write(ra.join(".gitattributes"), "*.md text eol=lf\n").unwrap();
    let st = Store::open(ra).unwrap();
    assert_eq!(st.insert("memo", None, memo("한글 메모")).unwrap(), "한글-메모");
    // a file added in NFD, as a copy from macOS gives it: git on macOS (core.precomposeunicode, true by default)
    // commits it in NFC; elsewhere git commits the bytes, which the engine reads as the same key
    fs::write(ra.join(format!("memos/{HAN_NFD}.md")), "# 한\n").unwrap();
    assert!(git(ra, &["add", "-A"]).status.success());
    assert!(git(ra, &["commit", "-qm", "memos"]).status.success());
    let status = String::from_utf8(git(ra, &["status", "--porcelain"]).stdout).unwrap();
    assert_eq!(status, "", "the work tree is clean after the commit");
    let listed = String::from_utf8(git(ra, &["-c", "core.quotepath=false", "ls-files"]).stdout).unwrap();
    assert!(listed.lines().any(|l| l == "memos/한글-메모.md"), "{listed}");
    // cloned elsewhere: the same keys
    let b = tempfile::tempdir().unwrap();
    let rb = b.path().join("clone");
    assert!(git(b.path(), &["clone", "-q", ra.to_str().unwrap(), "clone"]).status.success());
    let st = Store::open(&rb).unwrap();
    let mut keys = keys_of(&st);
    keys.sort();
    assert_eq!(keys, [HAN_NFC.to_string(), "한글-메모".to_string()]);
    assert!(problems(&st).is_empty(), "{:?}", problems(&st));
    let status = String::from_utf8(git(&rb, &["status", "--porcelain"]).stdout).unwrap();
    assert_eq!(status, "", "the clone is clean");
}

#[test]
fn the_longest_key_fits_the_windows_path_budget() {
    // 64 bytes of Korean is 21 syllables; the file name with `.md` is at most 67 bytes, 24 UTF-16 units
    let st_key = flowmark::key::slug(&"한".repeat(100));
    assert!(st_key.len() <= 64);
    assert!(format!("{st_key}.md").encode_utf16().count() <= 67);
    let (_dir, st) = store_with(INDEX);
    assert_eq!(st.insert("memo", None, memo(&"한".repeat(100))).unwrap(), st_key);
}
