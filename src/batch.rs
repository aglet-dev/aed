//! The edits of a command that failed, kept so that `aed retry` needs only what
//! has to be different.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::kept::{self, Kind};
use crate::names;
use crate::problem::{Code, Problem};
use crate::script::{self, Body, Corrections, Draft, Edit, Form, Op, Target, Written};

/// Of the format that is kept.
const VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Batch {
    version: u32,
    /// Where the command ran, since the paths count from there.
    pub directory: PathBuf,
    pub files: Vec<String>,
    /// What the names in the paths stood for.
    #[serde(default)]
    names: BTreeMap<String, PathBuf>,
    edits: Vec<Kept>,
    /// Numbers of edits whose text could not be read.
    pub missing: Vec<usize>,
    /// Numbers of the edits that did not fit.
    pub failed: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Kept {
    index: usize,
    target: Target,
    written: Written,
}

fn list(numbers: &[usize]) -> String {
    let numbers: Vec<String> = numbers.iter().map(usize::to_string).collect();
    numbers.join(", ")
}

impl Batch {
    /// `files` are those of the command line.
    pub fn new(directory: PathBuf, files: Vec<String>, edits: &[Edit]) -> Self {
        let kept = edits.iter().map(|edit| Kept {
            index: edit.index,
            target: match (&edit.target, files.as_slice()) {
                // There can be more files the next time.
                (Target::Only, [file]) => Target::Path(file.clone()),
                (target, _) => target.clone(),
            },
            written: edit.written.clone(),
        });
        Self {
            version: VERSION,
            directory,
            edits: kept.collect(),
            names: names::in_paths(files.iter().map(Path::new)),
            files,
            missing: Vec::new(),
            failed: Vec::new(),
        }
    }

    pub fn load(id: &str) -> Result<Option<Self>, Problem> {
        let failed = |error: String| {
            Problem::new(Code::Io, format!("the kept edits cannot be read: {error}"))
        };
        let Some(content) =
            kept::load(Kind::Batch, id).map_err(|error| failed(error.to_string()))?
        else {
            return Ok(None);
        };
        let batch: Self =
            serde_json::from_slice(&content).map_err(|error| failed(error.to_string()))?;
        if batch.version != VERSION {
            return Err(failed("another version of aed has kept them".to_owned()));
        }
        Ok(Some(batch))
    }

    /// A name in these paths that stood for another directory when the edits were
    /// kept, with that one and the new one.
    pub fn other_name(&self, paths: &[PathBuf]) -> Option<(String, PathBuf, PathBuf)> {
        let now = names::in_paths(paths.iter().map(PathBuf::as_path));
        now.into_iter().find_map(|(name, now)| {
            let before = self.names.get(&name).filter(|before| **before != now)?;
            Some((name, before.clone(), now))
        })
    }

    /// Returns the id. An older one stays the same.
    pub fn save(&self, id: Option<&str>) -> std::io::Result<String> {
        let content = serde_json::to_vec(self).map_err(std::io::Error::other)?;
        match id {
            Some(id) => kept::update(Kind::Batch, id, &content).map(|()| id.to_owned()),
            None => kept::save(Kind::Batch, &content).map(|(id, _)| id),
        }
    }

    /// Numbers of all edits, those with mistakes included.
    pub fn count(&self) -> usize {
        self.edits.len() + self.missing.len()
    }

    /// The line that starts an edit, without the mark.
    pub fn directive(&self, number: usize) -> Option<String> {
        let written = &self.old(number)?.written;
        Some(
            format!("{} {}", written.keyword, written.argument)
                .trim_end()
                .to_owned(),
        )
    }

    /// Files that no edit needs, since aed does not do what is said of them.
    pub fn is_only_refused(&self, path: &str) -> bool {
        let mut has_refused = false;
        for edit in &self.edits {
            if edit.target == Target::Path(path.to_owned()) {
                if edit.written.keyword != "patch" {
                    return false;
                }
                has_refused = true;
            }
        }
        has_refused
    }

    pub fn keyword(&self, number: usize) -> Option<&str> {
        Some(self.old(number)?.written.keyword.as_str())
    }

    /// The paths that the edits name.
    pub fn targets(&self) -> Vec<String> {
        let mut paths = Vec::new();
        for edit in &self.edits {
            if let Target::Path(path) = &edit.target {
                paths.push(path.clone());
            }
            // The mark is only for messages.
            if let Ok(Op::Move { to: Some(to), .. }) = script::finish(&edit.written, "@@") {
                paths.push(to);
            }
        }
        paths
    }

    /// The edits with the corrections in them.
    pub fn corrected(
        &self,
        corrections: Corrections,
        mark: &str,
    ) -> Result<Vec<Edit>, Vec<Problem>> {
        let mut problems = Vec::new();
        let mut edits: Vec<(Kept, usize)> =
            self.edits.iter().map(|edit| (edit.clone(), 0)).collect();
        let mut missing = self.missing.clone();
        let is_known = |number: usize| self.missing.contains(&number) || self.old(number).is_some();
        for (line, number) in &corrections.dropped {
            if !is_known(*number) {
                let message = format!("there is no edit {number}");
                problems.push(Problem::usage(message).at_input(*line));
            }
            edits.retain(|(edit, _)| edit.index != *number);
            missing.retain(|other| other != number);
        }
        let waiting: Vec<usize> = self
            .failed
            .iter()
            .copied()
            .filter(|failed| {
                !corrections
                    .dropped
                    .iter()
                    .any(|(_, number)| number == failed)
            })
            .collect();
        let is_single = corrections.drafts.len() == 1;
        for draft in corrections.drafts {
            let number = match (draft.number, waiting.as_slice()) {
                (Some(number), _) => number,
                (None, [failed]) if is_single => *failed,
                (None, failed) => {
                    let failed = match failed {
                        [] => String::new(),
                        failed => format!("; those that did not fit: {}", list(failed)),
                    };
                    let message = format!(
                        "say which edit this one replaces, with a line such as '{mark} edit {}' above it{failed}",
                        waiting.first().unwrap_or(&1)
                    );
                    problems.push(Problem::usage(message).at_input(draft.line));
                    continue;
                }
            };
            let line = draft.line;
            match merged(self.old(number), draft) {
                Ok(edit) => {
                    missing.retain(|other| *other != number);
                    edits.retain(|(edit, _)| edit.index != number);
                    edits.push((
                        Kept {
                            index: number,
                            ..edit
                        },
                        line,
                    ));
                }
                Err(message) => {
                    problems.push(Problem::usage(message).at_input(line).of_edit(number));
                }
            }
        }
        for number in missing {
            let message = format!(
                "could not be read and is not corrected: give it again below '{mark} edit {number}', or leave it out with '{mark} drop {number}'"
            );
            problems.push(Problem::usage(message).of_edit(number));
        }
        edits.sort_by_key(|(edit, _)| edit.index);
        let mut finished = Vec::new();
        for (edit, line) in edits {
            match script::finish(&edit.written, mark) {
                Ok(op) => finished.push(Edit {
                    index: edit.index,
                    line,
                    target: edit.target,
                    op,
                    written: edit.written,
                }),
                Err(message) => {
                    let mut problem = Problem::usage(message).of_edit(edit.index);
                    problem.input_line = (line > 0).then_some(line);
                    problems.push(problem);
                }
            }
        }
        if problems.is_empty() && finished.is_empty() {
            problems.push(Problem::usage("no edit is left"));
        }
        if problems.is_empty() {
            Ok(finished)
        } else {
            Err(problems)
        }
    }

    fn old(&self, number: usize) -> Option<&Kept> {
        self.edits.iter().find(|edit| edit.index == number)
    }
}

/// These look for text, and can say how often it is there and where.
const TEXT_KEYWORDS: [&str; 5] = ["replace", "regex", "delete", "before", "after"];

/// The parts that a keyword can have, in order.
fn part_names(keyword: &str) -> &'static [&'static str] {
    match keyword {
        "replace" | "regex" => &["", "with"],
        "before" | "after" => &["", "insert"],
        "block" | "lines" => &["", "to", "with"],
        _ => &[""],
    }
}

/// A correction, with the parts that it leaves out as they were.
fn merged(old: Option<&Kept>, draft: Draft) -> Result<Kept, String> {
    let mut given = draft.written;
    let Some(old) = old else {
        if given.keyword.is_empty() {
            return Err("there is no edit with this number, so give a whole one".to_owned());
        }
        return Ok(Kept {
            index: 0,
            target: draft.target,
            written: given,
        });
    };
    if given.keyword.is_empty() {
        given.keyword.clone_from(&old.written.keyword);
        let names = part_names(&given.keyword);
        let mut parts = given.parts.iter();
        if let Some((other, _)) = parts.find(|(name, _)| !names.contains(&name.as_str())) {
            return Err(format!("'{}' has no part '{other}'", given.keyword));
        }
    }
    let target = match draft.target {
        Target::Only => old.target.clone(),
        target => target,
    };
    let kept = &old.written;
    let is_text = |keyword: &str| TEXT_KEYWORDS.contains(&keyword);
    // Another way to change the same text, which is still in the same place.
    let is_other_way = given.keyword != kept.keyword
        && is_text(&kept.keyword)
        && (is_text(&given.keyword) || given.keyword == "block");
    if is_other_way {
        return Ok(Kept {
            index: 0,
            target,
            written: changed_way(kept, given)?,
        });
    }
    let is_deletion = given.argument.trim_start().starts_with("delete ")
        && matches!(given.keyword.as_str(), "json" | "xml");
    if given.keyword != kept.keyword || is_deletion {
        return Ok(Kept {
            index: 0,
            target,
            written: given,
        });
    }
    let has_text = given.part("").is_some_and(|text| !text.is_empty());
    let has_argument = !given.argument.trim().is_empty();
    let is_needed = !is_text(&given.keyword) && given.keyword != "block";
    let mut parts = Vec::new();
    for name in part_names(&given.keyword) {
        let part = match *name {
            "" if !has_text => kept.part(""),
            // The text of these lines is given anew, as a whole.
            "to" if has_text && given.keyword == "lines" => given.part("to"),
            name => given.part(name).or_else(|| kept.part(name)),
        };
        parts.extend(part.map(|part| ((*name).to_owned(), part.clone())));
    }
    // New text that is left out was written for the old text as it was then.
    let new = ["with", "insert"].into_iter().find_map(|name| {
        let is_given = given.part(name).is_some();
        kept.part(name).filter(|_| !is_given).map(|new| (name, new))
    });
    if let Some((name, new)) = new
        && given.keyword != "regex"
    {
        let new = kept_text(kept, &given, new)?;
        parts.retain(|(other, _)| other != name);
        parts.push((name.to_owned(), new));
    }
    // A place, and whole lines, are part of what was meant. To forget them
    // would make the edit somewhere else.
    let (argument, has_place) = match is_needed {
        true if has_argument => (given.argument, false),
        true => (kept.argument.clone(), false),
        false => with_place(&kept.argument, &given.argument),
    };
    let form = Form {
        is_whole: kept.form.is_whole || given.form.is_whole,
        is_last: kept.form.is_last,
        headers: match (has_place, given.form.headers.is_empty()) {
            (true, _) => Vec::new(),
            (false, true) => kept.form.headers.clone(),
            (false, false) => given.form.headers,
        },
    };
    Ok(Kept {
        index: 0,
        target,
        written: Written {
            keyword: given.keyword,
            argument,
            parts,
            form,
        },
    })
}

/// The number of matches and the place, each as it was if it is not given. Also
/// says whether a place is given.
fn with_place(kept: &str, given: &str) -> (String, bool) {
    let split = |argument: &str| -> (String, Option<String>) {
        let argument = argument.trim();
        match argument.strip_prefix("in ") {
            Some(place) => (String::new(), Some(place.to_owned())),
            None => match argument.split_once(" in ") {
                Some((count, place)) => (count.to_owned(), Some(place.to_owned())),
                None => (argument.to_owned(), None),
            },
        }
    };
    let ((old_count, old_place), (count, place)) = (split(kept), split(given));
    let has_place = place.is_some();
    let count = if count.is_empty() { old_count } else { count };
    let place = place.or(old_place).map(|place| format!("in {place}"));
    let words = [count, place.unwrap_or_default()];
    (words.join(" ").trim().to_owned(), has_place)
}

/// The kept place, count and form for an edit with another keyword.
fn changed_way(kept: &Written, given: Written) -> Result<Written, String> {
    let is_block = given.keyword == "block";
    let old = match is_block {
        // The number of matches has no meaning there.
        true => kept
            .argument
            .find("in ")
            .map_or("", |at| &kept.argument[at..]),
        false => &kept.argument,
    };
    let (argument, has_place) = with_place(old, &given.argument);
    let has_headers = !has_place && !kept.form.headers.is_empty();
    if is_block && has_headers {
        return Err("say where the block is, as in 'block in NAME' or 'block in 40-80'".to_owned());
    }
    let form = Form {
        is_whole: kept.form.is_whole || given.form.is_whole,
        is_last: kept.form.is_last,
        headers: match has_headers {
            true => kept.form.headers.clone(),
            false => Vec::new(),
        },
    };
    Ok(Written {
        argument,
        form,
        ..given
    })
}

/// The kept new text as it has to be for the corrected old text. An error if
/// that is not clear, since a line could be lost without a word.
fn kept_text(kept: &Written, given: &Written, new: &Body) -> Result<Body, String> {
    let again = |why: String| format!("{why}: give the new text again as well");
    let clip = |line: &str| ard::budget::clip_line(line.trim(), 100).to_string();
    if matches!(kept.keyword.as_str(), "before" | "after") {
        let (Some(old), Some(now)) = (kept.part(""), given.part("")) else {
            return Ok(new.clone());
        };
        // The line that the new ones stand next to.
        let anchor = |text: &Body| -> Vec<String> {
            let mut lines = text.iter().filter(|line| !line.trim().is_empty());
            let line = match kept.keyword.as_str() {
                "before" => lines.next(),
                _ => lines.next_back(),
            };
            line.into_iter().cloned().collect()
        };
        return match anchor(now) {
            now if !now.is_empty() && is_moved(&anchor(old), &now, new) => {
                Err(again("the indentation is another now".to_owned()))
            }
            _ => Ok(new.clone()),
        };
    }
    if given.keyword == "lines" && kept.part("to").is_some() {
        let count = |written: &Written| script::count_lines(&written.argument);
        let is_same = given.argument.trim().is_empty() || count(kept) == count(given);
        if !is_same {
            return Err(again(
                "these are more or fewer lines than before".to_owned(),
            ));
        }
    }
    let mut new = new.clone();
    // The last lines of a block are in the text that is replaced, too.
    for (name, is_start) in [("", true), ("to", false)] {
        let (Some(old), Some(now)) = (kept.part(name), given.part(name)) else {
            continue;
        };
        if now.iter().all(String::is_empty) || old == now {
            continue;
        }
        let is_whole_text = given.keyword != "block" && kept.part("to").is_none();
        // Lines around the text, which make it the only one of its kind.
        let mut places = (0..=now.len().saturating_sub(old.len()))
            .filter(|at| !old.is_empty() && now.get(*at..at + old.len()) == Some(old));
        if let (Some(at), None) = (places.next(), places.next()) {
            if is_whole_text || is_start {
                new.splice(0..0, now[..at].iter().cloned());
            }
            if is_whole_text || !is_start {
                new.extend_from_slice(&now[at + old.len()..]);
            }
            continue;
        }
        let (old_text, now_text) = (old.join("\n"), now.join("\n"));
        if now_text.contains(&old_text) && !old_text.trim().is_empty() {
            return Err(again(
                "the old text goes on in the same line now".to_owned(),
            ));
        }
        let count = |text: &[String], line: &String| text.iter().filter(|one| *one == line).count();
        let stale = new
            .iter()
            .find(|line| !line.trim().is_empty() && count(old, line) > 0 && count(now, line) == 0);
        // With as many lines as before, each stands for the one it replaces.
        let lost = now.iter().filter(|_| old.len() != now.len()).find(|line| {
            count(now, line) > count(old, line) && count(&new, line) < count(now, line)
        });
        if let Some(line) = stale {
            return Err(again(format!(
                "the new text that you left out has the old line '{}' in it, which is not in your correction",
                clip(line)
            )));
        }
        if let Some(line) = lost {
            let what = match line.trim() {
                "" => "an empty line".to_owned(),
                _ => format!("the line '{}'", clip(line)),
            };
            return Err(again(format!(
                "your correction has {what} more, which the new text that you left out would delete"
            )));
        }
        if is_moved(old, now, &new) {
            return Err(again("the indentation is another now".to_owned()));
        }
    }
    Ok(new)
}

/// Whether the old text has another indentation now, and the new text does not
/// have it already.
fn is_moved(old: &[String], now: &[String], new: &[String]) -> bool {
    let indent = |line: &String| line[..line.len() - line.trim_start().len()].to_owned();
    let of = |lines: &[String]| -> Vec<String> {
        let lines = lines.iter().filter(|line| !line.trim().is_empty());
        lines.map(indent).collect()
    };
    let (old, now, new) = (of(old), of(now), of(new));
    let is_same = match old.len() == now.len() {
        true => old == now,
        false => old.first() == now.first(),
    };
    !is_same && !(new.first() == now.first() && new.iter().all(|one| now.contains(one)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::{parse, parse_corrections};

    /// Three edits, of which the second did not fit.
    fn batch() -> Batch {
        let input = "@@ file a\n@@ append\n1\n@@ file b\n@@ replace in 5-9\nsame\nold\n@@ with\nsame\nnew\n@@ delete\nx\n";
        let mut batch = Batch::new(PathBuf::new(), Vec::new(), &parse(input, "@@").edits);
        batch.failed = vec![2];
        batch
    }

    fn correct(input: &str) -> Result<Vec<Edit>, String> {
        let corrections = parse_corrections(input, "@@");
        let found = corrections.and_then(|corrections| batch().corrected(corrections, "@@"));
        found.map_err(|problems| problems[0].to_string())
    }

    fn written(input: &str) -> Written {
        let edits = correct(input).unwrap();
        assert_eq!(edits.len(), 3);
        assert_eq!(edits[1].target, Target::Path("b".to_owned()));
        edits[1].written.clone()
    }

    #[test]
    fn what_is_left_out_stays() {
        let new = ["same", "new"].map(str::to_owned).to_vec();
        // Another old text.
        let found = written("@@ edit 2\n@@ replace\nsame\nelder\n");
        assert_eq!(found.part("with"), Some(&new));
        assert_eq!(found.part("").unwrap(), &["same", "elder"]);
        assert_eq!(found.argument, "in 5-9");
        assert_eq!(
            written("@@ edit 2\n@@ replace in *\nsame\nelder\n").argument,
            "in *"
        );
        // Another place. The number can be left out for the only one that failed.
        let found = written("@@ replace all\n");
        assert_eq!(
            (found.argument.as_str(), found.part("with")),
            ("all in 5-9", Some(&new))
        );
        assert_eq!(found.part("").unwrap(), &["same", "old"]);
        // Another new text.
        let found = written("@@ edit 2\n@@ replace\n@@ with\n");
        assert_eq!(found.part("with"), Some(&Vec::new()));
        assert_eq!(found.argument, "in 5-9");
        let found = written("@@ edit 2\n@@ with\nx\n");
        assert_eq!(
            (found.keyword.as_str(), found.part("with").unwrap().len()),
            ("replace", 1)
        );
        // A patch.
        let found = "@@ edit 2\n*** Begin Patch\n*** Update File: b\n@@\n-q\n+r\n*** End Patch\n@@ drop 1\n";
        let edits = correct(found).unwrap();
        assert_eq!(edits.len(), 2);
        assert_eq!(edits[0].written.part("").unwrap(), &["q"]);
        // Another kind of edit.
        assert_eq!(written("@@ edit 2\n@@ append\nz\n").keyword, "append");
        // Nothing at all: the file can be another one now.
        assert_eq!(correct("").unwrap().len(), 3);
    }

    #[test]
    fn a_mistake_is_not_put_into_the_file() {
        let error = correct("@@ edit 2\n@@ replace\nSame\nold\n").unwrap_err();
        assert!(error.contains("has the old line 'same' in it"), "{error}");
        assert!(correct("@@ edit 2\n@@ replace\nSame\nold\n@@ with\nx\n").is_ok());
    }

    /// The new text and the argument after a correction of a single edit.
    fn kept_text_of(first: &str, correction: &str) -> Result<(String, String), String> {
        let mut batch = Batch::new(PathBuf::new(), Vec::new(), &parse(first, "@@").edits);
        batch.failed = vec![1];
        let corrections = parse_corrections(correction, "@@");
        let edits = corrections.and_then(|corrections| batch.corrected(corrections, "@@"));
        let written = edits.map_err(|problems| problems[0].to_string())?[0]
            .written
            .clone();
        let new = written.part("with").or(written.part("insert")).unwrap();
        Ok((new.join("\n"), written.argument))
    }

    #[test]
    fn lines_around_the_old_text_are_kept() {
        for (first, correction, new) in [
            // The advice for a text that is there more than once.
            (
                "@@ replace\nx\n@@ with\ny\n",
                "@@ replace\na\nx\nb\n",
                "a\ny\nb",
            ),
            ("@@ replace\nx\n@@ with\n", "@@ replace\na\nx\n", "a"),
            (
                "@@ block\nf {\n@@ to\n}\n@@ with\ng\n",
                "@@ block\n#[a]\nf {\n  b\n",
                "#[a]\ng",
            ),
            (
                "@@ block\nf {\n@@ to\n}\n@@ with\ng\n",
                "@@ edit 1\n@@ to\n  b\n}\nend\n",
                "g\nend",
            ),
            (
                "@@ lines 4\nx\n@@ with\ny\n",
                "@@ lines 3-4\na\nx\n",
                "a\ny",
            ),
            // The new text has the line that was missing.
            (
                "@@ replace\na\nc\n@@ with\na\nb\nd\n",
                "@@ replace\na\nb\nc\n",
                "a\nb\nd",
            ),
            // The new text has the right indentation already.
            (
                "@@ replace\nq(\n@@ with\n    b\n",
                "@@ replace\n    x(\n",
                "    b",
            ),
            (
                "@@ after\nq\n@@ insert\n    b\n",
                "@@ after\n    x\n",
                "    b",
            ),
        ] {
            let found = kept_text_of(first, correction).map(|(new, _)| new);
            assert_eq!(found.as_deref(), Ok(new), "{first} {correction}");
        }
    }

    #[test]
    fn the_new_text_is_asked_for_if_a_line_could_be_lost() {
        for (first, correction, message) in [
            (
                "@@ replace\na\nc\n@@ with\na\nd\n",
                "@@ replace\na\nb\nc\n",
                "the line 'b' more",
            ),
            (
                "@@ replace\na\nc\n@@ with\na\nd\n",
                "@@ replace\na\n\nc\n",
                "an empty line more",
            ),
            (
                "@@ replace\nf(1)\n@@ with\nf(2)\n",
                "@@ replace\nx = f(1)\n",
                "goes on in the same line",
            ),
            (
                "@@ replace\n  a\n    b\n@@ with\n  x\n    c\n",
                "@@ replace\n    a\n        b\n",
                "the indentation is another",
            ),
            (
                "@@ after\nq\n@@ insert\nb\n",
                "@@ after\n    x\n",
                "the indentation is another",
            ),
            (
                "@@ block\nf {\n@@ to\n  }}\n@@ with\nf {\n  }}\n",
                "@@ edit 1\n@@ to\n  }\n",
                "has the old line '}}'",
            ),
            (
                "@@ lines 4-9\nx\n@@ to\nz\n@@ with\ny\n",
                "@@ lines 3-9\nw\n",
                "more or fewer lines",
            ),
        ] {
            let error = kept_text_of(first, correction).unwrap_err();
            assert!(error.contains(message), "{first} {correction}: {error}");
            assert!(
                error.ends_with("give the new text again as well"),
                "{error}"
            );
        }
    }

    #[test]
    fn another_keyword_stays_in_the_place() {
        for (first, correction, argument) in [
            ("@@ delete in f\nx\n", "@@ replace\nx\n@@ with\ny\n", "in f"),
            (
                "@@ replace 2 in f\nx\n@@ with\ny\n",
                "@@ regex\nx+\n@@ with\ny\n",
                "2 in f",
            ),
            (
                "@@ replace all in f\nx\n@@ with\ny\n",
                "@@ block\nx\n@@ to\nz\n@@ with\ny\n",
                "in f",
            ),
            (
                "@@ replace in f\nx\n@@ with\ny\n",
                "@@ before in g\nx\n@@ insert\ny\n",
                "in g",
            ),
            (
                "@@ lines 4\nx\n@@ with\ny\n",
                "@@ replace\nx\n@@ with\ny\n",
                "",
            ),
        ] {
            let found = kept_text_of(first, correction).map(|(_, argument)| argument);
            assert_eq!(found.as_deref(), Ok(argument), "{first} {correction}");
        }
    }

    #[test]
    fn edits_are_dropped_and_added() {
        let indexes = |input: &str| -> Vec<usize> {
            let edits = correct(input).unwrap();
            edits.iter().map(|edit| edit.index).collect()
        };
        assert_eq!(indexes("@@ drop 2\n@@ drop 1\n"), [3]);
        assert_eq!(
            indexes("@@ drop 2\n@@ edit 4\n@@ file a\n@@ delete\ny\n"),
            [1, 3, 4]
        );
    }

    #[test]
    fn mistakes() {
        for (input, part) in [
            ("@@ edit 2\n", "has no edit below it"),
            ("@@ edit 2\n@@ insert\nx\n", "has no part 'insert'"),
            ("@@ edit x\n@@ append\n1\n", "needs the number"),
            ("@@ drop 9\n", "there is no edit 9"),
            ("@@ drop 1\n@@ drop 2\n@@ drop 3\n", "no edit is left"),
            ("@@ append\n1\n@@ append\n2\n", "say which edit"),
            (
                "@@ edit 2\n@@ append\n1\n@@ edit 2\n@@ append\n2\n",
                "given already",
            ),
            ("@@ edit 2\n@@ replace foo\n", "cannot read 'foo"),
        ] {
            let error = correct(input).unwrap_err();
            assert!(error.contains(part), "{input}: {error}");
        }
    }

    #[test]
    fn a_file_line_before_the_number_counts() {
        let edits = correct("@@ file c\n@@ edit 2\n@@ append\n1\n@@ edit 3\n@@ append\n1\n");
        let targets: Vec<Target> = edits.unwrap().into_iter().map(|edit| edit.target).collect();
        let path = |name: &str| Target::Path(name.to_owned());
        assert_eq!(targets, [path("a"), path("c"), path("b")]);
        let edits = correct("@@ edit 2\n<<<<<<< SEARCH\nq\n=======\nr\n>>>>>>> REPLACE\n");
        assert!(matches!(&edits.unwrap()[1].op, Op::Replace(search, _) if search.is_whole));
    }
}
