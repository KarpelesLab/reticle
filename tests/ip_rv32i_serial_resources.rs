//! What `ip/cpu/rv32i_serial` costs, measured with Reticle's own FPGA flow.
//!
//! Each build is the core as the top of its own design, mapped by
//! [`fpga::synthesize_for`] with the options `reticle fpga` uses for that
//! family (the 7 series' Vivado-style memories and synthesis included), so
//! a row here is what `reticle fpga ip/cpu/rv32i_serial/rtl/rv32i_serial.v
//! --device <name> --param CHUNK=<c> --param CSR=<0|1> [--param ILLEGAL=0]
//! --report` prints.
//! Every port takes an IO buffer, which costs no lookup table; dropped into
//! a system the buffers go and the logic stays, less whatever the system
//! leaves unread (`dbg_*`, for one, is free to leave open).
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `footprint_at_every_width_and_target` | every width (1, 2, 4, 8) without CSRs, with them, and with them but without the illegal-instruction check, maps on an ECP5, two iCE40s and an Artix-7 without an error or an unmapped cell; the register store is block RAM on all of them (two blocks, one per read port; four on an iCE40 for the one build too deep for its block) and never lookup tables; and at CHUNK = 4 the lookup-table counts stay under the bounds below |
//!
//! The bounds are a few per cent above what was measured on 2026-12-10, so
//! that a change which costs logic fails here and has to say why. They
//! count work, not time. The whole table is printed; the package README
//! has it.
//!
//! What it would not catch: a core that maps small and computes nothing.
//! `tests/ip_rv32i_serial_smoke.rs` is what runs programs on it, and no
//! build here was placed, routed or loaded into a part.

#![cfg(all(feature = "verilog", feature = "synth", feature = "fpga"))]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use reticle::diag::{Diagnostics, Severity};
use reticle::fpga::{self, Constraints, FpgaOptions};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

const SOURCE: &str = "ip/cpu/rv32i_serial/rtl/rv32i_serial.v";

/// The devices measured, with the lookup-table cell each counts in.
const DEVICES: [(&str, &str, &str); 4] = [
    ("ECP5 12F", "ecp5-12f-CABGA256", "LUT4"),
    ("iCE40 UP5K", "ice40-up5k-sg48", "SB_LUT4"),
    ("iCE40 HX8K", "ice40-hx8k-ct256", "SB_LUT4"),
    ("Artix-7 35T", "xc7a35t-cpg236", "LUT6"),
];

/// The builds measured: (CSR, ILLEGAL). ILLEGAL only means anything with
/// CSR.
const BUILDS: [(u32, u32); 3] = [(0, 1), (1, 1), (1, 0)];

/// Lookup tables at CHUNK = 4: (device, (CSR, ILLEGAL), at most).
/// Measured on 2026-12-10: 351, 553 and 497 `LUT4` on the ECP5; 361, 563
/// and 505 `SB_LUT4` on the UP5K.
const BOUNDS: [(&str, (u32, u32), usize); 6] = [
    ("ecp5-12f-CABGA256", (0, 1), 365),
    ("ecp5-12f-CABGA256", (1, 1), 575),
    ("ecp5-12f-CABGA256", (1, 0), 515),
    ("ice40-up5k-sg48", (0, 1), 375),
    ("ice40-up5k-sg48", (1, 1), 585),
    ("ice40-up5k-sg48", (1, 0), 525),
];

/// The block each family keeps the register store in.
fn block_ram(family: &str) -> &'static str {
    match family {
        "ecp5" => "DP16KD",
        "ice40" => "SB_RAM40_4K",
        _ => "RAMB18E1",
    }
}

fn source() -> Option<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(SOURCE);
    if let Ok(text) = fs::read_to_string(&path) {
        Some(text)
    } else {
        println!("skipping: {SOURCE} is not in this copy of the crate");
        None
    }
}

/// One build's cells, by type, and its lookup-table depth.
fn measure(
    text: &str,
    device_name: &str,
    chunk: u32,
    (csr, illegal): (u32, u32),
) -> (BTreeMap<String, usize>, u32) {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map.add(SOURCE.to_owned(), text).expect("the source fits");
    let parsed = parse_source(
        &mut map,
        id,
        Dialect::Verilog2005,
        &mut NoIncludes,
        &mut diags,
    );
    let options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("rv32i_serial")
        .with_param("CHUNK", chunk.to_string().as_str())
        .with_param("CSR", csr.to_string().as_str())
        .with_param("ILLEGAL", illegal.to_string().as_str());
    let mut design = elaborate(&[&parsed], &options, &mut diags).expect("a design");
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let top = design.top.expect("a top");
    let device = fpga::target(device_name).unwrap_or_else(|| panic!("no device {device_name}"));
    // As `reticle fpga` sets them.
    let mut options = FpgaOptions {
        wide_muxes: true,
        ..FpgaOptions::default()
    };
    options.map.vivado_memories = device.family == "xc7";
    options.vivado_synthesis = device.family == "xc7";
    let constraints = Constraints::default();
    let report = fpga::synthesize_for(&mut design, top, device, &constraints, &options, &mut diags)
        .unwrap_or_else(|e| panic!("CHUNK={chunk} CSR={csr} on {device_name}: {e:?}"));
    let errors: Vec<String> = diags
        .iter()
        .filter(|d| d.severity >= Severity::Error)
        .map(|d| d.message.clone())
        .collect();
    assert!(
        errors.is_empty(),
        "CHUNK={chunk} CSR={csr} on {device_name}:\n  {}",
        errors.join("\n  ")
    );
    (report.netlist.into_iter().collect(), report.lut_depth)
}

#[test]
fn footprint_at_every_width_and_target() {
    let Some(text) = source() else { return };
    println!("| Target | CHUNK | CSR | ILLEGAL | LUTs | Carry | Flip-flops | Block RAM | Depth |");
    println!("|---|---|---|---|---|---|---|---|---|");
    for (label, name, lut) in DEVICES {
        let family = fpga::target(name).expect("a device").family.clone();
        let bram = block_ram(&family);
        for (csr, illegal) in BUILDS {
            for chunk in [1, 2, 4, 8] {
                let (cells, depth) = measure(&text, name, chunk, (csr, illegal));
                let count = |prefix: &str| -> usize {
                    cells
                        .iter()
                        .filter(|(k, _)| k.starts_with(prefix))
                        .map(|(_, n)| n)
                        .sum()
                };
                let generic: Vec<&String> = cells.keys().filter(|k| k.starts_with('$')).collect();
                assert!(
                    generic.is_empty(),
                    "CHUNK={chunk} CSR={csr} on {name} left {generic:?} unmapped"
                );
                // The register store is block RAM, a block per read port,
                // and no part of it fell back to lookup tables or
                // flip-flops. One build needs two a port: with CSRs the
                // store is 128 rows, which at one bit a chunk is 4096 x 1,
                // and the iCE40's block is at most 2048 deep.
                let blocks = if family == "ice40" && chunk == 1 && csr == 1 {
                    4
                } else {
                    2
                };
                assert_eq!(
                    count(bram),
                    blocks,
                    "CHUNK={chunk} CSR={csr} on {name}: {cells:?}"
                );
                for lutram in ["TRELLIS_DPR16X4", "RAM32", "RAM64", "RAM128", "RAM256"] {
                    assert_eq!(
                        count(lutram),
                        0,
                        "CHUNK={chunk} CSR={csr} on {name}: {cells:?}"
                    );
                }
                let luts = cells.get(lut).copied().unwrap_or(0);
                let carry = count("CCU2C") + count("SB_CARRY") + count("CARRY4");
                let ffs = count("TRELLIS_FF") + count("SB_DFF") + count("FD");
                println!(
                    "| {label} | {chunk} | {csr} | {illegal} | {luts} {lut} | {carry} | {ffs} | {} {bram} | {depth} |",
                    count(bram)
                );
                if chunk == 4
                    && let Some((_, _, most)) = BOUNDS
                        .iter()
                        .find(|(d, b, _)| *d == name && *b == (csr, illegal))
                {
                    assert!(
                        luts <= *most,
                        "CHUNK=4 CSR={csr} ILLEGAL={illegal} on {name}: {luts} {lut}, more than \
                         the {most} it was"
                    );
                }
            }
        }
    }
}
