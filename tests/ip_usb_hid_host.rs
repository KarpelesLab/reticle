//! `usb_hid_host`, a USB game controller read out as wires, against a model
//! of a ULPI transceiver and of the devices on the other side of it.
//!
//! **No real controller has been plugged into this block.** Everything
//! below is a simulation of the HDL against a model written in this file,
//! from the same documents the HDL was written from — the *Universal Serial
//! Bus Specification, Revision 2.0*, the *Device Class Definition for Human
//! Interface Devices, Version 1.11*, the *HID Usage Tables, Version 1.4*,
//! the *UTMI+ Low Pin Interface Specification, Revision 1.1* and the
//! *USB3320 Data Sheet* DS00001792E. A misreading the two share passes
//! here. `ip/usb/usb_hid_host/README.md` §9 is the list of what that
//! leaves open, and it is longer than the list of what this closes.
//!
//! # The model, and what makes it more than an echo
//!
//! * **It is at the ULPI bus and not at the pair.** `tests/ip_library.rs`
//!   already holds `usb_ulpi_host_link` to a transceiver model that
//!   recovers a bit clock off D+ and D-, and holds this host's enumeration
//!   to `ip/usb/usb_device_ulpi`, a device a real host has enumerated on a
//!   board. This file does not repeat that: its transceiver takes whole
//!   bytes from the Link and hands whole bytes back, with the time each
//!   packet takes on a wire counted out in clocks. What it adds is
//!   everything those tests have no device for — a second speed, a hub, an
//!   interrupt endpoint, a device that is unplugged.
//! * **The transceiver checks the host as well as answering it.** A packet
//!   started before the last one has left the wire, a handshake that comes
//!   outside the window ULPI 1.1 Table 10 gives a Link (7 to 18 clocks at
//!   full speed, 77 to 247 at low speed, from the receive command that
//!   ends the packet), a SOF token sent to a low-speed device, a bare SOF
//!   PID sent to a full-speed one, a token whose CRC5 or a data packet
//!   whose CRC16 does not check: each is recorded and every test ends by
//!   asserting that nothing was.
//! * **The CRCs are computed a second way.** The HDL's are reflected, a
//!   byte at a time; `crc5` and `crc16` here are the shift register of USB
//!   2.0 §8.3.5 as the text draws it, bit by bit, most significant bit
//!   out first. `the_packet_arithmetic_matches_the_specification` holds
//!   them to the two values USB 2.0 gives before anything is held to them.
//! * **Speed is the transceiver's register and not a flag.** A device
//!   hears a packet only if Function Control's `XcvrSelect` is its own
//!   speed when the packet is sent, so a host that forgot to write `46h`
//!   for a low-speed device would be talking to nobody.
//! * **One of the report descriptors is the specification's own.** HID
//!   1.11 Appendix D.1 gives a joystick's descriptor in words and then a
//!   table of where each field is in the report; the bytes here are an
//!   encoding of the words and the assertions are the table.
//!
//! # The tests
//!
//! | Test | What it asserts | What it would not catch |
//! |------|-----------------|--------------------------|
//! | `the_packet_arithmetic_matches_the_specification` | this file's CRC5 and CRC16 against the specification's worked values | anything about the HDL |
//! | `a_gamepad_is_found_and_its_buttons_arrive_on_the_wires` | enumeration, SET_IDLE and no SET_PROTOCOL, the report descriptor read, one IN per `bInterval` frames with the right token bytes, each of twelve buttons and four directions on its own wire, the raw report, release | a pad whose descriptor uses anything `usb_hid_report` leaves out; whether the default `MAP_*` matches any real pad |
//! | `the_specifications_own_joystick_is_read_where_its_table_says` | Push and Pop, signed axes, a four-way hat, two runs of buttons joined: HID 1.11 Appendix D.1's table | a wrong encoding of the words into bytes, if the parser is wrong the same way |
//! | `a_report_id_moves_every_field_and_other_reports_are_ignored` | fields counted from bit 8, a report with another ID changing nothing | a descriptor that returns to an earlier ID |
//! | `two_sticks_come_out_as_signed_numbers` | X, Y, Z and Rz as -128 to 127 at eight values each, a one-byte Logical Maximum of 255 read as 255, Rx and Ry left alone as triggers, the sticks at rest and not valid after an unplug | whether real pads put the right stick where this rule says; a range that is not a whole number of bits |
//! | `usage_ranges_wide_axes_and_the_dpad_usages_are_read` | axes named by Usage Minimum and Maximum, 0 to 1023 in a sixteen-bit field, signed sixteen-bit axes, the right stick on Rx and Ry, the D-pad usages 90h to 93h, `REPORT_BYTES = 16` | a D-pad usage wider than a bit; a usage index past seven |
//! | `a_low_speed_boot_keyboard_is_read_as_a_controller` | `46h` written, keep-alives and no SOF token, SET_PROTOCOL(0), key codes to wires, the modifier byte, ErrorRollOver ignored | anything about a real transceiver's keep-alive; a keyboard that ignores SET_PROTOCOL |
//! | `naks_are_waited_out` | NAKs in a data stage and on the endpoint leave the device connected, and a held button stays held | a device that NAKs for longer than `NAK_CYCLES` |
//! | `a_stalled_endpoint_is_cleared_and_polling_goes_on` | CLEAR_FEATURE(ENDPOINT_HALT) with the endpoint's address, the toggle back at DATA0, a STALLed SET_IDLE taken as an answer | an endpoint that halts again at once (it is cleared for ever) |
//! | `a_broken_packet_in_a_descriptor_starts_the_read_again` | a CRC16 error inside the report descriptor: not acknowledged, read again from the start, and the map is the right one | two errors that happen to cancel |
//! | `a_repeated_report_is_dropped_by_its_toggle` | a report sent twice with one toggle is delivered once | |
//! | `a_frame_token_the_transceiver_refuses_is_not_retried_as_a_transaction` | an aborted SOF produces no token and loses no report | an abort in any other packet |
//! | `unplugging_in_the_middle_of_a_transfer_is_survived` | detach inside a received packet of the report descriptor: back to idle in bounded time, every wire low, then a different device plugged in and read | contact bounce; a detach the transceiver reports late |
//! | `a_device_that_stops_answering_is_reset_and_found_again` | three polls unanswered, then a second bus reset and a second enumeration | a device that answers wrongly rather than not at all |
//! | `a_gamepad_behind_a_hub_is_found` | hub descriptor, port power, port status, port reset, the device at the next address and polled there; unplugged from the hub and plugged into another port; the hub unplugged | a real hub's timing; a hub with more than fifteen ports |
//! | `a_low_speed_keyboard_behind_a_hub_is_read_through_a_preamble` | `47h` before and `45h` after every transaction to the keyboard, no frame in preamble mode, no preamble for the hub, frames and polls at their rates, keys on the wires, then a full-speed pad in the same hub with no preamble | what a real hub does with a preamble; a real transceiver's timing in that mode |
//! | `a_low_speed_device_behind_a_hub_is_reported_and_not_addressed` | with `LOW_SPEED = 0`: `low_speed`, and not one low-speed packet | |
//! | `an_xinput_pad_is_reported_and_left_alone` | a vendor-class interface gives `unsupported` and no polling; and its unplug, where the host's own frames are the only traffic — the test that fails if `DETACH_CYCLES` is as long as a frame | a real pad's descriptors, which nobody here has read off one |
//! | `two_pads_on_two_ports_are_two_players` | `usb_hid_pads`, each port's model on its own clock and the console on a third: a pad on port 1 and a pad behind a hub on port 2 both enumerated and polled at their own addresses, reports differing in every field each at its own player in the console's clock, one player changing while the other holds, port 1 unplugged with player two present on every console clock and still reporting, port 1 plugged in again | a torn bundle (no metastability in a simulation); anything two real ports share, a supply above all |
//! | `two_players_exchanged_are_caught` | the story above fails, at the first reports, with the two players' outputs exchanged | |
//! | `the_crossing_delivers_every_value_in_order_and_the_last_one` | `usb_hid_pad_xfer` alone, sixty pairs of changes a cycle apart into an unrelated clock: only values the near side had, in order, and the last after every quiet | a torn bundle, as above |
//! | `a_crossing_that_does_not_wait_for_its_acknowledge_is_caught` | the same with the handshake's wait taken out loses a last value | |
//! | `at_the_timings_a_board_gets` (ignored) | the same enumeration with every wait at its default, so 100 ms of debounce is six million clocks | that a real device finds those waits long enough |
//!
//! ```console
//! cargo test --test ip_usb_hid_host
//! cargo test --test ip_usb_hid_host -- --ignored
//! ```

#![cfg(all(feature = "verilog", feature = "sim"))]
#![allow(
    clippy::cast_possible_truncation,
    reason = "models of hardware fields: every narrowing cast here is the field width the hardware has"
)]

use std::collections::VecDeque;
use std::fs;
use std::path::Path;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

// ---------------------------------------------------------------------------
// The design
// ---------------------------------------------------------------------------

/// The package's sources and those of the two it stands on, in dependency
/// order. `usb_ctrl_ep.v` is where `usb_pkt_rx` lives.
const SOURCES: &[&str] = &[
    "ip/usb/usb_device_fs/rtl/usb_ctrl_ep.v",
    "ip/usb/usb_host_ulpi/rtl/usb_ulpi_host_link.v",
    "ip/usb/usb_host_ulpi/rtl/usb_host_sie.v",
    "ip/usb/usb_host_ulpi/rtl/usb_host_enum.v",
    "ip/usb/usb_host_ulpi/rtl/usb_host_ulpi.v",
    "ip/usb/usb_hid_host/rtl/usb_hid_cfg.v",
    "ip/usb/usb_hid_host/rtl/usb_hid_report.v",
    "ip/usb/usb_hid_host/rtl/usb_hid_decode.v",
    "ip/usb/usb_hid_host/rtl/usb_hid_class.v",
    "ip/usb/usb_hid_host/rtl/usb_hid_host.v",
];

/// The waits USB measures in milliseconds, in hundreds of clocks.
///
/// This is the simulation speed-up, and what it weakens is exactly what
/// `tests/ip_library.rs` says of the same parameters on `usb_host_ulpi`:
/// every **ordering** is kept, because each is a state, and no **duration**
/// is checked. `at_the_timings_a_board_gets` runs the defaults.
///
/// `DETACH_CYCLES` stays above the 80 clocks of SE0 that end a low-speed
/// packet and well below a frame, and `RESET_HOLD` above the 100 the model
/// calls a bus reset.
const FAST: &[(&str, &str)] = &[
    ("DEBOUNCE_CYCLES", "200"),
    ("RESET_HOLD", "400"),
    ("RESET_RECOVERY", "400"),
    ("ADDR_SETTLE", "200"),
    ("NAK_CYCLES", "400000"),
    ("DETACH_CYCLES", "300"),
    ("HUB_POWER_WAIT", "500"),
    ("HUB_RESET_WAIT", "600"),
    ("HUB_SCAN_WAIT", "300"),
];

/// A frame, in clocks. At full speed 4000 is long enough for the longest
/// transaction here and short enough that a frame lands between
/// transactions over and over. A low-speed transaction is eight times as
/// long, so its frame is too.
const FRAME_FS: &str = "4000";
const FRAME_LS: &str = "24000";

fn design_with(params: &[(&str, &str)]) -> Design {
    elaborate_top(SOURCES, "usb_hid_host", params, &[])
}

/// `sources` elaborated with `top` as the top, after each of `faults` —
/// a text and what it becomes — has been applied to them. A fault must
/// match exactly once, so that one that no longer applies fails loudly
/// instead of testing nothing.
fn elaborate_top(
    sources: &[&str],
    top: &str,
    params: &[(&str, &str)],
    faults: &[(&str, &str)],
) -> Design {
    let mut texts: Vec<(&str, String)> = sources
        .iter()
        .map(|source| {
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(source);
            let text = fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
                .replace("\r\n", "\n");
            (*source, text)
        })
        .collect();
    for (from, to) in faults {
        let hits: usize = texts.iter().map(|(_, t)| t.matches(from).count()).sum();
        assert_eq!(hits, 1, "the fault `{from}` applies {hits} times");
        for (_, text) in &mut texts {
            *text = text.replace(from, to);
        }
    }
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for (source, text) in &texts {
        let id = map.add((*source).to_owned(), text).expect("fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let mut options = ElabOptions::new(Dialect::Verilog2005).with_top(top);
    for (name, value) in params {
        options = options.with_param(*name, *value);
    }
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.unwrap_or_else(|| panic!("{top} produced no design"))
}

fn design(frame: &str, extra: &[(&str, &str)]) -> Design {
    let mut params = FAST.to_vec();
    params.push(("FRAME_CYCLES", frame));
    params.extend_from_slice(extra);
    design_with(&params)
}

// ---------------------------------------------------------------------------
// Packets, and their arithmetic a second way
// ---------------------------------------------------------------------------

const PID_OUT: u8 = 0x1;
const PID_ACK: u8 = 0x2;
const PID_DATA0: u8 = 0x3;
const PID_SOF: u8 = 0x5;
const PID_IN: u8 = 0x9;
const PID_NAK: u8 = 0xA;
const PID_DATA1: u8 = 0xB;
const PID_SETUP: u8 = 0xD;
const PID_STALL: u8 = 0xE;

/// A PID as the byte on the wire: the four bits and their complement
/// (USB 2.0 §8.3.1).
fn pid_byte(pid: u8) -> u8 {
    ((!pid & 0xF) << 4) | (pid & 0xF)
}

/// The CRC5 of a token's eleven bits, as USB 2.0 §8.3.5.1 describes it: a
/// five-bit register of ones, the bits in the order they are sent, the
/// generator `00101`, and the remainder inverted and sent most significant
/// bit first — so reversed, in a field whose bits are numbered in the order
/// they are sent.
fn crc5(field: u16) -> u8 {
    let mut reg: u8 = 0x1F;
    for i in 0..11 {
        let bit = ((field >> i) & 1) as u8;
        let top = (reg >> 4) & 1;
        reg = (reg << 1) & 0x1F;
        if bit ^ top == 1 {
            reg ^= 0x05;
        }
    }
    let inverted = !reg & 0x1F;
    (0..5).fold(0, |out, i| out | (((inverted >> i) & 1) << (4 - i)))
}

/// The CRC16 of a data packet's payload, the same way: sixteen ones, the
/// generator `1000000000000101` (§8.3.5.2), inverted, most significant bit
/// first.
fn crc16(payload: &[u8]) -> u16 {
    let mut reg: u16 = 0xFFFF;
    for &byte in payload {
        for i in 0..8 {
            let bit = u16::from((byte >> i) & 1);
            let top = (reg >> 15) & 1;
            reg <<= 1;
            if bit ^ top == 1 {
                reg ^= 0x8005;
            }
        }
    }
    (!reg).reverse_bits()
}

fn token(pid: u8, addr: u8, endp: u8) -> Vec<u8> {
    let field = u16::from(addr & 0x7F) | (u16::from(endp & 0xF) << 7);
    let crc = u16::from(crc5(field));
    let both = field | (crc << 11);
    vec![pid_byte(pid), both as u8, (both >> 8) as u8]
}

fn data_packet(pid: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![pid_byte(pid)];
    out.extend_from_slice(payload);
    let crc = crc16(payload);
    out.push(crc as u8);
    out.push((crc >> 8) as u8);
    out
}

/// USB 2.0 does not print a table of check values, but it fixes two things
/// that pin the arithmetic: the residual a correct packet leaves in the
/// receiver's register — "the five-bit residual at the receiver will be
/// 01100B" for a token and "the 16-bit residual will be 1000000000001101B"
/// for data (§8.3.5.1, §8.3.5.2) — and, by construction, the CRC16 of no
/// bytes at all, which is sixteen zeros. The
/// SETUP token to address 0, endpoint 0 is `2D 00 10`, which is what
/// `tests/ip_library.rs` holds the same host to by a third implementation.
#[test]
fn the_packet_arithmetic_matches_the_specification() {
    assert_eq!(token(PID_SETUP, 0, 0), vec![0x2D, 0x00, 0x10]);
    assert_eq!(data_packet(PID_DATA1, &[]), vec![0x4B, 0x00, 0x00]);

    // The residuals: run the same register over the field **and** its CRC
    // as sent, and what is left is the constant the specification names.
    let residual5 = |field: u16, crc: u8| {
        let mut reg: u8 = 0x1F;
        let bits = u32::from(field) | (u32::from(crc) << 11);
        for i in 0..16 {
            let bit = ((bits >> i) & 1) as u8;
            let top = (reg >> 4) & 1;
            reg = (reg << 1) & 0x1F;
            if bit ^ top == 1 {
                reg ^= 0x05;
            }
        }
        reg
    };
    for field in [0u16, 1, 0x081, 0x555, 0x7FF, 0x2A3] {
        assert_eq!(residual5(field, crc5(field)), 0b01100, "token {field:#x}");
    }
    let residual16 = |bytes: &[u8]| {
        let mut reg: u16 = 0xFFFF;
        for &byte in bytes {
            for i in 0..8 {
                let bit = u16::from((byte >> i) & 1);
                let top = (reg >> 15) & 1;
                reg <<= 1;
                if bit ^ top == 1 {
                    reg ^= 0x8005;
                }
            }
        }
        reg
    };
    for payload in [&[][..], &[0x00], &[0x80, 0x06, 0x00, 0x01, 0, 0, 8, 0]] {
        let packet = data_packet(PID_DATA0, payload);
        assert_eq!(residual16(&packet[1..]), 0b1000_0000_0000_1101);
    }
}

// ---------------------------------------------------------------------------
// A device
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Speed {
    Full,
    Low,
}

impl Speed {
    /// Clocks of the 60 MHz interface in a bit.
    fn clocks_per_bit(self) -> u64 {
        match self {
            Speed::Full => 5,
            Speed::Low => 40,
        }
    }

    /// LineState with only this speed's pull-up on the pair: D+ is bit 0
    /// (ULPI 1.1 Table 7), and a low-speed device pulls D- up.
    fn idle(self) -> u8 {
        match self {
            Speed::Full => 0b01,
            Speed::Low => 0b10,
        }
    }
}

/// Where endpoint 0 is in a control transfer.
#[derive(Clone, Debug, PartialEq)]
enum Ctl {
    Idle,
    /// The data stage of a read: what is left to send, and its toggle.
    DataIn {
        data: Vec<u8>,
        at: usize,
        toggle: bool,
    },
    /// The status stage of a request with no data stage, and what it does
    /// once the host has acknowledged it.
    StatusIn(After),
    /// The status stage of a read: a zero-length OUT.
    StatusOut,
    /// A request this device does not do (USB 2.0 §8.5.3.4).
    Stall,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum After {
    Nothing,
    Address(u8),
    Configure,
}

/// What the device sent last and is waiting to hear acknowledged.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Sent {
    Control(usize),
    Status,
    Report,
}

struct HubPort {
    dev: Option<Box<Dev>>,
    power: bool,
    enabled: bool,
    reset_left: u64,
    c_reset: bool,
}

/// One device, of any of the kinds these tests plug in: descriptors, a
/// control endpoint that answers what a HID host asks, an interrupt IN
/// endpoint with one report in it, and — for the hub — ports.
struct Dev {
    speed: Speed,
    device: Vec<u8>,
    config: Vec<u8>,
    report_desc: Vec<u8>,
    /// The interrupt IN endpoint's number, and whether the interface is a
    /// boot one (the only kind that does SET_PROTOCOL, HID 1.11 §7.2.6).
    ep: u8,
    boot: bool,
    ports: Vec<HubPort>,

    addr: u8,
    configured: bool,
    ctl: Ctl,
    last_token: Option<(u8, u8)>,
    sent: Option<Sent>,
    toggle: bool,
    halted: bool,
    report: Vec<u8>,
    pending: bool,

    // What a test turns on.
    /// Answers nothing at all, with its pull-up still on the pair.
    dead: bool,
    /// NAKs this many more INs on endpoint 0, and on the interrupt
    /// endpoint.
    nak_control: u32,
    nak_polls: u32,
    /// STALLs SET_IDLE, which a device that is not a keyboard may.
    stall_set_idle: bool,
    /// Breaks the CRC16 of the n-th data packet of the next report
    /// descriptor read, counted from 1.
    corrupt_rdesc_packet: Option<usize>,
    /// Forgets the next acknowledgement of a report, so sends it again.
    deaf_once: bool,

    // What a test reads.
    resets: u64,
    set_idles: u64,
    protocols: Vec<u16>,
    rdesc_reads: u64,
    clear_halts: Vec<u16>,
    reports_acked: u64,
    polls: u64,
    stalls_sent: u64,
    problems: Vec<String>,
    in_rdesc: bool,
    rdesc_packets: usize,
}

/// How long a hub holds a port in reset, in clocks, in this model. USB 2.0
/// §11.5.1.5 makes it 10 to 20 ms; here it only has to be shorter than
/// `HUB_RESET_WAIT` once and longer than nothing.
const HUB_MODEL_RESET: u64 = 250;

impl Dev {
    fn new(speed: Speed, device: Vec<u8>, config: Vec<u8>) -> Dev {
        Dev {
            speed,
            device,
            config,
            report_desc: Vec::new(),
            ep: 0,
            boot: false,
            ports: Vec::new(),
            addr: 0,
            configured: false,
            ctl: Ctl::Idle,
            last_token: None,
            sent: None,
            toggle: false,
            halted: false,
            report: Vec::new(),
            pending: false,
            dead: false,
            nak_control: 0,
            nak_polls: 0,
            stall_set_idle: false,
            corrupt_rdesc_packet: None,
            deaf_once: false,
            resets: 0,
            set_idles: 0,
            protocols: Vec::new(),
            rdesc_reads: 0,
            clear_halts: Vec::new(),
            reports_acked: 0,
            polls: 0,
            stalls_sent: 0,
            problems: Vec::new(),
            in_rdesc: false,
            rdesc_packets: 0,
        }
    }

    fn max_packet0(&self) -> usize {
        usize::from(self.device[7])
    }

    /// A new report: sent at the next poll, then NAK until it changes,
    /// which is what SET_IDLE(0) asks for (HID 1.11 §7.2.4).
    fn set_report(&mut self, report: &[u8]) {
        self.report = report.to_vec();
        self.pending = true;
    }

    fn bus_reset(&mut self) {
        self.resets += 1;
        self.addr = 0;
        self.configured = false;
        self.ctl = Ctl::Idle;
        self.last_token = None;
        self.sent = None;
        self.toggle = false;
        self.halted = false;
        for port in &mut self.ports {
            port.power = false;
            port.enabled = false;
            port.reset_left = 0;
            port.c_reset = false;
        }
    }

    fn tick(&mut self) {
        for port in &mut self.ports {
            if port.reset_left > 0 {
                port.reset_left -= 1;
                if port.reset_left == 0 {
                    port.enabled = port.dev.is_some();
                    port.c_reset = true;
                }
            }
            if let Some(dev) = &mut port.dev {
                dev.tick();
            }
        }
    }

    /// Everything this device and any behind it complained about.
    fn complaints(&self) -> Vec<String> {
        let mut out = self.problems.clone();
        for port in &self.ports {
            if let Some(dev) = &port.dev {
                out.extend(dev.complaints());
            }
        }
        out
    }

    /// One packet from the host, at `speed`, with a preamble in front of it
    /// or not. What comes back, if anything.
    ///
    /// A preamble is a full-speed PRE token and then the packet at low
    /// speed (USB 2.0 §8.6.5). Only a full-speed hub makes anything of
    /// one: it opens its low-speed ports for the packet that follows and
    /// takes no notice of that packet itself. Everything else on a
    /// full-speed bus sees a PID that is not for it and then signalling it
    /// cannot read. Without a preamble a hub's low-speed ports hear
    /// nothing of full-speed traffic.
    fn packet(&mut self, packet: &[u8], speed: Speed, pre: bool) -> Option<Vec<u8>> {
        if self.dead {
            return None;
        }
        if pre {
            if self.speed != Speed::Full || self.ports.is_empty() {
                return None;
            }
            // A token says who it is for, and the hub is not at low speed.
            if packet.len() == 3 && self.addr != 0 && packet[1] & 0x7F == self.addr {
                self.problems.push(format!(
                    "a preamble in front of a packet for the hub itself: {packet:02x?}"
                ));
            }
            for port in &mut self.ports {
                if port.enabled
                    && port.reset_left == 0
                    && let Some(dev) = &mut port.dev
                    && dev.speed == Speed::Low
                    && let Some(reply) = dev.packet(packet, Speed::Low, false)
                {
                    return Some(reply);
                }
            }
            return None;
        }
        if speed != self.speed {
            return None;
        }
        if let Some(reply) = self.own_packet(packet) {
            return Some(reply);
        }
        // A hub repeats what it hears to its enabled ports of its own
        // speed (USB 2.0 §11.1), and whichever device is addressed answers.
        for port in &mut self.ports {
            if port.enabled
                && port.reset_left == 0
                && let Some(dev) = &mut port.dev
                && let Some(reply) = dev.packet(packet, speed, false)
            {
                return Some(reply);
            }
        }
        None
    }

    fn own_packet(&mut self, packet: &[u8]) -> Option<Vec<u8>> {
        let first = *packet.first()?;
        if first >> 4 != (!first & 0xF) {
            self.problems
                .push(format!("a PID that fails its check: {first:#04x}"));
            return None;
        }
        let pid = first & 0xF;
        match pid {
            PID_SOF => None,
            PID_SETUP | PID_IN | PID_OUT => {
                self.forget_unacknowledged();
                if packet.len() != 3 {
                    self.problems
                        .push(format!("a token of {} bytes", packet.len()));
                    return None;
                }
                let both = u16::from(packet[1]) | (u16::from(packet[2]) << 8);
                let field = both & 0x7FF;
                if u16::from(crc5(field)) != both >> 11 {
                    self.problems
                        .push(format!("a token with a bad CRC5: {packet:02x?}"));
                    return None;
                }
                let addr = (field & 0x7F) as u8;
                let endp = (field >> 7) as u8;
                if addr != self.addr {
                    self.last_token = None;
                    return None;
                }
                if pid == PID_IN {
                    self.last_token = None;
                    self.token_in(endp)
                } else {
                    self.last_token = Some((pid, endp));
                    None
                }
            }
            PID_DATA0 | PID_DATA1 => {
                let (token, endp) = self.last_token.take()?;
                if packet.len() < 3 {
                    self.problems.push("a data packet with no CRC16".into());
                    return None;
                }
                let payload = &packet[1..packet.len() - 2];
                let crc = u16::from(packet[packet.len() - 2])
                    | (u16::from(packet[packet.len() - 1]) << 8);
                if crc != crc16(payload) {
                    self.problems
                        .push(format!("a data packet with a bad CRC16: {packet:02x?}"));
                    return None;
                }
                if endp != 0 {
                    return None;
                }
                if token == PID_SETUP {
                    if pid != PID_DATA0 || payload.len() != 8 {
                        self.problems.push(format!(
                            "a SETUP stage that is not DATA0 and eight bytes: {packet:02x?}"
                        ));
                        return None;
                    }
                    self.setup(payload);
                    Some(vec![pid_byte(PID_ACK)])
                } else {
                    self.status_out(pid, payload)
                }
            }
            PID_ACK => {
                self.acknowledged();
                None
            }
            _ => None,
        }
    }

    /// A packet that was sent and not acknowledged before the host's next
    /// token is sent again when asked: nothing moves on.
    fn forget_unacknowledged(&mut self) {
        self.sent = None;
    }

    fn acknowledged(&mut self) {
        match self.sent.take() {
            Some(Sent::Control(n)) => {
                let max = self.max_packet0();
                if let Ctl::DataIn { data, at, toggle } = &mut self.ctl {
                    *at += n;
                    *toggle = !*toggle;
                    if n < max || *at == data.len() {
                        self.ctl = Ctl::StatusOut;
                    }
                }
            }
            Some(Sent::Status) => {
                if let Ctl::StatusIn(after) = self.ctl {
                    match after {
                        After::Nothing => {}
                        After::Address(addr) => self.addr = addr,
                        After::Configure => {
                            self.configured = true;
                            self.toggle = false;
                            self.halted = false;
                        }
                    }
                }
                self.ctl = Ctl::Idle;
            }
            Some(Sent::Report) => {
                if self.deaf_once {
                    self.deaf_once = false;
                } else {
                    self.toggle = !self.toggle;
                    self.pending = false;
                    self.reports_acked += 1;
                }
            }
            None => {}
        }
    }

    fn token_in(&mut self, endp: u8) -> Option<Vec<u8>> {
        if endp == 0 {
            if self.nak_control > 0 && self.ctl != Ctl::Idle {
                self.nak_control -= 1;
                return Some(vec![pid_byte(PID_NAK)]);
            }
            match &self.ctl {
                Ctl::DataIn { data, at, toggle } => {
                    let end = (*at + self.max_packet0()).min(data.len());
                    let chunk = data[*at..end].to_vec();
                    let pid = if *toggle { PID_DATA1 } else { PID_DATA0 };
                    let mut packet = data_packet(pid, &chunk);
                    if self.in_rdesc {
                        self.rdesc_packets += 1;
                        if self.corrupt_rdesc_packet == Some(self.rdesc_packets) {
                            self.corrupt_rdesc_packet = None;
                            let last = packet.len() - 1;
                            packet[last] ^= 0x40;
                        }
                    }
                    self.sent = Some(Sent::Control(chunk.len()));
                    Some(packet)
                }
                Ctl::StatusIn(_) => {
                    self.sent = Some(Sent::Status);
                    Some(data_packet(PID_DATA1, &[]))
                }
                Ctl::Stall => {
                    self.stalls_sent += 1;
                    Some(vec![pid_byte(PID_STALL)])
                }
                Ctl::Idle | Ctl::StatusOut => Some(vec![pid_byte(PID_NAK)]),
            }
        } else if endp == self.ep && self.configured {
            self.polls += 1;
            if self.halted {
                self.stalls_sent += 1;
                return Some(vec![pid_byte(PID_STALL)]);
            }
            if self.nak_polls > 0 {
                self.nak_polls -= 1;
                return Some(vec![pid_byte(PID_NAK)]);
            }
            if self.pending {
                let pid = if self.toggle { PID_DATA1 } else { PID_DATA0 };
                self.sent = Some(Sent::Report);
                Some(data_packet(pid, &self.report))
            } else {
                Some(vec![pid_byte(PID_NAK)])
            }
        } else {
            None
        }
    }

    /// The status stage of a control read: a zero-length DATA1 (USB 2.0
    /// §8.5.3).
    fn status_out(&mut self, pid: u8, payload: &[u8]) -> Option<Vec<u8>> {
        match self.ctl {
            Ctl::StatusOut | Ctl::DataIn { .. } => {
                if pid != PID_DATA1 || !payload.is_empty() {
                    self.problems
                        .push("a status stage that is not a zero-length DATA1".into());
                }
                self.ctl = Ctl::Idle;
                self.in_rdesc = false;
                Some(vec![pid_byte(PID_ACK)])
            }
            Ctl::Stall => {
                self.stalls_sent += 1;
                Some(vec![pid_byte(PID_STALL)])
            }
            _ => None,
        }
    }

    fn setup(&mut self, request: &[u8]) {
        let kind = request[0];
        let code = request[1];
        let value = u16::from(request[2]) | (u16::from(request[3]) << 8);
        let index = u16::from(request[4]) | (u16::from(request[5]) << 8);
        let length = usize::from(request[6]) | (usize::from(request[7]) << 8);
        self.sent = None;
        self.in_rdesc = false;
        let read = |bytes: &[u8]| Ctl::DataIn {
            data: bytes[..bytes.len().min(length)].to_vec(),
            at: 0,
            toggle: true,
        };
        self.ctl = match (kind, code) {
            // GET_DESCRIPTOR, standard, of the device (USB 2.0 §9.4.3).
            (0x80, 0x06) => match value >> 8 {
                1 => read(&self.device),
                2 => read(&self.config),
                _ => Ctl::Stall,
            },
            // GET_DESCRIPTOR, standard, of an interface: the report
            // descriptor (HID 1.11 §7.1.1).
            (0x81, 0x06) if value == 0x2200 && !self.report_desc.is_empty() => {
                self.rdesc_reads += 1;
                self.in_rdesc = true;
                self.rdesc_packets = 0;
                read(&self.report_desc)
            }
            (0x00, 0x05) => Ctl::StatusIn(After::Address((value & 0x7F) as u8)),
            (0x00, 0x09) if value == u16::from(self.config[5]) => Ctl::StatusIn(After::Configure),
            // SET_IDLE and SET_PROTOCOL (HID 1.11 §7.2.4, §7.2.6).
            (0x21, 0x0A) if !self.report_desc.is_empty() => {
                self.set_idles += 1;
                if self.stall_set_idle {
                    Ctl::Stall
                } else {
                    Ctl::StatusIn(After::Nothing)
                }
            }
            (0x21, 0x0B) if self.boot => {
                self.protocols.push(value);
                Ctl::StatusIn(After::Nothing)
            }
            // CLEAR_FEATURE(ENDPOINT_HALT) (USB 2.0 §9.4.1, §9.4.5).
            (0x02, 0x01) if value == 0 => {
                self.clear_halts.push(index);
                if index == u16::from(0x80 | self.ep) {
                    self.halted = false;
                    self.toggle = false;
                }
                Ctl::StatusIn(After::Nothing)
            }
            // The hub class (USB 2.0 §11.24.2).
            (0xA0, 0x06) if !self.ports.is_empty() && value == 0x2900 => {
                let ports = self.ports.len() as u8;
                // bDescLength, type 29h, bNbrPorts, wHubCharacteristics,
                // bPwrOn2PwrGood in 2 ms, bHubContrCurrent, and a byte each
                // of DeviceRemovable and PortPwrCtrlMask (§11.23.2.1).
                read(&[9, 0x29, ports, 0x00, 0x00, 50, 0, 0x00, 0xFF])
            }
            (0xA3, 0x00) if self.port(index).is_some() => {
                let port = self.port(index).expect("checked");
                let low = port.dev.as_ref().is_some_and(|d| d.speed == Speed::Low);
                let status = u8::from(port.dev.is_some())
                    | (u8::from(port.enabled) << 1)
                    | (u8::from(port.reset_left > 0) << 4);
                let high = u8::from(port.power) | (u8::from(low) << 1);
                let change = u8::from(port.c_reset) << 4;
                read(&[status, high, change, 0])
            }
            (0x23, 0x03) if self.port(index).is_some() => {
                let port = self.port(index).expect("checked");
                match value {
                    8 => port.power = true,
                    4 => {
                        port.enabled = false;
                        if let Some(dev) = &mut port.dev {
                            dev.bus_reset();
                            port.reset_left = HUB_MODEL_RESET;
                        }
                    }
                    _ => {}
                }
                Ctl::StatusIn(After::Nothing)
            }
            (0x23, 0x01) if self.port(index).is_some() => {
                let port = self.port(index).expect("checked");
                match value {
                    20 => port.c_reset = false,
                    1 => port.enabled = false,
                    _ => {}
                }
                Ctl::StatusIn(After::Nothing)
            }
            _ => Ctl::Stall,
        };
    }

    /// A hub's port, by the number a request names it with: from 1.
    fn port(&mut self, index: u16) -> Option<&mut HubPort> {
        let n = usize::from(index).checked_sub(1)?;
        self.ports.get_mut(n)
    }

    /// Something plugged into a hub's port, from 1.
    fn plug(&mut self, number: usize, dev: Dev) {
        let port = &mut self.ports[number - 1];
        port.dev = Some(Box::new(dev));
        port.enabled = false;
    }

    /// And taken out again. A hub disables a port whose device has gone
    /// (USB 2.0 §11.5.1.13).
    fn unplug(&mut self, number: usize) -> Dev {
        let port = &mut self.ports[number - 1];
        port.enabled = false;
        port.reset_left = 0;
        *port.dev.take().expect("something was plugged in there")
    }

    fn behind(&mut self, number: usize) -> &mut Dev {
        self.ports[number - 1]
            .dev
            .as_mut()
            .expect("something is plugged in there")
    }
}

// ---------------------------------------------------------------------------
// Descriptors, written here
// ---------------------------------------------------------------------------

/// A device descriptor (USB 2.0 Table 9-8).
fn device_descriptor(class: u8, max_packet0: u8, product: u16) -> Vec<u8> {
    vec![
        18,
        0x01,
        0x10,
        0x01, // bcdUSB 1.10
        class,
        0x00,
        0x00,
        max_packet0,
        0x09,
        0x12, // idVendor 1209h
        product as u8,
        (product >> 8) as u8,
        0x00,
        0x01,
        0,
        0,
        0,
        1,
    ]
}

/// A configuration with one interface and one interrupt IN endpoint: the
/// configuration, interface, optional HID and endpoint descriptors (USB 2.0
/// Tables 9-10, 9-12 and 9-13; HID 1.11 §6.2.1).
fn configuration(
    class: (u8, u8, u8),
    hid_report_len: Option<usize>,
    ep: u8,
    max_packet: u8,
    interval: u8,
) -> Vec<u8> {
    let mut rest = vec![9, 0x04, 0, 0, 1, class.0, class.1, class.2, 0];
    if let Some(len) = hid_report_len {
        rest.extend_from_slice(&[9, 0x21, 0x11, 0x01, 0, 1, 0x22, len as u8, (len >> 8) as u8]);
    }
    rest.extend_from_slice(&[7, 0x05, 0x80 | ep, 0x03, max_packet, 0, interval]);
    let total = 9 + rest.len();
    let mut out = vec![9, 0x02, total as u8, (total >> 8) as u8, 1, 1, 0, 0xA0, 50];
    out.extend(rest);
    out
}

/// A twelve-button pad with X, Y and an eight-way hat, written for this
/// file. The report is five bytes — or six, with a Report ID in front:
///
/// ```text
/// byte 0      X, 0 to 255
/// byte 1      Y, 0 to 255
/// byte 2      buttons 1 to 8
/// byte 3      buttons 9 to 12 in the low four bits, four of padding
/// byte 4      the hat in the low four bits: 0 north, clockwise to 7,
///             anything else nothing; four of padding
/// ```
///
/// The item encodings are HID 1.11 §6.2.2.4, §6.2.2.7 and §6.2.2.8, and the
/// usages are HID Usage Tables §4 (Generic Desktop: Game Pad `05h`, X
/// `30h`, Y `31h`, Hat Switch `39h`) and §12 (Button).
fn pad_report_descriptor(report_id: Option<u8>) -> Vec<u8> {
    let mut d = vec![
        0x05, 0x01, // Usage Page (Generic Desktop)
        0x09, 0x05, // Usage (Game Pad)
        0xA1, 0x01, // Collection (Application)
    ];
    if let Some(id) = report_id {
        d.extend_from_slice(&[0x85, id]); // Report ID
    }
    d.extend_from_slice(&[
        0x15, 0x00, // Logical Minimum (0)
        0x26, 0xFF, 0x00, // Logical Maximum (255)
        0x75, 0x08, // Report Size (8)
        0x95, 0x02, // Report Count (2)
        0x09, 0x30, // Usage (X)
        0x09, 0x31, // Usage (Y)
        0x81, 0x02, // Input (Data, Variable, Absolute)
        0x05, 0x09, // Usage Page (Button)
        0x19, 0x01, // Usage Minimum (Button 1)
        0x29, 0x0C, // Usage Maximum (Button 12)
        0x15, 0x00, // Logical Minimum (0)
        0x25, 0x01, // Logical Maximum (1)
        0x75, 0x01, // Report Size (1)
        0x95, 0x0C, // Report Count (12)
        0x81, 0x02, // Input (Data, Variable, Absolute)
        0x95, 0x04, // Report Count (4)
        0x81, 0x03, // Input (Constant)
        0x05, 0x01, // Usage Page (Generic Desktop)
        0x09, 0x39, // Usage (Hat Switch)
        0x15, 0x00, // Logical Minimum (0)
        0x25, 0x07, // Logical Maximum (7)
        0x35, 0x00, // Physical Minimum (0)
        0x46, 0x3B, 0x01, // Physical Maximum (315)
        0x65, 0x14, // Unit (degrees)
        0x75, 0x04, // Report Size (4)
        0x95, 0x01, // Report Count (1)
        0x81, 0x42, // Input (Data, Variable, Absolute, Null State)
        0x65, 0x00, // Unit (none)
        0x81, 0x03, // Input (Constant)
    ]);
    if let Some(id) = report_id {
        // A second report, of something else entirely, which must change
        // nothing: two bytes on a vendor page.
        d.extend_from_slice(&[
            0x85,
            id + 1, // Report ID
            0x06,
            0x00,
            0xFF, // Usage Page (vendor FF00h)
            0x09,
            0x01, // Usage (1)
            0x75,
            0x08, // Report Size (8)
            0x95,
            0x02, // Report Count (2)
            0x81,
            0x02, // Input (Data, Variable, Absolute)
        ]);
    }
    d.push(0xC0); // End Collection
    d
}

/// HID 1.11 Appendix D.1, "Example Joystick Descriptor", item for item as
/// printed — including its two consecutive Usage Minimum items where a
/// Minimum and a Maximum were meant. The specification gives the items in
/// words; the bytes are this file's encoding of them by §6.2.2.
fn joystick_d1_report_descriptor() -> Vec<u8> {
    vec![
        0x05, 0x01, // Usage Page (Generic Desktop)
        0x09, 0x04, // Usage (Joystick)
        0xA1, 0x01, // Collection (Application)
        0x05, 0x01, //   Usage Page (Generic Desktop)
        0x09, 0x01, //   Usage (Pointer)
        0xA1, 0x00, //   Collection (Physical)
        0x15, 0x81, //     Logical Minimum (-127)
        0x25, 0x7F, //     Logical Maximum (127)
        0x75, 0x08, //     Report Size (8)
        0x95, 0x02, //     Report Count (2)
        0xA4, //           Push
        0x09, 0x30, //     Usage (X)
        0x09, 0x31, //     Usage (Y)
        0x81, 0x02, //     Input (Data, Variable, Absolute)
        0x09, 0x39, //     Usage (Hat switch)
        0x15, 0x00, //     Logical Minimum (0)
        0x25, 0x03, //     Logical Maximum (3)
        0x35, 0x00, //     Physical Minimum (0)
        0x46, 0x0E, 0x01, // Physical Maximum (270)
        0x65, 0x14, //     Unit (Degrees)
        0x95, 0x01, //     Report Count (1)
        0x75, 0x04, //     Report Size (4)
        0x81, 0x42, //     Input (Data, Variable, Absolute, Null State)
        0x15, 0x00, //     Logical Minimum (0)
        0x25, 0x01, //     Logical Maximum (1)
        0x95, 0x02, //     Report Count (2)
        0x75, 0x01, //     Report Size (1)
        0x05, 0x09, //     Usage Page (Buttons)
        0x19, 0x01, //     Usage Minimum (Button 1)
        0x29, 0x02, //     Usage Maximum (Button 2)
        0x65, 0x00, //     Unit (None)
        0x81, 0x02, //     Input (Data, Variable, Absolute)
        0xC0, //         End Collection
        0x19, 0x03, //   Usage Minimum (Button 3)
        0x19, 0x04, //   Usage Minimum (Button 4)
        0x81, 0x02, //   Input (Data, Variable, Absolute)
        0xB4, //         Pop
        0x09, 0xBB, //   Usage (Throttle)
        0x95, 0x01, //   Report Count (1)
        0x81, 0x02, //   Input (Data, Variable, Absolute)
        0xC0, //       End Collection
    ]
}

/// HID 1.11 Appendix B.1, the boot keyboard's report descriptor. A host
/// that has put the keyboard in boot protocol never reads it, and this one
/// does not; it is here so that the device has one to declare the length
/// of.
fn boot_keyboard_report_descriptor() -> Vec<u8> {
    vec![
        0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x75, 0x01, 0x95, 0x08, 0x05, 0x07, 0x19, 0xE0, 0x29,
        0xE7, 0x15, 0x00, 0x25, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x08, 0x81, 0x01, 0x95, 0x05,
        0x75, 0x01, 0x05, 0x08, 0x19, 0x01, 0x29, 0x05, 0x91, 0x02, 0x95, 0x01, 0x75, 0x03, 0x91,
        0x01, 0x95, 0x06, 0x75, 0x08, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x05, 0x07, 0x19, 0x00, 0x2A,
        0xFF, 0x00, 0x81, 0x00, 0xC0,
    ]
}

/// A full-speed game controller with the given report descriptor, on
/// interrupt IN endpoint 1 every `interval` frames.
fn hid_device(report_desc: Vec<u8>, max_packet0: u8, interval: u8) -> Dev {
    let config = configuration((0x03, 0, 0), Some(report_desc.len()), 1, 8, interval);
    let mut dev = Dev::new(
        Speed::Full,
        device_descriptor(0, max_packet0, 0x0002),
        config,
    );
    dev.report_desc = report_desc;
    dev.ep = 1;
    dev
}

fn gamepad() -> Dev {
    hid_device(pad_report_descriptor(None), 8, 2)
}

/// A pad with two sticks and two triggers, in the arrangement pads with
/// all six axes are said to use: X and Y, then Z and Rz for the right
/// stick, a hat and twelve buttons, and Rx and Ry for the triggers. Eight
/// bytes:
///
/// ```text
/// byte 0, 1   X, Y            0 to 255
/// byte 2, 3   Z, Rz           0 to 255
/// byte 4      the hat in the low four bits, buttons 1 to 4 above it
/// byte 5      buttons 5 to 12
/// byte 6, 7   Rx, Ry          0 to 255, the triggers
/// ```
///
/// The four stick axes are named one Usage at a time. Their Logical
/// Maximum is written `25 FF`, one byte, which by the letter of HID 1.11
/// §6.2.2.7 is -1 and is what a descriptor that means 255 often says.
fn two_stick_report_descriptor() -> Vec<u8> {
    vec![
        0x05, 0x01, // Usage Page (Generic Desktop)
        0x09, 0x05, // Usage (Game Pad)
        0xA1, 0x01, // Collection (Application)
        0x15, 0x00, //   Logical Minimum (0)
        0x25, 0xFF, //   Logical Maximum (255, written in one byte)
        0x75, 0x08, //   Report Size (8)
        0x95, 0x04, //   Report Count (4)
        0x09, 0x30, //   Usage (X)
        0x09, 0x31, //   Usage (Y)
        0x09, 0x32, //   Usage (Z)
        0x09, 0x35, //   Usage (Rz)
        0x81, 0x02, //   Input (Data, Variable, Absolute)
        0x09, 0x39, //   Usage (Hat Switch)
        0x15, 0x00, //   Logical Minimum (0)
        0x25, 0x07, //   Logical Maximum (7)
        0x75, 0x04, //   Report Size (4)
        0x95, 0x01, //   Report Count (1)
        0x81, 0x42, //   Input (Data, Variable, Absolute, Null State)
        0x05, 0x09, //   Usage Page (Button)
        0x19, 0x01, //   Usage Minimum (Button 1)
        0x29, 0x0C, //   Usage Maximum (Button 12)
        0x25, 0x01, //   Logical Maximum (1)
        0x75, 0x01, //   Report Size (1)
        0x95, 0x0C, //   Report Count (12)
        0x81, 0x02, //   Input (Data, Variable, Absolute)
        0x05, 0x01, //   Usage Page (Generic Desktop)
        0x09, 0x33, //   Usage (Rx)
        0x09, 0x34, //   Usage (Ry)
        0x26, 0xFF, 0x00, // Logical Maximum (255)
        0x75, 0x08, //   Report Size (8)
        0x95, 0x02, //   Report Count (2)
        0x81, 0x02, //   Input (Data, Variable, Absolute)
        0xC0, //       End Collection
    ]
}

/// A pad whose descriptor uses the forms the first version of the reader
/// left out, all of them by **usage range**: sticks in sixteen-bit fields,
/// one pair with a range that does not fill the field and one pair signed,
/// a second stick on Rx and Ry with no Z or Rz anywhere, and a D-pad on
/// the four D-pad usages. Ten bytes, so it needs `REPORT_BYTES = 16`:
///
/// ```text
/// byte 0, 1   X    0 to 1023, in sixteen bits
/// byte 2, 3   Y    the same
/// byte 4, 5   Rx   -32768 to 32767
/// byte 6, 7   Ry   the same
/// byte 8      D-pad up, down, right, left in bits 0 to 3; four of padding
/// byte 9      buttons 1 to 8
/// ```
fn ranged_report_descriptor() -> Vec<u8> {
    vec![
        0x05, 0x01, // Usage Page (Generic Desktop)
        0x09, 0x05, // Usage (Game Pad)
        0xA1, 0x01, // Collection (Application)
        0x15, 0x00, //   Logical Minimum (0)
        0x26, 0xFF, 0x03, // Logical Maximum (1023)
        0x75, 0x10, //   Report Size (16)
        0x95, 0x02, //   Report Count (2)
        0x19, 0x30, //   Usage Minimum (X)
        0x29, 0x31, //   Usage Maximum (Y)
        0x81, 0x02, //   Input (Data, Variable, Absolute)
        0x16, 0x00, 0x80, // Logical Minimum (-32768)
        0x26, 0xFF, 0x7F, // Logical Maximum (32767)
        0x19, 0x33, //   Usage Minimum (Rx)
        0x29, 0x34, //   Usage Maximum (Ry)
        0x81, 0x02, //   Input (Data, Variable, Absolute)
        0x15, 0x00, //   Logical Minimum (0)
        0x25, 0x01, //   Logical Maximum (1)
        0x75, 0x01, //   Report Size (1)
        0x95, 0x04, //   Report Count (4)
        0x19, 0x90, //   Usage Minimum (D-pad Up)
        0x29, 0x93, //   Usage Maximum (D-pad Left)
        0x81, 0x02, //   Input (Data, Variable, Absolute)
        0x81, 0x03, //   Input (Constant): four bits of padding
        0x05, 0x09, //   Usage Page (Button)
        0x19, 0x01, //   Usage Minimum (Button 1)
        0x29, 0x08, //   Usage Maximum (Button 8)
        0x95, 0x08, //   Report Count (8)
        0x81, 0x02, //   Input (Data, Variable, Absolute)
        0xC0, //       End Collection
    ]
}

/// A low-speed keyboard of the boot subclass: interface class 3, subclass
/// 1, protocol 1 (HID 1.11 §4.2, §4.3), endpoint 0 of eight bytes, which is
/// all a low-speed device may have (USB 2.0 §5.5.3).
fn keyboard() -> Dev {
    let report_desc = boot_keyboard_report_descriptor();
    let config = configuration((0x03, 1, 1), Some(report_desc.len()), 1, 8, 10);
    let mut dev = Dev::new(Speed::Low, device_descriptor(0, 8, 0x0003), config);
    dev.report_desc = report_desc;
    dev.ep = 1;
    dev.boot = true;
    dev
}

/// What an Xbox-style controller looks like to a host that has not been
/// told about it: one interface of class `FFh`, subclass `5Dh`, protocol
/// `01h`, with an interrupt IN endpoint and no HID descriptor. Those three
/// numbers are the ones commonly reported for such pads; nothing here
/// depends on them beyond the class not being 3.
fn xinput_pad() -> Dev {
    let config = configuration((0xFF, 0x5D, 0x01), None, 1, 32, 4);
    let mut dev = Dev::new(Speed::Full, device_descriptor(0xFF, 8, 0x0004), config);
    dev.ep = 1;
    dev
}

/// A full-speed hub of `ports` ports: device class 9, one interface of
/// class 9 and the interrupt IN endpoint a hub must have (USB 2.0 §11.23.1).
fn hub(ports: usize) -> Dev {
    let config = configuration((0x09, 0, 0), None, 1, 1, 255);
    let mut dev = Dev::new(Speed::Full, device_descriptor(0x09, 64, 0x0005), config);
    dev.ports = (0..ports)
        .map(|_| HubPort {
            dev: None,
            power: false,
            enabled: false,
            reset_left: 0,
            c_reset: false,
        })
        .collect();
    dev
}

// ---------------------------------------------------------------------------
// A transceiver, at the ULPI bus
// ---------------------------------------------------------------------------

/// What the Link drives in a cycle.
struct LinkOut {
    data: u8,
    stp: bool,
}

#[derive(Debug)]
enum PhyState {
    Idle,
    /// The cycle after `dir` fell, in which the bus is nobody's.
    Turn,
    /// The transceiver resetting itself, `dir` high (ULPI 1.1 §3.5).
    Resetting(u32),
    WriteCommand(u8),
    WriteData(u8),
    WriteStop(u8, u8),
    ReadCommand(u8),
    ReadTurn(u8),
    ReadData,
    TransmitCommand,
    Transmit,
    /// A receive command on its own: the turnaround, then the byte.
    Command(u8),
    CommandOut,
    /// A packet from the device, a byte every eight bit times.
    Receive {
        bytes: Vec<u8>,
        next: usize,
        gap: u64,
        tail: u64,
        speed: Speed,
        wants_handshake: bool,
    },
    ReceiveEnd,
}

/// A host packet on its way down the wire.
struct Flight {
    bytes: Vec<u8>,
    speed: Speed,
    /// Sent with a preamble in front of it.
    pre: bool,
    lands: u64,
    said_se0: bool,
}

struct Phy {
    // What the transceiver drives in the cycle to come.
    dir: bool,
    nxt: bool,
    data: u8,

    state: PhyState,
    regs: [u8; 64],
    now: u64,
    root: Option<Dev>,
    /// The LineState the Link was last told.
    line_told: u8,
    commands: VecDeque<u8>,
    se0_run: u64,
    tx: Vec<u8>,
    flight: Option<Flight>,
    reply: Option<(Vec<u8>, u64, Speed)>,
    /// When the receive command that ended a data packet was on the bus,
    /// and the speed it was at: the host owes a handshake.
    owed: Option<(u64, Speed)>,
    /// Refuse the next frame token: take the bus as its transmit command
    /// appears (ULPI 1.1 §3.8.4.1).
    steal_sof: bool,

    packets: Vec<(Speed, Vec<u8>)>,
    writes: Vec<(u8, u8)>,
    keep_alives: u64,
    /// Packets sent with a preamble in front of them.
    preambles: u64,
    handshake_delays: Vec<u64>,
    problems: Vec<String>,
}

const REG_FUNC_CTRL: u8 = 0x04;
const REG_DEBUG: u8 = 0x15;

impl Phy {
    fn new() -> Phy {
        let mut regs = [0u8; 64];
        // Vendor and product ID as DS00001792E §7.1.1.1 to §7.1.1.4 give
        // them, and the two reset values a host cares about.
        regs[0] = 0x24;
        regs[1] = 0x04;
        regs[2] = 0x07;
        regs[3] = 0x00;
        regs[usize::from(REG_FUNC_CTRL)] = 0x41;
        regs[0x0A] = 0x06;
        Phy {
            dir: false,
            nxt: false,
            data: 0,
            state: PhyState::Idle,
            regs,
            now: 0,
            root: None,
            line_told: 0,
            commands: VecDeque::new(),
            se0_run: 0,
            tx: Vec::new(),
            flight: None,
            reply: None,
            owed: None,
            steal_sof: false,
            packets: Vec::new(),
            writes: Vec::new(),
            keep_alives: 0,
            preambles: 0,
            handshake_delays: Vec::new(),
            problems: Vec::new(),
        }
    }

    fn func_ctrl(&self) -> u8 {
        self.regs[usize::from(REG_FUNC_CTRL)]
    }

    /// `XcvrSelect = 00b` and `TermSelect = 0b`: both 45 Ohm terminations
    /// to ground, which is SE0 whatever is pulling up (ULPI 1.1 §3.8.5.1).
    fn drives_se0(&self) -> bool {
        self.func_ctrl() & 0x07 == 0x00
    }

    /// The speed a packet sent now goes out at, and whether a preamble
    /// goes in front of it, by `XcvrSelect` (DS00001792E §7.1.1.5): `11b`
    /// is "FS preamble automatically pre-pended" to a low-speed packet.
    fn tx_speed(&self) -> Option<(Speed, bool)> {
        match self.func_ctrl() & 0x03 {
            0b01 => Some((Speed::Full, false)),
            0b10 => Some((Speed::Low, false)),
            0b11 => Some((Speed::Low, true)),
            _ => None,
        }
    }

    /// Whether the transceiver can hear a packet at `speed` as it is set:
    /// its own speed, and in preamble mode "the PHY can also receive low
    /// speed packets from the full speed bus" (ULPI 1.1 §3.8.5.2).
    fn hears(&self, speed: Speed) -> bool {
        match self.func_ctrl() & 0x03 {
            0b01 => speed == Speed::Full,
            0b10 => speed == Speed::Low,
            0b11 => true,
            _ => false,
        }
    }

    /// The pair with nobody transmitting.
    fn line(&self) -> u8 {
        if self.drives_se0() {
            0
        } else {
            self.root.as_ref().map_or(0, |d| d.speed.idle())
        }
    }

    /// A receive command: LineState, VBUS above its valid threshold, and
    /// RxActive (ULPI 1.1 Table 7).
    fn rx_cmd(line: u8, active: bool) -> u8 {
        (u8::from(active) << 4) | 0x0C | line
    }

    fn step(&mut self, link: &LinkOut) {
        self.now += 1;
        if let Some(root) = &mut self.root {
            root.tick();
        }

        // A bus reset is SE0 that lasts (USB 2.0 §7.1.7.5): a hundred
        // clocks of it here, where a device wants 2.5 us at least.
        if self.drives_se0() {
            self.se0_run += 1;
            if self.se0_run == 100
                && let Some(root) = &mut self.root
            {
                root.bus_reset();
            }
        } else {
            self.se0_run = 0;
        }

        // The host's packet reaching the far end of the wire: the end of
        // packet is reported as it happens (DS00001792E §6.2.4), and then
        // whatever is there answers.
        if let Some(flight) = &mut self.flight {
            let cpb = flight.speed.clocks_per_bit();
            if !flight.said_se0 && self.now + 2 * cpb >= flight.lands {
                flight.said_se0 = true;
                self.commands.push_back(Phy::rx_cmd(0, false));
            }
            if self.now >= flight.lands {
                let flight = self.flight.take().expect("it is there");
                let line = self.line();
                self.commands.push_back(Phy::rx_cmd(line, false));
                self.line_told = line;
                if let Some(root) = &mut self.root
                    && let Some(reply) = root.packet(&flight.bytes, flight.speed, flight.pre)
                {
                    // A device answers two to six and a half bit times
                    // after the packet (USB 2.0 §7.1.18): three here.
                    let speed = flight.speed;
                    self.reply = Some((reply, self.now + 3 * speed.clocks_per_bit(), speed));
                }
            }
        }

        // The pair changing with nobody transmitting: an attach, a detach,
        // the terminations going on or off.
        if self.flight.is_none() && !matches!(self.state, PhyState::Receive { .. }) {
            let line = self.line();
            if line != self.line_told {
                self.line_told = line;
                self.commands.push_back(Phy::rx_cmd(line, false));
            }
        }

        match std::mem::replace(&mut self.state, PhyState::Idle) {
            PhyState::Idle => self.idle(link),
            PhyState::Turn => {}
            PhyState::Resetting(left) => {
                if left == 0 {
                    self.dir = false;
                    self.state = PhyState::Turn;
                    // "the PHY must immediately re-assert dir and send an
                    // RX CMD update to the Link" (ULPI 1.1 §3.5).
                    let line = self.line();
                    self.line_told = line;
                    self.commands.push_front(Phy::rx_cmd(line, false));
                } else {
                    self.state = PhyState::Resetting(left - 1);
                }
            }
            PhyState::WriteCommand(addr) => {
                self.state = PhyState::WriteData(addr);
            }
            PhyState::WriteData(addr) => {
                self.nxt = false;
                self.state = PhyState::WriteStop(addr, link.data);
            }
            PhyState::WriteStop(addr, value) => {
                if !link.stp {
                    self.problems
                        .push(format!("a write of {addr:#04x} was not ended with stp"));
                }
                self.writes.push((addr, value));
                if addr == REG_FUNC_CTRL && value & 0x20 != 0 {
                    self.regs[usize::from(addr)] = value & !0x20;
                    self.dir = true;
                    self.state = PhyState::Resetting(10);
                } else {
                    self.regs[usize::from(addr)] = value;
                }
            }
            PhyState::ReadCommand(addr) => {
                self.nxt = false;
                self.dir = true;
                self.data = 0;
                self.state = PhyState::ReadTurn(addr);
            }
            PhyState::ReadTurn(addr) => {
                self.data = if addr == REG_DEBUG {
                    self.line()
                } else {
                    self.regs[usize::from(addr)]
                };
                self.state = PhyState::ReadData;
            }
            PhyState::ReadData | PhyState::CommandOut | PhyState::ReceiveEnd => {
                self.dir = false;
                self.nxt = false;
                self.data = 0;
                self.state = PhyState::Turn;
            }
            PhyState::TransmitCommand => {
                self.state = PhyState::Transmit;
            }
            PhyState::Transmit => {
                if link.stp {
                    self.nxt = false;
                    self.transmitted();
                } else {
                    self.tx.push(link.data);
                    self.state = PhyState::Transmit;
                }
            }
            PhyState::Command(command) => {
                self.data = command;
                self.state = PhyState::CommandOut;
            }
            PhyState::Receive {
                bytes,
                next,
                gap,
                tail,
                speed,
                wants_handshake,
            } => {
                let cpb = speed.clocks_per_bit();
                let busy = if speed == Speed::Full { 0b10 } else { 0b01 };
                if self.root.is_none() {
                    // Unplugged with the packet half sent: the pair falls
                    // to SE0 and the receive is over.
                    self.nxt = false;
                    self.data = Phy::rx_cmd(0, false);
                    self.line_told = 0;
                    self.state = PhyState::ReceiveEnd;
                } else if gap > 0 {
                    self.nxt = false;
                    self.data = Phy::rx_cmd(busy, true);
                    self.state = PhyState::Receive {
                        bytes,
                        next,
                        gap: gap - 1,
                        tail,
                        speed,
                        wants_handshake,
                    };
                } else if next < bytes.len() {
                    self.nxt = true;
                    self.data = bytes[next];
                    self.state = PhyState::Receive {
                        bytes,
                        next: next + 1,
                        gap: 8 * cpb - 1,
                        tail,
                        speed,
                        wants_handshake,
                    };
                } else if tail > 0 {
                    // The end of packet: two bit times of SE0, with
                    // RxActive still up until the pair is idle again
                    // (DS00001792E §6.2.5).
                    self.nxt = false;
                    self.data = Phy::rx_cmd(0, true);
                    self.state = PhyState::Receive {
                        bytes,
                        next,
                        gap,
                        tail: tail - 1,
                        speed,
                        wants_handshake,
                    };
                } else {
                    let line = self.line();
                    self.nxt = false;
                    self.data = Phy::rx_cmd(line, false);
                    self.line_told = line;
                    if wants_handshake {
                        self.owed = Some((self.now + 1, speed));
                    }
                    self.state = PhyState::ReceiveEnd;
                }
            }
        }
    }

    fn idle(&mut self, link: &LinkOut) {
        let command = link.data;
        if command != 0 {
            match command >> 6 {
                0b10 => {
                    self.nxt = true;
                    self.state = PhyState::WriteCommand(command & 0x3F);
                }
                0b11 => {
                    self.nxt = true;
                    self.state = PhyState::ReadCommand(command & 0x3F);
                }
                0b01 => self.transmit_command(command),
                _ => self
                    .problems
                    .push(format!("{command:#04x} on an idle bus is no command")),
            }
        } else if self.reply.as_ref().is_some_and(|r| self.now >= r.1) {
            let (bytes, _, speed) = self.reply.take().expect("it is there");
            let pid = bytes[0] & 0xF;
            if !self.hears(speed) {
                self.problems.push(format!(
                    "an answer at {speed:?} speed arrived with Function Control at {:#04x}",
                    self.func_ctrl()
                ));
            }
            // A data packet whose CRC16 is good is owed a handshake; one
            // that was broken on purpose is owed silence.
            let good = bytes.len() >= 3 && {
                let payload = &bytes[1..bytes.len() - 2];
                let crc =
                    u16::from(bytes[bytes.len() - 2]) | (u16::from(bytes[bytes.len() - 1]) << 8);
                crc == crc16(payload)
            };
            self.dir = true;
            self.nxt = true;
            self.data = 0;
            self.state = PhyState::Receive {
                bytes,
                next: 0,
                gap: 8 * speed.clocks_per_bit() - 1,
                tail: 2 * speed.clocks_per_bit(),
                speed,
                wants_handshake: (pid == PID_DATA0 || pid == PID_DATA1) && good,
            };
        } else if let Some(command) = self.commands.pop_front() {
            self.dir = true;
            self.nxt = false;
            self.data = 0;
            self.state = PhyState::Command(command);
        }
    }

    fn transmit_command(&mut self, command: u8) {
        let pid = command & 0xF;
        if self.steal_sof && pid == PID_SOF {
            // The transceiver takes the bus as the command appears, which
            // it may do at any time and for no stated reason.
            self.steal_sof = false;
            self.dir = true;
            self.nxt = false;
            self.data = 0;
            self.state = PhyState::Command(Phy::rx_cmd(self.line(), false));
            return;
        }
        if self.flight.is_some() {
            self.problems.push(format!(
                "a transmit command at clock {} with the last packet still on the wire",
                self.now
            ));
        }
        if self.reply.is_some() {
            self.problems.push(format!(
                "a transmit command at clock {} while a device was about to answer",
                self.now
            ));
        }
        if let Some((since, speed)) = self.owed.take() {
            // ULPI 1.1 Table 10, receive to transmit.
            let delay = self.now - since;
            let window = match speed {
                Speed::Full => 7..=18,
                Speed::Low => 77..=247,
            };
            self.handshake_delays.push(delay);
            if pid != PID_ACK {
                self.problems
                    .push("a data packet was answered with something other than ACK".into());
            } else if !window.contains(&delay) {
                self.problems.push(format!(
                    "a handshake {delay} clocks after the packet, outside {window:?}"
                ));
            }
        }
        self.tx = vec![pid_byte(pid)];
        self.nxt = true;
        self.state = PhyState::TransmitCommand;
    }

    /// The Link is told about its own packet on the pair, **whether or not
    /// anything is attached**: "after STP is asserted each FS/LS bit
    /// transition will generate a RXCMD" (DS00001792E §6.2.4). One command
    /// stands for all of them here — the pair at this speed's J, which is
    /// what the end of every packet leaves it at for a bit time — and what
    /// matters about it is that it is not SE0: a host that waited for a
    /// frame's worth of SE0 before calling a port empty would wait for
    /// ever, because its own frames keep interrupting the wait.
    fn told_of_own_packet(&mut self, speed: Speed) {
        self.line_told = speed.idle();
        self.commands.push_back(Phy::rx_cmd(speed.idle(), false));
    }

    /// The Link ended its packet with `stp`.
    fn transmitted(&mut self) {
        let bytes = std::mem::take(&mut self.tx);
        let Some((speed, pre)) = self.tx_speed() else {
            self.problems.push(format!(
                "a packet sent with Function Control at {:#04x}",
                self.func_ctrl()
            ));
            return;
        };
        let sof = bytes[0] == pid_byte(PID_SOF);
        let cpb = speed.clocks_per_bit();
        if pre && sof {
            // A frame is the hub's, at full speed. With a preamble in
            // front of it the hub would open its low-speed ports for a
            // token no low-speed device may be sent.
            self.problems
                .push("a SOF sent with the transceiver in preamble mode".into());
            return;
        }
        if speed == Speed::Low && sof {
            // "the USB3320 will send out two Low speed bit times of SE0
            // when a SOF PID is received" (DS00001792E §6.2.4.2).
            if bytes.len() != 1 {
                self.problems
                    .push("a whole SOF token sent to a low-speed device".into());
            }
            self.keep_alives += 1;
            self.packets.push((speed, bytes));
            self.told_of_own_packet(speed);
            self.flight = Some(Flight {
                bytes: Vec::new(),
                speed,
                pre: false,
                lands: self.now + 3 * cpb,
                said_se0: false,
            });
            return;
        }
        if sof && bytes.len() != 3 {
            self.problems
                .push("a SOF PID with no frame number at full speed".into());
        }
        // SYNC, the bytes, and the three bit times of an end of packet;
        // and before all of it, for a preamble, a full-speed SYNC and PRE
        // PID and the four full-speed bit times ULPI 1.1 §3.8.5.2 has the
        // transceiver leave after them, with as much again for margin.
        let bits = 8 + 8 * bytes.len() as u64 + 3;
        let header = if pre {
            self.preambles += 1;
            24 * Speed::Full.clocks_per_bit()
        } else {
            0
        };
        self.packets.push((speed, bytes.clone()));
        self.told_of_own_packet(speed);
        self.flight = Some(Flight {
            bytes,
            speed,
            pre,
            lands: self.now + header + bits * cpb,
            said_se0: false,
        });
    }
}

// ---------------------------------------------------------------------------
// The block and the transceiver, clocked together
// ---------------------------------------------------------------------------

const HALF: u64 = 500;

/// `usb_host_enum`'s stages that a test names.
const E_IDLE: u64 = 1;
const E_UP: u64 = 17;

/// The twelve named buttons, as bits of what `Rig::pad` returns.
const UP: u16 = 1 << 0;
const DOWN: u16 = 1 << 1;
const LEFT: u16 = 1 << 2;
const RIGHT: u16 = 1 << 3;
const A: u16 = 1 << 4;
const B: u16 = 1 << 5;
const X: u16 = 1 << 6;
const Y: u16 = 1 << 7;
const L: u16 = 1 << 8;
const R: u16 = 1 << 9;
const START: u16 = 1 << 10;
const SELECT: u16 = 1 << 11;

const PAD_WIRES: [&str; 12] = [
    "btn_up",
    "btn_down",
    "btn_left",
    "btn_right",
    "btn_a",
    "btn_b",
    "btn_x",
    "btn_y",
    "btn_l",
    "btn_r",
    "btn_start",
    "btn_select",
];

struct Rig<'d> {
    sim: Simulator<'d>,
    clk: NetHandle,
    dir: NetHandle,
    nxt: NetHandle,
    data_in: NetHandle,
    data_out: NetHandle,
    data_oe: NetHandle,
    stp: NetHandle,
    strobe: NetHandle,
    report: NetHandle,
    sof: NetHandle,
    pad: Vec<NetHandle>,
    phy: Phy,
    /// Every report the block said it had, in order: its low eight bytes.
    reports: Vec<u64>,
    frames: u64,
}

fn bit(value: bool) -> Logic {
    Logic::from_bool(value)
}

impl<'d> Rig<'d> {
    /// The block out of reset with its transceiver configured and nothing
    /// in the socket, enabled.
    fn new(design: &'d Design) -> Rig<'d> {
        let sim = Simulator::new(design, SimOptions::default())
            .unwrap_or_else(|d| panic!("usb_hid_host cannot be simulated: {} problem(s)", d.len()));
        let pin = |name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path)
                .unwrap_or_else(|| panic!("no net `{path}` in the simulation"))
        };
        let rst_n = pin("rst_n");
        let en = pin("en");
        let mut rig = Rig {
            clk: pin("clk60"),
            dir: pin("ulpi_dir"),
            nxt: pin("ulpi_nxt"),
            data_in: pin("ulpi_data_i"),
            data_out: pin("ulpi_data_o"),
            data_oe: pin("ulpi_data_oe"),
            stp: pin("ulpi_stp"),
            strobe: pin("report_strobe"),
            report: pin("report"),
            sof: pin("u_port.sof_sent"),
            pad: PAD_WIRES.iter().map(|name| pin(name)).collect(),
            phy: Phy::new(),
            reports: Vec::new(),
            frames: 0,
            sim,
        };
        rig.sim.set(rig.clk, bit(false));
        rig.sim.set(rig.dir, bit(false));
        rig.sim.set(rig.nxt, bit(false));
        rig.sim.set(rig.data_in, Logic::from_u64(0, 8));
        rig.sim.set(en, bit(true));
        rig.sim.set(rst_n, bit(false));
        rig.sim.run_for(HALF);
        for _ in 0..2 {
            rig.sim.run_for(HALF);
            rig.sim.set(rig.clk, bit(true));
            rig.sim.run_for(HALF);
            rig.sim.set(rig.clk, bit(false));
        }
        rig.sim.set(rst_n, bit(true));
        assert!(
            rig.until(8000, |r| r.flag("phy_ready")),
            "the transceiver was never configured; it was written {:02x?}",
            rig.phy.writes
        );
        rig
    }

    fn value(&self, name: &str) -> u64 {
        let path = format!("{}.{name}", self.sim.top_name());
        let net = self
            .sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net `{path}` in the simulation"));
        self.sim
            .get(net)
            .to_u64()
            .unwrap_or_else(|| panic!("`{path}` holds x or z"))
    }

    fn flag(&self, name: &str) -> bool {
        self.value(name) != 0
    }

    /// One of the four stick outputs, as the signed number it is.
    fn stick(&self, name: &str) -> i64 {
        i64::from(i8::from_le_bytes([(self.value(name) & 0xFF) as u8]))
    }

    fn get(&self, net: NetHandle) -> u64 {
        self.sim
            .get(net)
            .to_u64()
            .unwrap_or_else(|| panic!("`{}` holds x or z", self.sim.net_name(net)))
    }

    /// The twelve named buttons, `UP` in bit 0.
    fn pad(&self) -> u16 {
        self.pad.iter().enumerate().fold(0, |all, (i, net)| {
            all | (u16::from(self.get(*net) != 0) << i)
        })
    }

    fn cycle(&mut self) {
        self.sim.set(self.dir, bit(self.phy.dir));
        self.sim.set(self.nxt, bit(self.phy.nxt));
        self.sim
            .set(self.data_in, Logic::from_u64(u64::from(self.phy.data), 8));
        self.sim.run_for(HALF);
        let oe = self.get(self.data_oe) != 0;
        let link = LinkOut {
            // Only while the Link drives: what the lines carry otherwise is
            // not a value it claims.
            data: if oe {
                (self.get(self.data_out) & 0xFF) as u8
            } else {
                0
            },
            stp: self.get(self.stp) != 0,
        };
        if oe == self.phy.dir {
            self.phy.problems.push(format!(
                "at clock {} the Link's output enable was {oe} with dir {}",
                self.phy.now, self.phy.dir
            ));
        }
        if self.get(self.strobe) != 0 {
            // The low eight bytes, which is all of it at the default
            // `REPORT_BYTES` and enough to count by otherwise.
            let report = self.sim.get(self.report);
            assert!(report.is_fully_known(), "`report` holds x or z");
            self.reports.push(report.value_words()[0]);
        }
        if self.get(self.sof) != 0 {
            self.frames += 1;
        }
        self.sim.set(self.clk, bit(true));
        self.sim.run_for(HALF);
        self.sim.set(self.clk, bit(false));
        self.phy.step(&link);
    }

    fn run(&mut self, cycles: u64) {
        for _ in 0..cycles {
            self.cycle();
        }
    }

    /// Cycles until `done` says so, or `limit` of them. Whether it did.
    fn until(&mut self, limit: u64, done: impl Fn(&Rig<'d>) -> bool) -> bool {
        for _ in 0..limit {
            if done(self) {
                return true;
            }
            self.cycle();
        }
        done(self)
    }

    fn plug(&mut self, dev: Dev) {
        self.phy.root = Some(dev);
    }

    fn unplug(&mut self) -> Dev {
        self.phy.flight = None;
        self.phy.reply = None;
        self.phy.owed = None;
        self.phy.root.take().expect("something was plugged in")
    }

    fn dev(&mut self) -> &mut Dev {
        self.phy.root.as_mut().expect("something is plugged in")
    }

    /// Where everything is, for a failure to print.
    fn state(&self) -> String {
        format!(
            "stage {} connected {} keyboard {} mapped {} unsupported {} \
             failed {} fail_stage {} fail_status {} low_speed {} hub {} \
             class state {} at clock {}",
            self.value("stage"),
            self.value("connected"),
            self.value("keyboard"),
            self.value("mapped"),
            self.value("unsupported"),
            self.value("failed"),
            self.value("fail_stage"),
            self.value("fail_status"),
            self.value("low_speed"),
            self.value("hub"),
            self.value("u_class.s"),
            self.phy.now,
        )
    }

    /// Runs until the block says a HID device is being polled.
    fn connect(&mut self, limit: u64) {
        assert!(
            self.until(limit, |r| r.flag("connected")),
            "never connected: {}\nthe host sent {:02x?}",
            self.state(),
            self.phy.packets
        );
    }

    /// Gives the device a report and runs until the block has delivered
    /// one more than it had.
    fn send(&mut self, report: &[u8], limit: u64) {
        let had = self.reports.len();
        self.dev().set_report(report);
        assert!(
            self.until(limit, |r| r.reports.len() > had),
            "the report {report:02x?} never arrived: {}",
            self.state()
        );
        // The walk that turns a report into wires is a cycle a bit.
        self.run(200);
    }

    /// Everything the transceiver and the devices complained about.
    fn complaints(&self) -> Vec<String> {
        let mut out = self.phy.problems.clone();
        if let Some(root) = &self.phy.root {
            out.extend(root.complaints());
        }
        out
    }

    fn assert_clean(&self) {
        let complaints = self.complaints();
        assert!(
            complaints.is_empty(),
            "the bus was misused:\n  {}",
            complaints.join("\n  ")
        );
    }

    /// The host's packets with the frames taken out.
    fn traffic(&self) -> Vec<Vec<u8>> {
        self.phy
            .packets
            .iter()
            .filter(|(_, p)| p[0] != pid_byte(PID_SOF))
            .map(|(_, p)| p.clone())
            .collect()
    }

    /// How many tokens of `pid` the host has sent to `addr`, `endp`.
    fn tokens(&self, pid: u8, addr: u8, endp: u8) -> usize {
        let want = token(pid, addr, endp);
        self.phy.packets.iter().filter(|(_, p)| *p == want).count()
    }
}

/// The pad's report: X, Y, twelve buttons from bit 0, and the hat.
fn pad_report(x: u8, y: u8, buttons: u16, hat: u8) -> Vec<u8> {
    vec![x, y, buttons as u8, (buttons >> 8) as u8 & 0x0F, hat & 0x0F]
}

/// The hat's "nothing pressed": any value outside 0 to 7 (HID 1.11 §5.10).
const HAT_NONE: u8 = 0x0F;

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

/// A full-speed pad plugged straight in: found, asked what it is, polled,
/// and every button on its own wire.
#[test]
fn a_gamepad_is_found_and_its_buttons_arrive_on_the_wires() {
    let design = design(FRAME_FS, &[]);
    let mut rig = Rig::new(&design);
    assert!(!rig.flag("connected"));
    assert_eq!(rig.pad(), 0);

    rig.plug(gamepad());
    rig.connect(400_000);
    assert!(rig.flag("attached"));
    assert!(!rig.flag("low_speed"));
    assert!(!rig.flag("hub"));
    assert!(!rig.flag("keyboard"));
    assert!(rig.flag("mapped"), "the report descriptor gave no map");
    assert!(!rig.flag("unsupported"));
    assert_eq!(rig.value("stage"), E_UP);

    // What the device was asked, in the device's own words.
    let dev = rig.dev();
    assert_eq!(dev.addr, 1, "the address the host gave");
    assert!(dev.configured);
    assert_eq!(dev.resets, 1, "one bus reset");
    assert_eq!(dev.set_idles, 1, "SET_IDLE, once");
    assert!(dev.protocols.is_empty(), "SET_PROTOCOL is a boot device's");
    assert_eq!(dev.rdesc_reads, 1, "the report descriptor, once");

    // And the request for the report descriptor byte for byte: `81 06 00
    // 22`, interface 0, and the length the HID descriptor declared (HID
    // 1.11 §7.1.1).
    let length = pad_report_descriptor(None).len() as u8;
    let want = data_packet(
        PID_DATA0,
        &[0x81, 0x06, 0x00, 0x22, 0x00, 0x00, length, 0x00],
    );
    assert!(
        rig.traffic().contains(&want),
        "no GET_DESCRIPTOR(report) of {length} bytes among {:02x?}",
        rig.traffic()
    );
    // SET_IDLE: `21 0A`, duration 0 and report 0, interface 0 (§7.2.4).
    let want = data_packet(PID_DATA0, &[0x21, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    assert!(rig.traffic().contains(&want), "no SET_IDLE(0)");

    // Nothing is pressed and nothing has been reported: the device NAKs.
    rig.run(20_000);
    assert_eq!(rig.pad(), 0);
    assert!(rig.reports.is_empty());

    // One IN to endpoint 1 every two frames, which is the device's
    // bInterval. Counted over forty frames, with one either way for where
    // in a period the count started.
    let (polls, frames) = (rig.tokens(PID_IN, 1, 1), rig.frames);
    rig.run(40 * 4000);
    let polled = rig.tokens(PID_IN, 1, 1) - polls;
    assert!(
        (39..=41).contains(&(rig.frames - frames)),
        "{} frames in forty times FRAME_CYCLES",
        rig.frames - frames
    );
    assert!(
        (19..=21).contains(&polled),
        "{polled} polls in forty frames with bInterval 2"
    );

    // Each button by itself: HID button n is bit n-1 of the report's
    // twelve, and the default `MAP_*` names eight of them.
    let centre = |buttons: u16| pad_report(0x80, 0x80, buttons, HAT_NONE);
    for (button, wire) in [
        (0, X),
        (1, A),
        (2, B),
        (3, Y),
        (4, L),
        (5, R),
        (8, SELECT),
        (9, START),
    ] {
        rig.send(&centre(1 << button), 60_000);
        assert_eq!(rig.pad(), wire, "HID button {} alone", button + 1);
        assert_eq!(rig.value("btn"), 1 << button);
    }
    // The four with no name are on `btn` and nowhere else.
    for button in [6, 7, 10, 11] {
        rig.send(&centre(1 << button), 60_000);
        assert_eq!(rig.pad(), 0, "HID button {} has no name", button + 1);
        assert_eq!(rig.value("btn"), 1 << button);
    }

    // The hat, all eight ways and none.
    for (hat, want) in [
        (0, UP),
        (1, UP | RIGHT),
        (2, RIGHT),
        (3, RIGHT | DOWN),
        (4, DOWN),
        (5, DOWN | LEFT),
        (6, LEFT),
        (7, LEFT | UP),
        (8, 0),
        (HAT_NONE, 0),
    ] {
        rig.send(&pad_report(0x80, 0x80, 0, hat), 60_000);
        assert_eq!(rig.pad(), want, "hat {hat}");
    }

    // The axes: a direction in the outer quarter and nothing inside it.
    for (x, y, want) in [
        (0x00, 0x80, LEFT),
        (0xFF, 0x80, RIGHT),
        (0x80, 0x00, UP),
        (0x80, 0xFF, DOWN),
        (0x3F, 0xC0, LEFT | DOWN),
        (0x40, 0xBF, 0),
        (0x7F, 0x7F, 0),
    ] {
        rig.send(&pad_report(x, y, 0, HAT_NONE), 60_000);
        assert_eq!(rig.pad(), want, "X {x:#04x} Y {y:#04x}");
    }

    // Several at once, and the raw report beside them.
    rig.send(&pad_report(0x80, 0x80, 0b0010_0000_0010, 6), 60_000);
    assert_eq!(rig.pad(), A | START | LEFT);
    assert_eq!(
        rig.value("report"),
        0x0000_0006_0202_8080,
        "the report as it was sent, byte 0 in the low eight bits"
    );
    assert_eq!(rig.value("report_len"), 5);

    // Held is held: with no new report nothing changes, for many polls.
    let delivered = rig.reports.len();
    rig.run(60_000);
    assert_eq!(rig.pad(), A | START | LEFT);
    assert_eq!(rig.reports.len(), delivered, "a NAK is not a report");

    // And released.
    rig.send(&centre(0), 60_000);
    assert_eq!(rig.pad(), 0);

    // Every data packet from the device was acknowledged inside the window
    // ULPI gives a Link, which `assert_clean` holds; say that it was
    // actually exercised.
    assert!(rig.phy.handshake_delays.len() > 30);
    assert_eq!(rig.phy.keep_alives, 0, "a keep-alive at full speed");
    assert!(rig.phy.writes.contains(&(REG_FUNC_CTRL, 0x45)));
    assert!(!rig.phy.writes.contains(&(REG_FUNC_CTRL, 0x46)));
    rig.assert_clean();
}

/// HID 1.11 Appendix D.1: the specification's own joystick, and the table
/// it prints of where everything is.
///
/// ```text
/// Byte 0  bits 0 to 7   X position
/// Byte 1  bits 0 to 7   Y position
/// Byte 2  bits 0 to 3   Hat switch
///         bit 4         Button 1
///         bit 5         Button 2
///         bit 6         Button 3
///         bit 7         Button 4
/// Byte 3  bits 0 to 7   Throttle
/// ```
///
/// The descriptor uses Push and Pop, declares X and Y with a Logical
/// Minimum of -127, gives the hat a Logical Maximum of 3 — four positions,
/// 90 degrees apart — and declares its four buttons as two Input items.
/// The device here has `bMaxPacketSize0` of 64, so this is also the read
/// that arrives in one packet where the pad's arrives in ten.
#[test]
fn the_specifications_own_joystick_is_read_where_its_table_says() {
    let design = design(FRAME_FS, &[]);
    let mut rig = Rig::new(&design);
    rig.plug(hid_device(joystick_d1_report_descriptor(), 64, 1));
    rig.connect(400_000);
    assert!(rig.flag("mapped"));

    let report = |x: i8, y: i8, hat: u8, buttons: u8, throttle: u8| {
        vec![
            x.to_le_bytes()[0],
            y.to_le_bytes()[0],
            (hat & 0xF) | (buttons << 4),
            throttle,
        ]
    };
    // The buttons: bits 4 to 7 of byte 2 are buttons 1 to 4, so `btn` bits
    // 0 to 3.
    for button in 0..4 {
        rig.send(&report(0, 0, 0xF, 1 << button, 0), 40_000);
        assert_eq!(rig.value("btn"), 1 << button, "button {}", button + 1);
    }
    // The throttle is not a button and not a direction, whatever it holds.
    rig.send(&report(0, 0, 0xF, 0, 0xFF), 40_000);
    assert_eq!(rig.value("btn"), 0);
    assert_eq!(rig.pad(), 0);

    // The hat: four positions, so 1 is east and not north-east.
    for (hat, want) in [(0, UP), (1, RIGHT), (2, DOWN), (3, LEFT), (4, 0), (0xF, 0)] {
        rig.send(&report(0, 0, hat, 0, 0), 40_000);
        assert_eq!(rig.pad(), want, "hat {hat} of four");
    }
    // The axes are signed: -127 is the low end, and 0 is the middle. The
    // outer quarters of an eight-bit signed axis are -128 to -65 and 64 to
    // 127, and the two values either side of each edge are tried.
    for (x, y, want) in [
        (-127, 0, LEFT),
        (127, 0, RIGHT),
        (0, -127, UP),
        (0, 127, DOWN),
        (-64, 63, 0),
        (-65, 64, LEFT | DOWN),
        (0, 0, 0),
    ] {
        rig.send(&report(x, y, 0xF, 0, 0x55), 40_000);
        assert_eq!(rig.pad(), want, "X {x} Y {y}");
        // -127 to 127 in eight bits is the stick's own range already.
        assert_eq!(rig.stick("stick_lx"), i64::from(x), "X {x}");
        assert_eq!(rig.stick("stick_ly"), i64::from(y), "Y {y}");
    }
    assert!(rig.flag("stick_l_valid"));
    // The throttle is on the simulation page's neighbour, Usage BBh of
    // Generic Desktop, and is no stick.
    assert!(!rig.flag("stick_r_valid"));
    assert_eq!(rig.stick("stick_rx"), 0);
    rig.assert_clean();
}

/// A descriptor with Report IDs: the fields of the first report start at
/// bit 8, and a report that begins with another ID is somebody else's.
#[test]
fn a_report_id_moves_every_field_and_other_reports_are_ignored() {
    let design = design(FRAME_FS, &[]);
    let mut rig = Rig::new(&design);
    rig.plug(hid_device(pad_report_descriptor(Some(3)), 16, 1));
    rig.connect(400_000);
    assert!(rig.flag("mapped"));

    let with_id = |id: u8, x: u8, y: u8, buttons: u16, hat: u8| {
        let mut r = vec![id];
        r.extend(pad_report(x, y, buttons, hat));
        r
    };
    rig.send(&with_id(3, 0x80, 0x80, 1 << 1, 2), 40_000);
    assert_eq!(rig.pad(), A | RIGHT);
    assert_eq!(rig.value("btn"), 1 << 1);

    // Report 4 is the vendor one. Its bytes are chosen to be everything
    // pressed if they were read as report 3's.
    rig.send(&[4, 0x00, 0x00, 0xFF, 0xFF, 0x00], 40_000);
    assert_eq!(
        rig.pad(),
        A | RIGHT,
        "a report with another ID changed the buttons"
    );
    assert_eq!(rig.value("report") & 0xFF, 4, "but it is the raw report");

    rig.send(&with_id(3, 0x00, 0xFF, 0, HAT_NONE), 40_000);
    assert_eq!(rig.pad(), LEFT | DOWN);
    rig.assert_clean();
}

/// A low-speed keyboard of the boot subclass, plugged straight into the
/// port, used as a controller.
#[test]
fn a_low_speed_boot_keyboard_is_read_as_a_controller() {
    // The keyboard asks to be polled every 10 ms and `POLL_CAP` is how
    // often it is polled anyway: two frames here, to keep the run short.
    let design = design(FRAME_LS, &[("POLL_CAP", "2")]);
    let mut rig = Rig::new(&design);
    rig.plug(keyboard());
    rig.connect(3_000_000);
    assert!(rig.flag("low_speed"));
    assert!(rig.flag("keyboard"));
    assert!(!rig.flag("mapped"));

    // The transceiver was put at low speed after the reset and not
    // before: `50h` for the reset, then `46h` (DS00001792E Table 5-1).
    let func: Vec<u8> = rig
        .phy
        .writes
        .iter()
        .filter(|(addr, _)| *addr == REG_FUNC_CTRL)
        .map(|(_, value)| *value)
        .collect();
    assert_eq!(
        func,
        vec![0x65, 0x45, 0x50, 0x46],
        "Function Control: the start-up, the reset, and low speed"
    );
    // No SOF token was ever sent, and a keep-alive was, every frame.
    rig.run(10 * 24_000);
    assert!(rig.phy.keep_alives > 10);
    assert!(
        rig.phy
            .packets
            .iter()
            .all(|(speed, p)| *speed == Speed::Low && (p[0] != pid_byte(PID_SOF) || p.len() == 1)),
        "something other than low-speed packets and keep-alives went out"
    );
    assert!(
        rig.frames - rig.phy.keep_alives <= 1,
        "{} frames and {} keep-alives",
        rig.frames,
        rig.phy.keep_alives
    );

    // Boot protocol was asked for, and the report descriptor was not read.
    let dev = rig.dev();
    assert_eq!(dev.protocols, vec![0], "SET_PROTOCOL(boot)");
    assert_eq!(dev.set_idles, 1);
    assert_eq!(dev.rdesc_reads, 0);

    // The eight bytes of HID 1.11 Appendix B.1: modifiers, reserved, six
    // key codes. The arrows, then the keys the defaults name.
    let keys = |modifiers: u8, codes: &[u8]| {
        let mut r = vec![modifiers, 0, 0, 0, 0, 0, 0, 0];
        r[2..2 + codes.len()].copy_from_slice(codes);
        r
    };
    for (code, want) in [
        (0x52, UP),
        (0x51, DOWN),
        (0x50, LEFT),
        (0x4F, RIGHT),
        (0x1B, A),
        (0x1D, B),
        (0x16, X),
        (0x04, Y),
        (0x14, L),
        (0x1A, R),
        (0x28, START),
        (0x2B, SELECT),
        (0x2C, 0),
    ] {
        rig.send(&keys(0, &[code]), 800_000);
        assert_eq!(rig.pad(), want, "key {code:#04x}");
    }
    // Six at once, in any slot, and the modifier byte on `btn`.
    rig.send(&keys(0x22, &[0x2C, 0x1B, 0x52, 0x09, 0x28, 0x4F]), 800_000);
    assert_eq!(rig.pad(), A | UP | START | RIGHT);
    assert_eq!(rig.value("btn"), 0x22);
    // More keys than it can report: every slot is ErrorRollOver, and
    // nothing changes.
    rig.send(&keys(0x22, &[1, 1, 1, 1, 1, 1]), 800_000);
    assert_eq!(rig.pad(), A | UP | START | RIGHT);
    // Everything up.
    rig.send(&keys(0, &[]), 800_000);
    assert_eq!(rig.pad(), 0);
    assert_eq!(rig.value("btn"), 0);

    assert!(rig.phy.handshake_delays.len() > 15);
    rig.assert_clean();
}

/// A device may NAK for as long as it likes. It does here, in the data
/// stage of the report descriptor and on its interrupt endpoint, and
/// nothing is lost.
#[test]
fn naks_are_waited_out() {
    let design = design(FRAME_FS, &[]);
    let mut rig = Rig::new(&design);
    let mut pad = gamepad();
    pad.nak_control = 40;
    rig.plug(pad);
    rig.connect(600_000);
    assert_eq!(rig.dev().nak_control, 0, "every NAK was spent");
    assert!(rig.flag("mapped"));
    assert!(!rig.flag("failed"));
    assert_eq!(rig.dev().resets, 1, "and nothing was started again");

    rig.send(&pad_report(0x80, 0x80, 1 << 1, HAT_NONE), 60_000);
    assert_eq!(rig.pad(), A);

    // A new report the device will not hand over for thirty polls.
    rig.dev().nak_polls = 30;
    rig.dev()
        .set_report(&pad_report(0x80, 0x80, 1 << 2, HAT_NONE));
    let polls = rig.dev().polls;
    assert!(rig.until(400_000, |r| r.pad() == B), "{}", rig.state());
    assert!(rig.dev().polls - polls >= 31);
    assert!(rig.flag("connected"));
    rig.assert_clean();
}

/// An endpoint that answers STALL is halted, and the cure is the host's:
/// CLEAR_FEATURE(ENDPOINT_HALT). A STALLed SET_IDLE is a different thing —
/// a request the device does not do — and is not a failure either.
#[test]
fn a_stalled_endpoint_is_cleared_and_polling_goes_on() {
    let design = design(FRAME_FS, &[]);
    let mut rig = Rig::new(&design);
    let mut pad = gamepad();
    pad.stall_set_idle = true;
    rig.plug(pad);
    rig.connect(400_000);
    assert_eq!(rig.dev().set_idles, 1);
    assert!(rig.dev().stalls_sent >= 1, "SET_IDLE was not refused");
    assert!(rig.flag("mapped"), "the read after the STALL went wrong");

    // Two reports, so the endpoint's toggle is at DATA0 again after an
    // even number and the halt is taken with it at DATA1 after a third.
    rig.send(&pad_report(0x80, 0x80, 1 << 1, HAT_NONE), 60_000);
    rig.send(&pad_report(0x80, 0x80, 1 << 2, HAT_NONE), 60_000);
    rig.send(&pad_report(0x80, 0x80, 1 << 3, HAT_NONE), 60_000);
    assert!(rig.dev().toggle, "three reports leave the toggle at DATA1");

    rig.dev().halted = true;
    assert!(
        rig.until(100_000, |r| r.phy.root.as_ref().is_some_and(|d| !d.halted)),
        "the halt was never cleared: {}",
        rig.state()
    );
    // wIndex is the endpoint's address: number 1, direction IN.
    assert_eq!(rig.dev().clear_halts, vec![0x0081]);
    assert!(rig.flag("connected"));
    assert_eq!(rig.pad(), Y, "the buttons held through it");

    // The device's toggle went back to DATA0 with the halt (USB 2.0
    // §9.4.5). A host that kept its own at DATA1 would take the next
    // report for a repeat and drop it.
    rig.send(&pad_report(0x80, 0x80, 1 << 4, HAT_NONE), 60_000);
    assert_eq!(rig.pad(), L);
    rig.send(&pad_report(0x80, 0x80, 1 << 5, HAT_NONE), 60_000);
    assert_eq!(rig.pad(), R);
    rig.assert_clean();
}

/// A data packet with a broken CRC16 in the middle of the report
/// descriptor. The host says nothing, the device sends it again — and the
/// parser, which had already read the broken bytes, is started over.
#[test]
fn a_broken_packet_in_a_descriptor_starts_the_read_again() {
    let design = design(FRAME_FS, &[]);
    let mut rig = Rig::new(&design);
    let mut pad = gamepad();
    pad.corrupt_rdesc_packet = Some(4);
    rig.plug(pad);
    rig.connect(600_000);
    assert_eq!(
        rig.dev().rdesc_reads,
        2,
        "the report descriptor should have been read twice"
    );
    assert_eq!(rig.dev().corrupt_rdesc_packet, None, "the packet was sent");
    assert!(rig.flag("mapped"));
    assert_eq!(rig.dev().resets, 1);

    // The map is the right one: a field from each of the three kinds.
    rig.send(&pad_report(0x00, 0x80, 1 << 9, 4), 60_000);
    assert_eq!(rig.pad(), LEFT | START | DOWN);
    rig.assert_clean();
}

/// A device that did not hear the host's acknowledgement sends the report
/// again with the same toggle, and it must not arrive twice.
#[test]
fn a_repeated_report_is_dropped_by_its_toggle() {
    let design = design(FRAME_FS, &[]);
    let mut rig = Rig::new(&design);
    rig.plug(gamepad());
    rig.connect(400_000);
    rig.send(&pad_report(0x80, 0x80, 1 << 1, HAT_NONE), 60_000);
    assert_eq!(rig.reports.len(), 1);

    rig.dev().deaf_once = true;
    rig.dev()
        .set_report(&pad_report(0x80, 0x80, 1 << 2, HAT_NONE));
    assert!(rig.until(100_000, |r| r.phy.root.as_ref().is_some_and(|d| !d.pending)));
    rig.run(20_000);
    assert_eq!(rig.pad(), B);
    assert_eq!(
        rig.reports.len(),
        2,
        "a report sent twice with one toggle was delivered twice"
    );
    assert_eq!(rig.dev().reports_acked, 2);
    rig.assert_clean();
}

/// The transceiver may take the bus as a transmit command appears (ULPI
/// 1.1 §3.8.4.1). When the packet was a frame's own token there is no
/// transaction to send again.
#[test]
fn a_frame_token_the_transceiver_refuses_is_not_retried_as_a_transaction() {
    let design = design(FRAME_FS, &[]);
    let mut rig = Rig::new(&design);
    rig.plug(gamepad());
    rig.connect(400_000);
    rig.send(&pad_report(0x80, 0x80, 1 << 1, HAT_NONE), 60_000);

    // A report waiting, and the next frame's token refused.
    let before = rig.traffic().len();
    let polls = rig.dev().polls;
    rig.dev()
        .set_report(&pad_report(0x80, 0x80, 1 << 2, HAT_NONE));
    rig.phy.steal_sof = true;
    assert!(rig.until(20_000, |r| !r.phy.steal_sof), "no frame came");
    // Long enough for a retry to have gone out, and short of the next
    // frame, so whatever was sent was sent because of the abort.
    rig.run(1500);
    assert_eq!(
        rig.traffic().len(),
        before,
        "the abort of a SOF put {:02x?} on the bus",
        &rig.traffic()[before..]
    );
    assert_eq!(rig.dev().polls, polls);

    // And the report arrives with the next poll, on the wires.
    assert!(rig.until(60_000, |r| r.pad() == B), "{}", rig.state());
    assert_eq!(rig.reports.len(), 2);
    rig.assert_clean();
}

/// Unplugged in the middle of a packet of the report descriptor, and then
/// something else plugged in.
#[test]
fn unplugging_in_the_middle_of_a_transfer_is_survived() {
    let design = design(FRAME_FS, &[]);
    let mut rig = Rig::new(&design);
    rig.plug(gamepad());
    // The report descriptor's data stage has started and a packet of it is
    // arriving: the device has been asked for it and the transceiver is in
    // the middle of handing bytes over.
    assert!(
        rig.until(400_000, |r| r
            .phy
            .root
            .as_ref()
            .is_some_and(|d| d.in_rdesc && d.rdesc_packets == 3)
            && matches!(r.phy.state, PhyState::Receive { next: 4, .. })),
        "the report descriptor was never read: {}",
        rig.state()
    );
    rig.unplug();

    // Back to an empty port, in bounded time, with nothing claimed.
    assert!(
        rig.until(100_000, |r| r.value("stage") == E_IDLE),
        "the host did not come back to idle: {}",
        rig.state()
    );
    assert!(!rig.flag("connected"));
    assert!(!rig.flag("attached"));
    assert!(!rig.flag("mapped"));
    assert_eq!(rig.pad(), 0);
    let sent = rig.phy.packets.len();
    rig.run(30_000);
    assert_eq!(rig.phy.packets.len(), sent, "packets to an empty port");

    // A pad, held, and pulled out while it is being polled.
    rig.plug(gamepad());
    rig.connect(400_000);
    rig.send(&pad_report(0x00, 0x80, 0b11_0000_0011, 0), 60_000);
    assert_eq!(rig.pad(), LEFT | UP | X | A | SELECT | START);
    rig.unplug();
    assert!(
        rig.until(100_000, |r| !r.flag("connected")),
        "{}",
        rig.state()
    );
    // `connected` is a state and the wires are registers cleared by it.
    rig.run(2);
    assert_eq!(rig.pad(), 0, "buttons held by a controller that has gone");
    assert_eq!(rig.value("btn"), 0);
    assert!(rig.until(100_000, |r| r.value("stage") == E_IDLE));

    // And a different kind of device in the same socket: the map of the
    // pad must not be what the joystick is read with.
    rig.plug(hid_device(joystick_d1_report_descriptor(), 8, 1));
    rig.connect(400_000);
    rig.send(&[0x81, 0x7F, 0x13, 0x00], 60_000);
    assert_eq!(rig.value("btn"), 0b0001, "bit 4 of byte 2 is button 1");
    assert_eq!(
        rig.pad(),
        LEFT | DOWN | X,
        "hat 3 is west and so is an X of -127; button 1 is the one named X"
    );
    rig.assert_clean();
}

/// A device that is still on the port and has stopped answering. After
/// `LOST_POLLS` polls with no reply the port is reset and the device is
/// enumerated again.
#[test]
fn a_device_that_stops_answering_is_reset_and_found_again() {
    let design = design(FRAME_FS, &[]);
    let mut rig = Rig::new(&design);
    rig.plug(gamepad());
    rig.connect(400_000);
    rig.send(&pad_report(0x80, 0x80, 1 << 1, HAT_NONE), 60_000);
    assert_eq!(rig.pad(), A);

    rig.dev().dead = true;
    assert!(
        rig.until(400_000, |r| !r.flag("connected")),
        "a device that answers nothing stayed connected: {}",
        rig.state()
    );
    rig.run(10);
    assert_eq!(rig.pad(), 0);
    assert!(rig.flag("failed"), "and it was not reported");

    // It comes back to life, as a device does after the reset it is about
    // to be given.
    rig.dev().dead = false;
    rig.connect(600_000);
    assert_eq!(rig.dev().resets, 2, "a second bus reset");
    assert_eq!(rig.dev().rdesc_reads, 2);
    assert!(!rig.flag("failed"));
    rig.send(&pad_report(0x80, 0x80, 1 << 2, HAT_NONE), 60_000);
    assert_eq!(rig.pad(), B);
    rig.assert_clean();
}

/// A hub on the port and the pad behind it, which is what a board whose
/// port cannot supply power will have.
#[test]
fn a_gamepad_behind_a_hub_is_found() {
    let design = design(FRAME_FS, &[]);
    let mut rig = Rig::new(&design);
    let mut four = hub(4);
    four.plug(3, gamepad());
    rig.plug(four);
    rig.connect(1_000_000);
    assert!(rig.flag("hub"));
    assert_eq!(rig.value("u_port.hub_port"), 3);
    // The same value is brought out of `usb_hid_host`, which used to leave
    // `hub_port` unconnected (issue #18, point 4).
    assert_eq!(rig.value("hub_port"), 3);
    assert!(rig.flag("mapped"));

    // The hub is at address 1 and configured; every port was powered; the
    // pad was reset by the hub, once, and is at address 2.
    let hub_dev = rig.dev();
    assert_eq!(hub_dev.addr, 1);
    assert!(hub_dev.configured);
    assert!(
        hub_dev.ports.iter().all(|p| p.power),
        "a port without power"
    );
    assert!(!hub_dev.ports[2].c_reset, "C_PORT_RESET was left set");
    let pad = hub_dev.behind(3);
    assert_eq!(pad.addr, 2);
    assert!(pad.configured);
    assert_eq!(pad.resets, 1);
    assert_eq!(rig.phy.preambles, 0, "a preamble for a full-speed device");

    // Polled at address 2, endpoint 1, and at no other address.
    rig.send_behind(3, &pad_report(0xFF, 0x80, 1 << 1, HAT_NONE), 60_000);
    assert_eq!(rig.pad(), A | RIGHT);
    assert!(rig.tokens(PID_IN, 2, 1) > 0);
    assert_eq!(rig.tokens(PID_IN, 1, 1), 0, "the hub's endpoint was polled");

    // Pulled out of the hub: the hub stays, the buttons go.
    let pad = rig.dev().unplug(3);
    assert!(
        rig.until(400_000, |r| !r.flag("connected")),
        "{}",
        rig.state()
    );
    rig.run(2);
    assert_eq!(rig.pad(), 0);
    assert!(rig.flag("attached"), "the hub is still there");
    assert!(rig.flag("hub"));
    assert_eq!(rig.dev().resets, 1, "the hub itself was not reset");

    // And into another port.
    rig.dev().plug(2, pad);
    rig.connect(1_000_000);
    assert_eq!(rig.value("u_port.hub_port"), 2);
    assert_eq!(rig.dev().behind(2).addr, 2);
    rig.send_behind(2, &pad_report(0x80, 0x80, 1 << 9, 4), 60_000);
    assert_eq!(rig.pad(), START | DOWN);

    // The hub pulled out, pad and all.
    rig.unplug();
    assert!(rig.until(100_000, |r| r.value("stage") == E_IDLE));
    assert!(!rig.flag("hub"));
    // The port, then the class, then the wires: a register each.
    rig.run(4);
    assert!(!rig.flag("connected"));
    assert_eq!(rig.pad(), 0);
    rig.assert_clean();
}

impl Rig<'_> {
    /// `send`, for a device behind the hub on the port.
    fn send_behind(&mut self, port: usize, report: &[u8], limit: u64) {
        let had = self.reports.len();
        self.dev().behind(port).set_report(report);
        assert!(
            self.until(limit, |r| r.reports.len() > had),
            "the report {report:02x?} never arrived: {}",
            self.state()
        );
        self.run(200);
    }
}

/// A device behind the hub that the board cannot use must not hide the ports
/// after it (issue #18, point 3). The dock in the report put a full-speed
/// device of its own on an early port and the pad on a later one: the device
/// enumerated, the class raised `unsupported`, and before this the scan sat
/// on it for ever and never reached the pad. Here a vendor-class device is
/// on port 1 and a pad on port 4; the pad is found all the same.
///
/// What this pins: that `unsupported` is wired to the port's `skip`, that
/// the mask advances the scan past the device, and — because the skipped
/// device keeps the address the pad is about to be given — that its port is
/// taken off the bus so the two do not collide. It also reads the top-level
/// `hub_port`, `pst_enable` and `pst_ls` (point 4).
///
/// What it does not catch is anything about a *real* hub or a real device's
/// descriptors: the vendor-class device here is this file's model of one,
/// and a real dock's device might fail in a way this does not. The variant
/// below, with the mask's skip neutralised, is what shows the skip is
/// load-bearing: without it the pad is never reached.
#[test]
fn a_skipped_device_does_not_hide_the_ports_after_it() {
    let design = design(FRAME_FS, &[]);
    let mut rig = Rig::new(&design);
    let mut four = hub(4);
    four.plug(1, xinput_pad());
    four.plug(4, gamepad());
    rig.plug(four);

    // The scan reaches port 4 and the pad is read in spite of the
    // unsupported device on port 1.
    rig.connect(2_000_000);
    assert!(rig.flag("hub"));
    assert!(rig.flag("mapped"));
    assert!(!rig.flag("unsupported"), "{}", rig.state());
    assert_eq!(rig.value("hub_port"), 4);

    // The port-status bits are brought out, and say the pad's port is an
    // enabled full-speed one (point 4).
    assert!(rig.flag("pst_enable"));
    assert!(!rig.flag("pst_ls"));

    // The pad is at the next address; the skipped device is off the bus, so
    // the poll reaches only the pad.
    assert_eq!(rig.dev().behind(4).addr, 2);
    assert!(
        !rig.dev().ports[0].enabled,
        "the skipped port was left enabled"
    );
    rig.send_behind(4, &pad_report(0x80, 0x80, 1 << 1, HAT_NONE), 60_000);
    assert_eq!(rig.pad(), A);
    rig.assert_clean();
}

/// The same arrangement with the mask's skip in `E_HUBSTAT` turned into a
/// dead branch: the scan comes back to port 1 for ever and the pad on port 4
/// is never reached. This is what the test above would look like if the fix
/// for point 3 were not there — it never connects.
#[test]
fn without_the_skip_a_hidden_port_stays_hidden() {
    let design = elaborate_top(
        SOURCES,
        "usb_hid_host",
        &{
            let mut p = FAST.to_vec();
            p.push(("FRAME_CYCLES", FRAME_FS));
            p
        },
        &[("if (port_mask[hport]) begin", "if (1'b0) begin")],
    );
    let mut rig = Rig::new(&design);
    let mut four = hub(4);
    four.plug(1, xinput_pad());
    four.plug(4, gamepad());
    rig.plug(four);
    assert!(
        !rig.until(2_000_000, |r| r.flag("connected")),
        "the pad was reached without the skip: {}",
        rig.state()
    );
}

/// A low-speed keyboard behind a hub, read through a preamble: the
/// arrangement a board whose ports cannot supply power will most often
/// have.
///
/// What the model holds the host to is the three things that are easy to
/// get wrong and silent when they are: that **no frame goes out in
/// preamble mode**, that **nothing for the hub itself has a preamble**,
/// and that the transceiver is where it can hear the answer when the
/// answer comes. What the test adds is that the register goes back —
/// as many `45h` as `47h` — that frames keep coming at their rate while a
/// low-speed device is being polled, and that a full-speed pad plugged
/// into the same hub afterwards is read with no preamble at all.
///
/// What it does not establish is anything a hub does with a preamble: the
/// hub here opens its low-speed ports because this file says so.
#[test]
fn a_low_speed_keyboard_behind_a_hub_is_read_through_a_preamble() {
    // A low-speed transaction is longer than a full-speed frame scaled
    // down as far as `FRAME_FS`, so the frame is the low-speed tests'.
    let design = design(FRAME_LS, &[("POLL_CAP", "2")]);
    let mut rig = Rig::new(&design);
    let mut four = hub(4);
    four.plug(2, keyboard());
    rig.plug(four);
    rig.connect(6_000_000);
    assert!(rig.flag("hub"));
    assert!(rig.flag("low_speed"));
    assert!(rig.flag("keyboard"));
    assert_eq!(rig.value("u_port.hub_port"), 2);

    // The keyboard is at address 2, in boot protocol, behind a hub at 1.
    assert_eq!(rig.dev().addr, 1);
    let kbd = rig.dev().behind(2);
    assert_eq!(kbd.addr, 2);
    assert!(kbd.configured);
    assert_eq!(kbd.protocols, vec![0], "SET_PROTOCOL(boot)");
    assert_eq!(kbd.resets, 1);

    // Keys arrive.
    let keys = |codes: &[u8]| {
        let mut r = vec![0u8; 8];
        r[2..2 + codes.len()].copy_from_slice(codes);
        r
    };
    for (code, want) in [(0x52, UP), (0x1B, A), (0x28, START), (0x4F, RIGHT)] {
        rig.send_behind(2, &keys(&[code]), 800_000);
        assert_eq!(rig.pad(), want, "key {code:#04x}");
    }
    rig.send_behind(2, &keys(&[0x50, 0x1D]), 800_000);
    assert_eq!(rig.pad(), LEFT | B);

    // Frames kept coming while it was polled: twenty frames' worth of
    // clocks is twenty frames, give or take the one a transaction delays.
    let (frames, polls) = (rig.frames, rig.dev().behind(2).polls);
    rig.run(20 * 24_000);
    let framed = rig.frames - frames;
    assert!((19..=21).contains(&framed), "{framed} frames in twenty");
    let polled = rig.dev().behind(2).polls - polls;
    assert!(
        (9..=11).contains(&polled),
        "{polled} polls in twenty frames"
    );

    // The register: `47h` before each transaction to the keyboard and
    // `45h` after it, and the host is at full speed now.
    let writes = |value: u8| {
        rig.phy
            .writes
            .iter()
            .filter(|w| **w == (REG_FUNC_CTRL, value))
            .count()
    };
    assert!(writes(0x47) > 40, "{} writes of 47h", writes(0x47));
    // One `45h` is the start-up's and one follows the bus reset.
    let back = writes(0x45) - 2;
    assert!(
        back == writes(0x47) || back + 1 == writes(0x47),
        "{} writes of 47h and {back} of 45h after them",
        writes(0x47)
    );
    assert_eq!(writes(0x46), 0, "the root port is not a low-speed one");
    assert!(rig.phy.preambles > 80, "{} preambles", rig.phy.preambles);
    // No keep-alive: behind a hub that is the hub's to make.
    assert_eq!(rig.phy.keep_alives, 0);
    // Every packet that had a preamble was at low speed, and every frame
    // was not.
    assert!(
        rig.phy
            .packets
            .iter()
            .all(|(speed, p)| p[0] != pid_byte(PID_SOF) || (*speed == Speed::Full && p.len() == 3)),
        "a frame that was not a full-speed SOF token"
    );

    // The keyboard pulled out and a full-speed pad put in the next port:
    // found, and read with not one preamble more.
    rig.dev().unplug(2);
    assert!(
        rig.until(2_000_000, |r| !r.flag("connected")),
        "{}",
        rig.state()
    );
    rig.run(4);
    assert_eq!(rig.pad(), 0);
    rig.dev().plug(3, gamepad());
    rig.connect(6_000_000);
    assert!(!rig.flag("low_speed"));
    assert!(!rig.flag("keyboard"));
    let before = rig.phy.preambles;
    rig.send_behind(3, &pad_report(0x80, 0x80, 1 << 1, 4), 400_000);
    assert_eq!(rig.pad(), A | DOWN);
    assert_eq!(rig.phy.preambles, before, "a preamble for a full-speed pad");
    rig.assert_clean();
}

/// The same hub and keyboard under a build with `LOW_SPEED = 0`: the
/// keyboard is reported, and left alone.
#[test]
fn a_low_speed_device_behind_a_hub_is_reported_and_not_addressed() {
    let design = design(FRAME_FS, &[("LOW_SPEED", "0")]);
    let mut rig = Rig::new(&design);
    let mut two = hub(2);
    two.plug(2, keyboard());
    rig.plug(two);
    assert!(
        rig.until(1_000_000, |r| r.flag("low_speed")),
        "{}",
        rig.state()
    );
    rig.run(100_000);
    assert!(!rig.flag("connected"));
    assert!(rig.flag("hub"));
    let kbd = rig.dev().behind(2);
    assert_eq!(kbd.addr, 0);
    assert!(kbd.resets >= 1);
    // Nothing was ever sent at low speed, and nothing to address 0 after
    // the hub had its own.
    assert!(
        rig.phy
            .packets
            .iter()
            .all(|(speed, _)| *speed == Speed::Full)
    );
    assert_eq!(rig.phy.keep_alives, 0);
    rig.assert_clean();
}

/// Two sticks, as numbers: the left on X and Y, the right on Z and Rz, and
/// the triggers on Rx and Ry left alone.
///
/// The values asserted are the ends and the middle of an unsigned byte and
/// one each side of the quarter that makes a direction. That the right
/// stick is Z and Rz when all six axes are there is this block's rule, not
/// a document's; what the test pins is that the rule is the one stated.
#[test]
fn two_sticks_come_out_as_signed_numbers() {
    let design = design(FRAME_FS, &[]);
    let mut rig = Rig::new(&design);
    rig.plug(hid_device(two_stick_report_descriptor(), 8, 1));
    rig.connect(400_000);
    assert!(rig.flag("mapped"));

    let report = |lx: u8, ly: u8, rx: u8, ry: u8, hat: u8, buttons: u16, trig: (u8, u8)| {
        vec![
            lx,
            ly,
            rx,
            ry,
            (hat & 0xF) | ((buttons as u8 & 0xF) << 4),
            (buttons >> 4) as u8,
            trig.0,
            trig.1,
        ]
    };
    for (raw, want) in [
        (0x00u8, -128i64),
        (0x01, -127),
        (0x40, -64),
        (0x7F, -1),
        (0x80, 0),
        (0xBF, 63),
        (0xC0, 64),
        (0xFF, 127),
    ] {
        // Each value on one axis at a time, the others at rest, with the
        // triggers at something that would show if they were read.
        rig.send(&report(raw, 0x80, 0x80, 0x80, 8, 0, (0xFF, 0x00)), 40_000);
        assert_eq!(rig.stick("stick_lx"), want, "X {raw:#04x}");
        assert_eq!(rig.stick("stick_ly"), 0);
        assert_eq!(rig.stick("stick_rx"), 0);
        assert_eq!(rig.stick("stick_ry"), 0);
        rig.send(&report(0x80, raw, 0x80, 0x80, 8, 0, (0x00, 0xFF)), 40_000);
        assert_eq!(rig.stick("stick_ly"), want, "Y {raw:#04x}");
        assert_eq!(rig.stick("stick_lx"), 0);
        rig.send(&report(0x80, 0x80, raw, 0x80, 8, 0, (0xFF, 0xFF)), 40_000);
        assert_eq!(rig.stick("stick_rx"), want, "Z {raw:#04x}");
        assert_eq!(rig.stick("stick_ry"), 0);
        rig.send(&report(0x80, 0x80, 0x80, raw, 8, 0, (0x00, 0x00)), 40_000);
        assert_eq!(rig.stick("stick_ry"), want, "Rz {raw:#04x}");
        // The right stick is not a direction, and the triggers are
        // nothing.
        assert_eq!(rig.pad(), 0, "the right stick moved a direction");
    }
    assert!(rig.flag("stick_l_valid"));
    assert!(rig.flag("stick_r_valid"));

    // The left stick is still a direction past half way, with the hat and
    // the buttons where this descriptor put them.
    rig.send(&report(0x00, 0xFF, 0x80, 0x80, 8, 0, (0, 0)), 40_000);
    assert_eq!(rig.pad(), LEFT | DOWN);
    rig.send(&report(0x80, 0x80, 0x80, 0x80, 2, 1 << 1, (0, 0)), 40_000);
    assert_eq!(rig.pad(), RIGHT | A);
    assert_eq!(rig.value("btn"), 1 << 1);

    // Unplugged, the sticks are at rest and not valid.
    rig.send(&report(0x00, 0x00, 0xFF, 0xFF, 8, 0, (0, 0)), 40_000);
    assert_eq!(rig.stick("stick_lx"), -128);
    rig.unplug();
    assert!(rig.until(100_000, |r| !r.flag("connected")));
    rig.run(4);
    assert!(!rig.flag("stick_l_valid"));
    assert!(!rig.flag("stick_r_valid"));
    for name in ["stick_lx", "stick_ly", "stick_rx", "stick_ry"] {
        assert_eq!(rig.stick(name), 0, "{name} after the unplug");
    }
    rig.assert_clean();
}

/// The usage forms the first version of the reader left out: axes named by
/// a **usage range**, in fields wider than their range and signed ones, a
/// right stick on Rx and Ry, and a D-pad on the D-pad usages.
#[test]
fn usage_ranges_wide_axes_and_the_dpad_usages_are_read() {
    let design = design(FRAME_FS, &[("REPORT_BYTES", "16")]);
    let mut rig = Rig::new(&design);
    rig.plug(hid_device(ranged_report_descriptor(), 16, 1));
    rig.connect(400_000);
    assert!(rig.flag("mapped"));

    let report = |lx: u16, ly: u16, rx: i16, ry: i16, dpad: u8, buttons: u8| {
        let mut r = Vec::new();
        r.extend(lx.to_le_bytes());
        r.extend(ly.to_le_bytes());
        r.extend(rx.to_le_bytes());
        r.extend(ry.to_le_bytes());
        r.push(dpad & 0xF);
        r.push(buttons);
        r
    };
    // 0 to 1023 in sixteen bits: the range is ten bits wide, and its top
    // eight are bits 9 to 2 of the field.
    for (raw, want) in [
        (0u16, -128i64),
        (4, -127),
        (256, -64),
        (511, -1),
        (512, 0),
        (768, 64),
        (1023, 127),
    ] {
        rig.send(&report(raw, 512, 0, 0, 0, 0), 40_000);
        assert_eq!(rig.stick("stick_lx"), want, "X {raw} of 1023");
        assert_eq!(rig.stick("stick_ly"), 0);
        rig.send(&report(512, raw, 0, 0, 0, 0), 40_000);
        assert_eq!(rig.stick("stick_ly"), want, "Y {raw} of 1023");
    }
    // -32768 to 32767: the top byte, as it is.
    for (raw, want) in [
        (i16::MIN, -128i64),
        (-16384, -64),
        (-1, -1),
        (0, 0),
        (255, 0),
        (256, 1),
        (16384, 64),
        (i16::MAX, 127),
    ] {
        rig.send(&report(512, 512, raw, 0, 0, 0), 40_000);
        assert_eq!(rig.stick("stick_rx"), want, "Rx {raw}");
        assert_eq!(rig.stick("stick_ry"), 0);
        rig.send(&report(512, 512, 0, raw, 0, 0), 40_000);
        assert_eq!(rig.stick("stick_ry"), want, "Ry {raw}");
    }
    assert!(rig.flag("stick_l_valid"));
    assert!(rig.flag("stick_r_valid"), "Rx and Ry with no Z or Rz");

    // The D-pad usages, in the order the usage tables number them: up,
    // down, right, left (HUT §4.7).
    for (bit, want) in [(0, UP), (1, DOWN), (2, RIGHT), (3, LEFT)] {
        rig.send(&report(512, 512, 0, 0, 1 << bit, 0), 40_000);
        assert_eq!(rig.pad(), want, "D-pad usage {:#04x}", 0x90 + bit);
    }
    rig.send(&report(512, 512, 0, 0, 0b1001, 0), 40_000);
    assert_eq!(rig.pad(), UP | LEFT);
    // The four bits of padding beside them are nothing, and the buttons
    // are the byte after.
    rig.send(&report(512, 512, 0, 0, 0, 0b0000_0110), 40_000);
    assert_eq!(rig.pad(), A | B);
    assert_eq!(rig.value("btn"), 0b0110);
    rig.assert_clean();
}

/// An Xbox-style pad is vendor class and not HID. It is enumerated, found
/// to have no HID interface, and nothing more is asked of it.
#[test]
fn an_xinput_pad_is_reported_and_left_alone() {
    let design = design(FRAME_FS, &[]);
    let mut rig = Rig::new(&design);
    rig.plug(xinput_pad());
    assert!(
        rig.until(400_000, |r| r.flag("unsupported")),
        "{}",
        rig.state()
    );
    assert!(!rig.flag("connected"));
    assert!(rig.dev().configured, "it was enumerated all the same");
    let sent = rig.traffic().len();
    rig.run(60_000);
    assert_eq!(rig.traffic().len(), sent, "something was sent to it");
    assert_eq!(rig.dev().polls, 0);
    assert_eq!(rig.pad(), 0);

    // Unplugged, the flag goes, and a HID pad in the same socket works.
    rig.unplug();
    assert!(rig.until(100_000, |r| !r.flag("unsupported")));
    rig.plug(gamepad());
    rig.connect(400_000);
    rig.send(&pad_report(0x80, 0x80, 1 << 1, HAT_NONE), 60_000);
    assert_eq!(rig.pad(), A);
    rig.assert_clean();
}

/// The same pad with every wait at the value a board gets: 100 ms of
/// debounce, 60 ms of reset, 20 ms of recovery, a frame of 60 000 clocks
/// and `bInterval` of 2.
///
/// Ignored because it is some twelve million clocks. It asserts **no time**:
/// what it shows is that nothing in the sequence depends on the waits being
/// short — a counter that is too narrow for its default, say, which the
/// fast tests cannot see. The printed figure is for a person.
#[test]
#[ignore = "about twelve million clocks; run with --ignored"]
fn at_the_timings_a_board_gets() {
    let design = design_with(&[]);
    let mut rig = Rig::new(&design);
    rig.plug(gamepad());
    rig.connect(20_000_000);
    let clocks = rig.phy.now;
    rig.send(&pad_report(0x80, 0x00, 1 << 1, HAT_NONE), 400_000);
    assert_eq!(rig.pad(), A | UP);
    let frames = rig.frames;
    let polls = rig.dev().polls;
    rig.run(20 * 60_000);
    assert_eq!(rig.frames - frames, 20);
    assert!((9..=11).contains(&(rig.dev().polls - polls)));
    println!(
        "connected after {clocks} clocks, which at 60 MHz is {} ms",
        clocks / 60_000
    );
    rig.assert_clean();
}

// ---------------------------------------------------------------------------
// Two players: `usb_hid_pads`, two ports in two clocks
// ---------------------------------------------------------------------------

/// `usb_hid_pads` with the simulation's waits, after `faults`.
fn pads_design(faults: &[(&str, &str)]) -> Design {
    let mut sources = SOURCES.to_vec();
    sources.push("ip/usb/usb_hid_host/rtl/usb_hid_pads.v");
    let mut params = FAST.to_vec();
    params.push(("FRAME_CYCLES", FRAME_FS));
    elaborate_top(&sources, "usb_hid_pads", &params, faults)
}

/// One port of the pair: a transceiver model on its own clock.
struct PortSide {
    clk: NetHandle,
    dir: NetHandle,
    nxt: NetHandle,
    data_in: NetHandle,
    data_out: NetHandle,
    data_oe: NetHandle,
    stp: NetHandle,
    half: u64,
    next: u64,
    high: bool,
    phy: Phy,
}

/// What a console reads of one player, in its own clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Player {
    present: bool,
    buttons: u16,
    x: i64,
    y: i64,
    stick_valid: bool,
}

/// A player with nothing plugged in.
const NOBODY: Player = Player {
    present: false,
    buttons: 0,
    x: 0,
    y: 0,
    stick_valid: false,
};

/// A gamepad of `gamepad()`'s kind showing `buttons`, its stick at `x`,
/// `y`.
fn pad_player(buttons: u16, x: i64, y: i64) -> Player {
    Player {
        present: true,
        buttons,
        x,
        y,
        stick_valid: true,
    }
}

/// `usb_hid_pads` and two transceivers, each port clocked on its own and
/// the console on a third clock, none of them related: one port's clock
/// is 1000 time units, the other's 1062 and the console's 706. Every edge
/// is an event, taken in time order; a port's model is stepped at its own
/// rising edge, as `Rig` steps it, and drives the port's inputs from its
/// falling edge.
struct Pair<'d> {
    sim: Simulator<'d>,
    ports: [PortSide; 2],
    clk: NetHandle,
    clk_next: u64,
    clk_high: bool,
    now: u64,
    p2_present: NetHandle,
    /// Counting console clocks in which player two was absent.
    watch_p2: bool,
    p2_gaps: u64,
}

const CONSOLE_HALF: u64 = 353;

impl<'d> Pair<'d> {
    fn new(design: &'d Design) -> Pair<'d> {
        let mut sim = Simulator::new(design, SimOptions::default())
            .unwrap_or_else(|d| panic!("usb_hid_pads cannot be simulated: {} problem(s)", d.len()));
        let top = sim.top_name().to_owned();
        let pin = |sim: &Simulator<'_>, name: &str| {
            let path = format!("{top}.{name}");
            sim.net(&path)
                .unwrap_or_else(|| panic!("no net `{path}` in the simulation"))
        };
        let side = |sim: &Simulator<'_>, n: u32, half: u64| PortSide {
            clk: pin(sim, &format!("p{n}_clk60")),
            dir: pin(sim, &format!("p{n}_ulpi_dir")),
            nxt: pin(sim, &format!("p{n}_ulpi_nxt")),
            data_in: pin(sim, &format!("p{n}_ulpi_data_i")),
            data_out: pin(sim, &format!("p{n}_ulpi_data_o")),
            data_oe: pin(sim, &format!("p{n}_ulpi_data_oe")),
            stp: pin(sim, &format!("p{n}_ulpi_stp")),
            half,
            next: half,
            high: false,
            phy: Phy::new(),
        };
        let ports = [side(&sim, 1, 500), side(&sim, 2, 531)];
        let clk = pin(&sim, "clk");
        let rst_n = pin(&sim, "rst_n");
        let en = pin(&sim, "en");
        let p2_present = pin(&sim, "p2_present");
        sim.set(clk, bit(false));
        sim.set(en, bit(true));
        sim.set(rst_n, bit(false));
        for port in &ports {
            sim.set(port.clk, bit(false));
            sim.set(port.dir, bit(false));
            sim.set(port.nxt, bit(false));
            sim.set(port.data_in, Logic::from_u64(0, 8));
        }
        let mut pair = Pair {
            sim,
            ports,
            clk,
            clk_next: CONSOLE_HALF,
            clk_high: false,
            now: 0,
            p2_present,
            watch_p2: false,
            p2_gaps: 0,
        };
        pair.run_to(3000);
        pair.sim.set(rst_n, bit(true));
        assert!(
            pair.until(8000 * 1062, |p| p.flag("u_p1.u_host.phy_ready")
                && p.flag("u_p2.u_host.phy_ready")),
            "the transceivers were never both configured"
        );
        pair
    }

    fn value(&self, name: &str) -> u64 {
        let path = format!("{}.{name}", self.sim.top_name());
        let net = self
            .sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net `{path}` in the simulation"));
        self.sim
            .get(net)
            .to_u64()
            .unwrap_or_else(|| panic!("`{path}` holds x or z"))
    }

    fn flag(&self, name: &str) -> bool {
        self.value(name) != 0
    }

    fn get(&self, net: NetHandle) -> u64 {
        self.sim
            .get(net)
            .to_u64()
            .unwrap_or_else(|| panic!("`{}` holds x or z", self.sim.net_name(net)))
    }

    /// Player `n`, 1 or 2, as the console sees it.
    fn player(&self, n: u32) -> Player {
        let signed = |v: u64| i64::from(i8::from_le_bytes([(v & 0xFF) as u8]));
        Player {
            present: self.flag(&format!("p{n}_present")),
            buttons: self.value(&format!("p{n}_buttons")) as u16,
            x: signed(self.value(&format!("p{n}_stick_x"))),
            y: signed(self.value(&format!("p{n}_stick_y"))),
            stick_valid: self.flag(&format!("p{n}_stick_valid")),
        }
    }

    /// The next edge of any of the three clocks, and every edge at that
    /// time.
    fn step(&mut self) {
        let t = self.ports[0]
            .next
            .min(self.ports[1].next)
            .min(self.clk_next);
        self.sim.run_for(t - self.now);
        self.now = t;
        for i in 0..2 {
            if self.ports[i].next != t {
                continue;
            }
            if self.ports[i].high {
                let port = &mut self.ports[i];
                self.sim.set(port.clk, bit(false));
                port.high = false;
                self.sim.set(port.dir, bit(port.phy.dir));
                self.sim.set(port.nxt, bit(port.phy.nxt));
                self.sim
                    .set(port.data_in, Logic::from_u64(u64::from(port.phy.data), 8));
            } else {
                let oe = self.get(self.ports[i].data_oe) != 0;
                let link = LinkOut {
                    data: if oe {
                        (self.get(self.ports[i].data_out) & 0xFF) as u8
                    } else {
                        0
                    },
                    stp: self.get(self.ports[i].stp) != 0,
                };
                let port = &mut self.ports[i];
                if oe == port.phy.dir {
                    port.phy.problems.push(format!(
                        "port {} at clock {}: the Link's output enable was {oe} with dir {}",
                        i + 1,
                        port.phy.now,
                        port.phy.dir
                    ));
                }
                self.sim.set(port.clk, bit(true));
                port.high = true;
                port.phy.step(&link);
            }
            self.ports[i].next += self.ports[i].half;
        }
        if self.clk_next == t {
            self.clk_high = !self.clk_high;
            self.sim.set(self.clk, bit(self.clk_high));
            if self.clk_high && self.watch_p2 && self.get(self.p2_present) == 0 {
                self.p2_gaps += 1;
            }
            self.clk_next += CONSOLE_HALF;
        }
    }

    fn run_to(&mut self, time: u64) {
        while self.now < time {
            self.step();
        }
    }

    /// Steps until `done` says so, or `limit` time units have gone by.
    fn until(&mut self, limit: u64, done: impl Fn(&Pair<'d>) -> bool) -> bool {
        let end = self.now + limit;
        while self.now < end {
            if done(self) {
                return true;
            }
            self.step();
        }
        done(self)
    }

    /// Steps until the two players are `want`, or `limit` time units; what
    /// they were if not.
    fn expect(&mut self, want: [Player; 2], limit: u64, what: &str) -> Result<(), String> {
        if self.until(limit, |p| p.player(1) == want[0] && p.player(2) == want[1]) {
            Ok(())
        } else {
            Err(format!(
                "{what}: wanted player one {:?} and two {:?}, the console has {:?} and {:?}",
                want[0],
                want[1],
                self.player(1),
                self.player(2)
            ))
        }
    }

    /// Port `i`'s root device, from 0.
    fn root(&mut self, i: usize) -> &mut Dev {
        self.ports[i]
            .phy
            .root
            .as_mut()
            .expect("something is plugged in")
    }

    fn unplug(&mut self, i: usize) -> Dev {
        let phy = &mut self.ports[i].phy;
        phy.flight = None;
        phy.reply = None;
        phy.owed = None;
        phy.root.take().expect("something was plugged in")
    }

    fn complaints(&self) -> Vec<String> {
        let mut out = Vec::new();
        for port in &self.ports {
            out.extend(port.phy.problems.iter().cloned());
            if let Some(root) = &port.phy.root {
                out.extend(root.complaints());
            }
        }
        out
    }
}

/// How many tokens of `pid` a port's host has sent to `addr`, `endp`.
fn tokens_on(phy: &Phy, pid: u8, addr: u8, endp: u8) -> usize {
    let want = token(pid, addr, endp);
    phy.packets.iter().filter(|(_, p)| *p == want).count()
}

/// The two-player story, as a result so that a deliberate fault can be
/// held to failing it: a pad plugged straight into port 1, a pad behind a
/// four-port hub in port 2 (a board whose ports only sink VBUS has one),
/// both enumerated and both polled; reports that differ in every field
/// delivered each to its own player; one player changing while the other
/// holds; port 1 unplugged while player two is never absent and keeps
/// reporting; and port 1 plugged in again.
fn two_players(pair: &mut Pair<'_>) -> Result<(), String> {
    // A time unit is a thousandth of port 1's clock.
    const CLOCKS: u64 = 1000;
    pair.ports[0].phy.root = Some(gamepad());
    let mut four = hub(4);
    four.plug(2, gamepad());
    pair.ports[1].phy.root = Some(four);

    // Found and not yet heard from: present, and no stick until a report
    // has said where it is.
    let idle = Player {
        present: true,
        ..NOBODY
    };
    pair.expect([idle, idle], 1_500_000 * CLOCKS, "both pads found")?;
    let p1 = pair.root(0);
    if !(p1.addr == 1 && p1.configured) {
        return Err(format!("port 1's pad is at address {}", p1.addr));
    }
    let hub_dev = pair.root(1);
    let (hub_addr, pad_addr) = (hub_dev.addr, hub_dev.behind(2).addr);
    if (hub_addr, pad_addr) != (1, 2) {
        return Err(format!(
            "port 2's hub is at {hub_addr} and its pad at {pad_addr}"
        ));
    }
    pair.watch_p2 = true;

    // Each player's own report, differing in buttons, both axes and the
    // hat: A and right, the stick right; B, up and left (from the hat),
    // the stick up.
    pair.root(0)
        .set_report(&pad_report(0xFF, 0x80, 1 << 1, HAT_NONE));
    pair.root(1)
        .behind(2)
        .set_report(&pad_report(0x80, 0x00, 1 << 2, 6));
    let one = pad_player(A | RIGHT, 127, 0);
    let two = pad_player(B | UP | LEFT, 0, -128);
    pair.expect([one, two], 200_000 * CLOCKS, "the first reports")?;

    // Both polled, each at its own device's address and nowhere else.
    let polls = [
        tokens_on(&pair.ports[0].phy, PID_IN, 1, 1),
        tokens_on(&pair.ports[1].phy, PID_IN, 2, 1),
    ];
    if polls[0] == 0 || polls[1] == 0 {
        return Err(format!("polls: port 1 {}, port 2 {}", polls[0], polls[1]));
    }
    if tokens_on(&pair.ports[1].phy, PID_IN, 1, 1) != 0 {
        return Err("port 2's hub endpoint was polled".to_owned());
    }

    // Player one alone changes; player two holds.
    pair.root(0)
        .set_report(&pad_report(0x80, 0x80, 1 << 9, HAT_NONE));
    let one = pad_player(START, 0, 0);
    pair.expect([one, two], 200_000 * CLOCKS, "player one changing alone")?;

    // Port 1 unplugged: player one goes, every wire with it; player two
    // stays and keeps reporting.
    let _gone = pair.unplug(0);
    pair.expect([NOBODY, two], 200_000 * CLOCKS, "port 1 unplugged")?;
    let polls_after = tokens_on(&pair.ports[1].phy, PID_IN, 2, 1);
    pair.root(1)
        .behind(2)
        .set_report(&pad_report(0x80, 0x80, 1 << 0, HAT_NONE));
    let two = pad_player(X, 0, 0);
    pair.expect(
        [NOBODY, two],
        200_000 * CLOCKS,
        "player two with port 1 empty",
    )?;
    if tokens_on(&pair.ports[1].phy, PID_IN, 2, 1) <= polls_after {
        return Err("port 2 stopped polling when port 1 was unplugged".to_owned());
    }

    // Port 1 again, with a new pad.
    pair.ports[0].phy.root = Some(gamepad());
    pair.expect([idle, two], 1_500_000 * CLOCKS, "port 1 plugged in again")?;
    pair.root(0)
        .set_report(&pad_report(0x00, 0xFF, 1 << 3, HAT_NONE));
    let one = pad_player(Y | LEFT | DOWN, -128, 127);
    pair.expect([one, two], 200_000 * CLOCKS, "port 1's new pad")?;

    if pair.p2_gaps != 0 {
        return Err(format!(
            "player two was absent for {} console clocks while port 1 came and went",
            pair.p2_gaps
        ));
    }
    let complaints = pair.complaints();
    if !complaints.is_empty() {
        return Err(format!(
            "the bus was misused:\n  {}",
            complaints.join("\n  ")
        ));
    }
    Ok(())
}

/// Two pads on two ports, each its own player, through the console's
/// clock: `two_players` above, on the block as it is.
#[test]
fn two_pads_on_two_ports_are_two_players() {
    let design = pads_design(&[]);
    let mut pair = Pair::new(&design);
    if let Err(e) = two_players(&mut pair) {
        panic!("{e}");
    }
}

/// The same story against `usb_hid_pads` with its two players' outputs
/// exchanged — the wiring mistake a two-port top is likeliest to have.
/// Both pads still enumerate and every report still arrives, on the other
/// player; the story must fail.
#[test]
fn two_players_exchanged_are_caught() {
    let design = pads_design(&[
        (".q     (p1_out)", ".q     (p2_tmp)"),
        (".q     (p2_out)", ".q     (p1_out)"),
        (".q     (p2_tmp)", ".q     (p2_out)"),
    ]);
    let mut pair = Pair::new(&design);
    let e = two_players(&mut pair).expect_err("the players were exchanged and the story passed");
    assert!(
        e.starts_with("the first reports"),
        "failed, but not where the players differ: {e}"
    );
}

/// `usb_hid_pad_xfer` alone, which is the one part of `usb_hid_pads`
/// that is not `usb_hid_host`: a bundle changed in one clock and read in
/// another, unrelated to it. Sixty pairs of changes a cycle apart —
/// closer together than a crossing takes — each pair after a quiet of
/// twenty-five cycles, which moves it against the far clock. Every value the
/// far side shows must be one the near side had, in the order it had
/// them, and at the end of every quiet the far side must show the near
/// side's last value.
///
/// What this cannot catch: a torn bundle. A simulation has no
/// metastability and no skew, so the far side reading a value while it
/// changes is a clean read of the old or the new value here, whatever the
/// handshake does. That is argued from the RTL — `hold` changes only
/// while the toggles agree — and not tested.
fn crossing_story(design: &Design) -> Result<(), String> {
    enum Act {
        Change(u64),
        Wait(u64),
        Check,
    }
    let mut seed = 0x2545_F491_u64;
    let mut next = || {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        seed >> 33
    };
    let mut acts = VecDeque::new();
    let mut value = 0_u64;
    for _ in 0..60 {
        for _ in 0..2 {
            value = (value + 1 + next() % 0xFFFE) & 0xFFFF;
            acts.push_back(Act::Change(value));
            acts.push_back(Act::Wait(0));
        }
        acts.push_back(Act::Wait(25));
        acts.push_back(Act::Check);
    }

    let mut sim = Simulator::new(design, SimOptions::default()).unwrap_or_else(|d| {
        panic!(
            "usb_hid_pad_xfer cannot be simulated: {} problem(s)",
            d.len()
        )
    });
    let top = sim.top_name().to_owned();
    let pin = |sim: &Simulator<'_>, name: &str| {
        sim.net(&format!("{top}.{name}"))
            .unwrap_or_else(|| panic!("no net `{name}`"))
    };
    let (rst_n, sclk, d, dclk, q) = (
        pin(&sim, "rst_n"),
        pin(&sim, "sclk"),
        pin(&sim, "d"),
        pin(&sim, "dclk"),
        pin(&sim, "q"),
    );
    let (s_half, d_half) = (500_u64, 777_u64);
    sim.set(sclk, bit(false));
    sim.set(dclk, bit(false));
    sim.set(d, Logic::from_u64(0, 16));
    sim.set(rst_n, bit(false));
    sim.run_for(2000);
    sim.set(rst_n, bit(true));
    let (mut now, mut s_next, mut d_next) = (2000_u64, 2000 + s_half, 2000 + d_half);
    let (mut s_high, mut d_high) = (false, false);

    // The near side's values, in order, and how far into them the far
    // side has come.
    let mut history: Vec<u64> = vec![0];
    let mut seen_at = 0_usize;
    let mut seen = 0_u64;
    let mut checks = 0;
    let mut waiting = 0_u64;
    while !acts.is_empty() {
        let t = s_next.min(d_next);
        sim.run_for(t - now);
        now = t;
        if s_next == t {
            s_high = !s_high;
            sim.set(sclk, bit(s_high));
            s_next += s_half;
            // The near side's input moves on its clock's falling edge.
            if !s_high {
                if waiting > 0 {
                    waiting -= 1;
                } else {
                    while let Some(act) = acts.pop_front() {
                        match act {
                            Act::Change(v) => {
                                history.push(v);
                                sim.set(d, Logic::from_u64(v, 16));
                            }
                            Act::Wait(n) => {
                                waiting = n;
                                break;
                            }
                            Act::Check => {
                                let last = *history.last().expect("one at least");
                                if seen != last {
                                    return Err(format!(
                                        "after a quiet the near side has {last:#06x} and \
                                         the far side shows {seen:#06x}"
                                    ));
                                }
                                checks += 1;
                                break;
                            }
                        }
                    }
                }
            }
        }
        if d_next == t {
            d_high = !d_high;
            sim.set(dclk, bit(d_high));
            d_next += d_half;
            if !d_high {
                let shown = sim
                    .get(q)
                    .to_u64()
                    .ok_or_else(|| "q holds x or z".to_owned())?;
                if shown != seen {
                    match history[seen_at..].iter().position(|v| *v == shown) {
                        Some(k) => seen_at += k,
                        None => {
                            return Err(format!(
                                "the far side showed {shown:#06x}, which the near side \
                                 did not have after {seen:#06x}"
                            ));
                        }
                    }
                    seen = shown;
                }
            }
        }
    }
    assert_eq!(checks, 60, "the story ran to its end");
    Ok(())
}

fn xfer_design(faults: &[(&str, &str)]) -> Design {
    let mut sources = SOURCES.to_vec();
    sources.push("ip/usb/usb_hid_host/rtl/usb_hid_pads.v");
    elaborate_top(&sources, "usb_hid_pad_xfer", &[("W", "16")], faults)
}

#[test]
fn the_crossing_delivers_every_value_in_order_and_the_last_one() {
    if let Err(e) = crossing_story(&xfer_design(&[])) {
        panic!("{e}");
    }
}

/// The handshake with its wait taken out: the near side changes `hold`
/// and toggles whenever its input changes, acknowledged or not. Two
/// changes close together are two toggles the far side can see as none,
/// and the last value is lost.
#[test]
fn a_crossing_that_does_not_wait_for_its_acknowledge_is_caught() {
    let design = xfer_design(&[(
        "if (req == ack_sync[1] && d != hold) begin",
        "if (d != hold) begin",
    )]);
    let e = crossing_story(&design).expect_err("the handshake without its acknowledge passed");
    assert!(
        e.contains("after a quiet"),
        "failed, but not by losing a value: {e}"
    );
}
