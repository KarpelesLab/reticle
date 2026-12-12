//! `ip/video/ppu5c77` on an XC7A100T: where its memories go, with the
//! save-state port left out and with it built.
//!
//! The unit has 64 KiB of VRAM. As lookup-table RAM that is 6144
//! `RAM64M`, more of them than the part has, and a memory goes there
//! whenever its read is not a block RAM's: one register, loaded every
//! clock and from nothing but the array. The save-state port once put a
//! second register behind each read and made the first one loadable, and
//! a console for a board with an XC7A100T, built with the port, no longer
//! fitted the part. Nothing here simulates: `tests/ip_ppu5c77.rs` holds
//! what the unit does, and this file holds where it is put.
//!
//! | Test | What it holds |
//! |------|---------------|
//! | `the_memories_are_block_ram_with_and_without_the_save_port` | VRAM, OAM's words, CGRAM and the sprite line buffer are each in the block RAMs the README counts, one copy of each, whether `SS_ENABLE` is 0 or 1; only the two 32-entry memories are lookup-table RAM; the port costs lookup tables and no memory |
//!
//! ## What this would and would not catch
//!
//! It fails on the unit as it was: with `SS_ENABLE = 1` VRAM fell back
//! with "this memory has an asynchronous read port", and with
//! `SS_ENABLE = 0` CGRAM and the line buffer were each held twice, for a
//! read that the port's absence had left with nothing to read it. It
//! would catch any later change that gives a memory a second read
//! register or a load.
//!
//! It does not place or route, so it cannot say the unit fits beside
//! anything, and it reads the flow's own report of what it mapped: a
//! block RAM built wrongly is `tests/fpga_flow.rs`'s to find.

#![cfg(all(feature = "verilog", feature = "synth", feature = "fpga"))]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use reticle::diag::{Diagnostics, Severity};
use reticle::fpga::{self, Constraints, FpgaOptions};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

const SOURCE: &str = "ip/video/ppu5c77/rtl/ppu5c77.v";
const DEVICE: &str = "xc7a100t-fgg484";

/// What the flow made of the unit's memories.
struct Footprint {
    /// Memory to (primitive, blocks, copies).
    block_rams: BTreeMap<String, (String, u32, u32)>,
    /// Memory to the reason it is not in a block RAM.
    fallbacks: BTreeMap<String, String>,
    luts: usize,
}

/// The unit alone through the Artix-7 flow, as `reticle fpga` maps
/// memories on a 7-series part, or `None` when this copy of the crate
/// does not carry `ip/`.
fn footprint(ss_enable: bool) -> Option<Footprint> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(SOURCE);
    let Ok(text) = fs::read_to_string(&path) else {
        println!("skipping: {SOURCE} is not in this copy of the crate");
        return None;
    };
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map.add(SOURCE.to_owned(), &text).expect("the source fits");
    let parsed = parse_source(
        &mut map,
        id,
        Dialect::Verilog2005,
        &mut NoIncludes,
        &mut diags,
    );
    let options = ElabOptions::new(Dialect::Verilog2005)
        .with_top("ppu5c77")
        .with_param("SS_ENABLE", if ss_enable { "1" } else { "0" });
    let design = elaborate(&[&parsed], &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let mut design = design.expect("ppu5c77 elaborates");
    let top = design.top.expect("a top");

    let device = fpga::target(DEVICE).expect("the XC7A100T is a built-in device");
    let file = map.add("none.rcf", "").expect("fits");
    let mut constraints = Constraints::parse("", file, &mut diags);
    constraints.merge_attrs(&design, top, &mut diags);
    let mut options = FpgaOptions::default();
    options.map.vivado_memories = true;
    let flow = fpga::synthesize_for(&mut design, top, device, &constraints, &options, &mut diags)
        .unwrap_or_else(|e| panic!("the Artix-7 flow failed: {e:?}"));
    let errors: Vec<String> = diags
        .iter()
        .filter(|d| d.severity >= Severity::Error)
        .map(|d| d.message.clone())
        .collect();
    assert!(errors.is_empty(), "the Artix-7 flow reported: {errors:#?}");

    Some(Footprint {
        block_rams: flow
            .primitives
            .block_rams
            .iter()
            .map(|b| {
                (
                    b.memory.clone(),
                    (b.primitive.clone(), b.blocks(), b.copies),
                )
            })
            .collect(),
        fallbacks: flow
            .primitives
            .bram_fallbacks
            .iter()
            .map(|f| (f.memory.clone(), f.reason.clone()))
            .collect(),
        luts: flow.luts,
    })
}

#[test]
fn the_memories_are_block_ram_with_and_without_the_save_port() {
    let Some(plain) = footprint(false) else {
        return;
    };
    let Some(saving) = footprint(true) else {
        return;
    };

    // The README's table: sixteen RAMB36E1 of VRAM and three RAMB18E1.
    let expected: BTreeMap<String, (String, u32, u32)> = [
        ("vram_lo", "RAMB36E1", 8),
        ("vram_hi", "RAMB36E1", 8),
        ("oam_lo", "RAMB18E1", 1),
        ("cgram", "RAMB18E1", 1),
        ("objbuf", "RAMB18E1", 1),
    ]
    .into_iter()
    .map(|(memory, primitive, blocks)| (memory.to_owned(), (primitive.to_owned(), blocks, 1)))
    .collect();
    for (name, built) in [("SS_ENABLE = 0", &plain), ("SS_ENABLE = 1", &saving)] {
        println!("{name}: {} LUTs", built.luts);
        for (memory, (primitive, blocks, copies)) in &built.block_rams {
            println!("  {memory} -> {blocks} x {primitive}, {copies} copy");
        }
        for (memory, reason) in &built.fallbacks {
            println!("  {memory} -> not a block RAM ({reason})");
        }
        assert_eq!(
            built.block_rams, expected,
            "{name}: the memories in block RAM are not the five the README counts"
        );
        // Thirty-two entries each: under the flow's block RAM threshold,
        // and lookup-table RAM with the port or without it.
        let left: Vec<&str> = built.fallbacks.keys().map(String::as_str).collect();
        assert_eq!(
            left,
            ["oam_hi", "obj_list"],
            "{name}: other memories than the two small ones are out of block RAM: {:#?}",
            built.fallbacks
        );
    }

    // The port is a 1361-bit load and five kept words: lookup tables.
    // 2687 without and 3789 with when this was written, as this test
    // maps (`reticle fpga` on the command line maps 4107 and 5234); the
    // bounds are to notice a blow-up by.
    assert!(plain.luts < 3_500, "{} LUTs without the port", plain.luts);
    assert!(saving.luts < 4_800, "{} LUTs with the port", saving.luts);
}
