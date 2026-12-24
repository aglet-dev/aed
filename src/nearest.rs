//! What text that was not found was probably meant to match, and where it
//! differs. Only a hint: it is never used by itself.

use std::fmt;

use serde::Serialize;

/// Lines are compared by their beginning only.
const MAX_LINE: usize = 2000;
/// Share of the text that has to be the same, apart from spaces and the like.
const MIN_FOLDED: f64 = 0.5;
/// Share of the pairs of characters that the most telling line has to have.
const MIN_SIMILAR: f64 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Indentation,
    TrailingSpace,
    Spacing,
    /// Full-width characters, curly quotes and long dashes.
    Typography,
    Text,
    /// The shell may have replaced something.
    Expansion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Nearest {
    /// Lines of the file.
    pub start: usize,
    pub end: usize,
    /// Where the first difference is.
    pub line: usize,
    pub col: usize,
    /// The characters there. `None` at the end of a line.
    pub in_file: Option<char>,
    pub in_input: Option<char>,
    pub kind: Kind,
}

impl fmt::Display for Nearest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let lines = match (self.start, self.end) {
            (start, end) if start == end => format!("line {start}"),
            (start, end) => format!("lines {start}-{end}"),
        };
        write!(
            f,
            "closest: {lines}; first difference at line {} col {}: the file has {}, the input has {} ({})",
            self.line,
            self.col,
            name(self.in_file),
            name(self.in_input),
            match self.kind {
                Kind::Indentation => "indentation",
                Kind::TrailingSpace => "space at the end of the line",
                Kind::Spacing => "spacing",
                Kind::Typography => "full-width or typographic characters",
                Kind::Text => "text",
                Kind::Expansion =>
                    "text; if the heredoc was not quoted as in <<'AED', the shell replaced $ and `",
            }
        )
    }
}

fn name(c: Option<char>) -> String {
    match c {
        None => "the end of the line".to_owned(),
        Some(' ') => "a space".to_owned(),
        Some('\t') => "a tab".to_owned(),
        Some(c) if c.is_ascii_graphic() => format!("'{c}'"),
        Some(c) if c.is_control() || c.is_whitespace() => format!("U+{:04X}", u32::from(c)),
        Some(c) => format!("'{c}' U+{:04X}", u32::from(c)),
    }
}

fn is_blank(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{200B}' | '\u{FEFF}')
}

/// Leaves out spaces, and unifies characters that look alike.
fn fold_char(c: char) -> Option<char> {
    Some(match c {
        c if is_blank(c) => return None,
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(u32::from(c) - 0xFEE0).unwrap_or(c),
        '“' | '”' | '„' | '«' | '»' => '"',
        '‘' | '’' | '‚' => '\'',
        '‐' | '‑' | '–' | '—' | '−' => '-',
        '…' => '.',
        '。' => '.',
        '、' => ',',
        '【' => '[',
        '】' => ']',
        c => c,
    })
}

fn fold(line: &str) -> String {
    line.chars().take(MAX_LINE).filter_map(fold_char).collect()
}

/// The closest place, with how close it is. `lines` are those of the file.
pub fn find(lines: &[&str], wanted: &[String]) -> Option<(f64, Nearest)> {
    if wanted.is_empty() || lines.len() < wanted.len() {
        return None;
    }
    let folded: Vec<String> = lines.iter().map(|line| fold(line)).collect();
    let target: Vec<String> = wanted.iter().map(|line| fold(line)).collect();
    let (score, at) = closest_folded(&folded, &target).or_else(|| similar(&folded, &target))?;
    difference(lines, wanted, at).map(|nearest| (score, nearest))
}

/// The place where most of the text is, apart from spaces and the like.
fn closest_folded(lines: &[String], target: &[String]) -> Option<(f64, usize)> {
    let count = target.len();
    let total: usize = target.iter().map(String::len).sum();
    if total == 0 {
        return None;
    }
    let matches = |line: &str, index: usize| {
        let want = target[index].as_str();
        if count == 1 {
            line.contains(want)
        } else if index == 0 {
            line.ends_with(want)
        } else if index == count - 1 {
            line.starts_with(want)
        } else {
            line == want
        }
    };
    let score = |at: usize| -> usize {
        (0..count)
            .filter(|index| matches(&lines[at + index], *index))
            .map(|index| target[index].len())
            .sum()
    };
    let mut best = (0, 0);
    for at in 0..=lines.len() - count {
        let score = score(at);
        if score > best.0 {
            best = (score, at);
        }
    }
    let share = best.0 as f64 / total as f64;
    (share >= MIN_FOLDED).then_some((1.0 + share, best.1))
}

/// The place where the longest line has the most pairs of characters.
fn similar(lines: &[String], target: &[String]) -> Option<(f64, usize)> {
    const SLOTS: usize = 1 << 12;
    let (index, longest) = target
        .iter()
        .enumerate()
        .max_by_key(|(index, line)| (line.len(), usize::MAX - index))?;
    let pairs = |line: &str| -> Vec<usize> {
        let slot = |pair: &[u8]| (usize::from(pair[0]) * 31 + usize::from(pair[1])) % SLOTS;
        line.as_bytes().windows(2).map(slot).collect()
    };
    let wanted = pairs(longest);
    if wanted.len() < 3 {
        return None;
    }
    let mut has = vec![false; SLOTS];
    for slot in &wanted {
        has[*slot] = true;
    }
    let mut best = (0.0, 0);
    let last = lines.len() - (target.len() - index);
    for (at, line) in lines.iter().enumerate().take(last + 1).skip(index) {
        let found = pairs(line);
        let common = found.iter().filter(|slot| has[**slot]).count();
        // Of a longer line, only as much as could be wanted counts against it.
        let length = match target.len() {
            1 => found.len().min(2 * wanted.len()),
            _ => found.len(),
        };
        let common = common.min(wanted.len());
        let share = 2.0 * common as f64 / (length + wanted.len()) as f64;
        if share > best.0 {
            best = (share, at);
        }
    }
    (best.0 >= MIN_SIMILAR).then(|| (best.0, best.1 - index))
}

/// The first difference between the text and these lines.
fn difference(lines: &[&str], wanted: &[String], at: usize) -> Option<Nearest> {
    let count = wanted.len();
    for (index, want) in wanted.iter().enumerate() {
        let line = lines[at + index];
        let is_first = index == 0;
        let is_last = index == count - 1;
        let is_same = match (is_first, is_last) {
            (true, true) => line.contains(want.as_str()),
            (true, false) => line.ends_with(want.as_str()),
            (false, true) => line.starts_with(want.as_str()),
            (false, false) => line == want,
        };
        if is_same {
            continue;
        }
        let have: Vec<char> = line.chars().take(MAX_LINE).collect();
        let want: Vec<char> = want.chars().take(MAX_LINE).collect();
        let start = if is_first { align(&have, &want) } else { 0 };
        let same = have[start..].iter().zip(&want);
        let same = same.take_while(|(a, b)| a == b).count();
        let in_file = have.get(start + same).copied();
        let in_input = want.get(same).copied();
        return Some(Nearest {
            start: at + 1,
            end: at + count,
            line: at + index + 1,
            col: start + same + 1,
            in_file,
            in_input,
            kind: kind(&have[start..], &want, is_last, in_file),
        });
    }
    None
}

/// Where in the line the text would start.
fn align(line: &[char], want: &[char]) -> usize {
    let folded = |chars: &[char]| -> Vec<(char, usize)> {
        let chars = chars.iter().enumerate();
        chars
            .filter_map(|(index, c)| Some((fold_char(*c)?, index)))
            .collect()
    };
    let (have, text) = (folded(line), folded(want));
    let Some(&(first, _)) = text.first() else {
        return 0;
    };
    let common = |from: usize| {
        let pairs = have[from..].iter().zip(&text);
        pairs.take_while(|(a, b)| a.0 == b.0).count()
    };
    // A word is rather wrong as a whole than from its middle on.
    let is_inside = |index: usize| {
        let before = have[index].1.checked_sub(1).map(|at| line[at]);
        first.is_alphanumeric() && before.is_some_and(char::is_alphanumeric)
    };
    let starts = (0..have.len()).filter(|index| have[*index].0 == first);
    let best = starts.max_by_key(|index| {
        let common = common(*index);
        let is_chance = common < text.len() / 2 && is_inside(*index);
        (!is_chance, common, usize::MAX - index)
    });
    let best = best.filter(|index| common(*index) >= text.len() / 2 || !is_inside(*index));
    let Some(best) = best else {
        // From the first letter on, unless spaces are compared as well.
        let is_open = want.first().is_some_and(|c| !is_blank(*c));
        let blank = line.iter().take_while(|c| is_blank(**c)).count();
        return if is_open { blank } else { 0 };
    };
    // What the text has before its first letter belongs to it.
    let blank = want.iter().take_while(|c| is_blank(**c)).count();
    let start = have[best].1;
    let before = line[..start].iter().rev().take_while(|c| is_blank(**c));
    start - before.count().min(if blank > 0 { usize::MAX } else { 0 })
}

fn kind(have: &[char], want: &[char], is_last: bool, in_file: Option<char>) -> Kind {
    // The text can end within its last line.
    let same = |a: &[char], b: &[char]| if is_last { a.starts_with(b) } else { a == b };
    let trim_start = |chars: &[char]| -> Vec<char> {
        let kept = chars.iter().skip_while(|c| is_blank(**c));
        kept.copied().collect()
    };
    let trim_end = |chars: &[char]| -> Vec<char> {
        let blank = chars.iter().rev().take_while(|c| is_blank(**c)).count();
        chars[..chars.len() - blank].to_vec()
    };
    let without = |chars: &[char]| -> Vec<char> {
        let kept = chars.iter().filter(|c| !is_blank(**c));
        kept.copied().collect()
    };
    let folded =
        |chars: &[char]| -> Vec<char> { chars.iter().copied().filter_map(fold_char).collect() };
    if same(&trim_start(have), &trim_start(want)) {
        Kind::Indentation
    } else if same(&trim_end(have), &trim_end(want)) {
        Kind::TrailingSpace
    } else if same(&trim_end(&trim_start(have)), &trim_end(&trim_start(want))) {
        Kind::Indentation
    } else if same(&without(have), &without(want)) {
        Kind::Spacing
    } else if same(&folded(have), &folded(want)) {
        Kind::Typography
    } else if matches!(in_file, Some('$' | '`' | '\\')) {
        Kind::Expansion
    } else {
        Kind::Text
    }
}

/// Whether every line starts with a number, as programs that show files print
/// it.
pub fn has_line_numbers(wanted: &[String]) -> bool {
    let is_numbered = |line: &String| {
        let rest = line.trim_start();
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        digits > 0
            && rest[digits..]
                .trim_start_matches(' ')
                .starts_with(['|', '\t', '→', '│'])
    };
    !wanted.is_empty() && wanted.iter().all(is_numbered)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nearest(file: &str, wanted: &str) -> Option<String> {
        let lines: Vec<&str> = file.split('\n').collect();
        let wanted: Vec<String> = wanted.split('\n').map(str::to_owned).collect();
        find(&lines, &wanted).map(|(_, nearest)| nearest.to_string())
    }

    #[test]
    fn the_first_difference_is_named() {
        for (file, wanted, expected) in [
            (
                "a\n  let s = \"你好，世界\";\nb",
                "let s = \"你好,世界\";",
                "closest: line 2; first difference at line 2 col 14: the file has '，' U+FF0C, the input has ',' (full-width or typographic characters)",
            ),
            (
                "x\n\tfoo();\n\tbar();\ny",
                "    foo();\n    bar();",
                "closest: lines 2-3; first difference at line 2 col 1: the file has a tab, the input has a space (indentation)",
            ),
            (
                "if (a  ==  b) {",
                "if (a == b) {",
                "closest: line 1; first difference at line 1 col 7: the file has a space, the input has '=' (spacing)",
            ),
            (
                "one  \ntwo",
                "one\ntwo",
                "closest: lines 1-2; first difference at line 1 col 4: the file has a space, the input has the end of the line (space at the end of the line)",
            ),
            (
                "aaa\ncp \"$HOME/x\" /tmp/target\nbbb",
                "cp \"/root/x\" /tmp/target",
                "closest: line 2; first difference at line 2 col 5: the file has '$', the input has '/' (text; if the heredoc was not quoted as in <<'AED', the shell replaced $ and `)",
            ),
            (
                "fn a() {}\nlet value = compute(first, second);\nfn b() {}",
                "let value = compute(first, third);",
                "closest: line 2; first difference at line 2 col 28: the file has 's', the input has 't' (text)",
            ),
        ] {
            assert_eq!(nearest(file, wanted).as_deref(), Some(expected), "{wanted}");
        }
    }

    #[test]
    fn other_text_is_not_close() {
        assert_eq!(
            nearest("fn main() {\n}\n", "completely different words"),
            None
        );
        assert_eq!(nearest("a", "b\nc"), None);
        assert_eq!(nearest("", "x"), None);
    }

    #[test]
    fn copied_line_numbers_are_recognized() {
        let lines = |text: &str| text.lines().map(str::to_owned).collect::<Vec<_>>();
        assert!(has_line_numbers(&lines("  40 | foo\n  41 | }")));
        assert!(has_line_numbers(&lines("     1\tfoo\n     2\t")));
        assert!(!has_line_numbers(&lines("1 + 2\n3")));
        assert!(!has_line_numbers(&[]));
    }
}
