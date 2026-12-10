// h264_residual — coefficient levels in, residual samples out: the
// scaling and inverse transforms of ITU-T H.264 §8.5 for one macroblock
// at a time.
//
// What it does
//   Stage A of `h264_recon` (`h264_tokin`) writes a macroblock's
//   transform coefficient levels into one half of the coefficient
//   memory here, each at its **raster** position inside its 4x4 block
//   (the inverse zig-zag of §8.5.6 is done by the writer), and a 16-bit
//   mask per block saying which positions it wrote. This module then,
//   on `go`, turns that half into a macroblock of residuals in one half
//   of the residual buffer, which stage B2 (`h264_intra`) reads a row of
//   four residuals at a time.
//
//   The coefficient memory is never cleared. A position whose mask bit
//   is clear reads as zero, and a block nobody wrote this macroblock has
//   no bit in `cnz`, so it is skipped altogether: its flag beside the
//   residual buffer (`rr_zero`) says "all zero" and B2 adds nothing. Most blocks of most
//   inter macroblocks are like that, and skipping them is most of why
//   the average cost per macroblock is far below the worst case.
//
// Block numbering (the coefficient memory's `blk`)
//   0..15  luma 4x4 blocks, luma4x4BlkIdx (§6.4.3's zig-zag of 8x8s)
//   16..19 Cb 4x4 blocks, chroma4x4BlkIdx; 20..23 Cr likewise
//   24     Intra16x16DCLevel, raster positions of the 4x4 array c of 8.5.2
//   25     Cb ChromaDCLevel, positions 0..3 = c00 c01 c10 c11 (8-304)
//   26     Cr ChromaDCLevel, likewise
//   For an I_PCM macroblock the same memory holds the samples: luma
//   sample (x, y) in block luma4x4BlkIdx of (x/4, y/4) at (y%4)*4 + x%4,
//   chroma likewise in blocks 16..23. They are copied through untouched
//   (8.3.5) and B2 adds them to a prediction of zero.
//
// What each macroblock kind gets (`kind`)
//   0  Intra_4x4, 2 inter: every block by 8.5.12 with its own c00.
//   1  Intra_16x16: the luma DC block by 8.5.10 first (the Hadamard on
//      `h264_itrans4`, then 8-321 / 8-322), and each luma block's c00
//      replaced by its dcY (8-300, 8-335: d00 = c00, unscaled again).
//   3  I_PCM: the copy above.
//   Chroma, in every kind but I_PCM: the 2x2 transform and scaling of
//   8.5.11 (8-324, 8-326) on each component's DC, and each chroma
//   block's c00 replaced by its dcC (8-306).
//
// Scaling, 8.5.12.1
//   d = (c * LevelScale4x4(qP % 6, i, j)) << (qP / 6 - 4)     qP >= 24
//   d = (c * LevelScale4x4 + 2^(3 - qP/6)) >> (4 - qP / 6)    qP <  24
//   with LevelScale4x4 = weightScale4x4(i, j) * normAdjust4x4 (8-313).
//   The weights are a table of 256 bytes that stage A writes from the
//   picture's `SCL` tokens, already through the inverse zig-zag: the
//   six 4x4 lists at {0, list, 4i + j} and the two 8x8 ones at
//   {1, list - 6, 8i + j}. A block reads ScalingList4x4[iYCbCr + 3 *
//   mbIsInterFlag] or ScalingList8x8[mbIsInterFlag] (8.5.9). **Until
//   the first write after `scl_clr` every weight is 16**, Flat_4x4_16
//   and Flat_8x8_16, which is every picture whose parameter sets send no
//   matrix; a picture that sends one sends all 224 weights.
//   A level takes five stages to the transform: **read** — the level,
//   and beside it (the same address, the same cycle) its weight out of
//   the table, a block RAM, and the position's normAdjust; **table** —
//   the weight registered again, or 16; **weight** — LevelScale, their
//   product in lookup tables; **multiply** — one multiplier block with
//   a register on each operand and on the product; **shift**. Until 3
//   December 2026 the last four were one stage and a half: LevelScale
//   was formed in the read cycle, behind a table read without a clock,
//   and the multiplier and the shift shared the next. qP / 6 and qP % 6
//   are registers, where they were functions of the QPs as the
//   descriptor gave them. The three LevelScale(m, 0, 0) of the DC paths
//   (8-321, 8-322, 8-326) are registers too, from the six weights at
//   position (0, 0) of the 4x4 lists, which are kept as they are
//   written.
//   **Every product of this stage is made on the one multiplier block
//   and shifted by the one shifter**, a 16-bit operand by 15 bits: a
//   DC value to be scaled enters the pipeline at the weight stage, in
//   cycles in which no level does — an Intra_16x16 DC value as the
//   Hadamard sends it, one a cycle, and a chroma DC value from the 2x2
//   transform, one a cycle — and its result is written into the DC
//   memory (`dcm`) where a level's would go to the transform. (Until 10
//   December 2026 the DC paths had five multiplier blocks and five
//   shifters of their own, four of them for a Hadamard row at a time;
//   an Intra_16x16 macroblock takes twelve cycles more for it, 453 for
//   the worst of this file's test where it was 441. The 2x2 transform
//   was all eight values at once, chosen among.)
//
// The 8x8 transform (`t8`, transform_size_8x8_flag)
//   Stage A writes an 8x8 luma block's levels at their raster position
//   8i + j across the four blocks its quadrant has in this memory —
//   block 4 b8 + (8i + j) / 16, position (8i + j) % 16 — so the walk
//   below reads the block in raster order by doing what it always
//   does, sixty-four positions on end. They are scaled by 8.5.13.1,
//     d = (c * LevelScale8x8(qP % 6, i, j)) << (qP / 6 - 6)      qP >= 36
//     d = (c * LevelScale8x8 + 2^(5 - qP/6)) >> (6 - qP / 6)     qP <  36
//   on the multiplier the 4x4 blocks use, and go to `h264_itrans8`,
//   whose sixteen words land in the residual buffer as the four 4x4
//   blocks of the quadrant. Whether an 8x8 block has any level at all
//   is `any8`, kept from stage A's mask writes.
//
// Timing
//   One coefficient a cycle: a coded 4x4 block costs sixteen cycles, an
//   uncoded one one; a coded 8x8 block sixty-five, an uncoded one two,
//   and a macroblock with a coded 8x8 block waits once, up to 26
//   cycles, for the last of them to leave the transform before chroma.
//   An I_PCM macroblock costs 384. The stages between a level and the
//   transform add their depth once a macroblock, not once a block: 441
//   cycles for the worst macroblock of this file's test where it was
//   435, and 449 for 443 with the 8x8 transform; 453 since the DC
//   values share the multiplier (450 with the 8x8 transform).
module h264_residual #(
    // The 8x8 transform and scaling matrices, each 1 by default
    // (h264_recon's header): at 0, no `h264_itrans8`, and no weight
    // table, every weight being 16.
    parameter integer EN_8X8     = 1,
    parameter integer EN_SCALING = 1
) (
    input  wire        clk,
    input  wire        rst_n,

    // Coefficient writes from stage A: {half, blk[4:0], pos[3:0]}.
    input  wire        cw_en,
    input  wire [9:0]  cw_addr,
    input  wire [15:0] cw_data,
    // A block's mask: {half, blk[4:0]}. Writing one marks the block coded.
    input  wire        mw_en,
    input  wire [5:0]  mw_addr,
    input  wire [15:0] mw_mask,
    // Forget every block of a half, before stage A fills it again.
    input  wire        clr_en,
    input  wire        clr_half,
    // Scaling matrices, from stage A, between pictures: `scl_clr` makes
    // every weight 16 again, and a write sets weightScale at one position.
    input  wire        scl_clr,
    input  wire        scl_we,
    input  wire [7:0]  scl_wa,
    input  wire [7:0]  scl_wd,

    // One macroblock: the half it is in and its parameters, held from
    // `go` until `done`.
    input  wire        go,
    input  wire        half,
    input  wire [2:0]  kind,
    input  wire        t8,                // transform_size_8x8_flag
    input  wire [5:0]  qp_y,
    input  wire [5:0]  qp_cb,
    input  wire [5:0]  qp_cr,
    output wire        busy,
    output reg         done,

    // The residual buffer, for stage B2: {half, blk[4:0], row[1:0]},
    // four ten-bit residuals of one block row, column 0 lowest. One
    // cycle from address to data.
    input  wire [7:0]  rr_addr,
    output reg  [39:0] rr_data,
    // Beside it, the same cycle: the block at rr_addr's residual is all
    // zero and was not written. (Until 10 December 2026 these were 48
    // flip-flops, a 24-bit vector a half, which B2 chose a bit of.)
    output reg         rr_zero
);
    localparam [2:0] K_I4  = 3'd0;
    localparam [2:0] K_I16 = 3'd1;
    localparam [2:0] K_INT = 3'd2;
    localparam [2:0] K_PCM = 3'd3;

    // -----------------------------------------------------------------
    // Memories
    // -----------------------------------------------------------------
    reg [15:0] cmem [0:1023];
    reg [15:0] mmem [0:63];
    reg [39:0] rbuf [0:255];

    always @(posedge clk) begin
        if (cw_en) cmem[cw_addr] <= cw_data;
        if (mw_en) mmem[mw_addr] <= mw_mask;
    end

    // weightScale, and whether any has been written since `scl_clr`.
    // `w00` is the six 4x4 lists' weight at (0, 0), list 0 lowest.
    reg [7:0]  wtab [0:255];
    reg        scl_on;
    reg [47:0] w00;
    reg [7:0]  wq;                 // the weight read a cycle ago
    wire [7:0] rd_wa;
    wire       scl_wr = (EN_SCALING != 0) && scl_we;
    // Without scaling matrices every weight is 16, and nothing of the
    // table is built: `scl_on` and `w00` are constants then, where as
    // registers that are never written the flow kept them, the table's
    // block RAM and the adders of three LevelScales.
    wire        scl_on_w = (EN_SCALING != 0) && scl_on;
    wire [47:0] w00_w    = (EN_SCALING != 0) ? w00 : {6{8'd16}};
    always @(posedge clk) begin
        if (scl_wr) wtab[scl_wa] <= scl_wd;
        wq <= wtab[rd_wa];
    end
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            scl_on <= 1'b0;
            w00    <= {6{8'd16}};
        end else if (scl_clr) begin
            scl_on <= 1'b0;
            w00    <= {6{8'd16}};
        end else if (scl_wr) begin
            scl_on <= 1'b1;
            if (!scl_wa[7] && scl_wa[3:0] == 4'd0) w00[8 * scl_wa[6:4] +: 8] <= scl_wd;
        end
    end

    // Per half and block: its mask, as last written, has a bit set. This
    // is what the walk asks of a block (`blk_coded`); it used to read
    // the mask back out of its memory and compare all sixteen bits, in
    // front of everything the walk decides. It is also all a level's
    // read asks (`r_bit`): a block whose mask was written with no bit
    // set reads as zero at every position either way. (Until 10
    // December 2026 a second vector a half, `coded`, said whether the
    // mask had been written at all, and that was asked instead.)
    reg [26:0] cnz0, cnz1;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            cnz0 <= 27'd0;
            cnz1 <= 27'd0;
        end else begin
            if (clr_en && !clr_half) cnz0 <= 27'd0;
            else if (mw_en && !mw_addr[5]) cnz0[mw_addr[4:0]] <= (mw_mask != 16'd0);
            if (clr_en && clr_half) cnz1 <= 27'd0;
            else if (mw_en && mw_addr[5]) cnz1[mw_addr[4:0]] <= (mw_mask != 16'd0);
        end
    end

    wire [26:0] cnz = half ? cnz1 : cnz0;

    // Per half and luma quadrant: some block of it was given a level.
    // For an 8x8-transformed macroblock that is "the 8x8 block is not
    // all zero"; for any other it is not read.
    reg [3:0] any8_0, any8_1;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            any8_0 <= 4'd0;
            any8_1 <= 4'd0;
        end else begin
            if (clr_en && !clr_half) any8_0 <= 4'd0;
            else if (mw_en && !mw_addr[5] && !mw_addr[4] && mw_mask != 16'd0)
                any8_0[mw_addr[3:2]] <= 1'b1;
            if (clr_en && clr_half) any8_1 <= 4'd0;
            else if (mw_en && mw_addr[5] && !mw_addr[4] && mw_mask != 16'd0)
                any8_1[mw_addr[3:2]] <= 1'b1;
        end
    end

    wire [3:0] any8 = half ? any8_1 : any8_0;

    // -----------------------------------------------------------------
    // Quantiser arithmetic
    // -----------------------------------------------------------------
    // qP / 6 and qP % 6 for qP in 0..51.
    function [6:0] divmod6;
        input [5:0] q;
        reg [3:0] d;
        reg [5:0] m;
        begin
            if      (q >= 6'd48) d = 4'd8;
            else if (q >= 6'd42) d = 4'd7;
            else if (q >= 6'd36) d = 4'd6;
            else if (q >= 6'd30) d = 4'd5;
            else if (q >= 6'd24) d = 4'd4;
            else if (q >= 6'd18) d = 4'd3;
            else if (q >= 6'd12) d = 4'd2;
            else if (q >= 6'd6)  d = 4'd1;
            else                 d = 4'd0;
            m = q - 6'd6 * {2'd0, d};
            divmod6 = {d, m[2:0]};
        end
    endfunction

    // normAdjust4x4 (8-314, 8-315): row m = qP % 6; column 0 for
    // (i % 2, j % 2) = (0, 0), 1 for (1, 1), 2 otherwise.
    function [4:0] norm_adjust;
        input [2:0] m;
        input [1:0] cls;
        begin
            case ({m, cls})
                {3'd0, 2'd0}: norm_adjust = 5'd10;
                {3'd0, 2'd1}: norm_adjust = 5'd16;
                {3'd0, 2'd2}: norm_adjust = 5'd13;
                {3'd1, 2'd0}: norm_adjust = 5'd11;
                {3'd1, 2'd1}: norm_adjust = 5'd18;
                {3'd1, 2'd2}: norm_adjust = 5'd14;
                {3'd2, 2'd0}: norm_adjust = 5'd13;
                {3'd2, 2'd1}: norm_adjust = 5'd20;
                {3'd2, 2'd2}: norm_adjust = 5'd16;
                {3'd3, 2'd0}: norm_adjust = 5'd14;
                {3'd3, 2'd1}: norm_adjust = 5'd23;
                {3'd3, 2'd2}: norm_adjust = 5'd18;
                {3'd4, 2'd0}: norm_adjust = 5'd16;
                {3'd4, 2'd1}: norm_adjust = 5'd25;
                {3'd4, 2'd2}: norm_adjust = 5'd20;
                {3'd5, 2'd0}: norm_adjust = 5'd18;
                {3'd5, 2'd1}: norm_adjust = 5'd29;
                {3'd5, 2'd2}: norm_adjust = 5'd23;
                default:      norm_adjust = 5'd0;
            endcase
        end
    endfunction

    function [1:0] pos_class;
        input [3:0] pos;               // i = pos[3:2], j = pos[1:0]
        begin
            if (!pos[2] && !pos[0])     pos_class = 2'd0;
            else if (pos[2] && pos[0])  pos_class = 2'd1;
            else                        pos_class = 2'd2;
        end
    endfunction

    // weightScale * normAdjust: six shifted copies of the weight added,
    // which the flow maps four lookup tables deep where it made a `*`
    // of this size fifteen.
    function [13:0] wmul;
        input [7:0] w;
        input [5:0] n;
        begin
            wmul = (n[0] ? {6'd0, w} : 14'd0) + (n[1] ? {5'd0, w, 1'b0} : 14'd0)
                 + (n[2] ? {4'd0, w, 2'b00} : 14'd0) + (n[3] ? {3'd0, w, 3'b000} : 14'd0)
                 + (n[4] ? {2'd0, w, 4'b0000} : 14'd0) + (n[5] ? {1'd0, w, 5'b00000} : 14'd0);
        end
    endfunction

    // normAdjust8x8 (8.5.9's v for 8x8): row m = qP % 6, column by the
    // position's class below.
    function [5:0] norm_adjust8;
        input [2:0] m;
        input [2:0] cls;
        begin
            case ({m, cls})
                {3'd0, 3'd0}: norm_adjust8 = 6'd20;
                {3'd0, 3'd1}: norm_adjust8 = 6'd18;
                {3'd0, 3'd2}: norm_adjust8 = 6'd32;
                {3'd0, 3'd3}: norm_adjust8 = 6'd19;
                {3'd0, 3'd4}: norm_adjust8 = 6'd25;
                {3'd0, 3'd5}: norm_adjust8 = 6'd24;
                {3'd1, 3'd0}: norm_adjust8 = 6'd22;
                {3'd1, 3'd1}: norm_adjust8 = 6'd19;
                {3'd1, 3'd2}: norm_adjust8 = 6'd35;
                {3'd1, 3'd3}: norm_adjust8 = 6'd21;
                {3'd1, 3'd4}: norm_adjust8 = 6'd28;
                {3'd1, 3'd5}: norm_adjust8 = 6'd26;
                {3'd2, 3'd0}: norm_adjust8 = 6'd26;
                {3'd2, 3'd1}: norm_adjust8 = 6'd23;
                {3'd2, 3'd2}: norm_adjust8 = 6'd42;
                {3'd2, 3'd3}: norm_adjust8 = 6'd24;
                {3'd2, 3'd4}: norm_adjust8 = 6'd33;
                {3'd2, 3'd5}: norm_adjust8 = 6'd31;
                {3'd3, 3'd0}: norm_adjust8 = 6'd28;
                {3'd3, 3'd1}: norm_adjust8 = 6'd25;
                {3'd3, 3'd2}: norm_adjust8 = 6'd45;
                {3'd3, 3'd3}: norm_adjust8 = 6'd26;
                {3'd3, 3'd4}: norm_adjust8 = 6'd35;
                {3'd3, 3'd5}: norm_adjust8 = 6'd33;
                {3'd4, 3'd0}: norm_adjust8 = 6'd32;
                {3'd4, 3'd1}: norm_adjust8 = 6'd28;
                {3'd4, 3'd2}: norm_adjust8 = 6'd51;
                {3'd4, 3'd3}: norm_adjust8 = 6'd30;
                {3'd4, 3'd4}: norm_adjust8 = 6'd40;
                {3'd4, 3'd5}: norm_adjust8 = 6'd38;
                {3'd5, 3'd0}: norm_adjust8 = 6'd36;
                {3'd5, 3'd1}: norm_adjust8 = 6'd32;
                {3'd5, 3'd2}: norm_adjust8 = 6'd58;
                {3'd5, 3'd3}: norm_adjust8 = 6'd34;
                {3'd5, 3'd4}: norm_adjust8 = 6'd46;
                {3'd5, 3'd5}: norm_adjust8 = 6'd43;
                default:      norm_adjust8 = 6'd0;
            endcase
        end
    endfunction

    // The column of v a position of an 8x8 block takes: 0 for
    // (i % 4, j % 4) = (0, 0), 1 for both odd, 2 for (2, 2), 3 for one
    // a multiple of four and the other odd, 4 for (0, 2) and (2, 0), 5
    // otherwise.
    function [2:0] pos_class8;
        input [5:0] pos;               // i = pos[5:3], j = pos[2:0]
        reg [1:0] i4, j4;
        begin
            i4 = pos[4:3];
            j4 = pos[1:0];
            if (i4 == 2'd0 && j4 == 2'd0)                      pos_class8 = 3'd0;
            else if (i4[0] && j4[0])                           pos_class8 = 3'd1;
            else if (i4 == 2'd2 && j4 == 2'd2)                 pos_class8 = 3'd2;
            else if ((i4 == 2'd0 && j4[0]) || (i4[0] && j4 == 2'd0))
                                                               pos_class8 = 3'd3;
            else if ((i4 == 2'd0 && j4 == 2'd2) || (i4 == 2'd2 && j4 == 2'd0))
                                                               pos_class8 = 3'd4;
            else                                               pos_class8 = 3'd5;
        end
    endfunction

    // Every scaling of this stage is one product and one shift, on one
    // multiplier block and one shifter:
    //   8-336 / 8-337, a 4x4 block's level: c * LevelScale4x4, then
    //     << (qP / 6 - 4), or rounded >> (4 - qP / 6);
    //   8.5.13.1, an 8x8 block's: the same, from 6 (with `is8`);
    //   8-321 / 8-322, an Intra_16x16 DC value: f * LevelScale4x4(qP %
    //     6, 0, 0), from 6;
    //   8-326, a chroma DC value: (f * LevelScale4x4(qP % 6, 0, 0)) <<
    //     (qP / 6) >> 5, which is << (qP / 6 - 5) or >> (5 - qP / 6)
    //     with no rounding.
    // The amounts (`sl` left, `sr` right) are worked out a stage before
    // the shift. Only the low sixteen bits of the result are kept, and a
    // right shift is at most 6, so only the low 22 bits of the product
    // can reach them: the product is kept to those.
    // (Until 10 December 2026 the Intra_16x16 DC values had four
    // multipliers and four shifters of their own, a Hadamard row at a
    // time, and the chroma DC values one of each.)
    function signed [15:0] scale_sh;
        input signed [21:0] prod;
        input        [2:0]  sl;
        input        [2:0]  sr;
        input               rnd;
        reg signed [21:0] r;
        begin
            if (sr == 3'd0)
                r = prod <<< sl;
            else
                r = (prod + (rnd ? (22'sd1 <<< (sr - 3'd1)) : 22'sd0)) >>> sr;
            scale_sh = r[15:0];
        end
    endfunction

    // Registers: the macroblock's parameters hold from `go`, which is at
    // least a cycle before anything here is read. They were functions
    // of the QPs as the descriptor ring gave them, in front of
    // everything that scales.
    reg  [6:0] dm_y, dm_cb, dm_cr;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            dm_y  <= 7'd0;
            dm_cb <= 7'd0;
            dm_cr <= 7'd0;
        end else begin
            dm_y  <= divmod6(qp_y);
            dm_cb <= divmod6(qp_cb);
            dm_cr <= divmod6(qp_cr);
        end
    end

    // LevelScale4x4(qP % 6, 0, 0) of the three DC paths: the Intra_16x16
    // DC's is list 0's, a chroma DC's its component's intra or inter
    // list's. The macroblock's parameters hold from `go`, and the first
    // of these is used sixteen cycles later (eight for chroma).
    wire        mb_inter = (kind == K_INT);
    reg  [12:0] ls_dcy, ls_dccb, ls_dccr;
    wire [13:0] ls_dcy_n  = wmul(w00_w[7:0], {1'b0, norm_adjust(dm_y[2:0], 2'd0)});
    wire [13:0] ls_dccb_n = wmul(mb_inter ? w00_w[39:32] : w00_w[15:8],
                                 {1'b0, norm_adjust(dm_cb[2:0], 2'd0)});
    wire [13:0] ls_dccr_n = wmul(mb_inter ? w00_w[47:40] : w00_w[23:16],
                                 {1'b0, norm_adjust(dm_cr[2:0], 2'd0)});
    // Reset like the rest of this stage's state, which also keeps them
    // flip-flops of the fabric: without it the flow takes a register in
    // front of a multiplier into the DSP block as its `B` register, and
    // then times the block as if it had none, because its other operand
    // has none -- a path from the QP through the block that does not
    // exist (22.2 ns reported, measured on 2 December 2026).
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ls_dcy  <= 13'd0;
            ls_dccb <= 13'd0;
            ls_dccr <= 13'd0;
        end else begin
            ls_dcy  <= ls_dcy_n[12:0];
            ls_dccb <= ls_dccb_n[12:0];
            ls_dccr <= ls_dccr_n[12:0];
        end
    end

    // -----------------------------------------------------------------
    // The walk
    // -----------------------------------------------------------------
    localparam [3:0] S_IDLE  = 4'd0;
    localparam [3:0] S_LDC   = 4'd1;   // read the luma DC block
    localparam [3:0] S_LDCW  = 4'd2;   // wait for its Hadamard, scaling it
    localparam [3:0] S_CDC   = 4'd3;   // read the two chroma DC blocks
    localparam [3:0] S_CDCW  = 4'd4;   // scale them
    localparam [3:0] S_BLK   = 4'd5;   // the 24 blocks
    localparam [3:0] S_DRAIN = 4'd6;   // the transform empties
    localparam [3:0] S_PCM   = 4'd7;   // copy the samples
    localparam [3:0] S_W8    = 4'd8;   // after an 8x8 block: let its transform go

    reg [3:0]  state;
    reg [4:0]  blk;
    reg [3:0]  pos;
    reg [3:0]  drain;

    // The scaled DC values, one memory: dcY at 0..15 in raster order of
    // the 4x4 array (which Figure 8-6 makes the raster order of the
    // blocks themselves), dcC at 16..23, Cb's four first. One write a
    // cycle, from the shifter, and one read, at the shift stage of a
    // block's position 0. `dcnz` says which are not zero; a luma value
    // whose bit is clear reads as zero, which is how a macroblock with
    // no Intra16x16DCLevel has none. (Until 10 December 2026 these were
    // 384 flip-flops, sixteen written at a time, and 24 comparisons
    // every cycle for `dcnz`.)
    reg signed [15:0] dcm [0:31];
    reg        [23:0] dcnz;
    integer k;

    // Chroma DC levels as they are read.
    reg signed [15:0] cdc0, cdc1, cdc2, cdc3, cdc4, cdc5, cdc6, cdc7;
    wire              cdc_we;

    assign busy = (state != S_IDLE);

    // luma4x4BlkIdx to the raster index of its block (6.4.3): the block
    // at x = 4 * (bx), y = 4 * (by) is dcY[by][bx].
    function [3:0] blk_raster;
        input [3:0] b;
        begin
            blk_raster = {b[3], b[1], b[2], b[0]};
        end
    endfunction

    // This block's DC, when it has one taken from elsewhere.
    wire        blk_is_chroma = (blk >= 5'd16);
    wire        blk_has_dc    = blk_is_chroma || (kind == K_I16);
    wire        blk_dc_nz = blk_is_chroma ? dcnz[{2'b10, blk[2:0]}]
                                          : dcnz[blk_raster(blk[3:0])];
    wire        blk_coded = cnz[blk];
    // A luma block of an 8x8-transformed macroblock is a quarter of an
    // 8x8 block, and the whole of it is worked or none.
    wire        blk8      = t8 && !blk[4];
    wire        blk_work  = blk8 ? any8[blk[3:2]]
                                 : (blk_coded || (blk_has_dc && blk_dc_nz));

    // Read stage: address now, data and context next cycle.
    reg         r_v;
    reg  [4:0]  r_blk;
    reg  [3:0]  r_pos;
    reg         r_bit;                 // the mask bit of this position
    reg  [1:0]  r_what;                // 0 block, 1 luma DC, 2 chroma DC, 3 PCM
    reg  [15:0] cq;

    reg         rd_v;
    reg  [9:0]  rd_a;
    reg  [1:0]  rd_what;

    always @* begin
        rd_v    = 1'b0;
        rd_a    = {half, blk, pos};
        rd_what = 2'd0;
        case (state)
            S_LDC: begin
                rd_v    = 1'b1;
                rd_a    = {half, 5'd24, pos};
                rd_what = 2'd1;
            end
            S_CDC: begin
                rd_v    = 1'b1;
                rd_a    = {half, pos[2] ? 5'd26 : 5'd25, 2'b00, pos[1:0]};
                rd_what = 2'd2;
            end
            S_BLK: begin
                rd_v    = blk_work;
                rd_what = 2'd0;
            end
            S_PCM: begin
                rd_v    = 1'b1;
                rd_what = 2'd3;
            end
            default: ;
        endcase
    end

    wire [4:0]  rd_mblk  = (state == S_LDC) ? 5'd24 :
                           (state == S_CDC) ? (pos[2] ? 5'd26 : 5'd25) : blk;
    wire [15:0] rd_mask  = mmem[{half, rd_mblk}];
    wire [3:0]  rd_mpos  = (state == S_CDC) ? {2'b00, pos[1:0]} : pos;
    wire        rd_coded = cnz[rd_mblk];

    always @(posedge clk) begin
        cq <= cmem[rd_a];
    end

    // Beside the level, its LevelScale: the weight of the block's list at
    // the position being read, times normAdjust.
    wire        rd_is8  = t8 && !blk[4];
    wire [2:0]  rd_list = (mb_inter ? 3'd3 : 3'd0) +
                          ((blk >= 5'd20) ? 3'd2 : ((blk >= 5'd16) ? 3'd1 : 3'd0));
    assign      rd_wa   = rd_is8 ? {1'b1, mb_inter, blk[1:0], pos} : {1'b0, rd_list, pos};
    wire [6:0]  rd_dm   = (blk >= 5'd20) ? dm_cr : ((blk >= 5'd16) ? dm_cb : dm_y);
    wire [5:0]  rd_norm = rd_is8 ? norm_adjust8(rd_dm[2:0], pos_class8({blk[1:0], pos}))
                                 : {1'b0, norm_adjust(rd_dm[2:0], pos_class(pos))};
    reg  [5:0]  nq;                    // normAdjust, beside the weight `wq`
    always @(posedge clk) nq <= rd_norm;

    // Five stages from a position to the transform's input, where there
    // were two: read (the level, its weight, normAdjust), table (the
    // weight out of the block RAM, or 16), weight (LevelScale), multiply,
    // shift. The level, LevelScale and their product are registers with
    // no reset, so that the multiplier block may take all three as its
    // own. The table stage is there because a block RAM answers 2.2 ns
    // into the cycle: LevelScale straight from it was the block's
    // latest path but one once the rest was inside 9 ns.
    //
    // A DC value to be scaled enters at the weight stage instead (`dc3`),
    // with its LevelScale(m, 0, 0): an Intra_16x16 one as the Hadamard
    // gives it, a value a cycle, and a chroma one from the 2x2 transform
    // below. The walk sends no level while either is going on.
    wire signed [15:0] lvl = r_bit ? $signed(cq) : 16'sd0;
    assign             cdc_we = r_v && (r_what == 2'd2);

    // Table stage.
    reg                r2_v;
    reg         [4:0]  r2_blk;
    reg         [3:0]  r2_pos;
    reg         [1:0]  r2_what;
    reg  signed [15:0] lvl2;
    reg         [7:0]  wq2;
    reg         [5:0]  nq2;
    // Weight stage.
    reg                r3_v;
    reg         [4:0]  r3_blk;
    reg         [3:0]  r3_pos;
    reg         [1:0]  r3_what;
    reg                r3_dcl, r3_dcc;  // a luma or chroma DC value to scale
    reg  signed [15:0] lvl3;
    reg         [13:0] lsq;
    // Multiply stage.
    reg                r4_v;
    reg         [4:0]  r4_blk;
    reg         [3:0]  r4_pos;
    reg         [1:0]  r4_what;
    reg                r4_dcw;          // ... whose scaled value is written now
    reg         [2:0]  r4_sl, r4_sr;
    reg                r4_rnd;
    reg  signed [15:0] lvl4;
    reg  signed [21:0] prod4;
    wire signed [14:0] lsq_s = {1'b0, lsq};

    // The DC values entering: the Hadamard's value of the row it is
    // sending, and the chroma 2x2 transform (8-324), f = [1 1; 1 -1] c
    // [1 1; 1 -1], one value a cycle: with c00..c11 the component's four
    // levels, f is (c00 +- c01) +- (c10 +- c11), the inner signs minus
    // for column 1 and the outer for row 1.
    //
    // Both are sixteen bits, modulo 2^16: 8-320's and 8-324's f are
    // within -2^15..2^15 - 1 for a conforming stream (8.5.10, 8.5.11.1),
    // and they are additions and subtractions only, so no intermediate
    // value needs more (`h264_itrans4`'s Widths). Until 10 December 2026
    // they were twenty bits.
    wire               dcl_in  = o_valid && o_had;
    wire signed [15:0] dcl_val = o_data[16 * o_col +: 16];
    wire               dcc_in  = (state == S_CDCW) && (drain == 4'd0);
    wire signed [15:0] cc0 = pos[2] ? cdc4 : cdc0;
    wire signed [15:0] cc1 = pos[2] ? cdc5 : cdc1;
    wire signed [15:0] cc2 = pos[2] ? cdc6 : cdc2;
    wire signed [15:0] cc3 = pos[2] ? cdc7 : cdc3;
    wire signed [15:0] ct1 = pos[0] ? (cc0 - cc1) : (cc0 + cc1);
    wire signed [15:0] ct2 = pos[0] ? (cc2 - cc3) : (cc2 + cc3);
    wire signed [15:0] dcc_val = pos[1] ? (ct1 - ct2) : (ct1 + ct2);

    always @(posedge clk) begin
        lvl2  <= lvl;
        wq2   <= scl_on_w ? wq : 8'd16;
        nq2   <= nq;
        if (dcl_in) begin
            lvl3 <= dcl_val;
            lsq  <= {1'b0, ls_dcy};
        end else if (dcc_in) begin
            lvl3 <= dcc_val;
            lsq  <= {1'b0, pos[2] ? ls_dccr : ls_dccb};
        end else begin
            lvl3 <= lvl2;
            lsq  <= wmul(wq2, nq2);
        end
        lvl4  <= lvl3;
        prod4 <= lvl3 * lsq_s;
    end

    // The shift's amounts, for what is at the weight stage.
    wire [6:0] r3_dm   = (r3_blk >= 5'd20) ? dm_cr : ((r3_blk >= 5'd16) ? dm_cb : dm_y);
    wire       r3_is8  = t8 && !r3_blk[4] && !r3_dcl;
    wire [3:0] r3_base = r3_dcc ? 4'd5 : (r3_dcl || r3_is8) ? 4'd6 : 4'd4;
    wire [3:0] r3_lsh  = r3_dm[6:3] - r3_base;
    wire [3:0] r3_rsh  = r3_base - r3_dm[6:3];

    // Shift stage: the transform's input, or a DC value.
    wire r4_dcpos = (r4_pos == 4'd0) && ((r4_blk >= 5'd16) || (kind == K_I16));
    wire [4:0] r4_dca = (r4_blk >= 5'd16) ? {2'b10, r4_blk[2:0]}
                                          : {1'b0, blk_raster(r4_blk[3:0])};
    wire signed [15:0] r4_dc = dcnz[r4_dca] ? dcm[r4_dca] : 16'sd0;

    wire r4_is8 = t8 && !r4_blk[4];
    wire signed [15:0] r4_scaled = scale_sh(prod4, r4_sl, r4_sr, r4_rnd);
    always @(posedge clk) begin
        if (r4_dcw) dcm[r4_blk] <= r4_scaled;
    end
    reg               t_v;
    reg               t_v8;
    reg signed [15:0] t_d;
    reg               t_had;
    reg        [5:0]  t_tag;

    wire        o_valid;
    wire [1:0]  o_row;
    wire [1:0]  o_col;
    wire [5:0]  o_tag;
    wire        o_had;
    wire [63:0] o_data;

    h264_itrans4 xform (
        .clk(clk), .rst_n(rst_n),
        .in_valid(t_v), .in_d(t_d), .had(t_had), .in_tag(t_tag),
        .out_valid(o_valid), .out_row(o_row), .out_col(o_col), .out_tag(o_tag),
        .out_had(o_had), .out_data(o_data)
    );

    wire        o8_valid;
    wire [3:0]  o8_idx;
    wire [1:0]  o8_tag;
    wire [39:0] o8_data;
    wire        x8_busy;

    generate
        if (EN_8X8 != 0) begin : g_x8
            h264_itrans8 xform8 (
                .clk(clk), .rst_n(rst_n),
                .in_valid(t_v8), .in_d(t_d), .in_tag(t_tag[3:2]),
                .busy(x8_busy),
                .out_valid(o8_valid), .out_idx(o8_idx), .out_tag(o8_tag), .out_data(o8_data)
            );
        end else begin : g_no_x8
            assign x8_busy  = 1'b0;
            assign o8_valid = 1'b0;
            assign o8_idx   = 4'd0;
            assign o8_tag   = 2'd0;
            assign o8_data  = 40'd0;
        end
    endgenerate

    // Nothing of an 8x8 block is on its way to the residual buffer.
    wire x8_idle = !r_v && !r2_v && !r3_v && !r4_v && !t_v8 && !x8_busy;

    // The PCM gather: four samples make a residual word.
    reg [29:0] pcm_acc;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state <= S_IDLE;
            blk <= 5'd0; pos <= 4'd0; drain <= 4'd0;
            done <= 1'b0;
            r_v <= 1'b0; r_blk <= 5'd0; r_pos <= 4'd0; r_bit <= 1'b0; r_what <= 2'd0;
            r2_v <= 1'b0; r2_blk <= 5'd0; r2_pos <= 4'd0; r2_what <= 2'd0;
            r3_v <= 1'b0; r3_blk <= 5'd0; r3_pos <= 4'd0; r3_what <= 2'd0;
            r3_dcl <= 1'b0; r3_dcc <= 1'b0;
            r4_v <= 1'b0; r4_blk <= 5'd0; r4_pos <= 4'd0; r4_what <= 2'd0;
            r4_dcw <= 1'b0; r4_sl <= 3'd0; r4_sr <= 3'd0; r4_rnd <= 1'b0;
            t_v <= 1'b0; t_v8 <= 1'b0; t_d <= 16'sd0; t_had <= 1'b0; t_tag <= 6'd0;
            pcm_acc <= 30'd0;
            cdc0 <= 16'sd0; cdc1 <= 16'sd0; cdc2 <= 16'sd0; cdc3 <= 16'sd0;
            cdc4 <= 16'sd0; cdc5 <= 16'sd0; cdc6 <= 16'sd0; cdc7 <= 16'sd0;
            dcnz <= 24'd0;
        end else begin
            done <= 1'b0;

            // ---- read stage ----
            r_v    <= rd_v;
            r_blk  <= rd_mblk;
            r_pos  <= pos;
            r_bit  <= rd_coded && rd_mask[rd_mpos];
            r_what <= rd_what;

            // ---- table, weight and multiply stages ----
            r2_v    <= r_v;
            r2_blk  <= r_blk;
            r2_pos  <= r_pos;
            r2_what <= r_what;
            r3_v    <= r2_v && !dcl_in && !dcc_in;
            r3_blk  <= r2_blk;
            r3_pos  <= r2_pos;
            r3_what <= r2_what;
            r3_dcl  <= dcl_in;
            r3_dcc  <= dcc_in && !dcl_in;
            // A DC value's place in `dcm`, carried where a block number
            // goes: it chooses the component's qP the same way.
            if (dcl_in)      r3_blk <= {1'b0, o_row, o_col};
            else if (dcc_in) r3_blk <= {2'b10, pos[2:0]};
            r4_v    <= r3_v;
            r4_blk  <= r3_blk;
            r4_pos  <= r3_pos;
            r4_what <= r3_what;
            r4_dcw  <= r3_dcl || r3_dcc;
            r4_rnd  <= !r3_dcc;
            if (r3_dm[6:3] >= r3_base) begin
                r4_sl <= r3_lsh[2:0];
                r4_sr <= 3'd0;
            end else begin
                r4_sl <= 3'd0;
                r4_sr <= r3_rsh[2:0];
            end
            if (r4_dcw) dcnz[r4_blk] <= (r4_scaled != 16'sd0);

            // ---- shift stage ----
            t_v   <= r4_v && ((r4_what == 2'd0 && !r4_is8) || r4_what == 2'd1);
            t_v8  <= r4_v && r4_what == 2'd0 && r4_is8;
            t_had <= (r4_what == 2'd1);
            t_tag <= {1'b0, r4_blk};
            if (r4_what == 2'd1)
                t_d <= lvl4;
            else if (r4_dcpos && !r4_is8)
                t_d <= r4_dc;
            else
                t_d <= r4_scaled;

            // Each by its own enable, the level shared: written in a case
            // on the position, each register had the level's logic of its
            // own (until 10 December 2026).
            if (cdc_we && r_pos[2:0] == 3'd0) cdc0 <= lvl;
            if (cdc_we && r_pos[2:0] == 3'd1) cdc1 <= lvl;
            if (cdc_we && r_pos[2:0] == 3'd2) cdc2 <= lvl;
            if (cdc_we && r_pos[2:0] == 3'd3) cdc3 <= lvl;
            if (cdc_we && r_pos[2:0] == 3'd4) cdc4 <= lvl;
            if (cdc_we && r_pos[2:0] == 3'd5) cdc5 <= lvl;
            if (cdc_we && r_pos[2:0] == 3'd6) cdc6 <= lvl;
            if (cdc_we && r_pos[2:0] == 3'd7) cdc7 <= lvl;

            // PCM samples: four to a word, written below.
            if (r_v && r_what == 2'd3)
                pcm_acc <= {2'b00, cq[7:0], pcm_acc[29:10]};

            // ---- the walk ----
            case (state)
                S_IDLE: if (go) begin
                    blk <= 5'd0;
                    pos <= 4'd0;
                    if (kind == K_PCM) begin
                        state <= S_PCM;
                    end else if (kind == K_I16 && cnz[24]) begin
                        state  <= S_LDC;
                    end else begin
                        dcnz[15:0] <= 16'd0;
                        state <= S_CDC;
                    end
                end
                S_LDC: begin
                    pos <= pos + 4'd1;
                    if (pos == 4'd15) state <= S_LDCW;
                end
                // The Hadamard's sixteen values leave a cycle each, and
                // each is scaled as it does (`dcl_in`).
                S_LDCW: begin
                    if (o_valid && o_had && o_row == 2'd3 && o_col == 2'd3) begin
                        pos   <= 4'd0;
                        state <= S_CDC;
                    end
                end
                S_CDC: begin
                    pos <= pos + 4'd1;
                    if (pos == 4'd7) begin
                        pos   <= 4'd0;
                        drain <= 4'd2;
                        state <= S_CDCW;
                    end
                end
                S_CDCW: begin
                    // Two cycles for the last level to land in cdc7.
                    if (drain != 4'd0) begin
                        drain <= drain - 4'd1;
                    end else begin
                        // One a cycle, through the multiplier: Cb's four,
                        // then Cr's (`dcc_in`, above).
                        pos <= pos + 4'd1;
                        if (pos == 4'd7) begin
                            blk   <= 5'd0;
                            pos   <= 4'd0;
                            state <= S_BLK;
                        end
                    end
                end
                S_BLK: begin
                    if (blk_work) begin
                        pos <= pos + 4'd1;
                        if (pos == 4'd15) begin
                            if (blk == 5'd23) begin
                                drain <= 4'd11;
                                state <= S_DRAIN;
                            end
                            // The last quarter of an 8x8 block.
                            if (blk8 && blk[1:0] == 2'd3) state <= S_W8;
                            blk <= blk + 5'd1;
                        end
                    end else if (blk8) begin
                        // An 8x8 block with no level: its four quarters
                        // are zero, a cycle each (`zf_we`). Until 10
                        // December 2026 all four in one cycle.
                        pos <= 4'd0;
                        blk <= blk + 5'd1;
                        if (blk[1:0] == 2'd3) state <= S_W8;
                    end else begin
                        pos <= 4'd0;
                        if (blk == 5'd23) begin
                            drain <= 4'd11;
                            state <= S_DRAIN;
                        end
                        blk <= blk + 5'd1;
                    end
                end
                S_PCM: begin
                    pos <= pos + 4'd1;
                    if (pos == 4'd15) begin
                        if (blk == 5'd23) begin
                            drain <= 4'd3;
                            state <= S_DRAIN;
                        end
                        blk <= blk + 5'd1;
                    end
                end
                // One cycle at least, which is the gap `h264_itrans8`
                // asks for between blocks; and before chroma, until the
                // last 8x8 block's words are in the residual buffer —
                // they and a chroma block's would want its one write
                // port on the same cycle.
                S_W8: if (!blk[4] || x8_idle) state <= S_BLK;
                S_DRAIN: begin
                    if (drain != 4'd0) drain <= drain - 4'd1;
                    else begin
                        state <= S_IDLE;
                        done  <= 1'b1;
                    end
                end
                default: state <= S_IDLE;
            endcase
        end
    end

    // The residual buffer: transform rows, or gathered PCM samples.
    wire        pcm_w   = r_v && (r_what == 2'd3) && (r_pos[1:0] == 2'd3);
    wire [39:0] pcm_word = {2'b00, cq[7:0], pcm_acc[29:0]};
    wire [39:0] xf_word  = {o_data[57:48], o_data[41:32], o_data[25:16], o_data[9:0]};

    // One write port, so the buffer is one block RAM.
    // An 8x8 block's word: row o8_idx[3:1] of the block, its left or
    // right half, which is row [2:1] of quarter {row[2], half}.
    wire [7:0]  o8_wa = {half, 1'b0, o8_tag, o8_idx[3], o8_idx[0], o8_idx[2:1]};

    wire        rb_we = pcm_w || (o_valid && !o_had) || o8_valid;
    wire [7:0]  rb_wa = pcm_w ? {half, r_blk, r_pos[3:2]} :
                        o8_valid ? o8_wa : {half, o_tag[4:0], o_row};
    wire [39:0] rb_wd = pcm_w ? pcm_word : o8_valid ? o8_data : xf_word;

    always @(posedge clk) begin
        if (rb_we) rbuf[rb_wa] <= rb_wd;
        rr_data <= rbuf[rr_addr];
    end

    // Whether each block's residual is all zero, {half, blk}: one write
    // a cycle, as the walk passes a block (worked: no; skipped: yes;
    // I_PCM: no), and one read, beside `rr_data`. Every block of a
    // macroblock is passed, so nothing is left from the one before.
    reg  zfm [0:63];
    wire zf_we = (state == S_BLK) || (state == S_PCM);
    wire zf_wd = (state == S_BLK) && !blk_work;
    initial begin
        for (k = 0; k < 64; k = k + 1) zfm[k] = 1'b0;
    end
    always @(posedge clk) begin
        if (zf_we) zfm[{half, blk}] <= zf_wd;
        rr_zero <= zfm[rr_addr[7:2]];
    end
endmodule
