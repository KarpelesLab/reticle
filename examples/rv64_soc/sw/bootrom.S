// bootrom.S -- what rv64_soc runs out of reset, at 0x1000.
//
// The convention OpenSBI's FW_JUMP and FW_PAYLOAD firmwares take (and
// QEMU virt's reset stub follows): a0 the hart ID, a1 the address of a
// flattened device tree, a2 zero (no fw_dynamic information), then jump
// to the start of RAM. The device tree is the rest of this ROM.
//
// Assembled and linked at 0x1000 by tests/rv64_soc.rs, which also writes
// sw/bootrom.hex from it:
//
//   clang --target=riscv64-unknown-elf -march=rv64imac -mabi=lp64 \
//       -nostdlib -fuse-ld=lld -Wl,-Ttext=0x1000 -I <dir of the .dtb> ...

	.section .text
	.globl _start
_start:
	csrr	a0, mhartid
	lla	a1, dtb
	li	a2, 0
	li	t0, 0x80000000
	jr	t0

	.balign 8
dtb:
	.incbin "rv64_soc.dtb"
