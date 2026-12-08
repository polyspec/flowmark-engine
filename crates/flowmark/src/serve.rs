//! The store's server (design §10.1): a long-lived process that watches a store answers the CLI over a local
//! socket, so that a CLI call uses the watch's index instead of reading the whole store again.
//!
//! One process per store serves: the one that holds `.flowmark/serve.lock`. Every other server of the store waits
//! on that lock with the OS's blocking lock, and the OS hands it over when the holder ends; no one polls. The
//! socket lives in the user's own temporary folder (a socket path has a limit of about 100 bytes, which a store's
//! path can pass), named by a hash of the store's path; the request names the store and the engine's version, and
//! a server refuses another of either, so a CLI never takes an answer meant for another store or engine.
//!
//! A CLI with no server to answer starts one (`Mode::Auto`) and asks it, as git starts its fsmonitor daemon: the
//! first call pays for reading the store, and every later one is answered from the watched index. That server
//! lives until the store is gone (its `index.md` is no longer a file, which the watch reports) or a CLI of another
//! engine version asks it, which it answers by ending, so the next CLI starts a server of its own version. Nothing
//! is retried after a request was sent: a write the server may have done is reported as the I/O error it is.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value as Json, json};

use crate::api;
use crate::error::{Error, Result};
use crate::fsio::STATE_DIR;
use crate::index::{Watch, fnv};
use crate::store::Store;

#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Run an operation on a store: its JSON answer and the CLI's exit code.
pub fn run(store: &Store, op: &str, args: &Json) -> (Json, i32) {
    match api::call(store, op, args) {
        Ok(out) => {
            let code = if op == "check" && out["problems"].as_array().is_some_and(|p| !p.is_empty()) { 9 } else { 0 };
            (out, code)
        }
        Err(e) => (json!({ "error": e.to_json() }), e.exit_code()),
    }
}

/// The folder of the user's own sockets: one that only the user can enter, or `None` where there is none.
fn user_dir() -> Option<PathBuf> {
    #[cfg(target_vendor = "apple")]
    {
        // the per-user temporary folder of macOS, mode 0700
        let mut buf = vec![0u8; 1024];
        // SAFETY: the buffer outlives the call and its length is given
        let n = unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, buf.as_mut_ptr().cast(), buf.len()) };
        if n == 0 || n > buf.len() {
            return None;
        }
        buf.truncate(n - 1);
        return String::from_utf8(buf).ok().map(PathBuf::from);
    }
    #[cfg(all(unix, not(target_vendor = "apple")))]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        // SAFETY: geteuid has no preconditions
        let uid = unsafe { libc::geteuid() };
        let own =
            |p: &Path| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && m.uid() == uid && m.mode() & 0o077 == 0);
        if let Some(d) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|d| own(d)) {
            return Some(d);
        }
        let d = PathBuf::from(format!("/tmp/flowmark-{uid}"));
        let _ = fs::DirBuilder::new().mode(0o700).create(&d);
        return own(&d).then_some(d);
    }
    #[cfg(windows)]
    {
        // %TEMP% is under the user's profile
        return Some(std::env::temp_dir());
    }
    #[allow(unreachable_code)]
    None
}

/// The socket of the server of the store at `root` (a canonical path).
pub fn socket_path(root: &Path) -> Option<PathBuf> {
    let h = fnv(root.to_string_lossy().as_bytes());
    user_dir().map(|d| d.join(format!("flowmark-{h:016x}.sock")))
}

/// Ask the store's server to run `op`. `None` when no server answers, and the caller runs it itself.
pub fn request(root: &Path, op: &str, args: &Json) -> Option<Result<(Json, i32)>> {
    let mut stream = UnixStream::connect(socket_path(root)?).ok()?;
    let req = json!({ "flowmark": VERSION, "root": root.to_string_lossy(), "op": op, "args": args });
    let answer = (|| -> std::io::Result<Json> {
        writeln!(stream, "{req}")?;
        stream.flush()?;
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line)?;
        serde_json::from_str(&line).map_err(std::io::Error::other)
    })();
    match answer {
        // another store or engine behind the name: not this store's server
        Ok(a) if a.get("refused").is_some() => None,
        Ok(a) => Some(Ok((a["out"].clone(), a["code"].as_i64().unwrap_or(8) as i32))),
        Err(e) => Some(Err(Error::io(root, "server", e))),
    }
}

/// How a server takes the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Wait for the serve lock, and serve until ended (`flowmark serve`, `flowmark mcp`).
    Wait,
    /// Started by a CLI: serve only if no one else does, until the store is gone or another engine version asks.
    Auto,
}

/// Answer one connection: one request, one answer.
fn answer(root: &Path, watch: &Watch, mode: Mode, stream: UnixStream) -> std::io::Result<()> {
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line)?;
    let req: Json = serde_json::from_str(&line).map_err(std::io::Error::other)?;
    let other = req["flowmark"] != VERSION;
    let a = if other {
        json!({ "refused": "version" })
    } else if req["root"].as_str() != Some(&*root.to_string_lossy()) {
        json!({ "refused": "root" })
    } else {
        let op = req["op"].as_str().unwrap_or("");
        let (out, code) = match Store::open_watched(root, watch.cache.clone()) {
            Ok(s) => run(&s, op, &req["args"]),
            Err(e) => (json!({ "error": e.to_json() }), e.exit_code()),
        };
        json!({ "out": out, "code": code })
    };
    let mut w = &stream;
    writeln!(w, "{a}")?;
    w.flush()?;
    if other && mode == Mode::Auto {
        // a server the CLI started gives way to the CLI's engine: the next call starts one of its version
        end(root);
    }
    Ok(())
}

/// End a server the CLI started: its socket goes with it, so no CLI connects to a socket no one answers.
fn end(root: &Path) -> ! {
    if let Some(sock) = socket_path(root) {
        let _ = fs::remove_file(sock);
    }
    std::process::exit(0)
}

/// Serve the store at `root` (a canonical path) with `watch`'s index: take the store's serve lock (waiting for it,
/// or in `Mode::Auto` only if it is free), then answer the socket. `ready` is told the socket's path once it
/// answers, or `None` when another server holds the lock in `Mode::Auto`, and this returns. Otherwise it returns
/// only on an error.
pub fn serve(root: &Path, watch: std::sync::Arc<Watch>, mode: Mode, ready: impl FnOnce(Option<&Path>)) -> Result<()> {
    let sock = socket_path(root).ok_or_else(|| Error::io(root, "socket", std::io::ErrorKind::NotFound.into()))?;
    let dir = root.join(STATE_DIR);
    fs::create_dir_all(&dir).map_err(|e| Error::io(&dir, "create_dir", e))?;
    let lp = dir.join("serve.lock");
    let lock: File =
        OpenOptions::new().create(true).truncate(false).write(true).open(&lp).map_err(|e| Error::io(&lp, "open", e))?;
    match mode {
        // the OS's blocking lock: it returns when no other server of the store holds it
        Mode::Wait => lock.lock().map_err(|e| Error::io(&lp, "lock", e))?,
        Mode::Auto => match lock.try_lock() {
            Ok(()) => {
                let r = root.to_path_buf();
                watch.on_gone(move || end(&r));
            }
            Err(fs::TryLockError::WouldBlock) => {
                ready(None);
                return Ok(());
            }
            Err(fs::TryLockError::Error(e)) => return Err(Error::io(&lp, "lock", e)),
        },
    }
    // a socket left by a server that ended without removing it; the lock says none is using it
    let _ = fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).map_err(|e| Error::io(&sock, "bind", e))?;
    ready(Some(&sock));
    // read every entity's index now, beside the first requests: a CLI that started this server waits for no
    // entity but its own, and later requests find every index read
    let (r, w) = (root.to_path_buf(), watch.clone());
    std::thread::spawn(move || {
        if let Ok(st) = Store::open_watched(&r, w.cache.clone()) {
            for e in &st.schema.entities {
                let _ = st.index(e);
            }
        }
    });
    for conn in listener.incoming() {
        let Ok(stream) = conn else { continue };
        let (root, watch) = (root.to_path_buf(), watch.clone());
        std::thread::spawn(move || {
            let _ = answer(&root, &watch, mode, stream);
        });
    }
    drop(lock);
    Ok(())
}
