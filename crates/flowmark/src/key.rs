//! Keys (design §5) and manual order (§7).

use std::time::{SystemTime, UNIX_EPOCH};

use crate::schema::KeyKind;

/// Names that Windows gives to devices (with any extension), and `index`, the collection's own file (§5). Windows
/// takes the superscript digits for `com` and `lpt` too.
const RESERVED: &[&str] = &[
    "index",
    "con",
    "prn",
    "aux",
    "nul",
    "com1",
    "com2",
    "com3",
    "com4",
    "com5",
    "com6",
    "com7",
    "com8",
    "com9",
    "lpt1",
    "lpt2",
    "lpt3",
    "lpt4",
    "lpt5",
    "lpt6",
    "lpt7",
    "lpt8",
    "lpt9",
    "com\u{b9}",
    "com\u{b2}",
    "com\u{b3}",
    "lpt\u{b9}",
    "lpt\u{b2}",
    "lpt\u{b3}",
];

/// Lower-case Crockford base32: no `i`, `l`, `o`, `u`, so a key read aloud or on a case-insensitive file system
/// is the same key.
const CROCKFORD: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

/// A character a key may hold besides `.` and `-` (§5): a letter, a digit or a combining mark of any script. Every
/// character that some file system refuses or reads otherwise (`/ \ : * ? " < > |`, controls, spaces, format
/// characters) is none of these.
pub fn is_key_char(c: char) -> bool {
    c.is_alphanumeric() || unicode_normalization::char::is_combining_mark(c)
}

/// A name in NFC, the one form a key has (§5): macOS keeps a name in the form it was given (NFD from a copy, a zip
/// or rsync), Linux and Windows keep any form as it is, and the two forms of one name are the same key.
pub fn nfc(s: &str) -> std::borrow::Cow<'_, str> {
    use unicode_normalization::{IsNormalized, UnicodeNormalization, is_nfc_quick};
    if s.is_ascii() || is_nfc_quick(s.chars()) == IsNormalized::Yes {
        std::borrow::Cow::Borrowed(s)
    } else {
        std::borrow::Cow::Owned(s.nfc().collect())
    }
}

/// A key as uniqueness compares it (§5): NFC, upper case, then lower case. Two keys equal here could be one file on
/// a file system that folds case (macOS, Windows), so a store holds at most one of them. Going through upper case
/// folds more than lower case alone (`ς` and `σ`, `ß` and `ss`): a fold that is too wide refuses a key that some
/// file system would have kept apart, which is safe; one too narrow would let two records share a file.
pub fn fold(k: &str) -> String {
    if k.is_ascii() { k.to_ascii_lowercase() } else { nfc(&nfc(k).to_uppercase().to_lowercase()).into_owned() }
}

/// Why a user key is refused, if it is.
pub fn check_user(k: &str) -> Result<(), &'static str> {
    let mut c = k.chars();
    if !matches!(c.next(), Some(c) if c.is_alphanumeric()) || !c.all(|c| is_key_char(c) || c == '.' || c == '-') {
        return Err("key_syntax");
    }
    if k.len() > 128 {
        return Err("key_length");
    }
    if k.ends_with('.') || k.contains("..") {
        return Err("key_dot");
    }
    if nfc(k) != k {
        return Err("key_nfc");
    }
    let stem = k.split('.').next().unwrap_or(k).to_lowercase();
    if RESERVED.contains(&stem.as_str()) {
        return Err("key_reserved");
    }
    Ok(())
}

/// The longest slug the engine makes, so that a numbered one stays within a key's 128 bytes.
pub const SLUG_MAX: usize = 64;

/// The key a `slugkey` record takes from its heading (§5): the heading in NFC and lower case, its letters, digits
/// and marks of any script kept, each run of other characters one `-`, at most `SLUG_MAX` bytes, cut at a `-` where
/// it can be and always on a character's boundary. An empty slug is `untitled`, and a reserved one takes `-1`, so
/// that the result is always a valid key.
pub fn slug(heading: &str) -> String {
    let lower = nfc(heading).to_lowercase();
    let mut out = String::new();
    for c in lower.chars() {
        if is_key_char(c) && !(out.is_empty() && !c.is_alphanumeric()) {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    if out.len() > SLUG_MAX {
        let mut end = SLUG_MAX;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        let cut = out[..end].rfind('-').filter(|&i| i > SLUG_MAX / 2).unwrap_or(end);
        out.truncate(cut);
    }
    while out.ends_with('-') {
        out.pop();
    }
    // lower case may decompose (`İ` is `i` and a dot above): the key is NFC
    let mut out = nfc(&out).into_owned();
    if out.is_empty() {
        out = "untitled".into();
    }
    if check_user(&out) == Err("key_reserved") {
        out.push_str("-1");
    }
    out
}

/// `YYYYMMDD-HHMMSS.ffffff-xxxx`, or the earlier `YYYYMMDD-HHMMSS-xxxxxx`, which stays valid (§5).
pub fn is_timekey(k: &str) -> bool {
    let b = k.as_bytes();
    let date = |b: &[u8]| b[8] == b'-' && b[..8].iter().chain(&b[9..15]).all(u8::is_ascii_digit);
    match b.len() {
        22 => date(b) && b[15] == b'-' && b[16..].iter().all(|c| CROCKFORD.contains(c)),
        27 => {
            date(b)
                && b[15] == b'.'
                && b[16..22].iter().all(u8::is_ascii_digit)
                && b[22] == b'-'
                && b[23..].iter().all(|c| CROCKFORD.contains(c))
        }
        _ => false,
    }
}

pub fn check(kind: KeyKind, k: &str) -> Result<(), &'static str> {
    match kind {
        KeyKind::User | KeyKind::Slug => check_user(k),
        KeyKind::Time if is_timekey(k) => Ok(()),
        KeyKind::Time => Err("timekey_syntax"),
    }
}

/// (year, month, day) of a count of days since 1970-01-01 (Howard Hinnant's civil_from_days).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// The time part of a timekey, `YYYYMMDD-HHMMSS`, in UTC.
pub fn time_part(at: SystemTime) -> String {
    let secs = at.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (y, m, d) = civil(secs.div_euclid(86_400));
    let s = secs.rem_euclid(86_400);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// Days since 1970-01-01 of a date (Howard Hinnant's days_from_civil).
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The seconds since 1970 of a time part `YYYYMMDD-HHMMSS`.
fn secs_of(t: &str) -> i64 {
    let n = |a: usize, b: usize| t[a..b].parse::<i64>().unwrap_or(0);
    days(n(0, 4), n(4, 6), n(6, 8)) * 86_400 + n(9, 11) * 3600 + n(11, 13) * 60 + n(13, 15)
}

/// The time of a timekey in microseconds since 1970, as the position a later key must pass: a key of the earlier
/// form sorts before every key of the later form in its second (`-` is before `.`), so it stands just before that
/// second's first microsecond.
fn micros_of(k: &str) -> i64 {
    let secs = secs_of(&k[..15]) * 1_000_000;
    if k.as_bytes()[15] == b'.' { secs + k[16..22].parse::<i64>().unwrap_or(0) } else { secs - 1 }
}

/// A new timekey: the time of `at` to the microsecond and 20 random bits (§5). `after` is the store's greatest
/// timekey: when `at` is not past it (keys made within a microsecond, or a clock set back), the new key takes the
/// microsecond after it, so that the keys the engine makes in a store are in the order they were made. Uniqueness
/// is settled by creating the file.
pub fn new_timekey(at: SystemTime, after: Option<&str>) -> Result<String, getrandom::Error> {
    let mut b = [0u8; 4];
    getrandom::fill(&mut b)?;
    let r = u32::from_le_bytes(b) & 0xf_ffff;
    let now = at.duration_since(UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0);
    let us = match after.filter(|a| is_timekey(a)) {
        Some(a) => now.max(micros_of(a) + 1),
        None => now,
    };
    let secs = UNIX_EPOCH + std::time::Duration::from_secs(us.div_euclid(1_000_000).max(0) as u64);
    let tail: String = (0..4).rev().map(|i| CROCKFORD[(r >> (5 * i) & 31) as usize] as char).collect();
    Ok(format!("{}.{:06}-{tail}", time_part(secs), us.rem_euclid(1_000_000)))
}

const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

/// `[0-9a-z]*[1-9a-z]`: a fraction in base 36 that does not end in zero, so every rank has one spelling (§7).
pub fn is_rank(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| DIGITS.contains(&c)) && !s.ends_with('0')
}

fn digit(s: &[u8], i: usize) -> usize {
    s.get(i).and_then(|c| DIGITS.iter().position(|d| d == c)).unwrap_or(0)
}

/// A rank strictly between `a` and `b` (`None` is the start or the end), or `None` when `a` is not below `b` or one
/// of them is not a rank. Moving a record between two others changes only that record (K2).
pub fn rank_between(a: Option<&str>, b: Option<&str>) -> Option<String> {
    let a = a.unwrap_or("");
    if (!a.is_empty() && !is_rank(a)) || b.is_some_and(|b| !is_rank(b)) || b.is_some_and(|b| a >= b) {
        return None;
    }
    Some(midpoint(a.as_bytes(), b.map(str::as_bytes)))
}

/// The midpoint of the fractions `0.a` and `0.b` (`b = None` is 1), with `a < b`.
fn midpoint(a: &[u8], b: Option<&[u8]>) -> String {
    if let Some(b) = b {
        // the common prefix, reading a missing digit of `a` as 0
        let n = b.iter().enumerate().take_while(|(i, c)| a.get(*i).copied().unwrap_or(b'0') == **c).count();
        if n > 0 {
            let rest = midpoint(a.get(n..).unwrap_or(&[]), Some(&b[n..]));
            return format!("{}{rest}", String::from_utf8_lossy(&b[..n]));
        }
    }
    let da = digit(a, 0);
    let db = b.map_or(36, |b| digit(b, 0));
    if db - da > 1 {
        return (DIGITS[(da + db).div_ceil(2)] as char).to_string();
    }
    match b {
        // b has digits after its first, so its first digit alone lies between a and b
        Some(b) if b.len() > 1 => (b[0] as char).to_string(),
        _ => format!("{}{}", DIGITS[da] as char, midpoint(a.get(1..).unwrap_or(&[]), None)),
    }
}
