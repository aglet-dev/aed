---
name: aed-diff
description: Shows with aed diff what aed apply would change, as a diff, without writing anything. Use it before a change that is large or hard to judge, or when someone wants to see a change first.
---

# aed diff

```sh
aed diff src/a.rs <<'AED'
@@ replace
let limit = 200;
@@ with
let limit = 100;
AED
```

It takes the same input as `aed apply`, checks it in the same way and has the same exit
codes: see `aed skills apply`. Nothing is written, and nothing is kept for `aed retry` or
`aed undo`.

For most changes, `aed apply` itself is enough. It shows the changed lines as well, writes
nothing unless all edits fit, and can be taken back with `aed undo`.

## Arguments and options

{{options}}
