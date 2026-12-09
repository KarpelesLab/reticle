//! `ip/bus/uart16550`, the 16550A-compatible UART, in simulation.
//!
//! The block alone on the compiled simulator, its 64-bit request/ready
//! port driven by the test as a core drives it. The serial side is the
//! test's too: `sout` is recorded every clock and decoded here, in Rust,
//! at the bit period the divisor should give, and `sin` is either `sout`
//! fed straight back (the loopback a wire makes) or a waveform built here
//! bit by bit, which is how a parity error, a framing error and a break
//! reach the receiver.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_registers_reset_as_documented` | IER, IIR, LCR, MCR, LSR, MSR, SCR and the divisor latch out of reset, the pins idle, `irq` low; at both strides |
//! | `every_register_reads_back_what_was_written` | SCR, LCR, MCR (5 bits), IER (4 bits), DLL and DLM behind DLAB and hiding RBR and IER, LSR and MSR ignoring writes, FCR reading as IIR's FIFO bits; one 64-bit store reaching four registers at stride 0, 32-bit accesses at stride 2 |
//! | `a_wire_loops_tx_to_rx_at_the_divisor` | bytes out of `sout` decoded in Rust at 16 x divisor clocks a bit for 8N1, 7E1, 5O1.5, 6 with mark parity and 8 with space parity and two stop bits, and the same bytes back in through `sin`; the frame period, stop bits included |
//! | `mcr_loop_turns_the_line_inward` | loop mode: `sout` idles high, the character arrives anyway, the modem outputs go inactive and MSR shows MCR's bits |
//! | `the_fifos_fill_and_empty` | 16 + 1 bytes taken by the transmitter and the 18th dropped, 16 received and the 17th an overrun, DR and THRE and TEMT along the way; the one-character holding register without FIFOs |
//! | `lsr_reports_each_error_with_its_character` | PE, FE and BI from hand-made frames, each shown when its character is at the top of the FIFO, LSR bit 7, and a read of LSR clearing them |
//! | `iir_gives_the_interrupts_in_priority_order` | line status over received data over timeout over THRE over modem status, each cleared by its own action, `irq` following; the timeout after four character times |
//! | `enabling_thre_with_an_empty_holding_register_interrupts` | the THRE interrupt raised by setting ETBEI with the transmitter empty, as Linux's start-up test expects, and cleared by reading IIR |
//! | `msr_records_modem_line_changes` | DCTS, DDSR, DDCD on any change, TERI only on RI's trailing edge, all cleared by reading MSR |
//!
//! **What these would and would not catch.** A register at the wrong
//! offset or lane, a bit period not 16 times the divisor, data sent MSB
//! first, a wrong parity or stop length, a FIFO off by one, an error bit
//! shown against the wrong character, an interrupt out of order or not
//! cleared. They would not catch a misreading of the data sheet shared
//! by the RTL and these tests, which are one author's, and they have not
//! run Linux's 8250 driver or OpenSBI's against the block; nor is any
//! of it measured on a part.

#![cfg(all(feature = "verilog", feature = "sim"))]

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

const RBR: u32 = 0;
const THR: u32 = 0;
const DLL: u32 = 0;
const IER: u32 = 1;
const DLM: u32 = 1;
const IIR: u32 = 2;
const FCR: u32 = 2;
const LCR: u32 = 3;
const MCR: u32 = 4;
const LSR: u32 = 5;
const MSR: u32 = 6;
const SCR: u32 = 7;

const DR: u64 = 0x01;
const OE: u64 = 0x02;
const PE: u64 = 0x04;
const FE: u64 = 0x08;
const BI: u64 = 0x10;
const THRE: u64 = 0x20;
const TEMT: u64 = 0x40;
const FIFOERR: u64 = 0x80;

/// A register's value, which is a byte.
fn octet(v: u64) -> u8 {
    u8::try_from(v).expect("a register is a byte")
}

fn design(shift: u32, div_reset: u32) -> &'static Design {
    static DESIGNS: OnceLock<Mutex<BTreeMap<(u32, u32), &'static Design>>> = OnceLock::new();
    let mut map = DESIGNS
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap();
    map.entry((shift, div_reset)).or_insert_with(|| {
        let path = "ip/bus/uart16550/rtl/uart16550.v";
        let text = fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path))
            .expect("the source");
        let mut sources = SourceMap::new();
        let mut diags = Diagnostics::new();
        let id = sources.add(path.to_owned(), &text).expect("fits");
        let file = parse_source(
            &mut sources,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        );
        let options = ElabOptions::new(Dialect::Verilog2005)
            .with_top("uart16550")
            .with_param("REG_SHIFT", shift.to_string())
            .with_param("DIV_RESET", div_reset.to_string());
        let design = elaborate(&[&file], &options, &mut diags);
        assert!(!diags.has_errors(), "{}", diags.render(&sources));
        Box::leak(Box::new(design.expect("a design")))
    })
}

/// A character format: data bits, parity (None, or Some of the LCR
/// bits 5:3 with PEN set), two stop bits.
#[derive(Clone, Copy, Debug)]
struct Format {
    bits: u32,
    parity: Option<u64>,
    stop2: bool,
}

impl Format {
    fn lcr(self) -> u64 {
        u64::from(self.bits - 5) | u64::from(self.stop2) << 2 | self.parity.map_or(0, |p| p << 3)
    }

    /// The parity bit for `data`, if there is one.
    fn parity_bit(self, data: u8) -> Option<bool> {
        let p = self.parity?;
        let ones = (u32::from(data) & ((1 << self.bits) - 1)).count_ones();
        let even = p & 0b010 != 0;
        let stick = p & 0b100 != 0;
        Some(if stick {
            !even
        } else if even {
            ones % 2 == 1
        } else {
            ones.is_multiple_of(2)
        })
    }

    /// Stop length in sixteenths of a bit.
    fn stop16(self) -> u64 {
        match (self.stop2, self.bits) {
            (false, _) => 16,
            (true, 5) => 24,
            (true, _) => 32,
        }
    }
}

const N81: Format = Format {
    bits: 8,
    parity: None,
    stop2: false,
};

struct Uart {
    sim: CompiledSim<'static>,
    shift: u32,
    /// `sin` is `sout` of the clock before, as a wire makes it.
    echo: bool,
    /// Otherwise `sin` comes from here, one level a clock, then idles.
    wave: VecDeque<bool>,
    /// `sout`, every clock since the log was cleared.
    log: Vec<bool>,
}

impl Uart {
    fn new(shift: u32) -> Uart {
        Uart::with_reset_divisor(shift, 1)
    }

    fn with_reset_divisor(shift: u32, div: u32) -> Uart {
        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design(shift, div), options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems.iter().map(ToString::to_string).collect();
            panic!("the block does not qualify:\n  {}", why.join("\n  "))
        });
        let mut u = Uart {
            sim,
            shift,
            echo: false,
            wave: VecDeque::new(),
            log: Vec::new(),
        };
        for name in ["rst_n", "req", "we", "addr", "wdata", "be"] {
            u.set(name, 0);
        }
        // The line and the modem pins idle: high, inactive.
        for name in ["sin", "cts_n", "dsr_n", "ri_n", "dcd_n"] {
            u.set(name, 1);
        }
        u.sim.step();
        u.sim.step();
        u.set("rst_n", 1);
        // Let the synchronisers fill.
        for _ in 0..4 {
            u.clock();
        }
        u.log.clear();
        u
    }

    fn set(&mut self, name: &str, value: u64) {
        let net = self
            .sim
            .net(&format!("{}.{name}", self.sim.top_name()))
            .unwrap_or_else(|| panic!("no net {name}"));
        let width = self.sim.get(net).width();
        self.sim.set(net, Logic::from_u64(value, width));
    }

    fn get(&mut self, name: &str) -> u64 {
        let net = self
            .sim
            .net(&format!("{}.{name}", self.sim.top_name()))
            .unwrap_or_else(|| panic!("no net {name}"));
        let value = self.sim.get(net);
        value
            .to_u64()
            .unwrap_or_else(|| panic!("{name} holds x: {value}"))
    }

    fn clock(&mut self) {
        let sout = self.get("sout") == 1;
        self.log.push(sout);
        let sin = if self.echo {
            sout
        } else {
            self.wave.pop_front().unwrap_or(true)
        };
        self.set("sin", u64::from(sin));
        self.sim.step();
    }

    fn run(&mut self, n: u64) {
        for _ in 0..n {
            self.clock();
        }
    }

    fn access(&mut self, we: bool, addr: u64, wdata: u64, be: u64) -> u64 {
        self.set("req", 1);
        self.set("we", u64::from(we));
        self.set("addr", addr & 0x1F);
        self.set("wdata", wdata);
        self.set("be", be);
        for _ in 0..4 {
            let ready = self.get("ready") == 1;
            let rdata = self.get("rdata");
            self.clock();
            if ready {
                self.set("req", 0);
                return rdata;
            }
        }
        panic!("the access at {addr:#x} was never answered");
    }

    /// Byte offset, lane and byte enables of register `r`: a byte access
    /// at stride 0, a 32-bit one (reg-io-width 4) otherwise.
    fn place(&self, r: u32) -> (u64, u64, u64) {
        let byte = u64::from(r) << self.shift;
        let lane = byte & 7;
        let be = if self.shift == 2 { 0xF } else { 1 };
        (byte, lane, be << lane)
    }

    fn read(&mut self, r: u32) -> u64 {
        let (byte, lane, be) = self.place(r);
        self.access(false, byte, 0, be) >> (8 * lane) & 0xFF
    }

    fn write(&mut self, r: u32, value: u64) {
        let (byte, lane, be) = self.place(r);
        self.access(true, byte, (value & 0xFF) << (8 * lane), be);
    }

    fn set_divisor(&mut self, div: u16) {
        let lcr = self.read(LCR);
        self.write(LCR, lcr | 0x80);
        self.write(DLL, u64::from(div & 0xFF));
        self.write(DLM, u64::from(div >> 8));
        self.write(LCR, lcr & 0x7F);
    }

    fn setup(&mut self, div: u16, format: Format, fifo: bool) {
        self.set_divisor(div);
        self.write(LCR, format.lcr());
        // Enable and reset both FIFOs, trigger at one byte; or leave
        // them off.
        self.write(FCR, if fifo { 0x07 } else { 0x00 });
    }

    /// Waits up to `limit` clocks for LSR & `mask` to equal `want`.
    fn wait_lsr(&mut self, mask: u64, want: u64, limit: u64) {
        for _ in 0..limit / 4 {
            if self.read(LSR) & mask == want {
                return;
            }
            self.run(2);
        }
        panic!("LSR & {mask:#x} never became {want:#x}");
    }

    /// Queues one character on `sin`, built here bit by bit: the start
    /// bit, `bits` data bits LSB first, the parity bit if given, and
    /// `stop` stop bits of the levels given.
    fn send(&mut self, cpb: u64, bits: u32, data: u8, parity: Option<bool>, stops: &[bool]) {
        let mut levels = vec![false];
        levels.extend((0..bits).map(|i| data >> i & 1 == 1));
        levels.extend(parity);
        levels.extend(stops);
        for level in levels {
            for _ in 0..cpb {
                self.wave.push_back(level);
            }
        }
        // A bit of idle after it.
        for _ in 0..cpb {
            self.wave.push_back(true);
        }
    }

    fn drain_wave(&mut self) {
        while !self.wave.is_empty() {
            self.clock();
        }
        self.run(64);
    }
}

/// The characters in a recorded `sout`, decoded at `cpb` clocks a bit by
/// sampling each bit at its middle, with the clock each started at.
/// Panics on a start bit that does not hold or a stop bit that is low.
fn decode(log: &[bool], cpb: u64, f: Format) -> Vec<(usize, u8)> {
    let cpb = usize::try_from(cpb).expect("fits");
    let mut out = Vec::new();
    let mut t = 1;
    while t < log.len() {
        if log[t - 1] && !log[t] {
            let at = |k: usize, frac: usize| log[t + k * cpb + frac];
            assert!(!at(0, cpb / 2), "a start bit at {t} that does not hold");
            let mut data = 0u8;
            for i in 0..f.bits as usize {
                if at(i + 1, cpb / 2) {
                    data |= 1 << i;
                }
            }
            let mut k = 1 + f.bits as usize;
            if let Some(p) = f.parity_bit(data) {
                assert_eq!(at(k, cpb / 2), p, "the parity bit of {data:#x}");
                k += 1;
            }
            // Every sixteenth of the stop time is high.
            let stop = usize::try_from(f.stop16()).expect("fits") * cpb / 16;
            for c in 0..stop {
                assert!(log[t + k * cpb + c], "stop time low at {c} after {data:#x}");
            }
            out.push((t, data));
            t += k * cpb + stop;
        } else {
            t += 1;
        }
    }
    out
}

#[test]
fn the_registers_reset_as_documented() {
    for shift in [0, 2] {
        let mut u = Uart::with_reset_divisor(shift, 0x1234);
        assert_eq!(u.read(IER), 0, "IER");
        assert_eq!(u.read(IIR), 0x01, "IIR");
        assert_eq!(u.read(LCR), 0, "LCR");
        assert_eq!(u.read(MCR), 0, "MCR");
        assert_eq!(u.read(LSR), 0x60, "LSR");
        assert_eq!(u.read(MSR), 0x00, "MSR with the modem pins inactive");
        assert_eq!(u.read(SCR), 0, "SCR");
        u.write(LCR, 0x80);
        assert_eq!(u.read(DLL), 0x34, "DLL");
        assert_eq!(u.read(DLM), 0x12, "DLM");
        for pin in ["sout", "rts_n", "dtr_n", "out1_n", "out2_n"] {
            assert_eq!(u.get(pin), 1, "{pin} idles high");
        }
        assert_eq!(u.get("irq"), 0);
    }
}

#[test]
fn every_register_reads_back_what_was_written() {
    for shift in [0, 2] {
        let mut u = Uart::new(shift);
        u.write(SCR, 0xA5);
        assert_eq!(u.read(SCR), 0xA5);
        u.write(LCR, 0x5F);
        assert_eq!(u.read(LCR), 0x5F);
        u.write(LCR, 0x03);
        u.write(MCR, 0xFF);
        assert_eq!(u.read(MCR), 0x1F, "MCR holds five bits");
        u.write(MCR, 0x00);
        // Loop mode moved CTS, DSR, RI and DCD and back: four deltas.
        assert_eq!(u.read(MSR), 0x0F, "loop mode's modem changes");
        u.write(IER, 0xF0);
        assert_eq!(u.read(IER), 0, "IER holds four bits");
        u.write(IER, 0x0A);
        assert_eq!(u.read(IER), 0x0A);
        u.write(IER, 0);
        // DLAB: the divisor latch over RBR/THR and IER.
        u.write(LCR, 0x83);
        u.write(DLL, 0x5A);
        u.write(DLM, 0xC3);
        assert_eq!(u.read(DLL), 0x5A);
        assert_eq!(u.read(DLM), 0xC3);
        u.write(LCR, 0x03);
        assert_eq!(u.read(IER), 0, "a write to DLM did not reach IER");
        assert_eq!(u.read(LSR), THRE | TEMT, "a write to DLL did not reach THR");
        u.write(LCR, 0x83);
        assert_eq!(u.read(DLL), 0x5A, "the latch keeps its value");
        u.write(LCR, 0x03);
        // LSR and MSR ignore writes.
        u.write(LSR, 0xFF);
        u.write(MSR, 0xFF);
        assert_eq!(u.read(LSR), THRE | TEMT);
        assert_eq!(u.read(MSR), 0);
        // FCR is write only; its FIFO enable shows in IIR's top bits.
        u.write(FCR, 0x01);
        assert_eq!(u.read(IIR), 0xC1);
        u.write(FCR, 0x00);
        assert_eq!(u.read(IIR), 0x01);
    }
    // At stride 0 one 64-bit store reaches every register its lanes
    // select: SCR, MCR and LCR here, and not LSR or IER.
    let mut u = Uart::new(0);
    u.access(true, 0, 0x5A00_0013_0300_0000, 0b1001_1000);
    assert_eq!(u.read(SCR), 0x5A);
    assert_eq!(u.read(MCR), 0x13);
    assert_eq!(u.read(LCR), 0x03);
    assert_eq!(u.read(IER), 0);
    // And a 64-bit load returns all eight.
    let all = u.access(false, 0, 0, 0b1111_1110);
    assert_eq!(all >> 56, 0x5A);
    assert_eq!(all >> 32 & 0xFF, 0x13);
    assert_eq!(all >> 24 & 0xFF, 0x03);
    assert_eq!(all >> 16 & 0xFF, 0x01);
    // At stride 2 register 5 is the high half of the third doubleword,
    // and a doubleword away from it nothing answers in that lane.
    let mut u = Uart::new(2);
    assert_eq!(u.access(false, 0x10, 0, 0xF0) >> 32 & 0xFF, 0x60);
    assert_eq!(u.access(false, 0x08, 0, 0xF0) >> 32 & 0xFF, 0x00, "LCR");
}

#[test]
fn a_wire_loops_tx_to_rx_at_the_divisor() {
    let formats = [
        (3, N81),
        (
            2,
            Format {
                bits: 7,
                parity: Some(0b011),
                stop2: false,
            },
        ),
        (
            4,
            Format {
                bits: 5,
                parity: Some(0b001),
                stop2: true,
            },
        ),
        (
            1,
            Format {
                bits: 6,
                parity: Some(0b101),
                stop2: false,
            },
        ),
        (
            2,
            Format {
                bits: 8,
                parity: Some(0b111),
                stop2: true,
            },
        ),
    ];
    for (shift, (div, f)) in [0, 2].into_iter().flat_map(|s| formats.map(|x| (s, x))) {
        let mut u = Uart::new(shift);
        u.echo = true;
        u.setup(div, f, true);
        let bytes = [0x55u8, 0xA3, 0x00, 0xFF, 0x1E];
        let mask = u8::try_from((1u32 << f.bits) - 1).expect("fits");
        u.log.clear();
        for &b in &bytes {
            u.write(THR, u64::from(b));
        }
        let cpb = 16 * u64::from(div);
        u.wait_lsr(TEMT, TEMT, cpb * 13 * 6);
        let seen = decode(&u.log, cpb, f);
        let values: Vec<u8> = seen.iter().map(|s| s.1).collect();
        let want: Vec<u8> = bytes.iter().map(|b| b & mask).collect();
        assert_eq!(values, want, "{f:?} at divisor {div}, stride {shift}");
        // Back to back: one frame after the next, at the length the
        // format gives and no more than a tick and a clock later.
        let parity = u64::from(f.parity.is_some());
        let frame = cpb * (1 + u64::from(f.bits) + parity) + f.stop16() * u64::from(div);
        for pair in seen.windows(2).skip(1) {
            let gap = (pair[1].0 - pair[0].0) as u64;
            assert!(
                (frame..=frame + u64::from(div) + 1).contains(&gap),
                "{f:?}: frames {gap} clocks apart, {frame} expected"
            );
        }
        // And the receiver took each in.
        u.run(cpb);
        let mut got = Vec::new();
        while u.read(LSR) & DR != 0 {
            got.push(octet(u.read(RBR)));
        }
        assert_eq!(got, want, "received, {f:?} at divisor {div}");
        assert_eq!(u.read(LSR), THRE | TEMT, "no error");
    }
}

#[test]
fn mcr_loop_turns_the_line_inward() {
    let mut u = Uart::new(0);
    u.setup(2, N81, true);
    u.write(MCR, 0x10 | 0x0F);
    for pin in ["rts_n", "dtr_n", "out1_n", "out2_n"] {
        assert_eq!(u.get(pin), 1, "{pin} inactive in loop mode");
    }
    // MSR's upper nibble is MCR's lower: DCD=OUT2, RI=OUT1, DSR=DTR,
    // CTS=RTS.
    assert_eq!(u.read(MSR) & 0xF0, 0xF0);
    u.write(MCR, 0x10 | 0b0101);
    // DTR and OUT1: DSR and RI.
    assert_eq!(u.read(MSR) & 0xF0, 0x20 | 0x40);
    u.log.clear();
    u.write(THR, 0xC3);
    u.wait_lsr(DR, DR, 16 * 2 * 12);
    assert!(u.log.iter().all(|&l| l), "sout moved in loop mode");
    assert_eq!(u.read(RBR), 0xC3);
    // And out of loop mode the modem outputs follow MCR.
    u.write(MCR, 0b0011);
    assert_eq!((u.get("dtr_n"), u.get("rts_n"), u.get("out1_n")), (0, 0, 1));
}

#[test]
fn the_fifos_fill_and_empty() {
    let mut u = Uart::new(0);
    u.echo = true;
    u.setup(1, N81, true);
    // Eighteen bytes at once: one goes straight to the shift register,
    // sixteen wait, and the eighteenth has nowhere to go.
    for i in 0..18u64 {
        u.write(THR, 0x40 + i);
        if i == 0 {
            u.run(2);
        }
    }
    assert_eq!(u.read(LSR) & (THRE | TEMT), 0);
    // Not by polling LSR, which would clear the overrun to come.
    u.run(16 * 10 * 18 + 200);
    let values: Vec<u8> = decode(&u.log, 16, N81).iter().map(|s| s.1).collect();
    let sent: Vec<u8> = (0x40..0x51).collect();
    assert_eq!(values, sent, "seventeen bytes went out");
    // The receiver kept the first sixteen and overran on the
    // seventeenth.
    u.run(32);
    let lsr = u.read(LSR);
    assert_eq!(lsr & (DR | OE), DR | OE, "{lsr:#x}");
    assert_eq!(u.read(LSR) & OE, 0, "reading LSR cleared OE");
    let mut got = Vec::new();
    while u.read(LSR) & DR != 0 {
        got.push(octet(u.read(RBR)));
    }
    assert_eq!(got, sent[..16], "the FIFO kept the first sixteen");
    // A reset of the receive FIFO empties it.
    u.write(THR, 0x99);
    u.wait_lsr(DR, DR, 16 * 11 * 2);
    u.write(FCR, 0x03);
    assert_eq!(u.read(LSR) & DR, 0);

    // Without FIFOs: one character in the holding register. The first
    // moves to the shift register at the next tick, the second waits in
    // THR, and the third has nowhere to go.
    let mut u = Uart::new(0);
    u.echo = true;
    u.setup(1, N81, false);
    u.log.clear();
    u.write(THR, 0x11);
    u.write(THR, 0x22);
    assert_eq!(u.read(LSR) & THRE, 0, "the holding register is full");
    u.write(THR, 0x33);
    u.run(16 * 10 * 3 + 64);
    let values: Vec<u8> = decode(&u.log, 16, N81).iter().map(|s| s.1).collect();
    assert_eq!(values, [0x11, 0x22], "the third write was dropped");
    // The receiver held the first, and the second overran it.
    let lsr = u.read(LSR);
    assert_eq!(lsr & (DR | OE), DR | OE, "{lsr:#x}");
    assert_eq!(u.read(RBR), 0x22, "the newest character overwrote");
    assert_eq!(u.read(LSR) & DR, 0, "one character held, no more");
}

#[test]
fn lsr_reports_each_error_with_its_character() {
    let mut u = Uart::new(0);
    // 7 data bits, even parity.
    let f = Format {
        bits: 7,
        parity: Some(0b011),
        stop2: false,
    };
    u.setup(2, f, true);
    let cpb = 32;
    // A good character, one with the wrong parity, one with a low stop
    // bit, a break (everything low for two characters), and a good one.
    u.send(cpb, 7, 0x21, f.parity_bit(0x21), &[true]);
    u.send(cpb, 7, 0x22, f.parity_bit(0x22).map(|p| !p), &[true]);
    u.send(cpb, 7, 0x23, f.parity_bit(0x23), &[false]);
    for _ in 0..cpb * 20 {
        u.wave.push_back(false);
    }
    for _ in 0..cpb * 2 {
        u.wave.push_back(true);
    }
    u.send(cpb, 7, 0x24, f.parity_bit(0x24), &[true]);
    u.drain_wave();

    // The errors are in the FIFO, so bit 7 is set; the first character
    // is clean, so the bits for it are clear.
    let mut seen = Vec::new();
    loop {
        let lsr = u.read(LSR);
        if lsr & DR == 0 {
            assert_eq!(lsr & FIFOERR, 0, "bit 7 clears with no error left");
            break;
        }
        let ch = octet(u.read(RBR));
        seen.push((ch, lsr & (PE | FE | BI), lsr & FIFOERR != 0));
    }
    assert_eq!(
        seen,
        [
            (0x21, 0, true),
            (0x22, PE, true),
            (0x23, FE, true),
            // Bit 7 counts the character at the top too.
            (0x00, BI | FE, true),
            (0x24, 0, false),
        ]
    );
    // A read of LSR clears the bits it showed, even with the character
    // still in the FIFO.
    u.send(cpb, 7, 0x25, f.parity_bit(0x25).map(|p| !p), &[true]);
    u.drain_wave();
    assert_eq!(u.read(LSR) & PE, PE);
    assert_eq!(u.read(LSR) & PE, 0);
    assert_eq!(u.read(RBR), 0x25);
}

#[test]
fn iir_gives_the_interrupts_in_priority_order() {
    let mut u = Uart::new(2);
    u.setup(1, N81, true);
    // Raise all five: a framing error (line status) on a character
    // (received data, trigger 1), THRE (empty since reset, and set by
    // enabling it), a CTS change (modem status) -- and a second
    // character, left for the timeout.
    u.send(16, 8, 0x5A, None, &[false]);
    u.send(16, 8, 0x5B, None, &[true]);
    u.drain_wave();
    u.set("cts_n", 0);
    u.run(4);
    assert_eq!(u.get("irq"), 0, "nothing enabled yet");
    u.write(IER, 0x0F);
    assert_eq!(u.get("irq"), 1);
    assert_eq!(u.read(IIR), 0xC6, "line status first");
    let lsr = u.read(LSR);
    assert_eq!(lsr & FE, FE);
    assert_eq!(u.read(IIR), 0xC4, "then received data");
    assert_eq!(u.read(RBR), 0x5A);
    // One character left, under trigger 4: no received-data interrupt,
    // and the timeout not yet, because a character just left.
    u.write(FCR, 0x41);
    assert_eq!(u.read(IIR), 0xC2, "then THRE");
    // Reading IIR with THRE shown cleared it.
    assert_eq!(u.read(IIR), 0xC0, "then modem status");
    // Four character times after the last character moved, the timeout,
    // over modem status.
    u.run(16 * 10 * 4 + 64);
    assert_eq!(u.read(IIR), 0xCC, "the character timeout");
    assert_eq!(u.read(RBR), 0x5B);
    assert_eq!(u.read(IIR), 0xC0, "modem status again");
    assert_eq!(u.read(MSR) & 0x11, 0x11, "CTS, and its change");
    assert_eq!(u.read(IIR), 0xC1, "and nothing");
    assert_eq!(u.get("irq"), 0);
    // A THR write re-arms THRE once the byte moves on.
    u.write(THR, 0x00);
    u.run(4);
    assert_eq!(u.get("irq"), 1);
    assert_eq!(u.read(IIR), 0xC2);
    u.write(IER, 0);
    assert_eq!(u.get("irq"), 0);
}

#[test]
fn enabling_thre_with_an_empty_holding_register_interrupts() {
    let mut u = Uart::new(0);
    u.setup(1, N81, true);
    u.write(IER, 0x02);
    assert_eq!(u.read(IIR), 0xC2);
    assert_eq!(u.read(IIR), 0xC1, "the read cleared it");
    // Linux's check: off and on again, and it is back.
    u.write(IER, 0x00);
    u.write(IER, 0x02);
    assert_eq!(u.get("irq"), 1);
    assert_eq!(u.read(IIR), 0xC2);
    // Writing IER with ETBEI already set does not re-raise it.
    u.write(IER, 0x02);
    assert_eq!(u.read(IIR), 0xC1);
}

#[test]
fn msr_records_modem_line_changes() {
    let mut u = Uart::new(0);
    u.set("cts_n", 0);
    u.set("dsr_n", 0);
    u.set("dcd_n", 0);
    u.set("ri_n", 0);
    u.run(4);
    // Every input became active: the three deltas, and no TERI, which
    // is the trailing edge only.
    assert_eq!(u.read(MSR), 0xF0 | 0b1011);
    assert_eq!(u.read(MSR), 0xF0, "a read cleared the deltas");
    u.set("ri_n", 1);
    u.run(4);
    assert_eq!(u.read(MSR), 0xB0 | 0b0100, "TERI on RI going inactive");
    u.set("dcd_n", 1);
    u.run(4);
    assert_eq!(u.read(MSR), 0x30 | 0b1000);
    assert_eq!(u.read(MSR), 0x30);
}
