#!/usr/bin/env bash
#
# Fetches angrylion-rdp-plus, a software renderer of the N64's RDP, into
# the per-user cache and builds `tools/n64_angrylion_harness.c` against it
# there. `tests/n64_rdp_angrylion.rs` runs the corpus's command lists
# through the result and compares what it draws with the executor's RDP.
# It is somebody else's work and is never committed here.
#
#   ~/.cache/reticle/angrylion-rdp-plus/<commit>/src.tar.gz    as fetched
#   ~/.cache/reticle/angrylion-rdp-plus/<commit>/angrylion-rdp-plus-<commit>/
#   ~/.cache/reticle/angrylion-rdp-plus/<commit>/alp-harness   the program
#
# It writes about 2 MiB there and nothing anywhere else. It installs
# nothing. It needs `curl`, `tar`, a C compiler (`cc`) and a C++ one
# (`c++`): the renderer's thread pool is C++, linked in though it is not
# used (the harness runs it on one thread).
#
# What it is, as a witness: a second reading of the RDP, made by other
# people and long held to agree with consoles, NOT a console. Where it and
# the model agree, two independent readings agree; that is all.
#
# Licence. Its source is under the MAME licence (the file `MAME
# License.txt` in the archive, read 2026-12-09): redistribution and use
# are permitted provided redistributions are not sold nor used in a
# commercial product or activity, and modified redistributions carry
# their source. Nothing of it is redistributed by this script or by the
# repository: it is downloaded by the user who runs this, built on that
# user's machine, and run there as a black box. Its implementation is not
# to be read for this project (docs/n64.md §8.3); the harness uses only
# its public header.
#
# The commit is fixed, and the archive's SHA-256 checked, so that what a
# test ran against cannot move.
#
# Usage: tools/n64_angrylion_fetch.sh
#   RETICLE_ANGRYLION, if set, names a built harness to use instead, and
#   nothing needs fetching.

set -euo pipefail

COMMIT=9c8b9ed3e7d7f00dff8bc872ccdd3fba1a3673fc   # ata4/angrylion-rdp-plus master
URL=https://github.com/ata4/angrylion-rdp-plus/archive/$COMMIT.tar.gz
SHA256=759090ed6139858b7349aefb576157a4dbacc3d480daf02bae148ad6938623c4

here=$(cd "$(dirname "$0")" && pwd)
dest=${XDG_CACHE_HOME:-$HOME/.cache}/reticle/angrylion-rdp-plus/$COMMIT
src=$dest/angrylion-rdp-plus-$COMMIT/src
harness=$dest/alp-harness

if [ -x "$harness" ] && [ "$harness" -nt "$here/n64_angrylion_harness.c" ]; then
    echo "already there: $harness"
    exit 0
fi

for tool in curl tar cc c++; do
    command -v "$tool" >/dev/null || { echo "$tool is needed" >&2; exit 1; }
done

mkdir -p "$dest"
if [ ! -f "$src/core/n64video.h" ]; then
    curl -fsSL --max-time 600 "$URL" -o "$dest/src.tar.gz.part"
    got=$(sha256sum "$dest/src.tar.gz.part" 2>/dev/null | cut -d' ' -f1 ||
        shasum -a 256 "$dest/src.tar.gz.part" | cut -d' ' -f1)
    [ "$got" = "$SHA256" ] || {
        echo "the archive's SHA-256 is $got, not $SHA256" >&2
        exit 1
    }
    mv "$dest/src.tar.gz.part" "$dest/src.tar.gz"
    tar -xzf "$dest/src.tar.gz" -C "$dest"
fi

build=$dest/build
rm -rf "$build"
mkdir -p "$build"
# The version header is generated from git by its own build; the template
# does as well, since nothing here prints the version.
cp "$src/core/version.h.in" "$build/version.h"
cc -O2 -c -I"$build" -I"$src" "$src/core/n64video.c" -o "$build/n64video.o"
c++ -O2 -std=c++14 -c -I"$src" "$src/core/parallel.cpp" -o "$build/parallel.o"
cc -O2 -std=c99 -c -I"$src" "$here/n64_angrylion_harness.c" -o "$build/harness.o"
c++ -O2 "$build/harness.o" "$build/n64video.o" "$build/parallel.o" -lpthread -o "$harness.part"
mv "$harness.part" "$harness"
echo "built $harness"
