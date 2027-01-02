#!/bin/bash
# Runs the programs of record.sh in Git Bash on Windows, which have to say the same as on Linux.
#   bash tests/compare.sh FOLDER [PATH OF rattle-win.exe]
here=$(cd "$(dirname "$0")" && pwd -W); folder=$(cd "$1" && pwd -W); loader=$(realpath "${2:-$here/../target/release/rattle-win.exe}")
wrong=0
node "$here/random_calls.mjs" compare "$folder/calls" "$loader" || wrong=1
for library in glibc musl; do
  echo "with $library:"
  node "$here/programs.mjs" compare "$folder/$library" "$loader" || wrong=1
done
# Programs in there start the system's own shell.
mkdir -p "$folder/tree/bin" && cp "$folder/busybox/busybox" "$folder/tree/bin/sh"
for library in glibc musl; do
  echo "with $library in a shared library:"
  export RATTLE_WIN_ROOT="$folder/tree"; mkdir -p "$folder/tree/home"
  for sources in c shared; do SOURCES=$sources node "$here/programs.mjs" compare "$folder/$library-shared" "$loader" || wrong=1; done
  # Links and permissions are kept in another way there.
  echo "inside of the Linux system:"
  SOURCES=shared WITHIN="$folder/tree/home" node "$here/programs.mjs" compare "$folder/$library-shared" "$loader" || wrong=1
  unset RATTLE_WIN_ROOT
done
cd "$(mktemp -d)"
"$loader" "$folder/busybox/busybox" sh "$here/busybox.sh" > "$folder/busybox/said-here.txt" 2> "$folder/busybox/errors.txt" < /dev/null
diff "$folder/busybox/said.txt" "$folder/busybox/said-here.txt" && echo "BusyBox: $(wc -l < "$folder/busybox/said.txt") lines the same" || { wrong=1; head -c 2000 "$folder/busybox/errors.txt"; }
exit $wrong
