//! A bulletin board on a flowmark store: the pages and the form handling, apart from the HTTP server so that the
//! tests call them directly.
//!
//! | Route | What |
//! |---|---|
//! | `GET /` | redirect to `/posts` |
//! | `GET /posts?page=n` | the posts, newest first, 20 a page |
//! | `GET /posts/new` | the form for a new post |
//! | `POST /posts` | insert a post |
//! | `GET /posts/<key>` | one post |
//! | `GET /posts/<key>/edit` | the form to edit it |
//! | `POST /posts/<key>` | update it |
//! | `POST /posts/<key>/delete` | delete it |
//!
//! An edit and a delete send back the values the form showed as `expected`, so a post changed in between (by
//! another browser, or by hand in its file) is refused as a conflict instead of being overwritten.

use flowmark::{Error, Fields, Patch, Query, Store, Value};

/// The schema the board needs, written into a new store.
pub const SCHEMA: &str = include_str!("../index.md");

const PAGE: usize = 20;
const FIELDS: [&str; 3] = ["title", "author", "body"];

#[derive(Debug, PartialEq)]
pub struct Response {
    pub status: u16,
    /// Where a redirect (303) goes.
    pub location: Option<String>,
    pub html: String,
}

fn redirect(to: String) -> Response {
    Response { status: 303, location: Some(to), html: String::new() }
}

fn page(status: u16, title: &str, body: String) -> Response {
    let html = format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>{} · board</title>\n\
         <style>body{{font:16px/1.5 system-ui,sans-serif;max-width:46rem;margin:2rem auto;padding:0 1rem}}\
         table{{width:100%;border-collapse:collapse}}td,th{{padding:.4rem;border-bottom:1px solid #ddd;text-align:left}}\
         input,textarea{{width:100%;box-sizing:border-box;font:inherit}}textarea{{height:14rem}}\
         .body{{white-space:pre-wrap}}.error{{background:#fee;border:1px solid #c66;padding:.6rem}}\
         .meta{{color:#666}}form.inline{{display:inline}}</style>\n</head>\n<body>\n\
         <p><a href=\"/posts\">board</a></p>\n{}</body>\n</html>\n",
        esc(title),
        body
    );
    Response { status, location: None, html }
}

/// Text made safe for HTML text and attribute values.
pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// `YYYYMMDD-HHMMSS-…` as `YYYY-MM-DD HH:MM UTC`: the time a post was written is its key's.
fn written(key: &str) -> String {
    let b = key.as_bytes();
    if b.len() < 15 {
        return key.to_string();
    }
    format!("{}-{}-{} {}:{} UTC", &key[0..4], &key[4..6], &key[6..8], &key[9..11], &key[11..13])
}

fn text<'a>(f: &'a Fields, name: &str) -> &'a str {
    match f.get(name) {
        Some(Value::Str(s)) => s,
        _ => "",
    }
}

/// A form's fields, with the line ends of a textarea made `\n` and the outer blank lines of each value removed.
fn form(body: &str) -> Vec<(String, String)> {
    form_urlencoded::parse(body.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.replace("\r\n", "\n").trim_matches(['\n', ' ']).to_string()))
        .collect()
}

fn value<'a>(form: &'a [(String, String)], name: &str) -> &'a str {
    form.iter().find(|(k, _)| k == name).map_or("", |(_, v)| v)
}

/// A field from a form: empty is no value.
fn field(v: &str) -> Option<Value> {
    (!v.is_empty()).then(|| Value::Str(v.to_string()))
}

/// What a refused write means to the person who sent the form.
fn explain(e: &Error) -> String {
    match e {
        Error::Invalid { field, rule, .. } => format!("The field “{field}” is refused: {rule}."),
        Error::Conflict { field, .. } => format!(
            "This post was changed after you opened it (“{field}” differs). The form now holds the stored values \
             underneath your text: send it again to keep yours."
        ),
        e => format!("The store refused the write: {}", e.to_json()),
    }
}

fn failure(e: &Error) -> Response {
    let status = match e {
        // a key of the wrong form in the address names no post either
        Error::NotFound { .. } => 404,
        Error::Invalid { field, .. } if field == "id" => 404,
        _ => 500,
    };
    page(status, "error", format!("<h1>Error</h1>\n<p class=\"error\">{}</p>\n", esc(&explain(e))))
}

/// The form for a new post or an edit: `values` are shown, `was` (the stored values) go back as `expected`.
fn editor(action: &str, values: [&str; 3], was: Option<[&str; 3]>, error: Option<String>) -> String {
    let mut h = String::new();
    if let Some(e) = error {
        h += &format!("<p class=\"error\">{}</p>\n", esc(&e));
    }
    h += &format!("<form method=\"post\" action=\"{}\">\n", esc(action));
    if let Some(was) = was {
        for (name, v) in FIELDS.iter().zip(was) {
            h += &format!("<input type=\"hidden\" name=\"was_{name}\" value=\"{}\">\n", esc(v));
        }
    }
    h += &format!(
        "<p><label>Title<br><input name=\"title\" value=\"{}\" required></label></p>\n\
         <p><label>Author<br><input name=\"author\" value=\"{}\" required></label></p>\n\
         <p><label>Body<br><textarea name=\"body\">{}</textarea></label></p>\n\
         <p><button>Save</button></p>\n</form>\n",
        esc(values[0]),
        esc(values[1]),
        esc(values[2])
    );
    h
}

fn list(st: &Store, query: &str) -> Response {
    let n: usize = form(query).iter().find(|(k, _)| k == "page").and_then(|(_, v)| v.parse().ok()).unwrap_or(1).max(1);
    let q = Query { order: Some(("id".into(), true)), offset: (n - 1) * PAGE, limit: PAGE, ..Default::default() };
    let p = match st.list("post", &q) {
        Ok(p) => p,
        Err(e) => return failure(&e),
    };
    let mut h = String::from("<h1>Posts</h1>\n<p><a href=\"/posts/new\">Write a post</a></p>\n");
    if p.items.is_empty() {
        h += "<p>No posts yet.</p>\n";
    } else {
        h += "<table>\n<tr><th>Title</th><th>Author</th><th>Written</th></tr>\n";
        for item in &p.items {
            let k = esc(&item.key);
            match &item.record {
                Ok(f) => {
                    h += &format!(
                        "<tr><td><a href=\"/posts/{k}\">{}</a></td><td>{}</td><td>{}</td></tr>\n",
                        esc(text(f, "title")),
                        esc(text(f, "author")),
                        esc(&written(&item.key))
                    )
                }
                // a file that does not read keeps its place in the list (design §8)
                Err(e) => h += &format!("<tr><td colspan=\"3\">{k}: unreadable ({})</td></tr>\n", esc(e.code())),
            }
        }
        h += "</table>\n";
    }
    h += "<p>";
    if n > 1 {
        h += &format!("<a href=\"/posts?page={}\">Newer</a> ", n - 1);
    }
    if p.has_more {
        h += &format!("<a href=\"/posts?page={}\">Older</a>", n + 1);
    }
    h += "</p>\n";
    page(200, "Posts", h)
}

fn show(st: &Store, key: &str, error: Option<String>) -> Response {
    let r = match st.get("post", key) {
        Ok(r) => r,
        Err(e) => return failure(&e),
    };
    let f = &r.fields;
    let k = esc(key);
    let mut h = String::new();
    if let Some(e) = error {
        h += &format!("<p class=\"error\">{}</p>\n", esc(&e));
    }
    h += &format!(
        "<h1>{}</h1>\n<p class=\"meta\">{} · {}</p>\n<div class=\"body\">{}</div>\n<p><a href=\"/posts/{k}/edit\">Edit</a></p>\n\
         <form class=\"inline\" method=\"post\" action=\"/posts/{k}/delete\" onsubmit=\"return confirm(&#39;Delete this post?&#39;)\">\n",
        esc(text(f, "title")),
        esc(text(f, "author")),
        esc(&written(key)),
        esc(text(f, "body"))
    );
    for name in FIELDS {
        h += &format!("<input type=\"hidden\" name=\"was_{name}\" value=\"{}\">\n", esc(text(f, name)));
    }
    h += "<button>Delete</button>\n</form>\n";
    page(200, text(f, "title"), h)
}

fn edit(st: &Store, key: &str) -> Response {
    match st.get("post", key) {
        Ok(r) => {
            let v = FIELDS.map(|n| text(&r.fields, n));
            page(200, "Edit", format!("<h1>Edit</h1>\n{}", editor(&format!("/posts/{key}"), v, Some(v), None)))
        }
        Err(e) => failure(&e),
    }
}

fn create(st: &Store, body: &str) -> Response {
    let fm = form(body);
    let fields: Fields = FIELDS.iter().filter_map(|n| field(value(&fm, n)).map(|v| (n.to_string(), v))).collect();
    match st.insert("post", None, fields) {
        Ok(key) => redirect(format!("/posts/{key}")),
        Err(e @ Error::Invalid { .. }) => {
            let v = FIELDS.map(|n| value(&fm, n));
            page(
                422,
                "Write a post",
                format!("<h1>Write a post</h1>\n{}", editor("/posts", v, None, Some(explain(&e)))),
            )
        }
        Err(e) => failure(&e),
    }
}

/// The fields the form changed, and as `expected` every value the form showed.
fn change(fm: &[(String, String)]) -> (Patch, Patch) {
    let mut patch = Patch::new();
    let mut expected = Patch::new();
    for n in FIELDS {
        let (now, was) = (value(fm, n), value(fm, &format!("was_{n}")));
        if now != was {
            patch.insert(n.to_string(), field(now));
        }
        expected.insert(n.to_string(), field(was));
    }
    (patch, expected)
}

fn update(st: &Store, key: &str, body: &str) -> Response {
    let fm = form(body);
    let (patch, expected) = change(&fm);
    if patch.is_empty() {
        return redirect(format!("/posts/{key}"));
    }
    match st.update("post", key, &patch, &expected) {
        Ok(_) => redirect(format!("/posts/{key}")),
        Err(e @ (Error::Invalid { .. } | Error::Conflict { .. })) => {
            let mine = FIELDS.map(|n| value(&fm, n));
            // after a conflict the form carries the stored values as what was read, so sending it again is a
            // decision taken with them in view
            let stored = match (&e, st.get("post", key)) {
                (Error::Conflict { .. }, Ok(r)) => Some(r.fields),
                (Error::Conflict { .. }, Err(e)) => return failure(&e),
                _ => None,
            };
            let was = match &stored {
                Some(f) => FIELDS.map(|n| text(f, n)),
                None => FIELDS.map(|n| value(&fm, &format!("was_{n}"))),
            };
            let mut h = String::from("<h1>Edit</h1>\n");
            h += &editor(&format!("/posts/{key}"), mine, Some(was), Some(explain(&e)));
            if let Some(f) = &stored {
                h += &format!(
                    "<h2>Stored now</h2>\n<p><b>{}</b> · {}</p>\n<div class=\"body\">{}</div>\n",
                    esc(text(f, "title")),
                    esc(text(f, "author")),
                    esc(text(f, "body"))
                );
            }
            page(if stored.is_some() { 409 } else { 422 }, "Edit", h)
        }
        Err(e) => failure(&e),
    }
}

fn delete(st: &Store, key: &str, body: &str) -> Response {
    let (_, expected) = change(&form(body));
    match st.delete("post", key, &expected) {
        Ok(()) => redirect("/posts".into()),
        Err(e @ Error::Conflict { .. }) => {
            let mut r = show(st, key, Some(format!("Not deleted: {}", explain(&e))));
            r.status = 409;
            r
        }
        Err(e) => failure(&e),
    }
}

/// Write `n` posts one after another through the engine, titled `Post 1` to `Post n` from the next number on, so
/// that the list can be checked: newest first, it reads `Post n` down to `Post 1`. Returns the first number written.
pub fn seed(st: &Store, n: usize) -> flowmark::Result<usize> {
    let from = st.list("post", &Query { limit: usize::MAX, ..Default::default() })?.items.len() + 1;
    for i in from..from + n {
        let mut f = Fields::new();
        f.insert("title".into(), Value::Str(format!("Post {i}")));
        f.insert("author".into(), Value::Str("seed".into()));
        f.insert("body".into(), Value::Str(format!("Post {i}, written after post {}.", i - 1)));
        st.insert("post", None, f)?;
    }
    Ok(from)
}

/// One request: its method, its URL (path and query) and its form body.
pub fn handle(st: &Store, method: &str, url: &str, body: &str) -> Response {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    match (method, parts.as_slice()) {
        ("GET", [""]) => redirect("/posts".into()),
        ("GET", ["posts"]) => list(st, query),
        ("GET", ["posts", "new"]) => {
            page(200, "Write a post", format!("<h1>Write a post</h1>\n{}", editor("/posts", ["", "", ""], None, None)))
        }
        ("POST", ["posts"]) => create(st, body),
        ("GET", ["posts", key]) => show(st, key, None),
        ("GET", ["posts", key, "edit"]) => edit(st, key),
        ("POST", ["posts", key]) => update(st, key, body),
        ("POST", ["posts", key, "delete"]) => delete(st, key, body),
        _ => page(404, "Not found", "<h1>Not found</h1>\n".into()),
    }
}
