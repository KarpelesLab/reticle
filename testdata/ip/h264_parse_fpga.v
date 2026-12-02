// h264_parse_fpga -- `h264_parse` behind four pins, for timing it alone:
// its 11 input bits shifted in from one pin, its 34 output bits
// registered and XORed out of another, as testdata/ip/h264_dpb_fpga.v
// does for `h264_dpb`. The pins are testdata/ip/h264_dec_fpga.xdc's.
module h264_parse_fpga (
    input  wire clk,
    input  wire rst_n,
    input  wire sin,
    output reg  sout
);
    reg  [10:0] in_q;
    reg  [34:0] out_q;
    reg  [4:0]  fold;
    reg  [1:0]  rst_q;

    wire        in_ready, tok_valid;
    wire [31:0] tok;

    h264_parse dut (
        .clk(clk), .rst_n(rst_q[1]),
        .in_byte(in_q[7:0]), .in_valid(in_q[8]), .in_last(in_q[9]), .in_ready(in_ready),
        .tok(tok), .tok_valid(tok_valid), .tok_ready(in_q[10])
    );

    integer i;
    always @(posedge clk) begin
        rst_q <= {rst_q[0], rst_n};
        in_q  <= {in_q[9:0], sin};
        out_q <= {1'b0, tok, tok_valid, in_ready};
        for (i = 0; i < 5; i = i + 1) fold[i] <= ^out_q[7 * i +: 7];
        sout <= ^fold;
    end
endmodule
