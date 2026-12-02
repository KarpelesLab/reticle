// timing_harness — sdsp behind four pins, for a routed timing estimate.
// As `testdata/spc700/timing_harness.v`: the inputs are shifted in from
// one pin and the outputs registered and folded onto one, so that what is
// timed is the block's own paths and not a pad's.
//
// It computes nothing useful and is not a test of the block.
module timing_harness (
    input  wire clk,
    input  wire sh,
    input  wire si,
    output reg  so
);
    reg  [27:0] in_r;
    reg  [68:0] out_r;

    wire [15:0] mem_addr;
    wire        mem_rd, mem_wr;
    wire [7:0]  mem_wdata;
    wire [7:0]  reg_rdata;
    wire        audio_valid, busy, overrun;
    wire [15:0] audio_l, audio_r;

    sdsp u_dsp (
        .clk(clk), .rst_n(in_r[0]), .tick(in_r[1]), .stall(in_r[2]),
        .mem_addr(mem_addr), .mem_rd(mem_rd), .mem_wr(mem_wr),
        .mem_wdata(mem_wdata), .mem_rdata(in_r[10:3]),
        .reg_addr(in_r[17:11]), .reg_wdata(in_r[25:18]),
        .reg_wr(in_r[26]), .reg_rd(in_r[27]), .reg_rdata(reg_rdata),
        .audio_valid(audio_valid), .audio_l(audio_l), .audio_r(audio_r),
        .busy(busy), .overrun(overrun)
    );

    always @(posedge clk) begin
        if (sh) in_r <= {in_r[26:0], si};
        out_r <= {mem_addr, mem_rd, mem_wr, mem_wdata, reg_rdata, audio_valid,
                  audio_l, audio_r, busy, overrun};
        so    <= ^out_r;
    end
endmodule
