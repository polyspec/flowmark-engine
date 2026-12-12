//! The board's pages, called directly on a store in a temporary folder: every engine feature the board shows, each
//! with what it accepts and what it refuses.

use std::path::Path;

use board::{PAGE, Response, SCHEMA, handle, seed};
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

fn board(st: &Store, key: &str, name: &str) {
    let r = post(st, "/boards", &[("key", key), ("name", name), ("about", "")]);
    assert_eq!(r.status, 303, "{}", r.html);
}

/// Write a post and return its key.
fn write(st: &Store, board: &str, title: &str, state: &str, body: &str) -> String {
    let form = [
        ("board", board),
        ("title", title),
        ("author", "kim"),
        ("tags", "rust, git"),
        ("body", body),
        ("state", state),
    ];
    let r = post(st, "/posts", &form);
    assert_eq!(r.status, 303, "{}", r.html);
    r.location.unwrap().strip_prefix("/posts/").unwrap().to_string()
}

fn file(root: &Path, dir: &str, key: &str) -> String {
    std::fs::read_to_string(root.join(format!("{dir}/{}/{}/{}/{key}.md", &key[0..6], &key[6..8], &key[9..15]))).unwrap()
}

/// The titles a page lists, in its order.
fn titles(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (i, _) in html.match_indices("<td><a href=\"/posts/") {
        let rest = &html[i..];
        let start = rest.find("\">").unwrap() + 2;
        out.push(rest[start..start + rest[start..].find('<').unwrap()].to_string());
    }
    out
}

fn was(title: &str, body: &str) -> Vec<(&'static str, String)> {
    vec![
        ("was_board", "free".into()),
        ("was_title", title.into()),
        ("was_author", "kim".into()),
        ("was_tags", "rust, git".into()),
        ("was_body", body.into()),
    ]
}

fn pairs<'a>(v: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    v.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

#[test]
fn boards_have_their_own_keys_names_and_order() {
    let (dir, st) = store();
    board(&st, "notice", "Notice");
    board(&st, "free", "Free talk");
    let home = get(&st, "/").html;
    assert!(home.find("Notice").unwrap() < home.find("Free talk").unwrap(), "in the order they were made");
    // a name no two boards share (UK), and a key of the user's that is a file name
    let r = post(&st, "/boards", &[("key", "other"), ("name", "Notice"), ("about", "")]);
    assert_eq!(r.status, 422);
    assert!(r.html.contains("Another record already has this name."), "{}", r.html);
    for (key, why) in [
        ("free", "Another record already has this key."),
        ("a b", "The key is refused: key_syntax."),
        ("con", "The key is refused: key_reserved."),
    ] {
        let r = post(&st, "/boards", &[("key", key), ("name", "x"), ("about", "")]);
        assert!(r.html.contains(why), "{key}: {}", r.html);
    }
    // moving a board changes its own rank and no other file
    let notice = std::fs::read_to_string(dir.path().join("boards/notice.md")).unwrap();
    let r = post(&st, "/boards/free/move", &[("dir", "up")]);
    assert_eq!(r.location.as_deref(), Some("/"));
    let home = get(&st, "/").html;
    assert!(home.find("Free talk").unwrap() < home.find("Notice").unwrap());
    assert_eq!(std::fs::read_to_string(dir.path().join("boards/notice.md")).unwrap(), notice);
    post(&st, "/boards/free/move", &[("dir", "down")]);
    let home = get(&st, "/").html;
    assert!(home.find("Notice").unwrap() < home.find("Free talk").unwrap());
    // a board with a post is not deleted; an empty one is
    write(&st, "free", "hello", "published", "hi");
    let r = post(&st, "/boards/free/delete", &[]);
    assert_eq!(r.status, 409);
    assert!(r.html.contains("Not deleted: 1 post point at it."), "{}", r.html);
    assert_eq!(post(&st, "/boards/notice/delete", &[]).location.as_deref(), Some("/"));
    assert!(!get(&st, "/").html.contains("Notice"));
}

#[test]
fn a_post_is_a_markdown_file() {
    let (dir, st) = store();
    board(&st, "free", "Free talk");
    let key = write(&st, "free", "<b>hello</b> & bye", "published", "line one\r\nline two");
    assert!(flowmark::key::is_timekey(&key) && key.len() == 27, "a timekey to the microsecond: {key}");
    assert_eq!(
        file(dir.path(), "posts", &key),
        "---\nstate: published\nauthor: kim\ntags: [rust, git]\n---\n\n# <b>hello</b> & bye\n\nline one\nline two\n\n## Links\n\n- board: [free](../../../../boards/free.md)\n"
    );
    let r = get(&st, &format!("/posts/{key}"));
    assert!(
        r.html.contains("<h1>&lt;b&gt;hello&lt;/b&gt; &amp; bye <span class=\"state\">published</span></h1>"),
        "{}",
        r.html
    );
    assert!(r.html.contains("line one\nline two"));
    // the time shown is the key's
    let at =
        format!("{}-{}-{} {}:{}:{} UTC", &key[0..4], &key[4..6], &key[6..8], &key[9..11], &key[11..13], &key[13..15]);
    assert!(r.html.contains(&at));
}

#[test]
fn states_move_along_the_diagram() {
    let (_dir, st) = store();
    board(&st, "free", "Free talk");
    // a published post needs a body (the invariant); a draft does not
    let form =
        [("board", "free"), ("title", "t"), ("author", "kim"), ("tags", ""), ("body", ""), ("state", "published")];
    let r = post(&st, "/posts", &form);
    assert_eq!(r.status, 422);
    assert!(r.html.contains("A published post needs its body"), "{}", r.html);
    assert!(r.html.contains("value=\"published\" checked"), "what was chosen stays");
    let key = write(&st, "free", "draft one", "draft", "");
    let url = format!("/posts/{key}");
    // the moves `next` offers: publishing needs the body the draft lacks
    let page = get(&st, &url).html;
    assert!(page.contains("<button disabled>publish</button> <span class=\"meta\">needs body</span>"), "{page}");
    // a move the diagram does not have is refused, with the ones it has
    let r = post(&st, &format!("{url}/state"), &[("to", "hidden"), ("was", "draft")]);
    assert!(
        r.html.contains("A post cannot go from draft to hidden; from draft it can go to: published."),
        "{}",
        r.html
    );
    // give it a body, then publish, hide and show it again
    let mut form = vec![
        ("board", "free"),
        ("title", "draft one"),
        ("author", "kim"),
        ("tags", "rust, git"),
        ("body", "now with a body"),
    ];
    let w = was("draft one", "");
    form.extend(pairs(&w));
    assert_eq!(post(&st, &url, &form).status, 303);
    assert!(get(&st, &url).html.contains("name=\"to\" value=\"published\""));
    for (to, was) in [("published", "draft"), ("hidden", "published"), ("published", "hidden"), ("hidden", "published")]
    {
        let r = post(&st, &format!("{url}/state"), &[("to", to), ("was", was)]);
        assert_eq!(r.status, 303, "{was} -> {to}: {}", r.html);
    }
    // the same move sent again (a retry) changes nothing and succeeds; a move from a state the post has left is
    // a conflict
    let r = post(&st, &format!("{url}/state"), &[("to", "hidden"), ("was", "published")]);
    assert_eq!(r.status, 303, "{}", r.html);
    let r = post(&st, &format!("{url}/state"), &[("to", "published"), ("was", "draft")]);
    assert!(r.html.contains("This was changed after you opened it"), "{}", r.html);
    // each tab lists its state
    let b = get(&st, "/boards/free").html;
    assert!(b.contains("<b>published (0)</b>") && b.contains("hidden (1)") && b.contains("draft (0)"), "{b}");
    assert_eq!(titles(&get(&st, "/boards/free?state=hidden").html), ["draft one"]);
}

#[test]
fn newest_first_by_numbered_pages() {
    let (_dir, st) = store();
    let n = 45;
    assert_eq!(seed(&st, n).unwrap(), 1);
    let posts = |r: std::ops::RangeInclusive<usize>| r.rev().map(|i| format!("Post {i}")).collect::<Vec<_>>();
    let first = get(&st, "/boards/free").html;
    assert!(first.contains("45 posts, page 1 of 3"), "{first}");
    assert_eq!(titles(&first), posts(26..=45));
    assert!(first.contains("<b>1</b>") && first.contains("href=\"/boards/free?page=3\">Last »"));
    let last = get(&st, "/boards/free?page=3").html;
    assert_eq!(titles(&last), posts(1..=5));
    assert!(last.contains("<b>3</b>") && last.contains("href=\"/boards/free\">« First") && !last.contains("Older"));
    // a page past the last shows the last
    assert_eq!(titles(&get(&st, "/boards/free?page=999").html), titles(&last));
    // filters: a tag (a list field holds it) and an author, with their counts
    let rust = get(&st, "/boards/free?tag=rust").html;
    let want = (1..=n).filter(|i| i % 3 != 1).count();
    assert!(rust.contains(&format!("{want} posts")), "{rust}");
    assert!(titles(&rust).iter().all(|t| t.trim_start_matches("Post ").parse::<usize>().unwrap() % 3 != 1));
    let lee = get(&st, "/boards/free?author=lee").html;
    let want: Vec<String> = (1..=n).rev().filter(|i| i % 4 == 1).map(|i| format!("Post {i}")).collect();
    assert_eq!(titles(&lee), want);
    assert!(get(&st, "/").html.contains("<td>45</td>"), "the home page counts a board's published posts");
    assert_eq!(PAGE, 20);
}

#[test]
fn comments_and_replies() {
    let (_dir, st) = store();
    board(&st, "free", "Free talk");
    let key = write(&st, "free", "a post", "published", "body");
    let url = format!("/posts/{key}");
    let comment = |parent: &str, author: &str, body: &str| {
        let r = post(&st, "/comments", &[("post", &key), ("parent", parent), ("author", author), ("body", body)]);
        assert_eq!(r.status, 303, "{}", r.html);
        r.location.unwrap().split("#c-").nth(1).unwrap().to_string()
    };
    let first = comment("", "lee", "first comment");
    let reply = comment(&first, "kim", "a reply");
    comment(&reply, "lee", "a reply to the reply");
    comment("", "park", "second comment");
    // each reply is under the comment it answers, in the order they were written
    let page = get(&st, &url).html;
    let at = |s: &str| page.find(s).unwrap_or_else(|| panic!("{s}: {page}"));
    assert!(at("first comment") < at("a reply<"));
    assert!(at("a reply<") < at("a reply to the reply"));
    assert!(at("a reply to the reply") < at("second comment"));
    assert!(page.contains("Comments (4)"));
    let nested = &page[at("first comment")..at("second comment")];
    assert_eq!(nested.matches("<ul class=\"comments\">").count(), 2, "two levels under the first comment");
    assert!(get(&st, "/boards/free").html.contains("[4]"), "the list shows the comment count");
    // a reply to a comment that is not there is refused; so is an empty comment
    let gone = "20260101-000000.000000-aaaa";
    let r = post(&st, "/comments", &[("post", &key), ("parent", gone), ("author", "x"), ("body", "y")]);
    assert!(r.html.contains(&format!("There is no parent “{gone}”.")), "{}", r.html);
    let r = post(&st, "/comments", &[("post", &key), ("author", "x"), ("body", "")]);
    assert!(r.html.contains("The body is required."), "{}", r.html);
    // a comment with a reply, and a post with comments, are not deleted
    let r = post(&st, &format!("/comments/{first}/delete"), &[("post", &key)]);
    assert!(r.html.contains("Not deleted: 1 comment point at it."), "{}", r.html);
    let w = was("a post", "body");
    let r = post(&st, &format!("{url}/delete"), &pairs(&w));
    assert!(r.html.contains("Not deleted: 4 comments point at it."), "{}", r.html);
}

#[test]
fn edits_and_deletes_check_what_was_shown() {
    let (dir, st) = store();
    board(&st, "free", "Free talk");
    let key = write(&st, "free", "first", "published", "line one\nline two");
    let url = format!("/posts/{key}");
    let edit = |title: &str, was: &[(&'static str, String)]| {
        let mut f = vec![
            ("board", "free"),
            ("title", title),
            ("author", "kim"),
            ("tags", "rust, git"),
            ("body", "line one\nline two"),
        ];
        f.extend(pairs(was));
        post(&st, &url, &f)
    };
    assert_eq!(edit("second", &was("first", "line one\nline two")).status, 303);
    // a form opened before that edit is refused, and now carries what is stored
    let r = edit("third", &was("first", "line one\nline two"));
    assert_eq!(r.status, 409, "{}", r.html);
    assert!(r.html.contains("name=\"was_title\" value=\"second\""));
    // a hand edit of the file is a change like any other
    let path = dir.path().join(format!("posts/{}/{}/{}/{key}.md", &key[0..6], &key[6..8], &key[9..15]));
    let text = std::fs::read_to_string(&path).unwrap().replace("line two", "line 2");
    std::fs::write(&path, text).unwrap();
    let stale = was("second", "line one\nline two");
    assert_eq!(edit("fourth", &stale).status, 409);
    assert_eq!(post(&st, &format!("{url}/delete"), &pairs(&stale)).status, 409);
    let fresh = was("second", "line one\nline 2");
    let r = post(&st, &format!("{url}/delete"), &pairs(&fresh));
    assert_eq!(r.location.as_deref(), Some("/boards/free"), "{}", r.html);
    assert_eq!(get(&st, &url).status, 404);
}

#[test]
fn deletes_ask_first() {
    let (_dir, st) = store();
    board(&st, "free", "Free talk");
    let key = write(&st, "free", "p", "published", "b");
    post(&st, "/comments", &[("post", &key), ("author", "a"), ("body", "c")]);
    assert!(get(&st, "/").html.contains("onsubmit=\"return confirm(&#39;Delete this board?&#39;)\""));
    let page = get(&st, &format!("/posts/{key}")).html;
    assert!(page.contains("confirm(&#39;Delete this post?&#39;)"));
    assert!(page.contains("confirm(&#39;Delete this comment?&#39;)"));
}

#[test]
fn check_reports_the_store() {
    let (dir, st) = store();
    seed(&st, 3).unwrap();
    let html = get(&st, "/check").html;
    assert!(html.contains("<p>No problems.</p>"), "{html}");
    // the git comparison is said in words, never as a code
    assert!(html.contains("the store is not in a git work tree") && !html.contains("not_git"), "{html}");
    std::fs::write(dir.path().join("boards/broken.md"), "---\nnope\n---\n").unwrap();
    let html = get(&st, "/check").html;
    assert!(html.contains("<td>malformed</td><td>boards/broken.md</td>"), "{html}");
}

/// Posts written one after another, many in a second, list newest first in the order they were written on every
/// page; the store checks clean; a second seed goes on from the next number.
#[test]
fn a_burst_of_posts_lists_in_order() {
    let (_dir, st) = store();
    let n = 1200;
    assert_eq!(seed(&st, n).unwrap(), 1);
    let mut seen = Vec::new();
    for page in 1..=n.div_ceil(PAGE) {
        seen.extend(titles(&get(&st, &format!("/boards/free?page={page}")).html));
    }
    assert_eq!(seen, (1..=n).rev().map(|i| format!("Post {i}")).collect::<Vec<_>>());
    let report = st.check().unwrap();
    assert!(report.problems.is_empty(), "{:?}", report.problems.first());
    assert_eq!(report.records, 2 + n + 2, "two boards, the posts, a comment and its reply on post 1000");
    assert_eq!(seed(&st, 1).unwrap(), n + 1);
    assert_eq!(titles(&get(&st, "/boards/free").html)[0], format!("Post {}", n + 1));
}

#[test]
fn unknown_addresses() {
    let (_dir, st) = store();
    assert_eq!(get(&st, "/nowhere").status, 404);
    assert_eq!(get(&st, "/boards/none").status, 404);
    assert_eq!(get(&st, "/posts/20260101-000000.000000-aaaa").status, 404);
    assert_eq!(get(&st, "/posts/20260101-000000-AAAAAA").status, 404);
    assert_eq!(get(&st, "/posts/..").status, 404);
    assert_eq!(post(&st, "/posts/../delete", &[]).status, 404);
}

/// The README shows the schema of `index.md` and a post file the engine reads and writes back as it is (§19 E).
#[test]
fn the_readme_shows_what_the_board_does() {
    let blocks = |text: &'static str, fence: &str| -> Vec<&'static str> {
        text.split(fence).skip(1).map(|b| b.split("```").next().unwrap()).collect()
    };
    let doc = include_str!("../README.md");
    assert_eq!(blocks(doc, "```mermaid\n"), blocks(SCHEMA, "```mermaid\n"));
    let schema = flowmark::schema::Schema::from_index(SCHEMA).unwrap();
    let post = schema.entity("post").unwrap();
    let file = blocks(doc, "```markdown\n")[0];
    let fields = flowmark::record::parse(post, file).unwrap();
    let path = post.file.path_of("20261209-031522.481920-k3f9").unwrap();
    assert!(doc.contains(&format!("`{path}`")), "the README names the post's path");
    assert_eq!(flowmark::record::emit(post, &path, &fields), file);
    assert!(flowmark::value::validate(&schema, post, &fields).is_empty());
}

/// A notice's comments are placed beside the notice's file, `posts/…/{post}/comments/`; the other posts' comments are kept
/// apart and link to their post. Both are declared in the schema.
#[test]
fn a_notices_comments_are_under_the_notice() {
    let (dir, st) = store();
    board(&st, "notice", "Notice");
    board(&st, "free", "Free");
    let n = write(&st, "notice", "House rules", "published", "Be kind.");
    let p = write(&st, "free", "Hello", "published", "Hi.");
    let r = post(&st, "/comments", &[("post", &n), ("author", "lee"), ("body", "Noted.")]);
    assert_eq!(r.status, 303, "{}", r.html);
    let c = r.location.as_deref().unwrap().rsplit("#c-").next().unwrap().to_string();
    let r = post(&st, "/comments", &[("post", &n), ("parent", &c), ("author", "kim"), ("body", "Thanks.")]);
    assert_eq!(r.status, 303, "{}", r.html);
    post(&st, "/comments", &[("post", &p), ("author", "lee"), ("body", "Hello too.")]);
    // the notice's comments: in its folder, the notice not written again; the reply links its parent beside it
    // beside the notice's file: posts/…/{n}.md and posts/…/{n}/comments/
    let place = format!("posts/{}/{}/{}/{n}", &n[0..6], &n[6..8], &n[9..15]);
    assert!(dir.path().join(format!("{place}.md")).is_file());
    let under = dir.path().join(format!("{place}/comments"));
    let mut names: Vec<String> =
        std::fs::read_dir(&under).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names.len(), 2, "{names:?}");
    assert_eq!(std::fs::read_to_string(under.join(format!("{c}.md"))).unwrap(), "---\nauthor: lee\n---\n\nNoted.\n");
    // the free post's comment is apart, as before
    assert_eq!(st.count("comment", &[]).unwrap(), 1);
    assert_eq!(st.count("notice_comment", &[]).unwrap(), 2);
    // the notice's page shows both, the reply under its comment
    let html = get(&st, &format!("/posts/{n}")).html;
    assert!(html.contains("Comments (2)") && html.contains("Noted.") && html.contains("Thanks."), "{html}");
    // a notice with comments cannot be deleted
    let r = post(&st, &format!("/posts/{n}/delete"), &[]);
    assert_ne!(r.status, 303);
    assert!(st.get("post", &n).is_ok());
    // deleting the comments, the reply first
    let reply = names.iter().map(|x| x.trim_end_matches(".md")).find(|k| *k != c).unwrap().to_string();
    for k in [&reply, &c] {
        let r = post(&st, &format!("/comments/{k}/delete"), &[("post", &n)]);
        assert_eq!(r.status, 303, "{}", r.html);
    }
    assert_eq!(st.count("notice_comment", &[]).unwrap(), 0);
}
