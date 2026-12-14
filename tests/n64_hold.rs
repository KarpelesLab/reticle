//! A warm reset may interrupt a transaction that the SDRAM controller
//! already accepted. Exercise the real controller and the memory model
//! through the same port wiring as n64_console.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64_asm;
mod n64_bench;
mod sdram_model;

use n64_bench::{Console, ROM_BASE, Setup, core_design, root, sdram_design};

fn example() -> bool {
    let here = root().join("examples/n64/reticle.proj").is_file();
    if !here {
        println!("skipping: examples/n64 is not in this copy of the crate");
    }
    here
}

fn controller(c: &Console<'_>, name: &str) -> u64 {
    let net = c.ctl.net(&format!("{}.{name}", c.ctl.top_name())).unwrap();
    c.ctl.get(net).to_u64().unwrap()
}

/// The bench forwards the controller's registered answers just before
/// the edge. Sample that side directly to see the upcoming handshake.
fn await_command(c: &mut Console<'_>, port: u32, write: bool) {
    let mask = 1 << port;
    let valid = c.core_net("s_cmd_valid");
    let we = c.core_net("s_cmd_we");
    c.run_until(1_000, "SDRAM command", |c| {
        c.get(valid) & controller(c, "cmd_ready") & mask != 0
    });
    assert_eq!(c.get(we) & mask != 0, write);
}

#[test]
fn the_loader_can_write_after_a_warm_reset_during_a_store() {
    if !example() {
        return;
    }
    let design = core_design(true);
    let sdram = sdram_design();
    // One uncached store is a two-beat burst on port zero.
    let stub = n64_asm::assemble(
        "li t0, 0xA0004000
         li t1, 0x12345678
         sw t1, 0(t0)
  done:  b done
         nop",
        0xBFC0_0000,
        &[],
    )
    .unwrap();
    for (beats, expected) in [(0, 0xAABB_CCDD), (1, 0x1234_CCDD), (2, 0x1234_5678)] {
        let mut c = Console::new(&design, &sdram, &stub, &[], Setup::default());
        c.load(0x2000, &[0xAA, 0xBB, 0xCC, 0xDD]);
        await_command(&mut c, 0, true);
        c.clock();
        let valid = c.core_net("s_wr_valid");
        for beat in 1..=beats {
            c.run_until(128, "store data", |c| {
                c.get(valid) & controller(c, "wr_ready") & 1 != 0
            });
            if beat == beats {
                c.input("hold", 1);
            }
            c.clock();
        }
        if beats == 0 {
            c.input("hold", 1);
            c.clock();
        }

        // Replacing the cartridge should not wait forever for a write
        // beat the reset core no longer has.
        c.input("ld_addr", u64::from(ROM_BASE));
        c.input("ld_data", 0x8037);
        c.input("ld_valid", 1);
        let ready = c.core_net("ld_ready");
        c.run_until(256, "loader after warm reset", |c| c.get(ready) != 0);
        c.clock();
        c.input("ld_valid", 0);
        for _ in 0..64 {
            c.clock();
        }
        assert_eq!(c.sdram.mem.get(&ROM_BASE), Some(&0x8037));
        assert_eq!(c.rdram_word(0x4000), expected, "after {beats} beats");
        c.check_sdram();
    }
}

#[test]
fn a_short_hold_waits_for_old_sdram_traffic_before_restarting() {
    if !example() {
        return;
    }
    let design = core_design(true);
    let sdram = sdram_design();

    // A 32-byte PI DMA makes a full sixteen-beat write. Check the
    // maximum length, where a four-bit remaining count would wrap.
    let dma = "li t0, 0xA4600000
               li t1, 0x4000
               sw t1, 0(t0)
               li t1, 0x10000000
               sw t1, 4(t0)
               li t1, 31
               sw t1, 12(t0)";
    for (access, port, write) in [
        (dma, 0, true),
        ("li t0, 0xA0004000\nlw t1, 0(t0)", 0, false),
        ("li t0, 0xB0000000\nlw t1, 0(t0)", 1, false),
    ] {
        let stub =
            n64_asm::assemble(&format!("{access}\ndone: b done\nnop"), 0xBFC0_0000, &[]).unwrap();
        let mut c = Console::new(&design, &sdram, &stub, &[0x5A; 32], Setup::default());
        // The command and the warm reset are sampled on the same edge.
        await_command(&mut c, port, write);
        if write {
            let len = c.core_net("s_cmd_len");
            assert_eq!(c.get(len) & 15, 15);
        }
        c.input("hold", 1);
        c.clock();
        c.input("hold", 0);
        let reset = c.core_net("core_rst_n");
        let valid = c.core_net("s_wr_valid");
        let be = c.core_net("s_wr_be");
        let mut remaining = 16;
        c.run_until(128, "last beat during hold", |c| {
            assert_eq!(c.get(reset), 0, "restarted while draining {access}");
            if write {
                if c.get(valid) & controller(c, "wr_ready") & 1 != 0 {
                    assert_eq!(c.get(be) & 3, 0, "abandoned data must be masked");
                    remaining -= 1;
                }
                remaining == 0
            } else {
                controller(c, "rd_valid") & controller(c, "rd_last") & (1 << port) != 0
            }
        });
        c.clock();
        c.run_until(4, "restart after draining", |c| c.get(reset) != 0);
        await_command(&mut c, port, write);
        c.check_sdram();
    }
}

/// A 16-bit framebuffer read queues its colour burst while the coverage
/// burst is still in flight. A one-cycle hold must drain both responses.
#[test]
fn a_hold_between_coverage_and_colour_drains_both_bursts() {
    if !example() {
        return;
    }
    let design = core_design(true);
    let sdram = sdram_design();
    let list = [
        0x3f10_000f_0000_6000u64, // RGBA16, sixteen pixels
        0x2d00_0000_0004_0004,    // scissor
        0x2f00_0000_0000_0040,    // image read
        0x3604_0004_0000_0000,    // rectangle
        0x2900_0000_0000_0000,    // sync full
    ];
    let stub = n64_asm::assemble(
        "li t0, 0xA4100000
         li t1, 0x2000
         sw t1, 0(t0)
         li t1, 0x2028
         sw t1, 4(t0)
  done:  b done
         nop",
        0xBFC0_0000,
        &[],
    )
    .unwrap();
    let mut c = Console::new(&design, &sdram, &stub, &[], Setup::default());
    c.load(
        0x1000,
        &list
            .into_iter()
            .flat_map(u64::to_be_bytes)
            .collect::<Vec<_>>(),
    );
    let valid = c.core_net("s_cmd_valid");
    let addr = c.core_net("m_cmd_addr");
    c.run_until(2000, "the RDP's colour burst", |c| {
        c.get(valid) & controller(c, "cmd_ready") & 1 != 0 && c.get(addr) == 0x3000
    });
    c.input("hold", 1);
    c.clock();
    c.input("hold", 0);
    let reset = c.core_net("core_rst_n");
    for name in ["coverage", "colour"] {
        c.run_until(128, name, |c| {
            assert_eq!(c.get(reset), 0, "restarted before {name} drained");
            controller(c, "rd_valid") & controller(c, "rd_last") & 1 != 0
        });
        c.clock();
    }
    c.run_until(4, "restart after both bursts", |c| c.get(reset) != 0);
    c.check_sdram();
}
