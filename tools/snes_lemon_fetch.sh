#!/usr/bin/env bash
#
# Fetches Peter Lemon's SNES processor test ROMs into the per-user cache,
# where tests/snes_oracle.rs looks for them.
#
#   ~/.cache/reticle/peterlemon-snes/<commit>/CPUTest/CPU/ADC/CPUADC.sfc ...
#
# What it is. https://github.com/PeterLemon/SNES, directory `CPUTest`:
# one ROM per instruction group of the 65C816 (`CPU/`) and of the SPC700
# (`SPC700/`), each printing a table of results with PASS or FAIL beside
# every line. The `.asm` sources are fetched beside the ROMs, to be read.
#
# **Licence: none.** The repository has no licence file (GitHub reports
# none; asked 2026-12-01 and again 2026-12-02). The owner's decision in
# docs/snes.md section 9.6 is *fetch and run only*: these are never
# committed, nothing derived from them is committed, and that includes
# expected-output images. Do not copy anything from the cache into the
# repository.
#
# Only `CPUTest` is fetched, a file at a time, at one commit, so that
# what a test ran against cannot move. The rest of the repository is
# demos that give a picture to judge by eye and are of no use to a test.
#
# Usage: tools/snes_lemon_fetch.sh
#   RETICLE_LEMON_SNES, if set, names a copy instead (the directory that
#   holds `CPUTest`) and nothing needs fetching.

set -euo pipefail

COMMIT=350b394e86ec5d62f600b5cbf64cdce3721bb6ef

root=${XDG_CACHE_HOME:-$HOME/.cache}/reticle/peterlemon-snes
dest=$root/$COMMIT
host=https://raw.githubusercontent.com/PeterLemon/SNES/$COMMIT

cpu="ADC AND ASL BIT BRA CMP DEC EOR INC JMP LDR LSR MOV MSC ORA PHL PSR RET ROL ROR SBC STR TRN"
spc="ADC AND DEC EOR INC ORA SBC"

take() {
    local rel=$1
    if [ -s "$dest/$rel" ]; then
        return
    fi
    mkdir -p "$(dirname "$dest/$rel")"
    curl -fsSL --max-time 120 "$host/$rel" -o "$dest/$rel.part"
    mv "$dest/$rel.part" "$dest/$rel"
    echo "fetched $rel"
}

for t in $cpu; do
    take "CPUTest/CPU/$t/CPU$t.sfc"
    take "CPUTest/CPU/$t/CPU$t.asm"
done
for t in $spc; do
    take "CPUTest/SPC700/$t/SPC700$t.sfc"
    take "CPUTest/SPC700/$t/SPC700$t.asm"
    take "CPUTest/SPC700/$t/SPC700${t}_spc.asm"
done
echo "in $dest"
