#!/bin/sh
# Tries the program of an unpacked package: sh try-package.sh PACKAGE VERSION
# Needs nothing but a shell, so that it also runs on old and small systems.
set -eu
package=$(cd "$1" && pwd)
version=$2

test "$("$package/aed" --version | tr -d '\r')" = "aed $version"
test -s "$package/README.md"

# `cmp` is not everywhere.
is_now() {
  test "$(od -c a.txt)" = "$(printf "$1" | od -c)"
}

directory=$(mktemp -d)
cd "$directory"
printf 'one\r\ntwo' > a.txt
"$package/aed" apply a.txt > output <<'AED'
@@ replace
two
@@ with
$2
AED
cat output
grep -q '^applied 1 edit in 1 file' output
is_now 'one\r\n$2'

id=$(sed -n 's/.*(undo: \([a-z0-9]*\)).*/\1/p' output)
"$package/aed" undo "$id" a.txt
is_now 'one\r\ntwo'
