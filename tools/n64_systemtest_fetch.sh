#!/usr/bin/env bash
#
# THIS CHANGES YOUR MACHINE, beyond writing into ~/.cache/reticle:
#
#   - it installs a pinned nightly Rust toolchain, nightly-2022-07-10 with
#     rust-src, INTO YOUR RUSTUP (about 1 GiB, and it stays there:
#     `rustup toolchain uninstall nightly-2022-07-10` removes it);
#   - it downloads and compiles other people's code: n64-systemtest, the
#     crates it depends on, and the tool `nust64` from crates.io.
#
# Do not run it if that is not wanted. Nothing else needs it: every test
# that uses the ROM skips, saying so, when the ROM is not there, and
# RETICLE_N64_SYSTEMTEST_ROM can name a ROM built somewhere else.
#
# What it is for: it fetches the test ROM n64-systemtest into the per-user
# cache and builds it there, where tests/n64_executor.rs looks for it. It
# is somebody else's work and is never committed here.
#
#   ~/.cache/reticle/n64-systemtest/<commit>/                  the source
#   ~/.cache/reticle/n64-systemtest/<commit>/n64-systemtest.z64   the ROM
#
# The project publishes no built ROM (no release, and its CI artifacts
# expire), so the ROM is built from source, the way its README says:
#
#   - its `rust-toolchain.toml` names nightly-2022-07-10 with rust-src;
#     rustup installs that the first time cargo runs in the checkout.
#     **This adds a toolchain to your rustup**, about 1 GiB;
#   - `nust64`, the tool that wraps the ELF in a ROM image with libdragon's
#     open-source boot code in its first 4 KiB, is installed with the
#     stable toolchain into the cache (`…/n64-systemtest/tools`), not into
#     ~/.cargo/bin.
#
# The crates this pulls in are that project's dependencies, built in the
# cache; nothing of them is linked into Reticle or copied into this
# repository.
#
# Licence. n64-systemtest's LICENSE is MIT (read 2026-12-02). The boot
# code nust64 puts in the ROM is libdragon's; docs/n64.md section 7 says
# what was checked about that. Neither is redistributed by this script:
# both are downloaded by the user who runs it, onto that user's machine.
#
# The commit is fixed so that what a test ran against cannot move.
#
# Usage: tools/n64_systemtest_fetch.sh
#   RETICLE_N64_SYSTEMTEST_ROM, if set, names a ROM image to use instead
#   and nothing needs fetching.

set -euo pipefail

COMMIT=196f5421173220eb2f63a7a99c64795dc0ea0698   # main, 2026-07-21

root=${XDG_CACHE_HOME:-$HOME/.cache}/reticle/n64-systemtest
dest=$root/$COMMIT
rom=$dest/n64-systemtest.z64

if [ -f "$rom" ]; then
    echo "already there: $rom"
    exit 0
fi

command -v rustup >/dev/null || {
    echo "rustup is needed: the ROM builds with a nightly toolchain of its own" >&2
    exit 1
}

if [ ! -f "$dest/Cargo.toml" ]; then
    tmp=$(mktemp -d)
    echo "fetching $COMMIT"
    curl -fsSL --max-time 600 \
        "https://github.com/lemmy-64/n64-systemtest/archive/$COMMIT.tar.gz" \
        -o "$tmp/src.tar.gz"
    mkdir -p "$dest"
    tar -xzf "$tmp/src.tar.gz" -C "$dest" --strip-components 1
    rm -rf "$tmp"
    echo "unpacked: $dest"
fi

if [ ! -x "$root/tools/bin/nust64" ]; then
    echo "installing nust64 into $root/tools"
    rustup run stable cargo install nust64 --locked --root "$root/tools"
fi

echo "building the ROM. The first run installs the toolchain"
echo "nightly-2022-07-10 into your rustup; interrupt now if that is not wanted."
# `cargo run` in that checkout builds the ELF and hands it to nust64, which
# writes the .z64 next to it. Reticle's own build settings must not leak in,
# and neither may a user's `build.target-dir` in ~/.cargo/config.toml: with
# one set, cargo writes the ROM there and the copy below finds nothing. The
# target directory is therefore named, not merely unset.
(
    cd "$dest"
    # That toolchain's cargo reads the crates.io index with its built-in
    # git, which obeys a user's `url.….insteadOf` rewrites and then cannot
    # authenticate; the git program with no global configuration fetches it
    # over plain https.
    env -u RUSTFLAGS -u RUSTUP_TOOLCHAIN CARGO_TARGET_DIR="$dest/target" \
        CARGO_NET_GIT_FETCH_WITH_CLI=true GIT_CONFIG_GLOBAL=/dev/null \
        PATH="$root/tools/bin:$PATH" cargo run --release
)
cp "$dest/target/mips-nintendo64-none/release/n64-systemtest.z64" "$rom"
echo "built: $rom"
