use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Lifecycle state of an entry. `archived` is reserved by the schema and unused in v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryStatus {
    Draft,
    Published,
    Archived,
}

impl EntryStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            EntryStatus::Draft => "draft",
            EntryStatus::Published => "published",
            EntryStatus::Archived => "archived",
        }
    }
}

impl std::str::FromStr for EntryStatus {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "draft" => Ok(Self::Draft),
            "published" => Ok(Self::Published),
            "archived" => Ok(Self::Archived),
            other => Err(format!("unknown status `{other}`")),
        }
    }
}

/// One stored entry: its working draft (`data`), its published copy, and the system columns.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// The entry's id, shared by all its language variants.
    pub id: String,
    /// The language of this variant; empty for models that are not localized.
    pub locale: String,
    /// The store's key for this variant (the entry id for the first variant). Internal.
    pub row_id: String,
    pub collection: String,
    pub slug: Option<String>,
    pub status: EntryStatus,
    /// The working draft.
    pub data: Map<String, Value>,
    /// The last published copy, if any.
    pub published: Option<Map<String, Value>>,
    /// Increments on every save of `data`.
    pub rev: i64,
    /// The `rev` that was published.
    pub published_rev: Option<i64>,
    pub parent_id: Option<String>,
    pub position: Option<String>,
    pub path: Option<String>,
    pub created_by: String,
    pub updated_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub published_at: Option<String>,
    /// The slug, parent and tree path as of the last publish: what the public API serves, so a
    /// draft can be renamed or moved without changing the public URL until it is published.
    pub published_slug: Option<String>,
    pub published_parent_id: Option<String>,
    pub published_path: Option<String>,
    /// The published copy's Markdown fields as parsed trees, JSON (`{"parser": 1, "fields": …}`).
    pub published_md: Option<String>,
    /// Trees with page types: the draft's type, and the type it was published as.
    pub page_type: Option<String>,
    pub published_page_type: Option<String>,
    /// A scheduled publish and unpublish of this variant, and who set them (the publish runs as
    /// them).
    pub publish_at: Option<String>,
    pub unpublish_at: Option<String>,
    pub schedule_by: Option<String>,
    /// Why the last scheduled publish or unpublish did not happen: `{ op, at, message, errors }`.
    pub schedule_failed: Option<Value>,
    /// Kept in a space: whether everyone may read what is published of it, not only the people in the
    /// space. The same for all its languages. Means nothing in other collections.
    pub is_public: bool,
}

impl Entry {
    /// The entry as those see it who read it without editing: its published copy in place of the draft.
    /// `None` when there is none.
    pub fn as_published(&self) -> Option<Entry> {
        let data = self.published.clone()?;
        Some(Entry {
            data,
            slug: self.published_slug.clone(),
            parent_id: self.published_parent_id.clone(),
            path: self.published_path.clone(),
            page_type: self.published_page_type.clone().or_else(|| self.page_type.clone()),
            rev: self.published_rev.unwrap_or(self.rev),
            updated_at: self.published_at.clone().unwrap_or_else(|| self.created_at.clone()),
            publish_at: None,
            unpublish_at: None,
            schedule_by: None,
            schedule_failed: None,
            ..self.clone()
        })
    }

    /// Whether the draft differs from the published copy.
    pub fn has_unpublished_changes(&self) -> bool {
        match (&self.published, self.published_rev) {
            (Some(_), Some(rev)) => rev != self.rev,
            _ => false,
        }
    }
}

/// A new ULID, the id format of every entry.
pub fn new_id() -> String {
    ulid::Ulid::generate().to_string()
}

/// Every id-shaped run of characters in `text`, in upper case, added to `out`: what may be a
/// reference to an entry or a media item, wherever it stands (a field, a URL in Markdown).
pub fn collect_ids(text: &str, out: &mut std::collections::HashSet<String>) {
    let bytes = text.as_bytes();
    let mut run = 0;
    for (i, b) in bytes.iter().enumerate() {
        let upper = b.to_ascii_uppercase();
        let fits =
            upper.is_ascii_digit() || (upper.is_ascii_uppercase() && !matches!(upper, b'I' | b'L' | b'O' | b'U'));
        run = if fits { run + 1 } else { 0 };
        if run >= 26 {
            out.insert(text[i - 25..=i].to_ascii_uppercase());
        }
    }
}

/// `text` with every accented letter as one character: `ö`, not an `o` and the two dots after it, as file names from
/// a Mac often have it. Both look the same, but they are not equal.
pub fn composed(text: &str) -> Cow<'_, str> {
    use unicode_normalization::{UnicodeNormalization, is_nfc};
    if is_nfc(text) {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.nfc().collect())
    }
}

/// A URL slug from free text: lowercase ASCII letters and digits joined by single hyphens.
/// Common Latin accents and German umlauts are transliterated; other characters separate words.
/// A text that leaves nothing that way is spelled out: emoji by their names, other scripts in Latin
/// letters. Empty when there is still nothing (only punctuation, say).
pub fn slugify(text: &str) -> String {
    let text = composed(text);
    let slug = latin_slug(&text);
    if slug.is_empty() {
        latin_slug(&spell_out(&text))
    } else {
        slug
    }
}

/// Whether [`slugify`] has to spell the text out: it has no letter or digit a slug keeps. Such
/// slugs are approximate, so different texts may share one.
pub fn slug_is_spelled_out(text: &str) -> bool {
    latin_slug(text).is_empty()
}

/// Emoji as their English names, everything else in ASCII as well as it goes.
fn spell_out(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        // An emoji may be several characters (skin tones, families, flags): the longest that is one.
        // None has more than 10.
        let emoji = (!c.is_ascii())
            .then(|| {
                let ends: Vec<usize> = rest.char_indices().map(|(i, c)| i + c.len_utf8()).take(10).collect();
                ends.into_iter()
                    .rev()
                    .find_map(|end| emojis::get(&rest[..end]).map(|e| (e, end)))
            })
            .flatten();
        match emoji {
            Some((e, end)) => {
                out.push(' ');
                let plain = e.with_skin_tone(emojis::SkinTone::Default).unwrap_or(e);
                out.push_str(plain.name());
                out.push(' ');
                rest = &rest[end..];
            }
            None => {
                // Up to the next character that may start an emoji: words are read as a whole.
                let end = rest
                    .char_indices()
                    .skip(1)
                    .find(|&(i, _)| {
                        emojis::get(&rest[i..i + rest[i..].chars().next().map_or(0, char::len_utf8)]).is_some()
                    })
                    .map_or(rest.len(), |(i, _)| i);
                out.push_str(&deunicode::deunicode(&rest[..end]));
                rest = &rest[end..];
            }
        }
    }
    out
}

fn latin_slug(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_dash = false;
    for c in text.chars() {
        let mapped: Option<&str> = match c {
            'a'..='z' | '0'..='9' => None,
            'A'..='Z' => None,
            'ä' | 'Ä' => Some("ae"),
            'ö' | 'Ö' => Some("oe"),
            'ü' | 'Ü' => Some("ue"),
            'ß' => Some("ss"),
            'à' | 'á' | 'â' | 'ã' | 'å' | 'À' | 'Á' | 'Â' | 'Ã' | 'Å' => Some("a"),
            'ç' | 'Ç' => Some("c"),
            'è' | 'é' | 'ê' | 'ë' | 'È' | 'É' | 'Ê' | 'Ë' => Some("e"),
            'ì' | 'í' | 'î' | 'ï' | 'Ì' | 'Í' | 'Î' | 'Ï' => Some("i"),
            'ñ' | 'Ñ' => Some("n"),
            'ò' | 'ó' | 'ô' | 'õ' | 'ø' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ø' => Some("o"),
            'ù' | 'ú' | 'û' | 'Ù' | 'Ú' | 'Û' => Some("u"),
            'ý' | 'ÿ' | 'Ý' => Some("y"),
            _ => Some(""),
        };
        match mapped {
            None => {
                if pending_dash && !out.is_empty() {
                    out.push('-');
                }
                pending_dash = false;
                out.push(c.to_ascii_lowercase());
            }
            Some("") => pending_dash = true,
            Some(s) => {
                if pending_dash && !out.is_empty() {
                    out.push('-');
                }
                pending_dash = false;
                out.push_str(s);
            }
        }
    }
    out.truncate(120);
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// Applies a PATCH to entry data: each key of `patch` replaces the field, and `null` removes it.
pub fn merge_data(data: &mut Map<String, Value>, patch: Map<String, Value>) {
    for (k, v) in patch {
        if v.is_null() {
            data.remove(&k);
        } else {
            data.insert(k, v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn slugs() {
        assert_eq!(slugify("Hello, World!"), "hello-world");
        assert_eq!(slugify("  Setup on Linux  "), "setup-on-linux");
        assert_eq!(slugify("Über Größe"), "ueber-groesse");
        // The same, as a Mac writes it in file names.
        assert_eq!(slugify("U\u{308}ber Gro\u{308}ße"), "ueber-groesse");
        assert_eq!(slugify("C++ & Rust 2026"), "c-rust-2026");
        assert_eq!(slugify("!!!"), "");
    }

    #[test]
    fn slugs_spelled_out() {
        for (text, slug) in [
            ("👋", "waving-hand"),
            ("👋🏽", "waving-hand"),
            ("⭐", "star"),
            ("☀️", "sun"),
            ("❤", "red-heart"),
            ("🎄🎁", "christmas-tree-wrapped-gift"),
            ("👨‍👩‍👧", "family-man-woman-girl"),
            ("🇩🇪", "flag-germany"),
            ("Привет мир", "privet-mir"),
            ("👋 Привет", "waving-hand-privet"),
            ("北京", "bei-jing"),
            ("Ελλάδα", "ellada"),
            // Whatever has a slug of its own keeps it.
            ("👋 Welcome", "welcome"),
            ("2026 北京", "2026"),
            ("\u{200d}\u{fe0f}", ""),
        ] {
            assert_eq!(slugify(text), slug, "{text}");
        }
        assert!(slug_is_spelled_out("👋") && slug_is_spelled_out("!!!"));
        assert!(!slug_is_spelled_out("👋 Welcome"));
        assert!(slugify(&"北".repeat(500)).len() <= 120);
    }

    #[test]
    fn merge() {
        let mut d = json!({"a": 1, "b": 2}).as_object().unwrap().clone();
        merge_data(&mut d, json!({"b": null, "c": 3}).as_object().unwrap().clone());
        assert_eq!(Value::Object(d), json!({"a": 1, "c": 3}));
    }
}
