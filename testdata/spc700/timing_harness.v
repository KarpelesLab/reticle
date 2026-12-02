// timing_harness — spc700 behind four pins, for a routed timing estimate.
//
// As `testdata/w65c816/timing_harness.v`: the core's ten inputs are
// shifted in from one pin and its twenty-nine outputs are registered and
// folded onto one, so that the paths the timer sees are the core's own —
// register to register, and from `din` through the datapath — and not a
// pad's.
//
// It computes nothing useful and is not a test of the core.
module timing_harness (
    input  wire clk,
    input  wire sh,
    input  wire si,
    output reg  so
);
    reg  [9:0]  in_r;
    reg  [28:0] out_r;

    wire [15:0] addr;
    wire [7:0]  dout;
    wire        rd, we, sync, sleeping, stopped;

    spc700 u_cpu (
        .clk(clk), .rst_n(in_r[0]), .ce(in_r[1]),
        .addr(addr), .dout(dout), .din(in_r[9:2]),
        .rd(rd), .we(we), .sync(sync),
        .sleeping(sleeping), .stopped(stopped)
    );

    always @(posedge clk) begin
        if (sh) in_r <= {in_r[8:0], si};
        out_r <= {addr, dout, rd, we, sync, sleeping, stopped};
        so    <= ^out_r;
    end
endmodule
