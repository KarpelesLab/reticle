// h264_tokin — stage A of `h264_recon`: the syntax token stream in,
// one macroblock's worth of work out.
//
// What it does
//   Reads the tokens of `docs/h264-decoder.md` §1 (after `h264_mvpred`
//   has added the `MV`s) and, for each macroblock:
//   - writes its coefficient levels into a half of `h264_residual`'s
//     coefficient memory at their raster positions — the inverse
//     zig-zag of 8.5.6 (Table 8-13) — with a mask per block, or its
//     I_PCM samples; an 8x8 block's levels (transform_size_8x8_flag) go
//     through the 8x8 zig-zag instead, see below;
//   - keeps what the deblocking filter's boundary strengths depend on
//     (8.7.2.1): whether each macroblock is intra, which 4x4 luma
//     blocks have non-zero coefficients, and every 4x4 block's motion
//     vector and reference — for this macroblock, the right column of
//     the one to its left, and in a line buffer the bottom row of every
//     macroblock of the row above;
//   - and on `MB_END` derives the 32 boundary strengths of its luma
//     edges, the availability of its neighbours for intra prediction,
//     the deblocking flags and the QPs, and writes them as one
//     descriptor into slot `a_cnt % 8` of the descriptor ring (`d_*`)
//     that the three later stages read.
//
// What is resolved here
//   - Chroma QP (8.5.8, Table 8-15) from QPY and chroma_qp_index_offset
//     (Cb) or second_chroma_qp_index_offset (Cr).
//   - mbAddrA..D availability (6.4.9 for a frame without ASO: a
//     neighbour exists and its address is not below first_mb_in_slice),
//     and for intra prediction constrained_intra_pred_flag's rule that
//     an inter neighbour does not count (8.3.1.2 step 3, 8.3.3, 8.3.4).
//   - filterLeftMbEdgeFlag, filterTopMbEdgeFlag, filterInternalEdgesFlag
//     (8.7 step 2).
//   - bS, 8.7.2.1 for frames: 4 on a macroblock edge with an intra
//     macroblock on either side (I_PCM is intra), 3 inside an intra
//     macroblock, 2 where either 4x4 block has non-zero coefficients
//     (a LumaLevel4x4 block with TotalCoeff > 0), 1 where the two blocks'
//     reference or either motion vector component differs by 4 quarter
//     samples or more, else 0. In a macroblock with
//     transform_size_8x8_flag the coefficient test is the 8x8 block's
//     ("the 8x8 luma transform block associated with the 8x8 luma block
//     containing the sample p0 contains non-zero transform coefficient
//     levels"), so each of its four 4x4 blocks carries
//     the 8x8 block's answer — here, in the left column and in the line
//     buffer, which is what makes an edge between a 4x4-transformed and
//     an 8x8-transformed macroblock come out right from either side.
//     Which inner edges an 8x8-transformed macroblock filters at all is
//     `h264_deblock`'s, from `d_t8x8`.
//
// 8x8 blocks
//   CAVLC codes an 8x8 block as four interleaved 4x4 blocks, and they
//   arrive as that: category 2, block index 4 * luma8x8BlkIdx + n,
//   positions 0..15, the 8x8 scan position being 4 * position + n
//   (docs/h264-decoder.md §1.6). CABAC's arrive whole, category 7,
//   positions 0..63. Either way a level goes through the 8x8 zig-zag of
//   8.5.7 to its raster position 8i + j and is written at
//   {luma8x8BlkIdx, 8i + j} — the sixty-four words the quadrant's four
//   4x4 blocks would have had — with a sixty-four-bit mask that leaves
//   as those four blocks' masks when the 8x8 block ends, three cycles
//   in which no token is taken.
//   Intra8x8PredMode of block b (`I8_MODE`) is kept where
//   Intra4x4PredMode of block 4b would be: a macroblock has one or the
//   other.
//
// What is not
//   - "different reference pictures" is decided on ref_idx, which is the
//     same thing inside a slice whose list holds no picture twice. A
//     list that holds a picture twice (reordering can do that), or two
//     slices of one picture with different lists, would need the
//     picture each index names; the DPB manager has it and this does
//     not.
//   - SI/SP.
//   - Errors: an `ERROR` token inside a macroblock ends it as if it were
//     complete, so the later stages stay in step. Concealment is not
//     done.
//
// The `MV` token is `h264_mvpred`'s (docs/h264-decoder.md): [23] list,
// [22:19] luma4x4BlkIdx, [18] component; horizontal [15:0], of which the
// 14 bits Table A-1 allows are kept; vertical [17:13] refIdxLX -- the
// picture's frame slot, 0..15, where `h264_dpb` is in front -- and
// [12:0]. A block has a vector in each list it uses and none in the
// other, which is kept as reference 16 and a zero vector.
//
// Boundary strength 1 or 0 between two blocks neither of which is intra
// or has coefficients (8.7.2.1) is, with two lists: 0 when the blocks
// are predicted from the same pictures, as many of them, with vectors
// less than four quarter samples apart in both components -- pictures,
// whichever list names them. That is two comparisons, list for list and
// list 0 against list 1, either of which may hold: with different
// pictures at most one can, with one picture named twice either may,
// and "no vector" equal to "no vector" covers a block with one.
module h264_tokin #(
    parameter integer MAX_W_MBS = 80,
    // The tools a build may leave out (h264_recon's header): each 1 by
    // default, and at 0 the tokens that only that tool has are taken and
    // ignored, so that what they would feed is constant.
    parameter integer EN_8X8     = 1,
    parameter integer EN_SCALING = 1,
    parameter integer EN_B       = 1,
    parameter integer EN_CABAC   = 1
) (
    input  wire         clk,
    input  wire         rst_n,

    input  wire         tok_valid,
    output wire         tok_ready,
    input  wire [31:0]  tok,

    // The frame buffer the picture starting now goes to.
    input  wire [3:0]   frame_idx,

    // Pipeline position: how many macroblocks this stage has handed on,
    // and how many the residual stage and the deblocker have finished
    // (all modulo 8).
    output reg  [2:0]   a_cnt,
    input  wire [2:0]   b1_cnt,
    input  wire [2:0]   c_cnt,

    // Coefficient memory writes (`h264_residual`).
    output reg          cw_en,
    output reg  [9:0]   cw_addr,
    output reg  [15:0]  cw_data,
    output reg          mw_en,
    output reg  [5:0]   mw_addr,
    output reg  [15:0]  mw_mask,
    output reg          clr_en,
    output reg          clr_half,
    // The scaling matrices' table in `h264_residual`: `scl_clr` at every
    // picture, then one write an `SCL` token, at the raster position its
    // index has in the zig-zag scan.
    output reg          scl_clr,
    output reg          scl_we,
    output reg  [7:0]   scl_wa,
    output reg  [7:0]   scl_wd,

    // The descriptor of macroblock a_cnt, written on `d_we`.
    output reg          d_we,
    output reg  [2:0]   d_idx,
    // For h264_residual.
    output reg  [2:0]   d_kind,
    output reg  [5:0]   d_qp_y,
    output reg  [5:0]   d_qp_cb,
    output reg  [5:0]   d_qp_cr,
    // For h264_intra.
    output reg  [6:0]   d_mb_x,
    output reg  [1:0]   d_i16_mode,
    output reg  [1:0]   d_c_mode,
    output reg  [3:0]   d_avail,          // {D, C, B, A}
    // For h264_deblock.
    output reg  [6:0]   d_mb_y,
    output reg          d_last_col,
    output reg          d_last_row,
    output reg  [3:0]   d_frame,
    output reg  [2:0]   d_filt,           // {inner, top, left}
    output reg          d_t8x8,
    output reg  [53:0]  d_qps,            // 9 QPs: y, y_left, y_top, cb, cb_left, cb_top, cr, ...
    output reg  [4:0]   d_off_a,
    output reg  [4:0]   d_off_b,
    // The 32 boundary strengths, one a cycle as S_BS derives them, into
    // h264_deblock's memory of them at {macroblock a_cnt % 8, segment}.
    output reg          bs_we,
    output reg  [7:0]   bs_wa,
    output reg  [2:0]   bs_wd,
    // Intra4x4PredMode (Intra8x8PredMode of block b at 4b), one an
    // `I4_MODE` token, into h264_intra's memory of them at {macroblock
    // a_cnt % 8, block}.
    output reg          md_we,
    output reg  [6:0]   md_wa,
    output reg  [3:0]   md_wd
);
    // -----------------------------------------------------------------
    // Tags
    // -----------------------------------------------------------------
    localparam [7:0] T_SPS_DIMS   = 8'h01;
    localparam [7:0] T_SLICE_HDR  = 8'h02;
    localparam [7:0] T_SLICE_QP   = 8'h03;
    localparam [7:0] T_SLICE_DBLK = 8'h04;
    localparam [7:0] T_SLICE_FIRST= 8'h06;
    localparam [7:0] T_MB_START   = 8'h10;
    localparam [7:0] T_MB_TYPE    = 8'h11;
    localparam [7:0] T_MB_QP      = 8'h12;
    localparam [7:0] T_I4_MODE    = 8'h13;
    localparam [7:0] T_MV         = 8'h16;
    localparam [7:0] T_I8_MODE    = 8'h17;
    localparam [7:0] T_MB_CBP     = 8'h19;
    localparam [7:0] T_COEF_BLK   = 8'h20;
    localparam [7:0] T_COEF       = 8'h21;
    localparam [7:0] T_PCM        = 8'h30;
    localparam [7:0] T_MB_END     = 8'h3F;
    localparam [7:0] T_SCL        = 8'h50;
    localparam [7:0] T_ERROR      = 8'h7F;

    localparam [2:0] K_I4  = 3'd0;
    localparam [2:0] K_I16 = 3'd1;
    localparam [2:0] K_INT = 3'd2;
    localparam [2:0] K_PCM = 3'd3;

    wire [7:0]  tag  = tok[31:24];
    wire [23:0] data = tok[23:0];

    // -----------------------------------------------------------------
    // Picture and slice state
    // -----------------------------------------------------------------
    reg [6:0]  w_mbs, h_mbs;
    reg [12:0] first_mb;
    reg        cip;
    reg [1:0]  idc;
    reg signed [4:0] off_a, off_b;
    reg signed [4:0] cqp_off, cqp_off2;
    reg [3:0]  frame;

    // A signed eight-bit offset held to -12..12, which is all 7.4.2.2
    // allows and five bits can hold.
    function signed [4:0] off5;
        input [7:0] v;
        begin
            if ($signed(v) > 8'sd12)       off5 = 5'sd12;
            else if ($signed(v) < -8'sd12) off5 = -5'sd12;
            else                           off5 = v[4:0];
        end
    endfunction

    // -----------------------------------------------------------------
    // The macroblock
    // -----------------------------------------------------------------
    reg [6:0]  mb_x, mb_y;
    reg [2:0]  kind;
    reg [1:0]  i16_mode, c_mode;
    reg [5:0]  qp;
    reg        t8x8;
    reg [15:0] nz;                  // luma4x4BlkIdx with TotalCoeff > 0
    // The macroblock's vectors, {picture, mvy, mvx} by luma4x4BlkIdx for
    // each list: two distributed RAMs written as the vertical `MV` of a
    // block arrives (the horizontal one waits in `mvx_h`), and a bit a
    // block saying the list has a vector there. They were flip-flops,
    // 528 a list behind sixteen-way multiplexers, until 3 December 2026;
    // nothing reads two blocks of a list but the two sides of an edge,
    // which are the two read ports.
    reg [32:0] m0 [0:15];
    reg [32:0] m1 [0:15];
    reg [15:0] has0, has1;
    reg [13:0] mvx_h;
    localparam [4:0]  NOREF = 5'd16;
    localparam [32:0] NOVEC = {NOREF, 28'd0};
    wire        mv_we = tok_valid && tok_ready && (tag == T_MV) && data[18];
    wire [32:0] mv_wd = {data[17:13], data[12], data[12:0], mvx_h};
    always @(posedge clk) begin
        if (mv_we && !data[23]) m0[data[22:19]] <= mv_wd;
        if (mv_we &&  data[23] && EN_B != 0) m1[data[22:19]] <= mv_wd;
    end

    // The block whose levels are arriving.
    reg        blk_open;
    reg [4:0]  blk;                 // for a part of an 8x8 block, {0, luma8x8BlkIdx, part}
    reg        blk_zz;              // its positions go through the zig-zag
    reg        blk8_r;              // it is an 8x8 block, or a part of one
    reg        blk_c7_r;            // ... given whole (category 7)
    wire       blk8   = (EN_8X8 != 0) && blk8_r;
    wire       blk_c7 = (EN_8X8 != 0) && (EN_CABAC != 0) && blk_c7_r;
    // A 4x4 block uses the low sixteen; without the 8x8 transform there
    // are no others.
    localparam integer MSKW = (EN_8X8 != 0) ? 64 : 16;
    reg [MSKW-1:0] mask;
    wire [MSKW-1:0] mask_next = mask >> 16;   // the next sixteen, or none
    reg [1:0]  m8_b;                // the 8x8 block whose mask is leaving
    reg [1:0]  m8_n;                // which sixteen bits of it
    reg        m8_end;              // ... and the macroblock ends after it
    reg [8:0]  pcm_n;               // I_PCM samples written
    reg [1:0]  pcm_k;               // sample of the token being written

    wire half = a_cnt[0];

    // Table 8-13's zig-zag: scan index -> raster position 4i + j.
    function [3:0] zigzag;
        input [3:0] idx;
        begin
            case (idx)
                4'd0:  zigzag = 4'd0;
                4'd1:  zigzag = 4'd1;
                4'd2:  zigzag = 4'd4;
                4'd3:  zigzag = 4'd8;
                4'd4:  zigzag = 4'd5;
                4'd5:  zigzag = 4'd2;
                4'd6:  zigzag = 4'd3;
                4'd7:  zigzag = 4'd6;
                4'd8:  zigzag = 4'd9;
                4'd9:  zigzag = 4'd12;
                4'd10: zigzag = 4'd13;
                4'd11: zigzag = 4'd10;
                4'd12: zigzag = 4'd7;
                4'd13: zigzag = 4'd11;
                4'd14: zigzag = 4'd14;
                default: zigzag = 4'd15;
            endcase
        end
    endfunction

    // The 8x8 zig-zag (frame) scan of 8.5.7 and its table: scan index
    // -> raster position 8i + j.
    function [5:0] zigzag8;
        input [5:0] idx;
        begin
            case (idx)
                6'd0:  zigzag8 = 6'd0;
                6'd1:  zigzag8 = 6'd1;
                6'd2:  zigzag8 = 6'd8;
                6'd3:  zigzag8 = 6'd16;
                6'd4:  zigzag8 = 6'd9;
                6'd5:  zigzag8 = 6'd2;
                6'd6:  zigzag8 = 6'd3;
                6'd7:  zigzag8 = 6'd10;
                6'd8:  zigzag8 = 6'd17;
                6'd9:  zigzag8 = 6'd24;
                6'd10: zigzag8 = 6'd32;
                6'd11: zigzag8 = 6'd25;
                6'd12: zigzag8 = 6'd18;
                6'd13: zigzag8 = 6'd11;
                6'd14: zigzag8 = 6'd4;
                6'd15: zigzag8 = 6'd5;
                6'd16: zigzag8 = 6'd12;
                6'd17: zigzag8 = 6'd19;
                6'd18: zigzag8 = 6'd26;
                6'd19: zigzag8 = 6'd33;
                6'd20: zigzag8 = 6'd40;
                6'd21: zigzag8 = 6'd48;
                6'd22: zigzag8 = 6'd41;
                6'd23: zigzag8 = 6'd34;
                6'd24: zigzag8 = 6'd27;
                6'd25: zigzag8 = 6'd20;
                6'd26: zigzag8 = 6'd13;
                6'd27: zigzag8 = 6'd6;
                6'd28: zigzag8 = 6'd7;
                6'd29: zigzag8 = 6'd14;
                6'd30: zigzag8 = 6'd21;
                6'd31: zigzag8 = 6'd28;
                6'd32: zigzag8 = 6'd35;
                6'd33: zigzag8 = 6'd42;
                6'd34: zigzag8 = 6'd49;
                6'd35: zigzag8 = 6'd56;
                6'd36: zigzag8 = 6'd57;
                6'd37: zigzag8 = 6'd50;
                6'd38: zigzag8 = 6'd43;
                6'd39: zigzag8 = 6'd36;
                6'd40: zigzag8 = 6'd29;
                6'd41: zigzag8 = 6'd22;
                6'd42: zigzag8 = 6'd15;
                6'd43: zigzag8 = 6'd23;
                6'd44: zigzag8 = 6'd30;
                6'd45: zigzag8 = 6'd37;
                6'd46: zigzag8 = 6'd44;
                6'd47: zigzag8 = 6'd51;
                6'd48: zigzag8 = 6'd58;
                6'd49: zigzag8 = 6'd59;
                6'd50: zigzag8 = 6'd52;
                6'd51: zigzag8 = 6'd45;
                6'd52: zigzag8 = 6'd38;
                6'd53: zigzag8 = 6'd31;
                6'd54: zigzag8 = 6'd39;
                6'd55: zigzag8 = 6'd46;
                6'd56: zigzag8 = 6'd53;
                6'd57: zigzag8 = 6'd60;
                6'd58: zigzag8 = 6'd61;
                6'd59: zigzag8 = 6'd54;
                6'd60: zigzag8 = 6'd47;
                6'd61: zigzag8 = 6'd55;
                6'd62: zigzag8 = 6'd62;
                default: zigzag8 = 6'd63;
            endcase
        end
    endfunction

    // An I_PCM sample's block and position: luma raster 0..255, then
    // Cb 0..63, Cr 0..63 (8.3.5).
    function [8:0] pcm_place;            // {blk[4:0], pos[3:0]}
        input [8:0] i;
        reg [3:0] x, y;
        reg [2:0] cx, cy;
        begin
            if (!i[8]) begin
                x = i[3:0];
                y = i[7:4];
                pcm_place = {1'b0, y[3], x[3], y[2], x[2], y[1:0], x[1:0]};
            end else begin
                cx = i[2:0];
                cy = i[5:3];
                pcm_place = {2'b10, i[6], cy[2], cx[2], cy[1:0], cx[1:0]};
            end
        end
    endfunction

    // -----------------------------------------------------------------
    // Neighbours
    // -----------------------------------------------------------------
    // The left macroblock.
    reg        l_intra;
    reg [5:0]  l_qp;                // QPY as the deblocking filter takes it
    reg [3:0]  l_nz;                // right column: blocks (3, k)
    // The neighbours' blocks, {ref, mvy, mvx} a list: the row above's
    // bottom row (blocks (k, 3) of the macroblock above) at k, the left
    // macroblock's right column (blocks (3, k)) at 4 + k. A distributed
    // RAM a list, written one a cycle -- in S_TOP from the line buffer,
    // in S_DESC from this macroblock for the next -- and read at the
    // edge segment's side in S_BS. Until 10 December 2026 they were
    // sixteen registers a list read through eight-way choices.
    reg [32:0] nbv0 [0:7];
    reg [32:0] nbv1 [0:7];

    // The row above: one block RAM, entry 4x + k is {intra, qp[5:0], nz
    // bottom row[3:0]} of the macroblock (written into all four) and
    // {ref, mvy, mvx} of its list 1 and then of its list 0, of its block
    // (k, 3). Without B slices the entry has no list 1, and reads back as
    // none. Whether the macroblock above is intra is `t_info_q[10]`, and
    // whether the one above and to the right is, `tc_intra`, read from
    // its entry after the four; until 10 December 2026 the row's intra
    // bits were 80 flip-flops of their own, read through two 80-way
    // choices.
    reg        ul_intra, tc_intra;  // above-left (Intra_8x8's D), above-right
    localparam integer TMW = (EN_B != 0) ? 77 : 44;
    reg [TMW-1:0] tmv [0:4*MAX_W_MBS-1];
    reg [10:0] t_info_q;
    reg [TMW-1:0] tmv_rd;
    wire [76:0] tmv_q;
    reg [8:0]  tmv_ra;
    reg        tmv_we;
    reg [8:0]  tmv_wa;
    reg [76:0] tmv_wd;

    integer n;
    initial begin
        for (n = 0; n < 4 * MAX_W_MBS; n = n + 1) tmv[n] = {TMW{1'b0}};
        for (n = 0; n < 8; n = n + 1) begin
            nbv0[n] = 33'd0;
            nbv1[n] = 33'd0;
        end
    end

    always @(posedge clk) begin
        if (tmv_we) tmv[tmv_wa] <= (EN_B != 0) ? tmv_wd[TMW-1:0]
                                               : {tmv_wd[76:66], tmv_wd[32:0]};
        tmv_rd <= tmv[tmv_ra];
    end
    generate
        if (EN_B != 0) begin : g_tmv_b
            assign tmv_q = tmv_rd;
        end else begin : g_tmv_p
            assign tmv_q = {tmv_rd[43:33], NOVEC, tmv_rd[32:0]};
        end
    endgenerate

    // -----------------------------------------------------------------
    // Table 8-15
    // -----------------------------------------------------------------
    function [5:0] qpc;
        input [5:0] qpy;
        input signed [4:0] off;
        reg signed [7:0] qpi;
        begin
            qpi = $signed({2'b00, qpy}) + {{3{off[4]}}, off};
            if (qpi < 8'sd0) qpi = 8'sd0;
            if (qpi > 8'sd51) qpi = 8'sd51;
            if (qpi < 8'sd30) qpc = qpi[5:0];
            else begin
                case (qpi[5:0])
                    6'd30: qpc = 6'd29;
                    6'd31: qpc = 6'd30;
                    6'd32: qpc = 6'd31;
                    6'd33: qpc = 6'd32;
                    6'd34: qpc = 6'd32;
                    6'd35: qpc = 6'd33;
                    6'd36: qpc = 6'd34;
                    6'd37: qpc = 6'd34;
                    6'd38: qpc = 6'd35;
                    6'd39: qpc = 6'd35;
                    6'd40: qpc = 6'd36;
                    6'd41: qpc = 6'd36;
                    6'd42: qpc = 6'd37;
                    6'd43: qpc = 6'd37;
                    6'd44: qpc = 6'd37;
                    6'd45: qpc = 6'd38;
                    6'd46: qpc = 6'd38;
                    6'd47: qpc = 6'd38;
                    default: qpc = 6'd39;
                endcase
            end
        end
    endfunction

    // -----------------------------------------------------------------
    // Control
    // -----------------------------------------------------------------
    localparam [2:0] S_TOK   = 3'd0;   // between macroblocks, or inside one
    localparam [2:0] S_WAIT  = 3'd1;   // MB_START seen: wait for room
    localparam [2:0] S_PCM   = 3'd2;   // writing a PCM token's three samples
    localparam [2:0] S_TOP   = 3'd3;   // MB_END: read the row above
    localparam [2:0] S_BS    = 3'd4;   // the 32 boundary strengths
    localparam [2:0] S_DESC  = 3'd5;   // descriptor, line buffer, hand-off
    localparam [2:0] S_M8    = 3'd6;   // the rest of an 8x8 block's mask
    localparam [2:0] S_SYNC  = 3'd7;   // SPS_DIMS: wait for the residual stage

    reg [2:0]  st;
    reg        in_mb;
    reg [5:0]  step;
    reg [23:0] pcm_data;
    reg [12:0] addr;                   // CurrMbAddr

    wire [2:0] a_ahead_b1 = a_cnt - b1_cnt;
    wire [2:0] a_ahead_c  = a_cnt - c_cnt;
    // Room for macroblock a_cnt: its coefficient half is free once the
    // residual stage has finished a_cnt - 2, and its descriptor slot once
    // the deblocker has finished a_cnt - 8.
    wire room = (a_ahead_b1 <= 3'd1) && (a_ahead_c <= 3'd6);

    assign tok_ready = (st == S_TOK);
    wire take = tok_valid && tok_ready;

    // A COEF_BLK: is it (a part of) an 8x8 block, and of the one open?
    wire [3:0] cb_cat  = data[23:20];
    // Category 7, a whole 8x8 block, is CABAC's alone (CAVLC sends an
    // 8x8 block as four interleaved 4x4 ones).
    wire       cb_c7   = (EN_8X8 != 0) && (EN_CABAC != 0) && (cb_cat == 4'd7);
    wire       cb_8    = cb_c7 || (t8x8 && cb_cat == 4'd2);
    wire [1:0] cb_b8   = cb_c7 ? data[17:16] : data[19:18];
    wire       cb_same = blk_open && blk8 && !blk_c7 && cb_8 && !cb_c7 && (cb_b8 == blk[3:2]);
    // A COEF: where its level goes.
    wire [5:0] co_scan8 = blk_c7 ? data[23:18] : {data[21:18], blk[1:0]};
    wire [5:0] co_pos   = blk8 ? zigzag8(co_scan8) :
                          {2'b00, blk_zz ? zigzag(data[21:18]) : data[21:18]};

    // luma4x4BlkIdx of the 4x4 block at (x, y), in blocks.
    function [3:0] blk_at;
        input [1:0] x;
        input [1:0] y;
        begin
            blk_at = {y[1], x[1], y[0], x[0]};
        end
    endfunction

    // -----------------------------------------------------------------
    // One boundary strength (8.7.2.1), segment `s` = step
    // -----------------------------------------------------------------
    wire        sv    = !step[4];                 // vertical edges first
    wire [1:0]  se    = step[3:2];
    wire [1:0]  sk    = step[1:0];
    wire [3:0]  q_blk = sv ? blk_at(se, sk) : blk_at(sk, se);
    wire [3:0]  p_blk = sv ? blk_at(se - 2'd1, sk) : blk_at(sk, se - 2'd1);
    wire        s_mb  = (se == 2'd0);             // a macroblock edge
    wire        cur_intra = (kind != K_INT);
    wire        p_intra = s_mb ? (sv ? l_intra : t_info_q[10]) : cur_intra;
    wire        p_nz    = s_mb ? (sv ? l_nz[sk] : t_info_q[sk]) : nz[p_blk];
    // The two read ports: the edge's two sides, or when the macroblock
    // is handed on its bottom row (a) and its right column (b).
    wire [3:0]  rd_a = (st == S_DESC) ? blk_at(step[1:0], 2'd3) : p_blk;
    wire [3:0]  rd_b = (st == S_DESC) ? blk_at(2'd3, step[1:0]) : q_blk;
    wire [32:0] a_m0 = has0[rd_a] ? m0[rd_a] : NOVEC;
    wire [32:0] a_m1 = has1[rd_a] ? m1[rd_a] : NOVEC;
    wire [32:0] b_m0 = has0[rd_b] ? m0[rd_b] : NOVEC;
    wire [32:0] b_m1 = has1[rd_b] ? m1[rd_b] : NOVEC;
    // Each side's {ref, mvy, mvx} in list 0 and in list 1.
    wire [32:0] p_m0 = s_mb ? nbv0[{sv, sk}] : a_m0;
    wire [32:0] p_m1 = (EN_B == 0) ? NOVEC :
                       s_mb ? nbv1[{sv, sk}] : a_m1;
    wire [32:0] q_m0 = b_m0;
    wire [32:0] q_m1 = (EN_B == 0) ? NOVEC : b_m1;
    // A difference of -3 to 3: 0 to 3 has every bit above the low two
    // clear, -3 to -1 has them all set and the low two not both clear.
    // Read off the difference, with no absolute value in between.
    function within3;
        input [14:0] d;
        begin
            within3 = (d[14:2] == 13'd0) || (d[14:2] == 13'h1FFF && d[1:0] != 2'd0);
        end
    endfunction

    // The same picture (or neither a vector), and the vectors less than
    // four quarter samples apart both ways.
    function near;
        input [32:0] a;
        input [32:0] b;
        reg [14:0] dx, dy;
        begin
            dx = {a[13], a[13:0]} - {b[13], b[13:0]};
            dy = {a[27], a[27:14]} - {b[27], b[27:14]};
            near = (a[32:28] == b[32:28]) && within3(dx) && within3(dy);
        end
    endfunction
    // A segment takes two cycles, a segment a cycle: its two sides are
    // read into registers on one and compared on the next. Reading them
    // — the vectors' memories, the row above's and the left's registers
    // — and the four comparisons were one cycle, 11.6 ns of 10 by the
    // flow's estimate (3 December 2026).
    reg         bq_v;
    reg  [4:0]  bq_step;
    reg         bq_mb, bq_pi, bq_nz;
    reg  [32:0] bq_p0, bq_p1, bq_q0, bq_q1;
    always @(posedge clk) begin
        bq_step <= step[4:0];
        bq_mb   <= s_mb;
        bq_pi   <= p_intra;
        bq_nz   <= p_nz || nz[q_blk];
        bq_p0   <= p_m0;
        bq_p1   <= p_m1;
        bq_q0   <= q_m0;
        bq_q1   <= q_m1;
    end
    wire        s_same = (near(bq_p0, bq_q0) && near(bq_p1, bq_q1)) ||
                         (near(bq_p0, bq_q1) && near(bq_p1, bq_q0));
    wire [2:0]  s_bs = (bq_pi || cur_intra) ? (bq_mb ? 3'd4 : 3'd3) :
                       bq_nz ? 3'd2 :
                       !s_same ? 3'd1 : 3'd0;

    // CurrMbAddr and its neighbours' addresses, as the tests of 6.4.9.
    wire [12:0] w13 = {6'd0, w_mbs};
    wire a_in = (mb_x != 7'd0) && (addr - 13'd1 >= first_mb);
    wire b_in = (mb_y != 7'd0) && (addr - w13 >= first_mb);
    wire c_in = (mb_y != 7'd0) && (mb_x + 7'd1 != w_mbs) && (addr - w13 + 13'd1 >= first_mb);
    wire d_in = (mb_x != 7'd0) && (mb_y != 7'd0) && (addr - w13 - 13'd1 >= first_mb);
    // constrained_intra_pred_flag: an inter neighbour of an intra
    // macroblock is not available to it.
    wire ci = cip && cur_intra;
    wire av_a = a_in && !(ci && !l_intra);
    wire av_b = b_in && !(ci && !t_info_q[10]);
    wire av_c = c_in && !(ci && !tc_intra);
    // D is only Intra_8x8's.
    wire av_d = (EN_8X8 != 0) && d_in && !(ci && !ul_intra);

    wire [5:0] qp_dbf = (kind == K_PCM) ? 6'd0 : qp;
    wire [5:0] top_qp = t_info_q[9:4];

    // What the descriptor takes of the neighbours' addresses and of
    // Table 8-15, a cycle ahead: everything these read is settled by
    // `MB_END` and the row above's read, 33 cycles before the descriptor
    // is written, and changes again only as it is.
    reg  [3:0]  avail_q;
    reg  [1:0]  in_q;                  // {b_in, a_in}
    reg  [35:0] qpc_q;
    reg  [5:0]  qpcb_q, qpcr_q;
    reg  [2:0]  qk;
    reg  [5:0]  qk_y;
    always @* begin
        case (qk)
            3'd0, 3'd3: qk_y = qp_dbf;
            3'd1, 3'd4: qk_y = l_qp;
            3'd2, 3'd5: qk_y = top_qp;
            default:    qk_y = qp;
        endcase
    end
    wire [5:0]  qpc_k = qpc(qk_y, (qk < 3'd3 || qk == 3'd6) ? cqp_off : cqp_off2);
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) qk <= 3'd0;
        else        qk <= qk + 3'd1;
    end
    always @(posedge clk) begin
        avail_q <= {av_d, av_c, av_b, av_a};
        in_q    <= {b_in, a_in};
        // The eight QPCs, one a cycle through one Table 8-15, round and
        // round: each is at most eight cycles old, and what it is made of
        // has been still for 33 (10 December 2026; they were eight
        // tables at once, about 340 lookup tables more).
        case (qk)
            3'd0: qpc_q[5:0]   <= qpc_k;
            3'd1: qpc_q[11:6]  <= qpc_k;
            3'd2: qpc_q[17:12] <= qpc_k;
            3'd3: qpc_q[23:18] <= qpc_k;
            3'd4: qpc_q[29:24] <= qpc_k;
            3'd5: qpc_q[35:30] <= qpc_k;
            3'd6: qpcb_q       <= qpc_k;
            default: qpcr_q    <= qpc_k;
        endcase
    end

    integer i;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            st <= S_TOK; in_mb <= 1'b0; step <= 6'd0; bq_v <= 1'b0;
            a_cnt <= 3'd0;
            w_mbs <= 7'd1; h_mbs <= 7'd1; first_mb <= 13'd0; cip <= 1'b0; idc <= 2'd0;
            off_a <= 5'sd0; off_b <= 5'sd0; cqp_off <= 5'sd0; cqp_off2 <= 5'sd0; frame <= 4'd0;
            mb_x <= 7'd0; mb_y <= 7'd0; kind <= K_I4; i16_mode <= 2'd0; c_mode <= 2'd0;
            md_we <= 1'b0; md_wa <= 7'd0; md_wd <= 4'd0; qp <= 6'd0; t8x8 <= 1'b0; nz <= 16'd0;
            blk_open <= 1'b0; blk <= 5'd0; blk_zz <= 1'b0; mask <= {MSKW{1'b0}};
            blk8_r <= 1'b0; blk_c7_r <= 1'b0; m8_b <= 2'd0; m8_n <= 2'd0; m8_end <= 1'b0;
            pcm_n <= 9'd0; pcm_k <= 2'd0; pcm_data <= 24'd0;
            bs_we <= 1'b0; bs_wa <= 8'd0; bs_wd <= 3'd0; addr <= 13'd0;
            l_intra <= 1'b0; l_qp <= 6'd0; l_nz <= 4'd0;
            ul_intra <= 1'b0; tc_intra <= 1'b0;
            t_info_q <= 11'd0; tmv_ra <= 9'd0; tmv_we <= 1'b0; tmv_wa <= 9'd0; tmv_wd <= 77'd0;
            cw_en <= 1'b0; cw_addr <= 10'd0; cw_data <= 16'd0;
            mw_en <= 1'b0; mw_addr <= 6'd0; mw_mask <= 16'd0;
            clr_en <= 1'b0; clr_half <= 1'b0;
            scl_clr <= 1'b0; scl_we <= 1'b0; scl_wa <= 8'd0; scl_wd <= 8'd0;
            d_we <= 1'b0; d_idx <= 3'd0; d_kind <= 3'd0; d_qp_y <= 6'd0; d_qp_cb <= 6'd0;
            d_qp_cr <= 6'd0; d_mb_x <= 7'd0; d_i16_mode <= 2'd0; d_c_mode <= 2'd0;
            d_avail <= 4'd0; d_mb_y <= 7'd0; d_last_col <= 1'b0;
            d_last_row <= 1'b0; d_frame <= 4'd0; d_filt <= 3'd0; d_t8x8 <= 1'b0;
            d_qps <= 54'd0; d_off_a <= 5'd0; d_off_b <= 5'd0;
            has0 <= 16'd0; has1 <= 16'd0; mvx_h <= 14'd0;
            for (i = 0; i < 4; i = i + 1) begin
            end
        end else begin
            cw_en  <= 1'b0;
            mw_en  <= 1'b0;
            clr_en <= 1'b0;
            d_we   <= 1'b0;
            scl_clr <= 1'b0;
            scl_we  <= 1'b0;
            tmv_we <= 1'b0;
            md_we  <= 1'b0;

            // The segment read last cycle, compared now.
            bq_v <= (st == S_BS) && !step[5];
            // (Until 10 December 2026 they were kept here, 96 flip-flops,
            // and went into the descriptor with the rest.)
            bs_we <= bq_v;
            bs_wa <= {a_cnt, bq_step};
            bs_wd <= s_bs;

            case (st)
                S_TOK: if (take) begin
                    case (tag)
                        // A picture starts, and with it its scaling
                        // matrices: none until an `SCL` token says so.
                        // The table is the residual stage's, which may
                        // be two macroblocks of the last picture behind.
                        T_SPS_DIMS: st <= (EN_SCALING != 0) ? S_SYNC : S_TOK;
                        T_SCL: begin
                            scl_we <= 1'b1;
                            scl_wa <= (data[23:22] == 2'b11)
                                      ? {1'b1, data[21], zigzag8(data[13:8])}
                                      : {1'b0, data[23:21], zigzag(data[11:8])};
                            scl_wd <= data[7:0];
                        end
                        T_MB_START: st <= S_WAIT;
                        T_MB_TYPE: begin
                            case (data[23:19])
                                5'd0:    kind <= K_I4;
                                5'd1:    kind <= K_I16;
                                5'd2:    kind <= K_PCM;
                                default: kind <= K_INT;
                            endcase
                            i16_mode <= data[14:13];
                        end
                        // (Until 10 December 2026 the modes were kept here,
                        // 64 flip-flops, and went into the descriptor.)
                        T_I4_MODE: begin
                            md_we <= 1'b1;
                            md_wa <= {a_cnt, data[7:4]};
                            md_wd <= data[3:0];
                        end
                        T_I8_MODE: if (EN_8X8 != 0) begin
                            md_we <= 1'b1;
                            md_wa <= {a_cnt, data[5:4], 2'b00};
                            md_wd <= data[3:0];
                        end
                        // The horizontal half waits for the vertical one,
                        // which follows it (`h264_mvpred`).
                        T_MV: begin
                            if (!data[18])     ;
                            else if (data[23]) has1[data[22:19]] <= (EN_B != 0);
                            else               has0[data[22:19]] <= 1'b1;
                        end
                        T_MB_CBP: begin
                            t8x8   <= (EN_8X8 != 0) && data[8];
                            c_mode <= data[7:6];
                        end
                        T_COEF_BLK: begin
                            // The last block's mask goes first — unless
                            // this is another part of the same 8x8 block.
                            if (blk_open && !cb_same) begin
                                mw_en   <= 1'b1;
                                mw_addr <= blk8 ? {half, 1'b0, blk[3:2], 2'd0} : {half, blk};
                                mw_mask <= mask[15:0];
                                mask    <= mask_next;
                                if (blk8) begin
                                    m8_b   <= blk[3:2];
                                    m8_n   <= 2'd1;
                                    m8_end <= 1'b0;
                                    st     <= S_M8;
                                end
                            end
                            blk_open <= 1'b1;
                            blk8_r   <= cb_8;
                            blk_c7_r <= cb_c7;
                            blk_zz   <= (cb_cat != 4'd3) && (cb_cat != 4'd4);
                            case (cb_cat)
                                4'd0: blk <= 5'd24;
                                4'd1: blk <= {1'b0, data[19:16]};
                                4'd2: blk <= {1'b0, data[19:16]};
                                4'd3: blk <= 5'd25;
                                4'd4: blk <= 5'd26;
                                4'd5: blk <= {3'b100, data[17:16]};
                                4'd7: blk <= {1'b0, data[17:16], 2'd0};
                                default: blk <= {3'b101, data[17:16]};
                            endcase
                            // 8.7.2.1's "contains non-zero transform
                            // coefficients": the 4x4 block's own, or the
                            // 8x8 block's for all four of its quarters.
                            if ((cb_cat == 4'd2 || cb_c7) && data[4:0] != 5'd0) begin
                                for (i = 0; i < 16; i = i + 1)
                                    if (cb_8 ? (cb_b8 == i / 4) : (data[19:16] == i))
                                        nz[i] <= 1'b1;
                            end
                        end
                        T_COEF: begin
                            cw_en   <= 1'b1;
                            cw_addr <= blk8 ? {half, 1'b0, blk[3:2], co_pos}
                                            : {half, blk, co_pos[3:0]};
                            cw_data <= data[15:0];
                            for (i = 0; i < MSKW; i = i + 1)
                                if (co_pos == i) mask[i] <= 1'b1;
                        end
                        T_PCM: begin
                            pcm_k    <= 2'd0;
                            st       <= S_PCM;
                        end
                        T_MB_END, T_ERROR: begin
                            if (in_mb) begin
                                st     <= S_TOP;
                                if (blk_open) begin
                                    mw_en   <= 1'b1;
                                    mw_addr <= blk8 ? {half, 1'b0, blk[3:2], 2'd0} : {half, blk};
                                    mw_mask <= mask[15:0];
                                    mask    <= mask_next;
                                    if (blk8) begin
                                        m8_b   <= blk[3:2];
                                        m8_n   <= 2'd1;
                                        m8_end <= 1'b1;
                                        st     <= S_M8;
                                    end
                                end
                                blk_open <= 1'b0;
                                step     <= 6'd0;
                                tmv_ra   <= {mb_x, 2'd0};
                            end
                        end
                        default: ;
                    endcase
                end

                S_SYNC: if (a_cnt == b1_cnt) begin
                    scl_clr <= 1'b1;
                    st      <= S_TOK;
                end

                // A macroblock starts when its half and its descriptor
                // slot are free; until then its first token waits.
                S_WAIT: if (room) begin
                    clr_en   <= 1'b1;
                    clr_half <= half;
                    in_mb    <= 1'b1;
                    nz       <= 16'd0;
                    blk_open <= 1'b0;
                    mask     <= {MSKW{1'b0}};
                    pcm_n    <= 9'd0;
                    t8x8     <= 1'b0;
                    c_mode   <= 2'd0;
                    i16_mode <= 2'd0;
                    addr     <= {6'd0, mb_y} * w13 + {6'd0, mb_x};
                    // No block has a vector until its `MV` comes.
                    has0 <= 16'd0;
                    has1 <= 16'd0;
                    st <= S_TOK;
                end

                S_PCM: begin
                    cw_en   <= 1'b1;
                    cw_addr <= {half, pcm_place(pcm_n)};
                    cw_data <= {8'd0, pcm_data[8 * pcm_k +: 8]};
                    pcm_n   <= pcm_n + 9'd1;
                    pcm_k   <= pcm_k + 2'd1;
                    if (pcm_k == 2'd2) st <= S_TOK;
                end

                // An 8x8 block's mask, sixteen bits a cycle: the first
                // went as its last token was taken, and the mask is
                // empty again after the fourth.
                S_M8: begin
                    mw_en   <= 1'b1;
                    mw_addr <= {half, 1'b0, m8_b, m8_n};
                    mw_mask <= mask[15:0];
                    mask    <= mask_next;
                    m8_n    <= m8_n + 2'd1;
                    if (m8_n == 2'd3) st <= m8_end ? S_TOP : S_TOK;
                end

                // The row above's entry for this column: four motion
                // vector reads, one a cycle, and the info word; then the
                // next column's first, for whether it is intra.
                S_TOP: begin
                    step   <= step + 6'd1;
                    tmv_ra <= (step == 6'd3) ? {mb_x + 7'd1, 2'd0} : {mb_x, step[1:0] + 2'd1};
                    if (step == 6'd1) t_info_q <= tmv_q[76:66];
                    if (step == 6'd5) tc_intra <= tmv_q[76];
                    if (step == 6'd5) begin
                        st   <= S_BS;
                        step <= 6'd0;
                    end
                end

                // Thirty-two segments read, and one cycle more for the
                // last to be compared.
                S_BS: begin
                    step <= step + 6'd1;
                    if (step == 6'd32) begin
                        st   <= S_DESC;
                        step <= 6'd0;
                    end
                end

                // Hand the macroblock on, and remember it for the next.
                S_DESC: begin
                    step <= step + 6'd1;
                    if (step == 6'd0) begin
                        // The descriptor: below, after the case.
                        // The row above's entries for this column become
                        // this macroblock's.
                        ul_intra  <= t_info_q[10];
                        l_intra   <= cur_intra;
                        l_qp      <= qp_dbf;
                        l_nz      <= {nz[15], nz[13], nz[7], nz[5]};
                    end
                    // Bottom row (blocks 10, 11, 14, 15) to the line buffer,
                    // right column (5, 7, 13, 15) to the left registers.
                    // (The line buffer's write: below, after the case.)
                    if (step == 6'd3) begin
                        a_cnt <= a_cnt + 3'd1;
                        in_mb <= 1'b0;
                        st    <= S_TOK;
                        step  <= 6'd0;
                    end
                end

                default: st <= S_TOK;
            endcase

            // A token's fields, each register by an enable of its own: in
            // the case on the tag each bit had a choice between itself and
            // its value too (until 10 December 2026).
            if (take && tag == T_SPS_DIMS) begin
                w_mbs <= data[18:12];
                h_mbs <= data[6:0];
            end
            if (take && tag == T_SLICE_HDR) cip <= data[15];
            if (take && tag == T_SLICE_FIRST) first_mb <= data[12:0];
            if (take && tag == T_SLICE_FIRST && data[23:0] == 24'd0) frame <= frame_idx;
            if (take && tag == T_SLICE_QP) begin
                cqp_off  <= off5(data[15:8]);
                cqp_off2 <= off5(data[7:0]);
            end
            if (take && tag == T_SLICE_DBLK) begin
                idc   <= data[23:22];
                off_a <= off5(data[15:8]);
                off_b <= off5(data[7:0]);
            end
            if (take && tag == T_MB_START) begin
                mb_x <= data[18:12];
                mb_y <= data[6:0];
            end
            if (take && tag == T_MV && !data[18]) mvx_h <= data[13:0];
            if (take && tag == T_MB_QP) qp <= data[5:0];
            if (take && tag == T_PCM) pcm_data <= data;

            // The line buffer's write and the descriptor, in S_DESC, by an
            // enable of their own: written inside the case, every bit of
            // them had a choice between itself and its value too (until
            // 10 December 2026).
            if (st == S_DESC && step < 6'd4) begin
                tmv_we <= 1'b1;
                tmv_wa <= {mb_x, step[1:0]};
                tmv_wd <= {cur_intra, qp_dbf, nz[15], nz[14], nz[11], nz[10], a_m1, a_m0};
            end
            if (st == S_DESC && step == 6'd0) begin
                d_we       <= 1'b1;
                d_idx      <= a_cnt;
                d_kind     <= kind;
                d_qp_y     <= qp;
                d_qp_cb    <= qpcb_q;
                d_qp_cr    <= qpcr_q;
                d_mb_x     <= mb_x;
                d_i16_mode <= i16_mode;
                d_c_mode   <= c_mode;
                d_avail    <= avail_q;
                d_mb_y     <= mb_y;
                d_last_col <= (mb_x + 7'd1 == w_mbs);
                d_last_row <= (mb_y + 7'd1 == h_mbs);
                d_frame    <= frame;
                d_filt     <= {idc != 2'd1,
                               (mb_y != 7'd0) && (idc != 2'd1) && !(idc == 2'd2 && !in_q[1]),
                               (mb_x != 7'd0) && (idc != 2'd1) && !(idc == 2'd2 && !in_q[0])};
                d_t8x8     <= t8x8;
                d_qps      <= {qpc_q, top_qp, l_qp, qp_dbf};
                d_off_a    <= off_a;
                d_off_b    <= off_b;
            end
        end
    end

    // The neighbours' blocks' one write port (`nbv0`, `nbv1`): S_TOP's
    // steps 1..4 take the row above's four entries as the line buffer
    // gives them, S_DESC's steps 0..3 this macroblock's right column.
    wire        nbv_wt  = (st == S_TOP) && (step != 6'd0) && (step != 6'd5);
    wire        nbv_wl  = (st == S_DESC) && (step < 6'd4);
    wire [2:0]  nbv_wa  = nbv_wl ? {1'b1, step[1:0]} : {1'b0, step[1:0] - 2'd1};
    wire [32:0] nbv_wd0 = nbv_wl ? b_m0 : tmv_q[32:0];
    wire [32:0] nbv_wd1 = nbv_wl ? b_m1 : tmv_q[65:33];
    always @(posedge clk) begin
        if (nbv_wt || nbv_wl) begin
            nbv0[nbv_wa] <= nbv_wd0;
            if (EN_B != 0) nbv1[nbv_wa] <= nbv_wd1;
        end
    end
endmodule
