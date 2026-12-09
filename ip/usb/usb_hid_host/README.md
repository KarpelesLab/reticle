# A game controller over USB, as wires

`usb_hid_host` reads a USB game controller — or a keyboard used as one —
and brings it out as **wires**: one bit a button, high while it is held,
plus `connected`. It is meant for a console on an FPGA: `btn_a`, `btn_up`
and the rest go where a console's controller port goes, and nothing has to
be strobed or acknowledged to keep them true.

It is the first block in this library that is a USB **class driver**.
[`ip/usb/usb_host_ulpi`](../usb_host_ulpi/README.md) is the host — the bus,
the frames, the reset, the enumeration — and this is what a host does with
a HID device once it has one. That package grew a second top for it,
`usb_host_port`, and its README §11 is the account of what was added there
and what it rests on; this page does not repeat it.

**One arrangement has now run on a part** (issue #18): on an XC7A100T with
a USB3320 in ULPI output-clock mode, a powered USB-C dock's hub on the
port, and a low-speed game pad on the hub's port 4 — the pad enumerated
and its buttons arrived on the wires. That took the five changes issue #18
measured, which are what the hardware-measured defaults here are. Before
it, **nothing had been plugged in** — not a pad, not a keyboard, not a
hub. Everything this page calls CHECKED is still checked only in
simulation, against a model of a transceiver and of five devices written
in `tests/ip_usb_hid_host.rs`, from the same documents as the block; the
one hardware session is noted where it bears on a claim, and it is one
board, one hub and one pad. §9 says exactly what the simulation
establishes, and it is less than it looks.

Nothing was transcribed from anybody's implementation, and no other USB
host's source was read. The encodings below are read out of published
documents; the state machines that use them are this repository's own.

## 1. Confidence, and what it is based on

- **HIGH** — stated in a published document, named with the section it was
  read from. Five documents were fetched and read for this block, and
  every section cited on this page and in the sources was looked up in
  the text rather than recalled:
  the *Universal Serial Bus Specification, Revision 2.0*;
  the *Device Class Definition for Human Interface Devices (HID), Version
  1.11*;
  the *HID Usage Tables, Version 1.4* (HUT);
  the *UTMI+ Low Pin Interface Specification, Revision 1.1*;
  the *USB3320 Data Sheet*, Microchip DS00001792E.
- **MEDIUM** — a reading of one of those which it does not state in so
  many words.
- **LOW** — inference with nothing here to check it against.
- **CHECKED** — a simulation of this block produced it, and the test is
  named. That is **our block against our own model**: a real test of the
  logic and no evidence at all about a device.
- **MEASURED** — a part did it. **Nothing on this page is.**

---

## 2. What it does, in order

`usb_host_port` finds a device and configures it: attach, 100 ms of
debounce, a bus reset, the device descriptor, an address, the
configuration descriptor, SET_CONFIGURATION. `usb_hid_class` takes it from
there, through that port's pipe.

1. **The configuration descriptor, read again**, whole, and walked by
   `usb_hid_cfg` for the first interface of class `03h` (HID 1.11 §4.1)
   that has an interrupt IN endpoint. It takes four things from it: the
   interface number, whether it is a **boot keyboard** (subclass 1,
   protocol 1; §4.2, §4.3), the endpoint's number and `bInterval`, and the
   length of the report descriptor out of the HID descriptor (§6.2.1).

   > HIGH for the layout: USB 2.0 Tables 9-12 and 9-13, and §9.6.3 for
   > every descriptor beginning with its own length. HID 1.11 §4.4's table
   > makes the interrupt IN pipe required of a HID device.
   > CHECKED: every test in the file goes through this.

2. **SET_PROTOCOL(boot)**, to a boot keyboard and to nothing else: `21h
   0Bh`, `wValue` 0, `wIndex` the interface (§7.2.6). "The host should not
   make any assumptions about the device's state and should set the
   desired protocol whenever initializing a device" (§7.2.6, quoted).

3. **SET_IDLE(0)**: `21h 0Ah`, `wValue` 0 (§7.2.4), which asks the device
   to report only when something changes. A device may refuse it with a
   STALL, and that is taken as an answer.

   > CHECKED: `a_stalled_endpoint_is_cleared_and_polling_goes_on` has a
   > device that STALLs it and is read anyway. LOW that every real device
   > either does it or STALLs it cleanly.

4. **The report descriptor**, for anything not in boot protocol: `81h
   06h`, `wValue` `2200h`, `wIndex` the interface (§7.1.1), read by
   `usb_hid_report` into a map. §3 and §4 are about that.

5. **One IN on the endpoint every `bInterval` frames**, capped at
   `POLL_CAP` frames, which is 8. The data toggle is kept here and starts
   at DATA0: "an interrupt endpoint is initialized to the DATA0 PID by any
   configuration event" (USB 2.0 §8.5.4, quoted). A report that arrives
   with the toggle of the one before it is that one again and is dropped
   (§8.6.4).

   > CHECKED: the first test counts the IN tokens against the frames and
   > asserts the token's bytes; `a_repeated_report_is_dropped_by_its_toggle`
   > is the repeat.

The reports go to `usb_hid_decode`, which turns each into the twelve named
buttons and the sixteen numbered ones, all changing in one cycle.

---

## 3. Which of the two ways of decoding a report, and why both halves

The choice was between (a) a small parser of the report descriptor for the
usages that matter, and (b) boot-protocol keyboards plus a raw report port
with a bit map the board supplies. **This block is (a), with the two parts
of (b) that cost almost nothing.**

**Why not (b) alone.** A boot keyboard is the only HID device whose report
layout a host knows without asking (HID 1.11 Appendix B.1). A game
controller has no boot protocol, so under (b) every pad needs its own bit
map compiled into the design, and a design has one. Two pads from two
makers would need two bitstreams, which is not what "plug in a controller"
means.

**Why not a full parser.** The item format is small and the semantics are
not: nested collections, usage ranges and usage lists that interleave,
delimiters, arrays, a stack of global state, logical and physical units,
and Report IDs that may be revisited. A complete one is a processor's job
and this is a few hundred lookup tables' worth of counting.

**What (a) needs to be, and no more.** A report is its Input fields in the
order they were declared, packed with no gaps (§8.4), so the position of a
field is the sum of the sizes of the fields before it. A console wants
four kinds of field: buttons, the axes of its sticks, a hat switch, and
the D-pad usages. Finding them is keeping a running bit position and
looking at each Input item as it goes past, and that is `usb_hid_report`.

**The two parts of (b) that are here anyway.** `report` is the last report
whole, with `report_len` and `report_strobe`, for a board that wants
something this did not decode. And a boot keyboard is read as a controller,
because every keyboard is one and a console with no pad to hand is the
common case on a bench.

**What the descriptor cannot say, whichever way it is read.** Which button
is A. The Button page numbers buttons and gives them no meaning (HUT §12),
so `MAP_A` and its seven neighbours say which HID button each named one
is, and `btn` is all sixteen for a board that would rather decide.

> The defaults — A is button 2, B is 3, X is 1, Y is 4, L and R are 5 and
> 6, select and start are 9 and 10 — are **a guess** at a common
> arrangement, written from no table and checked against no pad. LOW.
> A board that knows its controller should set them.

---

## 4. What the report descriptor is read for, and what is left out

`usb_hid_report`'s header is the full statement. In short, it reads:

- **Global items**: Usage Page, Report Size, Report Count, Report ID, the
  sign of Logical Minimum and the number of bits Logical Maximum needs.
  **Push and Pop**, one level deep (§6.2.2.7).
- **Local items**: Usage, by order — the n-th usage before an Input item
  names the n-th field of it (§6.2.2.8) — and **Usage Minimum with Usage
  Maximum**, which names one usage for every code of the range and takes
  as many places in that order.
- **Main items**: Input, including its Constant bit, which is how padding
  is told from buttons (§6.2.2.5). Output, Feature and the collections are
  stepped over, which is right for an Input report.
- **Long items** are stepped over whole (§6.2.2.3).

And it keeps the first of each of: a run of one-bit Button-page fields, up
to sixteen, with a second run that begins where the first ended joined to
it; the six axes X, Y, Z, Rx, Ry and Rz (`30h` to `35h`) of the Generic
Desktop page (HUT §4.2); the hat switch (`39h`, HUT §4.3); and the four
D-pad usages, up, down, right and left (`90h` to `93h`, HUT §4.7).

**Directions come from all three places a controller puts them**, ORed.
The left stick is a direction when it is in the outer quarter of its
range, which a D-pad reported as an axis always is. "Report values should
increase as controls are moved from left to right (X), from far to near
(Y)" (HID 1.11 §5.9, quoted), so the low end of Y is up. A hat counts
clockwise from north and a value outside its range is the null state
(§5.10). A D-pad usage is a bit.

### The sticks

`stick_lx`, `stick_ly`, `stick_rx` and `stick_ry` are eight signed bits
each, zero in the middle, -128 at the low end of the axis's range and 127
at the high, with `stick_l_valid` and `stick_r_valid` saying the
descriptor had both axes of that stick. They are what an N64's stick
wants. Three things about them are choices and not readings:

- **Normalising does not divide.** The exact value is the field less
  Logical Minimum over the width of the range. What comes out here is the
  **top eight bits of the range**, where the range is as many bits as
  Logical Maximum needs, one more if Logical Minimum is negative, and never
  more than the field has. That is exact when the range is a whole number
  of bits — 0 to 255, -127 to 127, 0 to 1023 whether the field is ten bits
  or sixteen, 0 to 65535, -32768 to 32767 — and for a range that is not,
  0 to 100 say, the value is scaled as if the range ran to 127 and never
  reaches the top. A divider would be exact for those and was not built:
  LOW that no pad needs it, since no pad's descriptor has been read here.
- **The right stick is Z and Rz when the descriptor has both, and Rx and Ry
  otherwise.** The usage tables call these six a translation or a rotation
  about an axis and say nothing about sticks (HUT §4.2). The rule is from
  what pads are said to send: one with all six uses Z and Rz for the stick
  and the other pair for its triggers. MEDIUM, and a pad that does it the
  other way round has its triggers read as a stick.
- **Y is the report's sign**: pushed away is negative. A console that
  counts the other way negates it.

A Logical Maximum of 255 written in one byte, `25 FF`, is by the letter of
§6.2.2.7 the signed value -1. Descriptors say it and mean 255, and it is
read as eight bits.

> CHECKED: `two_sticks_come_out_as_signed_numbers` has all six axes with
> the one-byte 255, and holds each of the four stick outputs to eight
> values with the triggers moving beside them.
> `usage_ranges_wide_axes_and_the_dpad_usages_are_read` has 0 to 1023 in
> sixteen-bit fields, signed sixteen-bit axes, every axis named by a usage
> range, a right stick on Rx and Ry, and the D-pad usages. The expected
> numbers in both are arithmetic on the descriptor, written by the author
> of the block.

**Not read**, and each is a controller that will not work, or not fully:

- an axis whose range is **not a whole number of bits**, which is read but
  scaled short, as above;
- a D-pad usage in a field **wider than one bit**;
- a usage written in **four bytes** with its page inside it, and a field
  past the **eighth** of one Input item;
- buttons declared as an **array**, or wider than one bit, or one Usage at
  a time across several items that are not adjacent;
- a **second level of Push**;
- a descriptor that **returns to an earlier Report ID** after declaring
  another;
- anything past the first `REPORT_BYTES` bytes of the report, which is 8
  by default and may be 16 or 32;
- triggers, a second hat, anything on a vendor page or on the simulation
  controls page, where some pads put their triggers. The raw report has
  them.

> CHECKED, for what is read:
> `the_specifications_own_joystick_is_read_where_its_table_says` is HID
> 1.11 Appendix D.1 — the specification's own example, with Push, Pop,
> signed axes, a four-way hat and two runs of buttons — against the table
> of bit positions the specification prints under it. That is the one test
> here whose expected values were not written by the author of the block.
> The bytes of the descriptor *were*: Appendix D.1 gives items in words.
>
> **Not checked at all: any descriptor a real controller sends.** They are
> longer and stranger than the two here, and which of the "not read" list
> a given pad trips is something only that pad's descriptor says.

---

## 5. A keyboard

A keyboard of the boot subclass is put in boot protocol and sends eight
bytes: modifiers, a reserved byte and six key codes (Appendix B.1). Each of
the twelve named buttons has a key code parameter, and is down while any
of the six slots holds it. The defaults are the arrows, X Z S A for the
four face buttons, Q and W for the shoulders, Return for start and Tab for
select; the codes are HUT §10's.

The modifier byte is on `btn[7:0]`. A report whose first slot is `01h`,
ErrorRollOver, is the keyboard saying it cannot tell which keys are down,
and it changes nothing.

`KEYBOARD = 0` treats a keyboard like any other HID device: report
protocol, its descriptor read for buttons and axes it does not have, and
the raw report.

> CHECKED: `a_low_speed_boot_keyboard_is_read_as_a_controller`, every key
> of the twelve and one that is none of them, six at once, the modifier
> byte, and a rollover report. LOW that every keyboard honours
> SET_PROTOCOL; one that ignores it and has Report IDs in its descriptor
> would be misread.

---

## 6. Low speed

Most keyboards and many pads are low-speed devices: they pull up D-
instead of D+. **A low-speed device plugged straight into the port is
supported**, and the path for it exists in the transceiver:

| | where it is said |
|---|---|
| Function Control `46h`: `XcvrSelect = 10b`, `TermSelect = 1`, both pull-downs | DS00001792E Table 5-1, "Host low Speed"; ULPI 1.1 §3.8.5.3.1's figure, "ULPI LS Host" |
| the transceiver transmits and receives low speed | DS00001792E §6.2.4, "fully supports HS, FS, and LS transmit operations" |
| a keep-alive in place of a SOF | DS00001792E §6.2.4.2, quoted in `usb_host_sie`'s header |
| a Link's turnaround at low speed, 77 to 247 clocks | ULPI 1.1 Table 10 |

The host does three things differently and no more: that register value
after the reset, every count that was in full-speed bit times made eight
times longer, and the SOF PID sent alone where a SOF token went.

> HIGH for each row as quoted. **LOW for two readings that no part has
> confirmed**: that the SOF PID with no frame number after it is what the
> datasheet's sentence about the keep-alive wants, and that the reset
> write ULPI describes for a full-speed device works for a low-speed one.
> [`usb_host_ulpi`'s README](../usb_host_ulpi/README.md) §11 has both
> arguments. CHECKED against the model, which was written from the same
> two readings and so cannot contradict them.

### Behind a hub

**A low-speed device behind a hub works in simulation**, which is the
arrangement a board whose ports cannot supply power will most often have:
a powered hub, and a keyboard or a cheap pad in it.

Its packets must be preceded by a PRE token on the full-speed bus between
host and hub (USB 2.0 §8.6.5), and the transceiver does that by itself in
one mode:

> "To enter preamble mode, the Link sets XcvrSelect = 11b in the Function
> Control register. When in preamble mode, the PHY operates identically
> to full speed mode ... Whenever the Link transmits a USB packet in
> preamble mode, the PHY must automatically send a preamble header at
> full speed bitrate before sending the Link packet at low speed bitrate
> ... In preamble mode, the PHY can also receive low speed packets from
> the full speed bus."
>
> *Provenance*: ULPI 1.1 §3.8.5.2, quoted. HIGH. The USB3320 says it does
> this as a host — "the USB3320 will pre-pend a full speed pre-amble
> before the low speed packet" (DS00001792E §6.2.4.3) — and `47h`, which
> is `45h` with `XcvrSelect = 11b`, is inside its Table 5-1: the "Host
> Full Speed" row is `XcvrSelect = X1b`.

So every transaction addressed to that device is wrapped in two register
writes, `47h` before and `45h` after, and the engine counts in low-speed
bit times in between. **It is once a transaction and not once a device**
because a SOF is the hub's packet and must have no preamble, and the hub
needs one every millisecond: no frame is sent between the two writes, and
one that falls due there goes out late by one low-speed transaction,
about a tenth of a frame.

The earlier version of this section said this was not supported and that
"exactly one thing is missing", the register write each way. That was the
whole of it.

> CHECKED: `a_low_speed_keyboard_behind_a_hub_is_read_through_a_preamble`.
> The model holds the host to no frame in preamble mode, no preamble for
> the hub itself, and the transceiver being able to hear the answer when
> it comes; with the gate on frames taken out of the sequencer the test
> fails on the first of those. This was **LOW that it works on a part**;
> **it now works on a part** (issue #18): through a USB3320's preamble
> mode a low-speed game pad behind a powered hub ACKed, its descriptors
> and reports were read, and the token on the wire was bit-correct — once
> the SETUP-to-DATA timing of §6 was fixed and the low-speed token given
> its own `WIRE_TOKEN_LS`. What remains LOW is the rest of the model's
> weaknesses: the hub in the model opens its low-speed ports because the
> model says so, and a frame late by a tenth is outside what USB 2.0
> §7.1.12 allows a host, which hubs tolerate or do not. Only the one
> arrangement that issue describes has been on a part.

---

## 7. A hub

**One hub, with a full-speed device behind it, works in simulation.** On a
board whose USB-C ports sink VBUS and cannot source it, a powered hub
between the board and the controller is the likely real arrangement, which
is why this is here and on by default.

The host configures the hub, reads its descriptor for the number of ports,
powers them, and asks each port in turn whether a device is connected
(USB 2.0 §11.24.2.7). When one is, it waits out the debounce, resets the
port (§11.24.2.13, §11.5.1.5), clears `C_PORT_RESET`, and enumerates what
is there at the next address. That device is then what `connected` and the
buttons are about. Unplugging it from the hub is noticed by its polls
going unanswered, and the scan starts again; unplugging the hub is an
ordinary detach.

> HIGH for the requests, the feature selectors (Table 11-17) and the
> status bits (Table 11-21), read from the text. CHECKED:
> `a_gamepad_behind_a_hub_is_found` against a four-port model, including a
> move from one port to another.
>
> **It works with a real hub** (issue #18): a powered USB-C dock's hub, a
> low-speed pad on its port 4, the pad enumerated and its buttons on the
> wires — once the SETUP-to-DATA timing of §6 and `NAK_CYCLES` were fixed
> (a slow hub NAKed `SetPortFeature(PORT_RESET)` for the whole 50 ms the
> old default allowed). Still LOW for the rest, and here is why the model
> is otherwise weak evidence. A real hub is almost always a high-speed
> one: during this host's reset it will chirp, get no answer, and fall
> back to full speed (USB 2.0 §7.1.7.5), which the model does not do. A
> real hub has a status-change endpoint this host never polls and change
> bits it never clears except one. And only the one hub and pad of that
> issue have been on a part.

**What it is not**: it reaches **one** device, the first it finds,
**whatever that device is**. Two pads behind one hub are not read, and
that was looked at and left: it wants a second address, a second copy of
the class driver's state and of the report reader's map, the hub scan
carrying on after a device is up, and the pipe shared between the two —
which is most of a second `usb_hid_class` and a scheduler this host has
never had, not a parameter. A second player is a second port, and
`usb_hid_pads` is that, below. With two controllers on it, the
lower port's is the one read. A hub behind the hub is a device with no
HID interface.

A device on a lower-numbered port that the host cannot use no longer
hides the ports after it (issue #18): `usb_hid_class`'s `unsupported` is
wired to the port's `skip`, which marks that hub port, takes the device
off the bus so its address is free, and carries the scan on to the next
port; a device behind the hub that fails a request marks its port the
same way. The mark is kept across the restart, so the scan still reaches
the later ports. This is what let the pad on the dock's port 4 be found
past the dock's own full-speed device on port 1.

> CHECKED: `a_skipped_device_does_not_hide_the_ports_after_it` reaches a
> pad on port 4 past a vendor-class device on port 1, and
> `without_the_skip_a_hidden_port_stays_hidden` is the same with the
> skip's mask branch turned off — it never connects. On a part this is
> the arrangement issue #18 describes.

`HUB = 0` leaves all of it out, for 164 lookup tables.

### Two players: a second port, not a scheduler

**`usb_hid_pads` reads two pads, one on each of two ports**, and hands a
console two players in its own clock. It is two `usb_hid_host`s, unchanged
and at their defaults, and a crossing; the one-pad block is exactly what it
was. There were three ways to a second pad, and this is the cheapest that
is correct:

| | (a) two ports — **built** | (b) one port, two pads behind one hub | (c) one SIE shared by two ports |
|---|---|---|---|
| new logic | a 30-bit crossing a port | a second address, a second copy of the class driver's state, report map and decoder, the hub scan carrying on after a device is up, a scheduler for one pipe between two devices | a scheduler between two transceivers, each on its own clock |
| LUT6 on the XC7A100T | **6 743** (checked) | about 5 400 to 5 700 (an estimate, LOW) | about 6 450 at best (an estimate, LOW) |
| board pins | 26, thirteen a port | 13 | 26 |
| on a board whose ports only sink VBUS | **two** powered hubs, or two other sources of five volts | one powered hub | two |
| risk | none new in the USB logic | `usb_host_enum`, 1 543 lines written for one device, becomes a two-device host | a crossing in the middle of the ULPI timing |

Where the numbers come from:

- **(a)**, checked: `reticle fpga <the ten files and usb_hid_pads.v>
  --top usb_hid_pads --device xc7a100t-fgg484 --speed-grade 2`, the
  mapping only (no place and route), gives `6743 LUTs, depth 12`, 459
  `CARRY4`, 2 660 flip-flops and three `BUFG`s — one a clock. The same
  command with `--top usb_hid_host` gives the 3 431 of §10, so the pair is
  119 fewer than two of those: the right stick, the numbered buttons and the
  raw report are not brought out, and their logic goes.
- **(b)**, estimated: the second device's state is what `reticle synth
  --lut 6 --report` counts in the four class modules, unflattened —
  `usb_hid_report` 972, `usb_hid_decode` 511, `usb_hid_class` 382 and
  `usb_hid_cfg` 125, 1 990 together — added to one port's 3 431, plus a
  scheduler and a two-device enumeration that do not exist and so were not
  measured. It saves about 1 000 to 1 300 lookup tables, 2 % of the part,
  and one hub.
- **(c)**, estimated: a USB3320 drives its own 60 MHz clock, so two ports
  are two clock domains whichever way the board wires them, and what could
  be shared is at most `usb_host_sie`, 297 cells by the same count. The
  ULPI link and the enumeration are per port under any scheduler. It saves
  least and costs most, and was not pursued.

So the choice is (a) unless lookup tables or a second hub are what a board
is short of. The board this library's consoles are built for, the
"rui30", has two USB3320 ports (quoted from `docs/handoff-2026-12-03.md`;
its board files are in another repository and were not read here). The SNES is 12 274 LUT6 of
the part's 63 400 and has room for 6 743; the N64 has one controller port
and needs one `usb_hid_host`. **(b) is the route if a board has one port,
or if the owner would rather buy one hub than two**, and it is the size of
work the paragraph above this section describes.

**What `usb_hid_pads` brings out**, in the console's `clk`: `pN_present`,
the twelve named buttons on `pN_buttons` in `usb_hid_host`'s order (up,
down, left, right, A, B, X, Y, L, R, start, select from bit 0), the left
stick as `pN_stick_x` and `pN_stick_y`, and `pN_stick_valid`. And in each
port's own clock, for lights: `attached`, `hub`, `unsupported`, `failed`,
`stage`. **Port 1 is player one and port 2 player two**, always; a pad
moved to the other socket changes player.

**The crossing.** Each port's thirty bits must arrive whole — a stick's
byte torn between two reports is a value the pad never sent — so they
cross by a request and acknowledge: the port holds a copy, toggles a
request, and does not change the copy until the console's side has taken
it and said so. A change that comes while one is crossing waits, so the
last state always arrives. Some four clocks of each side, against a report
a millisecond.

> CHECKED, in `tests/ip_usb_hid_host.rs`, with each port's model on its
> own clock and the console on a third, none related (periods of 1 000,
> 1 062 and 706):
>
> - `two_pads_on_two_ports_are_two_players`: a pad straight into port 1
>   and a pad behind a four-port hub in port 2, both enumerated (at
>   addresses 1, and 1 for the hub and 2 for the pad) and both polled,
>   each at its own device's address; reports that differ in every field
>   arrive each at its own player; one player changes while the other
>   holds; port 1 unplugged, its player goes to nothing while player two is
>   present on every console clock and its next report still arrives; port
>   1 plugged in again and read.
> - `two_players_exchanged_are_caught`: the same story with the two
>   players' outputs exchanged fails, at the first reports.
> - `the_crossing_delivers_every_value_in_order_and_the_last_one`: the
>   crossing alone, sixty pairs of changes a cycle apart; the far side
>   shows only values the near side had, in order, and the last after
>   each quiet. `a_crossing_that_does_not_wait_for_its_acknowledge_is_caught`
>   takes the wait out and the last value is lost.
>
> **What these would not catch.** A torn bundle: a simulation has no
> metastability and no skew, so that the copy never changes while it is
> read is argued from the RTL and not tested. Anything about the two ports
> **sharing** something — a supply, a hub's power budget, a board's reset —
> since in the model they share nothing. And all of §9: two of the same
> model are no more evidence about a real pad than one.

---

## 8. Unplugging, and everything else that goes wrong

| What happens | What is done | Test |
|---|---|---|
| the device NAKs | nothing; that is what "no change" looks like | `naks_are_waited_out` |
| a control transfer is NAKed | asked again, for up to `NAK_CYCLES` | the same |
| the endpoint STALLs | CLEAR_FEATURE(ENDPOINT_HALT), toggle back to DATA0 (USB 2.0 §9.4.5), polling goes on | `a_stalled_endpoint_is_cleared_and_polling_goes_on` |
| a packet of a descriptor is broken | not acknowledged, so sent again; the parser, which already ate it, is restarted and the read done again | `a_broken_packet_in_a_descriptor_starts_the_read_again` |
| the device is unplugged | SE0 for `DETACH_CYCLES` is a detach from any state: every wire low, back to waiting for an attach | `unplugging_in_the_middle_of_a_transfer_is_survived` |
| it stops answering but is still there | after `LOST_POLLS` polls with no reply, the port is reset and the device enumerated again | `a_device_that_stops_answering_is_reset_and_found_again` |
| the enumeration fails | `failed`, `fail_stage`, `fail_status`; then tried again, for ever | the same |
| it is not a HID device | `unsupported`, and nothing more is sent to it | `an_xinput_pad_is_reported_and_left_alone` |

**There is no state this block stops in.** Every wait is a counter with an
end, and every failure leads back to an empty port or a fresh reset.

> CHECKED, each by the test beside it. What the unplug test does not
> model is a plug **bouncing**: the device is there in one clock and gone
> in the next.

### XInput

**Not supported, and reported as such.** An Xbox-style controller is not a
HID device. Its interface is vendor class, `FFh`, with no HID descriptor
and no report descriptor, and its reports are in a format a host has to
know beforehand. `usb_hid_cfg` looks for class `03h`, does not find it, and
`unsupported` goes high.

Many such pads have a switch or a button held at power-on that makes them
a HID device instead, and that mode this block can at least try to read.
Supporting XInput itself would be a second, fixed-layout decoder beside
`usb_hid_decode` and a different interface match; the port underneath
would not change.

> MEDIUM: that these pads present class `FFh` is widely reported and is
> not in any document cited here. The test's device is this file's own
> idea of one. The claim that matters is narrower and is HIGH by
> construction — a device with no class-`03h` interface is left alone.

---

## 9. What has been established, and what has not

### Established: the block against a model

`tests/ip_usb_hid_host.rs` has a transceiver model at the ULPI bus and
five kinds of device. Its header has a table of every test with what it
asserts and what it would not catch, which is not repeated here. What
makes the model more than an echo of the block:

- it **checks the host** as well as answering it: a packet started before
  the last has left the wire, a handshake outside ULPI's window, a SOF
  token to a low-speed device, a bad CRC — each is recorded and every test
  ends by asserting nothing was;
- its **CRC5 and CRC16 are computed a different way** from the block's and
  held to the residuals USB 2.0 §8.3.5 states;
- a device **hears a packet only at its own speed**, by the transceiver's
  register, so a host that forgot to switch would be talking to nobody;
- one descriptor is **the specification's own example**, held to the
  specification's own table.

**Three defects were found while this was written, and none of them by a
test that failed on its own.** Each was found by reading, and then a test
was made that fails without the fix — which is the honest order to state
them in, because it says what the tests are worth: they pin what was
thought of.

- **An aborted SOF was retried as a transaction**, in `usb_host_sie`, in
  code that predates this block. Found while writing the model's "the
  transceiver takes the bus" case. With the fix taken out,
  `a_frame_token_the_transceiver_refuses_is_not_retried_as_a_transaction`
  fails and prints the bytes that went out; `usb_host_ulpi`'s README §11
  has them.
- **The detach count was as long as a frame**, so it could never finish on
  a port that was still being framed. Found by reading the datasheet's
  sentence about receive commands after a transmit. **The model agreed
  with the block until it was changed too**: it did not report the host's
  own packets, so a frame's worth of SE0 looked fine. With the model
  corrected and the count put back to a frame,
  `an_xinput_pad_is_reported_and_left_alone` fails at the unplug.
- **A root port's reset is 50 ms, not 10** (USB 2.0 §7.1.7.5), which
  `usb_host_ulpi` had as 15. Found by going back to the text. No
  simulation here could find it: the model calls a hundred clocks a reset.

The unplug test's last part — a joystick plugged in where a pad was, and
read with its own map and not the pad's — is there for a defect that was
designed against rather than found.

### Not established

- **Anything about a real device.** Both halves are this repository's and
  were written from one reading of the documents. Where that reading is
  wrong, they are wrong together and every test passes. The detach count
  is the worked example: it did.
- **Any time.** The tests run 100 ms of debounce as 200 clocks.
  `at_the_timings_a_board_gets` runs the defaults — it takes some twelve
  million clocks and is `#[ignore]`d — and shows that nothing depends on
  the waits being short. It cannot show that a device finds them long
  enough.
- **The transceiver.** The model takes bytes and returns bytes. The
  line-level model of `tests/ip_library.rs`, which recovers a bit clock
  off the pair and has reproduced two measured quirks of a real part, is
  what `usb_host_ulpi` is held to with all the new parameters **off**. Low
  speed, the hub and the re-arm have not been run against it, because the
  device on the other side of it has one speed and no hub.
- **A USB3320.** The transceiver the existing host has run on is a
  USB3343 on a Cynthion. The datasheets agree on every row used here, and
  nothing has been loaded onto a board with a USB3320.
- **Power.** This block neither switches VBUS nor reads a switch. On a
  port that cannot source it, nothing attaches without a powered hub.

**The first thing to do with a board** is not to plug in a controller. It
is to bring `stage`, `line_state`, `attached`, `low_speed`, `failed`,
`fail_stage` and `fail_status` out to something readable, plug in a
full-speed device that is known to enumerate elsewhere, and read where it
stops.

---

## 10. Numbers

`reticle fpga <files> --top usb_hid_host --device xc7a100t-fgg484
--speed-grade 2`, at the defaults:

| | LUTs | flip-flops | `CARRY4` | `MUXF7` / `MUXF8` | LUT depth |
|---|---|---|---|---|---|
| `usb_hid_host` | **3 431** | 1 305 | 227 | 38 / 12 | 12 |
| `usb_host_ulpi`, for comparison | 1 122 | 546 | 47 | 3 / 0 | 5 |
| `usb_hid_pads`, two players (§7) | 6 743 | 2 660 | 459 | 77 / 24 | 12 |

The LUT figure is the flow's own `3431 LUTs, depth 12` line; the netlist
it writes has two more `LUT6` cells than that, 3 433. The `usb_hid_host`
row was measured again on 9 December 2026, with `usb_hid_pads.v` on the
same command line, and is unchanged.

| setting | LUTs |
|---|---|
| defaults | 3 431 |
| `HUB = 0` | 3 267 |
| `HUB = 0`, `LOW_SPEED = 0` | 3 247 |
| `REPORT_BYTES = 16` | 3 728 |
| `REPORT_BYTES = 32` | 3 936 |

So reading a controller costs about 2 300 lookup tables over finding one,
and the hub is 164 of them, low speed behind it included.

**It was 2 682 before the sticks.** Six axes kept and brought out, usage
ranges and the D-pad usages cost 750 lookup tables and 230 flip-flops,
and most of it is comparators that run side by side for no reason but
simplicity: eleven usages matched against a range at once in
`usb_hid_report`, and six axes each asking of every bit of the walk
whether it is theirs in `usb_hid_decode`. Both could take turns, since a
descriptor is read once and a report arrives once a millisecond. That
has not been done.

No block RAM and no DSP on this part. The footprint table in
[`docs/ip-library.md`](../../../docs/ip-library.md) has the same block at
generic LUT4 and LUT6, on an iCE40 and on an ECP5, generated by a test.

**Timing.** The flow's own routed estimate (`--timing-driven --bitstream`,
its delay model fitted to Vivado's timer at grade 2), for the block behind
a four-pin harness so that what is timed is its register-to-register paths
and not 150 pads.
[`testdata/ip/usb_hid_host/timing/`](../../../testdata/ip/usb_hid_host/timing)
has the harness and its constraints, asking for the transceiver's 60 MHz:

```sh
reticle fpga testdata/ip/usb_hid_host/timing/usb_hid_host_timing.v \
    ip/usb/usb_device_fs/rtl/usb_ctrl_ep.v \
    ip/usb/usb_host_ulpi/rtl/usb_ulpi_host_link.v \
    ip/usb/usb_host_ulpi/rtl/usb_host_sie.v \
    ip/usb/usb_host_ulpi/rtl/usb_host_enum.v \
    ip/usb/usb_host_ulpi/rtl/usb_host_ulpi.v \
    ip/usb/usb_hid_host/rtl/usb_hid_cfg.v \
    ip/usb/usb_hid_host/rtl/usb_hid_report.v \
    ip/usb/usb_hid_host/rtl/usb_hid_decode.v \
    ip/usb/usb_hid_host/rtl/usb_hid_class.v \
    ip/usb/usb_hid_host/rtl/usb_hid_host.v \
    --top usb_hid_host_timing --device xc7a100t-fgg484 --speed-grade 2 \
    --constraints testdata/ip/usb_hid_host/timing/xc7a100t_fgg484.rcf \
    --timing-driven --bitstream /tmp/usb_hid_host_timing.bit
```

`routed timing estimate: ulpi 10.15 ns of 16.667 ns` — the estimate has
6.5 ns to spare at 60 MHz. All 6 126 signals routed; of the 213 796
configuration bits the bitstream sets **0 are unexplained**, and the
interconnect arcs they select are exactly the ones the router chose. The
latest endpoints are the registered product in `usb_hid_report`: the
choice of which of seven field indices to multiply, and the multiply.

That register has a history. The first route of this block was
**12.35 ns**, with a six-by-eight multiply, a fifteen-bit add and a
compare in one cycle; registering the product took it to **7.77 ns**.
Reading six axes and a hat where there were two and a hat put a
seven-way choice in front of the multiplier and the figure went back up
to this one. Registering the chosen index as well would take it down
again, and at 6.5 ns of slack that was left alone.

The reset is not in that figure. `rst_n` is asynchronous and reaches 1 305
flip-flops from a pad; a design that takes this block's reset from a
button should release it through a synchroniser, as with any block here.

What that number is and is not: it is this flow's model, **an estimate and
not a sign-off**; Vivado was not run; and it is the block's internal
paths only. **It says nothing about the ULPI pins.** A USB3320 clocks its
data, `dir` and `nxt` against its own 60 MHz output, and the input and
output delays on those thirteen pins are a board's to constrain. The
bitstream was written and decoded and never loaded.

---

## 11. Using it

```verilog
usb_hid_host #(
    // A board that crosses DP and DM on the way to the connector says so
    // here; see usb_host_ulpi's README §5.
    .VENDOR_ADDR (6'h00),
    .VENDOR_DATA (8'h00)
) pad (
    .clk60        (ulpi_clk),     // from the transceiver
    .rst_n        (rst_n),
    .en           (1'b1),
    .ulpi_data_i  (ulpi_data_i),
    .ulpi_data_o  (ulpi_data_o),
    .ulpi_data_oe (ulpi_data_oe),
    .ulpi_dir     (ulpi_dir),
    .ulpi_nxt     (ulpi_nxt),
    .ulpi_stp     (ulpi_stp),
    .ulpi_rst_n   (ulpi_rst_n),
    .connected    (pad_connected),
    .btn_up       (pad_up),
    // ... and the other eleven
    .btn          (),
    .report       (),
    // ... and the status outputs
);
```

- **The clock is the transceiver's 60 MHz**, on a board where the
  transceiver drives it, and everything here is in that clock. The
  buttons are too: a console on another clock synchronises them, twelve
  two-flop synchronisers, since each wire is a level that changes at most
  once a millisecond.
- **The eight data lines are split** into `_i`, `_o` and `_oe`, as every
  bidirectional pin in this library is. The three-state buffers belong to
  the top of the design.
- **`reticle fpga` takes a file list**, and the ten files of the command in
  §10 without the harness are it; `rtl/usb_hid_pads.v` is the eleventh for
  two players (§7). `reticle build` finds them by name:
  `depends usb_hid_host ^1.0.0`.
- **Every wait is a parameter**, and a simulation makes them small. The
  nine in `tests/ip_usb_hid_host.rs`'s `FAST` are the set; `DETACH_CYCLES`
  must stay well under `FRAME_CYCLES` and above the 80 clocks of SE0 that
  end a low-speed packet.

For a NES: `btn_a`, `btn_b`, `btn_select`, `btn_start` and the four
directions are the eight bits its shift register loads. For a SNES, all
twelve. For an N64, `stick_lx` and `stick_ly` are its stick, with Y
negated — the N64 counts up as positive — and scaled to the smaller range
its own stick reaches; the four C buttons are a design's choice between
the right stick's quarters and four of `btn`.

---

## 12. Reading list

- *Device Class Definition for Human Interface Devices (HID)*, Version
  1.11 — §4 for the class, subclass and protocol codes, §5.6 and §8 for
  what a report is, §6.2.2 for the item format, §7.1.1 and §7.2 for the
  requests, Appendix B.1 for the boot keyboard and Appendix D.1 for the
  joystick whose table one test is held to.
- *HID Usage Tables*, Version 1.4 — §4 for the Generic Desktop page, §10
  for the keyboard's key codes, §12 for the Button page.
- *Universal Serial Bus Specification*, Revision 2.0 — §8.5.4 for
  interrupt transactions, §8.6 for the data toggle, §9.4 and §9.6 for the
  standard requests and descriptors, §7.1.7 for attach, detach and reset,
  §11.24.2 for the hub's requests.
- *UTMI+ Low Pin Interface (ULPI) Specification*, Revision 1.1, and the
  *USB3320 Data Sheet*, Microchip DS00001792E — for the low-speed host.
- [`ip/usb/usb_host_ulpi/README.md`](../usb_host_ulpi/README.md) — the
  host underneath, and §11 of it for what this block had added there.
- [`ip/usb/usb_device_ulpi/README.md`](../usb_device_ulpi/README.md) —
  ULPI fact by fact, from the one block here that has been enumerated by a
  real host on a real board.
