// h264_inter_fpga -- `h264_inter` behind four pins, for timing it alone:
// its 119 input bits shifted in from one pin, its 84 output bits
// registered and XORed out of another, as testdata/ip/h264_dpb_fpga.v
// does for `h264_dpb`. The pins are testdata/ip/h264_dec_fpga.xdc's.
module h264_inter_fpga (
    input  wire clk,
    input  wire rst_n,
    input  wire sin,
    output reg  sout
);
    reg  [118:0] in_q;
    reg  [83:0]  out_q;
    reg  [11:0]  fold;
    reg  [1:0]   rst_q;

    wire         tok_ready, map_ready, cmd_valid, cmd_we, wr_valid, pred_valid;
    wire [23:0]  cmd_addr;
    wire [3:0]   cmd_len;
    wire [15:0]  wr_data;
    wire [1:0]   wr_be;
    wire [31:0]  pred_data;

    h264_inter dut (
        .clk(clk), .rst_n(rst_q[1]),
        .tok(in_q[31:0]), .tok_valid(in_q[32]), .tok_ready(tok_ready),
        .map_frames(in_q[96:33]), .map_valid(in_q[97]), .map_ready(map_ready),
        .cmd_valid(cmd_valid), .cmd_ready(in_q[98]), .cmd_we(cmd_we),
        .cmd_addr(cmd_addr), .cmd_len(cmd_len),
        .wr_valid(wr_valid), .wr_ready(in_q[99]), .wr_data(wr_data), .wr_be(wr_be),
        .rd_valid(in_q[100]), .rd_data(in_q[116:101]), .rd_last(in_q[117]),
        .pred_data(pred_data), .pred_valid(pred_valid), .pred_ready(in_q[118])
    );

    integer i;
    always @(posedge clk) begin
        rst_q <= {rst_q[0], rst_n};
        in_q  <= {in_q[117:0], sin};
        out_q <= {pred_valid, pred_data, wr_be, wr_data, wr_valid, cmd_len, cmd_addr,
                  cmd_we, cmd_valid, map_ready, tok_ready};
        for (i = 0; i < 12; i = i + 1) fold[i] <= ^out_q[7 * i +: 7];
        sout <= ^fold;
    end
endmodule
