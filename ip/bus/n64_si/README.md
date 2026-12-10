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

## The optional joybus devices

Three devices are built behind parameters that all default to **0**.
With every one off, this block is byte-for-byte the one above — the
save-state vector, the reply path and every register are unchanged, and
each existing test is untouched — so a console that leaves them off pays
nothing. (The fabric proof of this is in the commit that added them:
features-off places and routes to the same 501 LUT6, 199 flip-flops as
master, and features-on to the figures below.)

| Parameter | |
|---|---|
| `PAD2` | 1: a second standard controller, on **channel 1** |
| `EEPROM` | 1: a 4 Kbit EEPROM, 2: a 16 Kbit EEPROM, on **channel 4** |
| `RTC` | 1: a joybus real-time clock, on **channel 4** |

Each is a joybus device reached through the same copy / announce / copy
path as the first controller. They are written from the n64brew wiki's
*Joybus Protocol* page as the rest of this block was; **no emulator's or
other core's source was read.**

**The second controller** (`PAD2`) is the one this block's own README
and the console's note as missing. It has its own `pad2_*` wires, in the
shape of the first controller's, and answers `00`/`FF` with `05 00 02`
and `01` with its four state bytes — the same code, selected by channel.

**The EEPROM** (`EEPROM`) is the standard N64 save device, on the
cartridge's joybus channel. It answers:

| Command | TX | RX | |
|---|---|---|---|
| `00`/`FF` | 1 | 3 | status: `00`, the type byte (`80` at 4 Kbit, `C0` at 16 Kbit), `00` |
| `04` | 2 | 8 | read: the eight bytes of the block whose number is the second TX byte |
| `05` | 10 | 1 | write: the eight TX bytes after the block number are stored; one status byte `00` out |

4 Kbit is 64 eight-byte blocks, 16 Kbit is 256. The contents live in an
inferred RAM. **They are not battery-backed here** — a real cartridge's
EEPROM keeps its bytes with the power off, and persisting them across a
power cycle is a board's or a save-state's job, not this block's. The
EEPROM's own bytes are not yet on the save-state port either (the
save-state vector and this device are independent parameters; joining
them is future work).

**The RTC** (`RTC`) is the clock some carts carry, on channel 4 too. It
answers `06` (status: `00 10 00`, TX 1 RX 3), `07` (read a block: eight
data bytes and a trailing status byte, TX 2 RX 9) and `08` (write a
block: ten TX bytes in, one status byte out). Three eight-byte blocks are
held in flip-flops. **The clock does not advance** — there is no time
source in a sans-I/O block — so a block reads back what was last written
to it. The `00 10 00` identity is a **reading of the wiki, not measured**
against a second source, unlike the EEPROM's and controller's identity
words, which are widely attested.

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
* **Channels 1 to 4, by default.** A second controller (`PAD2`), the
  save EEPROM (`EEPROM`) and the RTC (`RTC`) are built behind the
  parameters above; with them off, as they ship, channels 1 to 4 answer
  nothing. Channels 2 and 3 have no controller even with `PAD2`, and the
  EEPROM is not battery-backed ("The optional joybus devices").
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
| `a_second_controller_answers_on_channel_1` | the second controller's identity and state on channel 1, its own wires, and that channel 0 is unaffected | that the two share no code path by accident — both run the one controller block |
| `eeprom_4k_holds_and_returns_its_blocks`, `eeprom_16k_…` | the EEPROM's type byte (asserted as the fixed `80`/`C0`), a block written and read back, several blocks kept independent (so a write to the wrong block is caught on read), an unwritten block, the highest block of the part | persistence across power — there is none here; whether a real part's unwritten bytes are `00` (they are `FF`) |
| `rtc_status_and_blocks_hold_what_is_written` | the RTC's command framing (06/07/08 lengths), the three blocks held and read back, the status identity `00 10 00` | time advancing — it does not here; and the `00 10 00` word is the RTL's own reading (author-shared oracle), not independently attested as the EEPROM's and controller's are |

**EEPROM and controller identity words are asserted as fixed, documented
constants** (`05 00 02`, `00 80 00`, `00 C0 00`), independent of the
model, since they are widely attested. The read/write round-trips are
held to a Rust model record-for-record, but that model and the RTL were
written by one reader from one wiki — the shared-oracle caveat this
block's last paragraph already names. The RTC's `00 10 00` is weaker
still: it is quoted, not measured.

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
