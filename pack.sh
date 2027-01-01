#!/bin/bash
# Makes the toolchain that rattle-win uses, from a finished build of Rattle. Run it on Linux or in WSL.
#
#   pack.sh WORKSPACE TARGET TOOLCHAIN
#
# WORKSPACE is a Bazel workspace that uses Rattle as a module, like tests/outside in Rattle's repository, and TARGET is
# a verified program in it, such as //:program. TOOLCHAIN is the folder to write, about 3 GB.
# If you pass the folder on, also put in what Rattle's bootstrap/notices.sh writes: the licences of what the compiler holds.
set -euo pipefail
[ $# = 3 ] || { sed -n '2,8s/^# \{0,1\}//p' "$0"; exit 2; }
to=$(realpath -m "$3"); cd "$1"
bazel build "$2" $(for c in core os access global alloc heap std; do echo "@rattle//library/$c"; done)
cd "$(bazel info execution_root)"
built=bazel-out/k8-fastbuild/bin/external/rattle+
{
  echo $built/rattle
  for c in core os access global alloc heap std; do
    for e in contracts contracts.below contracts.layouts contracts.records rtb rtc rtg rti rts theorem; do
      file=$built/library/$c/$c.$e; [ ! -e $file ] || echo $file
    done
  done
  find -L $built/bazel/{,linux_}logic.hashes $built/bazel/checked_{,linux_}logic external/rattle+/{antt,logic} external/rattle++call_table+call_table/src \
    -type f \( -path '*/bazel/*' -o -name '*.antt' -o -name '*.nf' \) ! -path '*/tests/*' ! -path '*/examples/*' ! -path '*/antt/port/cubical/*' ! -path '*/antt/lib/reals-classical/*' \
    ! -path '*/antt/lib/solver/*' ! -path '*/logic/contracts/universes/*'
  echo external/rattle+/LICENSE; echo external/rattle+/NOTICE
  for file in plain.rt protocol.rt with_io.rt proofs/Lib.antt; do echo external/rattle+/bazel/harness/$file; done
} > /tmp/rattle-toolchain.txt
mkdir -p "$to"
tar -chf - -T /tmp/rattle-toolchain.txt | tar -xf - -C "$to"
(cd "$to"; find . -type f ! -name SHA256SUMS -printf '%P\0' | LC_ALL=C sort -z | xargs -0 -P 8 -n 200 sha256sum | LC_ALL=C sort -k2 > SHA256SUMS)
echo "$to has $(wc -l < "$to/SHA256SUMS") files"
