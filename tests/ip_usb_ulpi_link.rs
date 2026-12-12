//! `usb_ulpi_link`'s pull-up under a signal, and its VBUS and LineState
//! outputs, against a model of a ULPI transceiver.
//!
//! `tests/ip_library.rs` holds the Link's packets to a transceiver model
//! at the pair, and that is where its receive and transmit paths are
//! proved. What is here is only what `SOFT_CONNECT` and the three ports
//! beside it added: which registers are written and when, that a host
//! sees a device exactly while `connect` is high, and what `vbus_state`
//! and `linestate` say. The transceiver is `tests/ulpi_device_phy`, whose
//! header says what it models and what it does not.
//!
//! | Test | What it asserts | What it would not catch |
//! |------|-----------------|--------------------------|
//! | `the_packet_arithmetic_matches_the_specification` | the model's CRC5 and CRC16 against the values USB 2.0 fixes | anything about the HDL |
//! | `without_soft_connect_the_start_up_is_what_it_was` | `SOFT_CONNECT = 0` with `connect` low: 65h, 00h, 45h and the pull-up on | a change in how long any of it takes |
//! | `a_link_told_not_to_connect_starts_without_the_pull_up` | 69h, 00h, 49h, `phy_ready`, no pull-up, no bus reset called on the SE0 of an empty pair, one LineState read and not `LINE_TRIES` of them | whether OpMode 01 detaches a given part: Table 41 is quoted, not measured |
//! | `connect_attaches_and_detaches_with_one_write_each` | 45h on the rise and 49h on the fall, nothing else written, J and then SE0 on `linestate`, a bus reset seen while attached and none called after the detach | a host's view of how fast the pull-up goes |
//! | `a_write_the_transceiver_interrupts_is_made_again` | a receive command in the middle of the attach write: the write is repeated and the pull-up comes on | an interruption in every one of its cycles (two are tried) |
//! | `vbus_is_reported_from_the_start_up_on` | `vbus_state` is the transceiver's before anything changes, then each of the four values as it changes, attached or not | a transceiver that sends no receive command after its reset |
//! | `a_detach_that_keeps_the_old_line_is_caught` | the test above fails on a Link that goes on believing the pair after a detach | |
//!
//! ```console
//! cargo test --test ip_usb_ulpi_link
//! ```

#![cfg(all(feature = "verilog", feature = "sim"))]

use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::{NetHandle, SimOptions, Simulator};

#[path = "ulpi_device_phy/mod.rs"]
mod model;
use model::{LinkOut, Phy, REG_FUNC_CTRL, REG_OTG_CTRL};

const SOURCES: &[&str] = &["ip/usb/usb_device_ulpi/rtl/usb_ulpi_link.v"];

/// The waits in tens of clocks, where a board has thousands: every
/// ordering is kept and no duration is checked.
const FAST: &[(&str, &str)] = &[
    ("RESET_CYCLES", "20"),
    ("SE0_CYCLES", "30"),
    ("LINE_TRIES", "400"),
];

fn design(soft: &str, faults: &[(&str, &str)]) -> Design {
    let mut params = FAST.to_vec();
    params.push(("SOFT_CONNECT", soft));
    model::elaborate_top(SOURCES, "usb_ulpi_link", &params, faults)
}

const HALF: u64 = 500;

fn bit(value: bool) -> Logic {
    Logic::from_bool(value)
}

struct Rig<'d> {
    sim: Simulator<'d>,
    clk: NetHandle,
    dir: NetHandle,
    nxt: NetHandle,
    data_in: NetHandle,
    data_out: NetHandle,
    data_oe: NetHandle,
    stp: NetHandle,
    rst_out: NetHandle,
    connect: NetHandle,
    phy: Phy,
    /// Clocks `bus_reset` was high.
    resets: u64,
}

impl<'d> Rig<'d> {
    /// The Link held in reset, `connect` as given.
    fn new(design: &'d Design, connect: bool) -> Rig<'d> {
        let sim = Simulator::new(design, SimOptions::default()).unwrap_or_else(|d| {
            panic!("usb_ulpi_link cannot be simulated: {} problem(s)", d.len())
        });
        let pin = |name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path)
                .unwrap_or_else(|| panic!("no net `{path}` in the simulation"))
        };
        let rst_n = pin("rst_n");
        let tied: Vec<(NetHandle, u32)> = [
            ("tx_start", 1),
            ("tx_pid", 4),
            ("tx_with_data", 1),
            ("tx_len", 7),
            ("tx_byte", 8),
        ]
        .iter()
        .map(|(name, width)| (pin(name), *width))
        .collect();
        let mut rig = Rig {
            clk: pin("clk"),
            dir: pin("ulpi_dir"),
            nxt: pin("ulpi_nxt"),
            data_in: pin("ulpi_data_i"),
            data_out: pin("ulpi_data_o"),
            data_oe: pin("ulpi_data_oe"),
            stp: pin("ulpi_stp"),
            rst_out: pin("ulpi_rst_n"),
            connect: pin("connect"),
            phy: Phy::new(),
            resets: 0,
            sim,
        };
        for (net, width) in tied {
            rig.sim.set(net, Logic::from_u64(0, width));
        }
        rig.sim.set(rig.clk, bit(false));
        rig.sim.set(rig.dir, bit(false));
        rig.sim.set(rig.nxt, bit(false));
        rig.sim.set(rig.data_in, Logic::from_u64(0, 8));
        rig.sim.set(rig.connect, bit(connect));
        rig.sim.set(rst_n, bit(false));
        rig.sim.run_for(HALF);
        for _ in 0..2 {
            rig.sim.run_for(HALF);
            rig.sim.set(rig.clk, bit(true));
            rig.sim.run_for(HALF);
            rig.sim.set(rig.clk, bit(false));
        }
        rig.sim.set(rst_n, bit(true));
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

    fn get(&self, net: NetHandle) -> u64 {
        self.sim
            .get(net)
            .to_u64()
            .unwrap_or_else(|| panic!("`{}` holds x or z", self.sim.net_name(net)))
    }

    fn cycle(&mut self) {
        self.sim.set(self.dir, bit(self.phy.dir));
        self.sim.set(self.nxt, bit(self.phy.nxt));
        self.sim
            .set(self.data_in, Logic::from_u64(u64::from(self.phy.data), 8));
        self.sim.run_for(HALF);
        let link = LinkOut {
            data: (self.get(self.data_out) & 0xFF) as u8,
            oe: self.get(self.data_oe) != 0,
            stp: self.get(self.stp) != 0,
            rst_n: self.get(self.rst_out) != 0,
        };
        if self.value("bus_reset") != 0 {
            self.resets += 1;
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

    fn until(&mut self, limit: u64, done: impl Fn(&Rig<'d>) -> bool) -> bool {
        for _ in 0..limit {
            if done(self) {
                return true;
            }
            self.cycle();
        }
        done(self)
    }

    fn ready(&mut self) {
        assert!(
            self.until(20_000, |r| r.value("phy_ready") != 0),
            "the transceiver was never configured; it was written {:02x?}",
            self.phy.writes
        );
    }

    fn set_connect(&mut self, connect: bool) {
        self.sim.set(self.connect, bit(connect));
    }

    fn assert_clean(&self) {
        assert!(
            self.phy.problems.is_empty(),
            "the bus was misused:\n  {}",
            self.phy.problems.join("\n  ")
        );
    }
}

#[test]
fn the_packet_arithmetic_matches_the_specification() {
    model::packet_arithmetic();
}

/// `SOFT_CONNECT = 0` is the Link every device in the library had before
/// the port existed, and `connect` low must not move it.
#[test]
fn without_soft_connect_the_start_up_is_what_it_was() {
    let design = design("0", &[]);
    let mut rig = Rig::new(&design, false);
    rig.ready();
    assert_eq!(
        rig.phy.writes,
        vec![
            (REG_FUNC_CTRL, 0x65),
            (REG_OTG_CTRL, 0x00),
            (REG_FUNC_CTRL, 0x45)
        ]
    );
    assert!(rig.phy.pulled_up());
    rig.run(200);
    assert_eq!(rig.value("linestate"), 0b01, "the pair is at J");
    rig.set_connect(true);
    rig.run(200);
    rig.set_connect(false);
    rig.run(200);
    assert_eq!(rig.phy.writes.len(), 3, "nothing more is written");
    assert_eq!(rig.phy.pin_resets, 1);
    rig.assert_clean();
}

#[test]
fn a_link_told_not_to_connect_starts_without_the_pull_up() {
    let design = design("1", &[]);
    let mut rig = Rig::new(&design, false);
    rig.ready();
    assert_eq!(
        rig.phy.writes,
        vec![
            (REG_FUNC_CTRL, 0x69),
            (REG_OTG_CTRL, 0x00),
            (REG_FUNC_CTRL, 0x49)
        ]
    );
    assert!(!rig.phy.pulled_up());
    // One read of LineState, where an attached start-up re-reads SE0 up
    // to LINE_TRIES times: each is a dozen clocks, and 400 of them would
    // be thousands.
    assert!(
        rig.phy.now < 400,
        "the start-up took {} clocks with nothing to wait for",
        rig.phy.now
    );
    rig.run(500);
    assert_eq!(rig.value("linestate"), 0b00);
    assert_eq!(rig.value("line_idle"), 0);
    assert_eq!(rig.resets, 0, "SE0 with no pull-up is not a bus reset");
    assert_eq!(rig.phy.writes.len(), 3);
    rig.assert_clean();
}

/// The story `a_detach_that_keeps_the_old_line_is_caught` runs again on a
/// broken Link.
fn attach_and_detach(design: &Design) -> Result<(), String> {
    let mut rig = Rig::new(design, false);
    rig.ready();
    let before = rig.phy.writes.len();

    rig.set_connect(true);
    if !rig.until(2000, |r| r.value("line_idle") != 0) {
        return Err("the pair never reached J after connect rose".into());
    }
    if rig.phy.writes[before..] != [(REG_FUNC_CTRL, 0x45)] {
        return Err(format!(
            "attaching wrote {:02x?}",
            &rig.phy.writes[before..]
        ));
    }
    if rig.value("linestate") != 0b01 {
        return Err("linestate is not J while attached".into());
    }

    // A host resets the bus, and the Link says so for as long as it lasts.
    rig.phy.host_se0 = true;
    rig.run(300);
    if rig.value("bus_reset") == 0 {
        return Err("SE0 from a host was not called a bus reset".into());
    }
    rig.phy.host_se0 = false;
    rig.run(100);
    if rig.value("bus_reset") != 0 {
        return Err("the bus reset outlived the SE0".into());
    }

    rig.resets = 0;
    rig.set_connect(false);
    rig.run(600);
    if rig.phy.writes[before..] != [(REG_FUNC_CTRL, 0x45), (REG_FUNC_CTRL, 0x49)] {
        return Err(format!(
            "detaching wrote {:02x?}",
            &rig.phy.writes[before..]
        ));
    }
    if rig.phy.pulled_up() {
        return Err("the pull-up is still on".into());
    }
    if rig.value("linestate") != 0b00 {
        return Err("linestate is not SE0 after the detach".into());
    }
    if rig.resets != 0 {
        return Err(format!(
            "a bus reset was called for {} clocks on a pair nobody is on",
            rig.resets
        ));
    }
    if rig.value("phy_ready") == 0 {
        return Err("phy_ready fell with the detach".into());
    }
    if rig.phy.pin_resets != 1 {
        return Err("the reset pin was used again".into());
    }
    if !rig.phy.problems.is_empty() {
        return Err(rig.phy.problems.join("; "));
    }
    Ok(())
}

#[test]
fn connect_attaches_and_detaches_with_one_write_each() {
    attach_and_detach(&design("1", &[])).unwrap_or_else(|e| panic!("{e}"));
}

/// The Link that goes on believing what the pair was before the detach
/// calls the SE0 of an empty socket a bus reset, and the story says so.
#[test]
fn a_detach_that_keeps_the_old_line_is_caught() {
    let broken = design(
        "1",
        &[(
            "if (!attached)                   seen_line <= 1'b0;\n            else if",
            "if",
        )],
    );
    let error = attach_and_detach(&broken).expect_err("the broken Link passed");
    assert!(error.contains("a bus reset was called"), "{error}");
}

/// A transceiver may take the bus in any cycle, and a register write it
/// interrupts was not made (ULPI 1.1 §3.8.3.1).
#[test]
fn a_write_the_transceiver_interrupts_is_made_again() {
    let design = design("1", &[]);
    let mut interrupted = 0;
    for late in [1, 2] {
        let mut rig = Rig::new(&design, false);
        rig.ready();
        rig.run(50);
        let before = rig.phy.writes.len();
        rig.set_connect(true);
        // The command is on the bus a clock after `connect`; VBUS moving
        // now is a receive command in the middle of the write.
        rig.run(late);
        rig.phy.vbus = 0b10;
        assert!(
            rig.until(2000, |r| r.value("line_idle") != 0),
            "interrupted {late} clocks in, the attach was never made: {:02x?}",
            &rig.phy.writes[before..]
        );
        assert!(rig.phy.pulled_up());
        assert_eq!(rig.value("vbus_state"), 0b10);
        rig.assert_clean();
        interrupted += rig.phy.interrupted;
    }
    assert!(
        interrupted > 0,
        "neither receive command came while the write's command was on the bus"
    );
}

#[test]
fn vbus_is_reported_from_the_start_up_on() {
    let design = design("1", &[]);
    let mut rig = Rig::new(&design, false);
    rig.phy.vbus = 0b11;
    rig.ready();
    // Nothing has changed since the transceiver's reset: what the Link
    // knows it knows from the receive command sent after it.
    assert_eq!(rig.value("vbus_state"), 0b11);
    for (connect, vbus) in [
        (false, 0b00),
        (false, 0b01),
        (true, 0b10),
        (true, 0b11),
        (true, 0b00),
    ] {
        rig.set_connect(connect);
        rig.phy.vbus = vbus;
        rig.run(300);
        assert_eq!(
            rig.value("vbus_state"),
            u64::from(vbus),
            "connect {connect}"
        );
    }
    rig.assert_clean();
}
