// h264_mvpred_fpga -- `h264_mvpred` behind four pins, for timing it
// alone: its 44 input bits shifted in from one pin, its 34 output bits
// registered and XORed out of another, as testdata/ip/h264_dpb_fpga.v
// does for `h264_dpb`. The pins are testdata/ip/h264_dec_fpga.xdc's.
module h264_mvpred_fpga (
    input  wire clk,
    input  wire rst_n,
    input  wire sin,
    output reg  sout
);
    reg  [43:0] in_q;
    reg  [33:0] out_q;
    reg  [1:0]  rst_q;

    wire        in_ready, out_valid;
    wire [31:0] out_tok;

    h264_mvpred dut (
        .clk(clk), .rst_n(rst_q[1]),
        .in_tok(in_q[31:0]), .in_valid(in_q[32]), .in_ready(in_ready),
        .out_tok(out_tok), .out_valid(out_valid), .out_ready(in_q[33]),
        .frame_idx(in_q[37:34]), .map_valid(in_q[38]),
        .col_frame(in_q[42:39]), .col_short(in_q[43])
    );

    always @(posedge clk) begin
        rst_q <= {rst_q[0], rst_n};
        in_q  <= {in_q[42:0], sin};
        out_q <= {out_valid, out_tok, in_ready};
        sout  <= ^out_q;
    end
endmodule
