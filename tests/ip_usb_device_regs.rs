//! `usb_device_regs`, a full-speed USB device controller whose registers a
//! processor drives, against a model of a ULPI transceiver, a host on the
//! far side of it, and a processor's bus on the near side.
//!
//! **This block has not run on a part.** Everything below is a simulation
//! of the HDL against models written here and in `tests/ulpi_device_phy`,
//! from the same documents the HDL was written from: the *Universal Serial
//! Bus Specification, Revision 2.0* (chapter 8 above all) and the *UTMI+
//! Low Pin Interface Specification, Revision 1.1*. A misreading the two
//! share passes here. What the transceiver model is and is not is in that
//! module's header; the short version is that it is at the ULPI bus, at a
//! full-speed pair's pace, and holds the Link to ULPI's answer window on
//! every packet the device sends.
//!
//! # The bench
//!
//! Two clocks that share nothing: the transceiver's, 1000 ticks a period,
//! and the processor's, a period given by each test — 274, 634, 998, 1000
//! at another phase, 2426 and 5782 ticks in the test of the crossing, so
//! faster and slower and nearly equal. Every input is presented ten ticks
//! before the edge that samples it. The bus master holds a request until
//! the edge that sees `ready`, as the port's contract says, and the bench
//! fails the test on a `ready` that nothing asked for.
//!
//! The device's software is one of two things. Where a test is about one
//! rule of the bus it writes the registers itself, in order, between the
//! host's transactions. Where it is about a transfer — an enumeration, a
//! data stage, bulk traffic — the software is [`Firmware`], an interrupt
//! handler in Rust that the bench calls whenever an interrupt line is high
//! and that does what `examples/rv64_soc/sw/usbdev_stack.h` does in C:
//! `tests/rv64_soc_usb.rs` runs that one on a processor.
//!
//! # The tests
//!
//! | Test | What it asserts | What it would not catch |
//! |------|-----------------|--------------------------|
//! | `the_packet_arithmetic_matches_the_specification` | the model's CRCs against the values USB 2.0 fixes | anything about the HDL |
//! | `the_registers_are_what_the_table_says` | ID, the reset values, RUN writing 49h and then 45h to Function Control, STAT's fields, the free registers reading zero | a register nobody listed |
//! | `control_transfers_enumerate_a_device` | the standard sequence at address 0 and then at 5: an 18-byte read, a 75-byte read in two packets, a read cut short by `wLength`, one that ends on a full packet and needs a zero-length one, SET_ADDRESS taking effect after its status stage, SET_CONFIGURATION, a 100-byte OUT data stage read back, an unknown request stalled and the stall ended by the next SETUP | a host that orders things differently; timing between stages beyond the answer window |
//! | `a_token_that_does_not_check_is_not_answered` | a bad CRC5 on IN, OUT and SETUP, another address, an endpoint that is not there: no answer, no event, nothing disarmed; the good token after each is answered | every bit pattern of a broken token |
//! | `a_data_packet_that_does_not_check_is_not_answered` | a bad CRC16 on OUT and on SETUP, a 7-byte and a 9-byte SETUP, 65 bytes, RxError: no handshake, nothing stored, no toggle moved, and the same packet sent again is taken | a CRC error that cancels |
//! | `a_repeated_toggle_is_acknowledged_and_dropped` | OUT with the last PID again: ACK, no event, the buffer untouched, armed or not; IN not acknowledged is sent again with the same PID and bytes | |
//! | `a_wrong_toggle_taken_as_data_is_caught` | the test above fails on a controller that stores a repeated packet | |
//! | `short_and_empty_packets_keep_their_length` | 0, 1, 2, 7, 8, 9, 63 and 64 bytes each way on the bulk pair, read and written a byte, a halfword, a word and a doubleword at a time | lengths in between |
//! | `stalls_are_answered_and_setup_ends_endpoint_zeros` | STALL from each of the four endpoints, ended by the register on the bulk pair and by a SETUP on endpoint 0 and not the other way round; the interrupt endpoint NAKs; an armed buffer disarmed is NAK again | |
//! | `bulk_data_waits_for_the_software_with_nak` | 300 bytes out and back through a firmware that echoes: NAKs counted in both directions, every byte back in order | a firmware that is never late |
//! | `full_packets_back_to_back` | ten 64-byte packets out and ten in with nothing between them but the firmware's own time | |
//! | `an_answer_that_would_be_late_is_not_sent` | the pair reported back at J thirty clocks late: the answer is timed from that report; eighty clocks late: no transmit command at all, and the packet still armed with its toggle | a transceiver that reports J and is wrong |
//! | `a_bus_reset_in_the_middle_of_a_transfer` | a reset between two packets of a data stage: address 0, DATA0, everything disarmed and unstalled, the event, RESET in STAT while it lasts; the device answers at address 0 afterwards | a reset inside a packet |
//! | `suspend_after_idle_and_resume` | frames keep it awake; silence for SUSPEND_CYCLES suspends; K resumes; both events and STAT; a frame number in STAT | the real 3 ms (the parameter is 3000 clocks here; `the_default_suspend_is_three_milliseconds` is the arithmetic) |
//! | `registers_answer_during_traffic` | 64-byte packets in both directions while ID, CTRL, STAT, SETUP and IPEND are read and IENABLE is written and read back, some four thousand accesses: every value right, every packet whole, the transceiver's rules kept | |
//! | `both_interrupts_and_their_enables` | each of the nine bits raises its own line only when enabled, write-1 clears only what was written, HEARD raises nothing, and an interrupt is down by the `ready` of the write that cleared it; with the crossing and with `CDC = 0` | |
//! | `a_setup_locks_endpoint_zero_until_it_is_acknowledged` | an arm written after a SETUP the software has not seen is refused, and taken once IPEND.SETUP is cleared | |
//! | `an_unlocked_endpoint_zero_is_caught` | the test above fails without the lock: the host is sent the old request's data | |
//! | `the_crossing_at_unrelated_clock_ratios` | packets through both bulk buffers and four hundred register values, at six bus clocks and with `CDC = 0` | metastability: a simulation has none |
//! | `a_crossing_that_answers_early_is_caught` | the same fails on a crossing whose answer does not wait for the register | |
//! | `a_dead_transceiver_clock_does_not_hang_the_bus` | with `clk60` stopped an access ends in BUS_TIMEOUT clocks reading zero, the next ones at once, and after the clock returns the registers answer again | |
//! | `hold_releases_the_bus_and_writes_nothing` | held from reset: no register written, the reset pin never low, every output released, the registers answering; released: the start-up; held again in the middle of traffic: released within three clocks and nothing more written | two cores actually sharing a transceiver |
//! | `the_crossings_are_the_ones_the_readme_lists` | the crossing analysis finds exactly the synchronisers and the held words `README.md` lists | whether a held word is safe: the analysis cannot see the enable |
//!
//! ```console
//! cargo test --test ip_usb_device_regs
//! ```

#![cfg(all(feature = "verilog", feature = "sim"))]
#![allow(
    clippy::cast_possible_truncation,
    reason = "models of hardware fields: every narrowing cast here is the field width the hardware has"
)]

use std::cell::RefCell;
use std::rc::Rc;

use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{NetHandle, SimOptions, Simulator};

#[path = "ulpi_device_phy/mod.rs"]
mod model;
use model::{
    Answer, Failure, Host, LinkOut, PID_ACK, PID_DATA0, PID_DATA1, PID_IN, PID_NAK, PID_OUT,
    PID_SETUP, PID_STALL, Phy, REG_FUNC_CTRL, REG_OTG_CTRL, Wire,
};

// ---------------------------------------------------------------------------
// The design
// ---------------------------------------------------------------------------

const SOURCES: &[&str] = &[
    "ip/util/cdc_sync/rtl/cdc_sync.v",
    "ip/usb/usb_device_fs/rtl/usb_ctrl_ep.v",
    "ip/usb/usb_device_ulpi/rtl/usb_ulpi_link.v",
    "ip/usb/usb_device_regs/rtl/usb_device_regs_xing.v",
    "ip/usb/usb_device_regs/rtl/usb_device_regs_core.v",
    "ip/usb/usb_device_regs/rtl/usb_device_regs.v",
];

/// The waits in tens and thousands of clocks where a board has thousands
/// and hundreds of thousands. Every ordering is kept, because each is a
/// state; no duration is checked except the answer window, which is not
/// shortened.
const FAST: &[(&str, &str)] = &[
    ("RESET_CYCLES", "20"),
    ("SE0_CYCLES", "30"),
    ("LINE_TRIES", "400"),
    ("SUSPEND_CYCLES", "3000"),
    ("BUS_TIMEOUT", "200"),
];

fn design_with(extra: &[(&str, &str)], faults: &[(&str, &str)]) -> Design {
    // An override given twice is refused, so a test's own value takes
    // the place of the fast one.
    let mut params: Vec<(&str, &str)> = FAST
        .iter()
        .filter(|(name, _)| !extra.iter().any(|(n, _)| n == name))
        .copied()
        .collect();
    params.extend_from_slice(extra);
    model::elaborate_top(SOURCES, "usb_device_regs", &params, faults)
}

fn design() -> Design {
    design_with(&[], &[])
}

// ---------------------------------------------------------------------------
// The registers, as `ip/usb/usb_device_regs/README.md` has them
// ---------------------------------------------------------------------------

const ID: u64 = 0x00;
const CTRL: u64 = 0x08;
const STAT: u64 = 0x10;
const IPEND: u64 = 0x18;
const IENABLE: u64 = 0x20;
const SETUP: u64 = 0x28;
const EP0_OUT: u64 = 0x30;
const EP0_IN: u64 = 0x40;
const BULK_OUT: u64 = 0x50;
const BULK_IN: u64 = 0x60;
/// A buffer's bytes are the register after its control register.
const DATA: u64 = 0x08;

const ID_VALUE: u64 = 0x0001_0211_5553_4244;

const CTRL_RUN: u64 = 1 << 0;
const CTRL_CLR_OUT: u64 = 1 << 16;
const CTRL_CLR_IN: u64 = 1 << 17;

const STAT_READY: u64 = 1 << 0;
const STAT_RESET: u64 = 1 << 1;
const STAT_SUSPENDED: u64 = 1 << 2;
const STAT_HELD: u64 = 1 << 3;

const I_SETUP: u64 = 1 << 0;
const I_EP0_OUT: u64 = 1 << 1;
const I_EP0_IN: u64 = 1 << 2;
const I_BULK_OUT: u64 = 1 << 3;
const I_BULK_IN: u64 = 1 << 4;
const I_RESET: u64 = 1 << 8;
const I_SUSPEND: u64 = 1 << 9;
const I_RESUME: u64 = 1 << 10;
const I_STAT: u64 = 1 << 11;
const I_HEARD: u64 = 1 << 16;
const I_DATA: u64 = 0x1F;
const I_STATE: u64 = 0xF00;

const B_ARM: u64 = 1 << 8;
const B_STALL: u64 = 1 << 9;
const B_FULL: u64 = 1 << 10;
const B_DISARM: u64 = 1 << 12;
const B_UNSTALL: u64 = 1 << 13;

/// The endpoint numbers at the block's defaults.
const EP_BULK: u8 = 1;
const EP_INT: u8 = 2;

// ---------------------------------------------------------------------------
// The bench
// ---------------------------------------------------------------------------

/// How long before an edge an input is presented, in ticks.
const LEAD: u64 = 10;
/// The transceiver's clock: half a period.
const HALF60: u64 = 500;

struct Clock {
    net: NetHandle,
    half: u64,
    next: u64,
    level: bool,
    stopped: bool,
}

impl Clock {
    fn rises_at(&self, time: u64) -> bool {
        !self.stopped && self.next == time && !self.level
    }
}

/// One access on the processor's bus.
#[derive(Clone, Copy)]
struct Access {
    we: bool,
    addr: u64,
    wdata: u64,
    be: u64,
    presented: bool,
}

fn bit(value: bool) -> Logic {
    Logic::from_bool(value)
}

type Isr<'d> = Box<dyn FnMut(&mut Rig<'d>) + 'd>;

struct Rig<'d> {
    sim: Simulator<'d>,
    c60: Clock,
    bus: Clock,
    dir: NetHandle,
    nxt: NetHandle,
    data_in: NetHandle,
    data_out: NetHandle,
    data_oe: NetHandle,
    stp: NetHandle,
    rst_out: NetHandle,
    hold: NetHandle,
    active: NetHandle,

    req: NetHandle,
    we: NetHandle,
    addr: NetHandle,
    wdata: NetHandle,
    be: NetHandle,
    rdata: NetHandle,
    ready: NetHandle,
    irq_data: NetHandle,
    irq_state: NetHandle,

    phy: Phy,
    access: Option<Access>,
    result: Option<u64>,
    /// The processor's clock edges so far, and those the last access
    /// took: from the edge that first saw the request to the one that was
    /// the transfer, both counted.
    bus_edges: u64,
    access_clocks: u64,
    /// Clocks of the transceiver's an interrupt line must have been up
    /// before the handler runs, and since when one has been: the host
    /// goes on during them, as it would while a processor gets there.
    latency: u64,
    irq_since: Option<u64>,
    /// The interrupt lines as the last bus edge saw them.
    data_irq: bool,
    state_irq: bool,
    /// The interrupt lines at the edge that saw the last `ready`.
    irq_at_ready: (bool, bool),
    /// Every clock of the transceiver's the outputs were not released
    /// while `active` was low.
    unreleased: u64,
    isr: Option<Isr<'d>>,
    problems: Vec<String>,
}

impl<'d> Rig<'d> {
    /// The block out of reset, with the processor's clock at `bus_half`
    /// ticks a half period and `phase` ticks after the transceiver's.
    /// `hold` is as given from the start.
    fn start(design: &'d Design, bus_half: u64, phase: u64, joined: bool, hold: bool) -> Rig<'d> {
        let sim = Simulator::new(design, SimOptions::default()).unwrap_or_else(|d| {
            panic!(
                "usb_device_regs cannot be simulated: {} problem(s)",
                d.len()
            )
        });
        let pin = |name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path)
                .unwrap_or_else(|| panic!("no net `{path}` in the simulation"))
        };
        let rst_n = pin("rst_n");
        let mut rig = Rig {
            c60: Clock {
                net: pin("clk60"),
                half: HALF60,
                next: HALF60,
                level: false,
                stopped: false,
            },
            bus: Clock {
                net: pin("clk"),
                half: if joined { HALF60 } else { bus_half },
                next: if joined { HALF60 } else { bus_half + phase },
                level: false,
                stopped: false,
            },
            dir: pin("ulpi_dir"),
            nxt: pin("ulpi_nxt"),
            data_in: pin("ulpi_data_i"),
            data_out: pin("ulpi_data_o"),
            data_oe: pin("ulpi_data_oe"),
            stp: pin("ulpi_stp"),
            rst_out: pin("ulpi_rst_n"),
            hold: pin("hold"),
            active: pin("active"),
            req: pin("req"),
            we: pin("we"),
            addr: pin("addr"),
            wdata: pin("wdata"),
            be: pin("be"),
            rdata: pin("rdata"),
            ready: pin("ready"),
            irq_data: pin("irq_data"),
            irq_state: pin("irq_state"),
            phy: Phy::new(),
            access: None,
            result: None,
            bus_edges: 0,
            access_clocks: 0,
            latency: 0,
            irq_since: None,
            data_irq: false,
            state_irq: false,
            irq_at_ready: (false, false),
            unreleased: 0,
            isr: None,
            problems: Vec::new(),
            sim,
        };
        rig.sim.set(rig.c60.net, bit(false));
        rig.sim.set(rig.bus.net, bit(false));
        rig.sim.set(rig.dir, bit(false));
        rig.sim.set(rig.nxt, bit(false));
        rig.sim.set(rig.data_in, Logic::from_u64(0, 8));
        rig.sim.set(rig.hold, bit(hold));
        rig.sim.set(rig.req, bit(false));
        rig.sim.set(rig.we, bit(false));
        rig.sim.set(rig.addr, Logic::from_u64(0, 8));
        rig.sim.set(rig.wdata, Logic::from_u64(0, 64));
        rig.sim.set(rig.be, Logic::from_u64(0, 8));
        rig.sim.set(rst_n, bit(false));
        for _ in 0..12 {
            rig.tick();
        }
        rig.sim.set(rst_n, bit(true));
        rig
    }

    /// The block out of reset with a bus clock a little faster than the
    /// transceiver's and sharing nothing with it.
    fn new(design: &'d Design) -> Rig<'d> {
        Rig::start(design, 317, 77, false, false)
    }

    fn get(&self, net: NetHandle) -> u64 {
        self.sim
            .get(net)
            .to_u64()
            .unwrap_or_else(|| panic!("`{}` holds x or z", self.sim.net_name(net)))
    }

    fn value(&self, name: &str) -> u64 {
        let path = format!("{}.{name}", self.sim.top_name());
        let net = self
            .sim
            .net(&path)
            .unwrap_or_else(|| panic!("no net `{path}` in the simulation"));
        self.get(net)
    }

    /// To the next edge of either clock, and through it.
    fn tick(&mut self) {
        let t60 = if self.c60.stopped {
            u64::MAX
        } else {
            self.c60.next
        };
        let t = t60.min(self.bus.next);
        let rise60 = self.c60.rises_at(t);
        let rise_bus = self.bus.rises_at(t);

        self.sim.run_until(t - LEAD);
        if rise60 {
            self.sim.set(self.dir, bit(self.phy.dir));
            self.sim.set(self.nxt, bit(self.phy.nxt));
            self.sim
                .set(self.data_in, Logic::from_u64(u64::from(self.phy.data), 8));
        }
        let mut transferred = false;
        if rise_bus {
            self.bus_edges += 1;
            self.access_clocks += 1;
            let ready = self.get(self.ready) != 0;
            self.data_irq = self.get(self.irq_data) != 0;
            self.state_irq = self.get(self.irq_state) != 0;
            match &mut self.access {
                Some(access) if access.presented => {
                    if ready {
                        // This edge is the transfer.
                        self.access_clocks += 1;
                        self.result = Some(self.get(self.rdata));
                        self.irq_at_ready = (self.data_irq, self.state_irq);
                        self.access = None;
                        transferred = true;
                    }
                }
                Some(access) => {
                    if ready {
                        self.problems.push(format!(
                            "ready at bus edge {} with no request",
                            self.bus_edges
                        ));
                    }
                    access.presented = true;
                    let a = *access;
                    self.access_clocks = 0;
                    self.sim.set(self.req, bit(true));
                    self.sim.set(self.we, bit(a.we));
                    self.sim.set(self.addr, Logic::from_u64(a.addr, 8));
                    self.sim.set(self.wdata, Logic::from_u64(a.wdata, 64));
                    self.sim.set(self.be, Logic::from_u64(a.be, 8));
                }
                None => {
                    if ready {
                        self.problems.push(format!(
                            "ready at bus edge {} with no request",
                            self.bus_edges
                        ));
                    }
                }
            }
        }
        self.sim.run_until(t - LEAD / 2);
        let link = LinkOut {
            data: (self.get(self.data_out) & 0xFF) as u8,
            oe: self.get(self.data_oe) != 0,
            stp: self.get(self.stp) != 0,
            rst_n: self.get(self.rst_out) != 0,
        };
        if rise60 {
            // Off the bus, the Link's pins are not the transceiver's to
            // judge: they are to be released, all four.
            let off = self.get(self.active) == 0;
            self.phy.released = off;
            if off && (link.oe || link.stp || link.data != 0 || !link.rst_n) {
                self.unreleased += 1;
            }
        }
        self.sim.run_until(t);
        for clock in [&mut self.c60, &mut self.bus] {
            if !clock.stopped && clock.next == t {
                clock.level = !clock.level;
                self.sim.set(clock.net, bit(clock.level));
                clock.next += clock.half;
            }
        }
        if rise60 {
            self.phy.step(&link);
        }
        if transferred {
            // The master's own flip-flops: the request falls after the
            // edge that was the transfer.
            self.sim.run_until(t + LEAD);
            self.sim.set(self.req, bit(false));
        }
    }

    /// One access, to its end.
    fn do_access(&mut self, we: bool, addr: u64, wdata: u64, be: u64) -> u64 {
        assert!(self.access.is_none(), "an access inside an access");
        self.access = Some(Access {
            we,
            addr,
            wdata,
            be,
            presented: false,
        });
        self.result = None;
        for _ in 0..100_000 {
            self.tick();
            if let Some(value) = self.result.take() {
                return value;
            }
        }
        panic!("the access to {addr:#x} was never answered");
    }

    fn read(&mut self, addr: u64) -> u64 {
        self.do_access(false, addr, 0, 0xFF)
    }

    fn write(&mut self, addr: u64, value: u64) {
        self.do_access(true, addr, value, 0xFF);
    }

    /// A load of 1, 2, 4 or 8 bytes at a doubleword's start.
    fn read_bytes(&mut self, addr: u64, bytes: usize) -> u64 {
        let be = (1u64 << bytes) - 1;
        self.do_access(false, addr, 0, be)
    }

    fn write_bytes(&mut self, addr: u64, value: u64, bytes: usize) {
        let be = (1u64 << bytes) - 1;
        self.do_access(true, addr, value, be);
    }

    fn run(&mut self, cycles: u64) {
        for _ in 0..cycles {
            self.cycle();
        }
    }

    fn until(&mut self, limit: u64, done: impl Fn(&mut Rig<'d>) -> bool) -> bool {
        for _ in 0..limit {
            if done(self) {
                return true;
            }
            self.cycle();
        }
        done(self)
    }

    /// RUN, and the wait for the transceiver and the pair.
    fn attach(&mut self) {
        self.write(CTRL, CTRL_RUN);
        assert!(
            self.until(20_000, |r| r.value("u_core.line_idle") != 0),
            "the pair never came up; the transceiver was written {:02x?}",
            self.phy.writes
        );
    }

    /// A buffer's bytes written a doubleword at a time, and armed.
    fn arm_in(&mut self, ctl: u64, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.write(ctl + DATA, u64::from_le_bytes(word));
        }
        self.write(ctl, B_ARM | bytes.len() as u64);
    }

    /// The packet in an OUT buffer, or `None` if it holds none.
    fn take_out(&mut self, ctl: u64) -> Option<Vec<u8>> {
        let status = self.read(ctl);
        if status & B_FULL == 0 {
            return None;
        }
        let len = (status & 0x7F) as usize;
        let mut bytes = Vec::new();
        while bytes.len() < len {
            bytes.extend_from_slice(&self.read(ctl + DATA).to_le_bytes());
        }
        bytes.truncate(len);
        Some(bytes)
    }

    fn assert_clean(&self) {
        let mut all = self.phy.problems.clone();
        all.extend(self.problems.iter().cloned());
        assert!(
            all.is_empty(),
            "the bus was misused:\n  {}",
            all.join("\n  ")
        );
    }
}

impl Wire for Rig<'_> {
    /// One clock of the transceiver's, and then the software's interrupt
    /// handler if a line is up and it is not already running.
    fn cycle(&mut self) {
        let before = self.phy.now;
        if self.c60.stopped {
            self.tick();
        } else {
            while self.phy.now == before {
                self.tick();
            }
        }
        if !(self.data_irq || self.state_irq) || self.isr.is_none() {
            self.irq_since = None;
            return;
        }
        let since = *self.irq_since.get_or_insert(self.phy.now);
        if self.phy.now - since >= self.latency
            && self.access.is_none()
            && let Some(mut isr) = self.isr.take()
        {
            isr(self);
            self.isr = Some(isr);
            self.irq_since = None;
        }
    }

    fn phy(&mut self) -> &mut Phy {
        &mut self.phy
    }
}

#[test]
fn the_packet_arithmetic_matches_the_specification() {
    model::packet_arithmetic();
}

/// Every register at reset and after RUN, against `README.md`'s table.
#[test]
fn the_registers_are_what_the_table_says() {
    let design = design();
    let mut rig = Rig::new(&design);
    assert_eq!(rig.read(ID), ID_VALUE);
    assert_eq!(rig.read(CTRL), 0);
    assert_eq!(rig.read(IENABLE), 0);
    for addr in [SETUP, EP0_OUT, EP0_IN, BULK_OUT, BULK_IN] {
        assert_eq!(rig.read(addr), 0, "register {addr:#x} at reset");
    }

    // The transceiver is configured without the pull-up.
    assert!(rig.until(5000, |r| r.read(STAT) & STAT_READY != 0));
    assert_eq!(
        rig.phy.writes,
        vec![
            (REG_FUNC_CTRL, 0x69),
            (REG_OTG_CTRL, 0x00),
            (REG_FUNC_CTRL, 0x49)
        ]
    );
    // PHY ready, VBUS valid, the pair at SE0, nothing else.
    assert_eq!(rig.read(STAT) & 0xFF, STAT_READY | 0b11 << 4);

    rig.attach();
    assert_eq!(rig.phy.writes.last(), Some(&(REG_FUNC_CTRL, 0x45)));
    assert_eq!(rig.read(STAT) & 0xFF, STAT_READY | 0b11 << 4 | 0b01 << 6);
    assert_eq!(rig.read(CTRL), CTRL_RUN);

    // The address is a field of CTRL and reads back; a bus with no reset
    // on it leaves it alone.
    rig.write(CTRL, CTRL_RUN | 0x55 << 8);
    assert_eq!(rig.read(CTRL), CTRL_RUN | 0x55 << 8);

    // IENABLE holds its nine bits and no others.
    rig.write(IENABLE, u64::MAX);
    assert_eq!(rig.read(IENABLE), I_DATA | I_STATE);
    rig.write(IENABLE, 0);

    // The free registers read zero and take nothing.
    for index in 14..32u64 {
        rig.write(index * 8, u64::MAX);
        assert_eq!(rig.read(index * 8), 0, "free register {index}");
    }
    assert_eq!(rig.read(ID), ID_VALUE);

    // RUN low takes the pull-up off again, and with it the address.
    rig.write(CTRL, 0x55 << 8);
    assert!(rig.until(2000, |r| !r.phy.pulled_up()));
    assert_eq!(rig.phy.writes.last(), Some(&(REG_FUNC_CTRL, 0x49)));
    rig.run(50);
    assert_eq!(rig.read(CTRL), 0);
    assert_eq!(rig.phy.pin_resets, 1, "the reset pin is used once");
    rig.assert_clean();
}

// ---------------------------------------------------------------------------
// The software: an interrupt handler in Rust
// ---------------------------------------------------------------------------

/// What the device's software knows and has seen.
#[derive(Default)]
struct Firmware {
    device: Vec<u8>,
    config: Vec<u8>,
    /// A control IN in progress: what is still to send, and whether a
    /// zero-length packet must follow a last full one.
    tx: Vec<u8>,
    tx_zlp: bool,
    /// A control OUT in progress: what has come, and how much is to.
    rx: Vec<u8>,
    rx_want: usize,
    /// The address SET_ADDRESS gave, until its status stage is over.
    new_addr: Option<u8>,
    addr: u8,
    configured: u8,
    /// The last vendor OUT request's data, which the vendor IN returns.
    stored: Vec<u8>,
    /// Bulk: echo each packet back, or take them all into `sink`.
    echo: bool,
    sink: Vec<u8>,
    /// Bulk: bytes to send, a packet at a time, as the host takes them.
    source: Vec<u8>,
    /// What happened, for the tests to read.
    setups: Vec<[u8; 8]>,
    resets: u32,
    suspends: u32,
    resumes: u32,
    stalled: u32,
    /// Interrupts taken.
    calls: u64,
}

/// A device descriptor (USB 2.0 Table 9-8) for a vendor-class device of
/// one configuration, with pid.codes' test pair as its IDs.
fn device_descriptor() -> Vec<u8> {
    vec![
        18, 1, 0x00, 0x02, 0xFF, 0x00, 0x00, 64, 0x09, 0x12, 0x01, 0x00, 0x00, 0x01, 0, 0, 0, 1,
    ]
}

/// A configuration of `total` bytes: the nine of the configuration, an
/// interface and its two bulk endpoints, and vendor-specific descriptors
/// to make up the length, so a read of it can be any number of packets.
fn config_descriptor(total: usize) -> Vec<u8> {
    let mut d = vec![9, 2, total as u8, (total >> 8) as u8, 1, 1, 0, 0x80, 50];
    d.extend_from_slice(&[9, 4, 0, 0, 2, 0xFF, 0, 0, 0]);
    d.extend_from_slice(&[7, 5, 0x01, 2, 64, 0, 0]);
    d.extend_from_slice(&[7, 5, 0x81, 2, 64, 0, 0]);
    while d.len() < total {
        let n = (total - d.len()).clamp(2, 40);
        d.push(n as u8);
        d.push(0xFF);
        for i in 2..n {
            d.push(i as u8 ^ 0xA5);
        }
    }
    assert_eq!(d.len(), total);
    d
}

impl Firmware {
    fn new() -> Firmware {
        Firmware {
            device: device_descriptor(),
            config: config_descriptor(75),
            ..Firmware::default()
        }
    }

    /// The next packet of a control IN, armed; with the OUT buffer armed
    /// beside it, for the status stage or for a host that stops early.
    fn send_next(&mut self, rig: &mut Rig<'_>) {
        let n = self.tx.len().min(64);
        let chunk: Vec<u8> = self.tx.drain(..n).collect();
        if n < 64 {
            self.tx_zlp = false;
        }
        rig.arm_in(EP0_IN, &chunk);
        rig.write(EP0_OUT, B_ARM);
    }

    fn stall(&mut self, rig: &mut Rig<'_>) {
        self.stalled += 1;
        rig.write(EP0_IN, B_STALL);
        rig.write(EP0_OUT, B_STALL);
    }

    fn on_setup(&mut self, rig: &mut Rig<'_>) {
        // Acknowledged first, so that an arm below is refused if another
        // SETUP arrives in the meantime.
        rig.write(IPEND, I_SETUP);
        let s = rig.read(SETUP).to_le_bytes();
        self.setups.push(s);
        self.tx.clear();
        self.tx_zlp = false;
        self.rx.clear();
        self.rx_want = 0;
        self.new_addr = None;
        let length = usize::from(u16::from_le_bytes([s[6], s[7]]));
        match (s[0], s[1]) {
            (0x80, 0x06) => {
                let whole = match s[3] {
                    1 => self.device.clone(),
                    2 => self.config.clone(),
                    _ => return self.stall(rig),
                };
                let n = whole.len().min(length);
                self.tx = whole[..n].to_vec();
                // A last full packet is followed by an empty one only if
                // the host asked for more than there is (§8.5.3.2).
                self.tx_zlp = n < length && n % 64 == 0;
                self.send_next(rig);
            }
            (0x00, 0x05) => {
                self.new_addr = Some(s[2] & 0x7F);
                rig.arm_in(EP0_IN, &[]);
            }
            (0x00, 0x09) => {
                self.configured = s[2];
                rig.write(
                    CTRL,
                    CTRL_RUN | u64::from(self.addr) << 8 | CTRL_CLR_OUT | CTRL_CLR_IN,
                );
                rig.write(BULK_OUT, B_ARM);
                self.feed(rig);
                rig.arm_in(EP0_IN, &[]);
            }
            (0x40, _) => {
                self.rx_want = length;
                if length == 0 {
                    self.stored.clear();
                    rig.arm_in(EP0_IN, &[]);
                } else {
                    rig.write(EP0_OUT, B_ARM);
                }
            }
            (0xC0, _) => {
                let n = self.stored.len().min(length);
                self.tx = self.stored[..n].to_vec();
                self.tx_zlp = n < length && n % 64 == 0;
                self.send_next(rig);
            }
            _ => self.stall(rig),
        }
    }

    /// The next packet of `source` into the bulk IN buffer, if it is free.
    fn feed(&mut self, rig: &mut Rig<'_>) {
        if !self.source.is_empty() && rig.read(BULK_IN) & B_ARM == 0 {
            let n = self.source.len().min(64);
            let chunk: Vec<u8> = self.source.drain(..n).collect();
            rig.arm_in(BULK_IN, &chunk);
        }
    }

    fn service(&mut self, rig: &mut Rig<'_>) {
        self.calls += 1;
        let pending = rig.read(IPEND);
        if pending & I_RESET != 0 {
            rig.write(IPEND, I_RESET);
            self.resets += 1;
            self.addr = 0;
            self.configured = 0;
            self.new_addr = None;
            self.tx.clear();
            self.rx.clear();
        }
        if pending & I_SUSPEND != 0 {
            rig.write(IPEND, I_SUSPEND);
            self.suspends += 1;
        }
        if pending & I_RESUME != 0 {
            rig.write(IPEND, I_RESUME);
            self.resumes += 1;
        }
        if pending & I_STAT != 0 {
            rig.write(IPEND, I_STAT);
        }
        if pending & I_EP0_IN != 0 {
            rig.write(IPEND, I_EP0_IN);
            if let Some(addr) = self.new_addr.take() {
                // The status stage of SET_ADDRESS is over: now, and not
                // before, the device has its address (§9.4.6).
                self.addr = addr;
                rig.write(CTRL, CTRL_RUN | u64::from(addr) << 8);
            } else if !self.tx.is_empty() || self.tx_zlp {
                self.send_next(rig);
            }
        }
        if pending & I_EP0_OUT != 0 {
            rig.write(IPEND, I_EP0_OUT);
            let packet = rig
                .take_out(EP0_OUT)
                .expect("the event says a packet waits");
            if self.rx_want != 0 {
                self.rx.extend_from_slice(&packet);
                if self.rx.len() >= self.rx_want {
                    self.stored = std::mem::take(&mut self.rx);
                    self.rx_want = 0;
                    rig.arm_in(EP0_IN, &[]);
                } else {
                    rig.write(EP0_OUT, B_ARM);
                }
            }
            // Otherwise it was the status stage of a read, and it is over.
        }
        if pending & I_SETUP != 0 {
            self.on_setup(rig);
        }
        if pending & I_BULK_OUT != 0 {
            rig.write(IPEND, I_BULK_OUT);
            let packet = rig
                .take_out(BULK_OUT)
                .expect("the event says a packet waits");
            if self.echo {
                // Back it goes, and the OUT buffer is armed again only
                // when the host has taken it.
                rig.arm_in(BULK_IN, &packet);
            } else {
                self.sink.extend_from_slice(&packet);
                rig.write(BULK_OUT, B_ARM);
            }
        }
        if pending & I_BULK_IN != 0 {
            rig.write(IPEND, I_BULK_IN);
            if self.echo {
                rig.write(BULK_OUT, B_ARM);
            } else {
                self.feed(rig);
            }
        }
    }
}

/// The block attached, every interrupt enabled, and `Firmware` as the
/// handler, called `latency` clocks after an interrupt.
fn with_firmware<'d>(rig: &mut Rig<'d>, latency: u64) -> Rc<RefCell<Firmware>> {
    rig.latency = latency;
    let fw = Rc::new(RefCell::new(Firmware::new()));
    let handler = Rc::clone(&fw);
    rig.attach();
    rig.write(IPEND, I_DATA | I_STATE | I_HEARD);
    rig.write(IENABLE, I_DATA | I_STATE);
    rig.isr = Some(Box::new(move |rig| handler.borrow_mut().service(rig)));
    fw
}

/// Bytes that are not a pattern a shifted or repeated buffer reproduces.
fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(37).wrapping_add(seed) ^ (i >> 3) as u8)
        .collect()
}

// ---------------------------------------------------------------------------
// Transfers
// ---------------------------------------------------------------------------

#[test]
fn control_transfers_enumerate_a_device() {
    let design = design();
    let mut rig = Rig::new(&design);
    // An interrupt latency of two transactions' time: the host finds the
    // software not there yet, over and over.
    let fw = with_firmware(&mut rig, 700);
    let mut host = Host::new();
    host.bus_reset(&mut rig, 400);

    // The first read a host makes: the device descriptor, at address 0.
    let device = host
        .control_in(&mut rig, &model::get_descriptor(1, 0, 64))
        .expect("the device descriptor");
    assert_eq!(device, device_descriptor());

    // SET_ADDRESS: the status stage is still at address 0, the next
    // transfer at 5, and address 0 is then nobody.
    host.control_out(&mut rig, &model::set_address(5), &[])
        .expect("SET_ADDRESS");
    // The software writes the address when it has seen the status stage
    // end, an interrupt latency later; a host gives a device 2 ms for it
    // (USB 2.0 §9.2.6.3), 120 000 clocks.
    rig.run(1500);
    assert_eq!(rig.read(CTRL) >> 8 & 0x7F, 5);
    assert_eq!(
        model::setup(&mut rig, 0, &model::get_descriptor(1, 0, 18)),
        None,
        "address 0 still answers"
    );
    host.addr = 5;
    assert_eq!(
        host.control_in(&mut rig, &model::get_descriptor(1, 0, 18)),
        Ok(device_descriptor())
    );

    // Nine bytes of the configuration, then all 75: two packets.
    let config = config_descriptor(75);
    assert_eq!(
        host.control_in(&mut rig, &model::get_descriptor(2, 0, 9)),
        Ok(config[..9].to_vec())
    );
    assert_eq!(
        host.control_in(&mut rig, &model::get_descriptor(2, 0, 255)),
        Ok(config.clone())
    );

    // A descriptor that is a whole number of packets, asked for with room
    // to spare: the device ends it with an empty packet. Asked for at its
    // exact length, it does not.
    fw.borrow_mut().config = config_descriptor(128);
    let whole = config_descriptor(128);
    assert_eq!(
        host.control_in(&mut rig, &model::get_descriptor(2, 0, 255)),
        Ok(whole.clone())
    );
    assert_eq!(
        host.control_in(&mut rig, &model::get_descriptor(2, 0, 128)),
        Ok(whole)
    );

    host.control_out(&mut rig, &model::set_configuration(1), &[])
        .expect("SET_CONFIGURATION");
    assert_eq!(fw.borrow().configured, 1);

    // A data stage OUT of two packets, and the same bytes read back.
    let payload = pattern(100, 0x3C);
    host.control_out(&mut rig, &[0x40, 0x01, 0, 0, 0, 0, 100, 0], &payload)
        .expect("a vendor request with 100 bytes");
    assert_eq!(
        host.control_in(&mut rig, &[0xC0, 0x02, 0, 0, 0, 0, 100, 0]),
        Ok(payload)
    );

    // A request nobody knows is stalled, in the data stage of a read and
    // in the status stage of a write; the next SETUP is taken all the same.
    assert_eq!(
        host.control_in(&mut rig, &[0x80, 0x06, 0, 9, 0, 0, 8, 0]),
        Err(Failure::Stall)
    );
    assert_eq!(
        host.control_out(&mut rig, &[0x21, 0x77, 0, 0, 0, 0, 0, 0], &[]),
        Err(Failure::Stall)
    );
    assert_eq!(
        host.control_in(&mut rig, &model::get_descriptor(1, 0, 18)),
        Ok(device_descriptor())
    );

    let fw = fw.borrow();
    assert_eq!(fw.resets, 1);
    assert_eq!(fw.stalled, 2);
    assert_eq!(fw.addr, 5);
    // The software was slower than the host somewhere: that is the NAK
    // path, and a run in which it never happened proved less.
    assert!(host.naks > 0, "the host never had to ask twice");
    assert!(
        rig.phy.answer_delays.iter().all(|d| (7..=18).contains(d)),
        "{:?}",
        rig.phy.answer_delays
    );
    println!(
        "{} answers, {} to {} clocks after the packet; {} NAKs; {} interrupts",
        rig.phy.answer_delays.len(),
        rig.phy.answer_delays.iter().min().expect("answers"),
        rig.phy.answer_delays.iter().max().expect("answers"),
        host.naks,
        fw.calls
    );
    rig.assert_clean();
}

#[test]
fn bulk_data_waits_for_the_software_with_nak() {
    let design = design();
    let mut rig = Rig::new(&design);
    let fw = with_firmware(&mut rig, 500);
    fw.borrow_mut().echo = true;
    let mut host = Host::new();
    host.bus_reset(&mut rig, 400);
    host.control_out(&mut rig, &model::set_configuration(1), &[])
        .expect("SET_CONFIGURATION");

    let data = pattern(300, 0x11);
    let mut back = Vec::new();
    // No waiting between attempts: the host asks again at once, so the
    // software is certain to be found busy.
    host.nak_wait = 0;
    let before = host.naks;
    for chunk in data.chunks(64) {
        host.bulk_out(&mut rig, EP_BULK, chunk).expect("bulk OUT");
        back.extend(host.bulk_in(&mut rig, EP_BULK).expect("bulk IN"));
    }
    assert_eq!(back, data);
    assert!(host.naks > before, "the software was never found busy");

    // With nothing armed, both directions say NAK and go on saying it.
    for _ in 0..3 {
        assert_eq!(
            model::in_(&mut rig, 0, EP_BULK),
            Some(Answer::Handshake(PID_NAK))
        );
    }
    // The echo left the OUT buffer armed, so one packet is taken and the
    // next is refused until the first has gone back.
    assert_eq!(
        model::out(&mut rig, 0, EP_BULK, host.out_pid, &[1, 2, 3]),
        Some(Answer::Handshake(PID_ACK))
    );
    rig.isr = None;
    let other = if host.out_pid == PID_DATA0 {
        PID_DATA1
    } else {
        PID_DATA0
    };
    for _ in 0..3 {
        assert_eq!(
            model::out(&mut rig, 0, EP_BULK, other, &[4, 5, 6]),
            Some(Answer::Handshake(PID_NAK))
        );
    }
    rig.assert_clean();
}

#[test]
fn full_packets_back_to_back() {
    let design = design();
    let mut rig = Rig::new(&design);
    let fw = with_firmware(&mut rig, 0);
    let mut host = Host::new();
    host.bus_reset(&mut rig, 400);
    let sent = pattern(640, 0x77);
    fw.borrow_mut().source = pattern(640, 0x99);
    host.control_out(&mut rig, &model::set_configuration(1), &[])
        .expect("SET_CONFIGURATION");

    host.nak_wait = 0;
    host.bulk_out(&mut rig, EP_BULK, &sent)
        .expect("ten packets out");
    let mut got = Vec::new();
    for _ in 0..10 {
        let packet = host.bulk_in(&mut rig, EP_BULK).expect("a packet in");
        assert_eq!(packet.len(), 64);
        got.extend(packet);
    }
    // The handler takes the last packet a little after its ACK.
    rig.run(2000);
    assert_eq!(fw.borrow().sink, sent);
    assert_eq!(got, pattern(640, 0x99));
    rig.assert_clean();
}

// ---------------------------------------------------------------------------
// The rules of the bus, one at a time
// ---------------------------------------------------------------------------

/// The block attached and reset by the host, with no handler: the test
/// writes the registers itself.
fn bare<'d>(design: &'d Design) -> Rig<'d> {
    bare_from(Rig::new(design))
}

fn bare_from(mut rig: Rig<'_>) -> Rig<'_> {
    rig.attach();
    let mut host = Host::new();
    host.bus_reset(&mut rig, 400);
    rig.write(IPEND, I_DATA | I_STATE | I_HEARD);
    rig
}

/// A token with one bit of its CRC5 wrong.
fn bad_token(pid: u8, addr: u8, endp: u8) -> Vec<u8> {
    let mut t = model::token(pid, addr, endp);
    t[2] ^= 0x80;
    t
}

/// A data packet with one bit of its CRC16 wrong.
fn bad_data(pid: u8, payload: &[u8]) -> Vec<u8> {
    let mut d = model::data_packet(pid, payload);
    let last = d.len() - 1;
    d[last] ^= 0x01;
    d
}

#[test]
fn a_token_that_does_not_check_is_not_answered() {
    let design = design();
    let mut rig = bare(&design);
    let bytes = pattern(10, 1);
    rig.arm_in(BULK_IN, &bytes);
    rig.arm_in(EP0_IN, &bytes);
    rig.write(BULK_OUT, B_ARM);

    // IN, to each endpoint that would have answered with data.
    for endp in [0, EP_BULK] {
        assert_eq!(
            model::exchange(&mut rig, &[bad_token(PID_IN, 0, endp)]),
            None
        );
    }
    // OUT and SETUP, each with a good data packet behind the bad token.
    assert_eq!(
        model::exchange(
            &mut rig,
            &[
                bad_token(PID_OUT, 0, EP_BULK),
                model::data_packet(PID_DATA0, &[9; 4])
            ]
        ),
        None
    );
    assert_eq!(
        model::exchange(
            &mut rig,
            &[
                bad_token(PID_SETUP, 0, 0),
                model::data_packet(PID_DATA0, &[0x80, 6, 0, 1, 0, 0, 18, 0])
            ]
        ),
        None
    );
    // Good tokens that are not this device's: another address, and an
    // endpoint it does not have, in both directions.
    assert_eq!(
        model::exchange(&mut rig, &[model::token(PID_IN, 3, EP_BULK)]),
        None
    );
    assert_eq!(
        model::exchange(&mut rig, &[model::token(PID_IN, 0, 7)]),
        None
    );
    assert_eq!(model::out(&mut rig, 0, 7, PID_DATA0, &[1]), None);
    // A SETUP is endpoint 0's alone.
    assert_eq!(
        model::exchange(
            &mut rig,
            &[
                model::token(PID_SETUP, 0, EP_BULK),
                model::data_packet(PID_DATA0, &[0; 8])
            ]
        ),
        None
    );

    // Nothing happened: no event but HEARD, and everything still armed.
    assert_eq!(rig.read(IPEND), I_HEARD);
    assert_eq!(rig.read(BULK_OUT), B_ARM);
    assert_eq!(rig.read(EP0_IN) & B_ARM, B_ARM);

    // ... and the good tokens are answered.
    assert_eq!(
        model::in_(&mut rig, 0, EP_BULK),
        Some(Answer::Data(PID_DATA0, bytes.clone()))
    );
    assert_eq!(
        model::in_(&mut rig, 0, 0),
        Some(Answer::Data(PID_DATA0, bytes))
    );
    assert_eq!(
        model::out(&mut rig, 0, EP_BULK, PID_DATA0, &[9; 4]),
        Some(Answer::Handshake(PID_ACK))
    );
    rig.assert_clean();
}

#[test]
fn a_data_packet_that_does_not_check_is_not_answered() {
    let design = design();
    let mut rig = bare(&design);
    rig.write(BULK_OUT, B_ARM);
    let good = pattern(20, 7);

    // A bad CRC16, a payload one byte too long for any full-speed
    // endpoint, and a packet the transceiver reports an error in.
    assert_eq!(
        model::exchange(
            &mut rig,
            &[
                model::token(PID_OUT, 0, EP_BULK),
                bad_data(PID_DATA0, &good)
            ]
        ),
        None
    );
    assert_eq!(
        model::out(&mut rig, 0, EP_BULK, PID_DATA0, &pattern(65, 2)),
        None
    );
    rig.phy
        .host_send(&model::token(PID_OUT, 0, EP_BULK), model::HOST_NEXT);
    rig.phy
        .host_send_error(&model::data_packet(PID_DATA0, &good), model::HOST_GAP);
    assert_eq!(model::await_answer(&mut rig), None);

    assert_eq!(rig.read(IPEND) & I_DATA, 0, "nothing was taken");
    assert_eq!(
        rig.read(BULK_OUT),
        B_ARM,
        "the buffer is still armed, and empty"
    );

    // The host sends it again with the same toggle, and it is taken.
    assert_eq!(
        model::out(&mut rig, 0, EP_BULK, PID_DATA0, &good),
        Some(Answer::Handshake(PID_ACK))
    );
    assert_eq!(rig.read(IPEND) & I_DATA, I_BULK_OUT);
    assert_eq!(rig.take_out(BULK_OUT), Some(good));

    // A SETUP whose data does not check, or is not eight bytes, is not a
    // SETUP: no ACK, no event, and the register keeps what it had.
    let request = [0x80, 6, 0, 1, 0, 0, 18, 0];
    assert_eq!(
        model::setup(&mut rig, 0, &request),
        Some(Answer::Handshake(PID_ACK))
    );
    rig.write(IPEND, I_SETUP);
    let other = [0x00, 9, 1, 0, 0, 0, 0, 0];
    for broken in [
        bad_data(PID_DATA0, &other),
        model::data_packet(PID_DATA0, &other[..7]),
        model::data_packet(PID_DATA0, &[0, 9, 1, 0, 0, 0, 0, 0, 0]),
    ] {
        assert_eq!(
            model::exchange(&mut rig, &[model::token(PID_SETUP, 0, 0), broken]),
            None
        );
    }
    assert_eq!(rig.read(IPEND) & I_SETUP, 0);
    assert_eq!(rig.read(SETUP), u64::from_le_bytes(request));
    assert_eq!(
        model::setup(&mut rig, 0, &other),
        Some(Answer::Handshake(PID_ACK))
    );
    assert_eq!(rig.read(SETUP), u64::from_le_bytes(other));
    rig.assert_clean();
}

/// The story `a_wrong_toggle_taken_as_data_is_caught` runs again on a
/// broken controller.
fn repeated_toggles(design: &Design) -> Result<(), String> {
    let mut rig = bare(design);
    let first = pattern(12, 3);
    let second = pattern(9, 4);
    let check = |what: &str, got: Option<Answer>, want: Option<Answer>| {
        if got == want {
            Ok(())
        } else {
            Err(format!("{what}: {got:?} where {want:?} was due"))
        }
    };
    let ack = Some(Answer::Handshake(PID_ACK));

    rig.write(BULK_OUT, B_ARM);
    check(
        "the first packet",
        model::out(&mut rig, 0, EP_BULK, PID_DATA0, &first),
        ack.clone(),
    )?;
    if rig.take_out(BULK_OUT) != Some(first.clone()) {
        return Err("the first packet was not stored".into());
    }
    rig.write(IPEND, I_BULK_OUT);

    // The host did not hear the ACK and sends DATA0 again, to a buffer
    // that is not armed: ACK, where a new packet would get NAK.
    check(
        "the repeat, unarmed",
        model::out(&mut rig, 0, EP_BULK, PID_DATA0, &first),
        ack.clone(),
    )?;
    // ... and again once the software has armed it for the next one.
    rig.write(BULK_OUT, B_ARM);
    check(
        "the repeat, armed",
        model::out(&mut rig, 0, EP_BULK, PID_DATA0, &first),
        ack.clone(),
    )?;
    if rig.read(IPEND) & I_BULK_OUT != 0 {
        return Err("a repeated packet raised an event".into());
    }
    if rig.read(BULK_OUT) != B_ARM {
        return Err(format!(
            "a repeated packet left the buffer at {:#x}",
            rig.read(BULK_OUT)
        ));
    }
    check(
        "the next packet",
        model::out(&mut rig, 0, EP_BULK, PID_DATA1, &second),
        ack,
    )?;
    if rig.take_out(BULK_OUT) != Some(second) {
        return Err("the packet after the repeat was not stored".into());
    }

    // The other direction: a data packet the host does not acknowledge
    // is sent again, the same PID and the same bytes, and the buffer
    // stays armed; acknowledged, the toggle moves and the buffer is free.
    let bytes = pattern(30, 5);
    rig.arm_in(BULK_IN, &bytes);
    let data0 = Some(Answer::Data(PID_DATA0, bytes.clone()));
    check("IN", model::in_unacked(&mut rig, 0, EP_BULK), data0.clone())?;
    check(
        "IN again",
        model::in_unacked(&mut rig, 0, EP_BULK),
        data0.clone(),
    )?;
    if rig.read(IPEND) & I_BULK_IN != 0 || rig.read(BULK_IN) & B_ARM == 0 {
        return Err("an IN nobody acknowledged freed the buffer".into());
    }
    check("IN, acknowledged", model::in_(&mut rig, 0, EP_BULK), data0)?;
    if rig.read(IPEND) & I_BULK_IN == 0 || rig.read(BULK_IN) & B_ARM != 0 {
        return Err("an acknowledged IN did not free the buffer".into());
    }
    rig.arm_in(BULK_IN, &bytes[..5]);
    check(
        "the next IN",
        model::in_(&mut rig, 0, EP_BULK),
        Some(Answer::Data(PID_DATA1, bytes[..5].to_vec())),
    )?;
    if !rig.phy.problems.is_empty() {
        return Err(rig.phy.problems.join("; "));
    }
    Ok(())
}

#[test]
fn a_repeated_toggle_is_acknowledged_and_dropped() {
    repeated_toggles(&design()).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn a_wrong_toggle_taken_as_data_is_caught() {
    let broken = design_with(
        &[],
        &[("end else if (!x_seq) begin", "end else if (1'b0) begin")],
    );
    let error = repeated_toggles(&broken).expect_err("the broken controller passed");
    assert!(error.contains("repeat"), "{error}");
}

#[test]
fn short_and_empty_packets_keep_their_length() {
    let design = design();
    let mut rig = bare(&design);
    let mut out_pid = PID_DATA0;
    let mut in_pid = PID_DATA0;
    let flip = |pid: &mut u8| {
        let was = *pid;
        *pid = if was == PID_DATA0 {
            PID_DATA1
        } else {
            PID_DATA0
        };
        was
    };
    for (i, len) in [0usize, 1, 2, 7, 8, 9, 63, 64].into_iter().enumerate() {
        // How many bytes an access moves, a different size each round.
        let step = [8usize, 1, 2, 4][i % 4];
        let bytes = pattern(len, 0x40 + len as u8);

        // Out: sent by the host, read through the data register.
        rig.write(BULK_OUT, B_ARM);
        assert_eq!(
            model::out(&mut rig, 0, EP_BULK, flip(&mut out_pid), &bytes),
            Some(Answer::Handshake(PID_ACK)),
            "{len} bytes out"
        );
        assert_eq!(rig.read(BULK_OUT), B_FULL | len as u64);
        let mut got = Vec::new();
        while got.len() < len {
            let word = rig.read_bytes(BULK_OUT + DATA, step);
            assert_eq!(word >> (8 * step - 1) >> 1, 0, "lanes above the access");
            got.extend_from_slice(&word.to_le_bytes()[..step]);
        }
        // What is read past the packet's end is zero.
        assert!(got[len..].iter().all(|b| *b == 0), "{got:02x?}");
        got.truncate(len);
        assert_eq!(got, bytes, "{len} bytes out, {step} at a time");

        // In: written through the data register, taken by the host.
        for chunk in bytes.chunks(step) {
            let mut word = [0xEEu8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            rig.write_bytes(BULK_IN + DATA, u64::from_le_bytes(word), step);
        }
        // The pointer has gone past the packet where `len` is no multiple
        // of `step`; the length written with the arm is what is sent.
        rig.write(BULK_IN, B_ARM | len as u64);
        assert_eq!(rig.read(BULK_IN), B_ARM | len as u64);
        assert_eq!(
            model::in_(&mut rig, 0, EP_BULK),
            Some(Answer::Data(flip(&mut in_pid), bytes)),
            "{len} bytes in, {step} at a time"
        );
        assert_eq!(rig.read(BULK_IN), len as u64, "free again");
    }
    // An access that does not begin at lane 0 moves nothing: a load of
    // the upper word of a data register is not four more bytes.
    rig.write(BULK_OUT, B_ARM);
    assert_eq!(
        model::out(&mut rig, 0, EP_BULK, out_pid, &[1, 2, 3, 4, 5]),
        Some(Answer::Handshake(PID_ACK))
    );
    assert_eq!(rig.do_access(false, BULK_OUT + DATA, 0, 0xF0), 0);
    assert_eq!(rig.read(BULK_OUT + DATA), 0x05_0403_0201);

    // A length past 64 is 64.
    rig.arm_in(BULK_IN, &pattern(64, 9));
    rig.write(BULK_IN, B_ARM | 0x7F);
    assert_eq!(rig.read(BULK_IN), B_ARM | 64);
    rig.assert_clean();
}

#[test]
fn stalls_are_answered_and_setup_ends_endpoint_zeros() {
    let design = design();
    let mut rig = bare(&design);
    let stall = Some(Answer::Handshake(PID_STALL));
    let nak = Some(Answer::Handshake(PID_NAK));
    let ack = Some(Answer::Handshake(PID_ACK));

    // All four, stalled. An armed buffer does not change the answer.
    rig.arm_in(BULK_IN, &[1, 2, 3]);
    for ctl in [EP0_OUT, EP0_IN, BULK_OUT, BULK_IN] {
        rig.write(ctl, B_STALL);
        assert_eq!(rig.read(ctl) & B_STALL, B_STALL);
    }
    for _ in 0..2 {
        assert_eq!(model::in_(&mut rig, 0, 0), stall);
        assert_eq!(model::in_(&mut rig, 0, EP_BULK), stall);
        assert_eq!(model::out(&mut rig, 0, 0, PID_DATA1, &[5]), stall);
        assert_eq!(model::out(&mut rig, 0, EP_BULK, PID_DATA0, &[5]), stall);
    }
    assert_eq!(
        rig.read(IPEND) & I_DATA,
        0,
        "a stalled endpoint moves nothing"
    );

    // A SETUP is taken whatever endpoint 0 says, and ends its stalls and
    // not the bulk pair's.
    assert_eq!(model::setup(&mut rig, 0, &[0; 8]), ack);
    assert_eq!(rig.read(EP0_IN), 0);
    assert_eq!(rig.read(EP0_OUT), 0);
    assert_eq!(model::in_(&mut rig, 0, 0), nak);
    assert_eq!(model::out(&mut rig, 0, 0, PID_DATA1, &[5]), nak);
    assert_eq!(model::in_(&mut rig, 0, EP_BULK), stall);
    assert_eq!(model::out(&mut rig, 0, EP_BULK, PID_DATA0, &[5]), stall);

    // The register ends the bulk pair's, and what was armed is still there.
    rig.write(BULK_IN, B_UNSTALL);
    rig.write(BULK_OUT, B_UNSTALL | B_ARM);
    assert_eq!(
        model::in_(&mut rig, 0, EP_BULK),
        Some(Answer::Data(PID_DATA0, vec![1, 2, 3]))
    );
    assert_eq!(model::out(&mut rig, 0, EP_BULK, PID_DATA0, &[5]), ack);

    // The interrupt endpoint has nothing to say, ever, and is IN only.
    for _ in 0..3 {
        assert_eq!(model::in_(&mut rig, 0, EP_INT), nak);
    }
    assert_eq!(model::out(&mut rig, 0, EP_INT, PID_DATA0, &[1]), None);

    // What was armed can be taken back, and is then NAK like anything
    // that never was.
    rig.arm_in(BULK_IN, &[8, 9]);
    rig.write(BULK_OUT, B_ARM);
    rig.write(BULK_IN, B_DISARM);
    rig.write(BULK_OUT, B_DISARM);
    assert_eq!(rig.read(BULK_IN) & B_ARM, 0);
    assert_eq!(rig.read(BULK_OUT), 0);
    assert_eq!(model::in_(&mut rig, 0, EP_BULK), nak);
    assert_eq!(model::out(&mut rig, 0, EP_BULK, PID_DATA1, &[5]), nak);
    rig.assert_clean();
}

/// ULPI gives a Link a window to answer in, and USB gives a host a time
/// after which it stops listening. An answer that cannot go out before
/// then is not sent at all.
#[test]
fn an_answer_that_would_be_late_is_not_sent() {
    // SE0 for as long as the block's own default before it is a bus
    // reset, since the lateness here is SE0 on the pair.
    let design = design_with(&[("SE0_CYCLES", "150")], &[]);
    let mut rig = bare(&design);
    let bytes = pattern(5, 1);
    rig.arm_in(BULK_IN, &bytes);

    // The pair reported back at J thirty clocks late: the answer waits
    // for it, and is timed from it.
    rig.phy.late_j = 30;
    assert_eq!(
        model::in_unacked(&mut rig, 0, EP_BULK),
        Some(Answer::Data(PID_DATA0, bytes.clone()))
    );
    // Eighty clocks late, sixteen bit times: nothing, and the transceiver
    // sees no transmit command at all.
    rig.phy.late_j = 80;
    let sent = rig.phy.sent.len();
    assert_eq!(model::in_unacked(&mut rig, 0, EP_BULK), None);
    rig.run(300);
    assert_eq!(rig.phy.sent.len(), sent);
    // Nothing was lost by it: the packet is still armed, same toggle.
    rig.phy.late_j = 0;
    assert_eq!(rig.read(BULK_IN), B_ARM | 5);
    assert_eq!(
        model::in_(&mut rig, 0, EP_BULK),
        Some(Answer::Data(PID_DATA0, bytes))
    );
    assert_eq!(rig.read(IPEND) & I_DATA, I_BULK_IN);
    rig.assert_clean();
}

#[test]
fn a_bus_reset_in_the_middle_of_a_transfer() {
    let design = design();
    let mut rig = bare(&design);

    // A device at address 9, in the middle of a control read of two
    // packets, with the bulk pair's toggles moved and both armed, and a
    // stall on top.
    rig.write(CTRL, CTRL_RUN | 9 << 8);
    rig.write(BULK_OUT, B_ARM);
    assert_eq!(
        model::out(&mut rig, 9, EP_BULK, PID_DATA0, &[1; 8]),
        Some(Answer::Handshake(PID_ACK))
    );
    rig.write(BULK_OUT, B_ARM | B_STALL);
    rig.arm_in(BULK_IN, &[2; 8]);
    assert_eq!(
        model::setup(&mut rig, 9, &model::get_descriptor(2, 0, 100)),
        Some(Answer::Handshake(PID_ACK))
    );
    rig.write(IPEND, I_SETUP);
    rig.arm_in(EP0_IN, &pattern(64, 1));
    assert_eq!(
        model::in_(&mut rig, 9, 0),
        Some(Answer::Data(PID_DATA1, pattern(64, 1)))
    );
    rig.arm_in(EP0_IN, &pattern(36, 2));
    rig.write(IPEND, I_DATA | I_STATE);

    // The host resets the bus instead of asking for the second packet.
    rig.phy.host_se0 = true;
    rig.run(200);
    assert_eq!(rig.read(STAT) & STAT_RESET, STAT_RESET);
    assert_eq!(rig.read(IPEND) & I_RESET, I_RESET);
    // While it lasts nothing can be armed.
    rig.write(BULK_OUT, B_ARM);
    assert_eq!(rig.read(BULK_OUT), 0);
    rig.phy.host_se0 = false;
    rig.run(100);

    assert_eq!(rig.read(STAT) & STAT_RESET, 0);
    assert_eq!(rig.read(CTRL), CTRL_RUN, "the address is 0 and RUN stands");
    for ctl in [EP0_OUT, EP0_IN, BULK_OUT, BULK_IN] {
        assert_eq!(
            rig.read(ctl) & !0x7F,
            0,
            "register {ctl:#x} after the reset"
        );
    }
    // Address 9 is nobody now; address 0 answers, with NAK where there
    // was a packet, and takes DATA0 on the bulk endpoint again.
    assert_eq!(
        model::exchange(&mut rig, &[model::token(PID_IN, 9, 0)]),
        None
    );
    assert_eq!(model::in_(&mut rig, 0, 0), Some(Answer::Handshake(PID_NAK)));
    assert_eq!(
        model::in_(&mut rig, 0, EP_BULK),
        Some(Answer::Handshake(PID_NAK))
    );
    rig.write(BULK_OUT, B_ARM);
    assert_eq!(
        model::out(&mut rig, 0, EP_BULK, PID_DATA0, &[3; 8]),
        Some(Answer::Handshake(PID_ACK))
    );
    assert_eq!(rig.take_out(BULK_OUT), Some(vec![3; 8]));
    rig.arm_in(BULK_IN, &[4; 4]);
    assert_eq!(
        model::in_(&mut rig, 0, EP_BULK),
        Some(Answer::Data(PID_DATA0, vec![4; 4]))
    );
    rig.assert_clean();
}

#[test]
fn suspend_after_idle_and_resume() {
    let design = design();
    let mut rig = bare(&design);
    rig.write(IENABLE, I_STATE);
    rig.write(IPEND, I_STATE);

    // A frame every thousand clocks, as a host sends one every
    // millisecond: three suspend times go by and nothing is suspended.
    for frame in 0x2A0..0x2A9u16 {
        rig.phy.host_send(&model::sof(frame), 0);
        model::deliver(&mut rig);
        rig.run(1000);
    }
    assert_eq!(rig.read(STAT) & STAT_SUSPENDED, 0);
    assert_eq!(rig.read(IPEND) & (I_SUSPEND | I_RESUME), 0);
    assert_eq!(
        rig.read(STAT) >> 16 & 0x7FF,
        0x2A8,
        "the last frame's number"
    );
    assert!(!rig.state_irq);

    // Silence. Not yet at 2500 clocks from the last frame's end; by 3200.
    rig.run(1400);
    assert_eq!(rig.read(STAT) & STAT_SUSPENDED, 0);
    rig.run(800);
    assert_eq!(rig.read(STAT) & STAT_SUSPENDED, STAT_SUSPENDED);
    assert_eq!(rig.read(IPEND) & I_STATE, I_SUSPEND | I_STAT);
    assert!(rig.state_irq && !rig.data_irq);
    rig.write(IPEND, I_STATE);
    rig.run(5000);
    assert_eq!(rig.read(IPEND) & I_STATE, 0, "suspended once, not again");

    // The host drives K: a resume.
    rig.phy.host_k = true;
    rig.run(100);
    assert_eq!(rig.read(STAT) & STAT_SUSPENDED, 0);
    assert_eq!(rig.read(IPEND) & I_STATE, I_RESUME | I_STAT);
    rig.phy.host_k = false;
    rig.write(IPEND, I_STATE);

    // And a packet is a resume too.
    rig.run(3300);
    assert_eq!(rig.read(STAT) & STAT_SUSPENDED, STAT_SUSPENDED);
    rig.write(IPEND, I_STATE);
    assert_eq!(
        model::in_(&mut rig, 0, EP_BULK),
        Some(Answer::Handshake(PID_NAK))
    );
    assert_eq!(rig.read(IPEND) & I_STATE, I_RESUME | I_STAT);
    rig.assert_clean();
}

/// The default is three milliseconds of the 60 MHz clock (USB 2.0
/// §7.1.7.6), and the manifest says what the source says.
#[test]
fn the_default_suspend_is_three_milliseconds() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = std::fs::read_to_string(root.join("ip/usb/usb_device_regs/rtl/usb_device_regs.v"))
        .expect("the source");
    let manifest = std::fs::read_to_string(root.join("ip/usb/usb_device_regs/reticle.ip"))
        .expect("the manifest");
    assert!(source.contains("parameter        SUSPEND_CYCLES = 180000,"));
    assert!(manifest.contains("param SUSPEND_CYCLES int 180000 "));
    assert_eq!(60_000_000u64 * 3 / 1000, 180_000);
}

#[test]
fn registers_answer_during_traffic() {
    let design = design();
    let mut rig = bare(&design);
    let out_bytes = pattern(64, 0x21);
    let in_bytes = pattern(64, 0x42);
    let mut accesses = 0u64;
    let mut out_pid = PID_DATA0;
    let mut in_pid = PID_DATA0;
    for round in 0..6u64 {
        rig.write(BULK_OUT, B_ARM);
        rig.arm_in(BULK_IN, &in_bytes);
        // Both transactions queued; the registers are worked while they
        // are on the wire.
        let had = rig.phy.sent.len();
        rig.phy
            .host_send(&model::token(PID_OUT, 0, EP_BULK), model::HOST_NEXT);
        rig.phy
            .host_send(&model::data_packet(out_pid, &out_bytes), model::HOST_GAP);
        rig.phy
            .host_send(&model::token(PID_IN, 0, EP_BULK), 20 * model::BIT);
        let mut acked = false;
        let mut i = 0u64;
        while !(acked && rig.phy.delivered() && rig.phy.wire_free()) {
            let value = (round << 8 | i).wrapping_mul(0x9E37) & (I_DATA | I_STATE);
            rig.write(IENABLE, value);
            assert_eq!(rig.read(IENABLE), value);
            assert_eq!(rig.read(ID), ID_VALUE);
            assert_eq!(rig.read(CTRL), CTRL_RUN);
            assert_eq!(rig.read(STAT) & (STAT_READY | STAT_HELD), STAT_READY);
            let _ = rig.read(SETUP);
            let _ = rig.read(IPEND);
            accesses += 7;
            i += 1;
            // The host's ACK, once the device's data packet has left.
            if !acked && rig.phy.sent.len() == had + 2 && rig.phy.wire_free() {
                rig.phy
                    .host_send(&model::handshake(PID_ACK), model::HOST_GAP);
                acked = true;
            }
            assert!(i < 5000, "the traffic never finished");
        }
        rig.write(IENABLE, 0);
        assert_eq!(
            model::parse(&rig.phy.sent[had].1),
            Answer::Handshake(PID_ACK)
        );
        assert_eq!(
            model::parse(&rig.phy.sent[had + 1].1),
            Answer::Data(in_pid, in_bytes.clone())
        );
        assert_eq!(rig.take_out(BULK_OUT), Some(out_bytes.clone()));
        assert_eq!(rig.read(IPEND) & I_DATA, I_BULK_OUT | I_BULK_IN);
        rig.write(IPEND, I_DATA);
        out_pid = if out_pid == PID_DATA0 {
            PID_DATA1
        } else {
            PID_DATA0
        };
        in_pid = if in_pid == PID_DATA0 {
            PID_DATA1
        } else {
            PID_DATA0
        };
    }
    assert!(accesses > 1000, "only {accesses} accesses were made");
    println!("{accesses} register accesses beside 12 packets of 64 bytes");
    rig.assert_clean();
}

#[test]
fn both_interrupts_and_their_enables() {
    // With the crossing, and with the processor in the transceiver's clock.
    let crossed = design();
    interrupts_and_enables(bare(&crossed));
    let direct = design_with(&[("CDC", "0")], &[]);
    interrupts_and_enables(bare_from(Rig::start(&direct, HALF60, 0, true, false)));
}

fn interrupts_and_enables(mut rig: Rig<'_>) {
    let lines = |rig: &mut Rig<'_>| {
        rig.run(8);
        (rig.data_irq, rig.state_irq)
    };

    // Every data event, pending and not enabled: neither line.
    assert_eq!(
        model::setup(&mut rig, 0, &[0; 8]),
        Some(Answer::Handshake(PID_ACK))
    );
    rig.write(IPEND, I_SETUP);
    rig.write(EP0_OUT, B_ARM);
    rig.arm_in(EP0_IN, &[]);
    rig.write(BULK_OUT, B_ARM);
    rig.arm_in(BULK_IN, &[7]);
    model::out(&mut rig, 0, 0, PID_DATA1, &[1]);
    model::in_(&mut rig, 0, 0);
    model::out(&mut rig, 0, EP_BULK, PID_DATA0, &[1]);
    model::in_(&mut rig, 0, EP_BULK);
    model::setup(&mut rig, 0, &[0; 8]);
    assert_eq!(rig.read(IPEND), I_DATA | I_HEARD);
    assert_eq!(lines(&mut rig), (false, false));

    // Each bit raises the data line when it alone is enabled, and
    // clearing another bit does not take it down.
    for b in 0..5 {
        let this = 1u64 << b;
        rig.write(IENABLE, this);
        assert_eq!(lines(&mut rig), (true, false), "data bit {b}");
        rig.write(IPEND, I_DATA & !this);
        assert_eq!(rig.read(IPEND) & I_DATA, this);
        assert_eq!(lines(&mut rig), (true, false));
        // The write that clears it has the line down at its `ready`.
        rig.write(IPEND, this);
        assert!(!rig.irq_at_ready.0, "data bit {b} still up at ready");
        assert_eq!(lines(&mut rig), (false, false));
        // Pending again, all five, for the next bit.
        rig.write(IENABLE, 0);
        rig.write(EP0_OUT, B_ARM);
        rig.arm_in(EP0_IN, &[]);
        rig.write(BULK_OUT, B_ARM);
        rig.arm_in(BULK_IN, &[7]);
        let d = if b % 2 == 0 { PID_DATA1 } else { PID_DATA0 };
        assert_eq!(
            model::out(&mut rig, 0, EP_BULK, d, &[1]),
            Some(Answer::Handshake(PID_ACK))
        );
        assert!(matches!(
            model::in_(&mut rig, 0, EP_BULK),
            Some(Answer::Data(..))
        ));
        assert_eq!(
            model::out(&mut rig, 0, 0, PID_DATA1, &[1]),
            Some(Answer::Handshake(PID_ACK))
        );
        assert!(matches!(model::in_(&mut rig, 0, 0), Some(Answer::Data(..))));
        model::setup(&mut rig, 0, &[0; 8]);
        assert_eq!(rig.read(IPEND) & I_DATA, I_DATA);
    }
    // HEARD is set by every packet and raises nothing, enabled or not.
    rig.write(IPEND, I_DATA | I_STATE);
    rig.write(IENABLE, u64::MAX);
    assert_eq!(rig.read(IPEND), I_HEARD);
    assert_eq!(lines(&mut rig), (false, false));
    rig.write(IPEND, I_HEARD);
    assert_eq!(rig.read(IPEND), 0);

    // The four state events, the same way: a reset, a suspend, a resume,
    // and VBUS moving.
    rig.write(IENABLE, 0);
    rig.phy.host_se0 = true;
    rig.run(200);
    rig.phy.host_se0 = false;
    rig.run(3400);
    rig.phy.host_k = true;
    rig.run(100);
    rig.phy.host_k = false;
    rig.phy.vbus = 0b10;
    rig.run(100);
    assert_eq!(rig.read(IPEND) & I_STATE, I_STATE);
    assert_eq!(rig.read(STAT) >> 4 & 3, 0b10);
    assert_eq!(lines(&mut rig), (false, false));
    for b in 8..12 {
        let this = 1u64 << b;
        rig.write(IENABLE, this);
        assert_eq!(lines(&mut rig), (false, true), "state bit {b}");
        rig.write(IPEND, this);
        assert!(!rig.irq_at_ready.1, "state bit {b} still up at ready");
        assert_eq!(lines(&mut rig), (false, false));
        assert_eq!(rig.read(IPEND) & this, 0);
    }
    rig.assert_clean();
}

/// The story `an_unlocked_endpoint_zero_is_caught` runs again without the
/// lock.
fn setup_lock(design: &Design) -> Result<(), String> {
    let mut rig = bare(design);
    let old = pattern(18, 0x0D);
    let new = pattern(8, 0xEE);
    // The software is answering one request ...
    model::setup(&mut rig, 0, &model::get_descriptor(1, 0, 18));
    rig.write(IPEND, I_SETUP);
    for chunk in old.chunks(8) {
        let mut word = [0u8; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        rig.write(EP0_IN + DATA, u64::from_le_bytes(word));
    }
    // ... when the host gives up on it and sends another, which the
    // software has not seen when it arms the answer to the first.
    model::setup(&mut rig, 0, &model::get_descriptor(2, 0, 8));
    rig.write(EP0_IN, B_ARM | old.len() as u64);
    rig.write(EP0_OUT, B_ARM);
    rig.write(EP0_IN, B_STALL);
    match model::in_(&mut rig, 0, 0) {
        Some(Answer::Handshake(PID_NAK)) => {}
        other => return Err(format!("the stale arm was answered with {other:?}")),
    }
    if rig.read(EP0_IN) != 0 || rig.read(EP0_OUT) != 0 {
        return Err("an arm or a stall written under an unseen SETUP stuck".into());
    }
    // Seen and acknowledged, the new request is answered.
    rig.write(IPEND, I_SETUP);
    rig.arm_in(EP0_IN, &new);
    match model::in_(&mut rig, 0, 0) {
        Some(Answer::Data(PID_DATA1, bytes)) if bytes == new => Ok(()),
        other => Err(format!("the new request was answered with {other:?}")),
    }
}

#[test]
fn a_setup_locks_endpoint_zero_until_it_is_acknowledged() {
    setup_lock(&design()).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn an_unlocked_endpoint_zero_is_caught() {
    let broken = design_with(
        &[],
        &[("wire ep0_lock = pend_d[0];", "wire ep0_lock = 1'b0;")],
    );
    let error = setup_lock(&broken).expect_err("the unlocked controller passed");
    assert!(error.contains("the stale arm"), "{error}");
}

// ---------------------------------------------------------------------------
// The two clocks
// ---------------------------------------------------------------------------

/// Packets through both bulk buffers and four hundred register values.
fn crossing_story(rig: &mut Rig<'_>) -> Result<(), String> {
    rig.attach();
    let mut host = Host::new();
    host.bus_reset(rig, 400);
    if rig.read(ID) != ID_VALUE {
        return Err(format!("ID read {:#x}", rig.read(ID)));
    }
    for i in 0..400u64 {
        let value = i.wrapping_mul(0x9E37_79B9) >> 7 & (I_DATA | I_STATE);
        rig.write(IENABLE, value);
        let got = rig.read(IENABLE);
        if got != value {
            return Err(format!(
                "IENABLE read {got:#x} after {value:#x} was written"
            ));
        }
        // An address in every access between, so a stale answer shows.
        let addr = i & 0x7F;
        rig.write(CTRL, CTRL_RUN | addr << 8);
        let got = rig.read(CTRL);
        if got != CTRL_RUN | addr << 8 {
            return Err(format!("CTRL read {got:#x} at address {addr}"));
        }
    }
    rig.write(IENABLE, 0);
    rig.write(CTRL, CTRL_RUN);
    for round in 0..3u8 {
        let bytes = pattern(64 - usize::from(round) * 13, round);
        rig.write(BULK_OUT, B_ARM);
        host.bulk_out(rig, EP_BULK, &bytes)
            .map_err(|e| format!("bulk OUT: {e:?}"))?;
        if rig.take_out(BULK_OUT) != Some(bytes.clone()) {
            return Err(format!("round {round}: the OUT packet read back wrong"));
        }
        rig.arm_in(BULK_IN, &bytes);
        let got = host
            .bulk_in(rig, EP_BULK)
            .map_err(|e| format!("bulk IN: {e:?}"))?;
        if got != bytes {
            return Err(format!("round {round}: the IN packet arrived wrong"));
        }
    }
    let mut all = rig.phy.problems.clone();
    all.extend(rig.problems.iter().cloned());
    if all.is_empty() {
        Ok(())
    } else {
        Err(all.join("; "))
    }
}

#[test]
fn the_crossing_at_unrelated_clock_ratios() {
    let design = design();
    // Half periods against the transceiver's 500: more than three times as
    // fast, faster, all but equal, equal at another phase, slower, and
    // nearly six times slower. None shares an edge with it for long.
    for (half, phase) in [
        (137, 0),
        (317, 77),
        (499, 3),
        (500, 250),
        (1213, 41),
        (2891, 9),
    ] {
        let mut rig = Rig::start(&design, half, phase, false, false);
        crossing_story(&mut rig).unwrap_or_else(|e| panic!("bus half period {half}: {e}"));
        let _ = rig.read(ID);
        let plain = rig.access_clocks;
        let _ = rig.read(BULK_OUT + DATA);
        println!(
            "bus half period {half}: {plain} bus clocks a register, {} a data register",
            rig.access_clocks
        );
    }
    // And with no crossing at all: one clock.
    let direct = design_with(&[("CDC", "0")], &[]);
    let mut rig = Rig::start(&direct, HALF60, 0, true, false);
    crossing_story(&mut rig).unwrap_or_else(|e| panic!("CDC = 0: {e}"));
    let _ = rig.read(ID);
    assert_eq!(rig.access_clocks, 3, "three clocks with no crossing");
}

/// A crossing whose answer toggle moves when the request arrives, and not
/// when the register has answered, hands back the answer before.
#[test]
fn a_crossing_that_answers_early_is_caught() {
    let broken = design_with(
        &[],
        &[("if (b_done) b_tgl <= b_seen;", "if (b_go) b_tgl <= b_seen;")],
    );
    let mut rig = Rig::start(&broken, 317, 77, false, false);
    let error = crossing_story(&mut rig).expect_err("the broken crossing passed");
    assert!(error.contains("read"), "{error}");
}

#[test]
fn a_dead_transceiver_clock_does_not_hang_the_bus() {
    let design = design();
    let mut rig = Rig::new(&design);
    rig.attach();
    assert_eq!(rig.read(ID), ID_VALUE);

    // The transceiver's clock stops.
    rig.c60.stopped = true;
    assert_eq!(rig.read(ID), 0, "an access nobody answered reads zero");
    assert!(
        (201..=203).contains(&rig.access_clocks),
        "it took {} bus clocks, where BUS_TIMEOUT is 200",
        rig.access_clocks
    );
    // The lost access is still out: the next ones are not made at all,
    // and say so at once.
    for _ in 0..3 {
        rig.write(IENABLE, I_DATA);
        assert_eq!(rig.read(ID), 0);
        assert_eq!(rig.access_clocks, 2);
    }

    // The clock comes back. The lost access comes home, and then the
    // registers answer; the writes made in between were never made.
    rig.c60.stopped = false;
    rig.c60.next = rig.sim.time() + HALF60;
    rig.run(20);
    assert_eq!(rig.read(ID), ID_VALUE);
    assert_eq!(rig.read(IENABLE), 0);
    assert_eq!(rig.read(CTRL), CTRL_RUN);
    assert!(rig.problems.is_empty(), "{:?}", rig.problems);
}

#[test]
fn hold_releases_the_bus_and_writes_nothing() {
    let design = design();
    let mut rig = Rig::start(&design, 317, 77, false, true);

    // Held from the start: the transceiver is somebody else's.
    rig.write(CTRL, CTRL_RUN);
    rig.run(3000);
    assert_eq!(rig.phy.writes, vec![], "a register was written while held");
    assert_eq!(rig.phy.pin_resets, 0, "the reset pin was used while held");
    assert_eq!(rig.unreleased, 0);
    assert_eq!(rig.read(STAT) & (STAT_HELD | STAT_READY), STAT_HELD);
    assert_eq!(rig.read(ID), ID_VALUE);
    assert_eq!(
        rig.read(CTRL),
        CTRL_RUN,
        "RUN is kept for when it is let go"
    );

    // Let go: the start-up, from the reset pin on, and the device attaches
    // because RUN was already set.
    rig.sim.set(rig.hold, bit(false));
    assert!(rig.until(20_000, |r| r.value("u_core.line_idle") != 0));
    assert_eq!(rig.phy.pin_resets, 1);
    assert_eq!(
        rig.phy.writes,
        vec![
            (REG_FUNC_CTRL, 0x65),
            (REG_OTG_CTRL, 0x00),
            (REG_FUNC_CTRL, 0x45)
        ]
    );
    assert_eq!(rig.read(STAT) & (STAT_HELD | STAT_READY), STAT_READY);
    let mut host = Host::new();
    host.bus_reset(&mut rig, 400);
    rig.write(IPEND, I_DATA | I_STATE);
    rig.write(CTRL, CTRL_RUN | 4 << 8);
    rig.write(BULK_OUT, B_ARM);
    assert_eq!(
        model::setup(&mut rig, 4, &[0; 8]),
        Some(Answer::Handshake(PID_ACK))
    );

    // Held again with a token just delivered and its answer due.
    let writes = rig.phy.writes.len();
    rig.phy
        .host_send(&model::token(PID_IN, 4, EP_BULK), model::HOST_NEXT);
    model::deliver(&mut rig);
    rig.sim.set(rig.hold, bit(true));
    let at = rig.phy.now;
    assert!(rig.until(10, |r| r.get(r.active) == 0));
    assert!(
        rig.phy.now - at <= 3,
        "{} clocks to let go",
        rig.phy.now - at
    );
    rig.run(3000);
    assert_eq!(rig.unreleased, 0);
    assert_eq!(
        rig.phy.writes.len(),
        writes,
        "a register was written on the way out"
    );
    assert_eq!(rig.phy.pin_resets, 1);
    // The device's state is gone with the bus, and the software is told.
    assert_eq!(rig.read(STAT) & (STAT_HELD | STAT_READY), STAT_HELD);
    assert_eq!(rig.read(CTRL), CTRL_RUN);
    assert_eq!(rig.read(BULK_OUT), 0);
    assert_eq!(rig.read(IPEND) & I_STAT, I_STAT);

    // And let go again: a second start-up.
    rig.sim.set(rig.hold, bit(false));
    assert!(rig.until(20_000, |r| r.value("u_core.line_idle") != 0));
    assert_eq!(rig.phy.pin_resets, 2);
    host.bus_reset(&mut rig, 400);
    assert_eq!(
        model::setup(&mut rig, 0, &[0; 8]),
        Some(Answer::Handshake(PID_ACK))
    );
    assert!(rig.problems.is_empty(), "{:?}", rig.problems);
}

// ---------------------------------------------------------------------------
// What crosses
// ---------------------------------------------------------------------------

/// The crossing analysis of the block at its defaults, against the list in
/// `ip/usb/usb_device_regs/README.md`.
///
/// It proves the four synchronisers: a flip-flop taking a signal of the
/// other clock with nothing before it and one flip-flop after. The two held
/// words it reports as unsynchronised, which is what they are — what
/// makes them safe is *when* they are taken, an enable the analysis does
/// not follow (`src/timing/cdc.rs`, "Not modelled") — so this test holds
/// them to being exactly those two words and nothing else, and
/// `the_crossing_at_unrelated_clock_ratios` is what runs them.
#[cfg(all(feature = "synth", feature = "timing"))]
#[test]
fn the_crossings_are_the_ones_the_readme_lists() {
    use reticle::diag::Diagnostics;
    use reticle::ir::hier::FlattenOptions;
    use reticle::synth::{SynthOptions, run as synth_run};
    use reticle::timing::cdc::{CrossingKind, analyze_cdc_with};
    use reticle::timing::graph::flatten_for_timing;
    use reticle::timing::sta::TimingSpec;

    let mut design = model::elaborate_top(SOURCES, "usb_device_regs", &[], &[]);
    let id = design.top.expect("a top");
    design
        .flatten(id, &FlattenOptions::default())
        .unwrap_or_else(|d| panic!("the block does not flatten: {}", d.len()));
    design.remove_unused_modules(id);
    let id = design.top.expect("the top survives");
    let mut diags = Diagnostics::new();
    synth_run(&mut design, &SynthOptions::default(), &mut diags);
    assert!(!diags.has_errors(), "the block does not synthesise");
    let module = flatten_for_timing(&design, id).expect("a flat module");
    let report = analyze_cdc_with(&module, &TimingSpec::default());
    let cells = |names: &[String]| names.join(", ");
    let mut synchronisers = Vec::new();
    let mut held = Vec::new();
    for crossing in &report.crossings {
        let pair = (cells(&crossing.source_cells), cells(&crossing.dest_cells));
        match crossing.kind {
            CrossingKind::Synchroniser { depth: 2 } => synchronisers.push(pair),
            CrossingKind::Unsynchronised => held.push(pair),
            // The three single bits that go the same way, grouped as if
            // they were one value: they are not, nothing reads them
            // together (no reconvergence, below), and each is one of the
            // synchronisers above.
            CrossingKind::GrayBus { bits: 3, .. } => assert_eq!(
                pair.0,
                "crossed.u_xing.b_tgl$ff, u_core.irq_data_q$ff, u_core.irq_state_q$ff",
                "{}",
                report.render()
            ),
            _ => panic!("a crossing nobody listed:\n{}", report.render()),
        }
    }
    synchronisers.sort();
    held.sort();
    let named = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    };
    assert_eq!(
        synchronisers,
        named(&[
            (
                "crossed.u_xing.a_tgl$ff",
                "crossed.u_xing.u_fwd.stage1_q$ff"
            ),
            (
                "crossed.u_xing.b_tgl$ff",
                "crossed.u_xing.u_back.stage1_q$ff"
            ),
            ("u_core.irq_data_q$ff", "crossed.u_irq_data.stage1_q$ff"),
            ("u_core.irq_state_q$ff", "crossed.u_irq_state.stage1_q$ff"),
        ]),
        "{}",
        report.render()
    );
    assert_eq!(
        held,
        named(&[
            ("crossed.u_xing.a_hold$ff", "crossed.u_xing.b_req$ff"),
            ("u_core.r_rdata$ff", "crossed.u_xing.a_ans$ff"),
        ]),
        "{}",
        report.render()
    );
    assert!(report.reconvergences.is_empty(), "{}", report.render());
}
