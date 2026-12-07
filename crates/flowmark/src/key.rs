//! Keys (design §5) and manual order (§7).

use std::time::{SystemTime, UNIX_EPOCH};

use crate::schema::KeyKind;

/// Names that Windows gives to devices (with any extension), and `index`, the collection's own file (§5).
const RESERVED: &[&str] = &[
    "index", "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9",
    "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Lower-case Crockford base32: no `i`, `l`, `o`, `u`, so a key read aloud or on a case-insensitive file system
/// is the same key.
const CROCKFORD: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

/// Why a user key is refused, if it is.
pub fn check_user(k: &str) -> Result<(), &'static str> {
    let mut c = k.chars();
    if !matches!(c.next(), Some(c) if c.is_ascii_alphanumeric())
        || !c.all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    {
        return Err("key_syntax");
    }
    if k.len() > 128 {
        return Err("key_length");
    }
    if k.ends_with('.') || k.contains("..") {
        return Err("key_dot");
    }
    let stem = k.split('.').next().unwrap_or(k).to_ascii_lowercase();
    if RESERVED.contains(&stem.as_str()) {
        return Err("key_reserved");
    }
    Ok(())
}

/// `YYYYMMDD-HHMMSS-xxxxxx`.
pub fn is_timekey(k: &str) -> bool {
    let b = k.as_bytes();
    b.len() == 22
        && b[8] == b'-'
        && b[15] == b'-'
        && b[..8].iter().chain(&b[9..15]).all(u8::is_ascii_digit)
        && b[16..].iter().all(|c| CROCKFORD.contains(c))
}

pub fn check(kind: KeyKind, k: &str) -> Result<(), &'static str> {
    match kind {
        KeyKind::User => check_user(k),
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

/// A new timekey: the time of `at` and 30 random bits. Uniqueness is settled by creating the file (§5).
pub fn new_timekey(at: SystemTime) -> Result<String, getrandom::Error> {
    let mut b = [0u8; 4];
    getrandom::fill(&mut b)?;
    let n = u32::from_le_bytes(b);
    let tail: String = (0..6).map(|i| CROCKFORD[(n >> (5 * i) & 31) as usize] as char).collect();
    Ok(format!("{}-{tail}", time_part(at)))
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
