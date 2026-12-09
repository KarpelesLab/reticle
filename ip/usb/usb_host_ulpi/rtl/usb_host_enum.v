// usb_host_enum — what a USB host does to a device that has just been
// plugged in: see it, reset it, ask it what it is, give it an address and
// a configuration.
//
// What it does
//   The sequence below is USB 2.0 §9.1.2's, with the waits §7.1.7.3 and
//   §9.2.6 put on them, and every step of it is one or more control
//   transfers on `usb_host_sie`:
//
//     1.  **Attach.** A full-speed device pulls D+ up through 1.5 kOhm
//         against the host's two 15 kOhm pull-downs, so an idle downstream
//         port sits at SE0 and a device makes it J. `LineState` says so,
//         and K instead of J is a **low-speed** device, which this host
//         reports and, unless `LOW_SPEED` is set, does not talk to. §7.1.7.3 asks for the
//         change to be stable for 100 ms before anything is done about it,
//         which is `DEBOUNCE_CYCLES`: a plug being pushed in bounces.
//
//     2.  **Reset.** SE0 for at least 50 ms from a root port (§7.1.7.5,
//         TDRSTR), which a ULPI host
//         drives by writing Function Control rather than by transmitting
//         anything — see `usb_ulpi_host_link`'s header for the quotation
//         and `FUNC_CTRL_SE0` below for the byte. Then §7.1.7.3's 10 ms of
//         recovery before the first transaction, and this waits longer.
//
//     3.  **The device descriptor, twice.** Eight bytes first, because
//         until byte 7 of it has been read the host does not know what
//         `bMaxPacketSize0` is and has to assume the smallest a full-speed
//         device may declare, which §5.5.3 makes 8. Then the whole
//         eighteen with the real size, which is also the first thing that
//         proves a multi-packet data stage and its toggle work.
//
//     4.  **An address**, and `SET_ADDRESS` is the one request whose
//         effect must wait for its own status stage (§9.4.6): the device
//         answers at its **old** address and only then changes. The
//         transfer is therefore finished at address 0 and everything after
//         it is at `DEV_ADDR`, with §9.2.6.3's 2 ms of recovery in between
//         — `ADDR_SETTLE`, and again this waits longer.
//
//     5.  **The device descriptor again**, at the new address. Nothing in
//         USB asks for this; it is here because it is the one transaction
//         that distinguishes "the address was accepted" from "the device
//         is still answering at 0", and the two look identical until
//         something addresses it.
//
//     6.  **The configuration descriptor, twice**, for the same reason as
//         the device descriptor: the first nine bytes carry
//         `wTotalLength`, and only then is it known how much there is.
//         `DESC_MAX` caps what is read, because a configuration descriptor
//         can be hundreds of bytes and what is downstream of this has a
//         buffer.
//
//     7.  **A configuration**, `SET_CONFIGURATION` with the
//         `bConfigurationValue` byte 5 of that descriptor gave. Not a
//         constant 1: the value is the device's to choose, and a host that
//         assumes 1 is wrong on a device that numbered it anything else.
//
//   **The descriptor bytes leave as a stream**, with the offset of each
//   byte in its descriptor and which descriptor it is. A consumer that
//   writes `desc_data` at `base[desc_tag] + desc_index` never has to undo
//   anything: a transfer that failed is retried and the retry writes the
//   same offsets again, and `desc_done` is the only thing that says the
//   descriptor is whole. Nothing is buffered here — the three fields this
//   sequence needs for itself (`bMaxPacketSize0`, `wTotalLength` and
//   `bConfigurationValue`) are caught out of the stream by their offsets
//   as they go past, and a buffer for the rest would be a buffer the
//   consumer has anyway.
//
//   **The data toggle** is this module's, because it is a property of a
//   transfer and `usb_host_sie` deliberately holds none. A control
//   transfer's data stage starts at DATA1 whichever way it points (§8.5.3)
//   and alternates; the status stage is always DATA1.
//
//   **A NAK is not a failure.** A device may answer NAK for as long as it
//   likes while it gets ready, so a NAK re-sends the transaction and the
//   bound on that is a **clock**, not a count: `NAK_CYCLES` for the whole
//   control transfer. A count would be a different limit for a slow device
//   than for a fast one.
//
// THE PIPE, WHICH IS WHAT A CLASS DRIVER STANDS ON
//   Once the device is configured this module used to stop. It still does,
//   unless something asks: `c_start` with `up` high runs **one** thing on
//   the device this sequence found and reports it on `c_done`.
//
//     c_kind  what is run
//     0       a control transfer with no data stage: `c_setup`, then the
//             IN status stage
//     1       a control read: `c_setup`, IN packets until `wLength` bytes
//             or a short one, then the OUT status stage. The bytes leave on
//             `c_data` / `c_valid` with their offset in the transfer on
//             `c_index`
//     2       **one IN transaction** on endpoint `c_endp` — which is what
//             an interrupt IN transfer is on the wire (USB 2.0 §8.5.4). The
//             bytes leave the same way; `c_rx_toggle` says which of DATA0
//             and DATA1 arrived and **the toggle is the caller's**, since
//             it is a property of an endpoint and this module has none
//             but endpoint 0's
//
//   The control engine is the one the enumeration itself uses — the same
//   toggles, the same NAK clock, the same short-packet rule — so a class
//   driver's GET_DESCRIPTOR is not a second implementation of anything.
//   `LEN_W` is how wide a control read's length is: the enumeration never
//   needs more than seven bits and a HID report descriptor often does.
//
//   **A byte on `c_data` is not yet a byte of the transfer**, for the
//   reason `usb_host_sie` gives about `in_push`: it arrives before the
//   packet's CRC16 is known. A packet that turns out broken is asked for
//   again and its bytes come round again **at the same `c_index`**, so a
//   consumer that stores by index never notices and one that parses in
//   order sees an index it was not expecting and knows to start over.
//
//   There is no control transfer with an OUT data stage, so no SET_REPORT.
//
// GOING ROUND AGAIN, WHICH IS `REARM`
//   With `REARM` zero this is the instrument it was: `E_UP` and `E_FAIL`
//   are where it stops, and the report stays true of whatever was there.
//   With it set:
//
//     * **a detach is seen.** "When in FS or LS modes, the Link is expected
//       to handle all disconnect detection" (USB3320 DS00001792E §6.2.5.1),
//       and what it has to go on is LineState: SE0 that lasts. USB 2.0
//       §7.1.7.3 calls 2.5 us of it a disconnect; `DETACH_CYCLES` is far
//       longer, because every packet ends in two bit times of SE0 — 80
//       clocks of it at low speed — and the transceiver this was written
//       beside reports LineState out of a backlog. From any stage in which
//       a device is there and the host is not itself driving a reset, SE0
//       for `DETACH_CYCLES` goes back to `E_IDLE`, by way of `E_FLUSH`.
//       **It also has a ceiling, and the ceiling is the frame.** This
//       host's own SOF takes the pair out of SE0 once a frame whether or
//       not anything is listening, and the transceiver reports it: "after
//       STP is asserted each FS/LS bit transition will generate a RXCMD"
//       (DS00001792E §6.2.4). So a count as long as a frame never finishes
//       on an empty port, and the default is a quarter of one;
//     * **`E_FLUSH` waits for the transaction engine to be idle**, and it
//       is not a formality. A transaction in flight when the device left
//       ends in a timeout some time later, and `trn_done` carries no name:
//       if a new enumeration had started by then, that timeout would be
//       read as the answer to its first SETUP;
//     * **a failure is tried again.** `E_FAIL` waits `RESET_RECOVERY` and
//       goes round by the same path, so a device that is still on the port
//       is debounced, reset and asked again, and `failed`, `fail_stage`
//       and `fail_status` keep saying what went wrong until one comes up;
//     * **`c_lost`** is how whatever is on the pipe says the device has
//       stopped answering it, and is handled as a failure at `E_UP`.
//
// LOW SPEED, DIRECTLY ATTACHED
//   With `LOW_SPEED` zero a device that pulls up the other line is reported
//   on `low_speed` and nothing is sent to it, as before. With it set, the
//   same sequence runs with three differences and no more:
//
//     * Function Control is `46h` after the reset and not `45h` —
//       `XcvrSelect = 10b`, the "Host low Speed" row of DS00001792E
//       Table 5-1 and "ULPI LS Host (XcvrSelect = 10b, DpPulldown = 1b,
//       DmPulldown = 1b, TermSelect = 1b)" in the figure of ULPI 1.1
//       §3.8.5.3.1;
//     * the idle the pair must be back at after the reset is the other one;
//     * `ls` tells `usb_host_sie` to count in low-speed bit times and to
//       send a keep-alive where a SOF went.
//
//   **The reset is driven the same way**, with `50h`, and that is an
//   inference: ULPI 1.1 §3.8.5.1 describes it for a full-speed device and
//   says of a low-speed one only that the host "does not follow the
//   remainder of this protocol". What `50h` does is switch both 45 Ohm
//   terminations to ground, which is SE0 whatever is pulling up and
//   whichever line it is pulling. No low-speed device has been attached to
//   this on a part.
//
// ONE HUB, WHICH IS `HUB`
//   With `HUB` set, a device whose `bDeviceClass` is `09h` is not what the
//   pipe is given. It is configured like anything else and then **driven
//   as a hub**, with the class requests of USB 2.0 §11.24.2, until one of
//   its ports has a full-speed device behind it, and that device is
//   enumerated at `DEV_ADDR + 1` and is what `up` means:
//
//     GetHubDescriptor               bNbrPorts, capped at 15
//     SetPortFeature(PORT_POWER)     every port, then `HUB_POWER_WAIT`
//     GetPortStatus                  one port at a time, `HUB_SCAN_WAIT`
//                                    apart, until one says a device is
//                                    connected; then `DEBOUNCE_CYCLES` and
//                                    the question again (§7.1.7.3's TATTDB
//                                    and §11.8.2 make the debounce the
//                                    host's job behind a hub as well)
//     SetPortFeature(PORT_RESET)     and `HUB_RESET_WAIT`: the hub times
//                                    the reset itself (§11.5.1.5)
//     GetPortStatus                  enabled, and not low speed
//     ClearPortFeature(C_PORT_RESET) then `RESET_RECOVERY`, and the device
//                                    answers at address 0
//
//   A device behind the hub that fails, or that `c_lost` says has gone,
//   sends this back to asking the hub about **the same port**: if the
//   device has left, the hub has disabled the port and the scan moves on,
//   and if it has not, it is reset again. Staying on the port is what
//   keeps two devices from ever being enabled at one address. The hub
//   itself going is the root port's SE0, like any other detach.
//
//   **What this is not.** It does not read the hub's status-change
//   endpoint; it asks. It does not clear `C_PORT_CONNECTION`, which a hub
//   does not need cleared to go on working. It reaches **one** device, the
//   first it finds, and a device that stays connected and never
//   enumerates keeps the ports after it from being looked at. A hub
//   behind the hub is just a device with no class driver.
//
// A LOW-SPEED DEVICE BEHIND THE HUB, WHICH IS A REGISTER WRITE EACH WAY
//   With `HUB` and `LOW_SPEED` both set, a port whose status says low
//   speed is not passed over. The device behind it is enumerated like any
//   other, and every transaction addressed to it is wrapped:
//
//     Function Control <- 47h      XcvrSelect = 11b
//     the transaction              token, data and handshake, each with a
//                                  PRE in front that the transceiver adds
//     Function Control <- 45h      XcvrSelect = 01b again
//
//   "To enter preamble mode, the Link sets XcvrSelect = 11b in the
//   Function Control register. When in preamble mode, the PHY operates
//   identically to full speed mode ... Whenever the Link transmits a USB
//   packet in preamble mode, the PHY must automatically send a preamble
//   header at full speed bitrate before sending the Link packet at low
//   speed bitrate ... In preamble mode, the PHY can also receive low speed
//   packets from the full speed bus" (ULPI 1.1 §3.8.5.2, quoted), and the
//   USB3320 says it does this "in host mode (DpPulldown and DmPulldown
//   both asserted)" (DS00001792E §6.2.4.3). `47h` is a row of that part's
//   Table 5-1: "Host Full Speed" is `XcvrSelect = X1b`.
//
//   **Once a transaction and not once a device**, for the frame's sake. A
//   SOF is the hub's packet and must go out with no preamble, the hub
//   needs one every millisecond to stay awake and to make the keep-alive
//   its low-speed port owes (USB 2.0 §11.8.4.1), and a control transfer
//   that is being NAKed can last fifty of them. So `sof_en` is low only
//   from the first write to the second, the first waits for
//   `usb_host_sie` to be idle, and a frame that fell due in between goes
//   out late by one low-speed transaction — a tenth of a frame when the
//   device answers, and `RETRIES` timeouts when it does not.
//
//   `ls` is raised for exactly as long as the register says `11b`, which
//   is what makes `usb_host_sie` count in low-speed bit times; the
//   preamble's own sixteen full-speed bits are inside `TX_OVERHEAD` many
//   times over once that is multiplied by eight.
//
//   A write the transceiver refuses is not noticed: the transaction then
//   goes out at the wrong speed, nothing answers it, and it fails as a
//   timeout. **No hub and no low-speed device have been attached to this
//   on a part.**
//
// What it does not do
//   **String descriptors**, which need a language ID read first and are
//   the one part of enumeration whose length nothing bounds. **No
//   interface descriptors are walked**: the configuration descriptor's
//   bytes go out whole and whatever reads them can parse it.
//
//   **No power.** Whether the port has VBUS is a board's question and
//   nothing here reads or drives a switch. A device with no VBUS has no
//   pull-up either, so it never leaves step 1 — which is the honest
//   behaviour and not a hang: `stage` says exactly where it is.
//
//   **No suspend and no resume**, and no high speed.
module usb_host_enum #(
    // Clocks the line must hold a value other than SE0 before it counts as
    // an attachment: 100 ms at 60 MHz (USB 2.0 §7.1.7.3).
    parameter integer DEBOUNCE_CYCLES = 6_000_000,
    // Clocks of SE0 driven as a bus reset: 60 ms at 60 MHz. §7.1.7.5
    // asks 10 ms of a hub's port (TDRST) and **50 ms of a root port**
    // (TDRSTR), "long enough to overwhelm any concurrent resume attempts
    // by downstream devices", and this is a root port. It was 15 ms here,
    // on a reading of that section that stopped at its first number.
    parameter integer RESET_HOLD = 3_600_000,
    // Clocks after the reset before the first transaction. §7.1.7.3 allows
    // a device 10 ms to recover; 20 ms here.
    parameter integer RESET_RECOVERY = 1_200_000,
    // Clocks after `SET_ADDRESS`'s status stage before the device is
    // addressed at its new address. §9.2.6.3 gives it 2 ms; 5 ms here.
    parameter integer ADDR_SETTLE = 300_000,
    // Clocks a control transfer may spend being NAKed before it is a
    // failure. 500 ms at 60 MHz. It was 50 ms (3_000_000), which is plenty
    // for a device but not for a slow hub: `SetPortFeature(PORT_RESET)`
    // NAKed for the whole 50 ms and failed on the hardware of issue #18
    // (fail_stage 26, fail_status 1), where 500 ms passes. **Measured on
    // hardware.**
    parameter integer NAK_CYCLES = 30_000_000,
    // The address this host gives the device on its port. Any of 1 to 126:
    // with `HUB` set the device behind a hub gets the next one.
    parameter [6:0] DEV_ADDR = 7'd1,
    // The `bMaxPacketSize0` assumed until the device descriptor says.
    // USB 2.0 §5.5.3 makes 8 the smallest a full-speed control endpoint
    // may declare, and the only one a low-speed one may, so it is the only
    // safe assumption.
    parameter [6:0] MAXPKT0_MIN = 7'd8,
    // The most of a configuration descriptor that is read. 64 is one
    // full-speed packet of the largest size and enough for a device with
    // one interface and a few endpoints; a composite device has more and
    // this reads the first `DESC_MAX` of it.
    parameter [6:0] DESC_MAX = 7'd64,
    // Which `LineState` value is a full-speed device's idle J.
    //
    // ULPI 1.1 Table 7 makes bit 0 D+ and bit 1 D-, so a full-speed device
    // pulling D+ up is `01` and a low-speed one is `10`. That is **the
    // transceiver's** D+, though, and a board may exchange DP and DM
    // between the transceiver and its connector —
    // `usb_ulpi_host_link`'s `VENDOR_ADDR` is the register that undoes it.
    // With that register written this is `01`; without it, on a board that
    // crosses the pair, it is `10`, and a host that had it the wrong way
    // round would call every full-speed device low speed and refuse to
    // talk to it. So it is a parameter and not a constant, and whichever
    // it is, `line_state` reports what was actually seen.
    parameter [1:0] FS_LINE = 2'b01,
    // Talk to a low-speed device on the port instead of only reporting it.
    parameter integer LOW_SPEED = 0,
    // Go round again after a detach or a failure instead of stopping.
    parameter integer REARM = 0,
    // Clocks of SE0 that are a detach: 250 us at 60 MHz. The header says
    // why it is a hundred times what USB 2.0 §7.1.7.3 asks for, and why it
    // must stay well under `usb_host_sie`'s `FRAME_CYCLES`.
    parameter integer DETACH_CYCLES = 15_000,
    // Drive a hub on the port and enumerate the first device behind it.
    parameter integer HUB = 0,
    // Clocks after the ports are powered before they are asked anything.
    // The hub descriptor's `bPwrOn2PwrGood` is this in units of 2 ms
    // (USB 2.0 §11.23.2.1) and is not read: 100 ms is what most declare
    // and the scan that follows repeats for ever anyway.
    parameter integer HUB_POWER_WAIT = 6_000_000,
    // Clocks between asking for a port reset and asking whether it is
    // over. A hub drives 10 to 20 ms of it (§11.5.1.5); 30 ms here, and a
    // port still in reset is asked again.
    parameter integer HUB_RESET_WAIT = 1_800_000,
    // Clocks between two questions to the hub while nothing is connected.
    parameter integer HUB_SCAN_WAIT = 600_000,
    // The width of a control read's length on the pipe, so of `c_index`.
    // The enumeration's own transfers need seven bits.
    parameter integer LEN_W = 7
) (
    input  wire       clk,
    input  wire       rst_n,
    // Low holds the whole sequence off and leaves the register port alone,
    // so that something else can use it. This is how a design probes the
    // transceiver before it drives anything.
    input  wire       en,
    // The board asks the scan to pass over the hub port it is on now. Raised
    // while the device behind the hub is one the board cannot use — a HID
    // host raises it from `unsupported` — it marks the port and moves on, so
    // a non-controller on an early port does not hide the ports after it
    // (issue #18). Only acts behind a hub; ignored with `HUB` zero or on a
    // device straight on the port. The mark is kept until reset, across the
    // restart `REARM` does, so the scan still reaches the later ports.
    input  wire       skip,

    // From `usb_ulpi_host_link`.
    input  wire       phy_ready,
    input  wire [1:0] line_state,

    // Its register port, used for the two writes a bus reset is and one
    // read of the Debug register afterwards.
    output wire       reg_start,
    output wire       reg_write,
    output wire [5:0] reg_addr,
    output wire [7:0] reg_wdata,
    input  wire [7:0] reg_rdata,
    input  wire       reg_done,
    input  wire       reg_ok,
    input  wire       reg_busy,

    // To `usb_host_sie`.
    output wire       sof_en,
    output wire       ls,
    input  wire       sie_idle,
    output wire       trn_start,
    output wire [1:0] trn_kind,
    output wire [6:0] trn_addr,
    output wire [3:0] trn_endp,
    output wire       trn_toggle,
    output wire [6:0] trn_len,
    output wire [7:0] trn_byte,
    input  wire [6:0] trn_index,
    input  wire       trn_busy,
    input  wire       trn_done,
    input  wire [2:0] trn_status,
    input  wire [3:0] trn_rx_pid,
    input  wire [6:0] trn_rx_len,
    input  wire [7:0] in_byte,
    input  wire       in_push,
    input  wire [6:0] in_index,

    // What was found. With `HUB` set and a hub on the port, `up`,
    // `dev_addr`, `maxpkt0`, `cfg_total` and `cfg_value` are the device's
    // behind it, `hub` is high and `hub_port` is the port being asked
    // about or reached.
    output wire [4:0] stage,
    output wire       attached,
    output wire       low_speed,
    output wire       up,
    output wire       failed,
    output wire [4:0] fail_stage,
    output wire [2:0] fail_status,
    output wire [6:0] dev_addr,
    output wire [6:0] maxpkt0,
    output wire [15:0] cfg_total,
    output wire [7:0] cfg_value,
    output wire       hub,
    output wire [3:0] hub_port,
    // Two bits of the port status last read, from wPortStatus
    // (USB 2.0 §11.24.2.7.1): the port is enabled, and the device on it is a
    // low-speed one. They are what tells a non-controller behind a hub from
    // an empty or reset port, so a board can show why a scan passed a port
    // over (issue #18). Meaningful only with `HUB` set.
    output wire       pst_enable,
    output wire       pst_ls,

    // The descriptor bytes, as they arrive. `desc_tag` is 0 for the device
    // descriptor and 1 for the configuration descriptor, and with `HUB`
    // set 2 for the hub descriptor and 3 for a port's four status bytes.
    output wire [7:0] desc_data,
    output wire       desc_valid,
    output wire [6:0] desc_index,
    output wire [1:0] desc_tag,
    output wire       desc_done,
    output wire [6:0] desc_len,

    // The pipe. Assert `c_start` while `up` is high and `c_busy` is low and
    // hold it until `c_busy` rises; `c_done` is one cycle and `c_status` is
    // `usb_host_sie`'s code for how it ended — 0 for a control transfer
    // that went through, 3 for an IN that brought data. `up` falling while
    // `c_busy` is high means there will be no `c_done`.
    input  wire        c_start,
    input  wire [1:0]  c_kind,
    input  wire [63:0] c_setup,
    input  wire [3:0]  c_endp,
    input  wire        c_lost,
    output wire        c_busy,
    output wire        c_done,
    output wire [2:0]  c_status,
    output wire [6:0]  c_rx_len,
    output wire        c_rx_toggle,
    output wire [7:0]  c_data,
    output wire        c_valid,
    output wire [LEN_W-1:0] c_index
);
    // The kinds of transaction `usb_host_sie` takes.
    localparam [1:0] K_SETUP = 2'd0;
    localparam [1:0] K_IN    = 2'd1;
    localparam [1:0] K_OUT   = 2'd2;

    // What `trn_status` says.
    localparam [2:0] ST_ACK     = 3'd0;
    localparam [2:0] ST_NAK     = 3'd1;
    localparam [2:0] ST_DATA    = 3'd3;
    localparam [2:0] ST_TIMEOUT = 3'd4;

    // `fail_status` is `usb_host_sie`'s `trn_status` when a transaction is
    // what failed, and these two when the failure was not a transaction at
    // all. 6 and 7 are the codes that engine does not use.
    localparam [2:0] FAIL_NOT_J    = 3'd6;  // not at idle after the bus reset
    localparam [2:0] FAIL_REGISTER = 3'd7;  // the transceiver refused a write

    localparam [3:0] PID_DATA0 = 4'b0011;
    localparam [3:0] PID_DATA1 = 4'b1011;

    // What the pipe's `c_kind` selects: 0 is a control transfer with no
    // data stage and is whatever is not one of these two.
    localparam [1:0] PK_READ   = 2'd1;
    localparam [1:0] PK_IN     = 2'd2;

    // Function Control, as this host writes it. `45h` is the full-speed
    // host of ULPI 1.1 §3.8.5.3.2 and the "Host Full Speed" row of
    // USB334x DS00002646A Table 5-1; `50h` is §3.8.5.1's
    // "XcvrSelect = 00b (HS) and TermSelect = 0b which drives SE0 on the
    // bus", with OpMode = 10b as that step also asks for, and is the same
    // table's "Host Chirp" row — the one with `HSTERM_EN` set, which is
    // the 45 Ohm terminations to ground that **are** the SE0. `46h` is the
    // "Host low Speed" row: `45h` with XcvrSelect = 10b.
    localparam [5:0] REG_FUNC_CTRL = 6'h04;
    localparam [5:0] REG_DEBUG     = 6'h15;
    localparam [7:0] FUNC_CTRL_FS  = 8'h45;
    localparam [7:0] FUNC_CTRL_LS  = 8'h46;
    // `45h` with XcvrSelect = 11b: full speed with a preamble in front of
    // every packet, for a low-speed device behind a hub.
    localparam [7:0] FUNC_CTRL_PRE = 8'h47;
    localparam [7:0] FUNC_CTRL_SE0 = 8'h50;

    localparam [1:0] LINE_SE0 = 2'b00;
    // The other line pulled up: a low-speed device's idle.
    localparam [1:0] LS_LINE  = ~FS_LINE;

    // The stages. The first nineteen are numbered as they always were,
    // because `stage` and `fail_stage` are read by number.
    localparam [4:0] E_OFF      = 5'd0;   // disabled, or the PHY is not up
    localparam [4:0] E_IDLE     = 5'd1;   // an empty port: SE0
    localparam [4:0] E_DEBOUNCE = 5'd2;   // something on the line, settling
    localparam [4:0] E_LOWSPEED = 5'd3;   // a low-speed device; stop
    localparam [4:0] E_RST_ON   = 5'd4;   // Function Control <- 50h
    localparam [4:0] E_RST_HOLD = 5'd5;   // SE0 held
    localparam [4:0] E_RST_OFF  = 5'd6;   // Function Control <- 45h or 46h
    localparam [4:0] E_RECOVER  = 5'd7;   // the device coming back
    localparam [4:0] E_RECHECK  = 5'd8;   // read Debug: the pair idle again
    localparam [4:0] E_DEV8     = 5'd9;   // the device descriptor, 8 bytes
    localparam [4:0] E_DEV18    = 5'd10;  // and all eighteen
    localparam [4:0] E_SETADDR  = 5'd11;  // SET_ADDRESS
    localparam [4:0] E_SETTLE   = 5'd12;  // the 2 ms §9.2.6.3 asks for
    localparam [4:0] E_DEV18B   = 5'd13;  // the descriptor at the new address
    localparam [4:0] E_CFG9     = 5'd14;  // the configuration descriptor, 9
    localparam [4:0] E_CFGALL   = 5'd15;  // and wTotalLength of it
    localparam [4:0] E_SETCFG   = 5'd16;  // SET_CONFIGURATION
    localparam [4:0] E_UP       = 5'd17;  // configured
    localparam [4:0] E_FAIL     = 5'd18;  // stopped, or waiting to go round
    localparam [4:0] E_FIRST    = 5'd19;  // ask a device at address 0
    localparam [4:0] E_PIPE     = 5'd20;  // something on the pipe
    localparam [4:0] E_FLUSH    = 5'd21;  // the transaction engine draining
    localparam [4:0] E_HUBDESC  = 5'd22;  // GetHubDescriptor
    localparam [4:0] E_HUBPWR   = 5'd23;  // SetPortFeature(PORT_POWER)
    localparam [4:0] E_HUBSCAN  = 5'd24;  // a wait, then GetPortStatus
    localparam [4:0] E_HUBSTAT  = 5'd25;  // is anything connected
    localparam [4:0] E_HUBRST   = 5'd26;  // SetPortFeature(PORT_RESET)
    localparam [4:0] E_HUBRWAIT = 5'd27;  // the hub timing the reset
    localparam [4:0] E_HUBSTAT2 = 5'd28;  // is the port enabled
    localparam [4:0] E_HUBCLR   = 5'd29;  // ClearPortFeature(C_PORT_RESET)
    localparam [4:0] E_HUBREC   = 5'd30;  // the device coming back
    localparam [4:0] E_HUBDIS   = 5'd31;  // disable a port being passed over

    // The control-transfer engine inside a stage, and the one transaction
    // the pipe can ask for that is not a control transfer.
    localparam [2:0] C_IDLE   = 3'd0;
    localparam [2:0] C_SETUP  = 3'd1;
    localparam [2:0] C_DATA   = 3'd2;
    localparam [2:0] C_STATUS = 3'd3;
    localparam [2:0] C_OK     = 3'd4;
    localparam [2:0] C_BAD    = 3'd5;
    localparam [2:0] C_IN     = 3'd6;

    // Which descriptor the bytes belong to.
    localparam TAG_DEVICE = 1'b0;
    localparam TAG_CONFIG = 1'b1;

    // The register around a transaction to a low-speed device behind the
    // hub: full speed; `47h` asked for; preamble mode, the transaction
    // running; `45h` asked for.
    localparam [1:0] P_OFF  = 2'd0;
    localparam [1:0] P_ARM  = 2'd1;
    localparam [1:0] P_ON   = 2'd2;
    localparam [1:0] P_REST = 2'd3;
    localparam PRE_EN = (HUB != 0) && (LOW_SPEED != 0);

    // Which of its three waits `E_HUBSCAN` is.
    localparam [1:0] HW_SCAN  = 2'd0;
    localparam [1:0] HW_POWER = 2'd1;
    localparam [1:0] HW_DEB   = 2'd2;

    // The hub's port features (USB 2.0 §11.24.2, the feature selectors).
    localparam [15:0] PORT_ENABLE  = 16'd1;
    localparam [15:0] PORT_RESET   = 16'd4;
    localparam [15:0] PORT_POWER   = 16'd8;
    localparam [15:0] C_PORT_RESET = 16'd20;

    // One counter does every wait, so it is as wide as the longest of them
    // and no wider.
    localparam integer WAIT_A   = (DEBOUNCE_CYCLES > RESET_HOLD)
                                      ? DEBOUNCE_CYCLES : RESET_HOLD;
    localparam integer WAIT_B   = (RESET_RECOVERY > ADDR_SETTLE)
                                      ? RESET_RECOVERY : ADDR_SETTLE;
    localparam integer WAIT_C   = (WAIT_A > WAIT_B) ? WAIT_A : WAIT_B;
    localparam integer WAIT_D   = (HUB_POWER_WAIT > HUB_RESET_WAIT)
                                      ? HUB_POWER_WAIT : HUB_RESET_WAIT;
    localparam integer WAIT_E   = (WAIT_D > HUB_SCAN_WAIT)
                                      ? WAIT_D : HUB_SCAN_WAIT;
    localparam integer WAIT_MAX = (HUB != 0 && WAIT_E > WAIT_C)
                                      ? WAIT_E : WAIT_C;
    localparam integer WAIT_W = $clog2(WAIT_MAX + 1);
    localparam integer NAK_W  = $clog2(NAK_CYCLES + 1);
    localparam integer DET_W  = $clog2(DETACH_CYCLES + 1);

    reg [4:0]        stg;
    reg [2:0]        ctl;
    reg [WAIT_W-1:0] wait_cnt;
    reg [NAK_W-1:0]  nak_cnt;
    reg [DET_W-1:0]  det_cnt;

    // The eight bytes of the SETUP packet, byte 0 in the low bits.
    reg [63:0] setup_w;
    // What this transfer is: whether it has an IN data stage, how many
    // bytes of one, which address it is addressed to, and which descriptor
    // the bytes belong to.
    reg              ctl_read;
    reg [LEN_W-1:0]  ctl_len;
    reg [6:0]        ctl_addr;
    // Which descriptor the bytes belong to. **One bit and not two**, even
    // though `desc_tag` is a two-bit port: a register no wider than the
    // values it holds is this repository's standing habit, because an
    // unrouted slice input on an ECP5 reads as a **one** and a state
    // register with a bit nothing can set is a bit the part may come up
    // with set. `reg [2:0] stage` for four states cost `ip/usb/usb_device_fs`
    // eight rounds of investigation. The hub's two kinds of answer are
    // told apart by a bit of their own, `ctl_hubcap`, which nothing sets
    // unless `HUB` is.
    reg        ctl_tag;
    reg        ctl_hubcap;
    reg        ctl_capture;   // the bytes are a descriptor worth reporting
    reg        ctl_pipe;      // the transfer is the pipe's, not this sequence's

    reg [LEN_W-1:0] got;
    reg        toggle;

    reg        attached_q;
    reg        low_speed_q;
    reg        ls_q;
    reg        failed_q;
    reg [4:0]  fail_stage_q;
    reg [2:0]  fail_status_q;
    reg [6:0]  addr_q;
    reg [6:0]  maxpkt0_q;
    reg [15:0] cfg_total_q;
    reg [7:0]  cfg_value_q;
    reg        desc_done_q;
    reg [6:0]  desc_len_q;

    // The hub, when there is one. `tier` is high while the device being
    // enumerated or reached is the one behind it.
    reg        is_hub;        // the device descriptor said class 09h
    reg        hub_q;
    reg        tier;
    reg [3:0]  hport;
    reg [3:0]  nports;
    // A bit a hub port, high for a port to pass over. Set when a device
    // behind the hub fails a request or the board raises `skip`, and **not**
    // cleared by the restart, so a non-controller on an early port stops
    // hiding the ports after it (issue #18). Sixteen bits for ports 1 to 15;
    // bit 0 is never read, the ports being numbered from one.
    reg [15:0] port_mask;
    reg        hub_deb;
    reg [1:0]  hub_wsel;
    reg        flush_hub;
    reg        pst_conn, pst_enable_q, pst_reset, pst_ls_q;
    // The device behind the hub is a low-speed one, and where the
    // register is around the transaction to it.
    reg        dev_ls;
    reg [1:0]  pre;

    reg        c_done_q;
    reg [2:0]  c_status_q;

    reg        reg_start_q;
    reg        reg_write_q;
    reg [5:0]  reg_addr_q;
    reg [7:0]  reg_wdata_q;

    reg        trn_start_q;
    reg [1:0]  trn_kind_q;
    reg        trn_toggle_q;
    reg [6:0]  trn_len_q;

    assign stage       = stg;
    assign attached    = attached_q;
    assign low_speed   = low_speed_q;
    assign up          = (stg == E_UP) | (stg == E_PIPE);
    assign failed      = failed_q;
    assign fail_stage  = fail_stage_q;
    assign fail_status = fail_status_q;
    assign dev_addr    = addr_q;
    assign maxpkt0     = maxpkt0_q;
    assign cfg_total   = cfg_total_q;
    assign cfg_value   = cfg_value_q;
    assign hub         = hub_q;
    assign hub_port    = hport;
    assign pst_enable  = pst_enable_q;
    assign pst_ls      = pst_ls_q;

    assign reg_start = reg_start_q;
    assign reg_write = reg_write_q;
    assign reg_addr  = reg_addr_q;
    assign reg_wdata = reg_wdata_q;

    // Frames go out from the end of the reset for as long as a device is
    // being talked to. `E_FAIL` and `E_FLUSH` are numbered above
    // `E_RECOVER` and are not that.
    // A transaction to the low-speed device behind the hub, which is every
    // one while that device is the one being enumerated or reached.
    wire need_pre = PRE_EN & tier & dev_ls;

    // No frame while the register says anything but full speed: a SOF
    // with a preamble in front of it is not a SOF.
    assign sof_en     = (stg >= E_RECOVER) & (stg != E_FAIL)
                      & (stg != E_FLUSH) & (pre == P_OFF);
    assign ls         = ls_q | (pre == P_ON);
    assign trn_start  = trn_start_q & (~need_pre | (pre == P_ON));
    assign trn_kind   = trn_kind_q;
    assign trn_addr   = ctl_addr;
    // **Endpoint 0, except for the pipe's one IN.** Every transfer this
    // sequence performs is a control transfer and a control transfer is
    // endpoint 0's by definition (USB 2.0 §5.5). The number is a wire from
    // the pipe and not a register here for the reason `ctl_tag` is one
    // bit: with nothing on the pipe it is four constant zeros, and four
    // flip-flops that can only ever hold zero would be four chances for a
    // part to come up holding something else, in the CRC5 of every token.
    assign trn_endp   = (ctl == C_IN) ? c_endp : 4'd0;
    assign trn_toggle = trn_toggle_q;
    assign trn_len    = trn_len_q;
    // The SETUP packet's bytes. Nothing else this host sends has a
    // payload: the status stage of a control read is a data packet of no
    // bytes at all.
    assign trn_byte   = setup_w[{trn_index[2:0], 3'b000} +: 8];

    // The absolute offset of the byte arriving, which is what the fields
    // this sequence needs for itself are caught by.
    wire [LEN_W-1:0] at = got + in_index;

    assign desc_data  = in_byte;
    assign desc_valid = in_push & ctl_capture & (ctl == C_DATA);
    assign desc_index = at[6:0];
    assign desc_tag   = {ctl_hubcap, ctl_tag};
    assign desc_done  = desc_done_q;
    assign desc_len   = desc_len_q;

    assign c_busy      = (stg == E_PIPE);
    assign c_done      = c_done_q;
    assign c_status    = c_status_q;
    assign c_rx_len    = trn_rx_len;
    assign c_rx_toggle = (trn_rx_pid == PID_DATA1);
    assign c_data      = in_byte;
    assign c_valid     = in_push & ctl_pipe & ((ctl == C_DATA) | (ctl == C_IN));
    assign c_index     = at;

    // How much of the configuration descriptor is read: what it says it is,
    // capped at what a buffer downstream can be expected to have.
    wire [6:0] cfg_read_len = (cfg_total_q > {9'd0, DESC_MAX})
                                  ? DESC_MAX : cfg_total_q[6:0];

    // The address the device being enumerated is given: the next one up
    // for the device behind a hub, which has this one.
    wire [6:0] tgt_addr = tier ? (DEV_ADDR + 7'd1) : DEV_ADDR;

    // The port after this one, round to the first.
    wire [3:0] hport_next = (hport == nports) ? 4'd1 : (hport + 4'd1);

    // What a received data packet adds to the transfer.
    wire [LEN_W-1:0] got_next = got + trn_rx_len;

    // The stages in which a device is on the port and this host is not
    // itself holding the pair at SE0, which are the ones SE0 means a
    // detach in.
    wire watching = (stg == E_LOWSPEED) | (stg == E_FAIL)
                  | ((stg >= E_DEV8) & (stg <= E_UP))
                  | (stg == E_FIRST) | (stg == E_PIPE)
                  | (stg >= E_HUBDESC);

    // A request, built where it is used (USB 2.0 §9.3 and Table 9-2): the
    // eight bytes of a SETUP packet with byte 0 in the low bits.
    function [63:0] request;
        input [7:0]  kind;
        input [7:0]  code;
        input [15:0] value;
        input [15:0] index;
        input [15:0] length;
        begin
            request = {length[15:8], length[7:0], index[15:8], index[7:0],
                       value[15:8], value[7:0], code, kind};
        end
    endfunction

    // A GET_DESCRIPTOR request: `80h` is device-to-host on the device
    // itself, `06h` is GET_DESCRIPTOR, the high byte of `wValue` is the
    // descriptor type and the low byte its index (USB 2.0 §9.4.3 and
    // Table 9-5).
    function [63:0] get_descriptor;
        input [7:0] kind;
        input [6:0] len;
        begin
            get_descriptor = {8'h00, {1'b0, len}, 8'h00, 8'h00,
                              kind, 8'h00, 8'h06, 8'h80};
        end
    endfunction

    // A request with no data stage: `00h` is host-to-device on the device.
    function [63:0] no_data_request;
        input [7:0] code;
        input [7:0] value;
        begin
            no_data_request = {8'h00, 8'h00, 8'h00, 8'h00,
                               8'h00, value, code, 8'h00};
        end
    endfunction

    // Start a control transfer of this sequence's own. Everything a
    // transfer is gets set here, so that no stage can leave one of them
    // at what the transfer before it wanted.
    task control;
        input [63:0]      setup;
        input             read;
        input [LEN_W-1:0] len;
        input [6:0]       addr;
        input             tag;
        input             hubcap;
        input             capture;
        begin
            setup_w      <= setup;
            ctl_read     <= read;
            ctl_len      <= len;
            ctl_addr     <= addr;
            ctl_tag      <= tag;
            ctl_hubcap   <= hubcap;
            ctl_capture  <= capture;
            ctl_pipe     <= 1'b0;
            nak_cnt      <= 0;
            got          <= 0;
            trn_kind_q   <= K_SETUP;
            trn_toggle_q <= 1'b0;
            trn_len_q    <= 7'd8;
            trn_start_q  <= 1'b1;
            ctl          <= C_SETUP;
        end
    endtask

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            stg           <= E_OFF;
            ctl           <= C_IDLE;
            wait_cnt      <= 0;
            nak_cnt       <= 0;
            det_cnt       <= 0;
            setup_w       <= 64'd0;
            ctl_read      <= 1'b0;
            ctl_len       <= 0;
            ctl_addr      <= 7'd0;
            ctl_tag       <= TAG_DEVICE;
            ctl_hubcap    <= 1'b0;
            ctl_capture   <= 1'b0;
            ctl_pipe      <= 1'b0;
            got           <= 0;
            toggle        <= 1'b1;
            attached_q    <= 1'b0;
            low_speed_q   <= 1'b0;
            ls_q          <= 1'b0;
            failed_q      <= 1'b0;
            fail_stage_q  <= E_OFF;
            fail_status_q <= 3'd0;
            addr_q        <= 7'd0;
            maxpkt0_q     <= MAXPKT0_MIN;
            cfg_total_q   <= 16'd0;
            cfg_value_q   <= 8'd0;
            desc_done_q   <= 1'b0;
            desc_len_q    <= 7'd0;
            is_hub        <= 1'b0;
            hub_q         <= 1'b0;
            tier          <= 1'b0;
            hport         <= 4'd1;
            nports        <= 4'd1;
            port_mask     <= 16'd0;
            hub_deb       <= 1'b0;
            hub_wsel      <= HW_SCAN;
            flush_hub     <= 1'b0;
            pst_conn      <= 1'b0;
            pst_enable_q  <= 1'b0;
            pst_reset     <= 1'b0;
            pst_ls_q      <= 1'b0;
            dev_ls        <= 1'b0;
            pre           <= P_OFF;
            c_done_q      <= 1'b0;
            c_status_q    <= 3'd0;
            reg_start_q   <= 1'b0;
            reg_write_q   <= 1'b0;
            reg_addr_q    <= 6'd0;
            reg_wdata_q   <= 8'd0;
            trn_start_q   <= 1'b0;
            trn_kind_q    <= K_SETUP;
            trn_toggle_q  <= 1'b0;
            trn_len_q     <= 7'd0;
        end else begin
            desc_done_q <= 1'b0;
            c_done_q    <= 1'b0;
            // Both request lines are **held** until they are taken, for the
            // reason `usb_host_sie` holds `tx_start`: the cycle a pulse
            // lands in may be one the other end cannot accept.
            if (trn_start_q && trn_busy) trn_start_q <= 1'b0;
            if (reg_start_q && reg_busy) reg_start_q <= 1'b0;

            // ----------------------------------------------------------
            // The fields this sequence needs out of the stream.
            // ----------------------------------------------------------
            if (in_push && ctl_capture && ctl == C_DATA) begin
                if (ctl_hubcap) begin
                    if (ctl_tag == TAG_DEVICE) begin
                        // Byte 2 of the hub descriptor is bNbrPorts
                        // (USB 2.0 §11.23.2.1). Fifteen is as many as
                        // this asks about.
                        if (at == 2)
                            nports <= (in_byte[7:4] != 4'd0) ? 4'd15
                                                             : in_byte[3:0];
                    end else begin
                        // wPortStatus, low byte first (§11.24.2.7.1):
                        // bit 0 a device is connected, bit 1 the port is
                        // enabled, bit 4 it is in reset, bit 9 the device
                        // is a low-speed one.
                        if (at == 0) begin
                            pst_conn     <= in_byte[0];
                            pst_enable_q <= in_byte[1];
                            pst_reset    <= in_byte[4];
                        end
                        if (at == 1) pst_ls_q <= in_byte[1];
                    end
                end else if (ctl_tag == TAG_DEVICE) begin
                    // Byte 7 of the device descriptor is bMaxPacketSize0
                    // (USB 2.0 Table 9-8). A full-speed device may declare
                    // 8, 16, 32 or 64, so the byte fits the seven bits
                    // `usb_host_sie`'s lengths are. Byte 4 is bDeviceClass,
                    // and `09h` there is a hub (§11.23.1).
                    if (at == 7) maxpkt0_q <= in_byte[6:0];
                    if (HUB != 0 && at == 4) is_hub <= (in_byte == 8'h09);
                end else begin
                    // Bytes 2 and 3 are wTotalLength and byte 5 is
                    // bConfigurationValue (Table 9-10).
                    if (at == 2) cfg_total_q[7:0]  <= in_byte;
                    if (at == 3) cfg_total_q[15:8] <= in_byte;
                    if (at == 5) cfg_value_q       <= in_byte;
                end
            end

            if (!en || !phy_ready) begin
                stg <= E_OFF;
                ctl <= C_IDLE;
                pre <= P_OFF;
            end else begin
                // ------------------------------------------------------
                // The control-transfer engine. It runs whenever a stage
                // has started one, and the stage below reads `ctl`.
                // ------------------------------------------------------
                if (ctl == C_SETUP || ctl == C_DATA || ctl == C_STATUS) begin
                    if (nak_cnt != NAK_CYCLES[NAK_W-1:0])
                        nak_cnt <= nak_cnt + 1'b1;
                end
                if (trn_done) begin
                    case (ctl)
                        C_SETUP: begin
                            if (trn_status == ST_ACK) begin
                                // The data stage starts at DATA1 whichever
                                // way it points (§8.5.3). A transfer with
                                // no data stage goes straight to a status
                                // stage, which for one of those is an IN.
                                toggle       <= 1'b1;
                                got          <= 0;
                                trn_kind_q   <= K_IN;
                                trn_toggle_q <= 1'b1;
                                trn_len_q    <= 7'd0;
                                trn_start_q  <= 1'b1;
                                ctl          <= ctl_read ? C_DATA : C_STATUS;
                            end else if (trn_status == ST_NAK
                                         && nak_cnt != NAK_CYCLES[NAK_W-1:0]) begin
                                // A device must not NAK a SETUP (§8.4.6),
                                // and one that does is given the same
                                // leeway as any other NAK rather than
                                // being called broken.
                                trn_start_q <= 1'b1;
                            end else begin
                                if (!ctl_pipe) fail_status_q <= trn_status;
                                c_status_q <= trn_status;
                                ctl        <= C_BAD;
                            end
                        end
                        C_DATA: begin
                            if (trn_status == ST_DATA
                                    && trn_rx_pid == (toggle ? PID_DATA1
                                                             : PID_DATA0)) begin
                                if (trn_rx_len < maxpkt0_q
                                        || got_next >= ctl_len) begin
                                    // A short packet or the whole of
                                    // `wLength` ends the data stage
                                    // (§5.5.3). The status stage of a read
                                    // is an OUT carrying a data packet of
                                    // no bytes, and it is always DATA1.
                                    got          <= got_next;
                                    if (!ctl_pipe) desc_len_q <= got_next[6:0];
                                    trn_kind_q   <= K_OUT;
                                    trn_toggle_q <= 1'b1;
                                    trn_len_q    <= 7'd0;
                                    trn_start_q  <= 1'b1;
                                    ctl          <= C_STATUS;
                                end else begin
                                    got          <= got_next;
                                    toggle       <= ~toggle;
                                    trn_kind_q   <= K_IN;
                                    trn_len_q    <= 7'd0;
                                    trn_start_q  <= 1'b1;
                                end
                            end else if ((trn_status == ST_NAK
                                          || trn_status == ST_DATA)
                                         && nak_cnt != NAK_CYCLES[NAK_W-1:0]) begin
                                // NAK: not ready yet. A data packet with
                                // the **other** toggle: the device did not
                                // hear the last acknowledgement and is
                                // sending it again, so it is the same
                                // non-event. Ask once more either way.
                                trn_start_q <= 1'b1;
                            end else begin
                                if (!ctl_pipe) fail_status_q <= trn_status;
                                c_status_q <= trn_status;
                                ctl        <= C_BAD;
                            end
                        end
                        C_STATUS: begin
                            // A read's status stage is the OUT above, and
                            // the device acknowledges it. A write's is an
                            // IN, and the device answers with a data packet
                            // of no bytes that `usb_host_sie` has already
                            // acknowledged.
                            if ((ctl_read && trn_status == ST_ACK)
                                    || (!ctl_read && trn_status == ST_DATA
                                        && trn_rx_len == 7'd0)) begin
                                if (ctl_capture) begin
                                    desc_done_q <= 1'b1;
                                end
                                c_status_q <= ST_ACK;
                                ctl        <= C_OK;
                            end else if (trn_status == ST_NAK
                                         && nak_cnt != NAK_CYCLES[NAK_W-1:0]) begin
                                trn_start_q <= 1'b1;
                            end else begin
                                if (!ctl_pipe) fail_status_q <= trn_status;
                                c_status_q <= trn_status;
                                ctl        <= C_BAD;
                            end
                        end
                        C_IN: begin
                            // The pipe's one IN transaction, reported as it
                            // ended: data, a NAK, a STALL, or nothing.
                            c_status_q <= trn_status;
                            c_done_q   <= 1'b1;
                            ctl_pipe   <= 1'b0;
                            ctl        <= C_IDLE;
                            stg        <= E_UP;
                        end
                        default: begin
                            // C_IDLE, C_OK, C_BAD: no transaction of this
                            // engine's is outstanding.
                        end
                    endcase
                end

                // ------------------------------------------------------
                // The sequence.
                // ------------------------------------------------------
                case (stg)
                    E_OFF: begin
                        // Out of reset with the transceiver up and the
                        // sequence enabled.
                        wait_cnt <= 0;
                        stg      <= E_IDLE;
                    end
                    E_IDLE: begin
                        if (line_state != LINE_SE0) begin
                            wait_cnt <= 0;
                            stg      <= E_DEBOUNCE;
                        end
                    end
                    E_DEBOUNCE: begin
                        if (line_state == LINE_SE0) begin
                            // It bounced back. Nothing is attached yet.
                            stg <= E_IDLE;
                        end else if (wait_cnt == DEBOUNCE_CYCLES[WAIT_W-1:0]) begin
                            attached_q <= 1'b1;
                            if (line_state == FS_LINE) begin
                                ls_q     <= 1'b0;
                                wait_cnt <= 0;
                                stg      <= E_RST_ON;
                            end else if (LOW_SPEED != 0
                                         && line_state == LS_LINE) begin
                                low_speed_q <= 1'b1;
                                ls_q        <= 1'b1;
                                wait_cnt    <= 0;
                                stg         <= E_RST_ON;
                            end else begin
                                low_speed_q <= 1'b1;
                                stg         <= E_LOWSPEED;
                            end
                        end else begin
                            wait_cnt <= wait_cnt + 1'b1;
                        end
                    end
                    E_LOWSPEED: begin
                        // Reported, and nothing is sent to it.
                    end
                    E_RST_ON: begin
                        // **`reg_done` is tested first**, and the order is
                        // not a style: `reg_busy` falls in the very cycle
                        // `reg_done` rises, because the Link clears the
                        // request it is reporting on the same edge. Issuing
                        // first would see an idle port in that cycle and
                        // send the write again, for ever.
                        if (reg_done) begin
                            if (reg_ok) begin
                                wait_cnt <= 0;
                                stg      <= E_RST_HOLD;
                            end else begin
                                fail_status_q <= FAIL_REGISTER;
                                fail_stage_q  <= E_RST_ON;
                                failed_q      <= 1'b1;
                                wait_cnt      <= 0;
                                stg           <= E_FAIL;
                            end
                        end else if (!reg_start_q && !reg_busy) begin
                            reg_write_q <= 1'b1;
                            reg_addr_q  <= REG_FUNC_CTRL;
                            reg_wdata_q <= FUNC_CTRL_SE0;
                            reg_start_q <= 1'b1;
                        end
                    end
                    E_RST_HOLD: begin
                        if (wait_cnt == RESET_HOLD[WAIT_W-1:0]) begin
                            stg <= E_RST_OFF;
                        end else begin
                            wait_cnt <= wait_cnt + 1'b1;
                        end
                    end
                    E_RST_OFF: begin
                        if (reg_done) begin
                            if (reg_ok) begin
                                wait_cnt <= 0;
                                stg      <= E_RECOVER;
                            end else begin
                                fail_status_q <= FAIL_REGISTER;
                                fail_stage_q  <= E_RST_OFF;
                                failed_q      <= 1'b1;
                                wait_cnt      <= 0;
                                stg           <= E_FAIL;
                            end
                        end else if (!reg_start_q && !reg_busy) begin
                            reg_write_q <= 1'b1;
                            reg_addr_q  <= REG_FUNC_CTRL;
                            reg_wdata_q <= ls_q ? FUNC_CTRL_LS : FUNC_CTRL_FS;
                            reg_start_q <= 1'b1;
                        end
                    end
                    E_RECOVER: begin
                        if (wait_cnt == RESET_RECOVERY[WAIT_W-1:0]) begin
                            stg <= E_RECHECK;
                        end else begin
                            wait_cnt <= wait_cnt + 1'b1;
                        end
                    end
                    E_RECHECK: begin
                        // The pair should be back at its idle, and this is
                        // the one place a host can **ask** rather than wait
                        // to be told: a transceiver sends a receive command
                        // when LineState changes, and the change from the
                        // terminations being switched off may already have
                        // gone by.
                        if (reg_done) begin
                            if (reg_ok && reg_rdata[1:0]
                                              == (ls_q ? LS_LINE : FS_LINE)) begin
                                tier <= 1'b0;
                                stg  <= E_FIRST;
                            end else begin
                                // Not idle after the reset: the device went
                                // away, or it never had power.
                                fail_status_q <= FAIL_NOT_J;
                                fail_stage_q  <= E_RECHECK;
                                failed_q      <= 1'b1;
                                wait_cnt      <= 0;
                                stg           <= E_FAIL;
                            end
                        end else if (!reg_start_q && !reg_busy) begin
                            reg_write_q <= 1'b0;
                            reg_addr_q  <= REG_DEBUG;
                            reg_start_q <= 1'b1;
                        end
                    end
                    E_FIRST: begin
                        // A device that has just been reset, by this host
                        // or by a hub, answers at address 0 and has said
                        // nothing yet about its packet size.
                        maxpkt0_q <= MAXPKT0_MIN;
                        addr_q    <= 7'd0;
                        control(get_descriptor(8'h01, 7'd8), 1'b1, 8, 7'd0,
                                TAG_DEVICE, 1'b0, 1'b1);
                        stg <= E_DEV8;
                    end
                    E_DEV8, E_DEV18, E_SETADDR, E_DEV18B,
                    E_CFG9, E_CFGALL, E_SETCFG,
                    E_HUBDESC, E_HUBPWR, E_HUBSTAT, E_HUBRST,
                    E_HUBSTAT2, E_HUBCLR: begin
                        if (ctl == C_BAD) begin
                            fail_stage_q <= stg;
                            failed_q     <= 1'b1;
                            ctl          <= C_IDLE;
                            wait_cnt     <= 0;
                            if (HUB != 0 && tier) begin
                                // The device behind the hub, and not the
                                // hub: mark this port so the scan does not
                                // come back to it, and go back to asking the
                                // hub about the next one (issue #18).
                                port_mask[hport] <= 1'b1;
                                flush_hub        <= 1'b1;
                                stg              <= E_FLUSH;
                            end else begin
                                stg <= E_FAIL;
                            end
                        end else if (ctl == C_OK) begin
                            ctl     <= C_IDLE;
                            nak_cnt <= 0;
                            got     <= 0;
                            case (stg)
                                E_DEV8: begin
                                    // `maxpkt0_q` now holds what the device
                                    // declared, so the whole descriptor can
                                    // be asked for in packets of its size.
                                    control(get_descriptor(8'h01, 7'd18),
                                            1'b1, 18, 7'd0,
                                            TAG_DEVICE, 1'b0, 1'b1);
                                    stg <= E_DEV18;
                                end
                                E_DEV18: begin
                                    control(no_data_request(8'h05,
                                                {1'b0, tgt_addr}),
                                            1'b0, 0, 7'd0,
                                            TAG_DEVICE, 1'b0, 1'b0);
                                    stg <= E_SETADDR;
                                end
                                E_SETADDR: begin
                                    // The address takes effect **after**
                                    // the status stage, which has just
                                    // finished (§9.4.6).
                                    addr_q   <= tgt_addr;
                                    wait_cnt <= 0;
                                    stg      <= E_SETTLE;
                                end
                                E_DEV18B: begin
                                    control(get_descriptor(8'h02, 7'd9),
                                            1'b1, 9, tgt_addr,
                                            TAG_CONFIG, 1'b0, 1'b1);
                                    stg <= E_CFG9;
                                end
                                E_CFG9: begin
                                    control(get_descriptor(8'h02,
                                                cfg_read_len),
                                            1'b1, cfg_read_len, tgt_addr,
                                            TAG_CONFIG, 1'b0, 1'b1);
                                    stg <= E_CFGALL;
                                end
                                E_CFGALL: begin
                                    control(no_data_request(8'h09,
                                                cfg_value_q),
                                            1'b0, 0, tgt_addr,
                                            TAG_CONFIG, 1'b0, 1'b0);
                                    stg <= E_SETCFG;
                                end
                                E_SETCFG: begin
                                    if (HUB != 0 && is_hub && !tier) begin
                                        // A hub on the port. Nine bytes of
                                        // its descriptor are the seven that
                                        // are fixed and the two a hub of up
                                        // to seven ports adds.
                                        hub_q <= 1'b1;
                                        control(request(8'hA0, 8'h06,
                                                    16'h2900, 16'h0000,
                                                    16'd9),
                                                1'b1, 9, DEV_ADDR,
                                                TAG_DEVICE, 1'b1, 1'b1);
                                        stg <= E_HUBDESC;
                                    end else begin
                                        // The device is configured.
                                        failed_q <= 1'b0;
                                        stg      <= E_UP;
                                    end
                                end
                                E_HUBDESC: begin
                                    if (HUB != 0) begin
                                        hport <= 4'd1;
                                        control(request(8'h23, 8'h03,
                                                    PORT_POWER, 16'd1,
                                                    16'd0),
                                                1'b0, 0, DEV_ADDR,
                                                TAG_DEVICE, 1'b0, 1'b0);
                                        stg <= E_HUBPWR;
                                    end
                                end
                                E_HUBPWR: begin
                                    if (HUB != 0) begin
                                        if (hport == nports) begin
                                            hport    <= 4'd1;
                                            hub_deb  <= 1'b0;
                                            hub_wsel <= HW_POWER;
                                            wait_cnt <= 0;
                                            stg      <= E_HUBSCAN;
                                        end else begin
                                            hport <= hport + 4'd1;
                                            control(request(8'h23, 8'h03,
                                                        PORT_POWER,
                                                        {12'd0, hport_next},
                                                        16'd0),
                                                    1'b0, 0, DEV_ADDR,
                                                    TAG_DEVICE, 1'b0, 1'b0);
                                        end
                                    end
                                end
                                E_HUBSTAT: begin
                                    if (HUB != 0) begin
                                        wait_cnt <= 0;
                                        if (port_mask[hport]) begin
                                            // A port passed over: a device
                                            // on it failed or the board asked
                                            // for it to be skipped (issue
                                            // #18). While it is still enabled
                                            // it is on the bus at the address
                                            // the next device will be given,
                                            // so take it off first; once it
                                            // is off, on to the next port.
                                            if (pst_conn && pst_enable_q) begin
                                                control(request(8'h23, 8'h01,
                                                            PORT_ENABLE,
                                                            {12'd0, hport},
                                                            16'd0),
                                                        1'b0, 0, DEV_ADDR,
                                                        TAG_DEVICE, 1'b0, 1'b0);
                                                stg <= E_HUBDIS;
                                            end else begin
                                                hub_deb  <= 1'b0;
                                                hport    <= hport_next;
                                                hub_wsel <= HW_SCAN;
                                                stg      <= E_HUBSCAN;
                                            end
                                        end else if (pst_conn && hub_deb) begin
                                            // Still there after the
                                            // debounce: reset it.
                                            control(request(8'h23, 8'h03,
                                                        PORT_RESET,
                                                        {12'd0, hport},
                                                        16'd0),
                                                    1'b0, 0, DEV_ADDR,
                                                    TAG_DEVICE, 1'b0, 1'b0);
                                            stg <= E_HUBRST;
                                        end else if (pst_conn) begin
                                            hub_deb  <= 1'b1;
                                            hub_wsel <= HW_DEB;
                                            stg      <= E_HUBSCAN;
                                        end else begin
                                            hub_deb  <= 1'b0;
                                            hport    <= hport_next;
                                            hub_wsel <= HW_SCAN;
                                            stg      <= E_HUBSCAN;
                                        end
                                    end
                                end
                                E_HUBRST: begin
                                    if (HUB != 0) begin
                                        wait_cnt <= 0;
                                        stg      <= E_HUBRWAIT;
                                    end
                                end
                                E_HUBSTAT2: begin
                                    if (HUB != 0) begin
                                        wait_cnt <= 0;
                                        if (!pst_conn) begin
                                            // It left during the reset.
                                            hub_deb  <= 1'b0;
                                            hub_wsel <= HW_SCAN;
                                            stg      <= E_HUBSCAN;
                                        end else if (pst_reset
                                                     || !pst_enable_q) begin
                                            // The hub has not finished.
                                            stg <= E_HUBRWAIT;
                                        end else if (pst_ls_q && !PRE_EN) begin
                                            // A low-speed device behind a
                                            // hub, and this build does
                                            // not talk to one: reported,
                                            // and the scan goes on to the
                                            // next port.
                                            low_speed_q <= 1'b1;
                                            hub_deb     <= 1'b0;
                                            hport       <= hport_next;
                                            hub_wsel    <= HW_SCAN;
                                            stg         <= E_HUBSCAN;
                                        end else begin
                                            dev_ls <= pst_ls_q;
                                            control(request(8'h23, 8'h01,
                                                        C_PORT_RESET,
                                                        {12'd0, hport},
                                                        16'd0),
                                                    1'b0, 0, DEV_ADDR,
                                                    TAG_DEVICE, 1'b0, 1'b0);
                                            stg <= E_HUBCLR;
                                        end
                                    end
                                end
                                default: begin
                                    // E_HUBCLR: the port is enabled and
                                    // the device behind it gets the
                                    // recovery any reset is followed by.
                                    if (HUB != 0) begin
                                        wait_cnt <= 0;
                                        stg      <= E_HUBREC;
                                    end
                                end
                            endcase
                        end
                    end
                    E_SETTLE: begin
                        if (wait_cnt == ADDR_SETTLE[WAIT_W-1:0]) begin
                            control(get_descriptor(8'h01, 7'd18), 1'b1, 18,
                                    tgt_addr, TAG_DEVICE, 1'b0, 1'b1);
                            stg <= E_DEV18B;
                        end else begin
                            wait_cnt <= wait_cnt + 1'b1;
                        end
                    end
                    E_UP: begin
                        if (HUB != 0 && tier && skip) begin
                            // The board cannot use the device behind the hub
                            // — a HID host raises `skip` from `unsupported`.
                            // It enumerated, so it is no failure: mark its
                            // port, so the scan passes over it from now on,
                            // and go back to the hub for the next port
                            // (issue #18). Without this the device sits at
                            // `E_UP` and the ports after it are never asked.
                            port_mask[hport] <= 1'b1;
                            wait_cnt         <= 0;
                            flush_hub        <= 1'b1;
                            stg              <= E_FLUSH;
                        end else if (REARM != 0 && c_lost) begin
                            // Whatever is on the pipe says the device has
                            // stopped answering it.
                            failed_q      <= 1'b1;
                            fail_stage_q  <= E_UP;
                            fail_status_q <= ST_TIMEOUT;
                            wait_cnt      <= 0;
                            if (HUB != 0 && tier) begin
                                flush_hub <= 1'b1;
                                stg       <= E_FLUSH;
                            end else begin
                                stg <= E_FAIL;
                            end
                        end else if (c_start && !trn_start_q) begin
                            ctl_addr    <= addr_q;
                            ctl_pipe    <= 1'b1;
                            ctl_capture <= 1'b0;
                            nak_cnt     <= 0;
                            got         <= 0;
                            if (c_kind == PK_IN) begin
                                trn_kind_q   <= K_IN;
                                trn_toggle_q <= 1'b0;
                                trn_len_q    <= 7'd0;
                                trn_start_q  <= 1'b1;
                                ctl          <= C_IN;
                            end else begin
                                setup_w      <= c_setup;
                                ctl_read     <= (c_kind == PK_READ);
                                ctl_len      <= c_setup[48 +: LEN_W];
                                trn_kind_q   <= K_SETUP;
                                trn_toggle_q <= 1'b0;
                                trn_len_q    <= 7'd8;
                                trn_start_q  <= 1'b1;
                                ctl          <= C_SETUP;
                            end
                            stg <= E_PIPE;
                        end
                    end
                    E_PIPE: begin
                        // A control transfer of the pipe's. Its one IN
                        // transaction ends in the engine above instead.
                        if (ctl == C_OK || ctl == C_BAD) begin
                            c_done_q <= 1'b1;
                            ctl_pipe <= 1'b0;
                            ctl      <= C_IDLE;
                            nak_cnt  <= 0;
                            got      <= 0;
                            stg      <= E_UP;
                        end
                    end
                    E_FAIL: begin
                        // With `REARM` zero this is the end. With it set,
                        // the same wait a reset is followed by, and round
                        // again: a device still on the port is debounced
                        // and reset like one that has just arrived.
                        if (REARM != 0) begin
                            if (wait_cnt == RESET_RECOVERY[WAIT_W-1:0]) begin
                                flush_hub <= 1'b0;
                                stg       <= E_FLUSH;
                            end else begin
                                wait_cnt <= wait_cnt + 1'b1;
                            end
                        end
                    end
                    E_FLUSH: begin
                        // Nothing of the device that has gone may still be
                        // in flight when the next one is asked anything,
                        // and the transceiver is at full speed again.
                        if (!trn_busy && !trn_start_q && pre == P_OFF) begin
                            ctl      <= C_IDLE;
                            ctl_pipe <= 1'b0;
                            tier     <= 1'b0;
                            dev_ls   <= 1'b0;
                            addr_q   <= 7'd0;
                            wait_cnt <= 0;
                            nak_cnt  <= 0;
                            got      <= 0;
                            if (HUB != 0 && flush_hub) begin
                                // The hub is still there, and so may the
                                // device be: ask about the same port.
                                flush_hub <= 1'b0;
                                hub_deb   <= 1'b0;
                                hub_wsel  <= HW_SCAN;
                                stg       <= E_HUBSCAN;
                            end else begin
                                attached_q  <= 1'b0;
                                low_speed_q <= 1'b0;
                                ls_q        <= 1'b0;
                                hub_q       <= 1'b0;
                                is_hub      <= 1'b0;
                                stg         <= E_IDLE;
                            end
                        end
                    end
                    E_HUBSCAN: begin
                        if (HUB != 0) begin
                            if (wait_cnt == ((hub_wsel == HW_POWER)
                                                 ? HUB_POWER_WAIT[WAIT_W-1:0]
                                             : (hub_wsel == HW_DEB)
                                                 ? DEBOUNCE_CYCLES[WAIT_W-1:0]
                                                 : HUB_SCAN_WAIT[WAIT_W-1:0])) begin
                                control(request(8'hA3, 8'h00, 16'd0,
                                            {12'd0, hport}, 16'd4),
                                        1'b1, 4, DEV_ADDR,
                                        TAG_CONFIG, 1'b1, 1'b1);
                                stg <= E_HUBSTAT;
                            end else begin
                                wait_cnt <= wait_cnt + 1'b1;
                            end
                        end
                    end
                    E_HUBRWAIT: begin
                        if (HUB != 0) begin
                            if (wait_cnt == HUB_RESET_WAIT[WAIT_W-1:0]) begin
                                control(request(8'hA3, 8'h00, 16'd0,
                                            {12'd0, hport}, 16'd4),
                                        1'b1, 4, DEV_ADDR,
                                        TAG_CONFIG, 1'b1, 1'b1);
                                stg <= E_HUBSTAT2;
                            end else begin
                                wait_cnt <= wait_cnt + 1'b1;
                            end
                        end
                    end
                    E_HUBREC: begin
                        if (HUB != 0) begin
                            if (wait_cnt == RESET_RECOVERY[WAIT_W-1:0]) begin
                                low_speed_q <= dev_ls;
                                tier        <= 1'b1;
                                stg         <= E_FIRST;
                            end else begin
                                wait_cnt <= wait_cnt + 1'b1;
                            end
                        end
                    end
                    E_HUBDIS: begin
                        // The ClearPortFeature(PORT_ENABLE) that takes a
                        // passed-over device off the bus. Its outcome does
                        // not matter — a hub that will not disable a port is
                        // no worse off than before — so either end of it
                        // goes on to the next port (issue #18).
                        if (HUB != 0 && (ctl == C_OK || ctl == C_BAD)) begin
                            ctl      <= C_IDLE;
                            nak_cnt  <= 0;
                            got      <= 0;
                            hub_deb  <= 1'b0;
                            hport    <= hport_next;
                            hub_wsel <= HW_SCAN;
                            stg      <= E_HUBSCAN;
                        end
                    end
                    default: begin
                        // Nothing more is sent.
                    end
                endcase

                // ------------------------------------------------------
                // The register around a transaction to a low-speed device
                // behind the hub. `reg_done` is tested before a write is
                // asked for, for the reason `E_RST_ON` gives.
                // ------------------------------------------------------
                if (PRE_EN) begin
                    case (pre)
                        P_OFF: begin
                            // `sof_en` falls with this, and the engine is
                            // looked at from the cycle after.
                            if (trn_start_q && need_pre) pre <= P_ARM;
                        end
                        P_ARM: begin
                            if (reg_done) begin
                                pre <= P_ON;
                            end else if (sie_idle && !reg_start_q
                                         && !reg_busy) begin
                                reg_write_q <= 1'b1;
                                reg_addr_q  <= REG_FUNC_CTRL;
                                reg_wdata_q <= FUNC_CTRL_PRE;
                                reg_start_q <= 1'b1;
                            end
                        end
                        P_ON: begin
                            // The transaction is over — or was never
                            // taken, because the device has gone.
                            if (trn_done || (stg == E_FLUSH && !trn_busy
                                             && !trn_start_q))
                                pre <= P_REST;
                        end
                        default: begin
                            if (reg_done) begin
                                pre <= P_OFF;
                            end else if (!reg_start_q && !reg_busy) begin
                                reg_write_q <= 1'b1;
                                reg_addr_q  <= REG_FUNC_CTRL;
                                reg_wdata_q <= FUNC_CTRL_FS;
                                reg_start_q <= 1'b1;
                            end
                        end
                    endcase
                end

                // ------------------------------------------------------
                // A detach, which overrides whatever the stage wanted.
                // ------------------------------------------------------
                if (REARM != 0) begin
                    if (!watching || line_state != LINE_SE0) begin
                        det_cnt <= 0;
                    end else if (det_cnt == DETACH_CYCLES[DET_W-1:0]) begin
                        det_cnt     <= 0;
                        flush_hub   <= 1'b0;
                        trn_start_q <= 1'b0;
                        ctl         <= C_IDLE;
                        stg         <= E_FLUSH;
                    end else begin
                        det_cnt <= det_cnt + 1'b1;
                    end
                end
            end
        end
    end
endmodule
