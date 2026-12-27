//! XML with the position of every element.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

#[derive(Debug)]
pub struct Element {
    pub name: String,
    /// The start tag, or the whole of an element like `<a/>`.
    pub open: Range<usize>,
    /// The end tag. Empty for an element like `<a/>`.
    pub close: Range<usize>,
    /// Index of the element around it.
    parent: usize,
}

impl Element {
    pub fn range(&self) -> Range<usize> {
        self.open.start..self.close.end
    }

    pub fn is_closed(&self) -> bool {
        self.close.is_empty()
    }

    /// The outermost element of a file.
    pub fn is_outermost(&self) -> bool {
        self.parent == 0
    }

    /// What stands between the tags, if there are two.
    pub fn inner_or_empty(&self) -> Range<usize> {
        if self.is_closed() {
            self.open.end..self.open.end
        } else {
            self.inner()
        }
    }

    pub fn inner(&self) -> Range<usize> {
        self.open.end..self.close.start
    }
}

/// The elements in the order of their start tags. The first one stands for the
/// file.
#[derive(Debug)]
pub struct Xml {
    pub elements: Vec<Element>,
}

fn place(text: &str, at: usize) -> String {
    format!("line {}", text[..at].matches('\n').count() + 1)
}

pub fn parse(text: &str) -> Result<Xml, String> {
    let mut elements = vec![Element {
        name: String::new(),
        open: 0..0,
        close: text.len()..text.len(),
        parent: 0,
    }];
    let mut around = vec![0];
    let mut at = 0;
    while let Some(found) = text[at..].find('<') {
        let start = at + found;
        let rest = &text[start..];
        let skipped = [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")];
        let skipped = skipped.iter().find(|(open, _)| rest.starts_with(open));
        if let Some((open, close)) = skipped {
            let Some(end) = rest[open.len()..].find(close) else {
                return Err(format!("'{open}' at {} has no end", place(text, start)));
            };
            at = start + open.len() + end + close.len();
            continue;
        }
        let Some(end) = tag_end(rest) else {
            return Err(format!("a tag at {} has no end", place(text, start)));
        };
        at = start + end;
        let tag = &rest[..end];
        if tag.starts_with("<!") {
            continue;
        }
        if let Some(name) = tag.strip_prefix("</") {
            let name = name[..name.len() - 1].trim_end();
            let index = around.pop().unwrap_or_default();
            if index == 0 || elements[index].name != name {
                let open = match index {
                    0 => String::new(),
                    index => format!(
                        ", but <{}> of {} is open",
                        elements[index].name,
                        place(text, elements[index].open.start)
                    ),
                };
                return Err(format!("</{name}> at {}{open}", place(text, start)));
            }
            elements[index].close = start..at;
            continue;
        }
        let is_closed = tag.ends_with("/>");
        let body = tag[1..tag.len() - 1].trim_end_matches('/');
        let name = body.split(char::is_whitespace).next().unwrap_or_default();
        if name.is_empty() || name.contains(['<', '&', '"', '\'', '=']) {
            return Err(format!(
                "'<' at {} starts no tag; as text it is written &lt;",
                place(text, start)
            ));
        }
        elements.push(Element {
            name: name.to_owned(),
            open: start..at,
            close: at..at,
            parent: *around.last().expect("the file is around all"),
        });
        if !is_closed {
            around.push(elements.len() - 1);
        }
    }
    match around.as_slice() {
        [_] => Ok(Xml { elements }),
        [.., last] => Err(format!(
            "<{}> of {} is not closed",
            elements[*last].name,
            place(text, elements[*last].open.start)
        )),
        [] => unreachable!("the file is around all"),
    }
}

/// A part of an XML text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Text,
    Cdata,
    /// A comment, an instruction or a declaration.
    Other,
    Tag,
}

/// The parts of a text that `parse` has read.
fn parts(text: &str) -> Vec<(Part, Range<usize>)> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let until = |close: &str| rest.find(close).map(|end| end + close.len());
        let (part, length) = if rest.starts_with("<!--") {
            (Part::Other, until("-->"))
        } else if rest.starts_with("<![CDATA[") {
            (Part::Cdata, until("]]>"))
        } else if rest.starts_with("<?") {
            (Part::Other, until("?>"))
        } else if rest.starts_with("<!") {
            (Part::Other, tag_end(rest))
        } else if rest.starts_with('<') {
            (Part::Tag, tag_end(rest))
        } else {
            (Part::Text, rest.find('<'))
        };
        let end = at + length.unwrap_or(rest.len());
        found.push((part, at..end));
        at = end;
    }
    found
}

/// Reads new text, and is strict about what `parse` lets pass in a file.
pub fn parse_new(text: &str) -> Result<Xml, String> {
    let xml = parse(text)?;
    if let Some((at, c)) = text
        .char_indices()
        .find(|(_, c)| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        let place = place(text, at);
        return Err(format!(
            "it cannot hold the character U+{:04X} at {place}",
            u32::from(c)
        ));
    }
    for (part, range) in parts(text) {
        let content = &text[range.clone()];
        let result = match part {
            Part::Text => check_references(content),
            Part::Tag if !content.starts_with("</") => check_attributes(content),
            _ => Ok(()),
        };
        result.map_err(|message| format!("{message} at {}", place(text, range.start)))?;
    }
    Ok(xml)
}

/// `&` is only fine at the start of `&name;`, `&#10;` or `&#xA;`.
fn check_references(text: &str) -> Result<(), String> {
    for (at, _) in text.match_indices('&') {
        let after = &text[at + 1..];
        let name = after.split_once(';').map_or("", |(name, _)| name);
        let is_fine = match name.strip_prefix('#') {
            Some(number) => match number.strip_prefix('x') {
                Some(hex) => u32::from_str_radix(hex, 16).is_ok(),
                None => number.parse::<u32>().is_ok(),
            },
            None => is_name(name),
        };
        if !is_fine {
            return Err("there is a bare '&', which is written &amp;, in the text".to_owned());
        }
    }
    Ok(())
}

/// Whether it can be the name of an element or attribute.
fn is_name(name: &str) -> bool {
    let is_start = |c: char| c.is_alphabetic() || matches!(c, '_' | ':');
    let is_inner = |c: char| is_start(c) || c.is_numeric() || matches!(c, '-' | '.' | '\u{B7}');
    name.starts_with(is_start) && name.chars().all(is_inner)
}

fn check_attributes(tag: &str) -> Result<(), String> {
    let inner = tag.trim_start_matches('<').trim_end_matches('>');
    let inner = inner.strip_suffix('/').unwrap_or(inner);
    let mut rest = inner.trim_start_matches(|c: char| !c.is_whitespace());
    let name = &inner[..inner.len() - rest.len()];
    if !is_name(name) {
        return Err(format!("'{name}' is no name of an element"));
    }
    let mut names = Vec::new();
    while !rest.trim_start().is_empty() {
        let wrong = || {
            Err(format!(
                "an attribute of <{name}> is not written as name=\"value\""
            ))
        };
        let Some((attribute, after)) = rest.split_once('=') else {
            return wrong();
        };
        let after = after.trim_start();
        let Some(quote) = after.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            return wrong();
        };
        let Some((value, after)) = after[1..].split_once(quote) else {
            return wrong();
        };
        if !attribute.starts_with(char::is_whitespace) || !is_name(attribute.trim()) {
            return wrong();
        }
        let attribute = attribute.trim();
        if names.contains(&attribute) {
            return Err(format!("<{name}> has '{attribute}' twice"));
        }
        if value.contains('<') {
            return Err(format!("'<' in '{attribute}' is written &lt;,"));
        }
        check_references(value)?;
        names.push(attribute);
        rest = after;
    }
    Ok(())
}

/// For each line, whether the spaces before it mean nothing: they are not part
/// of a text or a value.
fn can_be_moved(text: &str) -> Vec<bool> {
    let mut found = vec![true];
    for (part, range) in parts(text) {
        let content = &text[range];
        let is_text = match part {
            Part::Text => !content.trim().is_empty(),
            Part::Cdata => true,
            Part::Tag | Part::Other => false,
        };
        let mut quote = None;
        for c in content.chars() {
            match quote {
                Some(open) if open == c => quote = None,
                None if part == Part::Tag && matches!(c, '"' | '\'') => quote = Some(c),
                _ => {}
            }
            if c == '\n' {
                found.push(!is_text && quote.is_none());
            }
        }
    }
    found
}

/// Length of the tag at the start. A `>` in quotes, or in the brackets of a
/// DOCTYPE, does not end it.
fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    let mut depth = 0_usize;
    // End of a comment inside of a DOCTYPE.
    let mut skipped = 0;
    let is_declaration = text.starts_with("<!");
    for (index, byte) in text.bytes().enumerate() {
        if index < skipped {
            continue;
        }
        if is_declaration && quote.is_none() && text.as_bytes()[index..].starts_with(b"<!--") {
            skipped = index + text[index..].find("-->")? + 3;
            continue;
        }
        match (quote, byte) {
            (Some(open), byte) if open == byte => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(byte),
            (None, b'[') if text.starts_with("<!") => depth += 1,
            (None, b']') => depth = depth.saturating_sub(1),
            (None, b'>') if depth == 0 => return Some(index + 1),
            _ => {}
        }
    }
    None
}

/// An attribute of a start tag.
#[derive(Debug, PartialEq, Eq)]
pub struct Attribute {
    /// From the space before the name to the last quote.
    pub range: Range<usize>,
    /// Without the quotes.
    pub value: Range<usize>,
    pub quote: char,
}

pub fn attribute(text: &str, element: &Element, wanted: &str) -> Option<Attribute> {
    let tag = &text[element.open.clone()];
    let mut at = 1 + element.name.len();
    loop {
        let equals = at + tag[at..].find('=')?;
        let name = tag[at..equals].trim();
        let after = equals + 1;
        let start = after + tag[after..].len() - tag[after..].trim_start().len();
        let quote = tag[start..].chars().next()?;
        if !matches!(quote, '"' | '\'') {
            return None;
        }
        let end = start + 1 + tag[start + 1..].find(quote)?;
        if name == wanted {
            let base = element.open.start;
            return Some(Attribute {
                range: base + at..base + end + 1,
                value: base + start + 1..base + end,
                quote,
            });
        }
        at = end + 1;
    }
}

/// One step of a path: a name or `*`, and conditions.
#[derive(Debug, PartialEq, Eq)]
struct Step {
    name: String,
    conditions: Vec<Condition>,
}

#[derive(Debug, PartialEq, Eq)]
enum Condition {
    /// `[2]`, from 1.
    Position(usize),
    /// `[@name="value"]`
    Attribute(String, String),
}

/// `/resources/string[@name="title"]/@translatable`. Without the first `/`, or
/// with `//`, it can start at any depth.
#[derive(Debug, PartialEq, Eq)]
pub struct Path {
    is_anywhere: bool,
    steps: Vec<Step>,
    pub attribute: Option<String>,
}

pub fn read_path(path: &str) -> Result<Path, String> {
    let wrong = |what: &str| {
        Err(format!(
            "{what} in the path '{path}'. It is made of names, [2] and [@name=\"value\"], as in '/resources/string[@name=\"title\"]', and can end with '/@name'"
        ))
    };
    let rest = path.strip_prefix("//");
    let is_anywhere = rest.is_some() || !path.starts_with('/');
    let rest = rest.or(path.strip_prefix('/')).unwrap_or(path);
    // Split at '/' outside of quotes.
    let mut parts = vec![String::new()];
    let mut quote = None;
    for c in rest.chars() {
        match quote {
            Some(open) if open == c => quote = None,
            None if matches!(c, '"' | '\'') => quote = Some(c),
            None if c == '/' => {
                parts.push(String::new());
                continue;
            }
            _ => {}
        }
        parts.last_mut().expect("there is one").push(c);
    }
    if quote.is_some() {
        return wrong("a quote without its end");
    }
    let mut attribute = None;
    if let Some(name) = parts.last().and_then(|last| last.strip_prefix('@')) {
        if !is_name(name) {
            return wrong(&format!("'{name}' is no name of an attribute"));
        }
        attribute = Some(name.to_owned());
        parts.pop();
    }
    let mut steps = Vec::new();
    for part in parts {
        let (name, mut rest) = match part.find('[') {
            Some(at) => part.split_at(at),
            None => (part.as_str(), ""),
        };
        if name.is_empty()
            || name.contains(['@', '(', '=', ' ', '"'])
            || name == "."
            || name == ".."
        {
            return wrong(&format!("cannot read '{part}'"));
        }
        let mut conditions = Vec::new();
        while !rest.is_empty() {
            let mut quote = None;
            let end = rest.char_indices().find(|(_, c)| {
                match quote {
                    Some(open) if open == *c => quote = None,
                    None if matches!(c, '"' | '\'') => quote = Some(*c),
                    None => return *c == ']',
                    _ => {}
                }
                false
            });
            let Some((end, _)) = end.filter(|_| rest.starts_with('[')) else {
                return wrong(&format!("cannot read '{rest}'"));
            };
            let inner = rest[1..end].trim();
            rest = &rest[end + 1..];
            let quoted = |value: &str| -> Option<String> {
                let value = value.trim();
                let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
                let value = value.strip_prefix(quote)?.strip_suffix(quote)?;
                Some(value.to_owned())
            };
            conditions.push(if let Ok(position) = inner.parse::<usize>() {
                if position == 0 {
                    return wrong("positions count from 1, but there is [0]");
                }
                Condition::Position(position)
            } else if let Some((name, value)) = inner
                .strip_prefix('@')
                .and_then(|inner| inner.split_once('='))
                && let Some(value) = quoted(value)
            {
                Condition::Attribute(name.trim().to_owned(), value)
            } else {
                return wrong(&format!("cannot read '[{inner}]'"));
            });
        }
        steps.push(Step {
            name: name.to_owned(),
            conditions,
        });
    }
    if steps.is_empty() {
        return wrong("no element");
    }
    Ok(Path {
        is_anywhere,
        steps,
        attribute,
    })
}

/// Indexes of the elements that a path leads to, in order.
pub fn find(text: &str, xml: &Xml, path: &Path) -> Vec<usize> {
    let mut found = vec![0];
    for (depth, step) in path.steps.iter().enumerate() {
        let is_anywhere = depth == 0 && path.is_anywhere;
        let mut next = Vec::new();
        for (index, element) in xml.elements.iter().enumerate().skip(1) {
            let fits = (is_anywhere || found.binary_search(&element.parent).is_ok())
                && (step.name == "*" || step.name == element.name);
            if fits {
                next.push(index);
            }
        }
        for condition in &step.conditions {
            match condition {
                Condition::Attribute(name, value) => next.retain(|index| {
                    let element = &xml.elements[*index];
                    attribute(text, element, name).is_some_and(|attribute| {
                        let raw = &text[attribute.value];
                        raw == value || unescape(raw) == *value
                    })
                }),
                // Among those with the same parent.
                Condition::Position(position) => {
                    let mut seen: HashMap<usize, usize> = HashMap::new();
                    next.retain(|index| {
                        let count = seen.entry(xml.elements[*index].parent).or_default();
                        *count += 1;
                        *count == *position
                    });
                }
            }
        }
        found = next;
        if found.is_empty() {
            break;
        }
    }
    found
}

/// The elements directly inside of one.
pub fn children(xml: &Xml, index: usize) -> impl Iterator<Item = &Element> {
    let elements = xml.elements.iter().skip(1);
    elements.filter(move |element| element.parent == index)
}

pub fn escape_text(text: &str) -> String {
    let text = text.replace('&', "&amp;").replace('<', "&lt;");
    text.replace("]]>", "]]&gt;")
}

pub fn escape_attribute(text: &str, quote: char) -> String {
    let text = text.replace('&', "&amp;").replace('<', "&lt;");
    let text = match quote {
        '\'' => text.replace('\'', "&apos;"),
        _ => text.replace('"', "&quot;"),
    };
    text.replace('\n', "&#10;").replace('\t', "&#9;")
}

fn unescape(text: &str) -> Cow<'_, str> {
    if !text.contains('&') {
        return Cow::Borrowed(text);
    }
    let text = text.replace("&lt;", "<").replace("&gt;", ">");
    let text = text.replace("&quot;", "\"").replace("&apos;", "'");
    Cow::Owned(text.replace("&amp;", "&"))
}

/// The spaces and tabs that the line starts with.
pub fn indentation(text: &str, at: usize) -> &str {
    let line = &text[text[..at].rfind('\n').map_or(0, |at| at + 1)..];
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// Whether nothing but spaces stands before it on its line.
fn is_first_on_line(text: &str, at: usize) -> bool {
    let line = &text[text[..at].rfind('\n').map_or(0, |at| at + 1)..at];
    line.trim().is_empty()
}

/// Gives every line the indentation, in place of what all lines share. Lines
/// of a text stay as they are.
pub fn reindent(body: &[String], indent: &str) -> String {
    let can_be_moved = can_be_moved(&body.join("\n"));
    let is_moved = |index: usize| can_be_moved[index] && !body[index].trim().is_empty();
    let shared = (0..body.len())
        .filter(|index| is_moved(*index))
        .map(|index| &body[index])
        .map(|line| line.len() - line.trim_start_matches([' ', '\t']).len())
        .min()
        .unwrap_or_default();
    let lines = body.iter().enumerate().map(|(index, line)| {
        if is_moved(index) {
            format!("{indent}{}", &line[shared..])
        } else {
            line.clone()
        }
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// The same for all lines but the first, so that the last one stands at
/// `indent`.
pub fn indent_rest(text: &str, indent: &str) -> String {
    let can_be_moved = can_be_moved(text);
    let given = match can_be_moved.last() {
        Some(true) => indentation(text, text.len()),
        _ => "",
    };
    let lines = text.split('\n').enumerate().map(|(index, line)| {
        if index == 0 || !can_be_moved[index] || line.trim().is_empty() {
            line.to_owned()
        } else {
            format!("{indent}{}", line.strip_prefix(given).unwrap_or(line))
        }
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// Adds elements at the end of one. Returns the place and the new text.
pub fn append(text: &str, xml: &Xml, index: usize, bodies: &[&[String]]) -> (Range<usize>, String) {
    let element = &xml.elements[index];
    let outer = indentation(text, element.open.start);
    let last = children(xml, index).last();
    let on_lines = |indent: &str| -> String {
        let bodies = bodies.iter().map(|body| reindent(body, indent));
        bodies.map(|body| format!("\n{body}")).collect()
    };
    let inline = || -> String { bodies.iter().map(|body| body.join("\n")).collect() };
    if let Some(last) = last {
        let end = last.range().end;
        if is_first_on_line(text, last.open.start) {
            // Behind a comment on the same line.
            let line_end = text[end..].find('\n').map_or(text.len(), |at| end + at);
            let after = text[end..line_end].trim();
            let end = if after.starts_with("<!--") && after.ends_with("-->") {
                line_end
            } else {
                end
            };
            return (end..end, on_lines(indentation(text, last.open.start)));
        }
        return (end..end, inline());
    }
    let unit = xml.elements[1..]
        .iter()
        .find(|element| element.parent > 0 && is_first_on_line(text, element.open.start))
        .and_then(|element| {
            let outer = indentation(text, xml.elements[element.parent].open.start);
            indentation(text, element.open.start).strip_prefix(outer)
        })
        .filter(|unit| !unit.is_empty())
        .unwrap_or("    ");
    let new = format!("{}\n{outer}", on_lines(&format!("{outer}{unit}")));
    if element.is_closed() {
        let tag = text[element.open.clone()].trim_end_matches("/>").trim_end();
        let start = element.open.start + tag.len();
        return (
            start..element.open.end,
            format!(">{new}</{}>", element.name),
        );
    }
    let inner = element.inner();
    if text[inner.clone()].trim().is_empty() {
        (inner, new)
    } else {
        (inner.end..inner.end, inline())
    }
}

/// Fits what `append` has made to changes of the last element, which can go
/// with its line break. `others` are the ranges of all changes, and whether
/// nothing takes their place. What is changed further is left to overlap.
pub fn beside(
    text: &str,
    range: Range<usize>,
    new: String,
    others: impl IntoIterator<Item = (Range<usize>, bool)>,
) -> (Range<usize>, String) {
    let at = range.end;
    let Some(lines) = new.strip_prefix('\n').filter(|_| range.is_empty()) else {
        return (range, new);
    };
    for (other, is_gone) in others {
        if other.start >= at {
            continue;
        }
        // The same text, but behind the line break instead of before it.
        if other.end == at + 1 && text[at..].starts_with('\n') {
            return (at + 1..at + 1, format!("{lines}\n"));
        }
        // Something else stands on that line, so the space before it is left.
        if other.end == at && is_gone && is_first_on_line(text, other.start) {
            let line = text[..other.start].rfind('\n').map_or(0, |at| at + 1);
            if let Some(rest) = lines.strip_prefix(&text[line..other.start]) {
                return (range, rest.to_owned());
            }
        }
    }
    (range, new)
}

/// What to delete with an element: all of its lines if it stands alone there.
pub fn removal(text: &str, range: Range<usize>) -> Range<usize> {
    let line_end = text[range.end..].find('\n').map(|at| range.end + at);
    let is_last_on_line = match line_end {
        Some(end) => text[range.end..end].trim().is_empty(),
        None => false,
    };
    if let Some(end) = line_end.filter(|_| is_last_on_line && is_first_on_line(text, range.start)) {
        let start = text[..range.start].rfind('\n').map_or(0, |at| at + 1);
        start..end + 1
    } else {
        range
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "<?xml version=\"1.0\"?>\n<!DOCTYPE r [ <!ENTITY a \"<b>\"> ]>\n<!-- <s n=\"a\"/> -->\n<r>\n  <s n=\"a>b\" m='1'>A</s>\n  <s\n    n=\"b&amp;c\"/>\n  <t><s/><![CDATA[<x>]]></t>\n</r>\n";

    fn found(path: &str) -> Vec<&'static str> {
        let xml = parse(TEXT).unwrap();
        let path = read_path(path).unwrap();
        let indexes = find(TEXT, &xml, &path);
        indexes
            .into_iter()
            .map(|index| &TEXT[xml.elements[index].range()])
            .collect()
    }

    #[test]
    fn paths_lead_to_elements() {
        assert_eq!(found("/r/s").len(), 2);
        assert_eq!(found("s").len(), 3);
        assert_eq!(found("//s").len(), 3);
        assert_eq!(found("/r/t/s"), ["<s/>"]);
        assert_eq!(found("/r/s[1]"), ["<s n=\"a>b\" m='1'>A</s>"]);
        assert_eq!(found("s[@n=\"b&c\"]"), ["<s\n    n=\"b&amp;c\"/>"]);
        assert_eq!(found("s[@n='a>b'][1]").len(), 1);
        assert_eq!(found("/r/*").len(), 3);
        assert!(found("/s").is_empty() && found("/r/s[3]").is_empty() && found("x").is_empty());
        for wrong in [
            "",
            "/",
            "/a[",
            "/a[x]",
            "/a[0]",
            "a//b",
            "/a/text()",
            "/a[@b=c]",
            "@a",
        ] {
            assert!(read_path(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn attributes_have_their_place() {
        let xml = parse(TEXT).unwrap();
        let element = &xml.elements[2];
        let found = attribute(TEXT, element, "m").unwrap();
        assert_eq!(&TEXT[found.range], " m='1'");
        assert_eq!((&TEXT[found.value], found.quote), ("1", '\''));
        assert_eq!(attribute(TEXT, element, "x"), None);
    }

    #[test]
    fn mistakes_are_found_with_their_place() {
        for (text, message) in [
            (
                "<a>\n<b>\n</a>",
                "</a> at line 3, but <b> of line 2 is open",
            ),
            ("<a>", "<a> of line 1 is not closed"),
            ("</a>", "</a> at line 1"),
            (
                "<a> 1 < 2 </a>",
                "'<' at line 1 starts no tag; as text it is written &lt;",
            ),
            ("<!-- x", "'<!--' at line 1 has no end"),
        ] {
            assert_eq!(parse(text).unwrap_err(), message);
        }
    }
}
