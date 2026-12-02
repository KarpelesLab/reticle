// timing_harness — snes_apu behind four pins, for a routed timing
// estimate. As `testdata/spc700/timing_harness.v`: the inputs are shifted
// in from one pin and the outputs registered and folded onto one, so that
// what is timed is the module's own paths and not a pad's.
//
// It computes nothing useful and is not a test of the module.
module timing_harness (
    input  wire clk,
    input  wire sh,
    input  wire si,
    output reg  so
);
    reg  [13:0] in_r;
    reg  [41:0] out_r;

    wire [7:0]  port_dout;
    wire        audio_valid, dsp_overrun;
    wire [15:0] audio_l, audio_r;

    snes_apu u_apu (
        .clk(clk), .rst_n(in_r[0]), .aclk_en(in_r[1]),
        .port_addr(in_r[3:2]), .port_din(in_r[11:4]), .port_dout(port_dout),
        .port_rd(in_r[12]), .port_wr(in_r[13]),
        .audio_valid(audio_valid), .audio_l(audio_l), .audio_r(audio_r),
        .dsp_overrun(dsp_overrun)
    );

    always @(posedge clk) begin
        if (sh) in_r <= {in_r[12:0], si};
        out_r <= {port_dout, audio_valid, audio_l, audio_r, dsp_overrun};
        so    <= ^out_r;
    end
endmodule
