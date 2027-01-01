//! Full-text search: how text is indexed and queried for a configured language mode, and the
//! plain-text snippets with highlights that results carry.
//!
//! Three modes, as `search.mode` in the config:
//! - `default`: SQLite's `unicode61` tokenizer without diacritics; every query word matches as a
//!   prefix (`straß` finds `Straße`).
//! - `trigram`: substring matching for any language (words of three letters or more).
//! - a Snowball language such as `german`: words are stemmed in Rust when indexed and when
//!   queried, so `Häuser` finds `Haus`. Prefix matching on the stems stays on.
//!
//! Every query word is quoted, so what a user types is never FTS5 syntax.

use rust_stemmers::{Algorithm, Stemmer};
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchMode {
    #[default]
    Default,
    Trigram,
    Stemmed(Algorithm),
}

const LANGUAGES: &[(&str, Algorithm)] = &[
    ("arabic", Algorithm::Arabic),
    ("danish", Algorithm::Danish),
    ("dutch", Algorithm::Dutch),
    ("english", Algorithm::English),
    ("finnish", Algorithm::Finnish),
    ("french", Algorithm::French),
    ("german", Algorithm::German),
    ("greek", Algorithm::Greek),
    ("hungarian", Algorithm::Hungarian),
    ("italian", Algorithm::Italian),
    ("norwegian", Algorithm::Norwegian),
    ("portuguese", Algorithm::Portuguese),
    ("romanian", Algorithm::Romanian),
    ("russian", Algorithm::Russian),
    ("spanish", Algorithm::Spanish),
    ("swedish", Algorithm::Swedish),
    ("tamil", Algorithm::Tamil),
    ("turkish", Algorithm::Turkish),
];

impl SearchMode {
    /// The name in the config.
    pub fn name(&self) -> &'static str {
        match self {
            SearchMode::Default => "default",
            SearchMode::Trigram => "trigram",
            SearchMode::Stemmed(a) => LANGUAGES
                .iter()
                .find(|(_, x)| x == a)
                .map(|(n, _)| *n)
                .unwrap_or("default"),
        }
    }

    /// What the index is made with, stored beside it: another one than stored has it rebuilt on start. That is the
    /// mode and, for a language, the version of its stemming rules: count it up when an update of `rust-stemmers`
    /// changes stems, since the words in the index would no longer be those that are looked for.
    pub fn index_name(&self) -> String {
        match self {
            SearchMode::Stemmed(_) => format!("{} 2", self.name()),
            _ => self.name().to_owned(),
        }
    }

    /// The FTS5 tokenizer of the index.
    pub fn tokenizer(&self) -> &'static str {
        match self {
            SearchMode::Trigram => "trigram",
            _ => "unicode61 remove_diacritics 2",
        }
    }

    /// The text to put in the index for `text`: stems for a language mode, else the text.
    pub fn index_text(&self, text: &str) -> String {
        match self {
            SearchMode::Stemmed(a) => {
                let stemmer = Stemmer::create(*a);
                words(text)
                    .map(|(_, w)| stemmer.stem(&w.to_lowercase()).into_owned())
                    .collect::<Vec<_>>()
                    .join(" ")
            }
            _ => text.to_owned(),
        }
    }

    /// The query words, as the index sees them (stemmed in a language mode, lower case).
    pub fn query_terms(&self, q: &str) -> Vec<String> {
        match self {
            SearchMode::Trigram => q
                .split_whitespace()
                .filter(|t| t.chars().count() >= 3)
                .map(str::to_lowercase)
                .collect(),
            SearchMode::Stemmed(a) => {
                let stemmer = Stemmer::create(*a);
                words(q)
                    .map(|(_, w)| stemmer.stem(&w.to_lowercase()).into_owned())
                    .filter(|s| !s.is_empty())
                    .collect()
            }
            SearchMode::Default => words(q).map(|(_, w)| w.to_lowercase()).collect(),
        }
    }

    /// The FTS5 `MATCH` expression for what a user typed, or `None` when it has no words.
    /// Every word is quoted; all must match.
    pub fn match_expr(&self, q: &str) -> Option<String> {
        let terms = self.query_terms(q);
        if terms.is_empty() {
            return None;
        }
        let star = if *self == SearchMode::Trigram { "" } else { "*" };
        Some(
            terms
                .iter()
                .map(|t| format!("\"{}\"{star}", t.replace('"', "\"\"")))
                .collect::<Vec<_>>()
                .join(" "),
        )
    }

    /// A snippet of `text` around what `q` matches: at most about `max` characters, with the
    /// matched words marked. `None` when nothing in `text` matches.
    pub fn snippet(&self, text: &str, q: &str, max: usize) -> Option<Snippet> {
        let terms = self.query_terms(q);
        if terms.is_empty() {
            return None;
        }
        let hits = self.hits(text, &terms);
        let first = hits.first()?.clone();
        // The window: from a little before the first hit, ending at a word boundary.
        let before = max / 4;
        let mut start = first.start;
        let mut taken = 0;
        while start > 0 && taken < before {
            start = prev_boundary(text, start);
            taken += 1;
        }
        if start > 0 {
            // Start at a word.
            if let Some(i) = text[..start].rfind(char::is_whitespace)
                && first.start - i <= before * 2
            {
                start = i + 1;
            }
        }
        let mut end = start;
        let mut n = 0;
        while end < text.len() && n < max {
            end = next_boundary(text, end);
            n += 1;
        }
        if end < text.len()
            && let Some(i) = text[first.end.max(start)..end].rfind(char::is_whitespace)
        {
            end = first.end.max(start) + i;
        }
        let mut s = String::new();
        let lead = start > 0;
        if lead {
            s.push('…');
        }
        let base = s.len();
        s.push_str(text[start..end].trim_end());
        let trail = end < text.len();
        let body_end = s.len();
        if trail {
            s.push('…');
        }
        let ranges: Vec<(usize, usize)> = hits
            .iter()
            .filter(|h| h.start >= start && h.end <= end)
            .map(|h| (base + h.start - start, (base + h.end - start).min(body_end)))
            .filter(|(a, b)| a < b)
            .collect();
        Some(Snippet::new(s, &ranges))
    }

    /// The byte ranges in `text` that the query terms match.
    fn hits(&self, text: &str, terms: &[String]) -> Vec<std::ops::Range<usize>> {
        match self {
            SearchMode::Trigram => {
                let folded = fold_lower(text);
                let mut out = Vec::new();
                for t in terms {
                    let ft = fold_lower(t);
                    for (i, _) in folded.text.match_indices(&ft.text) {
                        if let (Some(a), Some(b)) = (folded.map.get(i), folded.map.get(i + ft.text.len() - 1)) {
                            let end = b + text[*b..].chars().next().map_or(1, char::len_utf8);
                            out.push(*a..end);
                        }
                    }
                }
                out.sort_by_key(|r| r.start);
                out
            }
            SearchMode::Stemmed(a) => {
                let stemmer = Stemmer::create(*a);
                words(text)
                    .filter(|(_, w)| {
                        let s = stemmer.stem(&w.to_lowercase()).into_owned();
                        terms.iter().any(|t| s.starts_with(t.as_str()))
                    })
                    .map(|(i, w)| i..i + w.len())
                    .collect()
            }
            SearchMode::Default => {
                let terms: Vec<String> = terms.iter().map(|t| fold_lower(t).text).collect();
                words(text)
                    .filter(|(_, w)| {
                        let f = fold_lower(w).text;
                        terms.iter().any(|t| f.starts_with(t.as_str()))
                    })
                    .map(|(i, w)| i..i + w.len())
                    .collect()
            }
        }
    }
}

impl std::str::FromStr for SearchMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let s = s.trim().to_ascii_lowercase();
        match s.as_str() {
            "" | "default" => Ok(SearchMode::Default),
            "trigram" => Ok(SearchMode::Trigram),
            name => LANGUAGES
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, a)| SearchMode::Stemmed(*a))
                .ok_or_else(|| {
                    format!(
                        "unknown search mode `{name}`: use `default`, `trigram` or a language ({})",
                        LANGUAGES.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
                    )
                }),
        }
    }
}

/// The words of `text` (runs of letters and digits) with their byte offsets.
fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices() {
        if c.is_alphanumeric() {
            start.get_or_insert(i);
        } else if let Some(s) = start.take() {
            out.push((s, &text[s..i]));
        }
    }
    if let Some(s) = start {
        out.push((s, &text[s..]));
    }
    out.into_iter()
}

fn prev_boundary(s: &str, i: usize) -> usize {
    s[..i].char_indices().next_back().map_or(0, |(j, _)| j)
}

fn next_boundary(s: &str, i: usize) -> usize {
    s[i..].chars().next().map_or(s.len(), |c| i + c.len_utf8())
}

/// Lower-cased text without diacritics, with the source offset of each byte.
struct Folded {
    text: String,
    map: Vec<usize>,
}

fn fold_char(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'ď' => 'd',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' => 'i',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => 'o',
        'ř' => 'r',
        'ś' | 'š' | 'ş' => 's',
        'ť' | 'ţ' => 't',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' | 'ų' => 'u',
        'ý' | 'ÿ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        'ł' => 'l',
        c => c,
    }
}

fn fold_lower(s: &str) -> Folded {
    let mut text = String::with_capacity(s.len());
    let mut map = Vec::with_capacity(s.len());
    for (i, c) in s.char_indices() {
        for l in c.to_lowercase() {
            let f = fold_char(l);
            let before = text.len();
            text.push(f);
            map.extend(std::iter::repeat_n(i, text.len() - before));
        }
    }
    Folded { text, map }
}

/// A plain-text snippet and where its matches are.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Snippet {
    pub text: String,
    /// `[start, end]` pairs in UTF-16 code units, as JavaScript strings count.
    pub highlights: Vec<[usize; 2]>,
    /// The snippet cut at the highlights, for templates without string slicing.
    pub parts: Vec<SnippetPart>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SnippetPart {
    pub text: String,
    pub hit: bool,
}

impl Snippet {
    fn new(text: String, ranges: &[(usize, usize)]) -> Snippet {
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for &(a, b) in ranges {
            match merged.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        let u16_at = |i: usize| text[..i].encode_utf16().count();
        let highlights = merged.iter().map(|(a, b)| [u16_at(*a), u16_at(*b)]).collect();
        let mut parts = Vec::new();
        let mut at = 0;
        for (a, b) in &merged {
            if *a > at {
                parts.push(SnippetPart {
                    text: text[at..*a].to_owned(),
                    hit: false,
                });
            }
            parts.push(SnippetPart {
                text: text[*a..*b].to_owned(),
                hit: true,
            });
            at = *b;
        }
        if at < text.len() {
            parts.push(SnippetPart {
                text: text[at..].to_owned(),
                hit: false,
            });
        }
        Snippet {
            text,
            highlights,
            parts,
        }
    }
}

/// The text of a field value for the index: strings as they are (Markdown as plain text),
/// arrays of strings joined by spaces, anything else left out.
pub fn field_text(value: &Value, markdown: bool) -> String {
    match value {
        Value::String(s) if markdown => crate::markdown::plain_text(s),
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "),
        _ => String::new(),
    }
}

/// How a model's fields are searched: weight 1 (`x-cms-search: true`) goes to the body, 2 or
/// more to the lead; the title field is always searched with the highest weight.
pub fn field_weight(schema: &Value) -> Option<u32> {
    match schema.get("x-cms-search")? {
        Value::Bool(true) => Some(1),
        Value::Number(n) => n.as_u64().filter(|n| *n > 0).map(|n| n.min(10) as u32),
        _ => None,
    }
}

/// The bm25 weights of the title, lead and body columns.
pub const COLUMN_WEIGHTS: (f64, f64, f64) = (10.0, 3.0, 1.0);

/// A summary for debugging and tests.
pub fn describe(mode: SearchMode) -> Value {
    json!({ "mode": mode.name(), "tokenizer": mode.tokenizer() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_are_quoted_words() {
        let m = SearchMode::Default;
        assert_eq!(
            m.match_expr("foo \"bar\" OR title:x").unwrap(),
            "\"foo\"* \"bar\"* \"or\"* \"title\"* \"x\"*"
        );
        assert_eq!(m.match_expr(" - ! "), None);
        let g: SearchMode = "german".parse().unwrap();
        assert_eq!(g.match_expr("Häuser").unwrap(), "\"haus\"*");
        assert_eq!(g.index_text("Die Häuser am See"), "die haus am see");
        let t = SearchMode::Trigram;
        assert_eq!(t.match_expr("ab straße").unwrap(), "\"straße\"");
        assert!("klingon".parse::<SearchMode>().is_err());
        // An index with the stems of an older version is made anew.
        assert_eq!((g.name(), g.index_name().as_str()), ("german", "german 2"));
        assert_eq!(m.index_name(), "default");
        assert_eq!(g.match_expr("abgebildet").unwrap(), "\"abgebild\"*");
    }

    #[test]
    fn snippets_mark_hits() {
        let text = "Wir bauen Häuser. Das Haus am See ist alt, und die Straße davor auch.";
        // Prefixes without diacritics: `haus` finds `Häuser`, as unicode61 does.
        let s = SearchMode::Default.snippet(text, "haus strasse", 200).unwrap();
        assert_eq!(
            s.parts
                .iter()
                .filter(|p| p.hit)
                .map(|p| p.text.as_str())
                .collect::<Vec<_>>(),
            ["Häuser", "Haus"]
        );
        let g: SearchMode = "german".parse().unwrap();
        let s = g.snippet(text, "häuser", 200).unwrap();
        assert_eq!(
            s.parts
                .iter()
                .filter(|p| p.hit)
                .map(|p| p.text.as_str())
                .collect::<Vec<_>>(),
            ["Häuser", "Haus"]
        );
        assert_eq!(s.highlights[0], [10, 16]);
        let s = SearchMode::Trigram.snippet(text, "aße", 200).unwrap();
        assert_eq!(
            s.parts
                .iter()
                .filter(|p| p.hit)
                .map(|p| p.text.as_str())
                .collect::<Vec<_>>(),
            ["aße"]
        );
        let long = format!("{} needle {}", "word ".repeat(100), "more ".repeat(100));
        let s = SearchMode::Default.snippet(&long, "needle", 80).unwrap();
        assert!(s.text.starts_with('…') && s.text.ends_with('…'), "{}", s.text);
        assert!(s.text.chars().count() < 100);
    }
}
