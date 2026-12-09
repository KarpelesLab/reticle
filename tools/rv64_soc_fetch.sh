#!/usr/bin/env bash
#
# Fetches the software examples/rv64_soc runs -- OpenSBI and a Linux
# kernel -- into the per-user cache. Both are other people's work and are
# never committed here; tools/rv64_soc_build.sh builds them.
#
#   ~/.cache/reticle/opensbi/<commit>/      OpenSBI v1.9
#   ~/.cache/reticle/linux/<version>/       Linux 7.3.8
#
# OpenSBI is taken by the commit its tag points at, so that what was
# built cannot move. Linux is the kernel.org release tarball, checked
# against the SHA-256 written below (taken from kernel.org's
# sha256sums.asc on 2026-12-09; the signature on that file was not
# verified here).
#
# Licences, read from the unpacked trees on 2026-12-09:
#   OpenSBI  BSD-2-Clause (COPYING.BSD).
#   Linux    GPL-2.0 WITH Linux-syscall-note (COPYING). The kernel image
#            built from it is never committed either.
#
# Usage: tools/rv64_soc_fetch.sh

set -euo pipefail

OPENSBI=cbf9f6734dd85a982c63e3cb5db7ffe09da839ca   # tag v1.9
LINUX=7.3.8
LINUX_SHA256=92e118f37ec9971bb20f91144cc5907fac4af7899f60109681ce2462e0e22eec

cache=${XDG_CACHE_HOME:-$HOME/.cache}/reticle

fetch_opensbi() {
    local dest=$cache/opensbi/$OPENSBI
    if [ -f "$dest/Makefile" ]; then
        echo "already there: $dest"
        return
    fi
    local tmp
    tmp=$(mktemp -d)
    echo "fetching OpenSBI $OPENSBI"
    curl -fsSL --max-time 900 \
        "https://github.com/riscv-software-src/opensbi/archive/$OPENSBI.tar.gz" \
        -o "$tmp/opensbi.tar.gz"
    mkdir -p "$dest"
    tar -xzf "$tmp/opensbi.tar.gz" -C "$dest" --strip-components 1
    rm -rf "$tmp"
    echo "unpacked: $dest"
}

fetch_linux() {
    local dest=$cache/linux/$LINUX
    if [ -f "$dest/Makefile" ]; then
        echo "already there: $dest"
        return
    fi
    local tmp
    tmp=$(mktemp -d)
    echo "fetching Linux $LINUX"
    curl -fsSL --max-time 3600 \
        "https://cdn.kernel.org/pub/linux/kernel/v${LINUX%%.*}.x/linux-$LINUX.tar.xz" \
        -o "$tmp/linux.tar.xz"
    echo "$LINUX_SHA256  $tmp/linux.tar.xz" | sha256sum -c -
    mkdir -p "$dest"
    tar -xJf "$tmp/linux.tar.xz" -C "$dest" --strip-components 1
    rm -rf "$tmp"
    echo "unpacked: $dest"
}

fetch_opensbi
fetch_linux
