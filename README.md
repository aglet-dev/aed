# aed

Agent Edit: a command-line tool that lets AI agents edit files by exact text, several
places at once, all or nothing.

```console
$ aed apply src/limits.rs src/main.rs <<'AED'
@@ file src/limits.rs
@@ replace in Limits::admits
lines < self.lines
@@ with
lines <= self.lines
@@ file src/main.rs
@@ before
use std::io;
@@ insert
use limits::Limits;
AED
applied 2 edits in 2 files, +2 -1 (undo: k3f9m)
src/limits.rs | +1 -1
@@ method Limits::admits
  13 -         lines < self.lines
  13 +         lines <= self.lines
src/main.rs | +1 -0
   1 + use limits::Limits;
```

- **Text goes in as it is.** Nothing has to be escaped for the shell, for Python or for a
  regular expression.
- **It is checked before anything is written.** Each text has to be there exactly once, or
  as often as you say. If one edit does not fit, no file changes, and all problems are
  listed at once, each with what the file has there.
- **Code moves by name.** `@@ move parse_header to src/http.rs` takes a function or type with
  its comments to another place, without the code in the command.
- **A mistake costs little.** `aed retry` takes only the edit that did not fit, and
  `aed undo` takes a change back. A change that breaks the syntax gets a warning.
- **All files change, or none.** If writing fails, what was written is put back.
- **The rest of a file stays as it is**, byte by byte: line breaks, encoding, byte order
  mark, the end of the file, permissions, owner and access lists.

It is the counterpart of [ard](https://github.com/aglet-dev/ard), which reads code within
a character budget. [ash](https://github.com/aglet-dev/ash) runs builds and tests. Each works
without the other two.

**Status:** `aed` supports Linux and macOS, on x86_64 and ARM64. There is a package for
Windows as well. Input and output may still change before 1.0.

## Installing

Download the package for your system from the
[releases](https://github.com/aglet-dev/aed/releases). It holds one program that needs
nothing else.

| System | Package | Runs on |
| :-- | :-- | :-- |
| Linux, x86_64 | `x86_64-unknown-linux-musl.tar.gz` | Every distribution |
| Linux, ARM64 | `aarch64-unknown-linux-musl.tar.gz` | Every distribution |
| macOS, Apple silicon | `aarch64-apple-darwin.tar.gz` | macOS 11 or newer |
| macOS, Intel | `x86_64-apple-darwin.tar.gz` | macOS 10.12 or newer |
| Windows, x86_64 | `x86_64-pc-windows-msvc.zip` | |

For Linux, there are also `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu`. They
need glibc 2.34 or newer, as in Ubuntu 22.04, Debian 12 or RHEL 9, and have no advantage
otherwise.

All tests run on each of these systems before a release: on Ubuntu, Windows and macOS 15 or
newer. The Linux packages are also tried on Alpine, Debian 11 and AlmaLinux 9. The versions of
macOS in the table are those that the programs are built for. Those before 15 are not tested.

On Linux and macOS:

```sh
version=0.4.1
case "$(uname -sm)" in
  "Linux x86_64") target=x86_64-unknown-linux-musl ;;
  "Linux aarch64") target=aarch64-unknown-linux-musl ;;
  "Darwin arm64") target=aarch64-apple-darwin ;;
  "Darwin x86_64") target=x86_64-apple-darwin ;;
esac
url=https://github.com/aglet-dev/aed/releases/download/v$version
curl -fLO "$url/aed-$version-$target.tar.gz"
curl -fLO "$url/SHA256SUMS"
# On macOS: shasum -a 256 instead of sha256sum
grep "$target.tar.gz" SHA256SUMS | sha256sum -c -
tar -xzf "aed-$version-$target.tar.gz"
mkdir -p ~/.local/bin
mv "aed-$version-$target/aed" ~/.local/bin/
```

On Windows, compare the output of `Get-FileHash aed-0.4.1-x86_64-pc-windows-msvc.zip` with
the line in `SHA256SUMS`, unpack the file and move `aed.exe` to a directory on `PATH`.

`~/.local/bin` has to be on `PATH`. If `aed --version` is not found, add
`export PATH="$HOME/.local/bin:$PATH"` to the startup file of your shell.

**The programs are not signed or notarized.** macOS refuses to open one that a browser
downloaded, because it cannot check who made it. A file fetched with `curl` as above is not
marked that way and runs. If you used a browser, compare the checksum first, then remove the
mark with `xattr -d com.apple.quarantine ~/.local/bin/aed`. Windows may show a SmartScreen
warning for the same reason.

### From source

You need a current [Rust](https://rustup.rs), a C compiler, and git 2.42 or newer, because
the repository uses SHA-256:

```sh
git clone --recurse-submodules https://github.com/aglet-dev/aed
cd aed
cargo build --release --locked
mkdir -p ~/.local/bin
cp target/release/aed ~/.local/bin/
```

ard is a submodule in `vendor/ard`. If it is missing, run `git submodule update --init`.

## Use by agents

`aed --help` is written for agents, not for people. It prints an [Agent
Skill](https://agentskills.io/specification), that is a whole `SKILL.md`: how an edit looks,
which commands there are, and what the exit codes mean. `aed skills COMMAND` prints one for
each command, with all of its options: `aed skills apply` has all kinds of edits.

A few lines in the instructions of the agent, such as `CLAUDE.md` or `AGENTS.md`, make it use
`aed` from the start. Keep the example: in a trial, agents that were only told that there is
an `aed` mostly went on with Python and `sed`.

````text
Edit files with `aed`, not python or `sed -i`. No need to read the file first.

  aed apply a.rs b.rs <<'AED'
  @@ file a.rs
  @@ replace
  exact old text
  @@ with
  new text
  @@ move parse_header to b.rs after Reader::open
  @@ file b.rs
  @@ symbol Reader::close
  all of the new code of this function
  AED

Each edit must match exactly once. `@@ replace in Reader::open` looks only there,
and `@@ replace all` changes every match.
Nothing is written unless every edit matches. If it fails, do not send all of it
again: run the `aed retry` command that it prints, with only the correction.
To move a function or type, use `@@ move` instead of typing it again.
For another repository, name it once with `ash bind lib ../lib`, then use `@lib/src/a.rs`.
One short change: `aed replace 'old' 'new' file`. Run `aed skills apply` once for the
other edits, such as new files, and `aed --help` for the other commands.
````

Or save the skill where the agent looks for skills, so that it is only read when it is
needed. For Claude Code, that is:

```sh
mkdir -p ~/.claude/skills/aed
aed --help > ~/.claude/skills/aed/SKILL.md
```

This one leads to the others, so they do not have to be saved. Save it again after an update
of `aed`.

| Command | Prints |
| :-- | :-- |
| `aed --help`, `aed skills`, `aed help` | The skill of `aed` as a whole |
| `aed skills apply`, `aed apply --help`, `aed help apply` | All about one command |
| `aed skills apply --json` | The same, in the field `text` of `data` |

The files that can change are all in the first line of the command, for `retry` and `undo`
as well, so that whoever approves it sees them. In Claude Code, these rules also match commands with a heredoc of
many lines:

| Rule | Effect |
| :-- | :-- |
| `Bash(aed diff *)` | Allows previews, which change nothing |
| `Bash(aed apply *)`, `Bash(aed replace *)`, `Bash(aed retry *)`, `Bash(aed undo *)` | Allow or ask for changes |

**Rules that deny `Edit` for a file do not hold for `aed`**, nor for `python` or any other
program. If you protect files that way, add a `Bash` rule or a hook.

## Edits

A line that starts with `@@ ` and a known word is a directive. All lines up to the next
one are its text.

| Edit | Text that follows |
| :-- | :-- |
| `@@ replace` | Old text, `@@ with`, new text. Can be a part of a line |
| `@@ delete` | Text to delete. Whole lines go without leaving an empty one |
| `@@ before`, `@@ after` | Text to find, `@@ insert`, whole lines to put above or below it |
| `@@ symbol Reader::open` | All of the new code of a function or type, in place of the old one |
| `@@ move parse to src/b.rs after Url::open` | Nothing: the function or type goes to another place |
| `@@ block` | First lines, `@@ to`, last lines, `@@ with`, new text |
| `@@ regex` | [Pattern](https://docs.rs/regex/latest/regex/#syntax), `@@ with`, new text with `$1` or `${1}` for a group. `${name}` is plain text |
| `@@ lines 42-97` | Old text of these lines, `@@ with`, new text. The first lines, `@@ to` and the last ones are enough |
| `@@ append` | Lines for the end of the file |
| `@@ create` | Content of a new file |
| `@@ section ## Usage` | A new Markdown section with its heading, in place of the old one and those below it |
| `@@ json set PATH` | A JSON value for a key, new or not |
| `@@ json text PATH` | The same for a string, given without quotes and escapes |
| `@@ json add PATH` | A JSON value for the end of an array |
| `@@ json delete PATH` | Nothing |
| `@@ xcstrings LANGUAGE KEY` | A translation in a string catalog of Xcode |
| `@@ xml text PATH` | Text of an element or, with `/@name` at the end, an attribute |
| `@@ xml set PATH`, `@@ xml add PATH` | An element in place of the old one, or for the end of its content |
| `@@ xml delete PATH` | Nothing |

- `@@ file PATH` starts the edits of one file, and `@@ file *` those of all. With a single
  file on the command line, it is not needed.
- `replace`, `delete`, `before`, `after` and `regex` take a number of matches or `all`, and
  then `in 40-80` for some lines or `in Reader::open` for a function or type:
  `@@ replace all in Reader::open`. The languages are
  [those of ard](https://github.com/aglet-dev/ard#outlines-and-symbols).
- **All edits are matched against the file as it was.** Their order does not matter, line
  numbers stay valid, and no edit finds what another one wrote. Two that change the same
  text are an error.
- `@@ symbol` takes `Reader::open` and `Reader.open`. Give the code without the type around
  it. Comments, attributes and decorators above it stay, unless the new code has its own
  comments or its own attributes. It is moved to the indentation of the old one. If several
  have the name, give a line of it: `@@ symbol open@120`.
- Nothing after `@@ with` deletes the old text, and one empty line leaves an empty line.
- If a line of the text starts with `@@ ` itself, as in a diff, choose another mark:
  `aed apply notes.md --mark '%%'`, then `%% replace`, `%% with` and so on.
- **Quote the word after `<<`**, as in `<<'AED'`. Without the quotes, the shell replaces
  `$HOME`, `` `date` `` and `\\` before `aed` sees them.
- A JSON path is `/scripts/test`, with the index for an array. `/` in a key is `~1`, `~` is
  `~0`, as in [JSON Pointer](https://www.rfc-editor.org/rfc/rfc6901). Comments and trailing
  commas are fine. New values take the layout of the file.
- An XML path is `/resources/string[@name="title"]`, `item[2]`, or `*` for any element.
  Without the first `/`, it can start anywhere.

`aed replace 'old' 'new' FILE...` is short for one replacement, with `--count N`, `--all`
or `-E` for a regular expression. The texts can start with a dash. `aed diff` takes the input of `aed apply` and shows the
result without writing it.

| Option | Meaning |
| :-- | :-- |
| `--json` | One JSON object as output |
| `--root DIR` | The directory that all files have to be in, instead of the current one and those with a [name](#files-in-other-directories) |
| `--allow-generated` | Edit lock files and generated files |
| `--encoding NAME` | Encoding of files that are not UTF-8 or UTF-16, such as `gbk` |
| `--max-chars N` | Characters of changed lines to print, 2000 by default. Also `AED_MAX_CHARS` |

### Files in other directories

`aed` changes files in the current directory. For others, there are two ways:

```console
$ ash bind lib ../lib                                 # once
$ aed replace 'limit = 200' 'limit = 100' @lib/src/a.rs
applied 1 edit in 1 file, +1 -1 (undo: k3f9m)
@lib/src/a.rs | +1 -1 | @lib is /home/me/lib
  12 - let limit = 200;
  12 + let limit = 100;
$ aed replace 'limit = 200' 'limit = 100' ../api/src/a.rs --root ../api
applied 1 edit in 1 file, +1 -1 (undo: q9a7v)
../api/src/a.rs | +1 -1
  12 - let limit = 200;
  12 + let limit = 100;
to undo: aed undo q9a7v ../api/src/a.rs --root ../api
```

- **Names** come from [ash](https://github.com/aglet-dev/ash), or from
  [ard](https://github.com/aglet-dev/ard) 0.10.0 or newer (`ard bind`). They belong to one session.
  `aed` only asks for them, and only if a path starts with one. They work wherever a path does,
  also in `@@ file` and `@@ move`, and in `aed retry` and `aed undo`.
- **A name needs no `--root`.** Somebody has chosen the directory with `bind`, and `@lib` in the
  command says that it is meant. It allows this directory only, and only for files given with the
  name: `@lib/../x` is refused, and so are a link that leads out of it and `../lib/a.rs`.
  [Protected files](#protected-files) stay protected.
- **`--root` is a limit for names, too.** With it, files have to be in that directory, however
  they are given.
- **A name that is not known is an error,** and no new directory. So is one that `ash` and `ard`
  have for different directories, and one for a directory that is gone. If a name has moved to
  another directory since, `aed retry` and `aed undo` say so and change nothing.
- If there is something called `@lib` in the current directory, write `./@lib/a.rs` for it. As long as
  no directory has that name, `@types/a.ts` works without it.
- A rule such as `Bash(aed replace *)` allows changes in directories with a name, as it does with
  `--root`. The output says once which directory each name stands for.

### Moving code

```console
$ aed apply src/parser.rs src/url.rs <<'AED'
@@ move decode_percent to src/url.rs after encode_percent
AED
applied 1 edit in 2 files, +34 -34 (undo: q9a7v)
src/parser.rs | +0 -34
@@ function decode_percent
  37 - (34 lines moved to src/url.rs:21)
src/url.rs | +34 -0
@@ function decode_percent
  21 + /// Replaces `%41` by `A`.
...
edit 1: moved decode_percent from src/parser.rs lines 37-69 to src/url.rs lines 21-53
check: src/url.rs has no import for Cow; src/parser.rs has: use std::borrow::Cow;
check: src/parser.rs uses decode_percent at line 42, without an import
check: decode_percent is private in src/url.rs, and src/parser.rs uses it
```

`@@ move NAME`, and then one or both of these:

| Place | Meaning |
| :-- | :-- |
| `to PATH` | Another file, or the end of the same one. It can be a new file |
| `after OTHER`, `before OTHER` | Next to another function or type |
| `into TYPE` | At the end of a type, an `impl` block or a module |

- **The end of a file** is above what has to stay last: a module with tests, `if __name__ ==
  "__main__"`, `module.exports`, and the `#endif` of a header. A method goes to the end of the
  type of the same name there. If there is none, you have to say where it goes.
- **What goes along:** comments right above the code, attributes, decorators, and the
  signatures of an overloaded function in TypeScript. A type takes its `impl` blocks, its
  extensions and, in Go, its methods with it, if they are in the same file. With a line, as in
  `Reader@12`, it is only what holds that line.
- Indentation and empty lines are set as the new place has them. Strings of several lines stay
  as they are.
- **Edits of the code that is moved** go with it. Give them for the old file, as if nothing was
  moved: `@@ replace in decode_percent`, `fn decode`, `@@ with`, `pub fn decode`.
- Several that go to the same place stand there in the order of the edits.
- If the new place has something of that name already, nothing is moved, unless the same command
  takes that away or it is another overload.
- **Imports and calls are not changed.** What the two files may need is listed in lines that
  start with `check:`. They go by names alone, so they can be wrong, and nothing is said of
  other files. What the same command has put right is not listed.
- With `aed retry`, such an edit is given again as a whole. `aed undo` puts both files back.
- It works in the languages with functions by name. The code has to have its lines for itself.

### Indentation

Everything has to match exactly, with one exception. If whole lines are nowhere in the file,
but the same lines with another indentation are there once, that place is taken, and the new
text gets the indentation of the file. The output says so:

```console
$ aed apply src/limits.rs <<'AED'
@@ replace
if lines == 0 {
    return true;
}
@@ with
if lines < 2 {
    return true;
}
AED
applied 1 edit in 1 file, +1 -1 (undo: x7c2d)
src/limits.rs | +1 -1
@@ method Limits::admits
  13 -         if lines == 0 {
  13 +         if lines < 2 {
edit 1: only the indentation of the old text was different; the new text got that of the file
```

This does not happen if the lines are not nested in the same way, if the edit is about
nothing but the indentation, or if it is not clear where new lines would belong, as with a
mixture of tabs and spaces, other steps than in the file, or strings of several lines. It does not happen for `regex`, nor with a number or `all`.

A single line without its indentation is found as a part of that line, so nothing is moved. If
new lines then end up further left than it, there is a warning.

### Other formats

Agents know two other formats well, and `aed apply` reads both. Files still have to be named
on the command line, and the text has to be there exactly once, in whole lines.

- **SEARCH/REPLACE:** blocks of `<<<<<<< SEARCH`, `=======` and `>>>>>>> REPLACE`, with the path
  on a line above them or in `@@ file`. A block without old text makes a new file.
- **`apply_patch`:** input that starts with `*** Begin Patch`. A line after `@@` says where to
  look: in the function or type that starts there, or else below that line. Line numbers after
  `@@` are not used. `*** Delete File` and `*** Move to` are refused with the command to run
  instead, since whoever approves an edit does not expect a file to be gone.

In both, all edits are matched against the file as it was, too.

## When an edit does not fit

```console
$ aed apply src/limits.rs <<'AED'
@@ replace
    pub fn admits(&self, lines: usize) -> bool {
        lines < self.lines
@@ with
...
@@ replace
lines
@@ with
rows
AED
nothing written, exit 3
edit 1 (input line 1) replace: src/limits.rs: not found; closest: lines 12-13; first difference at line 13 col 16: the file has '=', the input has a space (text)
  12 |     pub fn admits(&self, lines: usize) -> bool {
  13 |         lines <= self.lines
edit 2 (input line 6) replace: src/limits.rs: expected 1 match, found 5: lines 4 (Limits), 9 (Limits::new), 12 (Limits::admits), 13 (Limits::admits); add lines around it, look only in a part with 'in NAME' or 'in 40-80', or change all with 'all'
both edits are kept; correct only edits 1 and 2, and leave out what is right already, such as '@@ with' and its text:
aed retry k3f9m src/limits.rs <<'AED'
@@ edit 1
@@ replace
...
@@ edit 2
@@ replace
...
AED
```

The nearest place is only a hint. `aed` never changes text that is merely similar.

### Corrections

`aed retry` makes all edits of the failed command, with the corrections that you give:

```sh
aed retry k3f9m src/limits.rs <<'AED'
@@ edit 1
@@ replace
    pub fn admits(&self, lines: usize) -> bool {
        lines <= self.lines
@@ edit 2
@@ replace all
AED
```

- An edit after `@@ edit 1` takes the place of edit 1. What it leaves out stays as it was:
  here the new text of both, and the old text of the second one. That holds for the place as
  well, such as `in Reader::open`; `in *` takes it away. `@@ with` alone gives another new text.
- Lines that you add around the old text, to make it the only one of its kind, stay in the file:
  they go around the new text as well. If a line could be lost for another reason, the new text
  has to be given again, and the message says so.
- If only one edit did not fit, `@@ edit` can be left out.
- `@@ drop 2` leaves out edit 2. `@@ edit 3` adds one if there was no edit 3.
- Without any input, as with `</dev/null`, all edits are tried again as they are, such as with
  one more file on the command line.
- **It is still all or nothing,** and everything is matched against the files as they are now.
  If it fails again, the id stays, and what you have corrected is kept.
- The id belongs to one command, so several agents in one directory do not get in each
  other's way.
- `aed diff` and `aed replace` keep nothing.

| Code | Meaning |
| :-- | :-- |
| 0 | Done, also if there was nothing to change |
| 1 | Text not found |
| 2 | Mistake in the input or the arguments, or a protected file |
| 3 | Another number of matches than expected |
| 4 | A file changed after it was read |
| 5 | Writing failed. All files are as before |
| 6 | Writing failed, and not all files could be put back. The output names each one and its backup |

If there are several problems, the code is that of the most serious one. Nothing was
written unless the code is 0 or 6.

## Taking a change back

Every change prints an id. `aed undo k3f9m src/limits.rs src/main.rs` puts the files back as
they were before it, byte by byte, and removes files that it made.

- If it needs an option as well, such as `--root`, the change ends with a line that has the whole
  command, after `to undo:`.
- All files of the change have to be named. If you leave some out, or do not know the id any
  more, the message has the whole command: try `aed undo src/main.rs`.
- **If a file was changed since, nothing is undone,** by whomever it was. If that was `aed`, the
  message has the command to take the later change back first.
- An undo has an id as well, so it can be taken back itself.
- Changes are kept for 7 days.

## Output

After a change, the file is checked for syntax errors, if it is in one of the languages of ard,
JSON or XML, and not over 1 MB. Those that were not there before get a warning:

```text
warning: src/limits.rs has a new syntax error, noticed at line 29; the change leaves 1 '}' too few
```

It is only a notice, and the exit code stays 0. The parser can notice an error far below its
cause, and may not know the newest syntax of a language. It is no compiler: wrong indentation
in Python, for example, is not noticed, and other kinds of files are not checked.


Of more than 8 changed lines in one place, the first 4 and the last 2 are printed. The
whole change is then in a file that the last line names. It is a patch that
`git apply -R` can undo, for you only, and is removed after 7 days.

With `--json`, success and failure both print one object on standard output. Its layout has
the number `schema`; within one number, fields are only added. The most useful ones are
`ok`, `data.files` with `path`, `status`, `outcome`, `added`, `removed` and `diff`,
`data.edits` with the lines of each match before and after, and for a move with `moved`, which
has the new place and what it may leave to do, and `data.problems` with
`edit`, `input_line`, `path`, `code`, `message`, the nearest place, and as `excerpt` what the
file has there. `data.undo` and `data.retry` are commands as lists of arguments, and
`data.syntax_errors` holds what a change has broken.

## Protected files

| File | Can it be allowed? |
| :-- | :-- |
| Anything outside of the current directory, also through a symbolic link | `--root DIR`, or a [name](#files-in-other-directories) for the directory |
| Anything in `.git` or `.jj` | No |
| `.env`, `.env.*`, `*.env`, `.envrc`, also with a `~` at the end, except examples such as `.env.example` | No |
| Lock files such as `Cargo.lock`, `package-lock.json`, `go.sum` or any `*.lock` | `--allow-generated` |
| Generated files | `--allow-generated` |

- A file counts as generated if `.gitattributes` marks it as `linguist-generated`, if one of
  its first five lines says so in the usual way, or if git ignores it and it is in a
  directory such as `build`, `dist`, `node_modules` or `target`.
- The paths are checked before the input and any file are read. Files with secrets are
  never opened, so nothing of them can get into a message or a patch. If one is involved, also
  if only an edit names it, the edits are not kept for `aed retry`.
- This keeps an agent from mistakes. It is no wall: an agent that can run `aed` can usually
  run other programs, too.

### What is kept

Three things are kept for 7 days in the directory for temporary files, where only you can read
them: edits that did not fit, the replaced parts of files for `aed undo`, and long diffs. If the
directory cannot be used, `aed` works all the same, with a warning.

## How files are written

1. Every file is locked, read and checked.
2. The new content goes to a hidden file next to it, with the same permissions, owner,
   access list and attributes. The old file gets a second name as a backup.
3. All files are compared with what was read. If one is different, nothing is written.
4. Each new file takes the place of the old one in a single step.
5. If a step fails, those before it are taken back.

- No file is ever half written, even if the program is killed. Only when it is killed during
  step 4 can some files be new and others old. The old ones are then in
  `.aed-…-NAME.bak`, and the next run names them.
- Several `aed` can edit one file at the same time. They wait for each other, up to 10
  seconds.
- **A file gets replaced, not changed in place.** If it has several names (hard links), only
  the one you give leads to the new content; `aed` warns about that. A symbolic link stays,
  and the file it points to is edited.
- If the owner, the access list or an attribute cannot be kept, nothing is written.

## Limits

- `aed` cannot compute new text, such as numbers that count up. Use a script for that.
- It does not change line breaks or the encoding of a file. In a file with both kinds of
  line breaks, new lines take that of the place where they go.
- UTF-8, and UTF-16 with a byte order mark, are recognized. Other encodings are guessed,
  which is enough for new text in ASCII. Any other new text needs `--encoding`, since a
  wrong guess would write garbage. Bytes that are not valid stay as they are.
- Binary files and files over 100 MB are refused, and `in NAME`, `@@ symbol` and `@@ move` work
  up to 10 MB.
- On Windows, Git Bash reads `\\` as `\` in a command that another program passes to it as
  an argument, before `aed` is started. If old text is not found for that reason, put the
  command in a file and run that.
- A line in new content that is a valid directive is taken for one. That only happens when
  you write about `aed` itself: use `--mark`.
- A change by a program that knows nothing of the lock is noticed up to step 3. One in the
  moment between that and step 4 is lost.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo test --release --locked --test performance -- --ignored --nocapture --test-threads=1
```

- `tests/random.rs` compares 10,000 random edits of each kind of file with a model that
  works another way. `AED_TEST_SEED=2` gives others, `AED_TEST_CASES` more of them.
- Some tests need `zsh`, `dash`, `setfacl` or `strace`, and are left out with a message
  where one is missing. With `AED_TEST_NEEDS_ALL=1`, as in CI on Linux, that is an error.
- `scripts/usage.py` counts how an agent changes files, from the sessions that Claude Code
  keeps: how often with `aed`, Python or `sed -i`, and how often `aed` worked at the first
  try. It prints numbers only.
