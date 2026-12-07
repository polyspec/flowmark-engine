//! Keys (design §5) and ranks (§7).

use std::time::{Duration, UNIX_EPOCH};

use flowmark::key::{self, check_user, is_rank, is_timekey, new_timekey, rank_between, time_part};
use proptest::prelude::*;

#[test]
fn user_keys() {
    for k in ["T14-1", "F1234", "v1.2.0", "a", "20260102-4237", "x.y.z", "conx", "index2", "A".repeat(128).as_str()] {
        assert_eq!(check_user(k), Ok(()), "{k}");
    }
    let refused = [
        ("", "key_syntax"),
        ("-a", "key_syntax"),
        (".a", "key_syntax"),
        ("a b", "key_syntax"),
        ("a/b", "key_syntax"),
        ("../x", "key_syntax"),
        ("a_b", "key_syntax"),
        ("한", "key_syntax"),
        ("a.", "key_dot"),
        ("a..b", "key_dot"),
        ("index", "key_reserved"),
        ("INDEX", "key_reserved"),
        ("con", "key_reserved"),
        ("Con.x", "key_reserved"),
        ("nul.tar.gz", "key_reserved"),
        ("com1", "key_reserved"),
        ("lpt9.a", "key_reserved"),
    ];
    for (k, rule) in refused {
        assert_eq!(check_user(k), Err(rule), "{k}");
    }
    assert_eq!(check_user(&"A".repeat(129)), Err("key_length"));
}

#[test]
fn time_parts() {
    assert_eq!(time_part(UNIX_EPOCH), "19700101-000000");
    assert_eq!(time_part(UNIX_EPOCH + Duration::from_secs(951_868_800)), "20000301-000000");
    assert_eq!(time_part(UNIX_EPOCH + Duration::from_secs(1_709_251_199)), "20240229-235959");
    assert_eq!(time_part(UNIX_EPOCH + Duration::from_secs(4_107_542_400)), "21000301-000000");
}

#[test]
fn timekeys() {
    let at = UNIX_EPOCH + Duration::from_secs(1_796_657_412);
    let k = new_timekey(at).unwrap();
    assert!(is_timekey(&k), "{k}");
    assert!(k.starts_with(&time_part(at)));
    assert_eq!(k, k.to_lowercase());
    assert_eq!(key::check(flowmark::schema::KeyKind::Time, &k), Ok(()));
    for bad in ["20261207-153012-K3F9Q2", "20261207-153012-k3f9qi", "20261207153012-k3f9q2", "20261207-153012-k3f9q"] {
        assert!(!is_timekey(bad), "{bad}");
    }
    let keys: std::collections::HashSet<String> = (0..1000).map(|_| new_timekey(at).unwrap()).collect();
    assert!(keys.len() > 990, "30 random bits: {} distinct of 1000", keys.len());
}

#[test]
fn ranks() {
    for r in ["1", "0i", "zz", "029"] {
        assert!(is_rank(r), "{r}");
    }
    for r in ["", "0", "10", "A", "a-"] {
        assert!(!is_rank(r), "{r}");
    }
    assert_eq!(rank_between(None, None).as_deref(), Some("i"));
    assert_eq!(rank_between(Some("i"), None).as_deref(), Some("r"));
    assert_eq!(rank_between(None, Some("1")).as_deref(), Some("0i"));
    assert_eq!(rank_between(Some("a"), Some("b")).as_deref(), Some("ai"));
    assert_eq!(rank_between(Some("z"), None).as_deref(), Some("zi"));
    assert_eq!(rank_between(Some("b"), Some("a")), None);
    assert_eq!(rank_between(Some("a"), Some("a")), None);
    assert_eq!(rank_between(Some("a0"), None), None);
}

fn rank() -> impl Strategy<Value = String> {
    "[0-9a-z]{0,6}[1-9a-z]"
}

proptest! {
    #[test]
    fn rank_between_lies_between(a in rank(), b in rank()) {
        let (lo, hi) = if a < b { (a, b) } else { (b, a) };
        prop_assume!(lo != hi);
        let m = rank_between(Some(&lo), Some(&hi)).unwrap();
        prop_assert!(is_rank(&m) && lo < m && m < hi, "{} {} {}", lo, m, hi);
        let after = rank_between(Some(&hi), None).unwrap();
        prop_assert!(is_rank(&after) && hi < after);
        let before = rank_between(None, Some(&lo)).unwrap();
        prop_assert!(is_rank(&before) && before < lo);
    }

    /// Inserting again and again between the same two neighbours keeps finding room.
    #[test]
    fn repeated_insertion(n in 1usize..60, left in any::<bool>()) {
        let (mut lo, mut hi) = ("a".to_string(), "b".to_string());
        for _ in 0..n {
            let m = rank_between(Some(&lo), Some(&hi)).unwrap();
            prop_assert!(lo < m && m < hi);
            if left { hi = m } else { lo = m }
        }
    }
}
