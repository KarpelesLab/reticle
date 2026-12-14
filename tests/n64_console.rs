//! `examples/n64`, the Nintendo 64 compatible console, in RTL simulation.
//!
//! Every program here was written for this repository and is assembled
//! by `tests/n64_asm`: there is no game, no PIF ROM and no cartridge
//! boot code anywhere in it. Each test builds a cartridge image — a
//! header and a program — puts it in the SDRAM model where a board's
//! loader would, and lets the console boot it: the boot stub runs from
//! the reset vector, copies the program into RDRAM by PI DMA and jumps
//! to it, and the program runs from RDRAM, which is `sdram_burst`
//! against the datasheet model of the W9825G6KH that
//! `tests/ip_sdram_burst.rs` holds to hand-made sequences.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_assembler_encodes_what_the_manual_says` | one line of each form the assembler has, against a word worked out by hand |
//! | `boot_hex_is_the_assembled_source` | the committed stub image is what `boot.s` assembles to, and fits under the configuration word |
//! | `a_program_prints_through_the_text_port` | the console boots a ROM and the ROM's text comes out, with what the stub leaves in memory and in the registers |
//! | `the_caches_hold_a_store_until_it_is_written_back` | on the console with the processor's caches a store through the cached segment is not in RDRAM until Hit_Write_Back and is after it; on the console without them it is there at once; and a loop runs more than three times the instructions in the same clocks with them. Prints the clocks an instruction of both |
//! | `a_console_without_the_expansion_pak_says_four_megabytes` | the stub's memory probe on a 4 MiB build, and RI_ERROR left as the probe leaves it |
//! | `a_program_copies_a_block_by_pi_dma_and_checks_it` | a DMA the program starts lands in RDRAM byte for byte, the PI's interrupt reaches the processor through MI, and the open bus reads as the address |
//! | `a_cic_6103_entry_point_is_adjusted` | the entry point of a ROM whose boot code would have subtracted 0x100000 |
//! | `a_program_draws_a_framebuffer_and_it_is_scanned_out` | a program writes a 12 x 5 framebuffer and sets the VI up; every pixel out of `vid_*` is compared, by the cycle it comes in, with a frame computed here; the VI's interrupt reaches the processor |
//! | `the_console_filter_reworks_a_framebuffer_as_it_is_scanned_out` | the same framebuffer on a console built with the VI's coverage filter on (`VI_FILTER = 1`), de-dither + bilinear resample + gamma enabled; every pixel out of `vid_*` is the *filtered* frame computed here (the executor models only the raw scan-out), and the raw frame is shown not to match, so the filter is proven wired into the console |
//! | `the_rdp_fills_a_rectangle_and_it_is_scanned_out` | a program hands `n64_rdp` a list in RDRAM — colour image, scissor, fill mode, fill colour, a rectangle, SYNC_FULL — and waits for the DP interrupt through MI; the framebuffer in RDRAM is then the one the executor's RDP draws from the same ROM, pixel for pixel, the rectangle where the list put it; every pixel out of `vid_*` is that frame; and MI_MODE's bit 11 clears the interrupt |
//! | `the_filter_antialiases_an_rdp_edge_in_the_console` | the RDP draws an anti-aliased triangle whose edge carries partial coverage into RDRAM's ninth bits, on the filter console (`VI_FILTER = 1`) with anti-alias and divot on; the RTL RDP's colour and ninth bits match the executor's, and every pixel out of `vid_*` is the VI's coverage-dependent anti-alias + divot — a hand model over the executor's picture — proving that path wired in-console, which the fill above (full coverage only) could not |
//! | `a_full_width_line_is_fetched_inside_its_line` | 640 pixels a line on a line as long as NTSC's, at sixteen and at thirty-two bits: every row is fetched before its line with nothing else using RDRAM, the VI reading the ninth bits of the first and not of the second; prints the clocks a row takes |
//! | `a_program_reads_a_controller_and_finds_the_rsp_halted` | a joybus frame copied into PIF RAM and back by SI DMA returns the pad wires' state; the stub in the RSP's place answers; the PIF locks the boot ROM |
//! | `a_program_plays_a_buffer_and_the_samples_come_out` | eight samples of the program's own come out of `aud_*`, in order and on time, with the AI's interrupt at the start |
//! | `the_console_top_is_the_two_halves_wired` | `n64_console.v` connects the core and the SDRAM controller as these tests carry them between two simulators |
//! | `the_project_resolves_and_elaborates` | `reticle.proj` builds through `ip::resolve`, every package by name |
//! | `the_console_synthesises_for_the_xc7a100t` | `reticle fpga`, with no constraints, maps the console onto the part, with the stub in its boot ROM; prints the size |
//! | `the_stub_copies_a_megabyte` (`#[ignore]`) | the committed stub, unshortened: 8.8 million clocks, an hour or more of simulation; examples/n64/README.md says on which sources it last passed |
//! | `simulated_clocks_per_second` (`#[ignore]`) | prints how fast the console simulates; never asserted |
//!
//! **How the console is simulated** is `tests/n64_bench`'s header: the
//! core on the compiled simulator, `sdram_burst` on the event simulator
//! beside it, the three client ports carried between them every cycle.
//!
//! `examples/` is not in the published crate, so every test that needs
//! the example skips with a message when it is absent.
//!
//! **What these would not catch.** A fault in something no program here
//! does — and they do little: a few hundred instructions each, because
//! a simulated clock of the whole console costs what `docs/n64.md` §8.1
//! measures. The processor is not held to anything here; that is
//! `tests/ip_vr4300.rs`. The stub is run with a copy of a few hundred
//! bytes, not its megabyte, except in the ignored test. The SDRAM is a
//! model, and its PHY is the ideal one of the controller's core-only
//! tests: nothing here is evidence about a board. And the text a
//! program prints is evidence only of what that program checked — the
//! Rust side reads RDRAM out of the model as well for exactly that
//! reason.

#![cfg(all(feature = "verilog", feature = "sim"))]

mod n64;
mod n64_asm;
mod n64_bench;
mod sdram_model;

use std::sync::OnceLock;

use reticle::ir::Design;

use n64::machine::Machine;
use n64_asm::{Image, assemble};
use n64_bench::{
    Console, ENTRY, PRELUDE, Setup, boot_source, boot_stub, core_design, core_design_with,
    core_sources, elaborate_top, rom_image, root, sdram_design,
};

/// Whether `examples/n64` is in this copy of the crate. `examples/` is
/// not in the published one, so every test that needs it skips there,
/// saying so.
fn example() -> bool {
    let here = root().join("examples/n64/reticle.proj").is_file();
    if !here {
        println!("skipping: examples/n64 is not in this copy of the crate");
    }
    here
}

fn design8() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| core_design(true))
}

fn design4() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| core_design(false))
}

/// The console whose processor has no caches.
fn design_uncached() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| core_design_with(true, false))
}

fn sdram() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(sdram_design)
}

/// The console with its VI's coverage filter built (`VI_FILTER = 1`),
/// every other parameter [`core_design`]`(true)`'s. The default console
/// leaves the filter off, so this is the only design here whose scanned-
/// out frame is not the raw framebuffer.
fn design_filter() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| {
        elaborate_top(
            &core_sources(),
            "n64_core",
            &[
                ("EXPANSION", "1".to_owned()),
                ("CACHE", "1".to_owned()),
                ("VCLK_NUM", "2".to_owned()),
                ("VCLK_DEN", "2".to_owned()),
                ("VI_FILTER", "1".to_owned()),
            ],
        )
    })
}

/// A cached console with additional parameters for the feature under test.
fn feature_console(extra: &[(&str, &str)]) -> Design {
    let mut params: Vec<(&str, String)> = vec![
        ("EXPANSION", "1".to_owned()),
        ("CACHE", "1".to_owned()),
        ("VCLK_NUM", "2".to_owned()),
        ("VCLK_DEN", "2".to_owned()),
    ];
    for (name, value) in extra {
        params.push((name, (*value).to_owned()));
    }
    elaborate_top(&core_sources(), "n64_core", &params)
}

fn design_pad2() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| feature_console(&[("PAD2", "1")]))
}

fn design_eeprom4() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| feature_console(&[("EEPROM", "1")]))
}

fn design_eeprom16() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| feature_console(&[("EEPROM", "2")]))
}

fn design_rtc() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| feature_console(&[("RTC", "1")]))
}

fn design_cpak() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(|| feature_console(&[("CPAK", "1")]))
}

// ---------------------------------------------------------------------------
// The assembler and the stub
// ---------------------------------------------------------------------------

#[test]
fn the_assembler_encodes_what_the_manual_says() {
    // Each word below was worked out by hand from the formats of the
    // VR4300 manual's chapter 16: op(6) rs(5) rt(5) imm(16) for the
    // immediate forms, op rs rt rd shamt funct for the register ones.
    let source = "
        .equ  K, 0x1234
here:   lui   t0, K
        ori   t0, t0, 0x5678
        li    t1, 0xA4600000
        addiu a0, a0, -4
        addu  v0, a0, a1
        subu  s1, s1, t0
        and   t0, s1, t0
        sll   t3, t0, 8
        srl   s6, t2, 8
        lw    t0, 0x10(t1)
        sw    s4, 0(t1)
        lbu   t2, 3(a0)
        beq   t0, t1, here
        bne   t0, zero, here
        j     here
        jal   here
        jr    ra
        mtc0  t0, 12
        mfc0  t1, 13
        move  s3, zero
        nop
        cache 9, 0x10(t0)
        .word 0xDEADBEEF, here + 4
        .ascii \"AB\\n\"
";
    let image = assemble(source, 0x8000_0400, &[]).expect("it assembles");
    let want: [u32; 26] = [
        0x3C08_1234, // lui  t0, 0x1234
        0x3508_5678, // ori  t0, t0, 0x5678
        0x3C09_A460, // li   t1: lui
        0x3529_0000, //          ori
        0x2484_FFFC, // addiu a0, a0, -4
        0x0085_1021, // addu v0, a0, a1
        0x0228_8823, // subu s1, s1, t0
        0x0228_4024, // and  t0, s1, t0
        0x0008_5A00, // sll  t3, t0, 8
        0x000A_B202, // srl  s6, t2, 8
        0x8D28_0010, // lw   t0, 0x10(t1)
        0xAD34_0000, // sw   s4, 0(t1)
        0x908A_0003, // lbu  t2, 3(a0)
        0x1109_FFF2, // beq  t0, t1, here: from the slot, 14 words back
        0x1500_FFF1, // bne  t0, zero, here
        0x0800_0100, // j    0x80000400
        0x0C00_0100, // jal  0x80000400
        0x03E0_0008, // jr   ra
        0x4088_6000, // mtc0 t0, Status
        0x4009_6800, // mfc0 t1, Cause
        0x0000_9825, // or   s3, zero, zero
        0x0000_0000, // nop
        0xBD09_0010, // cache 9, 0x10(t0): 2F, t0, the operation, the offset
        0xDEAD_BEEF,
        0x8000_0404,
        0x4142_0A00, // "AB\n" and a zero
    ];
    assert_eq!(image.words.len(), want.len());
    for (i, (got, want)) in image.words.iter().zip(want.iter()).enumerate() {
        assert_eq!(got, want, "word {i}: {got:#010x}, by hand {want:#010x}");
    }

    // And a define replaces the source's own value.
    let image = assemble(source, 0x8000_0400, &[("K", 0x4321)]).expect("it assembles");
    assert_eq!(image.words[0], 0x3C08_4321);

    // What it refuses.
    for (bad, why) in [
        ("addiu t0, t0, 0x8000", "does not fit"),
        ("ori t0, t0, -1", "does not fit"),
        ("lw t0, nowhere(t1)", "is not defined"),
        ("frob t0", "is not an instruction"),
        ("x: nop\nx: nop", "defined twice"),
    ] {
        let err = assemble(bad, 0, &[]).expect_err(bad);
        assert!(err.contains(why), "`{bad}` gave `{err}`");
    }
}

#[test]
fn the_assembler_encodes_the_cp1_instructions() {
    // Each word is worked out by hand from the COP1 formats of the VR4300
    // manual's chapter 16: op(6)=0x11, then for the register forms
    // fmt(5) ft(5) fs(5) fd(5) func(6), and for a move rs(5) in the fmt
    // field with the FP register in `fd`'s. The loads and stores are
    // ordinary I-type with the FP register where `rt` goes. The two
    // branches reach `tgt`, three and one words past their own delay
    // slots. That the encodings are also the *right* ones is held
    // end-to-end by `a_program_exercises_the_fpu` in `tests/n64_lockstep.rs`,
    // where real CP1 instructions compute numbers checked against values
    // worked out by hand.
    let source = "
        lwc1    f0, 0x10(t1)
        swc1    f2, 4(t0)
        ldc1    f6, 8(t2)
        sdc1    f8, 16(t3)
        mtc1    t0, f4
        mfc1    t1, f5
        ctc1    t2, 31
        cfc1    t3, 31
        add.s   f2, f0, f1
        sub.s   f3, f1, f2
        mul.s   f6, f4, f8
        div.s   f5, f2, f3
        abs.s   f1, f0
        neg.s   f2, f1
        mov.s   f4, f2
        sqrt.s  f5, f4
        cvt.w.s f10, f2
        cvt.s.w f11, f10
        c.eq.s  f0, f1
        c.lt.s  f0, f1
        c.le.s  f2, f3
        add.d   f2, f0, f1
        bc1t    tgt
        nop
        bc1f    tgt
        nop
tgt:    nop
";
    let image = assemble(source, 0x8000_0400, &[]).expect("it assembles");
    let want: [u32; 27] = [
        0xC520_0010, // lwc1   f0, 0x10(t1)
        0xE502_0004, // swc1   f2, 4(t0)
        0xD546_0008, // ldc1   f6, 8(t2)
        0xF568_0010, // sdc1   f8, 16(t3)
        0x4488_2000, // mtc1   t0, f4
        0x4409_2800, // mfc1   t1, f5
        0x44CA_F800, // ctc1   t2, 31
        0x444B_F800, // cfc1   t3, 31
        0x4601_0080, // add.s  f2, f0, f1
        0x4602_08C1, // sub.s  f3, f1, f2
        0x4608_2182, // mul.s  f6, f4, f8
        0x4603_1143, // div.s  f5, f2, f3
        0x4600_0045, // abs.s  f1, f0
        0x4600_0887, // neg.s  f2, f1
        0x4600_1106, // mov.s  f4, f2
        0x4600_2144, // sqrt.s f5, f4
        0x4600_12A4, // cvt.w.s f10, f2
        0x4680_52E0, // cvt.s.w f11, f10
        0x4601_0032, // c.eq.s f0, f1
        0x4601_003C, // c.lt.s f0, f1
        0x4603_103E, // c.le.s f2, f3
        0x4621_0080, // add.d  f2, f0, f1
        0x4501_0003, // bc1t   tgt  (three words past the slot)
        0x0000_0000, // nop
        0x4500_0001, // bc1f   tgt  (one word past the slot)
        0x0000_0000, // nop
        0x0000_0000, // tgt: nop
    ];
    assert_eq!(image.words.len(), want.len());
    for (i, (got, want)) in image.words.iter().zip(want.iter()).enumerate() {
        assert_eq!(got, want, "word {i}: {got:#010x}, by hand {want:#010x}");
    }

    // What it refuses: a register that is not a floating-point one, and a
    // format the assembler does not carry.
    for (bad, why) in [
        ("add.s f0, f1, t0", "is not a floating-point register"),
        ("add.q f0, f1, f2", "is not an instruction"),
        ("mul.s f0, f1", "takes 3 operand(s)"),
    ] {
        let err = assemble(bad, 0x8000_0400, &[]).expect_err(bad);
        assert!(err.contains(why), "`{bad}` gave `{err}`");
    }
}

#[test]
fn the_assembler_encodes_the_rsp_vector_instructions() {
    // Each word is worked out by hand from the RSP's COP2 formats
    // (`ip/cpu/n64_rsp`): op(6)=0x12 for the arithmetic and the moves,
    // with bit 25 set and the element field (bits 24:21) zero for a
    // whole-vector operation, then vt(5) vs(5) vd(5) func(6); and
    // op=0x32/0x3A for the quadword load and store, base(5) vt(5)
    // kind(5)=4 element(4) offset(7). The loads' offset is the element
    // offset the hardware scales. That these are also the *right*
    // encodings is held end to end by `a_program_runs_the_rsp_vector_unit`
    // in `tests/n64_lockstep.rs`, where real vector instructions compute
    // vectors checked against values worked out by hand.
    let source = "
        vadd  v3, v0, v1
        vsub  v4, v0, v1
        vmudh v5, v0, v2
        vmudl v1, v2, v3
        vxor  v7, v8, v9
        lqv   v0, 0(t0)
        lqv   v2, 1(t1)
        sqv   v5, 0(t3)
        sqv   v3, -1(t0)
        ctc2  zero, 0
        ctc2  t0, 1
        cfc2  t1, 0
        mtc2  a0, v6
        mfc2  a1, v7
";
    let image = assemble(source, 0x8000_0400, &[]).expect("it assembles");
    let want: [u32; 14] = [
        0x4A01_00D0, // vadd  v3, v0, v1
        0x4A01_0111, // vsub  v4, v0, v1
        0x4A02_0147, // vmudh v5, v0, v2
        0x4A03_1044, // vmudl v1, v2, v3
        0x4A09_41EC, // vxor  v7, v8, v9
        0xC900_2000, // lqv   v0, 0(t0)
        0xC922_2001, // lqv   v2, 1(t1): element offset 1, scaled to +16
        0xE965_2000, // sqv   v5, 0(t3)
        0xE903_207F, // sqv   v3, -1(t0)
        0x48C0_0000, // ctc2  zero, 0 (VCO)
        0x48C8_0800, // ctc2  t0, 1   (VCC)
        0x4849_0000, // cfc2  t1, 0
        0x4884_3000, // mtc2  a0, v6
        0x4805_3800, // mfc2  a1, v7
    ];
    assert_eq!(image.words.len(), want.len());
    for (i, (got, want)) in image.words.iter().zip(want.iter()).enumerate() {
        assert_eq!(got, want, "word {i}: {got:#010x}, by hand {want:#010x}");
    }

    // What it refuses: a wrong operand count, a general register where a
    // vector one belongs, and an offset past the seven-bit field.
    for (bad, why) in [
        ("vadd v0, v1", "takes 3 operand(s)"),
        ("vadd v0, v1, t0", "is not a vector register"),
        ("lqv v0, 64(t0)", "does not fit the seven-bit vector offset"),
        ("ctc2 t0, 32", "has no control register"),
    ] {
        let err = assemble(bad, 0x8000_0400, &[]).expect_err(bad);
        assert!(err.contains(why), "`{bad}` gave `{err}`");
    }
}

#[test]
fn boot_hex_is_the_assembled_source() {
    if !example() {
        return;
    }
    let image = assemble(&boot_source(), 0xBFC0_0000, &[]).expect("boot.s assembles");
    // The stub lives under the configuration word at 7BC.
    assert!(
        image.words.len() <= 495,
        "the stub is {} words and the ROM has 495",
        image.words.len()
    );
    let path = root().join("examples/n64/sw/boot.hex");
    let want = image.hex();
    if std::env::var_os("UPDATE_EXPECT").is_some() {
        std::fs::write(&path, &want).expect("rewrite boot.hex");
        return;
    }
    let found = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace("\r\n", "\n");
    assert_eq!(
        found, want,
        "examples/n64/sw/boot.hex is not what boot.s assembles to; \
         run with UPDATE_EXPECT=1 to rewrite it"
    );
    // The committed image copies the megabyte every IPL3 copies.
    assert_eq!(image.symbol("COPY_LEN"), 0x10_0000);
}

// ---------------------------------------------------------------------------
// Programs
// ---------------------------------------------------------------------------

fn program(body: &str, defines: &[(&str, u64)]) -> Image {
    let source = format!("{PRELUDE}\n{body}");
    assemble(&source, ENTRY, defines).unwrap_or_else(|e| panic!("the test program: {e}"))
}

/// Boots `program` on a console and returns it once `text` has come out
/// of the text port — the whole of it, and nothing else.
fn boot_and_print<'d>(
    design: &'d Design,
    program: &Image,
    header_entry: u32,
    setup: Setup,
    text: &str,
    limit: u64,
) -> Console<'d> {
    let rom = rom_image(header_entry, program);
    // The stub copies the program and no more: a megabyte is the
    // ignored test's business.
    let copy = u32::try_from(program.words.len() * 4).expect("a small program");
    let stub = boot_stub(copy);
    let mut console = Console::new(design, sdram(), &stub, &rom, setup);
    console.run_until(limit, "the program's text", |c| c.text.len() >= text.len());
    // A little longer, so that text which should not follow would show.
    for _ in 0..200 {
        console.clock();
    }
    assert_eq!(console.text(), text);
    console.check_sdram();
    console
}

const HELLO: &str = "Hello from RDRAM on SDRAM\n";

/// Prints [`HELLO`]. The ROM holds it with five question marks where
/// `RDRAM` goes, and the program fills them in with stores of a byte
/// and of a halfword at each offset in a word, so that the text is
/// right only if the processor's byte enables reach the right bytes of
/// the SDRAM. It then writes the message's lines back out of the data
/// cache, as a program must before anything but the processor reads
/// them; on a console built without caches that does nothing.
fn hello() -> Image {
    let body = format!(
        "
main:   la    t0, msg
        li    t1, 0x52                    # R
        sb    t1, 11(t0)
        li    t1, 0x4452                  # DR
        sh    t1, 12(t0)
        li    t1, 0x41                    # A
        sb    t1, 14(t0)
        li    t1, 0x4D                    # M
        sb    t1, 15(t0)
        lbu   t2, 13(t0)                  # and one read back as a byte
        sb    t2, 11(t0)
        la    a0, msg
        li    a1, {}
        jal   print
        nop
        la    t0, msg
        cache 0x19, 0(t0)                 # Hit_Write_Back, data
        cache 0x19, 15(t0)
done:   b     done
        nop
msg:    .ascii \"{}\"
",
        HELLO.len(),
        HELLO.replace("RDRAM", "?????").replace('\n', "\\n")
    );
    program(&body, &[])
}

#[test]
fn a_program_prints_through_the_text_port() {
    if !example() {
        return;
    }
    let program = hello();
    let mut console = boot_and_print(design8(), &program, ENTRY, Setup::default(), HELLO, 40_000);

    // The program is in RDRAM where the header said, byte for byte, up
    // to the message it then wrote into.
    let msg = (program.symbol("msg") - ENTRY) / 4;
    for (i, word) in program.words.iter().enumerate().take(msg as usize) {
        let at = (ENTRY & 0x00FF_FFFF) + 4 * u32::try_from(i).expect("small");
        assert_eq!(console.rdram_word(at), *word, "RDRAM at {at:#x}");
    }
    // And the message is in RDRAM as the program completed it: the five
    // bytes it stored are not what the ROM has there.
    let at = program.symbol("msg") & 0x00FF_FFFF;
    let held: Vec<u8> = (0..HELLO.len())
        .map(|i| console.rdram_byte(at + u32::try_from(i).expect("small")))
        .collect();
    assert_eq!(String::from_utf8_lossy(&held), HELLO);
    // What the stub leaves in low memory.
    assert_eq!(console.rdram_word(0x300), 1, "the television system");
    assert_eq!(console.rdram_word(0x308), 0xB000_0000, "the cartridge base");
    assert_eq!(console.rdram_word(0x30C), 0, "the reset type");
    assert_eq!(console.rdram_word(0x318), 0x0080_0000, "the memory size");
    // It is running the program, in RDRAM, and nothing trapped.
    let last = console.last.expect("it ran");
    let done = u64::from(program.symbol("done")) | 0xFFFF_FFFF_0000_0000;
    assert!(
        last.pc == done || last.pc == done + 4,
        "the program is at {:#x}, not in its final loop at {done:#x}",
        last.pc
    );
    assert_eq!(console.traps, 0, "an exception was taken");
    println!(
        "{} clocks, {} instructions: {:.1} clocks an instruction from reset",
        console.cycle,
        console.steps,
        console.cycle as f64 / console.steps as f64
    );

    // What an instruction costs when it does nothing else: the two
    // instructions of the final loop, counted, out of the instruction
    // cache. `the_caches_hold_a_store_until_it_is_written_back` has the
    // same from RDRAM. Printed for README.md; asserted only as "it is
    // still running".
    let before = console.steps;
    for _ in 0..2_000 {
        console.clock();
    }
    let ran = console.steps - before;
    assert!(ran > 20, "only {ran} instructions in 2000 clocks");
    println!(
        "2000 clocks of the final loop: {ran} instructions, {:.1} clocks each",
        2_000.0 / ran as f64
    );
    console.check_sdram();
}

/// The console of `ROM_SOURCE = 2`, with and without the Expansion Pak.
fn design_sd_cached(expansion: bool) -> &'static Design {
    static DESIGNS: [OnceLock<Design>; 2] = [OnceLock::new(), OnceLock::new()];
    DESIGNS[usize::from(expansion)].get_or_init(|| n64_bench::sd_cached_design(expansion))
}

#[test]
fn a_program_boots_from_a_card_cached_in_the_sdram() {
    if !example() {
        return;
    }
    // The same program and the same text as from a ROM in the SDRAM, but
    // the SDRAM holds nothing to begin with: the image is a file on the
    // card of a host that is not `sd_host` and has no use for `rd_ready`.
    // The stub's PI DMA and the processor's own reads of the header go
    // through `n64_cart_sd` and `n64_sd_cache`, at `n64_core`'s own
    // numbers for the cache's area — with the Expansion Pak, and without
    // it, where the ninth bits move to make the free SDRAM one piece.
    for expansion in [true, false] {
        let program = hello();
        let rom = rom_image(ENTRY, &program);
        let copy = u32::try_from(program.words.len() * 4).expect("a small program");
        let stub = boot_stub(copy);
        let mut console = Console::with_card(
            design_sd_cached(expansion),
            sdram(),
            &stub,
            &[],
            Setup::default(),
            Some(&rom),
        );
        console.input("rom_base_lba", u64::from(n64_bench::SD_LBA));
        // The cache marks its 40958 (or 53246) slots empty before the
        // first read is answered.
        console.run_until(200_000, "the program's text", |c| {
            c.text.len() >= HELLO.len()
        });
        assert_eq!(console.text(), HELLO, "expansion {expansion}");
        console.check_sdram();

        // What the card gave is in the cache's area, block for block
        // from its first word, and nothing was written past the area,
        // which stops short of the controller's calibration row.
        let area: u32 = if expansion { 0x60_0000 } else { 0x30_0000 };
        for (i, pair) in rom.chunks(2).enumerate() {
            let want = u16::from(pair[0]) << 8 | u16::from(*pair.get(1).unwrap_or(&0));
            let at = area + u32::try_from(i).expect("a small image");
            assert_eq!(
                console.sdram.mem.get(&at).copied(),
                Some(want),
                "expansion {expansion}: SDRAM word {at:#x} is the ROM's word {i}"
            );
        }
        let top = console
            .sdram
            .mem
            .keys()
            .copied()
            .max()
            .expect("the cache wrote");
        assert!(
            (area..0xFF_FE00).contains(&top),
            "expansion {expansion}: word {top:#x} is outside the cache's area"
        );
        // Left alone, the read-ahead goes on past what the program asked
        // for.
        for _ in 0..12_000 {
            console.clock();
        }
        let asked = console
            .sim
            .nets()
            .into_iter()
            .find(|(name, _)| name.ends_with(".sdhost.blocks"))
            .expect("the stand-in's count")
            .1;
        let blocks = console.get(asked);
        assert!(
            blocks > u64::from(copy / 512) + 9,
            "expansion {expansion}: {blocks} blocks read"
        );
    }
}

/// A store through the cached segment, the text `1`, a wait until the
/// test changes the console's `cic_seed` input, the line written back,
/// the text `2`, and a loop of a load, an add, a store, a count and a
/// branch.
fn store_and_wait() -> Image {
    let body = "
main:   la    s0, cell
        li    t1, 0x600DCAFE
        sw    t1, 0(s0)
        la    a0, one
        li    a1, 1
        jal   print
        nop
        li    s1, 0xBFC007BC              # the boot ROM's configuration word
hold:   lw    t6, 0(s1)
        srl   t6, t6, 8
        andi  t6, t6, 0xFF
        li    t7, 0x3F
        beq   t6, t7, hold
        nop
        cache 0x19, 0(s0)                 # Hit_Write_Back, data
        la    a0, two
        li    a1, 1
        jal   print
        nop
        move  t1, zero
done:   lw    t2, 0(s0)
        addu  t2, t2, t1
        sw    t2, 4(s0)
        addiu t1, t1, 1
        b     done
        nop
cell:   .word 0x0BADF00D, 0
one:    .ascii \"1\"
two:    .ascii \"2\"
";
    program(body, &[])
}

#[test]
fn the_caches_hold_a_store_until_it_is_written_back() {
    if !example() {
        return;
    }
    let program = store_and_wait();
    let cell = program.symbol("cell") & 0x00FF_FFFF;
    let done = u64::from(program.symbol("done")) | 0xFFFF_FFFF_0000_0000;
    let mut ran = [0u64; 2];
    for (which, cached) in [true, false].into_iter().enumerate() {
        let design = if cached { design8() } else { design_uncached() };
        let rom = rom_image(ENTRY, &program);
        let stub = boot_stub(u32::try_from(program.words.len() * 4).expect("small"));
        let mut console = Console::new(design, sdram(), &stub, &rom, Setup::default());
        console.run_until(60_000, "the first text", |c| !c.text.is_empty());
        // Long enough for a write that was on its way to arrive.
        for _ in 0..400 {
            console.clock();
        }
        assert_eq!(console.text(), "1");
        // The store has been made and the program is waiting. With the
        // caches it is in the data cache and RDRAM still holds what the
        // cartridge had there; without, it is in RDRAM.
        assert_eq!(
            console.rdram_word(cell),
            if cached { 0x0BAD_F00D } else { 0x600D_CAFE },
            "RDRAM before the line is written back, caches {cached}"
        );
        console.input("cic_seed", 0);
        console.run_until(60_000, "the second text", |c| c.text.len() >= 2);
        for _ in 0..400 {
            console.clock();
        }
        assert_eq!(console.text(), "12");
        assert_eq!(
            console.rdram_word(cell),
            0x600D_CAFE,
            "RDRAM after Hit_Write_Back, caches {cached}"
        );
        assert_eq!(console.traps, 0, "an exception was taken");
        // The loop, counted over the same clocks on each.
        let before = console.steps;
        for _ in 0..3_000 {
            console.clock();
        }
        ran[which] = console.steps - before;
        let last = console.last.expect("it ran");
        assert!(
            (done..done + 24).contains(&last.pc),
            "the program is at {:#x}, not in its loop at {done:#x}",
            last.pc
        );
        println!(
            "3000 clocks of a load, an add, a store, a count and a branch, caches {cached}: \
             {} instructions, {:.2} clocks each",
            ran[which],
            3_000.0 / ran[which] as f64
        );
        console.check_sdram();
    }
    // Not a time: the same clocks on both, and the work done in them.
    assert!(
        ran[0] > 3 * ran[1],
        "with its caches the console ran {} instructions and without them {}",
        ran[0],
        ran[1]
    );
}

/// Warm the second level, then change its backing data by three paths.
/// The program explicitly drops L1 lines so stale copies below L1 show.
#[test]
fn refills_observe_writebacks_uncached_aliases_and_pi_dma() {
    if !example() {
        return;
    }
    let design = feature_console(&[("CPU_BYPASS", "2"), ("L2", "1"), ("BUFFER_LINES", "1")]);
    let program = program(
        r#"
main:   li    s0, 0x80100000
        li    s1, 0xA0100000
        lw    t1, 0(s0)
        cache 0x11, 0(s0)
        lw    t2, 0(s0)            # a second refill should hit
        bne   t1, t2, bad
        nop

        li    s2, 0x01234567
        sw    s2, 0(s0)
        cache 0x15, 0(s0)          # write back and invalidate
        lw    t1, 0(s0)
        bne   t1, s2, bad
        nop
        cache 0x11, 0(s0)
        li    s2, 0x76543210
        sw    s2, 0(s1)            # uncached alias
        lw    t1, 0(s0)
        bne   t1, s2, bad
        nop
        cache 0x11, 0(s0)

        li    t0, PI_BASE          # copy the first 16 bytes of code
        li    t1, 0x00100000
        sw    t1, 0(t0)
        li    t1, 0x10001000
        sw    t1, 4(t0)
        li    t1, 15
        sw    t1, 12(t0)
wait:   lw    t1, 16(t0)
        andi  t1, t1, 1
        bnez  t1, wait
        nop
        li    t0, 0xB0001000
        lw    t2, 0(t0)
        lw    t1, 0(s0)
        bne   t1, t2, bad
        nop
        la    a0, yes
        b     report
        nop
bad:    la    a0, no
report: li    a1, 4
        jal   print
        nop
done:   b     done
        nop
yes:    .ascii "PASS"
no:     .ascii "FAIL"
"#,
        &[],
    );
    let rom = rom_image(ENTRY, &program);
    let stub = boot_stub(u32::try_from(program.words.len() * 4).expect("small"));
    let mut console = Console::new(&design, sdram(), &stub, &rom, Setup::default());
    let hit = console.sim.net("n64_core.l2_hit").expect("L2 hit pulse");
    let mut hits = 0;
    console.run_until(90_000, "refill checks", |c| {
        hits += c.get(hit);
        c.text.len() >= 4
    });
    assert_eq!(console.text(), "PASS");
    assert!(hits > 0, "the second refill never hit");
    assert_eq!(console.traps, 0);
    console.check_sdram();
}

#[test]
fn a_console_without_the_expansion_pak_says_four_megabytes() {
    if !example() {
        return;
    }
    // The program reads RI_ERROR and prints it as a digit: the stub's
    // probe above 4 MiB found nothing there, and the wiki's RDRAM
    // Interface page says a console is left with the Ack bit set by
    // exactly that.
    let body = "
main:   li    t0, RI_BASE
        lw    t1, 0x18(t0)                # RI_ERROR
        la    a0, msg
        lw    t2, 4(a0)
        addu  t2, t2, t1                  # the digit is the word's last byte
        sw    t2, 4(a0)
        li    a1, 8
        jal   print
        nop
done:   b     done
        nop
msg:    .ascii \"RI_ERR 0\"
";
    let program = program(body, &[]);
    let text = "RI_ERR 1";
    let console = boot_and_print(design4(), &program, ENTRY, Setup::default(), text, 40_000);
    assert_eq!(console.rdram_word(0x318), 0x0040_0000, "the memory size");
    assert_eq!(console.traps, 0, "an exception was taken");
    // Nothing was stored above 4 MiB: the probe's word is not in the
    // SDRAM.
    assert!(
        !console.sdram.mem.contains_key(&0x20_0000),
        "the probe's write reached the SDRAM"
    );
}

/// The block the DMA test copies: bytes that are a function of their
/// position, none of them zero, so a byte missed or moved shows.
fn blob(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i * 7 + 13).to_le_bytes()[0] | 1)
        .collect()
}

#[test]
fn a_program_copies_a_block_by_pi_dma_and_checks_it() {
    if !example() {
        return;
    }
    // 300 bytes: three blocks of the PI's 128-byte buffer, to an
    // aligned address. The program starts the DMA, waits for the PI's
    // interrupt to show in Cause through MI's mask, compares RDRAM with
    // what it reads of the same ROM bytes directly off the bus, and
    // reads an address nothing answers.
    const LEN: usize = 300;
    const DEST: u32 = 0x0010_0000;
    let data = blob(LEN);
    let mut words = String::new();
    for chunk in data.chunks(4) {
        let mut w = [0u8; 4];
        w[..chunk.len()].copy_from_slice(chunk);
        words.push_str(&format!("        .word {:#010x}\n", u32::from_be_bytes(w)));
    }
    let words_n = LEN / 4;
    let body = format!(
        "
        .equ  DEST,  {DEST:#x}
        .equ  LEN,   {LEN}
        .equ  ROM_OFF, 0x1000 - {ENTRY:#x}        # a label's offset in the image
        .equ  ROM_K1, 0xB0001000 - {ENTRY:#x}     # and where the processor reads it
        .equ  WORDS, {words_n}

main:   move  s0, zero                    # what went wrong, a bit each
        li    t0, MI_BASE
        li    t1, 0x0200                  # set the PI's mask
        sw    t1, 0x0C(t0)
        li    t0, PI_BASE
        li    t1, DEST
        sw    t1, 0x00(t0)                # PI_DRAM_ADDR
        la    t1, data
        li    t2, ROM_OFF
        addu  t1, t1, t2
        li    t2, 0x80000000
        lw    t2, 0x308(t2)               # the boot stub's uncached cartridge base
        li    t3, 0x1fffffff
        and   t2, t2, t3                  # physical address for PI DMA
        addu  t1, t1, t2
        sw    t1, 0x04(t0)                # PI_CART_ADDR
        li    t1, LEN - 1
        sw    t1, 0x0C(t0)                # PI_WR_LEN

# Until the interrupt reaches the processor: Cause.IP2 is Int0.
wait:   mfc0  t1, 13
        andi  t1, t1, 0x0400
        beqz  t1, wait
        nop
        lw    t1, 0x10(t0)                # PI_STATUS: interrupt, not busy
        li    t2, 8
        beq   t1, t2, st_ok
        nop
        ori   s0, s0, 1
st_ok:  li    t3, MI_BASE
        lw    t1, 0x08(t3)                # MI_INTERRUPT: the PI's bit
        li    t2, 0x10
        beq   t1, t2, mi_ok
        nop
        ori   s0, s0, 2
mi_ok:  li    t1, 2
        sw    t1, 0x10(t0)                # clear it
        lw    t1, 0x08(t3)
        beqz  t1, clr_ok
        nop
        ori   s0, s0, 2
clr_ok: lw    t1, 0x00(t0)                # PI_DRAM_ADDR after: DEST + 304, the last
                                          # block of 44 rounded up to eight
        li    t2, DEST + 304
        beq   t1, t2, adr_ok
        nop
        ori   s0, s0, 4
adr_ok:

# RDRAM against the ROM, read a word at a time off the bus.
        li    t4, 0xA0000000 + DEST
        la    t5, data
        li    t2, ROM_K1
        addu  t5, t5, t2
        li    t6, WORDS
cmp:    lw    t1, 0(t4)
        lw    t2, 0(t5)
        beq   t1, t2, same
        nop
        ori   s0, s0, 8
same:   addiu t4, t4, 4
        addiu t5, t5, 4
        addiu t6, t6, -1
        bnez  t6, cmp
        nop

# Nothing is at 0800_0000: the bus returns the address's low half twice.
        li    t4, 0xA8005678
        lw    t1, 0(t4)
        li    t2, 0x56785678
        beq   t1, t2, open_ok
        nop
        ori   s0, s0, 16
open_ok:
        la    a0, msg
        lw    t2, 4(a0)
        addu  t2, t2, s0
        sw    t2, 4(a0)
        li    a1, 8
        jal   print
        nop
done:   b     done
        nop
msg:    .ascii \"DMA    @\"
data:
{words}"
    );
    let program = program(&body, &[]);
    // `@` plus nothing is `@`: every check passed.
    let mut console = boot_and_print(
        design8(),
        &program,
        ENTRY,
        Setup::default(),
        "DMA    @",
        120_000,
    );
    assert_eq!(console.traps, 0, "an exception was taken");

    // And not on the program's word alone: the bytes are in RDRAM, and
    // the bytes around them are not the DMA's.
    for (i, want) in data.iter().enumerate() {
        let at = DEST + u32::try_from(i).expect("small");
        assert_eq!(console.rdram_byte(at), *want, "RDRAM byte {i} of the block");
    }
    for at in [DEST - 2, DEST - 1, DEST + 300, DEST + 301] {
        let word = at >> 1;
        assert!(
            !console.sdram.mem.contains_key(&word),
            "the DMA wrote RDRAM at {at:#x}, outside its 300 bytes"
        );
    }
    // The interrupt is gone from the processor's pin.
    let irq = console.core_net("cpu_irq");
    assert_eq!(console.get(irq), 0, "Int0 is still raised");
}

/// n64-systemtest's "cart-writing: Temp value decay" as a program: a
/// store of each size to the cartridge, a loop of 0, 10 or 110, and a
/// load of the same word — the ROM's own instructions, run twice, the
/// first time out of RDRAM and the second out of the caches. The ROM
/// expects the stored value back after 0 and 10 and the cartridge's
/// own word after 110, every time (`cart_memory/write.rs`). The clocks
/// from the store to the load are printed: they are what `n64_pi`'s
/// `IO_HOLD` has to fall between. This covers the cached instruction
/// loop and its cold start, but not contention from active scanout.
#[test]
fn a_word_written_to_the_cartridge_is_read_back_until_it_decays() {
    if !example() {
        return;
    }
    const STORES: [&str; 4] = ["sw", "sh", "sb", "sd"];
    const LOOPS: [u32; 3] = [0, 10, 110];
    let mut blocks = String::new();
    for store in STORES {
        for n in LOOPS {
            blocks.push_str(&format!(
                "
        li    a2, 0xBADC0FFE
s_{store}_{n}: {store}    a2, 0(t0)
        ori   a3, zero, {n}
l_{store}_{n}: addiu a3, a3, -1
        bgtz  a3, l_{store}_{n}
        nop
r_{store}_{n}: lw    v1, 0(t0)
"
            ));
        }
    }
    let body = format!(
        "
        .equ  ROM_K1, 0xB0001000 - {ENTRY:#x}
main:   la    t0, data
        li    t1, ROM_K1
        addu  t0, t0, t1
        li    s1, 2
again:
{blocks}
        addiu s1, s1, -1
        bgtz  s1, again
        nop
        la    a0, msg
        li    a1, 4
        jal   print
        nop
done:   b     done
        nop
msg:    .ascii \"done\"
data:   .word 0x01234567
"
    );
    let program = program(&body, &[]);
    let rom = rom_image(ENTRY, &program);
    let stub = boot_stub(u32::try_from(program.words.len() * 4).expect("small"));
    let mut console = Console::new(design8(), sdram(), &stub, &rom, Setup::default());
    let pc = |label: String| u64::from(program.symbol(&label)) | 0xFFFF_FFFF_0000_0000;
    // Each store and load retired, by its label: the clock and the value.
    let mut seen: std::collections::BTreeMap<u64, Vec<(u64, u64)>> =
        std::collections::BTreeMap::new();
    let mut wanted = Vec::new();
    for store in STORES {
        for n in LOOPS {
            wanted.push(pc(format!("s_{store}_{n}")));
            wanted.push(pc(format!("r_{store}_{n}")));
        }
    }
    let mut steps = console.steps;
    for _ in 0..400_000 {
        console.clock();
        if console.steps != steps {
            steps = console.steps;
            let last = console.last.expect("a step");
            if wanted.contains(&last.pc) {
                seen.entry(last.pc)
                    .or_default()
                    .push((console.cycle, last.value));
            }
        }
        if console.text.len() >= 4 {
            break;
        }
    }
    assert_eq!(console.text(), "done");
    assert_eq!(console.traps, 0, "an exception was taken");
    let mut wrong = Vec::new();
    for store in STORES {
        for n in LOOPS {
            let stores = &seen[&pc(format!("s_{store}_{n}"))];
            let loads = &seen[&pc(format!("r_{store}_{n}"))];
            assert_eq!(
                (stores.len(), loads.len()),
                (2, 2),
                "{store}, {n}: run twice"
            );
            for (time, (s, l)) in stores.iter().zip(loads).enumerate() {
                let clocks = l.0 - s.0;
                let value = l.1 & 0xFFFF_FFFF;
                // Subword stores occupy the high lanes. For SD the PI
                // latches the first word (the sign extension of a2) and
                // drops the second while busy.
                let expected = match (store, n) {
                    (_, 110) => 0x0123_4567,
                    ("sw", _) => 0xbadc_0ffe,
                    ("sh", _) => 0x0ffe_0000,
                    ("sb", _) => 0xfe00_0000,
                    ("sd", _) => 0xffff_ffff,
                    _ => unreachable!(),
                };
                println!(
                    "{store} then {n:3} loops, {}: the load {clocks:4} clocks after the store \
                     read {value:#010x}",
                    if time == 0 {
                        "from RDRAM "
                    } else {
                        "from cache"
                    }
                );
                if value != expected {
                    wrong.push(format!(
                        "{store} then {n} loops, run {time}: {value:#010x}, expected {expected:#010x}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "not what the ROM expects: {wrong:?}");
}

#[test]
fn a_cic_6103_entry_point_is_adjusted() {
    if !example() {
        return;
    }
    // A ROM made for CIC 6103 states its entry point 0x100000 high,
    // because its own boot code subtracts that (the wiki's ROM Header
    // page). The stub is told the seed and must do the same, or it
    // copies the program a megabyte away and jumps there.
    // Have the guest read both SP banks before it starts the RSP.
    let program = program(
        "
main:   li    t0, 0xA4000000
        lw    t1, 0(t0)
        lw    t2, 0x1000(t0)
        li    t3, 0xA0000000
        sw    t1, 0x380(t3)
        sw    t2, 0x384(t3)
        la    a0, msg
        li    a1, 4
        jal   print
        nop
done:   b     done
        nop
msg:    .ascii \"boot\"
",
        &[],
    );
    let setup = Setup {
        cic_seed: 0x78,
        ..Setup::default()
    };
    let console = boot_and_print(
        design8(),
        &program,
        ENTRY + 0x10_0000,
        setup,
        "boot",
        40_000,
    );
    assert_eq!(console.rdram_word(0x380), 0xFFFF_FFFF, "DMEM");
    assert_eq!(console.rdram_word(0x384), 0x17D7, "IMEM");
    let at = ENTRY & 0x00FF_FFFF;
    assert_eq!(
        console.rdram_word(at),
        program.words[0],
        "the program at {at:#x}"
    );
    let last = console.last.expect("it ran");
    assert_eq!(
        last.pc >> 16 & 0xFFFF,
        u64::from(ENTRY >> 16),
        "the program runs at {:#x}",
        last.pc
    );
}

// ---------------------------------------------------------------------------
// The top that a board instantiates
// ---------------------------------------------------------------------------

/// The text between `open` and the `);` that closes it.
fn instance<'t>(text: &'t str, open: &str) -> &'t str {
    let start = text
        .find(open)
        .unwrap_or_else(|| panic!("n64_console.v has no `{open}`"));
    let rest = &text[start..];
    let end = rest.find(");").expect("the instance ends");
    &rest[..end]
}

#[test]
fn the_console_top_is_the_two_halves_wired() {
    if !example() {
        return;
    }
    // Every other test here simulates `n64_core` and `sdram_burst` in
    // two simulators and carries the client ports between them. This
    // holds `n64_console.v`, which does the same with wires, to the
    // same list: each signal connected by name on both instances to one
    // wire, and the controller given the clock and latency the tests
    // give theirs.
    let text = n64_bench::file("examples/n64/rtl/n64_console.v").1;
    let core = instance(&text, ") core (");
    let ctl = instance(&text, ") sdram (");
    for (core_port, ctl_port) in n64_bench::TO_SDRAM
        .iter()
        .chain(n64_bench::FROM_SDRAM.iter())
    {
        let on_core = format!(".{core_port}({core_port})");
        let on_ctl = format!(".{ctl_port}({core_port})");
        assert!(
            core.contains(&on_core),
            "the core instance lacks `{on_core}`"
        );
        assert!(ctl.contains(&on_ctl), "the controller lacks `{on_ctl}`");
    }
    // The controller is given what the tests give theirs.
    let params = instance(&text, "sdram_burst #(");
    for (name, value) in n64_bench::SDRAM_KEPT {
        let (given, default) = match name {
            "NPORTS" => (format!(".NPORTS({value})"), None),
            "PRIO" => (format!(".PRIO(32'd{value})"), None),
            "CLK_PS" => (
                ".CLK_PS(CLK_PS)".to_owned(),
                Some(format!("parameter CLK_PS           = {value},")),
            ),
            "CAS_LATENCY" => (
                ".CAS_LATENCY(SDRAM_CAS)".to_owned(),
                Some(format!("parameter SDRAM_CAS        = {value},")),
            ),
            other => panic!("the tests keep `{other}`, which nothing here checks"),
        };
        assert!(
            params.contains(&given),
            "the controller is not given `{given}`"
        );
        if let Some(default) = default {
            assert!(text.contains(&default), "n64_console.v lacks `{default}`");
        }
    }

    // And the top elaborates as a whole, with nothing left unbound.
    let mut sources = n64_bench::core_sources();
    sources.push(n64_bench::file("ip/memory/sdram_burst/rtl/sdram_burst.v"));
    sources.push(n64_bench::file("examples/n64/rtl/n64_console.v"));
    let design = n64_bench::elaborate_top(&sources, "n64_console", &[]);
    let top = design.top_module().expect("a top");
    assert_eq!(top.name.as_str(), "n64_console");
}

/// The sources `n64_console` elaborates from: every `n64_core` source, the
/// SDRAM controller, and the top itself.
fn console_sources() -> Vec<(String, String)> {
    let mut sources = n64_bench::core_sources();
    sources.push(n64_bench::file("ip/memory/sdram_burst/rtl/sdram_burst.v"));
    sources.push(n64_bench::file("examples/n64/rtl/n64_console.v"));
    sources
}

/// The width of an elaborated top's `ss_o` port.
fn ss_o_width(design: &Design) -> u32 {
    let top = design.top_module().expect("a top");
    let port = top.port("ss_o").expect("an ss_o port");
    top.nets[port.net].ty.width().expect("a width")
}

#[test]
fn the_console_top_carries_the_joybus_devices_out() {
    if !example() {
        return;
    }
    // The SI's optional joybus devices, and the second controller's wires,
    // reach a board only if `n64_console` forwards its new parameters and
    // `pad2_*` ports into its `n64_core`. First, the core instance forwards
    // each by name — a dropped forward would leave a board unable to build
    // the device, and the `pad2_*` inputs an unconnected-input warning.
    let text = n64_bench::file("examples/n64/rtl/n64_console.v").1;
    // The whole instantiation — its parameter map and its port map, which
    // `) core (` divides — so both the `.PAD2(PAD2)`-style parameter
    // forwards and the `.pad2_present(pad2_present)`-style port forwards
    // fall inside the slice.
    let core = instance(&text, "n64_core #(");
    for forward in [
        ".CPU_BYPASS(CPU_BYPASS)",
        ".L2(L2)",
        ".BUFFER_LINES(BUFFER_LINES)",
        ".PAD2(PAD2)",
        ".EEPROM(EEPROM)",
        ".RTC(RTC)",
        ".CPAK(CPAK)",
        ".pad2_present(pad2_present)",
        ".pad2_buttons(pad2_buttons)",
        ".pad2_x(pad2_x)",
        ".pad2_y(pad2_y)",
    ] {
        assert!(
            core.contains(forward),
            "the core instance lacks `{forward}`"
        );
    }

    // And the top elaborates with each device on, every port bound
    // (`elaborate_top` asserts no diagnostics).
    let sources = console_sources();
    for extra in [
        ("PAD2", "1"),
        ("EEPROM", "1"),
        ("EEPROM", "2"),
        ("RTC", "1"),
        ("CPAK", "1"),
    ] {
        let design =
            n64_bench::elaborate_top(&sources, "n64_console", &[(extra.0, extra.1.to_owned())]);
        assert_eq!(
            design.top_module().expect("a top").name.as_str(),
            "n64_console",
            "n64_console with {}={} does not elaborate",
            extra.0,
            extra.1
        );
    }

    // The whole-console save vector grows with the SI's devices exactly as
    // `n64_core`'s does: a Controller Pak adds three bits, a block device
    // (EEPROM or RTC) one, and the all-off default none. Built with the
    // save-state port (SS_ENABLE = 1) so `ss_o` carries its full width.
    let width = |extra: &[(&str, &str)]| {
        let mut params = vec![("SS_ENABLE", "1".to_owned())];
        params.extend(extra.iter().map(|(n, v)| (*n, (*v).to_owned())));
        ss_o_width(&n64_bench::elaborate_top(&sources, "n64_console", &params))
    };
    let base = width(&[]);
    assert_eq!(width(&[("CPU_BYPASS", "2")]), base + 2);
    assert_eq!(width(&[("CPU_BYPASS", "3"), ("CPAK", "1")]), base + 5);
    assert_eq!(
        width(&[("CPAK", "1")]),
        base + 3,
        "a Controller Pak adds three bits"
    );
    assert_eq!(
        width(&[("EEPROM", "1")]),
        base + 1,
        "a 4 Kbit EEPROM adds one bit"
    );
    assert_eq!(
        width(&[("EEPROM", "2")]),
        base + 1,
        "a 16 Kbit EEPROM adds one bit"
    );
    assert_eq!(width(&[("RTC", "1")]), base + 1, "an RTC adds one bit");
}

// ---------------------------------------------------------------------------
// Long runs
// ---------------------------------------------------------------------------

/// The committed stub, with its megabyte: half a million words read off
/// the cartridge a word at a time and written to RDRAM. 8.8 million
/// clocks, which is an hour here.
#[test]
#[ignore = "an hour of simulation: the stub's full megabyte"]
fn the_stub_copies_a_megabyte() {
    if !example() {
        return;
    }
    let program = hello();
    let mut rom = rom_image(ENTRY, &program);
    // A megabyte after the header's 0x1000, every byte a function of
    // its place.
    let start = rom.len();
    rom.resize(0x1000 + 0x10_0000, 0);
    for (i, byte) in rom.iter_mut().enumerate().skip(start) {
        *byte = (i ^ (i >> 8) ^ (i >> 16)).to_le_bytes()[0];
    }
    let stub = boot_stub(0x10_0000);
    let mut console = Console::new(design8(), sdram(), &stub, &rom, Setup::default());
    console.run_until(40_000_000, "the program's text", |c| {
        c.text.len() >= HELLO.len()
    });
    println!("{} clocks for the megabyte and the program", console.cycle);
    // The program writes its message's lines back after printing it.
    for _ in 0..400 {
        console.clock();
    }
    assert_eq!(console.text(), HELLO);
    console.check_sdram();
    // RDRAM is the megabyte, but for the five bytes of its own message
    // that the program wrote: those are what it wrote.
    let base = ENTRY & 0x00FF_FFFF;
    let patched = (program.symbol("msg") - ENTRY + 11) as usize;
    for (i, want) in rom[0x1000..].iter().enumerate() {
        let at = base + u32::try_from(i).expect("a megabyte");
        let want = match i.checked_sub(patched) {
            Some(n) if n < 5 => b"RDRAM"[n],
            _ => *want,
        };
        assert_eq!(console.rdram_byte(at), want, "RDRAM at {at:#x}");
    }
}

/// How fast the console simulates. Printed, never asserted: the number
/// is the machine's as much as the simulator's.
#[test]
#[ignore = "a measurement, not a check"]
fn simulated_clocks_per_second() {
    if !example() {
        return;
    }
    let program = hello();
    let rom = rom_image(ENTRY, &program);
    let stub = boot_stub(u32::try_from(program.words.len() * 4).expect("small"));
    let mut console = Console::new(design8(), sdram(), &stub, &rom, Setup::default());
    let start = std::time::Instant::now();
    for _ in 0..20_000 {
        console.clock();
    }
    let took = start.elapsed().as_secs_f64();
    println!(
        "20000 clocks of the console in {took:.2} s: {:.0} clocks/s, with {} instructions \
         retired (the core on the compiled simulator, sdram_burst on the event simulator, \
         the SDRAM model and the carrying between them included)",
        20_000.0 / took,
        console.steps
    );
    let stats = console.sim.stats();
    let start = std::time::Instant::now();
    console.sim.run_cycles(20_000);
    let took = start.elapsed().as_secs_f64();
    println!(
        "20000 clocks of n64_core alone in {took:.2} s: {:.0} clocks/s ({stats})",
        20_000.0 / took
    );
}

// ---------------------------------------------------------------------------
// The project, and the flow
// ---------------------------------------------------------------------------

/// The walk that finds the IP library's manifests, shared with the other
/// example tests.
#[cfg(feature = "ip")]
#[path = "library_walk/mod.rs"]
mod library_walk;

#[cfg(feature = "ip")]
#[test]
fn the_project_resolves_and_elaborates() {
    if !example() {
        return;
    }
    use reticle::diag::Diagnostics;
    use reticle::ip::{self, PathProvider};
    use reticle::source::SourceMap;

    let dir = root().join("examples/n64");
    let text = std::fs::read_to_string(dir.join("reticle.proj")).expect("reticle.proj");
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let project =
        ip::load_project(&mut map, "reticle.proj", &text, &mut diags).expect("reticle.proj parses");
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    assert_eq!(project.top.as_deref(), Some("n64_console"));
    assert_eq!(project.device.as_deref(), Some("xc7a100t-fgg484"));

    let index = library_walk::index(&dir, &project);
    let base = dir.clone();
    let mut provider = PathProvider::new(".", move |path: &str| {
        std::fs::read_to_string(base.join(path)).ok()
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
    // All library packages including the SD host, even when the
    // default cartridge does not need it.
    let owners: Vec<&str> = elaboration
        .sources
        .iter()
        .map(|(owner, _, _)| owner.as_str())
        .collect();
    for package in [
        "vr4300",
        "sdram_burst",
        "n64_rdram",
        "n64_mi",
        "n64_pi",
        "n64_vi",
        "n64_ai",
        "n64_si",
        "n64_rsp",
        "n64_rdp",
        "sd_host",
        "n64",
    ] {
        assert!(owners.contains(&package), "nothing came from `{package}`");
    }
    let mine: Vec<&str> = elaboration
        .sources
        .iter()
        .filter(|(owner, _, _)| owner == "n64")
        .map(|(_, path, _)| path.as_str())
        .collect();
    assert_eq!(
        mine,
        [
            "rtl/n64_cart.v",
            "rtl/n64_cart_sd.v",
            "rtl/n64_sd_cache.v",
            "rtl/n64_blkdev.v",
            "rtl/n64_cartsave.v",
            "rtl/n64_cartflash.v",
            "rtl/n64_boot.v",
            "rtl/n64_l2.v",
            "rtl/n64_core.v",
            "rtl/n64_console.v",
            "rtl/n64_timing.v"
        ]
    );
    let design = elaboration.design.expect("a design");
    assert_eq!(
        design.top_module().expect("a top").name.as_str(),
        "n64_console"
    );
}

/// Exercise both choices of SD backend with the real host. The
/// cartridge behavioural tests substitute a fast card model.
#[test]
fn the_console_top_can_select_the_optional_backends() {
    if !example() {
        return;
    }
    let mut sources = console_sources();
    sources.extend(n64_bench::package("ip/memory/sd_host"));
    for name in [
        "n64_cart_sd",
        "n64_sd_cache",
        "n64_blkdev",
        "n64_cartsave",
        "n64_cartflash",
    ] {
        sources.push(n64_bench::file(&format!("examples/n64/rtl/{name}.v")));
    }
    for (mode, save, size, backend) in [
        ("1", "SAVE_KIB", "32", "sd_extent_reader"),
        ("2", "FLASH_KIB", "128", "n64_sd_cache"),
    ] {
        let design = elaborate_top(
            &sources,
            "n64_console",
            &[
                ("ROM_SOURCE", mode.into()),
                (save, size.into()),
                ("BLKDEV", "1".into()),
                ("VI_FILTER", "1".into()),
            ],
        );
        for name in [
            backend,
            "sd_host",
            "n64_blkdev",
            if mode == "1" {
                "n64_cartsave"
            } else {
                "n64_cartflash"
            },
        ] {
            assert!(
                design
                    .modules
                    .values()
                    .any(|m| m.name.as_str().starts_with(name)),
                "missing {name}"
            );
        }
        let top = n64_bench::file("examples/n64/rtl/n64_console.v").1;
        assert!(instance(&top, "n64_core #(").contains(".VI_FILTER(VI_FILTER)"));
    }
}

/// The files `reticle fpga` is given to build the console, relative to
/// `examples/n64`: `fpga` takes a list of files, not a project.
#[cfg(feature = "cli")]
const FPGA_SOURCES: [&str; 23] = [
    "rtl/n64_console.v",
    "rtl/n64_core.v",
    "rtl/n64_l2.v",
    "rtl/n64_cart.v",
    "rtl/n64_boot.v",
    "../../ip/cpu/vr4300/rtl/vr4300_seg.v",
    "../../ip/cpu/vr4300/rtl/vr4300_tlb.v",
    "../../ip/cpu/vr4300/rtl/vr4300_muldiv.v",
    "../../ip/cpu/vr4300/rtl/vr4300_fpu.v",
    "../../ip/cpu/vr4300/rtl/vr4300.v",
    "../../ip/cpu/n64_rsp/rtl/n64_rsp_rom.v",
    "../../ip/cpu/n64_rsp/rtl/n64_rsp_vreg.v",
    "../../ip/cpu/n64_rsp/rtl/n64_rsp_lane.v",
    "../../ip/cpu/n64_rsp/rtl/n64_rsp.v",
    "../../ip/video/n64_rdp/rtl/n64_rdp.v",
    "../../ip/memory/n64_rdram/rtl/n64_rdram.v",
    "../../ip/memory/n64_rdram/rtl/n64_rdram_cpu.v",
    "../../ip/bus/n64_mi/rtl/n64_mi.v",
    "../../ip/bus/n64_pi/rtl/n64_pi.v",
    "../../ip/video/n64_vi/rtl/n64_vi.v",
    "../../ip/audio/n64_ai/rtl/n64_ai.v",
    "../../ip/bus/n64_si/rtl/n64_si.v",
    "../../ip/memory/sdram_burst/rtl/sdram_burst.v",
];

/// A count out of the flow's report: the number before ` x <cell>`.
#[cfg(feature = "cli")]
fn cells(report: &str, cell: &str) -> u64 {
    let needle = format!(" x {cell}");
    report
        .lines()
        .find_map(|l| l.trim().strip_suffix(&needle)?.trim().parse().ok())
        .unwrap_or(0)
}

#[cfg(feature = "cli")]
#[test]
fn the_console_synthesises_for_the_xc7a100t() {
    if !example() {
        return;
    }
    // The build with no constraints: every port of `n64_console` an
    // unplaced pin. It proves the console maps onto the part's own
    // primitives and says how much of the part it takes; it places
    // nothing, routes nothing and times nothing.
    let dir = root().join("examples/n64");
    let out = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("n64-fpga");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).expect("a scratch directory");
    let out_arg = out.to_string_lossy().into_owned();
    let mut args = vec![
        "fpga",
        "--device",
        "xc7a100t-fgg484",
        "--speed-grade",
        "2",
        "--top",
        "n64_console",
        "--report",
        "--output-dir",
        &out_arg,
    ];
    args.extend(FPGA_SOURCES);
    let run = std::process::Command::new(env!("CARGO_BIN_EXE_reticle"))
        .current_dir(&dir)
        .args(&args)
        .output()
        .expect("the reticle binary runs");
    let report = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(run.status.success(), "reticle fpga failed:\n{report}");

    // The stub is in the boot ROM's block RAM, not a blank one.
    assert!(
        report.contains("core.boot.rom (512x32) -> 1 x RAMB36E1")
            && report
                .lines()
                .any(|l| l.contains("core.boot.rom") && l.contains("initialised")),
        "the boot ROM is not an initialised block RAM:\n{report}"
    );
    // The PI's buffer and the register file are distributed RAM, not
    // flip-flops: the first build had the buffer as 1024 of them.
    assert!(
        report
            .lines()
            .any(|l| l.contains("core.pi.buffer") && l.contains("distributed LUT RAM")),
        "the PI's buffer is not distributed RAM:\n{report}"
    );
    let luts = cells(&report, "LUT6");
    let ffs = cells(&report, "FDCE") + cells(&report, "FDPE") + cells(&report, "FDRE");
    println!(
        "n64_console on the XC7A100T: {luts} LUT6 of 63400, {ffs} flip-flops, {} CARRY4, {} \
         DSP48E1, {} RAMB36E1, {} RAMB18E1",
        cells(&report, "CARRY4"),
        cells(&report, "DSP48E1"),
        cells(&report, "RAMB36E1"),
        cells(&report, "RAMB18E1")
    );
    // Not a budget, a tripwire: the console as it stands is under two
    // thirds of the part's tables, with the RDP's Z-buffer and dither.
    // README.md has the figure.
    assert!(
        (30_000..42_000).contains(&luts),
        "{luts} LUT6: the console is not the size README.md says"
    );
    assert_eq!(
        cells(&report, "DSP48E1"),
        40,
        "the processor's multiplier is three, its FPU's two, the VI's scale one, the RSP's eight, \
         the RDP's twenty-six"
    );
    // The processor's caches are there: four RAMB36 of instructions
    // beside the boot ROM, the VI's line and the RSP's IMEM.
    assert_eq!(
        cells(&report, "RAMB36E1"),
        7,
        "the block RAM is not README.md's"
    );
    for file in ["n64_console.v", "n64_console.xdc", "n64_console.tcl"] {
        assert!(out.join(file).is_file(), "the flow did not write {file}");
    }
}

// ---------------------------------------------------------------------------
// Video, sound and a controller
// ---------------------------------------------------------------------------

/// Boots `program`, waits for `text`, and returns the console with it
/// still running; `prepare` is given the console before its first
/// clock, to set inputs and watches.
fn boot_with<'d>(
    program: &Image,
    text: &str,
    limit: u64,
    prepare: impl FnOnce(&mut Console<'d>),
) -> Console<'d> {
    boot_with_design(design8(), program, text, limit, prepare)
}

/// The same on a named `design` — for the filter console, whose VI is
/// built differently but which boots and runs a program just as the
/// default one does.
fn boot_with_design<'d>(
    design: &'d Design,
    program: &Image,
    text: &str,
    limit: u64,
    prepare: impl FnOnce(&mut Console<'d>),
) -> Console<'d> {
    let rom = rom_image(ENTRY, program);
    let copy = u32::try_from(program.words.len() * 4).expect("a small program");
    let stub = boot_stub(copy);
    let mut console = Console::new(design, sdram(), &stub, &rom, Setup::default());
    prepare(&mut console);
    console.run_until(limit, "the program's text", |c| c.text.len() >= text.len());
    assert_eq!(console.text(), text);
    console
}

#[test]
fn a_program_draws_a_framebuffer_and_it_is_scanned_out() {
    if !example() {
        return;
    }
    // Twelve by five pixels of 5/5/5/3 at 1 MiB, each a function of its
    // number, with the coverage bit set so that it is seen to be
    // ignored; then a raster of ten lines of a hundred pixels with the
    // picture in the middle of it, twice as wide as the framebuffer, as
    // a 320-wide one is shown on a console. The program waits for the
    // VI's interrupt and says what it found.
    const W: u32 = 12;
    const H: u32 = 5;
    const LINE: u64 = 400;
    let body = "
        .equ  VI_BASE, 0xA4400000
        .equ  FB,      0x00100000

main:   move  s0, zero
        li    t0, 0xA0000000 + FB
        move  t1, zero
fill:   andi  t2, t1, 31                  # red
        srl   t3, t1, 2
        andi  t3, t3, 31                  # green
        addiu t4, zero, 31
        subu  t4, t4, t2                  # blue
        sll   t5, t2, 11
        sll   t3, t3, 6
        or    t5, t5, t3
        sll   t4, t4, 1
        or    t5, t5, t4
        ori   t5, t5, 1                   # coverage, which nothing shows
        sh    t5, 0(t0)
        addiu t0, t0, 2
        addiu t1, t1, 1
        slti  t6, t1, 60
        bnez  t6, fill
        nop

        li    t0, VI_BASE
        li    t1, FB
        sw    t1, 0x04(t0)                # VI_ORIGIN
        li    t1, 12
        sw    t1, 0x08(t0)                # VI_WIDTH
        li    t1, 2
        sw    t1, 0x0C(t0)                # VI_V_INTR
        li    t1, 0x00010004
        sw    t1, 0x14(t0)                # VI_BURST
        li    t1, 19
        sw    t1, 0x18(t0)                # VI_V_TOTAL: ten lines
        li    t1, 399
        sw    t1, 0x1C(t0)                # VI_H_TOTAL: a hundred pixels
        li    t1, 0x000A0022
        sw    t1, 0x24(t0)                # VI_H_VIDEO: pixels 10 to 34
        li    t1, 0x00060010
        sw    t1, 0x28(t0)                # VI_V_VIDEO: half-lines 6 to 16
        li    t1, 0x200
        sw    t1, 0x30(t0)                # VI_X_SCALE: a half
        li    t1, 0x400
        sw    t1, 0x34(t0)                # VI_Y_SCALE: one
        li    t1, 2
        sw    t1, 0x00(t0)                # VI_CTRL: sixteen bits, on

        li    t3, MI_BASE
        li    t1, 0x0080                  # set the VI's mask
        sw    t1, 0x0C(t3)
wait:   mfc0  t1, 13
        andi  t1, t1, 0x0400
        beqz  t1, wait
        nop
        lw    t1, 0x08(t3)                # MI_INTERRUPT: the VI's bit
        li    t2, 8
        beq   t1, t2, mi_ok
        nop
        ori   s0, s0, 1
mi_ok:  lw    t1, 0x10(t0)                # VI_V_CURRENT: on or past line 1
        sltiu t2, t1, 2
        beqz  t2, v_ok
        nop
        ori   s0, s0, 2
v_ok:   sw    zero, 0x10(t0)              # and that clears it
        lw    t1, 0x08(t3)
        beqz  t1, clr_ok
        nop
        ori   s0, s0, 4
clr_ok: la    a0, msg
        lw    t2, 4(a0)
        addu  t2, t2, s0
        sw    t2, 4(a0)
        li    a1, 8
        jal   print
        nop
done:   b     done
        nop
msg:    .ascii \"VI     @\"
";
    let program = program(body, &[]);
    let mut ids = (0, 0, 0);
    let mut console = boot_with(&program, "VI     @", 200_000, |c| {
        ids = (
            c.watch("vid_valid", &["vid_r", "vid_g", "vid_b"]),
            c.watch("vid_frame", &[]),
            c.watch("vi_late", &[]),
        );
    });
    let (pixel, frame, late) = ids;
    // Three more fields, and the last whole one is looked at.
    for _ in 0..3 * 10 * LINE {
        console.clock();
    }
    console.check_sdram();
    assert_eq!(console.traps, 0, "an exception was taken");
    let starts: Vec<u64> = console
        .log
        .iter()
        .filter(|e| e.1 == frame)
        .map(|e| e.0)
        .collect();
    let n = starts.len();
    assert!(n >= 3, "{n} fields began");
    let (from, to) = (starts[n - 2], starts[n - 1]);
    assert_eq!(to - from, 10 * LINE, "a field is ten lines");
    assert!(
        console.log.iter().all(|e| e.1 != late || e.0 < from),
        "a row came late"
    );

    // The frame the registers and the framebuffer say, computed here.
    let wide = |five: u32| u64::from(five << 3 | five >> 2);
    let mut want = std::collections::BTreeMap::new();
    for row in 0..H {
        // Half-lines 6 to 14 are lines 3 to 7 of the field.
        let line = 3 + row;
        for x in 10..34u32 {
            let n = row * W + ((x - 10) >> 1);
            let (r, g, b) = (n & 31, (n >> 2) & 31, 31 - (n & 31));
            want.insert((line, x), [wide(r), wide(g), wide(b)]);
        }
    }
    let mut got = std::collections::BTreeMap::new();
    for (cycle, which, values) in &console.log {
        if *which != pixel || *cycle <= from || *cycle > to {
            continue;
        }
        let d = cycle - from - 1;
        assert_eq!(d % LINE % 4, 0, "a pixel off the pixel clock");
        let key = (
            u32::try_from(d / LINE).expect("a line"),
            u32::try_from(d % LINE / 4).expect("a pixel"),
        );
        got.insert(key, [values[0], values[1], values[2]]);
    }
    assert_eq!(got.len(), want.len(), "120 pixels a field");
    assert_eq!(got, want, "the frame scanned out");
    // And the framebuffer is in RDRAM as the program wrote it.
    for n in 0..W * H {
        let (r, g, b) = (n & 31, (n >> 2) & 31, 31 - (n & 31));
        let word = r << 11 | g << 6 | b << 1 | 1;
        let at = 0x0010_0000 + 2 * n;
        let held = u32::from(console.rdram_byte(at)) << 8 | u32::from(console.rdram_byte(at + 1));
        assert_eq!(held, word, "pixel {n} in RDRAM");
    }
}

#[test]
fn the_console_filter_reworks_a_framebuffer_as_it_is_scanned_out() {
    if !example() {
        return;
    }
    // The same 12 x 5 framebuffer and raster as
    // `a_program_draws_a_framebuffer_and_it_is_scanned_out`, but the
    // console is built with its VI's coverage filter on (`VI_FILTER = 1`)
    // and the program sets the filter's VI_CTRL bits, so what scans out
    // is the *filtered* picture, not the raw framebuffer. Every pixel is
    // compared, by the cycle it comes in, with a frame this test computes
    // from the framebuffer it wrote — there is no executor frame to
    // compare against, because `tests/n64` models only the raw scan-out
    // (`Machine::frame_hash` hashes RDRAM's bytes; it has no filter).
    //
    // The filter here is the three coverage-independent stages: the 1-2-1
    // de-dither, the bilinear resample (AA_MODE 2, a half-pixel X_SCALE),
    // and the square-root gamma. Anti-alias and divot are left off
    // (AA_MODE 2 clears anti-alias, VI_CTRL[4] clears divot), because
    // they are the only stages that read the coverage, and a console has
    // no CPU path to RDRAM's ninth bits — only the RDP writes them, and a
    // fill writes full coverage, never an edge. So the scanned-out colour
    // is a pure function of the framebuffer's colour bits, which this test
    // wrote and recomputes. The reference is the same reading of the
    // filter as `n64_vi`'s RTL and as `tests/ip_n64_vi.rs` (one reader
    // wrote all three), in the RTL's integer widths and order.
    //
    // What this catches: that the filter is wired into the console at all
    // (every pixel differs from the raw framebuffer — de-dither, resample
    // and gamma each move it), that `VI_FILTER` reaches `n64_vi`, and that
    // the de-dither taps, the bilinear weights and clamp, and the gamma
    // curve are right end-to-end through the console's memory and arbiter.
    // What it does NOT: the anti-alias and divot coverage path and the
    // ninth-bit read (that is `tests/ip_n64_vi.rs`, which drives the block
    // with a coverage-supplying port), nor that this filter is a console's
    // — there is no public capture of the N64 filter; see
    // `ip/video/n64_vi/rtl/n64_vi.v`.
    const W: u32 = 12;
    const H: u32 = 5;
    const LINE: u64 = 400;
    const N_SRC: u32 = 12; // ((34 - 10 - 1) * 0x200 + 0) >> 10, + 1
    // TYPE 2 (sixteen bits) | AA_MODE 2 (anti-alias off, resample on) |
    // de-dither (bit 16) | gamma (bit 3); divot (bit 4) and gamma-dither
    // (bit 2) clear.
    const VI_CTRL: u32 = 2 | 2 << 8 | 1 << 16 | 1 << 3;
    let body = format!(
        "
        .equ  VI_BASE, 0xA4400000
        .equ  FB,      0x00100000

main:   move  s0, zero
        li    t0, 0xA0000000 + FB
        move  t1, zero
fill:   andi  t2, t1, 31                  # red
        srl   t3, t1, 2
        andi  t3, t3, 31                  # green
        addiu t4, zero, 31
        subu  t4, t4, t2                  # blue
        sll   t5, t2, 11
        sll   t3, t3, 6
        or    t5, t5, t3
        sll   t4, t4, 1
        or    t5, t5, t4
        ori   t5, t5, 1                   # coverage bit the filter ignores
        sh    t5, 0(t0)
        addiu t0, t0, 2
        addiu t1, t1, 1
        slti  t6, t1, 60
        bnez  t6, fill
        nop

        li    t0, VI_BASE
        li    t1, FB
        sw    t1, 0x04(t0)                # VI_ORIGIN
        li    t1, 12
        sw    t1, 0x08(t0)                # VI_WIDTH
        li    t1, 2
        sw    t1, 0x0C(t0)                # VI_V_INTR
        li    t1, 0x00010004
        sw    t1, 0x14(t0)                # VI_BURST
        li    t1, 19
        sw    t1, 0x18(t0)                # VI_V_TOTAL: ten lines
        li    t1, 399
        sw    t1, 0x1C(t0)                # VI_H_TOTAL: a hundred pixels
        li    t1, 0x000A0022
        sw    t1, 0x24(t0)                # VI_H_VIDEO: pixels 10 to 34
        li    t1, 0x00060010
        sw    t1, 0x28(t0)                # VI_V_VIDEO: half-lines 6 to 16
        li    t1, 0x200
        sw    t1, 0x30(t0)                # VI_X_SCALE: a half
        li    t1, 0x400
        sw    t1, 0x34(t0)                # VI_Y_SCALE: one
        li    t1, {ctrl}
        sw    t1, 0x00(t0)                # VI_CTRL: filter on

        li    t3, MI_BASE
        li    t1, 0x0080                  # set the VI's mask
        sw    t1, 0x0C(t3)
wait:   mfc0  t1, 13
        andi  t1, t1, 0x0400
        beqz  t1, wait
        nop
        lw    t1, 0x08(t3)                # MI_INTERRUPT: the VI's bit
        li    t2, 8
        beq   t1, t2, mi_ok
        nop
        ori   s0, s0, 1
mi_ok:  lw    t1, 0x10(t0)                # VI_V_CURRENT: on or past line 1
        sltiu t2, t1, 2
        beqz  t2, v_ok
        nop
        ori   s0, s0, 2
v_ok:   sw    zero, 0x10(t0)              # and that clears it
        lw    t1, 0x08(t3)
        beqz  t1, clr_ok
        nop
        ori   s0, s0, 4
clr_ok: la    a0, msg
        lw    t2, 4(a0)
        addu  t2, t2, s0
        sw    t2, 4(a0)
        li    a1, 8
        jal   print
        nop
done:   b     done
        nop
msg:    .ascii \"VIFILT @\"
",
        ctrl = VI_CTRL
    );
    let program = program(&body, &[]);
    let mut ids = (0, 0, 0);
    let mut console = boot_with_design(design_filter(), &program, "VIFILT @", 200_000, |c| {
        ids = (
            c.watch("vid_valid", &["vid_r", "vid_g", "vid_b"]),
            c.watch("vid_frame", &[]),
            c.watch("vi_late", &[]),
        );
    });
    let (pixel, frame, late) = ids;
    // Three more fields, and the last whole one is looked at.
    for _ in 0..3 * 10 * LINE {
        console.clock();
    }
    console.check_sdram();
    assert_eq!(console.traps, 0, "an exception was taken");
    let starts: Vec<u64> = console
        .log
        .iter()
        .filter(|e| e.1 == frame)
        .map(|e| e.0)
        .collect();
    let n = starts.len();
    assert!(n >= 3, "{n} fields began");
    let (from, to) = (starts[n - 2], starts[n - 1]);
    assert_eq!(to - from, 10 * LINE, "a field is ten lines");
    assert!(
        console.log.iter().all(|e| e.1 != late || e.0 < from),
        "a row came late"
    );

    // The filtered frame the registers and the framebuffer say, computed
    // here in the RTL's integer widths and order: a 1-2-1 de-dither per
    // channel over the fetched row (the edges taking themselves for the
    // missing neighbour), then the bilinear blend of two de-dithered
    // columns by the X_SCALE fraction (the right neighbour clamped to the
    // last fetched column), then the square-root gamma. Anti-alias and
    // divot are off, so coverage never enters.
    let wide5 = |c: u32| {
        let c = c & 31;
        c << 3 | c >> 2
    };
    let color = |row: u32, col: u32| {
        let n = row * W + col;
        let (r, g, b) = (n & 31, (n >> 2) & 31, 31 - (n & 31));
        r << 11 | g << 6 | b << 1 | 1
    };
    let dedither = |l: u32, m: u32, r: u32| (l + 2 * m + r + 2) >> 2;
    let bilin = |a: u32, b: u32, f: u32| (a * (0x400 - f) + b * f) >> 10;
    let gamma8 = |v: u32| (255 * v).isqrt();
    let mut want = std::collections::BTreeMap::new();
    for row in 0..H {
        // Half-lines 6 to 14 are lines 3 to 7 of the field.
        let line = 3 + row;
        let filt: Vec<[u32; 3]> = (0..N_SRC)
            .map(|col| {
                let lcol = col.saturating_sub(1);
                let rcol = if col == N_SRC - 1 { col } else { col + 1 };
                let (cc, lc, rc) = (color(row, col), color(row, lcol), color(row, rcol));
                let chan = |sh: u32| dedither(wide5(lc >> sh), wide5(cc >> sh), wide5(rc >> sh));
                [chan(11), chan(6), chan(1)]
            })
            .collect();
        for x in 10..34u32 {
            let acc = (x - 10) * 0x200; // VI_X_OFFSET 0, VI_X_SCALE 0x200
            let idx = (acc >> 10) as usize;
            let frac = acc & 0x3FF;
            let nbr = if idx + 1 < N_SRC as usize {
                idx + 1
            } else {
                idx
            };
            let chan = |c: usize| u64::from(gamma8(bilin(filt[idx][c], filt[nbr][c], frac)));
            want.insert((line, x), [chan(0), chan(1), chan(2)]);
        }
    }
    let mut got = std::collections::BTreeMap::new();
    for (cycle, which, values) in &console.log {
        if *which != pixel || *cycle <= from || *cycle > to {
            continue;
        }
        // The resample and gamma add two scan-out stages, so the filtered
        // pixel reaches the output three clocks after its quarter-pixel
        // where the raw one came in one; the frame pulse is not pipelined.
        let d = cycle - from - 3;
        assert_eq!(d % LINE % 4, 0, "a pixel off the pixel clock");
        let key = (
            u32::try_from(d / LINE).expect("a line"),
            u32::try_from(d % LINE / 4).expect("a pixel"),
        );
        got.insert(key, [values[0], values[1], values[2]]);
    }
    assert_eq!(got.len(), want.len(), "120 pixels a field");
    assert_eq!(got, want, "the filtered frame scanned out");

    // And the filter changed the picture: the raw framebuffer the default
    // console would have scanned out is not what came out here. (A flat
    // field would de-dither to itself; this gradient does not, and the
    // gamma moves every non-zero channel.) The raw frame is the one
    // `a_program_draws_a_framebuffer_and_it_is_scanned_out` asserts, so a
    // match would mean the filter did nothing.
    let raw: std::collections::BTreeMap<(u32, u32), [u64; 3]> = (0..H)
        .flat_map(|row| {
            (10..34u32).map(move |x| {
                let n = row * W + ((x - 10) >> 1);
                let (r, g, b) = (n & 31, (n >> 2) & 31, 31 - (n & 31));
                let wide = |five: u32| u64::from(five << 3 | five >> 2);
                ((3 + row, x), [wide(r), wide(g), wide(b)])
            })
        })
        .collect();
    assert_ne!(got, raw, "the filter left the picture unchanged");
}

/// What one row's fetch took: the commands the VI was granted for the
/// last whole field's rows, the most clocks from a row's first grant to
/// its last, and how often `late` rose in that field.
fn a_wide_line(depth32: bool, filter: bool, ahead: bool) -> (usize, u64, usize) {
    // A line as long as NTSC's is at the console's clock — 3 094 quarter
    // pixels at 48.68 MHz are 3 972 clocks of 62.5 MHz, and the bench
    // runs the video clock at the system's — with 640 pixels of it
    // shown one for one, five lines of ten. Nothing draws: what is
    // fetched is whatever the SDRAM powered up with.
    const LINE: u64 = 3972;
    let body = format!(
        "
        .equ  VI_BASE, 0xA4400000
main:   li    t0, VI_BASE
        li    t1, 0x00100000
        sw    t1, 0x04(t0)                # VI_ORIGIN
        li    t1, 640
        sw    t1, 0x08(t0)                # VI_WIDTH
        li    t1, 0x00010004
        sw    t1, 0x14(t0)                # VI_BURST
        li    t1, 19
        sw    t1, 0x18(t0)                # VI_V_TOTAL: ten lines
        li    t1, {}
        sw    t1, 0x1C(t0)                # VI_H_TOTAL: NTSC's line, in clocks
        li    t1, 0x006402E4
        sw    t1, 0x24(t0)                # VI_H_VIDEO: pixels 100 to 740
        li    t1, 0x00060010
        sw    t1, 0x28(t0)                # VI_V_VIDEO: half-lines 6 to 16
        li    t1, 0x400
        sw    t1, 0x30(t0)                # VI_X_SCALE: one
        sw    t1, 0x34(t0)                # VI_Y_SCALE: one
        li    t1, {}
        sw    t1, 0x00(t0)                # VI_CTRL: the pixel size, on
        la    a0, msg
        li    a1, 8
        jal   print
        nop
done:   b     done
        nop
msg:    .ascii \"VI wide\\n\"
",
        LINE - 1,
        if depth32 { 3 } else { 2 }
    );
    let program = program(&body, &[]);
    let mut ids = (0, 0, 0);
    let stream;
    let design = if ahead {
        stream = feature_console(&[
            ("VI_READ_AHEAD", "1"),
            ("CPU_BYPASS", "2"),
            ("VI_FILTER", if filter { "1" } else { "0" }),
        ]);
        &stream
    } else if filter {
        design_filter()
    } else {
        design8()
    };
    let mut console = boot_with_design(design, &program, "VI wide\n", 200_000, |c| {
        ids = (
            c.watch("vid_frame", &[]),
            c.watch("vi_late", &[]),
            c.watch("vi.cmd_ready", &["vi.cmd_nine"]),
        );
    });
    let (frame, late, grant) = ids;
    for _ in 0..3 * 10 * LINE {
        console.clock();
    }
    console.check_sdram();
    let starts: Vec<u64> = console
        .log
        .iter()
        .filter(|e| e.1 == frame)
        .map(|e| e.0)
        .collect();
    let n = starts.len();
    assert!(n >= 3, "{n} fields began");
    let (from, to) = (starts[n - 2], starts[n - 1]);
    assert_eq!(to - from, 10 * LINE, "a field is ten lines");
    let within = |e: &&(u64, usize, Vec<u64>)| e.0 > from && e.0 <= to;
    let lates = console
        .log
        .iter()
        .filter(within)
        .filter(|e| e.1 == late)
        .count();
    let grants: Vec<u64> = console
        .log
        .iter()
        .filter(within)
        .filter(|e| e.1 == grant)
        .map(|e| {
            assert_eq!(e.2[0], u64::from(filter && !depth32), "VI coverage burst");
            e.0
        })
        .collect();
    // A row's grants follow one another at once, and a row that is in
    // time is followed by a pause until the next line.
    let mut longest = 0;
    let mut first = grants.first().copied().unwrap_or(0);
    for pair in grants.windows(2) {
        if pair[1] - pair[0] > 200 {
            first = pair[1];
        }
        longest = longest.max(pair[1] - first);
    }
    (grants.len(), longest, lates)
}

/// Only a filtered 16-bit row needs a second burst for coverage.
/// Check the request on every grant, and whether a row still arrives
/// before its line ends: 640
/// pixels across, on a line as long as NTSC's, sixteen bits a pixel and
/// thirty-two. It is what found that the VI must not ask for the ninth
/// bits of 32-bit pixels: with them every such row was late.
///
/// Catches: a row of a full-width picture that is not fetched within
/// its line when nothing else is using RDRAM.
///
/// Does not catch: the same with the RDP, a DMA or an uncached
/// processor taking a transaction between each two of the VI's, which
/// is where the margin goes — the processor here sits in a cached loop.
/// The clocks printed say how much of a line is left for that.
#[test]
fn a_full_width_line_is_fetched_inside_its_line() {
    if !example() {
        return;
    }
    for (depth32, filter) in [(false, false), (true, false), (false, true), (true, true)] {
        let (grants, longest, lates) = a_wide_line(depth32, filter, false);
        let (pipelined, span, missed) = a_wide_line(depth32, filter, true);
        assert_eq!((pipelined, missed), (grants, 0));
        println!("With read-ahead the same grants span {span} clocks");
        assert!(span < longest, "overlap should shorten the fetch");
        println!(
            "640 pixels of {} bits (filter {filter}): {} commands a row, a row's last granted {longest} clocks \
             after its first, of a line of 3972; late {lates} time(s) in a field",
            if depth32 { 32 } else { 16 },
            grants / 5
        );
        assert_eq!(
            grants,
            5 * if depth32 { 80 } else { 40 },
            "sixteen words a command"
        );
        assert_eq!(lates, 0, "a row came late");
    }
}

#[test]
fn the_rdp_fills_a_rectangle_and_it_is_scanned_out() {
    if !example() {
        return;
    }
    // The framebuffer of the test above, twelve by five of 5/5/5/3 at
    // 1 MiB, painted one colour by the program through the uncached
    // segment; then a list for the RDP, copied to 0x101000: the colour
    // image, a scissor of all of it, fill mode, a fill colour, a
    // rectangle from (2, 1) to (9, 3), and SYNC_FULL. The program
    // waits for the DP interrupt through MI, clears it through MI_MODE,
    // and sets the VI up as the test above does.
    const W: u32 = 12;
    const H: u32 = 5;
    const LINE: u64 = 400;
    const GROUND: u32 = 0x294A;
    const PAINT: u32 = 0xF83F;
    let body = format!(
        "
        .equ  VI_BASE, 0xA4400000
        .equ  DP_BASE, 0xA4100000
        .equ  FB,      0x00100000
        .equ  LIST,    0x00101000

main:   move  s0, zero
        li    t0, 0xA0000000 + FB
        li    t1, 60
        li    t5, {GROUND:#x}
ground: sh    t5, 0(t0)
        addiu t0, t0, 2
        addiu t1, t1, -1
        bnez  t1, ground
        nop

        la    t0, list
        li    t1, 0xA0000000 + LIST
        li    t2, 12
copy:   lw    t3, 0(t0)
        sw    t3, 0(t1)
        addiu t0, t0, 4
        addiu t1, t1, 4
        addiu t2, t2, -1
        bnez  t2, copy
        nop

        li    t3, MI_BASE
        li    t1, 0x0800                  # set the DP's mask
        sw    t1, 0x0C(t3)
        li    t0, DP_BASE
        li    t1, LIST
        sw    t1, 0x00(t0)                # DP_START
        li    t1, LIST + 48
        sw    t1, 0x04(t0)                # DP_END: go
drawn:  mfc0  t1, 13
        andi  t1, t1, 0x0400
        beqz  t1, drawn
        nop
        lw    t1, 0x08(t3)                # MI_INTERRUPT: the DP's bit
        li    t2, 0x20
        beq   t1, t2, dp_ok
        nop
        ori   s0, s0, 1
dp_ok:  li    t1, 0x0800                  # MI_MODE: clear the DP interrupt
        sw    t1, 0x00(t3)
        lw    t1, 0x08(t3)
        beqz  t1, clr_ok
        nop
        ori   s0, s0, 2
clr_ok: lw    t1, 0x08(t0)                # DP_CURRENT: the list's end
        li    t2, LIST + 48
        beq   t1, t2, cur_ok
        nop
        ori   s0, s0, 4
cur_ok: li    t1, 0x0400                  # clear the DP's mask
        sw    t1, 0x0C(t3)

        li    t0, VI_BASE
        li    t1, FB
        sw    t1, 0x04(t0)                # VI_ORIGIN
        li    t1, 12
        sw    t1, 0x08(t0)                # VI_WIDTH
        li    t1, 0x00010004
        sw    t1, 0x14(t0)                # VI_BURST
        li    t1, 19
        sw    t1, 0x18(t0)                # VI_V_TOTAL: ten lines
        li    t1, 399
        sw    t1, 0x1C(t0)                # VI_H_TOTAL: a hundred pixels
        li    t1, 0x000A0022
        sw    t1, 0x24(t0)                # VI_H_VIDEO: pixels 10 to 34
        li    t1, 0x00060010
        sw    t1, 0x28(t0)                # VI_V_VIDEO: half-lines 6 to 16
        li    t1, 0x200
        sw    t1, 0x30(t0)                # VI_X_SCALE: a half
        li    t1, 0x400
        sw    t1, 0x34(t0)                # VI_Y_SCALE: one
        li    t1, 2
        sw    t1, 0x00(t0)                # VI_CTRL: sixteen bits, on

        la    a0, msg
        lw    t2, 4(a0)
        addu  t2, t2, s0
        sw    t2, 4(a0)
        li    a1, 8
        jal   print
        nop
done:   b     done
        nop
msg:    .ascii \"DP     @\"
list:   .word 0x3F10000B, FB              # SET_COLOR_IMAGE: 16 bits, 12 wide
        .word 0x2D000000, 0x00030014      # SET_SCISSOR: 0,0 to 12,5
        .word 0x2F300000, 0x00000000      # SET_OTHER_MODES: fill
        .word 0x37000000, {paint:#x}      # SET_FILL_COLOR
        .word 0x3602400C, 0x00008004      # FILL_RECTANGLE: 2,1 to 9,3
        .word 0x29000000, 0x00000000      # SYNC_FULL
",
        paint = PAINT << 16 | PAINT
    );
    let program = program(&body, &[]);
    let mut ids = (0, 0, 0);
    let mut console = boot_with(&program, "DP     @", 200_000, |c| {
        ids = (
            c.watch("vid_valid", &["vid_r", "vid_g", "vid_b"]),
            c.watch("vid_frame", &[]),
            c.watch("vi_late", &[]),
        );
    });
    let (pixel, frame, late) = ids;
    for _ in 0..3 * 10 * LINE {
        console.clock();
    }
    console.check_sdram();
    assert_eq!(console.traps, 0, "an exception was taken");

    // The same cartridge on the executor, whose RDP is the RTL's
    // specification: the framebuffer it leaves is the one to find.
    let rom = rom_image(ENTRY, &program);
    let mut m = Machine::new(&rom);
    m.boot_direct();
    for _ in 0..200_000 {
        if m.text().len() >= 8 {
            break;
        }
        m.step();
    }
    assert_eq!(m.text(), "DP     @", "the executor's own verdict");
    let pixel_of = |word: u32, n: u32| (word >> (16 * (1 - (n & 1)))) & 0xFFFF;
    let mut want_fb = Vec::new();
    for n in 0..W * H {
        want_fb.push(pixel_of(m.bus.rdram_word(0x0010_0000 + 2 * (n & !1)), n));
    }
    // And what the list says, for the executor not to be the only
    // witness: the rectangle's corners painted, the pixels round them
    // not. Fill mode paints the right-hand and the bottom edge too.
    let at = |x: u32, y: u32| want_fb[(y * W + x) as usize];
    for (x, y, colour) in [
        (2, 1, PAINT),
        (9, 1, PAINT),
        (2, 3, PAINT),
        (9, 3, PAINT),
        (5, 2, PAINT),
        (1, 1, GROUND),
        (10, 3, GROUND),
        (2, 0, GROUND),
        (9, 4, GROUND),
        (0, 0, GROUND),
        (11, 4, GROUND),
    ] {
        assert_eq!(at(x, y), colour, "the executor's pixel at {x},{y}");
    }
    let mut ninth_seen = 0;
    for n in 0..W * H {
        let a = 0x0010_0000 + 2 * n;
        let held = u32::from(console.rdram_byte(a)) << 8 | u32::from(console.rdram_byte(a + 1));
        assert_eq!(
            held,
            want_fb[n as usize],
            "pixel {},{} in RDRAM",
            n % W,
            n / W
        );
        // And the pixel's two ninth bits, which fill mode writes and
        // `n64_rdram` keeps a byte a word in the SDRAM's 4 MiB after
        // RDRAM: the executor's for every pixel the RDP painted, and
        // nothing written at all for a pixel only the processor wrote.
        let word = a / 2;
        let stored = console.sdram.mem.get(&(0x40_0000 + word / 2)).copied();
        let painted = want_fb[n as usize] == PAINT;
        let theirs = u16::from(m.bus.rdp.ninth(a)) << 1 | u16::from(m.bus.rdp.ninth(a + 1));
        match stored {
            Some(pair) if painted => {
                let ours = if word & 1 == 0 { pair >> 8 } else { pair } & 3;
                assert_eq!(ours, theirs, "the ninth bits of pixel {},{}", n % W, n / W);
                ninth_seen += u32::from(ours);
            }
            Some(_) => {}
            None => assert!(
                !painted,
                "the ninth bits of a painted pixel were never written"
            ),
        }
    }
    // The colour's lowest bit is set, and by the model's rule both
    // ninth bits of every painted pixel then are: 3 a pixel, 24 pixels.
    assert_eq!(ninth_seen, 3 * 8 * 3, "the ninth bits of the rectangle");

    // The field scanned out is that framebuffer.
    let starts: Vec<u64> = console
        .log
        .iter()
        .filter(|e| e.1 == frame)
        .map(|e| e.0)
        .collect();
    let n = starts.len();
    assert!(n >= 3, "{n} fields began");
    let (from, to) = (starts[n - 2], starts[n - 1]);
    assert!(
        console.log.iter().all(|e| e.1 != late || e.0 < from),
        "a row came late"
    );
    let wide = |five: u32| u64::from(five << 3 | five >> 2);
    let mut want = std::collections::BTreeMap::new();
    for row in 0..H {
        let line = 3 + row;
        for x in 10..34u32 {
            let p = want_fb[(row * W + ((x - 10) >> 1)) as usize];
            want.insert(
                (line, x),
                [wide(p >> 11 & 31), wide(p >> 6 & 31), wide(p >> 1 & 31)],
            );
        }
    }
    let mut got = std::collections::BTreeMap::new();
    for (cycle, which, values) in &console.log {
        if *which != pixel || *cycle <= from || *cycle > to {
            continue;
        }
        let d = cycle - from - 1;
        let key = (
            u32::try_from(d / LINE).expect("a line"),
            u32::try_from(d % LINE / 4).expect("a pixel"),
        );
        got.insert(key, [values[0], values[1], values[2]]);
    }
    assert_eq!(got, want, "the frame scanned out");
}

/// The RDP command list the filter test below draws: a fill of the whole
/// 12 x 5 framebuffer to a ground colour (bit 0 clear, so its coverage
/// reads as nothing), then a flat-shaded anti-aliased triangle over part
/// of it in 1-cycle mode. The triangle has a vertical left edge at x = 1,
/// a bottom edge at y = 4.5 and a sloped hypotenuse from (1, 0.5) to
/// (10.9, 4.5); image read is on and the ground's zero coverage leaves the
/// clamp destination writing each pixel's own coverage, so the interior is
/// full (7) and the hypotenuse carries partial coverage into the ninth
/// bits. The coefficients are built exactly as `tests/n64/rdp_corpus.rs`'s
/// `edges` builds a real triangle's, so the walker draws it the way the
/// corpus already holds the RTL to.
fn edge_triangle_list() -> Vec<u64> {
    const W: u64 = 12;
    const H: u64 = 5;
    const FB: u64 = 0x0010_0000;
    let op = |n: u64| n << 56;
    // X is s11.16, the slope s11.16 a whole scanline; Y is in quarter
    // pixels. The three corners, sorted by Y as the edge builder wants.
    let v = [
        (1i64 << 16, 2i64),           // (1.0, 0.5)
        (1i64 << 16, 18i64),          // (1.0, 4.5)
        ((109i64 << 16) / 10, 18i64), // (10.9, 4.5)
    ];
    let slope = |a: (i64, i64), b: (i64, i64)| {
        if b.1 == a.1 {
            0
        } else {
            ((b.0 - a.0) * 4 / (b.1 - a.1)).clamp(-(1 << 29), (1 << 29) - 1)
        }
    };
    let (dh, dm, dl) = (slope(v[0], v[2]), slope(v[0], v[1]), slope(v[1], v[2]));
    let back = v[0].1 & 3;
    let xh = v[0].0 - dh * back / 4;
    let xm = v[0].0 - dm * back / 4;
    let left = xh + dh * (v[1].1 - (v[0].1 & !3)) / 4 < v[1].0;
    // A field's low bits as the command carries them: masking a possibly
    // negative coefficient to its field width leaves a non-negative value
    // (the high bits of the mask are zero), its two's-complement low bits.
    let q = |y: i64| u64::try_from(y & 0x3FFF).expect("fourteen bits");
    let x = |v: i64, d: i64| {
        u64::try_from(v & 0x0FFF_FFFF).expect("28 bits") << 32
            | u64::try_from(d & 0x3FFF_FFFF).expect("30 bits")
    };
    let ground: u64 = 0x294A; // bit 0 clear: coverage reads as nothing
    let prim: u64 = 0xF840_08FF; // (31, 8, 1) in 5 bits, alpha 255
    vec![
        op(0x3F) | 2 << 51 | (W - 1) << 32 | FB, // SET_COLOR_IMAGE: 16 bits, 12 wide
        op(0x2D) | (W << 2) << 12 | (H << 2),    // SET_SCISSOR: 0,0 to 12,5
        op(0x2F) | 3 << 52,                      // SET_OTHER_MODES: fill
        op(0x37) | ground << 16 | ground,        // SET_FILL_COLOR
        op(0x36) | ((W << 2) - 1) << 44 | ((H << 2) - 1) << 32, // FILL_RECTANGLE: all of it
        // SET_OTHER_MODES: 1-cycle, dither none, image read, anti-alias,
        // coverage destination clamp.
        op(0x2F) | 3 << 38 | 3 << 36 | 1 << 6 | 1 << 3,
        op(0x3C) | 3 << 6 | 3, // SET_COMBINE_MODE: output is PRIM colour
        op(0x3A) | prim,       // SET_PRIM_COLOR
        // The triangle (op 8, no shade/texture/depth), its edges and slopes.
        op(8) | u64::from(left) << 55 | q(v[2].1) << 32 | q(v[1].1) << 16 | q(v[0].1),
        x(v[1].0, dl),
        x(xh, dh),
        x(xm, dm),
        op(0x29), // SYNC_FULL
    ]
}

#[test]
fn the_filter_antialiases_an_rdp_edge_in_the_console() {
    if !example() {
        return;
    }
    // The coverage-dependent half of the VI's filter — anti-alias and
    // divot — driven in the console off the one thing that writes RDRAM's
    // ninth bits there: the RDP. `the_console_filter_reworks_a_framebuffer`
    // above could exercise only the coverage-*independent* stages, because
    // the console has no CPU path to the ninth bits and a fill writes full
    // coverage, never an edge. Here the program hands `n64_rdp` a list
    // (`edge_triangle_list`) that fills the 12 x 5 framebuffer and then
    // draws an anti-aliased triangle whose hypotenuse carries partial
    // coverage (0 < cvg < 7) into the ninth bits; the console is the filter
    // build (`VI_FILTER = 1`) and the program turns anti-alias and divot on
    // in VI_CTRL (AA_MODE 0, divot bit 4) with de-dither, gamma and gamma-
    // dither off and a whole-pixel X_SCALE so the resample is the identity.
    // What scans out is then the three-tap anti-alias and divot median
    // applied to the RDP's picture, and nothing else.
    //
    // How it is held, and what that is worth:
    //
    // * The *coverage and colour* the RDP leaves in RDRAM are read from the
    //   executor's RDP (`tests/n64/rdp.rs`), which is the RTL RDP's own
    //   specification — one reading, shared with the RTL — exactly as
    //   `the_rdp_fills_a_rectangle_and_it_is_scanned_out` does. They are not
    //   hand-derived here: the per-pixel eight-sample coverage of the edge
    //   walker is what `tests/n64/rdp_corpus.rs` holds the RTL to. This test
    //   re-proves, for this triangle, that the console's RTL RDP writes the
    //   same colour *and the same ninth bits* as the executor, pixel for
    //   pixel.
    // * The *VI anti-alias and divot* are a hand model below, computed in
    //   the RTL's integer widths and order. That model is the same reading
    //   of `n64_vi.v` as the RTL and as `tests/ip_n64_vi.rs` (one reader
    //   wrote all three), so it does not independently check the filter
    //   arithmetic — `tests/ip_n64_vi.rs` is where that arithmetic is held
    //   at the block level with a coverage-supplying port.
    //
    // So what this *does* catch, that nothing before it could: that the
    // console's coverage-dependent filter path is wired end to end — that
    // `VI_FILTER` reaches `n64_vi`, that `n64_rdram` carries the ninth bits
    // the RDP wrote back to the VI (`rd_data[17:16]` and the colour's low
    // bit, reassembled as `pcvg`), and that partial coverage — not just the
    // full coverage a fill writes — drives anti-alias and divot on the real
    // picture through the console's memory and arbiter. It does NOT catch an
    // error shared by the executor's RDP and the RTL RDP (the corpus and
    // `tests/n64_rdp_angrylion.rs` are that), nor an error shared by this
    // hand model and `n64_vi.v`, nor that this filter is a console's — there
    // is no public capture of the N64 filter; see `ip/video/n64_vi/rtl/n64_vi.v`.
    const W: u32 = 12;
    const H: u32 = 5;
    const LINE: u64 = 400;
    // TYPE 2 (16 bits, on) | AA_MODE 0 (anti-alias and resample on) | divot
    // (bit 4); de-dither (16), gamma (3) and gamma-dither (2) clear.
    const VI_CTRL: u32 = 2 | 1 << 4;
    let list = edge_triangle_list();
    let mut words = String::new();
    for w in &list {
        words.push_str(&format!(
            "        .word {:#010x}, {:#010x}\n",
            u32::try_from(w >> 32).expect("high word"),
            u32::try_from(w & 0xFFFF_FFFF).expect("low word"),
        ));
    }
    let n_words = u32::try_from(list.len() * 2).expect("a small list");
    let body = format!(
        "
        .equ  VI_BASE, 0xA4400000
        .equ  DP_BASE, 0xA4100000
        .equ  FB,      0x00100000
        .equ  LIST,    0x00101000

main:   move  s0, zero
        la    t0, list
        li    t1, 0xA0000000 + LIST
        li    t2, {n_words}
copy:   lw    t3, 0(t0)
        sw    t3, 0(t1)
        addiu t0, t0, 4
        addiu t1, t1, 4
        addiu t2, t2, -1
        bnez  t2, copy
        nop

        li    t3, MI_BASE
        li    t1, 0x0800                  # set the DP's mask
        sw    t1, 0x0C(t3)
        li    t0, DP_BASE
        li    t1, LIST
        sw    t1, 0x00(t0)                # DP_START
        li    t1, LIST + {end}
        sw    t1, 0x04(t0)                # DP_END: go
drawn:  mfc0  t1, 13
        andi  t1, t1, 0x0400
        beqz  t1, drawn
        nop
        lw    t1, 0x08(t3)                # MI_INTERRUPT: the DP's bit
        li    t2, 0x20
        beq   t1, t2, dp_ok
        nop
        ori   s0, s0, 1
dp_ok:  li    t1, 0x0800                  # MI_MODE: clear the DP interrupt
        sw    t1, 0x00(t3)
        li    t1, 0x0400                  # clear the DP's mask
        sw    t1, 0x0C(t3)

        li    t0, VI_BASE
        li    t1, FB
        sw    t1, 0x04(t0)                # VI_ORIGIN
        li    t1, 12
        sw    t1, 0x08(t0)                # VI_WIDTH
        li    t1, 2
        sw    t1, 0x0C(t0)                # VI_V_INTR
        li    t1, 0x00010004
        sw    t1, 0x14(t0)                # VI_BURST
        li    t1, 19
        sw    t1, 0x18(t0)                # VI_V_TOTAL: ten lines
        li    t1, 399
        sw    t1, 0x1C(t0)                # VI_H_TOTAL: a hundred pixels
        li    t1, 0x000A0016
        sw    t1, 0x24(t0)                # VI_H_VIDEO: pixels 10 to 22
        li    t1, 0x00060010
        sw    t1, 0x28(t0)                # VI_V_VIDEO: half-lines 6 to 16
        li    t1, 0x400
        sw    t1, 0x30(t0)                # VI_X_SCALE: one, so the resample is identity
        li    t1, 0x400
        sw    t1, 0x34(t0)                # VI_Y_SCALE: one
        li    t1, {ctrl}
        sw    t1, 0x00(t0)                # VI_CTRL: filter on, anti-alias + divot

        li    t3, MI_BASE
        li    t1, 0x0080                  # set the VI's mask
        sw    t1, 0x0C(t3)
wait:   mfc0  t1, 13
        andi  t1, t1, 0x0400
        beqz  t1, wait
        nop
        sw    zero, 0x10(t0)              # clear the VI interrupt
        la    a0, msg
        lw    t2, 4(a0)
        addu  t2, t2, s0
        sw    t2, 4(a0)
        li    a1, 8
        jal   print
        nop
done:   b     done
        nop
msg:    .ascii \"DPFILT @\"
list:
{words}",
        end = list.len() * 8,
        ctrl = VI_CTRL,
    );
    let program = program(&body, &[]);
    let mut ids = (0, 0, 0);
    let mut console = boot_with_design(design_filter(), &program, "DPFILT @", 300_000, |c| {
        ids = (
            c.watch("vid_valid", &["vid_r", "vid_g", "vid_b"]),
            c.watch("vid_frame", &[]),
            c.watch("vi_late", &[]),
        );
    });
    let (pixel, frame, late) = ids;
    for _ in 0..3 * 10 * LINE {
        console.clock();
    }
    console.check_sdram();
    assert_eq!(console.traps, 0, "an exception was taken");

    // The same cartridge on the executor, whose RDP is the RTL's
    // specification: the colour and the ninth-bit coverage it leaves in
    // RDRAM are the picture the VI filters.
    let rom = rom_image(ENTRY, &program);
    let mut m = Machine::new(&rom);
    m.boot_direct();
    for _ in 0..300_000 {
        if m.text().len() >= 8 {
            break;
        }
        m.step();
    }
    assert_eq!(m.text(), "DPFILT @", "the executor's own verdict");
    let pixel_of = |word: u32, n: u32| (word >> (16 * (1 - (n & 1)))) & 0xFFFF;
    // Colour word and three-bit coverage ({colour's low bit, the two ninth
    // bits}) of each framebuffer pixel, from the executor.
    let mut fb_word = [0u32; (W * H) as usize];
    let mut fb_cvg = [0u32; (W * H) as usize];
    for n in 0..W * H {
        let a = 0x0010_0000 + 2 * n;
        let word = pixel_of(m.bus.rdram_word(0x0010_0000 + 2 * (n & !1)), n);
        let ninth = u32::from(m.bus.rdp.ninth(a)) << 1 | u32::from(m.bus.rdp.ninth(a + 1));
        fb_word[n as usize] = word;
        fb_cvg[n as usize] = (word & 1) << 2 | ninth;
    }

    // The console's RTL RDP wrote that same picture: every pixel's colour
    // and its two ninth bits (kept a byte a word in the SDRAM's 4 MiB after
    // RDRAM, as `the_rdp_fills_a_rectangle` reads them) agree with the
    // executor's. This is the RTL-versus-executor check, re-proved for this
    // triangle and its partial coverage.
    for n in 0..W * H {
        let a = 0x0010_0000 + 2 * n;
        let held = u32::from(console.rdram_byte(a)) << 8 | u32::from(console.rdram_byte(a + 1));
        assert_eq!(
            held,
            fb_word[n as usize],
            "pixel {},{} colour",
            n % W,
            n / W
        );
        let word = a / 2;
        let theirs = fb_cvg[n as usize] & 3; // the two ninth bits
        let stored = console.sdram.mem.get(&(0x40_0000 + word / 2)).copied();
        let ours = match stored {
            Some(pair) => u32::from(if word & 1 == 0 { pair >> 8 } else { pair }) & 3,
            None => 0,
        };
        assert_eq!(ours, theirs, "pixel {},{} ninth bits", n % W, n / W);
    }

    // Hand-pinned shape of the coverage the triangle left (read from the
    // executor, so this guards against the list drifting, not against a
    // shared RDP error): the interior is full, the hypotenuse is partial,
    // and the far corner is untouched ground.
    let cvg_at = |x: u32, y: u32| fb_cvg[(y * W + x) as usize];
    assert_eq!(cvg_at(2, 2), 7, "an interior pixel is full coverage");
    assert_eq!(cvg_at(3, 1), 3, "an edge pixel's partial coverage");
    assert_eq!(cvg_at(6, 2), 1, "an edge pixel's partial coverage");
    assert_eq!(cvg_at(8, 3), 3, "an edge pixel's partial coverage");
    assert_eq!(cvg_at(0, 0), 0, "a ground pixel has no coverage");
    let partial = (0..W * H)
        .filter(|&n| (1..7).contains(&fb_cvg[n as usize]))
        .count();
    assert!(partial >= 5, "only {partial} partial-coverage pixels");

    // The VI's anti-alias and divot as a hand model, in the RTL's widths
    // and order (`filt_s1_ch`, `filt_s2_ch`, `med8` of `n64_vi.v`): over the
    // twelve fetched columns of each row, with de-dither off and the
    // resample the identity, stage one blends an edge pixel (0 < cvg < 7)
    // toward the mean of its two raw neighbours by weight (cvg + 1)/8, and
    // stage two replaces an edge pixel (cvg < 7) with the per-channel median
    // of the stage-one centre and its two *raw* neighbours. The fetched
    // run's edges take the pixel itself for the missing neighbour.
    let wide5 = |c: u32| {
        let c = c & 31;
        c << 3 | c >> 2
    };
    let raw = |n: usize| {
        let w = fb_word[n];
        [wide5(w >> 11), wide5(w >> 6), wide5(w >> 1)]
    };
    let s1 = |l: u32, m: u32, r: u32, cvg: u32| {
        // de-dither off, so the centre passes through to the anti-alias.
        if cvg != 7 && cvg != 0 {
            let bg = (l + r + 1) >> 1;
            (m * (cvg + 1) + bg * (7 - cvg)) >> 3
        } else {
            m
        }
    };
    let med = |a: u32, b: u32, c: u32| a + b + c - a.min(b).min(c) - a.max(b).max(c);
    // The filtered colour of a row's column, given de-dither off, anti-alias
    // and divot on, for a coverage that may be forced (the baseline below).
    let filtered = |row: u32, col: u32, forced: Option<u32>| -> [u64; 3] {
        let n = |c: u32| (row * W + c) as usize;
        let lcol = col.saturating_sub(1);
        let rcol = if col == W - 1 { col } else { col + 1 };
        let cvg = forced.unwrap_or(fb_cvg[n(col)]);
        let (lraw, craw, rraw) = (raw(n(lcol)), raw(n(col)), raw(n(rcol)));
        let mut out = [0u64; 3];
        for ch in 0..3 {
            let x1 = s1(lraw[ch], craw[ch], rraw[ch], cvg);
            out[ch] = u64::from(if cvg != 7 {
                med(lraw[ch], x1, rraw[ch])
            } else {
                x1
            });
        }
        out
    };
    let mut want = std::collections::BTreeMap::new();
    for row in 0..H {
        let line = 3 + row; // half-lines 6 to 14 are lines 3 to 7 of the field
        for x in 10..22u32 {
            want.insert((line, x), filtered(row, x - 10, None));
        }
    }

    let starts: Vec<u64> = console
        .log
        .iter()
        .filter(|e| e.1 == frame)
        .map(|e| e.0)
        .collect();
    let n = starts.len();
    assert!(n >= 3, "{n} fields began");
    let (from, to) = (starts[n - 2], starts[n - 1]);
    assert_eq!(to - from, 10 * LINE, "a field is ten lines");
    assert!(
        console.log.iter().all(|e| e.1 != late || e.0 < from),
        "a row came late"
    );
    let mut got = std::collections::BTreeMap::new();
    for (cycle, which, values) in &console.log {
        if *which != pixel || *cycle <= from || *cycle > to {
            continue;
        }
        // The resample and gamma stages lag the pixel by two, as in
        // `the_console_filter_reworks_a_framebuffer`; the frame pulse does
        // not.
        let d = cycle - from - 3;
        assert_eq!(d % LINE % 4, 0, "a pixel off the pixel clock");
        let key = (
            u32::try_from(d / LINE).expect("a line"),
            u32::try_from(d % LINE / 4).expect("a pixel"),
        );
        got.insert(key, [values[0], values[1], values[2]]);
    }
    assert_eq!(got.len(), want.len(), "60 pixels a field");
    assert_eq!(
        got, want,
        "the anti-aliased, divot-filtered frame scanned out"
    );

    // And the coverage genuinely drove it: with every pixel's coverage
    // forced to full, anti-alias and divot both fold to the identity, so the
    // picture would be the raw RDP framebuffer. It is not what came out —
    // the partial coverage on the edge changed the picture.
    let mut baseline = std::collections::BTreeMap::new();
    for row in 0..H {
        let line = 3 + row;
        for x in 10..22u32 {
            baseline.insert((line, x), filtered(row, x - 10, Some(7)));
        }
    }
    assert_ne!(
        got, baseline,
        "the coverage filter left the picture as the raw framebuffer"
    );
}

#[test]
fn a_program_reads_a_controller_and_finds_the_rsp_halted() {
    if !example() {
        return;
    }
    // A joybus frame asking channel 0 for its state, copied into PIF
    // RAM by SI DMA and executed on the copy back; the answer compared
    // with what the test put on the pad wires. Then the stub in the
    // RSP's and the RDP's place, and the PIF's ROM lockout.
    const BUTTONS: u64 = 0x8418; // A, D-pad down, R, C-up
    const X: u64 = 0x23;
    const Y: u64 = 0xD5;
    let exp0 = 0x0104_0100 | (BUTTONS >> 8);
    let exp1 = (BUTTONS & 0xFF) << 24 | X << 16 | Y << 8 | 0xFE;
    let body = "
        .equ  SI_BASE, 0xA4800000
        .equ  BUF,     0xA0002000

main:   move  s0, zero
        li    t0, BUF
        li    t1, 0x010401FF              # TX 1, RX 4, command 1, a byte to fill
        sw    t1, 0(t0)
        li    t1, 0xFFFFFFFE              # three more, and the end
        sw    t1, 4(t0)
        addiu t2, t0, 8
        li    t3, 13
clear:  sw    zero, 0(t2)
        addiu t2, t2, 4
        addiu t3, t3, -1
        bnez  t3, clear
        nop
        li    t1, 1                       # the command byte: a frame
        sw    t1, 60(t0)

        li    t4, SI_BASE
        li    t1, 0x2000
        sw    t1, 0x00(t4)                # SI_DRAM_ADDR
        sw    zero, 0x10(t4)              # SI_PIF_AD_WR64B
w1:     lw    t1, 0x18(t4)
        andi  t1, t1, 1
        bnez  t1, w1
        nop
        li    t1, 0x2100
        sw    t1, 0x00(t4)
        sw    zero, 0x04(t4)              # SI_PIF_AD_RD64B
w2:     lw    t1, 0x18(t4)
        andi  t1, t1, 1
        bnez  t1, w2
        nop
        lw    t1, 0x18(t4)                # the interrupt, and nothing else
        li    t2, 0x1000
        beq   t1, t2, st_ok
        nop
        ori   s0, s0, 1
st_ok:  sw    zero, 0x18(t4)
        li    t0, 0xA0002100
        lw    t1, 0(t0)
        li    t2, EXP0
        beq   t1, t2, b0_ok
        nop
        ori   s0, s0, 2
b0_ok:  lw    t1, 4(t0)
        li    t2, EXP1
        beq   t1, t2, b1_ok
        nop
        ori   s0, s0, 4
b1_ok:

# SP_STATUS reads halted. The RDP's status is CBUF_READY and nothing
# else, the one bit `n64_rdp` holds high (it read zero while a stub
# stood there); and the span registers, where a stub still stands,
# read zero and do not hang.
        li    t0, 0xA4040010
        lw    t1, 0(t0)
        li    t2, 1
        beq   t1, t2, sp_ok
        nop
        ori   s0, s0, 8
sp_ok:  sw    zero, 0(t0)
        li    t0, 0xA410000C
        lw    t1, 0(t0)
        li    t2, 0x80
        beq   t1, t2, dp_ok
        nop
        ori   s0, s0, 8
dp_ok:  li    t0, 0xA4200000
        lw    t1, 0(t0)
        beqz  t1, ps_ok
        nop
        ori   s0, s0, 8
ps_ok:

# The boot ROM is there until the PIF is told to lock it.
        li    t5, 0xBFC00000
        lw    t1, 0(t5)
        bnez  t1, rom_ok
        nop
        ori   s0, s0, 16
rom_ok: li    t1, 0x10
        sw    t1, 0x7FC(t5)
        lw    t1, 0x7FC(t5)               # the command byte is cleared
        beqz  t1, cmd_ok
        nop
        ori   s0, s0, 16
cmd_ok: lw    t1, 0(t5)
        beqz  t1, lck_ok
        nop
        ori   s0, s0, 16
lck_ok: la    a0, msg
        lw    t2, 4(a0)
        addu  t2, t2, s0
        sw    t2, 4(a0)
        li    a1, 8
        jal   print
        nop
done:   b     done
        nop
msg:    .ascii \"PAD    @\"
";
    let program = program(body, &[("EXP0", exp0), ("EXP1", exp1)]);
    let console = boot_with(&program, "PAD    @", 200_000, |c| {
        c.input("pad_present", 1);
        c.input("pad_buttons", BUTTONS);
        c.input("pad_x", X);
        c.input("pad_y", Y);
    });
    console.check_sdram();
    assert_eq!(console.traps, 0, "an exception was taken");
    // The frame as it came back, read out of RDRAM here too.
    let back: Vec<u8> = (0..8).map(|i| console.rdram_byte(0x2100 + i)).collect();
    assert_eq!(back, [0x01, 0x04, 0x01, 0x84, 0x18, 0x23, 0xD5, 0xFE]);
    assert_eq!(console.rdram_byte(0x2100 + 63), 0, "the command byte");
}

// ---------------------------------------------------------------------------
// The optional joybus/PIF devices, wired into the console
//
// `n64_si` holds a second controller (`PAD2`), the cartridge channel's
// EEPROM (`EEPROM`) and real-time clock (`RTC`), and a Controller Pak
// (`CPAK`) behind parameters that default off; `n64_core` now carries
// those parameters out so a console can build them, and the `pad2_*`
// inputs are real ports instead of tie-offs. Each is proved here through
// the console's own SI DMA path — a PIF command block copied in by SI DMA
// (RDRAM -> PIF, which announces the frame), executed on the copy back
// (PIF -> RDRAM) — the same path `tests/ip_n64_si.rs` exercises
// standalone, now driven by a VR4300 program on the whole console.
//
// The `tests/n64` executor models the PIF "with nothing plugged in
// anywhere" (its `pif_joybus`): it has no controller, EEPROM, RTC or pak,
// so there is nothing to lockstep against. Each answer below is therefore
// compared with a value computed by hand (the documented identities) or
// by a software model of the device (the CRCs and the data round-trips),
// exactly as the standalone SI tests do.
// ---------------------------------------------------------------------------

/// A 64-byte PIF-RAM frame: `bytes` from offset 0, 0xFF to offset 62, and
/// the command byte 0x01 at offset 63 that announces a joybus frame.
fn si_frame(bytes: &[u8]) -> [u8; 64] {
    let mut ram = [0xFFu8; 64];
    ram[..bytes.len()].copy_from_slice(bytes);
    ram[63] = 0x01;
    ram
}

/// A frame that skips channels `0..ch` (one 0x00 skips one channel) and
/// runs `handshake` on channel `ch`, ending with 0xFE.
fn channel_frame(ch: usize, handshake: &[u8]) -> [u8; 64] {
    let mut v = vec![0x00u8; ch];
    v.extend_from_slice(handshake);
    v.push(0xFE);
    si_frame(&v)
}

/// Runs a sequence of 64-byte PIF frames through the console's SI DMA
/// path in one boot, and returns the 64 bytes each produced. The program
/// copies each frame into the SI DMA source buffer, DMAs it into PIF RAM
/// (RDRAM -> PIF, which announces it), then DMAs PIF RAM back out to that
/// frame's own output area (PIF -> RDRAM, which executes it). Running the
/// frames in one boot keeps the device's state (an EEPROM's blocks, a
/// pak's sectors) across them, so a write can be read back.
fn si_dma_frames<'d>(
    design: &'d Design,
    frames: &[[u8; 64]],
    prepare: impl FnOnce(&mut Console<'d>),
) -> Vec<[u8; 64]> {
    assert!(!frames.is_empty());
    let n = u32::try_from(frames.len()).expect("a few frames");
    // Each frame's sixteen big-endian words, laid out in the program.
    let words: String = frames
        .iter()
        .flat_map(|f| f.chunks(4))
        .map(|c| {
            format!(
                "        .word {:#010x}\n",
                u32::from_be_bytes([c[0], c[1], c[2], c[3]])
            )
        })
        .collect();
    // SRC is the DMA source buffer (phys 0x2000); each frame's result
    // lands at OUT + i*0x40 (phys 0x3000 up), clear of the program.
    let body = format!(
        "
        .equ  SI_BASE, 0xA4800000
        .equ  SRCK,    0xA0002000
        .equ  SRC,     0x2000
        .equ  OUT,     0x3000

main:   li    s1, 0                       # frame index
        la    s2, frames
        li    s3, N
loop:   li    t0, SRCK                    # copy 64 bytes into the buffer
        li    t2, 16
cpy:    lw    t3, 0(s2)
        sw    t3, 0(t0)
        addiu s2, s2, 4
        addiu t0, t0, 4
        addiu t2, t2, -1
        bnez  t2, cpy
        nop
        li    t4, SI_BASE
        li    t1, SRC
        sw    t1, 0x00(t4)                # SI_DRAM_ADDR
        sw    zero, 0x10(t4)              # SI_PIF_AD_WR64B: RDRAM -> PIF
w1:     lw    t1, 0x18(t4)
        andi  t1, t1, 1
        bnez  t1, w1
        nop
        sll   t2, s1, 6                   # OUT + index*64
        li    t1, OUT
        addu  t1, t1, t2
        sw    t1, 0x00(t4)                # SI_DRAM_ADDR
        sw    zero, 0x04(t4)              # SI_PIF_AD_RD64B: PIF -> RDRAM
w2:     lw    t1, 0x18(t4)
        andi  t1, t1, 1
        bnez  t1, w2
        nop
        sw    zero, 0x18(t4)              # acknowledge the interrupt
        addiu s1, s1, 1
        bne   s1, s3, loop
        nop
        la    a0, msg
        li    a1, 8
        jal   print
        nop
done:   b     done
        nop
msg:    .ascii \"SIDMA  @\"
frames:
{words}"
    );
    let program = program(&body, &[("N", u64::from(n))]);
    let limit = 200_000 + 40_000 * u64::from(n);
    let console = boot_with_design(design, &program, "SIDMA  @", limit, prepare);
    console.check_sdram();
    assert_eq!(console.traps, 0, "an exception was taken");
    (0..frames.len())
        .map(|i| {
            let base = 0x3000 + u32::try_from(i).expect("a few") * 0x40;
            core::array::from_fn(|j| console.rdram_byte(base + u32::try_from(j).expect("0..64")))
        })
        .collect()
}

#[test]
fn a_second_controller_answers_through_console_si_dma() {
    if !example() {
        return;
    }
    // `PAD2 = 1` puts a standard controller on channel 1, reading the
    // console's `pad2_*` ports. Two frames in one boot: its identity, and
    // its state. The first controller is plugged in too, to show the two
    // are independent.
    const INFO: usize = 0;
    const STATE: usize = 1;
    let frames = [
        channel_frame(1, &[0x01, 0x03, 0x00, 0xFF, 0xFF, 0xFF]),
        channel_frame(1, &[0x01, 0x04, 0x01, 0, 0, 0, 0]),
    ];
    let out = si_dma_frames(design_pad2(), &frames, |c| {
        c.input("pad_present", 1);
        c.input("pad_buttons", 0x4002); // the first pad: B and C-left
        c.input("pad2_present", 1);
        c.input("pad2_buttons", 0x8001); // A and C-right
        c.input("pad2_x", 0x20);
        c.input("pad2_y", 0xE0);
    });
    // Channel 0 skipped by a single 0x00, so channel 1's handshake is at
    // offset 1: TX at 1, RX at 2, cmd at 3, reply at 4.. A standard
    // controller's identity is the documented 0x05 0x00 0x02.
    assert_eq!(
        &out[INFO][4..7],
        &[0x05, 0x00, 0x02],
        "the second controller's identity"
    );
    // Its state: A and C-right -> 0x80 0x01, then the stick's two bytes,
    // from the `pad2_*` ports.
    assert_eq!(
        &out[STATE][4..8],
        &[0x80, 0x01, 0x20, 0xE0],
        "the second controller's state"
    );
}

/// Exercises one EEPROM size wired into the console: the identity word, a
/// block written and read back, and several blocks held independently —
/// against a software model, through the console's SI DMA path.
fn eeprom_console_case(design: &Design, type_byte: u8, last: u8) {
    // A read handshake on channel 4: command 0x04, TX 2 (cmd + block), RX
    // 8 (the eight data bytes). A write: command 0x05, TX 10 (cmd + block
    // + eight data), RX 1 (a status byte).
    let read_frame = |block: u8| {
        let mut hs = vec![0x02, 0x08, 0x04, block];
        hs.extend_from_slice(&[0xFF; 8]);
        channel_frame(4, &hs)
    };
    let write_frame = |block: u8, data: &[u8; 8]| {
        let mut hs = vec![0x0A, 0x01, 0x05, block];
        hs.extend_from_slice(data);
        hs.push(0xFF);
        channel_frame(4, &hs)
    };
    // The blocks probed: the first two, the middle and the highest the
    // part has, each with a pattern that is a function of the block so a
    // crossed address shows. All written first, then all read back.
    let probe: [u8; 4] = [0, 1, last / 2, last];
    let datum = |b: u8| -> [u8; 8] {
        core::array::from_fn(|i| {
            let i = u8::try_from(i).expect("0..8");
            b.wrapping_mul(8).wrapping_add(i).wrapping_add(1)
        })
    };

    let status = channel_frame(4, &[0x01, 0x03, 0x00, 0xFF, 0xFF, 0xFF]);
    let mut frames = vec![status];
    frames.push(read_frame(0)); // an unwritten block: reads zero
    for &b in &probe {
        frames.push(write_frame(b, &datum(b)));
    }
    for &b in &probe {
        frames.push(read_frame(b));
    }
    let out = si_dma_frames(design, &frames, |_| {});

    // Channels 0..3 skipped; channel 4's handshake at offset 4: TX 4, RX
    // 5, cmd 6, reply 7.. The identity is 0x00, the type (0x80 for 4 Kbit,
    // 0xC0 for 16 Kbit), 0x00 — a fixed, documented value.
    assert_eq!(
        &out[0][7..10],
        &[0x00, type_byte, 0x00],
        "the EEPROM's identity"
    );
    // The unwritten block reads zero (the simulator zero-inits its RAM).
    assert_eq!(&out[1][8..16], &[0; 8], "an unwritten block reads zero");
    // Every write answered with a status byte of 0x00 and no error bit on
    // its RX byte (offset 5, the RX field 0x01).
    for (k, &b) in probe.iter().enumerate() {
        assert_eq!(out[2 + k][16], 0x00, "write status, block {b}");
        assert_eq!(out[2 + k][5], 0x01, "no error on the write, block {b}");
    }
    // Every block reads back what was written, no read crossed an address,
    // and a read's RX byte carries no error bits (0x08, eight bytes).
    let read0 = 2 + probe.len();
    for (k, &b) in probe.iter().enumerate() {
        assert_eq!(&out[read0 + k][8..16], &datum(b), "block {b} reads back");
        assert_eq!(out[read0 + k][5], 0x08, "no error on the read, block {b}");
    }
}

#[test]
fn an_eeprom_holds_its_blocks_through_console_si_dma() {
    if !example() {
        return;
    }
    // 4 Kbit = 64 eight-byte blocks (0..63), type byte 0x80.
    eeprom_console_case(design_eeprom4(), 0x80, 63);
    // 16 Kbit = 256 blocks (0..255), type byte 0xC0.
    eeprom_console_case(design_eeprom16(), 0xC0, 255);
}

#[test]
fn an_rtc_holds_what_is_written_through_console_si_dma() {
    if !example() {
        return;
    }
    // `RTC = 1` puts a joybus real-time clock on channel 4. The clock does
    // not advance here (no time source in a sans-I/O block), so a block
    // reads back what was last written to it — which is what this checks.
    let read_frame = |block: u8| {
        let mut hs = vec![0x02, 0x09, 0x07, block]; // TX 2, RX 9 (eight + status)
        hs.extend_from_slice(&[0xFF; 9]);
        channel_frame(4, &hs)
    };
    let write_frame = |block: u8, data: &[u8; 8]| {
        let mut hs = vec![0x0A, 0x01, 0x08, block]; // TX 10, RX 1
        hs.extend_from_slice(data);
        hs.push(0xFF);
        channel_frame(4, &hs)
    };
    let datum = |b: u8| -> [u8; 8] {
        core::array::from_fn(|i| {
            let i = u8::try_from(i).expect("0..8");
            b.wrapping_mul(0x10).wrapping_add(i).wrapping_add(1)
        })
    };

    let status = channel_frame(4, &[0x01, 0x03, 0x06, 0xFF, 0xFF, 0xFF]);
    let mut frames = vec![status];
    for b in 0u8..3 {
        frames.push(write_frame(b, &datum(b)));
    }
    for b in 0u8..3 {
        frames.push(read_frame(b));
    }
    let out = si_dma_frames(design_rtc(), &frames, |_| {});

    // Status (command 0x06): 0x00 0x10 0x00 at the reply, offset 7..10.
    assert_eq!(&out[0][7..10], &[0x00, 0x10, 0x00], "the RTC's status");
    for b in 0u8..3 {
        assert_eq!(out[1 + usize::from(b)][16], 0x00, "RTC write status, {b}");
    }
    for b in 0u8..3 {
        let r = 4 + usize::from(b);
        assert_eq!(&out[r][8..16], &datum(b), "RTC block {b} reads back");
        assert_eq!(out[r][16], 0x00, "RTC read status byte, block {b}");
    }
}

/// The 8-bit Controller Pak data CRC (polynomial x^8+x^7+x^2+1 = 0x85),
/// MSB first over the 32 data bytes and eight zero bits of flush — the
/// published `__calc_data_crc`. The same oracle `tests/ip_n64_si.rs` uses.
fn pak_data_crc(data: &[u8; 32]) -> u8 {
    let mut ret = 0u8;
    for &byte in data.iter().chain(std::iter::once(&0u8)) {
        for j in (0..8).rev() {
            let tmp = if ret & 0x80 != 0 { 0x85 } else { 0 };
            ret <<= 1;
            if byte & (1 << j) != 0 {
                ret |= 1;
            }
            ret ^= tmp;
        }
    }
    ret
}

/// The 5-bit Controller Pak address CRC (polynomial x^5+x^4+x^2+1), from
/// libdragon's xor-table; the console puts it in the low five bits of the
/// 16-bit address word. The pak reads the top eleven bits and ignores it.
fn pak_addr_crc(address: u16) -> u8 {
    const T: [u16; 16] = [
        0, 0, 0, 0, 0, 0x15, 0x1F, 0x0B, 0x16, 0x19, 0x07, 0x0E, 0x1C, 0x0D, 0x1A, 0x01,
    ];
    let mut crc = 0u16;
    for i in (5..=15).rev() {
        if address & (1 << i) != 0 {
            crc ^= T[i];
        }
    }
    (crc & 0x1F) as u8
}

/// The 16-bit address word the console transmits for a 32-byte sector.
fn pak_addr_word(sector: u16) -> u16 {
    let base = sector << 5;
    base | u16::from(pak_addr_crc(base))
}

#[test]
fn a_controller_pak_reads_and_writes_through_console_si_dma() {
    if !example() {
        return;
    }
    // `CPAK = 1` puts a 32 KiB Controller Pak in controller 0's slot: the
    // controller's identity then reports an accessory present (third byte
    // 0x01, not 0x02), and it answers 0x02 (read 32 bytes + a data CRC)
    // and 0x03 (write 32 bytes, answering the data CRC) on channel 0.
    // A read handshake: command 0x02, TX 3 (cmd + two address bytes), RX
    // 33 (32 data + CRC). A write: command 0x03, TX 35, RX 1 (the CRC).
    let read_frame = |word: u16| {
        let mut hs = vec![0x03, 0x21, 0x02, (word >> 8) as u8, (word & 0xFF) as u8];
        hs.extend_from_slice(&[0xFF; 33]);
        channel_frame(0, &hs)
    };
    let write_frame = |word: u16, data: &[u8; 32]| {
        let mut hs = vec![0x23, 0x01, 0x03, (word >> 8) as u8, (word & 0xFF) as u8];
        hs.extend_from_slice(data);
        hs.push(0xFF);
        channel_frame(0, &hs)
    };
    let sectors: [u16; 3] = [0, 7, 1023]; // first, a middle one, the top of 32 KiB
    let datum = |s: u16| -> [u8; 32] {
        core::array::from_fn(|i| {
            let i = u8::try_from(i).expect("0..32");
            s.to_le_bytes()[0]
                .wrapping_mul(32)
                .wrapping_add(i)
                .wrapping_add(1)
        })
    };

    let info = channel_frame(0, &[0x01, 0x03, 0x00, 0xFF, 0xFF, 0xFF]);
    let mut frames = vec![info];
    for &s in &sectors {
        frames.push(write_frame(pak_addr_word(s), &datum(s)));
    }
    for &s in &sectors {
        frames.push(read_frame(pak_addr_word(s)));
    }
    let out = si_dma_frames(design_cpak(), &frames, |c| {
        c.input("pad_present", 1);
        c.input("pad_buttons", 0x8001); // A and C-right, so the pad is live too
    });

    // Channel 0's handshake is at offset 0: TX 0, RX 1, cmd 2, reply 3..
    // The identity of a controller with an accessory present is 0x05 0x00
    // 0x01 — the third byte 0x01, not the empty slot's 0x02.
    assert_eq!(
        &out[0][3..6],
        &[0x05, 0x00, 0x01],
        "the controller reports an accessory present"
    );
    // Each write answers the data CRC at offset 37, with no error bit on
    // its RX byte (offset 1, the RX field 0x01).
    for (k, &s) in sectors.iter().enumerate() {
        assert_eq!(
            out[1 + k][37],
            pak_data_crc(&datum(s)),
            "write data CRC, sector {s}"
        );
        assert_eq!(out[1 + k][1], 0x01, "no error on the write, sector {s}");
    }
    // Each sector reads back its 32 bytes (offset 5..37), the trailing
    // data CRC matches, and the read's RX byte carries no error (0x21).
    let read0 = 1 + sectors.len();
    for (k, &s) in sectors.iter().enumerate() {
        let got: [u8; 32] = out[read0 + k][5..37].try_into().expect("32 bytes");
        assert_eq!(got, datum(s), "sector {s} reads back");
        assert_eq!(
            out[read0 + k][37],
            pak_data_crc(&datum(s)),
            "read data CRC, sector {s}"
        );
        assert_eq!(out[read0 + k][1], 0x21, "no error on the read, sector {s}");
    }
}

#[test]
fn a_program_plays_a_buffer_and_the_samples_come_out() {
    if !example() {
        return;
    }
    // Eight stereo samples that are part of the program, played from
    // where the boot stub put them, a sample every 200 video clocks.
    let samples: [(u16, u16); 8] = [
        (0x0000, 0x7FFF),
        (0x2000, 0x6000),
        (0x4000, 0x4000),
        (0x6000, 0x2000),
        (0x7FFF, 0x0000),
        (0x8000, 0xFFFF),
        (0xC000, 0x1234),
        (0xFFFE, 0x8001),
    ];
    let words: String = samples
        .iter()
        .map(|(l, r)| {
            format!(
                "        .word {:#010x}\n",
                u32::from(*l) << 16 | u32::from(*r)
            )
        })
        .collect();
    let build = |pad: &str| {
        let body = format!(
            "
        .equ  AI_BASE, 0xA4500000

main:   move  s0, zero
        li    t4, AI_BASE
        li    t1, 199
        sw    t1, 0x10(t4)                # AI_DACRATE
        li    t1, 1
        sw    t1, 0x08(t4)                # AI_CONTROL
        la    t1, tone
        li    t2, 0x00FFFFFF
        and   t1, t1, t2
        sw    t1, 0x00(t4)                # AI_DRAM_ADDR
        li    t1, 32
        sw    t1, 0x04(t4)                # AI_LENGTH
        li    t3, MI_BASE
        li    t1, 0x0020                  # set the AI's mask
        sw    t1, 0x0C(t3)
        mfc0  t1, 13                      # the buffer started: Int0 already
        andi  t1, t1, 0x0400
        bnez  t1, irq_ok
        nop
        ori   s0, s0, 1
irq_ok: sw    zero, 0x0C(t4)              # AI_STATUS: acknowledged
        lw    t1, 0x08(t3)
        beqz  t1, wait
        nop
        ori   s0, s0, 2
wait:   lw    t1, 0x0C(t4)
        srl   t1, t1, 30
        andi  t1, t1, 1
        bnez  t1, wait
        nop
        lw    t1, 0x04(t4)                # nothing left
        beqz  t1, len_ok
        nop
        ori   s0, s0, 4
len_ok: la    a0, msg
        lw    t2, 4(a0)
        addu  t2, t2, s0
        sw    t2, 4(a0)
        li    a1, 8
        jal   print
        nop
done:   b     done
        nop
msg:    .ascii \"AI     @\"
{pad}tone:
{words}"
        );
        program(&body, &[])
    };
    // The AI wants its buffer on a multiple of eight bytes.
    let mut program = build("");
    if program.symbol("tone") % 8 != 0 {
        program = build("        .word 0\n");
    }
    assert_eq!(program.symbol("tone") % 8, 0);
    let mut id = 0;
    let mut console = boot_with(&program, "AI     @", 200_000, |c| {
        id = c.watch("aud_valid", &["aud_l", "aud_r"]);
    });
    for _ in 0..600 {
        console.clock();
    }
    console.check_sdram();
    assert_eq!(console.traps, 0, "an exception was taken");
    let got: Vec<(u64, u64, u64)> = console
        .log
        .iter()
        .filter(|e| e.1 == id)
        .map(|e| (e.0, e.2[0], e.2[1]))
        .collect();
    let values: Vec<(u16, u16)> = got
        .iter()
        .map(|g| {
            (
                u16::try_from(g.1).expect("sixteen bits"),
                u16::try_from(g.2).expect("sixteen bits"),
            )
        })
        .collect();
    assert_eq!(values, samples, "eight samples, and no ninth");
    // One every 200 clocks, give or take what the processor's own
    // traffic on RDRAM holds a read up by.
    for pair in got.windows(2) {
        let gap = pair[1].0 - pair[0].0;
        assert!(
            (120..=280).contains(&gap),
            "{gap} clocks between two samples"
        );
    }
    let span = got[7].0 - got[0].0;
    assert!(
        (1320..=1480).contains(&span),
        "{span} clocks for seven periods"
    );
}

// ---------------------------------------------------------------------------
// The PIF's reset button and boot watchdog, wired into the processor
// ---------------------------------------------------------------------------
//
// `n64_si` drives the VR4300's pre-NMI (Cause.IP4, Int2 — the save-your-data
// window) and NMI (the reset line) from the reset button and the boot
// watchdog, behind its `RESET`/`WATCHDOG` parameters. `n64_core` carries
// those out as `SI_RESET`/`SI_WATCHDOG`/`WD_CYCLES`, a `reset_btn` input, and
// the two lines into the processor; with both off the processor's `.nmi` is
// exactly `1'b0` and its Int2 zero, so the console is byte-for-byte the one
// without them (every test above builds the defaults and is unchanged). These
// hold the wiring directly, which the executor cannot: it models no reset
// button or watchdog (`tests/n64/machine.rs`'s `irq` is Cause.IP2 alone), so
// this is RTL-only and not a lockstep.

/// The reset exception vector the VR4300 fetches from on an NMI
/// (`vr4300`'s `RESET_PC`): kseg1, so no TLB.
const RESET_PC: u64 = 0xFFFF_FFFF_BFC0_0000;

/// A 32-bit address as the processor's sign-extended 64-bit one.
fn sext(addr: u32) -> u64 {
    u64::from(addr)
        | if addr >> 31 == 1 {
            0xFFFF_FFFF_0000_0000
        } else {
            0
        }
}

/// Arms the PIF's reset button (writes 0x08 to the command byte, which also
/// terminates boot), installs an Int2 interrupt handler at the general
/// exception vector that records a marker in RDRAM and spins, enables
/// interrupts for IP4 only, and spins. The marker shows the pre-NMI window
/// reached the processor as Int2; the handler not returning leaves the window
/// held so the release's NMI is what moves the processor on.
fn arm_and_wait() -> Image {
    let body = "
main:   la    t0, handler                  # install the Int2 handler at 0x180
        li    t1, 0xA0000180
        li    t2, 8
hcpy:   lw    t3, 0(t0)
        sw    t3, 0(t1)
        addiu t0, t0, 4
        addiu t1, t1, 4
        addiu t2, t2, -1
        bnez  t2, hcpy
        nop

        li    t0, 0xBFC007FC               # arm the reset button: 0x08 into
        li    t1, 0x08                      #   the PIF command byte
        sw    t1, 0(t0)
        li    t0, 0xA4800000               # clear the SI interrupt it raised
        sw    zero, 0x18(t0)

        mfc0  t0, 12                        # enable interrupts: IE and IM4
        li    t1, 0x1001                    #   (bit 0, and Cause.IP4's bit 12)
        or    t0, t0, t1
        mtc0  t0, 12
spin:   b     spin
        nop

handler:
        li    k0, 0xA0300000               # a marker, then spin (no eret), so
        li    k1, 0xACED                    #   the pre-NMI window stays held
        sw    k1, 0(k0)
hhold:  b     hhold
        nop
";
    program(body, &[])
}

#[test]
fn the_reset_button_warns_then_resets_the_processor() {
    if !example() {
        return;
    }
    // A console that builds the reset button (and not the watchdog).
    let design = feature_console(&[("SI_RESET", "1")]);
    let program = arm_and_wait();
    let rom = rom_image(ENTRY, &program);
    let stub = boot_stub(u32::try_from(program.words.len() * 4).expect("small"));
    let mut console = Console::new(&design, sdram(), &stub, &rom, Setup::default());

    // Run until the program has armed the button, enabled interrupts and
    // reached its spin loop.
    let spin = sext(program.symbol("spin"));
    console.run_until(80_000, "the program's spin loop", |c| {
        c.last.is_some_and(|s| s.pc == spin)
    });
    for _ in 0..50 {
        console.clock();
    }

    let pre = console.core_net("si_pre_nmi");
    let nmi = console.core_net("si_nmi");
    let irq = console.core_net("cpu_irq_in");
    // Idle: both lines low, nothing on the interrupt pins but what the RCP
    // drives, and nothing trapped yet.
    assert_eq!(console.get(pre), 0, "pre-NMI is set before the press");
    assert_eq!(console.get(nmi), 0, "NMI is set before the press");
    assert_eq!(console.traps, 0, "a trap before the press");

    // The press: `pre_nmi` opens and holds, it sits on Cause.IP4, and the
    // Int2 handler runs — the save-your-data window reached the processor.
    console.input("reset_btn", 1);
    let mut saw_pre = false;
    for _ in 0..600 {
        console.clock();
        if console.get(pre) == 1 {
            saw_pre = true;
        }
        if console.rdram_word(0x30_0000) == 0xACED {
            break;
        }
    }
    assert!(saw_pre, "the press did not open the pre-NMI window");
    assert_eq!(console.get(pre), 1, "the pre-NMI window did not stay held");
    assert_eq!(console.get(nmi), 0, "the NMI fired before the release");
    assert_eq!(
        (console.get(irq) >> 2) & 1,
        1,
        "the pre-NMI is not on the processor's Int2 (Cause.IP4)"
    );
    assert_eq!(
        console.rdram_word(0x30_0000),
        0xACED,
        "the Int2 handler did not run"
    );
    assert!(console.traps >= 1, "the Int2 interrupt was not taken");

    // The release: `nmi` pulses, `pre_nmi` falls, and the processor takes the
    // NMI — it fetches from the reset vector in the boot ROM.
    console.input("reset_btn", 0);
    let traps_before = console.traps;
    let mut saw_nmi = false;
    let mut took_reset = false;
    for _ in 0..400 {
        console.clock();
        if console.get(nmi) == 1 {
            saw_nmi = true;
        }
        if console.last.is_some_and(|s| s.pc == RESET_PC) {
            took_reset = true;
            break;
        }
    }
    assert!(saw_nmi, "the release did not pulse the NMI");
    assert_eq!(console.get(pre), 0, "the pre-NMI window did not fall");
    assert!(
        console.traps > traps_before,
        "the processor took no trap on the NMI"
    );
    assert!(
        took_reset,
        "the processor did not fetch from the reset vector after the NMI"
    );
}

/// A program that does nothing but spin, so it never traps on its own: the
/// watchdog is the only thing that can move it to the reset vector.
fn just_spin() -> Image {
    program("main:   b main\n        nop\n", &[])
}

#[test]
fn the_boot_watchdog_resets_a_console_that_never_terminates_boot() {
    if !example() {
        return;
    }
    // The boot stub never writes 0x08 to the PIF command byte (it seeds only
    // the CIC bytes), so `booting` never clears and the watchdog always
    // reaches its timeout. Built with a short one (`WD_CYCLES`), it fires and
    // holds the NMI; built without the watchdog, nothing drives the NMI.
    let program = just_spin();
    let rom = rom_image(ENTRY, &program);
    let stub = boot_stub(u32::try_from(program.words.len() * 4).expect("small"));

    // With the watchdog: the NMI goes high and the processor takes a trap it
    // otherwise never would.
    let armed = feature_console(&[("SI_WATCHDOG", "1"), ("WD_CYCLES", "4000")]);
    let mut c = Console::new(&armed, sdram(), &stub, &rom, Setup::default());
    let nmi = c.core_net("si_nmi");
    let mut fired = false;
    for _ in 0..8_000 {
        c.clock();
        if c.get(nmi) == 1 {
            fired = true;
        }
    }
    assert!(fired, "the watchdog never held the NMI");
    assert!(
        c.traps >= 1,
        "the watchdog's NMI never reached the processor"
    );

    // Without it: the NMI is never driven and nothing traps, in the same run.
    let bare = feature_console(&[]);
    let mut c = Console::new(&bare, sdram(), &stub, &rom, Setup::default());
    let nmi = c.core_net("si_nmi");
    for _ in 0..8_000 {
        c.clock();
        assert_eq!(c.get(nmi), 0, "the NMI fired with no watchdog built");
    }
    assert_eq!(c.traps, 0, "a trap with no watchdog built");
}
