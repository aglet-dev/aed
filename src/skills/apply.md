---
name: aed-apply
description: Makes any number of edits in one or more files with aed apply, given as exact text on standard input, all or nothing. It replaces, inserts, deletes and creates text, replaces or moves whole functions and types by name, and sets values in JSON, string catalogs and XML. Use it for every change of files that is more than one short text.
---

# aed apply

```sh
aed apply src/a.rs src/b.rs <<'AED'
@@ file src/a.rs
@@ replace in Reader::open
let limit = 200;
@@ with
let limit = config.max_lines;
@@ move parse_header to src/b.rs after Reader::close
@@ replace in parse_header
fn parse_header
@@ with
pub fn parse_header
@@ file src/b.rs
@@ before
use std::io;
@@ insert
use std::borrow::Cow;
AED
```

A line that starts with `@@ ` and one of these words is a directive. All lines up to the next
one are its text, exactly as they are, empty ones too: put no empty line between edits.

## Edits of text

- `@@ file PATH`: the file of the edits below; `*` is all of them. Not needed for one file.
  Write it as on the command line, such as `@lib/src/a.rs` for a directory with a name.
- `@@ replace`: old text, then `@@ with` and the new text. Text can start or end within a
  line. Nothing after `@@ with` deletes the old text.
- `@@ delete`: text to delete. Whole lines go without leaving an empty one.
- `@@ before`, `@@ after`: text to find, then `@@ insert` and whole lines to put there.
- `@@ block`: first lines, `@@ to`, last lines, `@@ with`, new text. Replaces all from the
  first lines to the next place where the last ones are, both included. Give whole lines.
- `@@ lines 42-97`: old text of these lines, or its first lines, `@@ to` and last lines;
  then `@@ with`.
- `@@ regex`: pattern, then `@@ with`. `$1` or `${1}` is a group. Syntax of the Rust regex
  crate; `^` and `$` match at every line.
- `@@ append`: lines for the end of the file.
- `@@ create`: content of a new file, which is named on the command line as well.
- `@@ section ## Usage`: a Markdown section with those below it. The new text follows, with
  its heading.

After `replace`, `regex`, `delete`, `before` and `after`, `in 40-80` or `in Reader::open`
looks only there. `5` before that is for exactly 5 matches, `all` for all of them:
`@@ replace all in Reader::open`.

## Functions and types by name

- `@@ symbol Reader::open`: all of the new code, without the old one and without the type
  around it. Comments and attributes above it stay, unless the new code has its own.
- `@@ move NAME to PATH`: to the end of that file, which can be a new one. Tests and the call
  of a main function stay below it.
- `@@ move NAME after OTHER`, or `before OTHER`: next to another function or type.
- `@@ move NAME into TYPE`: to the end of a type, an `impl` block or a module.
- `@@ move NAME to PATH after OTHER`: both.

Nothing follows `@@ move`. Comments, attributes and decorators go along, a type takes its
`impl` blocks with it, and indentation and empty lines are set for the new place. Imports are
not changed: lines that start with `check:` tell what is missing. Edits of the code that is
moved are given as if it stayed, for its old file.

If several have the name, give a line of it: `open@120`.

## Values in JSON, string catalogs and XML

The value follows on the next lines. Everything else stays as it is, comments included.

- `@@ json set /scripts/test`: JSON for a key, new or not. An index is for an array; `/` in a
  key is `~1`. `@@ json text PATH` takes a plain string, `@@ json add PATH` a value for the end
  of an array, `@@ json delete PATH` nothing.
- `@@ xcstrings ja Hello, %@`: translation of a key of a string catalog.
- `@@ xml text PATH`: plain text of an element. A path looks like
  `/resources/string[@name="title"]` or `item[2]`; `/@name` at its end is an attribute.
  `@@ xml set PATH` takes a whole element, `@@ xml add PATH` one for the end of that at PATH,
  `@@ xml delete PATH` nothing.

## Rules

- Text has to match exactly and exactly once. Only the indentation of whole lines can be
  another: then the new text gets that of the file.
- Every edit is matched against the file as it was. The order does not matter, line numbers
  stay valid, and no edit can change what another one wrote.
- If a line of your text starts with `@@ `, choose another mark for all directives:
  `aed apply notes.md --mark '%%' <<'AED'`, then `%% replace`, `%% with` and so on.
- Blocks of `<<<<<<< SEARCH` and patches of `*** Begin Patch` are read as well, but no file is
  deleted or moved.
- If it fails, see `aed skills retry`.

## Arguments and options

{{options}}
