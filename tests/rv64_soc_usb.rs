//! `usb_device_regs` under a processor: `examples/rv64_soc`'s core running
//! the device stack of `examples/rv64_soc/sw` in C, enumerated as a serial
//! port and sent bytes by the host model of `tests/ulpi_device_phy`.
//!
//! `tests/ip_usb_device_regs.rs` holds the controller to the rules of the
//! bus with a test writing its registers. This is the other half: that the
//! registers are enough for **software** to be a device with, from
//! interrupts, at a processor's pace and through the crossing between the
//! processor's clock and the transceiver's.
//!
//! | Test | What it asserts | What it needs | What it would not catch |
//! |------|-----------------|---------------|--------------------------|
//! | `the_packet_arithmetic_matches_the_specification` | the model's CRCs against the values USB 2.0 fixes | nothing | anything about the HDL |
//! | `the_core_is_a_serial_port` | `sw/usb_serial.c` on the core, in `testdata/ip/usb_device_regs/soc/rv64_soc_usb.v`: a host's enumeration (the device descriptor at address 0, a second reset, SET_ADDRESS, the descriptors again, the configuration whole, two strings, SET_CONFIGURATION), the standard requests around it (GET_STATUS, a request nobody knows stalled, an endpoint halted and cleared), the class's three (the line coding read, set and read back, the control lines), NAK on the notification endpoint, three packets of bytes out and back with the case of their letters exchanged, every answer inside ULPI's window, both interrupt lines taken, and the console's account of it | a RISC-V GCC, or clang with `ld.lld` | a real host's driver binding: the model is a host written from the same specification as the stack; anything electrical |
//!
//! ```console
//! cargo test --features ip,verilog,sim --test rv64_soc_usb -- --nocapture
//! ```
//!
//! The system is on the compiled engine with two clocks the test drives,
//! 317 ticks a half period for the processor and 500 for the transceiver,
//! so the ratio is nothing in particular. The waits the Link's start-up
//! has are shortened as in the other USB tests (the parameters of the
//! top), and no other duration is.

#![cfg(all(feature = "ip", feature = "verilog", feature = "sim"))]
#![allow(
    clippy::cast_possible_truncation,
    reason = "bus fields: every narrowing cast here is the width the bus has"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use reticle::diag::Diagnostics;
use reticle::ip::{self, PathProvider};
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::sim::{MemoryFiles, NetHandle};
use reticle::source::SourceMap;

/// The walk that finds the IP library's manifests.
#[path = "library_walk/mod.rs"]
mod library_walk;

/// The RISC-V toolchain lookup the core's own tests use.
#[path = "rv64imac_bench/mod.rs"]
mod bench;

#[path = "ulpi_device_phy/mod.rs"]
mod model;
use model::{Answer, Failure, Host, LinkOut, PID_NAK, Phy, Wire};

// ---------------------------------------------------------------------------
// The design
// ---------------------------------------------------------------------------

/// The top, as a source of the project.
const TOP_SOURCE: &str = "testdata/ip/usb_device_regs/soc/rv64_soc_usb.v";

/// The Link's waits, shortened: the text of the top's parameter and what
/// it becomes.
const FAST: &[(&str, &str)] = &[
    (
        "parameter RESET_CYCLES   = 300,",
        "parameter RESET_CYCLES   = 20,",
    ),
    (
        "parameter SE0_CYCLES     = 150,",
        "parameter SE0_CYCLES     = 30,",
    ),
    (
        "parameter LINE_TRIES     = 40000,",
        "parameter LINE_TRIES     = 400,",
    ),
];

fn example() -> Option<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = root.join("examples/rv64_soc");
    if dir.join("reticle.proj").is_file() && root.join(TOP_SOURCE).is_file() {
        Some(dir)
    } else {
        println!("skipping: examples/rv64_soc or {TOP_SOURCE} is not in this copy of the crate");
        None
    }
}

/// `examples/rv64_soc`'s project with the top and the controller added:
/// its own sources and dependencies, one more of each.
fn design(dir: &Path) -> Design {
    let text = fs::read_to_string(dir.join("reticle.proj")).expect("reticle.proj");
    let text = format!(
        "{}\nsource rtl/rv64_soc_usb.v\ndepends usb_device_regs ^0.1.0\n",
        text.replace("top rv64_soc\n", "top rv64_soc_usb\n")
    );
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let project =
        ip::load_project(&mut map, "reticle.proj", &text, &mut diags).expect("the project parses");
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let index = library_walk::index(dir, &project);
    let root = dir.to_path_buf();
    let mut provider = PathProvider::new(".", move |path: &str| {
        if path.ends_with("rtl/rv64_soc_usb.v") {
            // The top is not a file of the example: it is this test's.
            let mut text =
                fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(TOP_SOURCE)).ok()?;
            for (from, to) in FAST {
                assert_eq!(text.matches(from).count(), 1, "the edit `{from}`");
                text = text.replace(from, to);
            }
            Some(text)
        } else {
            fs::read_to_string(root.join(path)).ok()
        }
    })
    .with_library(index);
    let mut resolved = ip::resolve(map, &project, &mut provider, &mut diags);
    assert!(
        resolved.is_complete(),
        "the project does not resolve:\n{}",
        diags.render(resolved.source_map())
    );
    let elaboration = ip::elaborate(&project, &mut resolved, &mut diags);
    assert!(
        !diags.has_errors(),
        "the project does not build:\n{}",
        diags.render(resolved.source_map())
    );
    elaboration.design.expect("a design")
}

/// `sw/usb_serial.c` with `sw/bare.S`, as the bytes from the start of RAM.
fn program(dir: &Path) -> Option<Vec<u8>> {
    let tools = bench::tools()?;
    let work = std::env::temp_dir().join(format!("reticle-rv64-soc-usb-{}", std::process::id()));
    fs::create_dir_all(&work).expect("a scratch directory");
    let elf = work.join("program.elf");
    let mut cc = Command::new(&tools.cc);
    cc.args(&tools.base)
        .args([
            "-march=rv64imac_zicsr",
            "-mabi=lp64",
            "-mcmodel=medany",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-ffreestanding",
            "-fno-builtin",
            "-nostdlib",
            "-nostartfiles",
            "-static",
            "-T",
        ])
        .arg(dir.join("sw/bare.ld"))
        .arg("-o")
        .arg(&elf)
        .arg(dir.join("sw/bare.S"))
        .arg(dir.join("sw/usb_serial.c"));
    let out = cc.output().expect("the compiler runs");
    assert!(
        out.status.success(),
        "sw/usb_serial.c does not build:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let image = bench::Image::of(&tools, &elf).unwrap_or_else(|e| panic!("{e}"));
    println!(
        "sw/usb_serial.c: {} bytes, built with {}",
        image.bytes.len(),
        tools.version
    );
    let _ = fs::remove_dir_all(&work);
    Some(image.bytes)
}

// ---------------------------------------------------------------------------
// The bench
// ---------------------------------------------------------------------------

/// Main memory: 2^26 bytes, as the top's `RAM_ABITS`.
const RAM_BYTES: usize = 1 << 26;
/// Clocks per serial bit: sixteen times the UART's divisor of 1.
const BIT: u64 = 16;
/// Half periods, in ticks: the processor's clock and the transceiver's.
const HALF_CPU: u64 = 317;
const HALF_PHY: u64 = 500;

struct Clock {
    net: NetHandle,
    half: u64,
    next: u64,
    level: bool,
}

/// A serial receiver on `uart_tx`, sampled once a processor clock.
#[derive(Default)]
struct Rx {
    at: Option<u64>,
    byte: u8,
    last: bool,
}

impl Rx {
    fn sample(&mut self, level: bool) -> Option<u8> {
        let mut out = None;
        match self.at {
            None => {
                if self.last && !level {
                    self.at = Some(0);
                    self.byte = 0;
                }
            }
            Some(t) => {
                let t = t + 1;
                self.at = Some(t);
                if t % BIT == BIT / 2 {
                    let k = t / BIT;
                    match k {
                        0 => {
                            if level {
                                self.at = None;
                            }
                        }
                        1..=8 => self.byte |= u8::from(level) << (k - 1),
                        _ => {
                            if level {
                                out = Some(self.byte);
                            }
                            self.at = None;
                        }
                    }
                }
            }
        }
        self.last = level;
        out
    }
}

struct Soc<'d> {
    sim: CompiledSim<'d>,
    cpu: Clock,
    c60: Clock,
    i_req: NetHandle,
    i_addr: NetHandle,
    i_rdata: NetHandle,
    d_req: NetHandle,
    d_we: NetHandle,
    d_addr: NetHandle,
    d_be: NetHandle,
    d_wdata: NetHandle,
    d_rdata: NetHandle,
    uart_tx: NetHandle,
    dir: NetHandle,
    nxt: NetHandle,
    data_in: NetHandle,
    data_out: NetHandle,
    data_oe: NetHandle,
    stp: NetHandle,
    rst_out: NetHandle,
    irq_data: NetHandle,
    irq_state: NetHandle,
    active: NetHandle,
    ram: Vec<u64>,
    rx: Rx,
    console: Vec<u8>,
    phy: Phy,
    cpu_clocks: u64,
    /// Processor clocks each interrupt line was high.
    data_high: u64,
    state_high: u64,
}

/// The byte lanes of a doubleword as a mask of its bits.
fn lanes(be: u64) -> u64 {
    (0..8).fold(0, |m, i| {
        m | (if be >> i & 1 != 0 { 0xFF } else { 0 }) << (8 * i)
    })
}

impl<'d> Soc<'d> {
    fn new(design: &'d Design, dir: &Path, image: &[u8]) -> Soc<'d> {
        let mut files = MemoryFiles::new();
        files.insert(
            "sw/bootrom.hex",
            fs::read_to_string(dir.join("sw/bootrom.hex")).expect("sw/bootrom.hex"),
        );
        let sim = CompiledSim::new(
            design,
            CompileOptions {
                top: Some("rv64_soc_usb".to_owned()),
                zero_init: true,
                files: Some(Box::new(files)),
                ..CompileOptions::default()
            },
        )
        .unwrap_or_else(|problems| {
            let why: Vec<String> = problems
                .iter()
                .map(|p| format!("{}: {}", p.object, p.reason))
                .collect();
            panic!("not eligible for compiled mode:\n  {}", why.join("\n  "))
        });
        let net = |name: &str| {
            let path = format!("{}.{name}", sim.top_name());
            sim.net(&path).unwrap_or_else(|| panic!("no net {path}"))
        };
        let rst_n = net("rst_n");
        let uart_rx = net("uart_rx");
        let ready = [net("ram_i_ready"), net("ram_d_ready")];
        let mut soc = Soc {
            cpu: Clock {
                net: net("clk"),
                half: HALF_CPU,
                next: HALF_CPU,
                level: false,
            },
            c60: Clock {
                net: net("clk60"),
                half: HALF_PHY,
                next: HALF_PHY + 91,
                level: false,
            },
            i_req: net("ram_i_req"),
            i_addr: net("ram_i_addr"),
            i_rdata: net("ram_i_rdata"),
            d_req: net("ram_d_req"),
            d_we: net("ram_d_we"),
            d_addr: net("ram_d_addr"),
            d_be: net("ram_d_be"),
            d_wdata: net("ram_d_wdata"),
            d_rdata: net("ram_d_rdata"),
            uart_tx: net("uart_tx"),
            dir: net("ulpi_dir"),
            nxt: net("ulpi_nxt"),
            data_in: net("ulpi_data_i"),
            data_out: net("ulpi_data_o"),
            data_oe: net("ulpi_data_oe"),
            stp: net("ulpi_stp"),
            rst_out: net("ulpi_rst_n"),
            irq_data: net("usb_irq_data"),
            irq_state: net("usb_irq_state"),
            active: net("usb_active"),
            ram: vec![0; RAM_BYTES / 8],
            rx: Rx {
                last: true,
                ..Rx::default()
            },
            console: Vec::new(),
            phy: Phy::new(),
            cpu_clocks: 0,
            data_high: 0,
            state_high: 0,
            sim,
        };
        for (i, chunk) in image.chunks(8).enumerate() {
            let mut dword = [0u8; 8];
            dword[..chunk.len()].copy_from_slice(chunk);
            soc.ram[i] = u64::from_le_bytes(dword);
        }
        // Both RAM ports answer in the clock of the request.
        for net in ready {
            soc.sim.set(net, Logic::from_u64(1, 1));
        }
        soc.sim.set(uart_rx, Logic::from_u64(1, 1));
        soc.sim.set(soc.cpu.net, Logic::from_u64(0, 1));
        soc.sim.set(soc.c60.net, Logic::from_u64(0, 1));
        soc.sim.set(soc.dir, Logic::from_u64(0, 1));
        soc.sim.set(soc.nxt, Logic::from_u64(0, 1));
        soc.sim.set(soc.data_in, Logic::from_u64(0, 8));
        soc.sim.set(rst_n, Logic::from_u64(0, 1));
        soc.sim.accept_clocks();
        for _ in 0..40 {
            soc.tick();
        }
        soc.sim.set(rst_n, Logic::from_u64(1, 1));
        soc
    }

    fn get(&mut self, net: NetHandle) -> u64 {
        self.sim.get(net).to_u64().expect("two-state")
    }

    /// To the next edge of either clock, and through it.
    fn tick(&mut self) {
        let t = self.cpu.next.min(self.c60.next);
        let rise_cpu = self.cpu.next == t && !self.cpu.level;
        let rise_phy = self.c60.next == t && !self.c60.level;

        if rise_cpu {
            self.cpu_clocks += 1;
            if self.get(self.i_req) != 0 {
                let addr = self.get(self.i_addr);
                let word = self.ram[(addr >> 3) as usize];
                self.sim.set(self.i_rdata, Logic::from_u64(word, 64));
            }
            if self.get(self.d_req) != 0 {
                let index = (self.get(self.d_addr) >> 3) as usize;
                if self.get(self.d_we) != 0 {
                    let mask = lanes(self.get(self.d_be));
                    let data = self.get(self.d_wdata);
                    self.ram[index] = (self.ram[index] & !mask) | (data & mask);
                } else {
                    let word = self.ram[index];
                    self.sim.set(self.d_rdata, Logic::from_u64(word, 64));
                }
            }
            let level = self.get(self.uart_tx) != 0;
            if let Some(byte) = self.rx.sample(level) {
                self.console.push(byte);
            }
            self.data_high += self.get(self.irq_data);
            self.state_high += self.get(self.irq_state);
        }
        let mut link = LinkOut::default();
        if rise_phy {
            self.sim.set(self.dir, Logic::from_bool(self.phy.dir));
            self.sim.set(self.nxt, Logic::from_bool(self.phy.nxt));
            self.sim
                .set(self.data_in, Logic::from_u64(u64::from(self.phy.data), 8));
            link = LinkOut {
                data: (self.get(self.data_out) & 0xFF) as u8,
                oe: self.get(self.data_oe) != 0,
                stp: self.get(self.stp) != 0,
                rst_n: self.get(self.rst_out) != 0,
            };
            // Off the bus, in the clocks after a reset, the pins are not
            // the transceiver's to judge.
            self.phy.released = self.get(self.active) == 0;
        }
        for clock in [&mut self.cpu, &mut self.c60] {
            if clock.next == t {
                clock.level = !clock.level;
                self.sim.set(clock.net, Logic::from_bool(clock.level));
                clock.next += clock.half;
            }
        }
        self.sim.advance();
        if rise_phy {
            self.phy.step(&link);
        }
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.console).replace('\r', "")
    }

    /// Runs until the console has `what`, or `clocks` of the transceiver's
    /// have gone by.
    fn until_said(&mut self, what: &str, clocks: u64) -> bool {
        for _ in 0..clocks {
            if self.text().contains(what) {
                return true;
            }
            self.cycle();
        }
        self.text().contains(what)
    }
}

impl Wire for Soc<'_> {
    fn cycle(&mut self) {
        let before = self.phy.now;
        while self.phy.now == before {
            self.tick();
        }
    }

    fn phy(&mut self) -> &mut Phy {
        &mut self.phy
    }
}

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

#[test]
fn the_packet_arithmetic_matches_the_specification() {
    model::packet_arithmetic();
}

/// The descriptors `sw/usb_serial.c` declares, written again here.
fn device_descriptor() -> Vec<u8> {
    vec![
        18, 1, 0x00, 0x02, 0x02, 0x00, 0x00, 64, 0x09, 0x12, 0x01, 0x00, 0x00, 0x01, 1, 2, 0, 1,
    ]
}

fn config_descriptor() -> Vec<u8> {
    let mut d = vec![9, 2, 67, 0, 2, 1, 0, 0x80, 50];
    d.extend_from_slice(&[9, 4, 0, 0, 1, 0x02, 0x02, 0x00, 0]);
    d.extend_from_slice(&[5, 0x24, 0x00, 0x10, 0x01]);
    d.extend_from_slice(&[5, 0x24, 0x01, 0x00, 1]);
    d.extend_from_slice(&[4, 0x24, 0x02, 0x02]);
    d.extend_from_slice(&[5, 0x24, 0x06, 0, 1]);
    d.extend_from_slice(&[7, 5, 0x82, 3, 16, 0, 255]);
    d.extend_from_slice(&[9, 4, 1, 0, 2, 0x0A, 0x00, 0x00, 0]);
    d.extend_from_slice(&[7, 5, 0x01, 2, 64, 0, 0]);
    d.extend_from_slice(&[7, 5, 0x81, 2, 64, 0, 0]);
    assert_eq!(d.len(), 67);
    d
}

/// A string descriptor's text (USB 2.0 §9.6.7: UTF-16, little-endian).
fn string_text(descriptor: &[u8]) -> String {
    assert_eq!(usize::from(descriptor[0]), descriptor.len());
    assert_eq!(descriptor[1], 3);
    let units: Vec<u16> = descriptor[2..]
        .chunks(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16(&units).expect("UTF-16")
}

/// What the program does to a byte.
fn exchanged(bytes: &[u8]) -> Vec<u8> {
    bytes
        .iter()
        .map(|&c| if c.is_ascii_alphabetic() { c ^ 0x20 } else { c })
        .collect()
}

#[test]
fn the_core_is_a_serial_port() {
    let Some(dir) = example() else { return };
    let Some(image) = program(&dir) else { return };
    let design = design(&dir);
    let started = Instant::now();
    let mut soc = Soc::new(&design, &dir, &image);
    let mut host = Host::new();

    // The program finds the controller and attaches.
    assert!(
        soc.until_said(
            "usb: controller version 1, endpoints out 1 in 1 int 2\n",
            400_000
        ),
        "the program never found the controller: {:?}",
        soc.text()
    );
    for _ in 0..20_000 {
        if soc.phy.pulled_up() && soc.phy.line() == model::LINE_J {
            break;
        }
        soc.cycle();
    }
    assert!(soc.phy.pulled_up(), "the device never attached");

    // A host's enumeration, in the order Linux makes it: a reset, the
    // device descriptor at address 0, a second reset, an address.
    host.bus_reset(&mut soc, 600);
    assert_eq!(
        host.control_in(&mut soc, &model::get_descriptor(1, 0, 64)),
        Ok(device_descriptor())
    );
    host.bus_reset(&mut soc, 600);
    host.control_out(&mut soc, &model::set_address(5), &[])
        .expect("SET_ADDRESS");
    // The device has 2 ms to take its address (USB 2.0 §9.2.6.3); the
    // program does it as soon as it has seen the status stage end.
    assert!(
        soc.until_said("usb: address 5\n", 120_000),
        "{:?}",
        soc.text()
    );
    host.addr = 5;
    assert_eq!(
        host.control_in(&mut soc, &model::get_descriptor(1, 0, 18)),
        Ok(device_descriptor())
    );
    let config = config_descriptor();
    assert_eq!(
        host.control_in(&mut soc, &model::get_descriptor(2, 0, 9)),
        Ok(config[..9].to_vec())
    );
    // 67 bytes: a full packet and three more.
    assert_eq!(
        host.control_in(&mut soc, &model::get_descriptor(2, 0, 67)),
        Ok(config.clone())
    );
    let languages = host
        .control_in(&mut soc, &model::get_descriptor(3, 0, 255))
        .expect("the language list");
    assert_eq!(languages, vec![4, 3, 0x09, 0x04]);
    let maker = host
        .control_in(&mut soc, &[0x80, 6, 1, 3, 0x09, 0x04, 255, 0])
        .expect("string 1");
    let product = host
        .control_in(&mut soc, &[0x80, 6, 2, 3, 0x09, 0x04, 255, 0])
        .expect("string 2");
    assert_eq!(string_text(&maker), "Reticle");
    assert_eq!(string_text(&product), "USB serial");
    // No fourth string, no device qualifier (a full-speed device has
    // none, §9.6.2), no second configuration: each a stall, and the next
    // request is answered all the same.
    for request in [
        [0x80, 6, 3, 3, 0x09, 0x04, 255, 0],
        [0x80, 6, 0, 6, 0, 0, 10, 0],
        [0x80, 6, 1, 2, 0, 0, 9, 0],
    ] {
        assert_eq!(
            host.control_in(&mut soc, &request),
            Err(Failure::Stall),
            "{request:02x?}"
        );
    }
    assert_eq!(
        host.control_in(&mut soc, &[0x80, 8, 0, 0, 0, 0, 1, 0]),
        Ok(vec![0]),
        "GET_CONFIGURATION before one is set"
    );
    host.control_out(&mut soc, &model::set_configuration(1), &[])
        .expect("SET_CONFIGURATION");
    assert_eq!(
        host.control_in(&mut soc, &[0x80, 8, 0, 0, 0, 0, 1, 0]),
        Ok(vec![1])
    );
    assert_eq!(
        host.control_in(&mut soc, &[0x80, 0, 0, 0, 0, 0, 2, 0]),
        Ok(vec![0, 0]),
        "GET_STATUS of the device"
    );

    // The class: what a serial driver does when a port is opened.
    let coding = |rate: u32, stop: u8, parity: u8, bits: u8| {
        let mut c = rate.to_le_bytes().to_vec();
        c.extend_from_slice(&[stop, parity, bits]);
        c
    };
    assert_eq!(
        host.control_in(&mut soc, &[0xA1, 0x21, 0, 0, 0, 0, 7, 0]),
        Ok(coding(115_200, 0, 0, 8)),
        "GET_LINE_CODING before one is set"
    );
    host.control_out(
        &mut soc,
        &[0x21, 0x20, 0, 0, 0, 0, 7, 0],
        &coding(9600, 0, 0, 8),
    )
    .expect("SET_LINE_CODING");
    assert_eq!(
        host.control_in(&mut soc, &[0xA1, 0x21, 0, 0, 0, 0, 7, 0]),
        Ok(coding(9600, 0, 0, 8))
    );
    host.control_out(&mut soc, &[0x21, 0x22, 3, 0, 0, 0, 0, 0], &[])
        .expect("SET_CONTROL_LINE_STATE");
    // A class request the port does not have.
    assert_eq!(
        host.control_out(&mut soc, &[0x21, 0x99, 0, 0, 0, 0, 0, 0], &[]),
        Err(Failure::Stall)
    );
    // The notification endpoint has nothing to say.
    assert_eq!(model::in_(&mut soc, 5, 2), Some(Answer::Handshake(PID_NAK)));

    // Bytes: a short packet, a full one, and one more.
    let first = b"Hello, Reticle! 0123".to_vec();
    host.bulk_out(&mut soc, 1, &first).expect("bytes out");
    assert_eq!(host.bulk_in(&mut soc, 1), Ok(exchanged(&first)));
    let full: Vec<u8> = (0..64u8).map(|i| b'A' + i % 58).collect();
    host.bulk_out(&mut soc, 1, &full)
        .expect("a full packet out");
    assert_eq!(host.bulk_in(&mut soc, 1), Ok(exchanged(&full)));

    // The bulk IN endpoint halted, as a host's error recovery would find
    // it, and the halt cleared: its toggle is DATA0 again (§9.4.5).
    host.control_out(&mut soc, &[0x02, 3, 0, 0, 0x81, 0, 0, 0], &[])
        .expect("SET_FEATURE(ENDPOINT_HALT)");
    assert_eq!(
        host.control_in(&mut soc, &[0x82, 0, 0, 0, 0x81, 0, 2, 0]),
        Ok(vec![1, 0]),
        "GET_STATUS of the halted endpoint"
    );
    assert_eq!(host.bulk_in(&mut soc, 1), Err(Failure::Stall));
    host.control_out(&mut soc, &[0x02, 1, 0, 0, 0x81, 0, 0, 0], &[])
        .expect("CLEAR_FEATURE(ENDPOINT_HALT)");
    host.in_pid = model::PID_DATA0;
    assert_eq!(
        host.control_in(&mut soc, &[0x82, 0, 0, 0, 0x81, 0, 2, 0]),
        Ok(vec![0, 0])
    );

    // The last packet, ending in the byte that ends the program.
    let last = b"bye\x04".to_vec();
    host.bulk_out(&mut soc, 1, &last)
        .expect("the last bytes out");
    assert_eq!(host.bulk_in(&mut soc, 1), Ok(exchanged(&last)));

    assert!(soc.until_said("usb: done, ", 400_000), "{:?}", soc.text());
    soc.until_said("state interrupts\n", 100_000);
    let text = soc.text();
    println!("{text}");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[..lines.len() - 1],
        [
            "usb: controller version 1, endpoints out 1 in 1 int 2",
            "usb: reset",
            "usb: reset",
            "usb: address 5",
            "usb: configured 1",
            "usb: line 9600 8N1",
            "usb: dtr 1 rts 1",
        ]
    );
    // "usb: done, 88 bytes, <n> data interrupts, <n> state interrupts".
    let done: Vec<&str> = lines[lines.len() - 1].split(' ').collect();
    assert_eq!(done[..4], ["usb:", "done,", "88", "bytes,"]);
    let data: u64 = done[4].parse().expect("a count");
    let state: u64 = done[7].parse().expect("a count");
    assert!(
        data >= 30,
        "{data} data interrupts for some forty transactions"
    );
    assert!(state >= 2, "{state} state interrupts for two resets");
    assert!(soc.data_high > 0 && soc.state_high > 0);

    // Somewhere the processor was slower than the host: the NAK path.
    assert!(host.naks > 0, "the host never had to ask twice");
    assert!(
        soc.phy.answer_delays.iter().all(|d| (7..=18).contains(d)),
        "{:?}",
        soc.phy.answer_delays
    );
    assert!(
        soc.phy.problems.is_empty(),
        "the bus was misused:\n  {}",
        soc.phy.problems.join("\n  ")
    );
    println!(
        "{} answers, {} NAKs, {} processor clocks and {} of the transceiver's, in {:.1} s",
        soc.phy.answer_delays.len(),
        host.naks,
        soc.cpu_clocks,
        soc.phy.now,
        started.elapsed().as_secs_f64()
    );
}
