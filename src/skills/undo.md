---
name: aed-undo
description: Takes back a change that aed apply, aed replace or aed retry has made, byte by byte, with aed undo and the ID that the change has printed. Use it when a change was wrong, instead of editing the files back or using git checkout, which would lose other work.
---

# aed undo

Every change prints an ID at the end of its first line, as in `(undo: k3f9m)`.

```sh
aed undo ID src/a.rs src/b.rs
```

- Name all files of the change. If one is missing, the message has the whole command.
- If it needs options as well, such as `--root`, the change ends with `to undo:` and the whole
  command.
- Files that the change has made are removed.
- If a file was changed since, nothing is undone. If that was `aed`, the message has the
  command that takes the later change back first.
- Without an ID that is known, the last changes of the files are listed:
  `aed undo src/a.rs`.
- An undo prints an ID as well, and can be taken back itself.
- Changes are kept for 7 days.

## Arguments and options

{{options}}
