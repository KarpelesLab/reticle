// n64_vi — the Nintendo 64's Video Interface: its registers, the raster
// they describe, and the framebuffer scanned out of RDRAM onto it. With
// `FILTER` zero (the default) there is no filter and the block is
// byte-identical to the one the README describes; with it nonzero a
// gated post-filter reads the ninth (coverage) bits and reworks the
// picture — see "The filter" below.
//
// What it does
//   Written from the n64brew wiki's "Video Interface" page; README.md
//   says which sentence each behaviour is and what was chosen where the
//   page says nothing.
//
//   The sixteen registers at 0440_0000, on the register port of
//   docs/n64.md §3.2, mirrored every 0x40 bytes.
//
//   The raster. One pulse of `vclk_en` is one period of the console's
//   video clock, a quarter of a pixel. A line is VI_H_TOTAL + 1 of
//   them, a field is the half-lines 0 to VI_V_TOTAL counted two at a
//   time, and VI_V_CURRENT is that count with the field in bit 0: with
//   VI_V_TOTAL odd (progressive) every field is the same; with it even
//   (interlaced) the field alternates and the odd one is a line
//   shorter. Nothing runs while VI_CTRL's TYPE is 0: no sync, no
//   interrupt, VI_V_CURRENT fixed at zero.
//
//   The interrupt is raised at the start of the line whose half-line
//   matches VI_V_INTR — with the part's quirk in interlaced modes when
//   bit 0 of VI_V_INTR is clear — and cleared by any write of
//   VI_V_CURRENT. `irq` is that flag, a level.
//
//   The picture. A line is active from half-line V_START to V_END and a
//   pixel of it from H_START to H_END, both from VI_H_VIDEO and
//   VI_V_VIDEO, the second latched at the start of each field. For each
//   active pixel one `vid_valid` strobe carries its colour; `vid_hsync`
//   and `vid_vsync` are levels, VI_BURST's HSYNC_WIDTH pixels and
//   VSYNC_HEIGHT + 1 half-lines long from the start of the line and of
//   the field; `vid_frame` pulses at the start of every field and
//   `vid_field` is which, bit 0 of VI_V_CURRENT. That is
//   the console's own raster, 640 by some 240 for the usual NTSC
//   settings: nothing here scales it to a display.
//
//   The framebuffer is sampled as the registers say and no more
//   cleverly: for the pixel `i` of an active line, the framebuffer
//   pixel (X_OFFSET + i * X_SCALE) >> 10 of the row (Y_OFFSET + line *
//   Y_SCALE) >> 10, the nearest one below, which is what the part does
//   with AA_MODE set to REPLICATE. Rows are WIDTH pixels apart from
//   VI_ORIGIN. TYPE 2 is 5/5/5/3, sixteen bits, red in bits 15:11; TYPE
//   3 is 8/8/8/8. Five bits become eight by repeating their top three.
//
//   A row is read through one port of `n64_rdram` during the line
//   before it is shown, into one of two line buffers, in bursts that
//   stop at every sixteenth word; the buffers change places at the
//   start of the line. `late` pulses when a row had not all arrived by
//   then.
//
// The filter (FILTER != 0)
//   A parameter-gated post-filter, off by default. When FILTER is zero
//   every line below folds away: the ninth bits are ignored, the line
//   buffer keeps its 24-bit colour and its RAM inference, and the block
//   is byte-identical to the unfiltered one. When it is nonzero the
//   row-fetch engine, as each framebuffer pixel of a row streams in,
//   reads that pixel's three-bit coverage — a sixteen-bit pixel's from
//   the two ninth bits of RDRAM (`rd_data[17:16]`) and the colour's low
//   bit, a thirty-two-bit pixel's from the top three bits of its alpha
//   — and runs a three-tap filter over the pixel and its two row
//   neighbours before writing the *filtered* colour into the line
//   buffer. So the scan-out path and its timing are untouched: only the
//   stored colour changes. The three taps run in a two-stage pipeline
//   (stage one de-dither and anti-alias, stage two the divot), so the
//   filtered pixel lags the arriving one by two and the row's last two
//   pixels are drained in the two flush ticks after its last word; the
//   colour stored is unchanged, only its clock. The three taps, each
//   gated by its VI_CTRL bit and applied in this order, are
//     de-dither  (VI_CTRL[16]): a 1-2-1 horizontal mean, to undo the
//                RDP's ordered dither;
//     anti-alias (VI_CTRL[9:8] = AA_MODE 0 or 1): an edge pixel (0 <
//                coverage < 7) is blended toward the mean of its two
//                neighbours, weight (coverage+1)/8;
//     divot      (VI_CTRL[4]): an edge pixel (coverage < 7) is replaced
//                by the per-channel median of itself and its neighbours.
//   The filter is *horizontal only* and its anti-alias background and
//   de-dither are a reading of the n64brew page, not a console's: see
//   README.md, which says what is and is not held. The edges of the
//   fetched run take the pixel itself for the missing neighbour. What is
//   still not done: vertical (two-dimensional) filtering, bilinear
//   resampling — the sample is still the nearest pixel — gamma and its
//   dither, and the save-state of the filter's own in-flight window and
//   two-stage pipeline registers (they rebuild within a row).
//
// What it does not do
//   The filter's resample, gamma and vertical extent, as above. Their
//   remaining bits of VI_CTRL are held and ignored.
//
//   More than 1024 framebuffer pixels in a line: the line buffers hold
//   that many, and a scale that asks for more shows the first 1024.
//
//   The leap registers (PAL's alternating line length), the colour
//   burst registers, SERRATE's half-line offset of one field, and the
//   line buffer test registers: held, or reading zero, and without
//   effect. An active region that begins on a field's very first line
//   shows that line from a buffer nothing filled.
module n64_vi #(
    parameter SS_ENABLE = 0,
    // The coverage-reading post-filter. Zero (the default) leaves the
    // block byte-identical to the unfiltered one; see the header.
    parameter FILTER = 0
) (
    input  wire        clk,
    input  wire        rst_n,
    // One pulse per period of the video clock: a quarter pixel.
    input  wire        vclk_en,

    input  wire        reg_req,
    input  wire        reg_we,
    input  wire [19:2] reg_addr,
    input  wire [31:0] reg_wdata,
    output wire        reg_ready,
    output wire [31:0] reg_rdata,
    output wire        irq,

    // One port of n64_rdram; it only reads.
    output wire        cmd_valid,
    input  wire        cmd_ready,
    output wire [21:0] cmd_addr,
    output wire [3:0]  cmd_len,
    // With the command: the words' ninth bits are wanted. Only a
    // sixteen-bit pixel has any; `n64_rdram` fetches them in a second
    // command, so they are not asked for where they are not used.
    output wire        cmd_nine,
    input  wire        rd_valid,
    input  wire [17:0] rd_data,
    input  wire        rd_last,

    // The console's raster.
    output wire        vid_valid,
    output wire [7:0]  vid_r,
    output wire [7:0]  vid_g,
    output wire [7:0]  vid_b,
    output wire        vid_hsync,
    output wire        vid_vsync,
    output wire        vid_frame,
    output wire        vid_field,
    output wire        late,

    // Save-state. `ss_o` is every functional flip-flop of the block — the
    // sixteen registers, the raster counters, the row-fetch engine's state
    // and the line-buffer read latch — concatenated in the fixed order the
    // `ss_o` assign and the restore branch below share; keep the two
    // identical. To restore, drive `ss_i` with a value read from `ss_o`
    // and hold `ss_we` high: the block then stands frozen at `ss_i` (its
    // ordinary updates and its own line-buffer write are suppressed) while
    // the addressed line-buffer port is streamed back under it; the last
    // `ss_we` edge leaves every flip-flop at `ss_i`. Width is `SS_W` (540).
    // Everything is parameter-gated: with `SS_ENABLE` zero `ss_we` does
    // nothing and the save port is compile-time dead, so the line buffer
    // keeps inferring as block RAM and a consumer that leaves the port off
    // pays nothing.
    output wire [539:0] ss_o,
    input  wire [539:0] ss_i,
    input  wire         ss_we,
    // The line buffer is block RAM and cannot ride `ss_o`; it has an
    // addressed save port that borrows its write port. The address is the
    // buffer index (bit 10 the buffer, bits 9:0 the pixel) and `ss_lbuf_rd`
    // a combinational read, so a save is one settle and no clock; a write
    // lands on an `ss_lbuf_we` edge.
    input  wire [10:0]  ss_lbuf_addr,
    input  wire         ss_lbuf_we,
    input  wire [23:0]  ss_lbuf_wd,
    output wire [23:0]  ss_lbuf_rd
);
    // ------------------------------------------------------------------
    // Save-state. `ss_load` is the one gate: set only when SS_ENABLE is
    // nonzero and `ss_we` is high, it selects the restore branch of the
    // main process and holds the line buffer's ordinary write enable clear
    // so a streamed restore stands alone. `lq`, the line buffer's read
    // latch, rides the low 24 bits of the vector but is restored in the
    // line-buffer process below, where it is written; every other flip-flop
    // is the 516-bit `SS_MAIN` group loaded by the main process.
    // ------------------------------------------------------------------
    localparam SS_LQ     = 0;              // lq [23:0]
    localparam SS_LQ_W   = 24;
    localparam SS_MAIN   = SS_LQ_W;        // 24: every other flip-flop
    localparam SS_MAIN_W = 516;
    localparam SS_W      = SS_MAIN + SS_MAIN_W;    // 540
    wire ss_load = (SS_ENABLE != 0) & ss_we;

    // ------------------------------------------------------------------
    // The registers
    // ------------------------------------------------------------------
    reg [16:0] ctrl;
    reg [23:0] origin;
    reg [11:0] width;
    reg [9:0]  v_intr;
    reg [29:0] burst;
    reg [9:0]  v_total;
    reg [11:0] h_total;
    reg [4:0]  leap;
    reg [11:0] leap_a, leap_b;
    reg [9:0]  h_start, h_end;
    reg [9:0]  v_start, v_end;
    reg [9:0]  vb_start, vb_end;
    reg [11:0] x_off, x_scale;
    reg [11:0] y_off, y_scale;
    reg [6:0]  test_addr;
    reg        irq_f;

    reg        ack;
    reg [31:0] rdata;
    wire       go  = reg_req && !ack;
    wire [3:0] num = reg_addr[5:2];

    assign reg_ready = ack;
    assign reg_rdata = rdata;
    assign irq       = irq_f;

    wire       on     = ctrl[1];           // TYPE 2 or 3
    wire       type32 = ctrl[0];

    // ------------------------------------------------------------------
    // The raster
    // ------------------------------------------------------------------
    reg [11:0] h;              // quarter pixels along the line
    reg [9:0]  v;              // VI_V_CURRENT: half-lines, the field in bit 0
    reg [9:0]  vs_l, ve_l;     // VI_V_VIDEO as the field began
    reg        line_on;        // this line is inside V_START..V_END
    reg        frame_q;

    wire        line_end = vclk_en && on && (h == h_total);
    wire [10:0] v_next   = {1'b0, v} + 11'd2;
    wire        wrap     = (v_next > {1'b0, v_total});
    wire        field_n  = v_total[0] ? v[0] : ~v[0];
    wire [9:0]  v_new    = wrap ? {9'd0, field_n} : v_next[9:0];
    wire [9:0]  vs_new   = wrap ? v_start : vs_l;
    wire [9:0]  ve_new   = wrap ? v_end : ve_l;

    // The interrupt's match on the line about to begin.
    wire [9:0]  intr_m1  = (v_intr == 10'd0) ? v_total : v_intr - 10'd1;
    wire        by_line  = (v_new[9:1] == v_intr[9:1]);
    wire        match    = (v_total[0] || v_intr[0]) ? by_line
                         : (v_new == v_intr) || (v_new == intr_m1);

    wire [9:0]  x        = h[11:2];
    wire        pix      = vclk_en && on && (h[1:0] == 2'd0);
    wire        pix_on   = pix && line_on && (x >= h_start) && (x < h_end);

    assign vid_hsync = on && (x < {2'd0, burst[7:0]});
    assign vid_vsync = on && (v <= {6'd0, burst[19:16]});
    assign vid_frame = frame_q;
    assign vid_field = v[0];

    // ------------------------------------------------------------------
    // Fetching a row
    // ------------------------------------------------------------------
    localparam [2:0] F_IDLE   = 3'd0,
                     F_ROW    = 3'd1,  // step to the row wanted
                     F_SIZE   = 3'd2,  // how many pixels of it
                     F_CMD    = 3'd3,  // a burst's command
                     F_DATA   = 3'd4,  // its words
                     F_FLUSH  = 3'd5,  // FILTER: push the row's last pixel in
                     F_FLUSH2 = 3'd6;  // FILTER: drain the two-stage pipe

    reg [2:0]  fs;
    reg        disp_sel;       // the buffer being shown
    reg        primed;         // the other buffer was asked for the next line
    reg [21:0] yacc;           // the row wanted, 12.10
    reg [11:0] yrow;           // the row `off` is at
    reg [23:0] off;            // its bytes from VI_ORIGIN
    reg [21:0] wa;             // the next word to read
    reg [11:0] left;           // words still to read
    reg [9:0]  wi;             // the next pixel of the buffer to write
    reg        half;           // the first word of a 32-bit pixel is held
    reg [15:0] hold;
    reg        late_q;

    wire [9:0]  npix     = h_end - h_start;
    // The last framebuffer pixel a line shows, and so how many to read.
    // It is worked out over three clocks, in two registers that follow
    // the VI's own: the two subtractions, then the multiply and its
    // offset, then the count and its limit into `left`. In one clock
    // that was the block's longest path by three nanoseconds and, in a
    // console, the console's. So a row's length is from H_VIDEO,
    // X_SCALE and X_OFFSET as they stood two clocks before F_SIZE,
    // which is at the earliest the clock in which the line before it
    // ended.
    reg  [9:0]  npix_m1_q;
    reg  [22:0] prod_q;
    wire [9:0]  npix_m1  = npix - 10'd1;
    wire [22:0] prod     = npix_m1_q * x_scale + {11'd0, x_off};
    wire [13:0] n_want   = {1'b0, prod_q[22:10]} + 14'd1;
    wire [10:0] n_src    = (n_want > 14'd1024) ? 11'd1024 : n_want[10:0];
    wire [23:0] row_step = type32 ? {10'd0, width, 2'b00} : {11'd0, width, 1'b0};
    wire [23:0] row_at   = origin + off;
    wire [4:0]  to_edge  = 5'd16 - {1'b0, wa[3:0]};
    wire [4:0]  blen     = (left >= {7'd0, to_edge}) ? to_edge : left[4:0];
    wire [4:0]  blen_m1  = blen - 5'd1;

    assign cmd_valid = (fs == F_CMD);
    // The ninth bits are part of a sixteen-bit pixel only: a 32-bit one
    // has its coverage in its own low byte.
    assign cmd_nine  = !type32;
    assign cmd_addr  = wa;
    assign cmd_len   = blen_m1[3:0];
    assign late      = late_q;

    // The line about to begin, and the one after it.
    wire [10:0] v_after  = {1'b0, v_new} + 11'd2;
    wire        after_on = (v_after <= {1'b0, v_total}) &&
                           (v_after[9:0] >= vs_new) && (v_after[9:0] < ve_new) &&
                           (npix != 10'd0);
    wire        after_first = (v_new < vs_new);
    wire        new_sel  = primed ? ~disp_sel : disp_sel;

    // ------------------------------------------------------------------
    // The line buffers: two of 1024 pixels
    // ------------------------------------------------------------------
    reg [23:0] lbuf [0:2047];
    reg [23:0] lq;
    reg [19:0] xacc;           // the framebuffer pixel wanted, 10.10
    reg        show;           // `lq` is a pixel to give

    wire [4:0]  r5 = rd_data[15:11];
    wire [4:0]  g5 = rd_data[10:6];
    wire [4:0]  b5 = rd_data[5:1];
    wire [23:0] px16 = {r5, r5[4:2], g5, g5[4:2], b5, b5[4:2]};
    wire [23:0] px32 = {hold, rd_data[15:8]};
    wire        lwe  = (fs == F_DATA) && rd_valid && (!type32 || half);

    // ------------------------------------------------------------------
    // The filter (FILTER != 0), a two-stage pipeline. Everything here is
    // behind the literal parameter, so at FILTER zero `filt` is constant
    // and the whole thing folds: the registers below are never written and
    // vanish, and the write mux reduces to exactly the unfiltered one above
    // it.
    //
    // The three taps are re-timed across two clocks so that no fetch cycle
    // chains all three (which did not meet the console's clock): stage one
    // is de-dither then anti-alias, stage two is the divot median. The
    // filtered pixel therefore lags the arriving one by two where it lagged
    // by one, and the row's last two pixels are drained through the stages
    // in the two F_FLUSH ticks after its last word. Throughput is unchanged
    // — one pixel a clock — and the colour written into the line buffer is
    // byte-for-byte what the one-clock filter wrote, only later.
    // ------------------------------------------------------------------
    wire filt = (FILTER != 0);

    // The framebuffer pixel streaming in, and its three-bit coverage: a
    // sixteen-bit pixel's from the colour's low bit over the two ninth
    // bits, a thirty-two-bit pixel's from the top of its alpha.
    wire [23:0] pcol = type32 ? px32 : px16;
    wire [2:0]  pcvg = type32 ? rd_data[7:5] : {rd_data[0], rd_data[17:16]};

    // The three VI_CTRL enables, read where the filter is applied.
    wire        f_de = ctrl[16];          // de-dither
    wire        f_aa = ~ctrl[9];           // AA_MODE 0 or 1
    wire        f_dv = ctrl[4];           // divot

    // Stage zero, the three-tap window: `f_l` the left neighbour, `f_c` the
    // centre being filtered, with its coverage `f_cv`; `f_have` once the
    // first pixel of a row has arrived; `fwi` the centre's buffer index.
    reg [23:0] f_l, f_c;
    reg [2:0]  f_cv;
    reg        f_have;
    reg [9:0]  fwi;

    // Stage one's registers: the de-dithered and anti-aliased centre `g_x`,
    // the raw neighbours `g_l` and `g_r` that the divot still needs, the
    // centre's coverage `g_cv` and buffer index `g_wi`, and `g_have` when
    // they hold a centre for stage two to write. Like the window they
    // rebuild within a row and are not in the save-state.
    reg [23:0] g_x, g_l, g_r;
    reg [2:0]  g_cv;
    reg [9:0]  g_wi;
    reg        g_have;

    // The per-channel median of three bytes.
    function [7:0] med8;
        input [7:0] a, b, c;
        med8 = (a > b) ? ((b > c) ? b : (a > c) ? c : a)
                       : ((a > c) ? a : (b > c) ? c : b);
    endfunction

    // Stage one of one channel: de-dither (a 1-2-1 mean) then, on an edge
    // pixel (0 < coverage < 7), the anti-alias blend of the de-dithered
    // centre toward the neighbours' mean by the coverage. The divot is
    // stage two.
    function [7:0] filt_s1_ch;
        input [7:0] l, m, r;
        input [2:0] cvg;
        input de, aa;
        reg  [7:0]  x, bg;
        reg  [9:0]  ds;
        reg  [8:0]  bs;
        reg  [11:0] ap;
        begin
            x = m;
            if (de) begin
                ds = {2'd0, l} + {1'b0, m, 1'b0} + {2'd0, r} + 10'd2;
                x  = ds[9:2];
            end
            if (aa && cvg != 3'd7 && cvg != 3'd0) begin
                bs = {1'b0, l} + {1'b0, r} + 9'd1;
                bg = bs[8:1];
                ap = x * ({1'b0, cvg} + 4'd1) + bg * (4'd7 - {1'b0, cvg});
                x  = ap[10:3];
            end
            filt_s1_ch = x;
        end
    endfunction

    // Stage two of one channel: the divot replaces an edge pixel (coverage
    // < 7) with the median of the stage-one centre `x` and its two raw
    // neighbours `l` and `r`. A full pixel keeps the stage-one value.
    function [7:0] filt_s2_ch;
        input [7:0] l, x, r;
        input [2:0] cvg;
        input dv;
        filt_s2_ch = (dv && cvg != 3'd7) ? med8(l, x, r) : x;
    endfunction

    // The right neighbour of the window's centre: the arriving pixel while
    // words stream, the centre itself at the first flush (a row's last
    // pixel takes itself for the missing neighbour).
    wire [23:0] f_r = (fs == F_FLUSH) ? f_c : pcol;

    // A filter tick: a pixel completed in F_DATA, or either flush. On each
    // tick stage two writes the centre stage one last produced, and stage
    // one takes a new centre when `s1_fire` — every completed pixel once
    // the window holds its predecessor, and the row's last pixel at the
    // first flush.
    wire tick    = lwe | (fs == F_FLUSH) | (fs == F_FLUSH2);
    wire s1_fire = (lwe & f_have) | (fs == F_FLUSH);

    // Stage one's output, registered into `g_x`; stage two's output, the
    // line-buffer write, from stage one's registers.
    wire [23:0] filt_s1 = {
        filt_s1_ch(f_l[23:16], f_c[23:16], f_r[23:16], f_cv, f_de, f_aa),
        filt_s1_ch(f_l[15:8],  f_c[15:8],  f_r[15:8],  f_cv, f_de, f_aa),
        filt_s1_ch(f_l[7:0],   f_c[7:0],   f_r[7:0],   f_cv, f_de, f_aa)};
    wire [23:0] filt_out = {
        filt_s2_ch(g_l[23:16], g_x[23:16], g_r[23:16], g_cv, f_dv),
        filt_s2_ch(g_l[15:8],  g_x[15:8],  g_r[15:8],  g_cv, f_dv),
        filt_s2_ch(g_l[7:0],   g_x[7:0],   g_r[7:0],   g_cv, f_dv)};

    // The line buffer's one write port is shared with the save port: a
    // single muxed write, the save side behind the literal-parameter gate
    // so it folds away at SS_ENABLE zero and the memory keeps its one
    // clocked write and one clocked read, inferring as block RAM. The core's
    // own write is held off while a restore streams. With FILTER the core
    // write is stage two's filtered pixel, two pixels behind, on every tick
    // the pipeline holds a centre (`g_have`), which includes the two flush
    // ticks that drain the row's last two pixels; without it, each pixel as
    // it arrives.
    wire        core_we = filt ? (g_have & tick) : lwe;
    wire [10:0] core_aw = filt ? {~disp_sel, g_wi} : {~disp_sel, wi};
    wire [23:0] core_wd = filt ? filt_out : (type32 ? px32 : px16);
    wire        lb_ss_wr = (SS_ENABLE != 0) & ss_lbuf_we;
    wire        lb_we_mx = lb_ss_wr | (core_we & ~ss_load);
    wire [10:0] lb_aw_mx = lb_ss_wr ? ss_lbuf_addr : core_aw;
    wire [23:0] lb_wd_mx = lb_ss_wr ? ss_lbuf_wd : core_wd;
    always @(posedge clk) begin
        if (lb_we_mx)
            lbuf[lb_aw_mx] <= lb_wd_mx;
        lq <= lbuf[{disp_sel, xacc[19:10]}];
        // `lq` rides the vector; it is restored here, where it is written.
        if (ss_load) lq <= ss_i[SS_LQ +: SS_LQ_W];
    end
    // The save read is combinational and behind the same gate: with
    // SS_ENABLE zero the `lbuf[...]` read vanishes, so the buffer keeps
    // only its clocked read. An ungated async read would force it to
    // flip-flops even unused.
    assign ss_lbuf_rd = (SS_ENABLE != 0) ? lbuf[ss_lbuf_addr] : 24'd0;

    assign vid_valid = show;
    assign vid_r     = lq[23:16];
    assign vid_g     = lq[15:8];
    assign vid_b     = lq[7:0];

    // Every flip-flop but `lq`, in the order the restore branch loads
    // them. This assign and that branch are the only two places the order
    // appears; keep them identical. `lq` is the low 24 bits, driven and
    // restored in the line-buffer process above.
    assign ss_o = {
        ctrl, origin, width, v_intr, burst, v_total, h_total, leap,
        leap_a, leap_b, h_start, h_end, v_start, v_end, vb_start, vb_end,
        x_off, x_scale, y_off, y_scale, test_addr, irq_f, ack, rdata,
        h, v, vs_l, ve_l, line_on, frame_q,
        fs, disp_sel, primed, yacc, yrow, off, wa, left, wi, half, hold,
        late_q, npix_m1_q, prod_q, xacc, show,
        lq};

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ctrl <= 17'd0; origin <= 24'd0; width <= 12'd0;
            v_intr <= 10'h3FF; burst <= 30'd1; v_total <= 10'd0;
            h_total <= 12'h7FF; leap <= 5'd0; leap_a <= 12'd0; leap_b <= 12'd0;
            h_start <= 10'd0; h_end <= 10'd0; v_start <= 10'd0; v_end <= 10'd0;
            vb_start <= 10'd0; vb_end <= 10'd0;
            x_off <= 12'd0; x_scale <= 12'd0; y_off <= 12'd0; y_scale <= 12'd0;
            test_addr <= 7'd0; irq_f <= 1'b0;
            ack <= 1'b0; rdata <= 32'd0;
            h <= 12'd0; v <= 10'd0; vs_l <= 10'd0; ve_l <= 10'd0;
            line_on <= 1'b0; frame_q <= 1'b0;
            fs <= F_IDLE; disp_sel <= 1'b0; primed <= 1'b0;
            yacc <= 22'd0; yrow <= 12'd0; off <= 24'd0; wa <= 22'd0;
            left <= 12'd0; wi <= 10'd0; half <= 1'b0; hold <= 16'd0;
            late_q <= 1'b0; xacc <= 20'd0; show <= 1'b0;
            npix_m1_q <= 10'd0; prod_q <= 23'd0;
            f_l <= 24'd0; f_c <= 24'd0; f_cv <= 3'd0; f_have <= 1'b0;
            fwi <= 10'd0;
            g_x <= 24'd0; g_l <= 24'd0; g_r <= 24'd0; g_cv <= 3'd0;
            g_wi <= 10'd0; g_have <= 1'b0;
        end else if (ss_load) begin
            // ---- a save-state restore ----
            // Load every flip-flop but `lq` from `ss_i`, in the order
            // `ss_o` above concatenates them. While `ss_we` is held the
            // block takes this branch every clock, so it stands frozen at
            // `ss_i` and its line-buffer write stays off while the save
            // port streams the buffer back under it.
            {ctrl, origin, width, v_intr, burst, v_total, h_total, leap,
             leap_a, leap_b, h_start, h_end, v_start, v_end, vb_start, vb_end,
             x_off, x_scale, y_off, y_scale, test_addr, irq_f, ack, rdata,
             h, v, vs_l, ve_l, line_on, frame_q,
             fs, disp_sel, primed, yacc, yrow, off, wa, left, wi, half, hold,
             late_q, npix_m1_q, prod_q, xacc, show} <= ss_i[SS_MAIN +: SS_MAIN_W];
        end else begin
            npix_m1_q <= npix_m1;
            prod_q    <= prod;
            ack     <= go;
            frame_q <= 1'b0;
            late_q  <= 1'b0;
            show    <= pix_on;

            // ----------------------------------------------------------
            // The raster
            // ----------------------------------------------------------
            if (!on) begin
                h <= 12'd0;
                v <= 10'd0;
                line_on <= 1'b0;
                primed  <= 1'b0;
            end else if (vclk_en) begin
                h <= (h == h_total) ? 12'd0 : h + 12'd1;
            end
            if (pix_on)
                xacc <= xacc + {8'd0, x_scale};
            if (line_end) begin
                v       <= v_new;
                vs_l    <= vs_new;
                ve_l    <= ve_new;
                frame_q <= wrap;
                line_on <= (v_new >= vs_new) && (v_new < ve_new);
                xacc    <= {8'd0, x_off};
                if (match)
                    irq_f <= 1'b1;
                // The buffers change places, and the next row is asked
                // for.
                disp_sel <= new_sel;
                primed   <= after_on;
                if (primed && fs != F_IDLE)
                    late_q <= 1'b1;
                if (after_on) begin
                    if (after_first) begin
                        yacc <= {12'd0, y_off[9:0]};
                        yrow <= 12'd0;
                        off  <= 24'd0;
                    end else begin
                        yacc <= yacc + {10'd0, y_scale};
                    end
                    fs <= F_ROW;
                end else begin
                    fs <= F_IDLE;
                end
            end else begin
                // ------------------------------------------------------
                // Fetching
                // ------------------------------------------------------
                case (fs)
                    F_ROW: begin
                        if (yrow < yacc[21:10]) begin
                            yrow <= yrow + 12'd1;
                            off  <= off + row_step;
                        end else begin
                            fs <= F_SIZE;
                        end
                    end
                    F_SIZE: begin
                        wa   <= row_at[22:1];
                        left <= type32 ? {n_src, 1'b0} : {1'b0, n_src};
                        wi   <= 10'd0;
                        half <= 1'b0;
                        fs   <= F_CMD;
                        if (FILTER != 0) begin
                            f_have <= 1'b0;
                            fwi    <= 10'd0;
                            g_have <= 1'b0;
                        end
                    end
                    F_CMD: begin
                        if (cmd_ready)
                            fs <= F_DATA;
                    end
                    F_DATA: begin
                        if (rd_valid) begin
                            wa   <= wa + 22'd1;
                            left <= left - 12'd1;
                            if (type32 && !half) begin
                                hold <= rd_data[15:0];
                                half <= 1'b1;
                            end else begin
                                half <= 1'b0;
                                wi   <= wi + 10'd1;
                                // The three-tap window: buffer the first
                                // pixel of a row (left neighbour is
                                // itself), then step it on a pixel at a
                                // time. Stages one and two below consume it.
                                if (FILTER != 0) begin
                                    if (!f_have) begin
                                        f_have <= 1'b1;
                                        f_l    <= pcol;
                                        f_c    <= pcol;
                                        f_cv   <= pcvg;
                                    end else begin
                                        f_l  <= f_c;
                                        f_c  <= pcol;
                                        f_cv <= pcvg;
                                        fwi  <= fwi + 10'd1;
                                    end
                                end
                            end
                            if (rd_last)
                                fs <= (left == 12'd1)
                                    ? ((FILTER != 0) ? F_FLUSH : F_IDLE)
                                    : F_CMD;
                        end
                    end
                    F_FLUSH:
                        // FILTER: push the row's last pixel into stage one
                        // (its right neighbour itself), then drain.
                        fs <= F_FLUSH2;
                    F_FLUSH2:
                        // FILTER: stage two writes that last pixel, the
                        // pipe is empty, on to idle.
                        fs <= F_IDLE;
                    default: ;
                endcase

                // ------------------------------------------------------
                // The filter pipeline (FILTER != 0). On every tick stage
                // two writes the centre stage one produced a tick before
                // (the write itself is `core_we` above), and stage one
                // takes a new centre from the window. Reads are of the
                // pre-edge window, so stage one sees it as the previous
                // tick left it; the shift above and this run on the same
                // tick without racing.
                if (FILTER != 0 && tick) begin
                    g_have <= s1_fire;
                    if (s1_fire) begin
                        g_x  <= filt_s1;
                        g_l  <= f_l;
                        g_r  <= f_r;
                        g_cv <= f_cv;
                        g_wi <= fwi;
                    end
                end
            end

            // ----------------------------------------------------------
            // Register access
            // ----------------------------------------------------------
            if (go && !reg_we) begin
                case (num)
                    4'd0:  rdata <= {15'd0, ctrl};
                    4'd1:  rdata <= {8'd0, origin};
                    4'd2:  rdata <= {20'd0, width};
                    4'd3:  rdata <= {22'd0, v_intr};
                    4'd4:  rdata <= {22'd0, v};
                    4'd5:  rdata <= {2'd0, burst};
                    4'd6:  rdata <= {22'd0, v_total};
                    4'd7:  rdata <= {11'd0, leap, 4'd0, h_total};
                    4'd8:  rdata <= {4'd0, leap_a, 4'd0, leap_b};
                    4'd9:  rdata <= {6'd0, h_start, 6'd0, h_end};
                    4'd10: rdata <= {6'd0, v_start, 6'd0, v_end};
                    4'd11: rdata <= {6'd0, vb_start, 6'd0, vb_end};
                    4'd12: rdata <= {4'd0, x_off, 4'd0, x_scale};
                    4'd13: rdata <= {4'd0, y_off, 4'd0, y_scale};
                    4'd14: rdata <= {25'd0, test_addr};
                    default: rdata <= 32'd0;
                endcase
            end
            if (go && reg_we) begin
                case (num)
                    4'd0:  ctrl      <= reg_wdata[16:0];
                    4'd1:  origin    <= reg_wdata[23:0];
                    4'd2:  width     <= reg_wdata[11:0];
                    4'd3:  v_intr    <= reg_wdata[9:0];
                    4'd4:  irq_f     <= 1'b0;
                    4'd5:  burst     <= reg_wdata[29:0];
                    4'd6:  v_total   <= reg_wdata[9:0];
                    4'd7:  begin
                        leap    <= reg_wdata[20:16];
                        h_total <= reg_wdata[11:0];
                    end
                    4'd8:  begin
                        leap_a <= reg_wdata[27:16];
                        leap_b <= reg_wdata[11:0];
                    end
                    4'd9:  begin
                        h_start <= reg_wdata[25:16];
                        h_end   <= reg_wdata[9:0];
                    end
                    4'd10: begin
                        v_start <= reg_wdata[25:16];
                        v_end   <= reg_wdata[9:0];
                    end
                    4'd11: begin
                        vb_start <= reg_wdata[25:16];
                        vb_end   <= reg_wdata[9:0];
                    end
                    4'd12: begin
                        x_off   <= reg_wdata[27:16];
                        x_scale <= reg_wdata[11:0];
                    end
                    4'd13: begin
                        y_off   <= reg_wdata[27:16];
                        y_scale <= reg_wdata[11:0];
                    end
                    4'd14: test_addr <= reg_wdata[6:0];
                    default: ;
                endcase
            end
        end
    end
endmodule
