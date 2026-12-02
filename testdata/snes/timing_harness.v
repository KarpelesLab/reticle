// timing_harness — the whole console behind four pins, for a routed
// timing estimate.
//
// As `testdata/w65c816/timing_harness.v`: the console's inputs are
// shifted in from one pin and its outputs registered and folded onto
// another, so that what is timed is the console and not a pad. The ROM
// is outside, as a board builds it, and its byte comes from a register
// of the harness.
//
// **A quarter of the work RAM and a sixteenth of the battery RAM.** The
// console as a board builds it holds 72 RAMB36E1 and this repository's
// place and route offers 45 on this part (the part has 135), so the
// harness asks for 32 KiB of work RAM and 2 KiB of battery RAM: 41. The
// logic is the console's. What differs is two bits of one address and
// the multiplexer behind the work RAM's blocks, which with four blocks
// to a bit is a level this harness does not have.
//
// It computes nothing useful and is not a test of the console.
module timing_harness (
    input  wire clk,
    input  wire sh,
    input  wire si,
    output reg  so
);
    reg  [73:0]  in_r;
    reg  [118:0] out_r;

    wire        mclk_en, vid_valid, vid_hsync, vid_vsync, vid_hblank,
                vid_vblank, vid_frame, audio_valid, rom_rd, rom_late,
                uart_tx, dbg_cycle, dbg_sync, dbg_dma, dbg_refresh,
                dbg_stopped, rom_quiet, save_dirty;
    wire [7:0]  save_dout;
    wire [8:0]  vid_x, vid_y;
    wire [14:0] vid_rgb;
    wire [15:0] audio_l, audio_r;
    wire [21:0] rom_addr;

    snes_console #(
        .ROM_INTERNAL (0),
        .WRAM_BYTES   (32768),
        .SRAM_BYTES   (2048),
        .ACLK_INC     (412317)
    ) u_console (
        .clk(clk), .rst_n(in_r[0]), .hold(in_r[1]), .mclk_en(mclk_en),
        .joy1(in_r[13:2]), .joy2(in_r[25:14]),
        .cart_hirom(in_r[26]), .cart_rom_mask(in_r[48:27]),
        .cart_ram_en(in_r[49]), .cart_ram_mask(in_r[64:50]),
        .rom_addr(rom_addr), .rom_rd(rom_rd), .rom_data(in_r[72:65]),
        .rom_ready(in_r[73]), .rom_late(rom_late), .rom_quiet(rom_quiet),
        .save_addr(in_r[41:27]), .save_we(in_r[2]), .save_din(in_r[72:65]),
        .save_dout(save_dout), .save_dirty(save_dirty),
        .vid_valid(vid_valid), .vid_x(vid_x), .vid_y(vid_y), .vid_rgb(vid_rgb),
        .vid_hsync(vid_hsync), .vid_vsync(vid_vsync),
        .vid_hblank(vid_hblank), .vid_vblank(vid_vblank), .vid_frame(vid_frame),
        .audio_valid(audio_valid), .audio_l(audio_l), .audio_r(audio_r),
        .uart_tx(uart_tx),
        .dbg_cycle(dbg_cycle), .dbg_sync(dbg_sync), .dbg_dma(dbg_dma),
        .dbg_refresh(dbg_refresh), .dbg_stopped(dbg_stopped)
    );

    always @(posedge clk) begin
        if (sh) in_r <= {in_r[72:0], si};
        out_r <= {rom_addr, vid_rgb, vid_x, vid_y, audio_l, audio_r,
                  mclk_en, vid_valid, vid_hsync, vid_vsync, vid_hblank,
                  vid_vblank, vid_frame, audio_valid, rom_rd, rom_late,
                  uart_tx, dbg_cycle, dbg_sync, dbg_dma, dbg_refresh,
                  dbg_stopped, rom_quiet, save_dirty, save_dout, 6'd0};
        so    <= ^out_r;
    end
endmodule
