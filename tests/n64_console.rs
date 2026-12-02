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
//! | `a_console_without_the_expansion_pak_says_four_megabytes` | the stub's memory probe on a 4 MiB build, and RI_ERROR left as the probe leaves it |
//! | `a_program_copies_a_block_by_pi_dma_and_checks_it` | a DMA the program starts lands in RDRAM byte for byte, the PI's interrupt reaches the processor through MI, and the open bus reads as the address |
//! | `a_cic_6103_entry_point_is_adjusted` | the entry point of a ROM whose boot code would have subtracted 0x100000 |
//! | `the_console_top_is_the_two_halves_wired` | `n64_console.v` connects the core and the SDRAM controller as these tests carry them between two simulators |
//! | `the_project_resolves_and_elaborates` | `reticle.proj` builds through `ip::resolve`, the five packages by name |
//! | `the_console_synthesises_for_the_xc7a100t` | `reticle fpga`, with no constraints, maps the console onto the part, with the stub in its boot ROM; prints the size |
//! | `the_stub_copies_a_megabyte` (`#[ignore]`) | the committed stub, unshortened: 8.8 million clocks, most of an hour of simulation |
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

mod n64_asm;
mod n64_bench;
mod sdram_model;

use std::sync::OnceLock;

use reticle::ir::Design;

use n64_asm::{Image, assemble};
use n64_bench::{
    Console, ENTRY, Setup, boot_source, boot_stub, core_design, rom_image, root, sdram_design,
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

fn sdram() -> &'static Design {
    static DESIGN: OnceLock<Design> = OnceLock::new();
    DESIGN.get_or_init(sdram_design)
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
        .word 0xDEADBEEF, here + 4
        .ascii \"AB\\n\"
";
    let image = assemble(source, 0x8000_0400, &[]).expect("it assembles");
    let want: [u32; 25] = [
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

/// What every test program starts with: names for the registers it
/// uses, and `print`, which sends `a1` bytes at `a0` (word aligned) to
/// IS-Viewer the way n64-systemtest's `isviewer.rs` does — the text
/// into the buffer a word at a time, each write after the PI's I/O busy
/// bit has cleared, then the length.
const PRELUDE: &str = "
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
/// the SDRAM.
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
    assert_eq!(console.rdram_word(0x304), 0, "the ROM type");
    assert_eq!(console.rdram_word(0x308), 0xB000_0000, "the ROM's base");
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

    // What an instruction costs when it is fetched from RDRAM and does
    // nothing else: the two instructions of the final loop, counted.
    // Printed for README.md; asserted only as "it is still running".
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
        .equ  ROM_PI, 0x10001000 - {ENTRY:#x}     # a label's place on the bus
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
        li    t2, ROM_PI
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
clr_ok: lw    t1, 0x00(t0)                # PI_DRAM_ADDR after: DEST + 300
        li    t2, DEST + 300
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

#[test]
fn a_cic_6103_entry_point_is_adjusted() {
    if !example() {
        return;
    }
    // A ROM made for CIC 6103 states its entry point 0x100000 high,
    // because its own boot code subtracts that (the wiki's ROM Header
    // page). The stub is told the seed and must do the same, or it
    // copies the program a megabyte away and jumps there.
    let program = hello();
    let setup = Setup {
        cic_seed: 0x78,
        ..Setup::default()
    };
    let console = boot_and_print(design8(), &program, ENTRY + 0x10_0000, setup, HELLO, 40_000);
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

// ---------------------------------------------------------------------------
// Long runs
// ---------------------------------------------------------------------------

/// The committed stub, with its megabyte: half a million words read off
/// the cartridge a word at a time and written to RDRAM. 8.8 million
/// clocks, which is most of an hour here.
#[test]
#[ignore = "most of an hour of simulation: the stub's full megabyte"]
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
    // The five library packages, and nothing of the console's own that
    // the tests above do not also read.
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
            "rtl/n64_boot.v",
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

/// The files `reticle fpga` is given to build the console, relative to
/// `examples/n64`: `fpga` takes a list of files, not a project.
#[cfg(feature = "cli")]
const FPGA_SOURCES: [&str; 12] = [
    "rtl/n64_console.v",
    "rtl/n64_core.v",
    "rtl/n64_cart.v",
    "rtl/n64_boot.v",
    "../../ip/cpu/vr4300/rtl/vr4300_tlb.v",
    "../../ip/cpu/vr4300/rtl/vr4300_muldiv.v",
    "../../ip/cpu/vr4300/rtl/vr4300.v",
    "../../ip/memory/n64_rdram/rtl/n64_rdram.v",
    "../../ip/memory/n64_rdram/rtl/n64_rdram_cpu.v",
    "../../ip/bus/n64_mi/rtl/n64_mi.v",
    "../../ip/bus/n64_pi/rtl/n64_pi.v",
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
    // Not a budget, a tripwire: the console as it stands is a fifth of
    // the part, and the RDP is still to come. README.md has the figure.
    assert!(
        (9_000..20_000).contains(&luts),
        "{luts} LUT6: the console is not the size README.md says"
    );
    assert_eq!(cells(&report, "DSP48E1"), 3, "the processor's multiplier");
    for file in ["n64_console.v", "n64_console.xdc", "n64_console.tcl"] {
        assert!(out.join(file).is_file(), "the flow did not write {file}");
    }
}
