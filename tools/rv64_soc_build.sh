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
# and, with `linux-gpu2d` (not part of `all`), what tests/rv64_soc_linux_gpu.rs
# loads:
#       gpu2d_init                 its /init (sw/linux/gpu2d/gpu2d_test.c)
#       Image-gpu2d                the kernel with the gpu2d DRM driver
#       opensbi_linux_gpu2d.bin    OpenSBI FW_PAYLOAD with Image-gpu2d
#
# and none of it is ever committed.
#
# Usage: tools/rv64_soc_build.sh [opensbi | init | linux | linux-gpu2d | linux-trng | all]
#        (default all, which is opensbi, init and linux)
#
# The kernel is the heavy part: it runs `nice make -j$JOBS` (JOBS defaults
# to 4). RETICLE_LLVM_BIN, if set, is put first on PATH; otherwise, when
# ld.lld is not on PATH, the newest /usr/lib/llvm/*/bin that has it is.
#
# OpenSBI, built with clang for a hart without F, trips one
# -Wsometimes-uninitialized in lib/sbi/sbi_trap_ldst.c (a store's data
# read only under `#ifdef __riscv_flen`, on a path that cannot be taken
# without F); the build turns that one warning back into a warning.
#
# linux-gpu2d builds the driver in examples/rv64_soc/sw/linux/gpu2d into
# the kernel. The fetched tree is never written: the build works in a
# copy of it made of hard links ($work/linux-gpu2d-src), where the two
# files that name the driver (drivers/gpu/drm/Kconfig and Makefile) are
# replaced by fresh copies with a line appended, and the driver's files
# are copied into drivers/gpu/drm/reticle-gpu2d/ at every build.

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

# Where OpenSBI copies the device tree for its payload. The generic
# platform's default is FW_PAYLOAD_FDT_OFFSET, 0x220_0000 past its start:
# 0x8220_0000, above the target board's 32 MiB. 0x80F0_0000 is inside the
# memory the device tree leaves Linux (0x8000_0000 to 0x8125_8000, where
# the disabled h264-frames region starts; to 0x8104_0000 before the
# decoders had a layout each), above the kernel as loaded at 0x8020_0000
# (image, built-in initramfs and BSS: _end in each kernel's System.map is
# below 0x8060_0000) and well below the first reserved region, for a tree
# of a few KiB that OpenSBI grows by about one more; Linux keeps the
# tree's pages reserved from boot (memblock_reserve in
# arch/riscv/mm/init.c, read in the source). Everything else OpenSBI
# places by default is its own image below 0x8020_0000 and the payload at
# 0x8020_0000 (FW_PAYLOAD_OFFSET).
FDT_ADDR=0x80F00000

opensbi_make() {
    # $1: build directory, then extra make arguments.
    local dir=$1
    shift
    need "$cache/opensbi/$OPENSBI"
    # OpenSBI does not rebuild an object whose flags changed, and the
    # firmware's carry the addresses above: those are always rebuilt.
    rm -rf "$dir/platform/generic/firmware"
    nice make -C "$cache/opensbi/$OPENSBI" -j"$JOBS" O="$dir" \
        LLVM=1 PLATFORM=generic PLATFORM_RISCV_XLEN=64 \
        PLATFORM_RISCV_ISA=rv64imac_zicsr_zifencei PLATFORM_RISCV_ABI=lp64 \
        FW_PAYLOAD_FDT_ADDR=$FDT_ADDR FW_JUMP_FDT_ADDR=$FDT_ADDR \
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

# Every line of the fragment $1 must have survived into the .config $2:
# an option Kconfig refused (a dependency missing) would otherwise vanish
# in silence.
taken() {
    local missing=0
    while read -r line; do
        case $line in
            CONFIG_*=*)
                grep -qxF "$line" "$2" || { echo "not taken: $line" >&2; missing=1; } ;;
            "# CONFIG_"*" is not set")
                local name=${line#\# }
                name=${name%% *}
                if grep -q "^$name=" "$2"; then
                    echo "not taken: $line" >&2
                    missing=1
                fi ;;
        esac
    done < "$1"
    [ "$missing" = 0 ] || exit 1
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
    taken "$work/linux.config" "$dir/.config"
    nice make "${args[@]}" -j"$JOBS" Image
    cp "$dir/arch/riscv/boot/Image" "$out/Image"
    echo "built: $out/Image"
    opensbi_make "$work/opensbi-linux" FW_PAYLOAD_PATH="$out/Image"
    cp "$work/opensbi-linux/platform/generic/firmware/fw_payload.bin" "$out/opensbi_linux.bin"
    echo "built: $out/opensbi_linux.bin"
}

build_linux_gpu2d() {
    need "$cache/linux/$LINUX"
    local pristine=$cache/linux/$LINUX
    local src=$work/linux-gpu2d-src
    local dir=$work/linux-gpu2d
    local gsw=$sw/linux/gpu2d
    local headers=$work/linux-gpu2d-headers
    if [ ! -f "$src/Makefile" ]; then
        rm -rf "$src.tmp"
        cp -al "$pristine" "$src.tmp"
        mv "$src.tmp" "$src"
    fi
    local drm=$src/drivers/gpu/drm
    # Replaced, not edited: in place they are the fetched tree's own files.
    rm -f "$drm/Kconfig" "$drm/Makefile"
    cp "$pristine/drivers/gpu/drm/Kconfig" "$drm/Kconfig"
    cp "$pristine/drivers/gpu/drm/Makefile" "$drm/Makefile"
    echo 'source "drivers/gpu/drm/reticle-gpu2d/Kconfig"' >> "$drm/Kconfig"
    echo 'obj-$(CONFIG_DRM_RETICLE_GPU2D) += reticle-gpu2d/' >> "$drm/Makefile"
    rm -rf "$drm/reticle-gpu2d"
    mkdir -p "$drm/reticle-gpu2d"
    cp "$gsw/Kconfig" "$gsw/Makefile" "$gsw/gpu2d_drv.c" "$gsw/gpu2d_drm.h" "$drm/reticle-gpu2d/"

    mkdir -p "$dir"
    cat "$sw/linux.config" "$gsw/gpu2d.config" > "$work/linux-gpu2d.config"
    echo "CONFIG_INITRAMFS_SOURCE=\"$work/initramfs-gpu2d.list\"" >> "$work/linux-gpu2d.config"
    local args=(-C "$src" O="$dir" ARCH=riscv LLVM=1)
    KCONFIG_ALLCONFIG="$work/linux-gpu2d.config" nice make "${args[@]}" allnoconfig
    taken "$work/linux-gpu2d.config" "$dir/.config"

    # /init, against this kernel's own uapi headers.
    rm -rf "$headers"
    nice make "${args[@]}" headers_install INSTALL_HDR_PATH="$headers"
    clang --target=riscv64-unknown-linux-gnu -march=rv64imac -mabi=lp64 \
        -nostdlib -static -ffreestanding -fno-pic -fuse-ld=lld -O2 \
        -Wall -Wextra -Werror -I"$headers/include" -I"$gsw" \
        -o "$out/gpu2d_init" "$gsw/gpu2d_test.c"
    echo "built: $out/gpu2d_init"
    cat > "$work/initramfs-gpu2d.list" <<EOF
dir /dev 0755 0 0
nod /dev/console 0600 0 0 c 5 1
nod /dev/tty1 0600 0 0 c 4 1
dir /dev/dri 0755 0 0
nod /dev/dri/card0 0600 0 0 c 226 0
file /init $out/gpu2d_init 0755 0 0
EOF

    nice make "${args[@]}" -j"$JOBS" Image
    cp "$dir/arch/riscv/boot/Image" "$out/Image-gpu2d"
    echo "built: $out/Image-gpu2d"
    opensbi_make "$work/opensbi-linux-gpu2d" FW_PAYLOAD_PATH="$out/Image-gpu2d"
    cp "$work/opensbi-linux-gpu2d/platform/generic/firmware/fw_payload.bin" \
        "$out/opensbi_linux_gpu2d.bin"
    echo "built: $out/opensbi_linux_gpu2d.bin"
}

# linux-trng (not part of `all`): the kernel with the hwrng driver of
# examples/rv64_soc/sw/linux/trng, built the way linux-gpu2d is, in a
# hard-linked copy of the tree (drivers/char/hw_random's Kconfig and
# Makefile replaced by copies with a line appended), and its /init:
#       trng_init                  its /init (sw/linux/trng/trng_test.c)
#       opensbi_linux_trng.bin     OpenSBI FW_PAYLOAD with that kernel
build_linux_trng() {
    need "$cache/linux/$LINUX"
    local pristine=$cache/linux/$LINUX
    local src=$work/linux-trng-src
    local dir=$work/linux-trng
    local tsw=$sw/linux/trng
    if [ ! -f "$src/Makefile" ]; then
        rm -rf "$src.tmp"
        cp -al "$pristine" "$src.tmp"
        mv "$src.tmp" "$src"
    fi
    local hw=$src/drivers/char/hw_random
    rm -f "$hw/Kconfig" "$hw/Makefile"
    cp "$pristine/drivers/char/hw_random/Kconfig" "$hw/Kconfig"
    cp "$pristine/drivers/char/hw_random/Makefile" "$hw/Makefile"
    # After the file's `if HW_RANDOM ... endif`; the option depends on
    # HW_RANDOM itself.
    echo 'source "drivers/char/hw_random/reticle-trng/Kconfig"' >> "$hw/Kconfig"
    echo 'obj-$(CONFIG_HW_RANDOM_RETICLE_TRNG) += reticle-trng/' >> "$hw/Makefile"
    rm -rf "$hw/reticle-trng"
    mkdir -p "$hw/reticle-trng"
    cp "$tsw/Kconfig" "$tsw/Makefile" "$tsw/reticle-trng.c" "$hw/reticle-trng/"

    clang --target=riscv64-unknown-linux-gnu -march=rv64imac -mabi=lp64 \
        -nostdlib -static -ffreestanding -fno-pic -fuse-ld=lld -O2 \
        -Wall -Wextra -Werror -o "$out/trng_init" "$tsw/trng_test.c"
    cat > "$work/initramfs-trng.list" <<EOF
dir /dev 0755 0 0
nod /dev/console 0600 0 0 c 5 1
nod /dev/hwrng 0600 0 0 c 10 183
file /init $out/trng_init 0755 0 0
EOF
    mkdir -p "$dir"
    cat "$sw/linux.config" "$tsw/trng.config" > "$work/linux-trng.config"
    echo "CONFIG_INITRAMFS_SOURCE=\"$work/initramfs-trng.list\"" >> "$work/linux-trng.config"
    local args=(-C "$src" O="$dir" ARCH=riscv LLVM=1)
    KCONFIG_ALLCONFIG="$work/linux-trng.config" nice make "${args[@]}" allnoconfig
    taken "$work/linux-trng.config" "$dir/.config"
    nice make "${args[@]}" W=1 drivers/char/hw_random/reticle-trng/reticle-trng.o
    nice make "${args[@]}" -j"$JOBS" Image
    opensbi_make "$work/opensbi-linux-trng" FW_PAYLOAD_PATH="$dir/arch/riscv/boot/Image"
    cp "$work/opensbi-linux-trng/platform/generic/firmware/fw_payload.bin" \
        "$out/opensbi_linux_trng.bin"
    echo "built: $out/opensbi_linux_trng.bin"
}

case ${1:-all} in
    opensbi) build_opensbi ;;
    init) build_init ;;
    linux) build_linux ;;
    linux-gpu2d) build_linux_gpu2d ;;
    linux-trng) build_linux_trng ;;
    all) build_opensbi; build_init; build_linux ;;
    *) echo "usage: $0 [opensbi | init | linux | linux-gpu2d | linux-trng | all]" >&2; exit 2 ;;
esac
