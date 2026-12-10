// bare.S -- the entry of the bare-metal programs (h264_bare.c, album.c,
// gpu_demo.c), at the start of RAM.
//
// The boot ROM's stub jumps here in M mode with a0 = the hart ID and
// a1 = the device tree (bootrom.S). This sets up a stack, clears .bss and
// calls main(hartid, dtb); main does not return, but if it did the hart
// would sleep here with interrupts off.

	.section .text.start, "ax"
	.globl _start
_start:
	.option push
	.option norelax
	lla	gp, __global_pointer$
	.option pop
	lla	sp, __stack_top
	lla	t0, __bss_start
	lla	t1, __bss_end
1:	bgeu	t0, t1, 2f
	sd	zero, 0(t0)
	addi	t0, t0, 8
	j	1b
2:	call	main
3:	csrci	mstatus, 8
	wfi
	j	3b
