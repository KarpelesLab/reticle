//! A processor program fills RSP DMEM and starts the RDP over XBUS.
//! Exercise the complete path through both cores, including the DMEM
//! boundary where the fetch address wraps but DPC_CURRENT keeps going.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64_asm;
mod n64_bench;
mod sdram_model;

use std::fmt::Write;

use n64_bench::{Console, Setup, core_design, n32, root, sdram_design};

const FB: u32 = 0x4000;
const LIST: [u64; 7] = [
    0x3F10_0007_0000_4000, // SET_COLOR_IMAGE at FB, eight RGBA16 pixels wide
    0x2D00_0000_0001_C01C, // SET_SCISSOR, bottom edge at y = 7
    0x2F30_0000_0000_0000, // SET_OTHER_MODES, fill cycle
    0x3700_0000_07C1_07C1, // SET_FILL_COLOR
    0x3601_C01C_0000_0000, // FILL_RECTANGLE from (0,0) through (7,7)
    0x2700_0000_0000_0000, // SYNC_PIPE
    0x2900_0000_0000_0000, // SYNC_FULL
];

fn program(start: u32, end: u32) -> n64_asm::Image {
    let mut source = String::from("li t0, 0xA4000000\n");
    for (i, word) in LIST.iter().enumerate() {
        let offset = (start + 8 * n32(i)) & 0xFFF;
        for (value, at) in [(word >> 32, offset), (word & 0xFFFF_FFFF, offset + 4)] {
            writeln!(source, "li t1, {value:#x}\nsw t1, {at}(t0)").unwrap();
        }
    }
    write!(
        source,
        "
        li t0, 0xA4100000
        li t1, 2
        sw t1, 12(t0)           # DPC_STATUS, set XBUS
        li t1, {start}
        sw t1, 0(t0)            # DPC_START
        li t1, {end}
        sw t1, 4(t0)            # DPC_END
        li t2, 0xA4300000
wait:   lw t1, 8(t2)            # MI_INTR, wait for SYNC_FULL
        andi t1, t1, 0x20
        beqz t1, wait
        nop
        lw s0, 12(t0)           # DPC_STATUS
        lw s1, 8(t0)            # DPC_CURRENT
done:   b done
        nop"
    )
    .unwrap();
    n64_asm::assemble(&source, 0xBFC0_0000, &[]).unwrap()
}

#[test]
fn the_rdp_draws_from_rsp_dmem_and_wraps_at_4_kib() {
    if !root().join("examples/n64/reticle.proj").is_file() {
        println!("skipping: examples/n64 is not in this copy of the crate");
        return;
    }
    let design = core_design(true);
    let sdram = sdram_design();
    let len = 8 * n32(LIST.len());
    // The three placements in tests/n64_rdp.rs and one with the very
    // first command at DMEM's last doubleword.
    for start in [0, 0x1000 - len, 0xFF0, 0xFF8] {
        let end = start + len;
        let stub = program(start, end);
        let mut c = Console::new(&design, &sdram, &stub, &[], Setup::default());
        c.load(FB / 2, &[0xAA; 128]);
        c.watch("xbus_ready", &["xbus_req", "xbus_addr", "xbus_data"]);

        // Read the actual CPU load results in s0 and s1. A hung list
        // leaves the processor in the MI interrupt polling loop.
        for (reg, expected) in [(16, 0x81), (17, end)] {
            c.run_until(4_000, "RDP completion over XBUS", |c| {
                c.last.is_some_and(|step| step.reg == reg)
            });
            assert_eq!(
                c.last.unwrap().value,
                u64::from(expected),
                "from {start:#x}, register {reg}"
            );
        }
        assert_eq!(c.traps, 0);
        assert_eq!(c.log.len(), LIST.len(), "from {start:#x}");
        for (i, (_, _, transfer)) in c.log.iter().enumerate() {
            let addr = (start + 8 * n32(i)) & 0xFFF;
            assert_eq!(
                transfer,
                &[1, u64::from(addr / 8), LIST[i]],
                "DMEM {addr:#x}"
            );
        }

        // Seven rows painted and one clipped. The framebuffer still
        // goes to RDRAM even when all commands came from DMEM.
        for i in 0..32 {
            let expected = if i < 28 { 0x07C1_07C1 } else { 0xAAAA_AAAA };
            assert_eq!(
                c.rdram_word(FB + i * 4),
                expected,
                "from {start:#x}, word {i}"
            );
        }
        c.check_sdram();
    }
}
