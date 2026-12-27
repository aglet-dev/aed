//! Random files and edits, compared with a model that works another way.
//!
//! `AED_TEST_SEED` gives other cases, `AED_TEST_CASES` more of them.

use aed::change::Change;
use aed::document::{Document, Patch};
use aed::plan::{Source, plan};
use aed::script::parse;

/// A small generator, so that a seed gives the same cases everywhere.
struct Random(u64);

impl Random {
    fn new(case: u64) -> Self {
        let seed: u64 = std::env::var("AED_TEST_SEED").map_or(1, |seed| seed.parse().unwrap());
        let mut random = Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (case + 1));
        for _ in 0..4 {
            random.next();
        }
        random
    }

    /// The splitmix64 generator.
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<'a, T: ?Sized>(&mut self, from: &[&'a T]) -> &'a T {
        from[self.below(from.len())]
    }
}

/// At least 10,000 of each kind run in every CI.
fn cases() -> u64 {
    std::env::var("AED_TEST_CASES").map_or(10_000, |cases| cases.parse().unwrap())
}

/// Applies edits to one file in memory.
fn edit(name: &str, before: &[u8], input: &str) -> Result<Vec<u8>, String> {
    let document = Document::new(before.to_vec(), None).map_err(|problem| problem.to_string())?;
    let source = Source::new(name.to_owned(), Some(document));
    let show = |problems: Vec<aed::problem::Problem>| {
        let problems = problems.iter().map(ToString::to_string);
        problems.collect::<Vec<_>>().join("\n")
    };
    let found = parse(input, "@@");
    if !found.problems.is_empty() {
        return Err(show(found.problems));
    }
    let edits = found.edits;
    let sources = [source];
    let plan = plan(&sources, &edits).map_err(show)?;
    let document = sources[0].document.as_ref().unwrap();
    let patches: &[Patch] = &plan.patches[0];
    let after = document
        .apply(patches)
        .map_err(|problem| problem.to_string())?;
    let change = Change::new(name, Some(document), patches, after.clone());
    if change.is_changed() {
        let patch = change.patch(Some(before));
        let shown = || format!("{input}\n{}", String::from_utf8_lossy(&patch));
        let undone = undo(&patch, &after).unwrap_or_else(|error| panic!("{error}\n{}", shown()));
        assert!(undone == before, "the patch leads elsewhere:\n{}", shown());
    } else {
        assert!(after == before, "a change is not seen: {input}");
    }
    Ok(after)
}

/// Applies a patch backwards, and is as strict as git.
fn undo(patch: &[u8], after: &[u8]) -> Result<Vec<u8>, String> {
    let split = |bytes: &[u8]| -> Vec<Vec<u8>> {
        let lines = bytes.split_inclusive(|byte| *byte == b'\n');
        lines.map(<[u8]>::to_vec).collect()
    };
    let new = split(after);
    let mut old: Vec<Vec<u8>> = Vec::new();
    let mut at = 0;
    let mut lines = split(patch).into_iter().skip(3).peekable();
    while let Some(header) = lines.next() {
        let header = String::from_utf8(header).map_err(|_| "no header")?;
        let numbers: Vec<(usize, usize)> = header
            .split(' ')
            .skip(1)
            .take(2)
            .map(|range| {
                let (start, count) = range[1..].split_once(',').unwrap_or((&range[1..], "1"));
                (start.parse().unwrap(), count.parse().unwrap())
            })
            .collect();
        let [(old_start, mut old_left), (new_start, mut new_left)] = numbers[..] else {
            return Err(format!("no header: {header}"));
        };
        let start = new_start - usize::from(new_left > 0);
        old.extend_from_slice(&new[at..start]);
        at = start;
        if old.len() != old_start - usize::from(old_left > 0) {
            return Err(format!("{header} is at the wrong place"));
        }
        while old_left > 0 || new_left > 0 {
            let mut line = lines.next().ok_or("too short")?;
            let mark = line.remove(0);
            if lines.next_if(|next| next.starts_with(b"\\")).is_some() {
                line.pop();
                if (mark != b'+' && old_left != 1) || (mark != b'-' && new_left != 1) {
                    return Err("a line without a line break is not the last".to_owned());
                }
            }
            if mark != b'+' {
                old_left = old_left.checked_sub(1).ok_or("too many old lines")?;
                old.push(line.clone());
            }
            if mark != b'-' {
                new_left = new_left.checked_sub(1).ok_or("too many new lines")?;
                if new.get(at) != Some(&line) {
                    return Err(format!("line {} is not as in the patch", at + 1));
                }
                at += 1;
            }
        }
    }
    old.extend_from_slice(&new[at..]);
    Ok(old.concat())
}

/// A line that is unlike all others, so that it can be found.
fn unique_line(random: &mut Random, number: usize) -> String {
    let words = [
        "let", "foo(", ")", "{", "}", "\\n", "$1", "漢字", "é", "\t", "  ", "'\"", "@@x", "🦀",
    ];
    let mut line = " ".repeat(random.below(5));
    for _ in 0..random.below(4) {
        line += random.pick(&words);
    }
    line += &format!("#{number}#");
    for _ in 0..random.below(3) {
        line += random.pick(&words);
    }
    line
}

/// Lines with their line breaks, edited one by one: the model knows for every
/// line what becomes of it, and never searches.
#[test]
fn text() {
    for case in 0..cases() {
        let random = &mut Random::new(case);
        let count = 1 + random.below(12);
        let breaks: [&str; 2] = match random.below(4) {
            0 => ["\r\n", "\r\n"],
            1 => ["\n", "\r\n"],
            _ => ["\n", "\n"],
        };
        let lines: Vec<String> = (0..count).map(|n| unique_line(random, n)).collect();
        let mut ends: Vec<&str> = (0..count).map(|_| random.pick(&breaks)).collect();
        let is_open = random.chance(30);
        if is_open {
            ends[count - 1] = "";
        }
        let mark: &[u8] = if random.chance(10) {
            b"\xEF\xBB\xBF"
        } else {
            b""
        };
        let before: String = lines
            .iter()
            .zip(&ends)
            .flat_map(|(line, end)| [line, *end])
            .collect();
        // A line at the end takes the line break of the one before it.
        let end_of = |index: usize| match ends[index] {
            "" => index.checked_sub(1).map_or("\n", |before| ends[before]),
            end => end,
        };
        let new_lines = |random: &mut Random, least: usize| -> Vec<String> {
            let count = least + random.below(3);
            (0..count)
                .map(|_| {
                    if random.chance(15) {
                        String::new()
                    } else {
                        unique_line(random, 1000)
                    }
                })
                .collect()
        };
        let show = |lines: &[String]| {
            lines
                .iter()
                .map(|line| format!("{line}\n"))
                .collect::<String>()
        };

        let mut edits: Vec<String> = Vec::new();
        // What each line becomes: lines of text, each with its line break.
        let mut after: Vec<(String, &str)> = Vec::new();
        let mut index = 0;
        let mut inserted = 0;
        while index < count {
            let line = &lines[index];
            let end = end_of(index);
            // At one place, the order of the edits counts, and it is random here.
            let follows_insert = edits
                .last()
                .is_some_and(|edit| edit.starts_with("@@ after"));
            match random.below(12) {
                0 if !(follows_insert && index == inserted + 1) => {
                    let new = new_lines(random, 1);
                    edits.push(format!("@@ before\n{line}\n@@ insert\n{}", show(&new)));
                    after.extend(new.into_iter().map(|new| (new, end)));
                    after.push((line.clone(), end));
                }
                1 => {
                    inserted = index;
                    let new = new_lines(random, 1);
                    edits.push(format!("@@ after\n#{index}#\n@@ insert\n{}", show(&new)));
                    after.push((line.clone(), end));
                    // It stands at the start of the next line, and is stored
                    // like that one.
                    let next = if index + 1 < count {
                        end_of(index + 1)
                    } else {
                        end
                    };
                    after.extend(new.into_iter().map(|new| (new, next)));
                }
                2 => edits.push(format!("@@ delete\n{line}\n")),
                3 => {
                    // Within the line.
                    let new = random.pick(&["x", "$1", "\\", "漢", "a b"]);
                    edits.push(format!("@@ replace\n#{index}#\n@@ with\n{new}\n"));
                    after.push((line.replace(&format!("#{index}#"), new), end));
                }
                4 => {
                    let new = new_lines(random, 0);
                    edits.push(format!("@@ replace\n{line}\n@@ with\n{}", show(&new)));
                    after.extend(new.into_iter().map(|new| (new, end)));
                }
                // With both line breaks in one file, a new line could take that
                // of any of the three.
                5 if index + 2 < count && breaks[0] == breaks[1] => {
                    // Three lines, by their ends or their numbers.
                    let last = &lines[index + 2];
                    let new = new_lines(random, 0);
                    let new_text = show(&new);
                    edits.push(match random.below(3) {
                        0 => format!("@@ block\n{line}\n@@ to\n{last}\n@@ with\n{new_text}"),
                        1 => format!(
                            "@@ lines {}-{}\n{line}\n@@ to\n{last}\n@@ with\n{new_text}",
                            index + 1,
                            index + 3
                        ),
                        _ => format!(
                            "@@ lines {}-{}\n{}@@ with\n{new_text}",
                            index + 1,
                            index + 3,
                            show(&lines[index..index + 3])
                        ),
                    });
                    after.extend(new.into_iter().map(|new| (new, end)));
                    index += 2;
                }
                6 => {
                    let new = new_lines(random, 1);
                    let pattern = format!("^(.*)(#{index}#)(.*)$");
                    // Only plain text, since `$1` has a meaning here.
                    let new: Vec<String> = new.iter().map(|_| "[$1|$3]".to_owned()).collect();
                    let (first, last) = line.split_once(&format!("#{index}#")).unwrap();
                    edits.push(format!(
                        "@@ regex in {}\n{pattern}\n@@ with\n{}",
                        index + 1,
                        show(&new)
                    ));
                    after.extend(new.iter().map(|_| (format!("[{first}|{last}]"), end)));
                }
                _ => after.push((line.clone(), end)),
            }
            index += 1;
        }
        // In any order.
        for index in (1..edits.len()).rev() {
            edits.swap(index, random.below(index + 1));
        }
        if edits.is_empty() || random.chance(10) {
            let new = new_lines(random, 1);
            edits.push(format!("@@ append\n{}", show(&new)));
            let end = end_of(count - 1);
            after.extend(new.into_iter().map(|new| (new, end)));
        }
        let input: String = edits.concat();
        let mut expected: String = after
            .iter()
            .flat_map(|(line, end)| [line.as_str(), end])
            .collect();
        if is_open && let Some((_, end)) = after.last() {
            expected.truncate(expected.len() - end.len());
        }
        let before = [mark, before.as_bytes()].concat();
        let expected = [mark, expected.as_bytes()].concat();
        let found = edit("a.txt", &before, &input);
        let found = found.unwrap_or_else(|error| {
            panic!("case {case}: {error}\n{}\n{input}", before.escape_ascii())
        });
        assert_eq!(
            String::from_utf8_lossy(&found).escape_debug().to_string(),
            String::from_utf8_lossy(&expected)
                .escape_debug()
                .to_string(),
            "case {case}\n{}\n{input}",
            String::from_utf8_lossy(&before).escape_debug()
        );
    }
}

/// Writes a value with random spaces, and comments if `is_relaxed`.
fn write_json(
    random: &mut Random,
    value: &serde_json::Value,
    is_relaxed: bool,
    depth: usize,
    out: &mut String,
) {
    let style = random.below(3);
    let blank = |random: &mut Random, out: &mut String, depth: usize| match style {
        0 => {}
        1 => out.push(' '),
        _ => {
            if is_relaxed && random.chance(15) {
                out.push_str(random.pick(&[" // note, \"x\": {", " /* a */"]));
            }
            out.push('\n');
            out.push_str(&"  ".repeat(depth));
            if is_relaxed && random.chance(10) {
                out.push_str("/* [ */ ");
            }
        }
    };
    let parts: Vec<(Option<&String>, &serde_json::Value)> = match value {
        serde_json::Value::Object(members) => members
            .iter()
            .map(|(key, value)| (Some(key), value))
            .collect(),
        serde_json::Value::Array(values) => values.iter().map(|value| (None, value)).collect(),
        value => {
            *out += &value.to_string();
            return;
        }
    };
    let (open, close) = if value.is_object() {
        ('{', '}')
    } else {
        ('[', ']')
    };
    out.push(open);
    let count = parts.len();
    let colon = random.pick(&[":", ": ", " : "]);
    for (index, (key, value)) in parts.into_iter().enumerate() {
        blank(random, out, depth + 1);
        if let Some(key) = key {
            *out += &serde_json::Value::from(key.as_str()).to_string();
            *out += colon;
        }
        write_json(random, value, is_relaxed, depth + 1, out);
        if index + 1 < count || (is_relaxed && random.chance(20)) {
            out.push(',');
        }
    }
    if count > 0 {
        blank(random, out, depth);
    }
    out.push(close);
}

fn random_json(random: &mut Random, depth: usize) -> serde_json::Value {
    use serde_json::{Map, Value, json};
    let keys = ["a", "b", "c", "k/x", "t~y", "漢", "q\"q", "", "Zed", "10"];
    match random.below(if depth > 2 { 5 } else { 9 }) {
        0 => json!(random.below(1000)),
        1 => json!(random.chance(50)),
        2 => Value::Null,
        3 | 4 => json!(random.pick(&["", "text", "a/b", "\"q\" \\", "// no comment", "é\n", "}{"])),
        5 | 6 => {
            let mut members = Map::new();
            for _ in 0..random.below(5) {
                members.insert(
                    random.pick(&keys).to_owned(),
                    random_json(random, depth + 1),
                );
            }
            Value::Object(members)
        }
        _ => {
            let count = random.below(4);
            Value::Array((0..count).map(|_| random_json(random, depth + 1)).collect())
        }
    }
}

/// Every value in it, with its path.
fn json_paths(value: &serde_json::Value, path: &mut Vec<String>, found: &mut Vec<Vec<String>>) {
    found.push(path.clone());
    let parts: Vec<(String, &serde_json::Value)> = match value {
        serde_json::Value::Object(members) => members
            .iter()
            .map(|(key, value)| (key.clone(), value))
            .collect(),
        serde_json::Value::Array(values) => values
            .iter()
            .enumerate()
            .map(|(index, value)| (index.to_string(), value))
            .collect(),
        _ => Vec::new(),
    };
    for (key, value) in parts {
        path.push(key);
        json_paths(value, path, found);
        path.pop();
    }
}

fn json_at<'a>(value: &'a mut serde_json::Value, path: &[String]) -> &'a mut serde_json::Value {
    let mut value = value;
    for key in path {
        value = match value {
            serde_json::Value::Object(members) => members.get_mut(key).unwrap(),
            serde_json::Value::Array(values) => &mut values[key.parse::<usize>().unwrap()],
            _ => unreachable!(),
        };
    }
    value
}

/// Takes out comments and trailing commas. Simple, as strings are the only
/// place where they mean nothing.
fn strict(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '"' {
            let mut end = 1;
            while !rest[end..].starts_with('"') {
                end += if rest[end..].starts_with('\\') {
                    2
                } else {
                    rest[end..].chars().next().unwrap().len_utf8()
                };
            }
            out += &rest[..=end];
            rest = &rest[end + 1..];
        } else if rest.starts_with("//") {
            rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
        } else if rest.starts_with("/*") {
            rest = &rest[rest.find("*/").unwrap() + 2..];
        } else {
            if matches!(c, '}' | ']') && out.trim_end().ends_with(',') {
                out.truncate(out.trim_end().len() - 1);
            }
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// The result, read by another parser, is what the edits say. All that is
/// outside of the changed object or array stays, byte by byte.
#[test]
fn json() {
    for case in 0..cases() {
        let random = &mut Random::new(case);
        let mut value = random_json(random, 0);
        while !value.is_object() && !value.is_array() {
            value = random_json(random, 0);
        }
        let is_relaxed = random.chance(40);
        let mut before = String::new();
        write_json(random, &value, is_relaxed, 0, &mut before);
        if random.chance(70) {
            before.push('\n');
        }
        let show = |path: &[String]| -> String {
            if path.iter().any(String::is_empty) && path.len() == 1 {
                return "[\"\"]".to_owned();
            }
            path.iter()
                .map(|key| format!("/{}", key.replace('~', "~0").replace('/', "~1")))
                .collect()
        };
        let mut input = String::new();
        // Places that were changed, with all that is in them.
        let mut touched: Vec<Vec<String>> = Vec::new();
        let mut removed: Vec<Vec<String>> = Vec::new();
        let original = value.clone();
        let mut paths = Vec::new();
        json_paths(&original, &mut Vec::new(), &mut paths);
        for _ in 0..=random.below(3) {
            let path = paths[random.below(paths.len())].clone();
            // Edits that change the same thing are an error, tested elsewhere.
            if touched
                .iter()
                .any(|other| other.starts_with(&path) || path.starts_with(other))
            {
                continue;
            }
            let old = json_at(&mut original.clone(), &path).clone();
            let new = random_json(random, 2);
            match random.below(5) {
                0 if !path.is_empty() => {
                    input += &format!("@@ json set {}\n{new}\n", show(&path));
                    // Its place can be another after a removal.
                    if removed
                        .iter()
                        .any(|other| path.starts_with(&other[..other.len() - 1]))
                    {
                        input.truncate(input.rfind("@@ json").unwrap());
                        continue;
                    }
                    *json_at(&mut value, &path) = new;
                    touched.push(path);
                }
                1 if old.is_array() && !path.is_empty() => {
                    if removed
                        .iter()
                        .any(|other| path.starts_with(&other[..other.len() - 1]))
                    {
                        continue;
                    }
                    input += &format!("@@ json add {}\n{new}\n@@ json add {0}\n7\n", show(&path));
                    let array = json_at(&mut value, &path).as_array_mut().unwrap();
                    array.push(new);
                    array.push(7.into());
                    touched.push(path);
                }
                2 if old.is_object() => {
                    if removed
                        .iter()
                        .any(|other| path.starts_with(&other[..other.len() - 1]))
                    {
                        continue;
                    }
                    let mut text = String::new();
                    for key in ["new", "New/2"] {
                        let mut full = path.clone();
                        full.push(key.to_owned());
                        text += &format!("@@ json set {}\n{new}\n", show(&full));
                        json_at(&mut value, &path)
                            .as_object_mut()
                            .unwrap()
                            .insert(key.to_owned(), new.clone());
                    }
                    input += &text;
                    touched.push(path);
                }
                3 if !path.is_empty() => {
                    let parent = path[..path.len() - 1].to_vec();
                    if touched
                        .iter()
                        .any(|other| other.starts_with(&parent) || parent.starts_with(other))
                    {
                        continue;
                    }
                    input += &format!("@@ json delete {}\n", show(&path));
                    match json_at(&mut value, &parent) {
                        serde_json::Value::Object(members) => {
                            members.remove(path.last().unwrap());
                        }
                        serde_json::Value::Array(values) => {
                            values.remove(path.last().unwrap().parse().unwrap());
                        }
                        _ => unreachable!(),
                    }
                    touched.push(parent);
                    removed.push(path);
                }
                _ if old.is_string() && !path.is_empty() => {
                    if removed
                        .iter()
                        .any(|other| path.starts_with(&other[..other.len() - 1]))
                    {
                        continue;
                    }
                    input += &format!("@@ json text {}\nsay \"hi\" \\\n\tthere/\n", show(&path));
                    *json_at(&mut value, &path) = "say \"hi\" \\\n\tthere/".into();
                    touched.push(path);
                }
                _ => {}
            }
        }
        if input.is_empty() {
            continue;
        }
        let found = edit("a.json", before.as_bytes(), &input);
        let found = found.unwrap_or_else(|error| panic!("case {case}: {error}\n{before}\n{input}"));
        let found = String::from_utf8(found).unwrap();
        let read: serde_json::Value = serde_json::from_str(&strict(&found))
            .unwrap_or_else(|error| panic!("case {case}: {error}\n{before}\n{input}\n{found}"));
        assert_eq!(read, value, "case {case}\n{before}\n{input}\n{found}");
        if !is_relaxed {
            assert!(
                serde_json::from_str::<serde_json::Value>(&found).is_ok(),
                "case {case}\n{found}"
            );
        }
        if let [path] = touched.as_slice() {
            let range = |text: &str| {
                let json = aed::json::parse(text).unwrap();
                match aed::json::look_up(text, &json.root, path) {
                    aed::json::Lookup::Value { node, .. } => node.range.clone(),
                    other => panic!("case {case}: {other:?}"),
                }
            };
            let (old, new) = (range(&before), range(&found));
            assert_eq!(before[..old.start], found[..new.start], "case {case}");
            assert_eq!(before[old.end..], found[new.end..], "case {case}");
        }
    }
}

/// An element of the model.
#[derive(Debug, Clone, PartialEq)]
struct Node {
    name: String,
    attributes: Vec<(String, String)>,
    /// Only of elements without children.
    text: String,
    children: Vec<Node>,
}

const TEXTS: [&str; 6] = ["x", "a & b", "1 < 2", "漢字", "it's \"q\"", "]]>"];

fn random_node(random: &mut Random, depth: usize, number: &mut usize) -> Node {
    *number += 1;
    let mut node = Node {
        name: random.pick(&["a", "b", "item", "x:y"]).to_owned(),
        attributes: vec![("id".to_owned(), format!("n{number}"))],
        text: String::new(),
        children: Vec::new(),
    };
    if random.chance(30) {
        node.attributes
            .push(("v".to_owned(), random.pick(&TEXTS).to_owned()));
    }
    if depth < 3 && random.chance(60) {
        for _ in 0..random.below(4) {
            node.children.push(random_node(random, depth + 1, number));
        }
    } else if random.chance(70) {
        node.text = random.pick(&TEXTS).to_owned();
    }
    node
}

fn escape(text: &str) -> String {
    let text = text.replace('&', "&amp;").replace('<', "&lt;");
    text.replace('>', "&gt;").replace('"', "&quot;")
}

fn write_xml(random: &mut Random, node: &Node, depth: usize, on_lines: bool, out: &mut String) {
    let blank = |random: &mut Random, out: &mut String, depth: usize| {
        if on_lines {
            if random.chance(10) {
                *out += " <!-- <a id=\"n1\"> -->";
            }
            *out += "\n";
            *out += &"  ".repeat(depth);
        }
    };
    *out += &format!("<{}", node.name);
    for (name, value) in &node.attributes {
        *out += random.pick(&[" ", "\n   "]);
        let value = escape(value);
        match random.chance(30) {
            true => *out += &format!("{name} = '{}'", value.replace('\'', "&apos;")),
            false => *out += &format!("{name}=\"{value}\""),
        }
    }
    if node.children.is_empty() && node.text.is_empty() && random.chance(50) {
        *out += random.pick(&["/>", " />"]);
        return;
    }
    out.push('>');
    if !node.text.is_empty() {
        match random.chance(20) && !node.text.contains("]]>") {
            true => *out += &format!("<![CDATA[{}]]>", node.text),
            false => *out += &escape(&node.text),
        }
    }
    for child in &node.children {
        blank(random, out, depth + 1);
        write_xml(random, child, depth + 1, on_lines, out);
    }
    if !node.children.is_empty() {
        blank(random, out, depth);
    }
    *out += &format!("</{}>", node.name);
}

/// Reads with another parser.
fn read_xml(text: &str) -> Result<Node, String> {
    fn convert(node: roxmltree::Node) -> Node {
        let children: Vec<Node> = node
            .children()
            .filter(roxmltree::Node::is_element)
            .map(convert)
            .collect();
        let text = node
            .children()
            .filter(roxmltree::Node::is_text)
            .filter_map(|node| node.text());
        let text: String = text.collect();
        let prefix = node.lookup_prefix(node.tag_name().namespace().unwrap_or_default());
        let name = node.tag_name().name();
        Node {
            name: prefix.map_or(name.to_owned(), |prefix| format!("{prefix}:{name}")),
            attributes: node
                .attributes()
                .map(|one| (one.name().to_owned(), one.value().to_owned()))
                .collect(),
            text: if children.is_empty() && !text.trim().is_empty() {
                text
            } else {
                String::new()
            },
            children,
        }
    }
    let document = roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .map_err(|error| error.to_string())?;
    Ok(convert(
        document.root_element().first_element_child().unwrap(),
    ))
}

fn node_at<'a>(node: &'a mut Node, path: &[usize]) -> &'a mut Node {
    path.iter()
        .fold(node, |node, index| &mut node.children[*index])
}

fn xml_paths(node: &Node, path: &mut Vec<usize>, found: &mut Vec<Vec<usize>>) {
    found.push(path.clone());
    for (index, child) in node.children.iter().enumerate() {
        path.push(index);
        xml_paths(child, path, found);
        path.pop();
    }
}

#[test]
fn xml() {
    for case in 0..cases() {
        let random = &mut Random::new(case);
        let mut tree = random_node(random, 0, &mut 0);
        let on_lines = random.chance(70);
        let mut body = String::new();
        write_xml(random, &tree, 1, on_lines, &mut body);
        // The outer element only declares a prefix.
        let before = format!(
            "<?xml version=\"1.0\"?>\n<!DOCTYPE r [ <!ENTITY e \"<a>\"> ]>\n<r xmlns:x=\"u\">\n  {body}\n</r>\n"
        );
        assert_eq!(
            read_xml(&before).as_ref(),
            Ok(&tree),
            "case {case}: the model reads what it writes\n{before}"
        );
        let mut paths = Vec::new();
        xml_paths(&tree, &mut Vec::new(), &mut paths);
        let original = tree.clone();
        let mut input = String::new();
        let mut touched: Vec<Vec<usize>> = Vec::new();
        let mut removed: Vec<Vec<usize>> = Vec::new();
        // Those that only get something new.
        let mut added: Vec<Vec<usize>> = Vec::new();
        for _ in 0..=random.below(5) {
            let path = paths[random.below(paths.len())].clone();
            let of_others = touched.iter().filter(|other| !added.contains(*other));
            if of_others.clone().any(|other| path.starts_with(other)) || added.contains(&path) {
                continue;
            }
            // Then something can only be added around what is changed.
            let is_around = touched.iter().any(|other| other.starts_with(&path));
            let old = node_at(&mut original.clone(), &path).clone();
            let id = &old.attributes[0].1;
            // By attribute from anywhere, or by position from the top.
            let show = match random.chance(50) {
                true => format!("{}[@id=\"{id}\"]", random.pick(&[old.name.as_str(), "*"])),
                false => {
                    let mut node = &original;
                    let mut shown = format!("/r/{}[1]", node.name);
                    for index in &path {
                        let name = &node.children[*index].name;
                        let same = node.children[..=*index]
                            .iter()
                            .filter(|child| child.name == *name);
                        shown += &format!("/{name}[{}]", same.count());
                        node = &node.children[*index];
                    }
                    shown
                }
            };
            let new_text = random.pick(&TEXTS);
            match if is_around { 1 } else { random.below(6) } {
                0 if old.children.is_empty() => {
                    input += &format!("@@ xml text {show}\n{new_text}\n");
                    node_at(&mut tree, &path).text = new_text.to_owned();
                }
                1 => {
                    let new = random_node(random, 2, &mut 100);
                    let mut text = String::new();
                    write_xml(random, &new, 0, true, &mut text);
                    input += &format!("@@ xml add {show}\n{text}\n");
                    if !old.text.is_empty() {
                        // Text beside elements is not in the model.
                        input.truncate(input.rfind("@@ xml").unwrap());
                        continue;
                    }
                    node_at(&mut tree, &path).children.push(new);
                    added.push(path.clone());
                }
                2 if !path.is_empty() => {
                    // Marked now and removed at the end: the others keep their
                    // places.
                    input += &format!("@@ xml delete {show}\n");
                    removed.push(path.clone());
                }
                3 => {
                    let name = random.pick(&["v", "w"]);
                    input += &format!("@@ xml text {show}/@{name}\n{new_text}\n");
                    let attributes = &mut node_at(&mut tree, &path).attributes;
                    match attributes.iter_mut().find(|(known, _)| known == name) {
                        Some((_, value)) => *value = new_text.to_owned(),
                        None => attributes.push((name.to_owned(), new_text.to_owned())),
                    }
                }
                4 => {
                    let new = Node {
                        name: old.name.clone(),
                        ..random_node(random, 2, &mut 100)
                    };
                    let mut text = String::new();
                    write_xml(random, &new, 0, true, &mut text);
                    input += &format!("@@ xml set {show}\n{text}\n");
                    *node_at(&mut tree, &path) = new;
                }
                _ => continue,
            }
            touched.push(path);
        }
        if input.is_empty() {
            continue;
        }
        removed.sort();
        for path in removed.iter().rev() {
            let (last, parent) = path.split_last().unwrap();
            node_at(&mut tree, parent).children.remove(*last);
        }
        let found = edit("a.xml", before.as_bytes(), &input);
        let found = found.unwrap_or_else(|error| panic!("case {case}: {error}\n{before}\n{input}"));
        let found = String::from_utf8(found).unwrap();
        assert_eq!(
            read_xml(&found).as_ref(),
            Ok(&tree),
            "case {case}\n{before}\n{input}\n{found}"
        );
        // Comments are not in the model, but may only go with an element.
        if touched.len() == 1 && removed.is_empty() {
            let same = before
                .bytes()
                .zip(found.bytes())
                .take_while(|(a, b)| a == b)
                .count();
            let ends = before.bytes().rev().zip(found.bytes().rev());
            let ends = ends.take_while(|(a, b)| a == b).count();
            let file = aed::xml::parse(&before).unwrap();
            // The first is the file, the second the outer element.
            let index = 2 + paths.iter().position(|path| *path == touched[0]).unwrap();
            let range = file.elements[index].range();
            assert!(
                same >= range.start && ends >= before.len() - range.end,
                "case {case}\n{before}\n{input}\n{found}"
            );
        }
    }
}

/// Elements are deleted from and added to the same one, in any order. Here the
/// expected text is known to the byte.
#[test]
fn xml_of_one_parent() {
    let element = |random: &mut Random, name: &str, on_lines: bool| match random.below(4) {
        0 => format!("<{name}/>"),
        1 if on_lines => format!("<{name}>\n    <i/>\n  </{name}>"),
        2 if on_lines => format!("<{name}\n    k=\"1\">x</{name}>"),
        _ => format!("<{name}>x</{name}>"),
    };
    for case in 0..cases() {
        let random = &mut Random::new(case);
        let on_lines = random.chance(70);
        let line_break = random.pick(&["\n", "\r\n"]);
        let has_comments = on_lines && random.chance(30);
        // The end tag stands behind the last element.
        let is_tight = on_lines && !has_comments && random.chance(20);
        let count = 1 + random.below(5);
        let (mut before, mut after) = ("<r>".to_owned(), "<r>".to_owned());
        let (space, end) = match on_lines {
            true => ("\n  ", "\n"),
            false => ("", ""),
        };
        let mut edits = Vec::new();
        // Often, all from some place on are gone.
        let from = random.below(count + 1);
        let mut is_last_gone = false;
        for index in 0..count {
            let name = format!("e{index}");
            let old = element(random, &name, on_lines);
            let comment = match random.below(3) {
                0 if has_comments => " <!-- same line -->",
                1 if has_comments => "\n  <!-- a line -->",
                _ => "",
            };
            before += &format!("{space}{old}{comment}");
            is_last_gone = random.chance(if index >= from { 95 } else { 20 });
            if is_last_gone {
                edits.push(format!("@@ xml delete /r/{name}\n"));
                // Of a line with something else, that stays.
                match comment.strip_prefix('\n') {
                    Some(line) => after += &format!("\n{line}"),
                    None if !comment.is_empty() => after += &format!("{space}{comment}"),
                    None if is_tight && index + 1 == count => after += space,
                    None => {}
                }
                continue;
            }
            let (new, stays) = match random.below(4) {
                0 => {
                    let new = format!("<{name} n=\"2\"/>");
                    edits.push(format!("@@ xml set /r/{name}\n{new}\n"));
                    (new, comment)
                }
                _ => (old, comment),
            };
            after += &format!("{space}{new}{stays}");
        }
        // Where the new ones go: before a comment on a line of its own.
        let own_line = "\n  <!-- a line -->";
        let behind = match before.ends_with(own_line) {
            true => {
                after.truncate(after.len() - own_line.len());
                own_line
            }
            false => "",
        };
        let mut is_on_free_line = is_last_gone && is_tight;
        let mut added = Vec::new();
        for index in 0..=random.below(3) {
            let new = element(random, &format!("n{index}"), false);
            added.push(format!("@@ xml add /r\n{new}\n"));
            after += if is_on_free_line { "" } else { space };
            after += &new;
            is_on_free_line = false;
        }
        let end = if is_tight { "" } else { end };
        before += &format!("{end}</r>\n");
        after += &format!("{behind}{end}</r>\n");
        // Those that add keep their order among each other.
        for edit in added {
            let at = edits
                .iter()
                .rposition(|edit| edit.starts_with("@@ xml add"));
            let at = at.map_or(0, |at| at + 1);
            edits.insert(at + random.below(edits.len() + 1 - at), edit);
        }
        let input = edits.concat();
        let before = before.replace('\n', line_break);
        let found = edit("a.xml", before.as_bytes(), &input);
        let found = found.unwrap_or_else(|error| panic!("case {case}: {error}\n{before}\n{input}"));
        assert_eq!(
            String::from_utf8(found).unwrap(),
            after.replace('\n', line_break),
            "case {case}\n{before}\n{input}"
        );
    }
}

/// Sections with bodies that look like headings, but are none.
#[test]
fn markdown() {
    let bodies = [
        "",
        "text\n",
        "text\n\nmore `x`\n",
        "```\n# code\n```\n",
        "~~~sh\n## code\n~~~\n",
        "- # list\n",
        "> ## quote\n",
        "    # indented\n",
        "| a | # |\n|---|---|\n| b | c |\n",
        "#hashtag\n",
        "\\# text\n",
    ];
    for case in 0..cases() {
        let random = &mut Random::new(case);
        let ending = random.pick(&["\n", "\r\n"]);
        struct Section {
            level: usize,
            /// Everything up to the next heading.
            text: String,
        }
        let count = 1 + random.below(7);
        let titles: Vec<String> = (0..count)
            .map(|n| format!("T{n}{}", random.pick(&["", " `c`", " *e*", " # x", "#"])))
            .collect();
        let sections: Vec<Section> = titles
            .iter()
            .map(|title| {
                let level = 1 + random.below(4);
                let heading = match (level, random.below(6)) {
                    (1, 0) => format!("{title}\n===\n"),
                    (2, 0) => format!("{title}\n---\n"),
                    (_, 1) => format!("{} {title} ##\n", "#".repeat(level)),
                    _ => format!("{} {title}\n", "#".repeat(level)),
                };
                // Of a table or a list, the next line could be a part.
                Section {
                    level,
                    text: format!("{heading}{}\n", random.pick(&bodies)),
                }
            })
            .collect();
        let intro = random.pick(&["", "intro\n\n", "---\ntitle: x\n# yaml\n---\n\n"]);
        let mut before: String = intro.to_owned();
        before.extend(sections.iter().map(|section| section.text.as_str()));
        if random.chance(30) {
            before = before.trim_end().to_owned();
        }
        let index = random.below(count);
        let level = sections[index].level;
        let end = sections[index + 1..]
            .iter()
            .position(|next| next.level <= level);
        let end = end.map_or(count, |end| index + 1 + end);
        let start: usize = intro.len()
            + sections[..index]
                .iter()
                .map(|section| section.text.len())
                .sum::<usize>();
        let stop: usize = start
            + sections[index..end]
                .iter()
                .map(|section| section.text.len())
                .sum::<usize>();
        let stop = stop.min(before.len());
        let body = before[start..stop].trim_end().len();
        let marks = "#".repeat(level);
        let new = match random.below(4) {
            0 => String::new(),
            1 => format!("{marks} New"),
            _ => format!("{marks} New\n\n{}{marks}# Sub\n\nend", random.pick(&bodies)),
        };
        // An empty line at the end is left out.
        let extra = if random.chance(30) { "\n" } else { "" };
        let input = format!(
            "@@ section {marks} {}\n{new}{}{extra}",
            titles[index],
            if new.is_empty() { "" } else { "\n" }
        );
        let mut expected = match new.is_empty() {
            true => format!("{}{}", &before[..start], &before[stop..]),
            false => format!("{}{new}{}", &before[..start], &before[start + body..]),
        };
        // The end of the file is as before.
        if !before.ends_with('\n') && expected.ends_with('\n') {
            expected.pop();
        }
        // Without any line break in the file, there is none to keep to.
        let ending = if before.contains('\n') { ending } else { "\n" };
        let convert = |text: &str| text.replace('\n', ending).into_bytes();
        let found = edit("a.md", &convert(&before), &input);
        let found = found.unwrap_or_else(|error| panic!("case {case}: {error}\n{before}\n{input}"));
        assert_eq!(
            String::from_utf8(found).unwrap(),
            String::from_utf8(convert(&expected)).unwrap(),
            "case {case}\n{before}\n-----\n{input}"
        );
    }
}
