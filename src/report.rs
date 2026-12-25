//! Prints what was done, short enough for an agent.

use std::fmt::Write as _;
use std::ops::Range;
use std::path::Path;

use ard::budget::clip_line;
use ard::syntax::{self as code, Symbol};
use serde::Serialize;

use crate::change::{Change, Run};
use crate::checks::MoveData;
use crate::plan::{innermost, plural};
use crate::problem::{Code, Excerpt, Problem};
use crate::syntax::SyntaxError;

/// Version of the JSON output. Within one version, fields are only added.
pub const SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_MAX_CHARS: usize = 2000;
/// Longer runs of added or removed lines are shown by their ends.
const MAX_RUN: usize = 8;
const RUN_HEAD: usize = 4;
const RUN_TAIL: usize = 2;
const MAX_LINE: usize = 300;
/// Files that get a line of their own.
const MAX_FILES: usize = 100;
/// Places of an edit that are listed in the JSON output.
pub const MAX_HITS: usize = 20;
/// Finding the function of a change takes too long in larger files.
const MAX_PARSED: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Created,
    Modified,
    /// By `aed undo`, if the change had made the file.
    Deleted,
    Unchanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Written,
    /// By `aed diff`.
    Planned,
    Untouched,
    Restored,
    RestoreFailed,
}

#[derive(Debug, Serialize)]
pub struct FileData {
    pub path: String,
    /// Where a symbolic link leads.
    pub resolved_path: Option<String>,
    pub status: Status,
    pub outcome: Outcome,
    pub added: usize,
    pub removed: usize,
    pub encoding: Option<String>,
    /// `lf`, `crlf` or `mixed`. `None` if no line has one.
    pub line_ending: Option<&'static str>,
    pub diff: Option<String>,
    pub diff_truncated: bool,
    /// The old file, if it could not be put back.
    pub backup: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct HitData {
    pub path: String,
    /// Lines in the old file.
    pub start: usize,
    pub end: usize,
    /// Lines in the new file. `None` if nothing is left there.
    pub new_start: Option<usize>,
    pub new_end: Option<usize>,
    /// The file that has these new lines, if a move took them to another one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_path: Option<String>,
    pub symbol: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct EditData {
    pub index: usize,
    pub input_line: Option<usize>,
    pub op: &'static str,
    pub expected: Option<usize>,
    /// The first ones.
    pub hits: Vec<HitData>,
    pub total_hits: usize,
    /// Only the indentation of the old text was different, and the new text got
    /// that of the file.
    pub indentation_adjusted: bool,
    /// For `move`: what it did, and what it may leave to do.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moved: Option<MoveData>,
}

#[derive(Debug, Default, Serialize)]
pub struct Data {
    pub added: usize,
    pub removed: usize,
    pub files: Vec<FileData>,
    pub edits: Vec<EditData>,
    pub problems: Vec<Problem>,
    pub warnings: Vec<String>,
    /// The complete diff, if some of it was left out.
    pub diff_file: Option<String>,
    /// Those that the change has brought.
    pub syntax_errors: Vec<SyntaxError>,
    /// The command that takes the change back.
    pub undo: Option<Vec<String>>,
    /// The command that takes corrections of the edits, which were kept. They
    /// go to its standard input.
    pub retry: Option<Vec<String>>,
}

#[derive(Debug, Serialize)]
struct ErrorData {
    code: Code,
    message: String,
}

/// The object that every command prints with `--json`.
#[derive(Debug, Serialize)]
struct Envelope<'a, T: Serialize> {
    schema: u32,
    ok: bool,
    command: Option<&'a str>,
    data: Option<&'a T>,
    truncated: bool,
    /// Always `null`: there is nothing to go on with.
    next: Option<Vec<String>>,
    error: Option<ErrorData>,
}

pub fn success_json(command: &str, data: &Data) -> String {
    to_json(&Envelope {
        schema: SCHEMA_VERSION,
        ok: true,
        command: Some(command),
        data: Some(data),
        truncated: data.files.iter().any(|file| file.diff_truncated),
        next: None,
        error: None,
    })
}

/// `main` is the problem that the exit code comes from.
pub fn failure_json(command: Option<&str>, data: Option<&Data>, main: &Problem) -> String {
    to_json(&Envelope {
        schema: SCHEMA_VERSION,
        ok: false,
        command,
        data,
        truncated: false,
        next: None,
        error: Some(ErrorData {
            code: main.code,
            message: main.to_string(),
        }),
    })
}

/// A result that has nothing to do with files.
pub fn other_json(command: &str, data: &impl Serialize) -> String {
    to_json(&Envelope {
        schema: SCHEMA_VERSION,
        ok: true,
        command: Some(command),
        data: Some(data),
        truncated: false,
        next: None,
        error: None,
    })
}

fn to_json(envelope: &Envelope<impl Serialize>) -> String {
    serde_json::to_string(envelope).expect("all of it is plain data")
}

/// Limits the diffs in the JSON output, all files together.
pub fn limit_diffs(files: &mut [FileData], max_chars: usize) -> bool {
    let mut left = max_chars;
    let mut is_cut = false;
    for file in files {
        let Some(diff) = &mut file.diff else { continue };
        let length = diff.chars().count();
        if length <= left {
            left -= length;
            continue;
        }
        let end = diff
            .char_indices()
            .nth(left)
            .map_or(diff.len(), |(at, _)| at);
        diff.truncate(diff[..end].rfind('\n').map_or(0, |at| at + 1));
        file.diff_truncated = true;
        is_cut = true;
        left = 0;
    }
    is_cut
}

/// The changed lines, up to a number of characters.
pub struct Body {
    pub text: String,
    /// Not all of the changes are there.
    pub is_cut: bool,
}

/// Lines of a file that a move took away or put there, counted from 0.
#[derive(Debug, Default)]
pub struct Moves {
    /// Old lines, and where they are now.
    pub gone: Vec<(Range<usize>, String)>,
    /// New lines that are the same as the old ones, apart from the indentation.
    pub same: Vec<Range<usize>>,
}

impl Moves {
    /// Where all of these old lines are now.
    fn goal(&self, old: &Range<usize>) -> Option<&str> {
        // The empty line that is gone can be that on the other side.
        let is_part = |line: usize| {
            let mut gone = self.gone.iter();
            gone.any(|(gone, _)| gone.start <= line + 1 && line <= gone.end)
        };
        let mut parts = self.gone.iter();
        let mut goals = parts
            .by_ref()
            .filter(|(gone, _)| gone.start < old.end && old.start < gone.end)
            .map(|(_, goal)| goal.as_str());
        let first = goals.next()?;
        let is_one = goals.all(|goal| goal == first);
        old.clone()
            .all(is_part)
            .then_some(if is_one { first } else { "" })
    }

    fn has_same(&self, new: &Range<usize>) -> bool {
        let mut same = self.same.iter();
        same.any(|same| same.start <= new.start + 1 && new.end <= same.end + 2)
    }
}

/// `notes` holds what is to be said of each file after its counts.
pub fn body(changes: &[Change], notes: &[String], moves: &[Moves], max_chars: usize) -> Body {
    let mut out = String::new();
    let mut left = max_chars;
    let mut is_cut = false;
    let mut is_full = false;
    let none = Moves::default();
    for (index, (change, note)) in changes.iter().zip(notes).enumerate() {
        let moves = moves.get(index).unwrap_or(&none);
        if index == MAX_FILES {
            let _ = writeln!(out, "... {}", plural(changes.len() - index, "more file"));
            is_cut = true;
            break;
        }
        let counts = if change.is_new {
            format!("new file, +{}", change.added())
        } else if change.is_deleted {
            format!("deleted, -{}", change.removed())
        } else if change.runs.is_empty() {
            "unchanged".to_owned()
        } else {
            format!("+{} -{}", change.added(), change.removed())
        };
        let _ = writeln!(out, "{} | {counts}{note}", change.shown);
        if is_full {
            is_cut |= !change.runs.is_empty();
            continue;
        }
        let symbols = Symbols::of(change);
        let mut label = String::new();
        for (index, run) in change.runs.iter().enumerate() {
            let mut hunk = String::new();
            let new_label = symbols.label(run);
            if new_label != label || index > 0 && label.is_empty() {
                label = new_label;
                let _ = writeln!(hunk, "{}", format!("@@ {label}").trim_end());
            }
            let goal = moves.goal(&run.old).filter(|_| run.new.is_empty());
            if let Some(goal) = goal {
                let count = plural(run.old.len(), "line");
                let line = run.old.start + 1;
                let _ = writeln!(hunk, "{line:>4} - ({count} moved{goal})");
            } else {
                let is_short = push_run(&mut hunk, change, run);
                is_cut |= is_short && !(run.old.is_empty() && moves.has_same(&run.new));
            }
            let length = hunk.chars().count();
            if length > left {
                let more = change.runs.len() - index;
                let _ = writeln!(out, "... {}", plural(more, "more change"));
                is_cut = true;
                is_full = true;
                break;
            }
            left -= length;
            out += &hunk;
        }
    }
    Body { text: out, is_cut }
}

/// The functions and types of a file before and after.
struct Symbols<'a> {
    old: Vec<Symbol>,
    new: &'a [Symbol],
}

impl<'a> Symbols<'a> {
    fn of(change: &'a Change) -> Self {
        let is_small = change.old_text.len().max(change.new_text.len()) <= MAX_PARSED;
        let is_needed = is_small && !change.is_new && !change.is_deleted;
        let is_deletion = |run: &Run| run.new.is_empty();
        let old = if is_needed && change.runs.iter().any(is_deletion) {
            code::parse_text(Path::new(&change.shown), &change.old_text).ok()
        } else {
            None
        };
        let new = if is_needed && change.runs.iter().any(|run| !is_deletion(run)) {
            change.new_parsed()
        } else {
            None
        };
        Self {
            old: old.map_or(Vec::new(), |parsed| parsed.symbols),
            new: new.map_or(&[], |parsed| &parsed.symbols),
        }
    }

    /// `method Reader::open`, or nothing.
    fn label(&self, run: &Run) -> String {
        let symbol = if run.new.is_empty() {
            innermost(&self.old, run.old.start + 1)
        } else {
            innermost(self.new, run.new.start + 1)
        };
        symbol.map_or(String::new(), |symbol| {
            format!("{} {}", symbol.kind.name(), clip_line(&symbol.name, 200))
        })
    }
}

/// Adds the lines of one run. Returns whether some were left out.
fn push_run(out: &mut String, change: &Change, run: &Run) -> bool {
    let old: Vec<&str> = slice(&change.old_text, &run.old);
    let new: Vec<&str> = slice(&change.new_text, &run.new);
    let mut is_cut = false;
    for (mark, lines, other, start) in [
        ('-', &old, &new, run.old.start),
        ('+', &new, &old, run.new.start),
    ] {
        let is_long = lines.len() > MAX_RUN;
        for (index, line) in lines.iter().enumerate() {
            if is_long && index == RUN_HEAD {
                let more = lines.len() - RUN_HEAD - RUN_TAIL;
                let _ = writeln!(out, "     {mark} ... {}", plural(more, "more line"));
                is_cut = true;
            }
            if is_long && index >= RUN_HEAD && index < lines.len() - RUN_TAIL {
                continue;
            }
            let (shown, is_short) = window(line, other.get(index).copied());
            is_cut |= is_short;
            let _ = writeln!(out, "{:>4} {mark} {shown}", start + index + 1);
        }
    }
    is_cut
}

fn slice<'a>(text: &'a str, lines: &std::ops::Range<usize>) -> Vec<&'a str> {
    let all = text.split('\n').skip(lines.start);
    all.take(lines.len()).collect()
}

/// Lines of a file for a problem. Of many, only those around `line` are shown.
pub fn excerpt(lines: &[&str], (start, end): (usize, usize), line: usize) -> Excerpt {
    const MAX_LINES: usize = 30;
    const BEFORE: usize = 5;
    let is_long = end + 1 - start > MAX_LINES;
    let from = if is_long {
        line.saturating_sub(BEFORE)
            .clamp(start, end + 1 - MAX_LINES)
    } else {
        start
    };
    let to = if is_long { from + MAX_LINES - 1 } else { end };
    let mut truncated = is_long;
    let shown = lines[from - 1..to].iter().map(|line| {
        truncated |= line.chars().count() > MAX_LINE;
        clip_line(line, MAX_LINE).to_string()
    });
    Excerpt {
        start: from,
        end: to,
        text: shown.collect::<Vec<_>>().join("\n"),
        truncated,
    }
}

/// Leaves out what would be too much, all problems together.
pub fn limit_excerpts(problems: &mut [Problem], max_chars: usize) {
    let mut left = max_chars;
    let mut shown: Vec<(Option<String>, usize, usize)> = Vec::new();
    for problem in problems {
        let Some(excerpt) = &problem.excerpt else {
            continue;
        };
        let place = (problem.path.clone(), excerpt.start, excerpt.end);
        let length = excerpt.text.chars().count();
        if length > left || shown.contains(&place) {
            problem.excerpt = None;
            continue;
        }
        left -= length;
        shown.push(place);
    }
}

/// A line, or the part of a long one around the first difference.
fn window(line: &str, other: Option<&str>) -> (String, bool) {
    let total = line.chars().count();
    if total <= MAX_LINE {
        return (line.to_owned(), false);
    }
    let same = other.map_or(0, |other| {
        let pairs = line.chars().zip(other.chars());
        pairs.take_while(|(a, b)| a == b).count()
    });
    let start = match same {
        same if same < MAX_LINE * 3 / 4 => 0,
        same => (same - MAX_LINE / 4).min(total - MAX_LINE),
    };
    let from = line.char_indices().nth(start).map_or(0, |(at, _)| at);
    let shown = clip_line(&line[from..], MAX_LINE);
    let before = match start {
        0 => String::new(),
        start => format!("[truncated {start} chars] ..."),
    };
    (format!("{before}{shown}"), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines_show_the_difference() {
        let line = format!("{}X{}", "a".repeat(1000), "b".repeat(1000));
        let other = format!("{}Y{}", "a".repeat(1000), "b".repeat(1000));
        let (shown, is_cut) = window(&line, Some(&other));
        assert!(is_cut && shown.contains("aX") && shown.contains("[truncated 925 chars] ..."));
        assert_eq!(window("short", None), ("short".to_owned(), false));
        let (shown, _) = window(&line, None);
        assert!(shown.starts_with("aaa") && shown.ends_with("... [truncated 1701 chars]"));
    }
}
