//! Where the passage that a comment is about stands by now.
//!
//! A thread keeps where its words stood in the revision it was started on, and that never changes. Where they stand in
//! another version of the text is worked out from what changed between the two. So an older version that is restored
//! has its passages again, and nothing has to be written when an entry is saved.

use std::ops::Range;
use std::time::Instant;

use hazel_cms_store::Passage;
use similar::{Algorithm, DiffOp};

/// How much of the text around a passage is kept, in characters.
const AROUND: usize = 32;

/// The bytes of `text` from one place to another, both counted as JavaScript counts. `None` when they are not in it.
pub(crate) fn bytes(text: &str, from: u64, to: u64) -> Option<Range<usize>> {
    if from > to {
        return None;
    }
    let (mut start, mut units) = (None, 0);
    for (i, c) in text.char_indices() {
        if units == from && start.is_none() {
            start = Some(i);
        }
        if units == to {
            return Some(start?..i);
        }
        units += c.len_utf16() as u64;
    }
    if units == from && start.is_none() {
        start = Some(text.len());
    }
    (units == to).then_some(start?..text.len())
}

/// The same, the other way round.
pub(crate) fn units(text: &str, r: &Range<usize>) -> (u64, u64) {
    let count = |s: &str| s.encode_utf16().count() as u64;
    let from = count(&text[..r.start]);
    (from, from + count(&text[r.clone()]))
}

/// The passage at `r` in `text`, as a thread keeps it.
pub(crate) fn passage(text: &str, r: &Range<usize>) -> Passage {
    let (from, to) = units(text, r);
    let before = text[..r.start]
        .char_indices()
        .rev()
        .nth(AROUND - 1)
        .map_or(0, |(i, _)| i);
    let after = text[r.end..]
        .char_indices()
        .nth(AROUND)
        .map_or(text.len(), |(i, _)| r.end + i);
    Passage {
        from,
        to,
        quote: text[r.clone()].to_owned(),
        before: text[before..r.start].to_owned(),
        after: text[r.end..after].to_owned(),
    }
}

/// Every place of `quote` in `text`, two at most.
fn places(text: &str, quote: &str) -> Vec<usize> {
    let Some(first) = text.find(quote).filter(|_| !quote.is_empty()) else {
        return Vec::new();
    };
    // The next one may overlap it.
    let next = first + quote.chars().next().map_or(1, char::len_utf8);
    std::iter::once(first)
        .chain(text[next..].find(quote).map(|i| next + i))
        .collect()
}

pub(crate) enum Missing {
    NotThere,
    /// It is there more than once.
    Which,
}

/// Where `quote` is: at `from` when it stands there, else the only place it has.
pub(crate) fn find(text: &str, quote: &str, from: Option<u64>) -> Result<Range<usize>, Missing> {
    if let Some(from) = from
        && let Some(at) = bytes(text, from, from).map(|r| r.start)
        && text[at..].starts_with(quote)
    {
        return Ok(at..at + quote.len());
    }
    match places(text, quote)[..] {
        [] => Err(Missing::NotThere),
        [at] => Ok(at..at + quote.len()),
        _ => Err(Missing::Which),
    }
}

/// A stretch that is the same in both texts.
#[derive(Debug, Clone, PartialEq)]
struct Same {
    old: usize,
    new: usize,
    len: usize,
}

/// What changed from one text to another.
pub(crate) struct Changes<'a> {
    old: &'a str,
    new: &'a str,
    same: Vec<Same>,
    /// Lines that have others in their place.
    swapped: Vec<(Range<usize>, Range<usize>)>,
    until: Instant,
}

impl<'a> Changes<'a> {
    /// After `until`, it looks no further for what stayed the same.
    pub fn new(old: &'a str, new: &'a str, until: Instant) -> Self {
        let lines = |s: &'a str| s.split_inclusive('\n').collect::<Vec<_>>();
        let (same, swapped) = diff(&lines(old), &lines(new), 0, 0, until);
        Self {
            old,
            new,
            same,
            swapped,
            until,
        }
    }

    /// Where `p` stands in the new text. `None` when its words are gone, also when the same words stand elsewhere.
    pub fn follow(&self, p: &Passage) -> Option<Range<usize>> {
        bytes(self.old, p.from, p.to)
            .filter(|r| !r.is_empty() && self.old[r.clone()] == p.quote)
            .and_then(|r| self.follow_bytes(&r))
            .or_else(|| same_surroundings(self.new, p))
    }

    fn follow_bytes(&self, r: &Range<usize>) -> Option<Range<usize>> {
        let touches = |of: &Range<usize>| of.start < r.end && r.start < of.end;
        let mut same: Vec<Same> = self.same.clone();
        same.retain(|s| touches(&(s.old..s.old + s.len)));
        for (old, new) in self.swapped.iter().filter(|(old, _)| touches(old)) {
            let (a, b) = (words(&self.old[old.clone()]), words(&self.new[new.clone()]));
            let (words, swapped) = diff(&a, &b, old.start, new.start, self.until);
            same.extend(words);
            for (old, new) in swapped {
                same.extend(mended(
                    &self.old[old.clone()],
                    &self.new[new.clone()],
                    old.start,
                    new.start,
                ));
            }
        }
        let (mut from, mut to, mut stayed) = (usize::MAX, 0, 0);
        for s in &same {
            let (a, b) = (s.old.max(r.start), (s.old + s.len).min(r.end));
            let weight = if a < b { letters(&self.old[a..b]) } else { 0 };
            if weight > 0 {
                from = from.min(s.new + a - s.old);
                to = to.max(s.new + b - s.old);
                stayed += weight;
            }
        }
        // Of a passage that was written anew, a few small words always stay.
        (stayed > 0 && stayed * 2 >= letters(&self.old[r.clone()])).then_some(from..to)
    }
}

/// Where a passage stands whose revision is not there any more: the same words between the same others, and only once.
pub(crate) fn same_surroundings(text: &str, p: &Passage) -> Option<Range<usize>> {
    let whole = [&*p.before, &*p.quote, &*p.after].concat();
    let [at] = places(text, &whole)[..] else {
        return None;
    };
    // At the start or the end of the text, little or nothing was kept of what is around.
    let (from, to) = (at + p.before.len(), at + p.before.len() + p.quote.len());
    let short = |s: &str| s.chars().count() < AROUND;
    let ends = (!short(&p.before) || at == 0) && (!short(&p.after) || at + whole.len() == text.len());
    ends.then_some(from..to)
}

fn letters(s: &str) -> usize {
    s.chars().filter(|c| !c.is_whitespace()).count()
}

/// The stretches that stay, and those with another in their place, as bytes; the texts start at `old` and `new`.
#[allow(clippy::type_complexity)]
fn diff(
    a: &[&str],
    b: &[&str],
    old: usize,
    new: usize,
    until: Instant,
) -> (Vec<Same>, Vec<(Range<usize>, Range<usize>)>) {
    let starts = |parts: &[&str], first: usize| {
        let mut at = first;
        let mut all = vec![at];
        for p in parts {
            at += p.len();
            all.push(at);
        }
        all
    };
    let (a_at, b_at) = (starts(a, old), starts(b, new));
    let (mut same, mut swapped) = (Vec::new(), Vec::new());
    for op in similar::capture_diff_slices_deadline(Algorithm::Myers, a, b, Some(until)) {
        match op {
            DiffOp::Equal {
                old_index,
                new_index,
                len,
            } => same.push(Same {
                old: a_at[old_index],
                new: b_at[new_index],
                len: a_at[old_index + len] - a_at[old_index],
            }),
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => swapped.push((
                a_at[old_index]..a_at[old_index + old_len],
                b_at[new_index]..b_at[new_index + new_len],
            )),
            DiffOp::Delete { .. } | DiffOp::Insert { .. } => {}
        }
    }
    (same, swapped)
}

/// What stays of a word that was only corrected: how it starts and ends, when that is most of it.
fn mended(a: &str, b: &str, old: usize, new: usize) -> Vec<Same> {
    let same = |(x, y): &(char, char)| x == y;
    let start: usize = a
        .chars()
        .zip(b.chars())
        .take_while(same)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let (rest_a, rest_b) = (&a[start..], &b[start..]);
    let end: usize = rest_a
        .chars()
        .rev()
        .zip(rest_b.chars().rev())
        .take_while(same)
        .map(|(c, _)| c.len_utf8())
        .sum();
    if (start + end) * 2 < a.len().max(b.len()) {
        return Vec::new();
    }
    vec![
        Same { old, new, len: start },
        Same {
            old: old + a.len() - end,
            new: new + b.len() - end,
            len: end,
        },
    ]
}

/// The words of a text and everything between them, one after the other. Scripts that leave no space between words
/// are taken apart by character.
fn words(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut in_word) = (0, false);
    for (i, c) in s.char_indices() {
        let word = c.is_alphanumeric() && c < '\u{0E00}' || ('\u{1E00}'..'\u{2000}').contains(&c);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// The passage between « and » in `old`, as it stands in `new`.
    fn follow(old: &str, new: &str) -> Option<String> {
        let (from, to) = (old.find('«').unwrap(), old.find('»').unwrap() - '«'.len_utf8());
        let old = old.replace(['«', '»'], "");
        let p = passage(&old, &(from..to));
        let changes = Changes::new(&old, new, Instant::now() + Duration::from_secs(5));
        changes
            .follow(&p)
            .map(|r| format!("{}«{}»{}", &new[..r.start], &new[r.clone()], &new[r.end..]))
    }

    #[test]
    fn follows_its_words() {
        let old = "# Plan\n\nWe «open on Monday» at nine.\n\nBring cake.\n";
        for (new, there) in [
            (
                "# Plan\n\nWe open on Monday at nine.\n\nBring cake.\n",
                "# Plan\n\nWe «open on Monday» at nine.\n\nBring cake.\n",
            ),
            (
                "# Plan 😀\n\nNew.\n\nWe open on Monday at nine.\n",
                "# Plan 😀\n\nNew.\n\nWe «open on Monday» at nine.\n",
            ),
            (
                "# Plan\n\nAll of us open again on Monday, at ten.\n",
                "# Plan\n\nAll of us «open again on Monday», at ten.\n",
            ),
            (
                "# Plan\n\nWe opened on Monday at nine.\n",
                "# Plan\n\nWe «opened on Monday» at nine.\n",
            ),
            ("We open on\nMonday at nine.", "We «open on\nMonday» at nine."),
        ] {
            assert_eq!(follow(old, new).as_deref(), Some(there));
        }
        assert_eq!(
            follow("Am «Mondey» um neun", "Am Monday um neun").as_deref(),
            Some("Am «Monday» um neun")
        );
        assert_eq!(
            follow("我们«星期一开门»，九点", "我们在星期一才开门，十点").as_deref(),
            Some("我们在«星期一才开门»，十点")
        );
    }

    #[test]
    fn is_not_moved_to_what_only_looks_similar() {
        for (old, new) in [
            (
                "# Plan\n\nWe «open on Monday» at nine.\n\nEnd.\n",
                "# Plan\n\nWe at nine.\n\nEnd.\n",
            ),
            ("# Plan\n\nWe «open on Monday» at nine.\n\nEnd.\n", "# Plan\n\nEnd.\n"),
            (
                "We «open on Monday at the old shop» at nine.\n",
                "We celebrate the whole week at the town hall.\n",
            ),
            (
                "| Ann | open |\n| Ben | «open» |\n| Cy | done |\n",
                "| Ann | open |\n| Cy | done |\n",
            ),
            ("- tea\n- «tea»\n", "- tea\n"),
            ("«Gone»", ""),
        ] {
            assert_eq!(follow(old, new), None, "{old} -> {new}");
        }
    }

    #[test]
    fn finds_the_same_words_between_the_same_others() {
        // A whole paragraph that was cut out and put in elsewhere.
        let said =
            "This paragraph is quite long, so that there is «enough of it» around the passage in question here.\n";
        let plain = said.replace(['«', '»'], "");
        let others = "One.\n\nTwo.\n\nThree.\n\nFour.\n\n";
        assert_eq!(
            follow(&format!("{said}\n{others}"), &format!("{others}{plain}")),
            Some(format!("{others}{said}"))
        );
        let p = passage("a b", &(2..3));
        assert_eq!(same_surroundings("a b", &p), Some(2..3));
        assert_eq!(same_surroundings("a b c", &p), None);
        assert_eq!(same_surroundings("aa b", &p), None);
    }

    #[test]
    fn counts_as_javascript_does() {
        let text = "😀 ä b";
        assert_eq!(bytes(text, 3, 4), Some(5..7));
        assert_eq!(units(text, &(5..7)), (3, 4));
        assert_eq!(bytes(text, 6, 6), Some(9..9));
        // In the middle of a character, and past the end.
        assert_eq!(bytes(text, 1, 3), None);
        assert_eq!(bytes(text, 3, 99), None);
        assert!(matches!(find("tea, tea", "tea", Some(5)), Ok(r) if r == (5..8)));
        assert!(matches!(find("tea, tea", "tea", Some(4)), Err(Missing::Which)));
        assert!(matches!(find("aaa", "aa", None), Err(Missing::Which)));
        assert!(matches!(find("tea", "Tea", None), Err(Missing::NotThere)));
        assert!(matches!(find("one tea", "tea", Some(1)), Ok(r) if r == (4..7)));
    }
}
