# aed run: a prototype

`aed run FILE... <<'JS'` runs a short script that edits files. It is an experiment to find out
whether agents do better with it than with Python. It is in no release. `aed run --help` has all
functions.

```sh
aed run src/a.rs src/b.rs <<'JS'
const fn = file("src/a.rs").cut("parse_header")
file("src/b.rs").append("\n" + fn)
JS
```

## How it works

- The script is JavaScript in an embedded QuickJS (`rquickjs`). It works on copies in memory and
  sees the effect of its own earlier edits.
- When it ends without an error, the difference between the old and the new text of each file is
  written by the same code as for `aed apply`: under locks, all or nothing, with line breaks,
  encoding and permissions as they were. If a file is no longer as the script saw it, nothing is
  written and the exit code is 4.
- `replace`, `before` and `after` fail unless the text is there exactly once, or as often as the
  script says. A script can still get around that with `f.text = f.text.replace(...)`.
- The script has the functions of `src/js/prelude.js` and the language itself, nothing else: no
  file system, network, commands or modules. After 10 seconds or 512 MB it is stopped.

## Which files it can change

Whoever approves the command has to see what can change, but for a rename the agent does not know
the files beforehand. These ways were considered:

| Way | What is seen in the command | Problem |
| :-- | :-- | :-- |
| Name every file | Exactly the files | A search first, and long commands |
| `$(rg -l name)` | A command, not files | The approval says nothing, and rules cannot match it |
| Directories and quoted patterns | The outer limit | Not which files in it |
| A preview that has to be confirmed | Exactly the files | Always two commands |

The prototype takes directories and quoted patterns: `aed run src 'docs/**/*.md'`. A script can
touch nothing outside them, files that git ignores, secrets, lock files and binary files are left
out, and links are not followed. The output names every file that changed. For more certainty,
`--dry-run` shows the result first. New files can only be made at a path that was named or lies
inside a directory or pattern that was.

## What a finished feature would still need

- Undo, which comes with 0.2.0. This is based on 0.1.0.
- All problems at once. `aed apply` lists every edit that does not fit; a script stops at the
  first.
- Files that may be read but not changed, so that the command says so.
- Reading files only when the script asks for them. Now a directory is read as a whole.
- YAML beyond what configuration files use: anchors, tags, several documents and paths into
  `{...}` are refused. TOML arrays of tables work only one level deep.
- A decision on `f.before(anchor, text + "\n")`: the line break ends the last line and adds no
  empty one, which one agent did not expect.
- Tests on macOS and Windows, and builds for them with QuickJS.
