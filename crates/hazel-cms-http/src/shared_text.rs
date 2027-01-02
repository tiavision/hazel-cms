//! An entry's draft as people type in it together: a Yjs document that every open editor has a copy of.
//!
//! It has two maps. `data` holds the fields: a long text (Markdown or several lines) is a shared text, so that
//! edits in different places of it join; any other field is one value, where the last change wins. `place`
//! holds the parent and the type of a page. The admin's `live.ts` reads and writes the same.

use std::collections::HashMap;
use std::sync::Arc;

use hazel_cms_core::{FieldKind, Model};
use serde_json::{Map, Value};
use similar::{Algorithm, DiffOp};
use yrs::any::Number;
use yrs::updates::decoder::Decode;
use yrs::{
    Any, Doc, GetString, Map as _, MapRef, OffsetKind, Options, Out, ReadTxn, StateVector, Text, TextPrelim, Transact,
    Update,
};

const DATA: &str = "data";
const PLACE: &str = "place";

/// What a draft says.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Content {
    /// The fields that have a value.
    pub data: Map<String, Value>,
    pub parent_id: Option<String>,
    pub page_type: Option<String>,
}

impl Content {
    /// What an entry's draft says, its values as a shared text gives them back.
    pub fn of(m: &Model, e: &hazel_cms_core::Entry) -> Content {
        Content {
            data: e
                .data
                .iter()
                .filter(|(_, v)| !is_empty(v))
                .map(|(k, v)| (k.clone(), json_of(&any_of(v))))
                .collect(),
            parent_id: e.parent_id.clone().filter(|_| m.is_tree()),
            page_type: m.type_or_default(e.page_type.as_deref()),
        }
    }

    pub fn json(&self) -> Value {
        serde_json::json!({ "data": self.data, "parent_id": self.parent_id, "type": self.page_type })
    }

    /// Reads [`Content::json`].
    pub fn from_json(v: &Value) -> Content {
        let text = |k: &str| v[k].as_str().map(str::to_owned);
        Content {
            data: v["data"].as_object().cloned().unwrap_or_default(),
            parent_id: text("parent_id"),
            page_type: text("type"),
        }
    }

    fn place(&self) -> [(&'static str, Option<&str>); 2] {
        [
            ("parent_id", self.parent_id.as_deref()),
            ("type", self.page_type.as_deref()),
        ]
    }
}

/// An empty value counts as none, as in the admin's form.
fn is_empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

/// Whether two people can type in different places of the field at the same time.
fn is_long(f: &hazel_cms_core::model::Field) -> bool {
    f.kind == FieldKind::String && matches!(f.schema["x-cms-widget"].as_str(), Some("markdown" | "textarea"))
}

/// A change that could not be read or applied.
#[derive(Debug)]
pub(crate) struct BadUpdate;

pub(crate) struct SharedText {
    doc: Doc,
    data: MapRef,
    place: MapRef,
}

impl SharedText {
    fn empty() -> SharedText {
        let doc = Doc::with_options(Options {
            // Positions as JavaScript counts them.
            offset_kind: OffsetKind::Utf16,
            ..Options::default()
        });
        let data = doc.get_or_insert_map(DATA);
        let place = doc.get_or_insert_map(PLACE);
        SharedText { doc, data, place }
    }

    pub fn new(m: &Model, content: &Content) -> SharedText {
        let s = SharedText::empty();
        s.prepare(m);
        s.write(&Content::default(), content);
        s
    }

    pub fn load(state: &[u8]) -> Result<SharedText, BadUpdate> {
        let s = SharedText::empty();
        s.apply(state)?;
        Ok(s)
    }

    /// All of it, as one update.
    pub fn encode(&self) -> Vec<u8> {
        self.doc.transact().encode_diff_v1(&StateVector::default())
    }

    /// [`SharedText::apply`] for what a client sent.
    pub fn apply_from_client(&self, update: &[u8]) -> Result<bool, BadUpdate> {
        let known = self.doc.transact().state_vector();
        crate::shared_update::check(update, &known)?;
        self.apply(update)
    }

    /// Whether something waits for changes that never came. The check of what clients send leaves no such thing.
    pub fn is_waiting(&self) -> bool {
        self.doc.transact().has_missing_updates()
    }

    /// Whether there was something new in it.
    pub fn apply(&self, update: &[u8]) -> Result<bool, BadUpdate> {
        let update = Update::decode_v1(update).map_err(|_| BadUpdate)?;
        let mut txn = self.doc.transact_mut();
        txn.apply_update(update).map_err(|_| BadUpdate)?;
        txn.commit();
        Ok(txn.before_state() != txn.after_state() || !txn.delete_set().is_empty())
    }

    /// Makes a shared text of every long field that has none. Only the server does: two texts made for one field
    /// at the same time would not join.
    pub fn prepare(&self, m: &Model) -> Vec<u8> {
        self.change(|txn| {
            for f in m.fields.iter().filter(|f| is_long(f)) {
                let text = match self.data.get(txn, &f.name) {
                    Some(Out::YText(_)) => continue,
                    Some(Out::Any(Any::String(s))) => s.to_string(),
                    _ => String::new(),
                };
                self.data.insert(txn, f.name.as_str(), TextPrelim::new(text));
            }
        })
    }

    /// Removes what is no field of the model, and says whether there was any.
    pub fn drop_removed_fields(&self, m: &Model) -> bool {
        let mut txn = self.doc.transact_mut();
        let gone: Vec<String> = self
            .data
            .keys(&txn)
            .filter(|k| m.field(k).is_none())
            .map(str::to_owned)
            .collect();
        for k in &gone {
            self.data.remove(&mut txn, k);
        }
        !gone.is_empty()
    }

    pub fn content(&self, m: &Model) -> Content {
        let txn = self.doc.transact();
        let mut found: Map<String, Value> = self
            .data
            .iter(&txn)
            .filter_map(|(k, v)| match v {
                Out::YText(t) => Some((k.to_owned(), Value::String(t.get_string(&txn)))),
                Out::Any(a) => Some((k.to_owned(), json_of(&a))),
                _ => None,
            })
            .filter(|(_, v)| !is_empty(v))
            .collect();
        // In the model's order, as a map has none. What is no field stays, for the check of a save to name.
        let mut data = Map::new();
        for f in &m.fields {
            if let Some(v) = found.shift_remove(&f.name) {
                data.insert(f.name.clone(), v);
            }
        }
        let mut rest: Vec<_> = found.into_iter().collect();
        rest.sort_by(|a, b| a.0.cmp(&b.0));
        data.extend(rest);
        let place = |k: &str| match self.place.get(&txn, k) {
            Some(Out::Any(Any::String(s))) if !s.is_empty() => Some(s.to_string()),
            _ => None,
        };
        Content {
            data,
            parent_id: place("parent_id").filter(|_| m.is_tree()),
            page_type: m.type_or_default(place("type").as_deref()),
        }
    }

    /// Makes what differs between `from` and `to` a change of this text, and returns it as an update. Where a long
    /// text says what `from` says, only the words that differ are replaced.
    pub fn write(&self, from: &Content, to: &Content) -> Vec<u8> {
        self.change(|txn| {
            for k in keys(&from.data, &to.data) {
                let (a, b) = (from.data.get(k), to.data.get(k));
                if a == b {
                    continue;
                }
                match (self.data.get(txn, k), b) {
                    (Some(Out::YText(t)), None | Some(Value::String(_))) => {
                        let now = t.get_string(txn);
                        replace(txn, &t, &now, b.and_then(Value::as_str).unwrap_or(""));
                    }
                    (_, Some(v)) => {
                        self.data.insert(txn, k.as_str(), any_of(v));
                    }
                    (_, None) => {
                        self.data.remove(txn, k);
                    }
                }
            }
            for ((k, a), (_, b)) in from.place().into_iter().zip(to.place()) {
                if a != b {
                    self.place.insert(txn, k, b.unwrap_or("").to_owned());
                }
            }
        })
    }

    /// Takes in what was saved elsewhere: `base` is this text as of the last save it knows, which said `was`, and
    /// the entry says `is` now. What was typed here since stays, and its words join; of a field that is one
    /// value, the saved one wins. Returns the change.
    pub fn join(&self, base: &SharedText, was: &Content, is: &Content) -> Vec<u8> {
        let saved = base.write(was, is);
        self.change(|txn| {
            if let Ok(u) = Update::decode_v1(&saved) {
                let _ = txn.apply_update(u);
            }
            for k in keys(&was.data, &is.data) {
                let v = is.data.get(k);
                if was.data.get(k) == v {
                    continue;
                }
                match (self.data.get(txn, k), v) {
                    (Some(Out::YText(_)), _) => {}
                    (Some(Out::Any(now)), Some(v)) if json_of(&now) == *v => {}
                    (None, None) => {}
                    (_, Some(v)) => {
                        self.data.insert(txn, k.as_str(), any_of(v));
                    }
                    (_, None) => {
                        self.data.remove(txn, k);
                    }
                }
            }
            for ((k, a), (_, b)) in was.place().into_iter().zip(is.place()) {
                if a != b {
                    self.place.insert(txn, k, b.unwrap_or("").to_owned());
                }
            }
        })
    }

    /// Runs `f` as one change and returns it as an update.
    fn change(&self, f: impl FnOnce(&mut yrs::TransactionMut<'_>)) -> Vec<u8> {
        let mut txn = self.doc.transact_mut();
        let before = txn.state_vector();
        f(&mut txn);
        txn.encode_diff_v1(&before)
    }
}

fn keys<'a>(a: &'a Map<String, Value>, b: &'a Map<String, Value>) -> impl Iterator<Item = &'a String> {
    a.keys().chain(b.keys().filter(|k| !a.contains_key(*k)))
}

/// Replaces the words of `text`, which says `now`, that are different in `to`.
fn replace(txn: &mut yrs::TransactionMut<'_>, text: &yrs::TextRef, now: &str, to: &str) {
    use unicode_words as words;
    let (a, b) = (words(now), words(to));
    let len = |w: &[&str]| w.iter().map(|w| w.encode_utf16().count()).sum::<usize>() as u32;
    // A long rewrite is not worth more than a moment of looking for what stayed.
    let until = std::time::Instant::now() + std::time::Duration::from_millis(200);
    let mut at = 0;
    for op in similar::capture_diff_slices_deadline(Algorithm::Myers, &a, &b, Some(until)) {
        let (gone, new) = match op {
            DiffOp::Equal { old_index, len: n, .. } => {
                at += len(&a[old_index..old_index + n]);
                continue;
            }
            DiffOp::Delete { old_index, old_len, .. } => (old_index..old_index + old_len, 0..0),
            DiffOp::Insert { new_index, new_len, .. } => (0..0, new_index..new_index + new_len),
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => (old_index..old_index + old_len, new_index..new_index + new_len),
        };
        // The new words go in front of the old ones, so that what someone else writes right after the old ones at the
        // same time comes after the new ones too.
        if !new.is_empty() {
            text.insert(txn, at, &b[new.clone()].concat());
            at += len(&b[new]);
        }
        let gone = len(&a[gone]);
        if gone > 0 {
            text.remove_range(txn, at, gone);
        }
    }
}

/// The words of a text and everything between them, one after the other.
fn unicode_words(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_word = false;
    for (i, c) in s.char_indices() {
        let word = c.is_alphanumeric();
        if i > start && !(word && in_word) {
            out.push(&s[start..i]);
            start = i;
        }
        in_word = word;
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

fn json_of(a: &Any) -> Value {
    match a {
        Any::Null | Any::Undefined | Any::Buffer(_) => Value::Null,
        Any::Bool(b) => Value::Bool(*b),
        Any::Number(Number::Int(n)) => Value::from(*n),
        // JavaScript has one kind of number: 5 stays a whole one.
        Any::Number(Number::Float(n)) if n.fract() == 0.0 && n.abs() <= Number::F64_MAX_SAFE_INTEGER => {
            Value::from(*n as i64)
        }
        Any::Number(Number::Float(n)) => Value::from(*n),
        Any::String(s) => Value::String(s.to_string()),
        Any::Array(a) => a.iter().map(json_of).collect(),
        Any::Map(m) => {
            let mut all: Vec<_> = m.iter().map(|(k, v)| (k.clone(), json_of(v))).collect();
            all.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(all.into_iter().collect())
        }
    }
}

fn any_of(v: &Value) -> Any {
    match v {
        Value::Null => Any::Null,
        Value::Bool(b) => Any::Bool(*b),
        Value::Number(n) => match n.as_i64() {
            // As JavaScript would write it, so that both sides read the same.
            Some(i) if i.abs() <= Number::I64_MAX_SAFE_INTEGER => Any::Number(Number::Int(i)),
            _ => Any::Number(Number::Float(n.as_f64().unwrap_or_default())),
        },
        Value::String(s) => Any::String(s.as_str().into()),
        Value::Array(a) => Any::Array(a.iter().map(any_of).collect()),
        Value::Object(o) => Any::Map(Arc::new(
            o.iter().map(|(k, v)| (k.clone(), any_of(v))).collect::<HashMap<_, _>>(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model() -> Model {
        Model::from_yaml(
            "pages",
            "title_field: title\nfields:\n  title: { type: string }\n  body: { type: string, x-cms-widget: markdown }\n  \
             tags: { type: array, items: { type: string } }\n  size: { type: integer }\n  share: { type: number }\n",
        )
        .unwrap()
    }

    fn content(data: Value) -> Content {
        Content {
            data: data.as_object().unwrap().clone(),
            ..Content::default()
        }
    }

    #[test]
    fn says_what_it_was_made_of() {
        let m = model();
        let c = content(json!({ "title": "T", "body": "Ä 😀 b", "tags": ["x"], "size": 5, "share": 0.5 }));
        let s = SharedText::new(&m, &c);
        assert_eq!(s.content(&m), c);
        assert_eq!(SharedText::load(&s.encode()).unwrap().content(&m), c);
        assert!(SharedText::load(b"nonsense").is_err());
    }

    #[test]
    fn edits_of_one_text_join() {
        let m = model();
        let was = content(json!({ "body": "One two 😀 three four." }));
        let a = SharedText::new(&m, &was);
        let b = SharedText::load(&a.encode()).unwrap();
        let from_a = a.write(&was, &content(json!({ "body": "One 2 😀 three four." })));
        let from_b = b.write(&was, &content(json!({ "body": "One two 😀 three four, five." })));
        a.apply(&from_b).unwrap();
        b.apply(&from_a).unwrap();
        assert_eq!(a.content(&m).data["body"], "One 2 😀 three four, five.");
        assert_eq!(a.content(&m), b.content(&m));
    }

    #[test]
    fn a_save_from_elsewhere_joins_what_was_typed() {
        let m = model();
        let was = content(json!({ "title": "T", "body": "One two three.", "size": 1 }));
        let live = SharedText::new(&m, &was);
        let base = SharedText::load(&live.encode()).unwrap();
        live.write(
            &was,
            &content(json!({ "title": "Typed", "body": "One two three, four." })),
        );
        let is = content(json!({ "title": "Saved", "body": "1 two three.", "size": 1, "tags": ["x"] }));
        live.join(&base, &was, &is);
        let now = live.content(&m);
        assert_eq!(
            now,
            content(json!({ "title": "Saved", "body": "1 two three, four.", "tags": ["x"] }))
        );
        assert_eq!(base.content(&m), is);
        // and again, on top of that
        let later = content(json!({ "title": "Saved", "body": "1 two 3.", "size": 1, "tags": ["x"] }));
        live.join(&base, &is, &later);
        assert_eq!(live.content(&m).data["body"], "1 two 3, four.");
    }

    #[test]
    fn a_field_that_becomes_a_long_text_keeps_what_it_says() {
        let short = Model::from_yaml("p", "title_field: body\nfields:\n  body: { type: string }\n").unwrap();
        let c = content(json!({ "body": "Hello" }));
        let s = SharedText::new(&short, &c);
        s.prepare(&model());
        assert_eq!(s.content(&model()), c);
        assert!(matches!(s.data.get(&s.doc.transact(), "body"), Some(Out::YText(_))));
    }
}
