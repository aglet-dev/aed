//! Text that has another indentation than the file, but is the same otherwise.

use crate::script::Body;

/// The indentation, and what follows it. A line of spaces is all indentation.
fn split(line: &str) -> (&str, &str) {
    let rest = line.trim_start_matches([' ', '\t']);
    line.split_at(line.len() - rest.len())
}

/// Whether the lines are the same apart from their indentation.
pub fn is_same(lines: &[&str], wanted: &[String]) -> bool {
    lines.len() == wanted.len()
        && lines
            .iter()
            .zip(wanted)
            .all(|(a, b)| split(a).1 == split(b).1)
}

/// Whether an edit changes nothing but the indentation.
pub fn is_reindent(old: &[String], new: &[String]) -> bool {
    let old: Vec<&str> = old.iter().map(String::as_str).collect();
    is_same(&old, new)
}

/// How to get from the indentation of the input to that of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Rule {
    /// Put this before every line.
    Add(String),
    /// Take this away from every line.
    Remove(String),
    /// Steps of so many characters of one kind each become one step of the
    /// other, after which the lines are moved.
    Steps {
        from: (char, usize),
        to: (char, usize),
        /// In characters of the file.
        shift: isize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fit {
    /// `None` if only the indentation that was seen is known.
    rule: Option<Rule>,
    /// Pairs of the input and the file that were seen.
    seen: Vec<(String, String)>,
    /// Spaces of one step in the file, if a line that goes deeper has to be
    /// checked against it.
    step: Option<usize>,
    /// What the file is indented with, if it is only spaces or only tabs.
    sign: Option<char>,
}

/// The character that all indentation of a text is made of.
fn sign_of(text: &str) -> Option<char> {
    let mut lines = text.lines().map(split);
    // The second character of ` * ` in a comment is no indentation.
    let of = |(indent, rest): (&str, &str)| match (indent, rest) {
        ("" | " ", _) | (_, "") => None,
        (indent, _) => indent.chars().next(),
    };
    let first = lines.clone().find_map(of)?;
    lines
        .all(|line| of(line).is_none_or(|sign| sign == first))
        .then_some(first)
}

fn only(text: &str, c: char) -> bool {
    text.chars().all(|other| other == c)
}

impl Rule {
    fn apply(&self, indent: &str) -> Option<String> {
        match self {
            Self::Add(more) => Some(format!("{more}{indent}")),
            Self::Remove(less) => indent.strip_prefix(less.as_str()).map(str::to_owned),
            Self::Steps { from, to, shift } => {
                if !only(indent, from.0) || !indent.len().is_multiple_of(from.1) {
                    return None;
                }
                let count = (indent.len() / from.1 * to.1).checked_add_signed(*shift)?;
                Some(String::from(to.0).repeat(count))
            }
        }
    }
}

/// Compares the lines. `None` if they are not nested in the same way. `text` is
/// the file.
pub fn fit<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a String)>, text: &str) -> Option<Fit> {
    let mut seen: Vec<(String, String)> = Vec::new();
    for (line, wanted) in pairs {
        let ((there, rest), (given, _)) = (split(line), split(wanted));
        let pair = (given.to_owned(), there.to_owned());
        if !rest.is_empty() && !seen.contains(&pair) {
            seen.push(pair);
        }
    }
    seen.sort_by_key(|(given, there)| (given.len(), there.len()));
    let is_deeper = |pair: &[(String, String)]| {
        pair[0].0.len() < pair[1].0.len() && pair[0].1.len() < pair[1].1.len()
    };
    if !seen.windows(2).all(is_deeper) {
        return None;
    }
    let first = seen.first()?;
    let mut rules = Vec::new();
    if let Some(more) = first.1.strip_suffix(first.0.as_str()) {
        rules.push(Rule::Add(more.to_owned()));
    }
    if let Some(less) = first.0.strip_suffix(first.1.as_str()) {
        rules.push(Rule::Remove(less.to_owned()));
    }
    let step = step_of(text);
    // Tabs for spaces, or the other way round. Four spaces are the most common
    // step, so they count first if they fit without moving the lines.
    let steps = [(' ', 4, '\t', 1), (' ', 2, '\t', 1), (' ', 8, '\t', 1)];
    let steps = steps
        .into_iter()
        .chain(step.map(|step| ('\t', 1, ' ', step)));
    let mut converted = Vec::new();
    for (from, from_count, to, to_count) in steps {
        if !seen
            .iter()
            .all(|(given, there)| only(given, from) && only(there, to))
            || seen
                .iter()
                .all(|(given, there)| given.is_empty() || there.is_empty())
        {
            continue;
        }
        let count = first.0.len() / from_count * to_count;
        let shift = first.1.len() as isize - count as isize;
        converted.push(Rule::Steps {
            from: (from, from_count),
            to: (to, to_count),
            shift,
        });
    }
    let fits = |rule: &Rule| {
        let mut seen = seen.iter();
        seen.all(|(given, there)| rule.apply(given).as_ref() == Some(there))
    };
    rules.extend(converted);
    rules.retain(fits);
    let is_certain = |rule: &&Rule| match rule {
        Rule::Steps { from, shift, .. } => *shift == 0 && from.1 != 2 && from.1 != 8,
        _ => true,
    };
    let rule = match rules.as_slice() {
        [rule] => Some(rule),
        rules => rules.iter().find(is_certain),
    };
    let rule = rule.cloned();
    // Lines at two depths say how deep a step is.
    let step = step.filter(|_| seen.len() == 1);
    let sign = sign_of(text);
    Some(Fit {
        rule,
        seen,
        step,
        sign,
    })
}

impl Fit {
    /// From where some code is given to the depth of a line in the file, which
    /// is `text`.
    pub fn of_code(code: &[String], there: &str, text: &str) -> Option<Self> {
        let (given, there) = (split(code.first()?).0, split(there).0);
        let sign = sign_of(text);
        // Spaces in a file that goes by tabs.
        let step = step_of(&code.join("\n"));
        if let Some(step) = step
            && given.is_empty()
            && (sign == Some('\t') || !there.is_empty())
            && only(there, '\t')
            && code.iter().all(|line| only(split(line).0, ' '))
        {
            return Some(Self {
                rule: Some(Rule::Steps {
                    from: (' ', step),
                    to: ('\t', 1),
                    shift: there.len() as isize,
                }),
                seen: vec![(String::new(), there.to_owned())],
                step: None,
                sign,
            });
        }
        let rule = if let Some(more) = there.strip_suffix(given) {
            Rule::Add(more.to_owned())
        } else {
            Rule::Remove(given.strip_suffix(there)?.to_owned())
        };
        Some(Self {
            rule: Some(rule),
            seen: vec![(given.to_owned(), there.to_owned())],
            step: None,
            sign,
        })
    }

    pub fn is_same(&self) -> bool {
        let mut seen = self.seen.iter();
        seen.all(|(given, there)| given == there) && !matches!(self.rule, Some(Rule::Steps { .. }))
    }

    fn line(&self, line: &str) -> Option<String> {
        let (indent, rest) = split(line);
        if rest.is_empty() {
            return Some(line.to_owned());
        }
        if let Some(new) = self.moved(indent) {
            return Some(new + rest);
        }
        // The other lines of a comment that starts with `/*` stand one space
        // further in.
        let indent = indent.strip_suffix(' ').filter(|_| rest.starts_with('*'))?;
        Some(format!("{} {rest}", self.moved(indent)?))
    }

    /// The indentation for the file.
    fn moved(&self, indent: &str) -> Option<String> {
        let mut seen = self.seen.iter();
        if let Some((_, there)) = seen.find(|(given, _)| given == indent) {
            return Some(there.clone());
        }
        let new = self.rule.as_ref()?.apply(indent)?;
        if self.sign.is_some_and(|sign| !only(&new, sign)) {
            return None;
        }
        let is_mixed = |text: &str| text.contains(' ') && text.contains('\t');
        let was_mixed = is_mixed(indent) || self.seen.iter().any(|(_, there)| is_mixed(there));
        if is_mixed(&new) && !was_mixed {
            return None;
        }
        // One step in the input can be another in the file.
        if let Some(step) = self.step
            && let Some((_, there)) = self.seen.first()
            && only(&new, ' ')
            && !new.len().abs_diff(there.len()).is_multiple_of(step)
        {
            return None;
        }
        Some(new)
    }

    /// The lines as they should be in the file. `None` if that is not clear.
    pub fn lines(&self, lines: &[String]) -> Option<Body> {
        if !self.is_same() && has_fixed_lines(lines) {
            return None;
        }
        // Of one line, nobody knows how deep its neighbours are in the input.
        // Two steps of the file can be one there.
        let is_seen = |line: &String| {
            let (indent, rest) = split(line);
            rest.is_empty() || self.seen.iter().any(|(given, _)| given == indent)
        };
        if let Some(step) = self.step
            && !lines.iter().all(is_seen)
            && step_of(&lines.join("\n")).is_some_and(|given| given != step)
        {
            return None;
        }
        lines.iter().map(|line| self.line(line)).collect()
    }
}

/// How far one step goes, and in what: as in `(' ', 4)`.
fn steps_of(text: &str) -> Option<(char, usize)> {
    match sign_of(text)? {
        ' ' => Some((' ', step_of(text)?)),
        sign => Some((sign, 1)),
    }
}

/// One step of indentation. Four spaces if the text does not show any.
pub fn unit_of(text: &str) -> String {
    let (sign, count) = steps_of(text).unwrap_or((' ', 4));
    String::from(sign).repeat(count)
}

/// What a step of one file and of another is made of, if one goes by tabs and
/// the other by spaces.
pub type Units = Option<((char, usize), (char, usize))>;

pub fn units(from: &str, to: &str) -> Units {
    let (from, to) = (steps_of(from)?, steps_of(to)?);
    (from.0 != to.0).then_some((from, to))
}

/// Code that goes from one place to another, with the indentation of the new
/// one. `can_move` says for each line, from 0, whether its indentation means
/// nothing. A line that stands further left than the code stays there.
pub fn moved(
    lines: &[String],
    can_move: impl Fn(usize) -> bool,
    (from, to): (&str, &str),
    units: Units,
) -> Body {
    let one = |(index, line): (usize, &String)| {
        let (indent, rest) = split(line);
        let deeper = indent.strip_prefix(from);
        let Some(deeper) = deeper.filter(|_| can_move(index) && !rest.is_empty()) else {
            return line.clone();
        };
        let deeper = match units {
            Some(((sign, count), (new, new_count))) if only(deeper, sign) => {
                let steps = String::from(new).repeat(deeper.len() / count * new_count);
                steps + &" ".repeat(deeper.len() % count)
            }
            _ => deeper.to_owned(),
        };
        format!("{to}{deeper}{rest}")
    };
    lines.iter().enumerate().map(one).collect()
}

/// Whether a string goes over several lines that stand no deeper than the first
/// line of all. Code is deeper there, so these lines are as they have to be.
fn has_fixed_lines(lines: &[String]) -> bool {
    let depth = |line: &str| split(line).0.len();
    let Some(first) = lines.iter().find(|line| !line.trim().is_empty()) else {
        return false;
    };
    let within = within_string(&lines.join("\n"));
    let mut within = lines.iter().zip(within);
    within.any(|(line, is_within)| {
        is_within && !line.trim().is_empty() && depth(line) <= depth(first)
    })
}

/// For each line, whether it starts within a string. This knows how strings of
/// all these languages can start, not which language it is.
fn within_string(text: &str) -> Vec<bool> {
    let bytes = text.as_bytes();
    let mut lines = vec![false];
    let mut at = 0;
    while at < bytes.len() {
        let rest = &text[at..];
        let before = text[..at].chars().next_back();
        let is_apart = !before.is_some_and(|c| c.is_alphanumeric() || c == '_');
        let is_line_start = || {
            let line = text[..at].rsplit('\n').next();
            line.is_some_and(|line| line.trim().is_empty())
        };
        let is_comment = rest.starts_with("//") && before != Some(':')
            || (rest.starts_with('#') && !rest.starts_with("#[") && !rest.starts_with("#\""))
                && (rest[1..].starts_with(' ') || is_line_start());
        // Where the string or comment ends, and whether it is a string.
        let (length, is_string) = if is_comment {
            (rest.find('\n').unwrap_or(rest.len()), false)
        } else if rest.starts_with("/*") {
            (rest.find("*/").map_or(rest.len(), |end| end + 2), false)
        } else if let Some(length) = string_length(rest, is_apart, before) {
            (length, true)
        } else {
            (rest.chars().next().map_or(1, char::len_utf8), false)
        };
        let breaks = rest[..length].matches('\n').count();
        lines.resize(lines.len() + breaks, is_string);
        at += length;
    }
    lines
}

/// The length of the string that starts here, if one does. `is_apart` says that
/// a letter here starts a word.
fn string_length(rest: &str, is_apart: bool, before: Option<char>) -> Option<usize> {
    // Up to the sign, without a look at what is in between.
    let until = |start: usize, sign: &str| -> usize {
        let end = rest[start..].find(sign);
        end.map_or(rest.len(), |end| start + end + sign.len())
    };
    // The same, but a backslash takes the next character with it.
    let unescaped = |start: usize, sign: char| -> Option<usize> {
        let mut chars = rest[start..].char_indices();
        while let Some((index, c)) = chars.next() {
            if c == '\\' {
                chars.next();
            } else if c == sign {
                return Some(start + index + 1);
            }
        }
        None
    };
    for sign in ["\"\"\"", "'''"] {
        if rest.starts_with(sign) {
            return Some(until(sign.len(), sign));
        }
    }
    let first = rest.chars().next()?;
    // Raw strings of Rust and C++.
    if first == 'r' && is_apart || first == 'r' && before == Some('b') {
        let signs = rest[1..].len() - rest[1..].trim_start_matches('#').len();
        if rest[1 + signs..].starts_with('"') {
            let sign = format!("\"{}", "#".repeat(signs));
            return Some(until(signs + 2, &sign));
        }
    }
    if rest.starts_with("R\"")
        && let Some((word, _)) = rest[2..].split_once('(')
        && !word.contains(['"', ' ', '\n', ')'])
    {
        return Some(until(word.len() + 3, &format!("){word}\"")));
    }
    // In C#, two quotes stand for one there, which is as good as two strings.
    if rest.starts_with("@\"") {
        return Some(until(2, "\""));
    }
    match first {
        '`' => Some(unescaped(1, '`').unwrap_or(rest.len())),
        // One without an end is something else, such as a pattern.
        '"' if before != Some('/') => unescaped(1, '"'),
        // A character, or a string of one line. Or neither, as in `&'a str`.
        '\'' => unescaped(1, '\'').filter(|end| !rest[..*end].contains('\n')),
        _ => None,
    }
}

/// Spaces that a line mostly goes deeper than the one before.
fn step_of(text: &str) -> Option<usize> {
    const MAX_LINES: usize = 5000;
    let mut counts = [0_usize; 9];
    let mut before = 0;
    for line in text.lines().take(MAX_LINES) {
        let (indent, rest) = split(line);
        if rest.is_empty() || !only(indent, ' ') {
            continue;
        }
        if let Some(count) = counts.get_mut(indent.len().saturating_sub(before)) {
            *count += 1;
        }
        before = indent.len();
    }
    let steps = (2..counts.len()).filter(|step| counts[*step] > 0);
    steps.max_by_key(|step| (counts[*step], usize::MAX - step))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(text: &str) -> Body {
        text.split('\n').map(str::to_owned).collect()
    }

    /// The new text as it goes to the file.
    fn fitted(file: &str, old: &str, new: &str) -> Option<String> {
        let old = body(old);
        let lines: Vec<&str> = file.split('\n').collect();
        assert!(is_same(&lines, &old));
        let fit = fit(lines.into_iter().zip(&old), file)?;
        Some(fit.lines(&body(new))?.join("\n"))
    }

    #[test]
    fn the_new_text_gets_the_indentation_of_the_file() {
        for (file, old, new, expected) in [
            // Left out, too little, too much.
            (
                "    a\n        b",
                "a\n    b",
                "a\n    c\n        d",
                "    a\n        c\n            d",
            ),
            (
                "        a",
                "    a",
                "    a\n\n    b",
                "        a\n\n        b",
            ),
            ("  a\n  b", "    a\n    b", "    a\n      c", "  a\n    c"),
            // Tabs and spaces.
            (
                "\ta\n\t\tb",
                "    a\n        b",
                "    c\n            d",
                "\tc\n\t\t\td",
            ),
            ("\t\ta\n\t\t\tb", "a\n    b", "a\n    c", "\t\ta\n\t\t\tc"),
            ("\ta\n\t\tb", "  a\n    b", "  a\n      b", "\ta\n\t\t\tb"),
            // Two spaces where the file has four.
            (
                "    a\n        b",
                "  a\n    b",
                "  c\n    d",
                "    c\n        d",
            ),
            (
                "a\n  b\n  c",
                "a\n\tb\n\tc",
                "a\n\tb\n\t\tc",
                "a\n  b\n    c",
            ),
        ] {
            assert_eq!(fitted(file, old, new).as_deref(), Some(expected), "{old:?}");
        }
    }

    #[test]
    fn moved_code_gets_the_indentation_of_its_new_place() {
        let (four, two, tabs) = ("a\n    b", "a\n  b", "a\n\tb");
        for (text, places, files, expected) in [
            (
                "    a\n        b\n#c\n",
                ("    ", ""),
                (four, four),
                "a\n    b\n#c\n",
            ),
            ("a\n    b", ("", "  "), (four, two), "  a\n      b"),
            ("    a\n         b", ("    ", ""), (four, tabs), "a\n\t b"),
            ("\ta\n\t\tb", ("\t", "  "), (tabs, two), "  a\n    b"),
            ("\ta\n\t\tb", ("\t", ""), (tabs, "a"), "a\n\tb"),
        ] {
            let units = units(files.0, files.1);
            let found = moved(&body(text), |_| true, places, units);
            assert_eq!(found.join("\n"), expected, "{text:?}");
        }
    }

    #[test]
    fn lines_within_strings() {
        for (text, expected) in [
            ("a(\"b\nc\", d)\ne", "01 0"),
            ("a('''\nb\n''')\nc", "011 0"),
            ("x = \"\"\"a\n\"b\"\n\"\"\"\nc", "011 0"),
            ("r#\"a\n\"\nb\"#\nc", "011 0"),
            ("R\"x(a\n)\"\n)x\"\nc", "011 0"),
            ("@\"C:\\\"\nc", "00"),
            ("`a ${b}\nc`\nd", "01 0"),
            // These start none.
            ("// don't use ` or \"\nc", "00"),
            ("# a \"\nc", "00"),
            ("/* \" */ a\nc", "00"),
            ("fn f<'a>(b: &'a str, c: char) {\n'\"'\n}", "000"),
            ("a.replace(/\"/g, b)\nc\"d\"", "00"),
            ("\"a\\\"b\"\nc", "00"),
            ("\u{e9}'\u{e9}'\"\u{e9}\n\"", "01"),
        ] {
            let found: String = within_string(text)
                .iter()
                .map(|is_within| if *is_within { '1' } else { '0' })
                .collect();
            assert_eq!(found, expected.replace(' ', ""), "{text}");
        }
    }

    #[test]
    fn what_is_not_clear_is_left_alone() {
        for (file, old, new) in [
            // Not moved as a whole.
            ("    a\n        b", "a\nb", "a\nc"),
            ("    a\n    b", "a\n    b", "a\n    c"),
            ("    a\n        b", "  a\n    b", "  a\n      c"),
            // Tabs in the file, spaces in deeper lines of the new text.
            ("\t\ta", "a", "a\n    b"),
            // Lines of a string.
            ("    a", "a", "a(\"b\nc\")"),
            // Nothing to take away.
            ("a", "    a", "    a\nb"),
        ] {
            assert_eq!(fitted(file, old, new), None, "{old:?} {new:?}");
        }
        // The file goes in steps of four, the new text in steps of two.
        let file = "x\n    a\n        b\n    c";
        let old = body("a");
        let found = fit([("    a", &old[0])], file).unwrap();
        assert_eq!(found.lines(&body("a\n  b")), None);
        assert_eq!(
            found.lines(&body("a\n    b")).unwrap(),
            ["    a", "        b"]
        );
        // Spaces in a file that has only tabs, and the other way round. Then
        // steps of four that are two steps of the file, or one.
        for (file, there, old, new) in [
            ("\tx\na", "a", "    a", "    a\n        b"),
            ("    x\na", "a", "\ta", "\ta\n\t\tb"),
            ("x\n  y\n    a", "    a", "a", "a\n    b"),
        ] {
            let old = body(old);
            let found = fit([(there, &old[0])], file);
            let found = found.and_then(|fit| fit.lines(&body(new)));
            assert_eq!(found, None, "{file:?} {new:?}");
        }
    }
}
