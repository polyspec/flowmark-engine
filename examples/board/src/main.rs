//! The board's HTTP server: `board <store folder> [--addr 127.0.0.1:8000] [--seed n]`.
//!
//! A folder without `index.md` gets the board's schema. `--seed n` first writes `n` numbered posts one after another
//! (see `board::seed`). The server watches the store, so a post written or edited
//! by hand in its file shows on the next request. It waits on its socket for each request.

use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;

use flowmark::Store;
use flowmark::index::Watch;
use tiny_http::{Header, Response, Server};

/// The most of a form body that is read.
const LIMIT: u64 = 1 << 20;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (mut root, mut addr, mut seed) = (None, "127.0.0.1:8000".to_string(), 0);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--addr" => match args.next() {
                Some(v) => addr = v,
                None => return usage(),
            },
            "--seed" => match args.next().and_then(|v| v.parse().ok()) {
                Some(n) => seed = n,
                None => return usage(),
            },
            _ if root.is_none() && !a.starts_with('-') => root = Some(PathBuf::from(a)),
            _ => return usage(),
        }
    }
    let Some(root) = root else { return usage() };
    match run(root, &addr, seed) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("board: {e}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("usage: board <store folder> [--addr 127.0.0.1:8000] [--seed n]");
    ExitCode::from(2)
}

fn run(root: PathBuf, addr: &str, seed: usize) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(&root)?;
    let index = root.join("index.md");
    if !index.exists() {
        std::fs::write(&index, board::SCHEMA)?;
    }
    let root = std::fs::canonicalize(&root)?;
    // the watch starts first, so that no change made after the index is read is missed
    let watch = Watch::start(&root).map_err(|e| e.to_json().to_string())?;
    let st = Store::open(&root).map_err(|e| e.to_json().to_string())?;
    if seed > 0 {
        let t = std::time::Instant::now();
        let from = board::seed(&st, seed).map_err(|e| e.to_json().to_string())?;
        eprintln!("board: wrote Post {from} to Post {} in {:.1?}", from + seed - 1, t.elapsed());
    }
    drop(st);
    // every entity's index is read before the server takes a request, so the first request does not pay for it
    let t = std::time::Instant::now();
    let st = Store::open_watched(&root, watch.cache.clone()).map_err(|e| e.to_json().to_string())?;
    let mut records = 0;
    for e in &st.schema.entities {
        records += st.count(&e.name, &[]).map_err(|e| e.to_json().to_string())?;
    }
    eprintln!("board: read the index of {records} records in {:.1?}", t.elapsed());
    drop(st);
    let server = Server::http(addr).map_err(|e| e.to_string())?;
    eprintln!("board: {} on http://{addr}/", root.display());
    for mut req in server.incoming_requests() {
        let mut body = String::new();
        if req.as_reader().take(LIMIT).read_to_string(&mut body).is_err() {
            let _ = req.respond(Response::from_string("the body is not UTF-8").with_status_code(400));
            continue;
        }
        let method = req.method().as_str().to_string();
        // the schema is read again for each request, so an edited index.md is seen; the index is the watch's
        let out = match Store::open_watched(&root, watch.cache.clone()) {
            Ok(st) => board::handle(&st, &method, req.url(), &body),
            Err(e) => board::Response { status: 500, location: None, html: board::esc(&e.to_json().to_string()) },
        };
        let mut resp = Response::from_string(out.html).with_status_code(out.status);
        let header = match &out.location {
            Some(to) => Header::from_bytes("Location", to.as_bytes()),
            None => Header::from_bytes("Content-Type", "text/html; charset=utf-8"),
        };
        if let Ok(h) = header {
            resp.add_header(h);
        }
        let _ = req.respond(resp);
    }
    Ok(())
}
