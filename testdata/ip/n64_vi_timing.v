// n64_vi_timing — n64_vi behind four pins, for a routed timing estimate.
//
// The VI has 167 port bits, and inside a console every one of them is a
// register a few tiles away. Routed to pads instead, the pad delays
// would be most of the estimate and none of the VI. So the 75 inputs
// are shifted in from one pin, the 92 outputs are registered and folded
// onto one, and the paths the timer sees are the VI's own.
//
// ip/video/n64_vi/README.md has the figure and the command. It computes
// nothing useful and is not a test of the VI.
module n64_vi_timing (
    input  wire clk,
    input  wire sh,
    input  wire si,
    output reg  so
);
    reg  [74:0] in_r;
    reg  [91:0] out_r;

    wire        reg_ready, irq, cmd_valid, cmd_nine;
    wire [31:0] reg_rdata;
    wire [21:0] cmd_addr;
    wire [3:0]  cmd_len;
    wire        vid_valid, vid_hsync, vid_vsync, vid_frame, vid_field, late;
    wire [7:0]  vid_r, vid_g, vid_b;

    n64_vi u_vi (
        .clk(clk), .rst_n(in_r[0]), .vclk_en(in_r[1]),
        .reg_req(in_r[2]), .reg_we(in_r[3]), .reg_addr(in_r[21:4]),
        .reg_wdata(in_r[53:22]), .reg_ready(reg_ready), .reg_rdata(reg_rdata),
        .irq(irq),
        .cmd_valid(cmd_valid), .cmd_ready(in_r[54]),
        .cmd_addr(cmd_addr), .cmd_len(cmd_len), .cmd_nine(cmd_nine),
        .rd_valid(in_r[55]), .rd_data(in_r[73:56]), .rd_last(in_r[74]),
        .vid_valid(vid_valid), .vid_r(vid_r), .vid_g(vid_g), .vid_b(vid_b),
        .vid_hsync(vid_hsync), .vid_vsync(vid_vsync), .vid_frame(vid_frame),
        .vid_field(vid_field), .late(late)
    );

    always @(posedge clk) begin
        if (sh) in_r <= {in_r[73:0], si};
        out_r <= {reg_ready, reg_rdata, irq, cmd_valid, cmd_addr, cmd_len,
                  cmd_nine, vid_valid, vid_r, vid_g, vid_b, vid_hsync,
                  vid_vsync, vid_frame, vid_field, late};
        so    <= ^out_r;
    end
endmodule
