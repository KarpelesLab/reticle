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
//   What is here: the raster counters and blanking flags, the whole
//   register port with its three memories, the multiplier, the counter
//   latches, the two open-bus latches, the backgrounds of all eight
//   modes (offset-per-tile, 256 colours, direct colour, the mode 7
//   matrix and EXTBG, the 512-dot modes), mosaic, sprites with their two
//   limits and flags, the two windows, the main and sub screens and
//   colour math, pseudo-hi-res, and interlace as far as it changes what
//   is drawn. What is not is listed at the end of this header; the
//   largest is that $2134-6 do not show mode 7's products.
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
//   `dot_en` pulses must be **at least sixteen clocks apart** — which the
//   console's clock plan gives exactly (four system clocks to the master
//   clock, four master clocks to the dot). A dot reads VRAM and decides
//   its pixel in its own fifteen clocks; the colour is then looked up,
//   mixed and dimmed in four more, alongside the next dot's reads.
//   `pix_valid` is high for one clock, **twenty clocks after the
//   `dot_en` of its dot**, with `pix_x` and `pix_y` its own. The sprite
//   reader counts on the same sixteen: its worst line is 600 clocks'
//   work in the 1328 between dot 278 and dot 22.
//
//   The pixel. Nothing of the backgrounds is remembered from one dot to
//   the next (mosaic apart): each dot reads the tile map entry of every
//   layer and then the character rows they name, from where the scroll
//   registers put that dot *now*. A register written between two dots —
//   sixteen clocks or more after the first's `dot_en` — is in force from
//   the second. The part itself fetches a tile ahead and shifts it out,
//   so on the part a mid-line write lands some dots later than here; a
//   write made in the horizontal blank, which is where a program and
//   HDMA make them, is the same in both.
//
//     clocks 1-11    one VRAM address a clock at the most, in an order
//                    that depends on the mode: BG3's offset entries, the
//                    maps, the character rows; or mode 7's four products
//                    a coordinate, then its map byte, then its pixel
//     clocks 3-13    the words come back, two clocks behind
//     clock 14       each layer's pixel is kept, or with mosaic the one
//                    its block began with is; the windows
//     clock 15       the front-most opaque layer of the main screen and
//                    of the sub screen each name a colour
//     clocks 16-19   CGRAM answers twice; colour math; master brightness
//     clock 20       `pix_valid`; on a line of 512 dots this is the sub
//                    screen's pixel and the main screen's follows at 21
//
//   Front to back [ANO], with H a tile whose priority bit is set and Sn
//   a sprite pixel of priority n:
//
//     mode 0     S3 1H 2H S2 1L 2L S1 3H 4H S0 3L 4L
//                colour 32*(n-1) + 4*pal + c
//     mode 1     S3 1H 2H S2 1L 2L S1 3H S0 3L
//                colour 16*pal + c (BG3: 4*pal + c)
//                with $2105 bit 3, 3H goes to the front
//     modes 2-6  S3 1H S2 2H S1 1L S0 2L
//                BG1 of 16 colours, or 256 in modes 3 and 4, where the
//                colour is c alone; BG2 of 16 colours in modes 2 and 3
//                and 4 in modes 4 and 5; mode 6 has no BG2
//     mode 7     S3 S2 2H S1 1 S0 2L
//                BG1's colour is the byte; BG2 is there with EXTBG
//                ($2133 bit 6) and is the same byte: its low seven bits
//                the colour, its top bit the priority
//     sprites    colour 128 + 16*pal + c
//
//   Colour 0 of a tile is transparent and CGRAM entry 0 is behind
//   everything. With the display forced blank ($2100 bit 7) pixels still
//   come out, black. Master brightness N scales each channel by
//   (N + 1) / 16, and N = 0 is black [FS]; the result is kept to five
//   bits, which is this block's choice — the part does it in its
//   converter.
//
//   Direct colour ($2130 bit 0) [FS "Direct Color Mode"]. A 256-colour
//   BG1 pixel — modes 3, 4 and 7 — is not looked up but is itself the
//   colour: BBGGGRRR, with the tile's three palette bits as one more bit
//   of each, to BBb00 GGGg0 RRRr0. Mode 7 has no palette bits. Colour 0
//   is still transparent. This holds on the sub screen too.
//
//   Offset per tile, modes 2 and 4 [ANO "Backgrounds"]. Number a layer's
//   tiles across the screen from 0 as its own fine scroll cuts them.
//   Tile 0 is scrolled as usual. Tile n takes the (n-1)-th entry along
//   the top of BG3's map — at BG3's own scroll, less its low three bits
//   across — and if that entry's bit for the layer is set (bit 13 for
//   BG1, 14 for BG2) the entry's low ten bits stand in for the layer's
//   scroll register: across, where the layer's own low three bits are
//   kept; or down. In mode 2 the entry for down is the one a tile row
//   below the entry for across. In mode 4 there is one entry and its
//   bit 15 says which it is. BG3's tile size counts: with 16 x 16 tiles
//   one entry serves two tiles of the layer, and the row below is the
//   same row.
//
//   Mode 7 [ANO $211F, FS "SNES PPU Rotation/Scaling"]. One layer whose
//   map is 128 x 128 bytes in the low bytes of VRAM's first 16 K words
//   and whose 256 characters are 64 pixels each in the high bytes. For
//   screen x on line y, with A to D the signed sixteen-bit matrix, CX
//   and CY the centre and H and V the scroll (thirteen bits, signed):
//
//     X = (A*clip(H-CX) & ~63) + (B*y & ~63) + (B*clip(V-CY) & ~63)
//         + (CX << 8) + A*x
//     Y = (C*clip(H-CX) & ~63) + (D*y & ~63) + (D*clip(V-CY) & ~63)
//         + (CY << 8) + C*x
//
//   where clip keeps ten bits and the sign, and x and y are turned over
//   (XOR 255) by $211A's flips. Bits 17-8 of each are the pixel in a
//   1024 x 1024 field. Beyond it, by $211A bits 7-6: the field repeats,
//   or the pixel is transparent, or it comes from character 0. The sums
//   are kept whole, in 28 bits; whether the part keeps as many is not
//   said by either document.
//
//   Mosaic ($2106) [FS, ANO]. Blocks of N x N dots from the left edge
//   and from line 1; in a layer that has it, every dot of a block shows
//   the block's first dot of its first line. Across, the layer's pixel
//   is simply kept for N dots — before windows and priority, so a block
//   can be partly hidden. Down, the line the layer is read at stays the
//   block's first; a block that has begun is finished at the size it
//   began with [FS]. In mode 7 BG2 goes down by BG1's bit and across by
//   its own [ANO]. Sprites have none.
//
//   Lines of 512 dots [ANO "Backgrounds", "Rendering the Screen"; FS
//   "SNES PPU Resolution"]. In modes 5 and 6, and in any other mode with
//   pseudo-hi-res ($2133 bit 3), a dot is two pixels: **the sub
//   screen's on the left and the main screen's on the right**. Then
//   `hires` is high with `pix_valid`, `pix_valid` is high for two clocks
//   running, and `pix_x` is 2x and then 2x + 1. A consumer that wants
//   256 pixels takes those with `pix_x[0]` set and reads `pix_x[8:1]`;
//   with `hires` low nothing is different from before.
//
//     - Modes 5 and 6. A tile is sixteen half-dots across — eight dots,
//       two characters side by side — whatever its size bit says; the
//       bit still makes it sixteen lines tall. Of each dot's two
//       half-dots the left is the layer's pixel on the sub screen and
//       the right its pixel on the main screen, so a plain picture wants
//       the same layers on both. Scrolling is in whole dots. Under
//       mosaic a layer shows its block's first *left* half-dot on both
//       screens. Mode 6 is one layer with offset-per-tile as mode 2 has
//       it, BG3's entries being eight dots across too.
//     - The sub screen's pixel. Where the sub screen is empty it is
//       CGRAM entry 0, not the fixed colour [FS]. What was done to the
//       main screen's pixel *on its left* — the dot before's — is done
//       to it [ANO]: made black if that was clipped; the fixed colour
//       added or subtracted if it was there; that main pixel itself, as
//       it was before its own math, added or subtracted where the sub
//       screen was; halved if that was. The first of a line has nothing
//       on its left and nothing done to it, which is this block's
//       choice: [ANO] says it is unknown.
//     - The main screen's pixel is what it would be on a line of 256.
//
//   Interlace ($2133 bit 0) adds a line to every other frame, puts
//   `interlace` high, and changes what is drawn in two places only. In
//   modes 5 and 6 a line is two half-lines and the frame shows one of
//   each pair, the second when `field` is high: the layer is read at
//   2 * line + field (at 2 * line under mosaic). With $2133 bit 1 a
//   sprite is half as many lines tall and shows every other row of
//   itself, likewise by `field`. `pix_y` is the line in every case; a
//   consumer that wants 448 lines puts `field` under it.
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
//     $2106       w   mosaic size, and which layers
//     $2107-A     w   map base and size per layer
//     $210B/C     w   character base per layer
//     $210D-14    w   scroll, write-twice through one shared latch
//     $2115       w   VRAM step (1, 32, 128), stepping byte, translation
//     $2116/7     w   VRAM word address; either write prefetches
//     $2118/9     w   VRAM data
//     $211A       w   mode 7: flips, and what lies outside the map
//     $211B-20    w   mode 7: A, B, C, D, centre X and Y, write-twice
//                     through one latch shared with $210D/E, which are
//                     mode 7's scroll as well as BG1's
//     $2121/2     w   CGRAM address and data
//     $2123-5     w   windows used and inverted, per layer
//     $2126-9     w   window edges
//     $212A/B     w   window combining logic, per layer
//     $212C/D     w   main and sub screen layers
//     $212E/F     w   layers the windows remove from main and sub
//     $2130       w   clip to black, prevent math, sub screen or fixed,
//                     direct colour
//     $2131       w   subtract, halve, math per layer
//     $2132       w   the fixed colour, a channel or more at a time
//     $2133       w   EXTBG, pseudo-hi-res, overscan, sprite
//                     interlace, interlace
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
// What it does not do
//   - The fetch pipeline's delay, as above: a register written in the
//     middle of a line takes effect at the next dot.
//   - Offset per tile is read as [ANO]'s prose has it, by tiles. The
//     formula beside that prose ("hopefully these calculations are
//     right") rounds the screen position instead and differs from it
//     when the layer's fine scroll is not zero.
//   - $2134-6 are always A times the high byte of B. On the part they
//     show the matrix products while mode 7 is drawn, and [FS] lists
//     which product at which half-dot; but a read here is not placed
//     within a dot, let alone a half-dot, so there is nothing to hang
//     the list on.
//   - Which field shows which half-lines, and which rows of a
//     half-height sprite, is a reading: [ANO] says only that $213F bit 7
//     "indicates" it.
//   - [FS] says colour math does not work in modes 5 and 6; [ANO]
//     describes it working on both halves of a dot, and that is what is
//     here. [FS] also reports a glitch in the windows at 512 dots and
//     does not say what it is.
//   - The mosaic's lines are counted at dot 0 of each line and from
//     line 1. [ANO] has the count restart when $2106 is written, and is
//     not sure of it; [FS] does not know the dot.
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
    parameter PAL = 0,                  // 1: 312 lines, and $213F says so
    parameter SS_ENABLE = 0             // 1: wire up the save-state ports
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
    output wire        interlace,       // $2133 bit 0: `field` says which half-lines

    // To the frame buffer.
    output reg         pix_valid,
    output reg  [8:0]  pix_x,           // 0-255, or 0-511 with `hires`
    output wire [8:0]  pix_y,
    output reg  [14:0] pix_rgb,         // {blue, green, red}
    output wire        hires,           // this pixel is one of 512: two to a dot

    // Save-state. `ss_o` is every functional scalar flip-flop of this
    // block — the raster counters, the whole register file, the fetch and
    // colour-math pipelines, the sprite reader, the latches, and the
    // registered read port of each memory — concatenated in the fixed
    // order documented at the `SS_*` localparams below. To restore, drive
    // `ss_i` with a value previously read from `ss_o`, raise `ss_en` to
    // pause the block (no `dot_en`, no bus strobe) and pulse `ss_we` for
    // one clock; the whole scalar state loads on that edge. Width `SS_W`.
    //
    // The five block RAMs — VRAM (64 KiB, the two byte planes on one
    // address), CGRAM (256 words of 15 bits), OAM (a 256-word memory and a
    // 32-byte one), the sprite line buffer (256 words of 9) and the sprite
    // candidate list (32 words of 7) — cannot ride `ss_o`; each is streamed
    // through an addressed port that borrows its one write port and its one
    // registered read port while the block is paused (`ss_en` high, the way
    // ppu2c02's `ss_oam_*` port does): set the address, step, and the word
    // is at `ss_*_rdata`; raise `ss_*_we` to write `ss_*_wdata`. What
    // the unit last read of each memory is kept across the stream, so
    // streaming out does not disturb the running state. `ss_oam_addr`
    // bit 8 selects the 32-byte high table (indexed by bits 4-0) over the
    // 256-word low table. With `SS_ENABLE` 0 every path below folds to a
    // constant and a consumer that leaves these ports unconnected pays
    // nothing.
    //
    // **The memories are block RAM with the port as without it**: the
    // port costs lookup tables and flip-flops, and no memory. Each of
    // VRAM's planes, OAM's words, CGRAM and the line buffer has one read
    // register, which the stream borrows with the address; see VRAM for
    // how the unit keeps what it had read. `tests/ip_ppu5c77_footprint.rs`
    // holds both builds to it on an XC7A100T.
    output wire [1360:0]   ss_o,
    input  wire [1360:0]   ss_i,
    input  wire            ss_we,
    input  wire            ss_en,

    input  wire [14:0]     ss_vram_addr,
    input  wire            ss_vram_we,
    input  wire [15:0]     ss_vram_wdata,   // {hi plane, lo plane}
    output wire [15:0]     ss_vram_rdata,

    input  wire [7:0]      ss_cgram_addr,
    input  wire            ss_cgram_we,
    input  wire [14:0]     ss_cgram_wdata,
    output wire [14:0]     ss_cgram_rdata,

    input  wire [8:0]      ss_oam_addr,     // bit 8: the 32-byte high table
    input  wire            ss_oam_we,
    input  wire [15:0]     ss_oam_wdata,    // low table: whole word; high: [7:0]
    output wire [15:0]     ss_oam_rdata,

    input  wire [7:0]      ss_objbuf_addr,
    input  wire            ss_objbuf_we,
    input  wire [8:0]      ss_objbuf_wdata,
    output wire [8:0]      ss_objbuf_rdata,

    input  wire [4:0]      ss_objlist_addr,
    input  wire            ss_objlist_we,
    input  wire [6:0]      ss_objlist_wdata,
    output wire [6:0]      ss_objlist_rdata
);
    // ------------------------------------------------------------------
    // Save-state layout. `SS_SCALAR` is the one big concatenation restored
    // in the main clocked block; the memory read-port registers and the
    // multiplier are driven in their own always blocks and so occupy named
    // offsets after it, restored there. Order within `SS_SCALAR` matches
    // its `assign` and its restore branch exactly, so the two cannot drift.
    // ------------------------------------------------------------------
    localparam SS_SCALAR   = 0;     localparam SS_SCALAR_W = 1245;
    localparam SS_RASTER   = 1245;  // h_q, v_q, field_q, hblank_q, vblank_q (21)
    // What the unit last read of each memory: the layout is the one the
    // port had when each of these was a register of its own.
    localparam SS_VQLO     = 1266;  // vq_lo    [7:0]
    localparam SS_VQHI     = 1274;  // vq_hi    [7:0]
    localparam SS_OAMLO    = 1282;  // oam_lo_q [15:0]
    localparam SS_OAMHI    = 1298;  // oam_hi_q [7:0]
    localparam SS_CG       = 1306;  // cg_q     [14:0]
    localparam SS_OBJ      = 1321;  // obj_q    [8:0]
    localparam SS_LIST     = 1330;  // list_q   [6:0]
    localparam SS_MPY      = 1337;  // mpy_q    [23:0]
    localparam SS_W        = 1361;

    // High when the save port owns the memories and the block is paused.
    // Both fold to a constant zero unless the build sets `SS_ENABLE`.
    wire ss_mem  = (SS_ENABLE != 0) & ss_en;
    wire ss_load = (SS_ENABLE != 0) & ss_we;
    // High when a memory's read register holds the unit's own read, which
    // is a clock after the save port let go of it and not in the clock
    // after a restore. Never low without the port.
    reg  ss_own_q;
    initial ss_own_q = 1'b1;
    always @(posedge clk)
        ss_own_q <= ~ss_mem & ~ss_load;
    // ------------------------------------------------------------------
    // Registers a program writes.
    // ------------------------------------------------------------------
    reg        fblank_q;
    reg [3:0]  bright_q;
    reg [7:0]  obsel_q;
    reg        oamrot_q;                // $2103 bit 7
    reg [7:0]  bgmode_q;
    reg [7:0]  mosaic_q;                // size[3:0], BG4-BG1
    reg [3:0]  m7sel_q;                 // outside the map[1:0], flip down, flip across
    reg [7:0]  m7blo_q;
    reg [15:0] m7c_q;
    reg [15:0] m7d_q;
    reg [12:0] m7x_q;
    reg [12:0] m7y_q;
    reg [12:0] m7hofs_q;
    reg [12:0] m7vofs_q;
    reg        extbg_q;                 // $2133 bit 6
    reg        pseudo_q;                // $2133 bit 3
    reg        objil_q;                 // $2133 bit 1
    reg        direct_q;                // $2130 bit 0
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
    assign interlace = interlace_q;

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
        end else if (ss_load) begin
            {h_q, v_q, field_q, hblank_q, vblank_q} <= ss_i[SS_RASTER +: 21];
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
    reg [3:0] st_q;                     // 0 idle, 1-15 the clocks of a dot
    reg [7:0] x_q;
    reg [7:0] y_q;                      // v - 1
    reg       black_q;                  // forced blank when the dot began

    wire [8:0] x_n = h_n - 9'd22;
    wire [8:0] y_n = v_q - 9'd1;

    // Mosaic: where this line is in its block of lines, the size that
    // block began with, and where this dot is in its block of dots.
    reg [3:0] mosv_q;
    reg [3:0] mossz_q;
    reg [3:0] mosx_q;

    // What goes out to VRAM on each clock of a dot, by mode: valid, what
    // it is, the layer it is for, the plane pair.
    localparam [2:0] K_MAP   = 3'd0,    // a tile map entry
                     K_CHR   = 3'd1,    // a row of two planes of a character
                     K_OPTH  = 3'd2,    // BG3's entry for a tile's scroll across
                     K_OPTV  = 3'd3,    // ... and down
                     K_OPT   = 3'd4,    // mode 4: one entry that is either
                     K_M7MAP = 3'd5,
                     K_M7CHR = 3'd6;

    // An entry must be three clocks behind the one it depends on: the
    // word is back two clocks after its address and registered on the
    // third.
    function [7:0] slot_of;
        input [2:0] mode;
        input [3:0] st;
        begin
            slot_of = 8'd0;
            case ({mode, st})
                {3'd0, 4'd1}:  slot_of = {1'b1, K_MAP, 2'd0, 2'd0};
                {3'd0, 4'd2}:  slot_of = {1'b1, K_MAP, 2'd1, 2'd0};
                {3'd0, 4'd3}:  slot_of = {1'b1, K_MAP, 2'd2, 2'd0};
                {3'd0, 4'd4}:  slot_of = {1'b1, K_MAP, 2'd3, 2'd0};
                {3'd0, 4'd5}:  slot_of = {1'b1, K_CHR, 2'd0, 2'd0};
                {3'd0, 4'd6}:  slot_of = {1'b1, K_CHR, 2'd1, 2'd0};
                {3'd0, 4'd7}:  slot_of = {1'b1, K_CHR, 2'd2, 2'd0};
                {3'd0, 4'd8}:  slot_of = {1'b1, K_CHR, 2'd3, 2'd0};

                {3'd1, 4'd1}:  slot_of = {1'b1, K_MAP, 2'd0, 2'd0};
                {3'd1, 4'd2}:  slot_of = {1'b1, K_MAP, 2'd1, 2'd0};
                {3'd1, 4'd3}:  slot_of = {1'b1, K_MAP, 2'd2, 2'd0};
                {3'd1, 4'd4}:  slot_of = {1'b1, K_CHR, 2'd0, 2'd0};
                {3'd1, 4'd5}:  slot_of = {1'b1, K_CHR, 2'd0, 2'd1};
                {3'd1, 4'd6}:  slot_of = {1'b1, K_CHR, 2'd1, 2'd0};
                {3'd1, 4'd7}:  slot_of = {1'b1, K_CHR, 2'd1, 2'd1};
                {3'd1, 4'd8}:  slot_of = {1'b1, K_CHR, 2'd2, 2'd0};

                {3'd2, 4'd1}:  slot_of = {1'b1, K_OPTH, 2'd0, 2'd0};
                {3'd2, 4'd2}:  slot_of = {1'b1, K_OPTV, 2'd0, 2'd0};
                {3'd2, 4'd3}:  slot_of = {1'b1, K_OPTH, 2'd1, 2'd0};
                {3'd2, 4'd4}:  slot_of = {1'b1, K_OPTV, 2'd1, 2'd0};
                {3'd2, 4'd5}:  slot_of = {1'b1, K_MAP, 2'd0, 2'd0};
                {3'd2, 4'd7}:  slot_of = {1'b1, K_MAP, 2'd1, 2'd0};
                {3'd2, 4'd8}:  slot_of = {1'b1, K_CHR, 2'd0, 2'd0};
                {3'd2, 4'd9}:  slot_of = {1'b1, K_CHR, 2'd0, 2'd1};
                {3'd2, 4'd10}: slot_of = {1'b1, K_CHR, 2'd1, 2'd0};
                {3'd2, 4'd11}: slot_of = {1'b1, K_CHR, 2'd1, 2'd1};

                {3'd3, 4'd1}:  slot_of = {1'b1, K_MAP, 2'd0, 2'd0};
                {3'd3, 4'd2}:  slot_of = {1'b1, K_MAP, 2'd1, 2'd0};
                {3'd3, 4'd4}:  slot_of = {1'b1, K_CHR, 2'd0, 2'd0};
                {3'd3, 4'd5}:  slot_of = {1'b1, K_CHR, 2'd0, 2'd1};
                {3'd3, 4'd6}:  slot_of = {1'b1, K_CHR, 2'd0, 2'd2};
                {3'd3, 4'd7}:  slot_of = {1'b1, K_CHR, 2'd0, 2'd3};
                {3'd3, 4'd8}:  slot_of = {1'b1, K_CHR, 2'd1, 2'd0};
                {3'd3, 4'd9}:  slot_of = {1'b1, K_CHR, 2'd1, 2'd1};

                {3'd4, 4'd1}:  slot_of = {1'b1, K_OPT, 2'd0, 2'd0};
                {3'd4, 4'd2}:  slot_of = {1'b1, K_OPT, 2'd1, 2'd0};
                {3'd4, 4'd4}:  slot_of = {1'b1, K_MAP, 2'd0, 2'd0};
                {3'd4, 4'd5}:  slot_of = {1'b1, K_MAP, 2'd1, 2'd0};
                {3'd4, 4'd7}:  slot_of = {1'b1, K_CHR, 2'd0, 2'd0};
                {3'd4, 4'd8}:  slot_of = {1'b1, K_CHR, 2'd0, 2'd1};
                {3'd4, 4'd9}:  slot_of = {1'b1, K_CHR, 2'd0, 2'd2};
                {3'd4, 4'd10}: slot_of = {1'b1, K_CHR, 2'd0, 2'd3};
                {3'd4, 4'd11}: slot_of = {1'b1, K_CHR, 2'd1, 2'd0};

                {3'd5, 4'd1}:  slot_of = {1'b1, K_MAP, 2'd0, 2'd0};
                {3'd5, 4'd2}:  slot_of = {1'b1, K_MAP, 2'd1, 2'd0};
                {3'd5, 4'd4}:  slot_of = {1'b1, K_CHR, 2'd0, 2'd0};
                {3'd5, 4'd5}:  slot_of = {1'b1, K_CHR, 2'd0, 2'd1};
                {3'd5, 4'd6}:  slot_of = {1'b1, K_CHR, 2'd1, 2'd0};

                {3'd6, 4'd1}:  slot_of = {1'b1, K_OPTH, 2'd0, 2'd0};
                {3'd6, 4'd2}:  slot_of = {1'b1, K_OPTV, 2'd0, 2'd0};
                {3'd6, 4'd5}:  slot_of = {1'b1, K_MAP, 2'd0, 2'd0};
                {3'd6, 4'd8}:  slot_of = {1'b1, K_CHR, 2'd0, 2'd0};
                {3'd6, 4'd9}:  slot_of = {1'b1, K_CHR, 2'd0, 2'd1};

                {3'd7, 4'd6}:  slot_of = {1'b1, K_M7MAP, 2'd0, 2'd0};
                {3'd7, 4'd9}:  slot_of = {1'b1, K_M7CHR, 2'd0, 2'd0};
                default: ;
            endcase
        end
    endfunction

    // Bits per pixel of a layer, as a count of plane pairs less one.
    function [1:0] depth_of;
        input [2:0] mode;
        input [1:0] layer;
        begin
            depth_of = 2'd0;
            if (layer == 2'd0)
                depth_of = (mode == 3'd0) ? 2'd0
                         : ((mode == 3'd3) || (mode == 3'd4)) ? 2'd3 : 2'd1;
            else if (layer == 2'd1)
                depth_of = ((mode == 3'd0) || (mode == 3'd4) || (mode == 3'd5)) ? 2'd0 : 2'd1;
        end
    endfunction

    wire [2:0] mode = bgmode_q[2:0];

    // The fetch going out this clock, and the one coming back, two
    // clocks behind. Both are looked up a clock ahead and registered:
    // the table is the head of the longest path in the block otherwise.
    reg  [7:0] out_slot;
    reg  [7:0] in_slot;
    wire [3:0] st_next   = pixel_dot ? 4'd1 : (st_q == 4'd0) ? 4'd0 : st_q + 4'd1;
    // The slot that will be `out_slot` next clock, so the per-layer scroll
    // select can be registered a cycle early (see `o_hofs_q`/`o_vofs_q`).
    wire [7:0] nxt_slot  = slot_of(mode, st_next);
    wire [1:0] nxt_layer = nxt_slot[3:2];
    wire       out_go    = out_slot[7] && !black_q;
    wire [2:0] out_kind  = out_slot[6:4];
    wire [1:0] out_layer = out_slot[3:2];
    wire [1:0] out_pair  = out_slot[1:0];
    wire       in_go    = in_slot[7] && !black_q;
    wire [2:0] in_kind  = in_slot[6:4];
    wire [1:0] in_layer = in_slot[3:2];
    wire [1:0] in_pair  = in_slot[1:0];

    reg [63:0] map_q;                   // per layer: the map entry
    reg [7:0]  col1_q;
    reg [3:0]  col1s_q;                 // modes 5 and 6: the left half-dot's
    reg [1:0]  col2s_q;
    reg [3:0]  col2_q;
    reg [1:0]  col3_q;
    reg [1:0]  col4_q;
    reg [15:0] opth_q;                  // BG1, BG2: apply, scroll across [9:3]
    reg [21:0] optv_q;                  // BG1, BG2: apply, scroll down [9:0]

    // Offset per tile [ANO "Mode 2"]. Number the tiles across the screen
    // from 0 as the layer's own fine scroll cuts them; every tile but
    // tile 0 may take its scroll from BG3's map, tile n from the (n-1)-th
    // entry along the top of BG3. So two layers scrolled differently may
    // want different entries on the same dot, and each has its own.
    wire        o_opt   = (out_kind == K_OPTH) || (out_kind == K_OPTV) || (out_kind == K_OPT);
    wire [1:0]  o_geo   = o_opt ? 2'd2 : out_layer;         // whose map
    // The layer's own scroll, selected a cycle early by `nxt_layer` and
    // registered beside `out_slot`: the per-layer mux is the head of the
    // path into `vaddr_q`, and `out_slot` already knows the layer a clock
    // ahead, so the select costs nothing here. Writes to a layer's scroll
    // happen only under forced blank, when nothing is fetched, so the
    // registered value is the one the fetch would have read this clock.
    reg  [9:0]  o_hofs_q;
    reg  [9:0]  o_vofs_q;
    wire [8:0]  o_sum   = {1'b0, x_q} + {6'd0, o_hofs_q[2:0]};  // [8:3]: the tile across
    // Modes 5 and 6: a tile is sixteen half-dots across, which is eight
    // dots and two characters, whatever its size bit says; the bit still
    // makes it sixteen lines tall.
    wire        hi56    = (mode == 3'd5) || (mode == 3'd6);
    wire        o_uses  = ((mode == 3'd2) || (mode == 3'd4) || (mode == 3'd6)) && !out_layer[1];
    wire [7:0]  o_oh    = opth_q[8 * out_layer[0] +: 8];
    wire [10:0] o_ov    = optv_q[11 * out_layer[0] +: 11];
    wire [6:0]  o_coarse = (o_uses && o_oh[7]) ? o_oh[6:0] : o_hofs_q[9:3];
    wire [9:0]  o_down   = (o_uses && o_ov[10]) ? o_ov[9:0] : o_vofs_q;
    // Vertical mosaic: every line of a block is its first line.
    wire [8:0]  o_line  = v_q - {5'd0, mosaic_q[out_layer] ? mosv_q : 4'd0};
    wire [9:0]  bg_px   = {1'b0, o_sum} + {o_coarse, 3'b000};
    // With interlace those two modes count half-lines, the field saying
    // which of a pair -- the first of the pair under mosaic.
    wire [9:0]  o_line2 = (hi56 && interlace_q) ? {o_line, field_q && !mosaic_q[out_layer]}
                                                : {1'b0, o_line};
    wire [9:0]  bg_py   = o_line2 + o_down;

    wire [5:0]  o_before = o_sum[8:3] - 6'd1;
    wire [9:0]  opt_px   = {1'b0, o_before, 3'b000} + {hofs_q[31:25], 3'b000};
    wire [9:0]  opt_py   = vofs_q[29:20] + ((out_kind == K_OPTV) ? 10'd8 : 10'd0);

    wire [6:0]  o_sc   = bgsc_q[7 * o_geo +: 7];
    wire [2:0]  o_nba  = nba_q[3 * out_layer +: 3];
    wire [15:0] o_map  = map_q[16 * out_layer +: 16];
    wire        o_big  = bgmode_q[4 + o_geo];
    wire [1:0]  o_depth = depth_of(mode, out_layer);

    wire [9:0] o_px = o_opt ? opt_px : bg_px;
    wire [9:0] o_py = o_opt ? opt_py : bg_py;
    wire [5:0] o_tx = (o_big && !hi56) ? o_px[9:4] : o_px[8:3];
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
    // Which character across. Bit 3 of the layer's position is spelled
    // out and not taken from `o_px`: it need not wait for the adders
    // that only a map fetch needs.
    wire       o_bit3  = o_sum[3] ^ o_coarse[0];
    wire       o_right = hi56 ? (o_sum[2] ^ o_map[14]) : (o_big && (o_bit3 ^ o_map[14]));
    wire       o_lower = o_big && (o_py[3] ^ o_map[15]);
    wire [9:0] o_char  = o_map[9:0] + {5'd0, o_lower, 3'd0, o_right};
    wire [2:0] o_row   = o_py[2:0] ^ {3{o_map[15]}};
    wire [14:0] o_chr_offset = (o_depth == 2'd3) ? {o_char, out_pair, o_row}
                             : (o_depth == 2'd1) ? {1'b0, o_char, out_pair[0], o_row}
                             :                     {2'b00, o_char, o_row};
    wire [14:0] o_chr_addr = {o_nba, 12'd0} + o_chr_offset;

    // The returning word.
    wire [15:0] vq_word = {vq_hi, vq_lo};
    wire [9:0]  i_hofs = hofs_q[11 * in_layer +: 10];
    wire [15:0] i_map  = map_q[16 * in_layer +: 16];
    wire [2:0]  i_px   = x_q[2:0] + i_hofs[2:0];
    wire [2:0]  i_bit  = i_px ^ {3{!i_map[14]}};
    // Modes 5 and 6: the dot's two half-dots are two bits of the row,
    // the left one the sub screen's and the right one the main screen's.
    wire [1:0]  i_pair  = i_px[1:0] ^ {2{!i_map[14]}};
    wire [2:0]  i_left  = {i_pair, !i_map[14]};
    wire [2:0]  i_right = {i_pair, i_map[14]};
    wire [2:0]  i_main  = hi56 ? i_right : i_bit;
    wire [1:0]  i_two   = {vq_hi[i_main], vq_lo[i_main]};
    wire [1:0]  i_two_s = {vq_hi[i_left], vq_lo[i_left]};
    // A BG3 entry applies to this layer's tile unless the tile is the
    // first across, and if its bit for the layer is set.
    wire [8:0]  i_sum  = {1'b0, x_q} + {6'd0, i_hofs[2:0]};
    wire        i_takes = (i_sum[8:3] != 6'd0) && (in_layer[0] ? vq_hi[6] : vq_hi[5]);

    // ------------------------------------------------------------------
    // Mode 7 [ANO $211F, FS "SNES PPU Rotation/Scaling"]: where in a
    // 1024 x 1024 field this dot falls, with eight bits of fraction.
    //
    //   X = (A*clip(HOFS-CX) & ~63) + (B*y & ~63) + (B*clip(VOFS-CY) & ~63)
    //       + (CX << 8) + A*x
    //
    // and Y the same with C and D. Four products each, one a clock on
    // one multiplier each, made anew for every dot.
    // ------------------------------------------------------------------
    reg signed [15:0] m7opx_q;
    reg signed [15:0] m7opy_q;
    reg signed [10:0] m7opb_q;
    reg signed [26:0] m7px_q;
    reg signed [26:0] m7py_q;
    reg [27:0] m7ax_q;
    reg [27:0] m7ay_q;
    reg [7:0]  m7tile_q;

    wire [15:0] m7b = {m7bhi_q, m7blo_q};
    wire [13:0] m7_dh = {m7hofs_q[12], m7hofs_q} - {m7x_q[12], m7x_q};
    wire [13:0] m7_dv = {m7vofs_q[12], m7vofs_q} - {m7y_q[12], m7y_q};
    // "clip": ten bits and the sign.
    wire [10:0] m7_ch = {m7_dh[13], m7_dh[9:0]};
    wire [10:0] m7_cv = {m7_dv[13], m7_dv[9:0]};
    wire [8:0]  m7_line = v_q - {5'd0, mosaic_q[0] ? mosv_q : 4'd0};
    wire [7:0]  m7_sy = m7_line[7:0] ^ {8{m7sel_q[1]}};
    wire [7:0]  m7_sx = x_q ^ {8{m7sel_q[0]}};

    wire [27:0] m7_tx = {m7px_q[26], m7px_q};
    wire [27:0] m7_ty = {m7py_q[26], m7py_q};
    wire [27:0] m7_cut = (st_q == 4'd5) ? 28'hFFFFFFF : 28'hFFFFFC0;
    // Bits 17-8 are the pixel; anything above is off the map.
    wire        m7_off = (m7ax_q[27:18] != 10'd0) || (m7ay_q[27:18] != 10'd0);
    wire [14:0] m7_map_addr = {1'b0, m7ay_q[17:11], m7ax_q[17:11]};
    wire [14:0] m7_chr_addr = {1'b0, m7tile_q, m7ay_q[10:8], m7ax_q[10:8]};

    wire [14:0] fetch_addr = (out_kind == K_M7MAP) ? m7_map_addr
                           : (out_kind == K_M7CHR) ? m7_chr_addr
                           : (out_kind == K_CHR)   ? o_chr_addr
                           :                         o_map_addr;

    // ------------------------------------------------------------------
    // VRAM: two byte memories on one address.
    // ------------------------------------------------------------------
    reg [7:0] vram_lo [0:32767];
    reg [7:0] vram_hi [0:32767];
    reg [14:0] vaddr_q;
    reg [7:0]  vwdata_q;
    reg        vwe_lo_q;
    reg        vwe_hi_q;
    wire [7:0] vq_lo;                   // what the unit reads: see below
    wire [7:0] vq_hi;
    reg [1:0]  vpf_q;                   // a prefetch on its way

    // The save port borrows the one address, one write enable and the
    // registered read of each plane. Paused, both planes share
    // `ss_vram_addr` and are written together from `ss_vram_wdata`.
    //
    // **Each plane has one read register, the array's own, loaded every
    // clock and from nothing but the array**: that is what a block RAM's
    // output is, and anything else — a second register behind the same
    // read with its own enable, or a register a restore can load — is an
    // asynchronous read to a mapper, and 64 KiB of lookup-table RAM.
    // What the unit reads, `vq_*`, is that register while the unit runs.
    // Paused, the register is the save port's, and `vq_*` is a copy kept
    // from the clock the pause began (`vq_keep_*`), which is also what
    // `ss_o` shows and what a restore loads. The clock after the pause
    // ends the register holds the word at the unit's own address again,
    // as if it had never been borrowed. `ss_own_q` says whose it is.
    reg [7:0] vram_q_lo;
    reg [7:0] vram_q_hi;
    wire [14:0] vram_a    = ss_mem ? ss_vram_addr       : vaddr_q;
    wire        vram_we_l = ss_mem ? ss_vram_we         : vwe_lo_q;
    wire        vram_we_h = ss_mem ? ss_vram_we         : vwe_hi_q;
    wire [7:0]  vram_d_l  = ss_mem ? ss_vram_wdata[7:0] : vwdata_q;
    wire [7:0]  vram_d_h  = ss_mem ? ss_vram_wdata[15:8]: vwdata_q;
    assign ss_vram_rdata  = {vram_q_hi, vram_q_lo};

    always @(posedge clk) begin
        if (vram_we_l)
            vram_lo[vram_a] <= vram_d_l;
        vram_q_lo <= vram_lo[vram_a];
    end

    always @(posedge clk) begin
        if (vram_we_h)
            vram_hi[vram_a] <= vram_d_h;
        vram_q_hi <= vram_hi[vram_a];
    end

    generate
        if (SS_ENABLE != 0) begin : g_vq_ss
            reg [7:0] vq_keep_lo;
            reg [7:0] vq_keep_hi;
            always @(posedge clk) begin
                vq_keep_lo <= ss_load ? ss_i[SS_VQLO +: 8] : vq_lo;
                vq_keep_hi <= ss_load ? ss_i[SS_VQHI +: 8] : vq_hi;
            end
            assign vq_lo = ss_own_q ? vram_q_lo : vq_keep_lo;
            assign vq_hi = ss_own_q ? vram_q_hi : vq_keep_hi;
        end else begin : g_vq_plain
            assign vq_lo = vram_q_lo;
            assign vq_hi = vram_q_hi;
        end
    endgenerate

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
    wire [15:0] oam_lo_q;               // as `vq_*`: the array's register, or a kept copy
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

    // The save port muxes each table's one read and one write port. A
    // registered copy of `ss_oam_addr` bit 8 selects which table's word
    // the merged `ss_oam_rdata` shows, aligned to the read's one-clock
    // latency. The low table is a block RAM and has the one read register
    // (`oam_lo_rq`), as VRAM; the 32 bytes of the high table are lookup
    // tables with the port or without, where a second register behind
    // the read costs nothing, and keep theirs.
    reg [15:0] oam_lo_rq;               // the low table's one read register
    reg [7:0]  ss_oam_rd_hi_q;
    reg        ss_oam_sel_q;
    wire [7:0]  oam_lo_a  = ss_mem ? ss_oam_addr[7:0] : oam_ra;
    wire [4:0]  oam_hi_a  = ss_mem ? ss_oam_addr[4:0] : oam_hra;
    wire        oam_lo_we = ss_mem ? (ss_oam_we && !ss_oam_addr[8]) : oam_we_lo;
    wire        oam_hi_we = ss_mem ? (ss_oam_we &&  ss_oam_addr[8]) : oam_we_hi;
    wire [15:0] oam_lo_d  = ss_mem ? ss_oam_wdata      : {b_din, oamlsb_q};
    wire [7:0]  oam_hi_d  = ss_mem ? ss_oam_wdata[7:0] : b_din;
    assign ss_oam_rdata   = ss_oam_sel_q ? {8'd0, ss_oam_rd_hi_q} : oam_lo_rq;

    always @(posedge clk) begin
        if (oam_lo_we)
            oam_lo[oam_lo_a] <= oam_lo_d;
        oam_lo_rq <= oam_lo[oam_lo_a];
    end

    generate
        if (SS_ENABLE != 0) begin : g_oam_ss
            reg [15:0] oam_lo_keep;
            always @(posedge clk)
                oam_lo_keep <= ss_load ? ss_i[SS_OAMLO +: 16] : oam_lo_q;
            assign oam_lo_q = ss_own_q ? oam_lo_rq : oam_lo_keep;
        end else begin : g_oam_plain
            assign oam_lo_q = oam_lo_rq;
        end
    endgenerate

    always @(posedge clk) begin
        if (oam_hi_we)
            oam_hi[oam_hi_a] <= oam_hi_d;
        if (ss_mem) ss_oam_rd_hi_q <= oam_hi[oam_hi_a];
        else        oam_hi_q       <= oam_hi[oam_hi_a];
        if (ss_load) oam_hi_q <= ss_i[SS_OAMHI +: 8];
        if (ss_mem)  ss_oam_sel_q <= ss_oam_addr[8];
    end

    wire [7:0] oam_byte = oamaddr_q[9] ? oam_hi_q
                        : oamaddr_q[0] ? oam_lo_q[15:8]
                        :                oam_lo_q[7:0];

    // Looking at one sprite: is a row of it on the next line, and is it
    // not wholly off the left edge?
    wire [3:0] l_dims  = obj_dims(obsel_q[7:5], oam_hi_q[{look_idx_q[1:0], 1'b1}]);
    wire       l_x8    = oam_hi_q[{look_idx_q[1:0], 1'b0}];
    wire [7:0] l_row   = v_q[7:0] - oam_lo_q[15:8];
    // With $2133 bit 1 a sprite is half as many lines tall.
    wire [2:0] l_tall  = {1'b0, l_dims[1:0]} + (objil_q ? 3'd2 : 3'd3);
    wire [7:0] l_past  = l_row >> l_tall;
    wire       l_rows  = (l_past == 8'd0);
    wire [8:0] l_right = {1'b0, oam_lo_q[7:0]} + (9'd8 << l_dims[3:2]);
    wire       l_gone  = l_x8 && (oam_lo_q[7:0] != 8'd0) && (l_right <= 9'd256);
    wire       l_keep  = (look_q == 2'd2) && l_rows && !l_gone;
    wire       list_we = l_keep && (obj_count_q != 6'd32);

    reg [6:0] ss_objlist_rd_q;
    wire [4:0] ol_wr_a = ss_mem ? ss_objlist_addr  : obj_count_q[4:0];
    wire [4:0] ol_rd_a = ss_mem ? ss_objlist_addr  : f_ent_q;
    wire [6:0] ol_wr_d = ss_mem ? ss_objlist_wdata : look_idx_q;
    wire       ol_wr_e = ss_mem ? ss_objlist_we    : list_we;
    assign ss_objlist_rdata = ss_objlist_rd_q;

    always @(posedge clk) begin
        if (ol_wr_e)
            obj_list[ol_wr_a] <= ol_wr_d;
        if (ss_mem) ss_objlist_rd_q <= obj_list[ol_rd_a];
        else        list_q          <= obj_list[ol_rd_a];
        if (ss_load) list_q <= ss_i[SS_LIST +: 7];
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
    // ... and shows every other row of itself, by the field.
    wire [5:0] f_line   = objil_q ? {f_row[4:0], field_q} : f_row[5:0];
    wire [5:0] f_rr     = f_line ^ (f_attr_q[7] ? f_turn : 6'd0);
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
    wire [8:0] obj_q;                   // as `vq_*`

    wire       ob_clear = (st_q == 4'd14);
    wire       ob_we    = ob_clear
                       || ((fs_q == F_PIX) && (f_col != 4'd0) && (f_dot[9:8] == 2'b00));
    wire [7:0] ob_wa    = ob_clear ? x_q : f_dot[7:0];
    wire [8:0] ob_wd    = ob_clear ? 9'd0 : {f_attr_q[5:4], f_attr_q[3:1], f_col};

    reg [8:0] objbuf_rq;                // the line buffer's one read register
    wire [7:0] ob_wr_a = ss_mem ? ss_objbuf_addr  : ob_wa;
    wire [7:0] ob_rd_a = ss_mem ? ss_objbuf_addr  : x_q;
    wire [8:0] ob_wr_d = ss_mem ? ss_objbuf_wdata : ob_wd;
    wire       ob_wr_e = ss_mem ? ss_objbuf_we    : ob_we;
    assign ss_objbuf_rdata = objbuf_rq;

    always @(posedge clk) begin
        if (ob_wr_e)
            objbuf[ob_wr_a] <= ob_wr_d;
        objbuf_rq <= objbuf[ob_rd_a];
    end

    generate
        if (SS_ENABLE != 0) begin : g_obj_ss
            reg [8:0] obj_keep;
            always @(posedge clk)
                obj_keep <= ss_load ? ss_i[SS_OBJ +: 9] : obj_q;
            assign obj_q = ss_own_q ? objbuf_rq : obj_keep;
        end else begin : g_obj_plain
            assign obj_q = objbuf_rq;
        end
    endgenerate

    // ------------------------------------------------------------------
    // CGRAM.
    // ------------------------------------------------------------------
    reg [14:0] cgram [0:255];
    wire [14:0] cg_q;                   // as `vq_*`
    reg [7:0]  cgidx_q;                 // the main screen's colour number
    reg [7:0]  subidx_q;                // the sub screen's

    wire       cg_we    = b_wr && (b_addr == 6'h22) && cgaddr_q[0];
    reg  [2:0] tl_q;                    // 0 idle, 1-4 the clocks after a dot's fifteen
    wire [7:0] cg_raddr = (tl_q == 3'd1) ? cgidx_q
                        : (tl_q == 3'd2) ? subidx_q
                        :                  cgaddr_q[8:1];

    reg [14:0] cgram_rq;                // CGRAM's one read register
    wire [7:0]  cg_a    = ss_mem ? ss_cgram_addr        : cg_raddr;
    // A register write always lands at the address pointer `cgaddr_q`, not
    // at `cg_a`: the read mux puts the dot's colour number on `cg_a` while
    // a pixel reads CGRAM (`tl_q` 1 or 2), and a CPU write that clock — a
    // palette DMA under forced blank makes a run of them — would otherwise
    // land on that number instead of where it was aimed.
    wire [7:0]  cg_wa   = ss_mem ? ss_cgram_addr        : cgaddr_q[8:1];
    wire        cg_we_e = ss_mem ? ss_cgram_we          : cg_we;
    wire [14:0] cg_d    = ss_mem ? ss_cgram_wdata       : {b_din[6:0], cglsb_q};
    assign ss_cgram_rdata = cgram_rq;

    always @(posedge clk) begin
        if (cg_we_e)
            cgram[cg_wa] <= cg_d;
        cgram_rq <= cgram[cg_a];
    end

    generate
        if (SS_ENABLE != 0) begin : g_cg_ss
            reg [14:0] cg_keep;
            always @(posedge clk)
                cg_keep <= ss_load ? ss_i[SS_CG +: 15] : cg_q;
            assign cg_q = ss_own_q ? cgram_rq : cg_keep;
        end else begin : g_cg_plain
            assign cg_q = cgram_rq;
        end
    endgenerate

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
        else if (ss_load)
            mpy_q <= ss_i[SS_MPY +: 24];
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
    // Each layer's pixel as fetched: priority, palette, colour. With
    // mosaic a layer keeps the pixel its block of dots began with.
    // ------------------------------------------------------------------
    localparam [2:0] L_OBJ = 3'd4, L_BACK = 3'd5;   // $2131's numbering

    wire four  = (mode == 3'd0);        // four layers of four colours
    wire one   = (mode == 3'd1);
    wire seven = (mode == 3'd7);
    wire wide1 = (mode == 3'd3) || (mode == 3'd4) || seven;     // BG1 of 256 colours
    wire has2  = (mode != 3'd6) && (!seven || extbg_q);
    wire has3  = four || one;
    wire has4  = four;

    wire [7:0] c1 = four ? {6'd0, col1_q[1:0]} : wide1 ? col1_q : {4'd0, col1_q[3:0]};
    wire       few2 = four || (mode == 3'd4) || (mode == 3'd5);     // BG2 of four colours
    wire [3:0] c2 = few2 ? {2'b00, col2_q[1:0]} : col2_q;

    // In mode 7 there is no map entry: BG1 is the byte, and BG2 the same
    // byte with its top bit for a priority.
    // In modes 5 and 6 a layer under mosaic shows its left half-dot on
    // the main screen too [ANO $2106].
    wire [7:0]  m1 = (hi56 && mosaic_q[0]) ? {4'd0, col1s_q} : c1;
    wire [3:0]  m2 = (hi56 && mosaic_q[1]) ? {2'b00, col2s_q} : c2;
    wire [11:0] fresh1 = seven ? {4'd0, col1_q} : {map_q[13:10], m1};
    wire [10:0] fresh2 = seven ? {col1_q[7], 3'd0, col1_q[6:0]} : {map_q[29:26], 3'd0, m2};
    wire [5:0]  fresh3 = {map_q[45:42], col3_q};
    wire [5:0]  fresh4 = {map_q[61:58], col4_q};

    reg [11:0] lp1_q;
    reg [10:0] lp2_q;
    reg [3:0]  lp1s_q;                  // modes 5 and 6: the sub screen's colours
    reg [1:0]  lp2s_q;
    reg [5:0]  lp3_q;
    reg [5:0]  lp4_q;
    reg [8:0]  lpo_q;                   // the sprite pixel
    reg [5:0]  inside_q;
    wire       mos_keep = (mosx_q != 4'd0);

    // ------------------------------------------------------------------
    // Compose: on each screen the front-most opaque layer names a colour.
    // ------------------------------------------------------------------
    wire [4:0] opaque = {lpo_q[3:0] != 4'd0,
                         has4 && (lp4_q[1:0] != 2'd0),
                         has3 && (lp3_q[1:0] != 2'd0),
                         has2 && (lp2_q[6:0] != 7'd0),
                         lp1_q[7:0] != 8'd0};
    wire [4:0] opaque_s = !hi56 ? opaque
                        : {opaque[4:2], has2 && (lp2s_q != 2'd0), lp1s_q != 4'd0};
    wire [4:0] main_on = opaque & tm_q & ~(tmw_q & inside_q[4:0]);
    wire [4:0] sub_on  = opaque_s & ts_q & ~(tsw_q & inside_q[4:0]);

    wire [3:0] tile_pri = {lp4_q[5], lp3_q[5], lp2_q[10], lp1_q[11]};
    wire [1:0] obj_pri  = lpo_q[8:7];
    wire       bg3_top  = one && bgmode_q[3];
    wire [1:0] order    = seven ? 2'd2 : (four || one) ? 2'd0 : 2'd1;

    function [2:0] front_of;
        input [4:0] on;
        input [3:0] hi;                 // the tiles' priority bits
        input [1:0] spr;                // the sprite pixel's priority
        input       top3;               // mode 1 with BG3 in front
        input [1:0] which;              // modes 0-1, modes 2-6, mode 7
        begin
            if (which == 2'd1)
                // S3 1H S2 2H S1 1L S0 2L
                front_of = (on[4] && (spr == 2'd3)) ? L_OBJ
                         : (on[0] && hi[0])         ? 3'd0
                         : (on[4] && (spr == 2'd2)) ? L_OBJ
                         : (on[1] && hi[1])         ? 3'd1
                         : (on[4] && (spr == 2'd1)) ? L_OBJ
                         : on[0]                    ? 3'd0
                         : on[4]                    ? L_OBJ
                         : on[1]                    ? 3'd1
                         :                            L_BACK;
            else if (which == 2'd2)
                // S3 S2 2H S1 1 S0 2L
                front_of = (on[4] && spr[1])        ? L_OBJ
                         : (on[1] && hi[1])         ? 3'd1
                         : (on[4] && (spr == 2'd1)) ? L_OBJ
                         : on[0]                    ? 3'd0
                         : on[4]                    ? L_OBJ
                         : on[1]                    ? 3'd1
                         :                            L_BACK;
            else if (top3 && on[2] && hi[2])   front_of = 3'd2;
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

    wire [2:0] front_main = front_of(main_on, tile_pri, obj_pri, bg3_top, order);
    wire [2:0] front_sub  = front_of(sub_on, tile_pri, obj_pri, bg3_top, order);

    // All five colour numbers; each screen picks one.
    wire [7:0] n1 = four ? {3'b000, lp1_q[10:8], lp1_q[1:0]}
                  : wide1 ? lp1_q[7:0]
                  :         {1'b0, lp1_q[10:8], lp1_q[3:0]};
    wire [7:0] n2 = four ? {3'b001, lp2_q[9:7], lp2_q[1:0]}
                  : seven ? {1'b0, lp2_q[6:0]}
                  : few2  ? {3'b000, lp2_q[9:7], lp2_q[1:0]}
                  :         {1'b0, lp2_q[9:7], lp2_q[3:0]};
    wire [7:0] n3 = four ? {3'b010, lp3_q[4:2], lp3_q[1:0]}
                  : {3'b000, lp3_q[4:2], lp3_q[1:0]};
    wire [7:0] n4 = {3'b011, lp4_q[4:2], lp4_q[1:0]};
    wire [7:0] n5 = {1'b1, lpo_q[6:0]};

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
    wire [39:0] numbers_s = !hi56 ? numbers
                          : {n5, n4, n3, {3'b000, lp2_q[9:7], lp2s_q}, {1'b0, lp1_q[10:8], lp1s_q}};

    // Direct colour: a 256-colour BG1 pixel is BBGGGRRR and its tile's
    // palette bits are one more bit of each, to BBb00 GGGg0 RRRr0.
    wire        m_direct = direct_q && wide1;
    wire [14:0] direct   = {lp1_q[7:6], lp1_q[10], 2'b00,
                            lp1_q[5:3], lp1_q[9], 1'b0,
                            lp1_q[2:0], lp1_q[8], 1'b0};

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

    wire m_black   = region(cgw_q[4:3], inside_q[5]);
    wire m_prevent = region(cgw_q[2:1], inside_q[5]);
    // Math for the layer in front; sprites only with palettes 4-7.
    wire m_layer   = (front_main == L_OBJ) ? (cgadsub_q[4] && lpo_q[6])
                                           : cgadsub_q[front_main];
    wire m_empty   = cgw_q[0] && (front_sub == L_BACK);     // nothing on the sub screen
    wire m_math    = m_layer && !m_prevent;
    wire m_halve   = cgadsub_q[6] && !m_black && !m_empty;
    wire m_fixed   = !cgw_q[0] || (front_sub == L_BACK);

    // What a dot decides in its fifteenth clock, kept for the four after.
    reg        math_q;
    reg        halve_q;
    reg        clip_q;
    reg        usefixed_q;
    reg        dmain_q;                 // the main pixel is a direct colour
    reg        dsub_q;
    reg        tsub_q;                  // subtract
    reg [14:0] tfixed_q;
    reg [3:0]  tbright_q;
    reg        tblack_q;
    reg [7:0]  tx_q;
    reg [7:0]  ty_q;
    reg [14:0] mainc_q;
    reg [14:0] mix_q;
    reg        thires_q;                // the dot is two pixels
    reg [14:0] smix_q;                  // the sub screen's
    // What was done to the main pixel of the dot before, for the sub
    // screen's half of this one.
    reg        pmath_q;
    reg        pclip_q;
    reg        pfixed_q;
    reg        phalve_q;
    reg [14:0] pmainc_q;

    assign pix_y = {1'b0, ty_q};
    assign hires = thires_q;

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

    wire [14:0] other = usefixed_q ? tfixed_q : dsub_q ? direct : cg_q;
    wire [14:0] mixed = !math_q ? mainc_q
                      : {blend(mainc_q[14:10], other[14:10], tsub_q, halve_q),
                         blend(mainc_q[9:5],   other[9:5],   tsub_q, halve_q),
                         blend(mainc_q[4:0],   other[4:0],   tsub_q, halve_q)};

    // The sub screen's half-dot on a line of 512 [ANO "Rendering the
    // Screen"]: what was done to the main pixel on its left is done to
    // it — clipped if that was; the fixed colour added if it was added
    // there; that main pixel itself added where the sub screen was. The
    // first of a line has nothing on its left and nothing done to it.
    // An empty sub screen shows CGRAM 0 here [FS], which is what its
    // colour number already reads.
    wire        s_first = (tx_q == 8'd0);
    wire [14:0] s_raw   = dsub_q ? direct : cg_q;
    wire [14:0] s_base  = (pclip_q && !s_first) ? 15'd0 : s_raw;
    wire [14:0] s_other = pfixed_q ? tfixed_q : pmainc_q;
    wire [14:0] s_mixed = (!pmath_q || s_first) ? s_base
                        : {blend(s_base[14:10], s_other[14:10], tsub_q, phalve_q),
                           blend(s_base[9:5],   s_other[9:5],   tsub_q, phalve_q),
                           blend(s_base[4:0],   s_other[4:0],   tsub_q, phalve_q)};
    wire        t_sub   = thires_q && (tl_q == 3'd4);       // emitting the sub pixel
    wire [14:0] t_show  = t_sub ? smix_q : mix_q;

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
    // Save-state output. The scalar concatenation; its order is repeated
    // verbatim by the restore branch in the main block below. The memory
    // read-port registers and the multiplier are placed at their named
    // offsets (and restored in their own always blocks).
    // ------------------------------------------------------------------
    assign ss_o[SS_SCALAR +: SS_SCALAR_W] = {
        fblank_q, bright_q, obsel_q, oamrot_q, bgmode_q, mosaic_q, m7sel_q,
        m7blo_q, m7c_q, m7d_q, m7x_q, m7y_q, m7hofs_q, m7vofs_q, extbg_q,
        pseudo_q, objil_q, direct_q, bgsc_q, nba_q, hofs_q, vofs_q, bgold_q,
        vinc_hi_q, vxlate_q, vstep_q, vmadd_q, vpre_q, m7a_q, m7bhi_q,
        m7old_q, wsel_q, wlog_q, wh_q, tm_q, ts_q, tmw_q, tsw_q, cgw_q,
        cgadsub_q, fixed_q, overscan_q, interlace_q, oamrel_q, oamaddr_q,
        oamlsb_q, cgaddr_q, cglsb_q,
        st_q, x_q, y_q, black_q, mosv_q, mossz_q, mosx_q, out_slot, in_slot,
        o_hofs_q, o_vofs_q,
        map_q, col1_q, col1s_q, col2s_q, col2_q, col3_q, col4_q, opth_q,
        optv_q, m7opx_q, m7opy_q, m7opb_q, m7px_q, m7py_q, m7ax_q, m7ay_q,
        m7tile_q, vaddr_q, vwdata_q, vwe_lo_q, vwe_hi_q, vpf_q, range_over_q,
        time_over_q, time_pend_q, obj_first_q, obj_count_q, look_q,
        look_idx_q, fs_q, f_ent_q, f_x_q, f_y_q, f_wl_q, f_tile_q, f_attr_q,
        f_t_q, f_at_q, f_tiles_q, f_w0_q, f_w1_q, f_p_q, cgidx_q, subidx_q,
        tl_q, ophct_q, opvct_q, oph_ff_q, opv_ff_q, latched_q, wrio7_q,
        ob1_q, ob2_q, lp1_q, lp2_q, lp1s_q, lp2s_q, lp3_q, lp4_q, lpo_q,
        inside_q, math_q, halve_q, clip_q, usefixed_q, dmain_q, dsub_q,
        tsub_q, tfixed_q, tbright_q, tblack_q, tx_q, ty_q, mainc_q, mix_q,
        thires_q, smix_q, pmath_q, pclip_q, pfixed_q, phalve_q, pmainc_q,
        pix_valid, pix_x, pix_rgb
    };
    assign ss_o[SS_RASTER +: 21] = {h_q, v_q, field_q, hblank_q, vblank_q};
    assign ss_o[SS_VQLO  +: 8]  = vq_lo;
    assign ss_o[SS_VQHI  +: 8]  = vq_hi;
    assign ss_o[SS_OAMLO +: 16] = oam_lo_q;
    assign ss_o[SS_OAMHI +: 8]  = oam_hi_q;
    assign ss_o[SS_CG    +: 15] = cg_q;
    assign ss_o[SS_OBJ   +: 9]  = obj_q;
    assign ss_o[SS_LIST  +: 7]  = list_q;
    assign ss_o[SS_MPY   +: 24] = mpy_q;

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
            mosaic_q     <= 8'd0;
            m7sel_q      <= 4'd0;
            m7blo_q      <= 8'd0;
            m7c_q        <= 16'd0;
            m7d_q        <= 16'd0;
            m7x_q        <= 13'd0;
            m7y_q        <= 13'd0;
            m7hofs_q     <= 13'd0;
            m7vofs_q     <= 13'd0;
            extbg_q      <= 1'b0;
            pseudo_q     <= 1'b0;
            objil_q      <= 1'b0;
            col1s_q      <= 4'd0;
            col2s_q      <= 2'd0;
            lp1s_q       <= 4'd0;
            lp2s_q       <= 2'd0;
            thires_q     <= 1'b0;
            smix_q       <= 15'd0;
            pmath_q      <= 1'b0;
            pclip_q      <= 1'b0;
            pfixed_q     <= 1'b0;
            phalve_q     <= 1'b0;
            pmainc_q     <= 15'd0;
            pix_x        <= 9'd0;
            direct_q     <= 1'b0;
            out_slot     <= 8'd0;
            in_slot      <= 8'd0;
            o_hofs_q     <= 10'd0;
            o_vofs_q     <= 10'd0;
            mosv_q       <= 4'd0;
            mossz_q      <= 4'd0;
            mosx_q       <= 4'd0;
            opth_q       <= 16'd0;
            optv_q       <= 22'd0;
            m7opx_q      <= 16'sd0;
            m7opy_q      <= 16'sd0;
            m7opb_q      <= 11'sd0;
            m7px_q       <= 27'sd0;
            m7py_q       <= 27'sd0;
            m7ax_q       <= 28'd0;
            m7ay_q       <= 28'd0;
            m7tile_q     <= 8'd0;
            lp1_q        <= 12'd0;
            lp2_q        <= 11'd0;
            lp3_q        <= 6'd0;
            lp4_q        <= 6'd0;
            lpo_q        <= 9'd0;
            inside_q     <= 6'd0;
            tl_q         <= 3'd0;
            dmain_q      <= 1'b0;
            dsub_q       <= 1'b0;
            tsub_q       <= 1'b0;
            tfixed_q     <= 15'd0;
            tbright_q    <= 4'd0;
            tblack_q     <= 1'b0;
            tx_q         <= 8'd0;
            ty_q         <= 8'd0;
            mix_q        <= 15'd0;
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
            col1_q       <= 8'd0;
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
        end else if (ss_load) begin
            // Restore: load every scalar flip-flop from `ss_i`, in the one
            // order the `ss_o` concatenation above uses. The memory
            // read-port registers and the multiplier are restored in their
            // own always blocks on the same edge.
            {fblank_q, bright_q, obsel_q, oamrot_q, bgmode_q, mosaic_q, m7sel_q,
             m7blo_q, m7c_q, m7d_q, m7x_q, m7y_q, m7hofs_q, m7vofs_q, extbg_q,
             pseudo_q, objil_q, direct_q, bgsc_q, nba_q, hofs_q, vofs_q, bgold_q,
             vinc_hi_q, vxlate_q, vstep_q, vmadd_q, vpre_q, m7a_q, m7bhi_q,
             m7old_q, wsel_q, wlog_q, wh_q, tm_q, ts_q, tmw_q, tsw_q, cgw_q,
             cgadsub_q, fixed_q, overscan_q, interlace_q, oamrel_q, oamaddr_q,
             oamlsb_q, cgaddr_q, cglsb_q,
             st_q, x_q, y_q, black_q, mosv_q, mossz_q, mosx_q, out_slot, in_slot,
             o_hofs_q, o_vofs_q,
             map_q, col1_q, col1s_q, col2s_q, col2_q, col3_q, col4_q, opth_q,
             optv_q, m7opx_q, m7opy_q, m7opb_q, m7px_q, m7py_q, m7ax_q, m7ay_q,
             m7tile_q, vaddr_q, vwdata_q, vwe_lo_q, vwe_hi_q, vpf_q, range_over_q,
             time_over_q, time_pend_q, obj_first_q, obj_count_q, look_q,
             look_idx_q, fs_q, f_ent_q, f_x_q, f_y_q, f_wl_q, f_tile_q, f_attr_q,
             f_t_q, f_at_q, f_tiles_q, f_w0_q, f_w1_q, f_p_q, cgidx_q, subidx_q,
             tl_q, ophct_q, opvct_q, oph_ff_q, opv_ff_q, latched_q, wrio7_q,
             ob1_q, ob2_q, lp1_q, lp2_q, lp1s_q, lp2s_q, lp3_q, lp4_q, lpo_q,
             inside_q, math_q, halve_q, clip_q, usefixed_q, dmain_q, dsub_q,
             tsub_q, tfixed_q, tbright_q, tblack_q, tx_q, ty_q, mainc_q, mix_q,
             thires_q, smix_q, pmath_q, pclip_q, pfixed_q, phalve_q, pmainc_q,
             pix_valid, pix_x, pix_rgb} <= ss_i[SS_SCALAR +: SS_SCALAR_W];
        end else if (ss_mem) begin
            // Paused: the whole scalar datapath holds while the memories
            // stream through their save ports.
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
                // Blocks of lines from line 1; a block is finished at
                // the size it began with.
                if ((v_n == 9'd1) || (mosv_q == mossz_q)) begin
                    mosv_q  <= 4'd0;
                    mossz_q <= mosaic_q[7:4];
                end else begin
                    mosv_q <= mosv_q + 4'd1;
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
                mosx_q  <= ((x_n[7:0] == 8'd0) || (mosx_q == mosaic_q[7:4])) ? 4'd0
                                                                           : mosx_q + 4'd1;
            end else if (st_q != 4'd0) begin
                st_q <= st_q + 4'd1;        // 15 wraps to idle
            end

            out_slot <= nxt_slot;
            in_slot  <= slot_of(mode, st_next - 4'd2);
            // The scroll for the slot that becomes `out_slot` next clock,
            // selected now so the mux is off the path into `vaddr_q`.
            o_hofs_q <= hofs_q[11 * nxt_layer +: 10];
            o_vofs_q <= vofs_q[10 * nxt_layer +: 10];

            // Mode 7's eight products, two a clock.
            m7px_q <= m7opx_q * m7opb_q;
            m7py_q <= m7opy_q * m7opb_q;
            if (pixel_dot) begin
                m7opx_q <= m7a_q;
                m7opy_q <= m7c_q;
                m7opb_q <= m7_ch;
                m7ax_q  <= {{7{m7x_q[12]}}, m7x_q, 8'd0};
                m7ay_q  <= {{7{m7y_q[12]}}, m7y_q, 8'd0};
            end else begin
                case (st_q)
                    4'd1: begin
                        m7opx_q <= m7b;
                        m7opy_q <= m7d_q;
                        m7opb_q <= {3'b000, m7_sy};
                    end
                    4'd2: m7opb_q <= m7_cv;
                    4'd3: begin
                        m7opx_q <= m7a_q;
                        m7opy_q <= m7c_q;
                        m7opb_q <= {3'b000, m7_sx};
                    end
                    default: ;
                endcase
                if ((st_q >= 4'd2) && (st_q <= 4'd5)) begin
                    m7ax_q <= m7ax_q + (m7_tx & m7_cut);
                    m7ay_q <= m7ay_q + (m7_ty & m7_cut);
                end
            end

            if (out_go)
                vaddr_q <= fetch_addr;

            if (in_go) begin
                case (in_kind)
                    K_MAP: map_q[16 * in_layer +: 16] <= vq_word;
                    K_CHR: begin
                        case (in_layer)
                            2'd0: begin
                                col1_q[{in_pair, 1'b0} +: 2]     <= i_two;
                                col1s_q[{in_pair[0], 1'b0} +: 2] <= i_two_s;
                            end
                            2'd1: begin
                                col2_q[{in_pair[0], 1'b0} +: 2] <= i_two;
                                col2s_q                         <= i_two_s;
                            end
                            2'd2:    col3_q <= i_two;
                            default: col4_q <= i_two;
                        endcase
                    end
                    K_OPTH: opth_q[8 * in_layer[0] +: 8]   <= {i_takes, vq_word[9:3]};
                    K_OPTV: optv_q[11 * in_layer[0] +: 11] <= {i_takes, vq_word[9:0]};
                    K_OPT: begin
                        opth_q[8 * in_layer[0] +: 8]   <= {i_takes && !vq_hi[7], vq_word[9:3]};
                        optv_q[11 * in_layer[0] +: 11] <= {i_takes && vq_hi[7], vq_word[9:0]};
                    end
                    K_M7MAP: m7tile_q <= (m7_off && (m7sel_q[3:2] == 2'd3)) ? 8'd0 : vq_lo;
                    K_M7CHR: col1_q   <= (m7_off && (m7sel_q[3:2] == 2'd2)) ? 8'd0 : vq_hi;
                    default: ;
                endcase
            end

            if (st_q == 4'd14) begin
                lp1_q    <= (mosaic_q[0] && mos_keep) ? lp1_q : fresh1;
                lp2_q    <= (mosaic_q[1] && mos_keep) ? lp2_q : fresh2;
                lp1s_q   <= (mosaic_q[0] && mos_keep) ? lp1s_q : col1s_q;
                lp2s_q   <= (mosaic_q[1] && mos_keep) ? lp2s_q : col2s_q;
                lp3_q    <= (mosaic_q[2] && mos_keep) ? lp3_q : fresh3;
                lp4_q    <= (mosaic_q[3] && mos_keep) ? lp4_q : fresh4;
                lpo_q    <= obj_q;
                inside_q <= inside;
            end

            if (st_q == 4'd15) begin
                cgidx_q    <= number_of(front_main, numbers);
                subidx_q   <= number_of(front_sub, numbers_s);
                math_q     <= m_math;
                halve_q    <= m_halve;
                clip_q     <= m_black;
                usefixed_q <= m_fixed;
                dmain_q    <= m_direct && (front_main == 3'd0);
                dsub_q     <= m_direct && (front_sub == 3'd0);
                tsub_q     <= cgadsub_q[7];
                tfixed_q   <= fixed_q;
                tbright_q  <= bright_q;
                tblack_q   <= black_q;
                tx_q       <= x_q;
                ty_q       <= y_q;
                thires_q   <= hi56 || pseudo_q;
                tl_q       <= 3'd1;
            end else if ((tl_q == 3'd5) || ((tl_q == 3'd4) && !thires_q)) begin
                tl_q <= 3'd0;
            end else if (tl_q != 3'd0) begin
                tl_q <= tl_q + 3'd1;
            end

            if (tl_q == 3'd2)
                mainc_q <= clip_q ? 15'd0 : dmain_q ? direct : cg_q;
            if (tl_q == 3'd3) begin
                mix_q  <= mixed;
                smix_q <= s_mixed;
            end
            // One pixel a dot; or on a line of 512 two, the sub screen's
            // and then the main screen's.
            if ((tl_q == 3'd4) || (tl_q == 3'd5)) begin
                pix_valid <= 1'b1;
                pix_x     <= !thires_q ? {1'b0, tx_q} : {tx_q, tl_q[0]};
                pix_rgb   <= tblack_q ? 15'd0
                           : {dim(t_show[14:10], tbright_q), dim(t_show[9:5], tbright_q),
                              dim(t_show[4:0], tbright_q)};
            end
            if (tl_q == 3'd4) begin
                pmath_q  <= math_q;
                pclip_q  <= clip_q;
                pfixed_q <= usefixed_q;
                phalve_q <= halve_q;
                pmainc_q <= mainc_q;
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
                    6'h06: mosaic_q <= b_din;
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
                        if (b_addr == 6'h0D)
                            m7hofs_q <= {b_din[4:0], m7old_q};
                        if (b_addr == 6'h0E)
                            m7vofs_q <= {b_din[4:0], m7old_q};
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
                    6'h1A: m7sel_q <= {b_din[7:6], b_din[1:0]};
                    6'h1C: begin
                        m7bhi_q <= b_din;
                        m7blo_q <= m7old_q;
                        m7old_q <= b_din;
                    end
                    6'h1D: begin
                        m7c_q   <= {b_din, m7old_q};
                        m7old_q <= b_din;
                    end
                    6'h1E: begin
                        m7d_q   <= {b_din, m7old_q};
                        m7old_q <= b_din;
                    end
                    6'h1F: begin
                        m7x_q   <= {b_din[4:0], m7old_q};
                        m7old_q <= b_din;
                    end
                    6'h20: begin
                        m7y_q   <= {b_din[4:0], m7old_q};
                        m7old_q <= b_din;
                    end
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
                    6'h30: begin
                        cgw_q    <= {b_din[7:4], b_din[1]};
                        direct_q <= b_din[0];
                    end
                    6'h31: cgadsub_q <= b_din;
                    6'h32: begin
                        if (b_din[5]) fixed_q[4:0]   <= b_din[4:0];
                        if (b_din[6]) fixed_q[9:5]   <= b_din[4:0];
                        if (b_din[7]) fixed_q[14:10] <= b_din[4:0];
                    end
                    6'h33: begin
                        extbg_q     <= b_din[6];
                        pseudo_q    <= b_din[3];
                        objil_q     <= b_din[1];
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
