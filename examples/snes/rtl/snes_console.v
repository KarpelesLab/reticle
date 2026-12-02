// snes_console — a Super Nintendo compatible console, without a board.
//
// `docs/snes.md` is the plan. This puts its packages together:
// `snes_main` (the processor chip `cpu5a22`, work RAM, the cartridge,
// the controllers, the bus B decoder), the picture unit `ppu5c77` and
// the sound module `snes_apu`. What each of those does and does not do
// yet is in its own README; this file adds the two enables they run on,
// the reset, and the outputs a board wants.
//
// It is **board-neutral**. No pin, no PLL, no frame buffer, no scaling,
// no audio converter: a board top gives it a clock, takes
// pixels and samples, and hands it controller state as wires. The board
// this is written for (an XC7A100T-FGG484 with a W9825G6KH) has its top
// in another repository.
//
// The clock
//   One clock, of **four times the master clock**: 85.909 MHz for an
//   NTSC machine (21.477 MHz x 4). The console divides it by MCLK_DIV
//   itself and `mclk_en`, an output, is high on the clocks that are
//   master clocks. Four is the *least* MCLK_DIV can be and the frequency
//   is not otherwise special:
//
//     * the picture unit needs sixteen clocks to a dot, and a dot is
//       four master clocks;
//     * everything in the console counts master clocks, not clocks, so
//       a clock that is not 85.909 MHz gives a console that much faster
//       or slower and nothing else;
//     * the sound module runs on `aclk_en`, 2.048 MHz made from the
//       clock by a phase accumulator. ACLK_INC = 2^24 x 2.048 MHz /
//       (the clock's frequency), so a different clock keeps the sound's
//       pitch right by changing that one number;
//     * CLK_DIV is the TEST serial port's bit time in clocks.
//
// Reset, and `hold`
//   `rst_n` low resets everything. `hold` high does the same from
//   inside — the processor, the picture unit and the sound module are
//   all kept in reset until the clock after it falls — and is what a
//   board raises while it is still filling the cartridge's memory.
//   Work RAM, VRAM and the sound RAM are not cleared by either, and
//   while the console is held its battery RAM is the board's to read
//   and write, through `save_*`.
//
// Video
//   `vid_valid` is high for one clock for each pixel, with its place
//   `vid_x` (0-255), `vid_y` (0-223, or 0-238 with overscan) and its
//   colour `vid_rgb` — fifteen bits as the machine has them, {blue,
//   green, red}, five each. **Take all three at `vid_valid`**: a pixel
//   comes out some clocks after the dot it belongs to (fifteen today,
//   twenty in the picture unit's next version), which is into the next
//   dot. 256 a line on dots 22-277, one every sixteen clocks.
//
//   `vid_hblank` and `vid_vblank` are the machine's own blanking flags
//   ($4212), and `vid_frame` is one clock at the start of dot 0 of line
//   0. `vid_hsync` and `vid_vsync` are **this console's choice, not the
//   part's**: nothing public says where the part's composite sync falls
//   in dots. `vid_hsync` is high for dots 290 to 314 of every line and
//   `vid_vsync` for the fourth, fifth and sixth lines of the vertical
//   blank. All four follow the raster, so they lead the pixels by the
//   picture unit's fifteen clocks.
//
//   A frame is 262 lines of 1364 master clocks, less four on every
//   other frame: 60.0988 Hz at the nominal clock, which a monitor will
//   not take as it comes. A board puts a frame buffer or two line
//   buffers behind this.
//
// Sound
//   `audio_valid` is one clock at 32 kHz with `audio_l` and `audio_r`,
//   sixteen bits signed. **Silence today**: `snes_apu` has no DSP yet.
//
// Controllers
//   `joy1` and `joy2`, one wire a button, 1 = pressed:
//   {B, Y, Select, Start, Up, Down, Left, Right, A, X, L, R}.
module snes_console #(
    parameter ROM_FILE  = "sw/hello.hex",
    parameter ROM_BYTES = 32768,
    // 1: the ROM is ROM_BYTES of block RAM. 0: it is behind `rom_*`.
    parameter ROM_INTERNAL = 1,
    // Work RAM and battery RAM: a console's sizes. See snes_main.v.
    parameter WRAM_BYTES = 131072,
    parameter SRAM_BYTES = 32768,
    // 1: the two TEST registers at $3000 and the serial transmitter.
    parameter UART      = 1,
    // System clocks per serial bit: 85.909 MHz / 115200 baud.
    parameter CLK_DIV   = 746,
    // The 40-clock refresh pause of every line (cpu5a22).
    parameter REFRESH   = 1,
    // 0: $420D is ignored and every ROM cycle is eight master clocks
    // (cpu5a22). For a ROM that cannot answer in six.
    parameter FASTROM   = 1,
    // 2^24 x 2.048 MHz / 85.909 MHz.
    parameter ACLK_INC  = 399955,
    // 1: a 50 Hz machine, 312 lines.
    parameter PAL       = 0,
    // Clocks to a master clock: 4 to 7.
    parameter MCLK_DIV  = 4
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        hold,
    // High on the clocks that are master clocks, for a board that wants
    // to line something up with them.
    output wire        mclk_en,

    input  wire [11:0] joy1,
    input  wire [11:0] joy2,

    // The cartridge (snes_main.v has the rules): its map and sizes, and
    // the port of a ROM that is outside.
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

    // Battery RAM, for the board to keep: usable while `hold` is high
    // and ignored otherwise. `save_dout` is the byte at `save_addr` one
    // clock after the address; `save_dirty` is a clock for every byte
    // the program writes. snes_main.v has the rest.
    input  wire [14:0] save_addr,
    input  wire        save_we,
    input  wire [7:0]  save_din,
    output wire [7:0]  save_dout,
    output wire        save_dirty,

    output wire        vid_valid,
    output wire [8:0]  vid_x,
    output wire [8:0]  vid_y,
    output wire [14:0] vid_rgb,
    output reg         vid_hsync,
    output reg         vid_vsync,
    output reg         vid_hblank,
    output reg         vid_vblank,
    output reg         vid_frame,

    output wire        audio_valid,
    output wire [15:0] audio_l,
    output wire [15:0] audio_r,

    // The TEST serial port, 8N1.
    output wire        uart_tx,

    output wire        dbg_cycle,
    output wire        dbg_sync,
    output wire        dbg_dma,
    output wire        dbg_refresh,
    output wire        dbg_stopped
);
    // -----------------------------------------------------------------
    // Reset: a register, so that `hold` is a clean edge for everything.
    // -----------------------------------------------------------------
    reg run;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) run <= 1'b0;
        else        run <= ~hold;
    end

    // -----------------------------------------------------------------
    // The master clock.
    // -----------------------------------------------------------------
    reg [2:0] mclk_cnt;
    reg       mclk_q;
    always @(posedge clk or negedge run) begin
        if (!run) begin
            mclk_cnt <= 3'd0;
            mclk_q   <= 1'b0;
        end else begin
            mclk_cnt <= (mclk_cnt == MCLK_DIV - 1) ? 3'd0 : mclk_cnt + 3'd1;
            mclk_q   <= (mclk_cnt == MCLK_DIV - 2);
        end
    end
    assign mclk_en = mclk_q;

    // -----------------------------------------------------------------
    // The sound module's enable. Its oscillator is its own on the part,
    // so this is not a division of the master clock: docs/snes.md 4.
    // -----------------------------------------------------------------
    reg  [23:0] aclk_acc;
    wire [24:0] aclk_sum = {1'b0, aclk_acc} + ACLK_INC;
    reg         aclk_en;
    always @(posedge clk or negedge run) begin
        if (!run) begin
            aclk_acc <= 24'd0;
            aclk_en  <= 1'b0;
        end else begin
            aclk_acc <= aclk_sum[23:0];
            aclk_en  <= aclk_sum[24];
        end
    end

    // -----------------------------------------------------------------
    // The three pieces
    // -----------------------------------------------------------------
    wire        ppu_dot_en, ppu_dot_long, ppu_wrio7, ppu_b_oe;
    wire [5:0]  ppu_b_addr;
    wire [7:0]  ppu_b_din, ppu_b_dout;
    wire        ppu_b_rd, ppu_b_wr;
    wire [8:0]  ppu_h, ppu_v;
    wire        ppu_hblank, ppu_vblank;
    wire [1:0]  apu_port_addr;
    wire [7:0]  apu_port_din, apu_port_dout;
    wire        apu_port_rd, apu_port_wr;

    snes_main #(
        .ROM_FILE  (ROM_FILE),
        .ROM_BYTES (ROM_BYTES),
        .ROM_INTERNAL (ROM_INTERNAL),
        .WRAM_BYTES (WRAM_BYTES),
        .SRAM_BYTES (SRAM_BYTES),
        .UART      (UART),
        .CLK_DIV   (CLK_DIV),
        .REFRESH   (REFRESH),
        .FASTROM   (FASTROM)
    ) u_main (
        .clk           (clk),
        .rst_n         (run),
        .mclk_en       (mclk_en),
        .ppu_dot_en    (ppu_dot_en),
        .ppu_dot_long  (ppu_dot_long),
        .ppu_wrio7     (ppu_wrio7),
        .ppu_b_oe      (ppu_b_oe),
        .ppu_b_addr    (ppu_b_addr),
        .ppu_b_din     (ppu_b_din),
        .ppu_b_dout    (ppu_b_dout),
        .ppu_b_rd      (ppu_b_rd),
        .ppu_b_wr      (ppu_b_wr),
        .ppu_h         (ppu_h),
        .ppu_v         (ppu_v),
        .ppu_hblank    (ppu_hblank),
        .ppu_vblank    (ppu_vblank),
        .apu_port_addr (apu_port_addr),
        .apu_port_din  (apu_port_din),
        .apu_port_dout (apu_port_dout),
        .apu_port_rd   (apu_port_rd),
        .apu_port_wr   (apu_port_wr),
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
        .save_en       (~run),
        .save_addr     (save_addr),
        .save_we       (save_we),
        .save_din      (save_din),
        .save_dout     (save_dout),
        .save_dirty    (save_dirty),
        .uart_tx       (uart_tx),
        .dbg_cycle     (dbg_cycle),
        .dbg_sync      (dbg_sync),
        .dbg_dma       (dbg_dma),
        .dbg_refresh   (dbg_refresh),
        .dbg_stopped   (dbg_stopped)
    );

    ppu5c77 #(
        .PAL (PAL)
    ) u_ppu (
        .clk       (clk),
        .rst_n     (run),
        .dot_en    (ppu_dot_en),
        .b_addr    (ppu_b_addr),
        .b_din     (ppu_b_din),
        .b_dout    (ppu_b_dout),
        .b_oe      (ppu_b_oe),
        .b_rd      (ppu_b_rd),
        .b_wr      (ppu_b_wr),
        .wrio7     (ppu_wrio7),
        .h         (ppu_h),
        .v         (ppu_v),
        .hblank    (ppu_hblank),
        .vblank    (ppu_vblank),
        .field     (),
        .dot_long  (ppu_dot_long),
        .pix_valid (vid_valid),
        .pix_x     (vid_x),
        .pix_y     (vid_y),
        .pix_rgb   (vid_rgb),
        .hires     ()
    );

    snes_apu u_apu (
        .clk         (clk),
        .rst_n       (run),
        .aclk_en     (aclk_en),
        .port_addr   (apu_port_addr),
        .port_din    (apu_port_din),
        .port_dout   (apu_port_dout),
        .port_rd     (apu_port_rd),
        .port_wr     (apu_port_wr),
        .audio_valid (audio_valid),
        .audio_l     (audio_l),
        .audio_r     (audio_r)
    );

    // -----------------------------------------------------------------
    // Sync, from the picture unit's counters
    // -----------------------------------------------------------------
    reg       at_origin;   // the counters read 0, 0
    reg       h_zero_q;    // `h` was zero a clock ago
    reg [2:0] blank_line;  // lines into the vertical blank, up to seven
    wire      h_zero = (ppu_h == 9'd0);
    wire      origin = h_zero & (ppu_v == 9'd0);

    always @(posedge clk or negedge run) begin
        if (!run) begin
            vid_hsync  <= 1'b0;
            vid_vsync  <= 1'b0;
            vid_hblank <= 1'b1;
            vid_vblank <= 1'b0;
            vid_frame  <= 1'b0;
            at_origin  <= 1'b1;
            h_zero_q   <= 1'b1;
            blank_line <= 3'd0;
        end else begin
            at_origin  <= origin;
            vid_frame  <= origin & ~at_origin;
            h_zero_q   <= h_zero;
            // A line begins: count it if it is in the vertical blank.
            if (h_zero & ~h_zero_q) begin
                if (!ppu_vblank)             blank_line <= 3'd0;
                else if (blank_line != 3'd7) blank_line <= blank_line + 3'd1;
            end
            vid_hblank <= ppu_hblank;
            vid_vblank <= ppu_vblank;
            vid_hsync  <= (ppu_h >= 9'd290) & (ppu_h < 9'd315);
            vid_vsync  <= ppu_vblank & (blank_line >= 3'd4) & (blank_line <= 3'd6);
        end
    end
endmodule
