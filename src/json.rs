//! JSON with the position of every value, so that one can be changed without
//! touching the others. Comments and trailing commas are understood.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::ops::Range;

/// Deeper values are refused.
const MAX_DEPTH: usize = 500;

#[derive(Debug)]
pub struct Json {
    pub root: Node,
    /// There are comments or trailing commas.
    pub is_relaxed: bool,
}

#[derive(Debug)]
pub struct Node {
    pub range: Range<usize>,
    pub kind: Kind,
}

#[derive(Debug)]
pub enum Kind {
    Object(Vec<Member>),
    Array(Vec<Node>),
    String,
    Other,
}

#[derive(Debug)]
pub struct Member {
    /// With its quotes.
    pub key: Range<usize>,
    pub value: Node,
}

impl Member {
    fn key<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let raw = &text[self.key.clone()];
        if raw.contains('\\') {
            Cow::Owned(serde_json::from_str(raw).unwrap_or_default())
        } else {
            Cow::Borrowed(&raw[1..raw.len() - 1])
        }
    }
}

impl Node {
    pub fn what(&self) -> &'static str {
        match self.kind {
            Kind::Object(_) => "an object",
            Kind::Array(_) => "an array",
            Kind::String => "a string",
            Kind::Other => "a number, boolean or null",
        }
    }

    pub fn keys<'a>(&self, text: &'a str) -> Vec<Cow<'a, str>> {
        match &self.kind {
            Kind::Object(members) => members.iter().map(|member| member.key(text)).collect(),
            _ => Vec::new(),
        }
    }

    /// Whole ranges of what it holds: members with their keys, or values.
    fn parts(&self) -> Vec<Range<usize>> {
        match &self.kind {
            Kind::Object(members) => members
                .iter()
                .map(|member| member.key.start..member.value.range.end)
                .collect(),
            Kind::Array(values) => values.iter().map(|value| value.range.clone()).collect(),
            _ => Vec::new(),
        }
    }
}

/// Reads text that holds one value.
pub fn parse(text: &str) -> Result<Json, String> {
    let mut parser = Parser {
        text,
        at: 0,
        is_relaxed: false,
    };
    let root = parser.value(0)?;
    parser.blank()?;
    if parser.at < text.len() {
        return Err(parser.error("there is more after the value"));
    }
    Ok(Json {
        root,
        is_relaxed: parser.is_relaxed,
    })
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
    is_relaxed: bool,
}

impl Parser<'_> {
    fn error(&self, what: &str) -> String {
        let before = &self.text[..self.at.min(self.text.len())];
        let line = before.matches('\n').count() + 1;
        let column = before[before.rfind('\n').map_or(0, |at| at + 1)..].chars();
        format!("{what} at line {line} col {}", column.count() + 1)
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    /// Skips spaces and comments.
    fn blank(&mut self) -> Result<(), String> {
        loop {
            while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
                self.at += 1;
            }
            let rest = &self.text[self.at..];
            if rest.starts_with("//") {
                self.at += rest.find('\n').unwrap_or(rest.len());
            } else if rest.starts_with("/*") {
                let Some(end) = rest.find("*/") else {
                    return Err(self.error("a comment without its end"));
                };
                self.at += end + 2;
            } else {
                return Ok(());
            }
            self.is_relaxed = true;
        }
    }

    fn string(&mut self) -> Result<Range<usize>, String> {
        let start = self.at;
        self.at += 1;
        let mut has_escape = false;
        loop {
            match self.peek() {
                Some(b'"') => break,
                Some(b'\\') => {
                    has_escape = true;
                    self.at += 2;
                }
                Some(byte) if byte >= 0x20 => self.at += 1,
                _ => return Err(self.error("a string without its end")),
            }
        }
        self.at += 1;
        let range = start..self.at;
        if has_escape && serde_json::from_str::<String>(&self.text[range.clone()]).is_err() {
            self.at = start;
            return Err(self.error("a string with a wrong escape"));
        }
        Ok(range)
    }

    /// Reads what separates two parts. Returns whether another one follows.
    fn separator(&mut self, close: u8) -> Result<bool, String> {
        self.blank()?;
        match self.peek() {
            Some(byte) if byte == close => Ok(false),
            Some(b',') => {
                self.at += 1;
                self.blank()?;
                let is_last = self.peek() == Some(close);
                self.is_relaxed |= is_last;
                Ok(!is_last)
            }
            _ => Err(self.error(&format!("no ',' or '{}'", char::from(close)))),
        }
    }

    fn value(&mut self, depth: usize) -> Result<Node, String> {
        if depth > MAX_DEPTH {
            return Err(self.error("values are nested too deeply"));
        }
        self.blank()?;
        let start = self.at;
        let kind = match self.peek() {
            Some(b'{') => {
                self.at += 1;
                self.blank()?;
                let mut members = Vec::new();
                let mut has_more = self.peek() != Some(b'}');
                while has_more {
                    if self.peek() != Some(b'"') {
                        return Err(self.error("no key in quotes"));
                    }
                    let key = self.string()?;
                    self.blank()?;
                    if self.peek() != Some(b':') {
                        return Err(self.error("no ':' after a key"));
                    }
                    self.at += 1;
                    let value = self.value(depth + 1)?;
                    members.push(Member { key, value });
                    has_more = self.separator(b'}')?;
                }
                self.at += 1;
                Kind::Object(members)
            }
            Some(b'[') => {
                self.at += 1;
                self.blank()?;
                let mut values = Vec::new();
                let mut has_more = self.peek() != Some(b']');
                while has_more {
                    values.push(self.value(depth + 1)?);
                    has_more = self.separator(b']')?;
                }
                self.at += 1;
                Kind::Array(values)
            }
            Some(b'"') => {
                self.string()?;
                Kind::String
            }
            _ => {
                let rest = self.text[self.at..].bytes();
                let is_part = |byte: &u8| byte.is_ascii_alphanumeric() || b"+-.".contains(byte);
                self.at += rest.take_while(is_part).count();
                let value = &self.text[start..self.at];
                if serde_json::from_str::<serde_json::Value>(value).is_err() {
                    self.at = start;
                    return Err(self.error("no JSON value"));
                }
                Kind::Other
            }
        };
        Ok(Node {
            range: start..self.at,
            kind,
        })
    }
}

/// Reads `/a/b/0`, where `~1` stands for `/` and `~0` for `~`, or an array of
/// keys such as `["a/b", 0]`.
pub fn read_path(path: &str) -> Result<Vec<String>, String> {
    if path.starts_with('[') {
        let keys: Vec<serde_json::Value> = serde_json::from_str(path)
            .map_err(|_| format!("'{path}' is no array of keys, such as [\"a/b\", 0]"))?;
        let keys: Option<Vec<String>> = keys
            .into_iter()
            .map(|key| match key {
                serde_json::Value::String(key) => Some(key),
                serde_json::Value::Number(index) => Some(index.to_string()),
                _ => None,
            })
            .collect();
        return keys
            .filter(|keys| !keys.is_empty())
            .ok_or_else(|| format!("'{path}' is no array of keys, such as [\"a/b\", 0]"));
    }
    match path.strip_prefix('/') {
        Some(rest) if !rest.is_empty() => Ok(rest
            .split('/')
            .map(|key| key.replace("~1", "/").replace("~0", "~"))
            .collect()),
        _ => Err(format!(
            "a path starts with '/', as in '/scripts/test', not '{path}'"
        )),
    }
}

/// `/a/b`, for messages.
pub fn show_path(keys: &[String]) -> String {
    let keys = keys.iter();
    let keys = keys.map(|key| format!("/{}", key.replace('~', "~0").replace('/', "~1")));
    let path: String = keys.collect();
    if path.is_empty() {
        "the top level".to_owned()
    } else {
        format!("'{path}'")
    }
}

/// Where a path leads.
#[derive(Debug)]
pub enum Lookup<'a> {
    Value {
        node: &'a Node,
        /// What holds it, and its position there. `None` for the root.
        parent: Option<(&'a Node, usize)>,
    },
    /// `node`, at the first `depth` keys, does not have the next one.
    Missing { node: &'a Node, depth: usize },
    /// `node` has the next key more than once.
    Repeated { node: &'a Node, depth: usize },
}

pub fn look_up<'a>(text: &str, root: &'a Node, path: &[String]) -> Lookup<'a> {
    let mut node = root;
    let mut parent = None;
    for (depth, key) in path.iter().enumerate() {
        let found = match &node.kind {
            Kind::Object(members) => {
                let mut same = members.iter().enumerate();
                let mut same = same.by_ref().filter(|(_, member)| member.key(text) == *key);
                let first = same.next();
                if first.is_some() && same.next().is_some() {
                    return Lookup::Repeated { node, depth };
                }
                first.map(|(index, member)| (index, &member.value))
            }
            Kind::Array(values) => {
                let is_index = key == "0" || !key.starts_with('0');
                let index = key.parse().ok().filter(|_| is_index);
                index.and_then(|index: usize| Some((index, values.get(index)?)))
            }
            Kind::String | Kind::Other => None,
        };
        let Some((index, value)) = found else {
            return Lookup::Missing { node, depth };
        };
        parent = Some((node, index));
        node = value;
    }
    Lookup::Value { node, parent }
}

/// How the file is written.
#[derive(Debug, Clone)]
pub struct Style {
    /// One step of indentation.
    unit: String,
    /// What stands between a key and its value.
    colon: String,
    has_lines: bool,
    escapes_slash: bool,
    escapes_unicode: bool,
}

impl Style {
    pub fn of(text: &str, root: &Node) -> Self {
        let body = &text[root.range.clone()];
        let mut style = Self {
            unit: "  ".to_owned(),
            colon: ": ".to_owned(),
            has_lines: body.contains('\n') || root.parts().is_empty(),
            escapes_slash: body.contains("\\/"),
            escapes_unicode: body.is_ascii() && body.contains("\\u"),
        };
        // The first value on a line of its own shows one step.
        let mut node = root;
        loop {
            if let Kind::Object(members) = &node.kind
                && let Some(member) = members.first()
            {
                style.colon = colon(text, member);
            }
            let Some(first) = node.parts().first().cloned() else {
                break;
            };
            if text[node.range.start..first.start].contains('\n') {
                let outer = indentation(text, node.range.start);
                let inner = indentation(text, first.start);
                if let Some(unit) = inner.strip_prefix(outer)
                    && !unit.is_empty()
                {
                    style.unit = unit.to_owned();
                }
                break;
            }
            node = match &node.kind {
                Kind::Object(members) => &members[0].value,
                Kind::Array(values) => &values[0],
                _ => break,
            };
        }
        style
    }

    /// A string in quotes.
    pub fn quote(&self, text: &str) -> String {
        let mut quoted = serde_json::to_string(text).expect("a string is valid JSON");
        if self.escapes_slash {
            quoted = quoted.replace('/', "\\/");
        }
        if self.escapes_unicode {
            let escape = |c: char| -> String {
                if c.is_ascii() {
                    return c.to_string();
                }
                let units = c.encode_utf16(&mut [0; 2]).to_vec();
                units.iter().map(|unit| format!("\\u{unit:04x}")).collect()
            };
            quoted = quoted.chars().map(escape).collect();
        }
        quoted
    }
}

fn colon(text: &str, member: &Member) -> String {
    let colon = &text[member.key.end..member.value.range.start];
    if colon.trim() == ":" && !colon.contains('\n') {
        colon.to_owned()
    } else {
        ": ".to_owned()
    }
}

/// The spaces and tabs that the line starts with.
fn indentation(text: &str, at: usize) -> &str {
    let line = &text[text[..at].rfind('\n').map_or(0, |at| at + 1)..];
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// A value to add.
#[derive(Debug, Clone)]
pub enum New {
    /// JSON as it was given.
    Raw(String),
    Object(Vec<(String, New)>),
}

impl New {
    /// Joins two objects, unless both have a value for the same key.
    fn merge(&mut self, other: Self) -> bool {
        let (Self::Object(members), Self::Object(more)) = (self, other) else {
            return false;
        };
        for (key, value) in more {
            match members.iter_mut().find(|(known, _)| *known == key) {
                Some((_, known)) => {
                    if !known.merge(value) {
                        return false;
                    }
                }
                None => members.push((key, value)),
            }
        }
        true
    }

    fn write(&self, style: &Style, indent: &str) -> String {
        match self {
            Self::Raw(json) => indent_rest(json, indent),
            Self::Object(members) if members.is_empty() => "{}".to_owned(),
            Self::Object(members) => {
                let inner = format!("{indent}{}", style.unit);
                let members = members.iter().map(|(key, value)| {
                    let value = value.write(style, &inner);
                    format!("{}{}{value}", style.quote(key), style.colon)
                });
                let members: Vec<String> = members.collect();
                if style.has_lines {
                    let between = format!(",\n{inner}");
                    format!("{{\n{inner}{}\n{indent}}}", members.join(&between))
                } else {
                    format!("{{{}}}", members.join(","))
                }
            }
        }
    }
}

/// Moves all lines but the first to the right, so that the last one stands at
/// `indent`. Strings of JSON hold no line breaks, so none is changed.
pub fn indent_rest(json: &str, indent: &str) -> String {
    let Some((first, rest)) = json.split_once('\n') else {
        return json.to_owned();
    };
    let last = rest.rsplit('\n').next().unwrap_or_default();
    let given = indentation(last, 0);
    let mut out = first.to_owned();
    for line in rest.split('\n') {
        out.push('\n');
        if !line.trim().is_empty() {
            out += indent;
            out += line.strip_prefix(given).unwrap_or(line);
        }
    }
    out
}

#[derive(Debug)]
struct Added {
    edits: Vec<usize>,
    key: Option<String>,
    value: New,
}

/// All that is added to and removed from one object or array. Collected first,
/// since the commas depend on all of it.
#[derive(Debug, Default)]
pub struct Pending {
    added: Vec<Added>,
    /// Position and edit.
    removed: Vec<(usize, usize)>,
}

impl Pending {
    /// Fails with the number of the edit that adds the same key.
    pub fn add(&mut self, edit: usize, key: Option<String>, value: New) -> Result<(), usize> {
        let same = self.added.iter_mut();
        let same = same
            .filter(|_| key.is_some())
            .find(|added| added.key == key);
        if let Some(same) = same {
            let other = same.edits[0];
            if !same.value.merge(value) {
                return Err(other);
            }
            same.edits.push(edit);
            return Ok(());
        }
        self.added.push(Added {
            edits: vec![edit],
            key,
            value,
        });
        Ok(())
    }

    /// Fails with the number of the edit that removes the same.
    pub fn remove(&mut self, edit: usize, index: usize) -> Result<(), usize> {
        if let Some((_, other)) = self.removed.iter().find(|(known, _)| *known == index) {
            return Err(*other);
        }
        self.removed.push((index, edit));
        Ok(())
    }
}

/// New text for a part of the file, and the edits it comes from.
#[derive(Debug)]
pub struct Piece {
    pub range: Range<usize>,
    pub new: String,
    pub edits: Vec<usize>,
}

/// The end of a line comment that follows on the same line, or else `at`.
fn after_comment(text: &str, at: usize) -> usize {
    let line = &text[at..text[at..].find('\n').map_or(text.len(), |end| at + end)];
    let rest = line.trim_start();
    let is_comment = rest.starts_with("//")
        || (rest.starts_with("/*") && rest.trim_end().ends_with("*/") && {
            rest.matches("*/").count() == 1
        });
    if is_comment || rest.is_empty() {
        at + line.trim_end().len()
    } else {
        at
    }
}

/// Where a part starts that begins at `start` at the earliest, and has its key
/// or value at `at`. A comment directly above belongs to it, but not one that an
/// empty line divides from it.
fn own_start(text: &str, start: usize, at: usize) -> usize {
    let before = &text[start..at];
    let mut end = before.len();
    while let Some(line) = before[..end].rfind('\n') {
        let above = &before[..line];
        let is_empty = match above.rfind('\n') {
            Some(last) => above[last..].trim().is_empty(),
            None => false,
        };
        if is_empty && !above.trim().is_empty() {
            return start + above.trim_end().len();
        }
        end = line;
    }
    start
}

/// Where the comma after a value is.
fn comma_after(text: &str, end: usize) -> Option<usize> {
    let mut parser = Parser {
        text,
        at: end,
        is_relaxed: false,
    };
    parser.blank().ok()?;
    (parser.peek() == Some(b',')).then_some(parser.at)
}

/// Works out the new text for one object or array.
pub fn write(text: &str, style: &Style, node: &Node, pending: Pending) -> Vec<Piece> {
    let parts = node.parts();
    let count = parts.len();
    let (open, close) = (node.range.start + 1, node.range.end - 1);
    let is_removed = |index: usize| pending.removed.iter().any(|(other, _)| *other == index);
    let kept: Vec<usize> = (0..count).filter(|index| !is_removed(*index)).collect();
    let all_edits = || -> Vec<usize> {
        let added = pending.added.iter().flat_map(|added| added.edits.clone());
        let removed = pending.removed.iter().map(|(_, edit)| *edit);
        added.chain(removed).collect()
    };
    let write_added = |added: &Added, indent: &str, colon: &str| {
        let value = added.value.write(style, indent);
        match &added.key {
            Some(key) => format!("{}{colon}{value}", style.quote(key)),
            None => value,
        }
    };
    // Nothing of the old content stays.
    if kept.is_empty() {
        let outer = indentation(text, node.range.start);
        let on_lines = match parts.first() {
            Some(first) => text[open..first.start].contains('\n'),
            None => style.has_lines && matches!(node.kind, Kind::Object(_)),
        };
        let indent = format!("{outer}{}", style.unit);
        let added: Vec<String> = pending
            .added
            .iter()
            .map(|added| write_added(added, &indent, &style.colon))
            .collect();
        // Comments that belong to nothing that is removed stay.
        let (from, to) = match (parts.first(), parts.last()) {
            (Some(first), Some(last)) => {
                let end = comma_after(text, last.end).map_or(last.end, |comma| comma + 1);
                let from = own_start(text, after_comment(text, open), first.start);
                (from, after_comment(text, end))
            }
            _ => (close, close),
        };
        let (above, below) = (text[open..from].trim_end(), text[to..close].trim_end());
        if !above.is_empty() || !below.is_empty() {
            let start = open + above.len();
            let end = if below.is_empty() { close } else { to };
            let mut new = String::new();
            if !added.is_empty() {
                new = format!("\n{indent}{}", added.join(&format!(",\n{indent}")));
            }
            if below.is_empty() {
                new += &format!("\n{outer}");
            }
            return vec![Piece {
                range: start..end,
                new,
                edits: all_edits(),
            }];
        }
        let new = if added.is_empty() {
            String::new()
        } else if on_lines {
            format!("\n{indent}{}\n{outer}", added.join(&format!(",\n{indent}")))
        } else {
            added.join(", ")
        };
        return vec![Piece {
            range: open..close,
            new,
            edits: all_edits(),
        }];
    }
    let mut pieces = Vec::new();
    let commas: Vec<Option<usize>> = parts
        .iter()
        .map(|part| comma_after(text, part.end))
        .collect();
    // Where each part ends, with its comma and a comment on the same line.
    let tail = |index: usize| {
        let end = commas[index].map_or(parts[index].end, |comma| comma + 1);
        after_comment(text, end)
    };
    let head = |index: usize| match index {
        0 => after_comment(text, open),
        index => tail(index - 1),
    };
    let last_kept = *kept.last().expect("something is kept");
    let has_last_comma = commas[count - 1].is_some();
    let mut removed: Vec<(usize, usize)> = pending.removed.clone();
    removed.sort_unstable();
    for run in removed.chunk_by(|a, b| a.0 + 1 == b.0) {
        let (first, last) = (run[0].0, run[run.len() - 1].0);
        let start = own_start(text, head(first), parts[first].start);
        pieces.push(Piece {
            range: start..tail(last),
            new: String::new(),
            edits: run.iter().map(|(_, edit)| *edit).collect(),
        });
    }

    // Like the last of the others, or the first if there is no other.
    let model = last_kept;
    let before = &text[head(model)..parts[model].start];
    let indent = indentation(text, parts[model].start).to_owned();
    let gap = if before.contains('\n') {
        format!("\n{indent}")
    } else if model > 0 {
        before.to_owned()
    } else {
        " ".to_owned()
    };
    let colon = match &node.kind {
        Kind::Object(members) => colon(text, &members[model]),
        _ => String::new(),
    };
    let order = order_of(text, node);
    let mut at_end = Vec::new();
    let mut in_order: Vec<(usize, &Added)> = Vec::new();
    for added in &pending.added {
        let place = match (&added.key, order) {
            (Some(key), Some(order)) => {
                let keys = node.keys(text);
                keys.iter().position(|other| order(key, other).is_lt())
            }
            _ => None,
        };
        match place {
            Some(place) if place <= last_kept => in_order.push((place, added)),
            _ => at_end.push(added),
        }
    }
    if let Some(order) = order {
        let by_key = |a: &&Added, b: &&Added| match (&a.key, &b.key) {
            (Some(a), Some(b)) => order(a, b),
            _ => Ordering::Equal,
        };
        in_order.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| by_key(&a.1, &b.1)));
        at_end.sort_by(by_key);
    }
    for (place, added) in in_order {
        // The first one can have no space before it that shows the style.
        let gap = match place {
            0 if !gap.contains('\n') => {
                let first = &text[open..parts[0].start];
                if first.trim().is_empty() { first } else { &gap }
            }
            _ => &gap,
        };
        let mut new = format!("{gap}{},", write_added(added, &indent, &colon));
        let at = head(place);
        // Without lines, the next one needs its distance.
        if place == 0 && !gap.contains('\n') && at == parts[0].start {
            new.push(' ');
        }
        pieces.push(Piece {
            range: at..at,
            new,
            edits: added.edits.clone(),
        });
    }

    let end_comma = if last_kept == count - 1 {
        commas[last_kept]
    } else {
        None
    };
    if !at_end.is_empty() {
        let edits: Vec<usize> = at_end
            .iter()
            .flat_map(|added| added.edits.clone())
            .collect();
        let added: Vec<String> = at_end
            .iter()
            .map(|added| format!("{gap}{}", write_added(added, &indent, &colon)))
            .collect();
        let mut new = added.join(",");
        if has_last_comma {
            new.push(',');
        }
        if last_kept == count - 1 && end_comma.is_none() {
            let end = parts[last_kept].end;
            if tail(last_kept) == end {
                new.insert(0, ',');
            } else {
                pieces.push(Piece {
                    range: end..end,
                    new: ",".to_owned(),
                    edits: edits.clone(),
                });
            }
        }
        // Those after the last kept one are gone, but its comma is there.
        let at = tail(last_kept);
        pieces.push(Piece {
            range: at..at,
            new,
            edits,
        });
    } else if last_kept < count - 1
        && !has_last_comma
        && let Some(comma) = commas[last_kept]
    {
        // The last one has no comma, as before.
        let edits = removed.iter().filter(|(index, _)| *index > last_kept);
        pieces.push(Piece {
            range: comma..comma + 1,
            new: String::new(),
            edits: edits.map(|(_, edit)| *edit).collect(),
        });
    }
    pieces.sort_by_key(|piece| (piece.range.start, piece.range.end));
    pieces
}

type Order = fn(&str, &str) -> Ordering;

/// The order that the keys are in, if they are.
fn order_of(text: &str, node: &Node) -> Option<Order> {
    let keys = node.keys(text);
    let orders: [Order; 2] = [
        |a, b| a.cmp(b),
        |a, b| {
            let lower = |text: &str| text.to_lowercase();
            lower(a).cmp(&lower(b)).then_with(|| a.cmp(b))
        },
    ];
    let is_sorted = |order: &Order| keys.is_sorted_by(|a, b| order(a, b).is_le());
    orders
        .into_iter()
        .filter(|_| keys.len() > 1)
        .find(is_sorted)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Adds and removes at a path.
    fn edited(text: &str, path: &str, add: &[(&str, &str)], remove: &[&str]) -> String {
        let json = parse(text).unwrap();
        let path = if path.is_empty() {
            Vec::new()
        } else {
            read_path(path).unwrap()
        };
        let Lookup::Value { node, .. } = look_up(text, &json.root, &path) else {
            panic!("no {path:?}");
        };
        let mut pending = Pending::default();
        for (key, value) in add {
            let key = (!key.is_empty()).then(|| (*key).to_owned());
            pending.add(0, key, New::Raw((*value).to_owned())).unwrap();
        }
        for key in remove {
            let Lookup::Value {
                parent: Some((_, index)),
                ..
            } = look_up(text, node, &[(*key).to_owned()])
            else {
                panic!("no {key}");
            };
            pending.remove(0, index).unwrap();
        }
        let style = Style::of(text, &json.root);
        let mut out = String::new();
        let mut at = 0;
        for piece in write(text, &style, node, pending) {
            out += &text[at..piece.range.start];
            out += &piece.new;
            at = piece.range.end;
        }
        out += &text[at..];
        let result = parse(&out).unwrap_or_else(|error| panic!("{error}\n{out}"));
        assert_eq!(result.is_relaxed, json.is_relaxed, "{out}");
        out
    }

    #[test]
    fn members_go_where_they_belong() {
        let sorted = "{\n  \"a\": 1,\n  \"c\": 3\n}\n";
        assert_eq!(
            edited(sorted, "", &[("b", "2"), ("d", "4"), ("bb", "22")], &[]),
            "{\n  \"a\": 1,\n  \"b\": 2,\n  \"bb\": 22,\n  \"c\": 3,\n  \"d\": 4\n}\n"
        );
        assert_eq!(
            edited(sorted, "", &[("B", "0")], &[]),
            "{\n  \"B\": 0,\n  \"a\": 1,\n  \"c\": 3\n}\n"
        );
        let loose = "{\n\t\"z\" : 1,\n\t\"a\" : 3\n}";
        assert_eq!(
            edited(loose, "", &[("b", "2")], &[]),
            "{\n\t\"z\" : 1,\n\t\"a\" : 3,\n\t\"b\" : 2\n}"
        );
    }

    #[test]
    fn values_on_one_line_stay_there() {
        assert_eq!(
            edited("{\"a\":[1, 2]}", "/a", &[("", "3")], &[]),
            "{\"a\":[1, 2, 3]}"
        );
        assert_eq!(edited("[1,2,3]", "", &[("", "4")], &["0"]), "[2,3,4]");
        assert_eq!(
            edited("{ \"b\": 1, \"c\": 2 }", "", &[("a", "0")], &[]),
            "{ \"a\": 0, \"b\": 1, \"c\": 2 }"
        );
        assert_eq!(
            edited("{\"b\":1,\"c\":2}", "", &[("a", "0")], &[]),
            "{\"a\":0, \"b\":1,\"c\":2}"
        );
        assert_eq!(
            edited("{ \"a\": 1, \"b\": 2 }", "", &[], &["a"]),
            "{ \"b\": 2 }"
        );
        assert_eq!(
            edited("{ \"a\": 1, \"b\": 2 }", "", &[], &["b"]),
            "{ \"a\": 1 }"
        );
        assert_eq!(edited("[1]", "", &[], &["0"]), "[]");
    }

    #[test]
    fn empty_ones_get_lines_if_the_file_has_them() {
        let text = "{\n  \"a\": {},\n  \"b\": []\n}";
        assert_eq!(
            edited(text, "/a", &[("x", "1"), ("y", "{\n  \"z\": 2\n}")], &[]),
            "{\n  \"a\": {\n    \"x\": 1,\n    \"y\": {\n      \"z\": 2\n    }\n  },\n  \"b\": []\n}"
        );
        assert_eq!(
            edited(text, "/b", &[("", "1")], &[]),
            "{\n  \"a\": {},\n  \"b\": [1]\n}"
        );
        assert_eq!(edited("{}", "", &[("x", "1")], &[]), "{\n  \"x\": 1\n}");
    }

    #[test]
    fn comments_stay_with_their_value() {
        let text = "{\n  // one\n  \"a\": 1, // first\n  // two\n  \"b\": 2, // second\n  \"c\": 3 // third\n}";
        assert_eq!(
            edited(text, "", &[], &["b"]),
            "{\n  // one\n  \"a\": 1, // first\n  \"c\": 3 // third\n}"
        );
        assert_eq!(
            edited(text, "", &[("d", "4")], &[]),
            "{\n  // one\n  \"a\": 1, // first\n  // two\n  \"b\": 2, // second\n  \"c\": 3, // third\n  \"d\": 4\n}"
        );
        assert_eq!(
            edited(text, "", &[], &["c"]),
            "{\n  // one\n  \"a\": 1, // first\n  // two\n  \"b\": 2 // second\n}"
        );
        let trailing = "{\n  \"a\": 1,\n  \"b\": 2,\n}";
        assert_eq!(
            edited(trailing, "", &[("c", "3")], &["b"]),
            "{\n  \"a\": 1,\n  \"c\": 3,\n}"
        );
        assert_eq!(edited(trailing, "", &[], &["b"]), "{\n  \"a\": 1,\n}");
    }

    #[test]
    fn mistakes_are_found_with_their_place() {
        for (text, message) in [
            ("{\n  \"a\" 1\n}", "no ':' after a key at line 2 col 7"),
            ("{\"a\": 1 \"b\": 2}", "no ',' or '}' at line 1 col 9"),
            ("[1] 2", "there is more after the value at line 1 col 5"),
            ("{a: 1}", "no key in quotes at line 1 col 2"),
            ("[01]", "no JSON value at line 1 col 2"),
            ("[\"a", "a string without its end at line 1 col 4"),
            ("[\"\\x\"]", "a string with a wrong escape at line 1 col 2"),
            ("", "no JSON value at line 1 col 1"),
        ] {
            assert_eq!(parse(text).unwrap_err(), message, "{text}");
        }
        assert!(parse(&"[".repeat(100_000)).unwrap_err().contains("nested"));
    }

    #[test]
    fn paths() {
        assert_eq!(read_path("/a~1b/c~0/0").unwrap(), ["a/b", "c~", "0"]);
        assert_eq!(read_path("[\"a/b\", 0]").unwrap(), ["a/b", "0"]);
        assert!(read_path("a.b").is_err() && read_path("/").is_err() && read_path("[]").is_err());
    }
}
