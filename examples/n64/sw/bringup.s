# Original diagnostic cartridge. The unmodified boot stub starts this
# 4 KiB image in DMEM at A4000040 with boot_ipl3 high. The loader supplies
# zeroes after the first KiB. Keep code and display list within that KiB.
        .equ  RAM,  0x1000
        .equ  FB,   0x00100000
base:   .word 0x80371240, 0, 0, 0
        .word 0, 0, 0, 0
        .ascii "RETICLE COLOR BARS  "         # 20-byte cartridge title
        .word 0, 0, 0

start:  b     copy
        nop

# Three 80-pixel bands from RDRAM. XBUS draws the fourth below.
list:   .word 0x3F10013F, FB              # SET_COLOR_IMAGE, 16 bits
        .word 0x2D000000, 0x00500004      # SET_SCISSOR, 320 x 1
        .word 0x2F300000, 0               # fill mode
        .word 0x37000000, 0xF801F801      # red
        .word 0x3613C000, 0x00000000      # x = 0..79
        .word 0x37000000, 0x07C107C1      # green
        .word 0x3627C000, 0x00140000      # x = 80..159
        .word 0x37000000, 0x003F003F      # blue
        .word 0x363BC000, 0x00280000      # x = 160..239
        .word 0x29000000, 0               # SYNC_FULL
endlist:

# Fetch the cartridge again through PI DMA. Execute the copy in cached
# RDRAM so an instruction-fetch failure cannot print a passing signature.
copy:   li    t0, 0xA4600000
        li    t1, RAM
        sw    t1, 0(t0)
        li    t1, 0x10000000
        sw    t1, 4(t0)
        li    t1, 1023
        sw    t1, 12(t0)
busy:   lw    t1, 16(t0)
        andi  t1, t1, 1
        bnez  t1, busy
        nop
        li    t1, 2
        sw    t1, 16(t0)
        li    t1, 0x80000000 + RAM + (draw - base)
        jr    t1
        nop

draw:   li    t0, 0xA4100000
        li    t1, RAM + (list - base)
        sw    t1, 0(t0)
        li    t1, RAM + (endlist - base)
        sw    t1, 4(t0)
        li    t0, 0xA4300000
wait:   lw    t1, 8(t0)                   # MI_INTERRUPT.DP
        andi  t1, t1, 0x20
        beqz  t1, wait
        nop
        li    t1, 0x0800
        sw    t1, 0(t0)                   # acknowledge DP

# A second list straddles the end of SP DMEM. The first word occupies
# its last eight bytes, then the other two replace the cartridge header.
        li    t0, 0xA4000000
        li    t1, 0x37000000              # white
        sw    t1, 0xFF8(t0)
        li    t1, 0xFFFFFFFF
        sw    t1, 0xFFC(t0)
        li    t1, 0x364FC000              # x = 240..319
        sw    t1, 0(t0)
        li    t1, 0x003C0000
        sw    t1, 4(t0)
        li    t1, 0x29000000              # SYNC_FULL
        sw    t1, 8(t0)
        sw    zero, 12(t0)
        li    t0, 0xA4100000
        li    t1, 2
        sw    t1, 12(t0)                  # set XBUS
        li    t1, 0xFF8
        sw    t1, 0(t0)
        li    t1, 0x1010                  # DPC_END does not wrap
        sw    t1, 4(t0)
        li    t2, 0xA4300000
wait_x: lw    t1, 8(t2)
        andi  t1, t1, 0x20
        beqz  t1, wait_x
        nop
        li    t1, 0x0800
        sw    t1, 0(t2)
        lw    t1, 12(t0)
        li    t2, 0x81                    # CBUF_READY | XBUS
        bne   t1, t2, bad
        nop
        lw    t1, 8(t0)
        li    t2, 0x1010                  # DPC_CURRENT
        bne   t1, t2, bad
        nop

# Check a word of each band through the uncached CPU bus.
        li    t0, 0xA0000000 + FB
        lw    t1, 0(t0)
        li    t2, 0xF801F801
        bne   t1, t2, bad
        nop
        lw    t1, 160(t0)
        li    t2, 0x07C107C1
        bne   t1, t2, bad
        nop
        lw    t1, 320(t0)
        li    t2, 0x003F003F
        bne   t1, t2, bad
        nop
        lw    t1, 636(t0)
        li    t2, 0xFFFFFFFF
        bne   t1, t2, bad
        nop

# NTSC line and field settings from tests/ip_n64_vi.rs. Each source
# pixel appears twice across the line. Y_SCALE = 0 reuses the same row.
        li    t0, 0xA4400000
        li    t1, FB
        sw    t1, 4(t0)
        li    t1, 320
        sw    t1, 8(t0)
        li    t1, 0x00050039
        sw    t1, 0x14(t0)
        li    t1, 3                       # two blank lines to latch V_START
        sw    t1, 0x18(t0)
        li    t1, 3093
        sw    t1, 0x1C(t0)
        li    t1, 0x006C02EC
        sw    t1, 0x24(t0)
        li    t1, 0x002501FF
        sw    t1, 0x28(t0)
        li    t1, 0x200
        sw    t1, 0x30(t0)
        sw    zero, 0x34(t0)
        li    t1, 2
        sw    t1, 0(t0)
second: lw    t1, 0x10(t0)                # wait for VI_CURRENT to leave 0
        beqz  t1, second
        nop
field:  lw    t1, 0x10(t0)                # first wrap latches the active region
        bnez  t1, field
        nop
        li    t1, 525                     # full NTSC fields from now on
        sw    t1, 0x18(t0)
        li    t2, 0x4E36340A              # "N64\n"
        b     send
        nop
bad:    li    t2, 0x4641494C              # "FAIL"
send:   li    t0, 0xB3FF0000              # IS-Viewer
        sw    t2, 0x20(t0)
        li    t3, 0xA4600000
idle:   lw    t1, 16(t3)                  # PI_STATUS.IO_BUSY
        andi  t1, t1, 2
        bnez  t1, idle
        nop
        li    t1, 4
        sw    t1, 0x14(t0)
done:   b     done
        nop
