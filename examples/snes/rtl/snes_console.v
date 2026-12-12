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
    parameter MCLK_DIV  = 4,
    // Build the whole-console save-state port (below). At the default 0 it
    // compiles out: every sub-block's `ss_we` is held low, `pause` does
    // nothing, the memory streams fold away and every memory keeps its
    // plain ports, so the console is byte-for-byte the one without it. A
    // board top takes the default; `tests/snes_savestate.rs` sets it to 1.
    parameter SS_ENABLE = 0,
    // The save-state port's two waits, in clocks (1 to 31; below).
    // SS_LOAD is how long a restore holds the vector on the registers it
    // loads: **more than the largest multicycle exception the board
    // gives the console**, which is the sound processor's four.
    // SS_SETTLE is how long the console stands still before it loads and
    // before it runs again: at least the same, and with the ROM outside
    // at least twelve, which is `rom_quiet`'s promise.
    parameter SS_LOAD   = 8,
    parameter SS_SETTLE = 12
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
    output wire        dbg_stopped,

    // -----------------------------------------------------------------
    // Whole-console save-state (dead unless SS_ENABLE is non-zero)
    //
    // A host stops the console, reads the whole machine out, writes it
    // back and runs on from exactly there. `hold` cannot do the stopping:
    // it is a reset, dropping the sub-blocks' state. `pause` instead
    // FREEZES the console without reset — it holds the three internal
    // clock enables (`mclk_en`, `aclk_en`, the dot enable) low and pauses
    // the picture unit — so state stands still at a clean save/restore
    // boundary. Held low, the console runs; a board top leaves it low.
    //
    // Two halves. The wire vector `ss_o`/`ss_i` carries every flip-flop
    // that is not in a block RAM: `snes_main`'s vector (the processor chip
    // and the board glue), the picture unit's, the sound module's, and this
    // file's clock-enable phase and sync registers. Reading `ss_o` is
    // combinational. The writable memories cannot ride a wire, so each
    // has an addressed stream that borrows the memory's one read/write
    // port: the work RAM (`ss_wram_*`), the sound RAM (`ss_aram_*`), the
    // picture unit's VRAM, CGRAM, OAM, sprite line buffer and sprite list
    // (`ss_vram_*` … `ss_objlist_*`), the sound DSP's registers, voice
    // state and echo history (`ss_dsp_*`), and the processor chip's DMA
    // channel files (`ss_ch_*`). The battery SRAM is read and written
    // through the board's own `save_*` port, which `pause` lets through
    // the same way `hold` does. The immutable ROM is reloaded from its
    // image, not saved. Width of `ss_o`/`ss_i` is 4692.
    //
    // What a board does, and all it has to get right:
    //
    //   to save     raise `pause`; wait 2048 clocks; read `ss_o` and
    //               read the memories out through their streams; lower
    //               `pause`.
    //   to restore  raise `pause`; wait 2048 clocks; write the memories
    //               through their streams; give the vector on `ss_i`
    //               with `ss_we` high **for one clock**; lower `pause`,
    //               in the next clock if it likes. The memories and the
    //               vector can be in the other order.
    //
    // The 2048 clocks are the sound DSP's: it runs the sample it is in to
    // its end, which is the one point its state is whole, and until then
    // it reads and writes the sound RAM a stream would be borrowing. The
    // streams are the board's only while `pause` is high, and so is
    // battery RAM. Everything else the console sees to itself, because a
    // board cannot be relied on to count clocks it has no way to check:
    //
    //   * **The vector is taken into a register here in the clock of
    //     `ss_we`** and loaded from there, so `ss_i` need be right in
    //     that one clock only. The console then stands still for
    //     SS_SETTLE clocks and holds the load for SS_LOAD more. A load
    //     of one clock would not do on a part: the two multicycle
    //     exceptions a board gives the console (README.md, "Timing")
    //     end at the registers of the two processors, the paths from the
    //     vector to those registers are among the paths they relax, and
    //     a register given four periods to take a value cannot be asked
    //     to take it in one. Held for SS_LOAD clocks, every register has
    //     the vector by the last of them whatever it caught in the
    //     first; nothing can move meanwhile, because every enable is low
    //     and every register that loads on every clock is itself loading
    //     the vector. No simulation can show this either way.
    //   * **After `pause` falls, or a load ends, the console runs
    //     SS_SETTLE clocks later and not at once.** A stream leaves its
    //     memory's read register holding the stream's last word, and the
    //     register is the array's own, so it is not in the vector: those
    //     clocks let each memory read again at the address the console
    //     had, and give the paths out of the restored registers their
    //     periods before the first enable.
    //   * **With the ROM outside (ROM_INTERNAL = 0) it also waits for
    //     the ROM.** The ROM port's registers are not in the vector and
    //     are not stopped: after a restore the processor's address is
    //     the saved one, the port asks the memory for that byte, and
    //     the console does not run until it has come, however long the
    //     memory takes. (It used to run when `pause` fell, and four
    //     clocks after a restore the processor was given the byte the
    //     port had before: `rom_late`.) While the console stands still
    //     with `pause` high `rom_quiet` is high, so a memory with
    //     housekeeping does it then, and SS_SETTLE is what keeps the
    //     promise `rom_quiet` makes of the twelve clocks after.
    //   * **A clock that is a master clock is finished before anything
    //     stops.** `pause` rising in a clock where `mclk_en` is high
    //     takes effect in the next: the processor chip acts on that
    //     master clock, so the picture unit must see its dot and its
    //     register write too.
    //
    // `ss_busy` is high while the console is stopped by any of this: from
    // the clock `pause` rises or `ss_we` comes, until the clock it runs
    // again. A board need not look at it. A board that wants to know when
    // the console is running again, or a test that lines two runs up,
    // does.
    //
    // What is still the board's: the 2048 clocks (`ss_busy` does not say
    // when the sound DSP is done); the serial transmitter (snes_main.v);
    // and the image the ROM is reloaded from.
    input  wire          pause,
    output wire [4691:0] ss_o,
    input  wire [4691:0] ss_i,
    input  wire          ss_we,
    output wire          ss_busy,

    // Processor-chip DMA channel files (12 bytes each, 8 channels).
    input  wire [2:0]    ss_ch_addr,
    input  wire          ss_ch_we,
    input  wire [95:0]   ss_ch_wdata,
    output wire [95:0]   ss_ch_rdata,

    // Work RAM, 128 KiB.
    input  wire [16:0]   ss_wram_addr,
    input  wire          ss_wram_re,
    input  wire          ss_wram_we,
    input  wire [7:0]    ss_wram_wdata,
    output wire [7:0]    ss_wram_rdata,

    // Sound RAM, 64 KiB (the echo buffer with it).
    input  wire [15:0]   ss_aram_addr,
    input  wire          ss_aram_re,
    input  wire          ss_aram_we,
    input  wire [7:0]    ss_aram_wdata,
    output wire [7:0]    ss_aram_rdata,

    // Picture-unit memories.
    input  wire [14:0]   ss_vram_addr,
    input  wire          ss_vram_we,
    input  wire [15:0]   ss_vram_wdata,
    output wire [15:0]   ss_vram_rdata,
    input  wire [7:0]    ss_cgram_addr,
    input  wire          ss_cgram_we,
    input  wire [14:0]   ss_cgram_wdata,
    output wire [14:0]   ss_cgram_rdata,
    input  wire [8:0]    ss_oam_addr,
    input  wire          ss_oam_we,
    input  wire [15:0]   ss_oam_wdata,
    output wire [15:0]   ss_oam_rdata,
    input  wire [7:0]    ss_objbuf_addr,
    input  wire          ss_objbuf_we,
    input  wire [8:0]    ss_objbuf_wdata,
    output wire [8:0]    ss_objbuf_rdata,
    input  wire [4:0]    ss_objlist_addr,
    input  wire          ss_objlist_we,
    input  wire [6:0]    ss_objlist_wdata,
    output wire [6:0]    ss_objlist_rdata,

    // Sound-DSP memories.
    input  wire [6:0]    ss_dsp_reg_addr,
    input  wire          ss_dsp_reg_we,
    input  wire [7:0]    ss_dsp_reg_din,
    output wire [7:0]    ss_dsp_reg_dout,
    input  wire [2:0]    ss_dsp_vst_addr,
    input  wire          ss_dsp_vst_we,
    input  wire [142:0]  ss_dsp_vst_din,
    output wire [142:0]  ss_dsp_vst_dout,
    input  wire [2:0]    ss_dsp_fir_addr,
    input  wire          ss_dsp_fir_we,
    input  wire [29:0]   ss_dsp_fir_din,
    output wire [29:0]   ss_dsp_fir_dout
);
    // -----------------------------------------------------------------
    // Save-state layout — each sub-block's vector, then this file's glue.
    // -----------------------------------------------------------------
    localparam SS_MAIN_W = 676;   // snes_main.ss_o (cpu5a22 + board glue)
    localparam SS_PPU_W  = 1361;  // ppu5c77.ss_o
    localparam SS_APU_W  = 2616;  // snes_apu.ss_o (spc700 + sdsp + glue)
    localparam SS_CGLUE_W = 39;   // this file's own flip-flops
    localparam SS_MAIN  = 0;
    localparam SS_PPU   = SS_MAIN + SS_MAIN_W;   // 676
    localparam SS_APU   = SS_PPU + SS_PPU_W;     // 2037
    localparam SS_CGLUE = SS_APU + SS_APU_W;     // 4653

    localparam C_MCNT   = SS_CGLUE + 0;    // mclk_cnt  [2:0]
    localparam C_MQ     = SS_CGLUE + 3;    // mclk_q
    localparam C_AACC   = SS_CGLUE + 4;    // aclk_acc  [23:0]
    localparam C_AEN    = SS_CGLUE + 28;   // aclk_en
    localparam C_HSYNC  = SS_CGLUE + 29;   // vid_hsync
    localparam C_VSYNC  = SS_CGLUE + 30;   // vid_vsync
    localparam C_HBLK   = SS_CGLUE + 31;   // vid_hblank
    localparam C_VBLK   = SS_CGLUE + 32;   // vid_vblank
    localparam C_FRAME  = SS_CGLUE + 33;   // vid_frame
    localparam C_ATORIG = SS_CGLUE + 34;   // at_origin
    localparam C_HZEROQ = SS_CGLUE + 35;   // h_zero_q
    localparam C_BLKLN  = SS_CGLUE + 36;   // blank_line [2:0]

    wire pause_g  = (SS_ENABLE != 0) & pause;
    wire ss_we_g  = (SS_ENABLE != 0) & ss_we;
    // From the save-state sequencer, below the master clock.
    wire          ss_load;    // the vector is on the registers it loads
    wire          ss_stop;    // nothing advances in this clock
    wire          ss_idle;    // ... nor for twelve clocks after it
    wire [4691:0] ss_i_g;     // the vector, held
    wire          rom_pending;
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
    // While the console is stopped the counter holds and the enable is
    // low, so every block that runs on `mclk_en` — the processor chip, the
    // dot-enable phase in `snes_main`, and so the picture unit — freezes
    // without losing the phase the counter stands at. `ss_stop` is never
    // high in a clock where `mclk_en` is: that clock is a master clock
    // to the processor chip, and it is one to everything.
    reg [2:0] mclk_cnt;
    reg       mclk_q;
    always @(posedge clk or negedge run) begin
        if (!run) begin
            mclk_cnt <= 3'd0;
            mclk_q   <= 1'b0;
        end else if (ss_load) begin
            // The enable itself is not loaded. It is low in any vector
            // read while the console stood still, and one that is not
            // must not enable a console in the middle of its load.
            mclk_cnt <= ss_i_g[C_MCNT +: 3];
            mclk_q   <= 1'b0;
        end else if (ss_stop) begin
            mclk_q   <= 1'b0;
        end else begin
            mclk_cnt <= (mclk_cnt == MCLK_DIV - 1) ? 3'd0 : mclk_cnt + 3'd1;
            mclk_q   <= (mclk_cnt == MCLK_DIV - 2);
        end
    end
    assign mclk_en = mclk_q;
    assign ss_o[C_MCNT +: 3] = mclk_cnt;
    assign ss_o[C_MQ]        = mclk_q;

    // -----------------------------------------------------------------
    // The sound module's enable. Its oscillator is its own on the part,
    // so this is not a division of the master clock: docs/snes.md 4.
    // -----------------------------------------------------------------
    reg  [23:0] aclk_acc;
    wire [24:0] aclk_sum = {1'b0, aclk_acc} + ACLK_INC;
    reg         aclk_en;
    // Stopped, the accumulator holds and `aclk_en` is forced low: the
    // processor stops, and its enable going low lets the DSP (whose hold,
    // `stall`, is `aclk_en`) run the current sample to completion and park
    // idle — the one point its save is valid.
    always @(posedge clk or negedge run) begin
        if (!run) begin
            aclk_acc <= 24'd0;
            aclk_en  <= 1'b0;
        end else if (ss_load) begin
            aclk_acc <= ss_i_g[C_AACC +: 24];
            aclk_en  <= 1'b0;   // as `mclk_q`
        end else if (ss_stop) begin
            aclk_en  <= 1'b0;
        end else begin
            aclk_acc <= aclk_sum[23:0];
            aclk_en  <= aclk_sum[24];
        end
    end
    assign ss_o[C_AACC +: 24] = aclk_acc;
    assign ss_o[C_AEN]        = aclk_en;

    // -----------------------------------------------------------------
    // The save-state sequencer: when the console stands still, and when
    // a vector is on its registers. The port's comment says why.
    //
    //   S_RUN     running
    //   S_STILL   stopped, counting SS_SETTLE clocks that begin again
    //             while `pause` is high; then, when the ROM port has
    //             its byte, to S_RUN
    //   S_WAIT    a vector has come: SS_SETTLE clocks, then
    //   S_LOAD    SS_LOAD clocks of `ss_load`, then S_STILL
    // -----------------------------------------------------------------
    generate
        if (SS_ENABLE != 0) begin : g_ss
            localparam [1:0] S_RUN = 2'd0, S_STILL = 2'd1, S_WAIT = 2'd2, S_LOAD = 2'd3;
            reg [4691:0] vec_q;
            reg [1:0]    state;
            reg [4:0]    count;
            reg [3:0]    calm;    // clocks stood still with `pause` high, to 15
            wire         still = (state == S_STILL);
            always @(posedge clk) begin
                if (ss_we_g) vec_q <= ss_i;
            end
            always @(posedge clk or negedge run) begin
                if (!run) begin
                    state <= S_RUN;
                    count <= 5'd0;
                end else if (ss_we_g) begin
                    state <= S_WAIT;
                    count <= SS_SETTLE - 1;
                end else begin
                    case (state)
                        S_WAIT: begin
                            count <= count - 5'd1;
                            if (count == 5'd0) begin
                                state <= S_LOAD;
                                count <= SS_LOAD - 1;
                            end
                        end
                        S_LOAD: begin
                            count <= count - 5'd1;
                            if (count == 5'd0) begin
                                state <= S_STILL;
                                count <= SS_SETTLE - 1;
                            end
                        end
                        S_STILL: begin
                            if (pause_g)             count <= SS_SETTLE - 1;
                            else if (count != 5'd0)  count <= count - 5'd1;
                            else if (!rom_pending)   state <= S_RUN;
                        end
                        default: begin
                            if (pause_g) begin
                                state <= S_STILL;
                                count <= SS_SETTLE - 1;
                            end
                        end
                    endcase
                end
            end
            // The processor chip's last master clock is five clocks
            // reaching the ROM port (the core's enable, the core, its
            // registered bus, the port). Fifteen clocks still is past it.
            always @(posedge clk or negedge run) begin
                if (!run)                         calm <= 4'd0;
                else if (!(still & pause_g))      calm <= 4'd0;
                else if (calm != 4'd15)           calm <= calm + 4'd1;
            end
            assign ss_busy = pause_g | (state != S_RUN);
            assign ss_load = (state == S_LOAD);
            assign ss_stop = ss_busy & ~mclk_q;
            // Nothing has moved for fifteen clocks, no vector has come,
            // and one that comes now waits SS_SETTLE clocks before it
            // loads, as the console does after `pause` falls before it
            // runs: no bus cycle can begin for that long.
            assign ss_idle = still & pause_g & ~ss_we_g & (calm == 4'd15);
            assign ss_i_g  = vec_q;
        end else begin : g_no_ss
            assign ss_busy = 1'b0;
            assign ss_load = 1'b0;
            assign ss_stop = 1'b0;
            assign ss_idle = 1'b0;
            assign ss_i_g  = 4692'd0;
        end
    endgenerate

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
    wire        ppu_ss_wr = pause_g & (ss_vram_we | ss_cgram_we | ss_oam_we
                                       | ss_objbuf_we | ss_objlist_we);

    snes_main #(
        .ROM_FILE  (ROM_FILE),
        .ROM_BYTES (ROM_BYTES),
        .ROM_INTERNAL (ROM_INTERNAL),
        .WRAM_BYTES (WRAM_BYTES),
        .SRAM_BYTES (SRAM_BYTES),
        .UART      (UART),
        .CLK_DIV   (CLK_DIV),
        .REFRESH   (REFRESH),
        .FASTROM   (FASTROM),
        .SS_ENABLE (SS_ENABLE)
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
        .rom_pending   (rom_pending),
        .rom_idle      (ss_idle),
        // The battery RAM is the board's while held, and the save-state
        // host's while paused — the same side port, one state or the other.
        .save_en       ((~run) | (pause_g & ss_stop)),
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
        .dbg_stopped   (dbg_stopped),
        .ss_o          (ss_o[SS_MAIN +: SS_MAIN_W]),
        .ss_i          (ss_i_g[SS_MAIN +: SS_MAIN_W]),
        .ss_we         (ss_load),
        .ss_ch_addr    (ss_ch_addr),
        .ss_ch_we      (ss_ch_we),
        .ss_ch_wdata   (ss_ch_wdata),
        .ss_ch_rdata   (ss_ch_rdata),
        .ss_wram_addr  (ss_wram_addr),
        .ss_wram_re    (ss_wram_re),
        .ss_wram_we    (ss_wram_we),
        .ss_wram_wdata (ss_wram_wdata),
        .ss_wram_rdata (ss_wram_rdata)
    );

    ppu5c77 #(
        .PAL (PAL),
        .SS_ENABLE (SS_ENABLE)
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
        .hires     (),
        // Save-state: `ss_en` pauses the block and opens its memory ports,
        // for as long as the console stands still, which is longer than
        // `pause` is high; the streams write only while `pause` is. A
        // stream's write in the clock `pause` rises lands even if that
        // clock is a master clock: the unit then misses a dot of a state
        // that is being replaced.
        .ss_o          (ss_o[SS_PPU +: SS_PPU_W]),
        .ss_i          (ss_i_g[SS_PPU +: SS_PPU_W]),
        .ss_we         (ss_load),
        .ss_en         (ss_stop | ppu_ss_wr),
        .ss_vram_addr  (ss_vram_addr),
        .ss_vram_we    (ss_vram_we & pause_g),
        .ss_vram_wdata (ss_vram_wdata),
        .ss_vram_rdata (ss_vram_rdata),
        .ss_cgram_addr (ss_cgram_addr),
        .ss_cgram_we   (ss_cgram_we & pause_g),
        .ss_cgram_wdata(ss_cgram_wdata),
        .ss_cgram_rdata(ss_cgram_rdata),
        .ss_oam_addr   (ss_oam_addr),
        .ss_oam_we     (ss_oam_we & pause_g),
        .ss_oam_wdata  (ss_oam_wdata),
        .ss_oam_rdata  (ss_oam_rdata),
        .ss_objbuf_addr (ss_objbuf_addr),
        .ss_objbuf_we   (ss_objbuf_we & pause_g),
        .ss_objbuf_wdata(ss_objbuf_wdata),
        .ss_objbuf_rdata(ss_objbuf_rdata),
        .ss_objlist_addr (ss_objlist_addr),
        .ss_objlist_we   (ss_objlist_we & pause_g),
        .ss_objlist_wdata(ss_objlist_wdata),
        .ss_objlist_rdata(ss_objlist_rdata)
    );

    snes_apu #(
        .SS_ENABLE (SS_ENABLE)
    ) u_apu (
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
        .audio_r     (audio_r),
        .dsp_overrun (),
        .ss_o          (ss_o[SS_APU +: SS_APU_W]),
        .ss_i          (ss_i_g[SS_APU +: SS_APU_W]),
        .ss_we         (ss_load),
        .ss_ram_addr   (ss_aram_addr),
        .ss_ram_re     (ss_aram_re),
        .ss_ram_we     (ss_aram_we),
        .ss_ram_wdata  (ss_aram_wdata),
        .ss_ram_rdata  (ss_aram_rdata),
        .ss_dsp_reg_addr (ss_dsp_reg_addr),
        .ss_dsp_reg_we   (ss_dsp_reg_we),
        .ss_dsp_reg_din  (ss_dsp_reg_din),
        .ss_dsp_reg_dout (ss_dsp_reg_dout),
        .ss_dsp_vst_addr (ss_dsp_vst_addr),
        .ss_dsp_vst_we   (ss_dsp_vst_we),
        .ss_dsp_vst_din  (ss_dsp_vst_din),
        .ss_dsp_vst_dout (ss_dsp_vst_dout),
        .ss_dsp_fir_addr (ss_dsp_fir_addr),
        .ss_dsp_fir_we   (ss_dsp_fir_we),
        .ss_dsp_fir_din  (ss_dsp_fir_din),
        .ss_dsp_fir_dout (ss_dsp_fir_dout)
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
        end else if (ss_load) begin
            vid_hsync  <= ss_i_g[C_HSYNC];
            vid_vsync  <= ss_i_g[C_VSYNC];
            vid_hblank <= ss_i_g[C_HBLK];
            vid_vblank <= ss_i_g[C_VBLK];
            vid_frame  <= ss_i_g[C_FRAME];
            at_origin  <= ss_i_g[C_ATORIG];
            h_zero_q   <= ss_i_g[C_HZEROQ];
            blank_line <= ss_i_g[C_BLKLN +: 3];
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
    assign ss_o[C_HSYNC]      = vid_hsync;
    assign ss_o[C_VSYNC]      = vid_vsync;
    assign ss_o[C_HBLK]       = vid_hblank;
    assign ss_o[C_VBLK]       = vid_vblank;
    assign ss_o[C_FRAME]      = vid_frame;
    assign ss_o[C_ATORIG]     = at_origin;
    assign ss_o[C_HZEROQ]     = h_zero_q;
    assign ss_o[C_BLKLN +: 3] = blank_line;
endmodule
