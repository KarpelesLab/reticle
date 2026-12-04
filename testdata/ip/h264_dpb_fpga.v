// h264_dpb_fpga -- `h264_dpb` behind four pins, for timing it alone: its
// 64 input bits shifted in from one pin, its 307 output bits registered
// (one of them twice, to fill the fold) and XORed out of another, as
// testdata/ip/h264_dec_fpga.v does for the whole decoder. The pins are testdata/ip/h264_dec_fpga.xdc's.
module h264_dpb_fpga (
    input  wire clk,
    input  wire rst_n,
    input  wire sin,
    output reg  sout
);
    reg  [63:0]  in_q;
    reg  [307:0] out_q;
    reg  [21:0]  fold;
    reg  [1:0]   rst_q;

    wire         in_ready, out_valid, map_valid, disp_valid, col_short;
    wire [31:0]  out_tok, out_tok_pic, disp_poc;
    wire [3:0]   frame_idx, disp_frame, col_frame;
    wire [63:0]  map_frames, map1_frames;
    wire [15:0]  map_used, map1_used;
    wire [12:0]  iw_data, dsf_data;
    wire [7:0]   status;

    h264_dpb dut (
        .clk(clk), .rst_n(rst_q[1]),
        .in_tok(in_q[31:0]), .in_valid(in_q[32]), .in_ready(in_ready),
        .out_tok(out_tok), .out_tok_pic(out_tok_pic), .out_valid(out_valid),
        .out_ready(in_q[33]),
        .frame_idx(frame_idx), .pic_done(in_q[34]),
        .map_frames(map_frames), .map_used(map_used),
        .map1_frames(map1_frames), .map1_used(map1_used), .map_valid(map_valid),
        .col_frame(col_frame), .col_short(col_short),
        .iw_addr(in_q[54:47]), .iw_data(iw_data),
        .dsf_addr(in_q[62:55]), .dsf_data(dsf_data), .col_miss(in_q[63]),
        .reorder_max(in_q[39:35]), .flush(in_q[40]),
        .disp_valid(disp_valid), .disp_ready(in_q[41]),
        .disp_frame(disp_frame), .disp_poc(disp_poc),
        .rel_valid(in_q[42]), .rel_frame(in_q[46:43]),
        .status(status)
    );

    integer i;
    always @(posedge clk) begin
        rst_q <= {rst_q[0], rst_n};
        in_q  <= {in_q[62:0], sin};
        out_q <= {in_ready, dsf_data, iw_data, col_short, col_frame, map1_used, map1_frames,
                  status, disp_poc, disp_frame, disp_valid, map_valid, map_used, map_frames,
                  frame_idx, out_valid, out_tok_pic, out_tok, in_ready};
        for (i = 0; i < 22; i = i + 1) fold[i] <= ^out_q[14 * i +: 14];
        sout <= ^fold;
    end
endmodule
