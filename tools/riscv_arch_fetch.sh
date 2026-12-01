#!/usr/bin/env bash
#
# Fetches the official RISC-V architecture tests into the per-user cache,
# where tests/ip_rv32imac_sw.rs looks for them. They are other people's
# work and are never committed here.
#
#   ~/.cache/reticle/riscv-arch-test/<commit>/
#
# Two commits of https://github.com/riscv-non-isa/riscv-arch-test are
# taken, because no single one has everything:
#
#   old  release 2.7.4, the last that ships reference signatures with the
#        tests (`references/*.reference_output`, which its README says
#        were made with the Sail model or Spike). I, M, C, Zifencei and
#        the privilege tests.
#   new  release 3.9.1, for the A tests the old one lacks. It ships no
#        signatures at all: upstream expects a reference simulator to
#        make them at run time.
#
# Each is named by the commit its tag points at, so that what a test ran
# against cannot move.
#
# Licence. Each release carries COPYING.BSD, COPYING.APACHE and
# COPYING.CC, and every one of the 99 tests this repository runs (rv32i_m
# I, M, C, Zifencei and privilege of 2.7.4, A of 3.9.1) says
# `SPDX-License-Identifier: BSD-3-Clause` in its header; that was checked
# with grep on 2026-12-01, not assumed. Nothing of the suite is copied
# into this repository: tests/rv32imac_bench/arch/ holds a target header
# and a linker script written here.
#
# Usage: tools/riscv_arch_fetch.sh
#   RETICLE_RISCV_ARCH_TEST / RETICLE_RISCV_ARCH_TEST_OLD, if set, name an
#   unpacked copy instead and nothing needs fetching.

set -euo pipefail

OLD=96e3589a867955e94c95ba098822da54d3ae39c0   # tag 2.7.4
NEW=eb66181dd27ff7847e2c3a010705b13490b0bf75   # tag 3.9.1

root=${XDG_CACHE_HOME:-$HOME/.cache}/reticle/riscv-arch-test
host=https://github.com/riscv-non-isa/riscv-arch-test/archive

take() {
    local commit=$1 dest=$root/$1
    if [ -d "$dest/riscv-test-suite" ]; then
        echo "already there: $dest"
        return
    fi
    local tmp
    tmp=$(mktemp -d)
    echo "fetching $commit"
    curl -fsSL --max-time 600 "$host/$commit.tar.gz" -o "$tmp/suite.tar.gz"
    mkdir -p "$dest"
    tar -xzf "$tmp/suite.tar.gz" -C "$dest" --strip-components 1
    rm -rf "$tmp"
    echo "unpacked: $dest"
}

take "$OLD"
take "$NEW"
