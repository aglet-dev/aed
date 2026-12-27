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

# Names of directories come from other programs, so this starts some. Nobody
# knows this one, also where `ash` is a shell.
if "$package/aed" replace two three @nowhere/a.txt 2> output; then exit 1; fi
cat output
grep -q "no directory has the name 'nowhere'" output

# Windows does not start a script like that.
case "$(uname -s)" in MINGW* | MSYS* | CYGWIN*) exit 0 ;; esac
mkdir bin lib
cp a.txt lib/
cat > bin/ash <<ASH
#!/bin/sh
case "\$1" in
  --version) echo 'ash 0.6.3' ;;
  status) echo '{"command":"status","data":{"slots":[{"name":"lib","dir":"$directory/lib"}]}}' ;;
esac
ASH
chmod +x bin/ash
PATH="$directory/bin:$PATH" "$package/aed" replace two three @lib/a.txt
cd lib
is_now 'one\r\nthree'
