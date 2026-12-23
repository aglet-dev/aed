//! Prints what was done, short enough for an agent.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ard::budget::clip_line;
use ard::syntax::{self, Symbol};
use serde::Serialize;

use crate::change::{Change, Run};
use crate::plan::{innermost, plural};
use crate::problem::{Code, Problem};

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
const KEEP_PATCHES: Duration = Duration::from_secs(7 * 24 * 60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Created,
    Modified,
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
}

#[derive(Debug, Serialize)]
struct ErrorData {
    code: Code,
    message: String,
}

/// The object that every command prints with `--json`.
#[derive(Debug, Serialize)]
struct Envelope<'a> {
    schema: u32,
    ok: bool,
    command: Option<&'a str>,
    data: Option<&'a Data>,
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

fn to_json(envelope: &Envelope) -> String {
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

/// `notes` holds what is to be said of each file after its counts.
pub fn body(changes: &[Change], notes: &[String], max_chars: usize) -> Body {
    let mut out = String::new();
    let mut left = max_chars;
    let mut is_cut = false;
    let mut is_full = false;
    for (index, (change, note)) in changes.iter().zip(notes).enumerate() {
        if index == MAX_FILES {
            let _ = writeln!(out, "... {}", plural(changes.len() - index, "more file"));
            is_cut = true;
            break;
        }
        let counts = if change.is_new {
            format!("new file, +{}", change.added())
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
            let is_short = push_run(&mut hunk, change, run);
            is_cut |= is_short;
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
struct Symbols {
    old: Vec<Symbol>,
    new: Vec<Symbol>,
}

impl Symbols {
    fn of(change: &Change) -> Self {
        let parse = |text: &str, is_needed: bool| {
            if !is_needed || change.is_new || text.len() > MAX_PARSED {
                return Vec::new();
            }
            let parsed = syntax::parse_text(Path::new(&change.shown), text);
            parsed.map_or(Vec::new(), |parsed| parsed.symbols)
        };
        let is_deletion = |run: &Run| run.new.is_empty();
        Self {
            old: parse(&change.old_text, change.runs.iter().any(is_deletion)),
            new: parse(
                &change.new_text,
                change.runs.iter().any(|run| !is_deletion(run)),
            ),
        }
    }

    /// `method Reader::open`, or nothing.
    fn label(&self, run: &Run) -> String {
        let symbol = if run.new.is_empty() {
            innermost(&self.old, run.old.start + 1)
        } else {
            innermost(&self.new, run.new.start + 1)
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

/// Writes the complete diff where only the user can read it.
pub fn save_patch(patch: &[u8]) -> io::Result<PathBuf> {
    let directory = private_directory()?;
    clean_up(&directory);
    let time = SystemTime::now().duration_since(UNIX_EPOCH);
    let time = time.map_or(0, |time| time.as_millis());
    let path = directory.join(format!("{time:x}-{:x}.diff", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&path)?.write_all(patch)?;
    Ok(path)
}

#[cfg(unix)]
fn private_directory() -> io::Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    // SAFETY: the call cannot fail.
    let user = unsafe { libc::getuid() };
    let path = std::env::temp_dir().join(format!("aed-{user}"));
    match fs::DirBuilder::new().mode(0o700).create(&path) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    // Someone else could have made it, to read what is written there.
    let found = fs::symlink_metadata(&path)?;
    if !found.is_dir() || found.uid() != user || found.mode() & 0o077 != 0 {
        return Err(io::Error::other(format!(
            "{} does not belong to this user alone",
            path.display()
        )));
    }
    Ok(path)
}

/// The directory for temporary files belongs to the user on Windows.
#[cfg(windows)]
fn private_directory() -> io::Result<PathBuf> {
    let path = std::env::temp_dir().join("aed");
    fs::create_dir_all(&path)?;
    Ok(path)
}

fn clean_up(directory: &Path) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let is_ours = path
            .extension()
            .is_some_and(|extension| extension == "diff");
        let age = entry.metadata().and_then(|metadata| metadata.modified());
        let age = age.ok().and_then(|time| time.elapsed().ok());
        if is_ours && age.is_some_and(|age| age > KEEP_PATCHES) {
            let _ = fs::remove_file(path);
        }
    }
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
