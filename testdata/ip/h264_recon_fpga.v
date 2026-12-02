// h264_recon_fpga -- `h264_recon` behind four pins, for timing it alone:
// its 91 input bits shifted in from one pin, its 52 output bits (and
// the last input bit) registered and XORed out of another, as testdata/ip/h264_dpb_fpga.v
// does for `h264_dpb`. The pins are testdata/ip/h264_dec_fpga.xdc's.
module h264_recon_fpga (
    input  wire clk,
    input  wire rst_n,
    input  wire sin,
    output reg  sout
);
    reg  [90:0] in_q;
    reg  [55:0] out_q;
    reg  [7:0]  fold;
    reg  [1:0]  rst_q;

    wire        tok_ready, pred_ready, pic_done, cmd_valid, cmd_we, wr_valid;
    wire [23:0] cmd_addr;
    wire [3:0]  cmd_len;
    wire [15:0] wr_data;
    wire [1:0]  wr_be;

    h264_recon dut (
        .clk(clk), .rst_n(rst_q[1]),
        .tok_valid(in_q[32]), .tok_ready(tok_ready), .tok(in_q[31:0]),
        .pred_valid(in_q[33]), .pred_ready(pred_ready), .pred_data(in_q[65:34]),
        .frame_idx(in_q[69:66]), .pic_done(pic_done),
        .cmd_valid(cmd_valid), .cmd_ready(in_q[70]), .cmd_we(cmd_we),
        .cmd_addr(cmd_addr), .cmd_len(cmd_len),
        .wr_valid(wr_valid), .wr_ready(in_q[71]), .wr_data(wr_data), .wr_be(wr_be),
        .rd_valid(in_q[72]), .rd_data(in_q[88:73]), .rd_last(in_q[89])
    );

    integer i;
    always @(posedge clk) begin
        rst_q <= {rst_q[0], rst_n};
        in_q  <= {in_q[89:0], sin};
        out_q <= {3'd0, in_q[90], wr_be, wr_data, wr_valid, cmd_len, cmd_addr, cmd_we, cmd_valid,
                  pic_done, pred_ready, tok_ready};
        for (i = 0; i < 8; i = i + 1) fold[i] <= ^out_q[7 * i +: 7];
        sout <= ^fold;
    end
endmodule
