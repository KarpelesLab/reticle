#!/usr/bin/env bash
#
# Builds the software examples/rv64_soc runs, from the sources
# tools/rv64_soc_fetch.sh put in the cache, with clang and ld.lld (no
# RISC-V GCC is needed). Everything it writes is under
#
#   ~/.cache/reticle/rv64-soc/          build trees
#   ~/.cache/reticle/rv64-soc/out/      what tests/rv64_soc.rs loads:
#       opensbi_test_payload.bin   OpenSBI FW_PAYLOAD with its own test payload
#       init                       the static /init (examples/rv64_soc/sw/init.c)
#       Image                      the kernel, the initramfs built in
#       opensbi_linux.bin          OpenSBI FW_PAYLOAD with Image as payload
#
# and none of it is ever committed.
#
# Usage: tools/rv64_soc_build.sh [opensbi | init | linux | all]   (default all)
#
# The kernel is the heavy part: it runs `nice make -j$JOBS` (JOBS defaults
# to 4). RETICLE_LLVM_BIN, if set, is put first on PATH; otherwise, when
# ld.lld is not on PATH, the newest /usr/lib/llvm/*/bin that has it is.
#
# OpenSBI, built with clang for a hart without F, trips one
# -Wsometimes-uninitialized in lib/sbi/sbi_trap_ldst.c (a store's data
# read only under `#ifdef __riscv_flen`, on a path that cannot be taken
# without F); the build turns that one warning back into a warning.

set -euo pipefail

OPENSBI=cbf9f6734dd85a982c63e3cb5db7ffe09da839ca   # tag v1.9
LINUX=7.3.8
JOBS=${JOBS:-4}

here=$(cd "$(dirname "$0")/.." && pwd)
sw=$here/examples/rv64_soc/sw
cache=${XDG_CACHE_HOME:-$HOME/.cache}/reticle
work=$cache/rv64-soc
out=$work/out
mkdir -p "$out"

if [ -n "${RETICLE_LLVM_BIN:-}" ]; then
    PATH=$RETICLE_LLVM_BIN:$PATH
fi
if ! command -v ld.lld >/dev/null; then
    for dir in $(ls -d /usr/lib/llvm/*/bin 2>/dev/null | sort -V -r); do
        if [ -x "$dir/ld.lld" ]; then
            PATH=$PATH:$dir
            break
        fi
    done
fi
for tool in clang ld.lld llvm-objcopy llvm-ar llvm-nm; do
    command -v "$tool" >/dev/null || { echo "missing: $tool" >&2; exit 1; }
done
export PATH

need() {
    [ -f "$1/Makefile" ] || { echo "not fetched: $1 (run tools/rv64_soc_fetch.sh)" >&2; exit 1; }
}

opensbi_make() {
    # $1: build directory, then extra make arguments.
    local dir=$1
    shift
    need "$cache/opensbi/$OPENSBI"
    nice make -C "$cache/opensbi/$OPENSBI" -j"$JOBS" O="$dir" \
        LLVM=1 PLATFORM=generic PLATFORM_RISCV_XLEN=64 \
        PLATFORM_RISCV_ISA=rv64imac_zicsr_zifencei PLATFORM_RISCV_ABI=lp64 \
        platform-cflags-y=-Wno-error=sometimes-uninitialized "$@"
}

build_opensbi() {
    opensbi_make "$work/opensbi"
    cp "$work/opensbi/platform/generic/firmware/fw_payload.bin" "$out/opensbi_test_payload.bin"
    echo "built: $out/opensbi_test_payload.bin"
}

build_init() {
    clang --target=riscv64-unknown-linux-gnu -march=rv64imac -mabi=lp64 \
        -nostdlib -static -ffreestanding -fno-pic -fuse-ld=lld -O2 \
        -o "$out/init" "$sw/init.c"
    cat > "$work/initramfs.list" <<EOF
dir /dev 0755 0 0
nod /dev/console 0600 0 0 c 5 1
file /init $out/init 0755 0 0
EOF
    echo "built: $out/init"
}

build_linux() {
    need "$cache/linux/$LINUX"
    [ -f "$out/init" ] || build_init
    local dir=$work/linux
    mkdir -p "$dir"
    cp "$sw/linux.config" "$work/linux.config"
    echo "CONFIG_INITRAMFS_SOURCE=\"$work/initramfs.list\"" >> "$work/linux.config"
    local args=(-C "$cache/linux/$LINUX" O="$dir" ARCH=riscv LLVM=1)
    KCONFIG_ALLCONFIG="$work/linux.config" nice make "${args[@]}" allnoconfig
    # Every line of the fragment must have survived: an option Kconfig
    # refused (a dependency missing) would otherwise vanish in silence.
    local missing=0
    while read -r line; do
        case $line in
            CONFIG_*=*)
                grep -qxF "$line" "$dir/.config" || { echo "not taken: $line" >&2; missing=1; } ;;
            "# CONFIG_"*" is not set")
                local name=${line#\# }
                name=${name%% *}
                if grep -q "^$name=" "$dir/.config"; then
                    echo "not taken: $line" >&2
                    missing=1
                fi ;;
        esac
    done < "$work/linux.config"
    [ "$missing" = 0 ] || exit 1
    nice make "${args[@]}" -j"$JOBS" Image
    cp "$dir/arch/riscv/boot/Image" "$out/Image"
    echo "built: $out/Image"
    opensbi_make "$work/opensbi-linux" FW_PAYLOAD_PATH="$out/Image"
    cp "$work/opensbi-linux/platform/generic/firmware/fw_payload.bin" "$out/opensbi_linux.bin"
    echo "built: $out/opensbi_linux.bin"
}

case ${1:-all} in
    opensbi) build_opensbi ;;
    init) build_init ;;
    linux) build_linux ;;
    all) build_opensbi; build_init; build_linux ;;
    *) echo "usage: $0 [opensbi | init | linux | all]" >&2; exit 2 ;;
esac
