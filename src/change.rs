//! What has changed in a file, line by line, and the patch that says so.

use std::ops::Range;
use std::path::{Component, Path};

use crate::document::{Charset, Document, Patch, spliced};
use crate::lines;

/// Lines of context in a patch.
const CONTEXT: usize = 3;

/// The lines that differ, counted from 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

/// One file before and after.
#[derive(Debug)]
pub struct Change {
    pub shown: String,
    pub is_new: bool,
    /// As text, both with a line break at the end.
    pub old_text: String,
    pub new_text: String,
    pub new_bytes: Vec<u8>,
    pub runs: Vec<Run>,
    /// The last line has no line break.
    is_open_ended: bool,
    is_utf8: bool,
}

impl Change {
    pub fn new(
        shown: &str,
        document: Option<&Document>,
        patches: &[Patch],
        bytes: Vec<u8>,
    ) -> Self {
        let old_text = document.map_or("", Document::text);
        let new_text = spliced(old_text, patches);
        Self {
            shown: shown.to_owned(),
            is_new: document.is_none(),
            runs: runs(old_text, &new_text, patches),
            old_text: old_text.to_owned(),
            new_text,
            new_bytes: bytes,
            is_open_ended: document.is_some_and(Document::is_open_ended),
            is_utf8: document.is_none_or(|document| document.charset == Charset::Utf8),
        }
    }

    pub fn added(&self) -> usize {
        self.runs.iter().map(|run| run.new.len()).sum()
    }

    pub fn removed(&self) -> usize {
        self.runs.iter().map(|run| run.old.len()).sum()
    }

    pub fn is_changed(&self) -> bool {
        self.is_new || !self.runs.is_empty()
    }

    /// The change in the format of git. With `old_bytes`, lines are given as
    /// they are stored, so that `git apply` can use it.
    pub fn patch(&self, old_bytes: Option<&[u8]>) -> Vec<u8> {
        let mut out = Vec::new();
        let (a, b) = (
            header_path("a/", &self.shown),
            header_path("b/", &self.shown),
        );
        out.extend(format!("diff --git {a} {b}\n").bytes());
        if self.is_new {
            out.extend(b"new file mode 100644\n");
        }
        if self.runs.is_empty() {
            return out;
        }
        let from = if self.is_new { "/dev/null" } else { &a };
        out.extend(format!("--- {from}\n+++ {b}\n").bytes());
        let split =
            |bytes| -> Vec<&[u8]> { <[u8]>::split_inclusive(bytes, |b| *b == b'\n').collect() };
        // UTF-16 has no lines that a program for patches could read.
        let (old, new) = match old_bytes.filter(|_| self.is_utf8) {
            Some(old) => (split(old), split(&self.new_bytes)),
            None => (
                split(self.old_text.as_bytes()),
                split(self.new_text.as_bytes()),
            ),
        };
        let runs = self.stored_runs(old.len(), new.len());
        let mut index = 0;
        while index < runs.len() {
            // Runs that are close share their context.
            let mut end = index + 1;
            while end < runs.len() && runs[end].old.start - runs[end - 1].old.end <= 2 * CONTEXT {
                end += 1;
            }
            let group = &runs[index..end];
            index = end;
            let (first, last) = (&group[0], &group[group.len() - 1]);
            let before = first.old.start.min(CONTEXT);
            let after = (old.len() - last.old.end).min(CONTEXT);
            let old_range = first.old.start - before..last.old.end + after;
            let new_range = first.new.start - before..last.new.end + after;
            let range = |range: &Range<usize>| match range.len() {
                // An empty range is named by the line before it.
                0 => format!("{},0", range.start),
                1 => format!("{}", range.start + 1),
                count => format!("{},{count}", range.start + 1),
            };
            let header = format!("@@ -{} +{} @@\n", range(&old_range), range(&new_range));
            out.extend(header.bytes());
            let mut push = |mark: u8, line: &[u8], is_last: bool| {
                out.push(mark);
                out.extend(line);
                if !line.ends_with(b"\n") {
                    out.push(b'\n');
                }
                if is_last && self.is_open_ended {
                    out.extend(b"\\ No newline at end of file\n");
                }
            };
            let mut at = old_range.start;
            for run in group {
                for line in at..run.old.start {
                    push(b' ', old[line], line + 1 == old.len());
                }
                for line in run.old.clone() {
                    push(b'-', old[line], line + 1 == old.len());
                }
                for line in run.new.clone() {
                    push(b'+', new[line], line + 1 == new.len());
                }
                at = run.old.end;
            }
            for line in at..old_range.end {
                push(b' ', old[line], line + 1 == old.len());
            }
        }
        out
    }

    /// If lines are added after a last line without a line break, that line
    /// gets one, so it is changed as well. The same goes for removed lines.
    fn stored_runs(&self, old_count: usize, new_count: usize) -> Vec<Run> {
        let mut runs = self.runs.clone();
        if let Some(last) = runs.last_mut()
            && self.is_open_ended
            && (last.old.end, last.new.end) == (old_count, new_count)
            && (last.old.is_empty() || last.new.is_empty())
            && last.old.start > 0
            && last.new.start > 0
        {
            last.old.start -= 1;
            last.new.start -= 1;
        }
        runs
    }
}

/// `a/src/x.rs`, in quotes if git would write it so.
fn header_path(prefix: &str, shown: &str) -> String {
    let parts = Path::new(shown).components().filter_map(|part| match part {
        Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
        Component::ParentDir => Some("..".to_owned()),
        _ => None,
    });
    let path = format!("{prefix}{}", parts.collect::<Vec<_>>().join("/"));
    if !path.contains(['"', '\\', '\n', '\t', '\r']) {
        return path;
    }
    let mut quoted = String::from("\"");
    for c in path.chars() {
        match c {
            '\n' => quoted += "\\n",
            '\t' => quoted += "\\t",
            '\r' => quoted += "\\r",
            '"' | '\\' => quoted.extend(['\\', c]),
            c => quoted.push(c),
        }
    }
    quoted + "\""
}

/// Where each line starts, and the end of the text.
fn line_starts(text: &str) -> Vec<usize> {
    let ends = text.match_indices('\n').map(|(at, _)| at + 1);
    let mut starts: Vec<usize> = std::iter::once(0).chain(ends).collect();
    if starts.last() != Some(&text.len()) {
        starts.push(text.len());
    }
    starts
}

/// Compares only the lines around the patches.
fn runs(old: &str, new: &str, patches: &[Patch]) -> Vec<Run> {
    let (old_starts, new_starts) = (line_starts(old), line_starts(new));
    let line = |starts: &[usize], at: usize| starts.partition_point(|start| *start <= at) - 1;
    let mut regions: Vec<Run> = Vec::new();
    // How much longer the new text is so far.
    let mut shift = 0_isize;
    for patch in patches {
        let new_start = patch.start.strict_add_signed(shift);
        let new_end = new_start + patch.new.len();
        shift += patch.new.len() as isize - (patch.end - patch.start) as isize;
        let is_start = |starts: &[usize], at: usize| starts.binary_search(&at).is_ok();
        let ends_with_line = is_start(&old_starts, patch.end)
            && (patch.new.ends_with('\n')
                || (patch.new.is_empty() && is_start(&old_starts, patch.start)));
        let end = |starts: &[usize], at: usize| {
            let last = starts.len() - 1;
            (line(starts, at) + usize::from(!ends_with_line)).min(last)
        };
        let region = Run {
            old: line(&old_starts, patch.start)..end(&old_starts, patch.end),
            new: line(&new_starts, new_start)..end(&new_starts, new_end),
        };
        match regions.last_mut() {
            Some(last) if region.old.start <= last.old.end => {
                last.old.end = last.old.end.max(region.old.end);
                last.new.end = last.new.end.max(region.new.end);
            }
            _ => regions.push(region),
        }
    }
    let lines = |text: &'_ str, starts: &[usize], range: &Range<usize>| -> Vec<String> {
        let lines = range
            .clone()
            .map(|line| text[starts[line]..starts[line + 1]].to_owned());
        lines.collect()
    };
    let mut runs = Vec::new();
    for region in regions {
        let old_lines = lines(old, &old_starts, &region.old);
        let new_lines = lines(new, &new_starts, &region.new);
        let old_lines: Vec<&str> = old_lines.iter().map(String::as_str).collect();
        let new_lines: Vec<&str> = new_lines.iter().map(String::as_str).collect();
        for (old, new) in lines::ranges(&old_lines, &new_lines) {
            runs.push(Run {
                old: region.old.start + old.start..region.old.start + old.end,
                new: region.new.start + new.start..region.new.start + new.end,
            });
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(old: &str, patches: &[(usize, usize, &str)]) -> Change {
        let document = Document::new(old.as_bytes().to_vec(), None).unwrap();
        let patches: Vec<Patch> = patches
            .iter()
            .map(|(start, end, new)| Patch {
                start: *start,
                end: *end,
                new: (*new).to_owned(),
                edit: 1,
            })
            .collect();
        let bytes = document.apply(&patches).unwrap();
        Change::new("f", Some(&document), &patches, bytes)
    }

    #[test]
    fn runs_hold_the_lines_that_differ() {
        for (old, patches, expected) in [
            ("a\nb\nc\n", vec![(2, 3, "B")], vec![(1..2, 1..2)]),
            // Whole lines, removed and inserted.
            ("a\nb\nc\n", vec![(2, 4, "")], vec![(1..2, 1..1)]),
            ("a\nb\nc\n", vec![(2, 2, "x\n")], vec![(1..1, 1..2)]),
            ("a\nb\nc\n", vec![(6, 6, "x\n")], vec![(3..3, 3..4)]),
            // Two lines become one.
            ("a\nb\nc\n", vec![(1, 2, "")], vec![(0..2, 0..1)]),
            // The same line twice.
            (
                "a b\nc\n",
                vec![(0, 1, "x"), (2, 3, "y")],
                vec![(0..1, 0..1)],
            ),
            (
                "a\nb\nc\nd\n",
                vec![(0, 7, "a\nB\nc\nD")],
                vec![(1..2, 1..2), (3..4, 3..4)],
            ),
            ("a", vec![(2, 2, "b\n")], vec![(1..1, 1..2)]),
            ("a\n", vec![(0, 1, "a")], vec![]),
        ] {
            let runs = change(old, &patches).runs;
            let runs: Vec<_> = runs.into_iter().map(|run| (run.old, run.new)).collect();
            assert_eq!(runs, expected, "{old:?} {patches:?}");
        }
    }

    #[test]
    fn the_patch_has_context_and_the_missing_line_break() {
        let old = "1\n2\n3\n4\n5\n6";
        let change = change(old, &[(8, 9, "five")]);
        let patch = String::from_utf8(change.patch(Some(old.as_bytes()))).unwrap();
        assert_eq!(
            patch,
            "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -2,5 +2,5 @@\n 2\n 3\n 4\n-5\n+five\n 6\n\\ No newline at end of file\n"
        );
    }
}
