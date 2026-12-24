//! Changes values in block-style YAML by path, and leaves the rest as it is.
//!
//! This reads only as much YAML as configuration files use. What it does not
//! understand (anchors, tags, several documents, paths into `{...}`), it refuses.

use std::ops::Range;

use serde_json::{Map, Value};

type Failed = String;

/// The lines of a file, and the same with the dashes of lists as spaces, so that
/// `- name: x` reads like a mapping that is indented by two.
struct Yaml {
    lines: Vec<String>,
    view: Vec<String>,
}

/// A mapping or list: its lines and the column where its entries start.
#[derive(Debug, Clone)]
struct Block {
    lines: Range<usize>,
    indent: usize,
}

#[derive(Debug, Clone)]
struct Entry {
    /// `None` in a list.
    key: Option<String>,
    /// First line, up to the next entry.
    lines: Range<usize>,
    /// Where the value starts on the first line.
    at: usize,
}

enum Node {
    Mapping(Vec<Entry>),
    List(Vec<Entry>),
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// Neither empty nor only a comment.
fn is_content(line: &str) -> bool {
    let line = line.trim_start();
    !line.is_empty() && !line.starts_with('#')
}

/// Where a quoted scalar ends, after its quote.
fn quoted_end(text: &str) -> Option<usize> {
    let quote = text.chars().next()?;
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        if c == '\\' && quote == '"' {
            chars.next();
        } else if c == quote {
            if quote == '\'' && chars.peek().is_some_and(|(_, next)| *next == '\'') {
                chars.next();
            } else {
                return Some(at + 1);
            }
        }
    }
    None
}

/// Splits a value from the comment behind it. Returns the length of the value.
fn value_len(text: &str) -> usize {
    let mut at = 0;
    let bytes = text.as_bytes();
    while at < bytes.len() {
        let is_start = at == 0 || matches!(bytes[at - 1], b' ' | b',' | b'[' | b'{' | b':');
        match bytes[at] {
            b'"' | b'\'' if is_start => match quoted_end(&text[at..]) {
                Some(length) => at += length,
                None => return text.trim_end().len(),
            },
            b'#' if at == 0 || bytes[at - 1] == b' ' => break,
            _ => at += 1,
        }
    }
    text[..at].trim_end().len()
}

/// The key of a line of a mapping, and where its value starts.
fn key_of(text: &str) -> Option<(String, usize)> {
    let (key, after) = if text.starts_with(['"', '\'']) {
        let end = quoted_end(text)?;
        let Value::String(key) = scalar(&text[..end]).ok()? else {
            return None;
        };
        (key, end)
    } else {
        let end = text
            .match_indices(':')
            .map(|(at, _)| at)
            .find(|at| matches!(text.as_bytes().get(at + 1), None | Some(b' ')))?;
        (text[..end].trim_end().to_owned(), end)
    };
    let rest = text[after..].trim_start().strip_prefix(':')?;
    if !rest.is_empty() && !rest.starts_with(' ') {
        return None;
    }
    Some((key, text.len() - rest.trim_start().len()))
}

/// Reads a plain or quoted scalar as YAML 1.2 does.
fn scalar(text: &str) -> Result<Value, Failed> {
    if text.starts_with('"') {
        return serde_json::from_str(text).map_err(|_| format!("cannot read {text}"));
    }
    if let Some(inner) = text.strip_prefix('\'') {
        let inner = inner.strip_suffix('\'').ok_or("a quote is not closed")?;
        return Ok(Value::String(inner.replace("''", "'")));
    }
    if text.starts_with(['&', '*', '!', '|', '>', '%', '@', '`']) {
        return Err(format!("cannot read '{text}'"));
    }
    Ok(match text {
        "" | "~" | "null" | "Null" | "NULL" => Value::Null,
        "true" | "True" | "TRUE" => Value::Bool(true),
        "false" | "False" | "FALSE" => Value::Bool(false),
        text => match serde_json::from_str(text) {
            Ok(Value::Number(number)) => Value::Number(number),
            _ => Value::String(text.to_owned()),
        },
    })
}

/// Reads `[a, b]` and `{a: b}`.
fn flow(text: &str) -> Result<(Value, usize), Failed> {
    let skip = |at: usize| at + (text[at..].len() - text[at..].trim_start().len());
    let close = match text.as_bytes().first() {
        Some(b'[') => b']',
        Some(b'{') => b'}',
        _ => {
            let end = if text.starts_with(['"', '\'']) {
                quoted_end(text).ok_or("a quote is not closed")?
            } else {
                let end = text.char_indices().find(|(at, c)| {
                    matches!(c, ',' | ']' | '}' | '[' | '{')
                        || (*c == ':' && text[at + 1..].starts_with([' ', ',', '}']))
                });
                end.map_or(text.len(), |(at, _)| at)
            };
            return Ok((scalar(text[..end].trim_end())?, end));
        }
    };
    let (mut list, mut map) = (Vec::new(), Map::new());
    let mut at = skip(1);
    loop {
        if text.as_bytes().get(at) == Some(&close) {
            let value = match close {
                b']' => Value::Array(list),
                _ => Value::Object(map),
            };
            return Ok((value, at + 1));
        }
        let (value, length) = flow(&text[at..])?;
        at = skip(at + length);
        if close == b'}' {
            let key = match value {
                Value::String(key) => key,
                other => other.to_string(),
            };
            let mut member = Value::Null;
            if text[at..].starts_with(':') {
                at = skip(at + 1);
                let (value, length) = flow(&text[at..])?;
                member = value;
                at = skip(at + length);
            }
            map.insert(key, member);
        } else {
            list.push(value);
        }
        match text.as_bytes().get(at) {
            Some(b',') => at = skip(at + 1),
            Some(c) if *c == close => {}
            _ => return Err(format!("cannot read '{text}'")),
        }
    }
}

/// Whether a string can be written without quotes, also for YAML 1.1.
fn is_plain(text: &str) -> bool {
    let first = |c: char| c.is_alphanumeric() || matches!(c, '_' | '/' | '.' | '$' | '(' | '^');
    let words = [
        "true", "false", "yes", "no", "on", "off", "null", "y", "n", ".nan", ".inf",
    ];
    let looks_like_number = || {
        text.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '.'))
            && text.chars().all(|c| {
                c.is_ascii_hexdigit()
                    || matches!(c, '.' | '_' | ':' | '-' | '+' | 'x' | 'o' | 'T' | 'Z' | ' ')
            })
    };
    text.starts_with(first)
        && !text.contains(": ")
        && !text.contains(" #")
        && !text.ends_with([':', ' '])
        && !text.contains(|c: char| c.is_control())
        && !words.contains(&text.to_lowercase().as_str())
        && !looks_like_number()
}

fn inline(value: &Value, old: &str, in_flow: bool) -> Option<String> {
    Some(match value {
        Value::String(text) => {
            let is_plain = is_plain(text) && !(in_flow && text.contains([',', '[', ']', '{', '}']));
            let is_simple = !text.contains(|c: char| c.is_control());
            if old.starts_with('\'') && is_simple {
                format!("'{}'", text.replace('\'', "''"))
            } else if is_plain && !old.starts_with('"') {
                text.clone()
            } else {
                Value::String(text.clone()).to_string()
            }
        }
        Value::Array(values) if values.is_empty() => "[]".to_owned(),
        Value::Object(members) if members.is_empty() => "{}".to_owned(),
        Value::Array(values) if old.starts_with('[') => {
            let values: Option<Vec<String>> =
                values.iter().map(|value| inline(value, "", true)).collect();
            format!("[{}]", values?.join(", "))
        }
        Value::Array(_) | Value::Object(_) => return None,
        other => other.to_string(),
    })
}

/// A value as it stands behind `key:` or `-`, with the lines below it.
fn write(value: &Value, old: &str, indent: usize, step: usize, in_list: bool) -> String {
    if let Value::String(text) = value
        && text.trim_end_matches('\n').contains('\n')
        && !text.contains(|c: char| c.is_control() && c != '\n')
        && !text.starts_with([' ', '\n'])
        && !text.ends_with("\n\n")
    {
        let mark = if text.ends_with('\n') { "|" } else { "|-" };
        let pad = " ".repeat(indent + step);
        let lines = text.lines().map(|line| match line {
            "" => "\n".to_owned(),
            line => format!("\n{pad}{line}"),
        });
        return format!(" {mark}{}", lines.collect::<String>());
    }
    if let Some(text) = inline(value, old, false) {
        return format!(" {text}");
    }
    let mut out = String::new();
    let inner = indent + step;
    let pad = " ".repeat(inner);
    match value {
        Value::Array(values) => {
            for value in values {
                out += &format!("\n{pad}-{}", write(value, "", inner, 2, true));
            }
        }
        Value::Object(members) => {
            for (index, (key, value)) in members.iter().enumerate() {
                let start = if in_list && index == 0 {
                    " ".to_owned()
                } else {
                    format!("\n{pad}")
                };
                out += &format!(
                    "{start}{}:{}",
                    key_text(key),
                    write(value, "", inner, step, false)
                );
            }
        }
        _ => {}
    }
    out
}

fn key_text(key: &str) -> String {
    // GitHub's `on` is written without quotes everywhere.
    if key == "on" || is_plain(key) {
        key.to_owned()
    } else {
        Value::String(key.to_owned()).to_string()
    }
}

fn shown(path: &[String]) -> String {
    crate::json::show_path(path)
}

impl Yaml {
    fn new(text: &str) -> Result<Self, Failed> {
        let lines: Vec<String> = text.lines().map(str::to_owned).collect();
        let marks = lines.iter().enumerate().filter(|(_, line)| {
            line.as_str() == "---" || line.starts_with("--- ") || line.as_str() == "..."
        });
        let content = lines.iter().position(|line| is_content(line));
        let mut view = lines.clone();
        for (index, _) in marks {
            if Some(index) != content {
                return Err("holds several documents, which this cannot edit".to_owned());
            }
            view[index].clear();
        }
        Ok(Self { lines, view })
    }

    fn root(&self) -> Block {
        let first = self.view.iter().find(|line| is_content(line));
        Block {
            lines: 0..self.view.len(),
            indent: first.map_or(0, |line| indent_of(line)),
        }
    }

    /// The entries of a mapping or list.
    fn node(&self, block: &Block) -> Result<Node, Failed> {
        let mut entries: Vec<Entry> = Vec::new();
        let mut is_list = None;
        for number in block.lines.clone() {
            let line = &self.view[number];
            if !is_content(line) || indent_of(line) > block.indent {
                continue;
            }
            let unknown = || {
                format!(
                    "line {} is not understood: {}",
                    number + 1,
                    self.lines[number]
                )
            };
            if indent_of(line) < block.indent {
                return Err(unknown());
            }
            let text = &line[block.indent..];
            let dash = text == "-" || text.starts_with("- ");
            if is_list == Some(false) && dash {
                // A list at the same column as the key above it.
                continue;
            }
            is_list = is_list.or(Some(dash));
            let (key, at) = match (is_list, dash) {
                (Some(true), true) => {
                    let rest = text[1..].trim_start();
                    (None, text.len() - rest.len())
                }
                (Some(false), false) => {
                    let (key, at) = key_of(text).ok_or_else(unknown)?;
                    (Some(key), at)
                }
                _ => return Err(unknown()),
            };
            if let Some(last) = entries.last_mut() {
                last.lines.end = number;
            }
            entries.push(Entry {
                key,
                lines: number..block.lines.end,
                at: block.indent + at,
            });
        }
        for entry in &mut entries {
            // Empty lines and comments behind it belong to what follows.
            let lines = entry.lines.clone();
            let last = lines.rev().find(|line| {
                *line == entry.lines.start
                    || is_content(&self.view[*line])
                    || (!self.view[*line].trim().is_empty()
                        && indent_of(&self.view[*line]) > block.indent)
            });
            entry.lines.end = last.unwrap_or(entry.lines.start) + 1;
        }
        Ok(match is_list {
            Some(true) => Node::List(entries),
            _ => Node::Mapping(entries),
        })
    }

    fn value_text(&self, entry: &Entry) -> &str {
        let text = &self.view[entry.lines.start][entry.at..];
        &text[..value_len(text)]
    }

    /// The mapping or list that is the value of an entry, if it is one in block
    /// style.
    fn inner(&mut self, entry: &Entry) -> Option<Block> {
        let text = self.value_text(entry).to_owned();
        let first = entry.lines.start;
        if entry.key.is_none() && !text.is_empty() {
            let is_nested = text == "-" || text.starts_with("- ") || key_of(&text).is_some();
            if !is_nested || text.starts_with(['[', '{', '&', '*', '!', '|', '>']) {
                return None;
            }
            // `- name: x` is a mapping that starts behind the dash.
            let line = &self.view[first];
            self.view[first] = " ".repeat(entry.at) + &line[entry.at..];
            return Some(Block {
                lines: entry.lines.clone(),
                indent: entry.at,
            });
        }
        if !text.is_empty() {
            return None;
        }
        let lines = first + 1..entry.lines.end;
        let content = lines.clone().find(|line| is_content(&self.view[*line]))?;
        Some(Block {
            lines,
            indent: indent_of(&self.view[content]),
        })
    }

    fn read(&mut self, entry: &Entry) -> Result<Value, Failed> {
        if let Some(block) = self.inner(entry) {
            return self.read_block(&block);
        }
        let text = self.value_text(entry).to_owned();
        let below = &self.lines[entry.lines.start + 1..entry.lines.end];
        if text.starts_with(['|', '>']) {
            let content = below.iter().find(|line| !line.trim().is_empty());
            let indent = content.map_or(0, |line| indent_of(line));
            let lines: Vec<&str> = below
                .iter()
                .map(|line| line.get(indent..).unwrap_or(""))
                .collect();
            if text.starts_with('>') || !matches!(text.as_str(), "|" | "|-") {
                return Err(format!("cannot read text after '{text}'"));
            }
            let joined = lines.join("\n");
            let joined = joined.trim_end_matches('\n');
            return Ok(Value::String(match text.as_str() {
                "|" => format!("{joined}\n"),
                _ => joined.to_owned(),
            }));
        }
        if below.iter().any(|line| is_content(line)) {
            return Err(format!(
                "line {} has a value of several lines",
                entry.lines.start + 1
            ));
        }
        if text.starts_with(['[', '{']) {
            return Ok(flow(&text)?.0);
        }
        scalar(&text)
    }

    fn read_block(&mut self, block: &Block) -> Result<Value, Failed> {
        Ok(match self.node(block)? {
            Node::List(entries) => {
                let values: Result<_, _> = entries.iter().map(|entry| self.read(entry)).collect();
                Value::Array(values?)
            }
            Node::Mapping(entries) => {
                let mut map = Map::new();
                for entry in &entries {
                    let value = self.read(entry)?;
                    map.insert(entry.key.clone().unwrap_or_default(), value);
                }
                Value::Object(map)
            }
        })
    }

    /// Follows the path as far as it goes. Returns the last block, the entry in
    /// it if there is one, and how many keys were used for the block.
    fn find(&mut self, path: &[String]) -> Result<(Block, Option<Entry>, usize), Failed> {
        let mut block = self.root();
        for (depth, key) in path.iter().enumerate() {
            let entry = match self.node(&block)? {
                Node::Mapping(entries) => {
                    let mut same = entries
                        .into_iter()
                        .filter(|entry| entry.key.as_ref() == Some(key));
                    let entry = same.next();
                    if same.next().is_some() {
                        return Err(format!(
                            "{} is there more than once",
                            shown(&path[..=depth])
                        ));
                    }
                    entry
                }
                Node::List(entries) => {
                    if key != "-" && key.parse::<usize>().is_err() {
                        return Err(format!(
                            "{} is a list: give an index, or - to add to it",
                            shown(&path[..depth])
                        ));
                    }
                    let index: Option<usize> = key.parse().ok();
                    if index.is_some_and(|index| index > entries.len()) {
                        return Err(format!(
                            "{} has only {} items",
                            shown(&path[..depth]),
                            entries.len()
                        ));
                    }
                    index.and_then(|index| entries.into_iter().nth(index))
                }
            };
            let Some(entry) = entry else {
                return Ok((block, None, depth));
            };
            if depth + 1 == path.len() {
                return Ok((block, Some(entry), depth));
            }
            match self.inner(&entry) {
                Some(inner) => block = inner,
                None if self.value_text(&entry).is_empty() => {
                    return Ok((block, Some(entry), depth));
                }
                None => {
                    return Err(format!(
                        "{} is '{}', and a path cannot lead into that: set it as a whole",
                        shown(&path[..=depth]),
                        self.value_text(&entry)
                    ));
                }
            }
        }
        Err("the path is empty".to_owned())
    }

    /// Spaces per level.
    fn step(&self) -> usize {
        let mut last = 0;
        for line in self.lines.iter().filter(|line| is_content(line)) {
            let indent = indent_of(line);
            if indent > last && !line.trim_start().starts_with('-') {
                return indent - last;
            }
            last = indent;
        }
        2
    }

    fn text(&self) -> String {
        let mut text = self.lines.join("\n");
        text.push('\n');
        text
    }
}

fn nested(path: &[String], value: Value) -> Result<Value, Failed> {
    path.iter()
        .rev()
        .try_fold(value, |value, key| match key.as_str() {
            "-" | "0" => Ok(Value::Array(vec![value])),
            key => Ok(Value::Object(Map::from_iter([(key.to_owned(), value)]))),
        })
}

/// The value at a path, `None` if there is none.
pub fn get(text: &str, path: &[String]) -> Result<Option<Value>, Failed> {
    let mut yaml = Yaml::new(text)?;
    if path.is_empty() {
        let root = yaml.root();
        return yaml.read_block(&root).map(Some);
    }
    match yaml.find(path)? {
        (_, Some(entry), depth) if depth + 1 == path.len() => yaml.read(&entry).map(Some),
        _ => Ok(None),
    }
}

pub fn set(text: &str, path: &[String], value: &Value) -> Result<String, Failed> {
    // An item of `[a, b]`: the list is written anew.
    if let Some((last, parent)) = path.split_last()
        && !parent.is_empty()
        && let Ok((_, Some(entry), depth)) = Yaml::new(text)?.find(parent)
        && depth + 1 == parent.len()
        && let mut yaml = Yaml::new(text)?
        && yaml.value_text(&entry).starts_with('[')
        && let Value::Array(mut values) = yaml.read(&entry)?
    {
        let at = if last == "-" {
            Some(values.len())
        } else {
            last.parse().ok()
        };
        match at {
            Some(at) if at < values.len() => values[at] = value.clone(),
            Some(at) if at == values.len() => values.push(value.clone()),
            _ => return Err(format!("{} has only {} items", shown(parent), values.len())),
        }
        return set(text, parent, &Value::Array(values));
    }
    let mut yaml = Yaml::new(text)?;
    let step = yaml.step();
    let (block, entry, depth) = yaml.find(path)?;
    let rest = &path[depth + 1..];
    let new = nested(rest, value.clone())?;
    let is_list = matches!(yaml.node(&block)?, Node::List(_));
    let width = if is_list { 2 } else { step };
    if let Some(entry) = entry {
        let first = entry.lines.start;
        let line = yaml.lines[first].clone();
        let old = yaml.value_text(&entry).to_owned();
        if old.starts_with(['&', '*', '!']) {
            return Err(format!(
                "{} is '{old}', which this cannot edit",
                shown(path)
            ));
        }
        let after = &line[entry.at + old.len()..];
        let written = write(&new, &old, block.indent, width, is_list);
        let mut out = line[..entry.at].trim_end().to_owned();
        // The comment behind the old value stays on the line.
        match written.split_once('\n') {
            Some((head, tail)) => out += &format!("{head}{}\n{tail}", after.trim_end()),
            None => out += &format!("{written}{after}"),
        }
        yaml.lines.splice(entry.lines, [out]);
    } else {
        let entries = match yaml.node(&block)? {
            Node::Mapping(entries) | Node::List(entries) => entries,
        };
        let pad = " ".repeat(block.indent);
        let written = write(&new, "", block.indent, width, is_list);
        let line = if is_list {
            format!("{pad}-{written}")
        } else {
            format!("{pad}{}:{written}", key_text(&path[depth]))
        };
        let at = entries
            .last()
            .map_or(yaml.lines.len(), |last| last.lines.end);
        yaml.lines.insert(at, line);
    }
    let out = yaml.text();
    // What was written has to read as what was meant.
    let mut full = path.to_vec();
    if let Some(last) = full.last_mut()
        && last == "-"
    {
        let list = get(&out, &path[..path.len() - 1])?;
        let count = list.as_ref().and_then(Value::as_array).map_or(0, Vec::len);
        *last = count.saturating_sub(1).to_string();
    }
    if get(&out, &full)?.as_ref() != Some(value) {
        return Err(format!("cannot write this value at {}", shown(path)));
    }
    Ok(out)
}

pub fn unset(text: &str, path: &[String]) -> Result<Option<String>, Failed> {
    let mut yaml = Yaml::new(text)?;
    let (block, Some(entry), depth) = yaml.find(path)? else {
        return Ok(None);
    };
    if depth + 1 < path.len() {
        return Ok(None);
    }
    let (Node::Mapping(entries) | Node::List(entries)) = yaml.node(&block)?;
    if entries.len() == 1 && !block.lines.is_empty() && depth > 0 {
        return Err(format!(
            "{} is the only entry of {}: remove that, or set it to another value",
            shown(path),
            shown(&path[..depth])
        ));
    }
    let first = entry.lines.start;
    // The first key behind a dash: the next one takes its place there.
    let head = &yaml.lines[first][..block.indent];
    if head.contains('-') {
        let head = head.to_owned();
        let next = entry.lines.end;
        let rest = yaml.lines[next]
            .get(block.indent..)
            .unwrap_or("")
            .to_owned();
        if !is_content(&rest) {
            return Err(format!(
                "cannot remove {}: a comment follows it",
                shown(path)
            ));
        }
        yaml.lines[next] = head + &rest;
    }
    yaml.lines.drain(entry.lines);
    Ok(Some(yaml.text()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CI: &str = "\
# build
name: CI
on:
  push:
    branches: [main, 'release/*']  # both
env:
  A: \"1\"

jobs:
  test:
    runs-on: ubuntu-latest # cheap
    steps:
      - uses: actions/checkout@v4
      - name: Test
        run: |
          cargo test

          echo done
      # last
      - run: ls

  lint:
    runs-on: ubuntu-latest
";

    fn path(text: &str) -> Vec<String> {
        crate::json::read_path(text).unwrap()
    }

    #[test]
    fn reads() {
        for (at, expected) in [
            ("/name", json!("CI")),
            ("/on/push/branches", json!(["main", "release/*"])),
            ("/env/A", json!("1")),
            ("/jobs/test/steps/0/uses", json!("actions/checkout@v4")),
            ("/jobs/test/steps/1/run", json!("cargo test\n\necho done\n")),
            ("/jobs/lint", json!({"runs-on": "ubuntu-latest"})),
        ] {
            assert_eq!(get(CI, &path(at)).unwrap(), Some(expected), "{at}");
        }
        assert_eq!(get(CI, &path("/jobs/none")).unwrap(), None);
    }

    #[test]
    fn sets() {
        for (at, value, old, new) in [
            (
                "/jobs/test/runs-on",
                json!("macos-latest"),
                "ubuntu-latest # cheap",
                "macos-latest # cheap",
            ),
            (
                "/on/push/branches",
                json!(["main", "a, b"]),
                "[main, 'release/*']",
                "[main, \"a, b\"]",
            ),
            (
                "/on/push/branches/-",
                json!("dev"),
                "[main, 'release/*']",
                "[main, release/*, dev]",
            ),
            (
                "/env/B",
                json!("yes"),
                "  A: \"1\"\n",
                "  A: \"1\"\n  B: \"yes\"\n",
            ),
            ("/env/A", json!(2), "A: \"1\"", "A: 2"),
            (
                "/jobs/lint/timeout-minutes",
                json!(5),
                "    runs-on: ubuntu-latest\n",
                "    runs-on: ubuntu-latest\n    timeout-minutes: 5\n",
            ),
            (
                "/jobs/test/steps/1/name",
                json!("Unit"),
                "name: Test",
                "name: Unit",
            ),
            (
                "/jobs/test/steps/1/run",
                json!("a\nb\n"),
                "          cargo test\n\n          echo done\n",
                "          a\n          b\n",
            ),
            (
                "/jobs/test/steps/-",
                json!({"run": "x", "env": {"C": 1}}),
                "      - run: ls\n",
                "      - run: ls\n      - run: x\n        env:\n          C: 1\n",
            ),
            (
                "/permissions/contents",
                json!("read"),
                "  lint:\n    runs-on: ubuntu-latest\n",
                "  lint:\n    runs-on: ubuntu-latest\npermissions:\n  contents: read\n",
            ),
        ] {
            assert_eq!(CI.matches(old).count(), 1, "{old}");
            assert_eq!(
                set(CI, &path(at), &value).unwrap(),
                CI.replace(old, new),
                "{at}"
            );
        }
    }

    #[test]
    fn removes() {
        assert_eq!(
            unset(CI, &path("/jobs/test/steps/1/name"))
                .unwrap()
                .unwrap(),
            CI.replace("- name: Test\n        run", "- run")
        );
        assert_eq!(unset(CI, &path("/env/Z")).unwrap(), None);
    }

    #[test]
    fn refuses_what_it_does_not_know() {
        assert!(set("a: 1\n---\nb: 1\n", &path("/a"), &json!(2)).is_err());
        assert!(set("a: &x 1\n", &path("/a"), &json!(2)).is_err());
        assert!(set("a: {b: 1}\n", &path("/a/b"), &json!(2)).is_err());
        assert!(set("- a\n- b\n", &path("/x"), &json!(2)).is_err());
    }
}
