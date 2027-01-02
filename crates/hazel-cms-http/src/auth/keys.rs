//! API keys: `hazel_<prefix>_<secret>`. The prefix finds the key; only the SHA-256 of the
//! secret is stored.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hazel_cms_core::Models;
use sha2::{Digest, Sha256};

pub const KEY_START: &str = "hazel_";

/// Random bytes as base64url.
pub fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("the OS random source works");
    URL_SAFE_NO_PAD.encode(buf)
}

pub fn sha256_hex(s: &str) -> String {
    hex(&Sha256::digest(s.as_bytes()))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A new key: `(prefix, secret, full key)`. The prefix is 10 characters of `[a-z0-9]`.
pub fn generate() -> (String, String, String) {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut buf = [0u8; 10];
    getrandom::fill(&mut buf).expect("the OS random source works");
    let prefix: String = buf
        .iter()
        .map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char)
        .collect();
    let secret = random_token(32);
    let key = format!("{KEY_START}{prefix}_{secret}");
    (prefix, secret, key)
}

/// Splits a presented key into `(prefix, secret)`.
pub fn parse(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix(KEY_START)?;
    let (prefix, secret) = rest.split_once('_')?;
    (!prefix.is_empty() && !secret.is_empty()).then_some((prefix, secret))
}

/// Compares two strings in time independent of where they differ.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Checks a scope list: `read:public`, `read:drafts`, `write:…`, `draft:…` and `comment:…`. Only a key that acts
/// for a person (`personal`) can have scopes for what is kept in spaces.
pub fn check_scopes(scopes: &[String], models: &Models, personal: bool) -> Result<(), String> {
    if scopes.is_empty() {
        return Err("give at least one scope".into());
    }
    for s in scopes {
        match s.as_str() {
            "read:public" | "read:drafts" | "write:*" | "write:media" | "draft:*" | "draft:media" | "comment:*"
            | "manage:models" => {}
            other => match ["write:", "draft:", "comment:"]
                .iter()
                .find_map(|p| other.strip_prefix(p))
            {
                Some(c) if models.get(c).is_some_and(|m| m.is_scoped()) && !personal => {
                    return Err(format!(
                        "`{s}`: `{c}` is kept in people's spaces; only an API key that acts for a person reaches it"
                    ));
                }
                Some(c) if s.starts_with("comment:") && models.get(c).is_some_and(|m| m.comments().is_none()) => {
                    return Err(format!("`{s}`: `{c}` takes no comments"));
                }
                Some(c) if models.get(c).is_some() => {}
                Some(c) => return Err(format!("`{s}`: there is no model `{c}`")),
                None => {
                    return Err(format!(
                        "unknown scope `{s}`; use read:public, read:drafts, write:*, write:media, write:<collection>, draft:*, draft:media, draft:<collection>, comment:*, comment:<collection> or manage:models"
                    ));
                }
            },
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip() {
        let (prefix, secret, key) = generate();
        assert_eq!(prefix.len(), 10);
        assert_eq!(parse(&key), Some((prefix.as_str(), secret.as_str())));
        assert_eq!(parse("hazel_x"), None);
        assert_eq!(parse("other_a_b"), None);
        assert_ne!(generate().2, key);
    }

    #[test]
    fn constant_time() {
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd"));
        assert!(!constant_time_eq("abc", "ab"));
    }
}
