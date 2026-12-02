// snes_ext_rom — the console with its ROM outside, as a board with the
// cartridge in SDRAM builds it, for tests/snes.rs, which plays the
// memory on the `rom_*` port.
//
// `snes_ext_rom` is the console as the part is: a program that sets
// $420D gets six-master-clock ROM cycles. `snes_ext_rom_slow` is the
// same with FASTROM = 0, where it does not.
module snes_ext_rom #(
    parameter FASTROM = 1
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        hold,
    input  wire [11:0] joy1,
    input  wire [11:0] joy2,
    input  wire        cart_hirom,
    input  wire [21:0] cart_rom_mask,
    input  wire        cart_ram_en,
    input  wire [14:0] cart_ram_mask,
    output wire [21:0] rom_addr,
    output wire        rom_rd,
    input  wire [7:0]  rom_data,
    input  wire        rom_ready,
    output wire        rom_late,
    output wire        rom_quiet,
    output wire        vid_valid,
    output wire [8:0]  vid_x,
    output wire [8:0]  vid_y,
    output wire [14:0] vid_rgb,
    output wire        vid_hsync,
    output wire        vid_vsync,
    output wire        vid_frame,
    output wire        audio_valid,
    output wire        uart_tx,
    output wire        dbg_stopped
);
    snes_console #(
        .ROM_INTERNAL (0),
        .FASTROM      (FASTROM),
        .CLK_DIV      (8)
    ) u_console (
        .clk           (clk),
        .rst_n         (rst_n),
        .hold          (hold),
        .mclk_en       (),
        .joy1          (joy1),
        .joy2          (joy2),
        .cart_hirom    (cart_hirom),
        .cart_rom_mask (cart_rom_mask),
        .cart_ram_en   (cart_ram_en),
        .cart_ram_mask (cart_ram_mask),
        .rom_addr      (rom_addr),
        .rom_rd        (rom_rd),
        .rom_data      (rom_data),
        .rom_ready     (rom_ready),
        .rom_late      (rom_late),
        .rom_quiet     (rom_quiet),
        .save_addr     (15'd0),
        .save_we       (1'b0),
        .save_din      (8'h00),
        .save_dout     (),
        .save_dirty    (),
        .vid_valid     (vid_valid),
        .vid_x         (vid_x),
        .vid_y         (vid_y),
        .vid_rgb       (vid_rgb),
        .vid_hsync     (vid_hsync),
        .vid_vsync     (vid_vsync),
        .vid_hblank    (),
        .vid_vblank    (),
        .vid_frame     (vid_frame),
        .audio_valid   (audio_valid),
        .audio_l       (),
        .audio_r       (),
        .uart_tx       (uart_tx),
        .dbg_cycle     (),
        .dbg_sync      (),
        .dbg_dma       (),
        .dbg_refresh   (),
        .dbg_stopped   (dbg_stopped)
    );
endmodule

module snes_ext_rom_slow (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        hold,
    input  wire [11:0] joy1,
    input  wire [11:0] joy2,
    input  wire        cart_hirom,
    input  wire [21:0] cart_rom_mask,
    input  wire        cart_ram_en,
    input  wire [14:0] cart_ram_mask,
    output wire [21:0] rom_addr,
    output wire        rom_rd,
    input  wire [7:0]  rom_data,
    input  wire        rom_ready,
    output wire        rom_late,
    output wire        rom_quiet,
    output wire        vid_valid,
    output wire [8:0]  vid_x,
    output wire [8:0]  vid_y,
    output wire [14:0] vid_rgb,
    output wire        vid_hsync,
    output wire        vid_vsync,
    output wire        vid_frame,
    output wire        audio_valid,
    output wire        uart_tx,
    output wire        dbg_stopped
);
    snes_ext_rom #(
        .FASTROM (0)
    ) u_ext (
        .clk           (clk),
        .rst_n         (rst_n),
        .hold          (hold),
        .joy1          (joy1),
        .joy2          (joy2),
        .cart_hirom    (cart_hirom),
        .cart_rom_mask (cart_rom_mask),
        .cart_ram_en   (cart_ram_en),
        .cart_ram_mask (cart_ram_mask),
        .rom_addr      (rom_addr),
        .rom_rd        (rom_rd),
        .rom_data      (rom_data),
        .rom_ready     (rom_ready),
        .rom_late      (rom_late),
        .rom_quiet     (rom_quiet),
        .vid_valid     (vid_valid),
        .vid_x         (vid_x),
        .vid_y         (vid_y),
        .vid_rgb       (vid_rgb),
        .vid_hsync     (vid_hsync),
        .vid_vsync     (vid_vsync),
        .vid_frame     (vid_frame),
        .audio_valid   (audio_valid),
        .uart_tx       (uart_tx),
        .dbg_stopped   (dbg_stopped)
    );
endmodule
