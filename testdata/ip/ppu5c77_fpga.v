// ppu5c77_fpga -- `ppu5c77` behind four pins, for timing it alone: its 18
// input bits shifted in from one pin, its 67 output bits registered and
// XORed out of another, as testdata/ip/h264_dec_fpga.v does for the
// decoder. Routed bare the unit would be timed mostly through 86 pads.
module ppu5c77_fpga (
    input  wire clk,
    input  wire rst_n,
    input  wire sin,
    output reg  sout
);
    reg  [17:0] in_q;
    reg  [65:0] out_q;
    reg  [10:0] fold;
    reg  [1:0]  rst_q;

    wire [7:0]  b_dout;
    wire        b_oe, hblank, vblank, field, dot_long, interlace, pix_valid, hires;
    wire [8:0]  h, v, pix_x, pix_y;
    wire [14:0] pix_rgb;

    ppu5c77 dut (
        .clk(clk), .rst_n(rst_q[1]),
        .dot_en(in_q[0]),
        .b_addr(in_q[6:1]), .b_din(in_q[14:7]), .b_dout(b_dout), .b_oe(b_oe),
        .b_rd(in_q[15]), .b_wr(in_q[16]), .wrio7(in_q[17]),
        .h(h), .v(v), .hblank(hblank), .vblank(vblank), .field(field),
        .dot_long(dot_long), .interlace(interlace),
        .pix_valid(pix_valid), .pix_x(pix_x), .pix_y(pix_y), .pix_rgb(pix_rgb),
        .hires(hires)
    );

    integer i;
    always @(posedge clk) begin
        rst_q <= {rst_q[0], rst_n};
        in_q  <= {in_q[16:0], sin};
        out_q <= {hires ^ interlace, pix_rgb, pix_y, pix_x, pix_valid, dot_long, field, vblank, hblank,
                  v, h, b_oe, b_dout};
        for (i = 0; i < 11; i = i + 1) fold[i] <= ^out_q[6 * i +: 6];
        sout <= ^fold;
    end
endmodule
