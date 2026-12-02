// ppu5c77 — the picture unit of a Super Nintendo compatible console.
//
// What it does
//   The publicly documented behaviour of the two picture chips of the
//   machine (the 5C77 and the 5C78), behind the one register map a
//   program sees at $2100-$213F. This is a reimplementation from the
//   published description of the part — [FS] Fullsnes and [ANO] anomie's
//   register and timing documents — and from nothing else. No emulator
//   and no other hardware description was read; no game data is in this
//   package and none is needed to run it. `docs/snes.md` §3.4 is the
//   contract and `README.md` beside this file says what was checked
//   against what.
//
//   NOT ALL OF IT IS HERE YET. What is: the raster counters and blanking
//   flags, the whole register port with its three memories, the
//   multiplier, the counter latches, the two open-bus latches, the
//   backgrounds of modes 0 and 1, sprites with their two limits and
//   flags, the two windows, the main and sub screens and colour math.
//   What is not: mosaic, modes 2 to 7, hi-res and interlaced drawing
//   (sprites included). In a mode that is not here the frame is sprites
//   over the backdrop colour, `hires` stays low, and the registers of a
//   function that is not here are not stored.
//
//   The raster. One dot per `dot_en`; `h` counts 0-339 and `v` 0-261
//   (0-311 with PAL set). The counters start at 0, 0.
//
//     h = 0          `vblank` is set on a line from 225 on (240 with
//                    overscan, $2133 bit 2) and cleared on line 0, where
//                    the two sprite flags are cleared too unless the
//                    display is forced blank; the time-over flag of the
//                    line beginning goes up
//     h = 0..254     on the even dots, one sprite is looked at for the
//                    *next* line: dot 2n looks at the n-th from the first
//     h = 1          `hblank` falls; on line 0 `field` turns over
//     h = 10         on the first line of the blank, the OAM address is
//                    reloaded from $2102/3 unless the display is forced
//                    blank
//     h = 22..277    a pixel, on lines 1 to 224 (239): `pix_x` = h - 22,
//                    `pix_y` = v - 1
//     h = 274        `hblank` rises
//     h = 278        the next line's sprite tiles are read, and are in
//                    its line buffer some forty dots later at the most
//     h = 323, 327   `dot_long`: these two dots are six master clocks
//                    long and not four, which is what makes a line 1364.
//                    The unit only says so; whoever makes `dot_en` holds
//                    it off for two more master clocks when `dot_long`
//                    is high. Not on line 240 of field 1 without
//                    interlace: that line is the short one.
//
//   With interlace on ($2133 bit 0) the field that reads 0 has one line
//   more. With PAL and interlace, line 311 of field 1 has 341 dots.
//
//   Clocking. `clk` is the system clock and `dot_en` an enable on it.
//   **A pixel takes fifteen clocks to make**, so `dot_en` pulses must be
//   at least sixteen clocks apart — which the console's clock plan gives
//   exactly (four system clocks to the master clock, four master clocks
//   to the dot). `pix_valid` is high for one clock, fifteen clocks after
//   the `dot_en` of its dot. The sprite reader counts on the same
//   sixteen: its worst line is 600 clocks' work in the 1328 between dot
//   278 and dot 22.
//
//   The pixel. Nothing of the backgrounds is remembered from one dot to
//   the next: each dot reads the tile map entry of every layer and then
//   the character rows they name, eight words in all, from where the
//   scroll registers put that dot *now*. A register written between two
//   dots is in force from the second. The part itself fetches a tile
//   ahead and shifts it out, so on the part a mid-line write lands some
//   dots later than here; a write made in the horizontal blank, which is
//   where a program and HDMA make them, is the same in both.
//
//     clocks 1-8     one VRAM address a clock: the maps, then the
//                    character rows
//     clocks 3-10    the words come back, two clocks behind
//     clock 11       windows; the front-most opaque layer of the main
//                    screen and of the sub screen each name a colour
//     clocks 12-14   CGRAM answers twice; colour math; master brightness
//     clock 15       `pix_valid`
//
//   Front to back [ANO], with H a tile whose priority bit is set and Sn
//   a sprite pixel of priority n:
//
//     mode 0     S3 1H 2H S2 1L 2L S1 3H 4H S0 3L 4L
//                colour 32*(n-1) + 4*pal + c
//     mode 1     S3 1H 2H S2 1L 2L S1 3H S0 3L
//                colour 16*pal + c (BG3: 4*pal + c)
//                with $2105 bit 3, 3H goes to the front
//     sprites    colour 128 + 16*pal + c
//
//   Colour 0 of a tile is transparent and CGRAM entry 0 is behind
//   everything. With the display forced blank ($2100 bit 7) pixels still
//   come out, black. Master brightness N scales each channel by
//   (N + 1) / 16, and N = 0 is black [FS]; the result is kept to five
//   bits, which is this block's choice — the part does it in its
//   converter.
//
//   Sprites [FS "SNES PPU Sprites", ANO "Sprites"]. 128 of them in OAM:
//   x (nine bits, signed), y, a tile number that is a row and a column
//   of a 16 x 16 table with no carry between the two, a table bit, a
//   palette, a priority, two flips and a size bit choosing between the
//   two sizes $2101 names. A sprite whose y is Y has its top row on line
//   Y + 1. For each line:
//
//     - starting from the first sprite — sprite 0, or with $2103 bit 7
//       the one the OAM address points at — the first 32 that have a row
//       on the line and are not wholly off its left edge are kept; a
//       33rd sets bit 6 of $213E. A sprite at x = -256 exactly is kept
//       and then shows nothing.
//     - from the *last* of those kept back to the first, their 8-pixel
//       tiles that touch the line's 256 dots are read, left to right,
//       34 at the most; a 35th sets bit 7 and it and the rest are not
//       drawn — which are the tiles of the sprites in front.
//     - a sprite read later covers one read earlier, so the first sprite
//       is in front; and only the front sprite's priority is weighed
//       against the backgrounds.
//
//   A vertical flip turns a 16 x 32 or 32 x 64 sprite as two squares.
//
//   Windows [FS "SNES PPU Window"]. Two ranges of x, each from a left
//   edge to a right edge inclusive and empty when they cross. For each
//   of BG1-4, sprites and colour math: each window used or not, inverted
//   or not, and when both are used, combined by OR, AND, XOR or XNOR.
//   Inside its area a layer is removed from the main screen if its bit
//   of $212E is set and from the sub screen if its bit of $212F is.
//
//   Colour math [FS "SNES PPU Color-Math", ANO "Rendering the Screen"].
//   The main screen's front pixel is taken; where $2130 bits 7-6 say so
//   (never, outside the colour window, inside it, always) it is made
//   black. If $2131 enables math for the layer it came from — a sprite
//   only with palettes 4-7 — and bits 5-4 of $2130 do not prevent it
//   here, the other operand is added or subtracted per channel and
//   clamped: the sub screen's front pixel when $2130 bit 1 is set and
//   there is one, the fixed colour of $2132 otherwise. The result is
//   halved first if $2131 bit 6 is set, unless the main pixel was made
//   black, and unless the fixed colour is standing in for an empty sub
//   screen.
//
//   The register port. `b_wr` and `b_rd` are one-clock strobes with
//   `b_addr` (and `b_din`) valid; `b_dout` is a function of `b_addr` and
//   registers at all times, and a read's side effect happens at the
//   clock edge that ends its strobe. Strobes must be at least four
//   clocks apart: a memory answers two clocks after its address moves.
//   `b_oe` says whether the unit drives the bus for this address at all.
//   The write-only registers do not ($2137 neither): what a program
//   reads there is the last byte on the processor's bus, which this
//   block has never seen.
//
//     $2100       w   forced blank, master brightness
//     $2101       w   sprite sizes, sprite character tables
//     $2102/3     w   OAM address: nine bits, reloaded whole by either;
//                     $2103 bit 7, the first sprite follows the address
//     $2104       w   OAM data: a low byte is held until its high byte
//                     arrives; the 32 high-table bytes store at once
//     $2105       w   mode, BG3 priority, 16 x 16 tiles per layer
//     $2107-A     w   map base and size per layer
//     $210B/C     w   character base per layer
//     $210D-14    w   scroll, write-twice through one shared latch
//     $2115       w   VRAM step (1, 32, 128), stepping byte, translation
//     $2116/7     w   VRAM word address; either write prefetches
//     $2118/9     w   VRAM data
//     $211B/C     w   the multiplier's operands (mode 7's A and B)
//     $2121/2     w   CGRAM address and data
//     $2123-5     w   windows used and inverted, per layer
//     $2126-9     w   window edges
//     $212A/B     w   window combining logic, per layer
//     $212C/D     w   main and sub screen layers
//     $212E/F     w   layers the windows remove from main and sub
//     $2130       w   clip to black, prevent math, sub screen or fixed
//     $2131       w   subtract, halve, math per layer
//     $2132       w   the fixed colour, a channel or more at a time
//     $2133       w   overscan, interlace
//     $2134-6     r   signed product of $211B (16 bits) and the last
//                     byte written to $211C
//     $2137       r   strobe: latch the counters, if `wrio7` is high
//     $2138       r   OAM data
//     $2139/A     r   VRAM data, one access behind: the prefetch
//                     register is refilled *before* the address steps
//     $213B       r   CGRAM data
//     $213C/D     r   the latched H and V, low byte then bit 8
//     $213E       r   time over, range over, chip version 1
//     $213F       r   field, counter-latch flag, PAL, chip version 3
//
//   `wrio7` is bit 7 of the processor chip's I/O port ($4201), which
//   gates the counter latch and, falling, is one. Tie it high without one.
//
//   The two open-bus latches [FS "PPU1 Open Bus"]. Whatever was last
//   read from $2134-6, $2138-A or $213E reads back from $21x4-6 and
//   $21x8-A (x = 0, 1, 2) and in bit 4 of $213E; whatever was last read
//   from $213B-D or $213F supplies bit 7 of CGRAM's high byte, bits 7-1
//   of the counters' second byte and bit 5 of $213F.
//
//   The memories are the renderer's while a line is being drawn — any
//   line from 0 to the blank with the display on. A VRAM write then is
//   dropped and a prefetch does not happen, though the address steps
//   [FS: "accessible only during V-Blank" or forced blank]. OAM and
//   CGRAM are written at any time; a *read* of OAM on those lines may
//   return a byte of the sprite being looked at instead.
//
// What it does not do, beyond what is not built yet
//   - The fetch pipeline's delay, as above: a register written in the
//     middle of a line takes effect at the next dot.
//   - Sprites are looked at on the dots [FS] gives for the range flag,
//     but when the part reads their tiles is not known to it or to
//     [ANO]; dot 278 is this block's choice, and $2101, OAM or VRAM
//     changed between dot 278 and about dot 320 changes the next line's
//     sprites in a way that is nobody's but this block's. Forcing blank
//     in that time abandons the read.
//   - The OAM address is not disturbed by drawing. On the part it is
//     [FS, ANO], in a way neither document can state. So the first
//     sprite under $2103 bit 7 is the one the address was left at, and
//     the "major oddity" [ANO] describes for an address left mid-sprite
//     is not reproduced.
//   - Nothing is known of the last drawn line's look at sprites for a
//     line that is not drawn; here it is not done, and sets no flag.
//   - $2100's write is read as [FS] has it — leaving forced blank on the
//     first line of the vertical blank reloads the OAM address. [ANO]
//     reports a reload on any write there while blanked, and a second
//     reading in which any 1-to-0 of bit 7 does it.
//   - The scroll latch is [FS]'s and the wiki's: one previous byte, and a
//     horizontal register's low three bits from its own bits 10-8.
//     anomie's `regs.txt` has two latches instead. They agree whenever a
//     register is written twice in a row.
//   - What a read of VRAM returns while a line is drawn, and what a
//     write to CGRAM does in the middle of one, are unknown to the
//     documents; here the first is the stale prefetch and the second
//     just works.
//   - Reset values are [FS]'s where it gives one ($2100 = $80, $2105 =
//     $0F, $2115 = $0F, both multiplier operands all ones, the counter
//     latches $1FF) and zero elsewhere, including the memories.
//
// Resources
//   VRAM is two 32 KiB byte memories, OAM a 256-word memory and a 32-byte
//   one, CGRAM 256 words of fifteen bits, the sprite line buffer 256
//   words of nine; each has one write port and one registered read port.

module ppu5c77 #(
    parameter PAL = 0                   // 1: 312 lines, and $213F says so
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        dot_en,          // one pulse per dot

    // Bus B, $2100-$213F.
    input  wire [5:0]  b_addr,
    input  wire [7:0]  b_din,
    output reg  [7:0]  b_dout,
    output reg         b_oe,            // this address is driven on a read
    input  wire        b_rd,
    input  wire        b_wr,
    input  wire        wrio7,           // $4201 bit 7

    // To the processor chip.
    output wire [8:0]  h,
    output wire [8:0]  v,
    output wire        hblank,
    output wire        vblank,
    output wire        field,
    output wire        dot_long,        // this dot lasts six master clocks

    // To the frame buffer.
    output reg         pix_valid,
    output wire [8:0]  pix_x,
    output wire [8:0]  pix_y,
    output reg  [14:0] pix_rgb,         // {blue, green, red}
    output wire        hires            // 512 dots this line: never, yet
);
    // ------------------------------------------------------------------
    // Registers a program writes.
    // ------------------------------------------------------------------
    reg        fblank_q;
    reg [3:0]  bright_q;
    reg [7:0]  obsel_q;
    reg        oamrot_q;                // $2103 bit 7
    reg [7:0]  bgmode_q;
    reg [27:0] bgsc_q;                  // per layer: base[4:0], size[1:0]
    reg [11:0] nba_q;                   // per layer: character base, 3 bits
    reg [43:0] hofs_q;                  // per layer: 11 bits (see header)
    reg [39:0] vofs_q;                  // per layer: 10 bits
    reg [7:0]  bgold_q;
    reg        vinc_hi_q;               // $2115 bit 7
    reg [1:0]  vxlate_q;
    reg [1:0]  vstep_q;
    reg [14:0] vmadd_q;
    reg [15:0] vpre_q;                  // the prefetch register
    reg [15:0] m7a_q;
    reg [7:0]  m7bhi_q;
    reg [7:0]  m7old_q;
    reg [23:0] wsel_q;                  // BG1-4, OBJ, colour: w2 on, w2 inv, w1 on, w1 inv
    reg [11:0] wlog_q;                  // the same six: combining logic
    reg [31:0] wh_q;                    // w1 left, w1 right, w2 left, w2 right
    reg [4:0]  tm_q;
    reg [4:0]  ts_q;
    reg [4:0]  tmw_q;
    reg [4:0]  tsw_q;
    reg [4:0]  cgw_q;                   // $2130: clip[1:0], prevent[1:0], sub screen
    reg [7:0]  cgadsub_q;
    reg [14:0] fixed_q;
    reg        overscan_q;
    reg        interlace_q;
    reg [8:0]  oamrel_q;
    reg [9:0]  oamaddr_q;
    reg [7:0]  oamlsb_q;
    reg [8:0]  cgaddr_q;
    reg [7:0]  cglsb_q;

    // ------------------------------------------------------------------
    // The raster.
    // ------------------------------------------------------------------
    reg [8:0] h_q;
    reg [8:0] v_q;
    reg       field_q;
    reg       hblank_q;
    reg       vblank_q;

    wire       long_line = (PAL != 0) && interlace_q && field_q && (v_q == 9'd311);
    wire       last_dot  = (h_q == (long_line ? 9'd340 : 9'd339));
    wire [8:0] last_line = ((PAL != 0) ? 9'd311 : 9'd261)
                         + {8'd0, interlace_q && !field_q};
    wire [8:0] h_n = last_dot ? 9'd0 : h_q + 9'd1;
    wire [8:0] v_n = !last_dot ? v_q : (v_q == last_line) ? 9'd0 : v_q + 9'd1;
    wire [8:0] vbl_line = overscan_q ? 9'd240 : 9'd225;

    wire short_line = (PAL == 0) && !interlace_q && field_q && (v_q == 9'd240);

    assign h        = h_q;
    assign v        = v_q;
    assign hblank   = hblank_q;
    assign vblank   = vblank_q;
    assign field    = field_q;
    assign dot_long = ((h_q == 9'd323) || (h_q == 9'd327)) && !short_line;
    assign hires    = 1'b0;

    // The dot that begins at this `dot_en` draws a pixel.
    wire pixel_dot = dot_en && (h_n >= 9'd22) && (h_n <= 9'd277)
                  && (v_q != 9'd0) && !vblank_q;
    wire oam_reload_dot = dot_en && (h_n == 9'd10) && (v_n == vbl_line) && !fblank_q;
    wire line_dot = dot_en && (h_n == 9'd0);

    // The line after the one this dot is on is drawn, so its sprites are
    // wanted. At dot 0 `vblank_q` is still the line before's.
    wire [8:0] obj_last = vbl_line - 9'd1;
    wire obj_line = (h_n == 9'd0) ? (v_n < obj_last) : (!vblank_q && (v_q < obj_last));
    wire obj_look_dot  = dot_en && !h_n[8] && !h_n[0] && obj_line && !fblank_q;
    wire obj_fetch_dot = dot_en && (h_n == 9'd278) && obj_line && !fblank_q;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            h_q      <= 9'd0;
            v_q      <= 9'd0;
            field_q  <= 1'b0;
            hblank_q <= 1'b1;
            vblank_q <= 1'b0;
        end else if (dot_en) begin
            h_q <= h_n;
            v_q <= v_n;
            if (h_n == 9'd0)
                vblank_q <= (v_n >= vbl_line);
            if (h_n == 9'd1) begin
                hblank_q <= 1'b0;
                if (v_n == 9'd0)
                    field_q <= !field_q;
            end
            if (h_n == 9'd274)
                hblank_q <= 1'b1;
        end
    end

    // Lines being drawn: the memories are the renderer's.
    wire rendering = !fblank_q && !vblank_q;

    // ------------------------------------------------------------------
    // The pixel engine's clock counter and position.
    // ------------------------------------------------------------------
    reg [3:0] st_q;                     // 0 idle, 1-15 the clocks of a pixel
    reg [7:0] x_q;
    reg [7:0] y_q;                      // v - 1
    reg       black_q;                  // forced blank when the dot began

    assign pix_x = {1'b0, x_q};
    assign pix_y = {1'b0, y_q};

    wire [8:0] x_n = h_n - 9'd22;
    wire [8:0] y_n = v_q - 9'd1;

    // What each of the eight fetches of a dot is, by mode: valid, a
    // character row and not a map entry, the layer, the plane pair.
    function [4:0] slot_of;
        input [2:0] mode;
        input [2:0] slot;
        begin
            slot_of = 5'b0_0_00_0;
            if (mode == 3'd0)
                slot_of = {1'b1, slot[2], slot[1:0], 1'b0};
            else if (mode == 3'd1)
                case (slot)
                    3'd0: slot_of = 5'b1_0_00_0;
                    3'd1: slot_of = 5'b1_0_01_0;
                    3'd2: slot_of = 5'b1_0_10_0;
                    3'd3: slot_of = 5'b1_1_00_0;
                    3'd4: slot_of = 5'b1_1_00_1;
                    3'd5: slot_of = 5'b1_1_01_0;
                    3'd6: slot_of = 5'b1_1_01_1;
                    default: slot_of = 5'b1_1_10_0;
                endcase
        end
    endfunction

    wire [2:0] mode = bgmode_q[2:0];

    // The fetch going out this clock (clocks 1-8) ...
    wire [3:0] st_m1 = st_q - 4'd1;
    wire [4:0] out_slot  = slot_of(mode, st_m1[2:0]);
    wire       out_go    = (st_q >= 4'd1) && (st_q <= 4'd8) && out_slot[4] && !black_q;
    wire       out_chr   = out_slot[3];
    wire [1:0] out_layer = out_slot[2:1];
    wire       out_pair  = out_slot[0];
    // ... and the one coming back (clocks 3-10).
    wire [3:0] st_m3 = st_q - 4'd3;
    wire [4:0] in_slot  = slot_of(mode, st_m3[2:0]);
    wire       in_go    = (st_q >= 4'd3) && (st_q <= 4'd10) && in_slot[4] && !black_q;
    wire       in_chr   = in_slot[3];
    wire [1:0] in_layer = in_slot[2:1];
    wire       in_pair  = in_slot[0];

    reg [63:0] map_q;                   // per layer: the map entry
    reg [3:0]  col1_q;
    reg [3:0]  col2_q;
    reg [1:0]  col3_q;
    reg [1:0]  col4_q;

    // Where this dot falls in the outgoing fetch's layer.
    wire [9:0]  o_hofs = hofs_q[11 * out_layer +: 10];
    wire [9:0]  o_vofs = vofs_q[10 * out_layer +: 10];
    wire [6:0]  o_sc   = bgsc_q[7 * out_layer +: 7];
    wire [2:0]  o_nba  = nba_q[3 * out_layer +: 3];
    wire [15:0] o_map  = map_q[16 * out_layer +: 16];
    wire        o_big  = bgmode_q[4 + out_layer];
    wire        o_deep = (mode == 3'd1) && !out_layer[1];   // 16 colours

    wire [9:0] o_px = {2'b00, x_q} + o_hofs;
    wire [9:0] o_py = {1'b0, v_q} + o_vofs;
    wire [5:0] o_tx = o_big ? o_px[9:4] : o_px[8:3];
    wire [5:0] o_ty = o_big ? o_py[9:4] : o_py[8:3];
    // Which of the map's screens: one, two side by side, two stacked, four.
    wire [1:0] o_screen = (o_sc[0] && o_sc[1]) ? {o_ty[5], o_tx[5]}
                        : o_sc[0]              ? {1'b0, o_tx[5]}
                        : o_sc[1]              ? {1'b0, o_ty[5]}
                        :                        2'b00;
    wire [4:0]  o_page     = o_sc[6:2] + {3'b000, o_screen};
    wire [14:0] o_map_addr = {o_page, o_ty[4:0], o_tx[4:0]};

    // A 16 x 16 tile is characters N, N+1, N+16, N+17; a flip turns the
    // whole of it.
    wire       o_right = o_big && (o_px[3] ^ o_map[14]);
    wire       o_lower = o_big && (o_py[3] ^ o_map[15]);
    wire [9:0] o_char  = o_map[9:0] + {5'd0, o_lower, 3'd0, o_right};
    wire [2:0] o_row   = o_py[2:0] ^ {3{o_map[15]}};
    wire [14:0] o_chr_offset = o_deep ? {1'b0, o_char, out_pair, o_row}
                                      : {2'b00, o_char, o_row};
    wire [14:0] o_chr_addr = {o_nba, 12'd0} + o_chr_offset;

    wire [14:0] fetch_addr = out_chr ? o_chr_addr : o_map_addr;

    // The pixel's bit in a returning character row.
    wire [9:0]  i_hofs = hofs_q[11 * in_layer +: 10];
    wire [15:0] i_map  = map_q[16 * in_layer +: 16];
    wire [2:0]  i_px   = x_q[2:0] + i_hofs[2:0];
    wire [2:0]  i_bit  = i_px ^ {3{!i_map[14]}};

    // ------------------------------------------------------------------
    // VRAM: two byte memories on one address.
    // ------------------------------------------------------------------
    reg [7:0] vram_lo [0:32767];
    reg [7:0] vram_hi [0:32767];
    reg [14:0] vaddr_q;
    reg [7:0]  vwdata_q;
    reg        vwe_lo_q;
    reg        vwe_hi_q;
    reg [7:0]  vq_lo;
    reg [7:0]  vq_hi;
    reg [1:0]  vpf_q;                   // a prefetch on its way

    always @(posedge clk) begin
        if (vwe_lo_q)
            vram_lo[vaddr_q] <= vwdata_q;
        vq_lo <= vram_lo[vaddr_q];
    end

    always @(posedge clk) begin
        if (vwe_hi_q)
            vram_hi[vaddr_q] <= vwdata_q;
        vq_hi <= vram_hi[vaddr_q];
    end

    // $2115's translation: the low 8, 9 or 10 bits turned left by three.
    function [14:0] xlate;
        input [1:0]  how;
        input [14:0] a;
        begin
            case (how)
                2'd1:    xlate = {a[14:8], a[4:0], a[7:5]};
                2'd2:    xlate = {a[14:9], a[5:0], a[8:6]};
                2'd3:    xlate = {a[14:10], a[6:0], a[9:7]};
                default: xlate = a;
            endcase
        end
    endfunction

    wire [14:0] vstep = (vstep_q == 2'd0) ? 15'd1
                      : (vstep_q == 2'd1) ? 15'd32
                      :                     15'd128;

    // ------------------------------------------------------------------
    // Sprites: who is on the next line, and then their tiles.
    // ------------------------------------------------------------------
    localparam [3:0] F_IDLE = 4'd0,     // nothing to read
                     F_LIST = 4'd1,     // the list answers
                     F_OAM0 = 4'd2,     // ask for x and y
                     F_OAM1 = 4'd3,     // take them; ask for tile and attributes
                     F_ATTR = 4'd4,     // take those; the first tile on the line
                     F_TILE = 4'd5,     // a tile, or the next sprite; planes 0-1
                     F_ROW1 = 4'd6,     // planes 2-3
                     F_GET0 = 4'd7,
                     F_GET1 = 4'd8,
                     F_PIX  = 4'd9;     // eight pixels into the line buffer

    reg        range_over_q;
    reg        time_over_q;
    reg        time_pend_q;             // a 35th tile, for the line to come
    reg [6:0]  obj_first_q;
    reg [5:0]  obj_count_q;             // sprites kept for the next line: 0-32
    reg [1:0]  look_q;                  // a sprite being looked at
    reg [6:0]  look_idx_q;

    reg [3:0]  fs_q;
    reg [4:0]  f_ent_q;                 // which of the kept
    reg [8:0]  f_x_q;
    reg [7:0]  f_y_q;
    reg [1:0]  f_wl_q;                  // width: 8 << this
    reg [7:0]  f_tile_q;
    reg [7:0]  f_attr_q;
    reg [5:0]  f_t_q;                   // tile across the sprite, on screen
    reg [9:0]  f_at_q;                  // its left edge on the line, signed
    reg [5:0]  f_tiles_q;               // tiles read for this line: 0-34
    reg [15:0] f_w0_q;
    reg [15:0] f_w1_q;
    reg [2:0]  f_p_q;

    // Width and height as shifts of 8, by $2101's size pair and the
    // sprite's size bit.
    function [3:0] obj_dims;
        input [2:0] pair;
        input       big;
        begin
            case ({pair, big})
                4'b000_0: obj_dims = {2'd0, 2'd0};
                4'b000_1: obj_dims = {2'd1, 2'd1};
                4'b001_0: obj_dims = {2'd0, 2'd0};
                4'b001_1: obj_dims = {2'd2, 2'd2};
                4'b010_0: obj_dims = {2'd0, 2'd0};
                4'b010_1: obj_dims = {2'd3, 2'd3};
                4'b011_0: obj_dims = {2'd1, 2'd1};
                4'b011_1: obj_dims = {2'd2, 2'd2};
                4'b100_0: obj_dims = {2'd1, 2'd1};
                4'b100_1: obj_dims = {2'd3, 2'd3};
                4'b101_0: obj_dims = {2'd2, 2'd2};
                4'b101_1: obj_dims = {2'd3, 2'd3};
                4'b110_0: obj_dims = {2'd1, 2'd2};
                4'b110_1: obj_dims = {2'd2, 2'd3};
                4'b111_0: obj_dims = {2'd1, 2'd2};
                default:  obj_dims = {2'd2, 2'd2};
            endcase
        end
    endfunction

    // The 32 kept, in the order found.
    reg [6:0] obj_list [0:31];
    reg [6:0] list_q;

    wire f_busy  = (fs_q != F_IDLE);
    wire looking = (look_q != 2'd0);

    // ------------------------------------------------------------------
    // OAM: 256 words and the 32 bytes above them.
    // ------------------------------------------------------------------
    reg [15:0] oam_lo [0:255];
    reg [7:0]  oam_hi [0:31];
    reg [15:0] oam_lo_q;
    reg [7:0]  oam_hi_q;

    wire wr_oam    = b_wr && (b_addr == 6'h04);
    wire oam_we_lo = wr_oam && !oamaddr_q[9] && oamaddr_q[0];
    wire oam_we_hi = wr_oam && oamaddr_q[9];

    // The read ports follow the program's address unless a sprite is
    // being read.
    wire [7:0] oam_ra  = f_busy  ? {list_q, fs_q == F_OAM1}
                       : looking ? {look_idx_q, 1'b0}
                       :           oamaddr_q[8:1];
    wire [4:0] oam_hra = f_busy  ? list_q[6:2]
                       : looking ? look_idx_q[6:2]
                       :           oamaddr_q[4:0];

    always @(posedge clk) begin
        if (oam_we_lo)
            oam_lo[oamaddr_q[8:1]] <= {b_din, oamlsb_q};
        oam_lo_q <= oam_lo[oam_ra];
    end

    always @(posedge clk) begin
        if (oam_we_hi)
            oam_hi[oamaddr_q[4:0]] <= b_din;
        oam_hi_q <= oam_hi[oam_hra];
    end

    wire [7:0] oam_byte = oamaddr_q[9] ? oam_hi_q
                        : oamaddr_q[0] ? oam_lo_q[15:8]
                        :                oam_lo_q[7:0];

    // Looking at one sprite: is a row of it on the next line, and is it
    // not wholly off the left edge?
    wire [3:0] l_dims  = obj_dims(obsel_q[7:5], oam_hi_q[{look_idx_q[1:0], 1'b1}]);
    wire       l_x8    = oam_hi_q[{look_idx_q[1:0], 1'b0}];
    wire [7:0] l_row   = v_q[7:0] - oam_lo_q[15:8];
    wire       l_rows  = (l_dims[1:0] == 2'd0) ? (l_row[7:3] == 5'd0)
                       : (l_dims[1:0] == 2'd1) ? (l_row[7:4] == 4'd0)
                       : (l_dims[1:0] == 2'd2) ? (l_row[7:5] == 3'd0)
                       :                         (l_row[7:6] == 2'd0);
    wire [8:0] l_right = {1'b0, oam_lo_q[7:0]} + (9'd8 << l_dims[3:2]);
    wire       l_gone  = l_x8 && (oam_lo_q[7:0] != 8'd0) && (l_right <= 9'd256);
    wire       l_keep  = (look_q == 2'd2) && l_rows && !l_gone;
    wire       list_we = l_keep && (obj_count_q != 6'd32);

    always @(posedge clk) begin
        if (list_we)
            obj_list[obj_count_q[4:0]] <= look_idx_q;
        list_q <= obj_list[f_ent_q];
    end

    // Reading one sprite's tiles.
    wire [3:0] f_dims   = obj_dims(obsel_q[7:5], oam_hi_q[{list_q[1:0], 1'b1}]);
    wire [8:0] f_x_in   = {oam_hi_q[{list_q[1:0], 1'b0}], oam_lo_q[7:0]};
    wire [3:0] f_ntiles = 4'd1 << f_wl_q;
    // The first tile that reaches dot 0 when the sprite starts left of it.
    wire [8:0] f_neg    = 9'd256 - {1'b0, f_x_q[7:0]};
    wire [5:0] f_start  = f_x_q[8] ? f_neg[8:3] : 6'd0;
    wire       f_spent  = (f_t_q >= {2'b00, f_ntiles}) || (!f_at_q[9] && f_at_q[8]);

    wire [7:0] f_row    = v_q[7:0] - f_y_q;
    wire [5:0] f_turn   = {f_wl_q == 2'd3, f_wl_q[1], f_wl_q != 2'd0, 3'b111};
    wire [5:0] f_rr     = f_row[5:0] ^ (f_attr_q[7] ? f_turn : 6'd0);
    wire [2:0] f_across = f_t_q[2:0] ^ (f_attr_q[6] ? (f_ntiles[2:0] - 3'd1) : 3'd0);
    wire [3:0] f_ccol   = f_tile_q[3:0] + {1'b0, f_across};
    wire [3:0] f_crow   = f_tile_q[7:4] + {1'b0, f_rr[5:3]};
    wire [2:0] f_table  = {1'b0, obsel_q[4:3]} + 3'd1;
    wire [14:0] f_addr  = {obsel_q[1:0], 13'd0}
                        + (f_attr_q[0] ? {f_table, 12'd0} : 15'd0)
                        + {3'b000, f_crow, f_ccol, 1'b0, f_rr[2:0]};

    wire [2:0] f_bit    = f_attr_q[6] ? f_p_q : ~f_p_q;
    wire [3:0] f_col    = {f_w1_q[{1'b1, f_bit}], f_w1_q[{1'b0, f_bit}],
                           f_w0_q[{1'b1, f_bit}], f_w0_q[{1'b0, f_bit}]};
    wire [9:0] f_dot    = f_at_q + {7'd0, f_p_q};

    // The line buffer: priority, palette, colour. A pixel that reads an
    // entry clears it, so a line starts empty.
    reg [8:0] objbuf [0:255];
    reg [8:0] obj_q;

    wire       ob_clear = (st_q == 4'd12);
    wire       ob_we    = ob_clear
                       || ((fs_q == F_PIX) && (f_col != 4'd0) && (f_dot[9:8] == 2'b00));
    wire [7:0] ob_wa    = ob_clear ? x_q : f_dot[7:0];
    wire [8:0] ob_wd    = ob_clear ? 9'd0 : {f_attr_q[5:4], f_attr_q[3:1], f_col};

    always @(posedge clk) begin
        if (ob_we)
            objbuf[ob_wa] <= ob_wd;
        obj_q <= objbuf[x_q];
    end

    // ------------------------------------------------------------------
    // CGRAM.
    // ------------------------------------------------------------------
    reg [14:0] cgram [0:255];
    reg [14:0] cg_q;
    reg [7:0]  cgidx_q;                 // the main screen's colour number
    reg [7:0]  subidx_q;                // the sub screen's

    wire       cg_we    = b_wr && (b_addr == 6'h22) && cgaddr_q[0];
    wire [7:0] cg_raddr = (st_q == 4'd12) ? cgidx_q
                        : (st_q == 4'd13) ? subidx_q
                        :                   cgaddr_q[8:1];

    always @(posedge clk) begin
        if (cg_we)
            cgram[cgaddr_q[8:1]] <= {b_din[6:0], cglsb_q};
        cg_q <= cgram[cg_raddr];
    end

    // ------------------------------------------------------------------
    // The multiplier, the counter latches, open bus.
    // ------------------------------------------------------------------
    reg [23:0] mpy_q;
    reg [8:0]  ophct_q;
    reg [8:0]  opvct_q;
    reg        oph_ff_q;
    reg        opv_ff_q;
    reg        latched_q;
    reg        wrio7_q;
    reg [7:0]  ob1_q;
    reg [7:0]  ob2_q;

    wire signed [23:0] mpy_a = {{8{m7a_q[15]}}, m7a_q};
    wire signed [23:0] mpy_b = {{16{m7bhi_q[7]}}, m7bhi_q};

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n)
            mpy_q <= 24'h000001;
        else
            mpy_q <= mpy_a * mpy_b;
    end

    // ------------------------------------------------------------------
    // The read mux.
    // ------------------------------------------------------------------
    wire ob1_addr = !b_addr[5] || !b_addr[4];   // $2100-$212F
    wire ob1_low  = (b_addr[3:0] == 4'h4) || (b_addr[3:0] == 4'h5)
                 || (b_addr[3:0] == 4'h6) || (b_addr[3:0] == 4'h8)
                 || (b_addr[3:0] == 4'h9) || (b_addr[3:0] == 4'hA);

    always @* begin
        b_dout = 8'h00;
        b_oe   = 1'b1;
        case (b_addr)
            6'h34:   b_dout = mpy_q[7:0];
            6'h35:   b_dout = mpy_q[15:8];
            6'h36:   b_dout = mpy_q[23:16];
            6'h38:   b_dout = oam_byte;
            6'h39:   b_dout = vpre_q[7:0];
            6'h3A:   b_dout = vpre_q[15:8];
            6'h3B:   b_dout = cgaddr_q[0] ? {ob2_q[7], cg_q[14:8]} : cg_q[7:0];
            6'h3C:   b_dout = oph_ff_q ? {ob2_q[7:1], ophct_q[8]} : ophct_q[7:0];
            6'h3D:   b_dout = opv_ff_q ? {ob2_q[7:1], opvct_q[8]} : opvct_q[7:0];
            6'h3E:   b_dout = {time_over_q, range_over_q, 1'b0, ob1_q[4], 4'd1};
            6'h3F:   b_dout = {field_q, latched_q, ob2_q[5], (PAL != 0), 4'd3};
            default: begin
                if (ob1_addr && ob1_low)
                    b_dout = ob1_q;
                else
                    b_oe = 1'b0;
            end
        endcase
    end

    wire rd_ppu1 = (b_addr == 6'h34) || (b_addr == 6'h35) || (b_addr == 6'h36)
                || (b_addr == 6'h38) || (b_addr == 6'h39) || (b_addr == 6'h3A)
                || (b_addr == 6'h3E);
    wire rd_ppu2 = (b_addr == 6'h3B) || (b_addr == 6'h3C) || (b_addr == 6'h3D)
                || (b_addr == 6'h3F);

    // ------------------------------------------------------------------
    // Windows.
    // ------------------------------------------------------------------
    wire in_w1 = (x_q >= wh_q[7:0])   && (x_q <= wh_q[15:8]);
    wire in_w2 = (x_q >= wh_q[23:16]) && (x_q <= wh_q[31:24]);

    function area;
        input [3:0] sel;                // w2 on, w2 inverted, w1 on, w1 inverted
        input [1:0] how;
        input       one;
        input       two;
        reg         a;
        reg         b;
        begin
            a = one ^ sel[0];
            b = two ^ sel[2];
            if (sel[1] && sel[3])
                case (how)
                    2'd0:    area = a | b;
                    2'd1:    area = a & b;
                    2'd2:    area = a ^ b;
                    default: area = !(a ^ b);
                endcase
            else if (sel[1])
                area = a;
            else if (sel[3])
                area = b;
            else
                area = 1'b0;
        end
    endfunction

    // BG1-4, sprites, colour math.
    wire [5:0] inside = {area(wsel_q[23:20], wlog_q[11:10], in_w1, in_w2),
                         area(wsel_q[19:16], wlog_q[9:8],   in_w1, in_w2),
                         area(wsel_q[15:12], wlog_q[7:6],   in_w1, in_w2),
                         area(wsel_q[11:8],  wlog_q[5:4],   in_w1, in_w2),
                         area(wsel_q[7:4],   wlog_q[3:2],   in_w1, in_w2),
                         area(wsel_q[3:0],   wlog_q[1:0],   in_w1, in_w2)};

    // ------------------------------------------------------------------
    // Compose: on each screen the front-most opaque layer names a colour.
    // ------------------------------------------------------------------
    localparam [2:0] L_OBJ = 3'd4, L_BACK = 3'd5;   // $2131's numbering

    wire four = (mode == 3'd0);         // four layers of four colours
    wire one  = (mode == 3'd1);

    wire [3:0] c1 = four ? {2'b00, col1_q[1:0]} : col1_q;
    wire [3:0] c2 = four ? {2'b00, col2_q[1:0]} : col2_q;

    wire [4:0] opaque = {obj_q[3:0] != 4'd0,
                         four && (col4_q != 2'd0),
                         (four || one) && (col3_q != 2'd0),
                         (four || one) && (c2 != 4'd0),
                         (four || one) && (c1 != 4'd0)};
    wire [4:0] main_on = opaque & tm_q & ~(tmw_q & inside[4:0]);
    wire [4:0] sub_on  = opaque & ts_q & ~(tsw_q & inside[4:0]);

    wire [3:0] tile_pri = {map_q[61], map_q[45], map_q[29], map_q[13]};
    wire [1:0] obj_pri  = obj_q[8:7];
    wire       bg3_top  = one && bgmode_q[3];

    function [2:0] front_of;
        input [4:0] on;
        input [3:0] hi;                 // the tiles' priority bits
        input [1:0] spr;                // the sprite pixel's priority
        input       top3;               // mode 1 with BG3 in front
        begin
            if (top3 && on[2] && hi[2])        front_of = 3'd2;
            else if (on[4] && (spr == 2'd3))   front_of = L_OBJ;
            else if (on[0] && hi[0])           front_of = 3'd0;
            else if (on[1] && hi[1])           front_of = 3'd1;
            else if (on[4] && (spr == 2'd2))   front_of = L_OBJ;
            else if (on[0])                    front_of = 3'd0;
            else if (on[1])                    front_of = 3'd1;
            else if (on[4] && (spr == 2'd1))   front_of = L_OBJ;
            else if (on[2] && hi[2])           front_of = 3'd2;
            else if (on[3] && hi[3])           front_of = 3'd3;
            else if (on[4])                    front_of = L_OBJ;
            else if (on[2])                    front_of = 3'd2;
            else if (on[3])                    front_of = 3'd3;
            else                               front_of = L_BACK;
        end
    endfunction

    wire [2:0] front_main = front_of(main_on, tile_pri, obj_pri, bg3_top);
    wire [2:0] front_sub  = front_of(sub_on, tile_pri, obj_pri, bg3_top);

    // All six colour numbers; each screen picks one.
    wire [7:0] n1 = four ? {3'b000, map_q[12:10], c1[1:0]} : {1'b0, map_q[12:10], c1};
    wire [7:0] n2 = four ? {3'b001, map_q[28:26], c2[1:0]} : {1'b0, map_q[28:26], c2};
    wire [7:0] n3 = four ? {3'b010, map_q[44:42], col3_q}  : {3'b000, map_q[44:42], col3_q};
    wire [7:0] n4 = {3'b011, map_q[60:58], col4_q};
    wire [7:0] n5 = {1'b1, obj_q[6:0]};

    function [7:0] number_of;
        input [2:0]  layer;
        input [39:0] all;
        begin
            case (layer)
                3'd0:    number_of = all[7:0];
                3'd1:    number_of = all[15:8];
                3'd2:    number_of = all[23:16];
                3'd3:    number_of = all[31:24];
                L_OBJ:   number_of = all[39:32];
                default: number_of = 8'd0;
            endcase
        end
    endfunction

    wire [39:0] numbers = {n5, n4, n3, n2, n1};

    // $2130's two-bit fields: never, outside the colour window, inside
    // it, always.
    function region;
        input [1:0] code;
        input       within;
        begin
            case (code)
                2'd0:    region = 1'b0;
                2'd1:    region = !within;
                2'd2:    region = within;
                default: region = 1'b1;
            endcase
        end
    endfunction

    wire m_black   = region(cgw_q[4:3], inside[5]);
    wire m_prevent = region(cgw_q[2:1], inside[5]);
    // Math for the layer in front; sprites only with palettes 4-7.
    wire m_layer   = (front_main == L_OBJ) ? (cgadsub_q[4] && obj_q[6])
                                           : cgadsub_q[front_main];
    wire m_empty   = cgw_q[0] && (front_sub == L_BACK);     // nothing on the sub screen
    wire m_math    = m_layer && !m_prevent;
    wire m_halve   = cgadsub_q[6] && !m_black && !m_empty;
    wire m_fixed   = !cgw_q[0] || (front_sub == L_BACK);

    reg        math_q;
    reg        halve_q;
    reg        clip_q;
    reg        usefixed_q;
    reg [14:0] mainc_q;

    function [4:0] blend;
        input [4:0] a;
        input [4:0] b;
        input       subtract;
        input       half;
        reg   [5:0] sum;
        reg   [5:0] diff;
        begin
            sum  = {1'b0, a} + {1'b0, b};
            diff = {1'b0, a} - {1'b0, b};
            if (subtract)
                blend = diff[5] ? 5'd0 : half ? {1'b0, diff[4:1]} : diff[4:0];
            else
                blend = half ? sum[5:1] : sum[5] ? 5'd31 : sum[4:0];
        end
    endfunction

    wire [14:0] other = usefixed_q ? fixed_q : cg_q;
    wire [14:0] mixed = !math_q ? mainc_q
                      : {blend(mainc_q[14:10], other[14:10], cgadsub_q[7], halve_q),
                         blend(mainc_q[9:5],   other[9:5],   cgadsub_q[7], halve_q),
                         blend(mainc_q[4:0],   other[4:0],   cgadsub_q[7], halve_q)};

    // Master brightness: (N + 1) / 16 of each channel, and nothing at 0.
    function [4:0] dim;
        input [4:0] c;
        input [3:0] n;
        reg   [9:0] product;
        begin
            product = {5'd0, c} * ({6'd0, n} + 10'd1);
            dim = (n == 4'd0) ? 5'd0 : product[8:4];
        end
    endfunction

    // ------------------------------------------------------------------
    // Everything clocked that is not a counter or a memory.
    // ------------------------------------------------------------------
    wire [14:0] vmadd_lo_n = {vmadd_q[14:8], b_din};
    wire [14:0] vmadd_hi_n = {b_din[6:0], vmadd_q[7:0]};
    wire [3:0]  ofs_reg    = b_addr[3:0] - 4'hD;    // $210D-$2114: 0-7
    wire [1:0]  ofs_layer  = ofs_reg[2:1];
    wire [6:0]  obj_first_n = oamrot_q ? oamaddr_q[8:2] : 7'd0;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            fblank_q     <= 1'b1;
            bright_q     <= 4'd0;
            obsel_q      <= 8'd0;
            oamrot_q     <= 1'b0;
            bgmode_q     <= 8'h0F;
            bgsc_q       <= 28'd0;
            nba_q        <= 12'd0;
            hofs_q       <= 44'd0;
            vofs_q       <= 40'd0;
            bgold_q      <= 8'd0;
            vinc_hi_q    <= 1'b0;
            vxlate_q     <= 2'd3;
            vstep_q      <= 2'd3;
            vmadd_q      <= 15'd0;
            vpre_q       <= 16'd0;
            m7a_q        <= 16'hFFFF;
            m7bhi_q      <= 8'hFF;
            m7old_q      <= 8'd0;
            wsel_q       <= 24'd0;
            wlog_q       <= 12'd0;
            wh_q         <= 32'd0;
            tm_q         <= 5'd0;
            ts_q         <= 5'd0;
            tmw_q        <= 5'd0;
            tsw_q        <= 5'd0;
            cgw_q        <= 5'd0;
            cgadsub_q    <= 8'd0;
            fixed_q      <= 15'd0;
            overscan_q   <= 1'b0;
            interlace_q  <= 1'b0;
            oamrel_q     <= 9'd0;
            oamaddr_q    <= 10'd0;
            oamlsb_q     <= 8'd0;
            cgaddr_q     <= 9'd0;
            cglsb_q      <= 8'd0;
            vaddr_q      <= 15'd0;
            vwdata_q     <= 8'd0;
            vwe_lo_q     <= 1'b0;
            vwe_hi_q     <= 1'b0;
            vpf_q        <= 2'b00;
            ophct_q      <= 9'h1FF;
            opvct_q      <= 9'h1FF;
            oph_ff_q     <= 1'b0;
            opv_ff_q     <= 1'b0;
            latched_q    <= 1'b0;
            wrio7_q      <= 1'b1;
            ob1_q        <= 8'd0;
            ob2_q        <= 8'd0;
            st_q         <= 4'd0;
            x_q          <= 8'd0;
            y_q          <= 8'd0;
            black_q      <= 1'b0;
            map_q        <= 64'd0;
            col1_q       <= 4'd0;
            col2_q       <= 4'd0;
            col3_q       <= 2'd0;
            col4_q       <= 2'd0;
            cgidx_q      <= 8'd0;
            subidx_q     <= 8'd0;
            math_q       <= 1'b0;
            halve_q      <= 1'b0;
            clip_q       <= 1'b0;
            usefixed_q   <= 1'b0;
            mainc_q      <= 15'd0;
            pix_valid    <= 1'b0;
            pix_rgb      <= 15'd0;
            range_over_q <= 1'b0;
            time_over_q  <= 1'b0;
            time_pend_q  <= 1'b0;
            obj_first_q  <= 7'd0;
            obj_count_q  <= 6'd0;
            look_q       <= 2'd0;
            look_idx_q   <= 7'd0;
            fs_q         <= F_IDLE;
            f_ent_q      <= 5'd0;
            f_x_q        <= 9'd0;
            f_y_q        <= 8'd0;
            f_wl_q       <= 2'd0;
            f_tile_q     <= 8'd0;
            f_attr_q     <= 8'd0;
            f_t_q        <= 6'd0;
            f_at_q       <= 10'd0;
            f_tiles_q    <= 6'd0;
            f_w0_q       <= 16'd0;
            f_w1_q       <= 16'd0;
            f_p_q        <= 3'd0;
        end else begin
            vwe_lo_q  <= 1'b0;
            vwe_hi_q  <= 1'b0;
            vpf_q     <= {vpf_q[0], 1'b0};
            pix_valid <= 1'b0;
            wrio7_q   <= wrio7;

            if (vpf_q[1])
                vpre_q <= {vq_hi, vq_lo};

            if (oam_reload_dot)
                oamaddr_q <= {oamrel_q, 1'b0};

            if (wrio7_q && !wrio7) begin
                ophct_q   <= h_q;
                opvct_q   <= v_q;
                latched_q <= 1'b1;
            end

            // -- sprites: who is on the next line ----------------------
            if (look_q == 2'd2) begin
                if (l_keep) begin
                    if (obj_count_q != 6'd32)
                        obj_count_q <= obj_count_q + 6'd1;
                    else
                        range_over_q <= 1'b1;
                end
                look_q <= 2'd0;
            end else if (look_q == 2'd1) begin
                look_q <= 2'd2;
            end

            if (line_dot) begin
                obj_count_q <= 6'd0;
                obj_first_q <= obj_first_n;
                if (time_pend_q)
                    time_over_q <= 1'b1;
                time_pend_q <= 1'b0;
                if ((v_n == 9'd0) && !fblank_q) begin
                    range_over_q <= 1'b0;
                    time_over_q  <= 1'b0;
                end
            end

            if (obj_look_dot) begin
                look_q     <= 2'd1;
                look_idx_q <= (line_dot ? obj_first_n : obj_first_q) + h_n[7:1];
            end

            // -- sprites: their tiles, into the line buffer ------------
            case (fs_q)
                F_LIST: fs_q <= F_OAM0;
                F_OAM0: fs_q <= F_OAM1;
                F_OAM1: begin
                    f_x_q  <= f_x_in;
                    f_y_q  <= oam_lo_q[15:8];
                    f_wl_q <= f_dims[3:2];
                    fs_q   <= F_ATTR;
                end
                F_ATTR: begin
                    f_tile_q <= oam_lo_q[7:0];
                    f_attr_q <= oam_lo_q[15:8];
                    f_t_q    <= f_start;
                    f_at_q   <= {f_x_q[8], f_x_q} + {1'b0, f_start, 3'b000};
                    fs_q     <= F_TILE;
                end
                F_TILE: begin
                    if (f_spent) begin
                        if (f_ent_q == 5'd0) begin
                            fs_q <= F_IDLE;
                        end else begin
                            f_ent_q <= f_ent_q - 5'd1;
                            fs_q    <= F_LIST;
                        end
                    end else if (f_tiles_q == 6'd34) begin
                        time_pend_q <= 1'b1;
                        fs_q        <= F_IDLE;
                    end else begin
                        f_tiles_q <= f_tiles_q + 6'd1;
                        vaddr_q   <= f_addr;
                        fs_q      <= F_ROW1;
                    end
                end
                F_ROW1: begin
                    vaddr_q <= f_addr + 15'd8;
                    fs_q    <= F_GET0;
                end
                F_GET0: begin
                    f_w0_q <= {vq_hi, vq_lo};
                    fs_q   <= F_GET1;
                end
                F_GET1: begin
                    f_w1_q <= {vq_hi, vq_lo};
                    f_p_q  <= 3'd0;
                    fs_q   <= F_PIX;
                end
                F_PIX: begin
                    f_p_q <= f_p_q + 3'd1;
                    if (f_p_q == 3'd7) begin
                        f_t_q  <= f_t_q + 6'd1;
                        f_at_q <= f_at_q + 10'd8;
                        fs_q   <= F_TILE;
                    end
                end
                default: ;
            endcase

            if (obj_fetch_dot && (obj_count_q != 6'd0)) begin
                f_ent_q   <= obj_count_q[4:0] - 5'd1;
                f_tiles_q <= 6'd0;
                fs_q      <= F_LIST;
            end
            // Forced blank hands VRAM back to the program at once.
            if (fblank_q)
                fs_q <= F_IDLE;

            // -- the pixel engine --------------------------------------
            if (pixel_dot) begin
                st_q    <= 4'd1;
                x_q     <= x_n[7:0];
                y_q     <= y_n[7:0];
                black_q <= fblank_q;
            end else if (st_q != 4'd0) begin
                st_q <= st_q + 4'd1;        // 15 wraps to idle
            end

            if (out_go)
                vaddr_q <= fetch_addr;

            if (in_go && !in_chr)
                map_q[16 * in_layer +: 16] <= {vq_hi, vq_lo};
            if (in_go && in_chr) begin
                case (in_layer)
                    2'd0: begin
                        if (in_pair) col1_q[3:2] <= {vq_hi[i_bit], vq_lo[i_bit]};
                        else         col1_q[1:0] <= {vq_hi[i_bit], vq_lo[i_bit]};
                    end
                    2'd1: begin
                        if (in_pair) col2_q[3:2] <= {vq_hi[i_bit], vq_lo[i_bit]};
                        else         col2_q[1:0] <= {vq_hi[i_bit], vq_lo[i_bit]};
                    end
                    2'd2:    col3_q <= {vq_hi[i_bit], vq_lo[i_bit]};
                    default: col4_q <= {vq_hi[i_bit], vq_lo[i_bit]};
                endcase
            end

            if (st_q == 4'd11) begin
                cgidx_q    <= number_of(front_main, numbers);
                subidx_q   <= number_of(front_sub, numbers);
                math_q     <= m_math;
                halve_q    <= m_halve;
                clip_q     <= m_black;
                usefixed_q <= m_fixed;
            end

            if (st_q == 4'd13)
                mainc_q <= clip_q ? 15'd0 : cg_q;

            if (st_q == 4'd14) begin
                pix_valid <= 1'b1;
                pix_rgb   <= black_q ? 15'd0
                           : {dim(mixed[14:10], bright_q), dim(mixed[9:5], bright_q),
                              dim(mixed[4:0], bright_q)};
            end

            // -- writes ------------------------------------------------
            if (b_wr) begin
                case (b_addr)
                    6'h00: begin
                        fblank_q <= b_din[7];
                        bright_q <= b_din[3:0];
                        if (fblank_q && !b_din[7] && (v_q == vbl_line))
                            oamaddr_q <= {oamrel_q, 1'b0};
                    end
                    6'h01: obsel_q <= b_din;
                    6'h02: begin
                        oamrel_q[7:0] <= b_din;
                        oamaddr_q     <= {oamrel_q[8], b_din, 1'b0};
                    end
                    6'h03: begin
                        oamrel_q[8] <= b_din[0];
                        oamrot_q    <= b_din[7];
                        oamaddr_q   <= {b_din[0], oamrel_q[7:0], 1'b0};
                    end
                    6'h04: begin
                        if (!oamaddr_q[0])
                            oamlsb_q <= b_din;
                        oamaddr_q <= oamaddr_q + 10'd1;
                    end
                    6'h05: bgmode_q <= b_din;
                    6'h07: bgsc_q[6:0]   <= b_din[6:0];
                    6'h08: bgsc_q[13:7]  <= b_din[6:0];
                    6'h09: bgsc_q[20:14] <= b_din[6:0];
                    6'h0A: bgsc_q[27:21] <= b_din[6:0];
                    6'h0B: nba_q[5:0]  <= {b_din[6:4], b_din[2:0]};
                    6'h0C: nba_q[11:6] <= {b_din[6:4], b_din[2:0]};
                    6'h0D, 6'h0E, 6'h0F, 6'h10, 6'h11, 6'h12, 6'h13, 6'h14: begin
                        if (ofs_reg[0])
                            vofs_q[10 * ofs_layer +: 10] <= {b_din[1:0], bgold_q};
                        else
                            hofs_q[11 * ofs_layer +: 11] <=
                                {b_din[2:0], bgold_q[7:3], hofs_q[11 * ofs_layer + 8 +: 3]};
                        bgold_q <= b_din;
                        if (ofs_layer == 2'd0)
                            m7old_q <= b_din;
                    end
                    6'h15: begin
                        vinc_hi_q <= b_din[7];
                        vxlate_q  <= b_din[3:2];
                        vstep_q   <= b_din[1:0];
                    end
                    6'h16: begin
                        vmadd_q <= vmadd_lo_n;
                        if (!rendering) begin
                            vaddr_q <= xlate(vxlate_q, vmadd_lo_n);
                            vpf_q   <= 2'b01;
                        end
                    end
                    6'h17: begin
                        vmadd_q <= vmadd_hi_n;
                        if (!rendering) begin
                            vaddr_q <= xlate(vxlate_q, vmadd_hi_n);
                            vpf_q   <= 2'b01;
                        end
                    end
                    6'h18, 6'h19: begin
                        if (!rendering) begin
                            vaddr_q  <= xlate(vxlate_q, vmadd_q);
                            vwdata_q <= b_din;
                            vwe_lo_q <= !b_addr[0];
                            vwe_hi_q <= b_addr[0];
                        end
                        if (b_addr[0] == vinc_hi_q)
                            vmadd_q <= vmadd_q + vstep;
                    end
                    6'h1B: begin
                        m7a_q   <= {b_din, m7old_q};
                        m7old_q <= b_din;
                    end
                    6'h1C: begin
                        m7bhi_q <= b_din;
                        m7old_q <= b_din;
                    end
                    6'h1D, 6'h1E, 6'h1F, 6'h20: m7old_q <= b_din;
                    6'h21: cgaddr_q <= {b_din, 1'b0};
                    6'h22: begin
                        if (!cgaddr_q[0])
                            cglsb_q <= b_din;
                        cgaddr_q <= cgaddr_q + 9'd1;
                    end
                    6'h23: wsel_q[7:0]   <= b_din;
                    6'h24: wsel_q[15:8]  <= b_din;
                    6'h25: wsel_q[23:16] <= b_din;
                    6'h26: wh_q[7:0]     <= b_din;
                    6'h27: wh_q[15:8]    <= b_din;
                    6'h28: wh_q[23:16]   <= b_din;
                    6'h29: wh_q[31:24]   <= b_din;
                    6'h2A: wlog_q[7:0]   <= b_din;
                    6'h2B: wlog_q[11:8]  <= b_din[3:0];
                    6'h2C: tm_q  <= b_din[4:0];
                    6'h2D: ts_q  <= b_din[4:0];
                    6'h2E: tmw_q <= b_din[4:0];
                    6'h2F: tsw_q <= b_din[4:0];
                    6'h30: cgw_q <= {b_din[7:4], b_din[1]};
                    6'h31: cgadsub_q <= b_din;
                    6'h32: begin
                        if (b_din[5]) fixed_q[4:0]   <= b_din[4:0];
                        if (b_din[6]) fixed_q[9:5]   <= b_din[4:0];
                        if (b_din[7]) fixed_q[14:10] <= b_din[4:0];
                    end
                    6'h33: begin
                        overscan_q  <= b_din[2];
                        interlace_q <= b_din[0];
                    end
                    default: ;
                endcase
            end

            // -- reads -------------------------------------------------
            if (b_rd) begin
                if (rd_ppu1)
                    ob1_q <= b_dout;
                if (rd_ppu2)
                    ob2_q <= b_dout;
                case (b_addr)
                    6'h37: begin
                        if (wrio7) begin
                            ophct_q   <= h_q;
                            opvct_q   <= v_q;
                            latched_q <= 1'b1;
                        end
                    end
                    6'h38: oamaddr_q <= oamaddr_q + 10'd1;
                    6'h39, 6'h3A: begin
                        // $2139 is the low byte and the odd address.
                        if ((b_addr == 6'h3A) == vinc_hi_q) begin
                            if (!rendering) begin
                                vaddr_q <= xlate(vxlate_q, vmadd_q);
                                vpf_q   <= 2'b01;
                            end
                            vmadd_q <= vmadd_q + vstep;
                        end
                    end
                    6'h3B: cgaddr_q <= cgaddr_q + 9'd1;
                    6'h3C: oph_ff_q <= !oph_ff_q;
                    6'h3D: opv_ff_q <= !opv_ff_q;
                    6'h3F: begin
                        oph_ff_q <= 1'b0;
                        opv_ff_q <= 1'b0;
                        if (wrio7)
                            latched_q <= 1'b0;
                    end
                    default: ;
                endcase
            end
        end
    end
endmodule
