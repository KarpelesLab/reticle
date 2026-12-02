#!/usr/bin/env bash
#
# Fetches snapper64 into the per-user cache: its published test ROM, its
# source, and the framebuffers its author dumped from a console, which are
# what `tests/n64_rdp_snapper.rs` compares the executor's RDP with. It is
# somebody else's work and is never committed here.
#
#   ~/.cache/reticle/snapper64/<commit>/src/      the repository at that commit
#   ~/.cache/reticle/snapper64/<commit>/dumps/    every dump, unpacked:
#                                                 GGGGGGGG_TTTTTTTT_NN.test
#   ~/.cache/reticle/snapper64/<commit>/snapper64.z64   the v1.0.0 ROM
#
# It writes about 700 MiB there (the dumps are raw RGBA32 pictures, 7 094
# of them) and nothing anywhere else. It installs nothing. It needs three
# programs that it does not provide:
#
#   - `git` and `git-lfs`: the dumps are in the repository's large-file
#     store, which a plain archive download leaves out;
#   - one of `7z`, `7zz`, `7za` or `bsdtar` (libarchive reads 7z): each
#     dump is a `.7z` of one file.
#
# What a dump is: `<crc32 of the group's name>_<crc32 of the test's
# name>_<which assertion, hex>.test`, the bytes of an RGBA32 surface as
# the console's RDP left it, row after row. The ROM's README says they
# were dumped from a console over a SummerCart64; it does not say which
# console.
#
# Licence. snapper64's LICENSE is MIT (read 2026-12-03), and its sources
# carry `@license MIT`. Nothing of it is redistributed by this script: it
# is downloaded by the user who runs it, onto that user's machine.
#
# The commit is fixed so that what a test ran against cannot move.
#
# Usage: tools/n64_snapper64_fetch.sh
#   RETICLE_SNAPPER64, if set, names a directory to use instead of the
#   cache's: one holding `dumps/` laid out as above.

set -euo pipefail

COMMIT=e1cd8a61fc43e87915c5f6b5cceb3493ef0a030f   # main, 2025-12-20
ROM_URL=https://github.com/HailToDodongo/snapper64/releases/download/v1.0.0/snapper64.z64
ROM_SHA256=dbe5f63413d362ec00408a2b46ee85add66f474b7ce80d890588330d268eac87

dest=${XDG_CACHE_HOME:-$HOME/.cache}/reticle/snapper64/$COMMIT
src=$dest/src
dumps=$dest/dumps

if [ -f "$dest/complete" ]; then
    echo "already there: $dest"
    exit 0
fi

command -v git >/dev/null || { echo "git is needed" >&2; exit 1; }
git lfs version >/dev/null 2>&1 || {
    echo "git-lfs is needed: the dumps are in the repository's large-file store" >&2
    exit 1
}
unpack=
for tool in 7z 7zz 7za bsdtar; do
    if command -v "$tool" >/dev/null; then unpack=$tool; break; fi
done
[ -n "$unpack" ] || {
    echo "one of 7z, 7zz, 7za or bsdtar is needed to unpack the dumps" >&2
    exit 1
}

mkdir -p "$dest"
if [ ! -f "$src/LICENSE" ]; then
    echo "fetching $COMMIT"
    rm -rf "$src"
    mkdir -p "$src"
    # No user configuration: a `url.….insteadOf` rewrite would turn this
    # into an authenticated fetch that then fails.
    export GIT_CONFIG_GLOBAL=/dev/null
    git -C "$src" init -q
    git -C "$src" lfs install --local >/dev/null
    git -C "$src" remote add origin https://github.com/HailToDodongo/snapper64.git
    git -C "$src" fetch -q --depth 1 origin "$COMMIT"
    git -C "$src" checkout -q FETCH_HEAD
    git -C "$src" lfs pull
fi

if [ ! -f "$dest/snapper64.z64" ]; then
    curl -fsSL --max-time 600 "$ROM_URL" -o "$dest/snapper64.z64.part"
    got=$(shasum -a 256 "$dest/snapper64.z64.part" | cut -d' ' -f1)
    [ "$got" = "$ROM_SHA256" ] || {
        echo "the ROM's SHA-256 is $got, not $ROM_SHA256" >&2
        exit 1
    }
    mv "$dest/snapper64.z64.part" "$dest/snapper64.z64"
fi

echo "unpacking the dumps with $unpack"
mkdir -p "$dumps"
n=0
for archive in "$src"/assets/*.test.7z; do
    name=$(basename "$archive" .7z)
    if [ ! -f "$dumps/$name" ]; then
        # Each archive holds `assets/<name>`; the directory is dropped.
        case $unpack in
            bsdtar) bsdtar -xf "$archive" -C "$dumps" --strip-components 1 ;;
            *) "$unpack" e -y -bso0 -bsp0 -o"$dumps" "$archive" ;;
        esac
    fi
    n=$((n + 1))
done
echo "$n dumps in $dumps"
touch "$dest/complete"
