---
name: aed-retry
description: Corrects the edits of an aed apply that failed and makes all of them, with aed retry and only the edit that was wrong. Use it whenever aed apply has printed that the edits are kept, instead of sending all of them again.
---

# aed retry

When `aed apply` fails, nothing is written, and the edits are kept. It prints the command to
run, with an ID. Give only the edits that did not fit, and of them only what is different:

```sh
aed retry ID src/a.rs src/b.rs <<'AED'
@@ edit 2
@@ replace
the right old text
AED
```

- `@@ edit 2` and an edit below it take the place of edit 2. What you leave out stays: here
  the new text, and a place such as `in Reader::open`. `in *` takes that away.
- `@@ with` alone, below `@@ edit 2`, gives another new text.
- An edit of one line, such as `@@ move NAME after OTHER`, is given as a whole.
- Lines that you add around the old text, to make it the only one of its kind, stay in the
  file.
- `@@ drop 2` leaves edit 2 out. `@@ edit 3` adds one if there was no edit 3.
- If only one edit did not fit, `@@ edit` can be left out.
- Name all files, also those of the edits that were right.
- To run the same edits again, such as with one more file on the command line, give no input:
  `aed retry ID src/a.rs </dev/null`.

All edits are matched against the files as they are now, and still all or none are made. If
it fails again, the ID stays the same, and what you have corrected is kept.

## Arguments and options

{{options}}
