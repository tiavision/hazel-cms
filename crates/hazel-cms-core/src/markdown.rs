//! Markdown in Rust: the tree sinter-markdown's `md.parse` returns, plain text for search, and
//! the `entry:` links and `[[Page]]` title links inside a document.
//!
//! The tree is built with pulldown-cmark and follows `md.parse` with its default options (raw
//! HTML shown as text, headings and images kept, no `base`): CommonMark plus GFM tables, task
//! lists, `~~strikethrough~~` and autolinks of `http(s)://`, `www.` and e-mail addresses. A
//! shared corpus (`tests/markdown/`) checks both sides give the same tree. Every stored tree is
//! tagged with [`PARSER_VERSION`], so a change here can rebuild old ones.

use std::ops::Range;

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, LinkType, Options, Parser, Tag, TagEnd};
use serde_json::{Map, Value, json};

/// Bump when the tree [`tree`] builds changes for any input.
pub const PARSER_VERSION: u32 = 2;

/// How deep quotes, lists (two levels each: the list and its item) and inline formatting may be nested; what is deeper
/// stays the text it was written as. A tree is walked, dropped and written as JSON by recursion, so without a limit a
/// small text could use up the stack. JSON takes two levels for each of these, and serde_json reads up to 128.
const DEEPEST: usize = 50;

fn options() -> Options {
    // Subscript is on only so that a single `~` is not strikethrough, as in markdown-it; the
    // tree turns it back into the text it was written as.
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_SUBSCRIPT
}

// The tree ------------------------------------------------------------------------------------

enum Frame {
    /// Block content: the document, a blockquote or a list item.
    Blocks {
        kind: BlockKind,
        out: Vec<Value>,
    },
    List {
        ordered: bool,
        start: Option<u64>,
        spread: bool,
        items: Vec<Value>,
    },
    /// Phrasing content: a paragraph (`implicit` in a tight list item), a heading, a cell, or
    /// an element inside one.
    Inline {
        kind: InlineKind,
        out: Vec<Value>,
    },
    Image {
        url: String,
        title: Option<String>,
        alt: String,
    },
    /// Content shown as the source it was written as (a refused link, a subscript).
    Raw {
        range: Range<usize>,
    },
    Code {
        lang: Option<String>,
        meta: Option<String>,
        value: String,
    },
    Html(String),
    Table {
        align: Vec<Value>,
        rows: Vec<Value>,
    },
    Row(Vec<Value>),
}

enum BlockKind {
    Root,
    Blockquote,
    /// `marker`: a task marker's source, `[x]` or `[ ]`.
    Item {
        checked: Option<bool>,
        marker: Option<String>,
    },
}

enum InlineKind {
    Paragraph { implicit: bool },
    Heading(u8),
    Cell,
    Emphasis,
    Strong,
    Delete,
    Link { url: String, title: Option<String> },
}

struct Builder<'s> {
    source: &'s str,
    stack: Vec<Frame>,
    ids: std::collections::HashSet<String>,
    /// For a heading that was there before: the number to try next.
    repeats: std::collections::HashMap<String, usize>,
}

/// Appends phrasing content, merging adjacent text.
fn push_inline(out: &mut Vec<Value>, node: Value) {
    if node["type"] == "text" {
        let v = node["value"].as_str().unwrap_or_default();
        if v.is_empty() {
            return;
        }
        if let Some(last) = out.last_mut()
            && last["type"] == "text"
        {
            let merged = format!("{}{v}", last["value"].as_str().unwrap_or_default());
            last["value"] = Value::String(merged);
            return;
        }
    }
    out.push(node);
}

/// Whether a tag is `<br>`, however it is written.
fn is_break(tag: &str) -> bool {
    tag.strip_prefix('<')
        .and_then(|t| t.strip_suffix('>'))
        .map(|t| t.strip_suffix('/').unwrap_or(t).trim_end())
        .is_some_and(|t| t.eq_ignore_ascii_case("br"))
}

fn text_node(v: &str) -> Value {
    json!({ "type": "text", "value": v })
}

/// A node with its children. They are moved into it: `json!` would copy all that is below them, once on each level.
fn parent(mut node: Value, children: Vec<Value>) -> Value {
    node["children"] = Value::Array(children);
    node
}

impl<'s> Builder<'s> {
    fn top_is_blocks(&self) -> bool {
        matches!(self.stack.last(), Some(Frame::Blocks { .. }))
    }

    /// Phrasing content in a tight list item has no paragraph event: open one.
    fn ensure_inline(&mut self) {
        if self.top_is_blocks() {
            self.stack.push(Frame::Inline {
                kind: InlineKind::Paragraph { implicit: true },
                out: Vec::new(),
            });
        }
    }

    /// Closes a paragraph opened by [`Self::ensure_inline`] before a block starts or ends.
    fn close_implicit(&mut self) {
        if matches!(
            self.stack.last(),
            Some(Frame::Inline {
                kind: InlineKind::Paragraph { implicit: true },
                ..
            })
        ) {
            self.end_frame();
        }
    }

    /// The alt text being collected, when the innermost frames are an image's description.
    fn alt(&mut self) -> Option<&mut String> {
        for f in self.stack.iter_mut().rev() {
            match f {
                Frame::Raw { range } if range.start == range.end => continue,
                Frame::Image { alt, .. } => return Some(alt),
                _ => return None,
            }
        }
        None
    }

    fn in_cell(&self) -> bool {
        self.stack.iter().any(|f| {
            matches!(
                f,
                Frame::Inline {
                    kind: InlineKind::Cell,
                    ..
                }
            )
        })
    }

    fn inline_text(&mut self, v: &str) {
        if let Some(alt) = self.alt() {
            alt.push_str(v);
            return;
        }
        match self.stack.last_mut() {
            Some(Frame::Raw { .. }) => {}
            Some(Frame::Code { value, .. }) => value.push_str(v),
            Some(Frame::Html(s)) => s.push_str(v),
            _ => {
                self.ensure_inline();
                if let Some(Frame::Inline { out, .. }) = self.stack.last_mut() {
                    push_inline(out, text_node(v));
                }
            }
        }
    }

    fn inline_node(&mut self, node: Value) {
        if let Some(alt) = self.alt() {
            // An image's alt is the plain text of its description.
            if node["type"] == "inlineCode" {
                alt.push_str(node["value"].as_str().unwrap_or_default());
            }
            return;
        }
        match self.stack.last_mut() {
            Some(Frame::Raw { .. }) => {}
            _ => {
                self.ensure_inline();
                if let Some(Frame::Inline { out, .. }) = self.stack.last_mut() {
                    push_inline(out, node);
                }
            }
        }
    }

    /// Adds a finished block to the content it belongs in.
    fn add_block(&mut self, node: Value) {
        match self.stack.last_mut() {
            Some(Frame::Blocks { out, .. }) => out.push(node),
            _ => {
                // A block where phrasing content was open cannot happen with pulldown's
                // events; keep the content rather than lose it.
                if let Some(Frame::Inline { out, .. }) = self.stack.last_mut() {
                    out.push(node);
                }
            }
        }
    }

    fn in_link(&self) -> bool {
        self.stack.iter().any(|f| {
            matches!(
                f,
                Frame::Inline {
                    kind: InlineKind::Link { .. },
                    ..
                }
            )
        })
    }

    fn start(&mut self, tag: Tag<'_>, range: Range<usize>) {
        let inline_tag = matches!(
            tag,
            Tag::Emphasis
                | Tag::Strong
                | Tag::Strikethrough
                | Tag::Subscript
                | Tag::Superscript
                | Tag::Link { .. }
                | Tag::Image { .. }
        );
        if inline_tag {
            // Inside an image's description or a raw span, only the text counts.
            if matches!(self.stack.last(), Some(Frame::Image { .. })) {
                if let Tag::Image { .. } = tag {
                    // A nested image's alt joins the outer one (see `end_frame`).
                    self.stack.push(Frame::Image {
                        url: String::new(),
                        title: None,
                        alt: String::new(),
                    });
                } else {
                    // Emphasis or a link in a description: its text goes to the alt.
                    self.stack.push(Frame::Raw { range: 0..0 });
                }
                return;
            }
            if matches!(self.stack.last(), Some(Frame::Raw { .. })) {
                self.stack.push(Frame::Raw { range: 0..0 });
                return;
            }
            self.ensure_inline();
        } else {
            self.close_implicit();
        }
        let frame = match tag {
            Tag::Paragraph => {
                if let Some(Frame::Blocks {
                    kind: BlockKind::Item { .. },
                    ..
                }) = self.stack.last()
                    && let Some(Frame::List { spread, .. }) = self.stack.iter_mut().rev().nth(1)
                {
                    // A paragraph event in an item: the list is loose.
                    *spread = true;
                }
                Frame::Inline {
                    kind: InlineKind::Paragraph { implicit: false },
                    out: Vec::new(),
                }
            }
            Tag::Heading { level, .. } => Frame::Inline {
                kind: InlineKind::Heading(heading_depth(level)),
                out: Vec::new(),
            },
            Tag::BlockQuote(_) => Frame::Blocks {
                kind: BlockKind::Blockquote,
                out: Vec::new(),
            },
            Tag::CodeBlock(kind) => {
                let (lang, meta) = match kind {
                    CodeBlockKind::Indented => (None, None),
                    CodeBlockKind::Fenced(info) => {
                        let info = info.trim();
                        match info.find(char::is_whitespace) {
                            None if info.is_empty() => (None, None),
                            None => (Some(info.to_owned()), None),
                            Some(i) => {
                                let meta = info[i..].trim();
                                (Some(info[..i].to_owned()), (!meta.is_empty()).then(|| meta.to_owned()))
                            }
                        }
                    }
                };
                Frame::Code {
                    lang,
                    meta,
                    value: String::new(),
                }
            }
            Tag::HtmlBlock => Frame::Html(String::new()),
            Tag::List(start) => Frame::List {
                ordered: start.is_some(),
                start,
                spread: false,
                items: Vec::new(),
            },
            Tag::Item => Frame::Blocks {
                kind: BlockKind::Item {
                    checked: None,
                    marker: None,
                },
                out: Vec::new(),
            },
            Tag::Table(align) => Frame::Table {
                align: align
                    .iter()
                    .map(|a| match a {
                        Alignment::None => Value::Null,
                        Alignment::Left => json!("left"),
                        Alignment::Center => json!("center"),
                        Alignment::Right => json!("right"),
                    })
                    .collect(),
                rows: Vec::new(),
            },
            Tag::TableHead | Tag::TableRow => Frame::Row(Vec::new()),
            Tag::TableCell => Frame::Inline {
                kind: InlineKind::Cell,
                out: Vec::new(),
            },
            Tag::Emphasis => Frame::Inline {
                kind: InlineKind::Emphasis,
                out: Vec::new(),
            },
            Tag::Strong => Frame::Inline {
                kind: InlineKind::Strong,
                out: Vec::new(),
            },
            Tag::Strikethrough => Frame::Inline {
                kind: InlineKind::Delete,
                out: Vec::new(),
            },
            Tag::Subscript | Tag::Superscript => Frame::Raw { range },
            Tag::Link {
                link_type,
                dest_url,
                title,
                ..
            } => {
                let url = match link_type {
                    LinkType::Email => format!("mailto:{dest_url}"),
                    _ => dest_url.to_string(),
                };
                // As written: sinter-markdown neither encodes nor refuses URLs (renderers
                // decide what is safe).
                Frame::Inline {
                    kind: InlineKind::Link {
                        url,
                        title: (!title.is_empty()).then(|| title.to_string()),
                    },
                    out: Vec::new(),
                }
            }
            Tag::Image { dest_url, title, .. } => Frame::Image {
                url: dest_url.to_string(),
                title: (!title.is_empty()).then(|| title.to_string()),
                alt: String::new(),
            },
            // Not enabled: footnotes, definition lists, metadata blocks.
            _ => Frame::Raw { range: 0..0 },
        };
        self.stack.push(frame);
    }

    fn end(&mut self, tag: TagEnd) {
        let block_end = matches!(
            tag,
            TagEnd::Item | TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Paragraph
        );
        if block_end && !matches!(tag, TagEnd::Paragraph) {
            self.close_implicit();
        }
        self.end_frame();
    }

    fn end_frame(&mut self) {
        let Some(frame) = self.stack.pop() else { return };
        match frame {
            Frame::Blocks {
                kind: BlockKind::Root, ..
            } => unreachable!("the root frame is never popped"),
            Frame::Blocks {
                kind: BlockKind::Blockquote,
                out,
            } => self.add_block(parent(json!({ "type": "blockquote" }), out)),
            Frame::Blocks {
                kind: BlockKind::Item { mut checked, marker },
                mut out,
            } => {
                // A marker with nothing after it is no task (sinter-markdown wants text after it).
                if out.is_empty()
                    && let Some(m) = marker
                {
                    checked = None;
                    out.push(json!({ "type": "paragraph", "children": [text_node(&m)] }));
                }
                if let Some(Frame::List { items, .. }) = self.stack.last_mut() {
                    items.push(parent(json!({ "type": "listItem", "checked": checked }), out));
                }
            }
            Frame::List {
                ordered,
                start,
                spread,
                items,
            } => self.add_block(parent(
                json!({ "type": "list", "ordered": ordered, "start": start, "spread": spread }),
                items,
            )),
            Frame::Inline { kind, mut out } => {
                if !self.in_link() && !matches!(kind, InlineKind::Link { .. }) {
                    out = linkify(out);
                }
                match kind {
                    InlineKind::Paragraph { .. } => {
                        if !out.is_empty() {
                            self.add_block(parent(json!({ "type": "paragraph" }), out));
                        }
                    }
                    InlineKind::Heading(depth) => {
                        let slug = numbered_slug(&inline_text(&out), &mut self.ids, &mut self.repeats);
                        self.add_block(parent(json!({ "type": "heading", "depth": depth, "slug": slug }), out));
                    }
                    InlineKind::Cell => {
                        if let Some(Frame::Row(cells)) = self.stack.last_mut() {
                            cells.push(parent(json!({ "type": "tableCell" }), out));
                        }
                    }
                    InlineKind::Emphasis => self.inline_node(parent(json!({ "type": "emphasis" }), out)),
                    InlineKind::Strong => self.inline_node(parent(json!({ "type": "strong" }), out)),
                    InlineKind::Delete => self.inline_node(parent(json!({ "type": "delete" }), out)),
                    InlineKind::Link { url, title } => {
                        self.inline_node(parent(json!({ "type": "link", "url": url, "title": title }), out))
                    }
                }
            }
            Frame::Image { url, title, alt } => match self.alt() {
                // An image inside an image's description adds its alt text.
                Some(outer) => outer.push_str(&alt),
                None => self.inline_node(json!({ "type": "image", "url": url, "title": title, "alt": alt })),
            },
            Frame::Raw { range } => {
                if range.start != range.end {
                    let src = &self.source[range];
                    self.inline_text(src);
                }
            }
            Frame::Code { lang, meta, value } => {
                let value = value.strip_suffix('\n').unwrap_or(&value).to_owned();
                self.add_block(json!({ "type": "code", "lang": lang, "meta": meta, "value": value }));
            }
            Frame::Html(s) => {
                let value = s.trim_end_matches('\n');
                self.add_block(json!({ "type": "paragraph", "children": [text_node(value)] }));
            }
            Frame::Table { align, rows } => {
                self.add_block(parent(json!({ "type": "table", "align": align }), rows));
            }
            Frame::Row(cells) => {
                if let Some(Frame::Table { rows, .. }) = self.stack.last_mut() {
                    rows.push(parent(json!({ "type": "tableRow" }), cells));
                }
            }
        }
    }
}

fn heading_depth(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// Turns bare URLs and e-mail addresses in text nodes into links, as sinter-markdown's
/// autolink rule does (GFM's extended autolinks): `http(s)://`, `ftp://`, `www.`, `mailto:`,
/// `xmpp:` and plain addresses.
fn linkify(nodes: Vec<Value>) -> Vec<Value> {
    if !nodes
        .iter()
        .any(|n| n["type"] == "text" && n["value"].as_str().is_some_and(|v| v.contains(['.', '@', ':'])))
    {
        return nodes;
    }
    let mut out = Vec::with_capacity(nodes.len());
    for n in nodes {
        let Some(text) = n["value"].as_str().filter(|_| n["type"] == "text") else {
            out.push(n);
            continue;
        };
        let mut pos = 0;
        for (start, end, href) in autolinks(text) {
            push_inline(&mut out, text_node(&text[pos..start]));
            out.push(json!({
                "type": "link", "url": href, "title": null, "children": [text_node(&text[start..end])],
            }));
            pos = end;
        }
        push_inline(&mut out, text_node(&text[pos..]));
    }
    out
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_js_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

/// The length of `[\w.+-]+` at `i`.
fn local_part(b: &[u8], i: usize) -> usize {
    b[i..]
        .iter()
        .take_while(|c| is_word(**c) || matches!(c, b'.' | b'+' | b'-'))
        .count()
}

/// The length of `[\w.+-]+@[\w-]+(?:\.[\w-]+)+` at `i`, if it matches.
fn email_at(b: &[u8], i: usize) -> Option<usize> {
    let word = |k: usize| b[k..].iter().take_while(|c| is_word(**c) || **c == b'-').count();
    let local = local_part(b, i);
    if local == 0 || b.get(i + local) != Some(&b'@') {
        return None;
    }
    let mut k = i + local + 1;
    let first = word(k);
    if first == 0 {
        return None;
    }
    k += first;
    let mut parts = 0;
    while b.get(k) == Some(&b'.') {
        let w = word(k + 1);
        if w == 0 {
            break;
        }
        k += 1 + w;
        parts += 1;
    }
    (parts > 0).then_some(k - i)
}

/// A character of a domain label: not whitespace and not ASCII punctuation other than `-`
/// and `_`.
fn domain_char(c: char) -> bool {
    if is_js_space(c) {
        return false;
    }
    !matches!(c as u32, 0x21..=0x2C | 0x2E | 0x2F | 0x3A..=0x40 | 0x5B..=0x5E | 0x60 | 0x7B..=0x7E)
}

/// The length of a domain (`D+(?:\.D+)*`) at `i`.
fn domain_at(s: &str, i: usize) -> usize {
    let label = |k: usize| -> usize { s[k..].chars().take_while(|c| domain_char(*c)).map(char::len_utf8).sum() };
    let first = label(i);
    if first == 0 {
        return 0;
    }
    let mut k = i + first;
    while s[k..].starts_with('.') {
        let l = label(k + 1);
        if l == 0 {
            break;
        }
        k += 1 + l;
    }
    k - i
}

/// The scanner's match at `i`: a scheme (`https://`, `ftp://`, `www.`, `mailto:`, `xmpp:`),
/// else a run of `[\w.+-]` with an optional `@`. Case-insensitive.
fn scan_at(s: &str, i: usize) -> Option<usize> {
    let rest = &s.as_bytes()[i..];
    let starts = |p: &str| rest.len() >= p.len() && rest[..p.len()].eq_ignore_ascii_case(p.as_bytes());
    for p in ["https://", "http://", "ftp://", "www."] {
        if starts(p) {
            return Some(p.len());
        }
    }
    for p in ["mailto:", "xmpp:"] {
        if starts(p) {
            let b = s.as_bytes();
            let l = local_part(b, i + p.len());
            if l > 0 && b.get(i + p.len() + l) == Some(&b'@') {
                return Some(p.len());
            }
        }
    }
    let l = local_part(s.as_bytes(), i);
    if l == 0 {
        return None;
    }
    Some(if rest.get(l) == Some(&b'@') { l + 1 } else { l })
}

/// The link starting at `i` whose scanner match is `start`: its end and href.
fn link_at(s: &str, i: usize, start: &str) -> Option<(usize, String)> {
    let b = s.as_bytes();
    if start.ends_with('@') || start.ends_with(':') {
        let scheme = if start.ends_with(':') { start } else { "" };
        let j = i + scheme.len();
        let len = email_at(b, j)?;
        let mut email = &s[j..j + len];
        if let Some(e) = email.strip_suffix('.') {
            email = e;
        }
        if email.ends_with(['-', '_']) {
            return None;
        }
        let mut end = j + email.len();
        if scheme.eq_ignore_ascii_case("xmpp:") && b.get(end) == Some(&b'/') {
            let mut k = end + 1;
            while k < b.len() && (is_word(b[k]) || matches!(b[k], b'@' | b'.' | b'-')) {
                k += 1;
            }
            let r = &s[end..k];
            end += r.strip_suffix('.').unwrap_or(r).len();
        }
        let scheme = if scheme.is_empty() { "mailto:" } else { scheme };
        return Some((end, format!("{scheme}{}", &s[j..end])));
    }
    let www = start.len() >= 3 && start[..3].eq_ignore_ascii_case("www");
    let host = i + if www { 0 } else { start.len() };
    let dlen = domain_at(s, host);
    if dlen == 0 {
        return None;
    }
    let domain = &s[host..host + dlen];
    let segments: Vec<&str> = domain.split('.').collect();
    let last_two = segments[segments.len().saturating_sub(2)..].concat();
    if last_two.contains('_') || (www && segments.len() < 3) {
        return None;
    }
    let from = host + dlen;
    let path: usize = s[from..]
        .chars()
        .take_while(|c| !is_js_space(*c) && *c != '<')
        .map(char::len_utf8)
        .sum();
    let mut end = from + path;
    let (mut open, mut close) = (0usize, 0usize);
    for c in &b[i..end] {
        match c {
            b'(' => open += 1,
            b')' => close += 1,
            _ => {}
        }
    }
    while end > from {
        let c = b[end - 1];
        if b"?!.,:*_~'\"".contains(&c) {
            end -= 1;
        } else if c == b')' && close > open {
            close -= 1;
            end -= 1;
        } else if c == b';' {
            match s[..end - 1].rfind('&') {
                Some(amp)
                    if amp >= from
                        && !s[amp + 1..end - 1].is_empty()
                        && s[amp + 1..end - 1].bytes().all(|x| x.is_ascii_alphanumeric()) =>
                {
                    end = amp
                }
                _ => break,
            }
        } else {
            break;
        }
    }
    let href = if www {
        format!("http://{}", &s[i..end])
    } else {
        s[i..end].to_owned()
    };
    Some((end, href))
}

/// The autolinks in a text run: `(start, end, href)`.
fn autolinks(s: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut search = 0;
    'scan: while search < s.len() {
        // The leftmost match at or after `search`.
        let mut i = search;
        let len = loop {
            if i >= s.len() {
                break 'scan;
            }
            if let Some(l) = scan_at(s, i) {
                break l;
            }
            i += s[i..].chars().next().map_or(1, char::len_utf8);
        };
        let start = &s[i..i + len];
        let lower = start.to_ascii_lowercase();
        let email = start.ends_with('@') || start.ends_with(':');
        if !email && !["http:", "https:", "ftp:", "www."].iter().any(|p| lower.starts_with(p)) {
            search = i + len;
            continue;
        }
        let prev = s[..i].chars().next_back().unwrap_or(' ');
        let prev_ok = if lower.starts_with("www") {
            is_js_space(prev) || matches!(prev, '*' | '_' | '~' | '(')
        } else if email {
            !(prev.is_ascii_alphanumeric() || matches!(prev, '_' | '.' | '+' | '-'))
        } else {
            !prev.is_ascii_alphanumeric()
        };
        match prev_ok.then(|| link_at(s, i, start)).flatten() {
            Some((end, href)) => {
                out.push((i, end, href));
                search = end;
            }
            None => {
                search = if start.ends_with('@') {
                    i + len
                } else {
                    i + s[i..].chars().next().map_or(1, char::len_utf8)
                };
            }
        }
    }
    out
}

/// Whether a tag can have others like it inside, to any depth.
fn nests(tag: &Tag<'_>) -> bool {
    matches!(
        tag,
        Tag::BlockQuote(_)
            | Tag::List(_)
            | Tag::Emphasis
            | Tag::Strong
            | Tag::Strikethrough
            | Tag::Subscript
            | Tag::Superscript
            | Tag::Link { .. }
            | Tag::Image { .. }
    )
}

/// The tree `md.parse(source)` returns, except for what is nested deeper than `DEEPEST`: `{ "type": "root", "children": [...] }`.
pub fn tree(source: &str) -> Value {
    let mut b = Builder {
        source,
        stack: vec![Frame::Blocks {
            kind: BlockKind::Root,
            out: Vec::new(),
        }],
        ids: Default::default(),
        repeats: Default::default(),
    };
    // Inside something nested too deep: how many of its tags are open.
    let mut beyond = 0usize;
    for (event, range) in Parser::new_ext(source, options()).into_offset_iter() {
        if beyond > 0 {
            match event {
                Event::Start(_) => beyond += 1,
                Event::End(_) => beyond -= 1,
                _ => {}
            }
            continue;
        }
        match event {
            Event::Start(tag) if b.stack.len() >= DEEPEST && nests(&tag) => {
                if matches!(tag, Tag::BlockQuote(_) | Tag::List(_)) {
                    b.close_implicit();
                }
                b.inline_text(source[range].trim_end());
                beyond = 1;
            }
            Event::Start(tag) => b.start(tag, range),
            Event::End(tag) => b.end(tag),
            Event::Text(t) => b.inline_text(&t),
            Event::Code(t) => b.inline_node(json!({ "type": "inlineCode", "value": t.as_ref() })),
            Event::Html(t) => {
                if let Some(Frame::Html(s)) = b.stack.last_mut() {
                    s.push_str(&t);
                }
            }
            // A cell is one line, which has no other way to say where another one starts.
            Event::InlineHtml(t) if !(b.in_cell() && is_break(&t)) => b.inline_text(&t),
            Event::SoftBreak => b.inline_text("\n"),
            Event::HardBreak | Event::InlineHtml(_) => {
                if b.alt().is_some() {
                    b.inline_text("\n");
                } else {
                    b.inline_node(json!({ "type": "break" }));
                }
            }
            Event::Rule => {
                b.close_implicit();
                b.add_block(json!({ "type": "thematicBreak" }));
            }
            Event::TaskListMarker(checked) => {
                if let Some(Frame::Blocks {
                    kind: BlockKind::Item { checked: c, marker },
                    ..
                }) = b.stack.iter_mut().rev().find(|f| matches!(f, Frame::Blocks { .. }))
                {
                    *c = Some(checked);
                    *marker = Some(source[range].to_owned());
                }
            }
            Event::FootnoteReference(_) | Event::InlineMath(_) | Event::DisplayMath(_) => {
                b.inline_text(&source[range]);
            }
        }
    }
    while b.stack.len() > 1 {
        b.end_frame();
    }
    let Some(Frame::Blocks { out, .. }) = b.stack.pop() else {
        unreachable!("the root frame stays")
    };
    parent(json!({ "type": "root" }), out)
}

/// The anchor of a heading, as sinter-markdown's `slug` makes it: lower case, punctuation
/// removed, spaces as `-`, `-1`, `-2`, … for repeats.
pub fn slug(value: &str, taken: &mut std::collections::HashSet<String>) -> String {
    numbered_slug(value, taken, &mut Default::default())
}

/// [`slug`] for one heading after another: `repeats` keeps how far each has been counted, so that thousands of the same
/// are not counted from the start each time.
fn numbered_slug(
    value: &str,
    taken: &mut std::collections::HashSet<String>,
    repeats: &mut std::collections::HashMap<String, usize>,
) -> String {
    let lower = value.to_lowercase();
    let base: String = lower
        .trim()
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '_' || *c == ' ' || *c == '-' || is_mark(*c))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect();
    let base = if base.is_empty() { "section".to_owned() } else { base };
    let mut id = base.clone();
    if taken.contains(&id) {
        let next = repeats.entry(base.clone()).or_insert(1);
        while taken.contains(&id) {
            id = format!("{base}-{next}");
            *next += 1;
        }
    }
    taken.insert(id.clone());
    id
}

/// Combining marks in the common blocks (not covered by `is_alphanumeric`).
fn is_mark(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

// Plain text -----------------------------------------------------------------------------------

const INLINE_TYPES: &[&str] = &[
    "text",
    "emphasis",
    "strong",
    "delete",
    "inlineCode",
    "break",
    "link",
    "image",
    "kbd",
    "sub",
    "sup",
    "mark",
];

fn inline_text(nodes: &[Value]) -> String {
    nodes.iter().map(node_text).collect()
}

/// The plain text of a tree node, as sinter-markdown's `md.text` gives it: inline content run
/// together, blocks separated by a blank line, table cells by tabs.
pub fn node_text(n: &Value) -> String {
    let kids = || n["children"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    match n["type"].as_str().unwrap_or_default() {
        "text" | "inlineCode" | "code" => n["value"].as_str().unwrap_or_default().to_owned(),
        "image" => n["alt"].as_str().unwrap_or_default().to_owned(),
        "break" => " ".into(),
        "thematicBreak" => String::new(),
        "tableRow" => kids().iter().map(node_text).collect::<Vec<_>>().join("\t"),
        "table" | "list" | "listItem" | "blockquote" | "root" | "details" => join_of(kids()),
        _ => inline_text(kids()),
    }
}

fn join_of(nodes: &[Value]) -> String {
    if nodes
        .iter()
        .all(|n| INLINE_TYPES.contains(&n["type"].as_str().unwrap_or_default()))
    {
        return inline_text(nodes);
    }
    let sep = if nodes.first().is_some_and(|n| n["type"] == "tableRow") {
        "\n"
    } else {
        "\n\n"
    };
    nodes
        .iter()
        .map(node_text)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(sep)
}

/// The plain text of a Markdown document, for search and summaries.
pub fn plain_text(source: &str) -> String {
    node_text(&tree(source))
}

// Entry links ----------------------------------------------------------------------------------

/// An `entry:<id>~hint` link in Markdown source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryRef {
    pub id: String,
    /// The bytes of `entry:<id>` and its `~hint`, without a `#fragment`.
    pub range: Range<usize>,
    pub hint: Option<String>,
}

fn is_ulid_char(b: u8) -> bool {
    b.is_ascii_digit() || (b.is_ascii_uppercase() && !matches!(b, b'I' | b'L' | b'O' | b'U'))
}

/// The byte ranges of code (spans and blocks), where nothing is a link.
fn code_ranges(source: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut code_start = None;
    for (event, range) in Parser::new_ext(source, options()).into_offset_iter() {
        match event {
            Event::Code(_) => out.push(range),
            Event::Start(Tag::CodeBlock(_)) => code_start = Some(range.start),
            Event::End(TagEnd::CodeBlock) => {
                if let Some(s) = code_start.take() {
                    out.push(s..range.end);
                }
            }
            _ => {}
        }
    }
    out
}

/// Every `entry:` link in `source`, outside code.
pub fn entry_refs(source: &str) -> Vec<EntryRef> {
    if !source.contains("entry:") {
        return Vec::new();
    }
    let code = code_ranges(source);
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    for (start, _) in source.match_indices("entry:") {
        if start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'-') {
            continue;
        }
        if code.iter().any(|r| r.contains(&start)) {
            continue;
        }
        let id_start = start + "entry:".len();
        let id_end = id_start + 26;
        if id_end > bytes.len() || !bytes[id_start..id_end].iter().all(|b| is_ulid_char(*b)) {
            continue;
        }
        if bytes.get(id_end).is_some_and(|b| b.is_ascii_alphanumeric()) {
            continue;
        }
        let mut end = id_end;
        let mut hint = None;
        if bytes.get(end) == Some(&b'~') {
            let h_start = end + 1;
            let mut h_end = h_start;
            while h_end < bytes.len()
                && (bytes[h_end].is_ascii_lowercase() || bytes[h_end].is_ascii_digit() || bytes[h_end] == b'-')
            {
                h_end += 1;
            }
            hint = Some(source[h_start..h_end].to_owned());
            end = h_end;
        }
        out.push(EntryRef {
            id: source[id_start..id_end].to_owned(),
            range: start..end,
            hint,
        });
    }
    out
}

/// Replaces each `entry:` link (the `entry:<id>~hint` part; a `#fragment` stays) with what
/// `replace` returns for its id; `None` leaves it as written.
pub fn rewrite_entry_refs(source: &str, mut replace: impl FnMut(&EntryRef) -> Option<String>) -> String {
    let refs = entry_refs(source);
    if refs.is_empty() {
        return source.to_owned();
    }
    let mut out = String::with_capacity(source.len());
    let mut at = 0;
    for r in &refs {
        if let Some(new) = replace(r) {
            out.push_str(&source[at..r.range.start]);
            out.push_str(&new);
            at = r.range.end;
        }
    }
    out.push_str(&source[at..]);
    out
}

/// A `[[target]]` or `[[target|label]]` title link typed into Markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WikiLink {
    /// The bytes of the whole `[[…]]`.
    pub range: Range<usize>,
    /// A title or a path, as typed (trimmed).
    pub target: String,
    /// The text to show: the label after `|`, else the target.
    pub label: String,
}

/// Every `[[…]]` link in `source`, outside code. A link's own text (`[x]([[y]])`) does not count.
pub fn wiki_links(source: &str) -> Vec<WikiLink> {
    if !source.contains("[[") {
        return Vec::new();
    }
    let mut out = Vec::new();
    let opts = options() | Options::ENABLE_WIKILINKS;
    let mut open: Option<Range<usize>> = None;
    for (event, range) in Parser::new_ext(source, opts).into_offset_iter() {
        match event {
            Event::Start(Tag::Link {
                link_type: LinkType::WikiLink { .. },
                ..
            }) => open = Some(range),
            Event::End(TagEnd::Link) => {
                if let Some(r) = open.take() {
                    let raw = &source[r.clone()];
                    let Some(inner) = raw.strip_prefix("[[").and_then(|s| s.strip_suffix("]]")) else {
                        continue;
                    };
                    let (target, label) = match inner.split_once('|') {
                        Some((t, l)) => (t.trim(), l.trim()),
                        None => (inner.trim(), inner.trim()),
                    };
                    if target.is_empty() || target.contains('\n') {
                        continue;
                    }
                    out.push(WikiLink {
                        range: r,
                        target: target.to_owned(),
                        label: label.to_owned(),
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// The destination of an inline link or image, as written in the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkDest {
    /// The bytes of the destination (inside `<…>` when written so).
    pub range: Range<usize>,
    /// The destination as written.
    pub url: String,
    pub image: bool,
}

/// The destinations of the inline links and images in `source` (`[a](b)`, `![a](b)`), outside
/// code. Reference links and autolinks are left out.
pub fn link_dests(source: &str) -> Vec<LinkDest> {
    let mut out = Vec::new();
    for (event, range) in Parser::new_ext(source, options()).into_offset_iter() {
        let (dest, image) = match &event {
            Event::Start(Tag::Link {
                link_type: LinkType::Inline,
                dest_url,
                ..
            }) => (dest_url, false),
            Event::Start(Tag::Image {
                link_type: LinkType::Inline,
                dest_url,
                ..
            }) => (dest_url, true),
            _ => continue,
        };
        if dest.is_empty() {
            continue;
        }
        // The destination follows the last `](` before it; find it as written.
        let text = &source[range.clone()];
        let Some(open) = text.rfind("](") else { continue };
        let after = open + 2;
        let rest = &text[after..];
        let skip = rest.len() - rest.trim_start().len();
        let start = after + skip;
        let rest = &text[start..];
        let (start, len) = if let Some(inner) = rest.strip_prefix('<') {
            (start + 1, inner.find('>').unwrap_or(0))
        } else {
            (
                start,
                rest.find(|c: char| c.is_whitespace() || c == ')').unwrap_or(rest.len()),
            )
        };
        let raw = &text[start..start + len];
        if raw.is_empty() {
            continue;
        }
        out.push(LinkDest {
            range: range.start + start..range.start + start + len,
            url: raw.to_owned(),
            image,
        });
    }
    out
}

/// Every Obsidian-style embed `![[file]]` or `![[file|label]]` in `source`, outside code. The
/// range covers the whole `![[…]]`.
pub fn wiki_embeds(source: &str) -> Vec<WikiLink> {
    if !source.contains("![[") {
        return Vec::new();
    }
    let code = code_ranges(source);
    let mut out = Vec::new();
    for (start, _) in source.match_indices("![[") {
        if code.iter().any(|r| r.contains(&start)) {
            continue;
        }
        let inner_start = start + 3;
        let Some(len) = source[inner_start..].find("]]") else {
            continue;
        };
        let inner = &source[inner_start..inner_start + len];
        if inner.contains('\n') || inner.contains('[') {
            continue;
        }
        let (target, label) = match inner.split_once('|') {
            Some((t, l)) => (t.trim(), l.trim()),
            None => (inner.trim(), ""),
        };
        if target.is_empty() {
            continue;
        }
        out.push(WikiLink {
            range: start..inner_start + len + 2,
            target: target.to_owned(),
            label: label.to_owned(),
        });
    }
    out
}

/// Escapes text for a link's label in Markdown.
pub fn escape_label(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '[' | ']' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The `entry:` link to an entry, with its slug as the readable hint.
pub fn entry_href(id: &str, slug: Option<&str>) -> String {
    match slug.filter(|s| !s.is_empty()) {
        Some(s) => format!("entry:{id}~{s}"),
        None => format!("entry:{id}"),
    }
}

/// Splits `entry:<id>~hint#fragment` into the id and the `#fragment` (with `#`, or empty).
pub fn parse_entry_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("entry:")?;
    if rest.len() < 26 || !rest.as_bytes()[..26].iter().all(|b| is_ulid_char(*b)) {
        return None;
    }
    let (id, after) = rest.split_at(26);
    let frag = after.find('#').map_or("", |i| &after[i..]);
    let between = after.find('#').map_or(after, |i| &after[..i]);
    if !(between.is_empty() || between.starts_with('~')) {
        return None;
    }
    Some((id, frag))
}

/// Calls `f` on every link node's `url` in a tree, in place.
pub fn map_tree_links(node: &mut Value, f: &mut impl FnMut(&mut Map<String, Value>)) {
    if let Some(o) = node.as_object_mut() {
        if o.get("type").and_then(Value::as_str) == Some("link") {
            f(o);
        }
        if let Some(Value::Array(kids)) = o.get_mut("children") {
            for k in kids {
                map_tree_links(k, f);
            }
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn link_destinations_and_embeds() {
        let src = "See [a](setup.md#x), ![pic](<img/a b.png> \"t\"), `[c](no.md)` and [d]( ../x.md ).\n\n![[diagram.png|300]] and [[Page]]\n";
        let d = link_dests(src);
        let urls: Vec<&str> = d.iter().map(|l| l.url.as_str()).collect();
        assert_eq!(urls, ["setup.md#x", "img/a b.png", "../x.md"]);
        assert!(d[1].image && !d[0].image);
        assert_eq!(&src[d[1].range.clone()], "img/a b.png");
        let e = wiki_embeds(src);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].target, "diagram.png");
        assert_eq!(&src[e[0].range.clone()], "![[diagram.png|300]]");
        let w: Vec<String> = wiki_links(src).into_iter().map(|w| w.target).collect();
        assert_eq!(w, ["Page"]);
    }

    use super::*;

    #[test]
    fn deep_nesting_stays_text() {
        fn depth(n: &Value) -> usize {
            1 + n["children"]
                .as_array()
                .map_or(0, |c| c.iter().map(depth).max().unwrap_or(0))
        }
        let n = 20_000;
        for (what, src) in [
            ("quotes", format!("{}end", ">".repeat(n))),
            ("lists", format!("{}end", "- ".repeat(n))),
            ("numbered", format!("{}end", "1. ".repeat(n))),
            (
                "emphasis",
                format!("{}end{}", "*a **b ".repeat(n / 4), "** *".repeat(n / 4)),
            ),
            (
                "strikethrough",
                format!("{}end{}", "~~a *b ".repeat(n / 4), "* ~~".repeat(n / 4)),
            ),
            ("images", format!("{}end{}", "![".repeat(n), "](x)".repeat(n))),
            ("quoted lists", format!("{}end", "> - ".repeat(n))),
        ] {
            let t = tree(&src);
            assert!(depth(&t) <= DEEPEST + 4, "{what}: {}", depth(&t));
            assert!(plain_text(&src).contains("end"), "{what} keep their text");
            let json = t.to_string();
            assert_eq!(
                serde_json::from_str::<Value>(&json).unwrap(),
                t,
                "{what} can be read back"
            );
        }
        // As deep as anyone writes: unchanged.
        let quotes = tree(&format!("{}end", "> ".repeat(40)));
        assert_eq!(depth(&quotes), 43);
        // What comes after is formatted again.
        let t = tree(&format!("{}*x*\n\n*y*", "> ".repeat(60)));
        assert_eq!(t["children"][1]["children"][0]["type"], "emphasis");
    }

    #[test]
    fn repeated_headings_are_numbered() {
        let slugs = |src: &str| -> Vec<String> {
            let t = tree(src);
            let all = t["children"].as_array().unwrap();
            all.iter().map(|h| h["slug"].as_str().unwrap().to_owned()).collect()
        };
        assert_eq!(
            slugs("# a\n# a\n# a-2\n# b\n# a\n# a\n# b\n# a-2\n"),
            ["a", "a-1", "a-2", "b", "a-3", "a-4", "b-1", "a-2-1"]
        );
        // In a moment, not in minutes.
        let many = slugs(&"# a\n".repeat(50_000));
        assert_eq!(many.last().unwrap(), "a-49999");
    }

    #[test]
    fn basic_tree() {
        let t = tree("# Hello *world*\n\nSome `code` and [a link](entry:01JF3K8Z7Q2M4N5P6R7S8T9V0W~setup).\n");
        assert_eq!(t["children"][0]["type"], "heading");
        assert_eq!(t["children"][0]["slug"], "hello-world");
        assert_eq!(
            t["children"][1]["children"][3]["url"],
            "entry:01JF3K8Z7Q2M4N5P6R7S8T9V0W~setup"
        );
    }

    #[test]
    fn tight_and_loose_lists() {
        let t = tree("- a\n- [x] b\n");
        assert_eq!(t["children"][0]["spread"], false);
        assert_eq!(t["children"][0]["children"][1]["checked"], true);
        assert_eq!(
            t["children"][0]["children"][1]["children"][0]["children"][0]["value"],
            "b"
        );
        let t = tree("- a\n\n- b\n");
        assert_eq!(t["children"][0]["spread"], true);
    }

    #[test]
    fn refs_outside_code() {
        let src = "[a](entry:01JF3K8Z7Q2M4N5P6R7S8T9V0W~old#h) `entry:01JF3K8Z7Q2M4N5P6R7S8T9V0W`\n\n[b]: entry:01JF3K8Z7Q2M4N5P6R7S8T9V0X\n";
        let refs = entry_refs(src);
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].hint.as_deref(), Some("old"));
        let out = rewrite_entry_refs(src, |r| Some(format!("/wiki/{}", &r.id[..3])));
        assert!(out.starts_with("[a](/wiki/01J#h)"), "{out}");
        assert!(out.contains("`entry:01JF3K8Z7Q2M4N5P6R7S8T9V0W`"));
        assert_eq!(
            parse_entry_url("entry:01JF3K8Z7Q2M4N5P6R7S8T9V0W~x#y"),
            Some(("01JF3K8Z7Q2M4N5P6R7S8T9V0W", "#y"))
        );
    }

    #[test]
    fn wiki_links_found() {
        let w = wiki_links("See [[Getting started]] and [[guides/setup|the setup]], not `[[code]]`.");
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].target, "Getting started");
        assert_eq!(w[1].label, "the setup");
    }

    #[test]
    fn breaks_in_cells() {
        let t = tree("| a<br>b |\n| --- |\n| *c<BR />d* <bra> |\n\ne<br>f\n");
        let cell = |row: usize| t["children"][0]["children"][row]["children"][0]["children"].clone();
        assert_eq!(
            cell(0),
            json!([{ "type": "text", "value": "a" }, { "type": "break" }, { "type": "text", "value": "b" }])
        );
        assert_eq!(cell(1)[0]["children"][1]["type"], "break");
        assert_eq!(cell(1)[1]["value"], " <bra>");
        assert_eq!(t["children"][1]["children"][0]["value"], "e<br>f");
        assert_eq!(plain_text("| a |\n| --- |\n| b<br>c |"), "a\nb c");
    }

    #[test]
    fn plain() {
        assert_eq!(
            plain_text("# Title\n\nSome **bold** text.\n\n- one\n- two"),
            "Title\n\nSome bold text.\n\none\n\ntwo"
        );
    }
}
