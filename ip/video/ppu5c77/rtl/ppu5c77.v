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
//   multiplier, the counter latches, the two open-bus latches, and the
//   backgrounds of modes 0 and 1 on the main screen at master
//   brightness. What is not: sprites, the sub screen and colour math,
//   windows, mosaic, modes 2 to 7, hi-res and interlaced drawing. In a
//   mode that is not here the frame is the backdrop colour, `hires`
//   stays low, and the registers of a function that is not here are not
//   stored.
//
//   The raster. One dot per `dot_en`; `h` counts 0-339 and `v` 0-261
//   (0-311 with PAL set). The counters start at 0, 0.
//
//     h = 0          `vblank` is set on a line from 225 on (240 with
//                    overscan, $2133 bit 2) and cleared on line 0
//     h = 1          `hblank` falls; on line 0 `field` turns over
//     h = 10         on the first line of the blank, the OAM address is
//                    reloaded from $2102/3 unless the display is forced
//                    blank
//     h = 22..277    a pixel, on lines 1 to 224 (239): `pix_x` = h - 22,
//                    `pix_y` = v - 1
//     h = 274        `hblank` rises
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
//   to the dot). `pix_valid` is high for one clock, fourteen clocks after
//   the `dot_en` of its dot.
//
//   The pixel. Nothing is remembered from one dot to the next: each dot
//   reads the tile map entry of every layer and then the character rows
//   they name, eight words in all, from where the scroll registers put
//   that dot *now*. A register written between two dots is in force from
//   the second. The part itself fetches a tile ahead and shifts it out,
//   so on the part a mid-line write lands some dots later than here; a
//   write made in the horizontal blank, which is where a program and
//   HDMA make them, is the same in both.
//
//     clocks 1-8     one VRAM address a clock: the maps, then the
//                    character rows
//     clocks 3-10    the words come back, two clocks behind
//     clock 11       the front-most opaque layer chooses a colour number
//     clocks 12-13   CGRAM answers; master brightness scales it
//     clock 14       `pix_valid`
//
//   Front to back [ANO], with H a tile whose priority bit is set:
//
//     mode 0     1H 2H 1L 2L 3H 4H 3L 4L     colour 32*(n-1) + 4*pal + c
//     mode 1     1H 2H 1L 2L 3H 3L           colour 16*pal + c (BG3: 4*pal)
//                with $2105 bit 3, 3H goes to the front
//
//   Colour 0 of a tile is transparent and CGRAM entry 0 is behind
//   everything. A layer is drawn when its bit of $212C is set. With the
//   display forced blank ($2100 bit 7) pixels still come out, black.
//   Master brightness N scales each channel by (N + 1) / 16, and N = 0 is
//   black [FS]; the result is kept to five bits, which is this block's
//   choice — the part does it in its converter.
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
//     $2102/3     w   OAM address: nine bits, reloaded whole by either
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
//     $212C       w   main screen enables (the four backgrounds)
//     $2133       w   overscan, interlace
//     $2134-6     r   signed product of $211B (16 bits) and the last
//                     byte written to $211C
//     $2137       r   strobe: latch the counters, if `wrio7` is high
//     $2138       r   OAM data
//     $2139/A     r   VRAM data, one access behind: the prefetch
//                     register is refilled *before* the address steps
//     $213B       r   CGRAM data
//     $213C/D     r   the latched H and V, low byte then bit 8
//     $213E       r   chip version 1 (the sprite flags are not here yet)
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
//   CGRAM are written at any time.
//
// What it does not do, beyond what is not built yet
//   - The fetch pipeline's delay, as above: a register written in the
//     middle of a line takes effect at the next dot.
//   - The OAM address is not disturbed by drawing. On the part it is
//     [FS, ANO], in a way neither document can state.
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
//   one, CGRAM 256 words of fifteen bits; each has one write port and one
//   registered read port.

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
    reg [3:0]  tm_q;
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
    reg [3:0] st_q;                     // 0 idle, 1-14 the clocks of a pixel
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
    // OAM: 256 words and the 32 bytes above them.
    // ------------------------------------------------------------------
    reg [15:0] oam_lo [0:255];
    reg [7:0]  oam_hi [0:31];
    reg [15:0] oam_lo_q;
    reg [7:0]  oam_hi_q;

    wire wr_oam    = b_wr && (b_addr == 6'h04);
    wire oam_we_lo = wr_oam && !oamaddr_q[9] && oamaddr_q[0];
    wire oam_we_hi = wr_oam && oamaddr_q[9];

    always @(posedge clk) begin
        if (oam_we_lo)
            oam_lo[oamaddr_q[8:1]] <= {b_din, oamlsb_q};
        oam_lo_q <= oam_lo[oamaddr_q[8:1]];
    end

    always @(posedge clk) begin
        if (oam_we_hi)
            oam_hi[oamaddr_q[4:0]] <= b_din;
        oam_hi_q <= oam_hi[oamaddr_q[4:0]];
    end

    wire [7:0] oam_byte = oamaddr_q[9] ? oam_hi_q
                        : oamaddr_q[0] ? oam_lo_q[15:8]
                        :                oam_lo_q[7:0];

    // ------------------------------------------------------------------
    // CGRAM.
    // ------------------------------------------------------------------
    reg [14:0] cgram [0:255];
    reg [14:0] cg_q;
    reg [7:0]  cgidx_q;                 // the colour number of this pixel

    wire       cg_we    = b_wr && (b_addr == 6'h22) && cgaddr_q[0];
    wire [7:0] cg_raddr = (st_q == 4'd12) ? cgidx_q : cgaddr_q[8:1];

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
            6'h3E:   b_dout = {3'b000, ob1_q[4], 4'd1};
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
    // Compose: the front-most opaque layer names a colour.
    // ------------------------------------------------------------------
    wire four = (mode == 3'd0);         // four layers of four colours
    wire one  = (mode == 3'd1);

    wire [3:0] c1 = four ? {2'b00, col1_q[1:0]} : col1_q;
    wire [3:0] c2 = four ? {2'b00, col2_q[1:0]} : col2_q;

    wire on1 = (four || one) && tm_q[0] && (c1 != 4'd0);
    wire on2 = (four || one) && tm_q[1] && (c2 != 4'd0);
    wire on3 = (four || one) && tm_q[2] && (col3_q != 2'd0);
    wire on4 = four && tm_q[3] && (col4_q != 2'd0);

    wire p1 = map_q[13];
    wire p2 = map_q[29];
    wire p3 = map_q[45];
    wire p4 = map_q[61];

    wire [2:0] front = (one && bgmode_q[3] && on3 && p3) ? 3'd3
                     : (on1 && p1) ? 3'd1
                     : (on2 && p2) ? 3'd2
                     : on1         ? 3'd1
                     : on2         ? 3'd2
                     : (on3 && p3) ? 3'd3
                     : (on4 && p4) ? 3'd4
                     : on3         ? 3'd3
                     : on4         ? 3'd4
                     :               3'd0;

    reg [7:0] colour;
    always @* begin
        case (front)
            3'd1:    colour = four ? {3'b000, map_q[12:10], c1[1:0]}
                                   : {1'b0, map_q[12:10], c1};
            3'd2:    colour = four ? {3'b001, map_q[28:26], c2[1:0]}
                                   : {1'b0, map_q[28:26], c2};
            3'd3:    colour = four ? {3'b010, map_q[44:42], col3_q}
                                   : {3'b000, map_q[44:42], col3_q};
            3'd4:    colour = {3'b011, map_q[60:58], col4_q};
            default: colour = 8'd0;
        endcase
    end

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

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            fblank_q    <= 1'b1;
            bright_q    <= 4'd0;
            bgmode_q    <= 8'h0F;
            bgsc_q      <= 28'd0;
            nba_q       <= 12'd0;
            hofs_q      <= 44'd0;
            vofs_q      <= 40'd0;
            bgold_q     <= 8'd0;
            vinc_hi_q   <= 1'b0;
            vxlate_q    <= 2'd3;
            vstep_q     <= 2'd3;
            vmadd_q     <= 15'd0;
            vpre_q      <= 16'd0;
            m7a_q       <= 16'hFFFF;
            m7bhi_q     <= 8'hFF;
            m7old_q     <= 8'd0;
            tm_q        <= 4'd0;
            overscan_q  <= 1'b0;
            interlace_q <= 1'b0;
            oamrel_q    <= 9'd0;
            oamaddr_q   <= 10'd0;
            oamlsb_q    <= 8'd0;
            cgaddr_q    <= 9'd0;
            cglsb_q     <= 8'd0;
            vaddr_q     <= 15'd0;
            vwdata_q    <= 8'd0;
            vwe_lo_q    <= 1'b0;
            vwe_hi_q    <= 1'b0;
            vpf_q       <= 2'b00;
            ophct_q     <= 9'h1FF;
            opvct_q     <= 9'h1FF;
            oph_ff_q    <= 1'b0;
            opv_ff_q    <= 1'b0;
            latched_q   <= 1'b0;
            wrio7_q     <= 1'b1;
            ob1_q       <= 8'd0;
            ob2_q       <= 8'd0;
            st_q        <= 4'd0;
            x_q         <= 8'd0;
            y_q         <= 8'd0;
            black_q     <= 1'b0;
            map_q       <= 64'd0;
            col1_q      <= 4'd0;
            col2_q      <= 4'd0;
            col3_q      <= 2'd0;
            col4_q      <= 2'd0;
            cgidx_q     <= 8'd0;
            pix_valid   <= 1'b0;
            pix_rgb     <= 15'd0;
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

            // -- the pixel engine --------------------------------------
            if (pixel_dot) begin
                st_q    <= 4'd1;
                x_q     <= x_n[7:0];
                y_q     <= y_n[7:0];
                black_q <= fblank_q;
            end else if (st_q == 4'd14) begin
                st_q <= 4'd0;
            end else if (st_q != 4'd0) begin
                st_q <= st_q + 4'd1;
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

            if (st_q == 4'd11)
                cgidx_q <= colour;

            if (st_q == 4'd13) begin
                pix_valid <= 1'b1;
                pix_rgb   <= black_q ? 15'd0
                           : {dim(cg_q[14:10], bright_q), dim(cg_q[9:5], bright_q),
                              dim(cg_q[4:0], bright_q)};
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
                    6'h02: begin
                        oamrel_q[7:0] <= b_din;
                        oamaddr_q     <= {oamrel_q[8], b_din, 1'b0};
                    end
                    6'h03: begin
                        oamrel_q[8] <= b_din[0];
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
                    6'h2C: tm_q <= b_din[3:0];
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
