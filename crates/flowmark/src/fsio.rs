//! File-system steps (design §9): every write is a temporary file in `.flowmark/tmp/`, made durable, then put in
//! place by one rename: a replacing one, or for a new record one that fails when the file exists. The OS file lock on
//! `.flowmark/lock` serialises engine writers; the OS wakes a waiting writer, so no writer polls.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

pub const STATE_DIR: &str = ".flowmark";

/// A held write lock. The OS releases it when the handle is dropped or the process ends (§9).
pub struct Lock {
    _file: File,
}

impl Lock {
    /// Wait for the store's write lock. Waiting is the OS's blocking lock, not a retry loop.
    pub fn acquire(root: &Path) -> Result<Lock> {
        let dir = root.join(STATE_DIR);
        fs::create_dir_all(&dir).map_err(|e| Error::io(&dir, "create_dir", e))?;
        let path = dir.join("lock");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|e| Error::io(&path, "open", e))?;
        file.lock().map_err(|e| Error::io(&path, "lock", e))?;
        Ok(Lock { _file: file })
    }
}

/// Flush a directory's entries, so a rename or link in it survives a crash. Windows has no directory handle to
/// flush through the standard library; there the rename itself is the step.
pub fn sync_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(dir).and_then(|d| d.sync_all()).map_err(|e| Error::io(dir, "sync_dir", e))?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

fn tmp_dir(root: &Path) -> PathBuf {
    root.join(STATE_DIR).join("tmp")
}

/// Remove what a crashed writer left in `.flowmark/tmp/`. Called only while holding the lock: temporary files are
/// written only under the lock, so every one found then belongs to a writer that did not finish (§9).
pub fn clean_tmp(root: &Path) -> Result<()> {
    put_back(root)?;
    let dir = tmp_dir(root);
    let entries = match fs::read_dir(&dir) {
        Ok(x) => x,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(Error::io(&dir, "read_dir", e)),
    };
    for entry in entries {
        let entry = entry.map_err(|e| Error::io(&dir, "read_dir", e))?;
        let p = entry.path();
        fs::remove_file(&p).map_err(|e| Error::io(&p, "remove", e))?;
    }
    Ok(())
}

fn random_hex() -> String {
    let mut b = [0u8; 8];
    // getrandom fails only where the OS has no random source; the pid then keeps names apart
    let _ = getrandom::fill(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Write `bytes` to a new temporary file and flush it to the disk.
fn write_temp(root: &Path, bytes: &[u8]) -> Result<PathBuf> {
    let dir = tmp_dir(root);
    fs::create_dir_all(&dir).map_err(|e| Error::io(&dir, "create_dir", e))?;
    let path = dir.join(format!("{}-{}", std::process::id(), random_hex()));
    let mut f =
        OpenOptions::new().write(true).create_new(true).open(&path).map_err(|e| Error::io(&path, "create", e))?;
    f.write_all(bytes).map_err(|e| Error::io(&path, "write", e))?;
    sync_before_rename(&f).map_err(|e| Error::io(&path, "sync", e))?;
    Ok(path)
}

/// Make a temporary file's bytes reach the disk before the rename that follows. On Apple systems a barrier
/// (`F_BARRIERFSYNC`) does it: every write before it lands before any after it, and the folder's full flush
/// (`F_FULLFSYNC`, `sync_dir`) after the rename then makes both durable, so a crash leaves the old file or the
/// whole new one. That is one flush of the drive's cache for a write, not two (measured on APFS: a full flush
/// 3.1 ms, a barrier 0.4 ms). Elsewhere `sync_all`.
#[cfg(target_vendor = "apple")]
fn sync_before_rename(f: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: the descriptor is open for the call
    if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_BARRIERFSYNC) } == -1 {
        // a file system without barriers takes the full flush
        return f.sync_all();
    }
    Ok(())
}

#[cfg(not(target_vendor = "apple"))]
fn sync_before_rename(f: &File) -> io::Result<()> {
    f.sync_all()
}

/// Create the folders above `target` and flush each new folder's parent.
fn make_parents(target: &Path) -> Result<()> {
    let Some(parent) = target.parent() else { return Ok(()) };
    let mut missing = Vec::new();
    let mut p = parent;
    while !p.exists() {
        missing.push(p.to_path_buf());
        match p.parent() {
            Some(x) => p = x,
            None => break,
        }
    }
    fs::create_dir_all(parent).map_err(|e| Error::io(parent, "create_dir", e))?;
    for m in missing.iter().rev() {
        if let Some(up) = m.parent() {
            sync_dir(up)?;
        }
    }
    Ok(())
}

/// Create `target` with `bytes`; `Ok(false)` when it already exists (also when it differs only in case on a
/// case-insensitive file system). One rename that refuses an existing target makes the file appear, whole.
///
/// The rename keeps the file a file of its own name. A hard link, the portable alternative, is not used where the
/// rename exists: on macOS the removal of a file made by a hard link reaches no change notification (measured,
/// 2026-12-08), so a watch would keep a removed record. It remains for a file system that refuses the rename.
pub fn create_new(root: &Path, target: &Path, bytes: &[u8]) -> Result<bool> {
    make_parents(target)?;
    let tmp = write_temp(root, bytes)?;
    let moved = match rename_no_replace(&tmp, target) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::Unsupported => match fs::hard_link(&tmp, target) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(Error::io(target, "link", e)),
        },
        Err(e) => Err(Error::io(target, "rename", e)),
    };
    // the temp file is gone after a rename, and still there after a refusal or a link
    match fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(Error::io(&tmp, "remove", e)),
    }
    if moved? {
        if let Some(dir) = target.parent() {
            sync_dir(dir)?;
        }
        return Ok(true);
    }
    Ok(false)
}

/// Rename `from` to `to` unless `to` exists. `Unsupported` where the file system cannot.
#[cfg(target_vendor = "apple")]
fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both are NUL-terminated paths that live across the call
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } == 0 {
        return Ok(());
    }
    unsupported_as_such(io::Error::last_os_error())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both are NUL-terminated paths that live across the call
    let r = unsafe {
        libc::renameat2(libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD, to.as_ptr(), libc::RENAME_NOREPLACE as _)
    };
    if r == 0 {
        return Ok(());
    }
    unsupported_as_such(io::Error::last_os_error())
}

#[cfg(unix)]
fn unsupported_as_such(e: io::Error) -> io::Result<()> {
    match e.raw_os_error() {
        Some(libc::EINVAL | libc::ENOTSUP | libc::ENOSYS) => Err(io::Error::new(io::ErrorKind::Unsupported, e)),
        _ => Err(e),
    }
}

#[cfg(windows)]
fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let (from, to) = (wide(from), wide(to));
    // without MOVEFILE_REPLACE_EXISTING the move fails on an existing target
    // SAFETY: both are NUL-terminated wide paths that live across the call
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } != 0 {
        return Ok(());
    }
    Err(io::Error::last_os_error())
}

#[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android", windows)))]
fn rename_no_replace(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Replace (or create) `target` with `bytes` by one rename.
pub fn replace(root: &Path, target: &Path, bytes: &[u8]) -> Result<()> {
    make_parents(target)?;
    let tmp = write_temp(root, bytes)?;
    put(&tmp, target)
}

// ----- a file taken away, looked at, and then let go (§9) -----
//
// Where two files cannot change places in one step, and for a removal everywhere, the file in place is first moved
// aside: whatever it was at that instant is then held, and nothing is ever written over. `.flowmark/turn` says it, so
// that a writer that died in between is made good, and a reader does not take the file for gone: `<n>\n<path>`, with
// `n` odd while a file is aside.

fn aside(root: &Path) -> PathBuf {
    root.join(STATE_DIR).join("aside")
}

fn turn(root: &Path) -> Result<(u64, String)> {
    let p = root.join(STATE_DIR).join("turn");
    let text = match fs::read_to_string(&p) {
        Ok(t) => t,
        // none, also where the engine cannot have a folder of its own: such a store is only read
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
            return Ok((0, String::new()));
        }
        Err(e) => return Err(Error::io(&p, "read", e)),
    };
    let (n, path) = text.split_once('\n').unwrap_or((&text, ""));
    Ok((n.parse().unwrap_or(0), path.to_string()))
}

fn set_turn(root: &Path, n: u64, path: &str) -> Result<()> {
    replace(root, &root.join(STATE_DIR).join("turn"), format!("{n}\n{path}").as_bytes())
}

/// Move `target` aside. `None` when it is not there; else whether it is the file that held `was`.
pub(crate) fn take(root: &Path, target: &Path, was: &[u8]) -> Result<Option<bool>> {
    let rel = target.strip_prefix(root).unwrap_or(target);
    let (n, _) = turn(root)?;
    set_turn(root, n + 1, &rel.to_string_lossy())?;
    match fs::rename(target, aside(root)) {
        Ok(()) => Ok(Some(fs::read(aside(root)).is_ok_and(|b| b == was))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            set_turn(root, n + 2, "")?;
            Ok(None)
        }
        Err(e) => {
            set_turn(root, n + 2, "")?;
            Err(Error::io(target, "rename", e))
        }
    }
}

/// Let go of the file aside, with what is in place as it is.
fn let_go(root: &Path) -> Result<()> {
    match fs::remove_file(aside(root)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(Error::io(&aside(root), "remove", e)),
        _ => {}
    }
    let (n, _) = turn(root)?;
    set_turn(root, n + 1, "")
}

/// Put the file aside back, if one is, unless a later one is in its place by now, which stays. Under the lock.
fn put_back(root: &Path) -> Result<()> {
    let (n, path) = turn(root)?;
    if n % 2 == 0 {
        return Ok(());
    }
    let target = root.join(path);
    match move_new(&aside(root), &target) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(Error::io(&target, "rename", e)),
    }
    let_go(root)
}

/// Move `from` to `to` unless `to` exists, which is `false`.
fn move_new(from: &Path, to: &Path) -> io::Result<bool> {
    let moved = match rename_no_replace(from, to) {
        Err(e) if e.kind() == io::ErrorKind::Unsupported => {
            fs::hard_link(from, to).and_then(|()| fs::remove_file(from))
        }
        r => r,
    };
    match moved {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// What `look` finds in the store, with no file aside while it looked. A writer at it is waited for by its lock.
pub fn steady<T>(root: &Path, look: impl Fn() -> T) -> Result<T> {
    loop {
        let (before, _) = turn(root)?;
        if before % 2 == 0 {
            let found = look();
            if turn(root)?.0 == before {
                return Ok(found);
            }
            continue;
        }
        let _lock = Lock::acquire(root)?;
        put_back(root)?;
    }
}

/// What `look` finds; that it finds nothing is asked again `steady`.
pub fn there<T>(root: &Path, look: impl Fn() -> Result<Option<T>>) -> Result<Option<T>> {
    match look()? {
        Some(x) => Ok(Some(x)),
        None => steady(root, look)?,
    }
}

/// The bytes of a file; `None` when there is none.
pub fn read(p: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(p) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::io(p, "read", e)),
    }
}

fn put(tmp: &Path, target: &Path) -> Result<()> {
    if let Err(e) = fs::rename(tmp, target) {
        let _ = fs::remove_file(tmp);
        return Err(Error::io(target, "rename", e));
    }
    if let Some(dir) = target.parent() {
        sync_dir(dir)?;
    }
    Ok(())
}

/// `replace`, when `target` still holds `was`; `Ok(false)` when it does not, and then it is left as it is.
///
/// The two files change places in one step, and what came out is looked at: a file saved between a look and a rename
/// would go unseen. Where the file system cannot exchange, the file in place is taken away first (`take`), and the new
/// one put only where there is none.
pub fn replace_same(root: &Path, target: &Path, bytes: &[u8], was: &[u8]) -> Result<bool> {
    let holds = |p: &Path, what: &[u8]| fs::read(p).is_ok_and(|b| b == what);
    make_parents(target)?;
    let tmp = write_temp(root, bytes)?;
    let drop_tmp = || fs::remove_file(&tmp).map_err(|e| Error::io(&tmp, "remove", e));
    if !holds(target, was) {
        drop_tmp()?;
        return Ok(false);
    }
    match exchange(&tmp, target) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::Unsupported => {
            let same = match take(root, target, was)? {
                Some(true) => move_new(&tmp, target).map_err(|e| Error::io(target, "rename", e))?,
                Some(false) => {
                    put_back(root)?;
                    false
                }
                None => false,
            };
            if same {
                if let Some(dir) = target.parent() {
                    sync_dir(dir)?;
                }
            } else {
                drop_tmp()?;
            }
            // put back already, or a later save is in place, or ours is
            if turn(root)?.0 % 2 == 1 {
                let_go(root)?;
            }
            return Ok(same);
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            drop_tmp()?;
            return Ok(false);
        }
        Err(e) => {
            let _ = drop_tmp();
            return Err(Error::io(target, "exchange", e));
        }
    }
    let same = holds(&tmp, was);
    if !same {
        // what a person saved goes back; what comes out must be ours, or it is a later save, which stays
        let back = || exchange(&tmp, target).map_err(|e| Error::io(target, "exchange", e));
        back()?;
        if !holds(&tmp, bytes) {
            back()?;
        }
    }
    drop_tmp()?;
    if let Some(dir) = target.parent() {
        sync_dir(dir)?;
    }
    Ok(same)
}

#[cfg(test)]
thread_local! {
    /// Set by a test: this thread's files do not change places in one step, as on Windows.
    pub static NO_EXCHANGE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Let two files change places in one step. `Unsupported` where the file system cannot.
#[cfg(target_vendor = "apple")]
fn exchange(a: &Path, b: &Path) -> io::Result<()> {
    #[cfg(test)]
    if NO_EXCHANGE.get() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    use std::os::unix::ffi::OsStrExt;
    let a = std::ffi::CString::new(a.as_os_str().as_bytes())?;
    let b = std::ffi::CString::new(b.as_os_str().as_bytes())?;
    // SAFETY: both are NUL-terminated paths that live across the call
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } == 0 {
        return Ok(());
    }
    unsupported_as_such(io::Error::last_os_error())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn exchange(a: &Path, b: &Path) -> io::Result<()> {
    #[cfg(test)]
    if NO_EXCHANGE.get() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    use std::os::unix::ffi::OsStrExt;
    let a = std::ffi::CString::new(a.as_os_str().as_bytes())?;
    let b = std::ffi::CString::new(b.as_os_str().as_bytes())?;
    // SAFETY: both are NUL-terminated paths that live across the call
    let r =
        unsafe { libc::renameat2(libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), libc::RENAME_EXCHANGE as _) };
    if r == 0 {
        return Ok(());
    }
    unsupported_as_such(io::Error::last_os_error())
}

/// Windows has none: `ReplaceFileW` leaves an instant with no file that no reader is told of, and two at once fail.
#[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android")))]
fn exchange(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// The path under `root` of `rel` (NFC, `/` separated) as the disk spells it: a name written in NFD (by a copy from
/// macOS, a zip, rsync) is the same name (§5). macOS opens either form by the other; Linux and Windows do not, so
/// a segment not found as it is spelt is looked for in its folder by its NFC form. `rel` itself when no folder holds
/// another form (the path does not exist, or exists as spelt).
pub fn on_disk(root: &Path, rel: &str) -> String {
    if rel.is_ascii() || root.join(rel).exists() {
        return rel.to_string();
    }
    let mut dir = root.to_path_buf();
    let mut out: Vec<String> = Vec::new();
    for seg in rel.split('/') {
        let found = if dir.join(seg).exists() {
            seg.to_string()
        } else {
            let other = fs::read_dir(&dir).ok().and_then(|it| {
                it.filter_map(|x| x.ok())
                    .filter_map(|x| x.file_name().into_string().ok())
                    .find(|n| crate::key::nfc(n) == seg)
            });
            match other {
                Some(n) => n,
                None => return rel.to_string(),
            }
        };
        dir.push(&found);
        out.push(found);
    }
    out.join("/")
}

/// Remove `target`, then each folder above it that is left empty, up to (not including) `stop`.
pub fn remove(target: &Path, stop: &Path) -> Result<()> {
    fs::remove_file(target).map_err(|e| Error::io(target, "remove", e))?;
    prune(target, stop)
}

/// `remove`, when `target` still holds `was`; `Ok(false)` when it does not, and then it is left as it is. The file is
/// taken away whole first and looked at after, so that nothing saved meanwhile is removed unseen.
pub fn remove_same(root: &Path, target: &Path, stop: &Path, was: &[u8]) -> Result<bool> {
    match take(root, target, was)? {
        Some(true) => {
            let_go(root)?;
            prune(target, stop)?;
            Ok(true)
        }
        Some(false) => put_back(root).map(|()| false),
        None => Ok(false),
    }
}

/// Remove the folders above a removed file that are empty now, up to `stop`, and flush the one that is left.
fn prune(target: &Path, stop: &Path) -> Result<()> {
    let mut dir = target.parent();
    while let Some(d) = dir {
        if d == stop || !d.starts_with(stop) {
            break;
        }
        // remove_dir refuses a folder that is not empty, which is the test
        if fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
    if let Some(d) = dir {
        sync_dir(d)?;
    }
    Ok(())
}

/// What a walk of a collection folder found.
#[derive(Debug, Default)]
pub struct Walk {
    /// Record files, `(path relative to the root with `/`, key)`, in no particular order.
    pub records: Vec<(String, String)>,
    /// Symbolic links: never followed (§3).
    pub symlinks: Vec<String>,
}

/// Every `*.md` file under `root/folder` except `index.md` and entries whose name starts with a dot.
pub fn walk(root: &Path, folder: &str) -> Result<Walk> {
    let mut out = Walk::default();
    let top = root.join(folder);
    if !top.exists() {
        return Ok(out);
    }
    let mut stack = vec![(top, folder.to_string())];
    while let Some((dir, rel)) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|e| Error::io(&dir, "read_dir", e))?;
        for entry in entries {
            let entry = entry.map_err(|e| Error::io(&dir, "read_dir", e))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let ty = entry.file_type().map_err(|e| Error::io(&entry.path(), "stat", e))?;
            let r = format!("{rel}/{name}");
            if ty.is_symlink() {
                out.symlinks.push(r);
            } else if ty.is_dir() {
                stack.push((entry.path(), r));
            } else if let Some(key) = name.strip_suffix(".md")
                && name != "index.md"
            {
                // a name in NFD (a copy from macOS, a zip) is the key in NFC (§5)
                out.records.push((r, crate::key::nfc(key).into_owned()));
            }
        }
    }
    Ok(out)
}

/// A record file found by `walk_stat`.
#[derive(Debug)]
pub struct Found {
    /// Relative to the root, with `/`.
    pub rel: String,
    pub key: String,
    /// Size and mtime (ns), or `None` when the stat failed: the file is then read, which reports why.
    pub stat: Option<(u64, u128)>,
}

/// Size and mtime (ns) as the index records them.
pub fn stat_of(m: &fs::Metadata) -> Option<(u64, u128)> {
    let mtime = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    Some((m.len(), mtime))
}

/// `f` of each item, on several threads when there are many: reading and parsing files is one system call and
/// some work per file, which the file system and the cores do in parallel. The results keep the items' order.
pub fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    if threads == 1 || items.len() < 256 {
        return items.iter().map(&f).collect();
    }
    let chunk = items.len().div_ceil(threads);
    let f = &f;
    std::thread::scope(|sc| {
        let parts: Vec<_> =
            items.chunks(chunk).map(|c| sc.spawn(move || c.iter().map(f).collect::<Vec<R>>())).collect();
        parts.into_iter().flat_map(|h| h.join().unwrap_or_else(|p| std::panic::resume_unwind(p))).collect()
    })
}

/// `walk`, with each record file's stat. The stats run on several threads: a stat is one system call per file,
/// which the file system answers in parallel (measured on APFS: 100,000 files in 80 ms on 4 threads, 160 ms on
/// one, the same as one bulk read of the folder's attributes).
pub fn walk_stat(root: &Path, folder: &str) -> Result<(Vec<Found>, Vec<String>)> {
    steady(root, || walk_stat_now(root, folder))?
}

fn walk_stat_now(root: &Path, folder: &str) -> Result<(Vec<Found>, Vec<String>)> {
    let w = walk(root, folder)?;
    let mut found: Vec<Found> = w.records.into_iter().map(|(rel, key)| Found { rel, key, stat: None }).collect();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    let chunk = found.len().div_ceil(threads).max(1024);
    std::thread::scope(|sc| {
        for part in found.chunks_mut(chunk) {
            sc.spawn(move || {
                for f in part {
                    f.stat = fs::symlink_metadata(root.join(&f.rel)).ok().and_then(|m| stat_of(&m));
                }
            });
        }
    });
    Ok((found, w.symlinks))
}
