//! `ip/cpu/rv64imac`'s standalone External Debug Module — `rv64imac_debug`
//! — on the compiled simulator, driven from the DMI side as a debugger
//! (a DTM/JTAG) would, and backed by a mock hart that implements the
//! module's hart-facing interface.
//!
//! The DM is NOT yet wired into `rv64imac.v`: the hart-side debug mode,
//! `dcsr`/`dpc` and triggers are a later, deliberate step, and the module
//! header is the integration contract that step follows. So this is the
//! DM's only check. The test is the debugger on the DMI port and the hart
//! on the hart-facing port; the DMI handshake is the spec's request/op
//! with a single outstanding transaction.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `register_map_defaults` | `dmstatus.version` reads 2 (0.13.2), `authenticated` is set, `abstractcs` reports `datacount` 2 and `progbufsize` 8, and `hartinfo` reports the memory-mapped data address — the DM identifies itself before `dmactive` halts anything |
//! | `halt_status_resume` | with `dmactive`, the hart reads running; a `haltreq` halts it and `dmstatus` shows any/allhalted; a `resumereq` runs it again and sets any/allresumeack — the run-control contract |
//! | `access_register_gpr` | Access Register writes a 64-bit GPR of the halted hart through data1:data0 and reads it back bit for bit, and a 32-bit transfer touches only data0 |
//! | `access_register_csr` | Access Register reads and writes a CSR of the halted hart the same way |
//! | `program_buffer_executes` | a program the debugger loads into the program buffer is executed by the hart on `postexec`, and the data register it computes is read back — exercising the progbuf-fetch and data-register ports the hart sees |
//! | `cmderr_not_halted` | a command issued while the hart runs sets `cmderr` = 4 (halt/resume) and is not performed, and the error is cleared by writing it back (W1C) |
//! | `cmderr_busy` | a data/program-buffer access made while an abstract command is in flight sets `cmderr` = 1 (busy), the access is dropped, and the engine works again once cmderr is cleared |
//! | `cmderr_unsupported` | an Access Memory command and a 128-bit access size each set `cmderr` = 2 (not supported) |
//! | `cmderr_exception` | a register access the hart faults, and a program buffer that traps, each set `cmderr` = 3 (exception) |
//! | `request_reset` | `ndmreset` and `hartreset` are driven, the hart's reset is latched into any/allhavereset, and `ackhavereset` clears it |
//! | `abstractauto_reexecutes` | with an `autoexecdata` bit set, accessing that data register re-runs the last command without a fresh `command` write |
//!
//! What this would catch: a DMI handshake that answers without a request or
//! drops one; a dmstatus/abstractcs/hartinfo field at the wrong bit; a
//! register transfer that assembles data0/data1 wrongly or reads the wrong
//! width; a command that runs while the hart is not halted; a cmderr code
//! reported wrong or not sticky; a program buffer that does not reach the
//! hart; a havereset or resumeack that does not latch or clear. What it
//! would not: anything about the as-yet-unwritten splice into `rv64imac.v`
//! (the hart-side debug mode, dcsr/dpc, the debug ROM, triggers), which the
//! header specifies for the later round; System Bus Access and the Access
//! Memory abstract command, which are not implemented; and timing on a
//! part, which nothing here measures.

#![cfg(all(feature = "verilog", feature = "sim"))]
#![allow(
    clippy::cast_possible_truncation,
    reason = "DMI/bus fields: every narrowing cast here is the width the register has"
)]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The DM source, or `None` (reason printed) when this copy of the crate
/// does not carry `ip/`.
fn source() -> Option<(String, String)> {
    let rel = "ip/cpu/rv64imac/rtl/rv64imac_debug.v".to_owned();
    match fs::read_to_string(root().join(&rel)) {
        Ok(text) => Some((rel, text)),
        Err(_) => {
            println!("skipping: {rel} is not in this copy of the crate");
            None
        }
    }
}

/// Elaborates `rv64imac_debug` with the default counts (DATACOUNT 2,
/// PROGBUFSIZE 8).
fn build() -> Design {
    let (name, text) = source().expect("checked by the caller");
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map.add(name, &text).expect("the source fits");
    let parsed = parse_source(
        &mut map,
        id,
        Dialect::Verilog2005,
        &mut NoIncludes,
        &mut diags,
    );
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let options = ElabOptions::new(Dialect::Verilog2005).with_top("rv64imac_debug");
    let design = elaborate(&[&parsed], &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.unwrap_or_else(|| panic!("rv64imac_debug produced no design"))
}

// DM register addresses.
const A_DATA0: u64 = 0x04;
const A_DATA1: u64 = 0x05;
const A_DMCONTROL: u64 = 0x10;
const A_DMSTATUS: u64 = 0x11;
const A_HARTINFO: u64 = 0x12;
const A_ABSTRACTCS: u64 = 0x16;
const A_COMMAND: u64 = 0x17;
const A_ABSTRACTAUTO: u64 = 0x18;
const A_PROGBUF0: u64 = 0x20;
const A_HALTSUM0: u64 = 0x40;

// DMI ops.
const OP_READ: u64 = 1;
const OP_WRITE: u64 = 2;

// dmcontrol bits.
const DMACTIVE: u64 = 1 << 0;
const NDMRESET: u64 = 1 << 1;
const ACKHAVERESET: u64 = 1 << 28;
const HARTRESET: u64 = 1 << 29;
const RESUMEREQ: u64 = 1 << 30;
const HALTREQ: u64 = 1 << 31;

// cmderr codes.
const ERR_BUSY: u64 = 1;
const ERR_NOTSUP: u64 = 2;
const ERR_EXCEPT: u64 = 3;
const ERR_HALTRESUME: u64 = 4;

fn bit(v: u64, n: u32) -> bool {
    (v >> n) & 1 == 1
}

/// An Access Register command word (cmdtype 0).
fn areg_cmd(write: bool, transfer: bool, postexec: bool, size: u64, regno: u64) -> u64 {
    (size << 20)
        | (u64::from(postexec) << 18)
        | (u64::from(transfer) << 17)
        | (u64::from(write) << 16)
        | (regno & 0xFFFF)
}

/// A regno for GPR `n` (0..31).
fn gpr(n: u64) -> u64 {
    0x1000 + n
}

/// The hart-facing input values the mock drives for one cycle.
#[derive(Default)]
struct HartDrive {
    hart_halted: bool,
    hart_running: bool,
    resume_ack: bool,
    hart_havereset: bool,
    areg_ready: bool,
    areg_rdata: u64,
    areg_except: bool,
    exec_ready: bool,
    exec_except: bool,
    data_we: u64,
    data_wr: u64,
}

/// What the DMI side looked like the instant before a clock edge.
struct DmiSample {
    req_ready: bool,
    resp_valid: bool,
    resp_data: u64,
    resp_op: u64,
}

const AREG_LATENCY: u32 = 1;
const EXEC_LATENCY: u32 = 1;
const HALT_LATENCY: u32 = 2;
/// The program-buffer word that the mock treats as a trapping instruction.
const PB_TRAP: u64 = 0xDEAD_BEEF;

/// The DM alone on the simulator, with a mock hart on its hart-facing port.
struct Dm<'d> {
    sim: CompiledSim<'d>,
    // DMI side.
    rst_n: NetHandle,
    req_valid: NetHandle,
    req_ready: NetHandle,
    req_addr: NetHandle,
    req_op: NetHandle,
    req_data: NetHandle,
    resp_valid: NetHandle,
    resp_ready: NetHandle,
    resp_data: NetHandle,
    resp_op: NetHandle,
    // Hart-facing outputs (DM drives, mock reads).
    halt_req: NetHandle,
    resume_req: NetHandle,
    ndmreset: NetHandle,
    hartreset: NetHandle,
    areg_valid: NetHandle,
    areg_write: NetHandle,
    areg_regno: NetHandle,
    areg_size: NetHandle,
    areg_wdata: NetHandle,
    exec_valid: NetHandle,
    progbuf_flat: NetHandle,
    data_rd_flat: NetHandle,
    // Hart-facing inputs (mock drives).
    hart_halted: NetHandle,
    hart_running: NetHandle,
    resume_ack: NetHandle,
    hart_havereset: NetHandle,
    areg_ready: NetHandle,
    areg_rdata: NetHandle,
    areg_except: NetHandle,
    exec_ready: NetHandle,
    exec_except: NetHandle,
    data_we_hart: NetHandle,
    data_wr_hart: NetHandle,

    // Mock-hart state.
    gpr: [u64; 32],
    csrs: BTreeMap<u64, u64>,
    halted: bool,
    halt_cnt: u32,
    areg_latency: u32,
    areg_cnt: u32,
    exec_cnt: u32,
    /// The number of times the hart executed the program buffer.
    pub exec_count: u64,
}

impl<'d> Dm<'d> {
    fn new(design: &'d Design) -> Dm<'d> {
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
        let top = sim.top_name().to_owned();
        let net = |name: &str| {
            let path = format!("{top}.{name}");
            sim.net(&path).unwrap_or_else(|| panic!("no net {path}"))
        };
        let mut csrs = BTreeMap::new();
        csrs.insert(0x340u64, 0u64); // mscratch
        csrs.insert(0x341u64, 0u64); // mepc
        let mut d = Dm {
            rst_n: net("rst_n"),
            req_valid: net("dmi_req_valid"),
            req_ready: net("dmi_req_ready"),
            req_addr: net("dmi_req_addr"),
            req_op: net("dmi_req_op"),
            req_data: net("dmi_req_data"),
            resp_valid: net("dmi_resp_valid"),
            resp_ready: net("dmi_resp_ready"),
            resp_data: net("dmi_resp_data"),
            resp_op: net("dmi_resp_op"),
            halt_req: net("halt_req"),
            resume_req: net("resume_req"),
            ndmreset: net("ndmreset"),
            hartreset: net("hartreset"),
            areg_valid: net("areg_valid"),
            areg_write: net("areg_write"),
            areg_regno: net("areg_regno"),
            areg_size: net("areg_size"),
            areg_wdata: net("areg_wdata"),
            exec_valid: net("exec_valid"),
            progbuf_flat: net("progbuf_flat"),
            data_rd_flat: net("data_rd_flat"),
            hart_halted: net("hart_halted"),
            hart_running: net("hart_running"),
            resume_ack: net("resume_ack"),
            hart_havereset: net("hart_havereset"),
            areg_ready: net("areg_ready"),
            areg_rdata: net("areg_rdata"),
            areg_except: net("areg_except"),
            exec_ready: net("exec_ready"),
            exec_except: net("exec_except"),
            data_we_hart: net("data_we_hart"),
            data_wr_hart: net("data_wr_hart"),
            sim,
            gpr: [0; 32],
            csrs,
            halted: false,
            halt_cnt: HALT_LATENCY,
            areg_latency: AREG_LATENCY,
            areg_cnt: AREG_LATENCY,
            exec_cnt: EXEC_LATENCY,
            exec_count: 0,
        };
        d.reset();
        d
    }

    fn set(&mut self, h: NetHandle, width: u32, value: u64) {
        self.sim.set(h, Logic::from_u64(value, width));
    }
    fn get(&mut self, h: NetHandle) -> u64 {
        self.sim.get(h).to_u64().expect("two-state")
    }
    fn slice(&mut self, h: NetHandle, hi: u32, lo: u32) -> u64 {
        self.sim.get(h).slice(hi, lo).to_u64().expect("two-state")
    }

    fn reset(&mut self) {
        self.set(self.rst_n, 1, 0);
        self.set(self.req_valid, 1, 0);
        self.set(self.resp_ready, 1, 1);
        self.set(self.hart_halted, 1, 0);
        self.set(self.hart_running, 1, 1);
        self.sim.step();
        self.sim.step();
        self.set(self.rst_n, 1, 1);
    }

    /// Service the mock hart against the DM's current outputs, then drive
    /// the given DMI request, sample the DMI side, and take one clock edge.
    fn tick(&mut self, req_valid: bool, op: u64, addr: u64, data: u64) -> DmiSample {
        // --- Run control: halt / resume / reset. ---
        let halt_req = self.get(self.halt_req) != 0;
        let resume_req = self.get(self.resume_req) != 0;
        let in_reset = (self.get(self.ndmreset) != 0) || (self.get(self.hartreset) != 0);

        let mut hd = HartDrive::default();

        // Reset: while asserted the hart is held and its reset is latched
        // into the DM (havereset); it comes up running when released.
        if in_reset {
            hd.hart_havereset = true;
            self.halted = false;
        }

        if !in_reset {
            // Halt.
            if halt_req && !self.halted {
                if self.halt_cnt > 0 {
                    self.halt_cnt -= 1;
                } else {
                    self.halted = true;
                }
            }
            if !halt_req {
                self.halt_cnt = HALT_LATENCY;
            }
            // Resume.
            if resume_req && self.halted {
                self.halted = false;
                hd.resume_ack = true;
            }
        }
        hd.hart_halted = self.halted && !in_reset;
        hd.hart_running = !self.halted && !in_reset;

        // --- Abstract register access. ---
        let areg_valid = self.get(self.areg_valid) != 0;
        if areg_valid && self.halted {
            if self.areg_cnt > 0 {
                self.areg_cnt -= 1;
            } else {
                hd.areg_ready = true;
                let regno = self.get(self.areg_regno);
                let write = self.get(self.areg_write) != 0;
                let size = self.get(self.areg_size);
                let wdata = self.get(self.areg_wdata);
                if (0x1000..=0x101f).contains(&regno) {
                    let idx = (regno - 0x1000) as usize;
                    if write {
                        if idx != 0 {
                            self.gpr[idx] = if size == 3 {
                                wdata
                            } else {
                                wdata & 0xFFFF_FFFF
                            };
                        }
                    } else {
                        let v = if idx == 0 { 0 } else { self.gpr[idx] };
                        hd.areg_rdata = if size == 3 { v } else { v & 0xFFFF_FFFF };
                    }
                } else if regno <= 0x0fff {
                    match self.csrs.get_mut(&regno) {
                        Some(cell) => {
                            if write {
                                *cell = if size == 3 {
                                    wdata
                                } else {
                                    wdata & 0xFFFF_FFFF
                                };
                            } else {
                                hd.areg_rdata = *cell;
                            }
                        }
                        None => hd.areg_except = true, // no such CSR: the hart faults
                    }
                } else {
                    hd.areg_except = true; // e.g. an FPR on a core without F
                }
            }
        } else {
            self.areg_cnt = self.areg_latency;
        }

        // --- Program-buffer execution. ---
        let exec_valid = self.get(self.exec_valid) != 0;
        if exec_valid && self.halted {
            if self.exec_cnt > 0 {
                self.exec_cnt -= 1;
            } else {
                hd.exec_ready = true;
                self.exec_count += 1;
                let pb0 = self.slice(self.progbuf_flat, 31, 0);
                let d0 = self.slice(self.data_rd_flat, 31, 0);
                if pb0 == PB_TRAP {
                    hd.exec_except = true;
                } else {
                    // The "program" adds progbuf0 to data0 and stores it back.
                    let nv = d0.wrapping_add(pb0) & 0xFFFF_FFFF;
                    hd.data_we = 1;
                    hd.data_wr = nv;
                }
            }
        } else {
            self.exec_cnt = EXEC_LATENCY;
        }

        // Drive the hart-facing inputs.
        self.set(self.hart_halted, 1, u64::from(hd.hart_halted));
        self.set(self.hart_running, 1, u64::from(hd.hart_running));
        self.set(self.resume_ack, 1, u64::from(hd.resume_ack));
        self.set(self.hart_havereset, 1, u64::from(hd.hart_havereset));
        self.set(self.areg_ready, 1, u64::from(hd.areg_ready));
        self.set(self.areg_rdata, 64, hd.areg_rdata);
        self.set(self.areg_except, 1, u64::from(hd.areg_except));
        self.set(self.exec_ready, 1, u64::from(hd.exec_ready));
        self.set(self.exec_except, 1, u64::from(hd.exec_except));
        self.set(self.data_we_hart, 2, hd.data_we);
        self.set(self.data_wr_hart, 64, hd.data_wr);

        // Drive the DMI request.
        self.set(self.req_valid, 1, u64::from(req_valid));
        self.set(self.req_op, 2, if req_valid { op } else { 0 });
        self.set(self.req_addr, 7, addr);
        self.set(self.req_data, 32, data);

        // Sample the DMI side the instant before the edge.
        let sample = DmiSample {
            req_ready: self.get(self.req_ready) != 0,
            resp_valid: self.get(self.resp_valid) != 0,
            resp_data: self.get(self.resp_data),
            resp_op: self.get(self.resp_op),
        };
        self.sim.step();
        sample
    }

    /// Idle for `n` clocks, servicing the mock hart.
    fn run(&mut self, n: u32) {
        for _ in 0..n {
            self.tick(false, 0, 0, 0);
        }
    }

    /// One complete DMI transaction: issue the request, then consume the
    /// response. Returns `(resp_data, resp_op)`.
    fn dmi(&mut self, op: u64, addr: u64, data: u64) -> (u64, u64) {
        // Issue until accepted.
        let mut accepted = false;
        for _ in 0..1000 {
            let s = self.tick(true, op, addr, data);
            if s.req_ready {
                accepted = true;
                break;
            }
        }
        assert!(accepted, "the DM never accepted a DMI request at {addr:#x}");
        // Consume the response.
        for _ in 0..1000 {
            let s = self.tick(false, 0, 0, 0);
            if s.resp_valid {
                return (s.resp_data, s.resp_op);
            }
        }
        panic!("the DM never answered the DMI request at {addr:#x}");
    }

    fn write(&mut self, addr: u64, data: u64) {
        let (_, op) = self.dmi(OP_WRITE, addr, data);
        assert_eq!(op, 0, "a DMI write to {addr:#x} did not succeed");
    }
    fn read(&mut self, addr: u64) -> u64 {
        let (d, op) = self.dmi(OP_READ, addr, 0);
        assert_eq!(op, 0, "a DMI read of {addr:#x} did not succeed");
        d
    }

    /// Bring the DM up and halt the hart.
    fn activate(&mut self) {
        self.write(A_DMCONTROL, DMACTIVE);
    }
    fn halt(&mut self) {
        self.write(A_DMCONTROL, DMACTIVE | HALTREQ);
        for _ in 0..50 {
            if bit(self.read(A_DMSTATUS), 9) {
                return;
            }
        }
        panic!("the hart never halted");
    }
    /// Spin until the abstract command engine is idle; returns cmderr.
    fn wait_idle(&mut self) -> u64 {
        for _ in 0..200 {
            let cs = self.read(A_ABSTRACTCS);
            if !bit(cs, 12) {
                return (cs >> 8) & 0x7;
            }
        }
        panic!("the abstract command never finished");
    }
    fn clear_cmderr(&mut self) {
        self.write(A_ABSTRACTCS, 0x7 << 8);
    }
}

#[test]
fn register_map_defaults() {
    let Some(_) = source() else {
        return;
    };
    let design = build();
    let mut d = Dm::new(&design);

    let st = d.read(A_DMSTATUS);
    assert_eq!(st & 0xF, 2, "dmstatus.version should read 2 (0.13.2)");
    assert!(bit(st, 7), "dmstatus.authenticated should be set");
    assert!(bit(st, 5), "dmstatus.hasresethaltreq should be set");

    let cs = d.read(A_ABSTRACTCS);
    assert_eq!(cs & 0xF, 2, "abstractcs.datacount should be 2");
    assert_eq!((cs >> 24) & 0x1F, 8, "abstractcs.progbufsize should be 8");
    assert_eq!((cs >> 8) & 0x7, 0, "abstractcs.cmderr should start clear");
    assert!(!bit(cs, 12), "abstractcs.busy should start clear");

    let hi = d.read(A_HARTINFO);
    assert_eq!(hi & 0xFFF, 0x380, "hartinfo.dataaddr");
    assert_eq!((hi >> 12) & 0xF, 2, "hartinfo.datasize should be datacount");
    assert!(
        bit(hi, 16),
        "hartinfo.dataaccess should be set (memory-mapped)"
    );
}

#[test]
fn halt_status_resume() {
    let Some(_) = source() else {
        return;
    };
    let design = build();
    let mut d = Dm::new(&design);

    d.activate();
    // Before a haltreq, the hart runs.
    let st = d.read(A_DMSTATUS);
    assert!(bit(st, 11) && bit(st, 10), "allrunning/anyrunning expected");
    assert!(!bit(st, 9), "the hart should not be halted yet");
    assert_eq!(d.read(A_HALTSUM0), 0, "haltsum0 should be 0 while running");

    // Halt.
    d.halt();
    let st = d.read(A_DMSTATUS);
    assert!(bit(st, 9) && bit(st, 8), "allhalted/anyhalted expected");
    assert!(!bit(st, 11), "allrunning should be clear when halted");
    assert_eq!(
        d.read(A_HALTSUM0),
        1,
        "haltsum0 bit0 should be set when halted"
    );

    // Resume.
    d.write(A_DMCONTROL, DMACTIVE | RESUMEREQ);
    let mut ran = false;
    for _ in 0..50 {
        let st = d.read(A_DMSTATUS);
        if bit(st, 11) && bit(st, 17) {
            ran = true;
            break;
        }
    }
    assert!(ran, "the hart never resumed with allresumeack set");
    assert!(
        !bit(d.read(A_DMSTATUS), 9),
        "the hart should be running again"
    );
}

#[test]
fn access_register_gpr() {
    let Some(_) = source() else {
        return;
    };
    let design = build();
    let mut d = Dm::new(&design);
    d.activate();
    d.halt();

    // Write a 64-bit value into x6 through data1:data0.
    let value: u64 = 0x0123_4567_89AB_CDEF;
    d.write(A_DATA0, value & 0xFFFF_FFFF);
    d.write(A_DATA1, value >> 32);
    d.write(A_COMMAND, areg_cmd(true, true, false, 3, gpr(6)));
    assert_eq!(d.wait_idle(), 0, "a GPR write should not error");
    assert_eq!(d.gpr[6], value, "the hart did not receive the GPR write");

    // Read it back.
    d.write(A_COMMAND, areg_cmd(false, true, false, 3, gpr(6)));
    assert_eq!(d.wait_idle(), 0, "a GPR read should not error");
    let got = d.read(A_DATA0) | (d.read(A_DATA1) << 32);
    assert_eq!(got, value, "the GPR read back wrong");

    // A 32-bit read touches only data0; data1 keeps its last value.
    d.gpr[7] = 0xAAAA_BBBB_CCCC_DDDD;
    d.write(A_DATA1, 0xFFFF_FFFF);
    d.write(A_COMMAND, areg_cmd(false, true, false, 2, gpr(7)));
    assert_eq!(d.wait_idle(), 0, "a 32-bit GPR read should not error");
    assert_eq!(
        d.read(A_DATA0),
        0xCCCC_DDDD,
        "32-bit read took the wrong half"
    );
    assert_eq!(d.read(A_DATA1), 0xFFFF_FFFF, "32-bit read disturbed data1");
}

#[test]
fn access_register_csr() {
    let Some(_) = source() else {
        return;
    };
    let design = build();
    let mut d = Dm::new(&design);
    d.activate();
    d.halt();

    let value: u64 = 0xDEAD_C0DE_1234_5678;
    d.write(A_DATA0, value & 0xFFFF_FFFF);
    d.write(A_DATA1, value >> 32);
    d.write(A_COMMAND, areg_cmd(true, true, false, 3, 0x340)); // mscratch
    assert_eq!(d.wait_idle(), 0, "a CSR write should not error");
    assert_eq!(d.csrs[&0x340], value, "the hart did not take the CSR write");

    d.write(A_COMMAND, areg_cmd(false, true, false, 3, 0x340));
    assert_eq!(d.wait_idle(), 0, "a CSR read should not error");
    let got = d.read(A_DATA0) | (d.read(A_DATA1) << 32);
    assert_eq!(got, value, "the CSR read back wrong");
}

#[test]
fn program_buffer_executes() {
    let Some(_) = source() else {
        return;
    };
    let design = build();
    let mut d = Dm::new(&design);
    d.activate();
    d.halt();

    // The mock "program" adds progbuf0 to data0 and writes data0 back.
    d.write(A_DATA0, 5);
    d.write(A_PROGBUF0, 0x100);
    // transfer=0, postexec=1: execute the program buffer only.
    d.write(A_COMMAND, areg_cmd(false, false, true, 3, 0));
    assert_eq!(
        d.wait_idle(),
        0,
        "program-buffer execution should not error"
    );
    assert_eq!(
        d.exec_count, 1,
        "the hart should have executed the buffer once"
    );
    assert_eq!(
        d.read(A_DATA0),
        5 + 0x100,
        "data0 was not updated by the program"
    );

    // A transfer followed by postexec: write x1, then run the program.
    d.write(A_DATA0, 0x40);
    d.write(A_PROGBUF0, 1);
    d.write(A_COMMAND, areg_cmd(true, true, true, 3, gpr(1)));
    assert_eq!(d.wait_idle(), 0, "transfer+postexec should not error");
    assert_eq!(
        d.gpr[1], 0x40,
        "the register transfer before postexec was lost"
    );
    assert_eq!(
        d.read(A_DATA0),
        0x41,
        "postexec did not run after the transfer"
    );
}

#[test]
fn cmderr_not_halted() {
    let Some(_) = source() else {
        return;
    };
    let design = build();
    let mut d = Dm::new(&design);
    d.activate();
    // The hart is running: an abstract command must not be performed.
    let before = d.gpr[2];
    d.write(A_DATA0, 0xFFFF_FFFF);
    d.write(A_COMMAND, areg_cmd(true, true, false, 3, gpr(2)));
    assert_eq!(
        d.wait_idle(),
        ERR_HALTRESUME,
        "a command while running is halt/resume error"
    );
    assert_eq!(d.gpr[2], before, "the command ran despite the hart running");

    // A further command is ignored until cmderr is cleared.
    d.write(A_COMMAND, areg_cmd(false, true, false, 3, gpr(2)));
    assert_eq!(
        d.wait_idle(),
        ERR_HALTRESUME,
        "cmderr should stay set and block commands"
    );
    d.clear_cmderr();
    assert_eq!(
        (d.read(A_ABSTRACTCS) >> 8) & 0x7,
        0,
        "cmderr did not clear (W1C)"
    );
}

#[test]
fn cmderr_unsupported() {
    let Some(_) = source() else {
        return;
    };
    let design = build();
    let mut d = Dm::new(&design);
    d.activate();
    d.halt();

    // Access Memory (cmdtype 2) is not supported.
    d.write(A_COMMAND, 2 << 24);
    assert_eq!(
        d.wait_idle(),
        ERR_NOTSUP,
        "Access Memory should be unsupported"
    );
    d.clear_cmderr();

    // A 128-bit access size is not supported.
    d.write(A_COMMAND, areg_cmd(false, true, false, 4, gpr(1)));
    assert_eq!(d.wait_idle(), ERR_NOTSUP, "aarsize 4 should be unsupported");
    d.clear_cmderr();
    assert_eq!(
        (d.read(A_ABSTRACTCS) >> 8) & 0x7,
        0,
        "cmderr should be clear again"
    );
}

#[test]
fn cmderr_exception() {
    let Some(_) = source() else {
        return;
    };
    let design = build();
    let mut d = Dm::new(&design);
    d.activate();
    d.halt();

    // A CSR the hart does not implement faults -> exception.
    d.write(A_COMMAND, areg_cmd(false, true, false, 3, 0x7FF));
    assert_eq!(d.wait_idle(), ERR_EXCEPT, "an unknown CSR should fault");
    d.clear_cmderr();

    // A trapping program buffer -> exception.
    d.write(A_PROGBUF0, PB_TRAP);
    d.write(A_COMMAND, areg_cmd(false, false, true, 3, 0));
    assert_eq!(
        d.wait_idle(),
        ERR_EXCEPT,
        "a trapping program buffer should fault"
    );
    d.clear_cmderr();
    assert_eq!(
        (d.read(A_ABSTRACTCS) >> 8) & 0x7,
        0,
        "cmderr should be clear again"
    );
}

#[test]
fn request_reset() {
    let Some(_) = source() else {
        return;
    };
    let design = build();
    let mut d = Dm::new(&design);
    d.activate();

    // Assert ndmreset and hartreset; the hart's reset latches into
    // allhavereset.
    d.write(A_DMCONTROL, DMACTIVE | NDMRESET | HARTRESET);
    assert_eq!(
        d.read(A_DMCONTROL) & NDMRESET,
        NDMRESET,
        "ndmreset should read back"
    );
    assert_eq!(
        d.read(A_DMCONTROL) & HARTRESET,
        HARTRESET,
        "hartreset should read back"
    );
    d.run(4);
    assert!(
        bit(d.read(A_DMSTATUS), 19),
        "allhavereset should latch the hart reset"
    );
    assert!(bit(d.read(A_DMSTATUS), 18), "anyhavereset should latch too");

    // Deassert reset and acknowledge havereset.
    d.write(A_DMCONTROL, DMACTIVE);
    d.run(4);
    d.write(A_DMCONTROL, DMACTIVE | ACKHAVERESET);
    assert!(
        !bit(d.read(A_DMSTATUS), 19),
        "ackhavereset did not clear havereset"
    );
}

#[test]
fn cmderr_busy() {
    let Some(_) = source() else {
        return;
    };
    let design = build();
    let mut d = Dm::new(&design);
    d.activate();
    d.halt();

    // Make the register access take many cycles so a second DMI access
    // lands while the engine is busy.
    d.areg_latency = 30;
    d.write(A_PROGBUF0, 0); // a baseline the busy write must not change
    d.write(A_COMMAND, areg_cmd(false, true, false, 3, gpr(1)));
    // While busy, a program-buffer (or data) access is refused.
    d.write(A_PROGBUF0, 0x1234);
    assert_eq!(
        d.wait_idle(),
        ERR_BUSY,
        "an access while busy sets cmderr = busy"
    );
    assert_eq!(
        d.read(A_PROGBUF0),
        0,
        "the busy write should have been dropped"
    );
    d.clear_cmderr();
    d.areg_latency = AREG_LATENCY;

    // After clearing, the engine works again.
    d.write(A_COMMAND, areg_cmd(false, true, false, 3, gpr(1)));
    assert_eq!(
        d.wait_idle(),
        0,
        "the engine should work after cmderr is cleared"
    );
}

#[test]
fn abstractauto_reexecutes() {
    let Some(_) = source() else {
        return;
    };
    let design = build();
    let mut d = Dm::new(&design);
    d.activate();
    d.halt();

    // Set up a postexec command and arm autoexec on data0.
    d.write(A_PROGBUF0, 1);
    d.write(A_DATA0, 10);
    d.write(A_COMMAND, areg_cmd(false, false, true, 3, 0));
    assert_eq!(d.wait_idle(), 0, "the first execution should succeed");
    assert_eq!(d.exec_count, 1, "the command should have run once");
    assert_eq!(d.read(A_DATA0), 11, "data0 should be 11 after one run");

    d.write(A_ABSTRACTAUTO, 1); // autoexecdata bit 0
    // A plain access to data0 now re-runs the program.
    let _ = d.read(A_DATA0);
    assert_eq!(
        d.wait_idle(),
        0,
        "the auto-triggered execution should succeed"
    );
    assert_eq!(d.exec_count, 2, "accessing data0 should re-run the command");
}
