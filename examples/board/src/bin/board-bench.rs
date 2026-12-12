//! The board's timings: `board-bench <empty folder> [posts]` (50,000 by default). CI runs it on each platform and
//! shows its table in the job's summary.
//!
//! The posts are written by hand, as files in standard form (`record::emit`) at their template paths, which is how
//! a store grows when people write it, and quicker to set up than one durable write each. Every request then goes
//! through `board::handle` on a store opened for that request on a watch, as the server answers it: the time is the
//! engine's and the page's, without the network.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use flowmark::index::Watch;
use flowmark::{Fields, Store, Value, key, record};

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(root) = args.next().map(PathBuf::from) else {
        eprintln!("usage: board-bench <empty folder> [posts]");
        std::process::exit(2);
    };
    let n: usize = args.next().and_then(|v| v.parse().ok()).unwrap_or(50_000);
    if let Err(e) = run(&root, n) {
        eprintln!("board-bench: {e}");
        std::process::exit(1);
    }
}

/// The median and the slowest of `runs` calls of `f`.
fn time(runs: usize, mut f: impl FnMut()) -> (Duration, Duration) {
    let mut ts: Vec<Duration> = (0..runs)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed()
        })
        .collect();
    ts.sort();
    (ts[runs / 2], ts[runs - 1])
}

/// A finished step on stderr, so that a run's log shows how far it came.
fn step(rows: &[(String, String, String)]) {
    if let Some((label, median, max)) = rows.last() {
        eprintln!("board-bench: {label}: {median} ms (slowest {max})");
    }
}

fn ms(d: Duration) -> String {
    format!("{:.1}", d.as_secs_f64() * 1e3)
}

fn run(root: &Path, n: usize) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(root)?;
    if std::fs::read_dir(root)?.next().is_some() {
        return Err("the folder is not empty".into());
    }
    std::fs::write(root.join("index.md"), board::SCHEMA)?;
    let root = std::fs::canonicalize(root)?;
    let mut rows: Vec<(String, String, String)> = Vec::new();
    let once = |rows: &mut Vec<(String, String, String)>, label: &str, d: Duration| {
        rows.push((label.to_string(), ms(d), String::new()))
    };

    // the store: two boards and their posts, written by hand; a comment and a reply on every 1,000th post
    let t = Instant::now();
    let st = Store::open(&root)?;
    for (k, name) in [("notice", "Notice"), ("free", "Free talk")] {
        let mut f = Fields::new();
        f.insert("name".into(), Value::Str(name.into()));
        st.insert("board", Some(k), f)?;
    }
    let post = st.schema.entity("post").ok_or("no post")?.clone();
    let s = |v: &str| Value::Str(v.into());
    let (authors, tags): ([&str; 4], [&[&str]; 3]) =
        (["kim", "lee", "park", "choi"], [&["rust"], &["markdown"], &["rust", "git"]]);
    let mut last: Option<String> = None;
    let mut commented = Vec::new();
    for i in 1..=n {
        let k = key::new_timekey(SystemTime::now(), last.as_deref())?;
        let mut f = Fields::new();
        f.insert("board".into(), s("free"));
        f.insert("state".into(), s("published"));
        f.insert("title".into(), Value::Str(format!("Post {i}")));
        f.insert("author".into(), s(authors[i % 4]));
        f.insert("tags".into(), Value::List(tags[i % 3].iter().map(|t| s(t)).collect()));
        f.insert("body".into(), Value::Str(format!("Post {i}, written after post {}.", i - 1)));
        let rel = post.file.path_of(&k).ok_or("no path")?;
        let p = root.join(&rel);
        std::fs::create_dir_all(p.parent().ok_or("no folder")?)?;
        std::fs::write(&p, record::emit(&post, &rel, &f))?;
        if i % 1000 == 0 {
            commented.push(k.clone());
        }
        last = Some(k);
    }
    for k in &commented {
        let mut c = Fields::new();
        c.insert("post".into(), s(k));
        c.insert("author".into(), s("kim"));
        c.insert("body".into(), s("A comment."));
        let parent = st.insert("comment", None, c.clone())?;
        c.insert("parent".into(), s(&parent));
        c.insert("body".into(), s("A reply."));
        st.insert("comment", None, c)?;
    }
    once(&mut rows, &format!("set up: {n} posts written by hand"), t.elapsed());
    step(&rows);

    // the index: from nothing (every file read), then from the one saved (each file stat'ed)
    // a filter reads the index (a count without one reads file names alone)
    let free = || vec![("board".to_string(), flowmark::Pred::In(vec![Value::Str("free".into())]))];
    std::fs::remove_dir_all(root.join(".flowmark/index"))?;
    let t = Instant::now();
    Store::open(&root)?.count("post", &free())?;
    once(&mut rows, "index from nothing, no watch", t.elapsed());
    step(&rows);
    let t = Instant::now();
    Store::open(&root)?.count("post", &free())?;
    once(&mut rows, "index from the saved one, no watch", t.elapsed());
    step(&rows);
    let watch = Watch::start(&root)?;
    let open = || Store::open_request(&root, watch.cache.clone()).expect("open");
    let t = Instant::now();
    let warm = open();
    for e in &warm.schema.entities {
        warm.count(&e.name, &[])?;
    }
    warm.count("post", &free())?;
    once(&mut rows, "a watched server's start: every index", t.elapsed());
    step(&rows);

    // pages, as a browser asks for them
    let pages = n.div_ceil(board::PAGE);
    let keys = |n| {
        let r = board::handle(&open(), "GET", "/boards/free", "");
        let html = r.html;
        html.match_indices("<a href=\"/posts/")
            .take(n)
            .map(|(i, _)| html[i + 16..].split('"').next().unwrap_or("").to_string())
            .collect::<Vec<String>>()
    };
    let detail = keys(1).pop().ok_or("no post on the first page")?;
    let gets = [
        ("GET / (boards, counts)", "/".to_string()),
        ("GET a board, page 1", "/boards/free".to_string()),
        ("GET a board, middle page", format!("/boards/free?page={}", pages / 2)),
        ("GET a board, last page", format!("/boards/free?page={pages}")),
        ("GET a board by tag, a middle page", format!("/boards/free?tag=markdown&page={}", pages / 6)),
        ("GET a board by author, a middle page", format!("/boards/free?author=lee&page={}", pages / 8)),
        ("GET a post", format!("/posts/{detail}")),
        ("GET a post's edit form", format!("/posts/{detail}/edit")),
    ];
    for (label, url) in gets {
        let (median, max) = time(20, || {
            let r = board::handle(&open(), "GET", &url, "");
            assert_eq!(r.status, 200, "{url}: {}", r.html);
        });
        rows.push((label.to_string(), ms(median), ms(max)));
        step(&rows);
    }

    // writes, as the forms send them
    let post_form = |title: &str| format!("board=notice&title={title}&author=bench&tags=x&body=b&state=published");
    let mut made = Vec::new();
    let (median, max) = time(20, || {
        let r = board::handle(&open(), "POST", "/posts", &post_form("bench"));
        let to = r.location.expect("a write redirects");
        made.push(to.rsplit('/').next().unwrap_or("").to_string());
    });
    rows.push(("POST a post".into(), ms(median), ms(max)));
    step(&rows);
    let was = "was_board=notice&was_title=bench&was_author=bench&was_tags=x&was_body=b";
    let mut it = made.iter();
    let (median, max) = time(20, || {
        let k = it.next().expect("a post");
        let body = format!("{}&{was}", post_form("bench2").replace("&state=published", ""));
        let r = board::handle(&open(), "POST", &format!("/posts/{k}"), &body);
        assert!(r.location.is_some(), "edit: {}", r.html);
    });
    rows.push(("POST an edit".into(), ms(median), ms(max)));
    step(&rows);
    let mut it = made.iter();
    let (median, max) = time(20, || {
        let k = it.next().expect("a post");
        let r = board::handle(&open(), "POST", &format!("/posts/{k}/state"), "to=hidden&was=published");
        assert!(r.location.is_some(), "state: {}", r.html);
    });
    rows.push(("POST a state change".into(), ms(median), ms(max)));
    step(&rows);
    let mut it = made.iter();
    let mut comments = Vec::new();
    let (median, max) = time(20, || {
        let k = it.next().expect("a post");
        let r = board::handle(&open(), "POST", "/comments", &format!("post={k}&author=bench&body=c"));
        comments.push(r.location.expect("a comment redirects"));
    });
    rows.push(("POST a comment".into(), ms(median), ms(max)));
    step(&rows);
    for loc in &comments {
        let (p, c) = loc.trim_start_matches("/posts/").split_once("#c-").ok_or("comment address")?;
        board::handle(&open(), "POST", &format!("/comments/{c}/delete"), &format!("post={p}"));
    }
    let mut it = made.iter();
    let (median, max) = time(20, || {
        let k = it.next().expect("a post");
        let body = was.replace("was_title=bench", "was_title=bench2");
        let r = board::handle(&open(), "POST", &format!("/posts/{k}/delete"), &body);
        assert!(r.location.is_some(), "delete: {}", r.html);
    });
    rows.push(("POST a delete".into(), ms(median), ms(max)));
    step(&rows);

    // a file changed by hand, then the next request: it counts at once
    let mut i = 0;
    let (median, max) = time(20, || {
        i += 1;
        let k = key::new_timekey(SystemTime::now(), None).expect("key");
        let mut f = Fields::new();
        for (name, v) in [("board", "notice"), ("state", "draft"), ("author", "hand"), ("title", "by hand")] {
            f.insert(name.into(), s(v));
        }
        let rel = post.file.path_of(&k).expect("path");
        let p = root.join(&rel);
        std::fs::create_dir_all(p.parent().expect("folder")).expect("folder");
        std::fs::write(&p, record::emit(&post, &rel, &f)).expect("write");
        let st = open();
        assert_eq!(st.count("post", &[("author".into(), flowmark::Pred::In(vec![s("hand")]))]).expect("count"), i);
    });
    rows.push(("a post written by hand, counted by the next request".into(), ms(median), ms(max)));
    step(&rows);

    let (median, _) = time(1, || {
        board::handle(&open(), "GET", "/check", "");
    });
    rows.push((
        format!("GET /check (reads every file of {} records)", n + 2 * commented.len() + 2),
        ms(median),
        String::new(),
    ));
    step(&rows);

    println!("### board-bench: {n} posts, {} {}\n", std::env::consts::OS, std::env::consts::ARCH);
    println!("| | median ms | slowest ms |\n|---|---:|---:|");
    for (label, median, max) in rows {
        println!("| {label} | {median} | {max} |");
    }
    Ok(())
}
