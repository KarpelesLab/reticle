//! A process and the cells it lowers to compute the same thing.
//!
//! **Nothing else here checks that.** `tests/synth_golden.rs` pins the
//! lowering's *text*, which catches a change and says nothing about
//! whether the change was right; `synth --verify` proves the optimised
//! netlist equivalent to the unoptimised lowering, so both of its sides
//! come through the same lowering and a fault in it cancels out; and the
//! IP library's testbenches simulate the elaborated design, before
//! synthesis has run at all. So the one pass that turns an `always`
//! block into flip-flops had no end-to-end check on its semantics.
//!
//! It needed one. `src/synth/proc/exec.rs` built a `case` statement's
//! clock enable as a chain of one multiplexer per arm, and the fix
//! replaced that with a balanced OR over the arms — a rewrite of the
//! expression that decides *whether a register loads at all*, in the
//! pass with no semantic test. `docs/fpga-trellis.md` has why the chain
//! had to go: on an ECP5 at 60 MHz it was the difference between a
//! decompressor that worked and one that decoded four bytes and stopped.
//!
//! The method is the same one the rest of this repository uses for a
//! claim about behaviour: run both and compare, over every input there
//! is rather than a sample. Each design below is elaborated twice, one
//! copy synthesised and one left as processes, and the two are clocked
//! side by side on identical stimulus with every output compared every
//! cycle.
//!
//! What these would catch: an enable that fires when it should not or
//! fails to when it should, for any arm of a case, any priority between
//! overlapping arms, any default, and any register that holds. What they
//! would not: anything about *timing*, which is the fault that prompted
//! the file and which no simulation can see; anything the optimiser does
//! after lowering, which `synth --verify` owns; and anything about a
//! process shape not written below.

#![cfg(all(feature = "sim", feature = "synth", feature = "verilog"))]

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::{Bit, Logic};
use reticle::sim::{SimOptions, Simulator};
use reticle::source::SourceMap;
use reticle::synth::{SynthOptions, run as synth_run};
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

/// Elaborates one Verilog source, optionally synthesising it, and leaks
/// the design so a `Simulator` can borrow it for the rest of the test.
fn design(top: &str, text: &str, synthesise: bool) -> &'static Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let id = map.add(format!("{top}.v"), text).expect("the source fits");
    let file = parse_source(
        &mut map,
        id,
        Dialect::Verilog2005,
        &mut NoIncludes,
        &mut diags,
    );
    assert!(
        !diags.has_errors(),
        "{top} does not parse:\n{}",
        diags.render(&map)
    );
    let options = ElabOptions::new(Dialect::Verilog2005).with_top(top);
    let mut d = elaborate(&[&file], &options, &mut diags)
        .unwrap_or_else(|| panic!("{top} produced no design"));
    assert!(
        !diags.has_errors(),
        "{top} does not elaborate:\n{}",
        diags.render(&map)
    );
    if synthesise {
        synth_run(&mut d, &SynthOptions::default(), &mut diags);
        assert!(
            !diags.has_errors(),
            "{top} does not synthesise:\n{}",
            diags.render(&map)
        );
    }
    Box::leak(Box::new(d))
}

fn bit(v: bool) -> Logic {
    Logic::from_bit(if v { Bit::One } else { Bit::Zero })
}

fn word(width: u32, value: u64) -> Logic {
    Logic::from_u64(value, width)
}

/// A net of the top module, or a panic naming it.
fn top(sim: &Simulator<'_>, name: &str) -> reticle::sim::NetHandle {
    let path = format!("{}.{}", sim.top_name(), name);
    sim.net(&path)
        .unwrap_or_else(|| panic!("no net `{path}` in the simulation"))
}

/// A pair of simulators over the same source, one synthesised.
struct Pair<'d> {
    proc: Simulator<'d>,
    cells: Simulator<'d>,
}

impl<'d> Pair<'d> {
    fn new(top: &str, a: &'d Design, b: &'d Design) -> Pair<'d> {
        Pair {
            proc: Simulator::new(a, SimOptions::default())
                .unwrap_or_else(|_| panic!("{top} as processes cannot be simulated")),
            cells: Simulator::new(b, SimOptions::default())
                .unwrap_or_else(|_| panic!("{top} as cells cannot be simulated")),
        }
    }

    fn set(&mut self, name: &str, v: Logic) {
        let a = top(&self.proc, name);
        let b = top(&self.cells, name);
        self.proc.set(a, v.clone());
        self.cells.set(b, v);
    }

    /// One clock period, half low and half high.
    fn cycle(&mut self, clk: &str) {
        self.set(clk, bit(false));
        self.proc.run_for(500);
        self.cells.run_for(500);
        self.set(clk, bit(true));
        self.proc.run_for(500);
        self.cells.run_for(500);
    }

    /// Lets both settle on inputs just set, with no clock.
    fn settle(&mut self) {
        self.proc.run_for(500);
        self.cells.run_for(500);
    }

    /// Fails if the two disagree on `name`.
    fn agree(&self, name: &str, what: &str) {
        let a = top(&self.proc, name);
        let b = top(&self.cells, name);
        let (x, y) = (self.proc.get(a), self.cells.get(b));
        assert_eq!(
            x, y,
            "{name} disagrees after {what}: processes say {x}, cells say {y}"
        );
    }
}

/// Sixteen arms on a four-bit selector, each loading the register from a
/// different expression and only when its own enable bit is set.
///
/// This is the shape the chain was built for and the shape the tree
/// replaced: disjoint constant items, a register assigned under a
/// condition inside each of them, and a default that assigns nothing so
/// the register must hold.
const WIDE_CASE: &str = r#"
module wide_case(
    input             clk,
    input      [3:0]  sel,
    input      [15:0] en,
    input      [7:0]  d,
    output reg [7:0]  q
);
    always @(posedge clk) begin
        case (sel)
            4'd0:  if (en[0])  q <= d;
            4'd1:  if (en[1])  q <= d + 8'd1;
            4'd2:  if (en[2])  q <= d ^ 8'haa;
            4'd3:  if (en[3])  q <= {d[3:0], d[7:4]};
            4'd4:  if (en[4])  q <= d - 8'd1;
            4'd5:  if (en[5])  q <= ~d;
            4'd6:  if (en[6])  q <= d | 8'h0f;
            4'd7:  if (en[7])  q <= d & 8'hf0;
            4'd8:  if (en[8])  q <= {1'b0, d[7:1]};
            4'd9:  if (en[9])  q <= {d[6:0], 1'b0};
            4'd10: if (en[10]) q <= d + q;
            4'd11: if (en[11]) q <= d ^ q;
            4'd12: if (en[12]) q <= 8'h5a;
            4'd13: if (en[13]) q <= q + 8'd3;
            4'd14: if (en[14]) q <= 8'd0;
            // 15 assigns nothing at all, and neither does the default,
            // so both have to leave `q` alone.
            default: ;
        endcase
    end
endmodule
"#;

/// Overlapping items, so the arms are *not* parallel and the priority a
/// chain encodes is the behaviour rather than an artefact.
///
/// `casez` with `?` makes several items match at once; Verilog says the
/// first wins. The fix only changed the parallel path, and this is what
/// says it left the other one alone.
const PRIORITY_CASE: &str = r#"
module priority_case(
    input            clk,
    input      [3:0] sel,
    input            en,
    output reg [3:0] q
);
    always @(posedge clk) begin
        casez (sel)
            4'b1???: q <= 4'd1;
            4'b?1??: if (en) q <= 4'd2;
            4'b??1?: q <= 4'd3;
            4'b0001: if (en) q <= 4'd4;
            default: ;
        endcase
    end
endmodule
"#;

/// Every `(sel, en, d)` the sixteen-arm case can see, against the
/// processes it was lowered from.
///
/// The enables are swept as a one-hot plus all-set and all-clear rather
/// than over all 65536 values: the arm that fires is chosen by `sel`, so
/// only `en[sel]` can matter, and the three patterns cover it set, clear
/// and set-with-everything-else-set. What is exhaustive is the pair that
/// decides the enable.
#[test]
fn a_wide_parallel_case_lowers_to_cells_that_compute_the_same_thing() {
    let a = design("wide_case", WIDE_CASE, false);
    let b = design("wide_case", WIDE_CASE, true);
    let mut p = Pair::new("wide_case", a, b);
    p.set("clk", bit(false));
    p.set("sel", word(4, 0));
    p.set("en", word(16, 0));
    p.set("d", word(8, 0));
    p.cycle("clk");

    let mut cycles = 0u32;
    for sel in 0..16u64 {
        for en in (0..16u64).map(|i| 1u64 << i).chain([0u64, 0xffff]) {
            for d in [0u64, 1, 0x5a, 0x80, 0xff] {
                p.set("sel", word(4, sel));
                p.set("en", word(16, en));
                p.set("d", word(8, d));
                p.cycle("clk");
                p.agree("q", &format!("sel={sel} en={en:#06x} d={d:#04x}"));
                cycles += 1;
            }
        }
    }
    assert_eq!(cycles, 16 * 18 * 5, "the stimulus this swept");
}

/// Every `(sel, en)` of the overlapping case, which is the control: the
/// first matching item must still win.
#[test]
fn an_overlapping_case_keeps_its_priority_through_lowering() {
    let a = design("priority_case", PRIORITY_CASE, false);
    let b = design("priority_case", PRIORITY_CASE, true);
    let mut p = Pair::new("priority_case", a, b);
    p.set("clk", bit(false));
    // **Primed, because the two disagree about a register that has
    // never been loaded.** `4'b1000` matches the first item, which
    // assigns unconditionally, so `q` is known from here on. Before
    // that the process reads `x` and the lowered flip-flop reads `z`:
    // a difference in what an unwritten register looks like and not in
    // what either computes, noticed here and not chased. It is a
    // reading, not a measurement -- nothing has established which of
    // the two is right, only that they differ.
    p.set("sel", word(4, 0b1000));
    p.set("en", bit(false));
    p.cycle("clk");
    p.agree("q", "priming");

    for sel in 0..16u64 {
        for en in [0u64, 1] {
            p.set("sel", word(4, sel));
            p.set("en", bit(en == 1));
            p.cycle("clk");
            p.agree("q", &format!("sel={sel:#06b} en={en}"));
        }
    }
}

/// A signed variable given its value by a parallel case and read again in
/// the same process, where its sign decides the answer: widened, multiplied,
/// compared and shifted. `coef` is the same through a function, the usual
/// way to write a table of signed constants.
///
/// The lowering puts a `pmux` cell behind such a variable, and the cell's
/// output is a net of plain bits. A read of the variable later in the
/// process was handed that net as it was, unsigned, so every negative value
/// was widened with zeros: `wide` read 249 for -7, and the product was off
/// by `b` times 256. A variable read only after its process (the case
/// drives a net, something else reads the net) was never wrong, and neither
/// was one given its value by `if` or by a `casez` with overlapping items:
/// those lower to multiplexers, which keep the type of what they choose
/// between. `shifted` and `through_if` are here as those controls.
const SIGNED_CASE: &str = r#"
module signed_case(
    input             [1:0]  k,
    input      signed [7:0]  b,
    output reg signed [15:0] wide,
    output reg signed [15:0] product,
    output reg               less,
    output reg signed [7:0]  shifted,
    output reg signed [15:0] through_if,
    output reg signed [15:0] by_function
);
    function signed [7:0] coef;
        input [1:0] k;
        begin
            case (k)
                2'd0:    coef = 8'sd5;
                2'd1:    coef = -8'sd7;
                2'd2:    coef = 8'sd100;
                default: coef = -8'sd128;
            endcase
        end
    endfunction

    reg signed [7:0] t, u;
    always @(*) begin
        case (k)
            2'd0:    t = 8'sd5;
            2'd1:    t = -8'sd7;
            2'd2:    t = b;
            default: t = -8'sd128;
        endcase
        wide = t;
        product = t * b;
        less = t < b;
        shifted = t >>> 2;
        if (k[0]) u = b; else u = -8'sd3;
        through_if = u;
        by_function = coef(k) * b;
    end
endmodule
"#;

/// Every `(k, b)` of [`SIGNED_CASE`], against the process it was lowered
/// from.
///
/// This is the test that would have caught the fault: before the fix
/// `wide`, `product`, `less`, `shifted` and `by_function` all disagree at
/// `k = 1`. It is at the lowering and no further, so it says nothing of
/// what a target's mapper then does with the multiplication: only that the
/// operand it is given has its sign.
#[test]
fn a_signed_variable_keeps_its_sign_when_a_parallel_case_gave_it_its_value() {
    let a = design("signed_case", SIGNED_CASE, false);
    let b = design("signed_case", SIGNED_CASE, true);
    let mut p = Pair::new("signed_case", a, b);
    for k in 0..4u64 {
        for v in 0..256u64 {
            p.set("k", word(2, k));
            p.set("b", word(8, v));
            p.settle();
            let what = format!("k={k} b={v:#04x}");
            for out in [
                "wide",
                "product",
                "less",
                "shifted",
                "through_if",
                "by_function",
            ] {
                p.agree(out, &what);
            }
        }
    }
}

/// A vector written one bit at a time in a combinational process, each bit
/// tested in an `if` before the next is written: the shape that made
/// process lowering recurse until the stack overflowed (over 60 GB under a
/// raised stack limit), and one simulation always handled.
///
/// Deciding whether the `if`'s condition was constant resolved `live`
/// through its blocking value, `{live[1], x[0]}` after the first bit. The
/// `live` inside that value is the vector before the process, but it was
/// resolved through the blocking value again, which contains it again.
/// Each module below is the same fault reached another way: a wider
/// vector, a nested `if`, a `case` subject and a `case` item, a constant
/// part-select and an indexed one, and a register tested after its own
/// increment, which is not a partial write at all and recursed the same.
/// `stale` is the other half of the fault: where the resolution did not
/// recurse it read the value assigned *after* the copy, and folded the
/// `if` to the wrong branch.
const PARTIAL_READS: &str = r#"
module bits2(input [1:0] x, output reg [1:0] live, output reg any);
    integer j;
    always @(*) begin
        any = 1'b0;
        for (j = 0; j < 2; j = j + 1) begin
            live[j] = x[j];
            if (live[j] && !any) any = 1'b1;
        end
    end
endmodule

module bits8(input [7:0] x, output reg [7:0] live, output reg any,
             output reg [2:0] first);
    integer j;
    always @(*) begin
        any = 1'b0;
        first = 3'd0;
        for (j = 0; j < 8; j = j + 1) begin
            live[j] = x[j];
            if (live[j] && !any) begin
                any = 1'b1;
                first = j[2:0];
            end
        end
    end
endmodule

module nested(input [3:0] x, input [3:0] m, input en, output reg [3:0] live,
              output reg [2:0] n, output reg [3:0] seen);
    integer j;
    always @(*) begin
        n = 3'd0;
        seen = 4'd0;
        for (j = 0; j < 4; j = j + 1) begin
            live[j] = x[j] & m[j];
            if (en) begin
                if (live[j]) n = n + 3'd1;
                else if (m[j]) seen[j] = 1'b1;
            end
        end
    end
endmodule

module cases(input [3:0] x, input [1:0] k, output reg [3:0] live,
             output reg [3:0] code, output reg [1:0] hit);
    integer j;
    always @(*) begin
        code = 4'd0;
        hit = 2'd0;
        for (j = 0; j < 4; j = j + 1) begin
            live[j] = x[j] ^ k[0];
            case (live[j])
                1'b1: code[j] = k[1];
                default: code[j] = ~k[1];
            endcase
            case (1'b1)
                live[j]: hit = j[1:0];
                default: ;
            endcase
        end
    end
endmodule

module parts(input [7:0] x, output reg [7:0] live, output reg low_full,
             output reg [1:0] full);
    integer j;
    always @(*) begin
        low_full = 1'b0;
        full = 2'd0;
        live[3:0] = x[3:0];
        if (live[3:0] == 4'hf) low_full = 1'b1;
        live[7:4] = x[7:4];
        for (j = 0; j < 2; j = j + 1) begin
            live[4 * j +: 4] = ~x[4 * j +: 4];
            if (live[4 * j +: 4] == 4'h0) full[j] = 1'b1;
        end
    end
endmodule

module counter(input clk, input rst, output reg [3:0] cnt, output reg hit);
    always @(posedge clk) begin
        // One expression, the increment evaluated first. A value an `if`
        // merged was never resolved, so `if (rst) cnt = 0; else cnt =
        // cnt + 1;` did not recurse; nor did `rst ? 0 : cnt + 1`, whose
        // unknown `rst` ended the evaluation before it reached `cnt`.
        cnt = (cnt + 4'd1) & {4{~rst}};
        if (cnt == 4'd3) hit <= 1'b1; else hit <= 1'b0;
    end
endmodule

module stale(input clk, input clr, output reg q, output reg b);
    reg a;
    always @(posedge clk) begin
        a = b;
        b = 1'b1;
        if (a) q <= 1'b1; else q <= 1'b0;
        if (clr) b = 1'b0;
    end
endmodule
"#;

/// A combinational module of [`PARTIAL_READS`]: its name, its inputs with
/// their widths, and its outputs.
type Comb = (
    &'static str,
    &'static [(&'static str, u32)],
    &'static [&'static str],
);

/// Every input of each combinational module of [`PARTIAL_READS`], against
/// the process it was lowered from.
///
/// With the fault back these do not fail as such: lowering any of them
/// overflows the stack and aborts the test binary, a failure of a cruder
/// kind. What they would catch beyond that is a fix that stops the
/// recursion and gets the logic wrong, such as reading a bit not yet
/// written as unknown, or as the value written later: every output is
/// compared on every input, and `assert_eq!` on a `Logic` tells `x` from
/// a value. They would not catch the lowering building more logic than it
/// needs, and they say nothing of a process shape not written here.
#[test]
fn a_vector_written_in_part_and_tested_in_a_condition_lowers_to_what_it_computes() {
    const COMB: [Comb; 5] = [
        ("bits2", &[("x", 2)], &["live", "any"]),
        ("bits8", &[("x", 8)], &["live", "any", "first"]),
        (
            "nested",
            &[("x", 4), ("m", 4), ("en", 1)],
            &["live", "n", "seen"],
        ),
        ("cases", &[("x", 4), ("k", 2)], &["live", "code", "hit"]),
        ("parts", &[("x", 8)], &["live", "low_full", "full"]),
    ];
    for (name, inputs, outputs) in COMB {
        let a = design(name, PARTIAL_READS, false);
        let b = design(name, PARTIAL_READS, true);
        let mut p = Pair::new(name, a, b);
        let bits: u32 = inputs.iter().map(|(_, w)| w).sum();
        for v in 0..1u64 << bits {
            let mut rest = v;
            for (input, width) in inputs {
                p.set(input, word(*width, rest & ((1 << width) - 1)));
                rest >>= width;
            }
            p.settle();
            for out in outputs {
                let what = format!("{name} with inputs {v:#x}");
                p.agree(out, &what);
                // Every output is a function of the inputs alone, so an
                // unknown would be both sides agreeing on nothing.
                let value = p.proc.get(top(&p.proc, out));
                assert!(value.is_fully_known(), "{out} is {value} for {what}");
            }
        }
    }
}

/// `counter` of [`PARTIAL_READS`], a register tested after its own
/// increment, cycle by cycle against its process. With the fault back it
/// aborts the binary like the combinational ones.
#[test]
fn a_register_tested_after_its_own_increment_lowers_to_what_it_computes() {
    let a = design("counter", PARTIAL_READS, false);
    let b = design("counter", PARTIAL_READS, true);
    let mut p = Pair::new("counter", a, b);
    p.set("clk", bit(false));
    p.set("rst", bit(true));
    p.cycle("clk");
    for step in 0..40u32 {
        p.set("rst", bit(step % 23 == 22));
        p.cycle("clk");
        p.agree("cnt", &format!("counter at step {step}"));
        p.agree("hit", &format!("counter at step {step}"));
    }
}

/// `stale` of [`PARTIAL_READS`], cycle by cycle against its process. This
/// one fails as a test with the fault back: `q` became a register loading
/// a constant one, where it is the `b` of the cycle before, which `clr`
/// clears.
#[test]
fn a_condition_on_a_copy_reads_the_value_copied_and_not_a_later_one() {
    let a = design("stale", PARTIAL_READS, false);
    let b = design("stale", PARTIAL_READS, true);
    let mut p = Pair::new("stale", a, b);
    // Primed: `b` is unknown until the first clock assigns it.
    p.set("clk", bit(false));
    p.set("clr", bit(false));
    p.cycle("clk");
    for step in 0..32u32 {
        p.set("clr", bit((step / 3) % 2 == 1));
        p.cycle("clk");
        p.agree("b", &format!("stale at step {step}"));
        p.agree("q", &format!("stale at step {step}"));
    }
}
