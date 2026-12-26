//! The console bridge, `testdata/fpga/cynthion/smartcard_console.v`: its HDL
//! testbenches run so CI runs them, and its pin map held to its ports.
//!
//! The console is the MCU-flash bridge (`smartcard_serial_mcu.v`, whose
//! responder and control block are tested in `fpga_mcu_bridge.rs` and reused
//! here unmodified) with a display receiver, two button lines and a line
//! monitor added, on a different set of header pins. Four things are held:
//!
//!   * `smartcard_console_ctrl_tb.v` drives the vendor pipe: the old records
//!     answered as before behind the new demultiplexer, and the new ones —
//!     frames, buttons, the line monitor, the display's status — with a bus
//!     reset in the middle of a frame;
//!   * `smartcard_console_tb.v` drives the whole core with a model card on the
//!     contact and a model SPI master on the display bus, and checks every
//!     clock that nothing is driven into a card whose supply is off;
//!   * the constraints file names every pad of the top level exactly once and
//!     puts a pull-up on the card's I/O and nowhere else;
//!   * mapped onto the part, every pad that goes to the card is the kind of
//!     buffer its wire needs: the ones this end may let go of can be let go of.
//!
//! **What none of this shows** is that the design works on a part. The models
//! are ideal, the USB device is not in either testbench, and the pin map test
//! proves the file is complete and consistent, not that a header pin is the
//! ball the file says — only a signal through it shows that.
//!
//! Each testbench prints one PASS line, which is what these tests assert. They
//! skip when `testdata/` or `ip/` is not in this copy of the crate, the way
//! the other testbench-driven tests here do.

#![cfg(all(feature = "verilog", feature = "sim"))]

use reticle::diag::Diagnostics;
use reticle::sim::{SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

/// What the core is made of, without its testbench and without the USB
/// device: the two files of the console and the blocks they instantiate.
const CORE_SOURCES: [&str; 11] = [
    "testdata/fpga/cynthion/smartcard_console.v",
    "testdata/fpga/cynthion/smartcard_console_ctrl.v",
    "testdata/fpga/cynthion/smartcard_serial.v",
    "testdata/fpga/cynthion/smartcard_mcu_resp.v",
    "testdata/fpga/cynthion/smartcard_mcu_ctrl.v",
    "ip/bus/iso7816_uart/rtl/iso7816_uart.v",
    "ip/memory/fifo_sync/rtl/fifo_sync.v",
    "ip/memory/ram_wrapper/rtl/ram_sdp.v",
    "ip/bus/spi_display_rx/rtl/spi_display_rx.v",
    "ip/video/ssd1306_slave/rtl/ssd1306_slave.v",
    "ip/util/cdc_sync/rtl/cdc_sync.v",
];

/// The USB device the top level instantiates beside the core.
#[cfg(feature = "fpga")]
const USB_SOURCES: [&str; 6] = [
    "testdata/fpga/cynthion/usb_cdc_vendor.v",
    "ip/usb/usb_cdc_acm/rtl/usb_cdc_req.v",
    "ip/usb/usb_cdc_acm/rtl/usb_cdc_acm.v",
    "ip/usb/usb_cdc_acm/rtl/usb_cdc_acm_ulpi.v",
    "ip/usb/usb_device_ulpi/rtl/usb_ulpi_link.v",
    "ip/usb/usb_device_fs/rtl/usb_ctrl_ep.v",
];

/// The constraints that are the console's wiring.
#[cfg(feature = "fpga")]
const RCF: &str = "testdata/fpga/cynthion/smartcard_console.rcf";

/// The whole console elaborated, with its constraints file read: the design,
/// the file's text and its id in `map`. `None`, having said why, when a
/// source is not in this copy of the crate.
#[cfg(feature = "fpga")]
fn console(
    map: &mut SourceMap,
    diags: &mut Diagnostics,
) -> Option<(
    reticle::ir::design::Design,
    String,
    reticle::source::SourceId,
)> {
    let mut files = Vec::new();
    for name in CORE_SOURCES.iter().chain(USB_SOURCES.iter()) {
        let Ok(text) = std::fs::read_to_string(name) else {
            eprintln!("skipped: `{name}` is not in this copy of the crate");
            return None;
        };
        let id = map.add(*name, &text).expect("fits");
        files.push(parse_source(
            map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            diags,
        ));
    }
    let Ok(rcf) = std::fs::read_to_string(RCF) else {
        eprintln!("skipped: `{RCF}` is not in this copy of the crate");
        return None;
    };
    let rcf_file = map.add(RCF, &rcf).expect("fits");
    let refs: Vec<_> = files.iter().collect();
    let opts = ElabOptions::new(Dialect::Verilog2005).with_top("smartcard_console");
    let design = elaborate(&refs, &opts, diags).expect("the console elaborates");
    Some((design, rcf, rcf_file))
}

/// Elaborates the sources (the testbench first), runs to `$finish`, and
/// returns what it printed. `None` when a source is missing from this crate.
fn run_tb(top: &str, sources: &[&str]) -> Option<String> {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for name in sources {
        let text = match std::fs::read_to_string(name) {
            Ok(t) => t,
            Err(_) => {
                eprintln!("skipped: `{name}` is not in this copy of the crate");
                return None;
            }
        };
        let id = map.add(*name, &text).expect("fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    let refs: Vec<_> = files.iter().collect();
    let mut opts = ElabOptions::new(Dialect::Verilog2005);
    opts.top = Some(top.to_string());
    let design = elaborate(&refs, &opts, &mut diags).expect("the testbench elaborates");
    assert!(!diags.has_errors(), "{}", diags.render(&map));

    let mut sim = Simulator::new(&design, SimOptions::default()).expect("it simulates");
    sim.run();
    assert!(sim.finished(), "`{top}` did not reach `$finish`");
    Some(sim.output().to_string())
}

/// The vendor pipe: `vendor_split` in front of the unmodified `mcu_ctrl` and
/// the new `console_ctrl`.
///
/// **Would catch**: the old records answered differently behind the split
/// (the CRC is the value Python's `zlib.crc32` gives), a record of one block
/// let into the middle of a record of the other, a field of LINES or
/// DISPLAY_STATUS out of place, a frame sent from the live display memory
/// rather than the copy, a press outliving its time, the card or a bus reset,
/// a spare pad joined to VCC or taken off it while VCC is up.
/// **Would not catch**: anything about USB packets — the testbench drives byte
/// streams — or about the real display blocks, which it models with an array.
#[test]
fn the_vendor_records_hold_behind_the_split() {
    let Some(out) = run_tb(
        "smartcard_console_ctrl_tb",
        &[
            "testdata/fpga/cynthion/smartcard_console_ctrl_tb.v",
            "testdata/fpga/cynthion/smartcard_console_ctrl.v",
            "testdata/fpga/cynthion/smartcard_mcu_ctrl.v",
            "ip/memory/fifo_sync/rtl/fifo_sync.v",
            "ip/memory/ram_wrapper/rtl/ram_sdp.v",
        ],
    ) else {
        return;
    };
    assert_eq!(
        out.as_str(),
        "PASS: the old records are unchanged behind the split, and frames, buttons, the monitor, the trace, the gang and a bus reset all hold\n",
        "`smartcard_console_ctrl_tb.v` disagrees with `smartcard_console_ctrl.v`"
    );
}

/// The whole core, with a model card and a model display master.
///
/// **Would catch**: a block wired to the wrong signal — the flash answer not
/// reaching the contact, the display memory read through the wrong port, the
/// display blocks counting a byte clocked in before the card runs, a monitor
/// line in the wrong place — and, checked every clock, the clock, the reset,
/// the contact or a button line being driven while the supply is off.
/// **Would not catch**: anything electrical. The model card never errs and a
/// pull-up here is a wire, so this says nothing about whether one pad can
/// feed the card, about rise times, or about the display bus's real rate.
#[test]
fn the_console_core_holds_from_the_contact_to_the_records() {
    let mut sources = vec!["testdata/fpga/cynthion/smartcard_console_tb.v"];
    sources.extend(CORE_SOURCES);
    let Some(out) = run_tb("smartcard_console_tb", &sources) else {
        return;
    };
    assert_eq!(
        out.as_str(),
        "PASS: the card path, the flash answer, a drawn frame, the monitor, the trace, both buttons, the gang and the power order all hold\n",
        "`smartcard_console_tb.v` disagrees with `smartcard_console.v`"
    );
}

/// **The constraints file is the wiring, so it is held to the design**: every
/// pad of `smartcard_console` is given a ball exactly once, no ball is given
/// twice, nothing names a port the design does not have, and the one pull-up
/// is on the card's I/O.
///
/// The design names its ports by function and this file alone says where they
/// are, so that moving a wire is an edit to one line. That makes this the
/// place a slip goes: a port left out is a pad the tools place wherever they
/// like, and a ball written twice is two functions on one header pin.
///
/// The pull-up is held because of what it would do elsewhere. The card's
/// supply is a pad of this part, and a pull-up on any other line to the card
/// is a path from 3.3 V into a card whose supply is off — through that pin's
/// protection diode and into the supply rail, which is how a card that was
/// turned off stays half on. The contact's own pull-up is safe only because
/// the sequencer pulls the line low whenever the supply is down, which
/// `smartcard_console_tb.v` checks every clock.
///
/// **Would catch**: a port or a bit of one missing from the file, a duplicated
/// ball, a line left behind after a port was renamed, a pull-up added to a
/// button or display line. **Would not catch**: a function on the wrong ball.
/// Which ball is which header pin is quoted from the board's platform file
/// and no test here can measure it, and which pin the far side is soldered to
/// is not in this repository at all. So this test deliberately does **not**
/// pin the balls: it must stay green when a wire is moved.
#[test]
#[cfg(feature = "fpga")]
fn the_pin_map_gives_every_pad_one_ball() {
    use reticle::fpga::Constraints;
    use reticle::ir::design::PortDir;
    use std::collections::BTreeMap;

    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let Some((design, rcf, rcf_file)) = console(&mut map, &mut diags) else {
        return;
    };
    let constraints = Constraints::parse(&rcf, rcf_file, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));

    // Every pad the design has, as the file would name it.
    let top = design.module(design.top.expect("a top level"));
    let mut pads: BTreeMap<String, PortDir> = BTreeMap::new();
    for port in &top.ports {
        let width = top.nets[port.net]
            .ty
            .width()
            .expect("a port is a vector of bits");
        if width == 1 {
            pads.insert(port.name.as_str().to_owned(), port.dir);
        } else {
            for bit in 0..width {
                pads.insert(format!("{}[{bit}]", port.name), port.dir);
            }
        }
    }
    assert_eq!(
        pads.len(),
        36,
        "the console has 36 pads: the clock, 4 to the card, 4 from the display, 2 buttons, \
         6 spares, 13 to the transceiver and 6 lamps"
    );

    let mut balls: BTreeMap<&str, String> = BTreeMap::new();
    let mut placed: BTreeMap<String, &str> = BTreeMap::new();
    for pin in &constraints.pins {
        let signal = pin.signal();
        assert!(
            pads.contains_key(&signal),
            "`{RCF}` places `{signal}`, which is not a pad of the design"
        );
        if let Some(other) = balls.insert(pin.pin.as_str(), signal.clone()) {
            panic!(
                "`{RCF}` puts both `{other}` and `{signal}` on ball {}",
                pin.pin
            );
        }
        if let Some(ball) = placed.insert(signal.clone(), pin.pin.as_str()) {
            panic!(
                "`{RCF}` places `{signal}` twice, on {ball} and on {}",
                pin.pin
            );
        }
        let pulled = pin.io.pullup == Some(true)
            || pin.io.pulldown == Some(true)
            || pin.io.keeper == Some(true);
        assert_eq!(
            pulled,
            signal == "card_io",
            "`{signal}`: the card's I/O carries the only pull at this end, and it is a pull-up"
        );
        assert_eq!(
            pin.io.io_standard.as_deref(),
            Some("LVCMOS33"),
            "`{signal}` is not a 3.3 V pad"
        );
    }
    for (pad, dir) in &pads {
        assert!(
            placed.contains_key(pad),
            "`{RCF}` gives `{pad}` no ball, so the tools would put it wherever they liked"
        );
        // What may ever drive a line to the card: the supply, the reset and
        // the clock as outputs; the contact, the two buttons and the spare
        // pads as pads that are released; and the display bus, which only
        // listens while the card has power and is held low, if the host asks
        // (OFF_HOLD), while it has none.
        let want = match pad.as_str() {
            "card_vcc" | "card_rst" | "card_clk" => Some(PortDir::Out),
            "card_io" | "btn_left" | "btn_right" => Some(PortDir::InOut),
            p if p.starts_with("spare") => Some(PortDir::InOut),
            p if p.starts_with("spi_") => Some(PortDir::InOut),
            _ => None,
        };
        if let Some(want) = want {
            assert_eq!(
                *dir, want,
                "`{pad}` has the wrong direction for what it is wired to"
            );
        }
    }
}

/// **Mapped onto the part, a pad this end must be able to let go of is a
/// buffer with an enable**, and so is each line of the display bus.
///
/// This flow gives an `inout` port that nothing releases an *output-only*
/// buffer, which drives at all times, and says so in a warning. On this
/// design that warning would be a line held against a card: a button line
/// fighting the real button, or a spare pad driving whatever was wired to it
/// as a sense. So the mapped netlist is read, pad by pad:
///
///   * the supply, the reset and the clock are outputs;
///   * the contact, both buttons and the six spare pads are bidirectional
///     with a tri-state net of their own;
///   * the four display wires are inputs, so nothing can drive them;
///   * the contact carries the pull-up and no other pad carries any;
///   * what each of those buffers drives when it does drive: the contact a
///     constant zero, which is what open drain means; a spare pad the very
///     net the VCC pad is driven from; LEFT a one and RIGHT a zero, the two
///     press levels `docs/card-bench.md`'s wiring table states.
///
/// **Would catch**: a tri-state lost between the source and the buffer — an
/// `assign spare0 = card_vcc;`, a conditional the flow stopped recognising —
/// a display wire turned into an output, the pull-up dropped or spread, the
/// contact given something other than zero to drive, a spare pad driven
/// from anything but VCC, a press level turned over by a changed default.
/// **Would not catch**: an enable of the wrong sense or the wrong net. That
/// the enable is the *right* signal is what the testbenches hold of the
/// core's outputs; that the buffer honours it is the contact's own history,
/// which has carried a card through this same construct on a part.
#[test]
#[cfg(feature = "fpga")]
fn every_pad_to_the_card_is_the_buffer_its_wire_needs() {
    use reticle::fpga::{Constraints, FpgaOptions, synthesize_for, target};

    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let Some((mut design, rcf, rcf_file)) = console(&mut map, &mut diags) else {
        return;
    };
    let top = design.top.expect("a top level");
    let device = target("ecp5-12f-CABGA256").expect("the device file describes this part");
    let mut constraints = Constraints::parse(&rcf, rcf_file, &mut diags);
    constraints.merge_attrs(&design, top, &mut diags);
    synthesize_for(
        &mut design,
        top,
        device,
        &constraints,
        &FpgaOptions::default(),
        &mut diags,
    )
    .expect("it maps onto the device");
    let said = diags.render(&map);
    assert!(!diags.has_errors(), "{said}");
    assert!(
        !said.contains("output-only buffer"),
        "an `inout` port was given a buffer that drives at all times:\n{said}"
    );

    let text = design.to_text();
    let pad = |name: &str| -> &str {
        let cell = format!("cell {name}$io0 ");
        text.lines()
            .find(|line| line.trim_start().starts_with(&cell))
            .unwrap_or_else(|| panic!("`{name}` has no IO buffer in the mapped netlist"))
    };
    for name in ["card_vcc", "card_rst", "card_clk"] {
        let cell = pad(name);
        assert!(
            cell.contains("DIR=\"OUTPUT\""),
            "`{name}` is not an output: {cell}"
        );
        assert!(!cell.contains("PULLMODE"), "`{name}` has a pull: {cell}");
    }
    // The display bus is listened to, and held low while the card is off if
    // the host asks (OFF_HOLD): pads that can be released, like the buttons.
    for name in [
        "spi_sclk",
        "spi_mosi",
        "spi_dc",
        "spi_cs_n",
        "card_io",
        "btn_left",
        "btn_right",
        "spare0",
        "spare1",
        "spare2",
        "spare3",
        "spare4",
        "spare5",
    ] {
        let cell = pad(name);
        assert!(
            cell.contains("DIR=\"BIDIR\""),
            "`{name}` cannot be released: {cell}"
        );
        assert!(
            cell.contains(&format!("T=%{name}$oe")),
            "`{name}` has no tri-state net of its own: {cell}"
        );
        assert_eq!(
            cell.contains("PULLMODE=\"UP\""),
            name == "card_io",
            "the contact carries the pull-up and nothing else does: {cell}"
        );
    }

    // What a pad drives while it drives. A buffer's data is the net
    // `<port>$drive`, and the netlist says what that net is in one line.
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let driven = |name: &str| -> (usize, &str) {
        let start = format!("assign %{name}$drive = ");
        lines
            .iter()
            .enumerate()
            .find_map(|(at, line)| line.strip_prefix(start.as_str()).map(|value| (at, value)))
            .unwrap_or_else(|| panic!("nothing says what `{name}` drives"))
    };
    assert_eq!(
        driven("card_io").1,
        "1'd0",
        "the contact is open drain: pulled low or released, never driven high"
    );
    for name in ["spi_sclk", "spi_mosi", "spi_dc", "spi_cs_n"] {
        assert_eq!(
            driven(name).1,
            "1'd0",
            "`{name}` is held low or released, never driven high"
        );
    }
    // The hold. A buffer's `T` is one to release, and the display clock's is
    // one lookup table of VCC and OFF_HOLD: 0xBBBB is zero for OFF_HOLD
    // without VCC and one for the other three, so the six lines are driven
    // only while the host has asked AND the card has no supply. The other
    // three pads of the bus share that net.
    let hold_t = lines
        .iter()
        .find(|line| line.ends_with("-> (Z=%spi_sclk$oe)"))
        .expect("the display clock's release is one lookup table");
    assert!(
        hold_t.contains("INIT=16'd48059")
            && hold_t.contains(r#"(A={%"core.console.off_hold", %"core.seq.vcc_r"}[0:0]"#),
        "the hold is not `OFF_HOLD and not VCC`: {hold_t}"
    );
    for name in ["spi_mosi", "spi_dc", "spi_cs_n"] {
        assert!(
            lines.contains(&format!("assign %{name}$oe = %spi_sclk$oe").as_str()),
            "`{name}` is not released with the display clock"
        );
    }
    // LEFT is driven low by the hold and high by a press, so what it drives
    // is the hold's release itself: zero while held, one otherwise.
    assert_eq!(
        driven("btn_left").1,
        "%spi_sclk$oe",
        "LEFT is low while held and high for a press"
    );
    assert_eq!(
        driven("btn_right").1,
        "1'd0",
        "a RIGHT press drives the line low"
    );
    // The VCC pad's own net, as the top level has it: the nearest
    // `assign %card_vcc` above the spare pads' lines and in the same module.
    let (first_spare, _) = driven("spare0");
    let vcc = lines[..first_spare]
        .iter()
        .rev()
        .take_while(|line| !line.starts_with("module "))
        .find_map(|line| line.strip_prefix("assign %card_vcc = "))
        .expect("the top level says what `card_vcc` is");
    for name in ["spare0", "spare1", "spare2", "spare3", "spare4", "spare5"] {
        assert_eq!(
            driven(name).1,
            vcc,
            "`{name}`, when it is ganged, must carry the sequencer's VCC and nothing else"
        );
    }
}
