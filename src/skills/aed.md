---
name: aed
description: Edits files by exact text with the aed command, several places and files at once, all or nothing, and moves functions and types by name. Use it instead of python, sed -i, perl, patch or cat with a heredoc whenever you change, create or move code, JSON, XML, Markdown or other text files.
---

# aed

```sh
aed apply src/a.rs src/b.rs <<'AED'
@@ file src/a.rs
@@ replace
let limit = 200;
@@ with
let limit = config.max_lines;
@@ after
use std::io;
@@ insert
use crate::b::parse_header;
@@ move parse_header to src/b.rs after Reader::open
AED
```

You need not read a file first. Each old text has to be there exactly, and exactly once. If
any edit does not fit, no file is changed, and every problem is listed with what the file
has there.

`aed skills apply` prints all edits and rules, such as new files, whole functions by name,
several matches, regular expressions, and values in JSON and XML. Read it once before you
use `aed` for more than what stands here.

## Commands

```sh
aed replace 'old' 'new' src/a.rs     # one short text
aed diff src/a.rs <<'AED'            # what apply would do, without writing
aed retry ID src/a.rs <<'AED'        # after a failure: only the correction
aed undo ID src/a.rs src/b.rs        # take a change back
```

`aed skills COMMAND` prints everything about one of them.

## Files in another repository

```sh
aed replace 'old' 'new' @lib/src/a.rs    # after: ash bind lib ../lib
aed apply ../lib/src/a.rs --root .. <<'AED'
```

`@lib` is a directory that `ash bind` or `ard bind` has given a name. Files can be named like
that everywhere, also in `@@ file` and `@@ move`, and need no `--root`. If a change needs more
than its ID to be taken back, the last line has the command: `to undo: ...`.

## How to work with it

- Name every file on the command line. With only one, `@@ file` is not needed.
- Always quote the word: `<<'AED'`. Then nothing in the text needs escaping.
- Put all changes of one task into one command. All edits are matched against the files as
  they were, so their order does not matter.
- To move code, use `@@ move NAME`. Do not type the code again.
- If it fails, do not send all of it again. Run the `aed retry` command that it prints, with
  only what was wrong.
- Lines that start with `check:` tell what a move may leave to do, such as an import.
- A warning of a syntax error means that the change was made and has likely broken the file.

Exit codes: 0 done; 1 text not found; 2 mistake in the input or a protected file; 3 other
number of matches than expected; 4 file changed meanwhile; 5 writing failed, all restored;
6 writing failed, not all restored. Nothing was written unless it is 0 or 6.

## With the other two, if they are installed

- Read code and history with `ard`, change files with `aed`, build and test with `ash run`.
- Call `ard` and `aed` directly, not through `ash run`, and do not pipe a build or test into `ard`: `ash` keeps the exit code and the whole log.
- After a change, test in the same call: `aed apply FILE <<'AED' && ash run -- cargo test`.

## Options of every command

{{options}}
