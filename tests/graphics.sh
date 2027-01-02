#!/bin/bash
# Uses the graphics cards of this PC from Linux programs, in Git Bash on Windows: Direct3D on each card, OpenGL on each,
# and CUDA if NVIDIA made one. It needs 130 MB of a card's memory and shows nothing.
#   bash tests/graphics.sh FOLDER [PATH OF rattle-win.exe]
# FOLDER is where `rattle-win setup ubuntu` was run. This installs a C++ compiler in there.
here=$(cd "$(dirname "$0")" && pwd); loader=$(realpath "${2:-$here/../target/release/rattle-win.exe}")
cd "$1" || exit 1
export RATTLE_TOOLCHAIN="$(pwd -W)/toolchain" MSYS_NO_PATHCONV=1
linux() { "$loader" ubuntu "$@"; }
"$loader" setup graphics || exit 1
linux sh -c 'DEBIAN_FRONTEND=noninteractive; export DEBIAN_FRONTEND; apt-get update -qq && apt-get install -qq --no-install-recommends g++ directx-headers-dev libegl-dev libgl-dev libegl1 libgl1-mesa-dri' > graphics.txt 2>&1 || { cat graphics.txt; exit 1; }
mkdir -p ubuntu/tmp/graphics && cp "$here"/graphics/* ubuntu/tmp/graphics/ || exit 1
linux sh -ec 'cd /tmp/graphics
g++ -O2 -w -I/usr/include/wsl/stubs cards.cpp -o cards -L/usr/lib/wsl/lib -ld3d12 -ldxcore -lDirectX-Guids
gcc -O2 -w draws.c -o draws -lEGL -lGL; gcc -O2 -w -std=gnu17 cuda.c -o cuda; gcc -O2 late.c -o late' || exit 1

{
  linux timeout 100 /tmp/graphics/cards
  linux timeout 60 /tmp/graphics/late || echo "unloading Direct3D in a thread: wrong"
  # Mesa takes the first card whose name has this in it.
  linux timeout 100 /tmp/graphics/cards | sed -n 's/, opening it: fine$//p' | while read -r card; do
    linux env MESA_D3D12_DEFAULT_ADAPTER_NAME="$card" timeout 60 /tmp/graphics/draws "$card" 2> /dev/null < /dev/null || echo "OpenGL on $card: wrong"
  done
  linux env GALLIUM_DRIVER=llvmpipe timeout 60 /tmp/graphics/draws llvmpipe 2> /dev/null
  if linux /usr/lib/wsl/lib/nvidia-smi -L > /dev/null 2>&1; then linux timeout 60 /tmp/graphics/cuda; fi
} 2>&1 | grep -v "^Dropped Escape" | tee graphics.txt
fine=$(grep -c ": fine" graphics.txt); wrong=$(grep -c "wrong" graphics.txt)
echo "$fine fine, $wrong wrong"
[ "$wrong" = 0 ] && [ "$fine" -ge 8 ]
