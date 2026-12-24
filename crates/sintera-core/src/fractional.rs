//! Fractional index keys for sibling order in tree collections.
//!
//! A key is a string over the 62 ASCII digits `0-9A-Za-z`, compared byte-wise, never ending in
//! `0`. Between any two keys there is always another, so moving a page writes one row.

const DIGITS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const BASE: usize = 62;

fn value(c: u8) -> Option<usize> {
    DIGITS.iter().position(|d| *d == c)
}

/// Whether `key` is a well-formed position key.
pub fn is_valid(key: &str) -> bool {
    !key.is_empty() && !key.ends_with('0') && key.bytes().all(|c| value(c).is_some())
}

/// A key strictly between `a` and `b`. `None` means the start or the end of the list.
///
/// # Panics
/// If `a >= b`, or either is not a valid key.
pub fn key_between(a: Option<&str>, b: Option<&str>) -> String {
    let a = a.unwrap_or("");
    if !a.is_empty() {
        assert!(is_valid(a), "invalid position key {a:?}");
    }
    if let Some(b) = b {
        assert!(is_valid(b), "invalid position key {b:?}");
        assert!(a < b, "position keys out of order: {a:?} >= {b:?}");
    }
    midpoint(a.as_bytes(), b.map(str::as_bytes))
}

/// The key after `last` (or the first key of an empty list). Appending repeatedly grows keys
/// by one character per ~60 appends, where repeated midpoints would grow one per append.
pub fn key_after(last: Option<&str>) -> String {
    let Some(last) = last else {
        return midpoint(b"", None);
    };
    assert!(is_valid(last), "invalid position key {last:?}");
    let bytes = last.as_bytes();
    for (i, c) in bytes.iter().enumerate() {
        let v = value(*c).expect("digit");
        if v + 1 < BASE {
            let mut out = String::from_utf8(bytes[..i].to_vec()).expect("ascii");
            out.push(DIGITS[v + 1] as char);
            return out;
        }
    }
    let mut out = last.to_owned();
    out.push_str(&midpoint(b"", None));
    out
}

fn midpoint(a: &[u8], b: Option<&[u8]>) -> String {
    if let Some(b) = b {
        // Shared prefix, reading a missing digit of `a` as 0.
        let mut n = 0;
        while n < b.len() && a.get(n).copied().unwrap_or(b'0') == b[n] {
            n += 1;
        }
        if n > 0 {
            let rest_a = if n < a.len() { &a[n..] } else { &[][..] };
            let mut out = String::from_utf8(b[..n].to_vec()).expect("ascii");
            out.push_str(&midpoint(rest_a, Some(&b[n..])));
            return out;
        }
    }
    let da = a.first().map(|c| value(*c).expect("digit")).unwrap_or(0);
    let db = b.map(|b| value(b[0]).expect("digit")).unwrap_or(BASE);
    if db - da > 1 {
        let mid = (da + db).div_ceil(2);
        return (DIGITS[mid] as char).to_string();
    }
    // Neighbouring digits.
    if let Some(b) = b
        && b.len() > 1
    {
        return (b[0] as char).to_string();
    }
    let mut out = (DIGITS[da] as char).to_string();
    let rest = if a.is_empty() { &[][..] } else { &a[1..] };
    out.push_str(&midpoint(rest, None));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_in_order() {
        let mut keys = vec![key_after(None)];
        for _ in 0..500 {
            let next = key_after(keys.last().map(String::as_str));
            assert!(is_valid(&next), "{next}");
            assert!(keys.last().unwrap().as_str() < next.as_str());
            keys.push(next);
        }
        // Appending grows keys slowly.
        assert!(keys.last().unwrap().len() <= 20, "{}", keys.last().unwrap());
    }

    #[test]
    fn inserts_between_repeatedly() {
        let lo = key_after(None);
        let mut hi = key_after(Some(&lo));
        for _ in 0..200 {
            let mid = key_between(Some(&lo), Some(&hi));
            assert!(is_valid(&mid), "{mid}");
            assert!(lo < mid && mid < hi, "{lo} < {mid} < {hi}");
            hi = mid;
        }
        let mut lo2 = lo.clone();
        let hi2 = key_after(Some(&lo));
        for _ in 0..200 {
            let mid = key_between(Some(&lo2), Some(&hi2));
            assert!(lo2 < mid && mid < hi2, "{lo2} < {mid} < {hi2}");
            lo2 = mid;
        }
    }

    #[test]
    fn inserts_before_first() {
        let mut first = key_after(None);
        for _ in 0..200 {
            let k = key_between(None, Some(&first));
            assert!(is_valid(&k) && k < first, "{k} < {first}");
            first = k;
        }
    }
}
