//! Full-text search: how text is indexed and queried for a configured language mode, and the
//! plain-text snippets with highlights that results carry.
//!
//! Four modes, as `search.mode` in the config:
//! - `default`: SQLite's `unicode61` tokenizer without diacritics; every query word matches as a
//!   prefix (`straß` finds `Straße`).
//! - `trigram`: substring matching for any language (words of three letters or more).
//! - a Snowball language such as `german`: words are stemmed in Rust when indexed and when
//!   queried, so `Häuser` finds `Haus`. Prefix matching on the stems stays on.
//! - several languages, such as `german, english`: an entry with a language goes by the rules of
//!   that one (see [`SearchMode::for_locale`]), one without by the rules of each in the list, so
//!   any of them can find it.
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
    /// Several languages.
    Languages(Languages),
}

/// Two or more languages with stemming rules; their order does not matter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Languages(u32); // A bit for each of LANGUAGES.

impl Languages {
    fn iter(self) -> impl Iterator<Item = (&'static str, Algorithm)> {
        LANGUAGES
            .iter()
            .enumerate()
            .filter(move |(i, _)| self.0 & (1 << i) != 0)
            .map(|(_, l)| *l)
    }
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

/// The stemming rules for a language tag such as `de` or `en-GB`.
fn algorithm_of(locale: &str) -> Option<Algorithm> {
    Some(match locale.split('-').next()? {
        "ar" => Algorithm::Arabic,
        "da" => Algorithm::Danish,
        "nl" => Algorithm::Dutch,
        "en" => Algorithm::English,
        "fi" => Algorithm::Finnish,
        "fr" => Algorithm::French,
        "de" => Algorithm::German,
        "el" => Algorithm::Greek,
        "hu" => Algorithm::Hungarian,
        "it" => Algorithm::Italian,
        "no" | "nb" | "nn" => Algorithm::Norwegian,
        "pt" => Algorithm::Portuguese,
        "ro" => Algorithm::Romanian,
        "ru" => Algorithm::Russian,
        "es" => Algorithm::Spanish,
        "sv" => Algorithm::Swedish,
        "ta" => Algorithm::Tamil,
        "tr" => Algorithm::Turkish,
        _ => return None,
    })
}

/// The different stems of a word, by the rules of each stemmer. Those that differ in accents only are one to the index.
fn stems(stemmers: &[Stemmer], word: &str) -> Vec<String> {
    let word = word.to_lowercase();
    let mut out: Vec<String> = Vec::with_capacity(stemmers.len());
    for s in stemmers {
        let stem = s.stem(&word);
        if !stem.is_empty()
            && !out
                .iter()
                .any(|o| *o == stem || fold_lower(o).text == fold_lower(&stem).text)
        {
            out.push(stem.into_owned());
        }
    }
    out
}

impl SearchMode {
    /// The mode for an entry in `locale` (empty: in no language), to index it and to look for it. With several languages,
    /// one that has stemming rules goes by them, also when it is not in the list; any other is matched as by `default`,
    /// since the rules of another language would only cut its words in the wrong places.
    ///
    /// Changes to this need a new number in [`SearchMode::index_name`], too.
    pub fn for_locale(&self, locale: &str) -> SearchMode {
        match self {
            SearchMode::Languages(_) if !locale.is_empty() => {
                algorithm_of(locale).map_or(SearchMode::Default, SearchMode::Stemmed)
            }
            _ => *self,
        }
    }

    /// Whether the language of an entry makes a difference to the index.
    pub fn goes_by_language(&self) -> bool {
        matches!(self, SearchMode::Languages(_))
    }

    fn stemmers(&self) -> Vec<Stemmer> {
        match self {
            SearchMode::Stemmed(a) => vec![Stemmer::create(*a)],
            SearchMode::Languages(l) => l.iter().map(|(_, a)| Stemmer::create(a)).collect(),
            _ => Vec::new(),
        }
    }

    /// The name in the config.
    pub fn name(&self) -> String {
        match self {
            SearchMode::Default => "default",
            SearchMode::Trigram => "trigram",
            SearchMode::Languages(l) => return l.iter().map(|(n, _)| n).collect::<Vec<_>>().join(", "),
            SearchMode::Stemmed(a) => LANGUAGES
                .iter()
                .find(|(_, x)| x == a)
                .map(|(n, _)| *n)
                .unwrap_or("default"),
        }
        .to_owned()
    }

    /// What the index is made with, stored beside it: another one than stored has it rebuilt on start. That is the
    /// mode and, for a language, the version of its stemming rules: count it up when an update of `rust-stemmers`
    /// changes stems, since the words in the index would no longer be those that are looked for.
    pub fn index_name(&self) -> String {
        match self {
            SearchMode::Stemmed(_) | SearchMode::Languages(_) => format!("{} 2", self.name()),
            _ => self.name(),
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
            SearchMode::Stemmed(_) | SearchMode::Languages(_) => {
                let stemmers = self.stemmers();
                words(text)
                    .flat_map(|(_, w)| stems(&stemmers, w))
                    .collect::<Vec<_>>()
                    .join(" ")
            }
            _ => text.to_owned(),
        }
    }

    /// The query words, as the index sees them (lower case; in a language mode, the stems: one for each language whose
    /// stem is another).
    pub fn query_terms(&self, q: &str) -> Vec<Vec<String>> {
        match self {
            SearchMode::Trigram => q
                .split_whitespace()
                .filter(|t| t.chars().count() >= 3)
                .map(|t| vec![t.to_lowercase()])
                .collect(),
            SearchMode::Stemmed(_) | SearchMode::Languages(_) => {
                let stemmers = self.stemmers();
                words(q)
                    .map(|(_, w)| stems(&stemmers, w))
                    .filter(|s| !s.is_empty())
                    .collect()
            }
            SearchMode::Default => words(q).map(|(_, w)| vec![w.to_lowercase()]).collect(),
        }
    }

    /// The FTS5 `MATCH` expression for what a user typed, or `None` when it has no words.
    /// Every word is quoted; all must match, each with any of its stems.
    pub fn match_expr(&self, q: &str) -> Option<String> {
        let terms = self.query_terms(q);
        if terms.is_empty() {
            return None;
        }
        let star = if *self == SearchMode::Trigram { "" } else { "*" };
        Some(
            terms
                .iter()
                .map(|any| {
                    let any: Vec<String> = any
                        .iter()
                        .map(|t| format!("\"{}\"{star}", t.replace('"', "\"\"")))
                        .collect();
                    match any.as_slice() {
                        [one] => one.clone(),
                        _ => format!("({})", any.join(" OR ")),
                    }
                })
                .collect::<Vec<_>>()
                .join(" AND "),
        )
    }

    /// A snippet of `text` around what `q` matches: at most about `max` characters, with the
    /// matched words marked. `None` when nothing in `text` matches.
    pub fn snippet(&self, text: &str, q: &str, max: usize) -> Option<Snippet> {
        let terms: Vec<String> = self.query_terms(q).into_iter().flatten().collect();
        if terms.is_empty() {
            return None;
        }
        let hits = self.hits(text, &terms, max);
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
        // A single word can be longer than the window, which then ends inside it.
        if end < text.len()
            && let Some(rest) = text.get(first.end.max(start)..end)
            && let Some(i) = rest.rfind(char::is_whitespace)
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
            .filter(|h| h.start >= start && h.start < end)
            .map(|h| (base + h.start - start, (base + h.end - start).min(body_end)))
            .filter(|(a, b)| a < b)
            .collect();
        Some(Snippet::new(s, &ranges))
    }

    /// The byte ranges in `text` that the query terms match. Those more than `max` characters after the first can be
    /// left out.
    fn hits(&self, text: &str, terms: &[String], max: usize) -> Vec<std::ops::Range<usize>> {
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
            SearchMode::Stemmed(_) | SearchMode::Languages(_) => {
                let stemmers = self.stemmers();
                let any_start = match self {
                    SearchMode::Stemmed(a) => cuts_starts(*a),
                    SearchMode::Languages(l) => l.iter().any(|(_, a)| cuts_starts(a)),
                    _ => false,
                };
                word_hits(text, terms, any_start, max, |w| {
                    stems(&stemmers, w)
                        .iter()
                        .any(|s| terms.iter().any(|t| s.starts_with(t.as_str())))
                })
            }
            SearchMode::Default => {
                let terms: Vec<String> = terms.iter().map(|t| fold_lower(t).text).collect();
                word_hits(text, &terms, false, max, |w| {
                    terms.iter().any(|t| {
                        let mut folded = w.chars().flat_map(char::to_lowercase).map(fold_char);
                        t.chars().all(|c| folded.next() == Some(c))
                    })
                })
            }
        }
    }
}

impl std::str::FromStr for SearchMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let names: Vec<String> = s.split(',').map(|n| n.trim().to_ascii_lowercase()).collect();
        match names.as_slice() {
            [one] if one.is_empty() || one == "default" => return Ok(SearchMode::Default),
            [one] if one == "trigram" => return Ok(SearchMode::Trigram),
            _ => {}
        }
        let mut languages = Languages(0);
        for name in &names {
            let Some(i) = LANGUAGES.iter().position(|(n, _)| n == name) else {
                if name == "default" || name == "trigram" {
                    return Err(format!("`{name}` stands alone: only languages can be listed together"));
                }
                return Err(format!(
                    "unknown search mode `{name}`: use `default`, `trigram` or one or more languages ({})",
                    LANGUAGES.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
                ));
            };
            languages.0 |= 1 << i;
        }
        let mut each = languages.iter();
        Ok(match (each.next(), each.next()) {
            (Some((_, one)), None) => SearchMode::Stemmed(one),
            _ => SearchMode::Languages(languages),
        })
    }
}

/// The words of `text` (runs of letters and digits) with their byte offsets.
fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    // Most texts are mostly ASCII, whose characters need not be decoded.
    let bytes = text.as_bytes();
    let char_at = move |i: usize| match bytes.get(i)? {
        b if b.is_ascii() => Some((b.is_ascii_alphanumeric(), 1)),
        _ => text[i..].chars().next().map(|c| (c.is_alphanumeric(), c.len_utf8())),
    };
    let mut at = 0;
    std::iter::from_fn(move || {
        while let (false, len) = char_at(at)? {
            at += len;
        }
        let start = at;
        while let Some((true, len)) = char_at(at) {
            at += len;
        }
        Some((start, &text[start..at]))
    })
}

/// Whether the stems of a language can lack the start of a word, if that is an ASCII letter.
fn cuts_starts(a: Algorithm) -> bool {
    // (`ge-` in Dutch. In Turkish, short words made of endings only.)
    matches!(a, Algorithm::Dutch | Algorithm::Turkish)
}

/// The ranges of the words that match, up to `max` characters after the first. Only words that can start like one of the
/// `terms` are asked about.
fn word_hits(
    text: &str,
    terms: &[String],
    any_start: bool,
    max: usize,
    matches: impl Fn(&str) -> bool,
) -> Vec<std::ops::Range<usize>> {
    // An ASCII letter at the start stays what it is, but for its case: stemming changes the end of such words, and in a few
    // languages the start (`any_start`).
    let mut starts = [any_start; 128];
    for t in terms {
        match t.bytes().next() {
            Some(b) if b.is_ascii() => starts[usize::from(b)] = true,
            Some(_) => {}
            None => starts = [true; 128],
        }
    }
    let can_match = |w: &str| {
        let first = w.as_bytes()[0].to_ascii_lowercase();
        starts.get(usize::from(first)).is_none_or(|s| *s)
    };
    let mut out = Vec::new();
    let mut end = text.len();
    for (i, w) in words(text) {
        if i >= end {
            break;
        }
        if can_match(w) && matches(w) {
            if out.is_empty() {
                // (No character has more than 4 bytes.)
                end = i + 4 * max;
            }
            out.push(i..i + w.len());
        }
    }
    out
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

    /// What [`word_hits`] relies on to skip words.
    #[test]
    fn stemming_keeps_an_ascii_letter_at_the_start() {
        let sounds = [
            "a", "e", "i", "o", "u", "y", "ä", "é", "b", "ch", "d", "g", "ge", "h", "j", "k", "l", "m", "n", "qu", "r",
            "s", "st", "t", "v", "ing", "en", "er", "lich", "heid", "ment", "’", "un", "al", "be", "ver",
        ];
        for (name, a) in LANGUAGES {
            let stemmer = [Stemmer::create(*a)];
            let mut moved = Vec::new();
            for n in 0..sounds.len().pow(3) {
                let at = |d: usize| sounds[n / sounds.len().pow(d as u32) % sounds.len()];
                let word = format!("{}{}{}{}", at(0), at(1), at(2), at(1));
                let Some((_, w)) = words(&word).next().filter(|(_, w)| w.as_bytes()[0].is_ascii()) else {
                    continue;
                };
                moved.extend(
                    stems(&stemmer, w)
                        .into_iter()
                        .filter(|s| s.as_bytes()[0] != w.as_bytes()[0]),
                );
            }
            assert_eq!(!moved.is_empty(), cuts_starts(*a), "{name}: {moved:?}");
        }
    }

    #[test]
    fn words_are_runs_of_letters_and_digits() {
        let text = "— Ein Haus, größer als 2 Häuser; 東京 und naïve\u{301}x… Ende";
        let found: Vec<(usize, &str)> = words(text).collect();
        let expected = text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| (w.as_ptr() as usize - text.as_ptr() as usize, w));
        assert_eq!(found, expected.collect::<Vec<_>>());
        assert_eq!(words("").count() + words(" …").count(), 0);
    }

    #[test]
    fn queries_are_quoted_words() {
        let m = SearchMode::Default;
        assert_eq!(
            m.match_expr("foo \"bar\" OR title:x").unwrap(),
            "\"foo\"* AND \"bar\"* AND \"or\"* AND \"title\"* AND \"x\"*"
        );
        assert_eq!(m.match_expr(" - ! "), None);
        let g: SearchMode = "german".parse().unwrap();
        assert_eq!(g.match_expr("Häuser").unwrap(), "\"haus\"*");
        assert_eq!(g.index_text("Die Häuser am See"), "die haus am see");
        let t = SearchMode::Trigram;
        assert_eq!(t.match_expr("ab straße").unwrap(), "\"straße\"");
        assert!("klingon".parse::<SearchMode>().is_err());
        // An index with the stems of an older version is made anew.
        assert_eq!((g.name().as_str(), g.index_name().as_str()), ("german", "german 2"));
        assert_eq!(m.index_name(), "default");
        assert_eq!(g.match_expr("abgebildet").unwrap(), "\"abgebild\"*");
    }

    #[test]
    fn several_languages() {
        let both: SearchMode = "german, English".parse().unwrap();
        assert_eq!(both, "english,german,german".parse().unwrap());
        assert_eq!(both.index_name(), "english, german 2");
        assert_eq!(both.name().parse(), Ok(both));
        // One language in a list is that language, and the index stays as it is.
        assert_eq!("german,german".parse(), "german".parse::<SearchMode>());
        for bad in ["german,trigram", "default,german", "german,", ",", "german,klingon"] {
            assert!(bad.parse::<SearchMode>().is_err(), "{bad}");
        }

        // In no language: by the rules of both, and one stem where they agree (accents aside).
        assert_eq!(both.index_text("Häuser houses Garten"), "häuser haus hous garten gart");
        assert_eq!(
            both.match_expr("Häuser Garten").unwrap(),
            "(\"häuser\"* OR \"haus\"*) AND (\"garten\"* OR \"gart\"*)"
        );
        let s = both.snippet("Two houses, zwei Häuser", "house haus", 200).unwrap();
        assert_eq!(s.parts.iter().filter(|p| p.hit).count(), 2, "{s:?}");

        // In a language: by its rules, listed or not; without rules for it, the words as they are.
        for (locale, mode) in [
            ("de", "german"),
            ("en-GB", "english"),
            ("fr", "french"),
            ("pl", "default"),
        ] {
            assert_eq!(both.for_locale(locale), mode.parse().unwrap(), "{locale}");
        }
        assert_eq!(both.for_locale(""), both);
        let german: SearchMode = "german".parse().unwrap();
        assert_eq!(german.for_locale("en"), german);
    }

    #[test]
    fn a_word_longer_than_the_snippet_is_cut() {
        let word = "ä".repeat(500);
        for mode in ["default", "german", "trigram"] {
            let mode: SearchMode = mode.parse().unwrap();
            for text in [word.clone(), format!("Siehe {word} und mehr")] {
                let s = mode.snippet(&text, &word, 160).unwrap();
                assert!(s.parts.iter().any(|p| p.hit && p.text.chars().count() > 100), "{s:?}");
                assert!(s.text.ends_with('…') && s.text.chars().count() <= 162, "{s:?}");
            }
        }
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
