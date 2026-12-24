//! Compares two texts line by line.

use std::hash::Hash;
use std::ops::Range;
use std::time::{Duration, Instant};

use similar::{Algorithm, DiffOp, capture_diff_slices_deadline};

/// After this time, the rest counts as replaced. The result is right all the
/// same, only longer.
const MAX_TIME: Duration = Duration::from_millis(200);

/// Bytes that differ. One of the ranges can be empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

/// Splits after every line break.
fn split(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// The changes between two texts, in whole lines.
pub fn changes(old: &str, new: &str) -> Vec<Change> {
    if old == new {
        return Vec::new();
    }
    let whole = Change {
        old: 0..old.len(),
        new: 0..new.len(),
    };
    if old.is_empty() || new.is_empty() {
        return vec![whole];
    }
    let (old_lines, new_lines) = (split(old), split(new));
    let offsets = |lines: &[&str]| -> Vec<usize> {
        let ends = lines.iter().scan(0, |at, line| {
            *at += line.len();
            Some(*at)
        });
        std::iter::once(0).chain(ends).collect()
    };
    let (old_at, new_at) = (offsets(&old_lines), offsets(&new_lines));
    ranges(&old_lines, &new_lines)
        .into_iter()
        .map(|(old, new)| Change {
            old: old_at[old.start]..old_at[old.end],
            new: new_at[new.start]..new_at[new.end],
        })
        .collect()
}

/// The runs of lines that differ, by index.
pub fn ranges<T: Hash + Ord>(old: &[T], new: &[T]) -> Vec<(Range<usize>, Range<usize>)> {
    let deadline = Some(Instant::now() + MAX_TIME);
    let ops = capture_diff_slices_deadline(Algorithm::Myers, old, new, deadline);
    let mut out: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    // The positions in `ops` can be wrong for the side of an operation that is
    // empty, but the lengths are right.
    let (mut old_at, mut new_at) = (0, 0);
    for op in ops {
        let old = old_at..old_at + op.old_range().len();
        let new = new_at..new_at + op.new_range().len();
        (old_at, new_at) = (old.end, new.end);
        if matches!(op, DiffOp::Equal { .. }) {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.0.end == old.start && last.1.end == new.start => {
                last.0.end = old.end;
                last.1.end = new.end;
            }
            _ => out.push((old, new)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lines_that_differ_count() {
        let old = "a\nb\nc\nd\n";
        let new = "a\nB\nc\nd\ne\n";
        let found: Vec<_> = changes(old, new)
            .into_iter()
            .map(|change| (&old[change.old], &new[change.new]))
            .collect();
        assert_eq!(found, [("b\n", "B\n"), ("", "e\n")]);
        assert!(changes(old, old).is_empty());
        assert_eq!(changes("", "x").len(), 1);
    }
}
