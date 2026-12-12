//! A bulletin board on a flowmark store, written to show what the engine does: the pages and the form handling,
//! apart from the HTTP server so that the tests call them directly.
//!
//! | Route | What | Engine |
//! |---|---|---|
//! | `GET /` | the boards in their order, with their post counts | `list` by `rank`, `count` |
//! | `GET /boards/new`, `POST /boards` | a board with a key and a name of its own | user key, `UK` |
//! | `POST /boards/<id>/move` | move a board up or down | `rank_between`, `update` |
//! | `POST /boards/<id>/delete` | delete a board without posts | restrict |
//! | `GET /boards/<id>?state=&tag=&author=&page=` | a board's posts, newest first, by page | `list`, `count`, filters |
//! | `GET /posts/new`, `POST /posts` | write a post as a draft or published | timekey, start states, invariant |
//! | `GET /posts/<key>` | a post, its moves and its comments with their replies | `get`, `next`, references |
//! | `GET /posts/<key>/edit`, `POST /posts/<key>` | edit it | `update` with `expected` |
//! | `POST /posts/<key>/state` | publish, hide, show again | transitions |
//! | `POST /posts/<key>/delete` | delete a post without comments | restrict, `expected` |
//! | `POST /comments`, `POST /comments/<key>/delete` | comment, reply, delete | references, restrict |
//! | `GET /check` | every problem of the store | `check` |

use std::collections::BTreeMap;

use flowmark::check::Head;
use flowmark::key::rank_between;
use flowmark::{Error, Fields, Patch, Pred, Query, Store, Value};

/// The schema the board needs, written into a new store.
pub const SCHEMA: &str = include_str!("../index.md");

pub const PAGE: usize = 20;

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
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>{} · board</title>\n<style>\n\
         body{{font:16px/1.5 system-ui,sans-serif;max-width:50rem;margin:2rem auto;padding:0 1rem;color:#222}}\n\
         a{{color:#1a5fb4}}table{{width:100%;border-collapse:collapse}}\n\
         td,th{{padding:.35rem .4rem;border-bottom:1px solid #e3e3e3;text-align:left;vertical-align:top}}\n\
         input,textarea,select{{width:100%;box-sizing:border-box;font:inherit;padding:.3rem}}textarea{{height:10rem}}\n\
         input[type=radio],input[type=number]{{width:auto}}\n\
         .body{{white-space:pre-wrap}}.error{{background:#fee;border:1px solid #c66;padding:.6rem}}\n\
         .meta{{color:#666;font-size:.9rem}}.tag{{background:#eef;padding:0 .4rem;border-radius:.3rem;margin-right:.2rem}}\n\
         .state{{border:1px solid #999;padding:0 .4rem;border-radius:.3rem;font-size:.85rem}}\n\
         form.inline{{display:inline}}nav.pages a,nav.pages b{{margin-right:.4rem}}\n\
         ul.comments{{list-style:none;padding-left:1.2rem;border-left:2px solid #eee}}\n\
         .tabs a,.tabs b{{margin-right:1rem}}\n</style>\n</head>\n<body>\n\
         <p><a href=\"/\">board</a> · <a href=\"/check\">check</a></p>\n{}</body>\n</html>\n",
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

/// A query string from pairs, empty values left out.
fn query(pairs: &[(&str, &str)]) -> String {
    let mut s = form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs.iter().filter(|(_, v)| !v.is_empty()) {
        s.append_pair(k, v);
    }
    s.finish()
}

/// The time a post or comment was written is its key's: `YYYY-MM-DD HH:MM:SS UTC`.
fn written(key: &str) -> String {
    if key.len() < 15 {
        return key.to_string();
    }
    format!("{}-{}-{} {}:{}:{} UTC", &key[0..4], &key[4..6], &key[6..8], &key[9..11], &key[11..13], &key[13..15])
}

fn text<'a>(f: &'a Fields, name: &str) -> &'a str {
    match f.get(name) {
        Some(Value::Str(s)) => s,
        _ => "",
    }
}

fn texts<'a>(f: &'a Fields, name: &str) -> Vec<&'a str> {
    match f.get(name) {
        Some(Value::List(v)) => {
            v.iter().filter_map(|v| if let Value::Str(s) = v { Some(s.as_str()) } else { None }).collect()
        }
        _ => Vec::new(),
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

fn is(v: &str) -> Pred {
    Pred::In(vec![Value::Str(v.to_string())])
}

/// A field from a form: empty is no value; `tags` is a comma-separated list.
fn field(name: &str, v: &str) -> Option<Value> {
    if name == "tags" {
        let mut tags: Vec<&str> = v.split(',').map(str::trim).filter(|t| !t.is_empty()).collect();
        tags.dedup();
        return (!tags.is_empty()).then(|| Value::List(tags.into_iter().map(|t| Value::Str(t.to_string())).collect()));
    }
    (!v.is_empty()).then(|| Value::Str(v.to_string()))
}

/// A field as a form shows it.
fn shown(f: &Fields, name: &str) -> String {
    if name == "tags" { texts(f, name).join(", ") } else { text(f, name).to_string() }
}

/// What a refused write means to the person who sent the form.
fn explain(e: &Error) -> String {
    match e {
        Error::Invalid { field, rule: "required_in", .. } => {
            format!("A published post needs its {field}: write one, or keep the post a draft.")
        }
        Error::Invalid { field, rule: "unique", .. } => format!("Another record already has this {field}."),
        Error::Invalid { field, rule: "required", .. } => format!("The {field} is required."),
        Error::Invalid { field, rule, .. } => format!("The {field} is refused: {rule}."),
        Error::Conflict { field, .. } => format!(
            "This was changed after you opened it (its {field} differs). The form now holds the stored values \
             underneath your text: send it again to keep yours."
        ),
        Error::Referenced { by, .. } => {
            let mut n: BTreeMap<&str, usize> = BTreeMap::new();
            for r in by {
                *n.entry(r.entity.as_str()).or_default() += 1;
            }
            let what: Vec<String> =
                n.iter().map(|(e, c)| format!("{c} {e}{}", if *c == 1 { "" } else { "s" })).collect();
            format!("Not deleted: {} point at it. Delete those first.", what.join(" and "))
        }
        Error::Dangling { field, target, .. } => format!("There is no {field} “{target}”."),
        Error::Transition { from, to, allowed, .. } => {
            format!("A post cannot go from {from} to {to}; from {from} it can go to: {}.", allowed.join(", "))
        }
        e => format!("The store refused it: {}", e.to_json()),
    }
}

fn error_box(msg: &Option<String>) -> String {
    msg.as_ref().map_or(String::new(), |m| format!("<p class=\"error\">{}</p>\n", esc(m)))
}

fn failure(e: &Error) -> Response {
    let status = match e {
        // a key of the wrong form in the address names nothing either
        Error::NotFound { .. } => 404,
        Error::Invalid { field, .. } if field == "id" => 404,
        _ => 500,
    };
    page(status, "error", format!("<h1>Error</h1>\n<p class=\"error\">{}</p>\n", esc(&explain(e))))
}

/// A refusal that is the person's to fix, shown on the page the form came from.
fn refused(e: &Error) -> bool {
    matches!(
        e,
        Error::Invalid { .. }
            | Error::Conflict { .. }
            | Error::Referenced { .. }
            | Error::Dangling { .. }
            | Error::Transition { .. }
    )
}

fn delete_button(action: &str, hidden: &[(String, String)], what: &str) -> String {
    let mut h = format!(
        "<form class=\"inline\" method=\"post\" action=\"{}\" onsubmit=\"return confirm(&#39;Delete this {what}?&#39;)\">",
        esc(action)
    );
    for (k, v) in hidden {
        h += &format!("<input type=\"hidden\" name=\"{}\" value=\"{}\">", esc(k), esc(v));
    }
    h + "<button>Delete</button></form>"
}

// ---- boards ----

fn boards(st: &Store) -> flowmark::Result<Vec<(String, Fields)>> {
    let q = Query { order: Some(("rank".into(), false)), limit: usize::MAX, ..Default::default() };
    Ok(st.list("board", &q)?.items.into_iter().filter_map(|i| i.record.ok().map(|f| (i.key, f))).collect())
}

fn home(st: &Store, error: Option<String>) -> Response {
    let list = match boards(st) {
        Ok(b) => b,
        Err(e) => return failure(&e),
    };
    let mut h = String::from("<h1>Boards</h1>\n");
    h += &error_box(&error);
    if list.is_empty() {
        h += "<p>No boards yet.</p>\n";
    } else {
        // the published posts of every board, counted by board in one pass
        let counts = match st.count_by("post", &[("state".into(), is("published"))], "board") {
            Ok(c) => c,
            Err(e) => return failure(&e),
        };
        h += "<table>\n<tr><th>Board</th><th>Posts</th><th></th></tr>\n";
        for (i, (k, f)) in list.iter().enumerate() {
            let n = counts.iter().find(|(v, _)| matches!(v, Some(Value::Str(b)) if b == k)).map_or(0, |x| x.1);
            let mv = |dir: &str, label: &str| {
                format!(
                    "<form class=\"inline\" method=\"post\" action=\"/boards/{}/move\">\
                     <input type=\"hidden\" name=\"dir\" value=\"{dir}\"><button>{label}</button></form> ",
                    esc(k)
                )
            };
            h += &format!(
                "<tr><td><a href=\"/boards/{}\">{}</a><br><span class=\"meta\">{}</span></td><td>{n}</td><td>{}{}{}</td></tr>\n",
                esc(k),
                esc(text(f, "name")),
                esc(text(f, "about")),
                if i > 0 { mv("up", "↑") } else { String::new() },
                if i + 1 < list.len() { mv("down", "↓") } else { String::new() },
                delete_button(&format!("/boards/{k}/delete"), &[], "board")
            );
        }
        h += "</table>\n";
    }
    h += "<p><a href=\"/boards/new\">New board</a></p>\n";
    page(if error.is_some() { 409 } else { 200 }, "Boards", h)
}

fn board_form(values: [&str; 3], error: Option<String>) -> Response {
    let h = format!(
        "<h1>New board</h1>\n{}<form method=\"post\" action=\"/boards\">\n\
         <p><label>Key (letters, digits, <code>.</code> and <code>-</code>: it is the file name and the address)<br>\
         <input name=\"key\" value=\"{}\" required></label></p>\n\
         <p><label>Name (no two boards share one)<br><input name=\"name\" value=\"{}\" required></label></p>\n\
         <p><label>About<br><textarea name=\"about\">{}</textarea></label></p>\n<p><button>Create</button></p>\n</form>\n",
        error_box(&error),
        esc(values[0]),
        esc(values[1]),
        esc(values[2])
    );
    page(if error.is_some() { 422 } else { 200 }, "New board", h)
}

fn create_board(st: &Store, body: &str) -> Response {
    let fm = form(body);
    let mut f = Fields::new();
    for n in ["name", "about"] {
        if let Some(v) = field(n, value(&fm, n)) {
            f.insert(n.into(), v);
        }
    }
    let key = value(&fm, "key");
    let again = |e: &Error| board_form([key, value(&fm, "name"), value(&fm, "about")], Some(explain(e)));
    if key.is_empty() {
        return again(&Error::Invalid { key: String::new(), field: "key".into(), rule: "required" });
    }
    match st.insert("board", Some(key), f) {
        Ok(k) => redirect(format!("/boards/{k}")),
        Err(Error::Invalid { field, rule, key: k }) if field == "id" => {
            again(&Error::Invalid { key: k, field: "key".into(), rule })
        }
        Err(e) if refused(&e) => again(&e),
        Err(e) => failure(&e),
    }
}

/// Move a board above the one before it or below the one after it: only its own rank changes (§7).
fn move_board(st: &Store, id: &str, body: &str) -> Response {
    let list = match boards(st) {
        Ok(b) => b,
        Err(e) => return failure(&e),
    };
    let Some(i) = list.iter().position(|(k, _)| k == id) else {
        return failure(&Error::NotFound { entity: "board".into(), key: id.into() });
    };
    let rank = |j: usize| list.get(j).map(|(_, f)| text(f, "rank"));
    let between = match value(&form(body), "dir") {
        "up" if i > 0 => (i.checked_sub(2).and_then(rank), rank(i - 1)),
        "down" if i + 1 < list.len() => (rank(i + 1), rank(i + 2)),
        _ => return redirect("/".into()),
    };
    let Some(r) = rank_between(between.0, between.1) else { return redirect("/".into()) };
    let mut patch = Patch::new();
    patch.insert("rank".into(), Some(Value::Str(r)));
    let mut expected = Patch::new();
    expected.insert("rank".into(), Some(Value::Str(text(&list[i].1, "rank").into())));
    match st.update("board", id, &patch, &expected) {
        Ok(_) => redirect("/".into()),
        Err(e) if refused(&e) => home(st, Some(explain(&e))),
        Err(e) => failure(&e),
    }
}

fn delete_board(st: &Store, id: &str) -> Response {
    match st.delete("board", id, &Patch::new()) {
        Ok(()) => redirect("/".into()),
        Err(e) if refused(&e) => home(st, Some(explain(&e))),
        Err(e) => failure(&e),
    }
}

/// The links to the pages around `n` of `pages`, and a box to go to any page.
fn pager(base: &dyn Fn(usize) -> String, n: usize, pages: usize, hidden: &[(&str, &str)]) -> String {
    if pages <= 1 {
        return String::new();
    }
    let link = |p: usize, label: &str| format!("<a href=\"{}\">{label}</a>", esc(&base(p)));
    let mut h = String::from("<nav class=\"pages\">");
    if n > 1 {
        h += &link(1, "« First");
        h += &link(n - 1, "‹ Newer");
    }
    let (lo, hi) = (n.saturating_sub(4).max(1), (n + 4).min(pages));
    if lo > 1 {
        h += "… ";
    }
    for p in lo..=hi {
        h += &if p == n { format!("<b>{p}</b>") } else { link(p, &p.to_string()) };
    }
    if hi < pages {
        h += "… ";
    }
    if n < pages {
        h += &link(n + 1, "Older ›");
        h += &link(pages, "Last »");
    }
    h += "</nav>\n<form method=\"get\">";
    for (k, v) in hidden.iter().filter(|(_, v)| !v.is_empty()) {
        h += &format!("<input type=\"hidden\" name=\"{k}\" value=\"{}\">", esc(v));
    }
    h + &format!(
        "Page <input type=\"number\" name=\"page\" min=\"1\" max=\"{pages}\" value=\"{n}\"> of {pages} <button>Go</button></form>\n"
    )
}

fn show_board(st: &Store, id: &str, q: &str) -> Response {
    let b = match st.get("board", id) {
        Ok(b) => b,
        Err(e) => return failure(&e),
    };
    let qs = form(q);
    let state = match value(&qs, "state") {
        "" => "published",
        s => s,
    };
    let (tag, author) = (value(&qs, "tag"), value(&qs, "author"));
    let mut filter = vec![("board".to_string(), is(id)), ("state".to_string(), is(state))];
    if !tag.is_empty() {
        filter.push(("tags".into(), Pred::Contains(Value::Str(tag.into()))));
    }
    if !author.is_empty() {
        filter.push(("author".into(), is(author)));
    }
    // each state's count, for the tabs, in one pass (count by state); the list's own count is its tab's unless a
    // tag or an author narrows it
    let by_state = match st.count_by("post", &[("board".into(), is(id))], "state") {
        Ok(b) => b,
        Err(e) => return failure(&e),
    };
    let tabs: Vec<(&str, usize)> = ["published", "draft", "hidden"]
        .into_iter()
        .map(|s| (s, by_state.iter().find(|(v, _)| v.as_ref() == Some(&Value::Str(s.into()))).map_or(0, |x| x.1)))
        .collect();
    let total = match (tag.is_empty() && author.is_empty(), tabs.iter().find(|(s, _)| *s == state)) {
        (true, Some((_, c))) => *c,
        _ => match st.count("post", &filter) {
            Ok(n) => n,
            Err(e) => return failure(&e),
        },
    };
    let pages = total.div_ceil(PAGE).max(1);
    let n = value(&qs, "page").parse::<usize>().unwrap_or(1).clamp(1, pages);
    let q = Query { filter, order: Some(("id".into(), true)), offset: (n - 1) * PAGE, limit: PAGE };
    let p = match st.list("post", &q) {
        Ok(p) => p,
        Err(e) => return failure(&e),
    };
    let url = |state: &str, tag: &str, author: &str, page: usize| {
        let page = if page > 1 { page.to_string() } else { String::new() };
        let state = if state == "published" { "" } else { state };
        let q = query(&[("state", state), ("tag", tag), ("author", author), ("page", &page)]);
        format!("/boards/{id}{}{q}", if q.is_empty() { "" } else { "?" })
    };
    let mut h = format!(
        "<h1>{}</h1>\n<p class=\"meta\">{}</p>\n<p class=\"tabs\">",
        esc(text(&b.fields, "name")),
        esc(text(&b.fields, "about"))
    );
    for (s, c) in tabs {
        let label = format!("{s} ({c})");
        h += &if s == state {
            format!("<b>{label}</b>")
        } else {
            format!("<a href=\"{}\">{label}</a>", esc(&url(s, "", "", 1)))
        };
    }
    h += &format!("<a href=\"/posts/new?{}\">Write a post</a></p>\n", esc(&query(&[("board", id)])));
    if !tag.is_empty() || !author.is_empty() {
        h += "<p>Only ";
        if !tag.is_empty() {
            h += &format!("tag <span class=\"tag\">{}</span> ", esc(tag));
        }
        if !author.is_empty() {
            h += &format!("by {} ", esc(author));
        }
        h += &format!("· <a href=\"{}\">show all</a></p>\n", esc(&url(state, "", "", 1)));
    }
    h += &format!("<p class=\"meta\">{total} post{}, page {n} of {pages}</p>\n", if total == 1 { "" } else { "s" });
    if p.items.is_empty() {
        h += "<p>No posts.</p>\n";
    } else {
        h += "<table>\n<tr><th>Title</th><th>Author</th><th>Tags</th><th>Written</th></tr>\n";
        // the comments of the page's posts, counted by post in one pass
        let shown = Pred::In(p.items.iter().map(|i| Value::Str(i.key.clone())).collect());
        let entity = if id == "notice" { "notice_comment" } else { "comment" };
        let counts = match st.count_by(entity, &[("post".into(), shown)], "post") {
            Ok(c) => c,
            Err(e) => return failure(&e),
        };
        for item in &p.items {
            let k = esc(&item.key);
            match &item.record {
                Ok(f) => {
                    let comments = counts
                        .iter()
                        .find(|(v, _)| matches!(v, Some(Value::Str(k)) if *k == item.key))
                        .map_or(0, |x| x.1);
                    let tags: String = texts(f, "tags")
                        .iter()
                        .map(|t| format!("<a class=\"tag\" href=\"{}\">{}</a>", esc(&url(state, t, author, 1)), esc(t)))
                        .collect();
                    h += &format!(
                        "<tr><td><a href=\"/posts/{k}\">{}</a>{}</td><td><a href=\"{}\">{}</a></td><td>{tags}</td><td class=\"meta\">{}</td></tr>\n",
                        esc(text(f, "title")),
                        if comments > 0 { format!(" <span class=\"meta\">[{comments}]</span>") } else { String::new() },
                        esc(&url(state, tag, text(f, "author"), 1)),
                        esc(text(f, "author")),
                        esc(&written(&item.key))
                    );
                }
                // a file that does not read keeps its place in the list (design §8)
                Err(e) => h += &format!("<tr><td colspan=\"4\">{k}: unreadable ({})</td></tr>\n", esc(e.code())),
            }
        }
        h += "</table>\n";
    }
    let base = |p: usize| url(state, tag, author, p);
    let st_hidden = if state == "published" { "" } else { state };
    h += &pager(&base, n, pages, &[("state", st_hidden), ("tag", tag), ("author", author)]);
    page(200, text(&b.fields, "name"), h)
}

// ---- posts ----

const POST_FIELDS: [&str; 5] = ["board", "title", "author", "tags", "body"];

/// The form for a new post or an edit: `values` are shown, `was` (the stored values) go back as `expected`, and a
/// new post offers the states a post can start in.
fn post_form(st: &Store, action: &str, values: &[String; 5], was: Option<&[String; 5]>, start: Option<&str>) -> String {
    let mut h = format!("<form method=\"post\" action=\"{}\">\n", esc(action));
    if let Some(was) = was {
        for (n, v) in POST_FIELDS.iter().zip(was) {
            h += &format!("<input type=\"hidden\" name=\"was_{n}\" value=\"{}\">\n", esc(v));
        }
    }
    h += "<p><label>Board<br><select name=\"board\">";
    for (k, f) in boards(st).unwrap_or_default() {
        h += &format!(
            "<option value=\"{}\"{}>{}</option>",
            esc(&k),
            if k == values[0] { " selected" } else { "" },
            esc(text(&f, "name"))
        );
    }
    h += &format!(
        "</select></label></p>\n<p><label>Title<br><input name=\"title\" value=\"{}\" required></label></p>\n\
         <p><label>Author<br><input name=\"author\" value=\"{}\" required></label></p>\n\
         <p><label>Tags (separated by commas)<br><input name=\"tags\" value=\"{}\"></label></p>\n\
         <p><label>Body<br><textarea name=\"body\">{}</textarea></label></p>\n",
        esc(&values[1]),
        esc(&values[2]),
        esc(&values[3]),
        esc(&values[4])
    );
    if let Some(chosen) = start {
        h += "<p>";
        let machine = st.schema.machines.iter().find(|m| m.entity == "post" && m.field == "state");
        for s in machine.map(|m| m.starts.clone()).unwrap_or_default() {
            h += &format!(
                "<label><input type=\"radio\" name=\"state\" value=\"{0}\"{1}> {0}</label> ",
                esc(&s),
                if s == chosen { " checked" } else { "" }
            );
        }
        h += "</p>\n";
    }
    h + "<p><button>Save</button></p>\n</form>\n"
}

fn post_values(fm: &[(String, String)], prefix: &str) -> [String; 5] {
    POST_FIELDS.map(|n| value(fm, &format!("{prefix}{n}")).to_string())
}

fn new_post(st: &Store, q: &str) -> Response {
    let board = value(&form(q), "board").to_string();
    let values = [board, String::new(), String::new(), String::new(), String::new()];
    let h = format!("<h1>Write a post</h1>\n{}", post_form(st, "/posts", &values, None, Some("published")));
    page(200, "Write a post", h)
}

fn create_post(st: &Store, body: &str) -> Response {
    let fm = form(body);
    let mut f = Fields::new();
    for n in POST_FIELDS.iter().chain(&["state"]) {
        if let Some(v) = field(n, value(&fm, n)) {
            f.insert(n.to_string(), v);
        }
    }
    match st.insert("post", None, f) {
        Ok(key) => redirect(format!("/posts/{key}")),
        Err(e) if refused(&e) => {
            let h = format!(
                "<h1>Write a post</h1>\n{}{}",
                error_box(&Some(explain(&e))),
                post_form(st, "/posts", &post_values(&fm, ""), None, Some(value(&fm, "state")))
            );
            page(422, "Write a post", h)
        }
        Err(e) => failure(&e),
    }
}

fn comment_html(c: &[(String, Fields)], children: &BTreeMap<&str, Vec<usize>>, i: usize, post: &str) -> String {
    let (k, f) = &c[i];
    let mut h = format!(
        "<li id=\"c-{0}\"><p class=\"meta\">{1} · {2}</p><div class=\"body\">{3}</div>\n\
         <details><summary>Reply</summary><form method=\"post\" action=\"/comments\">\
         <input type=\"hidden\" name=\"post\" value=\"{4}\"><input type=\"hidden\" name=\"parent\" value=\"{0}\">\
         <p><input name=\"author\" placeholder=\"Author\" required></p><p><textarea name=\"body\" required></textarea></p>\
         <p><button>Reply</button></p></form></details> {5}\n",
        esc(k),
        esc(text(f, "author")),
        esc(&written(k)),
        esc(text(f, "body")),
        esc(post),
        delete_button(&format!("/comments/{k}/delete"), &[("post".into(), post.to_string())], "comment")
    );
    if let Some(kids) = children.get(k.as_str()) {
        h += "<ul class=\"comments\">\n";
        for &j in kids {
            h += &comment_html(c, children, j, post);
        }
        h += "</ul>\n";
    }
    h + "</li>\n"
}

fn show_post(st: &Store, key: &str, error: Option<String>) -> Response {
    let r = match st.get("post", key) {
        Ok(r) => r,
        Err(e) => return failure(&e),
    };
    let f = &r.fields;
    let k = esc(key);
    let board = text(f, "board");
    let board_name = st.get("board", board).map_or(board.to_string(), |b| text(&b.fields, "name").to_string());
    let mut h = error_box(&error);
    let tags: String = texts(f, "tags")
        .iter()
        .map(|t| {
            format!("<a class=\"tag\" href=\"/boards/{}?{}\">{}</a>", esc(board), esc(&query(&[("tag", t)])), esc(t))
        })
        .collect();
    h += &format!(
        "<p class=\"meta\"><a href=\"/boards/{}\">{}</a></p>\n<h1>{} <span class=\"state\">{}</span></h1>\n\
         <p class=\"meta\">{} · {} {tags}</p>\n<div class=\"body\">{}</div>\n",
        esc(board),
        esc(&board_name),
        esc(text(f, "title")),
        esc(text(f, "state")),
        esc(text(f, "author")),
        esc(&written(key)),
        esc(text(f, "body"))
    );
    // where the state can go from here, and what a move needs that the post lacks (§4.5 next)
    h += "<p>";
    for n in st.next("post", key).unwrap_or_default() {
        for (to, label, needs) in &n.to {
            let label = label.as_deref().unwrap_or(to);
            if needs.is_empty() {
                h += &format!(
                    "<form class=\"inline\" method=\"post\" action=\"/posts/{k}/state\"><input type=\"hidden\" name=\"to\" value=\"{}\">\
                     <input type=\"hidden\" name=\"was\" value=\"{}\"><button>{}</button></form> ",
                    esc(to),
                    esc(n.from.as_deref().unwrap_or("")),
                    esc(label)
                );
            } else {
                h += &format!(
                    "<button disabled>{}</button> <span class=\"meta\">needs {}</span> ",
                    esc(label),
                    esc(&needs.join(", "))
                );
            }
        }
    }
    let was: Vec<(String, String)> = POST_FIELDS.iter().map(|n| (format!("was_{n}"), shown(f, n))).collect();
    h += &format!(
        "<a href=\"/posts/{k}/edit\">Edit</a> {}</p>\n",
        delete_button(&format!("/posts/{key}/delete"), &was, "post")
    );
    // the comments, each reply under the comment it answers, in the order they were written
    let q = Query { filter: vec![("post".into(), is(key))], limit: usize::MAX, ..Default::default() };
    let c: Vec<(String, Fields)> = match st.list(comments_of(st, key), &q) {
        Ok(p) => p.items.into_iter().filter_map(|i| i.record.ok().map(|f| (i.key, f))).collect(),
        Err(e) => return failure(&e),
    };
    let mut children: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut roots = Vec::new();
    for (i, (_, cf)) in c.iter().enumerate() {
        match text(cf, "parent") {
            "" => roots.push(i),
            p => children.entry(p).or_default().push(i),
        }
    }
    h += &format!("<h2>Comments ({})</h2>\n<ul class=\"comments\">\n", c.len());
    for i in roots {
        h += &comment_html(&c, &children, i, key);
    }
    h += &format!(
        "</ul>\n<form method=\"post\" action=\"/comments\"><input type=\"hidden\" name=\"post\" value=\"{k}\">\
         <p><input name=\"author\" placeholder=\"Author\" required></p>\
         <p><textarea name=\"body\" placeholder=\"Comment\" required></textarea></p>\
         <p><button>Comment</button></p></form>\n"
    );
    page(if error.is_some() { 409 } else { 200 }, text(f, "title"), h)
}

fn edit_post(st: &Store, key: &str) -> Response {
    match st.get("post", key) {
        Ok(r) => {
            let v = POST_FIELDS.map(|n| shown(&r.fields, n));
            let h = format!("<h1>Edit</h1>\n{}", post_form(st, &format!("/posts/{key}"), &v, Some(&v), None));
            page(200, "Edit", h)
        }
        Err(e) => failure(&e),
    }
}

/// The fields the form changed as the patch, and as `expected` every value the form showed.
fn change(fm: &[(String, String)], names: &[&str]) -> (Patch, Patch) {
    let mut patch = Patch::new();
    let mut expected = Patch::new();
    for n in names {
        let (now, was) = (field(n, value(fm, n)), field(n, value(fm, &format!("was_{n}"))));
        if now != was {
            patch.insert(n.to_string(), now);
        }
        expected.insert(n.to_string(), was);
    }
    (patch, expected)
}

fn update_post(st: &Store, key: &str, body: &str) -> Response {
    let fm = form(body);
    let (patch, expected) = change(&fm, &POST_FIELDS);
    if patch.is_empty() {
        return redirect(format!("/posts/{key}"));
    }
    match st.update("post", key, &patch, &expected) {
        Ok(_) => redirect(format!("/posts/{key}")),
        Err(e) if refused(&e) => {
            let mine = post_values(&fm, "");
            // after a conflict the form carries the stored values as what was read, so sending it again is a
            // decision taken with them in view
            let stored = match (&e, st.get("post", key)) {
                (Error::Conflict { .. }, Ok(r)) => Some(r.fields),
                (Error::Conflict { .. }, Err(e)) => return failure(&e),
                _ => None,
            };
            let was = match &stored {
                Some(f) => POST_FIELDS.map(|n| shown(f, n)),
                None => post_values(&fm, "was_"),
            };
            let mut h = format!("<h1>Edit</h1>\n{}", error_box(&Some(explain(&e))));
            h += &post_form(st, &format!("/posts/{key}"), &mine, Some(&was), None);
            if let Some(f) = &stored {
                h += &format!(
                    "<h2>Stored now</h2>\n<p><b>{}</b> · {} · {}</p>\n<div class=\"body\">{}</div>\n",
                    esc(text(f, "title")),
                    esc(text(f, "author")),
                    esc(&shown(f, "tags")),
                    esc(text(f, "body"))
                );
            }
            page(if stored.is_some() { 409 } else { 422 }, "Edit", h)
        }
        Err(e) => failure(&e),
    }
}

/// Move a post's state along its diagram; the state the page showed goes as `expected`.
fn move_post(st: &Store, key: &str, body: &str) -> Response {
    let fm = form(body);
    let mut patch = Patch::new();
    patch.insert("state".into(), field("state", value(&fm, "to")));
    let mut expected = Patch::new();
    expected.insert("state".into(), field("state", value(&fm, "was")));
    match st.update("post", key, &patch, &expected) {
        Ok(_) => redirect(format!("/posts/{key}")),
        Err(e) if refused(&e) => show_post(st, key, Some(explain(&e))),
        Err(e) => failure(&e),
    }
}

fn delete_post(st: &Store, key: &str, body: &str) -> Response {
    let (_, expected) = change(&form(body), &POST_FIELDS);
    // the board the post was in is the one the delete expected: the delete succeeds only if it still is
    let board = match expected.get("board") {
        Some(Some(Value::Str(b))) => format!("/boards/{b}"),
        _ => "/".into(),
    };
    match st.delete("post", key, &expected) {
        Ok(()) => redirect(board),
        Err(e) if refused(&e) => show_post(st, key, Some(explain(&e))),
        Err(e) => failure(&e),
    }
}

// ---- comments ----

/// The entity of a post's comments: a notice's are placed beside the notice's file (`posts/…/{post}/comments/`), the other
/// posts' are kept apart (`comments/…`) and link to their post. The schema declares both.
pub fn comments_of(st: &Store, post: &str) -> &'static str {
    match st.get("post", post) {
        Ok(r) if text(&r.fields, "board") == "notice" => "notice_comment",
        _ => "comment",
    }
}

fn create_comment(st: &Store, body: &str) -> Response {
    let fm = form(body);
    let post = value(&fm, "post");
    let mut f = Fields::new();
    for n in ["post", "parent", "author", "body"] {
        if let Some(v) = field(n, value(&fm, n)) {
            f.insert(n.into(), v);
        }
    }
    match st.insert(comments_of(st, post), None, f) {
        Ok(k) => redirect(format!("/posts/{post}#c-{k}")),
        Err(e) if refused(&e) && st.get("post", post).is_ok() => {
            let mut r = show_post(st, post, Some(explain(&e)));
            r.status = 422;
            r
        }
        Err(e) => failure(&e),
    }
}

fn delete_comment(st: &Store, key: &str, body: &str) -> Response {
    let fm = form(body);
    let post = value(&fm, "post");
    match st.delete(comments_of(st, post), key, &Patch::new()) {
        Ok(()) => redirect(format!("/posts/{post}")),
        Err(e) if refused(&e) => show_post(st, post, Some(explain(&e))),
        Err(e) => failure(&e),
    }
}

// ---- check ----

fn check(st: &Store) -> Response {
    let r = match st.check() {
        Ok(r) => r,
        Err(e) => return failure(&e),
    };
    let head = match r.head {
        Head::Compared => {
            "each post's state was compared with its state at git HEAD; a change the state diagram does not allow is \
             listed below as unreachable_state"
        }
        Head::NotGit => "skipped: the store is not in a git work tree, so there is no earlier state to compare with",
        Head::NoHead => "skipped: the git work tree has no commit yet",
        Head::NoMachine => "skipped: the schema has no state diagram",
    };
    let mut h = format!(
        "<h1>Check</h1>\n<p>The engine read every file of the store, {} records, and checked each against \
         the schema in <code>index.md</code>: that it parses and is in standard form, its key and the folder it is in, \
         required, typed and unique fields, references to existing records, links, and the width of each \
         folder. Files changed by hand are checked the same way.</p>\n<p>State changes since the last commit: {head}.</p>\n",
        r.records
    );
    if r.problems.is_empty() {
        h += "<p>No problems.</p>\n";
    } else {
        h += &format!(
            "<p>{} problems:</p>\n<table>\n<tr><th>Problem</th><th>File</th><th>Detail</th></tr>\n",
            r.problems.len()
        );
        for p in &r.problems {
            let detail: Vec<String> = p.detail.iter().map(|(k, v)| format!("{k}: {v}")).collect();
            h += &format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td></tr>\n",
                esc(p.code),
                esc(&p.path),
                esc(&detail.join(", "))
            );
        }
        h += "</table>\n";
    }
    page(200, "Check", h)
}

// ---- seed ----

/// Write `n` posts one after another through the engine into the board `free`, titled `Post <i>` from the next
/// number on, so that the list can be checked: newest first it reads `Post <last>` down to `Post 1`. Every 1,000th
/// post gets a comment and a reply. The boards `notice` and `free` are made when missing. Returns the first number.
pub fn seed(st: &Store, n: usize) -> flowmark::Result<usize> {
    for (k, name, about) in [("notice", "Notice", "News of the board."), ("free", "Free talk", "Anything goes.")] {
        if matches!(st.get("board", k), Err(Error::NotFound { .. })) {
            let mut f = Fields::new();
            f.insert("name".into(), Value::Str(name.into()));
            f.insert("about".into(), Value::Str(about.into()));
            st.insert("board", Some(k), f)?;
        }
    }
    let from = st.count("post", &[("board".into(), is("free"))])? + 1;
    let authors = ["kim", "lee", "park", "choi"];
    let tags: [&[&str]; 3] = [&["rust"], &["markdown"], &["rust", "git"]];
    let s = |v: &str| Value::Str(v.into());
    for i in from..from + n {
        let mut f = Fields::new();
        f.insert("board".into(), s("free"));
        f.insert("state".into(), s("published"));
        f.insert("title".into(), Value::Str(format!("Post {i}")));
        f.insert("author".into(), s(authors[i % 4]));
        f.insert("tags".into(), Value::List(tags[i % 3].iter().map(|t| s(t)).collect()));
        f.insert("body".into(), Value::Str(format!("Post {i}, written after post {}.", i - 1)));
        let post = st.insert("post", None, f)?;
        if i % 1000 == 0 {
            let mut c = Fields::new();
            c.insert("post".into(), s(&post));
            c.insert("author".into(), s(authors[(i + 1) % 4]));
            c.insert("body".into(), Value::Str(format!("A comment on post {i}.")));
            let parent = st.insert("comment", None, c.clone())?;
            c.insert("parent".into(), s(&parent));
            c.insert("body".into(), Value::Str(format!("A reply to the comment on post {i}.")));
            st.insert("comment", None, c)?;
        }
    }
    Ok(from)
}

/// One request: its method, its URL (path and query) and its form body.
pub fn handle(st: &Store, method: &str, url: &str, body: &str) -> Response {
    let (path, q) = url.split_once('?').unwrap_or((url, ""));
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    match (method, parts.as_slice()) {
        ("GET", [""]) => home(st, None),
        ("GET", ["check"]) => check(st),
        ("GET", ["boards", "new"]) => board_form(["", "", ""], None),
        ("POST", ["boards"]) => create_board(st, body),
        ("GET", ["boards", id]) => show_board(st, id, q),
        ("POST", ["boards", id, "move"]) => move_board(st, id, body),
        ("POST", ["boards", id, "delete"]) => delete_board(st, id),
        ("GET", ["posts", "new"]) => new_post(st, q),
        ("POST", ["posts"]) => create_post(st, body),
        ("GET", ["posts", key]) => show_post(st, key, None),
        ("GET", ["posts", key, "edit"]) => edit_post(st, key),
        ("POST", ["posts", key]) => update_post(st, key, body),
        ("POST", ["posts", key, "state"]) => move_post(st, key, body),
        ("POST", ["posts", key, "delete"]) => delete_post(st, key, body),
        ("POST", ["comments"]) => create_comment(st, body),
        ("POST", ["comments", key, "delete"]) => delete_comment(st, key, body),
        _ => page(404, "Not found", "<h1>Not found</h1>\n".into()),
    }
}
