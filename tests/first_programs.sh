#!/bin/bash
# Makes Rattle's own first programs in Git Bash on Windows. Each has to print what Rattle expects, and end that way.
#   bash tests/first_programs.sh FOLDER [OPTION]
# FOLDER is `rattle/tests/first_programs` of Rattle's source, and OPTION what goes to `rattle-win build`. LOADER is the
# path of rattle-win.exe, and AT_ONCE says how many are made at the same time.
here=$(cd "$(dirname "$0")" && pwd -W); export LOADER=$(realpath "${LOADER:-$here/../target/release/rattle-win.exe}")
[ -d "$1" ] || { echo "there is no folder $1"; exit 1; }
export FROM=$(cd "$1" && pwd) OPTION=$2 WORK=$(mktemp -d)

# Git on Windows leaves a link as a file that holds the other one's name.
real() { local name; name=$(head -c 300 "$1" | head -n 1); case $name in ../*) echo "$(dirname "$1")/$name";; *) echo "$1";; esac; }
one() {
  local from=$FROM/$1 to=$WORK/$1 wanted=0 code program
  mkdir -p "$to/src"; tr -d '\r' < "$(real "$from/src/main.rt")" > "$to/src/main.rt"
  grep -q 'status = PANICKED' "$from/BUILD.bazel" && wanted=132
  "$LOADER" build "$(cygpath -m "$to")" $OPTION > "$to/log.txt" 2>&1 || { echo "WRONG $1 can't be made: $(tail -n 3 "$to/log.txt")"; return; }
  program=$(tail -n 1 "$to/log.txt" | tr -d '\r')
  timeout 60 "$program" < /dev/null > "$to/said.txt" 2> "$to/errors.txt"; code=$?
  if [ $code = $wanted ] && diff --strip-trailing-cr "$(real "$from/expected.txt")" "$to/said.txt" > "$to/diff.txt"; then echo "right $1"; else
    echo "WRONG $1 ends with $code: $(head -n 3 "$to/errors.txt" "$to/diff.txt")"; fi
}
export -f real one

ls -d "$FROM"/*/ | xargs -n 1 basename | xargs -P "${AT_ONCE:-4}" -I{} bash -c 'one {}' > "$WORK/all.txt"
grep -v ^right "$WORK/all.txt"
right=$(grep -c ^right "$WORK/all.txt") all=$(ls -d "$FROM"/*/ | wc -l)
echo "$right of $all programs do what Rattle expects${OPTION:+ with $OPTION}"
[ "$all" -gt 0 ] && [ "$right" = "$all" ]
