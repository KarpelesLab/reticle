#!/usr/bin/env bash
#
# Builds firmware for ip/cpu/rv32i_serial_mcu from C (and assembly) with
# clang and ld.lld, and writes the hex file the MCU's RAM loads with
# $readmemh. No RISC-V GCC is needed.
#
# Usage: tools/rv32_firmware.sh [options] -o <out.hex> <source>...
#
#   -o <file>    the hex file to write (required)
#   -w <words>   the MCU's MEM_WORDS (default 1024): the RAM size the
#                program is linked for and the hex is padded to
#   -e <file>    also keep the linked ELF, for llvm-objdump -d
#   -O <level>   the optimisation level (default s)
#   -I <dir>     an extra include directory; repeatable
#
# Every program gets the MCU's crt0.S and mcu_rt.c (memcpy, memset, and
# the multiply and divide routines RV32I needs) and is linked with mcu.ld;
# `#include "mcu.h"` finds the register definitions. Sources ending in .S
# or .s are assembled, anything else is compiled as C.
#
# The tools are found in this order: the CLANG, LD_LLD and LLVM_OBJCOPY
# variables if set; then RETICLE_LLVM_BIN, if set, put first on PATH;
# then PATH; then the newest /usr/lib/llvm/*/bin that has the tool. They
# need not come from one LLVM: clang 18 with ld.lld 20 works. python3
# (or PYTHON) runs the converter, tools/rv32_memh.py.
#
# The hex starts with a comment naming the clang that built it, which is
# how tests/ip_rv32i_serial_mcu.rs decides whether a rebuild must be
# byte-identical to a committed image or only has to run the same.

set -euo pipefail

here=$(cd "$(dirname "$0")/.." && pwd)
fw=$here/ip/cpu/rv32i_serial_mcu/fw

out=
elf=
words=1024
opt=s
includes=()
while getopts "o:w:e:O:I:h" flag; do
    case $flag in
        o) out=$OPTARG ;;
        w) words=$OPTARG ;;
        e) elf=$OPTARG ;;
        O) opt=$OPTARG ;;
        I) includes+=("-I$OPTARG") ;;
        *) sed -n '3,20p' "$0" >&2; exit 2 ;;
    esac
done
shift $((OPTIND - 1))
if [ -z "$out" ] || [ $# -eq 0 ]; then
    sed -n '3,20p' "$0" >&2
    exit 2
fi
case $words in
    ''|*[!0-9]*) echo "rv32_firmware: -w wants a number of words, not '$words'" >&2; exit 2 ;;
esac

if [ -n "${RETICLE_LLVM_BIN:-}" ]; then
    PATH=$RETICLE_LLVM_BIN:$PATH
fi

# find <variable value> <tool>: the variable if set, else PATH, else the
# newest /usr/lib/llvm/*/bin holding it.
find_tool() {
    if [ -n "$1" ]; then
        echo "$1"
        return
    fi
    if command -v "$2" >/dev/null 2>&1; then
        command -v "$2"
        return
    fi
    local dir
    for dir in $(ls -d /usr/lib/llvm/*/bin 2>/dev/null | sort -V -r); do
        if [ -x "$dir/$2" ]; then
            echo "$dir/$2"
            return
        fi
    done
    echo "rv32_firmware: no $2 (set the variable for it, RETICLE_LLVM_BIN, or PATH)" >&2
    exit 1
}
clang=$(find_tool "${CLANG:-}" clang)
lld=$(find_tool "${LD_LLD:-}" ld.lld)
objcopy=$(find_tool "${LLVM_OBJCOPY:-}" llvm-objcopy)
python=${PYTHON:-python3}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# zicsr is spelt out because the CSR instructions left the base ISA's name
# in the specification's 2019 split, and clang follows it; the core has
# them all the same.
cflags=(--target=riscv32-unknown-elf -march=rv32i_zicsr -mabi=ilp32
        "-O$opt" -ffreestanding -fno-builtin -nostdlib -fno-pic
        -ffunction-sections -fdata-sections -fno-common
        -Wall -Wextra -I"$fw" "${includes[@]}")

objects=()
n=0
for src in "$fw/crt0.S" "$fw/mcu_rt.c" "$@"; do
    n=$((n + 1))
    obj=$work/$n.o
    "$clang" "${cflags[@]}" -c -o "$obj" "$src"
    objects+=("$obj")
done

linked=$work/firmware.elf
"$lld" -m elf32lriscv --gc-sections -T "$fw/mcu.ld" \
    --defsym=__mem_size=$((words * 4)) -o "$linked" "${objects[@]}"
"$objcopy" -O binary "$linked" "$work/firmware.bin"
if [ -n "$elf" ]; then
    cp "$linked" "$elf"
fi

bytes=$(wc -c < "$work/firmware.bin")
version=$("$clang" --version | head -n 1)
"$python" "$here/tools/rv32_memh.py" "$work/firmware.bin" "$out" --words "$words" \
    --comment "rv32i_serial_mcu firmware, $words words; written by tools/rv32_firmware.sh" \
    --comment "built by $version"
echo "rv32_firmware: $out: $bytes bytes of image in a $((words * 4))-byte RAM" >&2
