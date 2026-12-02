#!/usr/bin/env bash
#
# Fetches gilyon's SNES test ROMs into the per-user cache, where
# tests/snes_oracle.rs looks for them. They are somebody else's work and
# are never committed here.
#
#   ~/.cache/reticle/snes-tests/<tag>/
#       cputest/   spctest/      the release: the ROMs and their tests.txt
#       src/                     the sources at the tag, for reading
#
# What it is. https://github.com/gilyon/snes-tests: test ROMs for the
# 65C816 (`cputest`) and for the SPC700 (`spctest`), each a `.sfc` that
# runs on a Super Nintendo and prints its verdict on the screen. The
# release ships the ROMs assembled, so nothing here needs ca65 or
# spcasm.
#
# Licence. MIT: the repository's LICENSE says "MIT License" and
# "Copyright (c) 2023 gilyon" (read on 2026-12-02). The release archive
# is checked against the SHA-256 GitHub reports for it, so that what a
# test ran against cannot move.
#
# Usage: tools/snes_tests_fetch.sh
#   RETICLE_SNES_TESTS, if set, names an unpacked copy instead and
#   nothing needs fetching.

set -euo pipefail

TAG=v1.4
SHA256=c3a39e15a9f3789fe143e54dfa035c988204576eafacf97df8ff3546a917c5e9

root=${XDG_CACHE_HOME:-$HOME/.cache}/reticle/snes-tests
dest=$root/$TAG
host=https://github.com/gilyon/snes-tests

if [ -d "$dest/src" ] && [ -n "$(find "$dest" -name '*.sfc' -print -quit)" ]; then
    echo "already there: $dest"
    exit 0
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

echo "fetching the $TAG release"
curl -fsSL --max-time 600 "$host/releases/download/$TAG/snes-tests.zip" -o "$tmp/snes-tests.zip"
got=$(shasum -a 256 "$tmp/snes-tests.zip" | cut -d' ' -f1)
if [ "$got" != "$SHA256" ]; then
    echo "the release archive is not the one this script was written against:" >&2
    echo "  expected $SHA256" >&2
    echo "  got      $got" >&2
    exit 1
fi

echo "fetching the sources at $TAG"
curl -fsSL --max-time 600 "$host/archive/refs/tags/$TAG.tar.gz" -o "$tmp/src.tar.gz"

mkdir -p "$dest/src"
unzip -q -o "$tmp/snes-tests.zip" -d "$dest"
tar -xzf "$tmp/src.tar.gz" -C "$dest/src" --strip-components 1
echo "unpacked: $dest"
