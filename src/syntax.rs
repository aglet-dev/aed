//! Tells syntax errors that a change has brought from those that were there.
//!
//! Only a notice: the parsers here can lag behind a language.

use std::ops::Range;
use std::path::Path;

use ard::errors::Lines;
use ard::syntax::Parsed;
use serde::Serialize;

use crate::change::{Change, Run};
use crate::{json, xml};

/// Parsing larger files takes too long for a notice.
pub const MAX_CHECKED: usize = 1024 * 1024;
/// More places than this are only counted.
const MAX_SHOWN: usize = 3;

const JSON: [&str; 4] = ["json", "jsonc", "webmanifest", "xcstrings"];
const XML: [&str; 9] = [
    "csproj",
    "plist",
    "storyboard",
    "svg",
    "xaml",
    "xcscheme",
    "xib",
    "xml",
    "xsd",
];

/// What does not parse any more in one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyntaxError {
    pub path: String,
    /// Lines of the new file. The cause can be above them. Empty if only the
    /// message tells the place.
    pub lines: Vec<Lines>,
    pub message: String,
}

/// `old` is the old text as it was parsed, if there was any.
pub fn check(change: &Change, old: Option<&Parsed>) -> Option<SyntaxError> {
    if !change.is_changed() || change.is_deleted || change.new_text.len() > MAX_CHECKED {
        return None;
    }
    let of = |lines: Vec<Lines>, message: String| SyntaxError {
        path: change.shown.clone(),
        lines,
        message,
    };
    let extension = Path::new(&change.shown).extension();
    let extension = extension.map(|extension| extension.to_string_lossy().to_lowercase());
    let extension = extension.unwrap_or_default();
    let is_one_of = |list: &[&str]| list.contains(&extension.as_str());
    // An empty file is no mistake.
    if is_one_of(&JSON) && !change.new_text.trim().is_empty() {
        let was_strict = match json::parse(&change.old_text) {
            Ok(old) => !old.is_relaxed,
            Err(_) if change.is_new => false,
            Err(_) => return None,
        };
        return match json::parse(&change.new_text) {
            Err(error) => Some(of(Vec::new(), format!("is no valid JSON now: {error}"))),
            Ok(new) if new.is_relaxed && was_strict => Some(of(
                Vec::new(),
                "has a comment or a trailing comma now, which plain JSON cannot have".to_owned(),
            )),
            Ok(_) => None,
        };
    }
    if is_one_of(&XML) && !change.new_text.trim().is_empty() {
        let is_valid = |text: &str| xml::parse(text).map(|_| ());
        let was_valid = change.is_new || is_valid(&change.old_text).is_ok();
        let error = is_valid(&change.new_text).err().filter(|_| was_valid)?;
        return Some(of(
            Vec::new(),
            format!("is no well-formed XML now: {error}"),
        ));
    }
    let new = change.new_parsed()?;
    if !new.has_errors() {
        return None;
    }
    let found = new.unparsed(&change.new_text);
    let before = match old {
        Some(old) if old.has_errors() => old.unparsed(&change.old_text),
        Some(_) => ard::errors::Unparsed::default(),
        None if change.is_new => ard::errors::Unparsed::default(),
        None => return None,
    };
    // Not all of them are known.
    if before.more > 0 {
        return None;
    }
    let before: Vec<Lines> = before
        .lines
        .iter()
        .map(|lines| moved(change, lines))
        .collect();
    let is_new = |lines: &&Lines| {
        let is_near = |old: &Lines| lines.start <= old.end + 1 && old.start <= lines.end + 1;
        !before.iter().any(is_near)
    };
    let lines: Vec<Lines> = found.lines.iter().filter(is_new).copied().collect();
    if lines.is_empty() || found.lines.len() + found.more <= before.len() {
        return None;
    }
    let shown = lines.iter().take(MAX_SHOWN).map(|lines| match lines {
        Lines { start, end } if start == end => start.to_string(),
        Lines { start, end } => format!("{start}-{end}"),
    });
    let shown = shown.collect::<Vec<_>>().join(", ");
    let is_one = matches!(lines.as_slice(), [one] if one.start == one.end);
    let more = match (lines.len() + found.more).saturating_sub(MAX_SHOWN) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    let mut message = format!(
        "has a new syntax error, noticed at line{} {shown}{more}",
        if is_one { "" } else { "s" }
    );
    if let Some(hint) = unbalanced(change) {
        message += &format!("; {hint}");
    }
    Some(of(lines, message))
}

/// Where lines of the old text are in the new one, with what replaced them.
fn moved(change: &Change, lines: &Lines) -> Lines {
    // From 0, and the end is not included.
    let (mut start, mut end) = (lines.start - 1, lines.end);
    let after = |line: usize, run: &Run| {
        line.saturating_add_signed(run.new.end as isize - run.old.end as isize)
    };
    let before = change.runs.iter().rfind(|run| run.old.end < lines.start);
    if let Some(run) = before {
        start = after(start, run);
        end = after(end, run);
    }
    for run in &change.runs {
        if run.old.end >= lines.start && run.old.start < lines.end {
            start = start.min(run.new.start);
            end = after(lines.end, run).max(run.new.end);
        }
    }
    Lines {
        start: start + 1,
        end: end.max(start + 1),
    }
}

/// Says if the changed lines open more than before, or close more.
fn unbalanced(change: &Change) -> Option<String> {
    let count = |text: &str, pick: fn(&Run) -> &Range<usize>, c: char| -> isize {
        let lines: Vec<&str> = text.split('\n').collect();
        let ranges = change.runs.iter().map(pick);
        let lines = ranges.flat_map(|range| lines.get(range.clone()).unwrap_or_default());
        lines.map(|line| line.matches(c).count() as isize).sum()
    };
    let hints = [('{', '}'), ('(', ')'), ('[', ']')]
        .into_iter()
        .filter_map(|(open, close)| {
            let more = |c: char| {
                count(&change.new_text, |run| &run.new, c)
                    - count(&change.old_text, |run| &run.old, c)
            };
            let too_few = more(open) - more(close);
            match too_few {
                0 => None,
                1.. => Some(format!("the change leaves {too_few} '{close}' too few")),
                _ => Some(format!("the change leaves {} '{close}' too many", -too_few)),
            }
        });
    let hints: Vec<String> = hints.collect();
    (!hints.is_empty()).then(|| hints.join(", "))
}
