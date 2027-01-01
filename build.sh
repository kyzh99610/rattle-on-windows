#!/bin/bash
# Builds rattle-win.exe for passing on. Run it in Git Bash.
#
# `cargo build --release` works as well, but then the program holds the names of your folders, and so does every
# program that it makes.
set -euo pipefail
cd "$(dirname "$0")"
here=$(pwd -W) cargo=$(cygpath -m "${CARGO_HOME:-$HOME/.cargo}") rust=$(rustc --print sysroot)
# Cargo and the compiler write some folders with \ and some with /.
flags=()
for folder in "$here=rattle-win" "$cargo/registry/src=crates" "$rust=rust"; do
  flags+=("--remap-path-prefix=$(cygpath -m "${folder%=*}")=${folder##*=}" "--remap-path-prefix=$(cygpath -w "${folder%=*}")=${folder##*=}")
done
CARGO_ENCODED_RUSTFLAGS=$(IFS=$'\x1f'; echo "${flags[*]}") cargo build --release
if grep -aq "$(basename "$(cygpath -m "$HOME")")[\\/]" target/release/rattle-win.exe; then
  echo "the name of your folder is still in the program" >&2
  exit 1
fi
ls -l target/release/rattle-win.exe
