//! The edits of a command that failed, kept so that `aed retry` needs only what
//! has to be different.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::kept::{self, Kind};
use crate::problem::{Code, Problem};
use crate::script::{self, Corrections, Draft, Edit, Form, Target, Written};

/// Of the format that is kept.
const VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Batch {
    version: u32,
    /// Where the command ran, since the paths count from there.
    pub directory: PathBuf,
    pub files: Vec<String>,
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
    pub fn targets(&self) -> impl Iterator<Item = &str> {
        self.edits.iter().filter_map(|edit| match &edit.target {
            Target::Path(path) => Some(path.as_str()),
            _ => None,
        })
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
    let is_needed = !matches!(
        given.keyword.as_str(),
        "replace" | "regex" | "delete" | "before" | "after" | "block"
    );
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
    if has_text
        && given.part("with").is_none()
        && let Some(line) = stale_line(kept, &given)
    {
        return Err(format!(
            "the new text that you left out has the old line '{}' in it, which is not in your correction: give the new text again as well",
            ard::budget::clip_line(line.trim(), 100)
        ));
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

/// A line that was wrong in the old text, and that the new text repeats. It
/// would put the mistake into the file.
fn stale_line<'a>(kept: &'a Written, given: &Written) -> Option<&'a str> {
    let of = |written: &'a Written, line: &str| {
        let parts = ["", "to"].iter().filter_map(|name| written.part(name));
        parts.flatten().any(|other| other == line)
    };
    let is_given = |line: &str| {
        let parts = ["", "to"].iter().filter_map(|name| given.part(name));
        parts.flatten().any(|other| other == line)
    };
    let mut new = kept.part("with")?.iter();
    new.find(|line| !line.trim().is_empty() && of(kept, line) && !is_given(line))
        .map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::{Op, parse, parse_corrections};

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
        let found = written("@@ edit 2\n@@ replace\nsame\nolder\n");
        assert_eq!(found.part("with"), Some(&new));
        assert_eq!(found.part("").unwrap(), &["same", "older"]);
        assert_eq!(found.argument, "in 5-9");
        assert_eq!(
            written("@@ edit 2\n@@ replace in *\nsame\nolder\n").argument,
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
