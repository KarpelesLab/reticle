# n64_si — the Nintendo 64's Serial Interface, the PIF's RAM, and a controller

On a console the SI is a serial link from the RCP to another chip, the
PIF, and the PIF talks to four controller ports and the cartridge over
one wire each, the joybus. **Neither wire is here.** What software can
see through them is here: the SI's registers and its two 64-byte
copies, the PIF's RAM and what the PIF does with its last byte, the
joybus frame the PIF executes, and the bytes one standard controller
answers with. It is part of step 5 of
[`docs/n64.md`](../../../docs/n64.md).

It was written from the n64brew wiki's *Serial Interface*, *PIF-NUS* and
*Joybus Protocol* pages. **No emulator's source and no other core's
source was read**, and neither was the disassembly of the PIF's own
firmware that the PIF-NUS page links to.

## The controller's wires

One controller, on channel 0 — the console's first port — while
`pad_present` is high.

| Input | |
|---|---|
| `pad_present` | a controller is plugged in |
| `pad_buttons[15:0]` | a wire a button, high when pressed, in the order the controller sends them |
| `pad_x[7:0]` | the stick's X, two's complement, **positive to the right** |
| `pad_y[7:0]` | the stick's Y, two's complement, **positive when pushed away from the player, up** |

| Bit | Button | Bit | Button |
|---|---|---|---|
| 15 | A | 7 | not a button: ignored |
| 14 | B | 6 | not a button: ignored |
| 13 | Z | 5 | L |
| 12 | Start | 4 | R |
| 11 | D-pad up | 3 | C up |
| 10 | D-pad down | 2 | C down |
| 9 | D-pad left | 1 | C left |
| 8 | D-pad right | 0 | C right |

The order is the bit order of the diagram on the wiki's Joybus page: "A
B Z S dU dD dL dR, RST, LT RT cU cD cL cR, X-Axis, Y-Axis". **The
stick's sign is recalled and not cited**: the page says each axis is
"a Two's Complement byte, giving a decimal value ranging from -128 to
+127" and not which way is positive. Up and right positive is what
N64 software is written for, as far as this reader knows, and is the
one fact on this page that no document was found for.

**A USB HID host whose Y is negative when the stick is pushed away
must negate it** before these wires — taking care that −128 has no
negation in eight bits. The wiki adds that "a standard controller may
not reach the full range due to physical limitations", so software may
expect less than ±127 at the stops; scaling a full-range HID axis down
is the board's choice and is not done here.

L, R and Start held together are reported as the controller reports
them: "RST is One, Start becomes Zero". The stick's recalibration that
goes with it on a real controller has no meaning for wires that are
already absolute.

## The registers

At `0480_0000` on the register port of `docs/n64.md` §3.2.

| Offset | Register | |
|---|---|---|
| 00 | `SI_DRAM_ADDR` | 24 bits |
| 04 | `SI_PIF_AD_RD64B` | a write copies PIF RAM to RDRAM at `SI_DRAM_ADDR`, **after executing the joybus frame** |
| 08 | `SI_PIF_AD_WR4B` | writes dropped |
| 10 | `SI_PIF_AD_WR64B` | a write copies 64 bytes of RDRAM into PIF RAM |
| 14 | `SI_PIF_AD_RD4B` | writes dropped |
| 18 | `SI_STATUS` | read: DMA busy (0), DMA error (3), interrupt (12). Any write clears the interrupt |

The interrupt (`irq`) is raised when a copy ends, and "direct writes to
the memory mapped areas cause interrupts on the VR4300, exactly like DMA
transfers". DMA error is set by a copy asked for while one is running —
"overlapping DMA requests" — and, as on the part, only a reset clears
it. After a copy out `SI_DRAM_ADDR` "points to the last word in RDRAM
that was written to".

## PIF RAM and the command byte

The sixteen words the processor sees at `1FC0_07C0`, on the `pif_*`
port. The last byte is the command byte: "as soon as it sees a bit
going to 1 in the command byte, it performs the requested function and
then turns off the bit". Here that happens after every write of the
RAM, by the processor or by a copy.

| Bit | While booting | After |
|---|---|---|
| 01 | a joybus frame is in the RAM: remembered, cleared | the same |
| 02 | the CIC's challenge: **not built**, left set | the same |
| 08 | "Terminate boot process": cleared, and the boot is over | a flag of the frame: left alone |
| 10 | "ROM lockout": `rom_lock` rises and stays, cleared | left alone |
| 20 | "Acquire checksum": cleared, and 80 set | left alone |
| 40 | "Run checksum": cleared; nothing can fail it | left alone |

The wiki gives 01 as a command of "run mode" only. It is accepted here
before 08 has been seen too, because a program started by this
repository's boot stub may never send 08, and should still find its
controller. That is a leniency, chosen.

There is **no five-second watchdog**: a program that never sends 08 is
not frozen for it.

## The joybus frame

Executed each time PIF RAM is copied out, once a frame has been
announced — "it is perfectly valid to write a new frame to PIF-RAM
once, and then execute it multiple times". From byte 0, for channels 0
to 4:

| Byte | |
|---|---|
| `00` | skip this channel |
| `FD` | reset this channel's device: here, skip it |
| `FE` | the frame ends |
| `FF` | nothing |
| anything else | `TX`, then `RX`, `TX & 3F` bytes to send, `RX & 3F` bytes of room for the answer |

Bit 7 of `TX` skips the handshake and leaves its bytes alone. The top
two bits of `RX` are cleared and then set as the PIF sets them: **80**
"if the handshake failed because no device appears to be connected",
**40** when the device answered with fewer bytes than there was room
for. A handshake that would run past the RAM's end ends the frame.

The controller answers `00` and `FF` with `05 00 02` — "0x0500 ...
Controller", and 2 for "an accessory is currently not inserted" — and
`01` with its four bytes of state. Any other command gets no answer,
which is bit 40.

## What is not done

* **The wires**, and so time. A copy takes as long as RDRAM takes (32
  one-word transactions each way), a direct write is done when it is
  answered rather than "asynchronously", and `SI_STATUS`'s I/O busy is
  never set. The two flag bits of the command byte that change the
  wire's timing do nothing.
* **Parsing when announced.** The PIF parses a frame when 01 is
  written and keeps pointers; this parses when it executes. A frame
  whose bytes are changed afterwards without a new 01 is executed as
  changed.
* **Channel order.** The PIF runs channel 4 first; with no wire the
  order cannot be seen.
* **Channels 1 to 4**: no second controller, and on channel 4 no
  EEPROM and no real-time clock, so a program that saves there finds
  nothing.
* **Accessories**: no Controller Pak, no Rumble Pak; commands 02 and
  03 are not answered.
* **The CIC's challenge**, the reset button, the watchdog.
* **`SI_PIF_AD_WR4B` and `SI_PIF_AD_RD4B`**, which the wiki calls
  "basically broken" and unneeded.
* **The address written to the two copy registers.** The copy is always
  the whole of PIF RAM; a console would read the PIF ROM through the
  same register.
* **An odd `SI_DRAM_ADDR`**: bit 0 is ignored, and RDRAM above 8 MiB
  wraps.

## What the tests would and would not catch

`tests/ip_n64_si.rs`, the block alone on the compiled simulator.

| Test | Catches | Does not catch |
|---|---|---|
| `pif_ram_reads_back_and_a_write_interrupts` | byte order of the RAM, the write's interrupt and its clearing | |
| `a_frame_is_executed_when_the_ram_is_read_back` | a frame's bytes in the wrong place, a missing or spurious error bit, bytes changed that should be left, the frame not re-executed | |
| `escapes_move_through_the_channels` | each escape, and a handshake that does not fit | whether a handshake may reach the command byte: the wiki does not say, and here it may |
| `the_pad_wires_are_the_controllers_bits` | each button's bit, the stick's bytes, RST, the identity, a short answer, an unknown command, a controller unplugged between two reads | the stick's sign, which is this page's and nobody else's |
| `the_command_byte_is_acted_on_and_cleared` | each command bit, booting and after | |
| `the_registers_and_an_overlapping_copy` | the busy bit, DMA error, the address after a copy | |

Broken on purpose, all nine caught: no no-device bit; a controller on
every channel; RST not made and wires 7 and 6 passed through; the
checksum not acknowledged; the address four too far; FD treated as a
handshake; no timeout bit; no ROM lockout; a handshake off the end run.

One reader wrote the RTL and the tests from three pages of one wiki.
The console's own test adds a program that builds a frame, copies it
both ways and compares the answer with the wires.

## Resources

On the XC7A100T at grade 2, alone: 501 LUT6, 199 flip-flops, and the
RAM in eight RAM64X1S.
