// XC7A100T bring-up with a W9825G6KH x16 and no external ROM loader.
// The board supplies global clocks at 62.5 and 200 MHz, holds rst_n low
// through clock startup and assigns the pads. See ../BRINGUP.md.
module n64_bringup_xc7 (
    input  wire        clk,
    input  wire        clk_ref,
    input  wire        rst_n,
    output wire        sdram_clk,
    output wire        sdram_cke,
    output wire        sdram_cs_n,
    output wire        sdram_ras_n,
    output wire        sdram_cas_n,
    output wire        sdram_we_n,
    output wire [1:0]  sdram_ba,
    output wire [12:0] sdram_a,
    output wire [1:0]  sdram_dqm,
    inout  wire [15:0] sdram_dq,
    output wire        ready,
    output wire        loaded,
    output wire        passed,
    output wire        failed,
    output wire        vid_valid,
    output wire [7:0]  vid_r,
    output wire [7:0]  vid_g,
    output wire [7:0]  vid_b,
    output wire        vid_hsync,
    output wire        vid_vsync,
    output wire        vid_frame
);
    wire        cke, cs_n, ras_n, cas_n, we_n, dq_oe, dly_ld, dly_rdy;
    wire [1:0]  ba, dqm;
    wire [12:0] a;
    wire [15:0] dq_o, dq_rise, dq_fall;
    wire [4:0]  dly_tap;

    // Stretch reset after clock lock, then sample IDELAYCTRL readiness
    // in the console domain. Delay calibration precedes memory training.
    reg [4:0] ref_reset;
    always @(posedge clk_ref or negedge rst_n) begin
        if (!rst_n) ref_reset <= 5'd0;
        else if (!ref_reset[4]) ref_reset <= ref_reset + 5'd1;
    end
    (* ASYNC_REG = "TRUE" *) reg [1:0] sync_ready;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) sync_ready <= 2'b00;
        else sync_ready <= {sync_ready[0], dly_rdy};
    end
    wire run_n = sync_ready[1];

    sdram_phy_xc7 phy (
        .clk(clk), .clk_ref(clk_ref), .ref_rst(!ref_reset[4]), .dly_rdy(dly_rdy),
        .cke(cke), .cs_n(cs_n), .ras_n(ras_n), .cas_n(cas_n), .we_n(we_n),
        .ba(ba), .a(a), .dqm(dqm), .dq_o(dq_o), .dq_oe(dq_oe),
        .dly_tap(dly_tap), .dly_ld(dly_ld), .dq_rise(dq_rise), .dq_fall(dq_fall),
        .sdram_clk(sdram_clk), .sdram_cke(sdram_cke), .sdram_cs_n(sdram_cs_n),
        .sdram_ras_n(sdram_ras_n), .sdram_cas_n(sdram_cas_n), .sdram_we_n(sdram_we_n),
        .sdram_ba(sdram_ba), .sdram_a(sdram_a), .sdram_dqm(sdram_dqm), .sdram_dq(sdram_dq)
    );

    wire        hold, ld_valid, ld_ready, text_valid, init_done, cal_ok;
    wire [7:0]  text_data;
    wire [23:0] ld_addr;
    wire [15:0] ld_data;
    assign ready = init_done && cal_ok;

    n64_bringup test_cart (
        .clk(clk), .rst_n(run_n), .sdram_ready(init_done), .sdram_cal_ok(cal_ok),
        .hold(hold), .ld_valid(ld_valid), .ld_ready(ld_ready),
        .ld_addr(ld_addr), .ld_data(ld_data),
        .text_valid(text_valid), .text_data(text_data),
        .vid_valid(vid_valid), .vid_r(vid_r), .vid_g(vid_g), .vid_b(vid_b),
        .loaded(loaded), .passed(passed), .failed(failed)
    );

    n64_console console (
        .clk(clk), .rst_n(run_n), .hold(hold), .pause(1'b0),
        .tv_type(2'd1), .cic_seed(8'h3F), .boot_ipl3(1'b1),
        .sdram_cke(cke), .sdram_cs_n(cs_n), .sdram_ras_n(ras_n),
        .sdram_cas_n(cas_n), .sdram_we_n(we_n), .sdram_ba(ba), .sdram_a(a),
        .sdram_dqm(dqm), .sdram_dq_o(dq_o), .sdram_dq_oe(dq_oe),
        .dq_rise(dq_rise), .dq_fall(dq_fall), .dly_tap(dly_tap), .dly_ld(dly_ld),
        .sdram_ready(init_done), .sdram_cal_ok(cal_ok),
        .ld_valid(ld_valid), .ld_ready(ld_ready), .ld_addr(ld_addr), .ld_data(ld_data),
        .text_valid(text_valid), .text_data(text_data), .text_ready(1'b1),
        .vid_valid(vid_valid), .vid_r(vid_r), .vid_g(vid_g), .vid_b(vid_b),
        .vid_hsync(vid_hsync), .vid_vsync(vid_vsync), .vid_frame(vid_frame),
        .pad_present(1'b0), .pad_buttons(16'd0), .pad_x(8'd0), .pad_y(8'd0),
        .pad2_present(1'b0), .pad2_buttons(16'd0), .pad2_x(8'd0), .pad2_y(8'd0),
        .reset_btn(1'b0), .rom_base_lba(32'd0), .rom_blocks(20'd0),
        .sd_cmd_i(1'b1), .sd_dat_i(4'hF),
        .blk_ack(1'b0), .blk_wready(1'b0), .blk_rdata(8'd0), .blk_rvalid(1'b0),
        .blk_done(1'b0), .blk_err(1'b0),
        .ss_we(1'b0), .ss_i(10922'd0), .ss_mem_sel(4'd0),
        .ss_mem_addr(11'd0), .ss_mem_we(1'b0), .ss_mem_wd(128'd0)
    );
endmodule
