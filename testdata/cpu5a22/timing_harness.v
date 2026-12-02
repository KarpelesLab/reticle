// timing_harness — cpu5a22 behind four pins, for a routed timing estimate.
//
// The same device as `testdata/w65c816/timing_harness.v`, for the same
// reason: the chip has 131 port bits and inside a console every one is a
// register or a memory a few tiles away. Its inputs are shifted in from
// one pin and its outputs registered and folded onto another, so the
// paths timed are the chip's own, with `a_din` and `b_din` coming from a
// register beside it.
//
// It computes nothing useful and is not a test of the chip.
module timing_harness (
    input  wire clk,
    input  wire sh,
    input  wire si,
    output reg  so
);
    reg  [50:0] in_r;
    reg  [80:0] out_r;

    wire [23:0] a_addr;
    wire [7:0]  a_dout, b_addr, b_dout, io_out, open_bus;
    wire        a_rd, a_wr, a_valid, b_rd, b_wr, b_valid;
    wire        joy_latch, joy1_clk, joy2_clk;
    wire        quiet, dbg_hdma;
    wire        dbg_cycle, dbg_sync, dbg_dma, dbg_refresh, dbg_waiting, dbg_stopped;

    cpu5a22 u_cpu (
        .clk(clk), .rst_n(in_r[0]), .mclk_en(in_r[1]),
        .a_addr(a_addr), .a_dout(a_dout), .a_din(in_r[9:2]),
        .a_rd(a_rd), .a_wr(a_wr), .a_valid(a_valid),
        .b_addr(b_addr), .b_dout(b_dout), .b_din(in_r[17:10]),
        .b_rd(b_rd), .b_wr(b_wr), .b_valid(b_valid),
        .hblank(in_r[18]), .vblank(in_r[19]), .h(in_r[28:20]), .v(in_r[37:29]),
        .joy_latch(joy_latch), .joy1_clk(joy1_clk), .joy2_clk(joy2_clk),
        .joy1_d(in_r[39:38]), .joy2_d(in_r[41:40]),
        .io_out(io_out), .io_in(in_r[49:42]), .irq_ext(in_r[50]),
        .open_bus(open_bus), .quiet(quiet), .dbg_hdma(dbg_hdma),
        .dbg_cycle(dbg_cycle), .dbg_sync(dbg_sync), .dbg_dma(dbg_dma),
        .dbg_refresh(dbg_refresh), .dbg_waiting(dbg_waiting),
        .dbg_stopped(dbg_stopped)
    );

    always @(posedge clk) begin
        if (sh) in_r <= {in_r[49:0], si};
        out_r <= {a_addr, a_dout, b_addr, b_dout, io_out, open_bus,
                  a_rd, a_wr, a_valid, b_rd, b_wr, b_valid,
                  joy_latch, joy1_clk, joy2_clk,
                  dbg_cycle, dbg_sync, dbg_dma, dbg_refresh, dbg_waiting,
                  dbg_stopped, quiet, dbg_hdma};
        so    <= ^out_r;
    end
endmodule
