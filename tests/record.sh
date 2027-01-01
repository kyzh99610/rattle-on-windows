#!/bin/bash
# Runs all test programs on Linux and writes down what they say, so that compare.sh can compare that on Windows.
#   bash tests/record.sh FOLDER
# It needs g++, node, and of Debian or Ubuntu the packages musl-tools and busybox-static.
set -e
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1/calls" "$1/glibc" "$1/musl" "$1/busybox"; to=$(cd "$1" && pwd)

gcc -O1 -static-pie -fPIE -nostdlib -ffreestanding -fno-stack-protector -mno-red-zone -o "$to/calls/random_calls" "$here/random_calls.c"
node "$here/random_calls.mjs" record "$to/calls"

# The same programs with both C libraries, and at an address of their own choice and a fixed one.
for file in "$here"/c/*.c; do
  name=$(basename "$file" .c)
  gcc -O2 -w -static-pie -fPIE -o "$to/glibc/$name" "$file" -lm
  musl-gcc -O2 -w -static -Wl,--wrap=main -o "$to/musl/$name" "$file" "$here/../src/support.c"
done
node "$here/programs.mjs" record "$to/glibc"
node "$here/programs.mjs" record "$to/musl"

# And with shared libraries. Those go into a folder that looks like a small Linux system.
mkdir -p "$to/glibc-shared" "$to/musl-shared" "$to/tree/etc" "$to/tree/usr" "$to/tree/bin" "$to/tree/lib"
for file in "$here"/c/*.c "$here"/shared/*.c; do
  name=$(basename "$file" .c)
  kind=$([ "$name" = own ] && echo "-shared -fPIC" || echo)
  name=$([ "$name" = own ] && echo libown.so || echo "$name")
  gcc -O2 -w $kind -o "$to/glibc-shared/$name" "$file" -lm -ldl
  support=$([ "$name" = libown.so ] || echo "-Wl,--wrap=main $here/../src/support.c")
  musl-gcc -O2 -w $kind -o "$to/musl-shared/$name" "$file" $support
done
g++ -O2 -w -std=c++17 -o "$to/glibc-shared/throws" "$here/shared/throws.cpp"
ldd "$to"/glibc-shared/throws "$to"/glibc-shared/libraries | grep -o '/[^ ]*' | grep "\.so" | sort -u | while read -r library; do
  mkdir -p "$to/tree$(dirname "$library")"
  cp -L "$library" "$to/tree$library"
done
cp -L /lib/ld-musl-x86_64.so.1 "$to/tree/lib/"
for library in glibc musl; do for sources in c shared; do SOURCES=$sources node "$here/programs.mjs" record "$to/$library-shared"; done; done

# The one of Ubuntu, which is a static program.
cp "$(readlink -f "$(command -v busybox)")" "$to/busybox/busybox"
cd "$(mktemp -d)"
"$to/busybox/busybox" sh "$here/busybox.sh" > "$to/busybox/said.txt" 2> /dev/null < /dev/null || true
wc -l "$to/busybox/said.txt"
