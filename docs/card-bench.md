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
it). Its hardware read-back is for the next reprogram window.

**One shared-IP change.** `ip/usb/usb_device_fs`'s `usb_ctrl_ep` gained a
`DESC_MAX` parameter (default 64) so the composite's 81-byte descriptor set
fits; at the default the `j` index is six bits as before, so every existing
design synthesises byte for byte as it did (the `ip_library` footprint and
`usb_descriptors_survive_lookup_table_mapping` tests confirm it). The
"smartcard-ctl" string descriptor is answered on `usb_ctrl_ep`'s class hook,
which is offered every GET_DESCRIPTOR it does not handle itself, so strings
needed no core change.
