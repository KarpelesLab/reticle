# A USB device controller for a processor

`usb_device_regs` is a USB 2.0 **full-speed device at the level of
packets**, behind a ULPI transceiver, with a set of registers a processor
drives. The hardware is the part of a device that has to answer inside the
bus's turnaround and so cannot be software: the address match, the data
toggles, ACK, NAK and STALL, and the packet buffers. Everything above a
packet — enumeration, descriptors, classes — is the processor's, and none
of it is in this block.

It is the other way to be a device from
[`usb_device_ulpi`](../usb_device_ulpi/README.md) and
[`usb_cdc_acm`](../usb_cdc_acm/README.md), which answer the standard
requests themselves from descriptors fixed when they are built and hand a
design a stream of bytes. Those want no processor. This wants one, and in
exchange the device is whatever its software says it is.

**Nothing here has run on a part.** Everything this page calls CHECKED is
checked in simulation, against a model of a transceiver and of a host
written in [`tests/ulpi_device_phy`](../../../tests/ulpi_device_phy/mod.rs)
from the same documents as the block; §10 says what that establishes and
what it does not. The Link underneath, `usb_ulpi_link`, has enumerated on
a part in `usb_device_ulpi` (that package's README §11); the one thing
this block asks of it that no part has been asked is the pull-up under a
signal (§6).

What the specification says is cited by section of the *Universal Serial
Bus Specification, Revision 2.0* and the *UTMI+ Low Pin Interface
Specification, Revision 1.1*. The sections are the ones the library's
other USB blocks were read from; **the text was not read again for this
block**, so a section number here is a pointer and not a quotation.

---

## 1. What is in it

| Module | Clock | What it is |
|---|---|---|
| `usb_device_regs` | both | the top: the registers on a request/ready port in the processor's clock |
| `usb_device_regs_core` | `clk60` | the device: the Link, the packet decoder, the engine, the buffers, the registers on a strobe |
| `usb_device_regs_xing` | both | one request and its answer between two clocks |
| `usb_ulpi_link` | `clk60` | the ULPI bus, from `usb_device_ulpi`, with `SOFT_CONNECT = 1` |
| `usb_pkt_rx` | `clk60` | a packet decoded and its CRC checked, from `usb_device_fs`, as it is |
| `cdc_sync` | — | the two-flop synchroniser, from `ip/util` |

Five endpoints, and no others:

| Endpoint | Buffer | |
|---|---|---|
| 0 OUT | 64 bytes | control; a SETUP's eight bytes are kept apart, in their own register |
| 0 IN | 64 bytes | control |
| `BULK_OUT_EP` (1) | 64 bytes | bulk |
| `BULK_IN_EP` (1) | 64 bytes | bulk |
| `INT_IN_EP` (2) | none | interrupt IN that answers NAK, always: an endpoint a class must declare and has nothing to say on, such as a serial port's notifications |

### Ports

| Port | Dir | Clock | |
|---|---|---|---|
| `clk` | in | | the processor's clock |
| `rst_n` | in | async | the one reset, active low; each clock's half is released on its own edge |
| `req`, `we`, `addr[8]`, `wdata[64]`, `be[8]` | in | `clk` | the request, held until `ready` |
| `rdata[64]`, `ready` | out | `clk` | the answer; `ready` for one clock |
| `irq_data` | out | `clk` | a packet has moved: IPEND bits 4:0, enabled |
| `irq_state` | out | `clk` | the bus has changed state: IPEND bits 11:8, enabled |
| `clk60` | in | | the transceiver's 60 MHz |
| `hold` | in | any | high: off the bus, every ULPI output released (§7) |
| `active` | out | `clk60` | high while this block has the transceiver |
| `ulpi_data_i[8]`, `ulpi_dir`, `ulpi_nxt` | in | `clk60` | from the transceiver |
| `ulpi_data_o[8]`, `ulpi_data_oe`, `ulpi_stp`, `ulpi_rst_n` | out | `clk60` | to the transceiver; the three-state buffers are the design's |

### Parameters

| Parameter | Default | |
|---|---|---|
| `CDC` | 1 | 1: `clk` is any clock. 0: `clk` and `clk60` are one net, and no crossing is built |
| `BUS_TIMEOUT` | 1024 | clocks of `clk` an access waits for `clk60` before it reads zero (§5); 0 waits for ever |
| `TURNAROUND` | 9 | clocks of idle bus before an answer: twelve from the receive command that reports J, where ULPI 1.1 Table 10 allows 7 to 18 |
| `SUSPEND_CYCLES` | 180 000 | clocks of idle bus that are a suspend: 3 ms |
| `BULK_OUT_EP`, `BULK_IN_EP` | 1, 1 | the bulk pair's endpoint numbers, 1 to 15; they may be equal |
| `INT_IN_EP` | 2 | the endpoint that NAKs; 0 for none. Must differ from `BULK_IN_EP` |
| `RESET_CYCLES`, `SE0_CYCLES`, `LINE_TRIES`, `VENDOR_ADDR`, `VENDOR_DATA` | | `usb_ulpi_link`'s, which says what each is |

---

## 2. The registers

Sixty-four bits each, one every eight bytes of a 256-byte window. `addr`
bits 2:0 are not looked at: a register is its doubleword. Everything but
the endpoint numbers in ID, the second half of SETUP and the second four
bytes of a data register is in the low word, for a processor whose loads
are 32 bits.

| Offset | Name | Access | |
|---|---|---|---|
| `00h` | ID | R | see below |
| `08h` | CTRL | R/W | see below |
| `10h` | STAT | R | see below |
| `18h` | IPEND | R, write 1 clears | see below |
| `20h` | IENABLE | R/W | the same bits as IPEND: which raise an interrupt line |
| `28h` | SETUP | R | the last SETUP's eight bytes, the first in bits 7:0 |
| `30h` | EP0_OUT | R/W | endpoint 0 OUT's control register |
| `38h` | EP0_OUT_DATA | R | its bytes |
| `40h` | EP0_IN | R/W | endpoint 0 IN's control register |
| `48h` | EP0_IN_DATA | W | its bytes |
| `50h` | BULK_OUT | R/W | the bulk OUT endpoint's control register |
| `58h` | BULK_OUT_DATA | R | its bytes |
| `60h` | BULK_IN | R/W | the bulk IN endpoint's control register |
| `68h` | BULK_IN_DATA | W | its bytes |
| `70h` to `F8h` | — | | **free**: eighteen registers that read zero and ignore writes (§11) |

`be` matters in four places and nowhere else. CTRL, IENABLE and IPEND are
written by byte lane, the buffers' control registers want lane 1 for
anything but a length, and a data register moves as many bytes as the
access has lanes.

**ID** (R).

| Bits | |
|---|---|
| 31:0 | `5553_4244h`, "USBD" |
| 35:32 | `BULK_OUT_EP` |
| 39:36 | `BULK_IN_EP` |
| 43:40 | `INT_IN_EP` |
| 55:48 | the version of this table: 1 |

No register of a live controller reads zero here, so a zero is a
controller whose transceiver gives it no clock (§5).

**CTRL** (R/W; `0` at reset).

| Bits | | |
|---|---|---|
| 0 | RUN | the 1.5 kΩ pull-up on D+. 0: detached, and the device's state is what a bus reset leaves (§4) |
| 14:8 | ADDR | the device's address. A bus reset, RUN = 0 and `hold` make it 0 |
| 16 | CLR_OUT | write 1: the bulk OUT endpoint's toggle to DATA0. Reads 0 |
| 17 | CLR_IN | write 1: the bulk IN endpoint's toggle to DATA0. Reads 0 |

The whole register is one write: software that sets an address writes
RUN with it.

**STAT** (R).

| Bits | | |
|---|---|---|
| 0 | PHY_READY | the transceiver is configured and answering |
| 1 | RESET | the host is holding the bus in reset now |
| 2 | SUSPENDED | the bus has been idle for 3 ms |
| 3 | HELD | `hold` is keeping the block off the bus |
| 5:4 | VBUS | VbusState of the last receive command (ULPI 1.1 Table 7): 0 below SessEnd, 1 below SessValid, 2 below VbusValid, 3 VBUS valid |
| 7:6 | LINE | LineState of the last receive command: bit 6 is D+ |
| 26:16 | FRAME | the number in the last start of frame |

LINE moves with every packet, the device's own included; it is for
looking at a bus that is not working.

**IPEND** (R; write 1 clears) and **IENABLE** (R/W).

| Bit | | Line | Set when |
|---|---|---|---|
| 0 | SETUP | `irq_data` | a SETUP was taken: its bytes are in SETUP |
| 1 | EP0_OUT | `irq_data` | endpoint 0 OUT took a packet |
| 2 | EP0_IN | `irq_data` | the host acknowledged endpoint 0 IN's packet |
| 3 | BULK_OUT | `irq_data` | the bulk OUT endpoint took a packet |
| 4 | BULK_IN | `irq_data` | the host acknowledged the bulk IN endpoint's packet |
| 8 | BUS_RESET | `irq_state` | a bus reset began |
| 9 | SUSPEND | `irq_state` | the bus went idle for 3 ms |
| 10 | RESUME | `irq_state` | anything on the pair after that |
| 11 | STAT_CHG | `irq_state` | PHY_READY, RESET, SUSPENDED, HELD or VBUS changed |
| 16 | HEARD | none | a whole packet arrived from a host, whatever and whoever for, a start of frame included |

`irq_data` is high while any of bits 4:0 is set in both; `irq_state`, bits
11:8. HEARD has no bit in IENABLE and raises nothing: it is for software
that wants to know whether there is a host talking at all. An event in
the clock of the write that clears its bit stays set.

**A buffer's control register** (the four are alike).

| Bits | | Read | Write |
|---|---|---|---|
| 6:0 | LEN | OUT: the length of the packet it holds, 0 with none. IN: the length last armed | IN, with ARM: the packet's length, 0 to 64 (more is 64). OUT: ignored |
| 8 | ARM | armed | 1: arm. OUT: the buffer is empty and the next OUT is taken. IN: the bytes written are the packet and the next IN is answered with it |
| 9 | STALL | stalled | 1: stall |
| 10 | FULL | OUT: a packet waits to be read. IN: 0 | — |
| 12 | DISARM | 0 | 1: take the arm back |
| 13 | UNSTALL | 0 | 1: end the stall |

ARM and STALL are set by writing 1 to them and cleared by writing 1 four
bits up, so no write needs the register read first. **Any write** puts the
buffer's byte pointer back at 0, and so does the hardware when it takes a
packet into an OUT buffer and when a SETUP or a reset clears endpoint 0.
ARM falls by itself: on an OUT buffer when a packet is taken (FULL rises),
on an IN buffer when the host acknowledges the packet.

**While IPEND.SETUP is set, ARM and STALL on endpoint 0 are refused.**
What software is writing then was decided before it knew of the SETUP and
would answer the new request with the old one's data. So a handler clears
IPEND.SETUP *first*, then reads SETUP, then arms; if another SETUP arrives
in between, its arm is refused and it comes round again for the new one.
CHECKED: `a_setup_locks_endpoint_zero_until_it_is_acknowledged`, and
without the lock `an_unlocked_endpoint_zero_is_caught` sees the host sent
the old request's data.

**A buffer's data register.** An access moves one byte for each byte lane
from lane 0: a byte, halfword, word or doubleword access moves 1, 2, 4 or
8, the first in bits 7:0, and one that does not begin at lane 0 moves
none. A read of an OUT buffer takes the bytes from
the pointer on, and a byte past the packet's end is zero, not what an
earlier packet left; a write to an IN buffer puts them from the pointer
on, and one past the 64th is dropped. Reading an IN buffer or writing an
OUT one does nothing and reads zero.

### What software does

```
attach          IENABLE = what it wants; CTRL = RUN
a bus reset     (BUS_RESET) forget the address and the configuration
a SETUP         IPEND = SETUP; read SETUP; then one of
  IN data       write EP0_IN_DATA, EP0_IN = ARM | n; EP0_OUT = ARM (status)
                on EP0_IN: the next packet, or nothing more
  OUT data      EP0_OUT = ARM; on EP0_OUT: read LEN and EP0_OUT_DATA,
                arm again or EP0_IN = ARM | 0 (status)
  no data       EP0_IN = ARM | 0 (status)
  refused       EP0_IN = STALL; EP0_OUT = STALL
SET_ADDRESS     on the EP0_IN of its status stage: CTRL = RUN | ADDR
bulk OUT        BULK_OUT = ARM; on BULK_OUT: read it, arm again
bulk IN         write BULK_IN_DATA, BULK_IN = ARM | n; on BULK_IN: the next
```

[`examples/rv64_soc/sw/usbdev.h`](../../../examples/rv64_soc/sw/usbdev.h)
is this table in C, and §9 is the stack on top of it.

---

## 3. What the hardware does with a packet

Each row against USB 2.0 chapter 8. CHECKED rows name the test in
[`tests/ip_usb_device_regs.rs`](../../../tests/ip_usb_device_regs.rs).

| A host sends | The device | USB 2.0 | Checked by |
|---|---|---|---|
| a token for another address, or for an endpoint that is not one of the five, or an OUT to the interrupt endpoint | nothing | §8.3.2 | `a_token_that_does_not_check_is_not_answered` |
| a token whose CRC5 does not check | nothing, and nothing changes | §8.4.6.1, §8.7.1 | the same |
| a data packet whose CRC16 does not check, or of more than 64 bytes, or with an error the transceiver reported | no handshake, nothing stored, no toggle moved | §8.4.6.3, §8.6.3 | `a_data_packet_that_does_not_check_is_not_answered` |
| SETUP and eight bytes | ACK, always; both of endpoint 0's toggles to DATA1, both its buffers disarmed and emptied, both its stalls ended, IPEND.SETUP | §8.4.6.4, §8.5.3, §8.6.1 | `control_transfers_enumerate_a_device`, `stalls_are_answered_and_setup_ends_endpoint_zeros` |
| SETUP and anything but eight good bytes | nothing | §8.4.6.4 | `a_data_packet_that_does_not_check_is_not_answered` |
| OUT and data, the endpoint stalled | STALL | §8.4.6.3 | `stalls_are_answered_…` |
| OUT and data with the last packet's toggle again | ACK, and the packet is dropped: no event, the buffer untouched, armed or not | §8.4.6.3, §8.6.4 | `a_repeated_toggle_is_acknowledged_and_dropped` |
| OUT and data, the buffer armed when the token came | ACK; the bytes and their length stored, FULL, the toggle moved, the event | §8.4.6.3, §8.6.2 | `short_and_empty_packets_keep_their_length` |
| OUT and data, the buffer not armed | NAK | §8.4.6.3 | `bulk_data_waits_for_the_software_with_nak` |
| IN, the endpoint stalled | STALL | §8.4.6.1 | `stalls_are_answered_…` |
| IN, the buffer armed | its packet, with the endpoint's toggle | §8.4.6.1 | `short_and_empty_packets_…` |
| … and then ACK | the buffer is free, the toggle moves, the event | §8.6.2 | `a_repeated_toggle_…` |
| … and then anything else, or nothing | nothing moves: the same packet goes out at the next IN | §8.6.4 | the same |
| IN, the buffer not armed; IN to the interrupt endpoint | NAK | §8.4.6.1 | `bulk_data_waits_…`, `stalls_are_answered_…` |

The order of the OUT rows is the specification's order of precedence, and
it is the order the block tests them in: a corrupted packet before a
stall, a stall before the toggle, the toggle before whether there is
room.

**When the answer goes.** `TURNAROUND` clocks of idle bus after the
packet it answers. ULPI 1.1 Table 10 gives a full-speed Link 7 to 18
clocks from the receive command that reports the pair back at J to its
transmit command, which is USB's two to six and a half bit times (§7.1.18)
counted in the interface's clock. At the default of nine it is **twelve**,
on every one of the 79 answers of `control_transfers_enumerate_a_device`
and the 98 of the processor's run (§9), and the transceiver model fails
any test in which one answer is outside the window. That is the model's
transceiver; `usb_device_ulpi` counts eleven or twelve at the same value
and has enumerated on a part with it.

An answer that cannot go out within `TURNAROUND + 48` clocks of the packet
is **not sent**: by then the host has stopped listening (16 bit times,
§7.1.19.1) and an answer on top of its next token would cost both.
CHECKED: `an_answer_that_would_be_late_is_not_sent`, with a transceiver
that reports J thirty clocks late (answered, twelve clocks after the
report) and eighty (not answered, and the packet still armed).

### Where this differs from chapter 8, on purpose

- **A SETUP's data packet is taken with either data PID.** §8.5.3 has it
  DATA0 always; the token has already said what the packet is, and a host
  that sent DATA1 would be refused for ever to no purpose.
- **Nothing times the gap between a token and its data packet.** §8.7.2
  has a device forget a token whose data has not begun within 16 to 18
  bit times. Here a token is forgotten when the next whole packet arrives,
  of any kind and for anyone. On a bus where a host sends nothing between
  a token and its data that is the same thing; a data packet that came
  late and alone after a good token would be taken where the
  specification has it ignored.
- **An endpoint the configuration has not enabled answers NAK**, not
  nothing: the bulk pair before SET_CONFIGURATION is two buffers nobody
  has armed. A host does not address an endpoint it has not configured.
- **A suspended device is not a low-power one.** SUSPENDED and the event
  are raised after 3 ms (§7.1.7.6) and that is all: the transceiver is
  left powered and its clock running, because the registers answer in
  that clock, and what the board draws from VBUS is the board's. There is
  no remote wake-up.
- **No isochronous endpoint**, so nothing here answers without a
  handshake, and no high or low speed.

---

## 4. Reset, suspend and resume

**A bus reset** is SE0 for `SE0_CYCLES` (2.5 µs, §7.1.7.5), from the
Link. While it lasts, and while RUN is 0, and while the transceiver is not
ready (which `hold` makes it): the address is 0, the four toggles are
DATA0, the four buffers are disarmed and empty, no endpoint is stalled,
no token is the device's, and nothing can be armed. BUS_RESET is set as
it begins and RESET in STAT says whether it is still going. RUN, IENABLE
and IPEND are not touched. CHECKED:
`a_bus_reset_in_the_middle_of_a_transfer`, between the two packets of a
data stage, with the bulk pair's toggles moved and a stall on it.

**Suspend.** The bus at J with no packet for `SUSPEND_CYCLES`. A host's
start of frame every millisecond is what keeps a device awake, and here
too: nine of them a thousand clocks apart, with the parameter at three
thousand, suspend nothing. **Resume** is anything at all on the pair
afterwards — K from the host, a packet, a reset. CHECKED:
`suspend_after_idle_and_resume`; the default is the arithmetic, in
`the_default_suspend_is_three_milliseconds`, and has not been run.

A device with its pull-up on and no host — a cable with nothing at the
other end — has an idle bus too, and is suspended after 3 ms. VBUS in
STAT is how software tells that from a host that has gone to sleep.

---

## 5. The bus, and the two clocks

The port is the request/ready port of `riscv_clint`, `riscv_plic`,
`uart16550` and `examples/rv64_soc`'s device windows (their READMEs, "The
bus"): `req` held with `we`, `addr`, `wdata` and `be` until an edge sees
`ready`, `rdata` valid while `ready` is high, one access at a time.
`rv64_soc_base`'s window gives twelve bits of address; this block takes
the low eight.

The device is in the transceiver's clock and a processor almost never is.
One primitive, `usb_device_regs_xing`, carries an access across and its
answer back:

```
clk     req ──► a_hold ═══════════════╗        a_ans ──► rdata, ready
                a_tgl ──┐             ║          ▲  ▲
                        │ 2 FF        ║ held     │  │ 2 FF
clk60                   └─► b_go      ╚═► b_req  │  └── b_tgl
                              └─► the register ──┴─► r_rdata (held)
```

A request toggle and an answer toggle, each through two flip-flops; the
words are not synchronised but **held still**: `a_hold` is loaded in the
clock its toggle flips and not again until the answer is home, and is
taken into `b_req` in the clock the far side first sees the toggle, at
least one whole period after it last changed. The answer comes back the
same way.

What an access costs, measured in
`the_crossing_at_unrelated_clock_ratios` with the transceiver at 60 MHz:

| The processor's clock | A register | A data register |
|---|---|---|
| 219 MHz | 23 clocks | 51 |
| 95 MHz | 13 | 25 |
| 60 MHz, another phase | 10 | 18 |
| 25 MHz | 7 | 11 |
| 10 MHz | 6 | 8 |
| `CDC = 0` | 3 | up to 11 |

About three clocks of each domain, and eight more of `clk60` for a data
register's bytes.

### Every signal that crosses, and what each needs

The names are the flattened design's, as the crossing analysis prints
them (`reticle`'s `timing::cdc`), with `CDC = 1`.
`the_crossings_are_the_ones_the_readme_lists` holds the block to exactly
this list.

| From | To | Bits | How | Constraint |
|---|---|---|---|---|
| `crossed.u_xing.a_tgl` (`clk`) | `crossed.u_xing.u_fwd.stage1_q` (`clk60`) | 1 | two flip-flops | no timing relation: a false path, or a clock group. `ASYNC_REG` on the pair where a tool has it |
| `crossed.u_xing.b_tgl` (`clk60`) | `crossed.u_xing.u_back.stage1_q` (`clk`) | 1 | two flip-flops | the same |
| `u_core.irq_data_q` (`clk60`) | `crossed.u_irq_data.stage1_q` (`clk`) | 1 | two flip-flops | the same |
| `u_core.irq_state_q` (`clk60`) | `crossed.u_irq_state.stage1_q` (`clk`) | 1 | two flip-flops | the same |
| `crossed.u_xing.a_hold` (`clk`) | `crossed.u_xing.b_req` (`clk60`) | 78 | held still, taken a period later | **a maximum delay of one `clk60` period**, 16.6 ns, on the data path alone (`set_max_delay -datapath_only`). Not a false path: a word that took longer than its toggle's synchroniser would be taken while it moved |
| `u_core.r_rdata` (`clk60`) | `crossed.u_xing.a_ans` (`clk`) | 64 | held still, taken a period later | **a maximum delay of one `clk` period**, the same way |
| `hold` (any) | `u_hold.stage1_q` (`clk60`) | 1 | two flip-flops | an input from anywhere: no relation |
| `rst_n` (async) | `rst_bus_q` (`clk`), `rst_phy_q` (`clk60`) | 1 each | asserted asynchronously, released through two flip-flops in each clock | recovery in each clock is the tool's own check on the second flip-flop |

Each of the first six begins at a flip-flop and ends at a flip-flop with
nothing between but, for the two words, the multiplexer that holds them.
The crossing analysis proves the four synchronisers by their shape. The
two words it reports as *unsynchronised*, which is what they are: what
makes them safe is when they are taken, and that is a property of the two
toggles the analysis does not follow. So the test holds them to being
those two and no third, and the simulation at six clock ratios is what
runs them — with no metastability in it, as in any simulation.

For Vivado, with the two clocks named `bus` and `ulpi`:

```tcl
set_max_delay -datapath_only 16.6 \
    -from [get_cells -hier -filter {NAME =~ *u_xing/a_hold_reg*}] \
    -to   [get_cells -hier -filter {NAME =~ *u_xing/b_req_reg*}]
set_max_delay -datapath_only [get_property PERIOD [get_clocks bus]] \
    -from [get_cells -hier -filter {NAME =~ *u_core/r_rdata_reg*}] \
    -to   [get_cells -hier -filter {NAME =~ *u_xing/a_ans_reg*}]
set_false_path -to [get_cells -hier -filter {NAME =~ *stage1_q_reg*}]
```

**QUOTED, not run**: no build of this block has been through Vivado, and
the cell names are what its synthesis usually makes of these registers.

For `reticle fpga`, which reads the same file (`--constraints x.xdc`),
those lines do less, and say so. **Run**, with the three lines given beside
the timing harness's own constraints (section 12's command, 2026-12-12):

- the two `set_max_delay` find their cells (64 at each end of the first)
  and are **kept and not applied**, a warning each: the flow's timing names
  a path by one of its ends, and cannot tell the paths between two sets of
  cells from the rest (`docs/timing.md`, "Maximum delays, and what else a
  path constraint may say"). Nor would one end do here: `-from` the held
  word alone would give its own hold multiplexer, in `clk`, the other
  clock's period;
- more to the point, the flow times **no path between two clocks** unless
  both are outputs of one clock manager, and `clk` and `clk60` are not:
  the transceiver makes its own. So the two words' paths are in no
  estimate, and nothing in the flow bounds them. With both clocks off one
  MMCM or PLL the pair can be given whole, `set_max_delay 16.6 -from
  [get_clocks bus] -to [get_clocks ulpi]`, which is applied;
- the `set_false_path -to` is applied, and between the two clocks changes
  nothing, those paths being untimed already;
- `[get_property PERIOD [get_clocks bus]]` is read where the same file
  makes the clock; with the clock in a `.rcf` beside it, the number is
  refused and the line not read, so write the period.

Until 2026-12-12 these lines were worse than unapplied on a large design:
reading and checking them took time quadratic in the design's cells, and a
large design sat at its constraints for minutes with nothing printed. They
are read in linear
time now (`tests/fpga_xdc.rs`,
`a_delay_between_filtered_cells_is_read_and_checked_in_linear_time`).

### A transceiver with no clock

A transceiver that is unpowered, held in reset by something else, or not
there gives no `clk60`, and an access that waited for it would stop the
processor. After `BUS_TIMEOUT` clocks of `clk` an access ends anyway: a
read with zero, a write with nothing written. The access that was given
up on is still out, and until it comes home every further access ends at
once the same way, so software sees ID read zero and knows. When the
clock returns the lost access completes — **a write that timed out is
then made**, late — and the registers answer again. CHECKED:
`a_dead_transceiver_clock_does_not_hang_the_bus`.

### The interrupts

Two levels, in `clk`. A write that clears the last pending bit of a line
has taken the line down by the clock its `ready` is seen, with the
crossing and without, so a handler that clears and returns is not
re-entered. CHECKED: `both_interrupts_and_their_enables`, every bit, at
the edge of the `ready`.

---

## 6. The pull-up

RUN is `usb_ulpi_link`'s `connect`, which this block is the first to use;
[`usb_device_ulpi`'s README §10](../usb_device_ulpi/README.md) has what
was added to the Link for it. RUN = 1 writes `45h` to Function Control
and RUN = 0 writes `49h`: OpMode non-driving and TermSelect 0, which
takes the pull-up off and leaves the transceiver configured, so VBUS and
LINE in STAT go on being true while the device is detached. The reset pin
is used once, at the start-up, and never to detach. CHECKED against the
model: `the_registers_are_what_the_table_says`. **MEDIUM** that `49h`
detaches a given part: it is a reading of ULPI 1.1 Table 41 and no part
has been asked.

A device that must not attach without VBUS reads VBUS and writes RUN; the
hardware does not decide it.

---

## 7. Sharing a transceiver: `hold`

A design in which a host core and this device share one transceiver —
one socket that is either — has two Links and one set of pins. `hold`
high takes this one off them:

- `usb_ulpi_link` and `usb_pkt_rx` are held in reset;
- `ulpi_data_oe` and `ulpi_stp` are low, `ulpi_data_o` is zero and
  `ulpi_rst_n` is high, so the two cores' outputs join with an OR, and an
  AND for the reset pin:

  ```verilog
  assign ulpi_data_o  = dev_data_o  | host_data_o;
  assign ulpi_data_oe = dev_data_oe | host_data_oe;
  assign ulpi_stp     = dev_stp     | host_stp;
  assign ulpi_rst_n   = dev_rst_n   & host_rst_n;
  ```

- **not one register of the transceiver is written**, on the way out or
  while held: whatever the other core set stays set;
- the device's state is what a bus reset leaves, STAT says HELD and not
  PHY_READY, STAT_CHG is raised, and the registers answer as ever. RUN is
  kept.

When `hold` falls the Link starts as from a reset — the reset pin, then
its register sequence — and attaches if RUN is set. `active` is `hold`
as the block has acted on it, two or three clocks later, for the design's
own multiplexer and for the other core's own hold. The other core must
be off the pins before `hold` falls; this block does not arbitrate.

CHECKED: `hold_releases_the_bus_and_writes_nothing` — held from reset, no
write and no reset pulse in three thousand clocks; let go, the start-up;
held again with an answer due, off the pins within three clocks and
nothing written after. **Not checked**: two cores on one model. No host
is built here.

---

## 8. What was changed in the library for it

- `usb_ulpi_link` gained `SOFT_CONNECT`, `connect`, `vbus_state` and
  `linestate`, in a commit of its own with
  [`tests/ip_usb_ulpi_link.rs`](../../../tests/ip_usb_ulpi_link.rs). At
  `SOFT_CONNECT = 0`, which is every other device in the library, it is
  the same flip-flops as before.
- `usb_pkt_rx` is used as it is.

---

## 9. The software

In [`examples/rv64_soc/sw`](../../../examples/rv64_soc/sw), three headers
with one job each:

| File | |
|---|---|
| `usbdev.h` | the registers, and a packet in and a packet out: nothing knows what a request is |
| `usbdev_stack.h` | endpoint 0: GET_DESCRIPTOR from descriptors the program hands over, SET_ADDRESS, the configuration, GET_STATUS, the bulk pair's halt, the interface requests; everything else offered to a class and stalled if nobody takes it |
| `usb_cdc_acm.h` | a class: SET_LINE_CODING, GET_LINE_CODING, SET_CONTROL_LINE_STATE, and the bytes a packet at a time |
| `usb_serial.c` | a program: a serial port that sends back what it is sent with the case of its letters exchanged, from the two interrupts |

CHECKED on a processor:
[`tests/rv64_soc_usb.rs`](../../../tests/rv64_soc_usb.rs) builds
`usb_serial.c`, runs it on `rv64imac` in
[`testdata/ip/usb_device_regs/soc/rv64_soc_usb.v`](../../../testdata/ip/usb_device_regs/soc/rv64_soc_usb.v)
— `rv64_soc_base` with the controller in its first device window and the
two lines on two PLIC sources, the processor at 95 MHz to the
transceiver's 60 — and enumerates it as a host does: two resets, the
device descriptor at address 0, an address, the 67-byte configuration,
two strings, SET_CONFIGURATION, the line coding read, set and read back,
the control lines, three packets of bytes out and back, an endpoint
halted and cleared, four requests stalled. In the run recorded here: 98
answers, each twelve clocks after its packet; 26 transactions the
processor was not ready for and answered NAK; 62 data interrupts and 4
state interrupts.

What that is not: a host's driver binding. The host is a model written
from the specification the stack was written from, and whether `cdc_acm`
or usbser likes these descriptors is a question for a part.

---

## 10. What the simulation establishes, and what it does not

The model is at the ULPI bus: bytes at a full-speed pair's pace, the
turnaround cycles, receive commands between the bytes, the end of packet
where a USB334x puts it, the register file with the pull-up read out of
it. It checks the Link — the bus driven against `dir`, `stp` out of turn,
a byte that is no command, a transmit over a packet still on the pair,
an answer outside 7 to 18 clocks — and every test ends by asserting it
complained of nothing.

| Asked for | Test | |
|---|---|---|
| a control read and a control write, enumeration style | `control_transfers_enumerate_a_device` | at address 0 and 5; one, two and three packets; the zero-length packet that ends a data stage on a full packet |
| a control transfer with an OUT data stage | the same | 100 bytes in two packets, read back |
| a bad CRC on a token and on data | `a_token_…`, `a_data_packet_that_does_not_check_is_not_answered` | and RxError, 65 bytes, a SETUP of 7 and of 9 |
| a wrong toggle | `a_repeated_toggle_is_acknowledged_and_dropped` | both directions; and a controller that stores the repeat is caught |
| short and zero-length packets | `short_and_empty_packets_keep_their_length` | 0, 1, 2, 7, 8, 9, 63, 64 each way, 1, 2, 4 and 8 bytes an access |
| STALL on each endpoint, ended by SETUP | `stalls_are_answered_and_setup_ends_endpoint_zeros` | and not ended by it on the bulk pair |
| bulk both ways with NAK while not armed | `bulk_data_waits_for_the_software_with_nak` | 300 bytes echoed |
| 64-byte packets back to back | `full_packets_back_to_back` | ten out, ten in |
| a bus reset in the middle of a transfer | `a_bus_reset_in_the_middle_of_a_transfer` | |
| suspend and resume | `suspend_after_idle_and_resume` | at 3000 clocks, not 180 000 |
| register access during traffic | `registers_answer_during_traffic` | 4 578 accesses beside twelve 64-byte packets |
| both interrupts and their enables | `both_interrupts_and_their_enables` | |
| the crossing at unrelated clock ratios | `the_crossing_at_unrelated_clock_ratios` | six ratios and `CDC = 0`; and a crossing that answers early is caught |

**What it does not establish.**

- **Anything about a part.** The transceiver's pins, their input and
  output delays, a real pull-up, a real host's timing, a real hub.
- **Anything below a byte.** Bit stuffing, NRZI, SYNC and the end of
  packet are the transceiver's and are not modelled here;
  `tests/ip_library.rs` holds the same Link to a model at the pair.
- **A transceiver that hears its own packets**, or reports LineState a
  clock late. The Link has been held to both, in `tests/ip_library.rs`
  and on a part, as `usb_device_ulpi`; this block's engine has not been
  run over either model.
- **Metastability.** The crossing is run at six clock ratios and its
  shape is proved; a simulation resolves every sample.
- **The default waits.** `SUSPEND_CYCLES`, `RESET_CYCLES`, `SE0_CYCLES`
  and `LINE_TRIES` are tens and thousands of clocks in every test.
- **A bus reset or a `hold` inside a packet**, a host that violates the
  inter-packet delay, two devices on one bus.
- **A misreading the model shares.** Both were written from the same
  reading of the same two documents.

---

## 11. Room for more

Registers `70h` to `F8h` are free. They are where a command that hands a
buffer on without the processor — "this OUT packet to that address", a
DMA — would go, with a status register beside it. None is built, and the
free registers read zero so that software written for it can ask.

---

## 12. Numbers

`reticle fpga <the six files> --top usb_device_regs --device
xc7a100t-fgg484 --speed-grade 2`, the block as the top of its own design:

| | LUT6 | flip-flops | `CARRY4` | `RAM64M` | block RAM | DSP | LUT depth |
|---|---|---|---|---|---|---|---|
| `usb_device_regs` | **1 196** | 948 | 41 | 12 | 0 | 0 | 4 |
| `CDC = 0` | 1 103 | 634 | 37 | 12 | 0 | 0 | 5 |

The four buffers are distributed RAM, three `RAM64M` each: at 512 bits
they are under the 1 024 at which the flow, as Vivado, takes a block RAM.
The crossing is the difference between the rows: 93 lookup tables and 314
flip-flops, of which 284 are the two words, held on one side and taken on
the other. The footprint table in
[`docs/ip-library.md`](../../../docs/ip-library.md) has both rows at
generic LUT4 and LUT6, on an iCE40 and on an ECP5, generated by a test.

**Timing.** The flow's own routed estimate (`--timing-driven
--bitstream`, its delay model fitted to Vivado's timer at grade 2), for
the block behind seven pins so that what is timed is its
register-to-register paths and not 175 pads.
[`testdata/ip/usb_device_regs/timing`](../../../testdata/ip/usb_device_regs/timing)
has the harness and its constraints, which ask for the transceiver's
60 MHz and 100 MHz for the processor's side:

```sh
reticle fpga testdata/ip/usb_device_regs/timing/usb_device_regs_timing.v \
    ip/util/cdc_sync/rtl/cdc_sync.v \
    ip/usb/usb_device_fs/rtl/usb_ctrl_ep.v \
    ip/usb/usb_device_ulpi/rtl/usb_ulpi_link.v \
    ip/usb/usb_device_regs/rtl/usb_device_regs_xing.v \
    ip/usb/usb_device_regs/rtl/usb_device_regs_core.v \
    ip/usb/usb_device_regs/rtl/usb_device_regs.v \
    --top usb_device_regs_timing --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/ip/usb_device_regs/timing/xc7a100t_fgg484.rcf \
    --timing-driven --bitstream /tmp/usb_device_regs_timing.bit
```

`routed timing estimate: bus 3.60 ns of 10 ns, ulpi 4.60 ns of
16.667 ns` — 12 ns to spare at 60 MHz. (Two earlier routes of all but
the same block gave 4.70 and 4.50 ns: the estimate moves by a few tenths
with the placement.) All 2 682 signals routed; of the 87 310 configuration
bits the bitstream sets **0 are
unexplained**, and the interconnect arcs they select are exactly the ones
the router chose.

**What that does not time**, and it is most of what a board has to get
right:

- **The ULPI pins.** A transceiver clocks `ulpi_data`, `dir` and `nxt`
  out against its own 60 MHz and wants `ulpi_data` and `stp` back with a
  set-up and hold of its own. ULPI 1.1's interface timing (§3.6) has, in
  output clock mode, the transceiver's outputs valid up to 9 ns after its
  clock and 6 ns of set-up on its inputs — **quoted as remembered, not
  read again for this page** — which would leave a Link 7.6 ns of the
  period for the pad, the route and the flip-flop on the way in. The
  harness has no such pins and the flow was given no input or output
  delay: a design constrains them on its board, and puts the Link's first
  and last flip-flops in the pads' own registers if it can.
- **`ulpi_data_oe`, which is combinational in `dir`.** ULPI wants it so
  (§2.3.1, and `usb_ulpi_link` says why), and it is a pin-to-pin path
  through the fabric: `dir` in, the three-state enables of eight pads
  out. The harness registers it.
- **The four crossings.** The flow times nothing between two clocks that
  are two pads: `bus to ulpi 79 endpoint(s), latest 3.01 ns; ulpi to
  bus 67 endpoint(s), latest 2.77 ns` is its own line for them, a
  report and not a check. §5 has the constraints a tool should be given.
- **Paths between opposite edges of one clock.** There are none in this
  block: every flip-flop is on a rising edge. A design that registers the
  ULPI outputs on the falling edge to meet a transceiver's hold adds
  half-period paths this estimate knows nothing of.
- **Hold**, anywhere: the flow has no hold analysis.

---

## 13. Reading list

- *Universal Serial Bus Specification, Revision 2.0*: §8.3 for packets
  and their CRCs, §8.4.6 for what a function answers, §8.5.3 for the
  stages of a control transfer, §8.6 for the toggles and what a lost
  handshake does to them, §8.7 for errors and timeouts, §7.1.7 for reset,
  suspend and resume, §7.1.18 and §7.1.19 for the turnaround and the
  timeout, chapter 9 for the requests the software answers.
- *UTMI+ Low Pin Interface Specification, Revision 1.1*: Table 7 for a
  receive command's fields, Table 10 for the answer window, Table 41 for
  the terminations and the pull-up by mode.
- [`usb_device_ulpi`'s README](../usb_device_ulpi/README.md), for the
  Link and what has been measured of it on a part.
- *Universal Serial Bus Class Definitions for Communications Devices,
  Revision 1.1* and its PSTN subclass, Revision 1.2, for the class in §9.
