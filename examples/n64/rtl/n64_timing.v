// n64_timing — `n64_console` behind four pins, for a timing estimate.
//
// What it does
//   The console has some 240 signals at its edge and no board to give
//   them pins. This puts every input on a shift register fed from one
//   pin and folds every output, registered, into one pin, so that the
//   flow can place and route the console whole and time the paths
//   *between its own registers* without a pinout deciding the answer.
//   board/timing.rcf has the four pins and the clock; README.md has the
//   command and what the estimate was.
//
// What it does not do
//   Work. Nothing useful comes out of `dout`, the SDRAM it talks to is
//   a shift register, and no program runs. It exists to be timed.
module n64_timing #(
    // The console's: 1 with the processor's caches, 0 without.
    parameter CACHE = 1,
    // The console's: 1 instantiates `n64_rdp` (the deployed console), 0
    // leaves it out. At the default 1 the RDP's sources must be on the
    // command line; at 0 they need not be. See README.md §Timing.
    parameter RDP = 1
) (
    input  wire clk,
    input  wire rst_n,
    input  wire din,
    output reg  dout
);
    // Every input of the console, in the order of the concatenation
    // below.
    localparam NI = 1 + 1 + 2 + 8 + 16 + 16 + 1 + 24 + 16 + 1 + 1 + 16 + 8 + 8;

    reg  [NI-1:0] in_q;
    always @(posedge clk) in_q <= {in_q[NI-2:0], din};

    wire        hold, boot_ipl3, ld_valid, text_ready, pad_present;
    wire [1:0]  tv_type;
    wire [7:0]  cic_seed, pad_x, pad_y;
    wire [15:0] dq_rise, dq_fall, ld_data, pad_buttons;
    wire [23:0] ld_addr;
    assign {hold, boot_ipl3, tv_type, cic_seed, dq_rise, dq_fall, ld_valid, ld_addr,
            ld_data, text_ready, pad_present, pad_buttons, pad_x, pad_y} = in_q;

    wire        sdram_cke, sdram_cs_n, sdram_ras_n, sdram_cas_n, sdram_we_n;
    wire [1:0]  sdram_ba, sdram_dqm;
    wire [12:0] sdram_a;
    wire [15:0] sdram_dq_o, aud_l, aud_r;
    wire        sdram_dq_oe, dly_ld, sdram_ready, sdram_cal_ok, ld_ready;
    wire [4:0]  dly_tap;
    wire        text_valid, vid_valid, vid_hsync, vid_vsync, vid_frame, vid_field, aud_valid;
    wire [7:0]  text_data, vid_r, vid_g, vid_b;

    n64_console #(.CACHE(CACHE), .RDP(RDP)) console (
        .clk(clk), .rst_n(rst_n), .hold(hold),
        .tv_type(tv_type), .cic_seed(cic_seed), .boot_ipl3(boot_ipl3),
        .sdram_cke(sdram_cke), .sdram_cs_n(sdram_cs_n),
        .sdram_ras_n(sdram_ras_n), .sdram_cas_n(sdram_cas_n),
        .sdram_we_n(sdram_we_n), .sdram_ba(sdram_ba), .sdram_a(sdram_a),
        .sdram_dqm(sdram_dqm), .sdram_dq_o(sdram_dq_o),
        .sdram_dq_oe(sdram_dq_oe), .dq_rise(dq_rise), .dq_fall(dq_fall),
        .dly_tap(dly_tap), .dly_ld(dly_ld),
        .sdram_ready(sdram_ready), .sdram_cal_ok(sdram_cal_ok),
        .ld_valid(ld_valid), .ld_ready(ld_ready),
        .ld_addr(ld_addr), .ld_data(ld_data),
        .text_valid(text_valid), .text_data(text_data), .text_ready(text_ready),
        .vid_valid(vid_valid), .vid_r(vid_r), .vid_g(vid_g), .vid_b(vid_b),
        .vid_hsync(vid_hsync), .vid_vsync(vid_vsync), .vid_frame(vid_frame),
        .vid_field(vid_field),
        .aud_valid(aud_valid), .aud_l(aud_l), .aud_r(aud_r),
        .pad_present(pad_present), .pad_buttons(pad_buttons),
        .pad_x(pad_x), .pad_y(pad_y)
    );

    wire [118:0] outs = {vid_field, vid_frame, sdram_cke, sdram_cs_n, sdram_ras_n, sdram_cas_n,
                         sdram_we_n, sdram_ba, sdram_a, sdram_dqm,
                         sdram_dq_o, sdram_dq_oe, dly_tap, dly_ld,
                         sdram_ready, sdram_cal_ok, ld_ready, text_valid,
                         text_data, vid_valid, vid_hsync, vid_vsync,
                         vid_r, vid_g, vid_b, aud_valid, aud_l, aud_r};

    reg [118:0] out_q;
    always @(posedge clk) begin
        out_q <= outs;
        dout  <= ^out_q;
    end
endmodule
