//! `ip/memory/sd_host`, simulated against a model of an SD memory card
//! that checks everything the host sends it.
//!
//! # The model
//!
//! [`Card`] is written from the SD Association's Physical Layer
//! Simplified Specification and from nothing else -- no other host's or
//! card's source was read. It is a card at the level of the pins: it is
//! given every edge of the card clock with the level of the command line,
//! and it drives the command line and the four data lines. It answers as
//! a card answers, and it is a checker: each thing a host could get wrong
//! is a line in `violations` that fails the test. The rules, with the
//! section each is from:
//!
//! | rule | section |
//! |---|---|
//! | 74 clocks before the first command | 6.4.1 |
//! | the clock at or below 400 kHz until CMD3 is answered, 25 MHz after, 50 MHz once high speed is switched on | 4.2.1, 6.6 |
//! | a command is 48 bits: start 0, direction 1, index, argument, CRC7, end 1 | 4.7.2, 4.5 |
//! | eight clocks between a command or a response and the next command | 4.12.4 (N_CC, N_RC) |
//! | the host does not drive the command line while the card does | 4.7.2 |
//! | each command only in the state the state table allows; anything else is an illegal command, unanswered, reported in the next status | 4.8, 4.10.1 |
//! | CMD8 with a supply range of 2.7-3.6 V, echoed with its pattern | 4.3.13 |
//! | ACMD41 after CMD55, with a voltage window the card shares; a high-capacity card stays busy for ever without HCS and a CMD8 before | 4.2.3 |
//! | CMD55 and CMD7 and CMD13 to the address the card published | 4.7.4 |
//! | data only after ACMD6 has set four lines; CMD16 with 512 | 4.3.1, 4.3.2 |
//! | a standard-capacity card addressed in bytes, a multiple of 512; a high-capacity one in blocks | 4.3.14 |
//! | a block on four lines: start, 1024 nibbles high first, CRC16 of each line, end | 4.5, 3.6.1 |
//! | CMD18 goes on until CMD12; CMD12 anywhere else is illegal | 4.3.3 |
//! | CMD6 answers with 512 bits of status, bits 379-376 the function group 1 took; the card's timing changes within eight clocks | 4.3.10 |
//!
//! The model's two CRCs are held to answers that are not its own: the
//! command frames every SPI-mode tutorial prints (`40 00 00 00 00 95`
//! for CMD0, `48 00 00 01 AA 87` for CMD8) and the CRC16 of 512 bytes of
//! 0xFF, 0x7FA1. Everything else in it is one reading of the
//! specification, by the author of the host. **Agreement between the two
//! proves that reading consistent, not right, and no card has been
//! tried.** The section numbers are quoted from memory of version 9 of
//! the specification and were not re-read against it for this work;
//! README.md says the same and lists what would have to be checked on a
//! part.
//!
//! # What these would and would not catch
//!
//! `the_model_*` drive the model by hand, without the host, through a
//! legal session and through each violation once, so a model that let
//! everything through would fail. The bench tests then run the host
//! against it. They would catch a wrong CRC in either direction, a
//! command out of order or too soon, a clock too fast for the state the
//! card is in, a wrong address for either capacity, a byte lost or
//! repeated under back-pressure, a wait that never ends, and an error
//! that is not reported or that leaves the host unable to read again.
//! `a_deliberate_fault_is_caught` breaks the host seven ways and asserts
//! each is noticed. They would not catch anything analogue -- the sample
//! point is a cycle here and a setup and hold time on a board -- nor a
//! misreading the model shares with the host, nor a card that departs
//! from the specification.

#![cfg(all(feature = "ip", feature = "sim", feature = "verilog"))]

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

// ---------------------------------------------------------------------------
// Building the design
// ---------------------------------------------------------------------------

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

/// A package's sources, in the order its manifest lists them.
fn sources(package: &str) -> Vec<(String, String)> {
    let dir = root().join(package);
    let manifest = fs::read_to_string(dir.join("reticle.ip")).expect("the manifest");
    manifest
        .lines()
        .filter_map(|l| l.strip_prefix("source "))
        .map(|rel| {
            let path = dir.join(rel.trim());
            let text = fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
                .replace("\r\n", "\n");
            (path.display().to_string(), text)
        })
        .collect()
}

/// Elaborates `top` out of `all` with parameter overrides.
fn design_of(all: &[(String, String)], top: &str, params: &[(&str, String)]) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for (path, text) in all {
        let id = map.add(path.clone(), text).expect("source fits");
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
        options = options.with_param(*name, value.as_str());
    }
    let refs: Vec<_> = files.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

const PACKAGE: &str = "ip/memory/sd_host";

/// A small deterministic generator, so every run is the same run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A value narrowed to the type it is known to fit.
fn cast<T: TryFrom<u64>>(v: u64) -> T
where
    T::Error: std::fmt::Debug,
{
    T::try_from(v).expect("the value fits")
}

// ---------------------------------------------------------------------------
// The two CRCs, and what a card holds
// ---------------------------------------------------------------------------

/// x^7 + x^3 + 1 over bits in the order they are sent (section 4.5).
fn crc7(bits: &[bool]) -> u8 {
    let mut c = 0u8;
    for &b in bits {
        let top = c & 0x40 != 0;
        c = (c << 1) & 0x7F;
        if top != b {
            c ^= 0x09;
        }
    }
    c
}

/// x^16 + x^12 + x^5 + 1, likewise.
fn crc16(bits: &[bool]) -> u16 {
    let mut c = 0u16;
    for &b in bits {
        let top = c & 0x8000 != 0;
        c <<= 1;
        if top != b {
            c ^= 0x1021;
        }
    }
    c
}

/// One bit through the CRC16, for building it up as the card receives a
/// written block (section 4.5); `crc16` is this folded over a slice.
fn crc16_step(c: u16, b: bool) -> u16 {
    let top = c & 0x8000 != 0;
    let c = c << 1;
    if top != b { c ^ 0x1021 } else { c }
}

/// The low `n` bits of `v`, most significant first.
fn bits_of(v: u64, n: u32) -> Vec<bool> {
    (0..n).rev().map(|i| v >> i & 1 == 1).collect()
}

fn num(bits: &[bool]) -> u64 {
    bits.iter().fold(0, |a, &b| a << 1 | u64::from(b))
}

/// A 48-bit frame: a command (`host`) or a response with an index and a
/// CRC7.
fn frame(host: bool, idx: u8, payload: u32) -> Vec<bool> {
    let mut f = vec![false, host];
    f.extend(bits_of(u64::from(idx), 6));
    f.extend(bits_of(u64::from(payload), 32));
    let c = crc7(&f);
    f.extend(bits_of(u64::from(c), 7));
    f.push(true);
    f
}

/// Byte `i` of block `block` of every card here: a hash of both, so a
/// block read from the wrong place is a wrong block.
fn content(block: u32, i: usize) -> u8 {
    let mut x = (u64::from(block) << 9 | i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 29;
    (x & 0xFF) as u8
}

fn blocks_of(lba: u32, count: u32) -> Vec<u8> {
    (lba..lba + count)
        .flat_map(|b| (0..512).map(move |i| content(b, i)))
        .collect()
}

/// Bytes as they go over four data lines: a start nibble, two nibbles a
/// byte high one first, sixteen nibbles that are the CRC16 of each line,
/// an end nibble.
fn data_nibbles(bytes: &[u8]) -> Vec<u8> {
    let mut nibs = vec![0u8];
    for b in bytes {
        nibs.push(b >> 4);
        nibs.push(b & 0xF);
    }
    let crcs: Vec<u16> = (0..4)
        .map(|l| {
            let line: Vec<bool> = nibs[1..].iter().map(|n| n >> l & 1 == 1).collect();
            crc16(&line)
        })
        .collect();
    for k in (0..16).rev() {
        let mut n = 0u8;
        for (l, c) in crcs.iter().enumerate() {
            n |= u8::from(c >> k & 1 == 1) << l;
        }
        nibs.push(n);
    }
    nibs.push(0xF);
    nibs
}

// ---------------------------------------------------------------------------
// The card
// ---------------------------------------------------------------------------

/// The states of section 4.8, with the numbers the card status gives
/// them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    Idle = 0,
    Ready = 1,
    Ident = 2,
    Stby = 3,
    Tran = 4,
    Data = 5,
}

/// Which arrival of which command: `app` for one that follows CMD55.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct At {
    app: bool,
    idx: u8,
    nth: u32,
}

fn at(idx: u8, nth: u32) -> At {
    At {
        app: false,
        idx,
        nth,
    }
}

/// Something a card does wrong, on purpose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    /// The command is not heard.
    Silent(At),
    /// One bit of the response's CRC7 is wrong.
    BadCrc(At),
    /// The response echoes another index, with a CRC7 that is right.
    WrongIndex(At),
    /// The response's end bit is low.
    EndLow(At),
    /// These bits are set in the status the response carries.
    Status(At, u32),
    /// Busy on DAT0 after the command never ends.
    Stuck(At),
    /// Nibble `at` of the `block`th data block the card sends is xored
    /// with `mask`: 0 is the start, 1 to 1024 the data, 1025 to 1040 the
    /// CRC, 1041 the end.
    Data { block: u32, at: usize, mask: u8 },
    /// The `block`th data block never starts.
    NoData { block: u32 },
    /// The `n`th block the card is *written* is answered with a CRC-error
    /// CRC-status token ("101") instead of "010", though the bytes
    /// arrived whole: a card that rejects a good write.
    WriteBad { nth: u32 },
    /// The card never leaves busy after the `n`th block it is written.
    WriteStuck { nth: u32 },
}

const OCR_33V: u32 = 0x00FF_8000;

/// A block the card is being written: which phase of the data packet it
/// is in, and the bytes and CRCs as they arrive on the four lines.
struct WrRecv {
    block: u32,
    multi: bool,
    /// 0 awaiting the start bit, 1 the 1024 data nibbles, 2 the 16 CRC
    /// nibbles, 3 the end bit.
    phase: u8,
    nib: u32,
    hi: Option<u8>,
    bytes: Vec<u8>,
    /// The CRC16 of each line, fed the data nibbles then the CRC ones, so
    /// a whole packet leaves it zero -- the same check the host makes.
    crc: [u16; 4],
}

struct Card {
    // What kind of card.
    v2: bool,
    hc: bool,
    blocks: u32,
    ocr: u32,
    rca: u16,
    cmd6: bool,
    grants_hs: bool,
    /// ACMD41s answered busy before the one answered ready.
    rounds: u32,
    /// Clocks from a command's end bit to the response's start bit.
    ncr: u32,
    /// ... and to the start bit of a data block; then between blocks.
    nac: u32,
    gap: u32,
    /// Clocks of busy after CMD7 and CMD12.
    busy: u32,
    /// Launches after the switch status before the timing changes.
    hs_after: u32,
    /// OUT_OF_RANGE in CMD12's status after a read of the last block.
    quirk_last: bool,
    /// The voltage window the card shows once ready, if not its own: a
    /// card that says it is ready where it cannot run.
    ocr_shown: Option<u32>,
    /// A file on the card: its first block and its bytes.
    image: Option<(u32, Vec<u8>)>,
    faults: Vec<Fault>,
    /// The shortest clock period allowed, in system cycles, in
    /// identification, at default speed and at high speed.
    min_period: [u64; 3],

    present: bool,
    state: State,
    app: bool,
    cmd8: bool,
    wide: bool,
    hs: bool,
    hs_in: Option<u32>,
    switching: bool,
    stuck: bool,
    illegal: bool,
    crc_err: bool,
    past_end: bool,
    /// The next block of a read, and whether it is CMD18's.
    reading: Option<(u32, bool)>,
    /// A block being written, if one is.
    wr: Option<WrRecv>,
    /// Blocks the card has been written, by block number, read back by a
    /// later read.
    written: HashMap<u32, Vec<u8>>,
    /// Blocks the card has received, for `WriteBad`/`WriteStuck`.
    blocks_recv: u32,
    /// Nibbles of busy the card holds DAT0 low for after a written block.
    wbusy: u32,
    rx: Vec<bool>,
    cmd_q: VecDeque<bool>,
    cmd_wait: u32,
    dat_q: VecDeque<u8>,
    dat_wait: u32,
    cmd_out: Option<bool>,
    dat_out: Option<u8>,
    clocks: u64,
    last_rise: Option<u64>,
    quiet_at: u64,
    first: bool,
    seen: HashMap<(bool, u8), u32>,
    blocks_sent: u32,
    /// Every command heard: after CMD55 or not, index, argument.
    log: Vec<(bool, u8, u32)>,
    /// What a host must never do.
    violations: Vec<String>,
    /// Commands the card did not take, with the state it was in.
    illegals: Vec<String>,
}

impl Card {
    fn sdhc() -> Card {
        Card {
            v2: true,
            hc: true,
            blocks: 1 << 20,
            ocr: OCR_33V,
            rca: 0xB368,
            cmd6: true,
            grants_hs: true,
            rounds: 2,
            ncr: 4,
            nac: 20,
            gap: 12,
            busy: 6,
            hs_after: 3,
            quirk_last: false,
            ocr_shown: None,
            image: None,
            faults: Vec::new(),
            min_period: [8, 4, 2],
            present: true,
            state: State::Idle,
            app: false,
            cmd8: false,
            wide: false,
            hs: false,
            hs_in: None,
            switching: false,
            stuck: false,
            illegal: false,
            crc_err: false,
            past_end: false,
            reading: None,
            wr: None,
            written: HashMap::new(),
            blocks_recv: 0,
            wbusy: 6,
            rx: Vec::new(),
            cmd_q: VecDeque::new(),
            cmd_wait: 0,
            dat_q: VecDeque::new(),
            dat_wait: 0,
            cmd_out: None,
            dat_out: None,
            clocks: 0,
            last_rise: None,
            quiet_at: 0,
            first: true,
            seen: HashMap::new(),
            blocks_sent: 0,
            log: Vec::new(),
            violations: Vec::new(),
            illegals: Vec::new(),
        }
    }

    /// A standard-capacity card that knows CMD8 (version 2.00).
    fn sdsc() -> Card {
        Card {
            hc: false,
            blocks: 1 << 16,
            ..Card::sdhc()
        }
    }

    /// One that does not (version 1.01): no CMD8, no CMD6.
    fn sdsc_v1() -> Card {
        Card {
            v2: false,
            cmd6: false,
            grants_hs: false,
            ..Card::sdsc()
        }
    }

    /// What block `n` holds. A block the card was written reads back as
    /// written; otherwise the image, else the fresh hash.
    fn block(&self, n: u32) -> Vec<u8> {
        if let Some(bytes) = self.written.get(&n) {
            return bytes.clone();
        }
        let mut bytes = blocks_of(n, 1);
        if let Some((base, image)) = &self.image
            && n >= *base
        {
            let from = (n - base) as usize * 512;
            for (i, b) in image.iter().skip(from).take(512).enumerate() {
                bytes[i] = *b;
            }
        }
        bytes
    }

    fn has(&self, f: Fault) -> bool {
        self.faults.contains(&f)
    }

    fn violation(&mut self, what: &str) {
        self.violations
            .push(format!("clock {}: {what}", self.clocks));
    }

    /// The card clock rises: `line` is the command line, `host` whether
    /// the host drives it, `cycle` the system cycle for the frequency,
    /// `dat_host` the nibble the host drives on the four data lines for a
    /// write (`None` when it is not driving them).
    fn rise(&mut self, cycle: u64, line: bool, host: bool, dat_host: Option<u8>) {
        if !self.present {
            return;
        }
        self.clocks += 1;
        let min = if self.hs {
            self.min_period[2]
        } else if self.state >= State::Stby {
            self.min_period[1]
        } else {
            self.min_period[0]
        };
        if let Some(prev) = self.last_rise
            && cycle - prev < min
        {
            self.violation(&format!(
                "a clock period of {} cycles in {:?}{}, where {min} is the shortest allowed",
                cycle - prev,
                self.state,
                if self.hs { " at high speed" } else { "" }
            ));
        }
        self.last_rise = Some(cycle);
        if host && self.cmd_out.is_some() {
            self.violation("the host drives the command line while the card does");
        }
        if dat_host.is_some() && self.dat_out.is_some() {
            self.violation("the host drives the data lines while the card does");
        }
        // The host's data, sampled while the card is receiving a write.
        if let Some(nib) = dat_host
            && self.wr.is_some()
        {
            self.recv_dat(nib);
        }
        if self.cmd_out.is_none() && self.cmd_q.is_empty() {
            if !self.rx.is_empty() {
                self.rx.push(line);
                if self.rx.len() == 48 {
                    self.command();
                }
            } else if !line {
                if self.first && self.clocks <= 74 {
                    self.violation(&format!(
                        "a command after {} clocks, before the 74 a card is owed",
                        self.clocks - 1
                    ));
                } else if !self.first && self.clocks - self.quiet_at - 1 < 8 {
                    self.violation(&format!(
                        "a command {} clocks after the last frame, where 8 are owed",
                        self.clocks - self.quiet_at - 1
                    ));
                }
                self.first = false;
                self.rx.push(false);
            }
        }
        if self.hs {
            self.launch();
        }
    }

    /// The card clock falls.
    fn fall(&mut self) {
        if self.present && !self.hs {
            self.launch();
        }
    }

    /// The card puts its next bits on the lines: on the falling edge at
    /// default speed, on the rising one at high speed (section 6.6).
    fn launch(&mut self) {
        if self.cmd_wait > 0 {
            self.cmd_wait -= 1;
            self.cmd_out = None;
        } else {
            self.cmd_out = self.cmd_q.pop_front();
            if self.cmd_out.is_some() && self.cmd_q.is_empty() {
                self.quiet_at = self.clocks + 1;
            }
        }
        if self.stuck {
            self.dat_out = Some(0xE);
        } else if self.dat_wait > 0 {
            self.dat_wait -= 1;
            self.dat_out = None;
        } else {
            self.dat_out = self.dat_q.pop_front();
            if self.dat_out.is_some() && self.dat_q.is_empty() {
                self.block_sent();
            }
        }
        if let Some(n) = self.hs_in {
            if n == 0 {
                self.hs = true;
                self.hs_in = None;
            } else {
                self.hs_in = Some(n - 1);
            }
        }
    }

    /// The last nibble of whatever was on the data lines has gone.
    fn block_sent(&mut self) {
        if self.switching {
            self.switching = false;
            self.hs_in = Some(self.hs_after);
        }
        match self.reading {
            Some((next, true)) => {
                let next = next + 1;
                self.reading = Some((next, true));
                if next >= self.blocks {
                    self.past_end = true;
                } else {
                    self.send_block(&self.block(next), self.gap);
                }
            }
            Some((_, false)) => {
                self.reading = None;
                self.state = State::Tran;
            }
            None => {}
        }
    }

    fn send_block(&mut self, bytes: &[u8], wait: u32) {
        let n = self.blocks_sent;
        self.blocks_sent += 1;
        if self.has(Fault::NoData { block: n }) {
            return;
        }
        if !self.wide {
            self.violation("data asked for before ACMD6 set four lines");
            return;
        }
        let mut nibs = data_nibbles(bytes);
        for f in &self.faults {
            if let Fault::Data { block, at, mask } = *f
                && block == n
            {
                nibs[at] ^= mask;
            }
        }
        self.dat_q = nibs.into();
        self.dat_wait = wait;
    }

    /// A nibble the host drove on the four lines, while the card receives
    /// a written block: a start bit, 1024 data nibbles (high first, DAT3
    /// the high bit), 16 CRC nibbles, an end bit (sections 4.5, 3.6.1).
    fn recv_dat(&mut self, nib: u8) {
        let phase = self.wr.as_ref().expect("a write in progress").phase;
        if phase == 3 {
            self.finish_write();
            return;
        }
        let w = self.wr.as_mut().expect("a write in progress");
        match phase {
            // Await the start bit on DAT0.
            0 => {
                if nib & 1 == 0 {
                    w.phase = 1;
                    w.nib = 0;
                    w.hi = None;
                    w.bytes.clear();
                    w.crc = [0; 4];
                }
            }
            // The data nibbles, folded into the per-line CRC.
            1 => {
                for (l, c) in w.crc.iter_mut().enumerate() {
                    *c = crc16_step(*c, nib >> l & 1 == 1);
                }
                match w.hi {
                    None => w.hi = Some(nib),
                    Some(h) => {
                        w.bytes.push(h << 4 | nib);
                        w.hi = None;
                    }
                }
                w.nib += 1;
                if w.nib == 1024 {
                    w.phase = 2;
                    w.nib = 0;
                }
            }
            // The 16 CRC nibbles: fed through too, so a whole packet
            // leaves each line's register zero.
            _ => {
                for (l, c) in w.crc.iter_mut().enumerate() {
                    *c = crc16_step(*c, nib >> l & 1 == 1);
                }
                w.nib += 1;
                if w.nib == 16 {
                    w.phase = 3;
                }
            }
        }
    }

    /// The end bit has come: judge the block, store it if its CRC is
    /// right, and send the CRC-status token and the busy (section
    /// 4.6.2.2). "010" accepts; "101" is a CRC error.
    fn finish_write(&mut self) {
        let w = self.wr.take().expect("a write in progress");
        let n = self.blocks_recv;
        self.blocks_recv += 1;
        let crc_ok = w.crc.iter().all(|&c| c == 0) && w.bytes.len() == 512;
        let stuck = self.has(Fault::WriteStuck { nth: n });
        let accepted = crc_ok && !self.has(Fault::WriteBad { nth: n });
        if crc_ok {
            self.written.insert(w.block, w.bytes);
        }
        let token = if accepted { [0u8, 1, 0] } else { [1, 0, 1] };
        let mut nibs = vec![0xEu8]; // the start bit, DAT0 low
        for b in token {
            nibs.push(if b == 1 { 0xF } else { 0xE });
        }
        nibs.push(0xF); // the end bit
        // Busy: DAT0 held low. A stuck card never lets go.
        let busy = if stuck { 200_000 } else { self.wbusy as usize };
        nibs.resize(nibs.len() + busy, 0xE);
        self.dat_q = nibs.into();
        self.dat_wait = 2;
        if !stuck && w.multi {
            // Keep receiving: the next block of the CMD25, or a CMD12.
            self.wr = Some(WrRecv {
                block: w.block + 1,
                multi: true,
                phase: 0,
                nib: 0,
                hi: None,
                bytes: Vec::new(),
                crc: [0; 4],
            });
        } else if !stuck {
            self.state = State::Tran;
        }
        // A stuck card stays in the data state, so the recovery CMD12
        // is taken and clears the busy.
    }

    /// The card status (section 4.10.1), for a response at `at`. The two
    /// error bits it reports are cleared by being reported.
    fn status(&mut self, at: At) -> u32 {
        let mut s = (self.state as u32) << 9 | 1 << 8;
        s |= u32::from(self.app) << 5;
        s |= u32::from(std::mem::take(&mut self.illegal)) << 22;
        s |= u32::from(std::mem::take(&mut self.crc_err)) << 23;
        for f in &self.faults {
            if let Fault::Status(a, bits) = *f
                && a == at
            {
                s |= bits;
            }
        }
        s
    }

    /// Queues a response, with whatever is to be wrong with it.
    fn answer(&mut self, at: At, mut bits: Vec<bool>) {
        let n = bits.len();
        if self.has(Fault::WrongIndex(at)) {
            bits[7] = !bits[7];
            let c = crc7(&bits[..40]);
            bits.splice(40..47, bits_of(u64::from(c), 7));
        }
        if self.has(Fault::BadCrc(at)) {
            bits[n - 3] = !bits[n - 3];
        }
        if self.has(Fault::EndLow(at)) {
            bits[n - 1] = false;
        }
        self.cmd_q = bits.into();
        self.cmd_wait = self.ncr;
    }

    fn r1(&mut self, at: At, extra: u32) {
        let s = self.status(at) | extra;
        self.answer(at, frame(false, at.idx, s));
    }

    fn busy_after(&mut self, at: At) {
        if self.has(Fault::Stuck(at)) {
            self.stuck = true;
        } else {
            self.dat_q = vec![0xE; self.busy as usize].into();
            self.dat_wait = 2;
        }
    }

    fn refuse(&mut self, at: At) {
        self.illegal = true;
        self.illegals.push(format!(
            "{}CMD{} in {:?}",
            if at.app { "A" } else { "" },
            at.idx,
            self.state
        ));
    }

    /// Forty-eight bits have come.
    fn command(&mut self) {
        let bits = std::mem::take(&mut self.rx);
        self.quiet_at = self.clocks;
        let idx: u8 = cast(num(&bits[2..8]));
        let arg: u32 = cast(num(&bits[8..40]));
        if !bits[1] {
            self.violation("a command whose direction bit is 0");
        }
        if !bits[47] {
            self.violation("a command whose end bit is 0");
        }
        if u64::from(crc7(&bits[..40])) != num(&bits[40..47]) {
            self.violation(&format!("CMD{idx} with a wrong CRC7"));
            self.crc_err = true;
            return;
        }
        let app = std::mem::take(&mut self.app);
        let nth = self.seen.entry((app, idx)).or_insert(0);
        let at = At {
            app,
            idx,
            nth: *nth,
        };
        *nth += 1;
        self.log.push((app, idx, arg));
        if self.has(Fault::Silent(at)) {
            return;
        }
        let addressed = (arg >> 16) as u16 == self.rca;
        match (app, idx, self.state) {
            (_, 0, _) => {
                self.state = State::Idle;
                self.cmd8 = false;
                self.wide = false;
                self.hs = false;
                self.hs_in = None;
                self.stuck = false;
                self.reading = None;
                self.dat_q.clear();
            }
            (false, 8, State::Idle) if self.v2 => {
                if arg >> 8 & 0xF == 1 {
                    self.cmd8 = true;
                    // The status of an R1 is the echo of an R7.
                    let echo = (arg & 0xFFF) ^ (self.status(at) & 0xFFF & !0x300);
                    self.answer(at, frame(false, 8, echo));
                } else {
                    self.violation("CMD8 without the 2.7-3.6 V supply range");
                }
            }
            (_, 55, _) => {
                let want = if self.state <= State::Ident {
                    0
                } else {
                    self.rca
                };
                if (arg >> 16) as u16 == want {
                    self.app = true;
                    self.r1(at, 0);
                } else {
                    self.violation("CMD55 to an address that is not the card's");
                }
            }
            (true, 41, State::Idle) => {
                if arg & 0x00FF_FFFF & self.ocr == 0 {
                    self.violation("ACMD41 with a voltage window the card does not share");
                    return;
                }
                let able = !self.hc || (self.cmd8 && arg >> 30 & 1 == 1);
                let mut ocr = self.ocr;
                if able && self.rounds == 0 {
                    ocr = self.ocr_shown.unwrap_or(ocr);
                    ocr |= 1 << 31 | u32::from(self.hc) << 30;
                    self.state = State::Ready;
                } else if able {
                    self.rounds -= 1;
                }
                let mut f = vec![false, false];
                f.extend(bits_of(0x3F, 6));
                f.extend(bits_of(u64::from(ocr), 32));
                f.extend(bits_of(0xFF, 8));
                self.answer(at, f);
            }
            (false, 2, State::Ready) => {
                let cid: Vec<bool> = (0..120).map(|i| i * 7 % 5 < 2).collect();
                let mut f = vec![false, false];
                f.extend(bits_of(0x3F, 6));
                f.extend(&cid);
                f.extend(bits_of(u64::from(crc7(&cid)), 7));
                f.push(true);
                self.state = State::Ident;
                self.answer(at, f);
            }
            (false, 3, State::Ident | State::Stby) => {
                let s = self.status(at);
                let short = (s >> 8 & 0xC000) | (s >> 6 & 0x2000) | (s & 0x1FFF);
                self.state = State::Stby;
                self.answer(at, frame(false, 3, u32::from(self.rca) << 16 | short));
            }
            (false, 7, State::Stby) if addressed => {
                self.r1(at, 0);
                self.state = State::Tran;
                self.busy_after(at);
            }
            (false, 13, State::Stby | State::Tran | State::Data) if addressed => self.r1(at, 0),
            (true, 6, State::Tran) => {
                self.wide = arg & 3 == 2;
                self.r1(at, 0);
            }
            (false, 16, State::Tran) => {
                if arg != 512 {
                    self.violation(&format!("CMD16 with a block length of {arg}"));
                }
                self.r1(at, 0);
            }
            (false, 6, State::Tran) if self.cmd6 => {
                self.r1(at, 0);
                let set = arg >> 31 == 1;
                let took = match arg & 0xF {
                    1 if self.grants_hs => 1,
                    0xF => u8::from(self.hs),
                    0 => 0,
                    _ => 0xF,
                };
                let mut status = [0u8; 64];
                status[1] = 100;
                status[13] = if self.grants_hs { 3 } else { 1 };
                status[12] = 0x80;
                status[16] = took;
                self.switching = set && took == 1;
                self.send_block(&status, self.nac);
            }
            (false, 17 | 18, State::Tran) => {
                let mut flags = 0u32;
                let block = if self.hc {
                    arg
                } else {
                    if !arg.is_multiple_of(512) {
                        self.violation(&format!(
                            "a read at byte {arg} of a standard-capacity card"
                        ));
                        flags |= 1 << 30;
                    }
                    arg / 512
                };
                if block >= self.blocks {
                    flags |= 1 << 31;
                }
                self.r1(at, flags);
                if flags == 0 {
                    self.state = State::Data;
                    self.reading = Some((block, idx == 18));
                    self.past_end = false;
                    self.send_block(&self.block(block), self.nac);
                }
            }
            // A write: CMD24 one block, CMD25 many. The address is
            // checked as a read's is (section 4.3.14); the bytes then come
            // in on the four lines, which ACMD6 must have set.
            (false, 24 | 25, State::Tran) => {
                let mut flags = 0u32;
                let block = if self.hc {
                    arg
                } else {
                    if !arg.is_multiple_of(512) {
                        self.violation(&format!(
                            "a write at byte {arg} of a standard-capacity card"
                        ));
                        flags |= 1 << 30;
                    }
                    arg / 512
                };
                if block >= self.blocks {
                    flags |= 1 << 31;
                }
                if !self.wide {
                    self.violation("a write asked for before ACMD6 set four lines");
                }
                self.r1(at, flags);
                if flags == 0 {
                    self.state = State::Data;
                    self.wr = Some(WrRecv {
                        block,
                        multi: idx == 25,
                        phase: 0,
                        nib: 0,
                        hi: None,
                        bytes: Vec::new(),
                        crc: [0; 4],
                    });
                }
            }
            (false, 12, State::Data) => {
                let past = self.quirk_last
                    && (self.past_end || self.reading.is_some_and(|(n, _)| n + 1 >= self.blocks));
                self.r1(at, u32::from(past) << 31);
                self.reading = None;
                self.wr = None;
                self.dat_q.clear();
                self.state = State::Tran;
                self.busy_after(at);
            }
            _ => self.refuse(at),
        }
    }
}

// ---------------------------------------------------------------------------
// The model, by hand
// ---------------------------------------------------------------------------

/// A host of one function: clock the card, with or without a bit on the
/// command line.
struct Hand {
    card: Card,
    cycle: u64,
    period: u64,
}

impl Hand {
    fn new(card: Card) -> Hand {
        Hand {
            card,
            cycle: 0,
            period: 8,
        }
    }

    /// One clock; what the host would sample on its rising edge.
    fn clock(&mut self, bit: Option<bool>) -> (bool, u8) {
        self.clock_dat(bit, None)
    }

    /// As `clock`, also driving `dat` on the four data lines for a write.
    fn clock_dat(&mut self, bit: Option<bool>, dat: Option<u8>) -> (bool, u8) {
        self.cycle += self.period / 2;
        self.card.fall();
        let seen = (
            self.card.cmd_out.unwrap_or(true),
            self.card.dat_out.unwrap_or(0xF),
        );
        self.cycle += self.period - self.period / 2;
        self.card
            .rise(self.cycle, bit.unwrap_or(true), bit.is_some(), dat);
        seen
    }

    /// Drive a block's nibbles out, start bit to end bit, as the host
    /// does for a write.
    fn send_block(&mut self, nibs: &[u8]) {
        for &n in nibs {
            self.clock_dat(None, Some(n));
        }
    }

    fn idle(&mut self, n: u32) {
        for _ in 0..n {
            self.clock(None);
        }
    }

    fn send(&mut self, bits: &[bool]) {
        for &b in bits {
            self.clock(Some(b));
        }
    }

    /// The `n` bits of a response, if one starts within 70 clocks.
    fn response(&mut self, n: usize) -> Option<Vec<bool>> {
        for _ in 0..70 {
            if !self.clock(None).0 {
                let mut bits = vec![false];
                while bits.len() < n {
                    bits.push(self.clock(None).0);
                }
                return Some(bits);
            }
        }
        None
    }

    /// A command and its 48-bit response, then the eight clocks.
    fn cmd(&mut self, idx: u8, arg: u32) -> Option<u32> {
        self.send(&frame(true, idx, arg));
        let r = self.response(if idx == 2 { 136 } else { 48 });
        self.idle(8);
        r.map(|bits| cast(num(&bits[8..40])))
    }

    /// To the transfer state with four data lines, the legal way.
    fn bring_up(&mut self) {
        self.idle(80);
        self.cmd(0, 0);
        assert_eq!(self.cmd(8, 0x1AA), Some(0x1AA));
        loop {
            self.cmd(55, 0).expect("CMD55");
            let ocr = self.cmd(41, 0x4030_0000).expect("ACMD41");
            if ocr >> 31 == 1 {
                break;
            }
        }
        self.cmd(2, 0).expect("CMD2");
        let rca = self.cmd(3, 0).expect("CMD3") >> 16;
        self.period = 4;
        self.cmd(7, rca << 16).expect("CMD7");
        self.idle(16);
        self.cmd(55, rca << 16).expect("CMD55");
        self.cmd(6, 2).expect("ACMD6");
    }

    /// The nibbles of a data block, start to end, if one starts.
    fn block(&mut self, nibbles: usize) -> Option<Vec<u8>> {
        for _ in 0..200 {
            if self.clock(None).1 & 1 == 0 {
                let mut nibs = vec![0u8];
                while nibs.len() < nibbles {
                    nibs.push(self.clock(None).1);
                }
                return Some(nibs);
            }
        }
        None
    }

    /// The CRC-status token the card drives on DAT0 after a written block:
    /// its three bits, if one starts within 50 clocks (section 4.6.2.2).
    fn token(&mut self) -> Option<u8> {
        for _ in 0..50 {
            if self.clock(None).1 & 1 == 0 {
                let mut s = 0u8;
                for _ in 0..3 {
                    s = (s << 1) | (self.clock(None).1 & 1);
                }
                self.clock(None); // the end bit
                return Some(s);
            }
        }
        None
    }

    /// Clock until the card lets go of DAT0 (leaves busy).
    fn wait_busy(&mut self) {
        for _ in 0..5000 {
            if self.clock(None).1 & 1 == 1 {
                return;
            }
        }
    }
}

#[test]
fn the_model_knows_its_crcs() {
    // The frames of SPI-mode initialisation, printed everywhere, with the
    // CRC7 and the end bit as their last byte.
    for (idx, arg, last) in [
        (0u8, 0u32, 0x95u64),
        (8, 0x1AA, 0x87),
        (55, 0, 0x65),
        (41, 0x4000_0000, 0x77),
    ] {
        let f = frame(true, idx, arg);
        assert_eq!(num(&f[40..48]), last, "the last byte of CMD{idx}");
    }
    // And the CRC16 of an erased block.
    let ones = vec![true; 512 * 8];
    assert_eq!(crc16(&ones), 0x7FA1);
    // A block on four lines carries one CRC16 a line: taken apart again,
    // each line's bits and its CRC come to zero.
    let nibs = data_nibbles(&blocks_of(77, 1));
    assert_eq!(nibs.len(), 1042);
    for l in 0..4 {
        let line: Vec<bool> = nibs[1..1041].iter().map(|n| n >> l & 1 == 1).collect();
        assert_eq!(crc16(&line), 0, "line {l}");
    }
}

#[test]
fn the_model_takes_a_legal_session() {
    let mut h = Hand::new(Card::sdhc());
    h.bring_up();
    // One block.
    h.send(&frame(true, 17, 5));
    let nibs = h.block(1042).expect("a block");
    assert_eq!(nibs, data_nibbles(&blocks_of(5, 1)));
    h.idle(8);
    // Blocks until CMD12.
    h.send(&frame(true, 18, 9));
    for b in 9..12 {
        assert_eq!(
            h.block(1042).expect("a block"),
            data_nibbles(&blocks_of(b, 1))
        );
    }
    let status = h.cmd(12, 0).expect("CMD12");
    assert_eq!(
        status >> 9 & 0xF,
        5,
        "CMD12 is answered from the data state"
    );
    h.idle(16);
    assert_eq!(h.card.state, State::Tran);
    assert!(h.block(1042).is_none(), "nothing after CMD12");
    // High speed.
    h.send(&frame(true, 6, 0x80FF_FFF1));
    let nibs = h.block(146).expect("the switch status");
    assert_eq!(nibs[34], 1, "bits 379 to 376");
    h.idle(8);
    assert!(h.card.hs);
    h.period = 2;
    let rca = u32::from(h.card.rca);
    assert_eq!(h.cmd(13, rca << 16).map(|s| s >> 9 & 0xF), Some(4));
    assert_eq!(h.card.violations, Vec::<String>::new());
    assert_eq!(h.card.illegals, Vec::<String>::new());
}

/// Runs `f` on a fresh card and returns what the card objected to.
fn objections(card: Card, f: impl FnOnce(&mut Hand)) -> (Vec<String>, Vec<String>) {
    let mut h = Hand::new(card);
    f(&mut h);
    (h.card.violations, h.card.illegals)
}

fn expect_violation(card: Card, what: &str, f: impl FnOnce(&mut Hand)) {
    let (v, _) = objections(card, f);
    assert!(
        v.iter().any(|e| e.contains(what)),
        "the model let through \"{what}\"; it said {v:?}"
    );
}

#[test]
fn the_model_catches_a_wrong_host() {
    expect_violation(Card::sdhc(), "before the 74", |h| {
        h.idle(60);
        h.cmd(0, 0);
    });
    expect_violation(Card::sdhc(), "wrong CRC7", |h| {
        h.idle(80);
        let mut f = frame(true, 0, 0);
        f[44] = !f[44];
        h.send(&f);
    });
    expect_violation(Card::sdhc(), "where 8 are owed", |h| {
        h.idle(80);
        h.send(&frame(true, 0, 0));
        h.idle(5);
        h.send(&frame(true, 8, 0x1AA));
    });
    expect_violation(Card::sdhc(), "shortest allowed", |h| {
        h.period = 6;
        h.idle(80);
    });
    expect_violation(Card::sdhc(), "shortest allowed", |h| {
        h.bring_up();
        h.period = 2;
        h.idle(4);
    });
    expect_violation(Card::sdhc(), "voltage window", |h| {
        h.idle(80);
        h.cmd(0, 0);
        h.cmd(55, 0);
        h.cmd(41, 0x4000_0000);
    });
    expect_violation(Card::sdhc(), "supply range", |h| {
        h.idle(80);
        h.cmd(0, 0);
        h.cmd(8, 0x2AA);
    });
    expect_violation(Card::sdhc(), "not the card's", |h| {
        h.bring_up();
        h.cmd(55, 0);
    });
    expect_violation(Card::sdsc(), "byte 513", |h| {
        h.bring_up();
        h.cmd(17, 513);
    });
    expect_violation(Card::sdsc(), "block length", |h| {
        h.bring_up();
        h.cmd(16, 1024);
    });
    expect_violation(Card::sdhc(), "before ACMD6", |h| {
        h.bring_up();
        let rca = u32::from(h.card.rca);
        h.cmd(55, rca << 16);
        h.cmd(6, 0);
        h.cmd(17, 0);
    });
    expect_violation(Card::sdhc(), "while the card does", |h| {
        h.idle(80);
        h.cmd(0, 0);
        h.send(&frame(true, 8, 0x1AA));
        h.idle(6);
        h.clock(Some(true));
    });

    // Out of order is not a violation of the wire but a command the card
    // does not take: unanswered, and in the next status.
    let (v, i) = objections(Card::sdhc(), |h| {
        h.idle(80);
        h.cmd(0, 0);
        assert_eq!(h.cmd(17, 0), None, "a read from the idle state");
        assert_eq!(h.cmd(2, 0), None, "CMD2 before ACMD41");
        let s = h.cmd(55, 0).expect("CMD55");
        assert_eq!(s >> 22 & 1, 1, "ILLEGAL_COMMAND, a command late");
        let s = h.cmd(55, 0).expect("CMD55");
        assert_eq!(s >> 22 & 1, 0, "and cleared by being read");
    });
    assert_eq!(v, Vec::<String>::new());
    assert_eq!(i, ["CMD17 in Idle", "CMD2 in Idle"]);

    // A high-capacity card that is not told the host knows of them never
    // leaves busy; neither does one that was not sent CMD8.
    for (cmd8, arg) in [(true, 0x0030_0000), (false, 0x4030_0000)] {
        let (v, _) = objections(Card::sdhc(), |h| {
            h.idle(80);
            h.cmd(0, 0);
            if cmd8 {
                h.cmd(8, 0x1AA);
            }
            for _ in 0..20 {
                h.cmd(55, 0);
                assert_eq!(h.cmd(41, arg).map(|o| o >> 31), Some(0));
            }
        });
        assert_eq!(v, Vec::<String>::new());
    }

    // A read that starts past the card's end is answered with
    // OUT_OF_RANGE and no data.
    let (v, _) = objections(Card::sdhc(), |h| {
        h.bring_up();
        let blocks = h.card.blocks;
        h.send(&frame(true, 17, blocks));
        let r = h.response(48).expect("a response");
        assert_eq!(num(&r[8..9]), 1);
        assert!(h.block(1042).is_none());
    });
    assert_eq!(v, Vec::<String>::new());
}

// ---------------------------------------------------------------------------
// The bench
// ---------------------------------------------------------------------------

/// The host's parameters. The defaults are a system clock of 3.2 MHz, so
/// that identification is eight cycles a clock, default speed four (with
/// `DS_HZ` lowered to say so) and high speed two, and limits short
/// enough to wait out.
#[derive(Clone, Copy)]
struct Params {
    clk_hz: u64,
    init_hz: u64,
    ds_hz: u64,
    hs_hz: u64,
    high_speed: bool,
    sample_ds: u32,
    sample_hs: u32,
    pwrup_us: u32,
    acmd41_ms: u32,
    read_ms: u32,
    busy_ms: u32,
    cnt_w: u32,
}

impl Params {
    fn sim() -> Params {
        Params {
            clk_hz: 3_200_000,
            init_hz: 400_000,
            ds_hz: 800_000,
            hs_hz: 1_600_000,
            high_speed: false,
            sample_ds: 1,
            sample_hs: 0,
            pwrup_us: 100,
            acmd41_ms: 20,
            read_ms: 2,
            busy_ms: 2,
            cnt_w: 16,
        }
    }

    fn list(&self) -> Vec<(&'static str, String)> {
        vec![
            ("CLK_HZ", self.clk_hz.to_string()),
            ("INIT_HZ", self.init_hz.to_string()),
            ("DS_HZ", self.ds_hz.to_string()),
            ("HS_HZ", self.hs_hz.to_string()),
            ("HIGH_SPEED", u8::from(self.high_speed).to_string()),
            ("SAMPLE_DS", self.sample_ds.to_string()),
            ("SAMPLE_HS", self.sample_hs.to_string()),
            ("PWRUP_US", self.pwrup_us.to_string()),
            ("ACMD41_MS", self.acmd41_ms.to_string()),
            ("READ_MS", self.read_ms.to_string()),
            ("BUSY_MS", self.busy_ms.to_string()),
            ("CNT_W", self.cnt_w.to_string()),
        ]
    }

    /// The shortest period the specification allows in each mode, in
    /// cycles of this clock: what the card holds the host to.
    fn min_period(&self) -> [u64; 3] {
        [
            self.clk_hz.div_ceil(self.init_hz),
            self.clk_hz.div_ceil(self.ds_hz),
            self.clk_hz.div_ceil(self.hs_hz),
        ]
    }

    fn design(&self) -> Design {
        design_of(&sources(PACKAGE), "sd_host", &self.list())
    }

    /// The host with its write path built (WRITE = 1).
    fn design_write(&self) -> Design {
        let mut params = self.list();
        params.push(("WRITE", "1".to_string()));
        design_of(&sources(PACKAGE), "sd_host", &params)
    }
}

const HALF: u64 = 5;

/// A simulation, a cycle at a time.
struct Sim<'d> {
    sim: Simulator<'d>,
    clk: NetHandle,
}

impl<'d> Sim<'d> {
    fn new(design: &'d Design) -> Sim<'d> {
        let mut sim = Simulator::new(design, SimOptions::default())
            .unwrap_or_else(|d| panic!("cannot simulate: {} problem(s)", d.len()));
        let clk = sim
            .net(&format!("{}.clk", sim.top_name()))
            .expect("a clock");
        sim.set(clk, Logic::from_bool(false));
        Sim { sim, clk }
    }

    fn net(&self, name: &str) -> NetHandle {
        let path = format!("{}.{name}", self.sim.top_name());
        self.sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net {path}"))
    }

    /// The net if the top has it; `None` if not (an optional port).
    fn try_net(&self, name: &str) -> Option<NetHandle> {
        self.sim.net(&format!("{}.{name}", self.sim.top_name()))
    }

    fn set(&mut self, h: NetHandle, width: u32, v: u64) {
        self.sim.set(h, Logic::from_u64(v, width));
    }

    fn get(&self, h: NetHandle) -> u64 {
        let value = self.sim.get(h);
        value
            .to_u64()
            .unwrap_or_else(|| panic!("{} holds x: {value}", self.sim.net_name(h)))
    }

    fn high(&self, h: NetHandle) -> bool {
        self.get(h) == 1
    }

    /// One rising edge, the inputs held across it.
    fn step(&mut self) {
        self.settle();
        self.edge();
    }

    /// Let the inputs settle with the clock still low: afterwards a
    /// combinational output reads as the value the next edge will act on.
    fn settle(&mut self) {
        self.sim.run_for(HALF);
    }

    /// The rising edge and the fall after it, the inputs held across both.
    fn edge(&mut self) {
        self.sim.set(self.clk, Logic::from_bool(true));
        self.sim.run_for(HALF);
        self.sim.set(self.clk, Logic::from_bool(false));
    }
}

/// The card's pins on a design, and the card behind them.
struct Pins {
    sd_clk: NetHandle,
    cmd_o: NetHandle,
    cmd_oe: NetHandle,
    cmd_i: NetHandle,
    dat_i: NetHandle,
    /// The host's DAT drivers, present only on a top that exposes them
    /// (the write-capable host). A read-only top has neither.
    dat_o: Option<NetHandle>,
    dat_oe: Option<NetHandle>,
    card: Card,
    /// Cycles between the card driving a line and the host's pin seeing
    /// it.
    trip: usize,
    pipe: VecDeque<(Option<bool>, Option<u8>)>,
    clk_was: bool,
    oe: bool,
    o: bool,
    cycle: u64,
}

impl Pins {
    fn new(s: &Sim<'_>, card: Card, trip: usize) -> Pins {
        Pins {
            sd_clk: s.net("sd_clk"),
            cmd_o: s.net("sd_cmd_o"),
            cmd_oe: s.net("sd_cmd_oe"),
            cmd_i: s.net("sd_cmd_i"),
            dat_i: s.net("sd_dat_i"),
            dat_o: s.try_net("sd_dat_o"),
            dat_oe: s.try_net("sd_dat_oe"),
            card,
            trip,
            pipe: VecDeque::new(),
            clk_was: false,
            oe: false,
            o: true,
            cycle: 0,
        }
    }

    /// Before the edge: what the host's pins see.
    fn drive(&mut self, s: &mut Sim<'_>) {
        let now = if self.card.present {
            (self.card.cmd_out, self.card.dat_out)
        } else {
            (None, None)
        };
        self.pipe.push_back(now);
        let (cmd, dat) = if self.pipe.len() > self.trip {
            self.pipe.pop_front().expect("one")
        } else {
            (None, None)
        };
        let line = if self.oe { self.o } else { cmd.unwrap_or(true) };
        s.set(self.cmd_i, 1, u64::from(line));
        s.set(self.dat_i, 4, u64::from(dat.unwrap_or(0xF)));
    }

    /// After the edge: what the card sees. Returns whether the card
    /// clock rose.
    fn watch(&mut self, s: &Sim<'_>) -> bool {
        self.cycle += 1;
        let clk = s.high(self.sd_clk);
        self.oe = s.high(self.cmd_oe);
        self.o = s.high(self.cmd_o);
        let rose = clk && !self.clk_was;
        if rose {
            // The nibble the host drives out for a write, if it drives.
            let dat_host = match (self.dat_o, self.dat_oe) {
                (Some(d), Some(oe)) if s.high(oe) => Some(cast::<u8>(s.get(d))),
                _ => None,
            };
            self.card
                .rise(self.cycle, !self.oe || self.o, self.oe, dat_host);
        } else if !clk && self.clk_was {
            self.card.fall();
        }
        self.clk_was = clk;
        rose
    }
}

/// How a request ended.
#[derive(Clone, Debug, Default, PartialEq)]
struct Done {
    code: u64,
    cmd: u64,
    resp: u64,
    bytes: Vec<u8>,
    /// Which byte had `rd_last`.
    last: Option<usize>,
}

struct Bench<'d> {
    s: Sim<'d>,
    pins: Pins,
    restart: NetHandle,
    ready: NetHandle,
    failed: NetHandle,
    card_hc: NetHandle,
    card_hs: NetHandle,
    cmd_valid: NetHandle,
    cmd_ready: NetHandle,
    cmd_lba: NetHandle,
    cmd_count: NetHandle,
    cmd_write: NetHandle,
    rd_data: NetHandle,
    rd_valid: NetHandle,
    rd_last: NetHandle,
    rd_ready: NetHandle,
    wr_data: NetHandle,
    wr_valid: NetHandle,
    wr_ready: NetHandle,
    done: NetHandle,
    err_code: NetHandle,
    err_cmd: NetHandle,
    err_resp: NetHandle,
    cnt_w: u32,
    /// Per cent of cycles the client is ready.
    ready_pct: u64,
    /// Per cent of cycles the write client offers its next byte.
    wr_pct: u64,
    rng: Rng,
    pending: VecDeque<(u32, u32)>,
    /// Bytes still to put on the write stream.
    wq: VecDeque<u8>,
    open: Done,
    dones: Vec<Done>,
    /// The longest the card clock stood still inside a request, in
    /// cycles.
    longest_stop: u64,
    since_rise: u64,
    errors: Vec<String>,
}

impl<'d> Bench<'d> {
    fn new(design: &'d Design, p: &Params, mut card: Card, trip: usize) -> Bench<'d> {
        card.min_period = p.min_period();
        let s = Sim::new(design);
        let pins = Pins::new(&s, card, trip);
        let mut b = Bench {
            restart: s.net("restart"),
            ready: s.net("ready"),
            failed: s.net("failed"),
            card_hc: s.net("card_hc"),
            card_hs: s.net("card_hs"),
            cmd_valid: s.net("cmd_valid"),
            cmd_ready: s.net("cmd_ready"),
            cmd_lba: s.net("cmd_lba"),
            cmd_count: s.net("cmd_count"),
            cmd_write: s.net("cmd_write"),
            rd_data: s.net("rd_data"),
            rd_valid: s.net("rd_valid"),
            rd_last: s.net("rd_last"),
            rd_ready: s.net("rd_ready"),
            wr_data: s.net("wr_data"),
            wr_valid: s.net("wr_valid"),
            wr_ready: s.net("wr_ready"),
            done: s.net("done"),
            err_code: s.net("err_code"),
            err_cmd: s.net("err_cmd"),
            err_resp: s.net("err_resp"),
            cnt_w: p.cnt_w,
            ready_pct: 100,
            wr_pct: 100,
            rng: Rng(0x5D_C0DE),
            pending: VecDeque::new(),
            wq: VecDeque::new(),
            open: Done::default(),
            dones: Vec::new(),
            longest_stop: 0,
            since_rise: 0,
            errors: Vec::new(),
            pins,
            s,
        };
        let rst_n = b.s.net("rst_n");
        for (h, w) in [
            (rst_n, 1),
            (b.restart, 1),
            (b.cmd_valid, 1),
            (b.cmd_lba, 32),
            (b.cmd_count, b.cnt_w),
            (b.cmd_write, 1),
            (b.rd_ready, 1),
            (b.wr_data, 8),
            (b.wr_valid, 1),
            (b.pins.cmd_i, 1),
        ] {
            b.s.set(h, w, 0);
        }
        b.s.set(b.pins.dat_i, 4, 0xF);
        b.s.step();
        b.s.step();
        b.s.set(rst_n, 1, 1);
        b
    }

    /// One cycle: the client's side, the card's side, the edge, and what
    /// the edge did.
    fn step(&mut self) {
        let ready = self.rng.below(100) < self.ready_pct;
        let offer = self.pending.front().copied();
        let (valid_was, ready_was) = (self.s.high(self.rd_valid), self.s.high(self.cmd_ready));
        let (data_was, last_was) = (self.s.get(self.rd_data), self.s.high(self.rd_last));
        self.s.set(self.rd_ready, 1, u64::from(ready));
        self.s.set(self.cmd_valid, 1, u64::from(offer.is_some()));
        if let Some((lba, count)) = offer {
            self.s.set(self.cmd_lba, 32, u64::from(lba));
            self.s.set(self.cmd_count, self.cnt_w, u64::from(count));
        }
        self.pins.drive(&mut self.s);
        self.s.step();

        if offer.is_some() && ready_was {
            self.pending.pop_front();
            self.since_rise = 0;
        }
        if valid_was && ready {
            if last_was {
                self.open.last = Some(self.open.bytes.len());
            }
            self.open.bytes.push(cast(data_was));
        }
        let rose = self.pins.watch(&self.s);
        if rose {
            // A byte nobody has taken stops the clock: that is the whole
            // of the back-pressure.
            if valid_was && !ready {
                self.errors.push(format!(
                    "cycle {}: the card clock rose with a byte waiting",
                    self.pins.cycle
                ));
            }
            self.since_rise = 0;
        } else if !self.s.high(self.ready) && !self.s.high(self.failed) {
            self.since_rise += 1;
            self.longest_stop = self.longest_stop.max(self.since_rise);
        }
        if self.s.high(self.done) {
            let mut d = std::mem::take(&mut self.open);
            d.code = self.s.get(self.err_code);
            d.cmd = self.s.get(self.err_cmd);
            d.resp = self.s.get(self.err_resp);
            self.dones.push(d);
        }
    }

    /// Steps until `f` holds; false if `limit` cycles pass first.
    fn until(&mut self, limit: u64, f: impl Fn(&Bench<'d>) -> bool) -> bool {
        for _ in 0..limit {
            if f(self) {
                return true;
            }
            self.step();
        }
        f(self)
    }

    /// Identification, to `ready` or to `failed`: true for `ready`.
    fn init(&mut self, limit: u64) -> bool {
        assert!(
            self.until(limit, |b| b.s.high(b.ready) || b.s.high(b.failed)),
            "neither ready nor failed after {limit} cycles: the host hangs"
        );
        self.s.high(self.ready)
    }

    fn code(&self) -> (u64, u64) {
        (self.s.get(self.err_code), self.s.get(self.err_cmd))
    }

    /// One request, to its `done`.
    fn read(&mut self, lba: u32, count: u32) -> Done {
        let n = self.dones.len();
        self.pending.push_back((lba, count));
        let limit = 40_000 + 12_000 * u64::from(count) * 100 / self.ready_pct.max(1);
        assert!(
            self.until(limit, |b| b.dones.len() > n),
            "no done {limit} cycles after a request for {count} block(s) at {lba}: the host hangs"
        );
        self.dones[n].clone()
    }

    /// A request that must come back whole and right.
    fn read_ok(&mut self, lba: u32, count: u32) {
        let d = self.read(lba, count);
        assert_eq!(
            d.code, 0,
            "error {} on CMD{} reading {count} at {lba}",
            d.code, d.cmd
        );
        let want = blocks_of(lba, count);
        assert_eq!(
            d.bytes.len(),
            want.len(),
            "bytes of {count} block(s) at {lba}"
        );
        assert!(d.bytes == want, "{count} block(s) at {lba} read wrong");
        assert_eq!(
            d.last,
            Some(want.len() - 1),
            "rd_last on the last byte only"
        );
    }

    /// One write request of `bytes` (512 * count of them) to its `done`.
    fn write(&mut self, lba: u32, count: u32, bytes: &[u8]) -> Done {
        assert_eq!(bytes.len(), 512 * count as usize, "a block's worth a block");
        let n = self.dones.len();
        self.wq = bytes.iter().copied().collect();
        let mut offered = true;
        let limit = 40_000 + 20_000 * u64::from(count) * 100 / self.wr_pct.max(1);
        for _ in 0..limit {
            if self.dones.len() > n {
                break;
            }
            self.wcycle(lba, count, &mut offered);
        }
        // Leave the write ports idle for whatever comes next.
        self.s.set(self.cmd_write, 1, 0);
        self.s.set(self.cmd_valid, 1, 0);
        self.s.set(self.wr_valid, 1, 0);
        assert!(
            self.dones.len() > n,
            "no done {limit} cycles into a write of {count} block(s) at {lba}: the host hangs"
        );
        self.dones[n].clone()
    }

    /// One cycle of a write: offer the command until taken, feed the byte
    /// stream when the host is ready for a byte (its ready is a pulse on a
    /// card-clock edge, so it is read after the inputs settle and before
    /// the edge), drive the card, and watch for `done`.
    fn wcycle(&mut self, lba: u32, count: u32, offered: &mut bool) {
        let ready_was = self.s.high(self.cmd_ready);
        self.s.set(self.cmd_valid, 1, u64::from(*offered));
        self.s.set(self.cmd_write, 1, 1);
        self.s.set(self.cmd_lba, 32, u64::from(lba));
        self.s.set(self.cmd_count, self.cnt_w, u64::from(count));
        // Hold a byte unless this is one of the cycles the client withholds
        // it, which stops the card clock -- the write back-pressure.
        let supply = self.rng.below(100) < self.wr_pct;
        let feed = if supply {
            self.wq.front().copied()
        } else {
            None
        };
        self.s.set(self.wr_valid, 1, u64::from(feed.is_some()));
        self.s.set(self.wr_data, 8, u64::from(feed.unwrap_or(0)));
        self.pins.drive(&mut self.s);
        self.s.settle();
        let consume = feed.is_some() && self.s.high(self.wr_ready);
        self.s.edge();
        if *offered && ready_was {
            *offered = false;
        }
        if consume {
            self.wq.pop_front();
        }
        self.pins.watch(&self.s);
        if self.s.high(self.done) {
            let mut d = std::mem::take(&mut self.open);
            d.code = self.s.get(self.err_code);
            d.cmd = self.s.get(self.err_cmd);
            d.resp = self.s.get(self.err_resp);
            self.dones.push(d);
        }
    }

    /// The commands the card heard, as `CMD17` and `ACMD41`.
    fn heard(&self) -> Vec<String> {
        self.pins
            .card
            .log
            .iter()
            .map(|(app, idx, _)| format!("{}CMD{idx}", if *app { "A" } else { "" }))
            .collect()
    }

    /// Nothing the card or the bench objected to.
    fn clean(&self) {
        assert_eq!(self.pins.card.violations, Vec::<String>::new());
        assert_eq!(self.errors, Vec::<String>::new());
    }
}

const INIT_LIMIT: u64 = 400_000;

/// A bench on a card, brought to `ready`.
fn up<'d>(design: &'d Design, p: &Params, card: Card) -> Bench<'d> {
    let mut b = Bench::new(design, p, card, 0);
    assert!(b.init(INIT_LIMIT), "identification failed: {:?}", b.code());
    b
}

// ---------------------------------------------------------------------------
// Identification
// ---------------------------------------------------------------------------

#[test]
fn a_high_capacity_card_is_identified_and_read() {
    let p = Params::sim();
    let d = p.design();
    let mut b = up(&d, &p, Card::sdhc());
    assert!(b.s.high(b.card_hc));
    assert!(!b.s.high(b.card_hs));
    // Every command of section 4.2.3's flow, in its order: two rounds of
    // ACMD41 answered busy and a third answered ready.
    assert_eq!(
        b.heard(),
        [
            "CMD0", "CMD8", "CMD55", "ACMD41", "CMD55", "ACMD41", "CMD55", "ACMD41", "CMD2",
            "CMD3", "CMD7", "CMD55", "ACMD6"
        ]
    );
    let log = &b.pins.card.log;
    assert_eq!(log[1].2, 0x1AA, "CMD8: 2.7-3.6 V and a pattern");
    assert_eq!(log[3].2, 0x4030_0000, "ACMD41: HCS and 3.2-3.4 V");
    assert_eq!(log[10].2, 0xB368_0000, "CMD7 to the address CMD3 gave");
    assert_eq!(log[12].2, 2, "ACMD6: four lines");
    assert!(!b.s.high(b.pins.sd_clk), "the clock rests low");

    b.read_ok(0, 1);
    b.read_ok(0x000F_FFFF, 1);
    b.read_ok(1234, 5);
    assert_eq!(
        b.heard()[13..],
        ["CMD17", "CMD17", "CMD18", "CMD12"],
        "one block is CMD17, more is CMD18 closed by CMD12"
    );
    assert_eq!(
        b.pins.card.log[15].2, 1234,
        "a block number, not a byte offset"
    );
    assert_eq!(b.pins.card.state, State::Tran);
    assert_eq!(b.pins.card.illegals, Vec::<String>::new());
    b.clean();
}

#[test]
fn a_standard_capacity_card_is_addressed_in_bytes() {
    let p = Params::sim();
    let d = p.design();
    for (card, v1) in [(Card::sdsc(), false), (Card::sdsc_v1(), true)] {
        let mut b = up(&d, &p, card);
        assert!(!b.s.high(b.card_hc));
        let heard = b.heard();
        assert_eq!(heard.last().map(String::as_str), Some("CMD16"));
        let acmd41 = b
            .pins
            .card
            .log
            .iter()
            .find(|c| c.0 && c.1 == 41)
            .expect("one");
        // A card that did not answer CMD8 is not told of high capacity.
        assert_eq!(acmd41.2 >> 30 & 1, u32::from(!v1));
        b.read_ok(3, 1);
        b.read_ok(40_000, 3);
        let reads: Vec<u32> = b
            .pins
            .card
            .log
            .iter()
            .filter(|c| !c.0 && (c.1 == 17 || c.1 == 18))
            .map(|c| c.2)
            .collect();
        assert_eq!(reads, [3 * 512, 40_000 * 512]);
        // A block its byte address cannot reach is refused by the host,
        // and the card hears nothing.
        let n = b.pins.card.log.len();
        let d = b.read(1 << 23, 1);
        assert_eq!((d.code, d.bytes.len()), (12, 0));
        assert_eq!(b.pins.card.log.len(), n);
        b.read_ok(7, 2);
        // The only command the older card refused is the CMD8 it does
        // not know; its ILLEGAL_COMMAND in the next status did not stop
        // the host.
        let want: &[&str] = if v1 { &["CMD8 in Idle"] } else { &[] };
        assert_eq!(b.pins.card.illegals, want);
        b.clean();
    }
}

#[test]
fn a_request_for_no_blocks_is_refused() {
    let p = Params::sim();
    let d = p.design();
    let mut b = up(&d, &p, Card::sdhc());
    let n = b.pins.card.log.len();
    let done = b.read(5, 0);
    assert_eq!((done.code, done.bytes.len()), (12, 0));
    assert_eq!(b.pins.card.log.len(), n, "the card hears nothing");
    b.read_ok(5, 1);
    b.clean();
}

#[test]
fn a_slow_card_is_waited_for_and_a_dead_one_is_not() {
    let p = Params::sim();
    let d = p.design();
    // Twenty rounds of ACMD41 with responses as late as they may be:
    // some 6 600 clocks of the 8 000 that 20 ms is at 400 kHz.
    let mut card = Card::sdhc();
    card.rounds = 20;
    card.ncr = 60;
    let mut b = up(&d, &p, card);
    assert_eq!(b.heard().iter().filter(|c| *c == "ACMD41").count(), 21);
    b.read_ok(9, 1);
    b.clean();

    // A card that never leaves busy: error 5 on ACMD41, at the limit and
    // not before it.
    let mut card = Card::sdhc();
    card.rounds = u32::MAX;
    let mut b = Bench::new(&d, &p, card, 0);
    assert!(!b.init(INIT_LIMIT));
    assert_eq!(b.code(), (5, 41));
    let rounds = b.heard().iter().filter(|c| *c == "ACMD41").count() as u64;
    // 20 ms at 400 kHz is 8 000 clocks, and a round is two commands and
    // two responses of 48 with their waits, some 220.
    assert!((34..=38).contains(&rounds), "{rounds} rounds");
    b.clean();

    // A card that says it is ready with a window that has no 3.2-3.4 V
    // in it: error 6.
    let mut card = Card::sdhc();
    card.ocr_shown = Some(0x0000_8000);
    let mut b = Bench::new(&d, &p, card, 0);
    assert!(!b.init(INIT_LIMIT));
    assert_eq!(b.code(), (6, 41));
    b.clean();

    // No card: CMD8 unanswered is an old card, CMD55 unanswered is none.
    let mut card = Card::sdhc();
    card.present = false;
    let mut b = Bench::new(&d, &p, card, 0);
    assert!(!b.init(INIT_LIMIT));
    assert_eq!(b.code(), (1, 55));
    assert!(
        !b.s.high(b.pins.sd_clk),
        "the clock stops when it has failed"
    );

    // And one put in afterwards is found by `restart`.
    b.pins.card.present = true;
    b.s.set(b.restart, 1, 1);
    b.step();
    b.s.set(b.restart, 1, 0);
    assert!(b.init(INIT_LIMIT));
    assert_eq!(b.code().0, 0);
    b.read_ok(77, 2);
    b.clean();
}

// ---------------------------------------------------------------------------
// Responses that are wrong
// ---------------------------------------------------------------------------

/// Identification on a card with one fault: the code and the command.
fn init_code(d: &Design, p: &Params, fault: Fault) -> (u64, u64) {
    let mut card = Card::sdhc();
    card.faults.push(fault);
    let mut b = Bench::new(d, p, card, 0);
    assert!(!b.init(INIT_LIMIT), "identification went through {fault:?}");
    assert!(!b.s.high(b.pins.sd_clk));
    b.clean();
    b.code()
}

#[test]
fn a_wrong_response_stops_identification_with_its_code() {
    let p = Params::sim();
    let d = p.design();
    let app = |idx, nth| At {
        app: true,
        idx,
        nth,
    };
    // Each command of the flow, unanswered: error 1 on that command.
    // (CMD8 unanswered is not an error; CMD0 has no answer.)
    for a in [
        at(55, 0),
        app(41, 1),
        at(2, 0),
        at(3, 0),
        at(7, 0),
        at(55, 3),
        app(6, 0),
    ] {
        assert_eq!(
            init_code(&d, &p, Fault::Silent(a)),
            (1, u64::from(a.idx)),
            "{a:?}"
        );
    }
    // Each response that has a CRC7, with it wrong: error 2. The long
    // response's covers its content only, and is checked too.
    for a in [at(8, 0), at(55, 1), at(2, 0), at(3, 0), at(7, 0), app(6, 0)] {
        assert_eq!(
            init_code(&d, &p, Fault::BadCrc(a)),
            (2, u64::from(a.idx)),
            "{a:?}"
        );
    }
    // CMD8's pattern not echoed: error 4.
    assert_eq!(init_code(&d, &p, Fault::Status(at(8, 0), 0x0FF)), (4, 8));
    // Another command's index, a low end bit: error 3.
    assert_eq!(init_code(&d, &p, Fault::WrongIndex(at(3, 0))), (3, 3));
    assert_eq!(init_code(&d, &p, Fault::EndLow(at(7, 0))), (3, 7));
    assert_eq!(init_code(&d, &p, Fault::EndLow(app(41, 0))), (3, 41));
    // An error bit in a status: error 7. A locked card is one.
    assert_eq!(init_code(&d, &p, Fault::Status(at(7, 0), 1 << 25)), (7, 7));
    assert_eq!(init_code(&d, &p, Fault::Status(app(6, 0), 1 << 19)), (7, 6));
    // Busy that never ends after CMD7: error 11.
    assert_eq!(init_code(&d, &p, Fault::Stuck(at(7, 0))), (11, 7));
}

#[test]
fn the_ocr_has_no_crc_and_is_not_held_to_one() {
    // R3's seven CRC bits are ones (section 4.9.4): a host that checked
    // them would fail every card. The fault flips one of them and
    // identification must still go through.
    let p = Params::sim();
    let d = p.design();
    let mut card = Card::sdhc();
    card.faults.push(Fault::BadCrc(At {
        app: true,
        idx: 41,
        nth: 0,
    }));
    let mut b = up(&d, &p, card);
    b.read_ok(2, 1);
    b.clean();
}

// ---------------------------------------------------------------------------
// Reads that go wrong
// ---------------------------------------------------------------------------

/// A read of `count` blocks at block 100 on a card with `faults`, then a
/// good one: the failed read's end, and what the card heard for it.
fn failed_read(
    d: &Design,
    p: &Params,
    faults: &[Fault],
    count: u32,
    illegals: &[&str],
) -> (Done, Vec<String>) {
    let mut b = up(d, p, Card::sdhc());
    b.pins.card.faults.extend_from_slice(faults);
    let n = b.pins.card.log.len();
    let done = b.read(100, count);
    let heard = b.heard()[n..].to_vec();
    assert!(
        b.s.high(b.ready),
        "the host is ready again after error {}",
        done.code
    );
    assert_eq!(
        b.pins.card.state,
        State::Tran,
        "and the card is in the transfer state"
    );
    assert_eq!(b.pins.card.illegals, illegals);
    b.pins.card.faults.clear();
    b.read_ok(200, 1);
    b.read_ok(300, 4);
    b.clean();
    (done, heard)
}

#[test]
fn a_wrong_block_is_reported_and_the_next_read_works() {
    let p = Params::sim();
    let d = p.design();
    // One bit of the data, on each line in turn; one bit of the CRC.
    // Error 9, and the block's bytes have been given out all the same.
    for (at_nib, mask) in [
        (1usize, 1u8),
        (500, 2),
        (1024, 4),
        (700, 8),
        (1025, 1),
        (1040, 8),
    ] {
        let f = Fault::Data {
            block: 0,
            at: at_nib,
            mask,
        };
        let (done, heard) = failed_read(&d, &p, &[f], 1, &["CMD12 in Tran"]);
        assert_eq!((done.code, done.cmd), (9, 17), "nibble {at_nib}");
        assert_eq!(done.bytes.len(), 512);
        // CMD12 to a card that had finished its block is an illegal
        // command; CMD13 takes that, and says transfer state.
        assert_eq!(heard, ["CMD17", "CMD12", "CMD13"]);
    }
    // The end bit of a line low: error 10.
    let f = Fault::Data {
        block: 0,
        at: 1041,
        mask: 2,
    };
    assert_eq!(failed_read(&d, &p, &[f], 1, &["CMD12 in Tran"]).0.code, 10);

    // The third block of five: the first two are whole, the read stops
    // there, and the card is stopped with CMD12.
    let f = Fault::Data {
        block: 2,
        at: 9,
        mask: 4,
    };
    let (done, heard) = failed_read(&d, &p, &[f], 5, &[]);
    assert_eq!((done.code, done.cmd), (9, 18));
    assert_eq!(done.bytes.len(), 3 * 512);
    assert!(done.bytes[..1024] == blocks_of(100, 2)[..]);
    assert_eq!(done.last, None, "rd_last was never given");
    assert_eq!(heard, ["CMD18", "CMD12", "CMD13"]);
}

#[test]
fn a_read_that_never_starts_ends_at_the_limit() {
    let p = Params::sim();
    let d = p.design();
    let (done, heard) = failed_read(&d, &p, &[Fault::NoData { block: 0 }], 1, &[]);
    assert_eq!((done.code, done.cmd, done.bytes.len()), (8, 17, 0));
    assert_eq!(heard, ["CMD17", "CMD12", "CMD13"]);
    // The second block of three.
    let (done, _) = failed_read(&d, &p, &[Fault::NoData { block: 1 }], 3, &[]);
    assert_eq!((done.code, done.bytes.len()), (8, 512));

    // A block that starts just inside the limit is taken: 2 ms at
    // 800 kHz is 1 600 clocks.
    let mut b = up(&d, &p, Card::sdhc());
    b.pins.card.nac = 1_500;
    b.pins.card.gap = 1_500;
    b.read_ok(10, 2);
    b.pins.card.nac = 1_700;
    assert_eq!(b.read(10, 1).code, 8);
    b.clean();
}

#[test]
fn a_wrong_response_to_a_read_is_reported_and_the_next_read_works() {
    let p = Params::sim();
    let d = p.design();
    // Unanswered: the card never heard it, so the CMD12 that follows is
    // an illegal command to it.
    let (done, heard) = failed_read(&d, &p, &[Fault::Silent(at(17, 0))], 1, &["CMD12 in Tran"]);
    assert_eq!((done.code, done.cmd, done.bytes.len()), (1, 17, 0));
    assert_eq!(heard, ["CMD17", "CMD12", "CMD13"]);
    // A wrong CRC7: the card is sending, and is stopped.
    let (done, _) = failed_read(&d, &p, &[Fault::BadCrc(at(18, 0))], 4, &[]);
    assert_eq!((done.code, done.cmd), (2, 18));
    // An error bit in the status of the read (the card's ECC failed).
    let (done, _) = failed_read(&d, &p, &[Fault::Status(at(18, 0), 1 << 21)], 4, &[]);
    assert_eq!((done.code, done.cmd), (7, 18));
    assert_eq!(done.resp >> 21 & 1, 1, "err_resp holds the status");
    // CMD12 itself unheard: the read's bytes were all given, it is an
    // error, and CMD12 is sent again, because the card is still sending.
    let (done, heard) = failed_read(&d, &p, &[Fault::Silent(at(12, 0))], 2, &[]);
    assert_eq!((done.code, done.cmd, done.bytes.len()), (1, 12, 1024));
    assert_eq!(heard, ["CMD18", "CMD12", "CMD12", "CMD13"]);
    // Or answered with an error in its status: the second CMD12 finds a
    // card that has stopped.
    let f = Fault::Status(at(12, 0), 1 << 20);
    let (done, _) = failed_read(&d, &p, &[f], 2, &["CMD12 in Tran"]);
    assert_eq!((done.code, done.cmd), (7, 12));
    assert_eq!(done.resp >> 20 & 1, 1);
}

#[test]
fn a_read_past_the_end_is_the_cards_error() {
    let p = Params::sim();
    let d = p.design();
    let mut b = up(&d, &p, Card::sdhc());
    b.pins.card.quirk_last = true;
    let end = b.pins.card.blocks;
    // The card's own OUT_OF_RANGE: error 7, the status in `err_resp`.
    let done = b.read(end, 1);
    assert_eq!((done.code, done.cmd, done.bytes.len()), (7, 17, 0));
    assert_eq!(done.resp >> 31, 1);
    assert!(b.s.high(b.ready));
    // The last blocks, read with CMD18: the card may say OUT_OF_RANGE in
    // CMD12's status though nothing was wrong, and that is not an error.
    b.read_ok(end - 3, 3);
    b.read_ok(end - 1, 1);
    // A read that runs off the end: the blocks there are come, and then
    // none, and it ends at the limit.
    let done = b.read(end - 2, 4);
    assert_eq!((done.code, done.bytes.len()), (8, 1024));
    b.read_ok(0, 1);
    b.clean();
}

#[test]
fn a_card_that_stays_busy_or_goes_away_does_not_hang_the_host() {
    let p = Params::sim();
    let d = p.design();
    // Busy for a while after CMD12 is waited out.
    let mut b = up(&d, &p, Card::sdhc());
    b.pins.card.busy = 1_000;
    b.read_ok(50, 2);
    b.clean();

    // Busy for ever: error 11 on CMD12; CMD13 still answers and the card
    // is in the transfer state, so the host is ready -- and a card that
    // truly held DAT0 low would fail the next read at its start bit.
    let mut b = up(&d, &p, Card::sdhc());
    b.pins.card.faults.push(Fault::Stuck(at(12, 0)));
    let done = b.read(50, 2);
    assert_eq!((done.code, done.cmd, done.bytes.len()), (11, 12, 1024));
    b.clean();

    // The card pulled out in the middle of a block: the read ends with
    // an error, the host says `failed`, and `restart` finds the card
    // that was put back.
    let mut b = up(&d, &p, Card::sdhc());
    b.pending.push_back((60, 8));
    assert!(b.until(60_000, |b| b.open.bytes.len() >= 700));
    b.pins.card.present = false;
    assert!(b.until(200_000, |b| !b.dones.is_empty()), "the host hangs");
    let done = b.dones[0].clone();
    assert!(
        done.code == 9 || done.code == 10 || done.code == 8,
        "error {}",
        done.code
    );
    assert!(b.s.high(b.failed) && !b.s.high(b.ready));
    assert!(!b.s.high(b.pins.sd_clk));
    b.pins.card = Card::sdsc();
    b.pins.card.min_period = p.min_period();
    b.s.set(b.restart, 1, 1);
    b.step();
    b.s.set(b.restart, 1, 0);
    assert!(b.init(INIT_LIMIT));
    assert!(!b.s.high(b.card_hc), "and it is another kind of card");
    b.read_ok(60, 3);
    b.clean();
}

// ---------------------------------------------------------------------------
// Writes
// ---------------------------------------------------------------------------

/// Some bytes nothing like a fresh block's, so a write landing is plain.
fn to_write(lba: u32, count: u32) -> Vec<u8> {
    (0..512 * count)
        .map(|i| {
            let x = (u64::from(lba) << 20 ^ u64::from(i)).wrapping_mul(0xD1B5_4A32_D192_ED03);
            cast((x >> 27) & 0xFF)
        })
        .collect()
}

#[test]
fn the_model_takes_a_write() {
    // The model, driven by hand through a legal write and a wrong one, so a
    // model that accepted anything would be caught. Accepted is "010"; a
    // block whose CRC the host got wrong is a CRC error, "101".
    let mut h = Hand::new(Card::sdhc());
    h.bring_up();
    let bytes = to_write(5, 1);
    h.send(&frame(true, 24, 5));
    h.response(48).expect("R1 to CMD24");
    h.idle(2);
    h.send_block(&data_nibbles(&bytes));
    assert_eq!(h.token(), Some(0b010), "a good block is accepted");
    h.wait_busy();
    assert_eq!(h.card.block(5), bytes, "the bytes landed on the card");

    // The same block with one CRC bit wrong: a CRC error.
    let mut nibs = data_nibbles(&bytes);
    nibs[1030] ^= 1;
    h.send(&frame(true, 24, 6));
    h.response(48).expect("R1");
    h.idle(2);
    h.send_block(&nibs);
    assert_eq!(h.token(), Some(0b101), "a bad CRC is rejected");
    h.wait_busy();
    assert_eq!(h.card.violations, Vec::<String>::new());
}

#[test]
fn a_single_block_write_lands_and_reads_back() {
    let p = Params::sim();
    let d = p.design_write();
    let mut b = up(&d, &p, Card::sdhc());
    let n = b.pins.card.log.len();
    let bytes = to_write(1234, 1);
    let done = b.write(1234, 1, &bytes);
    assert_eq!(done.code, 0, "a clean CMD24, error {}", done.code);
    assert_eq!(b.heard()[n..], ["CMD24"], "one block is CMD24, no CMD12");
    assert_eq!(b.pins.card.block(1234), bytes, "the bytes are on the card");
    // And the host reads back what it wrote.
    let rd = b.read(1234, 1);
    assert_eq!(rd.code, 0);
    assert_eq!(rd.bytes, bytes, "a read returns the written block");
    b.clean();
}

#[test]
fn a_multi_block_write_is_cmd25_closed_by_cmd12() {
    let p = Params::sim();
    let d = p.design_write();
    let mut b = up(&d, &p, Card::sdhc());
    let n = b.pins.card.log.len();
    let bytes = to_write(40, 3);
    let done = b.write(40, 3, &bytes);
    assert_eq!(done.code, 0, "no error, got {}", done.code);
    assert_eq!(
        b.heard()[n..],
        ["CMD25", "CMD12"],
        "several blocks are CMD25 closed by CMD12"
    );
    for k in 0..3usize {
        assert_eq!(
            b.pins.card.block(40 + cast::<u32>(k as u64)),
            bytes[k * 512..(k + 1) * 512],
            "block {k} landed"
        );
    }
    let rd = b.read(40, 3);
    assert_eq!(rd.code, 0);
    assert_eq!(rd.bytes, bytes, "the three blocks read back");
    b.clean();
}

#[test]
fn a_standard_capacity_card_is_written_in_bytes() {
    // The write address is a byte offset on an SDSC card, a block number on
    // an SDHC one -- the same rule reads follow (section 4.3.14).
    let p = Params::sim();
    let d = p.design_write();
    let mut b = up(&d, &p, Card::sdsc());
    let bytes = to_write(300, 2);
    assert_eq!(b.write(300, 2, &bytes).code, 0);
    let reads: Vec<u32> = b
        .pins
        .card
        .log
        .iter()
        .filter(|c| !c.0 && (c.1 == 24 || c.1 == 25))
        .map(|c| c.2)
        .collect();
    assert_eq!(reads, [300 * 512], "CMD25 argument is the byte address");
    assert_eq!(b.read(300, 2).bytes, bytes);
    b.clean();
}

#[test]
fn a_rejected_write_is_reported_and_the_host_recovers() {
    let p = Params::sim();
    let d = p.design_write();
    let mut b = up(&d, &p, Card::sdhc());
    b.pins.card.faults.push(Fault::WriteBad { nth: 0 });
    let done = b.write(7, 1, &to_write(7, 1));
    assert_eq!(
        (done.code, done.cmd),
        (14, 24),
        "a CRC-error token is error 14 on CMD24"
    );
    assert!(b.s.high(b.ready), "the host is ready again");
    assert_eq!(b.pins.card.state, State::Tran, "the card is in transfer");
    // A good write after the rejection goes through.
    b.pins.card.faults.clear();
    let bytes = to_write(7, 1);
    assert_eq!(b.write(7, 1, &bytes).code, 0);
    assert_eq!(b.pins.card.block(7), bytes);
    b.clean();
}

#[test]
fn write_busy_is_waited_out_and_a_stuck_card_is_bounded() {
    let p = Params::sim();
    let d = p.design_write();

    // A card busy a long but finite time after each block: the write waits
    // it out and completes, every byte landing.
    let mut b = up(&d, &p, Card::sdhc());
    b.pins.card.wbusy = 1_200;
    let bytes = to_write(50, 2);
    assert_eq!(b.write(50, 2, &bytes).code, 0);
    assert_eq!(b.pins.card.block(51), bytes[512..]);
    b.clean();

    // A card that never leaves busy after the block it wrote: error 11,
    // bounded by BUSY_MS, and the host recovers to ready.
    let mut b = up(&d, &p, Card::sdhc());
    b.pins.card.faults.push(Fault::WriteStuck { nth: 0 });
    let done = b.write(9, 1, &to_write(9, 1));
    assert_eq!((done.code, done.cmd), (11, 24), "busy for ever is error 11");
    assert!(b.s.high(b.ready));
    b.clean();
}

#[test]
fn a_write_client_that_stalls_the_stream_loses_nothing() {
    // The client holds its bytes back some of the time, which stops the
    // card clock (the write back-pressure); every byte still lands.
    let p = Params::sim();
    let d = p.design_write();
    for pct in [80u64, 40, 15] {
        let mut b = up(&d, &p, Card::sdhc());
        b.wr_pct = pct;
        b.rng = Rng(0x0DD5_B175u64.wrapping_add(pct));
        let bytes = to_write(60, 2);
        assert_eq!(b.write(60, 2, &bytes).code, 0, "at {pct}%");
        assert_eq!(b.read(60, 2).bytes, bytes, "at {pct}%");
        b.clean();
    }
}

// ---------------------------------------------------------------------------
// Back-pressure, and where the data starts
// ---------------------------------------------------------------------------

#[test]
fn a_slow_client_stops_the_clock_and_loses_nothing() {
    let mut p = Params::sim();
    // Every sample point the clock allows, with the lines late by as
    // many cycles: the stall has to hold with a sample in flight.
    for (sample, trip, pct) in [(0, 0, 30), (1, 0, 50), (3, 2, 7), (2, 1, 80), (1, 3, 100)] {
        p.sample_ds = sample;
        let d = p.design();
        let mut b = Bench::new(&d, &p, Card::sdhc(), trip);
        assert!(b.init(INIT_LIMIT));
        b.longest_stop = 0;
        b.ready_pct = pct;
        b.rng = Rng(0xA5A5 + u64::from(sample));
        b.read_ok(20, 1);
        b.read_ok(1000, 6);
        b.read_ok(21, 1);
        if pct < 100 {
            assert!(
                b.longest_stop > 8,
                "the clock never stopped: {} cycles",
                b.longest_stop
            );
        } else {
            assert!(b.longest_stop <= 4, "the clock stopped with a ready client");
        }
        b.clean();
    }
}

#[test]
fn a_client_that_stops_altogether_stops_the_card_and_nothing_else() {
    let p = Params::sim();
    let d = p.design();
    let mut b = up(&d, &p, Card::sdhc());
    b.pending.push_back((70, 3));
    assert!(b.until(60_000, |b| b.open.bytes.len() >= 600));
    b.ready_pct = 0;
    let clocks = {
        for _ in 0..50 {
            b.step();
        }
        b.pins.card.clocks
    };
    for _ in 0..50_000 {
        b.step();
    }
    assert_eq!(b.pins.card.clocks, clocks, "the card is not clocked");
    assert!(
        b.dones.is_empty(),
        "and no limit runs out: time does not pass for it"
    );
    b.ready_pct = 100;
    assert!(b.until(60_000, |b| !b.dones.is_empty()));
    assert_eq!(b.dones[0].code, 0);
    assert!(b.dones[0].bytes == blocks_of(70, 3));
    b.errors.clear();
    b.clean();
}

#[test]
fn data_may_start_before_the_response_ends() {
    // Section 4.12.2 counts the access time from the end bit of the
    // command, and a response is 48 bits long: a card may be sending its
    // block while it is still answering. Both engines run at once.
    let p = Params::sim();
    let d = p.design();
    for (ncr, nac, gap) in [(2, 2, 2), (60, 3, 9), (4, 300, 1), (30, 40, 700)] {
        let mut card = Card::sdhc();
        card.ncr = ncr;
        card.nac = nac;
        card.gap = gap;
        let mut b = up(&d, &p, card);
        b.read_ok(5, 1);
        b.read_ok(6, 4);
        b.read_ok(11, 1);
        assert_eq!(
            b.pins.card.illegals,
            Vec::<String>::new(),
            "ncr {ncr} nac {nac}"
        );
        b.clean();
    }
}

// ---------------------------------------------------------------------------
// High speed
// ---------------------------------------------------------------------------

#[test]
fn high_speed_is_asked_for_and_used_when_granted() {
    let mut p = Params::sim();
    p.high_speed = true;
    let d = p.design();

    // Granted: the card's timing changes, the clock doubles, and the
    // first command at the new timing is a CMD13.
    for (hs_after, trip) in [(0, 0), (3, 0), (8, 1)] {
        let mut card = Card::sdhc();
        card.hs_after = hs_after;
        let mut b = Bench::new(&d, &p, card, trip);
        assert!(b.init(INIT_LIMIT), "{:?}", b.code());
        assert!(b.s.high(b.card_hs) && b.pins.card.hs);
        assert_eq!(b.heard()[13..], ["CMD6", "CMD13"]);
        assert_eq!(b.pins.card.log[13].2, 0x80FF_FFF1);
        let (c0, t0) = (b.pins.card.clocks, b.pins.cycle);
        b.read_ok(31, 4);
        let (clocks, cycles) = (b.pins.card.clocks - c0, b.pins.cycle - t0);
        assert!(
            clocks * 2 + 8 >= cycles,
            "{clocks} clocks in {cycles} cycles"
        );
        b.clean();
    }

    // A standard-capacity card too: CMD16 comes first.
    let mut b = up(&d, &p, Card::sdsc());
    assert!(b.s.high(b.card_hs));
    assert_eq!(b.heard()[13..], ["CMD16", "CMD6", "CMD13"]);
    b.read_ok(9, 2);
    b.clean();

    // Refused (function 0xF comes back): default speed, and the card,
    // which holds the host to 25 MHz, has nothing to object to.
    let mut card = Card::sdhc();
    card.grants_hs = false;
    let mut b = up(&d, &p, card);
    assert!(!b.s.high(b.card_hs) && !b.pins.card.hs);
    b.read_ok(31, 4);
    b.clean();

    // A card from before CMD6: unanswered, an illegal command, and the
    // CMD13 that follows takes the ILLEGAL_COMMAND with it.
    let mut b = up(&d, &p, Card::sdsc_v1());
    assert!(!b.s.high(b.card_hs));
    assert_eq!(b.pins.card.illegals, ["CMD8 in Idle", "CMD6 in Tran"]);
    assert_eq!(b.heard().last().map(String::as_str), Some("CMD13"));
    b.read_ok(31, 4);
    b.clean();

    // The switch status with a wrong CRC16, or never sent: no guess is
    // made about what speed the card is at.
    for (fault, code) in [
        (
            Fault::Data {
                block: 0,
                at: 40,
                mask: 1,
            },
            9,
        ),
        (Fault::NoData { block: 0 }, 8),
    ] {
        let mut card = Card::sdhc();
        card.faults.push(fault);
        let mut b = Bench::new(&d, &p, card, 0);
        assert!(!b.init(INIT_LIMIT));
        assert_eq!(b.code(), (code, 6));
        b.clean();
    }
}

#[test]
fn the_clock_is_never_faster_than_asked() {
    // Real numbers: 100 MHz, 400 kHz, 25 MHz and 50 MHz, so 250, 4 and 2
    // cycles a clock; and 166 MHz, where the divider must round the
    // period up -- 416, 8 and 4. The card holds every period to the limit
    // of the state it is in; here the periods are counted too.
    for (clk_hz, want) in [(100_000_000u64, [250u64, 4, 2]), (166_000_000, [416, 8, 4])] {
        let mut p = Params::sim();
        p.clk_hz = clk_hz;
        p.ds_hz = 25_000_000;
        p.hs_hz = 50_000_000;
        p.high_speed = true;
        // Limits that are short in clocks: a millisecond is 400 of them.
        p.pwrup_us = 100;
        p.acmd41_ms = 30;
        p.read_ms = 1;
        p.busy_ms = 1;
        let d = p.design();
        let mut card = Card::sdhc();
        card.rounds = 0;
        let mut b = Bench::new(&d, &p, card, 0);
        let mut periods: Vec<(u64, State, bool)> = Vec::new();
        let mut last = None;
        let mut clocks = 0;
        let mut done = false;
        for _ in 0..1_500_000u64 {
            b.step();
            if b.pins.card.clocks != clocks {
                clocks = b.pins.card.clocks;
                if let Some(prev) = last {
                    periods.push((b.pins.cycle - prev, b.pins.card.state, b.pins.card.hs));
                }
                last = Some(b.pins.cycle);
            }
            if b.s.high(b.ready) || b.s.high(b.failed) {
                done = true;
                break;
            }
        }
        assert!(done, "identification at {clk_hz} Hz did not end");
        assert!(b.s.high(b.ready), "{:?}", b.code());
        let shortest = |f: &dyn Fn(State, bool) -> bool| {
            periods.iter().filter(|p| f(p.1, p.2)).map(|p| p.0).min()
        };
        assert_eq!(shortest(&|s, _| s < State::Stby), Some(want[0]));
        assert_eq!(shortest(&|s, hs| s >= State::Stby && !hs), Some(want[1]));
        assert_eq!(shortest(&|_, hs| hs), Some(want[2]));
        // 74 clocks at least before CMD0, and a millisecond's worth is
        // not asked for here: 100 us is 40 clocks, so 74 it is.
        b.read_ok(123_456, 2);
        b.clean();
    }
}

// ---------------------------------------------------------------------------
// A host that is wrong
// ---------------------------------------------------------------------------

/// The host with one piece of its source replaced.
fn faulty(p: &Params, from: &str, to: &str) -> Design {
    let mut all = sources(PACKAGE);
    let host = all
        .iter_mut()
        .find(|(path, _)| path.ends_with("sd_host.v"))
        .expect("the host");
    assert!(host.1.contains(from), "the host has no `{from}`");
    host.1 = host.1.replacen(from, to, 1);
    design_of(&all, "sd_host", &p.list())
}

#[test]
fn a_deliberate_fault_is_caught() {
    let p = Params::sim();

    // The CRC7 polynomial: the card hears nothing it can accept.
    let d = faulty(&p, "7'h09", "7'h0B");
    let mut b = Bench::new(&d, &p, Card::sdhc(), 0);
    assert!(!b.init(INIT_LIMIT));
    assert!(
        b.pins
            .card
            .violations
            .iter()
            .any(|v| v.contains("wrong CRC7"))
    );

    // The CRC16 polynomial: good blocks are refused.
    let d = faulty(&p, "16'h1021", "16'h1023");
    let mut b = Bench::new(&d, &p, Card::sdhc(), 0);
    assert!(b.init(INIT_LIMIT));
    assert_eq!(b.read(4, 1).code, 9);

    // The divider rounding down instead of up.
    let d = faulty(
        &p,
        "half_of = (CLK_HZ + 2 * hz - 1) / (2 * hz);",
        "half_of = (CLK_HZ + 2 * hz - 1) / (2 * hz) - (hz == 400000);",
    );
    let mut b = Bench::new(&d, &p, Card::sdhc(), 0);
    b.init(INIT_LIMIT);
    assert!(
        b.pins
            .card
            .violations
            .iter()
            .any(|v| v.contains("shortest allowed"))
    );

    // The gap before a command, five clocks for eight.
    let d = faulty(
        &p,
        "                        bcnt <= 8'd7;\n                        cs   <= C_GAP;\n                    end else begin\n                        bcnt <= bcnt - 8'd1;\n                    end\n                end\n\n                // Eight",
        "                        bcnt <= 8'd4;\n                        cs   <= C_GAP;\n                    end else begin\n                        bcnt <= bcnt - 8'd1;\n                    end\n                end\n\n                // Eight",
    );
    let mut b = Bench::new(&d, &p, Card::sdhc(), 0);
    b.init(INIT_LIMIT);
    assert!(
        b.pins
            .card
            .violations
            .iter()
            .any(|v| v.contains("where 8 are owed"))
    );

    // A standard-capacity card addressed in blocks.
    let d = faulty(&p, "card_hc ? lba : {lba[22:0], 9'd0}", "lba");
    let mut b = Bench::new(&d, &p, Card::sdsc(), 0);
    assert!(b.init(INIT_LIMIT));
    let done = b.read(3, 1);
    assert!(done.code != 0 || done.bytes != blocks_of(3, 1));
    assert!(b.pins.card.violations.iter().any(|v| v.contains("byte 3")));

    // The clock not stopped for a client that is not ready.
    let d = faulty(&p, "&& run && !stall", "&& run");
    let mut b = Bench::new(&d, &p, Card::sdhc(), 0);
    assert!(b.init(INIT_LIMIT));
    b.ready_pct = 40;
    let done = b.read(8, 1);
    assert!(
        done.bytes != blocks_of(8, 1),
        "bytes were lost and nobody noticed"
    );
    assert!(!b.errors.is_empty());

    // HCS left out: a high-capacity card never leaves busy.
    let d = faulty(
        &p,
        "{1'b0, v2, 30'h0030_0000}",
        "{1'b0, 1'b0, 30'h0030_0000}",
    );
    let mut b = Bench::new(&d, &p, Card::sdhc(), 0);
    assert!(!b.init(INIT_LIMIT));
    assert_eq!(b.code(), (5, 41));
}

// ---------------------------------------------------------------------------
// The byte-addressed reader
// ---------------------------------------------------------------------------

/// The host and the reader, wired as a design wires them. Testbench
/// only: the package has no such module.
const READER_TB: &str = r"
module sd_reader_tb #(
    parameter CLK_HZ = 3200000, parameter INIT_HZ = 400000, parameter DS_HZ = 800000,
    parameter HS_HZ = 1600000, parameter HIGH_SPEED = 0, parameter SAMPLE_DS = 1,
    parameter SAMPLE_HS = 0, parameter PWRUP_US = 100, parameter ACMD41_MS = 20,
    parameter READ_MS = 2, parameter BUSY_MS = 2, parameter CNT_W = 24,
    parameter CACHE_BITS = 2
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        restart,
    input  wire [31:0] base_lba,
    input  wire        invalidate,
    input  wire        rd_req,
    input  wire [31:0] rd_addr,
    input  wire [31:0] rd_len,
    output wire        rd_ack,
    output wire [7:0]  rd_data,
    output wire        rd_valid,
    input  wire        rd_ready,
    output wire        rd_err,
    output wire        ready,
    output wire        failed,
    output wire [3:0]  err_code,
    output wire        sd_clk,
    output wire        sd_cmd_o,
    output wire        sd_cmd_oe,
    input  wire        sd_cmd_i,
    input  wire [3:0]  sd_dat_i
);
    wire        h_cmd_valid, h_cmd_ready, h_valid, h_ready, h_done;
    wire [31:0] h_cmd_lba;
    wire [23:0] h_cmd_count;
    wire [7:0]  h_data;

    sd_host #(
        .CLK_HZ(CLK_HZ), .INIT_HZ(INIT_HZ), .DS_HZ(DS_HZ), .HS_HZ(HS_HZ),
        .HIGH_SPEED(HIGH_SPEED), .SAMPLE_DS(SAMPLE_DS), .SAMPLE_HS(SAMPLE_HS),
        .PWRUP_US(PWRUP_US), .ACMD41_MS(ACMD41_MS), .READ_MS(READ_MS),
        .BUSY_MS(BUSY_MS), .CNT_W(24)
    ) host (
        .clk(clk), .rst_n(rst_n), .restart(restart), .ready(ready), .failed(failed),
        .card_hc(), .card_hs(),
        .cmd_valid(h_cmd_valid), .cmd_ready(h_cmd_ready), .cmd_lba(h_cmd_lba),
        .cmd_count(h_cmd_count),
        .rd_data(h_data), .rd_valid(h_valid), .rd_last(), .rd_ready(h_ready),
        .done(h_done), .err_code(err_code), .err_cmd(), .err_resp(),
        .sd_clk(sd_clk), .sd_cmd_o(sd_cmd_o), .sd_cmd_oe(sd_cmd_oe),
        .sd_cmd_i(sd_cmd_i), .sd_dat_i(sd_dat_i)
    );

    sd_extent_reader #(.CNT_W(24), .CACHE_BITS(CACHE_BITS), .SMALL(16)) reader (
        .clk(clk), .rst_n(rst_n), .base_lba(base_lba), .invalidate(invalidate),
        .rd_req(rd_req), .rd_addr(rd_addr), .rd_len(rd_len), .rd_ack(rd_ack),
        .rd_data(rd_data), .rd_valid(rd_valid), .rd_ready(rd_ready), .rd_err(rd_err),
        .h_cmd_valid(h_cmd_valid), .h_cmd_ready(h_cmd_ready), .h_cmd_lba(h_cmd_lba),
        .h_cmd_count(h_cmd_count), .h_data(h_data), .h_valid(h_valid), .h_ready(h_ready),
        .h_done(h_done), .h_err_code(err_code), .h_failed(failed)
    );
endmodule
";

fn reader_design(p: &Params, cache_bits: u32) -> Design {
    let mut all = sources(PACKAGE);
    all.push(("sd_reader_tb.v".to_owned(), READER_TB.to_owned()));
    let mut params = p.list();
    params.retain(|(n, _)| *n != "CNT_W");
    params.push(("CACHE_BITS", cache_bits.to_string()));
    design_of(&all, "sd_reader_tb", &params)
}

/// The extent every reader test reads: it starts at this block.
const BASE: u32 = 5_000;

/// Bytes `addr..addr + len` of the extent.
fn extent(addr: u32, len: u32) -> Vec<u8> {
    let first = addr / 512;
    let count = (addr % 512 + len).div_ceil(512);
    let from = (addr % 512) as usize;
    blocks_of(BASE + first, count)[from..from + len as usize].to_vec()
}

struct Reader<'d> {
    s: Sim<'d>,
    pins: Pins,
    rd_req: NetHandle,
    rd_addr: NetHandle,
    rd_len: NetHandle,
    rd_ack: NetHandle,
    rd_data: NetHandle,
    rd_valid: NetHandle,
    rd_ready: NetHandle,
    rd_err: NetHandle,
    invalidate: NetHandle,
    ready: NetHandle,
    failed: NetHandle,
    ready_pct: u64,
    rng: Rng,
}

impl<'d> Reader<'d> {
    fn new(design: &'d Design, p: &Params, mut card: Card) -> Reader<'d> {
        card.min_period = p.min_period();
        let s = Sim::new(design);
        let pins = Pins::new(&s, card, 0);
        let mut r = Reader {
            rd_req: s.net("rd_req"),
            rd_addr: s.net("rd_addr"),
            rd_len: s.net("rd_len"),
            rd_ack: s.net("rd_ack"),
            rd_data: s.net("rd_data"),
            rd_valid: s.net("rd_valid"),
            rd_ready: s.net("rd_ready"),
            rd_err: s.net("rd_err"),
            invalidate: s.net("invalidate"),
            ready: s.net("ready"),
            failed: s.net("failed"),
            ready_pct: 100,
            rng: Rng(0xFEED),
            pins,
            s,
        };
        let rst_n = r.s.net("rst_n");
        let restart = r.s.net("restart");
        let base = r.s.net("base_lba");
        for (h, w) in [
            (rst_n, 1),
            (restart, 1),
            (r.invalidate, 1),
            (r.rd_req, 1),
            (r.rd_addr, 32),
            (r.rd_len, 32),
            (r.rd_ready, 1),
            (r.pins.cmd_i, 1),
        ] {
            r.s.set(h, w, 0);
        }
        r.s.set(base, 32, u64::from(BASE));
        r.s.set(r.pins.dat_i, 4, 0xF);
        r.s.step();
        r.s.step();
        r.s.set(rst_n, 1, 1);
        r
    }

    fn step(&mut self) {
        self.pins.drive(&mut self.s);
        self.s.step();
        self.pins.watch(&self.s);
    }

    fn init(&mut self) -> bool {
        for _ in 0..INIT_LIMIT {
            if self.s.high(self.ready) || self.s.high(self.failed) {
                break;
            }
            self.step();
        }
        self.s.high(self.ready)
    }

    /// One request as `mp4_demux` makes it: the bytes, or the bytes it
    /// had been given when `rd_err` came.
    fn fetch(&mut self, addr: u32, len: u32) -> Result<Vec<u8>, Vec<u8>> {
        let limit = 60_000 + 30 * u64::from(len) * 100 / self.ready_pct;
        let mut got = Vec::new();
        self.s.set(self.rd_req, 1, 1);
        self.s.set(self.rd_addr, 32, u64::from(addr));
        self.s.set(self.rd_len, 32, u64::from(len));
        let mut acked = false;
        for _ in 0..limit {
            if self.s.high(self.rd_err) {
                self.s.set(self.rd_req, 1, 0);
                self.step();
                assert!(!self.s.high(self.rd_err), "rd_err is one cycle");
                return Err(got);
            }
            if self.s.high(self.rd_ack) {
                assert!(!acked, "two acknowledgements of one request");
                acked = true;
                self.s.set(self.rd_req, 1, 0);
            }
            let ready = self.rng.below(100) < self.ready_pct;
            self.s.set(self.rd_ready, 1, u64::from(ready));
            if self.s.high(self.rd_valid) && ready {
                assert!(acked, "a byte before the acknowledgement");
                got.push(cast(self.s.get(self.rd_data)));
            }
            self.step();
            if got.len() == len as usize {
                self.s.set(self.rd_ready, 1, 0);
                // And no more than was asked for.
                for _ in 0..40 {
                    assert!(!self.s.high(self.rd_valid), "a byte nobody asked for");
                    assert!(!self.s.high(self.rd_err), "an error after the last byte");
                    self.step();
                }
                return Ok(got);
            }
        }
        panic!(
            "{} of {len} bytes at {addr} after {limit} cycles: the reader hangs",
            got.len()
        );
    }

    /// The reads the card has been sent: (command, first block, blocks
    /// it gave).
    fn card_reads(&self) -> Vec<(u8, u32)> {
        self.pins
            .card
            .log
            .iter()
            .filter(|c| !c.0 && (c.1 == 17 || c.1 == 18))
            .map(|c| (c.1, c.2))
            .collect()
    }
}

#[test]
fn the_reader_gives_any_range_of_the_extent() {
    let p = Params::sim();
    let d = reader_design(&p, 2);
    let mut r = Reader::new(&d, &p, Card::sdhc());
    assert!(r.init());
    let mut rng = Rng(0x0DD5);
    // Short reads and long ones, at every alignment, to a client that is
    // ready most of the time: each is exactly the bytes of the range.
    r.ready_pct = 70;
    for i in 0..60 {
        let addr: u32 = cast(rng.below(40_000));
        let len = match i % 4 {
            0 => 1 + cast::<u32>(rng.below(16)),
            1 => 1 + cast::<u32>(rng.below(700)),
            2 => 500 + cast::<u32>(rng.below(40)),
            _ => 1 + cast::<u32>(rng.below(2_500)),
        };
        let got = r.fetch(addr, len).expect("no error");
        assert!(got == extent(addr, len), "{len} bytes at {addr}");
    }
    // The edges: a whole block, the last byte of one, a range that ends
    // on a block's last byte, one that starts on its first.
    for (addr, len) in [
        (1024, 512),
        (511, 1),
        (500, 12),
        (512, 16),
        (0, 1),
        (2_000, 48),
        (1_000, 1_048),
    ] {
        let got = r.fetch(addr, len).expect("no error");
        assert!(got == extent(addr, len), "{len} bytes at {addr}");
    }
    assert_eq!(r.pins.card.violations, Vec::<String>::new());
    assert_eq!(r.pins.card.illegals, Vec::<String>::new());
}

#[test]
fn the_reader_asks_the_card_for_what_a_request_needs_and_no_more() {
    let p = Params::sim();
    let d = reader_design(&p, 2);
    let mut r = Reader::new(&d, &p, Card::sdhc());
    assert!(r.init());

    // A short read is one CMD17 of its block, and the block stays: more
    // short reads of it cost the card nothing.
    assert_eq!(r.fetch(3 * 512 + 40, 8), Ok(extent(3 * 512 + 40, 8)));
    assert_eq!(r.card_reads(), [(17, BASE + 3)]);
    for (off, len) in [(0, 16), (48, 4), (496, 16), (511, 1)] {
        assert_eq!(r.fetch(3 * 512 + off, len), Ok(extent(3 * 512 + off, len)));
    }
    assert_eq!(r.card_reads().len(), 1);
    // Four sets: blocks 4, 5 and 6 go beside it, and all four are held.
    for b in [4, 5, 6, 3, 4, 5, 6] {
        assert_eq!(r.fetch(b * 512 + 7, 4), Ok(extent(b * 512 + 7, 4)));
    }
    assert_eq!(r.card_reads().len(), 4);
    // Block 7 takes the place of block 3, which then has to be read
    // again; block 4 is untouched.
    assert_eq!(r.fetch(7 * 512, 4), Ok(extent(7 * 512, 4)));
    assert_eq!(r.fetch(3 * 512, 4), Ok(extent(3 * 512, 4)));
    assert_eq!(r.fetch(4 * 512, 4), Ok(extent(4 * 512, 4)));
    assert_eq!(r.card_reads()[4..], [(17, BASE + 7), (17, BASE + 3)]);

    // A long read is one command for every block it touches, whether or
    // not the cache holds some of them, and leaves the cache as it was.
    assert_eq!(
        r.fetch(4 * 512 + 100, 1_000),
        Ok(extent(4 * 512 + 100, 1_000))
    );
    assert_eq!(r.fetch(9 * 512, 512), Ok(extent(9 * 512, 512)));
    assert_eq!(r.fetch(9 * 512 + 500, 17), Ok(extent(9 * 512 + 500, 17)));
    assert_eq!(
        r.card_reads()[6..],
        [(18, BASE + 4), (17, BASE + 9), (18, BASE + 9)]
    );
    assert_eq!(r.fetch(4 * 512, 4), Ok(extent(4 * 512, 4)));
    assert_eq!(r.card_reads().len(), 9);
    // A short read across two blocks is a long one.
    assert_eq!(r.fetch(5 * 512 + 508, 8), Ok(extent(5 * 512 + 508, 8)));
    assert_eq!(r.card_reads()[9..], [(18, BASE + 5)]);

    // `invalidate` empties it.
    r.s.set(r.invalidate, 1, 1);
    r.step();
    r.s.set(r.invalidate, 1, 0);
    assert_eq!(r.fetch(4 * 512, 4), Ok(extent(4 * 512, 4)));
    assert_eq!(r.card_reads().len(), 11);
    assert_eq!(r.pins.card.violations, Vec::<String>::new());
    assert_eq!(r.pins.card.illegals, Vec::<String>::new());
}

#[test]
fn the_reader_says_rd_err_before_the_last_byte_of_a_bad_read() {
    let p = Params::sim();
    let d = reader_design(&p, 2);

    // A block that fails its CRC16 on the way into the cache: nothing of
    // it is given out, it is not kept, and asked again it is read again.
    let mut r = Reader::new(&d, &p, Card::sdhc());
    assert!(r.init());
    r.pins.card.faults.push(Fault::Data {
        block: 0,
        at: 90,
        mask: 1,
    });
    assert_eq!(r.fetch(2 * 512 + 44, 6), Err(Vec::new()));
    assert_eq!(r.fetch(2 * 512 + 44, 6), Ok(extent(2 * 512 + 44, 6)));
    assert_eq!(r.card_reads(), [(17, BASE + 2), (17, BASE + 2)]);

    // A long read whose last block is bad: every byte but the last was
    // given, right or wrong, and the error stands in the last one's
    // place.
    let sent = r.pins.card.blocks_sent;
    r.pins.card.faults.push(Fault::Data {
        block: sent + 2,
        at: 1_000,
        mask: 8,
    });
    let got = r.fetch(10 * 512 + 3, 1_500).expect_err("an error");
    assert_eq!(got.len(), 1_499);
    assert!(got[..1_021] == extent(10 * 512 + 3, 1_021)[..]);
    // Its first block bad: the read stops there.
    let sent = r.pins.card.blocks_sent;
    r.pins.card.faults.push(Fault::Data {
        block: sent,
        at: 30,
        mask: 2,
    });
    let got = r.fetch(20 * 512 + 3, 1_500).expect_err("an error");
    assert!(got.len() <= 509, "{} bytes", got.len());
    // And the reader is not left owing or owed anything.
    assert_eq!(
        r.fetch(20 * 512 + 3, 1_500),
        Ok(extent(20 * 512 + 3, 1_500))
    );
    assert_eq!(r.pins.card.violations, Vec::<String>::new());

    // No card: `rd_err` for every request, at once.
    let mut card = Card::sdhc();
    card.present = false;
    let mut r = Reader::new(&d, &p, card);
    assert!(!r.init());
    let t = r.pins.cycle;
    assert_eq!(r.fetch(0, 8), Err(Vec::new()));
    assert_eq!(r.fetch(0, 800), Err(Vec::new()));
    assert!(r.pins.cycle - t < 20);
}

// ---------------------------------------------------------------------------
// mp4_demux, reading a file off the card
// ---------------------------------------------------------------------------

/// `mp4_demux` on the reader on the host. Testbench only.
const MP4_TB: &str = r"
module sd_mp4_tb (
    input  wire        clk,
    input  wire        rst_n,
    input  wire [31:0] base_lba,
    input  wire        start,
    input  wire [31:0] cfg_size,
    output wire        busy,
    output wire        done,
    output wire        err,
    output wire [4:0]  m_err_code,
    output wire [7:0]  s_data,
    output wire        s_first,
    output wire        s_last,
    output wire        s_sync,
    output wire [31:0] s_dts,
    output wire [31:0] s_cto,
    output wire        v_valid,
    input  wire        v_ready,
    output wire        a_valid,
    input  wire        a_ready,
    output wire        q_ack,
    output wire        ready,
    output wire        failed,
    output wire        sd_clk,
    output wire        sd_cmd_o,
    output wire        sd_cmd_oe,
    input  wire        sd_cmd_i,
    input  wire [3:0]  sd_dat_i
);
    wire        rd_req, rd_ack, rd_valid, rd_ready, rd_err;
    wire [31:0] rd_addr, rd_len;
    wire [7:0]  rd_data;
    assign q_ack = rd_ack;

    mp4_demux demux (
        .clk(clk), .rst_n(rst_n), .start(start), .cfg_size(cfg_size),
        .busy(busy), .done(done), .err(err), .err_code(m_err_code),
        .rd_req(rd_req), .rd_addr(rd_addr), .rd_len(rd_len), .rd_ack(rd_ack),
        .rd_data(rd_data), .rd_valid(rd_valid), .rd_ready(rd_ready), .rd_err(rd_err),
        .info_valid(), .has_video(), .has_audio(), .v_timescale(), .v_edit(),
        .a_timescale(), .a_edit(), .a_sfi(), .a_chan(),
        .s_data(s_data), .s_first(s_first), .s_last(s_last), .s_end(), .s_sync(s_sync),
        .s_dts(s_dts), .s_cto(s_cto),
        .v_valid(v_valid), .v_ready(v_ready), .v_hold(1'b0),
        .a_valid(a_valid), .a_ready(a_ready), .a_hold(1'b0)
    );

    sd_reader_tb #(.CACHE_BITS(4)) card (
        .clk(clk), .rst_n(rst_n), .restart(1'b0), .base_lba(base_lba), .invalidate(1'b0),
        .rd_req(rd_req), .rd_addr(rd_addr), .rd_len(rd_len), .rd_ack(rd_ack),
        .rd_data(rd_data), .rd_valid(rd_valid), .rd_ready(rd_ready), .rd_err(rd_err),
        .ready(ready), .failed(failed), .err_code(),
        .sd_clk(sd_clk), .sd_cmd_o(sd_cmd_o), .sd_cmd_oe(sd_cmd_oe),
        .sd_cmd_i(sd_cmd_i), .sd_dat_i(sd_dat_i)
    );
endmodule
";

/// A file of `mp4_demux`'s corpus and the samples its model says are in
/// it: video or not, decode time, composition offset, sync, length and
/// FNV-1a hash.
type Sample = (bool, u32, i32, bool, usize, u64);

fn corpus_file(name: &str) -> (Vec<u8>, Vec<Sample>) {
    let text = fs::read_to_string(root().join("testdata/ip/mp4_demux_corpus.txt"))
        .expect("mp4_demux's corpus");
    let mut data = Vec::new();
    let mut samples = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["file", n] => inside = *n == name,
            ["data", hex] if inside => data.extend(hex.as_bytes().chunks(2).map(|p| {
                u8::from_str_radix(std::str::from_utf8(p).expect("ascii"), 16).expect("hex")
            })),
            ["sample", kind, dts, cto, sync, bytes, hash] if inside => samples.push((
                *kind == "v",
                dts.parse().expect("a number"),
                cto.parse().expect("a number"),
                *sync == "1",
                bytes.parse().expect("a number"),
                u64::from_str_radix(hash, 16).expect("a hash"),
            )),
            _ => {}
        }
    }
    assert!(!data.is_empty(), "no file {name} in the corpus");
    (data, samples)
}

fn fnv64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for b in data {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

#[test]
fn mp4_demux_reads_a_file_off_the_card() {
    let p = Params::sim();
    let mut all = sources(PACKAGE);
    all.extend(sources("ip/video/mp4_demux"));
    all.push(("sd_reader_tb.v".to_owned(), READER_TB.to_owned()));
    all.push(("sd_mp4_tb.v".to_owned(), MP4_TB.to_owned()));
    let d = design_of(&all, "sd_mp4_tb", &[]);

    // `ff_tail` has its index after its data and `ff_head` before, both
    // as ffmpeg wrote them: two tracks, 36 samples each.
    for name in ["ff_tail", "ff_head"] {
        let (data, want) = corpus_file(name);
        let mut card = Card::sdhc();
        card.min_period = p.min_period();
        card.image = Some((BASE, data.clone()));
        let mut s = Sim::new(&d);
        let mut pins = Pins::new(&s, card, 0);
        let net = |n: &str| s.net(n);
        let (rst_n, start, v_ready, a_ready) =
            (net("rst_n"), net("start"), net("v_ready"), net("a_ready"));
        let (cfg_size, base, busy, done, ready) = (
            net("cfg_size"),
            net("base_lba"),
            net("busy"),
            net("done"),
            net("ready"),
        );
        let (v_valid, a_valid, s_data, s_last) =
            (net("v_valid"), net("a_valid"), net("s_data"), net("s_last"));
        let (s_sync, s_dts, s_cto, q_ack) =
            (net("s_sync"), net("s_dts"), net("s_cto"), net("q_ack"));
        for (h, w) in [
            (rst_n, 1),
            (start, 1),
            (v_ready, 1),
            (a_ready, 1),
            (pins.cmd_i, 1),
        ] {
            s.set(h, w, 0);
        }
        s.set(cfg_size, 32, data.len() as u64);
        s.set(base, 32, u64::from(BASE));
        s.set(pins.dat_i, 4, 0xF);
        s.step();
        s.step();
        s.set(rst_n, 1, 1);
        let cycle = |s: &mut Sim<'_>, pins: &mut Pins| {
            pins.drive(s);
            s.step();
            pins.watch(s);
        };
        for _ in 0..INIT_LIMIT {
            if s.high(ready) {
                break;
            }
            cycle(&mut s, &mut pins);
        }
        assert!(s.high(ready));

        s.set(start, 1, 1);
        cycle(&mut s, &mut pins);
        s.set(start, 1, 0);
        let mut rng = Rng(0xB0A7);
        let mut got: Vec<Sample> = Vec::new();
        let mut open: Vec<u8> = Vec::new();
        let mut requests = 0u32;
        let mut cycles = 0u64;
        while s.high(busy) {
            cycles += 1;
            assert!(
                cycles < 3_000_000,
                "{name}: no end, {} samples in",
                got.len()
            );
            // Consumers that are ready three cycles in four.
            let take = rng.below(4) != 0;
            s.set(v_ready, 1, u64::from(take));
            s.set(a_ready, 1, u64::from(take));
            s.sim.run_for(1);
            let (v, a) = (s.high(v_valid), s.high(a_valid));
            if take && (v || a) {
                open.push(cast(s.get(s_data)));
                if s.high(s_last) {
                    let cto = i32::from_ne_bytes(cast::<u32>(s.get(s_cto)).to_ne_bytes());
                    got.push((
                        v,
                        cast(s.get(s_dts)),
                        cto,
                        s.high(s_sync),
                        open.len(),
                        fnv64(&open),
                    ));
                    open.clear();
                }
            }
            requests += u32::from(s.high(q_ack));
            cycle(&mut s, &mut pins);
        }
        assert!(
            s.high(done),
            "{name}: the demultiplexer stopped with an error"
        );
        // Every sample of each track, in the track's order, as the model
        // of the demultiplexer has it (and ffmpeg, in its own test).
        for video in [true, false] {
            let g: Vec<&Sample> = got.iter().filter(|x| x.0 == video).collect();
            let w: Vec<&Sample> = want.iter().filter(|x| x.0 == video).collect();
            assert!(!w.is_empty(), "{name}: a track of no samples");
            assert_eq!(
                g,
                w,
                "{name}: the {} track",
                if video { "video" } else { "audio" }
            );
        }
        let card = &pins.card;
        assert_eq!(card.violations, Vec::<String>::new());
        assert_eq!(card.illegals, Vec::<String>::new());
        // The cache is what makes it bearable: far fewer reads of the
        // card than requests. The numbers are printed, not asserted
        // beyond that.
        let reads = card
            .log
            .iter()
            .filter(|c| !c.0 && (c.1 == 17 || c.1 == 18))
            .count();
        println!(
            "{name}: {} bytes, {} samples, {requests} requests, {reads} card reads, {} blocks, {cycles} cycles",
            data.len(),
            got.len(),
            card.blocks_sent
        );
        assert!(
            reads < requests as usize / 2,
            "{reads} card reads for {requests} requests"
        );
    }
}
