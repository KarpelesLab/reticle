// ppu2c02 — the picture processing unit of an NES-compatible console.
//
// What it does
//   The publicly documented behaviour of the Ricoh 2C02: a 256 x 240
//   raster drawn out of a tiled background and up to 64 sprites, the
//   eight registers a processor reaches it through, and the fetch
//   pipeline whose timing is what makes scrolling work.
//
//   This is a reimplementation from the published description of the
//   part — a machine's observable behaviour, not anyone's creative
//   work. No game data, no character data and no lockout logic is in
//   this package, and none is needed to run it.
//
//   The raster. 341 dots by 262 scanlines, one dot per `en`:
//
//     0-239    visible. Dots 1-256 each emit one pixel on `vid_*`.
//     240      post-render, nothing happens.
//     241      vblank begins at dot 1: the flag is set, and `nmi`
//              rises a dot behind it if $2000 bit 7 says so.
//     242-260  vblank continues.
//     261      pre-render: the three status flags are cleared at dot 1,
//              vert(v) is reloaded during dots 280-304, and the first
//              two tiles of scanline 0 are prefetched at dots 321-336.
//              With the picture on, every other frame leaves out the
//              last dot of this line, so frames alternate between
//              89,342 and 89,341 dots.
//
//   The race at dot 1 of line 241. A read of $2002 on the dot the flag
//   goes up finds it down *and stops it going up*, so that frame has no
//   vblank flag and no interrupt; a read on the next dot finds it up,
//   clears it, and the interrupt line — a dot behind the flag — never
//   rises. Programs that poll $2002 in a loop miss a frame now and then
//   for exactly this reason, on the part and here.
//
//   The registers, at $2000-$2007 of the processor's map. `reg_addr` is
//   the three address bits, `reg_we` and `reg_re` are one-`en` strobes,
//   and `reg_dout` is valid combinationally while `reg_addr` names a
//   readable one:
//
//     $2000 PPUCTRL   w   nametable, increment, pattern tables, NMI
//     $2001 PPUMASK   w   greyscale, the two left-column masks, the two
//                         enables
//     $2002 PPUSTATUS r   vblank, sprite 0 hit, sprite overflow; reading
//                         it clears vblank *and the write latch*
//     $2003 OAMADDR   w
//     $2004 OAMDATA   rw  a write stores and post-increments OAMADDR
//     $2005 PPUSCROLL w   two writes, fine X then the rest
//     $2006 PPUADDR   w   two writes, high six bits then low eight
//     $2007 PPUDATA   rw  through `v`, which then advances by 1 or 32
//
//   The data pins have a latch. Every write to any of the eight loads
//   it and every read loads it with what was read; a bit a read does
//   not drive comes from it. So a write-only register reads back the
//   last byte written to *any* register, $2002 gives its three flags
//   over the latch's low five bits, and a palette entry gives its six
//   bits under the latch's top two.
//
//   While the picture is being drawn the two data ports are not what
//   they are in vblank. $2004 reads $FF during dots 1-64 and 257-320
//   and the evaluator's current byte in between, and a write to it
//   stores nothing and moves OAMADDR on by a whole sprite. A $2007
//   access moves `v` one tile across *and* one line down, which is what
//   the raster's own two increments do when both fire at once.
//
//   The internal registers are the ones the reverse-engineered
//   description names: `v` and `t`, fifteen bits each, `x`, three bits
//   of fine horizontal scroll, and `w`, **one** write latch shared by
//   $2005 and $2006. That sharing is the part everyone gets wrong: two
//   writes to $2005 and two to $2006 interleave through the same
//   toggle, and reading $2002 puts it back to zero, which is why every
//   NES program reads $2002 before it writes a scroll.
//
//     v/t layout   yyy NN YYYYY XXXXX
//                  ||| || ||||| +++++-- coarse X
//                  ||| || +++++-------- coarse Y
//                  ||| ++-------------- nametable select
//                  +++----------------- fine Y
//
//   The background fetch. Over each eight dots the part makes four
//   two-dot fetches — nametable byte, attribute byte, pattern low,
//   pattern high — and at the eighth dot it reloads the shift registers
//   and increments the coarse X of `v`. Dots 1-256 fetch two tiles
//   ahead of the pixel being drawn, and dots 321-336 of the *previous*
//   line prefetch the first two, which is what lines the pipeline up so
//   that pixel 0 of a line comes from the tile fetched at dots 321-328.
//   The pixel selects bit 15 - x of a sixteen-bit shift register, so
//   fine X costs nothing at all.
//
//   Sprites. 256 bytes of OAM inside the part, four bytes a sprite,
//   eight lines tall or sixteen as $2000 bit 5 says; a sixteen-line
//   sprite is two tiles, from the pattern table bit 0 of its tile
//   number names. During dots 65-256 of a visible line the evaluator
//   walks OAM one byte per two dots looking for sprites whose Y puts
//   them on the *next* line, and copies the first eight it finds into a
//   second, 32-byte OAM that dots 1-64 cleared to $FF. During dots
//   257-320 those eight have their pattern bytes fetched, flipped if
//   the attribute says so, and a slot whose sprite is not on the line —
//   judged again, with the height $2000 holds at that moment — is
//   loaded with nothing. During the next line's dots 1-256 the eight
//   count down to their X, the lowest-numbered opaque one wins, and its
//   attribute bit 5 decides whether it is drawn over or under an opaque
//   background pixel. Sprite 0 hit is set on the dot where the first
//   slot's opaque pixel meets an opaque background pixel, if the sprite
//   in it was the first one the evaluator looked at.
//
//   The evaluator walks OAM *through OAMADDR*, as the part does, and
//   that is where three things programs can see come from:
//
//     * it starts wherever OAMADDR was left, so the "sprite zero" of a
//       line is the first sprite evaluated and not necessarily the one
//       at offset 0. The sprite fetches hold OAMADDR at zero, so from
//       the second drawn line on it does start at offset 0;
//     * **the sprite overflow bug.** Once it has eight sprites it goes
//       on looking for a ninth, and steps from one candidate to the
//       next by adding five to OAMADDR instead of four. So the first
//       candidate's Y is read honestly, and after that it reads tile
//       numbers, attributes and X positions as if they were Y — and
//       both misses a ninth sprite that is there and reports one that
//       is not;
//     * a sprite is drawn one line below its OAM Y, and none can be on
//       line 0, because evaluation runs on the line before and there is
//       none before line 0.
//
//   The bus. `vram_addr` is presented for the dot and `vram_din` is
//   expected on the *next* `en`, which is what a synchronous memory
//   does and what makes a two-dot fetch one address and one latch.
//   $0000-$1FFF is the cartridge's pattern memory and $2000-$3EFF the
//   console's nametable memory; the 32 bytes of palette at $3F00-$3FFF
//   are inside this block and never reach the bus.
//
//   The video port. `vid_de` is high for dots 1-256 of lines 0-239,
//   `vid_x` and `vid_y` name the pixel and `vid_color` is its six-bit
//   NES palette index. `ppu_palette` in this package turns that index
//   into RGB. With rendering disabled the port still runs and emits the
//   backdrop, which is what a blanked screen looks like.
//
// What it does not do
//   **Everything that depends on the bus being shared mid-fetch.** The
//   real part performs a $2007 access during rendering against an
//   address its own fetch counter is scribbling on, and a $2006 write
//   in the middle of a fetch changes the address of the fetch in
//   flight. Here a $2007 access during rendering moves `v` as the part
//   does and leaves pattern and nametable memory alone, and the read
//   buffer is not loaded from whatever the raster fetched.
//
//   **OAM's decay and its corruption.** The part's OAM is dynamic
//   memory: it fades if rendering is off for long, and switching
//   rendering off in the middle of evaluation copies one row of it over
//   another. Neither happens here. The data latch does not fade either.
//
//   **The evaluator's finer misalignments.** It is right for an OAMADDR
//   that is a multiple of four and for the overflow walk. What the part
//   does when OAMADDR starts between sprites — which bytes it then
//   takes for Y, and when it snaps back to a multiple of four — is
//   followed only as far as "copy four bytes from wherever it is".
//
//   **The pre-render line's sprite fetch.** The part fetches for line 0
//   from whatever the second OAM still held from line 239, which can
//   put a stale sprite on the top line. Here those fetches find nothing
//   in range.
//
//   **Colour emphasis.** $2001 bits 5-7 are stored and ignored, because
//   they tint an analogue signal this block does not generate.
//
//   **A warm-up.** The real part ignores writes to several registers
//   for about a frame after power on. This one is ready the moment
//   reset is released.
//
//   No analogue output, no NTSC or PAL colour encoding and no
//   composite artefacts: the output is a palette index per pixel.
module ppu2c02 #(
    // 1 builds the OAM save-state port. At 0 (the default) it is
    // compile-time dead, so OAM keeps its single read port and infers as
    // block RAM; a consumer that does not save state pays nothing. The
    // scalar `ss_o` capture is always driven. See the OAM block below.
    parameter SS_ENABLE = 0
) (
    input  wire        clk,
    input  wire        rst_n,
    // One dot. The whole block advances on an `en` edge and on nothing
    // else, so a design running faster than the dot rate gives it a dot
    // enable rather than a second clock.
    input  wire        en,

    // The eight registers, already decoded out of $2000-$3FFF.
    input  wire [2:0]  reg_addr,
    input  wire [7:0]  reg_din,
    output reg  [7:0]  reg_dout,
    // One `en` wide, on the edge the processor's access completes.
    input  wire        reg_we,
    input  wire        reg_re,
    // Active high, so it is already the polarity `mos6502` wants.
    output wire        nmi,

    // Pattern and nametable memory, $0000-$3EFF. `vram_din` is the byte
    // at the address presented on the previous `en`.
    output reg  [13:0] vram_addr,
    output wire [7:0]  vram_dout,
    output wire        vram_we,
    input  wire [7:0]  vram_din,

    // The picture: one pixel per `en` while `vid_de` is high.
    output wire        vid_de,
    output wire [7:0]  vid_x,
    output wire [7:0]  vid_y,
    output wire [5:0]  vid_color,
    output wire        vid_frame,

    // Where the raster is, for a testbench.
    output wire [8:0]  dbg_dot,
    output wire [8:0]  dbg_line,

    // Save-state. `ss_o` is every functional flip-flop of this block
    // *except the primary OAM*, concatenated in the fixed order documented
    // at the `SS_*` localparams below. To restore, drive `ss_i` with a
    // value previously read from `ss_o` and raise `ss_we` for one clock
    // with `en` low (the block paused); the whole vector is loaded on that
    // edge. Width is `SS_W`.
    output wire [918:0] ss_o,
    input  wire [918:0] ss_i,
    input  wire         ss_we,

    // The 256-byte primary OAM is a block RAM and cannot ride the `ss_o`
    // wire, so it has its own byte-addressed save port. It is live only
    // while `en` is low: `ss_oam_rdata` is the byte at `ss_oam_addr`
    // registered one clock behind the address (as `vram_din` and the SNES
    // `save_dout` are), and raising `ss_oam_we` writes `ss_oam_wdata` to
    // `ss_oam_addr`. While `en` is high the port is ignored and OAM is the
    // raster's.
    input  wire [7:0]   ss_oam_addr,
    input  wire         ss_oam_we,
    input  wire [7:0]   ss_oam_wdata,
    output wire [7:0]   ss_oam_rdata
);
    // -----------------------------------------------------------------
    // Save-state layout — the bit offset of each block inside ss_o/ss_i.
    // SS_W = 919 bits total. Order within a block matches that block's
    // concatenation in its `ss_o[...] = {...}` assign and its restore
    // branch, so the two cannot drift apart silently. The primary OAM is
    // not here; it streams through the `ss_oam_*` port.
    // -----------------------------------------------------------------
    localparam SS_W      = 919;
    localparam SS_RASTER = 0;    localparam SS_RASTER_W = 19;   // dot/line/odd_frame
    localparam SS_REGS   = 19;   localparam SS_REGS_W   = 79;   // registers, loopy, IO
    localparam SS_BG     = 98;   localparam SS_BG_W     = 88;   // background pipeline
    localparam SS_SPR    = 186;  localparam SS_SPR_W    = 285;  // sprite eval + 2nd OAM
    localparam SS_PAL    = 471;  localparam SS_PAL_W    = 192;  // palette RAM
    localparam SS_SLOT   = 663;  localparam SS_SLOT_W   = 32;   // 8 sprite slots, 32 each

    // Inside SS_SPR the two OAM read-port flops sit in the low bits, and
    // the rest (driven by a different `always` block) sits above them.
    localparam SS_OAMRA   = SS_SPR + 0;     // oam_ra_q (2)
    localparam SS_OAMQ    = SS_SPR + 2;     // oam_q    (8)
    localparam SS_SPR_HI  = SS_SPR + 10;    // sp_plane0 .. ev_first
    localparam SS_SPR_HI_W = SS_SPR_W - 10; // = 275
    // -----------------------------------------------------------------
    // The raster
    // -----------------------------------------------------------------
    localparam [8:0] DOT_LAST  = 9'd340;
    localparam [8:0] LINE_LAST = 9'd261;

    reg [8:0] dot;
    reg [8:0] line;
    reg       odd_frame;
    wire      skip_dot;    // the dot an odd frame leaves out

    assign ss_o[SS_RASTER +: SS_RASTER_W] = {dot, line, odd_frame};

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            dot       <= 9'd0;
            line      <= 9'd0;
            odd_frame <= 1'b0;
        end else if (ss_we) begin
            {dot, line, odd_frame} <= ss_i[SS_RASTER +: SS_RASTER_W];
        end else if (en) begin
            if ((dot == DOT_LAST) || skip_dot) begin
                dot  <= 9'd0;
                line <= (line == LINE_LAST) ? 9'd0 : line + 9'd1;
                if (line == LINE_LAST) odd_frame <= ~odd_frame;
            end else begin
                dot <= dot + 9'd1;
            end
        end
    end

    assign dbg_dot  = dot;
    assign dbg_line = line;

    wire visible_line = (line < 9'd240);
    wire pre_line     = (line == LINE_LAST);
    wire visible_dot  = (dot >= 9'd1) && (dot <= 9'd256);

    // -----------------------------------------------------------------
    // The registers a processor writes
    // -----------------------------------------------------------------
    reg [7:0]  ctrl;   // $2000
    reg [7:0]  mask;   // $2001
    reg        st_vblank;
    reg        st_sprite0;
    reg        st_overflow;

    reg [14:0] v;
    reg [14:0] t;
    reg [2:0]  fine_x;
    reg        w;          // the one write latch $2005 and $2006 share
    reg [7:0]  read_buffer;
    reg        fill_buffer;
    reg [7:0]  oam_addr;
    reg [7:0]  io_latch;   // what was last on the data pins

    // $2000 bit 2 picks how far a $2007 access moves `v`: down a row of
    // the nametable, or along it.
    wire [14:0] addr_step = ctrl[2] ? 15'd32 : 15'd1;

    // Rendering is on when either enable is set, and it only *does*
    // anything on a line that draws or prepares.
    wire rendering     = mask[3] | mask[4];
    wire render_line   = visible_line | pre_line;
    wire rendering_now = rendering & render_line;

    // With rendering on, every other frame is one dot short: the
    // pre-render line goes from dot 339 straight to dot 0 of line 0.
    assign skip_dot = rendering & odd_frame & (line == LINE_LAST) & (dot == 9'd339);

    // $3F00-$3FFF is the palette, which lives here and not on the bus.
    wire pal_sel = (v[13:8] == 6'b111111);

    // The interrupt line follows the flag a dot behind, and falls with
    // it at once — so a read of $2002 in the dot after the flag went up
    // sees the flag and takes the interrupt away before the processor
    // has seen it.
    reg  vbl_q;
    assign nmi = st_vblank & vbl_q & ctrl[7];

    // -----------------------------------------------------------------
    // Fetch windows
    //
    // Background: dots 1-256 draw and fetch, dots 321-336 prefetch the
    // next line's first two tiles. Sprites: dots 257-320, eight dots a
    // sprite.
    // -----------------------------------------------------------------
    wire       bg_window = ((dot >= 9'd1)   && (dot <= 9'd256))
                         || ((dot >= 9'd321) && (dot <= 9'd336));
    wire       sp_window = (dot >= 9'd257) && (dot <= 9'd320);

    wire [8:0] bg_off    = dot - 9'd1;
    wire [2:0] bg_phase  = bg_off[2:0];
    wire [8:0] sp_off    = dot - 9'd257;
    wire [2:0] sp_slot   = sp_off[5:3];
    wire [2:0] sp_phase  = sp_off[2:0];

    // The eighth dot of a background group: reload and step coarse X.
    wire bg_step = rendering_now & bg_window & (bg_phase == 3'd7);

    // -----------------------------------------------------------------
    // The background pipeline
    // -----------------------------------------------------------------
    reg [7:0]  nt_byte;
    reg [7:0]  at_byte;
    reg [7:0]  pat_lo;

    reg [15:0] sr_lo;
    reg [15:0] sr_hi;
    reg [15:0] sr_al;   // attribute bit 0, one bit per pixel
    reg [15:0] sr_ah;   // attribute bit 1

    // The attribute quadrant for the tile `v` names: bit 1 of coarse Y
    // picks the row of the pair, bit 1 of coarse X the column.
    reg [1:0] at_bits;
    always @* begin
        case ({v[6], v[1]})
            2'b00:   at_bits = at_byte[1:0];
            2'b01:   at_bits = at_byte[3:2];
            2'b10:   at_bits = at_byte[5:4];
            default: at_bits = at_byte[7:6];
        endcase
    end

    // -----------------------------------------------------------------
    // The sprites of the line being drawn, and the ones found for the
    // next one. The two sets are the part's two OAMs: the fetch during
    // dots 257-320 is what moves a sprite from the second to the first.
    // -----------------------------------------------------------------
    //
    // Eight slots of each, and each a single vector with slot `i` in
    // bits `i * W +: W`: they are registers with a reset, not memories,
    // and a vector is what says so to every tool.
    reg [7:0]  sp_plane0;

    // The second OAM: the eight sprites found for the next line, four
    // bytes each, byte `i` in bits `i * 8 +: 8`.
    reg [255:0] sec;
    reg [3:0]   sec_count;   // sprites copied so far
    reg         sec_zero;    // the first one evaluated was in range

    // The evaluator's state. It walks OAM through OAMADDR itself, the
    // way the part does, which is where its oddities come from: it
    // starts wherever a program left OAMADDR, and once eight sprites
    // are found it steps to the next one by adding five instead of
    // four — so it reads the following sprites' tile, attribute and X
    // bytes as if they were Y. That is the sprite overflow bug.
    localparam [2:0] EV_Y    = 3'd0;  // this byte is a sprite's Y
    localparam [2:0] EV_COPY = 3'd1;  // copying the other three bytes
    localparam [2:0] EV_OVF  = 3'd2;  // eight found: looking for a ninth
    localparam [2:0] EV_OVFC = 3'd3;  // found: reading its other three
    localparam [2:0] EV_DONE = 3'd4;  // all of OAM has been walked
    reg [2:0] ev_state;
    reg [1:0] ev_m;
    reg       ev_first;

    wire eval_window = rendering_now & visible_line
                     & (dot >= 9'd65) & (dot <= 9'd256);
    // One byte per two dots, as the part does it: the odd dot presents
    // the address, the even dot takes the byte.
    wire eval_step   = eval_window & (dot[0] == 1'b0);

    // Sprites are eight lines tall, or sixteen when $2000 bit 5 says so.
    wire [7:0] sp_height = ctrl[5] ? 8'd16 : 8'd8;

    // -----------------------------------------------------------------
    // Object attribute memory: one write port and one registered read
    // port, so it is the shape a block RAM has.
    //
    // The read address is the evaluator's while it is working and
    // OAMADDR otherwise, which is why a read of $2004 during rendering
    // returns whatever byte the evaluation is on — the same thing the
    // real part does, for the same reason.
    // -----------------------------------------------------------------
    reg  [7:0] oam [0:255];
    reg  [7:0] oam_q;
    reg  [1:0] oam_ra_q;     // which byte of a sprite `oam_q` is
    wire [7:0] oam_raddr = oam_addr;
    // Nine bits, so that a sprite parked at Y = $FF is below every line
    // and not one line above line 0.
    wire [8:0] eval_diff = line - {1'b0, oam_q};
    wire       eval_in   = (eval_diff < {1'b0, sp_height});

    // The read port is on its own, with no reset on it: a block RAM has
    // nowhere to put one, and a memory whose read sits in a process with
    // an asynchronous reset is read asynchronously as far as the mapper
    // is concerned, which costs it the block RAM it should have had.
    //
    // The write port is here too, for the same reason, and because the
    // compiled simulator only takes a memory written on a plain clock
    // edge.
    //
    // A write through $2004 while the picture is being drawn stores
    // nothing: the part bumps OAMADDR instead.
    wire oam_we = reg_we & (reg_addr == 3'd4) & ~rendering_now;

    // The save port borrows the one write port and the one read port while
    // the block is paused (`en` low), the way the SNES cartridge-SRAM
    // `save_*` port does: one muxed address and one muxed data path, so the
    // block RAM shape is unchanged. `oam_q`/`oam_ra_q` keep their value
    // through the stream and are reloaded from `ss_i` on the `ss_we` edge.
    // The save port drives OAM only when it is built (`SS_ENABLE`) and the
    // unit is paused (`en` low). At the default `SS_ENABLE = 0`, `sv` is a
    // compile-time zero, so every mux below folds to the functional path
    // and OAM keeps its original single read port — it still infers as
    // block RAM. The `ss_oam_rd_q` read and the restore live in a branch
    // that is likewise dead when `SS_ENABLE = 0`.
    wire       sv        = (SS_ENABLE != 0) & ~en;
    wire [7:0] oam_rd_at = sv ? ss_oam_addr : oam_raddr;
    wire [7:0] oam_wr_at = sv ? ss_oam_addr : oam_addr;
    wire       oam_wr_en = sv ? ss_oam_we   : oam_we;
    wire [7:0] oam_wr_d  = sv ? ss_oam_wdata : reg_din;
    reg  [7:0] ss_oam_rd_q;
    assign ss_oam_rdata = ss_oam_rd_q;

    // The two OAM read-port flops occupy the low bits of the SS_SPR block.
    assign ss_o[SS_OAMQ  +: 8] = oam_q;
    assign ss_o[SS_OAMRA +: 2] = oam_ra_q;

    always @(posedge clk) begin
        if (oam_wr_en) oam[oam_wr_at] <= oam_wr_d;
        if (en) begin
            oam_q    <= oam[oam_rd_at];
            oam_ra_q <= oam_rd_at[1:0];
        end else if (SS_ENABLE != 0) begin
            ss_oam_rd_q <= oam[oam_rd_at];
            if (ss_we) begin
                oam_q    <= ss_i[SS_OAMQ  +: 8];
                oam_ra_q <= ss_i[SS_OAMRA +: 2];
            end
        end
    end

    // -----------------------------------------------------------------
    // Palette memory: 32 six-bit entries. $3F10, $3F14, $3F18 and $3F1C
    // are not entries of their own, they are the backdrop seen through
    // the sprite half, so bits 1-0 being zero forces bit 4 low.
    // -----------------------------------------------------------------
    //
    // Thirty-two entries read four ways at once is a register file and
    // not a memory, so it is declared as what it is: one vector of 192
    // flip-flops, six to an entry, which can have a reset.
    reg [191:0] pal;

    function [5:0] pal_at;
        input [191:0] p;
        input [4:0]   a;
        begin
            // A 32-way multiplexer, written out as one: a shift by
            // `a * 6` says the same thing and costs a multiplier and a
            // barrel shifter 192 bits wide.
            case (a)
                5'd0:  pal_at = p[5:0];
                5'd1:  pal_at = p[11:6];
                5'd2:  pal_at = p[17:12];
                5'd3:  pal_at = p[23:18];
                5'd4:  pal_at = p[29:24];
                5'd5:  pal_at = p[35:30];
                5'd6:  pal_at = p[41:36];
                5'd7:  pal_at = p[47:42];
                5'd8:  pal_at = p[53:48];
                5'd9:  pal_at = p[59:54];
                5'd10: pal_at = p[65:60];
                5'd11: pal_at = p[71:66];
                5'd12: pal_at = p[77:72];
                5'd13: pal_at = p[83:78];
                5'd14: pal_at = p[89:84];
                5'd15: pal_at = p[95:90];
                5'd16: pal_at = p[101:96];
                5'd17: pal_at = p[107:102];
                5'd18: pal_at = p[113:108];
                5'd19: pal_at = p[119:114];
                5'd20: pal_at = p[125:120];
                5'd21: pal_at = p[131:126];
                5'd22: pal_at = p[137:132];
                5'd23: pal_at = p[143:138];
                5'd24: pal_at = p[149:144];
                5'd25: pal_at = p[155:150];
                5'd26: pal_at = p[161:156];
                5'd27: pal_at = p[167:162];
                5'd28: pal_at = p[173:168];
                5'd29: pal_at = p[179:174];
                5'd30: pal_at = p[185:180];
                default: pal_at = p[191:186];
            endcase
        end
    endfunction

    function [4:0] pal_index;
        input [4:0] a;
        begin
            pal_index = (a[1:0] == 2'b00) ? {1'b0, a[3:0]} : a;
        end
    endfunction

    wire [4:0] pal_v    = pal_index(v[4:0]);
    wire [5:0] pal_read = pal_at(pal, pal_v);

    // -----------------------------------------------------------------
    // The address on the bus for this dot
    // -----------------------------------------------------------------
    wire [13:0] nt_addr = {2'b10, v[11:0]};
    wire [13:0] at_addr = {2'b10, v[11:10], 4'b1111, v[9:7], v[4:2]};
    wire [13:0] bg_pat  = {1'b0, ctrl[4], nt_byte, 1'b0, v[14:12]};

    // The slot the sprite fetch is on: its four bytes out of the second
    // OAM.
    reg  [31:0] sp_now;
    always @* begin
        case (sp_slot)
            3'd0:    sp_now = sec[31:0];
            3'd1:    sp_now = sec[63:32];
            3'd2:    sp_now = sec[95:64];
            3'd3:    sp_now = sec[127:96];
            3'd4:    sp_now = sec[159:128];
            3'd5:    sp_now = sec[191:160];
            3'd6:    sp_now = sec[223:192];
            default: sp_now = sec[255:224];
        endcase
    end
    wire [7:0]  sp_y_now    = sp_now[7:0];
    wire [7:0]  sp_tile_now = sp_now[15:8];
    wire [7:0]  sp_attr_now = sp_now[23:16];
    wire [7:0]  sp_x_now    = sp_now[31:24];
    wire        sp_zero_now = sec_zero & (sp_slot == 3'd0);

    // Which row of the sprite this line is, worked out again here from
    // the height `$2000` has *now* — an empty slot holds $FF and is
    // never in range, and a sprite a program resized after evaluation
    // is judged by its new height.
    wire [8:0]  sp_row_now  = line - {1'b0, sp_y_now};
    wire        sp_in_now   = visible_line & (sp_row_now < {1'b0, sp_height});

    // Horizontal flip is the byte read backwards, which is where the
    // part does it too: the shift register only ever shifts one way.
    wire [7:0]  sp_flip_lo  = sp_attr_now[6]
                            ? {sp_plane0[0], sp_plane0[1], sp_plane0[2],
                               sp_plane0[3], sp_plane0[4], sp_plane0[5],
                               sp_plane0[6], sp_plane0[7]}
                            : sp_plane0;
    wire [7:0]  sp_flip_hi  = sp_attr_now[6]
                            ? {vram_din[0], vram_din[1], vram_din[2],
                               vram_din[3], vram_din[4], vram_din[5],
                               vram_din[6], vram_din[7]}
                            : vram_din;
    // A slot with no sprite in range on this line is loaded with
    // nothing, which is transparent.
    wire [7:0]  sp_fetch_lo = sp_in_now ? sp_flip_lo : 8'd0;
    wire [7:0]  sp_fetch_hi = sp_in_now ? sp_flip_hi : 8'd0;

    // Vertical flip picks the row from the other end of the sprite. A
    // sixteen-line sprite is two tiles, the even one on top, out of the
    // pattern table bit 0 of its tile number names.
    wire [3:0]  sp_line = sp_attr_now[7] ? ~sp_row_now[3:0] : sp_row_now[3:0];
    wire [13:0] sp_pat  = ctrl[5]
                        ? {1'b0, sp_tile_now[0], sp_tile_now[7:1], sp_line[3], 1'b0, sp_line[2:0]}
                        : {1'b0, ctrl[3], sp_tile_now, 1'b0, sp_line[2:0]};

    always @* begin
        if (rendering_now && bg_window) begin
            case (bg_phase)
                3'd0, 3'd1: vram_addr = nt_addr;
                3'd2, 3'd3: vram_addr = at_addr;
                3'd4, 3'd5: vram_addr = bg_pat;
                default:    vram_addr = bg_pat | 14'h0008;
            endcase
        end else if (rendering_now && sp_window) begin
            case (sp_phase)
                3'd4, 3'd5: vram_addr = sp_pat;
                3'd6, 3'd7: vram_addr = sp_pat | 14'h0008;
                default:    vram_addr = nt_addr;
            endcase
        end else begin
            // Nothing is fetching, so the bus is the processor's.
            vram_addr = v[13:0];
        end
    end

    assign vram_dout = reg_din;
    assign vram_we   = reg_we & (reg_addr == 3'd7) & ~pal_sel & ~rendering_now;

    // -----------------------------------------------------------------
    // The pixel
    // -----------------------------------------------------------------
    assign vid_de    = visible_line & visible_dot;
    assign vid_x     = dot[7:0] - 8'd1;
    assign vid_y     = line[7:0];
    assign vid_frame = (dot == 9'd0) & (line == 9'd0);

    wire [1:0] bg_bits = {sr_hi[15 - fine_x], sr_lo[15 - fine_x]};
    wire [1:0] bg_pal  = {sr_ah[15 - fine_x], sr_al[15 - fine_x]};
    wire       bg_show = mask[3] & (mask[1] | (vid_x >= 8'd8));
    wire       bg_op   = bg_show & (bg_bits != 2'b00);

    // A slot is putting out a pixel when its counter has reached the
    // sprite's X and it still has pixels left; the pixel is the top bit
    // of its pair of shift registers. The lowest-numbered opaque slot
    // wins, which is the priority the part gives them.
    //
    // Each slot is the arrangement the part itself has: a counter that
    // walks down to the sprite's X and a pair of shift registers that
    // then put out one pixel a dot for eight dots. No slot compares
    // itself against the pixel number — it counts — which is both what
    // the silicon does and eight comparators and eight barrel shifters
    // cheaper.
    wire       sp_load  = rendering_now & sp_window & (sp_phase == 3'd7);
    wire       sp_shift = rendering_now & visible_line & visible_dot;
    wire [7:0] so_on;     // the slot has an opaque pixel out
    wire [7:0] so_b0;     // and these are its two pattern bits,
    wire [7:0] so_b1;
    wire [7:0] so_p0;     // its palette,
    wire [7:0] so_p1;
    wire [7:0] so_prio;   // whether it goes behind the background,
    wire [7:0] so_zero;   // and whether it is sprite zero

    genvar g;
    generate
        for (g = 0; g < 8; g = g + 1) begin : g_slot
            reg [7:0] cnt;    // dots still to walk before the sprite
            reg [3:0] rem;    // pixels of it still to come
            reg [7:0] lo;
            reg [7:0] hi;
            reg [1:0] palette;
            reg       prio;
            reg       zero;

            assign ss_o[(SS_SLOT + g*SS_SLOT_W) +: SS_SLOT_W] =
                {cnt, rem, lo, hi, palette, prio, zero};

            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    cnt     <= 8'd0;
                    rem     <= 4'd0;
                    lo      <= 8'd0;
                    hi      <= 8'd0;
                    palette <= 2'd0;
                    prio    <= 1'b0;
                    zero    <= 1'b0;
                end else if (ss_we) begin
                    {cnt, rem, lo, hi, palette, prio, zero}
                        <= ss_i[(SS_SLOT + g*SS_SLOT_W) +: SS_SLOT_W];
                end else if (en) begin
                    if (sp_load && (sp_slot == g)) begin
                        lo      <= sp_fetch_lo;
                        hi      <= sp_fetch_hi;
                        cnt     <= sp_x_now;
                        palette <= sp_attr_now[1:0];
                        prio    <= sp_attr_now[5];
                        zero    <= sp_zero_now;
                        rem     <= 4'd8;
                    end else if (sp_shift) begin
                        if (cnt != 8'd0) begin
                            cnt <= cnt - 8'd1;
                        end else if (rem != 4'd0) begin
                            lo  <= {lo[6:0], 1'b0};
                            hi  <= {hi[6:0], 1'b0};
                            rem <= rem - 4'd1;
                        end
                    end
                end
            end

            assign so_on[g]   = (cnt == 8'd0) & (rem != 4'd0) & (hi[7] | lo[7]);
            assign so_b0[g]   = lo[7];
            assign so_b1[g]   = hi[7];
            assign so_p0[g]   = palette[0];
            assign so_p1[g]   = palette[1];
            assign so_prio[g] = prio;
            assign so_zero[g] = zero;
        end
    endgenerate

    // The lowest-numbered slot with an opaque pixel wins, which is the
    // priority the part gives them.
    reg [1:0] sp_bits;
    reg [1:0] sp_pl;
    reg       sp_behind;
    reg       sp_hit0;
    integer   s;
    always @* begin
        sp_bits    = 2'b00;
        sp_pl      = 2'b00;
        sp_behind  = 1'b0;
        sp_hit0    = 1'b0;
        for (s = 7; s >= 0; s = s - 1) begin
            if (so_on[s]) begin
                sp_bits   = {so_b1[s], so_b0[s]};
                sp_pl     = {so_p1[s], so_p0[s]};
                sp_behind = so_prio[s];
                sp_hit0   = so_zero[s];
            end
        end
    end

    wire sp_show = mask[4] & (mask[2] | (vid_x >= 8'd8));
    wire sp_op   = sp_show & (sp_bits != 2'b00);

    wire [4:0] sp_entry = pal_index({1'b1, sp_pl, sp_bits});
    wire [4:0] bg_entry = pal_index({1'b0, bg_pal, bg_bits});

    reg [4:0] px_entry;
    always @* begin
        if (!rendering || (!bg_op && !sp_op)) begin
            px_entry = 5'd0;
        end else if (sp_op && (!bg_op || !sp_behind)) begin
            px_entry = sp_entry;
        end else begin
            px_entry = bg_entry;
        end
    end
    wire [5:0] raw_color = pal_at(pal, px_entry);

    // Greyscale forces every colour onto the grey column of the palette.
    assign vid_color = mask[0] ? {raw_color[5:4], 4'b0000} : raw_color;

    // Sprite zero hit: sprite zero's own opaque pixel over an opaque
    // background one, anywhere but the last column.
    wire hit_now = rendering_now & visible_line & visible_dot
                 & bg_op & sp_op & sp_hit0 & (vid_x != 8'd255);

    // -----------------------------------------------------------------
    // The two halves of `v` the raster moves, written out because the
    // wrap-arounds are the whole of scrolling: coarse X past 31 flips
    // the nametable sideways, coarse Y past 29 flips it downwards, and
    // past 31 — which only a program that wrote a coarse Y of 30 or 31
    // can reach — wraps without flipping anything.
    // -----------------------------------------------------------------
    wire [14:0] inc_x = (v[4:0] == 5'd31)
                      ? {v[14:11], ~v[10], v[9:5], 5'd0}
                      : (v + 15'd1);
    reg  [14:0] inc_y;
    always @* begin
        if (v[14:12] != 3'd7) begin
            inc_y = v + 15'h1000;
        end else if (v[9:5] == 5'd29) begin
            inc_y = {3'd0, ~v[11], v[10], 5'd0, v[4:0]};
        end else if (v[9:5] == 5'd31) begin
            inc_y = {3'd0, v[11:10], 5'd0, v[4:0]};
        end else begin
            inc_y = {3'd0, v[11:10], v[9:5] + 5'd1, v[4:0]};
        end
    end

    // What a $2007 access does to `v`: the step $2000 chose, or, while
    // the picture is being drawn, the raster's own two steps at once —
    // one tile across and one line down.
    wire [14:0] data_step = rendering_now
                          ? {inc_y[14:11], inc_x[10], inc_y[9:5], inc_x[4:0]}
                          : (v + addr_step);

    integer i;

    // The functional flops this `always` block owns, concatenated for the
    // save-state. `oam_q`/`oam_ra_q` occupy the low ten bits of SS_SPR and
    // are driven by the OAM process, so this block fills SS_SPR_HI and up.
    assign ss_o[SS_REGS +: SS_REGS_W] =
        {ctrl, mask, st_vblank, st_sprite0, st_overflow, v, t, fine_x, w,
         read_buffer, fill_buffer, oam_addr, io_latch, vbl_q};
    assign ss_o[SS_BG +: SS_BG_W] =
        {nt_byte, at_byte, pat_lo, sr_lo, sr_hi, sr_al, sr_ah};
    assign ss_o[SS_SPR_HI +: SS_SPR_HI_W] =
        {sp_plane0, sec, sec_count, sec_zero, ev_state, ev_m, ev_first};
    assign ss_o[SS_PAL +: SS_PAL_W] = pal;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ctrl        <= 8'd0;
            mask        <= 8'd0;
            st_vblank   <= 1'b0;
            st_sprite0  <= 1'b0;
            st_overflow <= 1'b0;
            v           <= 15'd0;
            t           <= 15'd0;
            fine_x      <= 3'd0;
            w           <= 1'b0;
            read_buffer <= 8'd0;
            fill_buffer <= 1'b0;
            oam_addr    <= 8'd0;
            io_latch    <= 8'd0;
            nt_byte     <= 8'd0;
            at_byte     <= 8'd0;
            pat_lo      <= 8'd0;
            sp_plane0   <= 8'd0;
            sr_lo       <= 16'd0;
            sr_hi       <= 16'd0;
            sr_al       <= 16'd0;
            sr_ah       <= 16'd0;
            sec_count   <= 4'd0;
            sec_zero    <= 1'b0;
            ev_state    <= EV_Y;
            ev_m        <= 2'd0;
            ev_first    <= 1'b0;
            vbl_q       <= 1'b0;
            // The palette can afford a reset. OAM is 256 bytes read
            // one at a time, so it is a block RAM and has none: a
            // program fills it before it shows a sprite.
            pal         <= 192'd0;
            sec         <= {256{1'b1}};
        end else if (ss_we) begin
            {ctrl, mask, st_vblank, st_sprite0, st_overflow, v, t, fine_x, w,
             read_buffer, fill_buffer, oam_addr, io_latch, vbl_q}
                <= ss_i[SS_REGS +: SS_REGS_W];
            {nt_byte, at_byte, pat_lo, sr_lo, sr_hi, sr_al, sr_ah}
                <= ss_i[SS_BG +: SS_BG_W];
            {sp_plane0, sec, sec_count, sec_zero, ev_state, ev_m, ev_first}
                <= ss_i[SS_SPR_HI +: SS_SPR_HI_W];
            pal <= ss_i[SS_PAL +: SS_PAL_W];
        end else if (en) begin
            // ---- the flags the raster owns -------------------------
            vbl_q <= st_vblank;
            if ((line == 9'd241) && (dot == 9'd1)) st_vblank <= 1'b1;
            if (pre_line && (dot == 9'd1)) begin
                st_vblank   <= 1'b0;
                st_sprite0  <= 1'b0;
                st_overflow <= 1'b0;
            end
            if (hit_now) st_sprite0 <= 1'b1;

            // ---- the background pipeline ---------------------------
            if (rendering_now && bg_window) begin
                // Shift, and on the eighth dot take the pair of bytes
                // fetched over the last eight into the low half.
                if (bg_phase == 3'd7) begin
                    sr_lo <= {sr_lo[14:7], pat_lo};
                    sr_hi <= {sr_hi[14:7], vram_din};
                    sr_al <= {sr_al[14:7], {8{at_bits[0]}}};
                    sr_ah <= {sr_ah[14:7], {8{at_bits[1]}}};
                end else begin
                    // The two pattern registers shift a one in behind,
                    // which nothing sees while they are reloaded every
                    // eight dots.
                    sr_lo <= {sr_lo[14:0], 1'b1};
                    sr_hi <= {sr_hi[14:0], 1'b1};
                    sr_al <= {sr_al[14:0], 1'b0};
                    sr_ah <= {sr_ah[14:0], 1'b0};
                end
                case (bg_phase)
                    3'd1:    nt_byte <= vram_din;
                    3'd3:    at_byte <= vram_din;
                    3'd5:    pat_lo  <= vram_din;
                    default: ;
                endcase
            end

            // ---- what the raster does to `v` -----------------------
            // At dot 256 the vertical step wins over the horizontal
            // one, which cannot be seen: dot 257 reloads hori(v) from
            // `t` before anything reads it again.
            if (bg_step)                          v <= inc_x;
            if (rendering_now && (dot == 9'd256)) v <= inc_y;
            if (rendering_now && (dot == 9'd257)) begin
                v[10]  <= t[10];
                v[4:0] <= t[4:0];
            end
            if (rendering_now && pre_line
                && (dot >= 9'd280) && (dot <= 9'd304)) begin
                v[14:11] <= t[14:11];
                v[9:5]   <= t[9:5];
            end

            // ---- sprite evaluation ---------------------------------
            // Dots 1-64 of a line that draws clear the second OAM; it
            // is done in one go here, on the last of them.
            if (rendering_now && visible_line && (dot == 9'd64)) begin
                sec       <= {256{1'b1}};
                sec_count <= 4'd0;
                sec_zero  <= 1'b0;
                ev_state  <= EV_Y;
                ev_m      <= 2'd0;
                ev_first  <= 1'b1;
            end
            if (eval_step) begin
                ev_first <= 1'b0;
                case (ev_state)
                    EV_Y: begin
                        for (i = 0; i < 8; i = i + 1) begin
                            if (sec_count[2:0] == i[2:0]) sec[i * 32 +: 8] <= oam_q;
                        end
                        if (eval_in) begin
                            // Whatever is evaluated first is "sprite
                            // zero", wherever OAMADDR happened to be.
                            if (ev_first) sec_zero <= 1'b1;
                            ev_state <= EV_COPY;
                            ev_m     <= 2'd1;
                            oam_addr <= oam_addr + 8'd1;
                        end else begin
                            oam_addr <= {oam_addr[7:2] + 6'd1, 2'b00};
                            if (oam_addr[7:2] == 6'd63) ev_state <= EV_DONE;
                        end
                    end
                    EV_COPY: begin
                        for (i = 0; i < 8; i = i + 1) begin
                            if (sec_count[2:0] == i[2:0]) begin
                                case (ev_m)
                                    2'd1:    sec[i * 32 + 8 +: 8]  <= oam_q;
                                    2'd2:    sec[i * 32 + 16 +: 8] <= oam_q;
                                    default: sec[i * 32 + 24 +: 8] <= oam_q;
                                endcase
                            end
                        end
                        oam_addr <= oam_addr + 8'd1;
                        ev_m     <= ev_m + 2'd1;
                        if (ev_m == 2'd3) begin
                            sec_count <= sec_count + 4'd1;
                            if (oam_addr == 8'd255)        ev_state <= EV_DONE;
                            else if (sec_count == 4'd7)    ev_state <= EV_OVF;
                            else                           ev_state <= EV_Y;
                        end
                    end
                    EV_OVF: begin
                        if (eval_in) begin
                            st_overflow <= 1'b1;
                            ev_state    <= EV_OVFC;
                            ev_m        <= 2'd1;
                            oam_addr    <= oam_addr + 8'd1;
                        end else begin
                            // The bug: the byte index moves on with the
                            // sprite index, and without a carry.
                            oam_addr <= {oam_addr[7:2] + 6'd1, oam_addr[1:0] + 2'd1};
                            if (oam_addr[7:2] == 6'd63) ev_state <= EV_DONE;
                        end
                    end
                    EV_OVFC: begin
                        oam_addr <= oam_addr + 8'd1;
                        ev_m     <= ev_m + 2'd1;
                        if ((ev_m == 2'd3) || (oam_addr == 8'd255)) ev_state <= EV_DONE;
                    end
                    default: oam_addr <= {oam_addr[7:2] + 6'd1, oam_addr[1:0]};
                endcase
            end
            // The sprite fetches hold OAMADDR at zero, which is why
            // evaluation starts at sprite zero on every line after the
            // first.
            if (rendering_now && sp_window) oam_addr <= 8'd0;

            // ---- the low plane of the sprite being fetched ----------
            if (rendering_now && sp_window && (sp_phase == 3'd5)) begin
                sp_plane0 <= vram_din;
            end

            // ---- the deferred half of a $2007 read -----------------
            if (fill_buffer) begin
                read_buffer <= vram_din;
                fill_buffer <= 1'b0;
            end

            // ---- what the processor writes -------------------------
            // Last, so a write that lands on the same dot as one of the
            // raster's own reloads wins, which is the order the part
            // gives them.
            if (reg_we) io_latch <= reg_din;
            if (reg_re) io_latch <= reg_dout;

            if (reg_we) begin
                case (reg_addr)
                    3'd0: begin
                        ctrl     <= reg_din;
                        t[11:10] <= reg_din[1:0];
                    end
                    3'd1: mask <= reg_din;
                    3'd3: oam_addr <= reg_din;
                    // The byte itself is stored by OAM's own process —
                    // or, while the picture is being drawn, is not, and
                    // OAMADDR moves on a whole sprite.
                    3'd4: begin
                        if (rendering_now) oam_addr <= {oam_addr[7:2] + 6'd1, 2'b00};
                        else               oam_addr <= oam_addr + 8'd1;
                    end
                    3'd5: begin
                        if (!w) begin
                            t[4:0] <= reg_din[7:3];
                            fine_x <= reg_din[2:0];
                        end else begin
                            t[14:12] <= reg_din[2:0];
                            t[9:5]   <= reg_din[7:3];
                        end
                        w <= ~w;
                    end
                    3'd6: begin
                        if (!w) begin
                            t[13:8] <= reg_din[5:0];
                            t[14]   <= 1'b0;
                        end else begin
                            t[7:0] <= reg_din;
                            v      <= {t[14:8], reg_din};
                        end
                        w <= ~w;
                    end
                    3'd7: begin
                        for (i = 0; i < 32; i = i + 1) begin
                            if (pal_sel && (pal_v == i[4:0])) pal[i * 6 +: 6] <= reg_din[5:0];
                        end
                        v <= data_step;
                    end
                    default: ;
                endcase
            end

            if (reg_re) begin
                case (reg_addr)
                    3'd2: begin
                        st_vblank <= 1'b0;
                        w         <= 1'b0;
                    end
                    3'd7: begin
                        if (!rendering_now) fill_buffer <= 1'b1;
                        v <= data_step;
                    end
                    default: ;
                endcase
            end
        end
    end

    // -----------------------------------------------------------------
    // What a read of the eight registers gives back
    //
    // The part has one eight-bit latch on its data pins. Every write to
    // any register loads it, every read loads it with what was read,
    // and whatever a read does not drive comes from it: all of a
    // write-only register, the low five bits of $2002, the top two of
    // a palette entry.
    // -----------------------------------------------------------------
    //
    // $2004 gives the byte OAM's read port is on — which during sprite
    // evaluation is the evaluator's — except while the second OAM is
    // being cleared and while the sprites are being fetched, when the
    // part reads $FF. Bits 2-4 of a sprite's attribute byte do not
    // exist and read as zero.
    wire       oam_ff   = rendering_now
                        & (((dot >= 9'd1) & (dot <= 9'd64)) | sp_window);
    wire [7:0] oam_read = oam_ff               ? 8'hFF
                        : (oam_ra_q == 2'd2)   ? (oam_q & 8'hE3)
                                               : oam_q;
    // Greyscale masks a palette read as it masks a pixel.
    wire [5:0] pal_grey = mask[0] ? {pal_read[5:4], 4'b0000} : pal_read;

    always @* begin
        case (reg_addr)
            3'd2:    reg_dout = {st_vblank, st_sprite0, st_overflow, io_latch[4:0]};
            3'd4:    reg_dout = oam_read;
            3'd7:    reg_dout = pal_sel ? {io_latch[7:6], pal_grey} : read_buffer;
            default: reg_dout = io_latch;
        endcase
    end
endmodule
