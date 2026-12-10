// A target for the hart-side debug tests (tests/ip_rv64imac_sv39.rs,
// built with DEBUG=1, and with TRIGGERS=2 for the trigger-entry case).
// The hart spins in M mode; the debugger halts it over the DMI, exercises
// the abstract register access and the program buffer, and redirects it
// (through dpc) to `dbg_done`, which writes the halt register with a0. The
// `ebrk_here` and `trig_here` labels are entry points for the EBREAK and
// trigger-into-debug scenarios. Nothing here traps; `trap_bad` catches any
// unexpected trap with a distinctive value.
#include "rv64sv.h"

    .section .text.start
    .globl _start
_start:
    li t0, HALT
    la t1, trap_bad
    csrw mtvec, t1
    li a0, 0
spin:
    addi a0, a0, 1
    j spin

    .balign 4
    .globl dbg_done
dbg_done:
    sd a0, 0(t0)        // halt, keeping a0
1:  j 1b

    .balign 4
    .globl ebrk_here
ebrk_here:
    ebreak              // with dcsr.ebreakm set, enters debug (cause 1)
    j dbg_done

    .balign 4
    .globl trig_here
trig_here:
    nop                 // an execute trigger here enters debug (cause 2)
    j dbg_done

    .balign 4
trap_bad:
    li t1, 0xBAD
    sd t1, 0(t0)        // an unexpected trap: halt with 0xBAD
2:  j 2b
