# boot.s - the boot stub of examples/n64.
#
# This is what the console has at its reset vector, BFC0_0000, where a
# Nintendo 64 has the PIF ROM. It was written for this repository. It
# is not a copy, a translation or a disassembly of that ROM or of any
# cartridge's boot code (IPL3), and neither was read to write it: what
# it does comes from the n64brew wiki's pages on what the three boot
# stages *leave behind*, and docs/n64.md section 7 lists each fact with
# where it was read. No checksum is computed, because there is no CIC
# to disagree with.
#
# It boots one of two ways, by bit 16 of its configuration word, which
# is the console's `boot_ipl3` input.
#
# Both ways leave:
#
#   - Status = 3400_0000: kernel mode, no interrupts, the bootstrap
#     vectors off, CP1 usable. Cause and Compare zero.
#   - MI: every interrupt masked. PI: idle, its interrupt clear, domain
#     1's timing from the first word of the ROM's header.
#   - Both of the processor's caches with every line invalid: TagLo
#     zero, stored to each of the 512 lines of each (VR4300 manual,
#     chapter 16, CACHE: Index_Store_Tag). The caches are memories and
#     nothing resets them, so a console released from `hold` a second
#     time would otherwise run the lines of the program before. On a
#     console this is the cartridge's boot code's work; that it does it
#     is recalled and was not read anywhere. On a processor built
#     without caches the instruction does nothing.
#   - RI: RI_SELECT, RI_MODE and RI_REFRESH as the wiki says a booted
#     console usually has them, so that boot code which skips RDRAM
#     initialisation when RI_SELECT is not zero skips it. RI_CONFIG is a
#     choice; the wiki gives no usual value for it.
#   - s3 the ROM type (0), s4 the television system, s5 the reset type
#     (0), s6 the CIC seed, s7 zero, sp = A400_1FF0, and every other
#     general register zero, which is the state docs/n64.md section 7's
#     table gives and the executor of tests/n64 starts in.
#
# The historical way (bit 16 clear), for a ROM laid out as cartridges
# were: what the PIF ROM *and* the cartridge's boot code leave.
#
#   - 8000_0300 the television system, 8000_0308 the uncached cartridge
#     base used to construct later PI DMA addresses, 8000_030C the reset
#     type (0, cold), 8000_0318 the size of RDRAM measured above 4 MiB.
#   - COPY_LEN bytes of the cartridge from offset 1000 copied by PI DMA
#     to the address in the header's word at offset 8 - less 10_0000 or
#     20_0000 when the cartridge's CIC seed says its boot code would
#     have subtracted that (6103: seed 78; 6106: seed 85) - and a jump
#     there.
#
# The cartridge's own way (bit 16 set), for a ROM that carries boot code
# this machine can run, which is every libdragon ROM: what the PIF ROM
# alone leaves.
#
#   - the ROM's first 4 KiB in the RSP's data memory, read a word at a
#     time off the cartridge bus;
#   - the CIC seed in PIF RAM's bytes 26 and 27;
#   - RDRAM untouched, and a jump to A400_0040.
#
# tests/n64_console.rs assembles this file with tests/n64_asm and holds
# sw/boot.hex to the result.

        .equ  COPY_LEN,  0x100000         # a megabyte, as every IPL3 copies

        .equ  MI_BASE,   0xA4300000
        .equ  PI_BASE,   0xA4600000
        .equ  RI_BASE,   0xA4700000
        .equ  SI_BASE,   0xA4800000
        .equ  CART,      0xB0000000
        .equ  CONFIG,    0xBFC007BC       # n64_boot's configuration word
        .equ  LOWMEM,    0xA0000300

start:  li    t0, 0x34000000
        mtc0  t0, 12                      # Status
        mtc0  zero, 13                    # Cause
        mtc0  zero, 11                    # Compare

        mtc0  zero, 28                    # TagLo: an invalid line
        li    t0, 0x80000000
        move  t3, t0
        li    t1, 512
tags:   cache 8, 0(t0)                    # Index_Store_Tag, instructions
        cache 9, 0(t3)                    # Index_Store_Tag, data
        addiu t0, t0, 32                  # a line of eight words
        addiu t3, t3, 16                  # a line of four
        addiu t1, t1, -1
        bnez  t1, tags
        nop

        li    t1, MI_BASE
        li    t0, 0x0555                  # the six clear-mask bits
        sw    t0, 0x0C(t1)                # MI_MASK

        li    t1, PI_BASE
        li    t0, 3                       # stop any DMA, clear the interrupt
        sw    t0, 0x10(t1)                # PI_STATUS

        li    t1, RI_BASE
        li    t0, 0x40                    # automatic current control
        sw    t0, 0x04(t1)                # RI_CONFIG
        sw    zero, 0x08(t1)              # RI_CURRENT_LOAD
        li    t0, 0x14                    # TSEL 1, RSEL 4
        sw    t0, 0x0C(t1)                # RI_SELECT
        li    t0, 0x0E                    # stop T, stop R, mode 2
        sw    t0, 0x00(t1)                # RI_MODE
        li    t0, 0x00063634              # optimise, enable, delays 54 and 52
        sw    t0, 0x10(t1)                # RI_REFRESH

        li    t1, CONFIG
        lw    t2, 0(t1)
        andi  s4, t2, 3                   # the television system
        srl   s6, t2, 8
        andi  s6, s6, 0xFF                # the CIC seed

        li    a0, CART
        lw    t0, 0(a0)                   # the header's first word
        li    t1, PI_BASE
        andi  t3, t0, 0xFF
        sw    t3, 0x14(t1)                # PI_BSD_DOM1_LAT
        srl   t3, t0, 8
        andi  t3, t3, 0xFF
        sw    t3, 0x18(t1)                # PI_BSD_DOM1_PWD
        srl   t3, t0, 16
        andi  t3, t3, 0x0F
        sw    t3, 0x1C(t1)                # PI_BSD_DOM1_PGS
        srl   t3, t0, 20
        andi  t3, t3, 0x03
        sw    t3, 0x20(t1)                # PI_BSD_DOM1_RLS

        srl   t3, t2, 16
        andi  t3, t3, 1
        bnez  t3, ipl3
        nop

# ---------------------------------------------------------------------
# The historical way.
# ---------------------------------------------------------------------

# How much RDRAM is there. A word written above 4 MiB reads back only
# if something is there to hold it; without the Expansion Pak it reads
# zero, and RI_ERROR is left saying nothing answered, as it is on a
# console once its boot code has looked.
        li    t0, 0xA0400000
        li    t3, 0x4E363400
        sw    t3, 0(t0)
        lw    t4, 0(t0)
        li    s0, 0x00400000
        bne   t3, t4, sized
        nop
        sw    zero, 0(t0)
        li    s0, 0x00800000
sized:
        li    t1, LOWMEM
        sw    s4, 0x00(t1)                # the television system
        sw    a0, 0x08(t1)                # cartridge base (CART)
        sw    zero, 0x0C(t1)              # the reset type: cold
        sw    s0, 0x18(t1)                # the memory size

# The entry point, as this cartridge's own boot code would have used it.
        lw    s1, 8(a0)
        li    t0, 0x78
        bne   s6, t0, not6103
        nop
        li    t0, 0x00100000
        subu  s1, s1, t0
        # First words left in SP memory at a 6103 IPL3 handoff.
        # Some programs check both before starting the RSP.
        li    t1, 0xA4000000
        li    t0, 0xFFFFFFFF
        sw    t0, 0(t1)
        li    t0, 0x17D7
        sw    t0, 0x1000(t1)
not6103:
        li    t0, 0x85
        bne   s6, t0, not6106
        nop
        li    t0, 0x00200000
        subu  s1, s1, t0
not6106:

# The copy.
        li    t1, PI_BASE
        li    t0, 0x00FFFFFF
        and   t0, s1, t0
        sw    t0, 0x00(t1)                # PI_DRAM_ADDR
        li    t0, 0x10001000
        sw    t0, 0x04(t1)                # PI_CART_ADDR
        li    t0, COPY_LEN - 1
        sw    t0, 0x0C(t1)                # PI_WR_LEN
wait:   lw    t0, 0x10(t1)                # PI_STATUS
        andi  t0, t0, 1
        bne   t0, zero, wait
        nop
        li    t0, 2
        sw    t0, 0x10(t1)                # clear the PI's interrupt
        b     leave
        move  t9, s1

# ---------------------------------------------------------------------
# The cartridge's own way.
# ---------------------------------------------------------------------
ipl3:   li    t0, 0xA4000000              # DMEM
        li    t1, 1024
copy:   lw    t3, 0(a0)
        sw    t3, 0(t0)
        addiu a0, a0, 4
        addiu t0, t0, 4
        addiu t1, t1, -1
        bnez  t1, copy
        nop
        sll   t3, s6, 8
        or    t3, t3, s6
        li    t0, 0xBFC007E4              # PIF RAM, bytes 24 to 27
        sw    t3, 0(t0)
        li    t0, SI_BASE
        sw    zero, 0x18(t0)              # the write's SI interrupt
        li    t9, 0xA4000040

# ---------------------------------------------------------------------
# Both: the registers, and away.
# ---------------------------------------------------------------------
leave:  move  s3, zero                    # the ROM type
        move  s5, zero                    # the reset type
        move  s7, zero
        li    sp, 0xA4001FF0
        move  at, zero
        move  v0, zero
        move  v1, zero
        move  a0, zero
        move  a1, zero
        move  a2, zero
        move  a3, zero
        move  t0, zero
        move  t1, zero
        move  t2, zero
        move  t3, zero
        move  t4, zero
        move  t5, zero
        move  t6, zero
        move  t7, zero
        move  s0, zero
        move  s1, zero
        move  s2, zero
        move  t8, zero
        move  k0, zero
        move  k1, zero
        move  gp, zero
        move  fp, zero
        move  ra, zero
        jr    t9
        move  t9, zero
