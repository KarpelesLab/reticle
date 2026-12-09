#!/usr/bin/env bash
#
# Fetches and builds Spike (riscv-isa-sim, the RISC-V reference ISA
# simulator) into the per-user cache, where tools/rv64imac_spike.py and
# tests/rv64imac_spike.rs look for it. It is other people's work and is
# never committed here.
#
#   ~/.cache/reticle/spike/<commit>/          the unpacked source
#   ~/.cache/reticle/spike/<commit>/build/    the build; build/spike is the
#                                             program
#
# One commit of https://github.com/riscv-software-src/riscv-isa-sim is
# taken, named by hash so that what a comparison ran against cannot move.
# The newest tag, v1.1.0, is from 2021 and predates the Svade/Svadu
# options, so the pin is a commit of master instead:
#
#   8d3aef65b44e34d5c34c44ad01ab8cab033cbcbe   master, 2026-12-10
#
# Its one submodule, Berkeley SoftFloat 3 (https://github.com/ucb-bar/
# berkeley-softfloat-3, also BSD 3-clause), is not in the archive and is
# taken at the commit the pin records for it:
#
#   afdc157e71f0d97508301ac0965defead49c679b
#
# Licence. The repository's LICENSE is the 3-clause BSD licence
# (Regents of the University of California); `tools/rv64imac_spike.py`
# prints its first lines when asked (`spike-licence`). Nothing of Spike is
# copied into this repository.
#
# Clean-room rule. Spike is used here ONLY as a program, through its
# command line, its --help and its --log-commits output. Its source is
# not read to inform tools/rv64imac_model.py or ip/cpu/rv64imac: they are
# readings of the manual, and Spike is the independent third reading
# they are compared with.
#
# The build needs a C++ compiler and make, nothing installed system-wide;
# it runs under `nice` with four jobs because the machine is shared.
#
# Usage: tools/spike_fetch.sh
#   RETICLE_SPIKE, if set, names a spike binary instead and nothing needs
#   fetching or building.

set -euo pipefail

COMMIT=8d3aef65b44e34d5c34c44ad01ab8cab033cbcbe
SOFTFLOAT=afdc157e71f0d97508301ac0965defead49c679b

if [ -n "${RETICLE_SPIKE:-}" ]; then
    echo "RETICLE_SPIKE is set ($RETICLE_SPIKE); nothing to do"
    exit 0
fi

root=${XDG_CACHE_HOME:-$HOME/.cache}/reticle/spike
dest=$root/$COMMIT
host=https://github.com/riscv-software-src/riscv-isa-sim/archive

if [ ! -f "$dest/configure" ]; then
    tmp=$(mktemp -d)
    echo "fetching $COMMIT"
    curl -fsSL --max-time 600 "$host/$COMMIT.tar.gz" -o "$tmp/spike.tar.gz"
    mkdir -p "$dest"
    tar -xzf "$tmp/spike.tar.gz" -C "$dest" --strip-components 1
    rm -rf "$tmp"
    echo "unpacked: $dest"
fi

if [ ! -f "$dest/berkeley-softfloat-3/COPYING.txt" ]; then
    tmp=$(mktemp -d)
    echo "fetching softfloat $SOFTFLOAT"
    curl -fsSL --max-time 600 \
        "https://github.com/ucb-bar/berkeley-softfloat-3/archive/$SOFTFLOAT.tar.gz" \
        -o "$tmp/softfloat.tar.gz"
    mkdir -p "$dest/berkeley-softfloat-3"
    tar -xzf "$tmp/softfloat.tar.gz" -C "$dest/berkeley-softfloat-3" --strip-components 1
    rm -rf "$tmp"
fi

if [ -x "$dest/build/spike" ]; then
    echo "already built: $dest/build/spike"
    exit 0
fi

mkdir -p "$dest/build"
cd "$dest/build"
[ -f Makefile ] || nice ../configure --prefix="$dest/install" >configure.log
if ! nice make -j"${SPIKE_JOBS:-4}" spike >make.log 2>&1; then
    tail -30 make.log
    exit 1
fi
echo "built: $dest/build/spike"
