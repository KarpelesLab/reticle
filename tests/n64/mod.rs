//! The N64 executor: a fast model of the console's processor and of as
//! much of the console as software running on the processor alone needs.
//!
//! This is step 1 of `docs/n64.md` section 6, and section 10 of that page
//! is its interface. It is test support code, shared by the test binaries
//! that declare `mod n64;` — it is not part of the library, which stays
//! sans-I/O and has no business knowing what a cartridge is.
//!
//! - [`cpu`] is `tools/vr4300_model.py` transcribed, one instruction a
//!   call, and is held to it by the committed corpus.
//! - [`fpu`] is CP1, held to the same model by a corpus of its own.
//! - [`rsp`] is the RSP, scalar core and vector unit.
//! - [`rdp`] is the RDP: its registers, its commands, and as much of its
//!   pixel pipeline as is built.
//! - [`machine`] is the memory map around them, and the boot paths.
//! - [`angrylion`] runs another project's RDP as a black box, as a
//!   second reading to hold [`rdp`] to; it is not part of the executor.
//!
//! No emulator's source was read for any of it.

// Shared by several test binaries, each using a different part.
#![allow(dead_code)]
#![allow(unreachable_pub)]
// A processor model is truncation and reinterpretation on purpose: the low
// word of a register, a field of an instruction, a signed view of 64 bits.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_lossless
)]

pub mod angrylion;
pub mod cpu;
pub mod fpu;
pub mod machine;
pub mod rdp;
pub mod rdp_corpus;
pub mod rsp;
pub mod rsp_corpus;
