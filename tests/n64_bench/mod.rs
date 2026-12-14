//! The Nintendo 64 console of `examples/n64` in simulation, with a model
//! of its SDRAM on its pins: what `tests/n64_console.rs` runs its
//! programs on.
//!
//! [`Console`] is the whole of `n64_console` — the processor, RDRAM on
//! `sdram_burst`, the MI, PI and RI, the cartridge and the boot stub —
//! clocked a cycle at a time against [`Sdram`], the datasheet model of
//! the W9825G6KH that `tests/ip_sdram_burst.rs` holds to hand-made
//! sequences. Nothing is short-circuited: a word the program stores
//! goes through `n64_rdram`'s arbiter, the controller's queue and the
//! part's command pins, and the model checks each of those commands
//! against the datasheet's timings at the console's 62.5 MHz.
//!
//! **It is simulated in two halves**, and that is the one liberty taken.
//! `n64_console` is `n64_core` and `sdram_burst` and nothing but wires
//! between them. The core runs on the compiled simulator, which is the
//! only one fast enough for a processor; `sdram_burst` does not qualify
//! for that simulator, so it runs on the event simulator, and this file
//! carries the three client ports across by hand every cycle, which is
//! exactly what `n64_console.v` does with wires. That is cycle-exact
//! because every output either half gives the other is a function of
//! its registers alone. What it leaves unproved is that
//! `n64_console.v`'s own wiring is the wiring done here;
//! `the_console_top_is_the_two_halves_wired` in `tests/n64_console.rs`
//! is what holds that file to the list of ports below.
//!
//! A ROM image is put where a board's loader would put it: in the
//! model's memory at the SDRAM word the cartridge reads from. The boot
//! stub is the one test-supplied file, so that a test can run it with
//! a shorter copy than the megabyte the committed image copies.

// Each test binary uses a different part of it.
#![allow(dead_code)]
#![allow(unreachable_pub)]

use std::fs;
use std::path::PathBuf;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::ir::memfile::MemoryFiles;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::sim::{NetHandle, SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

use crate::n64_asm::{self, Image};

pub mod unit;
use crate::sdram_model::{Pins, Sdram, Timing, initial};

/// Where the cartridge's image starts in the SDRAM, in words:
/// `n64_cart`'s ROM_BASE.
pub const ROM_BASE: u32 = 0x60_0000;

/// The address every test ROM here is linked at and entered at.
pub const ENTRY: u32 = 0x8000_0400;

/// Half a clock of the event simulator, in its ticks.
const HALF: u64 = 500;

/// A value narrowed to the type it is known to fit.
pub fn cast<T: TryFrom<u64>>(v: u64) -> T
where
    T::Error: std::fmt::Debug,
{
    T::try_from(v).expect("the value fits")
}

/// An index narrowed to thirty-two bits.
pub fn n32(v: usize) -> u32 {
    u32::try_from(v).expect("the index fits")
}

pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The sources of a package, in the order its manifest lists them.
pub fn package(dir: &str) -> Vec<(String, String)> {
    let base = root().join(dir);
    let manifest = fs::read_to_string(base.join("reticle.ip"))
        .unwrap_or_else(|e| panic!("{dir}/reticle.ip: {e}"));
    manifest
        .lines()
        .filter_map(|l| l.strip_prefix("source "))
        .map(|rel| file(&format!("{dir}/{}", rel.trim())))
        .collect()
}

/// One file of the repository, with its path.
pub fn file(rel: &str) -> (String, String) {
    let path = root().join(rel);
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace("\r\n", "\n");
    (rel.to_owned(), text)
}

/// Elaborates `top` out of `sources`.
pub fn elaborate_top(sources: &[(String, String)], top: &str, params: &[(&str, String)]) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut files = Vec::new();
    for (path, text) in sources {
        let id = map.add(path.clone(), text).expect("the source fits");
        files.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let refs: Vec<_> = files.iter().collect();
    let mut options = ElabOptions::new(Dialect::Verilog2005).with_top(top);
    for (name, value) in params {
        options = options.with_param(*name, value.as_str());
    }
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("a design")
}

/// Every source of `n64_core`, library blocks first.
pub fn core_sources() -> Vec<(String, String)> {
    let mut sources = package("ip/cpu/vr4300");
    sources.extend(package("ip/cpu/n64_rsp"));
    sources.extend(package("ip/video/n64_rdp"));
    sources.extend(package("ip/memory/n64_rdram"));
    sources.extend(package("ip/bus/n64_mi"));
    sources.extend(package("ip/bus/n64_pi"));
    sources.extend(package("ip/video/n64_vi"));
    sources.extend(package("ip/audio/n64_ai"));
    sources.extend(package("ip/bus/n64_si"));
    for name in ["n64_cart", "n64_boot", "n64_l2", "n64_core"] {
        sources.push(file(&format!("examples/n64/rtl/{name}.v")));
    }
    sources
}

/// The console without its SDRAM controller, as it is by default: the
/// processor with its caches.
pub fn core_design(expansion: bool) -> Design {
    core_design_with(expansion, true)
}

/// The same with the processor's caches chosen.
pub fn core_design_with(expansion: bool, cache: bool) -> Design {
    elaborate_top(
        &core_sources(),
        "n64_core",
        &[
            ("EXPANSION", u32::from(expansion).to_string()),
            ("CACHE", u32::from(cache).to_string()),
            // The video clock at the console's own rate, a pulse every
            // cycle, so that a field of video is thousands of clocks
            // and not hundreds of thousands. The ratio is a parameter
            // of the console and nothing in the logic depends on it.
            ("VCLK_NUM", "2".to_owned()),
            ("VCLK_DEN", "2".to_owned()),
        ],
    )
}

/// A stand-in for `sd_host` with that module's name, parameters and
/// ports, as a board that reads its card another way supplies one: it
/// holds a file, `sw/sdrom.hex`, a byte to a line, at block [`SD_LBA`] of
/// a card that is zeros elsewhere, and hands a byte over every other
/// cycle **without looking at `rd_ready`**. It never fails.
pub const SD_HOST_STAND_IN: &str = r#"
module sd_host #(
    parameter CLK_HZ     = 50000000,
    parameter HIGH_SPEED = 0,
    parameter CNT_W      = 16
) (
    input  wire             clk,
    input  wire             rst_n,
    input  wire             restart,
    output wire             ready,
    output wire             failed,
    output wire             card_hc,
    output wire             card_hs,
    input  wire             cmd_valid,
    output wire             cmd_ready,
    input  wire [31:0]      cmd_lba,
    input  wire [CNT_W-1:0] cmd_count,
    output reg  [7:0]       rd_data,
    output reg              rd_valid,
    output wire             rd_last,
    input  wire             rd_ready,
    output reg              done,
    output wire [3:0]       err_code,
    output wire [5:0]       err_cmd,
    output wire [31:0]      err_resp,
    output wire             sd_clk,
    output wire             sd_cmd_o,
    output wire             sd_cmd_oe,
    input  wire             sd_cmd_i,
    input  wire [3:0]       sd_dat_i
);
    localparam BYTES = 65536;
    reg  [7:0]       rom [0:BYTES-1];
    initial $readmemh("sw/sdrom.hex", rom);
    reg              busy;
    reg  [31:0]      at;       // a byte of the card
    reg  [CNT_W+8:0] left;
    reg              pause;
    reg  [31:0]      blocks;   // blocks asked for, for a test to read
    wire [31:0]      off = at - 32'd32768;
    assign ready     = 1'b1;
    assign failed    = 1'b0;
    assign card_hc   = 1'b1;
    assign card_hs   = 1'b0;
    assign cmd_ready = !busy;
    assign rd_last   = 1'b0;
    assign err_code  = 4'd0;
    assign err_cmd   = 6'd0;
    assign err_resp  = 32'd0;
    assign sd_clk    = 1'b0;
    assign sd_cmd_o  = 1'b1;
    assign sd_cmd_oe = 1'b0;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            busy <= 1'b0; at <= 32'd0; left <= 0; pause <= 1'b0;
            rd_data <= 8'd0; rd_valid <= 1'b0; done <= 1'b0; blocks <= 32'd0;
        end else begin
            rd_valid <= 1'b0;
            done     <= 1'b0;
            pause    <= !pause;
            if (!busy) begin
                if (cmd_valid) begin
                    busy   <= 1'b1;
                    at     <= {cmd_lba[22:0], 9'd0};
                    left   <= {cmd_count, 9'd0};
                    blocks <= blocks + cmd_count;
                end
            end else if (left == 0) begin
                done <= 1'b1;
                busy <= 1'b0;
            end else if (!pause) begin
                rd_valid <= 1'b1;
                rd_data  <= (off < BYTES) ? rom[off[15:0]] : 8'd0;
                at       <= at + 32'd1;
                left     <= left - 1'b1;
            end
        end
    end
endmodule
"#;

/// The block of the stand-in's card its file begins at.
pub const SD_LBA: u32 = 64;

/// The console whose cartridge is the SD card cached in the SDRAM
/// (`ROM_SOURCE = 2`), every other parameter [`core_design`]'s, with
/// [`SD_HOST_STAND_IN`] for its host.
pub fn sd_cached_design(expansion: bool) -> Design {
    sd_cached_with_snapshot(expansion, false)
}

/// The same card model with optional clocked snapshot access.
pub fn sd_cached_with_snapshot(expansion: bool, snapshot: bool) -> Design {
    let mut sources = core_sources();
    sources.push(file("examples/n64/rtl/n64_cart_sd.v"));
    sources.push(file("examples/n64/rtl/n64_sd_cache.v"));
    sources.push(file("ip/memory/sd_host/rtl/sd_extent_reader.v"));
    sources.push(("sd_host_stand_in.v".to_owned(), SD_HOST_STAND_IN.to_owned()));
    elaborate_top(
        &sources,
        "n64_core",
        &[
            ("EXPANSION", u32::from(expansion).to_string()),
            ("ROM_SOURCE", "2".to_owned()),
            ("SS_ENABLE", u32::from(snapshot).to_string()),
            ("SS_SYNC", u32::from(snapshot).to_string()),
            ("SS_PREPARE", u32::from(snapshot).to_string()),
            ("VCLK_NUM", "2".to_owned()),
            ("VCLK_DEN", "2".to_owned()),
        ],
    )
}

/// The parameters `n64_console.v` gives its controller that the tests
/// keep: the console's clock and CAS latency.
pub const SDRAM_KEPT: [(&str, &str); 4] = [
    ("NPORTS", "3"),
    ("PRIO", "0"),
    ("CLK_PS", "16000"),
    ("CAS_LATENCY", "2"),
];

/// The SDRAM controller as `n64_console` instantiates it, but for the
/// tests: a short power-up pause, no read calibration and a PHY that
/// hands DQ over in the cycle the part drives it, as the controller's
/// own core-only tests have it.
pub fn sdram_design() -> Design {
    let mut params: Vec<(&str, String)> = SDRAM_KEPT
        .iter()
        .map(|(n, v)| (*n, (*v).to_owned()))
        .collect();
    params.push(("T_INIT_US", "2".to_owned()));
    params.push(("CAL_EN", "0".to_owned()));
    params.push(("PHY_RD_LAT", "4".to_owned()));
    elaborate_top(
        &[file("ip/memory/sdram_burst/rtl/sdram_burst.v")],
        "sdram_burst",
        &params,
    )
}

/// The client-port signals `n64_console.v` wires from the core to the
/// controller, as (the core's name, the controller's name), and the
/// ones it wires back.
pub const TO_SDRAM: [(&str, &str); 7] = [
    ("s_cmd_valid", "cmd_valid"),
    ("s_cmd_we", "cmd_we"),
    ("s_cmd_addr", "cmd_addr"),
    ("s_cmd_len", "cmd_len"),
    ("s_wr_valid", "wr_valid"),
    ("s_wr_data", "wr_data"),
    ("s_wr_be", "wr_be"),
];
pub const FROM_SDRAM: [(&str, &str); 5] = [
    ("s_cmd_ready", "cmd_ready"),
    ("s_wr_ready", "wr_ready"),
    ("s_rd_valid", "rd_valid"),
    ("s_rd_data", "rd_data"),
    ("s_rd_last", "rd_last"),
];

/// The boot stub's source.
pub fn boot_source() -> String {
    file("examples/n64/sw/boot.s").1
}

/// The boot stub, assembled to copy `copy_len` bytes of the cartridge
/// instead of the megabyte the committed image copies.
pub fn boot_stub(copy_len: u32) -> Image {
    n64_asm::assemble(
        &boot_source(),
        0xBFC0_0000,
        &[("COPY_LEN", u64::from(copy_len))],
    )
    .unwrap_or_else(|e| panic!("examples/n64/sw/boot.s: {e}"))
}

/// A cartridge image: the 64-byte header with the words the stub reads,
/// zeros up to offset 0x1000, then `program`, which is entered at
/// `entry_word` as the header states it.
pub fn rom_image(entry_word: u32, program: &Image) -> Vec<u8> {
    let mut rom = vec![0u8; 0x1000];
    // The reserved byte and domain 1's timing, as every known ROM has
    // them (the wiki's ROM Header page).
    rom[0..4].copy_from_slice(&0x8037_1240u32.to_be_bytes());
    rom[8..12].copy_from_slice(&entry_word.to_be_bytes());
    rom.extend(program.bytes());
    rom
}

/// What the console is given besides a ROM.
#[derive(Clone, Copy)]
pub struct Setup {
    pub tv_type: u64,
    pub cic_seed: u64,
    /// Boot the cartridge's own boot code from DMEM instead of copying
    /// the megabyte.
    pub boot_ipl3: bool,
}

impl Default for Setup {
    fn default() -> Setup {
        Setup {
            tv_type: 1,
            cic_seed: 0x3F,
            boot_ipl3: false,
        }
    }
}

struct Nets {
    rst_n: NetHandle,
    /// The controller's clock and reset, and the client ports' two
    /// directions as (from, to).
    s_clk: NetHandle,
    s_rst_n: NetHandle,
    to_sdram: Vec<(NetHandle, NetHandle)>,
    from_sdram: Vec<(NetHandle, NetHandle)>,
    dq_rise: NetHandle,
    cke: NetHandle,
    cs_n: NetHandle,
    ras_n: NetHandle,
    cas_n: NetHandle,
    we_n: NetHandle,
    ba: NetHandle,
    a: NetHandle,
    dqm: NetHandle,
    dq_o: NetHandle,
    dq_oe: NetHandle,
    text_valid: NetHandle,
    text_data: NetHandle,
    dbg_step: NetHandle,
    dbg_trap: NetHandle,
    dbg_pc: NetHandle,
    dbg_reg: NetHandle,
    dbg_data: NetHandle,
    bus_req: NetHandle,
    bus_addr: NetHandle,
}

/// One retired instruction or exception, as the core's debug port
/// reports it.
#[derive(Clone, Copy, Debug)]
pub struct Step {
    pub trap: bool,
    pub pc: u64,
    /// The general register written, zero for none, and the value.
    pub reg: u64,
    pub value: u64,
}

pub struct Console<'d> {
    /// `n64_core`.
    pub sim: CompiledSim<'d>,
    /// `sdram_burst`.
    pub ctl: Simulator<'d>,
    n: Nets,
    pub sdram: Sdram,
    /// The cycle about to be simulated.
    pub cycle: u64,
    /// What came out of the text port.
    pub text: Vec<u8>,
    /// Instructions retired and exceptions taken.
    pub steps: u64,
    pub traps: u64,
    /// The last step.
    pub last: Option<Step>,
    /// Every step, when asked for.
    pub trace: Option<Vec<Step>>,
    watches: Vec<(NetHandle, Vec<NetHandle>)>,
    /// What [`Console::watch`] recorded: (cycle, which watch, values).
    pub log: Vec<(u64, usize, Vec<u64>)>,
}

impl<'d> Console<'d> {
    /// The console in reset with `rom` in its SDRAM and `stub` at its
    /// reset vector. `design` is [`core_design`]'s and `sdram`
    /// [`sdram_design`]'s.
    pub fn new(
        design: &'d Design,
        sdram: &'d Design,
        stub: &Image,
        rom: &[u8],
        setup: Setup,
    ) -> Console<'d> {
        Console::with_card(design, sdram, stub, rom, setup, None)
    }

    /// The same, for [`sd_cached_design`]: `card` is the file on the
    /// stand-in host's card, and `rom` is still what the SDRAM holds from
    /// `ROM_BASE` before anything runs.
    pub fn with_card(
        design: &'d Design,
        sdram: &'d Design,
        stub: &Image,
        rom: &[u8],
        setup: Setup,
        card: Option<&[u8]>,
    ) -> Console<'d> {
        let mut files = MemoryFiles::new();
        files.insert("sw/boot.hex", stub.hex());
        if let Some(card) = card {
            let hex: String = card.iter().map(|b| format!("{b:02x}\n")).collect();
            files.insert("sw/sdrom.hex", hex);
        }
        let options = CompileOptions {
            zero_init: true,
            files: Some(Box::new(files)),
            ..CompileOptions::default()
        };
        let sim = CompiledSim::new(design, options).unwrap_or_else(|problems| {
            let why: Vec<String> = problems.iter().map(ToString::to_string).collect();
            panic!(
                "the console does not qualify for compiled simulation:\n  {}",
                why.join("\n  ")
            )
        });
        let top = sim.top_name().to_owned();
        let net = |name: &str| {
            let path = format!("{top}.{name}");
            sim.net(&path)
                .unwrap_or_else(|| panic!("the core has no net `{path}`"))
        };
        let ctl = Simulator::new(sdram, SimOptions::default())
            .unwrap_or_else(|d| panic!("cannot simulate sdram_burst: {} problem(s)", d.len()));
        let ctl_top = ctl.top_name().to_owned();
        let pin = |name: &str| {
            ctl.net(&format!("{ctl_top}.{name}"))
                .unwrap_or_else(|| panic!("sdram_burst has no `{name}`"))
        };
        let n = Nets {
            rst_n: net("rst_n"),
            s_clk: pin("clk"),
            s_rst_n: pin("rst_n"),
            to_sdram: TO_SDRAM.iter().map(|(c, s)| (net(c), pin(s))).collect(),
            from_sdram: FROM_SDRAM.iter().map(|(c, s)| (pin(s), net(c))).collect(),
            dq_rise: pin("dq_rise"),
            cke: pin("sdram_cke"),
            cs_n: pin("sdram_cs_n"),
            ras_n: pin("sdram_ras_n"),
            cas_n: pin("sdram_cas_n"),
            we_n: pin("sdram_we_n"),
            ba: pin("sdram_ba"),
            a: pin("sdram_a"),
            dqm: pin("sdram_dqm"),
            dq_o: pin("sdram_dq_o"),
            dq_oe: pin("sdram_dq_oe"),
            text_valid: net("text_valid"),
            text_data: net("text_data"),
            dbg_step: net("dbg_step"),
            dbg_trap: net("dbg_trap"),
            dbg_pc: net("dbg_pc"),
            dbg_reg: net("dbg_reg"),
            dbg_data: net("dbg_data"),
            bus_req: net("bus_req"),
            bus_addr: net("bus_addr"),
        };
        let dq_fall = pin("dq_fall");
        let cal_req = pin("cal_req");
        let ref_hold = pin("ref_hold");
        // The part at the console's clock: 62.5 MHz is 16 ns, CAS
        // latency 2, and the short pause the controller was built with.
        let mut timing = Timing::w9825g6kh6(62, 2);
        timing.tck_ps = 16_000;
        timing.init_ps = 2_000_000;
        let mut console = Console {
            sim,
            ctl,
            n,
            sdram: Sdram::new(timing),
            cycle: 0,
            text: Vec::new(),
            steps: 0,
            traps: 0,
            last: None,
            trace: None,
            watches: Vec::new(),
            log: Vec::new(),
        };
        console.load(ROM_BASE, rom);
        let top = console.sim.top_name().to_owned();
        for (name, width, value) in [
            ("tv_type", 2, setup.tv_type),
            ("cic_seed", 8, setup.cic_seed),
            ("boot_ipl3", 1, u64::from(setup.boot_ipl3)),
            ("s_cmd_ready", 3, 0),
            ("s_wr_ready", 3, 0),
            ("s_rd_valid", 3, 0),
            ("s_rd_data", 48, 0),
            ("s_rd_last", 3, 0),
            ("ld_valid", 1, 0),
            ("ld_addr", 24, 0),
            ("ld_data", 16, 0),
            ("text_ready", 1, 1),
            ("pad_present", 1, 0),
            ("pad_buttons", 16, 0),
            ("pad_x", 8, 0),
            ("pad_y", 8, 0),
            ("hold", 1, 0),
            ("rst_n", 1, 0),
        ] {
            let net = console
                .sim
                .net(&format!("{top}.{name}"))
                .unwrap_or_else(|| panic!("no input `{name}`"));
            console.sim.set(net, Logic::from_u64(value, width));
        }
        console.sim.step();
        console.sim.step();
        console.sim.set(console.n.rst_n, Logic::from_u64(1, 1));

        // The controller, through the same two clocks of reset.
        let bit = |v: u64| Logic::from_u64(v, 1);
        let c = &mut console.ctl;
        c.set(console.n.s_clk, bit(0));
        c.set(console.n.s_rst_n, bit(0));
        c.set(dq_fall, Logic::from_u64(0, 16));
        c.set(console.n.dq_rise, Logic::from_u64(0, 16));
        c.set(cal_req, bit(0));
        c.set(ref_hold, bit(0));
        for (from, to) in &console.n.to_sdram {
            let value = console.sim.get(*from);
            c.set(*to, value);
        }
        c.run_for(HALF);
        for _ in 0..2 {
            c.run_for(HALF);
            c.set(console.n.s_clk, bit(1));
            c.run_for(HALF);
            c.set(console.n.s_clk, bit(0));
        }
        c.set(console.n.s_rst_n, bit(1));
        console
    }

    /// Puts bytes into the SDRAM from word `at`, big-endian in each
    /// word, as a loader would.
    pub fn load(&mut self, at: u32, bytes: &[u8]) {
        for (i, pair) in bytes.chunks(2).enumerate() {
            let hi = u16::from(pair[0]);
            let lo = u16::from(pair.get(1).copied().unwrap_or(0));
            let word = at + u32::try_from(i).expect("the image fits");
            self.sdram.mem.insert(word, (hi << 8) | lo);
        }
    }

    /// A byte of RDRAM, read out of the SDRAM model. A word nothing has
    /// written holds the model's hash of its address, not zero.
    pub fn rdram_byte(&self, addr: u32) -> u8 {
        let word = addr >> 1;
        let held = *self.sdram.mem.get(&word).unwrap_or(&initial(word));
        if addr & 1 == 0 {
            (held >> 8) as u8
        } else {
            (held & 0xFF) as u8
        }
    }

    /// A big-endian word of RDRAM.
    pub fn rdram_word(&self, addr: u32) -> u32 {
        u32::from_be_bytes([
            self.rdram_byte(addr),
            self.rdram_byte(addr + 1),
            self.rdram_byte(addr + 2),
            self.rdram_byte(addr + 3),
        ])
    }

    /// A net of the core, by its path below the top.
    pub fn core_net(&self, name: &str) -> NetHandle {
        let path = format!("{}.{name}", self.sim.top_name());
        self.sim
            .net(&path)
            .unwrap_or_else(|| panic!("the core has no net `{path}`"))
    }

    /// Records `values` in every cycle `strobe` is high; returns the
    /// watch's number in [`Console::log`]. The names are the core's.
    pub fn watch(&mut self, strobe: &str, values: &[&str]) -> usize {
        let strobe = self.core_net(strobe);
        let values = values.iter().map(|v| self.core_net(v)).collect();
        self.watches.push((strobe, values));
        self.watches.len() - 1
    }

    /// Sets an input of the core.
    pub fn input(&mut self, name: &str, value: u64) {
        let net = self.core_net(name);
        let width = self.sim.get(net).width();
        self.sim.set(net, Logic::from_u64(value, width));
    }

    /// The value of a net of the core.
    pub fn get(&mut self, net: NetHandle) -> u64 {
        let value = self.sim.get(net);
        value
            .to_u64()
            .unwrap_or_else(|| panic!("{} holds x: {value}", self.sim.net_name(net)))
    }

    fn pin(&self, net: NetHandle) -> u64 {
        let value = self.ctl.get(net);
        value
            .to_u64()
            .unwrap_or_else(|| panic!("{} holds x: {value}", self.ctl.net_name(net)))
    }

    /// One clock of both halves.
    pub fn clock(&mut self) {
        self.clock_with_capture(|dq| dq);
    }

    /// As in [`Self::clock`], with a board-specific read pipeline
    /// between the SDRAM data pins and the rising-edge capture input.
    pub fn clock_with_capture(&mut self, capture: impl FnOnce(u64) -> u64) {
        let m = self.cycle;
        // The wires of `n64_console.v`: the controller's registered
        // answers into the core, then what the core shows for them
        // into the controller.
        for i in 0..self.n.from_sdram.len() {
            let (from, to) = self.n.from_sdram[i];
            let value = self.ctl.get(from);
            self.sim.set(to, value);
        }
        for i in 0..self.n.to_sdram.len() {
            let (from, to) = self.n.to_sdram[i];
            let value = self.sim.get(from);
            self.ctl.set(to, value);
        }
        // What the part drives this cycle, if it drives anything.
        let dq = match self.sdram.output(m) {
            Some(o) if o.masked == 0 => u64::from(o.value),
            _ => 0xDEAD,
        };
        self.ctl
            .set(self.n.dq_rise, Logic::from_u64(capture(dq), 16));

        // What this cycle shows, before its edge.
        for i in 0..self.watches.len() {
            let strobe = self.watches[i].0;
            if self.get(strobe) == 1 {
                let nets = self.watches[i].1.clone();
                let values = nets.into_iter().map(|n| self.get(n)).collect();
                self.log.push((m, i, values));
            }
        }
        if self.get(self.n.text_valid) == 1 {
            let byte = self.get(self.n.text_data);
            self.text.push(cast(byte));
        }
        if self.get(self.n.dbg_step) == 1 {
            let step = Step {
                trap: self.get(self.n.dbg_trap) == 1,
                pc: self.get(self.n.dbg_pc),
                reg: self.get(self.n.dbg_reg),
                value: self.get(self.n.dbg_data),
            };
            self.steps += 1;
            self.traps += u64::from(step.trap);
            self.last = Some(step);
            if let Some(trace) = &mut self.trace {
                trace.push(step);
            }
        }

        self.sim.step();
        self.ctl.run_for(HALF);
        self.ctl.set(self.n.s_clk, Logic::from_u64(1, 1));
        self.ctl.run_for(HALF);
        self.ctl.set(self.n.s_clk, Logic::from_u64(0, 1));

        // The pins that edge produced are the part's next cycle.
        let pins = Pins {
            cke: self.pin(self.n.cke) == 1,
            cs_n: self.pin(self.n.cs_n) == 1,
            ras_n: self.pin(self.n.ras_n) == 1,
            cas_n: self.pin(self.n.cas_n) == 1,
            we_n: self.pin(self.n.we_n) == 1,
            ba: cast(self.pin(self.n.ba)),
            a: cast(self.pin(self.n.a)),
            dqm: cast(self.pin(self.n.dqm)),
            dq: cast(self.pin(self.n.dq_o)),
            oe: self.pin(self.n.dq_oe) == 1,
        };
        self.sdram.step(m + 1, pins);
        self.sdram.settle_output(m + 1);
        self.cycle += 1;
    }

    /// Clocks until `done` says so, or panics with `what` after `limit`
    /// clocks.
    pub fn run_until(
        &mut self,
        limit: u64,
        what: &str,
        mut done: impl FnMut(&mut Console<'d>) -> bool,
    ) {
        let start = self.cycle;
        while !done(self) {
            assert!(
                self.cycle - start < limit,
                "{what}: not in {limit} clocks. {}",
                self.status()
            );
            self.clock();
        }
    }

    /// Where the console is, for a failure message.
    pub fn status(&mut self) -> String {
        let req = self.get(self.n.bus_req);
        let addr = self.get(self.n.bus_addr);
        format!(
            "{} steps ({} traps), last {}; the bus {} {addr:#010x}; text so far {:?}; \
             SDRAM model: {:?}",
            self.steps,
            self.traps,
            self.last
                .map_or_else(|| "none".to_owned(), |s| format!("{:#018x}", s.pc)),
            if req == 1 { "asks for" } else { "is idle at" },
            String::from_utf8_lossy(&self.text),
            self.sdram.errors.first()
        )
    }

    /// The text port's output so far.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.text).into_owned()
    }

    /// Fails if the SDRAM model saw the controller break a rule.
    pub fn check_sdram(&self) {
        assert!(
            self.sdram.errors.is_empty(),
            "the SDRAM model saw {} violation(s):\n  {}",
            self.sdram.errors.len(),
            self.sdram.errors.join("\n  ")
        );
    }
}

/// What every test program starts with: names for the registers it
/// uses, and `print`, which sends `a1` bytes at `a0` (word aligned) to
/// IS-Viewer the way n64-systemtest's `isviewer.rs` does — the text
/// into the buffer a word at a time, each write after the PI's I/O busy
/// bit has cleared, then the length.
pub const PRELUDE: &str = "
        .equ  MI_BASE,   0xA4300000
        .equ  PI_BASE,   0xA4600000
        .equ  RI_BASE,   0xA4700000
        .equ  ISV_LEN,   0xB3FF0014
        .equ  ISV_BUF,   0xB3FF0020

        b     main
        nop

print:  li    t8, ISV_BUF
        li    t9, PI_BASE
        move  t7, a1
print1: blez  t7, print3
        nop
        lw    t6, 0(a0)
print2: lw    t5, 0x10(t9)
        andi  t5, t5, 2
        bnez  t5, print2
        nop
        sw    t6, 0(t8)
        addiu a0, a0, 4
        addiu t8, t8, 4
        addiu t7, t7, -4
        b     print1
        nop
print3: lw    t5, 0x10(t9)
        andi  t5, t5, 2
        bnez  t5, print3
        nop
        li    t8, ISV_LEN
        sw    a1, 0(t8)
        jr    ra
        nop
";
