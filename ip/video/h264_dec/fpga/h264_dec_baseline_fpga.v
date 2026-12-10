// h264_dec_baseline_fpga -- `h264_dec`'s Constrained Baseline build behind
// four pins, for timing it: testdata/ip/h264_dec_fpga.v with the six tools
// left out and one PPS id (README.md, "Builds without some tools").
//
// The decoder has two hundred ports and no board yet to give them balls,
// so this shifts its 56 input bits in from one pin and XORs its 144
// output bits, registered, out of another. Every input of the decoder
// then comes from a flip-flop and every output goes to one, which is how
// its neighbours will meet it (a FIFO of bytes in front, `sdram_burst`'s
// registered port behind), and the estimate times the decoder's own
// register-to-register paths. It decodes nothing useful: it is a design
// that keeps all of `h264_dec`.
//
// `ip/video/h264_dec/README.md`, *The fourth round*, has the command and
// what it measured.
module h264_dec_baseline_fpga (
    input  wire clk,
    input  wire rst_n,
    input  wire sin,
    output reg  sout
);
    reg  [55:0]  in_q;
    reg  [143:0] out_q;
    reg  [8:0]   fold;
    reg  [1:0]   rst_q;
    wire         rst_s = rst_q[1];

    wire         in_ready;
    wire [1:0]   cmd_valid, cmd_we, wr_valid;
    wire [47:0]  cmd_addr;
    wire [7:0]   cmd_len;
    wire [31:0]  wr_data;
    wire [3:0]   wr_be;
    wire         disp_valid;
    wire [3:0]   disp_frame;
    wire [31:0]  disp_poc;
    wire [7:0]   status;

    h264_dec #(
        .EN_CABAC(0), .EN_B(0), .EN_8X8(0), .EN_WP(0), .EN_SCALING(0), .EN_POC1(0),
        .PPS_IDS(1)
    ) dut (
        .clk(clk), .rst_n(rst_s),
        .in_byte(in_q[7:0]), .in_valid(in_q[8]), .in_last(in_q[9]), .in_ready(in_ready),
        .cmd_valid(cmd_valid), .cmd_ready(in_q[11:10]), .cmd_we(cmd_we),
        .cmd_addr(cmd_addr), .cmd_len(cmd_len),
        .wr_valid(wr_valid), .wr_ready(in_q[13:12]), .wr_data(wr_data), .wr_be(wr_be),
        .rd_valid(in_q[15:14]), .rd_data(in_q[47:16]), .rd_last(in_q[49:48]),
        .disp_valid(disp_valid), .disp_ready(in_q[50]),
        .disp_frame(disp_frame), .disp_poc(disp_poc),
        .rel_valid(in_q[51]), .rel_frame(in_q[55:52]),
        .status(status)
    );

    integer i;
    always @(posedge clk) begin
        rst_q <= {rst_q[0], rst_n};
        in_q  <= {in_q[54:0], sin};
        out_q <= {status, disp_poc, disp_frame, disp_valid, wr_be, wr_data, wr_valid,
                  cmd_len, cmd_addr, cmd_we, cmd_valid, in_ready};
        for (i = 0; i < 9; i = i + 1) fold[i] <= ^out_q[16 * i +: 16];
        sout <= ^fold;
    end
endmodule
