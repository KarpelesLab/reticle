//! The bench `ip/cpu/rv64imac` is simulated on: the core, a memory on
//! each port, four device registers, a free-running `mtime`, and the
//! retirement trace read off the RVFI port.
//!
//! Shared by `tests/ip_rv64imac_arch.rs` (the official architecture
//! tests) and `tests/ip_rv64imac_sv39.rs` (directed S-mode and Sv39
//! programs), and by the toolchain lookup both need.
//!
//! The platform. Every device register is a doubleword, because both
//! buses are 64 bits wide:
//!
//! | Address | What |
//! |---|---|
//! | `0x0000_0000` | RAM, as many doublewords as the bench is given |
//! | `0xF000_0000` | write: halt; the run is over, and the value written is kept |
//! | `0xF000_0008` | write: a byte of console output (lane 0) |
//! | `0xF000_0010` | read / write: the interrupt lines, bit 0 software, 1 timer, 2 machine external, 3 supervisor external |
//! | `0xF000_0018` | write: lines to raise once the hart is asleep in WFI |
//!
//! Anything else reads as zero and ignores writes. The bench requires
//! `dmem_be` on every transfer, read or write, to be one naturally
//! aligned access of one, two, four or eight bytes, and counts the reads
//! that ask for fewer than eight. `mtime` is the number
//! of clock edges since reset.
//!
//! Each port answers after a number of wait states drawn per request
//! from a seeded generator, between zero and `stalls`; the core's
//! contract is that this changes how long a program takes and nothing
//! about what it does. With `check_contract` the bench also checks,
//! each cycle, that no request changes when its answer is put on the bus
//! and that none is withdrawn or changes while it waits.

#![allow(dead_code)]
#![allow(unreachable_pub)]
#![allow(
    clippy::cast_possible_truncation,
    reason = "bus fields: every narrowing cast here is the width the bus has"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

pub const DEV_HALT: u64 = 0xF000_0000;
pub const DEV_PUTC: u64 = 0xF000_0008;
pub const DEV_IRQ: u64 = 0xF000_0010;
pub const DEV_ARM: u64 = 0xF000_0018;

pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The package's sources, in the order its manifest lists them.
pub const SOURCES: [&str; 4] = [
    "ip/cpu/rv64imac/rtl/rv64imac_expand.v",
    "ip/cpu/rv64imac/rtl/rv64imac_muldiv.v",
    "ip/cpu/rv64imac/rtl/rv64imac_tlb.v",
    "ip/cpu/rv64imac/rtl/rv64imac.v",
];

/// The sources as text, or `None` (with the reason printed) when this
/// copy of the crate does not carry `ip/`.
pub fn sources() -> Option<Vec<(String, String)>> {
    let mut out = Vec::new();
    for rel in SOURCES {
        match fs::read_to_string(root().join(rel)) {
            Ok(text) => out.push((rel.to_owned(), text)),
            Err(_) => {
                println!("skipping: {rel} is not in this copy of the crate");
                return None;
            }
        }
    }
    Some(out)
}

/// Elaborates the core with the given parameters (RVFI is always on).
pub fn design(sources: &[(String, String)], params: &[(&str, String)]) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut parsed = Vec::new();
    for (name, text) in sources {
        let id = map.add(name.clone(), text).expect("the source fits");
        parsed.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let mut options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("rv64imac")
        .with_param("RVFI", "1");
    for (name, value) in params {
        options = options.with_param(*name, value.as_str());
    }
    let refs: Vec<_> = parsed.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.expect("rv64imac produced no design")
}

/// One retirement, as the RVFI port presented it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    pub pc: u64,
    pub insn: u32,
    pub npc: u64,
    pub trap: bool,
    pub intr: bool,
    pub mode: u32,
    pub rd: u32,
    pub rdv: u64,
    pub maddr: u64,
    pub paddr: u64,
    pub rmask: u32,
    pub wmask: u32,
    pub wdata: u64,
    /// mstatus, mepc, mcause, mtval, sepc, scause, stval, satp.
    pub csrs: [u64; 8],
}

/// xorshift64*, so a failure names a seed.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const RVFI: [&str; 22] = [
    "rvfi_valid",
    "rvfi_insn",
    "rvfi_trap",
    "rvfi_intr",
    "rvfi_mode",
    "rvfi_rd_addr",
    "rvfi_rd_wdata",
    "rvfi_pc_rdata",
    "rvfi_pc_wdata",
    "rvfi_mem_addr",
    "rvfi_mem_paddr",
    "rvfi_mem_rmask",
    "rvfi_mem_wmask",
    "rvfi_mem_wdata",
    "rvfi_csr_mstatus_wdata",
    "rvfi_csr_mepc_wdata",
    "rvfi_csr_mcause_wdata",
    "rvfi_csr_mtval_wdata",
    "rvfi_csr_sepc_wdata",
    "rvfi_csr_scause_wdata",
    "rvfi_csr_stval_wdata",
    "rvfi_csr_satp_wdata",
];

const PORTS: [&str; 18] = [
    "imem_addr",
    "imem_req",
    "imem_ready",
    "imem_rdata",
    "dmem_addr",
    "dmem_req",
    "dmem_we",
    "dmem_be",
    "dmem_wdata",
    "dmem_ready",
    "dmem_rdata",
    "irq_timer",
    "irq_software",
    "irq_external",
    "irq_s_external",
    "sleep",
    "rst_n",
    "mtime",
];

/// A running simulation of the core on the platform.
pub struct Bench<'d> {
    sim: CompiledSim<'d>,
    p: [NetHandle; 18],
    v: [NetHandle; 22],
    pub ram: Vec<u64>,
    pub lines: u64,
    pub arm: u64,
    pub console: Vec<u8>,
    pub halted: Option<u64>,
    stalls: u64,
    rng: Rng,
    i_wait: Option<u64>,
    d_wait: Option<u64>,
    /// Clock edges since reset was released; also `mtime`.
    pub cycles: u64,
    /// Instructions retired, traps not counted.
    pub retired: u64,
    /// Records presented, traps counted.
    pub records: u64,
    /// Check each cycle that no request depends on its own answer.
    pub check_contract: bool,
    /// Data reads that asked for fewer than all eight lanes.
    pub narrow_reads: u64,
    driven_lines: u64,
    i_held: Option<u64>,
    d_held: Option<[u64; 4]>,
}

impl<'d> Bench<'d> {
    /// A core out of reset with `ram_dwords` doublewords of zeroed RAM.
    pub fn new(design: &'d Design, ram_dwords: usize, stalls: u64, seed: u64) -> Bench<'d> {
        let sim = CompiledSim::new(
            design,
            CompileOptions {
                zero_init: true,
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
        let p = PORTS.map(net);
        let v = RVFI.map(net);
        let mut bench = Bench {
            sim,
            p,
            v,
            ram: vec![0; ram_dwords],
            lines: 0,
            arm: 0,
            console: Vec::new(),
            halted: None,
            stalls,
            rng: Rng(seed | 1),
            i_wait: None,
            d_wait: None,
            cycles: 0,
            retired: 0,
            records: 0,
            check_contract: false,
            narrow_reads: 0,
            driven_lines: 0,
            i_held: None,
            d_held: None,
        };
        bench.reset();
        bench
    }

    fn set(&mut self, i: usize, width: u32, value: u64) {
        self.sim.set(self.p[i], Logic::from_u64(value, width));
    }

    fn port(&mut self, i: usize) -> u64 {
        self.sim.get(self.p[i]).to_u64().expect("two-state")
    }

    fn rvfi(&mut self, i: usize) -> u64 {
        self.sim.get(self.v[i]).to_u64().expect("two-state")
    }

    fn reset(&mut self) {
        for (i, width) in [(2, 1), (9, 1), (11, 1), (12, 1), (13, 1), (14, 1), (16, 1)] {
            self.set(i, width, 0);
        }
        self.set(17, 64, 0);
        self.sim.step();
        self.sim.step();
        self.set(16, 1, 1);
    }

    /// Copies a little-endian byte image to address zero.
    pub fn load_bytes(&mut self, bytes: &[u8]) {
        for (i, chunk) in bytes.chunks(8).enumerate() {
            let mut dword = [0u8; 8];
            dword[..chunk.len()].copy_from_slice(chunk);
            self.ram[i] = u64::from_le_bytes(dword);
        }
    }

    /// The 32-bit word at a byte address in RAM.
    pub fn word(&self, addr: u64) -> u32 {
        let dword = self.ram[(addr >> 3) as usize];
        (dword >> (8 * (addr & 4))) as u32
    }

    fn read(&self, addr: u64) -> u64 {
        let index = addr >> 3;
        if index < self.ram.len() as u64 {
            self.ram[index as usize]
        } else if addr == DEV_IRQ {
            self.lines
        } else {
            0
        }
    }

    fn write(&mut self, addr: u64, value: u64, be: u64) {
        let index = addr >> 3;
        if index < self.ram.len() as u64 {
            let mask = lanes(be);
            let cell = &mut self.ram[index as usize];
            *cell = (*cell & !mask) | (value & mask);
        } else {
            match addr {
                DEV_HALT => self.halted = Some(value & lanes(be)),
                DEV_PUTC if be & 1 == 1 => self.console.push((value & 0xFF) as u8),
                DEV_IRQ => self.lines = value & 15,
                DEV_ARM => self.arm = value & 15,
                _ => {}
            }
        }
    }

    fn handshake(asked: bool, wait: &mut Option<u64>, stalls: u64, rng: &mut Rng) -> bool {
        if !asked {
            assert!(wait.is_none(), "a request was withdrawn unanswered");
            return false;
        }
        let left = wait.unwrap_or_else(|| {
            if stalls == 0 {
                0
            } else {
                rng.below(stalls + 1)
            }
        });
        if left == 0 {
            *wait = None;
            true
        } else {
            *wait = Some(left - 1);
            false
        }
    }

    fn requests(&mut self) -> [u64; 8] {
        [
            self.port(1),
            self.port(0),
            self.port(5),
            self.port(4),
            self.port(6),
            self.port(7),
            self.port(8),
            self.port(15),
        ]
    }

    /// Answers both ports, takes one clock edge, and returns the record
    /// the edge retired, if it retired one.
    pub fn step(&mut self) -> Option<Record> {
        if self.lines != self.driven_lines {
            let lines = self.lines;
            self.set(12, 1, lines & 1);
            self.set(11, 1, lines >> 1 & 1);
            self.set(13, 1, lines >> 2 & 1);
            self.set(14, 1, lines >> 3 & 1);
            self.driven_lines = lines;
        }
        let cycles = self.cycles;
        self.set(17, 64, cycles);

        let requests = self.requests();
        let [i_req, i_addr, d_req, d_addr, d_we, d_be, d_wdata, asleep] = requests;
        let (i_asked, d_asked) = (i_req != 0, d_req != 0);
        if i_asked {
            assert_eq!(i_addr & 7, 0, "imem_addr is doubleword aligned");
        }

        let i_ok = Bench::handshake(i_asked, &mut self.i_wait, self.stalls, &mut self.rng);
        if let Some(held) = self.i_held {
            assert_eq!(held, i_addr, "imem_addr moved while its request waited");
        }
        self.i_held = (i_asked && !i_ok).then_some(i_addr);
        let i_data = if i_ok {
            self.read(i_addr)
        } else {
            0xDEAD_BEEF_DEAD_BEEF
        };
        self.set(3, 64, i_data);
        self.set(2, 1, u64::from(i_ok));

        let d_ok = Bench::handshake(d_asked, &mut self.d_wait, self.stalls, &mut self.rng);
        let d_shape = [d_addr, d_we, d_be, d_wdata];
        if let Some(held) = self.d_held {
            assert_eq!(
                held, d_shape,
                "[dmem_addr, dmem_we, dmem_be, dmem_wdata] moved while the request waited"
            );
        }
        self.d_held = (d_asked && !d_ok).then_some(d_shape);
        let d_data = if d_ok {
            self.read(d_addr)
        } else {
            0xDEAD_BEEF_DEAD_BEEF
        };
        self.set(10, 64, d_data);
        self.set(9, 1, u64::from(d_ok));

        if self.check_contract {
            assert_eq!(
                self.requests(),
                requests,
                "a request moved when it was answered: [imem_req, imem_addr, dmem_req, \
                 dmem_addr, dmem_we, dmem_be, dmem_wdata, sleep]"
            );
        }

        if d_ok {
            assert_eq!(d_addr & 7, 0, "dmem_addr is doubleword aligned");
            // Reads carry their own lanes too: one byte, an aligned half,
            // word or the whole doubleword.
            let aligned = match d_be.count_ones() {
                1 => true,
                2 => d_be.trailing_zeros() % 2 == 0 && d_be >> d_be.trailing_zeros() == 3,
                4 => d_be == 0x0F || d_be == 0xF0,
                8 => d_be == 0xFF,
                _ => false,
            };
            assert!(aligned, "dmem_be {d_be:#x} is not one aligned access");
            if d_we == 0 && d_be != 0xFF {
                self.narrow_reads += 1;
            }
            if d_we != 0 {
                self.write(d_addr, d_wdata, d_be);
            }
        }

        if self.arm != 0 && asleep != 0 {
            self.lines |= self.arm;
            self.arm = 0;
        }

        self.sim.step();
        self.cycles += 1;

        if self.rvfi(0) == 0 {
            return None;
        }
        let mut r = Record {
            insn: self.rvfi(1) as u32,
            trap: self.rvfi(2) != 0,
            intr: self.rvfi(3) != 0,
            mode: self.rvfi(4) as u32,
            rd: self.rvfi(5) as u32,
            rdv: self.rvfi(6),
            pc: self.rvfi(7),
            npc: self.rvfi(8),
            maddr: self.rvfi(9),
            paddr: self.rvfi(10),
            rmask: self.rvfi(11) as u32,
            wmask: self.rvfi(12) as u32,
            wdata: self.rvfi(13),
            csrs: [0; 8],
        };
        for (i, csr) in r.csrs.iter_mut().enumerate() {
            *csr = self.rvfi(14 + i);
        }
        self.records += 1;
        if !r.trap {
            self.retired += 1;
        }
        Some(r)
    }

    /// Runs until the program has written the halt register and the
    /// store that did it has retired. `Err` after `limit` cycles.
    pub fn run_quiet(&mut self, limit: u64) -> Result<(), String> {
        let mut last_pc = 0;
        for _ in 0..limit {
            if let Some(r) = self.step() {
                last_pc = r.pc;
                if r.wmask != 0 && r.paddr == DEV_HALT {
                    return Ok(());
                }
            }
        }
        Err(format!(
            "no halt within {limit} cycles, after {} instructions, the last at {last_pc:#x}",
            self.retired
        ))
    }
}

fn lanes(mask: u64) -> u64 {
    (0..8)
        .filter(|lane| mask >> lane & 1 == 1)
        .fold(0, |acc, lane| acc | 0xFF << (8 * lane))
}

// ---------------------------------------------------------------------------
// The toolchain
// ---------------------------------------------------------------------------

/// A RISC-V compiler driver that assembles `.S` with the C preprocessor
/// and links, plus the two binutils beside it.
pub struct Tools {
    pub cc: String,
    /// Arguments every compilation gets ahead of its own: the target for
    /// clang, nothing for a GCC built for RISC-V.
    pub base: Vec<String>,
    pub objcopy: String,
    pub nm: String,
    /// What it is, for reports: the driver's first line of `--version`.
    pub version: String,
}

fn runs(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn first_line(program: &str) -> String {
    Command::new(program)
        .arg("--version")
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .to_owned()
        })
        .unwrap_or_default()
}

/// The toolchain, or `None` with the reason printed. Tried in order:
/// `RETICLE_RISCV_GCC`, `riscv64-elf-gcc`, `riscv64-unknown-elf-gcc`,
/// then `clang` with its RISC-V back end and `ld.lld`. Every candidate
/// must link a two-instruction RV64 program before it is used.
pub fn tools() -> Option<Tools> {
    let mut candidates: Vec<Tools> = Vec::new();
    let named = std::env::var("RETICLE_RISCV_GCC")
        .ok()
        .filter(|v| !v.is_empty());
    let gccs: Vec<String> = match named {
        Some(gcc) => vec![gcc],
        None => vec!["riscv64-elf-gcc".into(), "riscv64-unknown-elf-gcc".into()],
    };
    for gcc in gccs {
        if runs(&gcc) {
            let prefix = gcc.strip_suffix("gcc").unwrap_or(&gcc).to_owned();
            candidates.push(Tools {
                version: first_line(&gcc),
                objcopy: format!("{prefix}objcopy"),
                nm: format!("{prefix}nm"),
                base: Vec::new(),
                cc: gcc,
            });
        }
    }
    if runs("clang") && runs("ld.lld") {
        candidates.push(Tools {
            cc: "clang".into(),
            base: vec!["--target=riscv64-unknown-elf".into(), "-fuse-ld=lld".into()],
            objcopy: "llvm-objcopy".into(),
            nm: "llvm-nm".into(),
            version: format!("{} with {}", first_line("clang"), first_line("ld.lld")),
        });
    }
    let probe_dir = scratch("probe");
    let probe = probe_dir.join("p.S");
    let _ = fs::write(
        &probe,
        ".globl _start\n_start:\n  sfence.vma\n  ld a0, 0(a0)\n",
    );
    let mut found = None;
    for tools in candidates {
        if !runs(&tools.objcopy) || !runs(&tools.nm) {
            continue;
        }
        let ok = Command::new(&tools.cc)
            .args(&tools.base)
            .args([
                "-march=rv64imac_zicsr_zifencei",
                "-mabi=lp64",
                "-nostdlib",
                "-nostartfiles",
                "-static",
            ])
            .arg("-o")
            .arg(probe_dir.join("p.elf"))
            .arg(&probe)
            .output()
            .is_ok_and(|o| o.status.success());
        if ok {
            found = Some(tools);
            break;
        }
    }
    let _ = fs::remove_dir_all(&probe_dir);
    if found.is_none() {
        println!(
            "skipping: no RISC-V toolchain that links RV64 (set RETICLE_RISCV_GCC, or install \
             riscv64-elf-gcc, or clang with ld.lld)"
        );
    }
    found
}

/// Runs a command to completion; its output on success, everything it
/// said on failure.
pub fn run(command: &mut Command) -> Result<String, String> {
    let out = command.output().map_err(|e| format!("{command:?}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!(
            "{command:?}:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

/// A linked program as the bytes from address zero, with its symbols.
pub struct Image {
    pub bytes: Vec<u8>,
    pub symbols: Vec<(String, u64)>,
}

impl Image {
    pub fn of(tools: &Tools, elf: &Path) -> Result<Image, String> {
        let bin = elf.with_extension("bin");
        run(Command::new(&tools.objcopy)
            .args(["-O", "binary"])
            .arg(elf)
            .arg(&bin))?;
        let bytes = fs::read(&bin).map_err(|e| format!("{}: {e}", bin.display()))?;
        let listing = run(Command::new(&tools.nm).arg(elf))?;
        let symbols = listing
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                let value = u64::from_str_radix(fields.next()?, 16).ok()?;
                let _kind = fields.next()?;
                Some((fields.next()?.to_owned(), value))
            })
            .collect();
        Ok(Image { bytes, symbols })
    }

    pub fn symbol(&self, name: &str) -> Result<u64, String> {
        self.symbols
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
            .ok_or_else(|| format!("no symbol {name}"))
    }
}

/// Assembles and links one source for `march` (`rv64i`, `rv64imac`, ...;
/// Zicsr and Zifencei are added).
pub fn build(
    tools: &Tools,
    march: &str,
    source: &Path,
    defines: &[String],
    includes: &[PathBuf],
    script: &Path,
    elf: &Path,
) -> Result<Image, String> {
    let mut cc = Command::new(&tools.cc);
    cc.args(&tools.base)
        .arg(format!("-march={march}_zicsr_zifencei"))
        .args([
            "-mabi=lp64",
            "-static",
            "-mcmodel=medany",
            "-nostdlib",
            "-nostartfiles",
            "-w",
            "-DXLEN=64",
        ])
        .args(defines.iter().map(|d| format!("-D{d}")));
    for dir in includes {
        cc.arg("-I").arg(dir);
    }
    cc.arg("-T").arg(script).arg("-o").arg(elf).arg(source);
    run(&mut cc)?;
    Image::of(tools, elf)
}

/// A scratch directory of this call's own: tests in one process run on
/// several threads, and one must not remove what another is using.
pub fn scratch(name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reticle-rv64imac-{name}-{}-{n}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("a scratch directory");
    dir
}

pub fn read_file(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}
