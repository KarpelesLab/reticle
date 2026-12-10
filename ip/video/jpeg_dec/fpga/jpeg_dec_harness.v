// jpeg_dec_harness — `jpeg_dec` behind four pins, for measuring it
// through `reticle fpga`; not part of the package's sources.
//
// The decoder has 58 input and 170 output bits, and as IO cells with pad
// delays they would say nothing about it. Here its inputs come out of a
// shift register fed from one pin and its outputs go into a register
// whose bits are XORed down to another — the shape of `gpu2d`'s timing
// harness (`ip/video/gpu2d/fpga/`) — so the build keeps all of the
// decoder and its timing is its own register-to-register paths.
//
// `REDUCED` defaults to 1, the larger build (the reduced transforms and
// `scale` included); `--param REDUCED=0` builds what `gpu2d` builds. TW,
// TH and NSLOT are the defaults.
module jpeg_dec_harness #(
    parameter REDUCED = 1
) (
    input  wire clk,
    input  wire rst_n,
    input  wire din,
    output reg  dout
);
    localparam NI = 8 + 1 + 1 + 2 + 2 + 2 + 32 + 2 + 1 + 1 + 4 + 2;
    localparam NO = 1 + 2 + 2 + 48 + 8 + 2 + 32 + 4 + 1 + 4 + 32 + 12 + 12 + 2 + 8;

    reg [NI-1:0] in_q;
    reg [NO-1:0] out_q;

    wire        in_ready, disp_valid;
    wire [1:0]  cmd_valid, cmd_we, wr_valid, disp_fmt;
    wire [47:0] cmd_addr;
    wire [7:0]  cmd_len, status;
    wire [31:0] wr_data, disp_poc;
    wire [3:0]  wr_be, disp_frame;
    wire [11:0] disp_w, disp_h;

    jpeg_dec #(.REDUCED(REDUCED)) u_dec (
        .clk        (clk),
        .rst_n      (rst_n),
        .in_byte    (in_q[7:0]),
        .in_valid   (in_q[8]),
        .in_last    (in_q[9]),
        .in_ready   (in_ready),
        .cmd_valid  (cmd_valid),
        .cmd_ready  (in_q[11:10]),
        .cmd_we     (cmd_we),
        .cmd_addr   (cmd_addr),
        .cmd_len    (cmd_len),
        .wr_valid   (wr_valid),
        .wr_ready   (in_q[13:12]),
        .wr_data    (wr_data),
        .wr_be      (wr_be),
        .rd_valid   (in_q[15:14]),
        .rd_data    (in_q[47:16]),
        .rd_last    (in_q[49:48]),
        .disp_valid (disp_valid),
        .disp_ready (in_q[50]),
        .disp_frame (disp_frame),
        .disp_poc   (disp_poc),
        .disp_w     (disp_w),
        .disp_h     (disp_h),
        .disp_fmt   (disp_fmt),
        .rel_valid  (in_q[51]),
        .rel_frame  (in_q[55:52]),
        .status     (status),
        .scale      (in_q[57:56])
    );

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            in_q  <= {NI{1'b0}};
            out_q <= {NO{1'b0}};
            dout  <= 1'b0;
        end else begin
            in_q  <= {in_q[NI-2:0], din};
            out_q <= {status, disp_fmt, disp_h, disp_w, disp_poc, disp_frame, disp_valid,
                      wr_be, wr_data, wr_valid, cmd_len, cmd_addr, cmd_we, cmd_valid, in_ready};
            dout  <= ^out_q;
        end
    end
endmodule
