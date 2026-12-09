//! `ip/bus/n64_pi`, the Nintendo 64's Parallel Interface, in simulation.
//!
//! The block is alone here, on the compiled simulator, between two
//! models written in this file: an RDRAM that speaks `n64_rdram`'s port
//! (and checks the port's rules: at most sixteen words, never across a
//! 512-word row, data only after its command), and a cartridge bus
//! whose every word is a function of its address, with a hole nothing
//! answers. Both answer after a varying number of cycles, so nothing
//! passes because a handshake happened to line up.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `dma_does_what_the_wiki_says_a_console_does` | the wiki's own worked examples of misaligned and odd transfers, each asserted as the number the wiki gives |
//! | `dma_matches_the_reference_at_every_misalignment_and_length` | the RTL against a reference written from the same page, at four misalignments, every length to 140 and a spread beyond, and three distances from the end of an RDRAM page |
//! | `a_dma_continues_where_the_last_one_ended` | a second length written with no addresses continues the first |
//! | `dma_out_of_rdram_puts_the_words_on_the_bus` | RDRAM to the bus: the words written, in order, and the registers after |
//! | `a_read_asked_for_in_a_words_second_half_is_two_bytes_on` | `io_odd`: the two bus reads of a read made at an address with bit 1 set are two bytes on, a write's are not, and the read after is not |
//! | `direct_access_reads_two_words_and_latches_a_write` | a read is two bus reads; a write releases the processor and is finished behind it; a read meanwhile returns the latch and a write is dropped |
//! | `an_open_bus_returns_the_address` | a direct read of nothing, and a DMA from nothing with the page address renewed at each page |
//! | `the_registers_hold_what_the_wiki_says_they_hold` | widths, the bit 0 that cannot be written, 7F from the lengths, the interrupt and its clear, stopping a DMA |
//!
//! **What these would and would not catch.** The directed test is the
//! one with outside authority: its numbers are the wiki's sentences,
//! which describe consoles. The sweep holds the RTL to a *reference
//! written by the same reader from the same page*, so it catches the
//! RTL departing from that reading — a wrong carry, a block boundary, a
//! byte enable — and cannot catch the reading being wrong. The public
//! hardware dumps that would (n64_pi_dma_test, which the wiki's page
//! names) are not used: see the package's README, "Not verified".
//! Nothing here times a transfer, because the block does not imitate
//! the bus's timing.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64_asm;
mod n64_bench;
mod sdram_model;

use std::collections::{BTreeMap, VecDeque};
use std::sync::OnceLock;

use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;
use reticle::sim::compiled::{CompileOptions, CompiledSim};

use n64_bench::cast;

/// The low byte of a bus word: the byte at the higher address.
fn lo(word: u16) -> u8 {
    word.to_be_bytes()[1]
}

fn design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| {
        n64_bench::elaborate_top(&n64_bench::package("ip/bus/n64_pi"), "n64_pi", &[])
    })
}

/// The same block with the save-state ports built (`SS_ENABLE` on). In
/// simulation the parameter costs nothing; the functional tests above
/// elaborate it off, so both shapes are exercised.
fn ss_design() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| {
        n64_bench::elaborate_top(
            &n64_bench::package("ip/bus/n64_pi"),
            "n64_pi",
            &[("SS_ENABLE", "1".to_owned())],
        )
    })
}

/// xorshift64, so a run repeats.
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

/// What RDRAM holds where nothing was written: a function of the
/// address, so a byte the DMA should not have touched is checked too.
fn ram_initial(addr: u32) -> u8 {
    (addr.wrapping_mul(0x9E37_79B1) >> 24) as u8
}

/// The cartridge: every word a function of its address.
fn rom_word(addr: u32) -> u16 {
    let x = (addr >> 1).wrapping_mul(0x0101_0125).wrapping_add(0x1357);
    u16::try_from((x ^ (x >> 13)) & 0xFFFF).expect("sixteen bits")
}

/// Whether the bus has a device at `addr`: the ROM's range does, the
/// save memory's does not.
fn present(addr: u32) -> bool {
    addr >> 28 == 1
}

struct Nets {
    rst_n: NetHandle,
    reg_req: NetHandle,
    reg_we: NetHandle,
    reg_addr: NetHandle,
    reg_wdata: NetHandle,
    reg_ready: NetHandle,
    reg_rdata: NetHandle,
    irq: NetHandle,
    io_req: NetHandle,
    io_we: NetHandle,
    io_addr: NetHandle,
    io_odd: NetHandle,
    io_wdata: NetHandle,
    io_ready: NetHandle,
    io_rdata: NetHandle,
    cmd_valid: NetHandle,
    cmd_ready: NetHandle,
    cmd_we: NetHandle,
    cmd_addr: NetHandle,
    cmd_len: NetHandle,
    wr_valid: NetHandle,
    wr_ready: NetHandle,
    wr_data: NetHandle,
    wr_be: NetHandle,
    rd_valid: NetHandle,
    rd_data: NetHandle,
    rd_last: NetHandle,
    cart_req: NetHandle,
    cart_we: NetHandle,
    cart_addr: NetHandle,
    cart_wdata: NetHandle,
    cart_ready: NetHandle,
    cart_none: NetHandle,
    cart_rdata: NetHandle,
}

/// What the RDRAM model is in the middle of.
#[derive(Clone, Copy)]
enum Ram {
    Idle,
    /// A command seen; `cmd_ready` rises after this many cycles.
    Granting(u64),
    /// `cmd_ready` is up this cycle.
    Granted,
    /// Write beats owed: the next word address and how many.
    Writing(u32, u32),
    /// Read words owed: the next word address and how many.
    Reading(u32, u32),
}

struct Pi<'d> {
    sim: CompiledSim<'d>,
    n: Nets,
    rng: Rng,
    /// RDRAM by byte address; absent is `ram_initial`.
    ram: BTreeMap<u32, u8>,
    ram_state: Ram,
    /// What the slave drives this cycle.
    s_cmd_ready: bool,
    s_wr_ready: bool,
    s_rd: Option<(u16, bool)>,
    s_cart: Option<(u16, bool)>,
    /// Cycles until the bus answers the request in progress.
    cart_wait: Option<u64>,
    /// Every bus transaction, in order: (write, address, data).
    bus: Vec<(bool, u32, u16)>,
    /// Bursts on the RDRAM port: (write, word address, words).
    bursts: Vec<(bool, u32, u32)>,
    errors: Vec<String>,
    cycle: u64,
    /// Requests the processor has outstanding.
    reg: Option<(bool, u32, u32)>,
    io: Option<(bool, u32, u32)>,
    reg_result: Option<u32>,
    io_result: Option<u32>,
    io_log: VecDeque<u64>,
}

impl<'d> Pi<'d> {
    fn new(seed: u64) -> Pi<'static> {
        Pi::new_on(seed, design())
    }

    fn new_on(seed: u64, design: &'d Design) -> Pi<'d> {
        let options = CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems.iter().map(ToString::to_string).collect();
            panic!("n64_pi does not qualify:\n  {}", why.join("\n  "))
        });
        let net = |name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path).unwrap_or_else(|| panic!("no net `{path}`"))
        };
        let n = Nets {
            rst_n: net("rst_n"),
            reg_req: net("reg_req"),
            reg_we: net("reg_we"),
            reg_addr: net("reg_addr"),
            reg_wdata: net("reg_wdata"),
            reg_ready: net("reg_ready"),
            reg_rdata: net("reg_rdata"),
            irq: net("irq"),
            io_req: net("io_req"),
            io_we: net("io_we"),
            io_addr: net("io_addr"),
            io_odd: net("io_odd"),
            io_wdata: net("io_wdata"),
            io_ready: net("io_ready"),
            io_rdata: net("io_rdata"),
            cmd_valid: net("cmd_valid"),
            cmd_ready: net("cmd_ready"),
            cmd_we: net("cmd_we"),
            cmd_addr: net("cmd_addr"),
            cmd_len: net("cmd_len"),
            wr_valid: net("wr_valid"),
            wr_ready: net("wr_ready"),
            wr_data: net("wr_data"),
            wr_be: net("wr_be"),
            rd_valid: net("rd_valid"),
            rd_data: net("rd_data"),
            rd_last: net("rd_last"),
            cart_req: net("cart_req"),
            cart_we: net("cart_we"),
            cart_addr: net("cart_addr"),
            cart_wdata: net("cart_wdata"),
            cart_ready: net("cart_ready"),
            cart_none: net("cart_none"),
            cart_rdata: net("cart_rdata"),
        };
        let mut pi = Pi {
            sim,
            n,
            rng: Rng(seed | 1),
            ram: BTreeMap::new(),
            ram_state: Ram::Idle,
            s_cmd_ready: false,
            s_wr_ready: false,
            s_rd: None,
            s_cart: None,
            cart_wait: None,
            bus: Vec::new(),
            bursts: Vec::new(),
            errors: Vec::new(),
            cycle: 0,
            reg: None,
            io: None,
            reg_result: None,
            io_result: None,
            io_log: VecDeque::new(),
        };
        pi.drive();
        pi.set(pi.n.rst_n, 1, 0);
        pi.sim.step();
        pi.sim.step();
        pi.set(pi.n.rst_n, 1, 1);
        pi
    }

    fn set(&mut self, net: NetHandle, width: u32, value: u64) {
        self.sim.set(net, Logic::from_u64(value, width));
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        let value = self.sim.get(net);
        value
            .to_u64()
            .unwrap_or_else(|| panic!("{} holds x: {value}", self.sim.net_name(net)))
    }

    fn ram_byte(&self, addr: u32) -> u8 {
        *self.ram.get(&addr).unwrap_or(&ram_initial(addr))
    }

    fn net_named(&self, name: &str) -> NetHandle {
        let path = format!("{}.{name}", self.sim.top_name());
        self.sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net `{path}`"))
    }

    /// Puts this cycle's slave outputs and processor requests on the
    /// block's inputs.
    fn drive(&mut self) {
        let n = &self.n;
        let (reg_req, reg_we, reg_addr, reg_wdata) = match self.reg {
            Some((we, addr, data)) => (1, u64::from(we), u64::from(addr >> 2), u64::from(data)),
            None => (0, 0, 0, 0),
        };
        // Bit 1 of a direct access's address is the processor's
        // `bus_lo[1]`: the block's `io_odd`.
        let (io_req, io_we, io_addr, io_odd, io_wdata) = match self.io {
            Some((we, addr, data)) => (
                1,
                u64::from(we),
                u64::from(addr >> 2),
                u64::from(addr >> 1 & 1),
                u64::from(data),
            ),
            None => (0, 0, 0, 0, 0),
        };
        let (rd_valid, rd_data, rd_last) = match self.s_rd {
            Some((data, last)) => (1, u64::from(data), u64::from(last)),
            None => (0, 0x2_5A5A, 0),
        };
        let (cart_ready, cart_rdata, cart_none) = match self.s_cart {
            Some((data, none)) => (1, u64::from(data), u64::from(none)),
            None => (0, 0xA5A5, 0),
        };
        let sets = [
            (n.reg_req, 1, reg_req),
            (n.reg_we, 1, reg_we),
            (n.reg_addr, 18, reg_addr & 0x3_FFFF),
            (n.reg_wdata, 32, reg_wdata),
            (n.io_req, 1, io_req),
            (n.io_we, 1, io_we),
            (n.io_addr, 30, io_addr),
            (n.io_odd, 1, io_odd),
            (n.io_wdata, 32, io_wdata),
            (n.cmd_ready, 1, u64::from(self.s_cmd_ready)),
            (n.wr_ready, 1, u64::from(self.s_wr_ready)),
            (n.rd_valid, 1, rd_valid),
            (n.rd_data, 18, rd_data),
            (n.rd_last, 1, rd_last),
            (n.cart_ready, 1, cart_ready),
            (n.cart_rdata, 16, cart_rdata),
            (n.cart_none, 1, cart_none),
        ];
        for (net, width, value) in sets {
            self.sim.set(net, Logic::from_u64(value, width));
        }
    }

    /// One clock: what this cycle's handshakes are, the edge, and what
    /// the slaves drive in the next.
    fn clock(&mut self) {
        let m = self.cycle;
        // The processor's two ports.
        if self.reg.is_some() && self.get(self.n.reg_ready) == 1 {
            self.reg_result = Some(cast(self.get(self.n.reg_rdata)));
            self.reg = None;
        }
        if self.io.is_some() && self.get(self.n.io_ready) == 1 {
            self.io_result = Some(cast(self.get(self.n.io_rdata)));
            self.io = None;
            self.io_log.push_back(m);
        }

        // The RDRAM port.
        let cmd_valid = self.get(self.n.cmd_valid) == 1;
        let wr_valid = self.get(self.n.wr_valid) == 1;
        if wr_valid && !matches!(self.ram_state, Ram::Writing(..)) && !cmd_valid {
            self.errors
                .push(format!("cycle {m}: write data with no write command taken"));
        }
        let mut next_cmd_ready = false;
        let mut next_wr_ready = false;
        let mut next_rd = None;
        match self.ram_state {
            Ram::Idle => {
                if cmd_valid {
                    self.ram_state = Ram::Granting(self.rng.below(3));
                }
            }
            Ram::Granting(left) => {
                if !cmd_valid {
                    self.errors.push(format!(
                        "cycle {m}: a command was withdrawn before it was taken"
                    ));
                    self.ram_state = Ram::Idle;
                } else if left == 0 {
                    next_cmd_ready = true;
                    self.ram_state = Ram::Granted;
                } else {
                    self.ram_state = Ram::Granting(left - 1);
                }
            }
            Ram::Granted => {
                // `cmd_ready` is up now, and the block is still asking.
                if cmd_valid {
                    let we = self.get(self.n.cmd_we) == 1;
                    let addr: u32 = cast(self.get(self.n.cmd_addr));
                    let words = cast::<u32>(self.get(self.n.cmd_len)) + 1;
                    if addr % 512 + words > 512 {
                        self.errors.push(format!(
                            "cycle {m}: a burst of {words} at word {addr:#x} crosses a row"
                        ));
                    }
                    self.bursts.push((we, addr, words));
                    self.ram_state = if we {
                        Ram::Writing(addr, words)
                    } else {
                        Ram::Reading(addr, words)
                    };
                } else {
                    self.errors.push(format!(
                        "cycle {m}: a command was withdrawn as it was taken"
                    ));
                    self.ram_state = Ram::Idle;
                }
            }
            Ram::Writing(addr, left) => {
                if wr_valid && self.s_wr_ready {
                    let data = self.get(self.n.wr_data);
                    let be = self.get(self.n.wr_be);
                    if data >> 16 != 0 {
                        self.errors
                            .push(format!("cycle {m}: the PI drove a ninth bit"));
                    }
                    if be & 2 != 0 {
                        self.ram.insert(addr * 2, cast(data >> 8 & 0xFF));
                    }
                    if be & 1 != 0 {
                        self.ram.insert(addr * 2 + 1, cast(data & 0xFF));
                    }
                    self.ram_state = if left == 1 {
                        Ram::Idle
                    } else {
                        Ram::Writing(addr + 1, left - 1)
                    };
                }
                if let Ram::Writing(..) = self.ram_state {
                    next_wr_ready = self.rng.below(4) != 0;
                }
            }
            Ram::Reading(addr, left) => {
                // No ready on read data: a word whenever the model
                // likes, as the SDRAM's come.
                if self.rng.below(4) != 0 {
                    let hi = self.ram_byte(addr * 2);
                    let lo = self.ram_byte(addr * 2 + 1);
                    next_rd = Some(((u16::from(hi) << 8) | u16::from(lo), left == 1));
                    self.ram_state = if left == 1 {
                        Ram::Idle
                    } else {
                        Ram::Reading(addr + 1, left - 1)
                    };
                }
            }
        }

        // The bus.
        let mut next_cart = None;
        if self.s_cart.is_none() && self.get(self.n.cart_req) == 1 {
            let wait = match self.cart_wait {
                Some(w) => w,
                None => self.rng.below(3),
            };
            if wait == 0 {
                let addr = cast::<u32>(self.get(self.n.cart_addr)) << 1;
                let we = self.get(self.n.cart_we) == 1;
                let wdata: u16 = cast(self.get(self.n.cart_wdata));
                self.bus.push((we, addr, if we { wdata } else { 0 }));
                next_cart = Some((rom_word(addr), !present(addr)));
                self.cart_wait = None;
            } else {
                self.cart_wait = Some(wait - 1);
            }
        }

        self.sim.step();
        self.cycle += 1;
        self.s_cmd_ready = next_cmd_ready;
        self.s_wr_ready = next_wr_ready;
        self.s_rd = next_rd;
        self.s_cart = next_cart;
        self.drive();
    }

    fn write_reg(&mut self, offset: u32, value: u32) {
        self.reg = Some((true, offset, value));
        self.reg_result = None;
        self.drive();
        for _ in 0..20 {
            self.clock();
            if self.reg.is_none() {
                return;
            }
        }
        panic!("the register write at {offset:#x} was never answered");
    }

    fn read_reg(&mut self, offset: u32) -> u32 {
        self.reg = Some((false, offset, 0));
        self.reg_result = None;
        self.drive();
        for _ in 0..20 {
            self.clock();
            if let Some(value) = self.reg_result.take() {
                return value;
            }
        }
        panic!("the register read at {offset:#x} was never answered");
    }

    /// A direct access; returns what it read and the clocks it took.
    fn direct(&mut self, we: bool, addr: u32, value: u32) -> (u32, u64) {
        self.io = Some((we, addr, value));
        self.io_result = None;
        self.drive();
        let start = self.cycle;
        for _ in 0..200 {
            self.clock();
            if let Some(value) = self.io_result.take() {
                return (value, self.cycle - start);
            }
        }
        panic!("the direct access at {addr:#x} was never answered");
    }

    /// Runs until PI_STATUS says no DMA is busy.
    fn wait_dma(&mut self) {
        for _ in 0..200_000 {
            if self.read_reg(STATUS) & 1 == 0 {
                return;
            }
        }
        panic!("the DMA never ended");
    }

    fn check(&self) {
        assert!(
            self.errors.is_empty(),
            "the port's rules were broken:\n  {}",
            self.errors.join("\n  ")
        );
    }

    /// Every mutable field of the two slave models, so that a replay from
    /// a restored PI sees exactly the stimulus the free-run did.
    fn model(&self) -> PiModel {
        PiModel {
            rng: self.rng.0,
            ram: self.ram.clone(),
            ram_state: self.ram_state,
            s_cmd_ready: self.s_cmd_ready,
            s_wr_ready: self.s_wr_ready,
            s_rd: self.s_rd,
            s_cart: self.s_cart,
            cart_wait: self.cart_wait,
            cycle: self.cycle,
            reg: self.reg,
            io: self.io,
            reg_result: self.reg_result,
            io_result: self.io_result,
            io_log: self.io_log.clone(),
        }
    }

    fn set_model(&mut self, m: PiModel) {
        self.rng.0 = m.rng;
        self.ram = m.ram;
        self.ram_state = m.ram_state;
        self.s_cmd_ready = m.s_cmd_ready;
        self.s_wr_ready = m.s_wr_ready;
        self.s_rd = m.s_rd;
        self.s_cart = m.s_cart;
        self.cart_wait = m.cart_wait;
        self.cycle = m.cycle;
        self.reg = m.reg;
        self.io = m.io;
        self.reg_result = m.reg_result;
        self.io_result = m.io_result;
        self.io_log = m.io_log;
    }
}

/// A snapshot of the slave models' Rust-side state, cloned at the save
/// point and put back before the replay so both runs see one stimulus.
struct PiModel {
    rng: u64,
    ram: BTreeMap<u32, u8>,
    ram_state: Ram,
    s_cmd_ready: bool,
    s_wr_ready: bool,
    s_rd: Option<(u16, bool)>,
    s_cart: Option<(u16, bool)>,
    cart_wait: Option<u64>,
    cycle: u64,
    reg: Option<(bool, u32, u32)>,
    io: Option<(bool, u32, u32)>,
    reg_result: Option<u32>,
    io_result: Option<u32>,
    io_log: VecDeque<u64>,
}

const DRAM_ADDR: u32 = 0x00;
const CART_ADDR: u32 = 0x04;
const RD_LEN: u32 = 0x08;
const WR_LEN: u32 = 0x0C;
const STATUS: u32 = 0x10;

// ---------------------------------------------------------------------------
// The reference: the wiki's "DMA Transfers" section, as a program, with
// two rules of n64-systemtest's in place of the wiki's reading
// ---------------------------------------------------------------------------

/// What a DMA from the bus into RDRAM leaves, by the n64brew wiki's
/// Parallel Interface page and n64-systemtest's `cart_memory/dma.rs`:
/// the bytes written, and the two address registers and PI_WR_LEN's
/// readback afterwards.
///
/// The ROM's measurements decide two things the wiki reads otherwise
/// or not at all, as `tests/n64/machine.rs`'s `pi_dma_to_rdram` fits
/// them (and that executor passes every test of that file): where
/// PI_DRAM_ADDR goes after a block, and the block after a first one
/// the page's end cut short. This reference once followed the wiki for
/// the first — "rounded up to the next 8 byte alignment at the end of
/// the first block", and `dram + fetched` after any other — and the
/// RTL with it; the ROM's tests then failed on the console, seen as
/// reads of PI_DRAM_ADDR the lockstep run had to give the executor.
struct Outcome {
    written: BTreeMap<u32, u8>,
    dram: u32,
    cart: u32,
    readback: u32,
}

fn reference(dram0: u32, cart0: u32, len_reg: u32) -> Outcome {
    let mut dram = dram0 & 0x00FF_FFFE;
    let mut cart = cart0 & !1;
    let mut left = len_reg + 1;
    let mut written = BTreeMap::new();
    let mut first = true;
    let mut cut = 0;
    let first_mis = dram & 7;
    while left > 0 {
        // "the misalignment is the value of the last 3 bits"; only the
        // first block has one.
        let mis = if first { dram & 7 } else { 0 };
        // "the smallest between the remaining length, the end of the
        // current RDRAM page, and 128 bytes"; in the first block the
        // buffer is filled from the misalignment, which leaves it less;
        // and [T] the block after a first one that ended inside its
        // eight bytes is short by that misalignment too.
        let room = (128 - if first { mis } else { cut }).min(0x800 - (dram & 0x7FF));
        let block = left.min(room);
        // "All PI accesses are always 16-bit long, so if the block size
        // was odd ... one extra byte will be fetched".
        let fetched = block.div_ceil(2) * 2;
        let mut buffer = [0u8; 136];
        for i in 0..fetched / 2 {
            let word = rom_word(cart + 2 * i);
            buffer[(mis + 2 * i) as usize] = (word >> 8) as u8;
            buffer[(mis + 2 * i + 1) as usize] = lo(word);
        }
        let base = dram & !7;
        let end = if first {
            // Written to the byte; the end counted from index 0 of the
            // buffer and not from the misalignment; and the byte after
            // the block when it ends one short of its room — "if the
            // first block reaches the end of the 128 byte buffer, the
            // last 2 bytes of the buffer are always written back in
            // full", and [T] the page's end likewise.
            if block + 1 == room { block + 1 } else { block }
        } else {
            // "If an extra byte was fetched ... that byte is also
            // written to RDRAM."
            fetched
        };
        for i in mis..end.max(mis) {
            let at = base + i;
            if at < 0x0080_0000 {
                written.insert(at, buffer[i as usize]);
            }
        }
        // [T] The block's eight-byte boundary and the bytes it counts as
        // written, rounded up to eight.
        cut = if first && mis + end <= 8 { mis } else { 0 };
        dram = (base + end.div_ceil(8) * 8) & 0x00FF_FFFE;
        cart = cart.wrapping_add(fetched);
        left -= block;
        first = false;
    }
    Outcome {
        written,
        dram,
        cart,
        // "fixed at 0x7F ... when the transfer was smaller than 8
        // bytes ... the value is 0x7F minus the initial RDRAM
        // misalignment."
        readback: if len_reg + 1 < 8 {
            0x7F - first_mis
        } else {
            0x7F
        },
    }
}

/// Runs one DMA into RDRAM and returns what was written (every byte
/// that differs from what was there, and every byte written at all).
fn run_dma(pi: &mut Pi<'_>, dram: u32, cart: u32, len_reg: u32) -> BTreeMap<u32, u8> {
    pi.ram.clear();
    pi.write_reg(DRAM_ADDR, dram);
    pi.write_reg(CART_ADDR, cart);
    pi.write_reg(WR_LEN, len_reg);
    pi.wait_dma();
    std::mem::take(&mut pi.ram)
}

fn compare(pi: &mut Pi<'_>, dram: u32, cart: u32, len_reg: u32) {
    let got = run_dma(pi, dram, cart, len_reg);
    let want = reference(dram, cart, len_reg);
    let what = format!("RDRAM {dram:#x}, bus {cart:#x}, {} bytes", len_reg + 1);
    if got != want.written {
        let first = got
            .keys()
            .chain(want.written.keys())
            .find(|k| got.get(k) != want.written.get(k))
            .expect("they differ");
        panic!(
            "{what}: at {first:#x} the block wrote {:?} and the reference {:?} \
             ({} bytes against {})",
            got.get(first),
            want.written.get(first),
            got.len(),
            want.written.len()
        );
    }
    assert_eq!(
        pi.read_reg(DRAM_ADDR),
        want.dram,
        "{what}: PI_DRAM_ADDR after"
    );
    assert_eq!(
        pi.read_reg(CART_ADDR),
        want.cart,
        "{what}: PI_CART_ADDR after"
    );
    assert_eq!(
        pi.read_reg(WR_LEN),
        want.readback,
        "{what}: PI_WR_LEN after"
    );
    assert_eq!(pi.read_reg(STATUS), 8, "{what}: PI_STATUS after");
    pi.write_reg(STATUS, 2);
    assert_eq!(pi.read_reg(STATUS), 0, "{what}: the interrupt cleared");
}

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

const ROM: u32 = 0x1004_0000;

/// The offsets from `base` that a DMA wrote.
fn offsets(written: &BTreeMap<u32, u8>, base: u32) -> Vec<u32> {
    written.keys().map(|a| a - base).collect()
}

#[test]
fn dma_does_what_the_wiki_says_a_console_does() {
    let mut pi = Pi::new(1);
    let base = 0x0002_0000;
    let range = |from: u32, to: u32| (from..to).collect::<Vec<u32>>();

    // "PI DMA transfer with misalignment 0 ... Odd lengths up to 125
    // (included) work correctly".
    for len in [1u32, 3, 77, 125] {
        let w = run_dma(&mut pi, base, ROM, len - 1);
        assert_eq!(offsets(&w, base), range(0, len), "{len} bytes, aligned");
    }
    // "odd transfers of exactly 127 bytes are rounded up to 128".
    let w = run_dma(&mut pi, base, ROM, 126);
    assert_eq!(offsets(&w, base), range(0, 128), "127 bytes, aligned");
    // "Also odd transfers of 129 or more ... one more byte is
    // transferred."
    for len in [129u32, 131, 255, 257] {
        let w = run_dma(&mut pi, base, ROM, len - 1);
        assert_eq!(offsets(&w, base), range(0, len + 1), "{len} bytes, aligned");
    }
    // The data is the bus's, in order, big end first.
    let w = run_dma(&mut pi, base, ROM, 299);
    for i in 0..300u32 {
        let word = rom_word(ROM + (i & !1));
        let want = if i & 1 == 0 {
            (word >> 8) as u8
        } else {
            lo(word)
        };
        assert_eq!(w.get(&(base + i)), Some(&want), "byte {i} of 300");
    }

    // "if misalignment is 6 and the length of 8 ... 8 bytes are fetched
    // from the PI bus and put at index 6..13 in the internal buffer.
    // Then ... only bytes 6..8 are written back": two bytes, the first
    // two fetched; and the RI page's "NumBytes - Address[2:0]".
    let w = run_dma(&mut pi, base + 6, ROM, 7);
    assert_eq!(offsets(&w, base), vec![6, 7], "8 bytes at misalignment 6");
    let first = rom_word(ROM);
    assert_eq!(w[&(base + 6)], (first >> 8) as u8);
    assert_eq!(w[&(base + 7)], lo(first));
    // The wiki: "RDRAM address register is always rounded up to the next
    // 8 byte alignment at the end of the first block", which this test
    // read as 6 + 8 is 14, so 16. n64-systemtest's "DMA CART -> RDRAM
    // (misaligned)" measures 2 on, the next boundary: the two bytes
    // written, rounded up to eight from the block's boundary.
    assert_eq!(pi.read_reg(DRAM_ADDR), base + 8);
    assert_eq!(pi.read_reg(CART_ADDR), ROM + 8);

    // "if misalignment is 6 and the length is 1024 ... Block size is
    // computed as 122 bytes ... only bytes 6..121 are written back ...
    // There will be a hole in RDRAM as bytes 122..127 in the first
    // block are never written back", and the second block "will behave
    // correctly": it starts at 128 with the bus's byte 122.
    let w = run_dma(&mut pi, base + 6, ROM, 1023);
    let mut want = range(6, 122);
    want.extend(range(128, 128 + 1024 - 122));
    assert_eq!(offsets(&w, base), want, "1024 bytes at misalignment 6");
    let word = rom_word(ROM + 122);
    assert_eq!(
        w[&(base + 128)],
        (word >> 8) as u8,
        "the second block's first byte"
    );
    // The first block's bytes sit at the misalignment: buffer index 6
    // is the bus's byte 0.
    assert_eq!(w[&(base + 6)], (rom_word(ROM) >> 8) as u8);

    // "Odd lengths up to 119 (included) work correctly; odd transfers of
    // exactly 121 bytes are rounded up to 122" at misalignment 6: the
    // end is 119 and 122, both still counted from the buffer's start.
    let w = run_dma(&mut pi, base + 6, ROM, 118);
    assert_eq!(
        offsets(&w, base),
        range(6, 119),
        "119 bytes at misalignment 6"
    );
    let w = run_dma(&mut pi, base + 6, ROM, 120);
    assert_eq!(
        offsets(&w, base),
        range(6, 122),
        "121 bytes at misalignment 6"
    );

    // "if the current RDRAM address ... is 0x147e0, the block size will
    // be 0x20 because the RDRAM page ends at 0x147ff": the bus address
    // has moved 0x20 when RDRAM's first burst is asked for.
    pi.ram.clear();
    pi.bursts.clear();
    pi.write_reg(DRAM_ADDR, 0x0001_47E0);
    pi.write_reg(CART_ADDR, ROM);
    pi.write_reg(WR_LEN, 0xFF);
    for _ in 0..10_000 {
        if !pi.bursts.is_empty() {
            break;
        }
        pi.clock();
    }
    assert_eq!(pi.bursts.first(), Some(&(true, 0x0001_47E0 / 2, 16)));
    assert_eq!(
        pi.read_reg(CART_ADDR),
        ROM + 0x20,
        "the first block is 0x20 bytes"
    );
    pi.wait_dma();
    pi.write_reg(STATUS, 2);

    // "Reading back PI_WR_LEN after a transfer ... 0x7F. The only
    // exception ... the transfer was smaller than 8 bytes: ... if the
    // RDRAM misalignment was 4, the value ... will be 0x7B."
    run_dma(&mut pi, base, ROM, 99);
    assert_eq!(pi.read_reg(WR_LEN), 0x7F);
    run_dma(&mut pi, base + 4, ROM, 5);
    assert_eq!(pi.read_reg(WR_LEN), 0x7B);
    run_dma(&mut pi, base + 4, ROM, 7);
    assert_eq!(pi.read_reg(WR_LEN), 0x7F);
    assert_eq!(pi.read_reg(RD_LEN), 0x7F);
    pi.check();
}

#[test]
fn dma_matches_the_reference_at_every_misalignment_and_length() {
    let mut pi = Pi::new(0x1234_5678);
    let mut lengths: Vec<u32> = (1..=140).collect();
    lengths.extend([
        200, 249, 250, 255, 256, 257, 258, 259, 260, 261, 262, 263, 264, 300, 383, 384, 511, 640,
    ]);
    let mut runs = 0;
    // Far from the end of an RDRAM page, 0x20 from it, 0x7E from it, and
    // 8 from it, where n64-systemtest puts its "end of page" cases.
    for page_left in [0x800u32, 0x20, 0x7E, 0x8] {
        for mis in [0u32, 2, 4, 6] {
            let dram = 0x0003_0800 - page_left + mis;
            for &len in &lengths {
                compare(&mut pi, dram, ROM + 2 * (len & 7), len - 1);
                runs += 1;
            }
        }
    }
    pi.check();
    println!(
        "{runs} transfers agreed with the reference in {} clocks",
        pi.cycle
    );
}

/// One of n64-systemtest's transfers (`cart_memory/dma.rs`,
/// `test_pidma_transfer`): `want[x]` is which byte of the bus lands at
/// `x` past the RDRAM address, or `None` for one left alone.
fn systemtest_case(
    pi: &mut Pi<'_>,
    dram: u32,
    len: u32,
    want: &[Option<u32>],
    cart_inc: u32,
    dram_inc: u32,
) {
    let what = format!("{len} bytes at RDRAM {dram:#x}");
    let got = run_dma(pi, dram, ROM, len - 1);
    let mut expect = BTreeMap::new();
    for (x, from) in want.iter().enumerate() {
        if let Some(i) = from {
            let word = rom_word(ROM + (i & !1));
            let b = if i & 1 == 0 {
                (word >> 8) as u8
            } else {
                lo(word)
            };
            expect.insert(dram + u32::try_from(x).expect("small"), b);
        }
    }
    // The ROM looks at 16 bytes either side and no further.
    let got: BTreeMap<u32, u8> = got
        .into_iter()
        .filter(|(a, _)| {
            *a + 16 >= dram && *a < dram + u32::try_from(want.len()).expect("small") + 16
        })
        .collect();
    assert_eq!(got, expect, "{what}: the bytes");
    assert_eq!(
        pi.read_reg(CART_ADDR) - ROM,
        cart_inc,
        "{what}: PI_CART_ADDR"
    );
    assert_eq!(
        pi.read_reg(DRAM_ADDR) - dram,
        dram_inc,
        "{what}: PI_DRAM_ADDR"
    );
    pi.write_reg(STATUS, 2);
}

/// n64-systemtest's own expectations of a console for "DMA CART -> RDRAM
/// (small sizes)", "(misaligned)" and "(misaligned, end of page)",
/// transcribed from `cart_memory/dma.rs` **[T]** and not from the
/// reference above, so the reference's fit to them is checked here too.
#[test]
fn dma_does_what_n64_systemtest_measures() {
    let mut pi = Pi::new(13);
    let page = 0x0006_0000;
    let round8 = |n: u32| (n + 7) & !7;
    // Small sizes, aligned, 16 into a page.
    for len in [1u32, 2, 3, 4, 5, 7, 124, 125, 126, 127, 128, 129, 131, 133] {
        let actual = if len >= 126 { (len + 1) & !1 } else { len };
        let want: Vec<Option<u32>> = (0..actual).map(Some).collect();
        systemtest_case(
            &mut pi,
            page + 16,
            len,
            &want,
            (actual + 1) & !1,
            round8(actual),
        );
    }
    // Misaligned by 6, 16 into a page: the first block's last six bytes
    // are a hole.
    let mis = 6u32;
    for len in [1u32, 2, 6, 7, 8, 16, 119, 120, 121, 122, 128, 284] {
        let rom = if len >= 126 - mis {
            (len + 1) & !1
        } else {
            len
        };
        let actual = if rom < 128 - mis {
            rom.saturating_sub(mis)
        } else {
            rom
        };
        let want: Vec<Option<u32>> = (0..actual)
            .map(|x| (!(128 - 2 * mis..128 - mis).contains(&x)).then_some(x))
            .collect();
        let dram_inc = round8(actual + mis) - mis;
        systemtest_case(
            &mut pi,
            page + 16 + mis,
            len,
            &want,
            (rom + 1) & !1,
            dram_inc,
        );
    }
    // Misaligned by 2 and by 6, eight bytes before a page's end.
    for (mis, lens) in [
        (2u32, &[1u32, 2, 4, 6, 7, 8, 16, 131, 132, 133, 224][..]),
        (6, &[1, 2, 4, 6, 7, 8, 16, 123, 124, 125, 126, 224][..]),
    ] {
        for &len in lens {
            let rom = if len >= 8 - mis { (len + 1) & !1 } else { len };
            let mut actual = if rom < 8 - mis {
                rom.saturating_sub(mis)
            } else {
                rom
            };
            if (mis == 2 && actual >= 134) || (mis == 6 && actual >= 124) {
                actual += mis;
            }
            let want: Vec<Option<u32>> = (0..actual)
                .map(|x| match (mis, x) {
                    (2, 4..=5 | 132..=133) | (6, 0..=1 | 124..=129) => None,
                    (2, 134..) => Some(x - 2),
                    (6, 130..) => Some(x - 6),
                    _ => Some(x),
                })
                .collect();
            let dram_inc = round8(actual + mis) - mis;
            systemtest_case(
                &mut pi,
                page + 0x800 - 8 + mis,
                len,
                &want,
                (rom + 1) & !1,
                dram_inc,
            );
        }
    }
    pi.check();
}

#[test]
fn a_dma_continues_where_the_last_one_ended() {
    // "it is possible to trigger a followup transfer ... by simply
    // writing a new length": the registers hold where the first ended.
    let mut pi = Pi::new(7);
    let base = 0x0004_0000;
    pi.write_reg(DRAM_ADDR, base);
    pi.write_reg(CART_ADDR, ROM);
    pi.write_reg(WR_LEN, 63);
    pi.wait_dma();
    pi.write_reg(WR_LEN, 63);
    pi.wait_dma();
    for i in 0..128u32 {
        let word = rom_word(ROM + (i & !1));
        let want = if i & 1 == 0 {
            (word >> 8) as u8
        } else {
            lo(word)
        };
        assert_eq!(pi.ram.get(&(base + i)), Some(&want), "byte {i}");
    }
    assert_eq!(pi.ram.len(), 128);
    assert_eq!(pi.read_reg(DRAM_ADDR), base + 128);
    assert_eq!(pi.read_reg(CART_ADDR), ROM + 128);
    pi.check();
}

#[test]
fn dma_out_of_rdram_puts_the_words_on_the_bus() {
    let mut pi = Pi::new(11);
    let base = 0x0005_0010;
    let dest = 0x0800_0100;
    for len in [300u32, 7, 128, 129] {
        pi.bus.clear();
        pi.write_reg(DRAM_ADDR, base);
        pi.write_reg(CART_ADDR, dest);
        pi.write_reg(RD_LEN, len - 1);
        pi.wait_dma();
        let words = len.div_ceil(2);
        assert_eq!(
            pi.bus.len(),
            words as usize,
            "{len} bytes are {words} bus words"
        );
        for (i, &(we, addr, data)) in pi.bus.iter().enumerate() {
            let i = u32::try_from(i).expect("small");
            let want = (u16::from(ram_initial(base + 2 * i)) << 8)
                | u16::from(ram_initial(base + 2 * i + 1));
            assert!(we, "word {i} is a write");
            assert_eq!(addr, dest + 2 * i, "word {i}'s address");
            assert_eq!(data, want, "word {i} of {len} bytes");
        }
        assert_eq!(pi.read_reg(DRAM_ADDR), base + 2 * words);
        assert_eq!(pi.read_reg(CART_ADDR), dest + 2 * words);
        assert_eq!(pi.read_reg(STATUS), 8);
        pi.write_reg(STATUS, 2);
    }
    assert!(pi.ram.is_empty(), "a DMA out of RDRAM wrote RDRAM");
    pi.check();
}

#[test]
fn direct_access_reads_two_words_and_latches_a_write() {
    let mut pi = Pi::new(3);
    // A read: two bus reads, the upper half first, and PI_CART_ADDR
    // left "the first address after the last transferred word".
    let addr = 0x1000_1234;
    let (value, _) = pi.direct(false, addr, 0);
    let want = (u32::from(rom_word(addr)) << 16) | u32::from(rom_word(addr + 2));
    assert_eq!(value, want);
    assert_eq!(pi.bus, vec![(false, addr, 0), (false, addr + 2, 0)]);
    assert_eq!(pi.read_reg(CART_ADDR), addr + 4);

    // A write: "cause the PI to latch the value internally, and release
    // the VR4300 immediately", I/O busy until the two bus writes are
    // done.
    pi.bus.clear();
    pi.cart_wait = Some(30);
    let (_, took) = pi.direct(true, 0x13FF_0020, 0xCAFE_F00D);
    assert!(took <= 2, "the write held the processor for {took} clocks");
    assert_eq!(
        pi.read_reg(STATUS) & 2,
        2,
        "I/O busy while the write is on its way"
    );
    assert!(pi.bus.is_empty(), "the bus was written before it answered");
    // "further writes are ignored", and "reads (from any address)
    // return the 32-bit value that is being written". The read waits
    // for the bus writes and ends I/O busy: n64-systemtest's "Write32,
    // check PI.STATUS IOBUSY" finds it clear after a read, and "Write32,
    // Read32" the cartridge's own word on the read after that.
    pi.direct(true, 0x13FF_0024, 0x1111_2222);
    let (value, _) = pi.direct(false, 0x1000_0000, 0);
    assert_eq!(value, 0xCAFE_F00D);
    assert_eq!(pi.read_reg(STATUS), 0, "I/O busy after the read");
    assert_eq!(
        pi.bus,
        vec![(true, 0x13FF_0020, 0xCAFE), (true, 0x13FF_0022, 0xF00D)],
        "the first write went out, in two halves, and the second did not"
    );
    assert_eq!(pi.read_reg(CART_ADDR), 0x13FF_0024);
    let (value, _) = pi.direct(false, 0x1000_0000, 0);
    assert_eq!(value, rom_pair(0x1000_0000), "the latch outlived a read");
    pi.check();
}

fn rom_pair(addr: u32) -> u32 {
    (u32::from(rom_word(addr)) << 16) | u32::from(rom_word(addr + 2))
}

/// The written word stays readable after its bus writes are done, for
/// `IO_HOLD` clocks and no longer: n64-systemtest's "cart-writing: Temp
/// value decay" finds it after a loop of 10 and gone after one of 110.
#[test]
fn a_written_word_stays_readable_for_a_while_and_then_goes() {
    let mut pi = Pi::new(5);
    let start = pi.cycle;
    pi.direct(true, 0x1000_0100, 0xBADC_0FFE);
    // Until the bus writes are done, and then IO_HOLD clocks more.
    let mut busy = 0;
    while pi.read_reg(STATUS) & 2 != 0 {
        busy += 1;
        assert!(busy < 1000, "I/O busy never cleared");
    }
    let held = pi.cycle - start;
    assert!(
        held >= 256,
        "I/O busy cleared {held} clocks after the write, before IO_HOLD"
    );
    assert!(held < 330, "I/O busy lasted {held} clocks");
    let (value, _) = pi.direct(false, 0x1000_0000, 0);
    assert_eq!(value, rom_pair(0x1000_0000), "the latch outlived its time");

    // Read inside that time, the word is the one written.
    pi.direct(true, 0x1000_0100, 0x0DEC_AF00);
    for _ in 0..20 {
        pi.clock();
    }
    assert_eq!(pi.read_reg(STATUS) & 2, 2, "the hold ended at once");
    let (value, _) = pi.direct(false, 0x1000_0040, 0);
    assert_eq!(value, 0x0DEC_AF00);
    assert_eq!(pi.read_reg(STATUS), 0);
    pi.check();
}

#[test]
fn a_read_asked_for_in_a_words_second_half_is_two_bytes_on() {
    let mut pi = Pi::new(4);
    // n64-systemtest's "cart: Read16": a halfword load at an address
    // ending in 2 gets the halfword after the one it asked for. The
    // processor's bus carries the word's address and bit 1 beside it;
    // the two bus reads are at the address as given.
    let addr = 0x1000_1232;
    let (value, _) = pi.direct(false, addr, 0);
    let want = (u32::from(rom_word(addr)) << 16) | u32::from(rom_word(addr + 2));
    assert_eq!(value, want);
    assert_eq!(pi.bus, vec![(false, addr, 0), (false, addr + 2, 0)]);
    // PI_CART_ADDR is left as for the word, which nothing measures.
    assert_eq!(pi.read_reg(CART_ADDR), 0x1000_1234);
    // A write does not look at it: the word's own two halves go out.
    pi.bus.clear();
    pi.direct(true, 0x13FF_0022, 0x0BAD_CAFE);
    for _ in 0..200 {
        if pi.read_reg(STATUS) & 2 == 0 {
            break;
        }
    }
    assert_eq!(
        pi.bus,
        vec![(true, 0x13FF_0020, 0x0BAD), (true, 0x13FF_0022, 0xCAFE)]
    );
    // And the read after it is not left two bytes on.
    pi.bus.clear();
    pi.direct(false, 0x1000_0040, 0);
    assert_eq!(
        pi.bus,
        vec![(false, 0x1000_0040, 0), (false, 0x1000_0042, 0)]
    );
    pi.check();
}

#[test]
fn an_open_bus_returns_the_address() {
    let mut pi = Pi::new(5);
    // "a direct I/O 32-bit read from PI address 0x6666_DCBA will return
    // the value 0xDCBA_DCBA" — the model has nothing outside 1xxx_xxxx.
    // (The processor's bus gives a word-aligned address: DCB8.)
    let (value, _) = pi.direct(false, 0x6666_DCB8, 0);
    assert_eq!(value, 0xDCB8_DCB8);
    let (value, _) = pi.direct(false, 0x0800_5678, 0);
    assert_eq!(value, 0x5678_5678);

    // "When reading unmapped areas via DMA ... the address returned is
    // the address of the page being accessed ... repeated for all words
    // read until page change." Pages of 16 bytes (PGS 2) in domain 2,
    // from six bytes before a page boundary: three words of the start
    // address, then each page's own.
    pi.write_reg(0x2C, 2); // PI_BSD_DOM2_PGS
    let base = 0x0006_0000;
    let from = 0x0800_100A;
    let w = run_dma(&mut pi, base, from, 37);
    let mut want = Vec::new();
    for i in 0..19u32 {
        let addr = from + 2 * i;
        let page = if addr < 0x0800_1010 { from } else { addr & !15 };
        want.push(cast(u64::from(page >> 8 & 0xFF)));
        want.push(cast(u64::from(page & 0xFF)));
    }
    let got: Vec<u8> = (0..38).map(|i| w[&(base + i)]).collect();
    assert_eq!(got, want);
    pi.check();
}

#[test]
fn the_registers_hold_what_the_wiki_says_they_hold() {
    let mut pi = Pi::new(9);
    // Reset values.
    for offset in (0x00..0x34).step_by(4) {
        let want = if offset == RD_LEN || offset == WR_LEN {
            0x7F
        } else {
            0
        };
        assert_eq!(pi.read_reg(offset), want, "register {offset:#x} at reset");
    }
    // Widths: bit 0 of both addresses "cannot be written and is fixed
    // to zero"; PI_DRAM_ADDR is 24 bits.
    pi.write_reg(DRAM_ADDR, 0xFFFF_FFFF);
    assert_eq!(pi.read_reg(DRAM_ADDR), 0x00FF_FFFE);
    pi.write_reg(CART_ADDR, 0xFFFF_FFFF);
    assert_eq!(pi.read_reg(CART_ADDR), 0xFFFF_FFFE);
    // LAT and PWD eight bits, PGS four, RLS two, in each domain.
    for (offset, mask) in [
        (0x14, 0xFF),
        (0x18, 0xFF),
        (0x1C, 0x0F),
        (0x20, 0x03),
        (0x24, 0xFF),
        (0x28, 0xFF),
        (0x2C, 0x0F),
        (0x30, 0x03),
    ] {
        pi.write_reg(offset, 0xFFFF_FFFF);
        assert_eq!(pi.read_reg(offset), mask, "register {offset:#x}");
        pi.write_reg(offset, 0x5A5A_5A5A & mask);
        assert_eq!(
            pi.read_reg(offset),
            0x5A5A_5A5A & mask,
            "register {offset:#x}"
        );
    }
    // The block is mirrored every 0x40 bytes.
    assert_eq!(pi.read_reg(0x40 + 0x14), 0x5A);
    assert_eq!(pi.read_reg(0xF_FFC0 + DRAM_ADDR), 0x00FF_FFFE);

    // The interrupt rises when a DMA ends and `irq` is that bit.
    pi.write_reg(DRAM_ADDR, 0x1000);
    pi.write_reg(CART_ADDR, ROM);
    assert_eq!(pi.get(pi.n.irq), 0);
    pi.write_reg(WR_LEN, 15);
    assert_eq!(pi.read_reg(STATUS) & 1, 1, "DMA busy");
    pi.wait_dma();
    assert_eq!(pi.read_reg(STATUS), 8);
    assert_eq!(pi.get(pi.n.irq), 1);
    pi.write_reg(STATUS, 2);
    assert_eq!(pi.get(pi.n.irq), 0);

    // "Reset DMA controller and stop any transfer being done": a long
    // DMA stopped part way ends without an interrupt, having written
    // some whole blocks and not all of them.
    pi.ram.clear();
    pi.write_reg(DRAM_ADDR, 0x2000);
    pi.write_reg(CART_ADDR, ROM);
    pi.write_reg(WR_LEN, 0xFFFF);
    for _ in 0..3000 {
        pi.clock();
    }
    pi.write_reg(STATUS, 1);
    pi.wait_dma();
    assert_eq!(pi.read_reg(STATUS), 0, "stopped, and no interrupt");
    let wrote = pi.ram.len();
    assert!(wrote > 0 && wrote < 0x10000, "{wrote} bytes were written");
    assert_eq!(wrote % 128, 0, "it stopped between blocks");
    let size = pi.ram.len();
    for _ in 0..2000 {
        pi.clock();
    }
    assert_eq!(pi.ram.len(), size, "it went on after being stopped");
    pi.check();
}

// ---------------------------------------------------------------------------
// Save-state round-trip
// ---------------------------------------------------------------------------

/// The save ports of `n64_pi`, gathered for the round-trip test.
struct SaveState {
    o: NetHandle,
    i: NetHandle,
    we: NetHandle,
    buf_addr: NetHandle,
    buf_we: NetHandle,
    buf_wd: NetHandle,
    buf_rd: NetHandle,
}

/// What a save captured: the scalar vector and the 64-word DMA buffer,
/// read combinationally with no clock, so the whole capture is one
/// instant of the block's state.
struct Snapshot {
    scalar: Logic,
    buffer: Vec<Logic>,
}

impl SaveState {
    fn of(pi: &Pi) -> SaveState {
        SaveState {
            o: pi.net_named("ss_o"),
            i: pi.net_named("ss_i"),
            we: pi.net_named("ss_we"),
            buf_addr: pi.net_named("ss_buf_addr"),
            buf_we: pi.net_named("ss_buf_we"),
            buf_wd: pi.net_named("ss_buf_wd"),
            buf_rd: pi.net_named("ss_buf_rd"),
        }
    }

    fn save(&self, pi: &mut Pi) -> Snapshot {
        let buffer = (0..64)
            .map(|a| {
                pi.sim.set(self.buf_addr, Logic::from_u64(a, 6));
                pi.sim.get(self.buf_rd)
            })
            .collect();
        Snapshot {
            scalar: pi.sim.get(self.o),
            buffer,
        }
    }

    /// Streams the buffer back, the save write port held across the pass;
    /// `ss_we` is already high so the block stands frozen.
    fn stream(&self, pi: &mut Pi, words: &[Logic]) {
        pi.sim.set(self.buf_we, Logic::from_u64(1, 1));
        for (a, word) in words.iter().enumerate() {
            pi.sim.set(
                self.buf_addr,
                Logic::from_u64(u64::try_from(a).expect("small"), 6),
            );
            pi.sim.set(self.buf_wd, word.clone());
            pi.sim.step();
        }
        pi.sim.set(self.buf_we, Logic::from_u64(0, 1));
    }

    /// Hold `ss_we` so the block freezes at `snapshot.scalar`, scribble
    /// the buffer with a pattern the snapshot never held, stream it back,
    /// then let go. The scribble makes a dropped buffer stream show as a
    /// divergence rather than a buffer that happened to be right.
    fn restore(&self, pi: &mut Pi, snapshot: &Snapshot) {
        pi.sim.set(self.we, Logic::from_u64(1, 1));
        pi.sim.set(self.i, snapshot.scalar.clone());
        let junk = vec![Logic::from_u64(0xA5A5, 16); 64];
        self.stream(pi, &junk);
        self.stream(pi, &snapshot.buffer);
        pi.sim.set(self.we, Logic::from_u64(0, 1));
    }
}

/// A DMA caught in flight is saved off `ss_o` and the buffer's save port,
/// the block free-run with both slave models answering for a run of
/// clocks and its `ss_o` traced, then that state restored — the scalar
/// vector loaded in a held `ss_we`, the buffer streamed through its save
/// port — and the identical clocks replayed with the models put back to
/// their save-point state. The two `ss_o` traces must match bit for bit.
///
/// Why it is sharp. The free-run is a running transfer, so every clock
/// moves the FSM state, the addresses, the block accounting and the
/// buffer; the state at the end of the run differs from the save point in
/// many fields. The restore is held to `ss_o == snapshot` and the buffer
/// read back and compared right after it, which catches any scalar left
/// out of the restore branch (its post-run value would remain) or any
/// buffer word not streamed (the scribble guarantees it differs); and the
/// replay trace catches a field whose continuation would then diverge.
/// The buffer rides an addressed save port, never a parallel restore, so
/// the default build (SS_ENABLE 0) keeps inferring it as distributed RAM,
/// read by eye in the RTL.
///
/// What it does not catch: RAM inference on a part, this being pure
/// simulation; and a field the running transfer happens never to move,
/// which both runs read the same (the known limit of a trace-equality
/// save-state test).
#[test]
fn a_saved_state_restores_and_the_block_retraces_itself() {
    const TRACE: usize = 80;
    let mut pi = Pi::new_on(0xC0FF_EE01, ss_design());
    let ss = SaveState::of(&pi);
    pi.sim.set(ss.we, Logic::from_u64(0, 1));
    pi.sim.set(ss.buf_we, Logic::from_u64(0, 1));
    pi.drive();

    // Start a long bus -> RDRAM transfer and run it into mid-flight: the
    // FSM is cycling through planning, fetching the buffer from the bus,
    // and bursting it back to RDRAM, with the buffer partly filled.
    pi.write_reg(DRAM_ADDR, 0x0000_2000);
    pi.write_reg(CART_ADDR, 0x1000_0000);
    pi.write_reg(WR_LEN, 199);
    let dma_run = pi.net_named("dma_run");
    for _ in 0..60 {
        pi.clock();
    }
    assert_eq!(
        pi.get(dma_run),
        1,
        "the transfer ended before the save; lengthen it"
    );

    let saved_model = pi.model();
    let snapshot = ss.save(&mut pi);

    // Not vacuous: the save must have moved the block off reset.
    let reset = Pi::new_on(0xC0FF_EE01, ss_design()).sim.get(ss.o);
    assert_ne!(
        snapshot.scalar, reset,
        "the setup left the block at reset; the round-trip would be vacuous"
    );

    // Free-run the transfer, tracing `ss_o` after every edge.
    let mut ground = Vec::new();
    for _ in 0..TRACE {
        pi.clock();
        ground.push(pi.sim.get(ss.o));
    }
    assert_ne!(
        pi.sim.get(ss.o),
        snapshot.scalar,
        "the transfer did not move the state; the trace would be vacuous"
    );
    pi.check();

    // Restore the block and put the slave models back to the save point.
    ss.restore(&mut pi, &snapshot);
    pi.set_model(saved_model);
    pi.drive();
    assert_eq!(
        pi.sim.get(ss.o),
        snapshot.scalar,
        "restore did not reproduce the saved scalar state"
    );
    let after = ss.save(&mut pi);
    assert_eq!(
        after.buffer, snapshot.buffer,
        "restore did not reproduce the DMA buffer"
    );
    pi.drive();

    // Replay the identical clocks.
    let mut replay = Vec::new();
    for _ in 0..TRACE {
        pi.clock();
        replay.push(pi.sim.get(ss.o));
    }
    assert_eq!(ground, replay, "the restored block did not retrace itself");
    println!(
        "saved {} scalar bits plus the 64-word buffer, traced {TRACE} clocks, restored and \
         retraced them exactly",
        snapshot.scalar.width()
    );
}
