// A seven-pin harness that times `frame_scanout` by itself: each clock
// domain's inputs are shifted in from a pin of that domain and its
// outputs, registered, are XORed onto another, so the routed estimate is
// of the block's own register to register paths in each domain.
// ip/video/frame_scanout/README.md, "Resources and timing", has the
// command.
module frame_scanout_timing (
    input  wire clk,
    input  wire pix_clk,
    input  wire rst_n,
    input  wire din,
    input  wire pix_din,
    output reg  dout,
    output reg  pix_dout
);
    reg [68:0] sh;
    always @(posedge clk)
        sh <= {sh[67:0], din};

    reg [25:0] psh;
    always @(posedge pix_clk)
        psh <= {psh[24:0], pix_din};

    wire        flip, disp_on, late, cmd_valid, cmd_we;
    wire [4:0]  disp_slot;
    wire [23:0] cmd_addr;
    wire [3:0]  cmd_len;
    wire [7:0]  r, g, b;

    frame_scanout u_dut (
        .clk (clk), .rst_n (rst_n),
        .enable (sh[0]), .slot (sh[5:1]),
        .pic_w (sh[16:6]), .pic_h (sh[27:17]),
        .crop_x (sh[38:28]), .crop_y (sh[49:39]),
        .flip (flip), .disp_slot (disp_slot), .disp_on (disp_on), .late (late),
        .cmd_valid (cmd_valid), .cmd_ready (sh[50]), .cmd_we (cmd_we),
        .cmd_addr (cmd_addr), .cmd_len (cmd_len),
        .rd_valid (sh[51]), .rd_data (sh[67:52]), .rd_last (sh[68]),
        .pix_clk (pix_clk), .pix_rst_n (rst_n),
        .pix_en (psh[0]), .de (psh[1]), .x (psh[13:2]), .y (psh[25:14]),
        .r (r), .g (g), .b (b)
    );

    reg [37:0] seen;
    always @(posedge clk) begin
        seen <= {flip, disp_on, late, cmd_valid, cmd_we, disp_slot, cmd_addr, cmd_len};
        dout <= ^seen;
    end

    reg [23:0] pix_seen;
    always @(posedge pix_clk) begin
        pix_seen <= {r, g, b};
        pix_dout <= ^pix_seen;
    end
endmodule
