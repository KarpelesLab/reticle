#!/usr/bin/env bash
# Map the standalone diagnostic from any working directory. A board
# integration can add --constraints and further FPGA options after OUT.
set -euo pipefail
if (( $# < 1 )); then
    echo 'usage: board/build.sh OUT [reticle fpga options...]' >&2
    exit 2
fi
# Resolve paths before entering the directory that supplies sw/*.hex.
case "$1" in
    /*) out=$1 ;;
    *)  out=$PWD/$1 ;;
esac
shift
mkdir -p -- "$out"
reticle=${RETICLE:-reticle}
case "$reticle" in
    /*) ;;
    */*) reticle=$PWD/$reticle ;;
esac
cd "$(dirname "$0")/.."
sources=(rtl/n64_bringup_xc7.v rtl/n64_bringup.v rtl/n64_console.v rtl/n64_core.v rtl/n64_l2.v
         rtl/n64_boot.v rtl/n64_cart.v)
for pkg in cpu/vr4300 cpu/n64_rsp video/n64_rdp video/n64_vi memory/n64_rdram \
           audio/n64_ai bus/n64_mi bus/n64_pi bus/n64_si; do
    while read -r item path _; do
        if [[ $item == source ]]; then
            sources+=("../../ip/$pkg/$path")
        fi
    done < "../../ip/$pkg/reticle.ip"
done
sources+=(../../ip/memory/sdram_burst/rtl/{sdram_burst,sdram_phy_xc7}.v)
exec "$reticle" fpga --device xc7a100t-fgg484 --speed-grade 2 \
    --top n64_bringup_xc7 --constraints board/bringup.rcf \
    --output-dir "$out" --report "$@" "${sources[@]}"
