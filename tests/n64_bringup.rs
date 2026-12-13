//! The autonomous diagnostic uses the real loader writes and the real
//! boot stub. The controller trains against an idealised fixed-latency
//! read pipeline. The PHY's pin timing is tested in ip_sdram_burst.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64_asm;
mod n64_bench;
mod sdram_model;

use n64_bench::{
    Console, ROM_BASE, SDRAM_KEPT, Setup, boot_stub, core_sources, elaborate_top, file, root,
};
use reticle::ir::Design;
use reticle::ir::memfile::MemoryFiles;
use reticle::logic::Logic;
use reticle::sim::compiled::{CompileOptions, CompiledSim};

fn diagnostic() -> Option<Design> {
    if !root().join("examples/n64/reticle.proj").is_file() {
        println!("skipping: examples/n64 is not in this copy of the crate");
        return None;
    }
    Some(elaborate_top(
        &[file("examples/n64/rtl/n64_bringup.v")],
        "n64_bringup",
        &[],
    ))
}

fn loader(design: &Design) -> CompiledSim<'_> {
    let mut files = MemoryFiles::new();
    files.insert("sw/bringup.hex", file("examples/n64/sw/bringup.hex").1);
    let mut sim = CompiledSim::new(
        design,
        CompileOptions {
            zero_init: true,
            files: Some(Box::new(files)),
            ..CompileOptions::default()
        },
    )
    .unwrap();
    set(&mut sim, "rst_n", 0);
    sim.step();
    set(&mut sim, "rst_n", 1);
    sim
}

fn set(sim: &mut CompiledSim<'_>, name: &str, value: u64) {
    let net = sim.net(&format!("{}.{name}", sim.top_name())).unwrap();
    let width = sim.get(net).width();
    sim.set(net, Logic::from_u64(value, width));
}

fn get(sim: &mut CompiledSim<'_>, name: &str) -> u64 {
    let net = sim.net(&format!("{}.{name}", sim.top_name())).unwrap();
    sim.get(net)
        .to_u64()
        .unwrap_or_else(|| panic!("{name} is unknown"))
}

#[test]
fn only_a_calibrated_memory_can_release_the_processor() {
    let Some(design) = diagnostic() else { return };
    let mut sim = loader(&design);
    set(&mut sim, "sdram_ready", 1);
    sim.step();
    assert_eq!(get(&mut sim, "failed"), 1);
    set(&mut sim, "sdram_cal_ok", 1);
    for _ in 0..20 {
        sim.step();
        assert_eq!(get(&mut sim, "hold"), 1);
        assert_eq!(get(&mut sim, "ld_valid"), 0);
    }
}

#[test]
fn a_bad_signature_a_bad_pixel_or_a_stall_latches_failure() {
    let Some(design) = diagnostic() else { return };
    for strobe in ["text_valid", "vid_valid"] {
        let mut sim = loader(&design);
        for input in ["sdram_ready", "sdram_cal_ok", "ld_ready"] {
            set(&mut sim, input, 1);
        }
        for _ in 0..4096 {
            sim.step();
        }
        assert_eq!(get(&mut sim, "loaded"), 1);
        assert_eq!(get(&mut sim, "failed"), 0);
        set(&mut sim, strobe, 1);
        sim.step();
        set(&mut sim, strobe, 0);
        sim.step();
        assert_eq!(get(&mut sim, "failed"), 1, "{strobe}");
        assert_eq!(get(&mut sim, "passed"), 0);
    }
    let short = elaborate_top(
        &[file("examples/n64/rtl/n64_bringup.v")],
        "n64_bringup",
        &[("TIMEOUT", "8".to_owned())],
    );
    let mut sim = loader(&short);
    for _ in 0..8 {
        assert_eq!(get(&mut sim, "failed"), 0);
        sim.step();
    }
    assert_eq!(get(&mut sim, "failed"), 1);
    assert_eq!(get(&mut sim, "hold"), 1);
}

fn cartridge() -> n64_asm::Image {
    let mut image =
        n64_asm::assemble(&file("examples/n64/sw/bringup.s").1, 0xA400_0000, &[]).unwrap();
    assert_eq!(image.symbol("start"), 0xA400_0040);
    assert!(image.words.len() <= 256);
    image.words.resize(256, 0);
    assert_eq!(file("examples/n64/sw/bringup.hex").1, image.hex());
    image
}

#[test]
fn a_streamed_cartridge_reports_the_same_result_over_the_text_port() {
    if !root().join("examples/n64/reticle.proj").is_file() {
        return;
    }
    let mut sources = core_sources();
    sources.push(file("examples/n64/rtl/n64_cart_sd.v"));
    sources.push(file("ip/memory/sd_host/rtl/sd_extent_reader.v"));
    sources.push(("host.v".to_owned(), n64_bench::SD_HOST_STAND_IN.to_owned()));
    let core = elaborate_top(
        &sources,
        "n64_core",
        &[
            ("ROM_SOURCE", "1".to_owned()),
            ("SD_ROM_BYTES", "67108864".to_owned()),
        ],
    );
    let mut card = cartridge().bytes();
    card.resize(4096, 0);
    let stub = boot_stub(0x10_0000);
    let sdram = n64_bench::sdram_design();
    let mut c = Console::with_card(
        &core,
        &sdram,
        &stub,
        &[],
        Setup {
            boot_ipl3: true,
            ..Setup::default()
        },
        Some(&card),
    );
    c.input("rom_base_lba", u64::from(n64_bench::SD_LBA));
    c.run_until(300_000, "diagnostic signature", |c| c.text.len() >= 4);
    c.check_sdram();
    assert_eq!(c.traps, 0);
    assert_eq!(c.text(), "N64\n");
    assert_eq!(c.rdram_word(0x10_0000 + 636), 0xFFFF_FFFF);
}

#[test]
fn cartridge_from_the_loader_runs_in_rdram_and_scans_out_four_bars() {
    let Some(design) = diagnostic() else { return };
    let image = cartridge();
    let mut bytes = image.bytes();
    bytes.resize(4096, 0);

    let mut sim = loader(&design);
    // Keep the production dividers, 200 us startup and calibration.
    let core = elaborate_top(&core_sources(), "n64_core", &[]);
    let params: Vec<_> = SDRAM_KEPT
        .into_iter()
        .chain([("T_INIT_US", "200"), ("CAL_EN", "1"), ("PHY_RD_LAT", "8")])
        .map(|(name, value)| (name, value.to_owned()))
        .collect();
    let sdram = elaborate_top(
        &[file("ip/memory/sdram_burst/rtl/sdram_burst.v")],
        "sdram_burst",
        &params,
    );
    let stub = boot_stub(0x10_0000);
    assert_eq!(stub.hex(), file("examples/n64/sw/boot.hex").1);
    let mut c = Console::new(
        &core,
        &sdram,
        &stub,
        &[],
        Setup {
            boot_ipl3: true,
            ..Setup::default()
        },
    );
    c.sdram.t.init_ps = 200_000_000;
    // Four more clocks than the zero-delay bench's PHY_RD_LAT of 4.
    let mut pipeline = [0u64; 4];
    let [init, cal] = ["init_done", "cal_ok"]
        .map(|name| c.ctl.net(&format!("{}.{name}", c.ctl.top_name())).unwrap());
    let ack = c.core_net("ld_ready");
    let mut transferred = 0;
    let mut seen_pixels = 0;
    let mut ran_from_ram = false;
    let outputs = [
        "text_valid",
        "text_data",
        "vid_valid",
        "vid_r",
        "vid_g",
        "vid_b",
    ]
    .map(|name| (name, c.core_net(name)));
    for _ in 0..400_000 {
        let ready = c.ctl.get(init).to_u64().unwrap();
        set(&mut sim, "sdram_ready", ready);
        set(&mut sim, "sdram_cal_ok", c.ctl.get(cal).to_u64().unwrap());
        set(&mut sim, "ld_ready", c.get(ack));
        for (name, net) in outputs {
            set(&mut sim, name, c.get(net));
        }
        for name in ["hold", "ld_valid", "ld_addr", "ld_data"] {
            c.input(name, get(&mut sim, name));
        }
        if get(&mut sim, "ld_valid") != 0 {
            assert_eq!(ready, 1);
            let i = transferred;
            assert_eq!(
                get(&mut sim, "ld_addr"),
                u64::from(ROM_BASE) + u64::try_from(i).unwrap()
            );
            assert_eq!(
                get(&mut sim, "ld_data"),
                u64::from(u16::from_be_bytes([bytes[2 * i], bytes[2 * i + 1]]))
            );
            if c.get(ack) == 1 {
                transferred += 1;
            }
        }
        if transferred < 2048 {
            assert_eq!(c.steps, 0, "processor ran during cartridge load");
        }
        if get(&mut sim, "vid_valid") != 0 {
            let rgb = ["vid_r", "vid_g", "vid_b"].map(|name| get(&mut sim, name));
            let bars = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]];
            assert_eq!(rgb, bars[(seen_pixels % 640) / 160], "pixel {seen_pixels}");
            seen_pixels += 1;
        }
        sim.step();
        c.clock_with_capture(|dq| {
            pipeline.rotate_left(1);
            std::mem::replace(&mut pipeline[3], dq)
        });
        ran_from_ram |= c
            .last
            .is_some_and(|step| (0xffff_ffff_8000_1000..0xffff_ffff_8000_1400).contains(&step.pc));
        if get(&mut sim, "failed") != 0 || get(&mut sim, "passed") != 0 {
            break;
        }
    }
    c.check_sdram();
    println!(
        "{} clocks, {transferred} cartridge words, {seen_pixels} pixels, {}",
        { c.cycle },
        c.status()
    );
    assert_eq!(transferred, 2048);
    assert_eq!(c.traps, 0);
    assert!(ran_from_ram);
    for (i, word) in image.words.iter().enumerate() {
        assert_eq!(
            c.rdram_word(0x1000 + n64_bench::n32(i) * 4),
            *word,
            "DMA word {i}"
        );
    }
    assert_eq!(c.text(), "N64\n");
    assert_eq!(seen_pixels, 640);
    assert_eq!(get(&mut sim, "failed"), 0);
    assert_eq!(get(&mut sim, "passed"), 1);
}
