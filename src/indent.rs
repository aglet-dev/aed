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
    Some(Fit { rule, seen, step })
}

impl Fit {
    /// From where some code is given to the depth of a line in the file.
    pub fn of_code(code: &[String], there: &str) -> Option<Self> {
        let (given, there) = (split(code.first()?).0, split(there).0);
        // Spaces in a file that goes by tabs.
        let step = step_of(&code.join("\n"));
        if let Some(step) = step
            && given.is_empty()
            && !there.is_empty()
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
        })
    }

    pub fn is_same(&self) -> bool {
        let mut seen = self.seen.iter();
        seen.all(|(given, there)| given == there)
    }

    fn line(&self, line: &str) -> Option<String> {
        let (indent, rest) = split(line);
        if rest.is_empty() {
            return Some(line.to_owned());
        }
        let mut seen = self.seen.iter();
        if let Some((_, there)) = seen.find(|(given, _)| given == indent) {
            return Some(format!("{there}{rest}"));
        }
        let new = self.rule.as_ref()?.apply(indent)?;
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
        Some(new + rest)
    }

    /// The lines as they should be in the file. `None` if that is not clear.
    pub fn lines(&self, lines: &[String]) -> Option<Body> {
        if !self.is_same() && has_fixed_lines(lines) {
            return None;
        }
        lines.iter().map(|line| self.line(line)).collect()
    }
}

/// Whether a string goes over several lines that stand no deeper than the first
/// line of all. Code is deeper there, so these lines are as they have to be.
fn has_fixed_lines(lines: &[String]) -> bool {
    const SIGNS: [&str; 3] = ["\"\"\"", "'''", "`"];
    let depth = |line: &str| split(line).0.len();
    let Some(first) = lines.iter().find(|line| !line.trim().is_empty()) else {
        return false;
    };
    let mut open: Option<&str> = None;
    for line in lines {
        if open.is_some() && !line.trim().is_empty() && depth(line) <= depth(first) {
            return true;
        }
        let is_comment = ["//", "#", "*"]
            .iter()
            .any(|sign| line.trim().starts_with(sign));
        match open {
            Some("r#") if line.contains("\"#") => open = None,
            Some(sign) if sign != "r#" && line.matches(sign).count() % 2 == 1 => open = None,
            Some(_) => {}
            None if is_comment => {}
            None if line
                .split("r#\"")
                .nth(1)
                .is_some_and(|rest| !rest.contains("\"#")) =>
            {
                open = Some("r#");
            }
            None => {
                let is_odd = |sign: &&str| line.matches(sign).count() % 2 == 1;
                open = SIGNS.into_iter().find(is_odd);
            }
        }
    }
    false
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
    fn what_is_not_clear_is_left_alone() {
        for (file, old, new) in [
            // Not moved as a whole.
            ("    a\n        b", "a\nb", "a\nc"),
            ("    a\n    b", "a\n    b", "a\n    c"),
            ("    a\n        b", "  a\n    b", "  a\n      c"),
            // Tabs in the file, spaces in deeper lines of the new text.
            ("\t\ta", "a", "a\n    b"),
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
    }
}
