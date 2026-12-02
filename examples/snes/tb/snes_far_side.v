// snes_far_side — what stands on the other side of `snes_main`'s two
// open ports until `ppu5c77` and `snes_apu` exist.
//
// Nothing in here is a model of either package. It is the least that
// lets a program run and a test see what the console did:
//
//   * a **raster**: `h`, `v`, `hblank` and `vblank` counted from the
//     master clock the way `docs/snes.md` section 3.4 quotes the part —
//     1364 master clocks to a line, 340 dots of four with dots 323 and
//     327 six long, LINES lines to a frame, vertical blank from line
//     VBLANK_LINE, horizontal blank from dot 274 to dot 1. No short
//     line, no interlace;
//   * 64 bytes behind the picture unit's register port that read back
//     what was written, so that a DMA has somewhere to go and come from;
//   * four bytes behind the sound module's ports that read back the
//     **complement** of what was written, so that a program can tell the
//     two directions of the port are both connected.
//
// `mclk_en` is high on every clock when MCLK_DIV is 1, which is what a
// simulation wants, and on every fourth when it is 4, which is the plan.
module snes_far_side #(
    parameter ROM_FILE    = "sw/hello.hex",
    parameter ROM_BYTES   = 32768,
    parameter CLK_DIV     = 8,
    parameter REFRESH     = 1,
    parameter MCLK_DIV    = 1,
    parameter LINES       = 262,
    parameter VBLANK_LINE = 225
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire [11:0] joy1,
    input  wire [11:0] joy2,
    output wire        uart_tx,
    output wire        mclk_en,
    output wire [8:0]  h,
    output wire [8:0]  v,
    output wire        dbg_cycle,
    output wire        dbg_sync,
    output wire        dbg_dma,
    output wire        dbg_refresh,
    output wire        dbg_stopped
);
    // The master clock enable.
    reg [1:0] div;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) div <= 2'd0;
        else        div <= (div == MCLK_DIV - 1) ? 2'd0 : div + 2'd1;
    end
    assign mclk_en = (div == MCLK_DIV - 1);

    // The raster.
    reg [8:0] h_r, v_r;
    reg [2:0] sub;
    wire      long_dot = (h_r == 9'd323) | (h_r == 9'd327);
    wire      dot_end  = (sub == (long_dot ? 3'd5 : 3'd3));
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            h_r <= 9'd0;
            v_r <= 9'd0;
            sub <= 3'd0;
        end else if (mclk_en) begin
            if (dot_end) begin
                sub <= 3'd0;
                if (h_r == 9'd339) begin
                    h_r <= 9'd0;
                    v_r <= (v_r == LINES - 1) ? 9'd0 : v_r + 9'd1;
                end else begin
                    h_r <= h_r + 9'd1;
                end
            end else begin
                sub <= sub + 3'd1;
            end
        end
    end
    assign h = h_r;
    assign v = v_r;
    wire hblank = (h_r >= 9'd274) | (h_r == 9'd0);
    wire vblank = (v_r >= VBLANK_LINE);

    // The two register files.
    wire [5:0] ppu_b_addr;
    wire [7:0] ppu_b_din;
    wire       ppu_b_rd, ppu_b_wr;
    reg  [7:0] ppu_regs [0:63];
    always @(posedge clk) begin
        if (ppu_b_wr) ppu_regs[ppu_b_addr] <= ppu_b_din;
    end
    wire [7:0] ppu_b_dout = ppu_regs[ppu_b_addr];

    wire [1:0] apu_port_addr;
    wire [7:0] apu_port_din;
    wire       apu_port_rd, apu_port_wr;
    reg  [7:0] apu_regs [0:3];
    always @(posedge clk) begin
        if (apu_port_wr) apu_regs[apu_port_addr] <= apu_port_din;
    end
    wire [7:0] apu_port_dout = ~apu_regs[apu_port_addr];

    snes_main #(
        .ROM_FILE  (ROM_FILE),
        .ROM_BYTES (ROM_BYTES),
        .CLK_DIV   (CLK_DIV),
        .REFRESH   (REFRESH)
    ) u_main (
        .clk           (clk),
        .rst_n         (rst_n),
        .mclk_en       (mclk_en),
        .ppu_dot_en    (),
        .ppu_dot_long  (long_dot),
        .ppu_wrio7     (),
        .ppu_b_oe      (1'b1),
        .ppu_b_addr    (ppu_b_addr),
        .ppu_b_din     (ppu_b_din),
        .ppu_b_dout    (ppu_b_dout),
        .ppu_b_rd      (ppu_b_rd),
        .ppu_b_wr      (ppu_b_wr),
        .ppu_h         (h),
        .ppu_v         (v),
        .ppu_hblank    (hblank),
        .ppu_vblank    (vblank),
        .apu_port_addr (apu_port_addr),
        .apu_port_din  (apu_port_din),
        .apu_port_dout (apu_port_dout),
        .apu_port_rd   (apu_port_rd),
        .apu_port_wr   (apu_port_wr),
        .joy1          (joy1),
        .joy2          (joy2),
        .cart_hirom    (1'b0),
        .cart_rom_mask (22'h3FFFFF),
        .cart_ram_en   (1'b0),
        .cart_ram_mask (15'h7FFF),
        .rom_addr      (),
        .rom_rd        (),
        .rom_data      (8'h00),
        .rom_ready     (1'b0),
        .rom_late      (),
        .rom_quiet     (),
        .save_en       (1'b0),
        .save_addr     (15'd0),
        .save_we       (1'b0),
        .save_din      (8'h00),
        .save_dout     (),
        .save_dirty    (),
        .uart_tx       (uart_tx),
        .dbg_cycle     (dbg_cycle),
        .dbg_sync      (dbg_sync),
        .dbg_dma       (dbg_dma),
        .dbg_refresh   (dbg_refresh),
        .dbg_stopped   (dbg_stopped)
    );
endmodule
