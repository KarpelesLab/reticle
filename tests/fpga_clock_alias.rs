//! A clock constraint on a pin whose net reaches its flip-flops under
//! another name: through a continuous assignment (`assign sys_clk = clk`),
//! a device clock buffer, or an instance's port. The constraint check
//! (`F0212`, "net `clk` does not clock anything") runs on the elaborated design, before
//! an alias is merged or the hierarchy flattened, and once compared the
//! constrained net's *name* with the flip-flops' clock names only. That
//! warned on `examples/rv32_mcu` built for the Basys 3 with
//! `SYS_DIV = 1`, whose top clocks everything on `sys_clk = clk`, while the
//! timing analysis applied the clock to the whole processor.
//!
//! # What these would catch
//!
//! The warning back on a clock that reaches a flip-flop through an alias,
//! a device buffer or a submodule's ports. A clock manager also counts as
//! a sink. Unused buffers and control pins still deserve a warning.
//!
//! # What they would not
//!
//! Whether the clock is *applied* to those flip-flops by placement and
//! timing: that is the flow's, and `tests/rv32i_serial_timing.rs` holds
//! the Basys 3 build's timed domain to the processor's path. Nor a clock
//! reaching flip-flops through a combinational `always` block, which the
//! check does not follow.

#![cfg(all(feature = "fpga", feature = "verilog"))]

use reticle::diag::Diagnostics;
use reticle::fpga::{Constraints, target};
use reticle::source::SourceMap;

/// The constraint check's diagnostics for `verilog` under `rcf`, rendered.
fn check(verilog: &str, rcf: &str) -> String {
    check_on("ice40-hx1k-tq144", verilog, rcf)
}

fn check_on(device: &str, verilog: &str, rcf: &str) -> String {
    let mut map = SourceMap::new();
    let source = map.add("top.v", verilog).unwrap();
    let rcf_file = map.add("top.rcf", rcf).unwrap();
    let mut diags = Diagnostics::new();
    let ast = reticle::verilog::parse_source(
        &mut map,
        source,
        reticle::verilog::Dialect::SystemVerilog,
        &mut reticle::verilog::NoIncludes,
        &mut diags,
    );
    let design = reticle::verilog::elaborate_file(
        &ast,
        &reticle::verilog::ElabOptions::default(),
        &mut diags,
    )
    .unwrap();
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let top = design.top.unwrap();
    let mut constraints = Constraints::parse(rcf, rcf_file, &mut diags);
    constraints.merge_attrs(&design, top, &mut diags);
    constraints.check(&design, target(device).unwrap(), &mut diags);
    diags.render(&map)
}

const RCF: &str = "create_clock -name sys -period 10 clk\n";

#[test]
fn a_global_buffer_forwards_the_clock_through_aliases() {
    let text = check_on(
        "xc7a100t-fgg484",
        "module top(input clk, input d, output reg q);
           wire raw = clk, buffered;
           BUFG b(.I(raw), .O(buffered));
           wire local_clk = buffered;
           always @(posedge local_clk) q <= d;
         endmodule\n",
        RCF,
    );
    assert!(!text.contains("F0212"), "{text}");
}

#[test]
fn a_buffer_feeds_a_clock_manager_inside_a_child() {
    let text = check_on(
        "xc7a100t-fgg484",
        "module child(input c, output locked);
           wire buffered;
           BUFG b(.I(c), .O(buffered));
           MMCME2_BASE m(.CLKIN1(buffered), .LOCKED(locked));
         endmodule
         module top(input clk, output ok);
           child u(.c(clk), .locked(ok));
         endmodule\n",
        RCF,
    );
    assert!(!text.contains("F0212"), "{text}");
}

#[test]
fn a_buffer_can_return_a_clock_to_its_parent() {
    let text = check_on(
        "xc7a100t-fgg484",
        "module wrap(input c, output out);
           BUFG b(.I(c), .O(out));
         endmodule
         module top(input clk, input other, output reg q);
           wire active, data;
           wrap a(.c(clk), .out(active));
           wrap b(.c(other), .out(data));
           always @(posedge active) q <= data;
         endmodule\n",
        "create_clock -period 10 clk\ncreate_clock -period 20 other\n",
    );
    assert!(
        text.contains("net `other` does not clock anything"),
        "{text}"
    );
    assert_eq!(text.matches("F0212").count(), 1, "{text}");
}

#[test]
fn an_ice40_buffer_uses_its_own_clock_ports() {
    let text = check(
        "module top(input clk, input d, output reg q);
           wire buffered;
           SB_GB g(.USER_SIGNAL_TO_GLOBAL_BUFFER(clk), .GLOBAL_BUFFER_OUTPUT(buffered));
           always @(posedge buffered) q <= d;
         endmodule\n",
        RCF,
    );
    assert!(!text.contains("F0212"), "{text}");
}

#[test]
fn a_buffer_alone_and_an_enable_do_not_count_as_clock_sinks() {
    // A specialised library model may read CE in an assignment. The
    // device still identifies only I as the clock input.
    let text = check_on(
        "xc7a100t-fgg484",
        "module BUFGCE #(parameter INVERT=0) (input I, input CE, output O);
           assign O = I & (CE ^ INVERT);
         endmodule
         module top(input clk, input other, input en, output reg q);
           wire unused, active;
           BUFG b(.I(clk), .O(unused));
           BUFGCE #(.INVERT(1)) g(.I(other), .CE(en), .O(active));
           always @(posedge active) q <= clk;
         endmodule\n",
        "create_clock -period 10 clk\ncreate_clock -period 20 en\ncreate_clock -period 30 other\n",
    );
    assert!(text.contains("net `clk` does not clock anything"), "{text}");
    assert!(text.contains("net `en` does not clock anything"), "{text}");
    assert_eq!(text.matches("F0212").count(), 2, "{text}");
}

/// **A clock reaching its flip-flop through `assign` clocks it.** The
/// shape of `rv32_mcu_top` at `SYS_DIV = 1`: the port `clk`, `sys_clk`
/// assigned from it, and the flip-flop on `sys_clk`.
#[test]
fn a_clock_through_an_assignment_clocks_its_flip_flops() {
    let text = check(
        "module top(input clk, input d, output reg q);
           wire sys_clk;
           assign sys_clk = clk;
           always @(posedge sys_clk) q <= d;
         endmodule\n",
        RCF,
    );
    assert!(!text.contains("F0212"), "{text}");
}

/// **And through an alias of an alias, inside a generate block,** as the
/// example writes it.
#[test]
fn a_clock_through_two_assignments_in_a_generate_clocks_its_flip_flops() {
    let text = check(
        "module top #(parameter integer DIV = 1) (input clk, input d, output reg q);
           wire a, sys_clk;
           generate
             if (DIV == 1) begin : g_undivided
               assign a = clk;
             end
           endgenerate
           assign sys_clk = a;
           always @(posedge sys_clk) q <= d;
         endmodule\n",
        RCF,
    );
    assert!(!text.contains("F0212"), "{text}");
}

/// **A clock passed to a submodule clocks what the submodule clocks.**
#[test]
fn a_clock_through_an_instance_port_clocks_its_flip_flops() {
    let text = check(
        "module child(input c, input d, output reg q);
           always @(posedge c) q <= d;
         endmodule
         module top(input clk, input d, output q);
           wire sys_clk = clk;
           child u(.c(sys_clk), .d(d), .q(q));
         endmodule\n",
        RCF,
    );
    assert!(!text.contains("F0212"), "{text}");
}

/// **A clock that reaches no flip-flop still warns**, aliased or not: here
/// it is assigned to a net that is only an output and passed to a
/// submodule port that is only data, while the flip-flops run on `other`.
#[test]
fn a_clock_reaching_no_flip_flop_still_warns() {
    let text = check(
        "module child(input c, input other, output reg q);
           always @(posedge other) q <= c;
         endmodule
         module top(input clk, input other, output q, output r, output reg s);
           wire alias_clk;
           assign alias_clk = clk;
           assign r = alias_clk;
           child u(.c(alias_clk), .other(other), .q(q));
           always @(posedge other) s <= clk;
         endmodule\n",
        RCF,
    );
    assert!(
        text.contains("F0212") && text.contains("net `clk` does not clock anything"),
        "{text}"
    );
}
