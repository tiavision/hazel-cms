//! Checks a change that a client sent for a [`SharedText`](crate::shared_text::SharedText) before the library reads it.
//!
//! The library follows values as deep as they are nested, which a small message can make deeper than the stack, and
//! that ends the whole process: nothing can catch it. It also keeps, uncounted, what refers to changes it does not
//! have. So this reads the bytes first, without recursion, and lets through only what an editor of a page sends:
//! letters, values that can be stored, and deletions, all of them about what the text or the change itself has.
//!
//! The format is version 1 of Yjs updates.

use std::collections::HashMap;

use yrs::StateVector;
use yrs::block::ClientID;

use crate::shared_text::BadUpdate;

/// The deepest value: what `serde_json` can still read back as part of the kept content (128, less the two objects
/// around a field's value, less one). A request body that saves an entry has the same limit.
const MAX_DEPTH: usize = 125;

type Read<T> = Result<T, BadUpdate>;

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Read<&'a [u8]> {
        let (now, rest) = self.0.split_at_checked(n).ok_or(BadUpdate)?;
        self.0 = rest;
        Ok(now)
    }

    fn byte(&mut self) -> Read<u8> {
        Ok(self.take(1)?[0])
    }

    /// A number as JavaScript has them.
    fn number(&mut self) -> Read<u64> {
        let mut n = 0u64;
        for shift in (0..56).step_by(7) {
            let b = self.byte()?;
            n |= u64::from(b & 127) << shift;
            if b < 128 {
                return Ok(n);
            }
        }
        Err(BadUpdate)
    }

    fn short(&mut self) -> Read<u32> {
        u32::try_from(self.number()?).map_err(|_| BadUpdate)
    }

    /// How many of something follow, each of which takes at least a byte.
    fn count(&mut self) -> Read<usize> {
        let n = self.short()? as usize;
        if n > self.0.len() { Err(BadUpdate) } else { Ok(n) }
    }

    fn string(&mut self) -> Read<&'a str> {
        let n = self.count()?;
        std::str::from_utf8(self.take(n)?).map_err(|_| BadUpdate)
    }

    fn id(&mut self) -> Read<Id> {
        Ok((self.number()?, self.short()?))
    }

    /// Goes past one value.
    fn value(&mut self) -> Read<()> {
        // What is open: whether it is an object, and how many values are left in it.
        let mut open: Vec<(bool, usize)> = Vec::new();
        loop {
            match self.byte()? {
                120 | 121 | 126 | 127 => {}
                125 => {
                    let mut left = 10;
                    while self.byte()? >= 128 {
                        left -= 1;
                        if left == 0 {
                            return Err(BadUpdate);
                        }
                    }
                }
                124 => drop(self.take(4)?),
                122 | 123 => drop(self.take(8)?),
                119 => drop(self.string()?),
                116 => {
                    let n = self.count()?;
                    self.take(n)?;
                }
                kind @ (117 | 118) => {
                    if open.len() == MAX_DEPTH {
                        return Err(BadUpdate);
                    }
                    open.push((kind == 118, self.count()?));
                }
                _ => return Err(BadUpdate),
            }
            loop {
                match open.last_mut() {
                    None => return Ok(()),
                    Some((_, 0)) => drop(open.pop()),
                    Some((is_object, left)) => {
                        *left -= 1;
                        if *is_object {
                            self.string()?;
                        }
                        break;
                    }
                }
            }
        }
    }
}

/// Who made a change, and the how manieth of theirs it is.
type Id = (u64, u32);

/// Whether `update` is one that a text which has `known` can take in completely.
pub(crate) fn check(update: &[u8], known: &StateVector) -> Result<(), BadUpdate> {
    let known = |client: u64| known.get(&ClientID::new(client));
    let mut b = Bytes(update);
    // Up to where each client's changes are known, with those in here.
    let mut ends: HashMap<u64, u32> = HashMap::new();
    let mut needed: Vec<Id> = Vec::new();
    for _ in 0..b.count()? {
        let blocks = b.count()?;
        let client = b.number()?;
        let mut clock = b.short()?;
        let end = *ends.entry(client).or_insert_with(|| known(client));
        // Something is missing before it.
        if clock > end {
            return Err(BadUpdate);
        }
        for _ in 0..blocks {
            let len = block(&mut b, clock < known(client), &mut needed)?;
            clock = clock.checked_add(len).ok_or(BadUpdate)?;
        }
        ends.insert(client, end.max(clock));
    }
    let end = |client: u64| ends.get(&client).copied().unwrap_or_else(|| known(client));
    if needed.iter().any(|(client, clock)| *clock >= end(*client)) {
        return Err(BadUpdate);
    }
    for _ in 0..b.count()? {
        let client = b.number()?;
        for _ in 0..b.count()? {
            let (from, len) = (b.short()?, b.short()?);
            if from.checked_add(len).is_none_or(|to| to > end(client)) {
                return Err(BadUpdate);
            }
        }
    }
    if b.0.is_empty() { Ok(()) } else { Err(BadUpdate) }
}

/// Goes past one block and returns its length. `is_known`: the text has it already.
fn block(b: &mut Bytes<'_>, is_known: bool, needed: &mut Vec<Id>) -> Read<u32> {
    const ORIGIN: u8 = 0x80;
    const RIGHT_ORIGIN: u8 = 0x40;
    const PARENT_SUB: u8 = 0x20;
    let info = b.byte()?;
    // What was deleted, and is not even remembered.
    if info == 0 {
        return b.short();
    }
    for origin in [ORIGIN, RIGHT_ORIGIN] {
        if info & origin != 0 {
            needed.push(b.id()?);
        }
    }
    if info & (ORIGIN | RIGHT_ORIGIN) == 0 {
        match b.number()? {
            // A field, by its name.
            1 => {
                if !["data", "place"].contains(&b.string()?) || info & PARENT_SUB == 0 {
                    return Err(BadUpdate);
                }
            }
            0 => needed.push(b.id()?),
            _ => return Err(BadUpdate),
        }
        if info & PARENT_SUB != 0 {
            b.string()?;
        }
    }
    match info & 0x1f {
        // Deleted.
        1 => b.short(),
        // Letters, counted as JavaScript does.
        4 => Ok(b.string()?.encode_utf16().count() as u32),
        // A long text. Only the server makes them, so a new one is nothing an editor sends; one in the other, and so
        // on, would be too deep to delete.
        7 if is_known && b.byte()? == 2 => Ok(1),
        8 => {
            let n = b.count()?;
            for _ in 0..n {
                b.value()?;
            }
            Ok(n as u32)
        }
        _ => Err(BadUpdate),
    }
}

#[cfg(test)]
mod tests {
    use yrs::{Any, Doc, Map, MapRef, ReadTxn, Text, TextPrelim, TextRef, Transact};

    use super::*;

    fn doc() -> (Doc, MapRef, TextRef) {
        let doc = Doc::new();
        let data = doc.get_or_insert_map("data");
        let body = data.insert(&mut doc.transact_mut(), "body", TextPrelim::new("One two"));
        (doc, data, body)
    }

    fn all(doc: &Doc) -> Vec<u8> {
        doc.transact().encode_diff_v1(&StateVector::default())
    }

    /// `data.x`, set by client 77 to a value nested this deep.
    fn nested(depth: usize, is_object: bool) -> Vec<u8> {
        let mut u = vec![1, 1, 77, 0, 8 | 0x20, 1, 4];
        u.extend(b"data\x01x\x01");
        for _ in 0..depth {
            u.extend(if is_object { &[118, 1, 1, b'k'][..] } else { &[117, 1] });
        }
        u.extend([126, 0]);
        u
    }

    #[test]
    fn lets_through_what_an_editor_sends() {
        let (doc, data, body) = doc();
        let known = doc.transact().state_vector();
        // All of it again, and something new.
        assert!(check(&all(&doc), &known).is_ok());
        let update = {
            let mut txn = doc.transact_mut();
            body.insert(&mut txn, 3, " 😀é");
            body.remove_range(&mut txn, 0, 2);
            let value = r#"[1, -7, 0.5, 9007199254740991, null, true, false, "x", {"a": [2, {}], "b": []}]"#;
            data.insert(&mut txn, "tags", Any::from_json(value).unwrap());
            data.insert(&mut txn, "tags", "again");
            data.remove(&mut txn, "tags");
            txn.encode_update_v1()
        };
        assert!(check(&update, &known).is_ok());
        assert!(check(&all(&doc), &known).is_ok());
    }

    #[test]
    fn refuses_what_is_nested_too_deep() {
        let none = StateVector::default();
        for is_object in [false, true] {
            assert!(check(&nested(MAX_DEPTH, is_object), &none).is_ok());
            assert!(check(&nested(MAX_DEPTH + 1, is_object), &none).is_err());
            assert!(check(&nested(300_000, is_object), &none).is_err());
        }
    }

    #[test]
    fn refuses_new_shared_types_and_other_roots() {
        let (doc, data, _) = doc();
        let known = doc.transact().state_vector();
        data.insert(&mut doc.transact_mut(), "more", TextPrelim::new("x"));
        assert!(check(&all(&doc), &known).is_err());
        assert!(check(&all(&doc), &doc.transact().state_vector()).is_ok());

        let other = Doc::new();
        other
            .get_or_insert_map("other")
            .insert(&mut other.transact_mut(), "a", 1);
        assert!(check(&all(&other), &known).is_err());
        let text = other.get_or_insert_text("data");
        let before = other.transact().state_vector();
        text.insert(&mut other.transact_mut(), 0, "x");
        assert!(check(&other.transact().encode_diff_v1(&before), &before).is_err());
    }

    #[test]
    fn refuses_what_something_is_missing_for() {
        let (doc, _, body) = doc();
        let known = doc.transact().state_vector();
        body.insert(&mut doc.transact_mut(), 7, " three");
        let between = doc.transact().state_vector();
        let later = {
            let mut txn = doc.transact_mut();
            body.insert(&mut txn, 0, "Zero ");
            txn.encode_update_v1()
        };
        assert!(check(&later, &known).is_err());
        assert!(check(&later, &between).is_ok());
        let deleted = {
            let mut txn = doc.transact_mut();
            body.remove_range(&mut txn, 0, 2);
            txn.encode_update_v1()
        };
        assert!(check(&deleted, &between).is_err());
        // Cut off, or with more behind it.
        let whole = all(&doc);
        for n in 0..whole.len() {
            assert!(check(&whole[..n], &StateVector::default()).is_err());
        }
        assert!(check(&[&whole[..], &[0]].concat(), &doc.transact().state_vector()).is_err());
    }
}
