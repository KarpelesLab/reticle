// vr4300_timing — vr4300 behind four pins, for a routed timing estimate.
//
// The core has 248 port bits and inside a console every one of them is a
// register or a memory a few tiles away. Routed to pads instead, the pad
// delays would be most of the estimate and none of the core. So the 41
// inputs are shifted in from one pin, the 214 outputs are registered and
// folded onto one, and the paths the timer sees are the core's own.
//
// `FPU` and `CACHE` are passed through, so that the core is timed with
// and without its floating-point unit and its caches
// (ip/cpu/vr4300/README.md has the figures and the command). It computes nothing useful and is not a test of the core.
module vr4300_timing #(
    parameter FPU = 0,
    parameter CACHE = 0,
    // Passed through so the core can be timed with fetch-during-execute off
    // (0), on (the core's default, 1) and as the pipelined front end (2)
    // from the same harness.
    parameter PREFETCH = 1,
    // The vr4300's save-state width for this configuration — 2581 with the
    // pipelined front end (`PREFETCH = 2`, cached), 1512 otherwise — so the
    // tied-off `ss_i` is the right width. Matches vr4300's own `SS_W`.
    parameter CPU_SS_W = 1512 + (((PREFETCH >= 2) && (CACHE != 0)) ? 1069 : 0)
) (
    input  wire clk,
    input  wire sh,
    input  wire si,
    output reg  so
);
    reg  [40:0]  in_r;
    reg  [213:0] out_r;

    wire [31:0] bus_addr;
    wire [31:0] bus_wdata;
    wire [3:0]  bus_be;
    wire [2:0]  bus_len;
    wire [1:0]  bus_size, bus_lo;
    wire        bus_req, bus_we, bus_fetch, dbg_step, dbg_trap;
    wire [63:0] dbg_pc;
    wire [63:0] dbg_data;
    wire [4:0]  dbg_reg;

    vr4300 #(.FPU(FPU), .CACHE(CACHE), .PREFETCH(PREFETCH)) u_cpu (
        .clk(clk), .rst_n(in_r[0]),
        // The console ties `ce` high; so does this harness, so that the
        // paths the timer sees are the running core's and not a paused one
        // (an unconnected `ce` would read as a hold and leave no path).
        .ce(1'b1),
        .bus_addr(bus_addr), .bus_req(bus_req), .bus_we(bus_we),
        .bus_fetch(bus_fetch), .bus_len(bus_len), .bus_size(bus_size),
        .bus_lo(bus_lo), .bus_be(bus_be),
        .bus_wdata(bus_wdata),
        .bus_ready(in_r[1]), .bus_rdata(in_r[33:2]),
        .irq(in_r[38:34]), .nmi(in_r[39]), .count_tick(in_r[40]),
        .dbg_step(dbg_step), .dbg_trap(dbg_trap), .dbg_pc(dbg_pc),
        .dbg_reg(dbg_reg), .dbg_data(dbg_data),
        // The save-state restore is compile-time dead at SS_ENABLE = 0;
        // drive its inputs to constants so nothing floats, and leave the
        // capture outputs (`ss_o`, the `*_save_dout` ports) unread.
        .ss_i({CPU_SS_W{1'b0}}), .ss_we(1'b0),
        .gpr_save_addr(5'd0), .gpr_save_we(1'b0), .gpr_save_din(64'd0),
        .tlb_save_addr(5'd0), .tlb_save_we(1'b0), .tlb_save_din(94'd0)
    );

    always @(posedge clk) begin
        if (sh) in_r <= {in_r[39:0], si};
        out_r <= {bus_addr, bus_wdata, bus_be, bus_len, bus_size, bus_lo,
                  bus_req, bus_we, bus_fetch,
                  dbg_step, dbg_trap, dbg_pc, dbg_data, dbg_reg};
        so    <= ^out_r;
    end
endmodule
