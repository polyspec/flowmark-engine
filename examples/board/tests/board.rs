//! The board's pages, called directly on a store in a temporary folder: write, list, read, edit, delete, and the
//! refusals a person sees.

use board::{Response, SCHEMA, handle, seed};
use flowmark::Store;

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.md"), SCHEMA).unwrap();
    let st = Store::open(dir.path()).unwrap();
    (dir, st)
}

fn post(st: &Store, url: &str, form: &[(&str, &str)]) -> Response {
    let body = form_urlencoded::Serializer::new(String::new()).extend_pairs(form).finish();
    handle(st, "POST", url, &body)
}

fn get(st: &Store, url: &str) -> Response {
    handle(st, "GET", url, "")
}

/// Write a post and return its address.
fn write(st: &Store, title: &str) -> String {
    let r = post(st, "/posts", &[("title", title), ("author", "kim"), ("body", "line one\r\nline two")]);
    assert_eq!(r.status, 303, "{}", r.html);
    r.location.unwrap()
}

#[test]
fn write_read_and_list() {
    let (dir, st) = store();
    let at = write(&st, "<b>hello</b> & bye");
    let key = at.strip_prefix("/posts/").unwrap();
    // the post is one markdown file, its title the heading and its body the text under it
    let rel = format!("posts/{}/{}/{}/{key}.md", &key[0..6], &key[6..8], &key[9..15]);
    let file = std::fs::read_to_string(dir.path().join(rel)).unwrap();
    assert!(file.contains("# <b>hello</b> & bye\n"), "{file}");
    assert!(file.contains("line one\nline two"), "{file}");

    let r = get(&st, &at);
    assert_eq!(r.status, 200);
    assert!(r.html.contains("<h1>&lt;b&gt;hello&lt;/b&gt; &amp; bye</h1>"), "{}", r.html);
    assert!(r.html.contains("line one\nline two"));

    let r = get(&st, "/posts");
    assert!(r.html.contains(&format!("<a href=\"{at}\">&lt;b&gt;hello")), "{}", r.html);
    assert_eq!(get(&st, "/").location.as_deref(), Some("/posts"));
}

#[test]
fn newest_first_and_pages() {
    let (_dir, st) = store();
    let made: Vec<String> = (0..21).map(|i| write(&st, &format!("post {i}"))).collect();
    let mut newest = made.clone();
    newest.sort();
    newest.reverse();
    let first = get(&st, "/posts");
    let pos = |html: &str, at: &str| html.find(&format!("href=\"{at}\""));
    // the newest leads, and the oldest is on the second page
    assert!(pos(&first.html, &newest[0]).unwrap() < pos(&first.html, &newest[1]).unwrap());
    assert!(pos(&first.html, &newest[20]).is_none());
    assert!(first.html.contains("href=\"/posts?page=2\">Older"));
    let second = get(&st, "/posts?page=2");
    assert!(pos(&second.html, &newest[20]).is_some());
    assert!(second.html.contains("href=\"/posts?page=1\">Newer"));
    assert!(!second.html.contains("Older"));
}

#[test]
fn a_required_field_is_asked_for_again() {
    let (_dir, st) = store();
    let r = post(&st, "/posts", &[("title", "no author"), ("author", ""), ("body", "")]);
    assert_eq!(r.status, 422);
    assert!(r.html.contains("The field “author” is refused"), "{}", r.html);
    // what was typed stays in the form
    assert!(r.html.contains("value=\"no author\""));
    assert!(get(&st, "/posts").html.contains("No posts yet."));
}

#[test]
fn edit_and_a_conflicting_edit() {
    let (dir, st) = store();
    let at = write(&st, "first");
    let was = [("was_title", "first"), ("was_author", "kim"), ("was_body", "line one\nline two")];
    let form = |title: &'static str| {
        let mut f = vec![("title", title), ("author", "kim"), ("body", "line one\nline two")];
        f.extend(was);
        f
    };
    let r = post(&st, &at, &form("second"));
    assert_eq!(r.location.as_deref(), Some(at.as_str()), "{}", r.html);
    assert!(get(&st, &at).html.contains("<h1>second</h1>"));

    // a form opened before that edit still says "first": refused, with the stored values shown
    let r = post(&st, &at, &form("third"));
    assert_eq!(r.status, 409, "{}", r.html);
    assert!(r.html.contains("changed after you opened it"));
    assert!(r.html.contains("name=\"was_title\" value=\"second\""), "the form now carries what is stored");
    assert!(get(&st, &at).html.contains("<h1>second</h1>"));

    // a hand edit of the file is a change like any other
    let key = at.strip_prefix("/posts/").unwrap();
    let path = dir.path().join(format!("posts/{}/{}/{}/{key}.md", &key[0..6], &key[6..8], &key[9..15]));
    let text = std::fs::read_to_string(&path).unwrap().replace("line two", "line 2");
    std::fs::write(&path, text).unwrap();
    let mut f = vec![("title", "fourth"), ("author", "kim"), ("body", "line one\nline two")];
    f.extend([("was_title", "second"), ("was_author", "kim"), ("was_body", "line one\nline two")]);
    assert_eq!(post(&st, &at, &f).status, 409);
}

#[test]
fn delete_and_a_stale_delete() {
    let (_dir, st) = store();
    let at = write(&st, "doomed");
    let stale = [("was_title", "old"), ("was_author", "kim"), ("was_body", "line one\nline two")];
    let r = post(&st, &format!("{at}/delete"), &stale);
    assert_eq!(r.status, 409, "{}", r.html);
    assert!(r.html.contains("Not deleted"));
    let fresh = [("was_title", "doomed"), ("was_author", "kim"), ("was_body", "line one\nline two")];
    let r = post(&st, &format!("{at}/delete"), &fresh);
    assert_eq!(r.location.as_deref(), Some("/posts"), "{}", r.html);
    assert_eq!(get(&st, &at).status, 404);
}

#[test]
fn unknown_addresses() {
    let (_dir, st) = store();
    assert_eq!(get(&st, "/nowhere").status, 404);
    assert_eq!(get(&st, "/posts/20260101-000000-aaaaaa").status, 404);
    assert_eq!(get(&st, "/posts/20260101-000000-AAAAAA").status, 404);
    assert_eq!(get(&st, "/posts/..").status, 404);
    assert_eq!(post(&st, "/posts/../delete", &[]).status, 404);
}

/// The README shows the schema of `index.md` and a post file the engine reads and writes back as it is (§19 E).
#[test]
fn the_readme_shows_what_the_board_does() {
    let doc = include_str!("../README.md");
    let block = |text: &'static str, fence: &str| -> &'static str {
        text.split(fence).nth(1).and_then(|b| b.split("```").next()).unwrap()
    };
    assert_eq!(block(doc, "```mermaid\n"), block(SCHEMA, "```mermaid\n"));
    let schema = flowmark::schema::Schema::from_index(SCHEMA).unwrap();
    let post = schema.entity("post").unwrap();
    let file = block(doc, "```markdown\n");
    let fields = flowmark::record::parse(post, file).unwrap();
    assert_eq!(flowmark::record::emit(post, &fields), file);
    assert!(flowmark::value::validate(&schema, post, &fields).is_empty());
    assert!(flowmark::key::is_timekey("20261208-172527-cgnmz9"));
}

/// Posts written one after another, faster than one a second, list newest first in the order they were written,
/// and every page of the board shows them so; the store checks clean.
#[test]
fn a_burst_of_posts_lists_in_order() {
    let (_dir, st) = store();
    let n = 2500;
    assert_eq!(seed(&st, n).unwrap(), 1);
    let mut titles = Vec::new();
    let mut page = 1;
    loop {
        let r = get(&st, &format!("/posts?page={page}"));
        let html = &r.html;
        titles.extend(html.match_indices(">Post ").map(|(i, _)| {
            let rest = &html[i + 6..];
            rest[..rest.find('<').unwrap()].parse::<usize>().unwrap()
        }));
        if !html.contains(">Older<") {
            break;
        }
        page += 1;
    }
    assert_eq!(page, n.div_ceil(20));
    assert_eq!(titles, (1..=n).rev().collect::<Vec<_>>());
    let report = st.check().unwrap();
    assert!(report.problems.is_empty(), "{:?}", report.problems.first());
    // a second seed goes on from the next number
    assert_eq!(seed(&st, 1).unwrap(), n + 1);
    assert!(get(&st, "/posts").html.contains(&format!(">Post {}<", n + 1)));
}
