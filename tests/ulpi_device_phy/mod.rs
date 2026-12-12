//! A ULPI transceiver in **peripheral** use and the host on the other side
//! of it, for the tests of blocks that are a device's Link.
//!
//! Shared by `tests/ip_usb_ulpi_link.rs` (the Link's pull-up control and
//! its VBUS and LineState outputs), `tests/ip_usb_device_regs.rs` (the
//! register-mapped device controller) and `tests/rv64_soc_usb.rs` (that
//! controller under a processor running the device stack).
//!
//! # What it is, and what it is not
//!
//! * **It is at the ULPI bus and not at the pair.** `tests/ip_library.rs`
//!   holds `usb_ulpi_link` to a transceiver model that recovers a bit clock
//!   off D+ and D-, and `ip/usb/usb_device_ulpi/README.md` §11 is that Link
//!   on a part. This file does not repeat either: its transceiver hands the
//!   Link whole bytes and takes whole bytes back, at the rate a full-speed
//!   pair carries them — one byte every forty clocks of 60 MHz — with the
//!   turnaround cycles, the receive commands between the bytes and the
//!   end of packet where a Microchip USB334x puts them (DS00002646A
//!   §6.3.1: RxActive is not withdrawn until the pair is back at idle).
//!   Bit stuffing, NRZI and SYNC are not here, so nothing here can find a
//!   fault in them.
//! * **The transceiver checks the Link as well as answering it.** The
//!   Link driving the bus while `dir` is high, `stp` while the bus is not
//!   its own, a byte on an idle bus that is no command, a register write
//!   not ended by `stp`, a transmit begun while a packet is still on the
//!   pair, and above all **when an answer comes**: ULPI 1.1 Table 10 gives
//!   a full-speed Link 7 to 18 clocks from the receive command that
//!   reports the pair back at J to its transmit command. Each is recorded
//!   in [`Phy::problems`], and a test ends by asserting there are none.
//! * **The pull-up is the register and not a flag.** The host sees a
//!   device only while Function Control says full speed, TermSelect = 1
//!   and OpMode = 00, and the pair takes [`Phy::charge`] clocks to reach J
//!   after that is written, which is what a Link's start-up has to wait
//!   out.
//! * **The CRCs are computed a second way** from the HDL's: the shift
//!   registers of USB 2.0 §8.3.5 bit by bit, most significant bit first,
//!   where the HDL's are reflected and a byte at a time.
//!   [`packet_arithmetic`] holds them to the values the specification
//!   fixes, and every file that uses this module runs it as a test.
//!
//! The host is ordinary blocking code over [`Wire`], the one thing a test
//! bench has to provide: a clock of the transceiver's. A device that
//! answers NAK is asked again, so the same host drives a device whose
//! other side is a test writing registers between transactions, and one
//! whose other side is a processor running at its own pace.

#![allow(dead_code)]
#![allow(unreachable_pub)]
#![allow(
    clippy::cast_possible_truncation,
    reason = "models of hardware fields: every narrowing cast here is the field width the hardware has"
)]

use std::collections::VecDeque;
use std::fs;
use std::path::Path;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

// ---------------------------------------------------------------------------
// The design
// ---------------------------------------------------------------------------

/// `sources` elaborated with `top` as the top, after each of `faults` — a
/// text and what it becomes — has been applied to them. A fault must match
/// exactly once, so that one that no longer applies fails loudly instead
/// of testing nothing.
pub fn elaborate_top(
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

// ---------------------------------------------------------------------------
// Packets
// ---------------------------------------------------------------------------

pub const PID_OUT: u8 = 0x1;
pub const PID_ACK: u8 = 0x2;
pub const PID_DATA0: u8 = 0x3;
pub const PID_SOF: u8 = 0x5;
pub const PID_IN: u8 = 0x9;
pub const PID_NAK: u8 = 0xA;
pub const PID_DATA1: u8 = 0xB;
pub const PID_SETUP: u8 = 0xD;
pub const PID_STALL: u8 = 0xE;

/// A PID as the byte on the wire: the four bits and their complement
/// (USB 2.0 §8.3.1).
pub fn pid_byte(pid: u8) -> u8 {
    ((!pid & 0xF) << 4) | (pid & 0xF)
}

/// The CRC5 of a token's eleven bits (USB 2.0 §8.3.5.1): five ones, the
/// bits in the order they are sent, the generator `00101`, the remainder
/// inverted and sent most significant bit first.
pub fn crc5(field: u16) -> u8 {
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

/// The CRC16 of a data packet's payload (§8.3.5.2), the same way.
pub fn crc16(payload: &[u8]) -> u16 {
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

pub fn token(pid: u8, addr: u8, endp: u8) -> Vec<u8> {
    let field = u16::from(addr & 0x7F) | (u16::from(endp & 0xF) << 7);
    let both = field | (u16::from(crc5(field)) << 11);
    vec![pid_byte(pid), both as u8, (both >> 8) as u8]
}

/// A start of frame: the same shape as a token, the eleven bits a frame
/// number (§8.4.3).
pub fn sof(frame: u16) -> Vec<u8> {
    let field = frame & 0x7FF;
    let both = field | (u16::from(crc5(field)) << 11);
    vec![pid_byte(PID_SOF), both as u8, (both >> 8) as u8]
}

pub fn data_packet(pid: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![pid_byte(pid)];
    out.extend_from_slice(payload);
    let crc = crc16(payload);
    out.push(crc as u8);
    out.push((crc >> 8) as u8);
    out
}

pub fn handshake(pid: u8) -> Vec<u8> {
    vec![pid_byte(pid)]
}

/// What a device sent, taken apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// A data packet whose CRC16 checks: its PID and payload.
    Data(u8, Vec<u8>),
    /// ACK, NAK or STALL.
    Handshake(u8),
    /// Anything else, as it came.
    Broken(Vec<u8>),
}

pub fn parse(bytes: &[u8]) -> Answer {
    let Some(&first) = bytes.first() else {
        return Answer::Broken(Vec::new());
    };
    let pid = first & 0xF;
    if first != pid_byte(pid) {
        return Answer::Broken(bytes.to_vec());
    }
    match pid {
        PID_ACK | PID_NAK | PID_STALL if bytes.len() == 1 => Answer::Handshake(pid),
        PID_DATA0 | PID_DATA1 if bytes.len() >= 3 => {
            let payload = &bytes[1..bytes.len() - 2];
            let crc = u16::from(bytes[bytes.len() - 2]) | (u16::from(bytes[bytes.len() - 1]) << 8);
            if crc == crc16(payload) {
                Answer::Data(pid, payload.to_vec())
            } else {
                Answer::Broken(bytes.to_vec())
            }
        }
        _ => Answer::Broken(bytes.to_vec()),
    }
}

/// USB 2.0 prints no table of check values, but it fixes what pins the
/// arithmetic: the residual a correct packet leaves in the receiver —
/// "01100B" for a token and "1000000000001101B" for data (§8.3.5.1,
/// §8.3.5.2) — and, by construction, the CRC16 of no bytes, sixteen zeros.
/// The SETUP token to address 0, endpoint 0 is `2D 00 10`, which
/// `tests/ip_library.rs` holds its own host to by another implementation.
pub fn packet_arithmetic() {
    assert_eq!(token(PID_SETUP, 0, 0), vec![0x2D, 0x00, 0x10]);
    assert_eq!(data_packet(PID_DATA1, &[]), vec![0x4B, 0x00, 0x00]);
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
    for field in [0u16, 0x001, 0x715, 0x7FF, 0x2AA] {
        assert_eq!(residual5(field, crc5(field)), 0b01100, "field {field:#x}");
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
    for payload in [&[][..], &[0x00], &[0x80, 0x06, 0x00, 0x01, 0, 0, 0x40, 0]] {
        let packet = data_packet(PID_DATA0, payload);
        assert_eq!(
            residual16(&packet[1..]),
            0b1000_0000_0000_1101,
            "{payload:02x?}"
        );
    }
}

// ---------------------------------------------------------------------------
// The transceiver
// ---------------------------------------------------------------------------

/// What the Link drives in a cycle.
#[derive(Clone, Copy, Debug, Default)]
pub struct LinkOut {
    pub data: u8,
    pub oe: bool,
    pub stp: bool,
    pub rst_n: bool,
}

pub const REG_FUNC_CTRL: u8 = 0x04;
pub const REG_OTG_CTRL: u8 = 0x0A;
pub const REG_DEBUG: u8 = 0x15;

/// LineState, D+ in bit 0.
pub const LINE_SE0: u8 = 0b00;
pub const LINE_J: u8 = 0b01;
pub const LINE_K: u8 = 0b10;

/// Clocks of 60 MHz in a full-speed bit, and in a byte.
pub const BIT: u64 = 5;
pub const BYTE: u64 = 8 * BIT;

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
    /// The Link's packet: the command taken, then its bytes, one a
    /// `tx_pace`. `wait` is the clocks until `nxt` again, and `command`
    /// that the `nxt` now on the bus is the one that takes the transmit
    /// command itself, which is no byte of the packet.
    Transmit {
        wait: u64,
        command: bool,
    },
    /// A receive command on its own: the turnaround, then the byte.
    Command(u8),
    CommandOut,
    /// A packet from the host.
    Receive {
        bytes: Vec<u8>,
        next: usize,
        gap: u64,
        tail: u64,
        error: bool,
    },
    ReceiveEnd,
}

/// A packet the host has queued.
struct HostPacket {
    bytes: Vec<u8>,
    /// Clocks the pair must have been idle before it starts.
    gap: u64,
    /// The transceiver reports RxError in the middle of it.
    error: bool,
}

pub struct Phy {
    // What the transceiver drives in the cycle to come.
    pub dir: bool,
    pub nxt: bool,
    pub data: u8,

    state: PhyState,
    pub regs: [u8; 64],
    pub now: u64,

    /// VbusState as the receive commands carry it: 0b11 is VBUS valid.
    pub vbus: u8,
    /// The host holds the pair at SE0: a bus reset.
    pub host_se0: bool,
    /// The host holds the pair at K: a resume.
    pub host_k: bool,
    /// Clocks the pair takes to reach J once the pull-up is on.
    pub charge: u64,
    /// Clocks between the bytes a transmit takes: a full-speed byte.
    pub tx_pace: u64,
    /// Clocks by which the report of J after a host's packet is late: the
    /// receive command that ends the packet says SE0, and the one that
    /// says J comes this much after it. 0 is a transceiver that ends the
    /// packet with J.
    pub late_j: u64,
    j_from: u64,
    awaiting_j: bool,
    pulled_since: Option<u64>,

    /// The status the Link was last told: LineState and VbusState.
    told: u8,
    commands: VecDeque<u8>,

    tx: Vec<u8>,
    /// The Link's packet is on the pair until this clock.
    wire_until: u64,
    /// The pair has been nobody's since this clock.
    pub free_since: u64,
    host_queue: VecDeque<HostPacket>,
    /// When the receive command that ended the host's last packet was on
    /// the bus: an answer is timed from it.
    owed: Option<u64>,
    /// A transmit command has been taken since the host's last packet.
    pub answering: bool,

    /// Every packet the Link sent, and the clock its `stp` came in.
    pub sent: Vec<(u64, Vec<u8>)>,
    /// Every register write, in order.
    pub writes: Vec<(u8, u8)>,
    /// Times the reset pin went low.
    pub pin_resets: u64,
    was_rst_n: bool,
    /// Commands the Link was driving when the transceiver took the bus.
    pub interrupted: u64,
    /// Clocks from the end of a host packet to the transmit command.
    pub answer_delays: Vec<u64>,
    pub problems: Vec<String>,
    /// Do not check the Link's pins: the block is being held off the bus.
    pub released: bool,
}

impl Default for Phy {
    fn default() -> Self {
        Phy::new()
    }
}

impl Phy {
    pub fn new() -> Phy {
        Phy {
            dir: false,
            nxt: false,
            data: 0,
            state: PhyState::Idle,
            regs: Phy::reset_regs(),
            now: 0,
            vbus: 0b11,
            host_se0: false,
            host_k: false,
            charge: 60,
            tx_pace: BYTE,
            late_j: 0,
            j_from: 0,
            awaiting_j: false,
            pulled_since: None,
            told: 0,
            commands: VecDeque::new(),
            tx: Vec::new(),
            wire_until: 0,
            free_since: 0,
            host_queue: VecDeque::new(),
            owed: None,
            answering: false,
            sent: Vec::new(),
            writes: Vec::new(),
            pin_resets: 0,
            was_rst_n: true,
            interrupted: 0,
            answer_delays: Vec::new(),
            problems: Vec::new(),
            released: false,
        }
    }

    /// The register file after a reset: the identifiers of a USB3343, and
    /// Function Control and OTG Control at their reset values (ULPI 1.1
    /// §4.2.2, §4.2.4): full speed, no pull-up, both pull-downs on.
    fn reset_regs() -> [u8; 64] {
        let mut regs = [0u8; 64];
        regs[0] = 0x24;
        regs[1] = 0x04;
        regs[2] = 0x09;
        regs[3] = 0x00;
        regs[usize::from(REG_FUNC_CTRL)] = 0x41;
        regs[usize::from(REG_OTG_CTRL)] = 0x06;
        regs
    }

    pub fn func_ctrl(&self) -> u8 {
        self.regs[usize::from(REG_FUNC_CTRL)]
    }

    /// The 1.5 kOhm pull-up on D+ is connected: full speed, TermSelect and
    /// normal operation (ULPI 1.1 Table 41).
    pub fn pulled_up(&self) -> bool {
        self.func_ctrl() & 0x1F == 0x05
    }

    /// The pair with nobody sending a packet.
    pub fn line(&self) -> u8 {
        if self.now < self.wire_until {
            // The Link's own packet: K and J by turns, then the SE0 of its
            // end. One K stands for all of it.
            if self.now + 2 * BIT >= self.wire_until {
                LINE_SE0
            } else {
                LINE_K
            }
        } else if self.host_se0 || self.now < self.j_from {
            LINE_SE0
        } else if self.host_k {
            LINE_K
        } else if self
            .pulled_since
            .is_some_and(|t| self.now >= t + self.charge)
        {
            LINE_J
        } else {
            LINE_SE0
        }
    }

    fn status(&self) -> u8 {
        self.line() | (self.vbus << 2)
    }

    /// A receive command: LineState, VbusState and the receive event
    /// (ULPI 1.1 Table 7).
    fn rx_cmd(&self, line: u8, event: u8) -> u8 {
        line | (self.vbus << 2) | (event << 4)
    }

    /// Whether everything the host queued has been delivered.
    pub fn delivered(&self) -> bool {
        self.host_queue.is_empty()
            && !matches!(self.state, PhyState::Receive { .. } | PhyState::ReceiveEnd)
    }

    /// Whether the Link's last packet has left the pair.
    pub fn wire_free(&self) -> bool {
        self.now >= self.wire_until && !matches!(self.state, PhyState::Transmit { .. })
    }

    /// Queues a packet from the host, to start `gap` clocks after the pair
    /// is next idle.
    pub fn host_send(&mut self, bytes: &[u8], gap: u64) {
        self.host_queue.push_back(HostPacket {
            bytes: bytes.to_vec(),
            gap,
            error: false,
        });
    }

    /// The same, with the transceiver reporting RxError inside it.
    pub fn host_send_error(&mut self, bytes: &[u8], gap: u64) {
        self.host_queue.push_back(HostPacket {
            bytes: bytes.to_vec(),
            gap,
            error: true,
        });
    }

    fn power_on(&mut self) {
        self.regs = Phy::reset_regs();
        self.state = PhyState::Idle;
        self.dir = false;
        self.nxt = false;
        self.data = 0;
        self.commands.clear();
        self.pulled_since = None;
        self.tx.clear();
        self.told = 0;
    }

    pub fn step(&mut self, link: &LinkOut) {
        self.now += 1;

        if !self.released {
            if link.oe == self.dir {
                self.problems.push(format!(
                    "at clock {} the Link's output enable was {} with dir {}",
                    self.now, link.oe, self.dir
                ));
            }
            if link.stp && self.dir {
                self.problems
                    .push(format!("at clock {} stp with dir high", self.now));
            }
        }

        if !link.rst_n {
            if self.was_rst_n {
                self.pin_resets += 1;
            }
            self.was_rst_n = false;
            self.power_on();
            return;
        }
        self.was_rst_n = true;

        // The pull-up, and how long it has been on.
        if self.pulled_up() {
            if self.pulled_since.is_none() {
                self.pulled_since = Some(self.now);
            }
        } else {
            self.pulled_since = None;
        }

        // Anything the Link has not been told is a receive command owed —
        // except during a packet from the host, whose own receive commands
        // carry it.
        let receiving = matches!(self.state, PhyState::Receive { .. } | PhyState::ReceiveEnd);
        if !receiving && self.status() != self.told && self.commands.is_empty() {
            let status = self.status();
            self.commands.push_back(status);
        }
        if self.now == self.wire_until {
            self.free_since = self.now;
        }

        let command = if link.oe { link.data } else { 0 };
        match std::mem::replace(&mut self.state, PhyState::Idle) {
            PhyState::Idle => self.idle(command),
            PhyState::Turn => {}
            PhyState::Resetting(left) => {
                if left == 0 {
                    self.dir = false;
                    self.state = PhyState::Turn;
                    // "the PHY must immediately re-assert dir and send an
                    // RX CMD update to the Link" (ULPI 1.1 §3.5).
                    let status = self.status();
                    self.commands.push_front(status);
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
                if receiving {
                    self.free_since = self.now;
                }
            }
            PhyState::Transmit { wait, command } => {
                if link.stp {
                    self.nxt = false;
                    self.transmitted();
                } else {
                    // The byte the Link held while `nxt` was high.
                    if self.nxt && !command {
                        self.tx.push(link.data);
                    }
                    if self.tx.len() > 67 {
                        // The PID, 64 bytes and the CRC16, and no more.
                        self.problems.push("a transmit that never ended".into());
                        self.nxt = false;
                    } else if wait == 0 {
                        self.nxt = true;
                        self.state = PhyState::Transmit {
                            wait: self.tx_pace - 1,
                            command: false,
                        };
                    } else {
                        self.nxt = false;
                        self.state = PhyState::Transmit {
                            wait: wait - 1,
                            command: false,
                        };
                    }
                }
            }
            PhyState::Command(command) => {
                self.data = command;
                self.told = command & 0x0F;
                if self.awaiting_j && command & 0x03 == LINE_J {
                    // The late report of J: an answer is timed from here.
                    self.awaiting_j = false;
                    self.owed = Some(self.now + 1);
                }
                self.state = PhyState::CommandOut;
            }
            PhyState::Receive {
                bytes,
                next,
                gap,
                tail,
                error,
            } => {
                if gap > 0 {
                    self.nxt = false;
                    // RxError once, half way through, if this packet is
                    // to have one; RxActive otherwise.
                    let event = if error && next == bytes.len().div_ceil(2) && gap == BYTE / 2 {
                        0b11
                    } else {
                        0b01
                    };
                    self.data = self.rx_cmd(LINE_K, event);
                    self.state = PhyState::Receive {
                        bytes,
                        next,
                        gap: gap - 1,
                        tail,
                        error,
                    };
                } else if next < bytes.len() {
                    self.nxt = true;
                    self.data = bytes[next];
                    self.state = PhyState::Receive {
                        bytes,
                        next: next + 1,
                        gap: BYTE - 1,
                        tail,
                        error,
                    };
                } else if tail > 0 {
                    // The end of packet: two bit times of SE0, RxActive
                    // still up until the pair is idle again.
                    self.nxt = false;
                    self.data = self.rx_cmd(LINE_SE0, 0b01);
                    self.state = PhyState::Receive {
                        bytes,
                        next,
                        gap,
                        tail: tail - 1,
                        error,
                    };
                } else {
                    if self.late_j > 0 {
                        self.j_from = self.now + self.late_j;
                    }
                    let line = self.line();
                    self.nxt = false;
                    self.data = self.rx_cmd(line, 0b00);
                    self.told = self.data & 0x0F;
                    self.awaiting_j = line != LINE_J;
                    self.owed = if self.awaiting_j {
                        None
                    } else {
                        Some(self.now + 1)
                    };
                    self.answering = false;
                    self.state = PhyState::ReceiveEnd;
                }
            }
        }
    }

    fn idle(&mut self, command: u8) {
        let host_ready = self
            .host_queue
            .front()
            .is_some_and(|p| self.now >= self.wire_until && self.now >= self.free_since + p.gap);
        if host_ready {
            // A packet from the host outranks everything: `dir` and `nxt`
            // together (ULPI 1.1 §3.8.2.4). A command the Link was driving
            // is lost, and the Link's to retry.
            let packet = self.host_queue.pop_front().expect("it is there");
            self.interrupted += u64::from(command != 0);
            self.owed = None;
            self.dir = true;
            self.nxt = true;
            self.data = 0;
            self.state = PhyState::Receive {
                bytes: packet.bytes,
                next: 0,
                gap: BYTE - 1,
                tail: 2 * BIT,
                error: packet.error,
            };
        } else if let Some(status) = self.commands.pop_front() {
            // A receive command outranks the Link's command too
            // (§3.8.1.3), which aborts it.
            self.interrupted += u64::from(command != 0);
            self.dir = true;
            self.nxt = false;
            self.data = 0;
            self.state = PhyState::Command(status);
        } else if command != 0 {
            match command >> 6 {
                0b10 => {
                    self.nxt = true;
                    self.state = PhyState::WriteCommand(command & 0x3F);
                }
                0b11 => {
                    self.nxt = true;
                    self.state = PhyState::ReadCommand(command & 0x3F);
                }
                0b01 if command & 0x30 == 0 => self.transmit_command(command & 0xF),
                _ => self
                    .problems
                    .push(format!("{command:#04x} on an idle bus is no command")),
            }
        }
    }

    fn transmit_command(&mut self, pid: u8) {
        if self.now < self.wire_until {
            self.problems.push(format!(
                "a transmit command at clock {} with the last packet still on the pair",
                self.now
            ));
        }
        match self.owed.take() {
            Some(since) => {
                // ULPI 1.1 Table 10, receive to transmit, full speed.
                let delay = self.now - since;
                self.answer_delays.push(delay);
                if !(7..=18).contains(&delay) {
                    self.problems.push(format!(
                        "an answer {delay} clocks after the packet it answers, outside 7..=18"
                    ));
                }
            }
            None => self.problems.push(format!(
                "a transmit command at clock {} that answers nothing",
                self.now
            )),
        }
        if !self.pulled_up() {
            self.problems.push(format!(
                "a packet sent with Function Control at {:#04x}",
                self.func_ctrl()
            ));
        }
        self.answering = true;
        self.tx = vec![pid_byte(pid)];
        self.nxt = true;
        // The SYNC goes out first: a byte's time before the first byte of
        // the packet is asked for.
        self.state = PhyState::Transmit {
            wait: self.tx_pace - 1,
            command: true,
        };
    }

    /// The Link ended its packet with `stp`.
    fn transmitted(&mut self) {
        let bytes = std::mem::take(&mut self.tx);
        // The last byte and the three bit times of the end of packet are
        // still to go out.
        self.wire_until = self.now + BYTE + 3 * BIT;
        self.sent.push((self.now, bytes));
    }
}

// ---------------------------------------------------------------------------
// The host
// ---------------------------------------------------------------------------

/// A bench: the block and a [`Phy`], clocked together.
pub trait Wire {
    /// One clock of the transceiver's.
    fn cycle(&mut self);
    fn phy(&mut self) -> &mut Phy;
}

/// Clocks between a host's token and its data packet, and between a
/// device's packet and the host's next: three bit times and some.
pub const HOST_GAP: u64 = 3 * BIT;
pub const HOST_NEXT: u64 = 6 * BIT;

/// How long a host waits for an answer to begin: 18 bit times (USB 2.0
/// §7.1.19.1) from the end of its packet.
pub const HOST_TIMEOUT: u64 = 18 * BIT;

/// Runs until everything queued has been delivered to the Link.
pub fn deliver(w: &mut impl Wire) {
    for _ in 0..200_000 {
        if w.phy().delivered() {
            return;
        }
        w.cycle();
    }
    panic!("the host's packet was never delivered");
}

/// Sends `packets` back to back and waits for what the device answers:
/// `None` if nothing began within the host's timeout.
pub fn exchange(w: &mut impl Wire, packets: &[Vec<u8>]) -> Option<Answer> {
    for (i, packet) in packets.iter().enumerate() {
        let gap = if i == 0 { HOST_NEXT } else { HOST_GAP };
        w.phy().host_send(packet, gap);
    }
    await_answer(w)
}

/// Waits for the answer to what was queued.
pub fn await_answer(w: &mut impl Wire) -> Option<Answer> {
    let had = w.phy().sent.len();
    deliver(w);
    let end = w.phy().now;
    loop {
        w.cycle();
        let phy = w.phy();
        if phy.sent.len() > had && phy.wire_free() {
            return Some(parse(&phy.sent[had].1.clone()));
        }
        if !phy.answering && phy.now > end + HOST_TIMEOUT {
            return None;
        }
        assert!(phy.now < end + 20_000, "an answer that began never ended");
    }
}

/// The host's ACK of a data packet the device sent.
pub fn ack(w: &mut impl Wire) {
    w.phy().host_send(&handshake(PID_ACK), HOST_GAP);
    deliver(w);
}

/// A SETUP transaction. The device's handshake, if any.
pub fn setup(w: &mut impl Wire, addr: u8, request: &[u8; 8]) -> Option<Answer> {
    exchange(
        w,
        &[token(PID_SETUP, addr, 0), data_packet(PID_DATA0, request)],
    )
}

/// An OUT transaction with the data PID given.
pub fn out(w: &mut impl Wire, addr: u8, endp: u8, pid: u8, payload: &[u8]) -> Option<Answer> {
    exchange(w, &[token(PID_OUT, addr, endp), data_packet(pid, payload)])
}

/// An IN transaction, the host's ACK sent if a good data packet came.
pub fn in_(w: &mut impl Wire, addr: u8, endp: u8) -> Option<Answer> {
    let answer = exchange(w, &[token(PID_IN, addr, endp)]);
    if matches!(answer, Some(Answer::Data(..))) {
        ack(w);
    }
    answer
}

/// An IN transaction whose data packet the host does not acknowledge, as
/// if it had arrived broken.
pub fn in_unacked(w: &mut impl Wire, addr: u8, endp: u8) -> Option<Answer> {
    exchange(w, &[token(PID_IN, addr, endp)])
}

/// What a transfer came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    Stall,
    /// No answer at all, three times running.
    Silent,
    /// NAK for longer than the host was willing to ask.
    Nak,
    /// A data packet with the toggle the host was not expecting, or
    /// something that is no answer to this transaction.
    Protocol(String),
}

/// A host with an address for its device and the bulk toggles to keep.
pub struct Host {
    pub addr: u8,
    /// The next data PID of each bulk direction: OUT, IN.
    pub out_pid: u8,
    pub in_pid: u8,
    /// Transactions answered NAK, counted.
    pub naks: u64,
    /// How many times one transaction is asked again while it says NAK.
    pub patience: u32,
    /// Clocks between two attempts of a transaction that said NAK.
    pub nak_wait: u64,
}

impl Default for Host {
    fn default() -> Self {
        Host::new()
    }
}

impl Host {
    pub fn new() -> Host {
        Host {
            addr: 0,
            out_pid: PID_DATA0,
            in_pid: PID_DATA0,
            naks: 0,
            patience: 2000,
            nak_wait: 200,
        }
    }

    fn other(pid: u8) -> u8 {
        if pid == PID_DATA0 {
            PID_DATA1
        } else {
            PID_DATA0
        }
    }

    fn rest(w: &mut impl Wire, clocks: u64) {
        for _ in 0..clocks {
            w.cycle();
        }
    }

    /// One OUT transaction, asked again while it says NAK and three times
    /// if it says nothing.
    fn out_patient(
        &mut self,
        w: &mut impl Wire,
        endp: u8,
        pid: u8,
        payload: &[u8],
    ) -> Result<(), Failure> {
        let mut silent = 0;
        for _ in 0..self.patience {
            match out(w, self.addr, endp, pid, payload) {
                Some(Answer::Handshake(PID_ACK)) => return Ok(()),
                Some(Answer::Handshake(PID_STALL)) => return Err(Failure::Stall),
                Some(Answer::Handshake(PID_NAK)) => {
                    self.naks += 1;
                    Host::rest(w, self.nak_wait);
                }
                None => {
                    silent += 1;
                    if silent == 3 {
                        return Err(Failure::Silent);
                    }
                }
                Some(other) => return Err(Failure::Protocol(format!("OUT answered {other:?}"))),
            }
        }
        Err(Failure::Nak)
    }

    /// One IN transaction, the same way. The payload, with its PID.
    fn in_patient(&mut self, w: &mut impl Wire, endp: u8) -> Result<(u8, Vec<u8>), Failure> {
        let mut silent = 0;
        for _ in 0..self.patience {
            match in_(w, self.addr, endp) {
                Some(Answer::Data(pid, payload)) => return Ok((pid, payload)),
                Some(Answer::Handshake(PID_STALL)) => return Err(Failure::Stall),
                Some(Answer::Handshake(PID_NAK)) => {
                    self.naks += 1;
                    Host::rest(w, self.nak_wait);
                }
                None => {
                    silent += 1;
                    if silent == 3 {
                        return Err(Failure::Silent);
                    }
                }
                Some(other) => return Err(Failure::Protocol(format!("IN answered {other:?}"))),
            }
        }
        Err(Failure::Nak)
    }

    fn setup_stage(&mut self, w: &mut impl Wire, request: &[u8; 8]) -> Result<(), Failure> {
        for _ in 0..3 {
            match setup(w, self.addr, request) {
                Some(Answer::Handshake(PID_ACK)) => return Ok(()),
                None => {}
                Some(other) => {
                    return Err(Failure::Protocol(format!("SETUP answered {other:?}")));
                }
            }
        }
        Err(Failure::Silent)
    }

    /// A control transfer with an IN data stage (USB 2.0 §8.5.3): SETUP,
    /// IN transactions from DATA1 until a short packet or `wLength`
    /// bytes, and a zero-length OUT with DATA1 as the status stage.
    pub fn control_in(&mut self, w: &mut impl Wire, request: &[u8; 8]) -> Result<Vec<u8>, Failure> {
        let want = usize::from(u16::from_le_bytes([request[6], request[7]]));
        self.setup_stage(w, request)?;
        let mut data = Vec::new();
        let mut pid = PID_DATA1;
        while data.len() < want {
            let (got, payload) = self.in_patient(w, 0)?;
            if got != pid {
                return Err(Failure::Protocol(format!(
                    "the data stage sent PID {got:#x} where {pid:#x} was due"
                )));
            }
            pid = Host::other(pid);
            let short = payload.len() < 64;
            data.extend_from_slice(&payload);
            if short {
                break;
            }
        }
        self.out_patient(w, 0, PID_DATA1, &[])?;
        Ok(data)
    }

    /// A control transfer with an OUT data stage or none: SETUP, OUT
    /// transactions from DATA1, and a zero-length IN with DATA1 as the
    /// status stage.
    pub fn control_out(
        &mut self,
        w: &mut impl Wire,
        request: &[u8; 8],
        data: &[u8],
    ) -> Result<(), Failure> {
        self.setup_stage(w, request)?;
        let mut pid = PID_DATA1;
        for chunk in data.chunks(64) {
            self.out_patient(w, 0, pid, chunk)?;
            pid = Host::other(pid);
        }
        let (got, payload) = self.in_patient(w, 0)?;
        if got != PID_DATA1 || !payload.is_empty() {
            return Err(Failure::Protocol(format!(
                "the status stage sent PID {got:#x} with {} bytes",
                payload.len()
            )));
        }
        Ok(())
    }

    /// Bytes to a bulk OUT endpoint, in packets of 64 and a last short
    /// one; a multiple of 64 ends without a zero-length packet.
    pub fn bulk_out(&mut self, w: &mut impl Wire, endp: u8, data: &[u8]) -> Result<(), Failure> {
        let mut chunks: Vec<&[u8]> = data.chunks(64).collect();
        if chunks.is_empty() {
            chunks.push(&[]);
        }
        for chunk in chunks {
            self.out_patient(w, endp, self.out_pid, chunk)?;
            self.out_pid = Host::other(self.out_pid);
        }
        Ok(())
    }

    /// One packet from a bulk IN endpoint.
    pub fn bulk_in(&mut self, w: &mut impl Wire, endp: u8) -> Result<Vec<u8>, Failure> {
        let (got, payload) = self.in_patient(w, endp)?;
        if got != self.in_pid {
            return Err(Failure::Protocol(format!(
                "bulk IN sent PID {got:#x} where {:#x} was due",
                self.in_pid
            )));
        }
        self.in_pid = Host::other(self.in_pid);
        Ok(payload)
    }

    /// A bus reset: SE0 for `clocks`, then the pair let go, and the
    /// host's own state back at the start.
    pub fn bus_reset(&mut self, w: &mut impl Wire, clocks: u64) {
        deliver(w);
        w.phy().host_se0 = true;
        Host::rest(w, clocks);
        w.phy().host_se0 = false;
        Host::rest(w, 40);
        self.addr = 0;
        self.out_pid = PID_DATA0;
        self.in_pid = PID_DATA0;
    }
}

/// The standard requests a host enumerates with (USB 2.0 §9.4).
pub fn get_descriptor(kind: u8, index: u8, length: u16) -> [u8; 8] {
    let l = length.to_le_bytes();
    [0x80, 0x06, index, kind, 0, 0, l[0], l[1]]
}

pub fn set_address(addr: u8) -> [u8; 8] {
    [0x00, 0x05, addr, 0, 0, 0, 0, 0]
}

pub fn set_configuration(value: u8) -> [u8; 8] {
    [0x00, 0x09, value, 0, 0, 0, 0, 0]
}
