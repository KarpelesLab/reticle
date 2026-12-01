// timing_harness — w65c816 behind four pins, for a routed timing estimate.
//
// The core has 56 ports and no board gives it 56 pins: inside a design
// every one of them is a register or a memory a few tiles away. Routed to
// pads instead, the pad delays would be most of the estimate and none of
// the core. So the fourteen inputs are shifted in from one pin, the
// forty-two outputs are registered and folded onto one, and the paths the
// timer sees are the core's own: register to register, and from `din`
// through the datapath.
//
// It computes nothing useful and is not a test of the core.
module timing_harness (
    input  wire clk,
    input  wire sh,
    input  wire si,
    output reg  so
);
    reg  [12:0] in_r;
    reg  [41:0] out_r;

    wire [23:0] addr;
    wire [7:0]  dout;
    wire        we, vda, vpa, vp, ml, emu, mf, xf, waiting, stopped;

    w65c816 u_cpu (
        .clk(clk), .rst_n(in_r[0]), .ce(in_r[1]), .rdy(in_r[2]),
        .addr(addr), .dout(dout), .din(in_r[10:3]), .we(we),
        .vda(vda), .vpa(vpa), .vp(vp), .ml(ml), .emu(emu), .mf(mf), .xf(xf),
        .irq(in_r[11]), .nmi(in_r[12]),
        .waiting(waiting), .stopped(stopped)
    );

    always @(posedge clk) begin
        if (sh) in_r <= {in_r[11:0], si};
        out_r <= {addr, dout, we, vda, vpa, vp, ml, emu, mf, xf, waiting, stopped};
        so    <= ^out_r;
    end
endmodule
