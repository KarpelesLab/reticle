//! A synchronous ROM infers the same block RAM whether the register it
//! reads into is signed or unsigned.
//!
//! The two designs below differ only in the `signed` on the output
//! register. `d <= rom[a]` lowers to the read port driving `d` directly
//! when `d` is unsigned, and to `d <= resize(rom[a], sN)` — a cast of the
//! same width, reinterpreting the bits, not changing them — when `d` is
//! signed. The register-to-read fusion in `synth::proc` once matched only
//! the bare net, so the signed design kept an asynchronous read and a
//! flip-flop, which no block RAM can hold (a block reads on a clock edge):
//! it was left as a generic `$memrd` and the device could not place it,
//! while the unsigned design mapped to one `RAMB18E1`. This is issue #12.
//!
//! # What this would and would not catch
//!
//! It would catch the fusion ceasing to see through a width-preserving
//! signedness cast — the exact regression of #12 — and more broadly any
//! change that stops a signed registered read from inferring block RAM
//! when the unsigned one does, on the 7 series with the default (legacy)
//! memory mapping, which is the mode the bug was reported in and the one
//! where nothing else rescues the read. It also pins that the two map to
//! the *same* set of memories, so a fix that mapped the signed design some
//! other way would still fail. It would not catch a wrong *value* read
//! from the block (the bits are proven elsewhere, by the mapped-netlist
//! equivalence and bitstream checks), nor anything about a part: this is
//! inference only, run against a built-in device file with no fabric
//! database and no place-and-route.

#![cfg(all(feature = "fpga", feature = "cli", feature = "verilog"))]

use std::rc::Rc;

use reticle::diag::{Diagnostics, Severity};
use reticle::fpga::{self, Constraints, FpgaOptions};
use reticle::sim::MemoryFiles;
use reticle::source::SourceMap;
use reticle::synth::SynthOptions;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

const DEVICE: &str = "xc7a35t-ftg256";

const ROM_UNSIGNED: &str = "\
module rom_u (input wire clk, input wire [9:0] a, output reg [11:0] d);
    reg [11:0] rom [0:1023];
    initial $readmemh(\"rom.hex\", rom);
    always @(posedge clk) d <= rom[a];
endmodule
";

const ROM_SIGNED: &str = "\
module rom_s (input wire clk, input wire [9:0] a, output reg signed [11:0] d);
    reg [11:0] rom [0:1023];
    initial $readmemh(\"rom.hex\", rom);
    always @(posedge clk) d <= rom[a];
endmodule
";

/// A 1024-word image for the `$readmemh`, generated here so no data file is
/// committed: three hex digits a line, the low twelve bits of the index, so
/// the contents are anything but uniform.
fn rom_files() -> MemoryFiles {
    let mut hex = String::with_capacity(1024 * 4);
    for i in 0..1024u32 {
        hex.push_str(&format!("{:03x}\n", i & 0xfff));
    }
    let mut files = MemoryFiles::new();
    files.insert("rom.hex", hex);
    files
}

/// The names of the memories the flow turned into block RAM, when the
/// design maps with no error.
fn block_ram_memories(text: &str, top: &str) -> Vec<String> {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map.add(format!("{top}.v"), text.to_owned()).expect("fits");
    let file = parse_source(
        &mut map,
        id,
        Dialect::Verilog2005,
        &mut NoIncludes,
        &mut diags,
    );
    let mut design = elaborate(
        &[&file],
        &ElabOptions::new(Dialect::Verilog2005).with_top(top),
        &mut diags,
    )
    .expect("the design elaborates");
    assert!(!diags.has_errors(), "elaboration: {}", diags.render(&map));

    let module = design.top.expect("a top");
    let device = fpga::target(DEVICE).expect("the XC7A35T is a built-in device");
    let options = FpgaOptions {
        synth: SynthOptions {
            files: Some(Rc::new(rom_files())),
            ..SynthOptions::default()
        },
        ..FpgaOptions::default()
    };
    let mut diags = Diagnostics::new();
    let flow = fpga::synthesize_for(
        &mut design,
        module,
        device,
        &Constraints::new(),
        &options,
        &mut diags,
    )
    .unwrap_or_else(|e| panic!("`{top}` did not map: {e:?}"));
    let errors: Vec<String> = diags
        .iter()
        .filter(|d| d.severity >= Severity::Error)
        .map(|d| d.message.clone())
        .collect();
    assert!(errors.is_empty(), "`{top}` reported: {errors:?}");
    assert!(
        flow.netlist.iter().all(|(cell, _)| !cell.starts_with('$')),
        "`{top}` left a generic cell: {:?}",
        flow.netlist
    );

    let mut names: Vec<String> = flow
        .primitives
        .block_rams
        .iter()
        .map(|b| b.memory.clone())
        .collect();
    names.sort();
    names
}

#[test]
fn a_signed_destination_infers_the_same_block_ram_as_an_unsigned_one() {
    let unsigned = block_ram_memories(ROM_UNSIGNED, "rom_u");
    let signed = block_ram_memories(ROM_SIGNED, "rom_s");
    assert_eq!(
        unsigned,
        ["rom"],
        "the unsigned ROM should map to block RAM"
    );
    assert_eq!(
        signed, unsigned,
        "a signed read destination should infer block RAM exactly as the unsigned one does"
    );
}
