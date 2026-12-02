; ipl.s — the sound processor's loader, written for this repository.
;
; A Super Nintendo's sound module has 64 bytes of mask ROM at $FFC0 that
; run at reset and let the main processor upload a program through the
; four ports. That ROM is somebody's firmware and is not here. **This is
; not a copy of it and was not written from it**: it was written from the
; public description of what the *main processor* sees on the four ports
; (the SNESdev wiki's "Booting the SPC700"; docs/snes.md §3.7), to fit
; the same 64 bytes. It is assembled by tests/ip_snes_apu.rs with the
; opcode matrix in tests/spc700_asm, and the test checks that
; ip/audio/snes_apu/rtl/snes_apu_ipl.v holds exactly these bytes.
;
; The handshake, from the main processor's side:
;
;   1. wait until port 0 reads $AA and port 1 reads $BB;
;   2. write a destination address to ports 2 and 3, something that is
;      not zero to port 1, and $CC to port 0; wait for port 0 to read $CC;
;   3. for each byte: the byte to port 1, then its index within the
;      block — 0, 1, 2 ... — to port 0; wait for port 0 to read the
;      index;
;   4. to go on: an address to ports 2 and 3, a byte to port 1, and to
;      port 0 a value that is not zero and is at least two more than the
;      last index; wait for port 0 to read it. If the byte in port 1 was
;      not zero this starts another block at that address — back to 3 —
;      and if it was zero the loader jumps to the address.
;
; What this loader does that the description does not ask for, because
; the public documentation says the original does and a program may lean
; on it: the stack pointer is $EF, and $01 to $EF of page zero are
; cleared. What it leaves behind when it jumps: A = 0, X = 0, Y = the
; last value echoed, SP = $EF, the entry address at $00 and $01, the
; boot ROM still mapped. **A program that depends on any other register
; value, that reads these bytes, or that jumps into the middle of them
; will not find the original here** (docs/snes.md §3.7).
;
; How it tells a byte from a command. Between two bytes port 0 still
; holds the index it was last sent, which is one less than the index Y
; that is wanted next. So Y minus port 0 is zero for the next byte, one
; while nothing has arrived, and negative — the wanted index is the
; smaller — once the main processor has written "at least two more".
; After a command the next block's first index is 0 again, which the
; command's own value must not be mistaken for: so the first byte of a
; block is waited for by equality alone, and a command's value may not
; be zero.

        .org $FFC0

reset:  mov  x, #$EF
        mov  sp, x
        mov  a, #$00
clear:  mov  (x), a             ; $EF down to $01
        dec  x
        bne  clear              ; and X is zero from here on

        mov  $F4, #$AA          ; ready
        mov  $F5, #$BB
start:  cmp  $F4, #$CC
        bne  start

; A command: an address in ports 2 and 3, a flag in port 1, and the value
; in port 0 to be echoed.
cmd:    movw ya, $F6
        movw $00, ya
        mov  y, $F4
        mov  a, $F5
        mov  $F4, y             ; the echo; a store changes no flag
        bne  block              ; port 1 was not zero: more data
        jmp  [!$0000+x]         ; it was zero: run what was sent

; A block: bytes at ($00) + Y, Y counting from zero.
block:  mov  y, $F4
        bne  block              ; until the first index, which is zero
next:   cmp  y, $F4
        bne  other
        mov  a, $F5             ; the index wanted: take the byte
        mov  $F4, y
        mov  [$00]+y, a
        inc  y
        bne  next
        inc  $01                ; 256 bytes in: the next page
        bne  next
other:  bpl  next               ; the old index still: nothing has come
        bra  cmd                ; a larger one: a command

        .org $FFFE
        .word reset
