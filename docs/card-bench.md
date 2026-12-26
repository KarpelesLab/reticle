# Driving a smart card and its display from a Basys 3

What another machine needs to repeat this. The pin map and the safety rules
are in `examples/basys3/iso_display.rcf`, which is authoritative and has the
provenance; this file is the operating knowledge around it, most of which was
learned by getting it wrong.

## Safety, first

**`N2` (JXADC4) drives an AQV210 PhotoMOS relay that switches the device's
3.3 V supply.** High closes the relay and powers somebody's hardware.

- It must be low at power-up, and only the card half's activation sequence
  may raise it. Nothing else in a design may reach that ball.
- **Always send `D` when finished.** The terminal also deactivates by itself
  after about nineteen seconds of silence, which is a backstop and not a
  policy.
- **Do not power-cycle the device repeatedly without being asked.** A loop
  that activates and deactivates switches the relay each time; eight
  iterations alarmed the board's owner, reasonably.
- One agent at a time on the JTAG chain.

## The wiring

| header | ball | signal |
|---|---|---|
| JXADC1 | `J3` | the card's single contact, open drain, **1 kΩ pull-up to 3.3 V** on the board |
| JXADC2 | `L3` | card clock, 8.000 MHz (CHECKED: 125.0 ns, 50 % duty) |
| JXADC3 | `M2` | card reset, active low |
| JXADC4 | `N2` | `vcc_en`, the relay |
| JA1–JA4 | `J1 L2 J2 G2` | `sclk`, `mosi`, `dc`, `cs_n` from the device's display bus. A bus with no `dc`: `ip/bus/spi_display_rx/README.md` §3b |
| JC2 | `M18` | the device's LEFT button line: idles low, a press drives it high (CHECKED) |
| JC1 | `K17` | the device's RIGHT button line: idles high, a press drives it low (CHECKED) |

A 4.7 kΩ pull-up is **not** adequate: against 50 pF it reaches 90 % in about
540 ns, and an etu at 2 Mbaud is 500 ns. 1 kΩ gives about 115 ns.

## Building it

```sh
RETICLE_CHIPDB=/path/to/prjxray-db reticle fpga \
    --device xc7a35t-cpg236 \
    --constraints examples/basys3/iso_display.rcf \
    --timing-driven \
    --bitstream iso_display.bit \
    examples/basys3/iso_display_pad.v examples/basys3/iso_display.v \
    examples/basys3/iso7816_terminal.v examples/basys3/ssd1306_console.v \
    ip/bus/uart/rtl/uart.v ip/bus/uart/rtl/uart_tx.v \
    ip/bus/uart/rtl/uart_rx.v ip/bus/uart/rtl/uart_baud_div.v \
    ip/bus/iso7816_uart/rtl/iso7816_uart.v \
    ip/bus/seph_mcu/rtl/seph_mcu.v \
    ip/bus/spi_display_rx/rtl/spi_display_rx.v \
    ip/video/ssd1306_slave/rtl/ssd1306_slave.v \
    ip/util/cdc_sync/rtl/cdc_sync.v
```

`BLOCK_RAM` defaults to 1 and the frame buffer is a real block RAM. It
briefly had to be 0: a `din` bit on a port the design only reads through
could not find a free `GND_WIRE` fan, and whether it could depended on
placement. That is fixed -- a data bit nothing stores or reads no longer
fails a build.

**`--timing-driven` is not optional.** The design runs at 112 MHz, and the
flow times nothing without it: from 9 December 2026 the untimed placement
of this design misses that period on the part and the console's `k` comes
back as `0111111...` without end. Look for `routed timing estimate` in the
build's output; see "Silent, then a stuck counter" below.

**From 11 December 2026 a build without it says so.** Every build with a
clock's period is timed after routing, timing-driven or not, and a clock
that misses is warning `F0410` (`docs/fpga.md`, "Timing after routing").
CHECKED on this design: built as above without `--timing-driven` it warns
`F0410` for `clk_pll`, "the routed estimate is 19.13 ns against 8.93 ns",
1646 endpoints late.

**And later on 11 December 2026 it became the default.** A 7-series build
whose design has a clock's period is placed and routed for time without
the flag (`docs/fpga.md`, "Timing-driven by default on the 7 series"), so
this design is built timing-driven whether or not the command above says
`--timing-driven`. The flag is kept in the command anyway, on purpose: it
is harmless, it says what this design needs to anyone reading the command,
and it gives the same build with a binary from before the default changed.
The untimed build that fails on the part is now the one asked for with
`--no-timing-driven`.

## Two rates, and why they are what they are

**The card runs at 1 Mbaud, not 2.** Its ATR offers `TA1 = 87`, which is
F/D = 4 and 2 Mbaud on the contact -- but `87` is vendor-specific (FI = 8 is
RFU) and at that rate a card byte lands every 6 us while printing it costs
10 us on the console, so a long reply overflowed the receive buffer and the
card's answer to its initialisation frame lost 7 bytes. `97` is the
standard's own pair -- FI = 9 is Fi = 512, DI = 7 is Di = 64, F/D = 8 -- and
this device accepts it. A byte then lands every 12 us against 10 us to print
it, and nothing is lost. `PPS1` and `FAST_ETU_CYCLES` are parameters and
**must agree**.

Measured by `examples/basys3/iso7816_burst_tb.v`, which prints and never
asserts:

    F/D = 4 (PPS1 87, 2 Mbaud)   24 bytes: 10 lost   200 bytes: 85 lost
    F/D = 8 (PPS1 97, 1 Mbaud)   24 bytes:  0 lost   200 bytes:  0 lost

## The console is 2.000 Mbaud

Not 115200. `HOST_DIV = 56` against a 112 MHz PLL, zero error; Linux has
`B2000000`. At 115200 a received card byte cost 260 us to print against 6 us
between arrivals at F/D = 4, and the card's waiting time at that rate is
about 4.8 ms -- a host could not be told in time, let alone answer.

Verify the link before trusting anything through it: `k` emits
`0123456789ABCDEFFEDCBA9876543210` and it must come back exactly.

## The sequence

```
A                 activate: VCC, clock, reset released after 400 card clocks
                  -> +VCC +CLK +RST, then the card's ATR as hex
P                 send PPS FF 10 97 78 (`PPS1`); the echo comes back as hex
F                 switch to the fast rate -- only after checking the echo
:<hex>            send those bytes to the card
W                 become the SE's MCU: `ip/bus/seph_mcu` sends SESSION_START and
                  answers every SE turn from then on (tickers, status, BLE command
                  completes); only after `F`. A Nano X's buttons are its own
                  lines, not SEPROXYHAL events -- see below
<  >              press the LEFT / RIGHT button for 100 ms
[  ]              push the LEFT button and hold it / release it
{  }              the same for the RIGHT button; `D` releases both
D                 deactivate: reset, clock, line, then power, in that order
s                 card status, 32 hex characters
?  g              display status; dump the frame buffer as hex
m  u              mute / unmute the printing of card bytes
U  X              a USB cable in / out (+USB / -USB): with it in, the engine
                  resets the bus once the SE connects, completes every IN the
                  SE prepares, and the status says USB powered and on
!<hex>            one SEPROXYHAL event for the engine's next turn, ended like
                  a `:` run: a host's SETUP or OUT transfer, for example
                  `!10000B0001088006000100001200` (GET_DESCRIPTOR, device,
                  18 bytes); -INJ if refused. What the SE answers comes back
                  as its USB_EP_PREPARE in the hex like everything it sends
```

### The initialisation frame

51 bytes, which this device answers by clearing its display and then drawing
a logo. Send them with `:` and a carriage return; the parser takes `0-9 A-F
a-f` and the case does not change what reaches the contact.

```
010030000800030304322e323804f4d8aa4304312e313604f1308974100702020014150c090106312e31312e3005312e322e30
```

```
01 00 30 00 08 00 03 03 04 32 2e 32 38 04 f4 d8 aa 43 04 31 2e 31 36 04 f1
30 89 74 10 07 02 02 00 14 15 0c 09 01 06 31 2e 31 31 2e 30 05 31 2e 32 2e 30
```

Several of those bytes are ASCII -- `32 2e 32 38` is `2.28`, `31 2e 31 36`
is `1.16`, `31 2e 31 31 2e 30` is `1.11.0` and `31 2e 32 2e 30` is `1.2.0` --
so it looks like a set of version strings the device is told about. A wrong
byte does not trigger initialisation at all, which is what makes the display
drawing a sufficient check that all 51 arrived.

**`F` must be conditional on the echo matching what was sent** (`FF109778`
with the default `PPS1`). Switching
regardless leaves this end at 2 Mbaud against a card still at 21505 baud,
mutually deaf, and it looks like the card ignoring what follows rather than a
negotiation that never happened. One run drew a logo and the next did not,
for exactly that reason.

## USB over the console

`U`, `X` and `!` let a host at the console be the device's USB host. Nothing
here is a USB controller: the SE has its own USB stack, a real Nano X's MCU
only carries packets between it and the wire, and so does this.

**Status: CHECKED in simulation against the capture's own packets; not yet
run against an SE that turned USB on.** On 16 October 2026 an SE 2.5.1 at
boot was given `U` and sent no USB_CONFIG at all in 21 s, so the engine
correctly sent nothing. That SE did configure USB after the onboarding
restarts of 15 October. The first run against a connecting SE is the test
this section is written for: please record what happens here, including
where it differs from what follows.

### Who does what

Every USB packet in the capture (`visgrok`,
`capture-20261009-125946.seph.log`) is one of these. The engine
(`ip/bus/seph_mcu`) does the first three by itself; the host does the
fourth with `!`.

| packet | bytes | when | done by |
|---|---|---|---|
| USB_EVENT reset | `0F 00 01 01` | cable in (`U`) **and** the SE has sent USB_CONFIG connect `4F 00 01 01`; once per plug | engine |
| "IN done" | `10 00 03 80 02 <len>` on endpoint 0, `10 00 03 82 02 00` on endpoint 2 | the turn after each IN the SE prepares | engine |
| status flags | STATUS_EVENT byte 6: `09` cable in, `0B` after the reset, `0F` with BLE on too | every REQUEST_STATUS | engine |
| SETUP, OUT | `10 00 0B 00 01 08 <8-byte setup>`; `10 00 43 82 04 40 <64 bytes>` | whenever the host has something to say | **host**, with `!` |

The SE's answers are its own packets and come back in the card hex like
everything else it sends (keep `u`, not `m`):

| SE packet | bytes | meaning |
|---|---|---|
| USB_CONFIG | `4F 00 01 01` connect, `4F 00 01 02` disconnect, `4F 00 02 03 <addr>` address, `4F 00 05 04 …` endpoints | needs no answer |
| USB_EP_PREPARE, IN | `50 <len16> <ep> 20 <n> <n bytes>` | data for the host: **this is the answer**. `<ep>` is `00` for endpoint 0, `82` for HID endpoint 2 |
| USB_EP_PREPARE, ready | `50 00 03 <ep> 30 <n>` | the SE will take an OUT of up to `n` bytes; needs no answer |

### Sending: `!`

`!`, then the event as hex, then CR. Like a `:` run it holds the display
half off and ends on any non-hex character. The engine sends it whole on
its next turn, ahead of the ticker; the host sees nothing for that, since
the monitor does not print the engine's bytes while `W` runs.

`-INJ` and nothing sent when the event is not exactly one packet (the
length field must equal the bytes after it), when the digits are odd,
when `W` is not running, or when an earlier `!` event has not gone out
yet. Wait for the SE's answer before the next one; the engine holds one.

### Enumerating, step by step

After `A`, `P` (echo `FF109778`), `F`, `W`, then `U` (`+USB`). Wait for
`4F 00 01 01` from the SE; the engine resets the bus by itself, and the SE
then sends `4F 00 05 04 01 00 01 40` and `4F 00 05 04 01 80 01 40`
(endpoint 0, both directions, 64 bytes). Then, as the capture's host did,
each line one `!` event, waiting for the IN after each:

| send | the SE should prepare |
|---|---|
| `!10000B0001080005010000000000` SET_ADDRESS 1 | `4F 00 02 03 01`, then `50 00 03 00 20 00` (status stage) |
| `!10000B0001088006000100000800` device descriptor, 8 | `50 00 0B 00 20 08 12 01 10 02 00 00 00 40` |
| `!10000B0001088006000100001200` device descriptor, 18 | 18 bytes: VID `2c97`, PID `4000` on the capture's device |
| `!10000B0001088006020309040E00` string 2 | `"Nano X"` in UTF-16 |
| `!10000B0001088006010309040E00` string 1 | `"Ledger"` |
| `!10000B0001088006000200000900` configuration, 9 | its total length in bytes 2-3 |
| `!10000B0001088006000200006000` configuration, 96 | **two** INs, 64 then 32: see below |
| `!10000B0001080009010000000000` SET_CONFIGURATION 1 | `50 00 03 00 20 00` |

Each SETUP is `10 00 0B 00 01 08` then the eight setup bytes as USB sends
them: bmRequestType, bRequest, wValue, wIndex, wLength, little-endian.

**An IN longer than 64 bytes comes in pieces.** The SE prepares 64, the
engine completes it, and the SE prepares the rest on its next turn. Keep
reading INs on that endpoint until one is shorter than 64 or the total
reaches wLength.

### An APDU over HID

Ledger's HID framing on endpoint 2, 64-byte reports: channel (2 bytes),
tag `05`, sequence number (2 bytes, from 0), and in the first report only
the APDU's length (2 bytes); then the APDU, continued in later reports, the
last padded with zeros. Each report is one OUT event:

```
!10004382 04 40 <64-byte report>          (spaces here for reading only)
```

The capture's host sent GET_APP_NAME_AND_VERSION (`B0 01 00 00 00`) on
channel `09DD`:

```
!100043820440 09DD050000 0005 B001000000 <zeros to 64 bytes>
```

and the SE answered with `50 00 03 02 30 40` (ready for the next) and an
IN on `82` carrying the same framing: `09DD050000 0002 5515` -- two bytes,
status word `5515`, device locked. The engine completes it with
`10 00 03 82 02 00` by itself. Responses longer than one report arrive as
several INs on `82`, sequence numbers counting up.

### If the SE never connects

What an SE does with a bus reset it did not connect for has not been
seen. `!0F000101` sends one by hand -- the engine does not refuse it -- and
the status still says the cable is in. If the SE answers descriptor
requests after that, USB works without its own connect; if not, it needs
whatever state makes it connect (the capture's SE 2.6.0 connected 2 s after
boot; the bench's 2.5.1 has done so only after an onboarding restart).

## Gotchas that cost hours

- **Drain the port to quiet before measuring.** A frame dump is 2064
  characters and the terminal may still be sending it when the next command
  goes out, so the previous run's pixels arrive where the ATR was expected.
- **Hex characters inside a `:` run used to run as commands.** Fixed, but
  worth knowing why a frame containing `d8`, `f4` or `0c` once deactivated
  the card mid-frame: uppercase `D` is deactivate. The bytes are the same
  either case; the parser takes `0-9 A-F a-f`.
- **`lost_q` in `s` must read 0.** It counts received bytes the buffer had
  to drop. At F/D = 4 a long reply lost 7 of them; at F/D = 8 it loses none,
  which is why the terminal asks for `97`. If it is not zero, the console is
  not keeping up with the contact and the two rates have drifted apart.
  The reply carries `60`, T=0's NULL procedure byte asking for more time, so
  answering it needs all of it. Three receive queues were written for this
  before the rate was changed instead, and all three were reverted; see
  `iso7816_burst_tb.v`, which reproduces the loss, and `partsel.v`, which
  clears the construct that was suspected.
- **`bit errors` is not zero after this device powers up, and that is the
  device.** A capture of it (`~/projects/visgrok`, 4 November 2026, with `dc`
  connected) shows noise on `sclk` and `cs_n` for about 300 us while it powers
  up, down to one-sample pulses at 200 MHz. Replayed through this design that
  counted 227 bit errors and 164 overruns at 100 MHz, 288 and 289 at 112, and
  delivered no byte. After that all 12524 bytes came through with no error, the
  12 frames landed in memory exactly as an independent decoder of the capture
  has them, and `?` counts 12 frames. So LD11 being lit says little unless it
  lights after boot. This was a simulation of the captured wires, not a board.
- **A loose SPI wire reads as `unknown` climbing while `data` climbs too.**
  An undriven `mosi` floats high, so every byte is `FF`: not a valid command,
  and the frame buffer fills with ones. Check `?` before trusting a display
  result.
- **The bench scripts are not in the repository.** `tools/local/` is
  deliberately ignored. The sequence above is all a replacement needs.

## Builds that misbehaved on the part: two signals on one long line

**EXPLAINED AND FIXED, 10 October 2026.** The same RTL, built at different
placements, gave on this board: `TTTT` instead of `+VCC`; a PPS sent as
`FF FF FF ...`; banners and line endings repeated hundreds of times; and no
answer at all -- all logic the testbenches pass. One build was taken apart:
`k` printed `8` as `0` and CR LF as `05 02`, bit 3 of the card half's output
byte gone, while the display half on the same port printed cleanly.

Every check inside the flow passed: 109 921 inter-tile joins matched
Project X-Ray's `tileconn.json`, 28 203 fixed hops its `ppips`, no lookup
table depended on a tied input, and the fault was unchanged at **half the
clock with identical placement and routing**, so it was not timing.
Configuration readback (`reticle program --readback`, written for this)
showed the part held the bitstream word for word, top and bottom halves,
and `--capture` showed the flip-flop itself holding the right value -- so
the value was lost on its way *out*.

The cause was in the router. A 7-series long line (`LV`, `LVB`, `LH`) is one
piece of metal with a different name in every tile, joined in the graph by
a free pip each way, and the router counted capacity per **name**. A long
line can be driven from either end, so it put one signal on `LV0` and
another on `LV18` of the same wire: 38 such pairs in that build, each route
valid on its own, shorted on the part. `route::physical_nodes` now merges
joined names into one node for capacity, and `reticle fpga --bitstream`
refuses a routing in which any physical wire carries two signals. The same
placement then printed `k` exactly and passed every burst.

## Silent, then a stuck counter: December 2026

**EXPLAINED, 11 December 2026: two faults, one in the flow and fixed, one a
build that needed `--timing-driven`.** The design built from master as
"Building it" then said (no `--timing-driven`) configured, raised `DONE`,
and answered nothing: not `?`, not `k`, at 2.000 Mbaud on `/dev/ttyUSB1`.
Every check inside the flow passed: all signals routed, every bit decoded,
the arcs exactly the router's.

**Not the host.** The TRNG measurement design loaded just before answered
its own commands on the same port at the same rate, and the RTL's own
testbench (`iso_display_tb.v`) passes. **Not the design.** The same sources
built by the flow of 15 October (`9c7ff526`) answered `?` and `k` exactly.

**First fault: the PLL had no reference.** Bisected over the flow with
today's sources (which build identically from 4 November on): good at
`5cd332fa` (9 November), silent at `50fe74c7` (9 December). Between them
the flow could not build this design at all for a while (`no path exists`
from `1988734b`, 3 December, or earlier, until `386a9c23`, 9 December), so
the bisect could not land on one commit. Reading the two decodes' clock
tiles did: the good build has `HCLK_CMT_L_X106Y26 HCLK_CMT_CCIO0_USED` and
the silent one does not, on the same road. This design clocks nothing with
`W5` but the PLL, so the pad's `CCIO0` goes straight onto
`HCLK_CMT_MUX_PLLE2_CLKIN1` with no `BUFG`, and from `afd6f413`
(20 November) that pip no longer set `USED`: the rule was written as "on the
roads into the clock backbone and the managers" and its code named only the
backbone's pips. Fixed in `src/fpga/xray/mod.rs`; held by
`tests/fpga_xray_pll_pad.rs`, which fails without the fix. With the fix
applied from `afd6f413` on, `386a9c23` builds a console that answers
everything.

CHECKED on the part as a single variable: today's flow with the fix gives
a bitstream whose decode differs from the silent one by that one line
(seven bytes of the file, with ECC and CRC). Loaded, it answered `?` with
`00000000000000000000000001000800` at once.

**Second fault: the same build then printed `k` as `0111111...` forever.**
`?` was right; the card half's emitter was not. The routed netlist
(`--routed-netlist`), simulated with `reticle sim --device` and a
testbench sending `k` at 2 Mbaud into `iso_display_pad`, prints the
constant exactly. So the logic the part was given was right. Configuration
readback with `--capture` (`reticle program --readback`, read through the
build's `--logic-location-file`; the captured bits read inverted here: an
idle emitter reads all ones) showed
the emitter's counter `status_left` wandering between 28 and 31 and the
128-bit shift register `status_sh` neither shifting nor holding -- flip-flops
in one slice updating while their neighbours on the same clock enable did
not.

Bisected again, with the fix applied from `afd6f413` on: the bitstream
changes at `338f80c4` (9 December), which grows the loaded region to hold a
clock manager's whole clock region. That changes nothing about the rules,
only where the default placer puts things: the bits went from 4 030
tiles to 4 540, the design spread wider.

CHECKED on the part as a single variable: the same sources with
`clock_mhz = 56` instead of 112 give the **identical** placement and
routing (the logic location files are byte for byte the same; the decodes
differ only in the PLL's registers). At 56 MHz, console at 1 Mbaud, `k`
came back exactly. So it is timing: without `--timing-driven` the flow does
not time paths at all, and this placement misses 8.93 ns. The
timing-driven build's own estimate is `clk_pll 9.08 ns of 8.93 ns` (two
endpoints late by the model) and on the part it answers `?`, `k` and `s`
exactly; `--place-rounds best` gave 9.19 ns and was not loaded.

What was suspected on the way and was **wrong**, kept because each looked
right for a while:

- The rebuffer enables of `a5f927f9` (the bad build has `GCLK9_ENABLE_BELOW`
  alone at `CLK_BUFG_REBUF_X60Y13`) and the bottom clock region they feed.
  Only the display half's digit counter and one lamp sit there, and neither
  is on the console's path.
- A slice bypass input reading a route's bounce (`BYP_ALT<n>` reaches
  `BYP<n>` by a wire with no bit). The pins around `status_left`'s carry
  chain carry what the netlist says.
- `--route-throughs off` fixed one build, but it moved everything; the
  half-clock run is the controlled one.

Not established: how much margin the timing-driven build has on this part,
or at what temperature it would fail. The model says it is 0.15 ns late
and the part disagrees; that is a reading of one board on one evening.

The flow now times the build without `--timing-driven` too (`F0410`), and
its estimate is **19.13 ns** (11 December 2026, today's flow; latest path
`core.host.u_tx.u_tx.busy_q` through three tables to the clock enable of
`core.card.status_sh`, 8.41 ns of it one 28-tile connection of a 135-sink
enable). That is above the 17.86 ns of the 56 MHz build above, which had
the same placement and routing and worked. So by the model the half-clock
build was late too, by 1.27 ns, and the part disagreed by more than it did
for the timing-driven build. A reading, not explained: the model may be
pessimistic on wide enables, or that path may not be exercised by `k`.
Either way the warning was right that 112 MHz was out of reach for that
placement; what it does not say is how far the part's own margin goes.

## What is CHECKED on hardware

**The 12 December 2026 flow, on the part.** Master at `f8242722` -- the
seedless 7-series placer with macros displacing, the router's graph
lookahead, timing-driven by default -- built this design as "Building it"
says in 155 s: `routed timing estimate: clk_pll 7.34 ns of 8.93 ns`, against
9.08 ns for the build that worked on 11 December. 203 004 bits decoded, 0
unexplained, the arcs exactly the router's. Loaded into SRAM it answered
`?` with `00000000000000000000000001000800`, `k` exactly five times out of
five, and `s` with `00000000000000001458000EC000A500` (the slow etu 5208,
state idle, `lost_q` 0). A burst of 200 `k` gave 22 lines, all exact: the
emitter's request queue holds 16 and drops the rest, as written. The card
was never activated. `examples/basys3/selftest.v` built by the same flow
(with `ip/bus/uart/rtl/uart_tx.v`, which it instantiates; sys 5.19 ns of
10 ns) printed `EADBEEF00003FFC200000000A5C31F<seq>` with the sequence
counting: carry, block RAM, distributed RAM, PLL count and PLL lock all
pass. What this does not show: margin, temperature, or the card and
display halves under traffic.

**The FPGA as the SE's MCU, 10 October 2026.** `A`, `P`, `F`, then `W`: the
board alone ran the secure element -- SESSION_START, then a ticker or a
status event for every turn the SE ended -- and the SE drew its PIN screen,
read back with `g`. `<` and `>` move the PIN cursor left and right: each
press is 100 ms on the button line, JC2 driven high for left and JC1 driven
low for right, which is the opposite pairing to what the constraints said
until both lines were read back idle and a press was watched on the screen.

**Held presses, 11 October 2026.** `[` `]` `{` `}` hold and release each
button for as long as the host likes, both at once included, with the lines'
levels read back through `s` at every step. Held 1.5 s, neither button moved
the cursor until it was released -- the device acts on the release -- and
`[{` then `]}` entered a digit: the first PIN dot filled and the delete glyph
appeared. `D` releases anything still held, because it powers the device
down and a held line would drive an unpowered input.


Activation in the mandated order; a real card's 14-byte ATR
(`3B1B8705322E352E310433000004`) with no parity or framing errors; a PPS the
card echoes exactly; the rate change; a 51-byte initialisation frame the card
acts on; and the device drawing into `ip/video/ssd1306_slave` -- 3072 bytes
through 83 commands, **zero unknown commands**, four consecutive identical
runs. The card clock measured 8.0000 MHz with a logic analyser.

Not established on hardware at the time of writing: the 1 Mbaud rate. The
`97` exchange and its loss figures are from `iso7816_burst_tb.v` and the
card owner's word that the device accepts it; the hardware runs above were
taken at F/D = 4.

## The Cynthion MCU-flash bridge (`smartcard_serial_mcu.v`)

A different board and a different job from the Basys 3 bench above, but the
same secure element: a **Cynthion** carries a Ledger Nano S secure element on
PMOD A and bridges its contact to a host program (`~/projects/ledger_console`)
that plays the element's MCU over SEPROXYHAL. `testdata/fpga/cynthion/
smartcard_serial.v` is that bridge; `smartcard_serial_mcu.v` is it with the
one thing a host over USB cannot do fast enough added in fabric.

**The problem, QUOTED from the element's behaviour.** From firmware 1.4 on the
element times four random 32-byte reads of the MCU's signed flash at boot
(UNSEC_CHUNK_READ_EXT, tag `0x33`, kind 2). A real MCU answers 37-41 us after
the element's status packet; an answer that crosses SE -> bridge -> USB
(1 ms frames) -> host -> bridge takes 805-2290 us, and the element shows "MCU
firmware is not genuine". The 37-41 us figure and the `0x33`/`0x60` byte
formats are QUOTED from `ledger_console` and its capture of a real device, not
measured here.

**The fix.** An in-fabric responder (`smartcard_mcu_resp.v`) reassembles the
element's SEPROXYHAL packets from the receive stream and, on a kind-2 read
immediately followed by the end-of-turn status `60 00 02 00 00`, injects the
answer toward the card ahead of the host's transmit FIFO: `12 | LL' (2 BE) |
image[OFF .. OFF+LL']`, `LL' = min(LL, 0x8000 - OFF)`. The 32 KB image lives in
block RAM (16 `DP16KD`, half the LFE5U-12F's EBRs), uploaded over a second,
vendor-class USB interface ("smartcard-ctl", class FFh) alongside the unchanged
CDC serial port. That interface also carries ENABLE, STATUS and CRC requests
and per-answer NOTICE records; `ip/bus/seph_mcu` is the framing precedent and
`ledger_console/src/{mcu,seph,bridge}.rs` the host side this is built to.

**What is CHECKED (in simulation, not yet on a part).**
`smartcard_mcu_resp_tb.v` drives the responder and asserts the exact answer
bytes read from the image, the end-of-flash clamp (OFF 0x7FF0, LL 0x40 -> 0x10
bytes), the empty answer for an offset past the image, that a **disabled**
responder drives nothing (so the host answers, byte-identical to today), that a
kind-2 read whose status is not the next packet does not answer, and that the
framer resets on each ATR and locks through the ATR + PPS preamble the host
strips. `smartcard_mcu_ctrl_tb.v` drives the control interface and asserts the
CRC32 against **Python's `zlib.crc32`** — an independent implementation — for a
loaded image (`0x38114b10`), the status field order and the notice packing, the
refusal of a LOAD while the card is powered (`0x84` error, code `0x01`, image
untorn), and the USB-reset clear. Both run in CI as
`tests/fpga_mcu_bridge.rs`. The ECP5 build is clean (`reticle fpga --device
ecp5-12f-CABGA256`, 16 `DP16KD` + ~4230 LUT4 + ~1710 FF, no width warnings).

**CHECKED on the part, 2026-11-20** (Cynthion r1.4, SE 1.4.2, through
`ledger_console`). The composite enumerates as `1209:0001`: `cdc_acm` binds
interfaces 0 and 1 (the card stream stays on /dev/ttyACM*, `bDeviceClass` kept
at `0x02`, no IAD needed) and the vendor interface 2 appears as class FFh. The
element booted to its PIN screen with the responder answering every MCU-flash
read in fabric: across MCU images 1.4, 1.5 and 1.6 it cleared the "MCU firmware
is not genuine" check, and all 142-144 kind-2 reads per boot (4 random probes
plus the sequential bulk reads to offset 0x7fb8) were answered at a uniform
latency of 0x30 = 48 clk = **0.8 µs** (a real MCU ~38 µs; the old host path
805-2290 µs), with `answered == triggers_seen` throughout, zero ERROR records,
and the CRC intact each run. The clamp, the reframe through ATR/PPS, and the
kind-2 trigger all held on silicon. MCU 1.7-1.12 show "not genuine" — a
**signing-key** mismatch (those images are signed with the Nano X's key id
`f1308974`, which an SE 1.4.2 predates and does not trust), not a probe-timing
or gateware fault: the element read the whole image first, same notice pattern
as the passing boots, so it is the signature check failing. Testing those needs
a newer SE. Reprogramming the board while it ran this (AUX-port) design was
clean — ISC_ENABLE took it offline without re-enumerating Apollo, so the
reconnect path of `docs/apollo-protocol.md` was not needed (that path is for a
control-port gateware, see there).

**Checked in simulation, pending the part.** The "smartcard-ctl" iInterface
string: the first bring-up read it back as an error (the host fell back to
class FFh, so nothing was blocked), from a defect where the string selection
was read combinationally off the SETUP during the data stage, when endpoint 0
no longer holds it — fixed by latching which string at the SETUP offer
(`usb_cdc_vendor_answers_the_interface_string` in `tests/ip_library.rs` pins
it). Its hardware read-back is for the next reprogram window. **Read back, 26
December 2026**, from the console bridge below, which instantiates the same
`usb_cdc_vendor_ulpi`: the kernel shows interface 2's string as
`smartcard-ctl`.

**One shared-IP change.** `ip/usb/usb_device_fs`'s `usb_ctrl_ep` gained a
`DESC_MAX` parameter (default 64) so the composite's 81-byte descriptor set
fits; at the default the `j` index is six bits as before, so every existing
design synthesises byte for byte as it did (the `ip_library` footprint and
`usb_descriptors_survive_lookup_table_mapping` tests confirm it). The
"smartcard-ctl" string descriptor is answered on `usb_ctrl_ep`'s class hook,
which is offered every GET_DESCRIPTOR it does not handle itself, so strings
needed no core change.

## The Cynthion console bridge (`smartcard_console.v`)

The MCU-flash bridge above, for a device that also drives a display and reads
two buttons — the same kind of device as on the Basys 3 bench at the top of
this file, on the Cynthion's two PMOD headers. `testdata/fpga/cynthion/
smartcard_console.v` is the bridge; `smartcard_console_ctrl.v` holds its
records, and its header is their definition.

**What is the same.** Everything a host of `smartcard_serial_mcu.v` uses: the
serial port (`1209:0001`, DTR raises and drops the card, the baud rate is the
bit time), the "smartcard-ctl" vendor interface and records `01..04` and
`81..84`. `mcu_ctrl`, `mcu_flash_resp` and `smartcard_seq` are instantiated
**unmodified**, because they are CHECKED on a part and a copy would not be. A
new block, `vendor_split`, stands in front of `mcu_ctrl` on the vendor pipe and
gives it its four record types; nothing new is sent unless a host asks.

**What is new.** The device's four-wire display bus is received
(`ip/bus/spi_display_rx`) into a display memory (`ip/video/ssd1306_slave`,
128 x 64) that the host reads as eight page records; the two button lines are
pressed by a record, for a time or until released; every header pad is watched,
level and edge count; and a spare pad can be made a second VCC pad.

### The wiring

**`smartcard_console.rcf` is the wiring, and the only place it is written.**
The Verilog names its ports by function and no ball. Moving a wire is one line
of that file and a rebuild.

| header | ball | signal | this end |
|---|---|---|---|
| A1 | `C9` | display SCLK | input |
| A2 | `B9` | display CS | input |
| A3 | `D11` | card I/O (the device's UART line) | open drain, the ball's pull-up |
| A4 | `C12` | card clock, 10 MHz (60 MHz / 6, `CARD_DIV`) | **output** |
| A10 | `C10` | card VCC | **output, and the card's whole supply** |
| B1 | `B4` | display D/C | input |
| B2 | `B5` | RIGHT button: idles high, a press drives it low | released, driven only during a press |
| B3 | `B6` | LEFT button: idles low, a press drives it high | released, driven only during a press |
| B4 | `B7` | card reset, high to run | output |
| B7 | `C5` | display MOSI | input |
| A7 A8 A9 | `C8 D8 D9` | `spare0..2` | released; see "VCC from a pad" |
| B8 B9 B10 | `A5 A6 A7` | `spare3..5` | released |

- **QUOTED, not checked:** which ball is which header pin, from Great Scott
  Gadgets' `cynthion_r1_4.py` (`Connector("pmod", 0, "C9 B9 D11 C12 - - C8 D8
  D9 C10 - -")`, `Connector("pmod", 1, "B4 B5 B6 B7 - - C5 A5 A6 A7 - -")`).
  A1 to A4 carried a card on the earlier rig, so those four are known.
  **A10 and B4 are CHECKED too**: an ATR needs the supply, the reset, the clock
  and the I/O line all to be where the table says, and one came. B2 followed
  the card's supply up and down and A2 moved at power-up and then idled high,
  which is what RIGHT and a chip select do. A1, B1, B3 and B7 have carried
  nothing yet; "CHECKED on the part" below has all of it.
- **A reading of the request, not a measurement:** that "UART" is the card's
  single half-duplex I/O contact and "UART_CLK" the clock **this end drives
  into the device**, as on every other rig in this file. If that line is one
  the device drives, `card_clk` must not be on it: two outputs would fight.
- The two press levels are the Basys 3 bench's, where they are CHECKED on that
  device. They are parameters: `--param RIGHT_PRESS_LEVEL=1`.

**The old bridge must not be activated on this wiring.**
`smartcard_serial_mcu.bit` puts VCC on A1, reset on A2 and the clock on A3,
which here are the display's clock and select — outputs of the device — and
its I/O line. Both bridges are `1209:0001` and look the same to `lsusb`. A host
for this wiring should send `LINES_REQ` (`08 00 00`) **before raising DTR** and
go on only if the answer is an `88`: the old bridge answers `84 02`.

### Building it

```sh
reticle fpga \
    testdata/fpga/cynthion/smartcard_console.v \
    testdata/fpga/cynthion/smartcard_console_ctrl.v \
    testdata/fpga/cynthion/smartcard_serial.v \
    testdata/fpga/cynthion/smartcard_mcu_resp.v \
    testdata/fpga/cynthion/smartcard_mcu_ctrl.v \
    testdata/fpga/cynthion/usb_cdc_vendor.v \
    ip/usb/usb_cdc_acm/rtl/usb_cdc_req.v \
    ip/usb/usb_cdc_acm/rtl/usb_cdc_acm.v \
    ip/usb/usb_cdc_acm/rtl/usb_cdc_acm_ulpi.v \
    ip/usb/usb_device_ulpi/rtl/usb_ulpi_link.v \
    ip/usb/usb_device_fs/rtl/usb_ctrl_ep.v \
    ip/bus/iso7816_uart/rtl/iso7816_uart.v \
    ip/memory/fifo_sync/rtl/fifo_sync.v \
    ip/memory/ram_wrapper/rtl/ram_sdp.v \
    ip/bus/spi_display_rx/rtl/spi_display_rx.v \
    ip/video/ssd1306_slave/rtl/ssd1306_slave.v \
    ip/util/cdc_sync/rtl/cdc_sync.v \
    --top smartcard_console --device ecp5-12f-CABGA256 \
    --constraints testdata/fpga/cynthion/smartcard_console.rcf \
    --bitstream smartcard_console.bit
```

**CHECKED, 26 December 2026.** 5895 `LUT4`, 2721 flip-flops, 515 carry cells,
246 distributed RAMs, 18 of the part's 56 `DP16KD` (16 the image, one the
display memory, one its copy) and 36 pads. All 282368 set bits decode back
through the database with 0 unexplained, and the arcs they select are exactly
the 83194 the router chose. No warning but the pin-list note every Cynthion
build prints (`F0202`). Built a second time from the same sources, the file is
byte for byte the same (SHA-256 `2efb9e3d…a6816`), and that is the one that was
loaded.

**Moving a wire is a seven-minute round trip**: 410 s for that build, on a
shared machine. `--place-effort 1` took 290 s on a revision a few dozen lookup
tables smaller — not the tenth its help text suggests, because on this design
the router is most of the time and the annealer is not. It is still the
setting for trying a wire; build the one you keep at the default.

### The records

`type(1) | len(2 BE) | payload` on the vendor bulk pair, beside the old ones.
The byte layouts of `LINES` and `DISPLAY_STATUS` are in
`smartcard_console_ctrl.v`'s header and are not repeated here.

| type | record | what it does |
|---|---|---|
| `05` | `DISPLAY_REQ` | copy the display memory now and send it |
| `06` | `DISPLAY_AUTO en` | send it after every frame the device completes |
| `07` | `BUTTONS state ms(2)` | bit 0 LEFT, bit 1 RIGHT; `ms` = 0 holds, otherwise released after `ms` milliseconds. Refused (`84 03`) unless the card is running |
| `08` | `LINES_REQ` | the monitor: every pad's level and its edges since the last one, the UART's counters, how often VCC has been raised |
| `09` | `DISPLAY_STATUS_REQ` | the display model's state and its counters, the receiver's errors |
| `0A` | `DISPLAY_RESET` | zero the receiver, the model and the counters; the memory is kept |
| `0B` | `VCC_GANG mask` | spare pad *n* becomes a second VCC pad. Refused (`84 01`) while VCC is on |
| `0C` | `TRACE_REQ page` | 32 entries of the edge trace, page 0 to 7: when I/O, this end's own drive of I/O, CS, RST, VCC, RIGHT and LEFT each moved, in 60 MHz cycles since VCC rose |
| `0D` | `CORE_RESET` | every register this side of the USB device back to its reset value, without reconfiguring; not answered; refused with `ERROR 01` while VCC is on |
| `0E` | `FULL_RESET` | the same for the whole design, the USB device included: the host sees it leave and come back |
| `0F` | `OFF_HOLD on` | `01`: while VCC is off the display bus and both buttons are driven low and not released; `00`, the reset value, releases them at all times. Taken only while VCC is off; `LINES` byte 28 bit 6 |
| `85` | `FRAME_PAGE` | one of eight: `seq page flags frames(2) data(128)` |
| `88` `89` | `LINES`, `DISPLAY_STATUS` | 29 and 21 bytes |
| `8C` | `TRACE` | `version page count(2) data(128)`: `count` entries are held, 256 at most, four bytes each -- the levels after a change, then the time, 24 bits |

A frame is copied to a second memory before it is sent, so a page is not
half one frame and half the next; flag bit 1 says when the device wrote during
the 17 us the copy takes. Eight records and not one, so one of `mcu_ctrl`'s
notices waits behind a page and not behind a frame. No record's length on the
wire is a multiple of the endpoint's 64 bytes, so each ends in a short packet.

**Opening it.** `DISPLAY_AUTO` survives a host that exits without a bus reset.
A host that expects answers in order sends `06 00 01 00` first and reads until
the pipe is quiet.

**Opening the serial port powers the card**, because the kernel raises DTR on
open, so anything that opens a new `ttyACM` by itself would power it at every
enumeration. On the bench machine nothing does: ModemManager 1.24 runs there
with its strict filter, which probes an ACM port only when the interface
declares an AT protocol, and this one declares none (`PROTOCOL_NONE` in
`usb_cdc_vendor.v`). CHECKED the plain way, 26 December 2026: `activations`
read 0 after enumeration with ModemManager running. That descriptor byte is
doing a job; leave it at zero.

**The line settings are trusted blindly, and for some hours that was believed
to have cost a card.** The bridge takes the bit time from the baud rate and the convention
from the parity setting, checks neither against the card, and sends whatever
the host writes as soon as the card is running. Bytes written while the port
is at the wrong rate therefore reach the card as *different bytes*. On
26 December 2026 a correct PPS written with the wrong line settings did that
— the account of the device's owner, from the other client's side; the
bridge keeps no record of what it sent — and for the rest of that morning the
device did not complete an ATR. **That the one caused the other was wrong:**
the device answers in full on the first activation after every
reconfiguration of the FPGA, and did so before and after ("What is CHECKED"
has what was measured; and that reading fell in its turn, because the device
had no supply at all — "There was no supply", at the end of that section).
The hazard is real
all the same. Until the bridge has a
guard of its own, a client must: set the ATR's rate at once after the open
that raises DTR (there are 10 ms before the clock starts, and the kernel
keeps the last settings between opens); write nothing until all of the ATR
has been read; and change the baud only after the PPS echo has been read
back.

**The card clock is 10 MHz, and every rate follows from it.** It was 7.5 MHz
(`CARD_DIV` 8, what `smartcard_serial.v` uses) until the afternoon of
26 December 2026, so everything dated that day below was measured at 7.5 MHz
and 20161 baud. 10 MHz is the standard for this device from then on. QUOTED,
from the device's documentation by its owner: the clock may be anything from
5 to 15 MHz. The bridge's bit time is 60 MHz / baud and the card's is F/D
card clocks, so the host sets 10 MHz / (F/D):

| when | F/D | baud | bit time, 60 MHz cycles |
|---|---|---|---|
| the ATR and the PPS exchange | 372 | 26882 | 2232 |
| after `PPS1 = 87` | 4 | 2500000 | 24 |
| after `PPS1 = 97` | 8 | 1250000 | 48 |

`87` and `97` and their F/D are the Basys 3 bench's findings for this family
(above); neither rate has been run on this bridge. A rate carried over from
another rig is wrong here — 20161 and 1875000 from the 7.5 MHz bridge, 21505
and 2 Mbaud from the 8 MHz bench — and a wrong rate does not fail: it sends
different bytes. Parity chooses the convention and nothing else (odd is
inverse; none and even are both direct), and stop and data bits are not
looked at: the framing on the wire is the UART's own.

### VCC from a pad

The card's supply is ball `C10`: one `LVCMOS33` output. **It is enough for
the device to answer its reset with a clean ATR and to sit powered for three
seconds** — CHECKED once, 26 December 2026, below. Whether it is enough when
the device is working — a display being drawn, flash reads being answered — is
not known, and the design is built so that the answer can be read rather than
guessed.

**What the bitstream asks of the pad (a reading of the database, not a
measurement).** The pad is written as `OUTPUT_LVCMOS33` and nothing else. In
Project Trellis' `PIOT0` those bits are `F15 F16 F17` among others, which is
exactly the pattern its `PIO*.DRIVE` field lists for **8**; `16` is the same
pattern with `F18` added. `set_io -drive` is parsed and writes nothing on this
family (`docs/fpga-trellis.md`, "What remains"), so 8 is what a pad gets
whatever the constraints say. What that is in ohms, and what this device
draws, are numbers this repository does not have.

**What to watch, all of it in `LINES`:**

- **`RIGHT`'s level and edge count.** If the device pulls that line up to its
  own supply, as its idling high suggests, it is a logic-level view of the
  card's VCC from the far side of the pad: high while the card is on, and an
  edge nobody pressed is the supply crossing a logic threshold. That the
  pull-up is to the card's own rail was an assumption; it is now OBSERVED, and
  confirmed by the person who wired it. The line read low with the card off,
  rose once when VCC did, stayed high with no further edge for the three
  seconds the card was on, and fell once with it.
- **A spare pad wired to the card's VCC** is the same without the assumption.
- **Parity errors**, which stay at zero on a healthy contact, and whether the
  ATR arrives at all (`characters received`).
- **Activations**, against how many times DTR was raised.

A logic input is a poor voltmeter: it says the rail is above a threshold
somewhere between LVCMOS33's 0.8 V and 2.0 V, not that it is above what the
device needs. A droop that stays above that is invisible here and wants a
meter or a probe on the card's VCC pin.

**If one pad is not enough**, in order of effort:

1. **Gang more pads** (`0B VCC_GANG`). Wire spare pads to the card's VCC beside
   A10 and name them in the mask: each is then driven with the sequencer's own
   VCC, level for level, so *n* pads source *n* times what one does and still
   pull the rail low when the card is off. Taken only while VCC is off; kept
   across DTR cycles; withdrawn by a bus reset once VCC is off. A pad named by
   mistake is pulled low, and driven high only when the card is next powered.
   CHECKED in simulation and in the mapped netlist, and on a part as far as a
   pad with no wire going low and coming back; never with VCC up.
2. **Capacitance at the card**, if the trouble is a dip under a burst and not
   the average. The cost is the rise: the sequencer waits 10 ms (`VCC_SETTLE`)
   between VCC and the clock, which a large capacitor behind a pad's resistance
   can outlast.
3. **`DRIVE=16`**, one more bit per pad. This backend does not write it today.
4. **A switch.** The pad drives a load switch from the header's 3.3 V and
   carries no current itself, which is what the Basys 3 bench's relay is.

**What not to do:** feed the card from the header's 3.3 V pin directly, or
pull a card line up to it. Every line to the card is held low while its supply
is off, VCC included, because a line that is high into an unpowered device
feeds it through that pin's protection diode. A pull-up belongs on the card's
own VCC.

### What is CHECKED

**In simulation**, by `tests/fpga_console.rs`, which runs:

- `smartcard_console_ctrl_tb.v` — the vendor pipe as the top level wires it.
  The old records answer behind `vendor_split` as they do without it (the CRC
  is the value Python's `zlib.crc32` gives); every field of `LINES` and
  `DISPLAY_STATUS` is where the header says; frames are sent from the copy
  while the memory is rewritten, with a notice let out between two pages; a
  press lasts exactly its milliseconds and does not outlive the card or a bus
  reset; the gang is not taken or withdrawn while VCC is on; a bus reset in
  the middle of a frame leaves nothing to come out afterwards.
- `smartcard_console_tb.v` — the whole core, with a model card and a model
  display master. A flash read on the contact is answered from the image the
  host loaded; a frame drawn over SPI comes back byte for byte; a byte clocked
  in before the card runs is not counted. **Every clock** it checks that while
  VCC is low the clock and the reset are low, that the contact is never
  pulled low unless the card is running (it was the opposite until
  26 December 2026: see "The contact is released" below),
  that no button line is driven unless the card is running, and that the gang
  does not change while VCC is up.
- the constraints against the design: every pad placed once, no ball twice,
  the one pull-up on the card's I/O.
- the mapped netlist: the supply, reset and clock are outputs, the display
  bus is four pads held low or released (`OFF_HOLD`), and the contact, the buttons and the spare pads are
  buffers with a tri-state net of their own. What each drives when it drives
  is read off the same netlist: the contact a constant zero, a spare pad the
  net the VCC pad itself is driven from, LEFT a one for a press (and a zero while `OFF_HOLD` holds it) and RIGHT a
  zero.

Eleven deliberate faults were put into the design and each was caught by the
test whose header says it would be. Eight in the logic: a press not fenced by
the card running, the gang taken with VCC on, the gang dropped under a live
supply, the display not held in reset, the copy never written, the
written-during-copy flag never set, a timed press a millisecond short, `LINES`
not zeroing its counts. Three in the top level's pads: a ganged pad driving a
constant one, a spare pad never released, the contact driven high instead of
released.

**CHECKED on the part, 26 December 2026** (Cynthion r1.4 with the wiring above
attached). First **with the card unpowered** — DTR not raised, `activations`
reading 0 throughout — everything in this list:

- The bitstream loaded into SRAM through Apollo, `DONE` high, and the board
  enumerated as `1209:0001` on its AUX port: `cdc_acm` on interfaces 0 and 1,
  interface 2 class FFh with its string read back as `smartcard-ctl`.
- **The records, over the real endpoint.** `STATUS` and `CRC_REQ` through
  `vendor_split` (the CRC of the never-loaded image is `011ffca6`, which is
  `zlib.crc32` of 32768 zero bytes: the block RAM starts empty); an unknown
  type answered `84 02` and nothing else; `LINES` came as 29 bytes and its
  second read showed the counts zeroed; `DISPLAY_STATUS` showed the model's
  power-on state (off, contrast 127, page addressing); `DISPLAY_REQ` returned
  eight pages of one copy, 136 bytes each across three packets. The
  testbenches drive bytes and not packets, so this is the first time a record
  longer than a packet went through `usb_bulk_ep`.
- **The pads, with the card off.** SCLK, MOSI, D/C, CS, LEFT and RIGHT all
  read low with no edges, and the six spare pads all read high: a pad with a
  wire to the unpowered device is held down and a pad with nothing on it
  floats up. That is the split the table predicts, six and six, and so the
  first evidence for the rows quoted from the platform file — that those six
  balls are the six wired pins, not which signal is on which. RIGHT reading
  low also fits its pull-up being to the card's own rail: from the header's
  3.3 V it would read high.
- **A spare pad's enable has the right sense.** `VCC_GANG` on `spare0`, which
  has no wire, took it from floating high to driven low — VCC's level while
  the card is off — with one edge counted and its neighbour untouched; `gang
  off` let it float back. What a ganged pad does while VCC is *high* has not
  been seen.

**One activation, the same day** — the first time this device was powered
from a pad. DTR was raised once, the card left on for three seconds and DTR
dropped; `activations` went from 0 to 1.

- **The ATR came, whole and clean**: `3B 1B 87 05 32 2E 30 2E 32 04 33 00 00
  04`, fourteen characters, **no parity error**. The host read the first
  11.5 ms after DTR and the last at 21.9 ms, times that include USB's 1 ms
  frames; the sequencer's own wait before the clock is 10 ms of that.
  `T0 = 1B` promises `TA1` and eleven historical bytes and eleven arrived, so
  nothing is missing; five of them are the text `2.0.2`. Read at 20161 baud,
  set 0.1 ms after the port was opened.
- **While it was on**, `LINES` showed VCC, clock, reset and the I/O released;
  RIGHT high after one edge and no more; CS high after three edges in the first
  0.4 s and still; LEFT low; SCLK, MOSI and D/C low with no edge at all. The
  six spare pads did not move.
- **No display traffic in those three seconds**: no command and no data byte,
  and one SPI bit error, most likely CS's three edges as the supply came up
  (an inference; nothing recorded which edge it was). **That silence is the
  device's normal behaviour**, on the word of the person who built the rig:
  nothing further happens until the ATR is answered and a session starts, and
  nothing was sent to the card here. So this says the bus was quiet when it
  should be, not that it works.
- **After DTR dropped**: everything off, I/O, CS and RIGHT each one edge down.

So a single pad carries this device through reset and an idle three seconds.
That is all it shows. No byte has been sent *to* the card on this rig, no
frame has been received, no flash read answered and no button pressed.

**Later the same day the same activation no longer gave an ATR**, after
another client had used the port (fourteen activations and 28 bytes written
to the card, by this bridge's counters, with 8 characters back in all). With
this bridge untouched in between — the same bitstream, never reloaded, the
same 20161 baud and no parity — three more activations were made and the
line monitor polled every 0.09 ms:

- VCC at 0.1 ms after DTR; **RIGHT high by 0.3 ms**, so the rail passes a
  logic threshold within a fraction of a millisecond; the clock at 10.1 ms
  and reset released at 10.2 ms, as built; the device pulls CS low and starts
  its first character at 10.9 to 11.1 ms.
- Then it stops. Twice the host read `FB`, with exactly four edges on the
  contact: `3B` whose last two data bits were never driven low. Once it read
  `3B` and six more edges that did not make a character. Nothing followed in
  the 0.4 s or 1.5 s the device was left running.
- **The supply is not the cause.** Two of those runs were cold starts from
  the VCC pad, minutes after the last power-down; the third was with the
  device's VCC moved to the header's 3.3 V, powered throughout and reset by
  RST alone. The three failed the same way, at the same point. A reading made
  in between — that one pad sagged under the device's load — was wrong, and
  so was the idea that it wanted longer between VCC and the clock: with VCC
  permanent it had had minutes.

- **Two resets later it did not start at all.** With VCC still on the
  header and never removed in between, the nineteenth and twentieth
  activations showed no CS pulse and no edge on the contact in 3 s and 0.4 s:
  nothing after reset, where it had at least begun.
- **A real power cycle brought the earlier behaviour back, and no more.**
  With VCC returned to the pad, the twenty-first activation was a cold start:
  CS low at 11.0 ms, `3B` whole and delivered, then six more edges inside
  about 0.2 ms — too close together to be bits at this rate — and silence,
  with CS left low. So the total silence was a state that reset alone does
  not clear and removing power does; the stop inside the ATR is not. What
  those last edges are cannot be told from a monitor polled every 0.09 ms.

What changed is therefore in the device and survives a power cycle. What put
it there is not something this bridge can show: its owner's account is in
"Opening it" above.

**That conclusion was wrong, and it is left here because of how it was
reached.** Every activation above was made on a bitstream that had already
activated the device once; nobody had asked what the first one after a load
does. Asked, the answer was the same at every clock tried:

| card clock | first activation after a load | every later one |
|---|---|---|
| 7.5 MHz | the whole ATR, 1 of 1 | `3B`, `FB` or nothing, 5 of 5 |
| 10 MHz | the whole ATR, 4 of 4 | `3b` or `fb`, 7 of 7 |
| 12 MHz | `3b 1b 87 05 32 2e`, then cut inside the sixth character as CS rose | `3b`, 1 of 1 |

The device is not broken, and "the supply is not the cause" above proves
less than it says: the two runs on the header's 3.3 V were resets of a device
that had already run on that bitstream, which is the case that fails on any
supply tried. A cold start on a stiff supply has not been made.

What does not bring the good activation back, each CHECKED by one activation
or more: time (7.5 minutes off, then `3b`; 100 seconds off and a reload, then
the whole ATR); the host's line coding as a first open has it (9600 stored,
then the ATR's rate: `fb` twice); a USB bus reset; and `CORE_RESET`, which
puts every register this side of the USB device back to its reset value
without reconfiguring (`3b`). What does not use it up: raising VCC for 2.4 ms
with no clock and RST never released, straight after a load — the full
activation after that still gave the whole ATR. So it is the device having
*run* that matters, and only a reconfiguration undoes it. A reconfiguration
does two things `CORE_RESET` does not: it lets go of every pad for about
1.3 s (QUOTED, from this backend's own notes on the database: an unconfigured
PIO has a weak pull-down), and it resets the USB device, which leaves the bus
and comes back. `FULL_RESET` (`0E`) does the second without the first and
exists to tell them apart; **it has been simulated and not run**, because the
device on the bench is the only one of its kind and is not activated to
satisfy curiosity.

**What the edge trace (`0C`) shows**, to 17 ns, in five activations: this end
does the same thing every time. VCC at 0 with the contact released; the clock
at 10000.07 us; RST at 10050.02 us, 500 card clocks later; this end's own
drive of the contact never asserted; no parity error. The device pulls CS low
857 to 902 us after RST and starts `3B` 7.4 to 7.8 us after that, good run or
bad. A good run is `3B 1B`, a pause of 2.83 ms — the same at 12 MHz, so it is
the device's own time and not clock-derived — the other twelve characters,
and CS low until 64 ms. A bad one is either `3B` cut after its sixth data bit
(the two zero bits that end it never driven, read as `FB`), with CS released
248 us after it fell; or `3B` whole, then two low pulses of under 83 ns one bit
time apart where the parity and stop bits are, then nothing, with CS held low.
Those pulses are the "six more edges" of the paragraph above. In no run did
the display bus carry a byte: CS moves and SCLK does not.

Two differences were measured and neither decides anything yet. The first
rise of VCC after a load reaches RIGHT's threshold about 7 us sooner than any
later one (104 against 111 us, 2 of 2 against 4 of 4) — but an activation
with the slow rise gave the whole ATR. And the gap from CS falling to the
start bit was 7.43 and 7.48 us in the two good traces and 7.70 and 7.78 us in
the two bad ones, which is four samples.

**The clock divider could not divide by an odd number** and nobody had asked
it to: `CARD_DIV/2 - 1` made 15 MHz of a request for 12. It is one counter
over the whole period now, 2 cycles high and 3 low at 12 MHz, and
`smartcard_seq_tb.v` holds a second sequencer to it. **A port closed and
opened again at once took VCC low for one 60 MHz cycle**, which no pad
follows: the card was given a warm restart for a cold one. VCC now stays off
`OFF_MIN` cycles, 200 ms here, counted from reset and from the end of every
deactivation; the older bridges keep 0 and their behaviour. Both are CHECKED
in simulation, each by a test that fails with the change taken out; the
divider has run on the part at 12 MHz, the off time has not run on a part.

**The contact is released at all times but for a zero bit the host sent.**
Until that afternoon this bridge, like `smartcard_serial.v`, pulled the
contact low whenever the card was off, again as a step of the way down, and
for 2 etu after a character with bad parity. The device's owner: "you should
never drive I/O when not transmitting". All three are gone here
(`PARITY_RETRY` is 0), and the testbench fails on a contact pulled low with
the card not running; that check was seen to fail with the old line put back.
The older bridges are unchanged. One thing follows that is not liked: with
the contact released and VCC at 0 V, the ball's own pull-up is the one path
from 3.3 V to an unpowered card. On the part the contact still read low with
the card off, so the card's pin holds it under a threshold.

Four more activations on that build, one load, nothing sent to the card:
the first gave the whole ATR; a plain second, `3b`; a third after `OFF_HOLD`
had held the six listened-to lines low for 2 s, `fb`; a fourth after
`FULL_RESET`, `3b`. The second of them showed what a released pad with no
pull does — RIGHT read high 0.27 us after VCC rose where a cold start takes
100, because the line had kept its charge for the 2 s between — and the third
that this was not the cause. Two more pairs made for the owner's own capture
went the same way.

**There was no supply.** At the end of that day the owner found that the
baseboard under the device does not connect VCC to the chip: "we've been
powering the chip through rst/clk/etc". Every activation in this section,
about thirty-five of them, ran a chip fed through its signal pins. That
accounts for a device that stops at a different point each time and for
nothing here having cured it; why a reconfiguration bought one good ATR was
never found and is no longer a question about this bridge. **Every reading
above that blames the bridge, the host's line settings or the device is
withdrawn**, and none of the timings measured on the device — the pause
inside the ATR, CS, the power-up edges — says anything about one that has a
supply. What stands is what was checked without the device: the simulations,
the pad tests and the bit-for-bit decode of each build. The lesson is the one
this file already had and that was not applied: the rail was never measured.

**Not checked by anything:** the display's three other wires and LEFT, which
have carried nothing; whether one pad feeds the device when it is busy and not
idling; the display bus's rate against this clock (the receiver samples at
60 MHz and wants `sclk` at 15 MHz or less, `ip/bus/spi_display_rx/README.md`);
the two press levels on this device; and timing in nanoseconds, which this
flow cannot give for an ECP5. What can be said of the last is a count: by LUT
levels on the mapped netlist, carries not counted, the new blocks are at most
7 deep, against 10 in `mcu_ctrl` and 8 in `mcu_flash_resp`, which run on a
part at this clock.
