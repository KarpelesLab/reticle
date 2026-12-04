// h264_mvpred_fpga -- `h264_mvpred` behind four pins, for timing it
// alone: its 201 input bits shifted in from one pin, its 43 output bits
// registered and XORed out of another, as testdata/ip/h264_dpb_fpga.v
// does for `h264_dpb`. The pins are testdata/ip/h264_dec_fpga.xdc's.
module h264_mvpred_fpga (
    input  wire clk,
    input  wire rst_n,
    input  wire sin,
    output reg  sout
);
    reg  [200:0] in_q;
    reg  [42:0]  out_q;
    reg  [1:0]   rst_q;

    wire        in_ready, out_valid, col_miss;
    wire [31:0] out_tok;
    wire [7:0]  dsf_addr;

    h264_mvpred dut (
        .clk(clk), .rst_n(rst_q[1]),
        .in_tok(in_q[31:0]), .in_valid(in_q[32]), .in_ready(in_ready),
        .out_tok(out_tok), .out_valid(out_valid), .out_ready(in_q[33]),
        .frame_idx(in_q[37:34]), .map_valid(in_q[38]),
        .col_frame(in_q[42:39]), .col_short(in_q[43]),
        .map_frames(in_q[107:44]), .map1_frames(in_q[171:108]),
        .map_used(in_q[187:172]), .dsf_addr(dsf_addr), .dsf_data(in_q[200:188]),
        .col_miss(col_miss)
    );

    always @(posedge clk) begin
        rst_q <= {rst_q[0], rst_n};
        in_q  <= {in_q[199:0], sin};
        out_q <= {col_miss, dsf_addr, out_valid, out_tok, in_ready};
        sout  <= ^out_q;
    end
endmodule
