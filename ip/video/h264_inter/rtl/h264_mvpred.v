// h264_mvpred — the motion vectors of ITU-T H.264 clause 8.4.1, in the
// token stream between `h264_parse` and `h264_recon`.
//
// What it does
//   Every token passes through unchanged and in order, except `MVD`,
//   which is consumed. In its place each inter macroblock gets its final
//   motion vectors: for each 4x4 block that uses list 0, in luma4x4BlkIdx
//   order, two `MV` tokens (horizontal, then vertical), then the same for
//   each block that uses list 1, all inserted **immediately before the
//   macroblock's `MB_CBP`**. A P macroblock is therefore 32 tokens of
//   list 0; a B macroblock is 32 to 64, and a block that does not use a
//   list has no token of it. Skipped and direct macroblocks get theirs
//   too, at the same place, so a consumer never has to know which vectors
//   were coded and which were derived. `docs/h264-decoder.md` has the
//   token format.
//
//   `MV` (tag 0x16):
//     [23]     list
//     [22:19]  luma4x4BlkIdx
//     [18]     component: 0 horizontal, 1 vertical
//     horizontal: [15:0]  mvLX[0], signed, quarter samples
//     vertical:   [17:13] refIdxLX, [12:0] mvLX[1], signed
//   The vertical component is 13 bits because Table A-1 bounds it to
//   [-512, +511.75] samples at every level (12 bits are enough); the
//   horizontal one can reach [-2048, +2047.75] and needs 14.
//
// The derivation, clause by clause
//   * 8.4.1.3.2 / 6.4.11.7: the neighbours A, B, C of a partition are the
//     4x4 blocks left of, above, and above-right of its top-left corner
//     (C at x + predPartWidth); C is replaced by D, above-left, when C is
//     not available. A neighbour inside the current macroblock is
//     available when its partition comes earlier in decoding order, which
//     for these four places is exactly when the block comes earlier in
//     luma4x4BlkIdx order than the partition's corner (NOTE 2 of 6.4.11.7
//     is the case that is not). One that is unavailable, or intra, or
//     does not use the list, gives mv 0 and refIdx -1.
//   * 6.4.9 / 6.4.8: a neighbouring macroblock is available when it is
//     inside the picture and in the current slice. Slices are contiguous
//     in raster order here (no ASO, no FMO), so "in the slice" is "at or
//     after the slice's first macroblock", whose position is taken from
//     the first `MB_START` after `SLICE_FIRST`.
//   * 8.4.1.3: the 16x8 and 8x16 directional rules, else the median of
//     8.4.1.3.1, with its rule that B and C both unavailable and A
//     available make B and C copies of A, and its rule that exactly one
//     matching refIdx picks that neighbour. Each list is predicted from
//     the neighbours' vectors of that list alone.
//   * 8.4.1.1: P_Skip is refIdx 0 and a zero vector when A or B is
//     unavailable or either is refIdx 0 with a zero vector; otherwise
//     the 16x16 prediction.
//   * 8.4.1.2.2, spatial direct prediction, for B_Skip, B_Direct_16x16
//     and the direct sub-macroblocks of B_8x8: each list's refIdx is the
//     smallest non-negative one of the macroblock's neighbours A, B and
//     C, both become 0 with zero vectors when neither list has one, and
//     the vector is the 16x16 prediction for that refIdx -- except that
//     it is zero, in an 8x8 whose co-located block did not move
//     (colZeroFlag), for a list whose refIdx is 0.
//
// colZeroFlag
//   Needs one bit of every reference picture per 8x8 block, with
//   direct_8x8_inference_flag 1 (which Table A-4 requires from level 3
//   up): whether the corner 4x4 block of that 8x8 was predicted with
//   refIdx 0 and a vector within +-1 of zero in both components, from
//   list 0 if the block used it and else from list 1. Four bits a
//   macroblock are written into a block RAM as each macroblock is
//   committed, at {the picture's frame slot, its address}, and read at
//   {the slot of RefPicList1[0], the address} when a macroblock of a B
//   slice starts. `frame_idx`, `col_frame`, `col_short` and `map_valid`
//   are `h264_dpb`'s, which sits *behind* this block in the stream:
//   - `frame_idx` is right for every write, because the picture's
//     `SLICE_FIRST` is held there until the slot is chosen and this
//     block's output queue is two tokens long, so no `MB_START` is taken
//     here before that; and it does not change before the next picture's
//     `SLICE_FIRST`, which follows this picture's last commit.
//   - a macroblock of a B slice waits for `map_valid`, which falls at the
//     slice's `SLICE_HDR` there and rises once its lists are final; the
//     header has left this block's queue before the slice's `SLICE_QP`
//     can enter it, so a `map_valid` seen at `MB_START` is this slice's.
//   The memory is 2^FB slots of MAX_MBS macroblocks; a larger picture's
//   addresses wrap, and its direct vectors are then wrong.
//
// Storage
//   The current macroblock's sixteen blocks per list, the left
//   macroblock's right column and six blocks of the row above
//   (above-left, the four above, above-right) are registers and
//   distributed RAM. The bottom row of every macroblock goes into a block
//   RAM line buffer, four entries a macroblock column of both lists'
//   motion, so a 1280-wide picture is 320 entries of 76 bits. The
//   above-left block of a macroblock is not read from the line buffer,
//   because the previous macroblock's bottom row has already overwritten
//   it there: it is the last of the previous macroblock's four blocks
//   above, saved before that write.
//
// What it does not do (yet)
//   Temporal direct prediction (8.4.1.2.3), which needs the co-located
//   picture's vectors and not one bit of them: a B slice with
//   direct_spatial_mv_pred_flag 0 gets the spatial vectors, which are
//   wrong for it. Direct prediction with direct_8x8_inference_flag 0,
//   whose colZeroFlag is per 4x4 block. MBAFF and field pictures
//   (frame_mbs_only_flag = 1 is what the parser accepts).
module h264_mvpred #(
    // The widest picture, in macroblocks: 80 is 1280 samples.
    parameter integer MAX_WIDTH_MBS = 80,
    // Macroblocks of a picture colZeroFlag is kept for, a power of two:
    // 4096 holds 1280x720's 3600.
    parameter integer MAX_MBS = 4096,
    // Frame index bits.
    parameter integer FB = 4
) (
    input  wire        clk,
    input  wire        rst_n,

    input  wire [31:0] in_tok,
    input  wire        in_valid,
    output wire        in_ready,

    output wire [31:0] out_tok,
    output wire        out_valid,
    input  wire        out_ready,

    // From h264_dpb, behind this block: the slot of the picture being
    // decoded, and for the passing slice, once `map_valid`, the slot of
    // RefPicList1[0] and whether that is a short-term reference.
    input  wire [FB-1:0] frame_idx,
    input  wire        map_valid,
    input  wire [FB-1:0] col_frame,
    input  wire        col_short
);
    localparam integer LB_DEPTH = 4 * MAX_WIDTH_MBS;
    localparam integer LB_AW    = $clog2(LB_DEPTH);
    localparam integer MBX_W    = $clog2(MAX_WIDTH_MBS + 1);
    localparam integer CAW      = $clog2(MAX_MBS);

    localparam [7:0] T_SPS_DIMS    = 8'h01;
    localparam [7:0] T_SLICE_HDR   = 8'h02;
    localparam [7:0] T_SLICE_FIRST = 8'h06;
    localparam [7:0] T_MB_START    = 8'h10;
    localparam [7:0] T_MB_TYPE     = 8'h11;
    localparam [7:0] T_MVD         = 8'h14;
    localparam [7:0] T_SUB_MB_TYPE = 8'h15;
    localparam [7:0] T_MV          = 8'h16;
    localparam [7:0] T_REF_IDX     = 8'h18;
    localparam [7:0] T_MB_CBP      = 8'h19;
    localparam [7:0] T_MB_END      = 8'h3F;

    localparam [2:0] S_PASS   = 3'd0;  // tokens flow
    localparam [2:0] S_LOAD   = 3'd1;  // read the row above
    localparam [2:0] S_PRED   = 3'd2;  // one partition's vector
    localparam [2:0] S_EMIT   = 3'd3;  // the MV tokens, then the held MB_CBP
    localparam [2:0] S_COMMIT = 3'd4;  // the bottom row into the line buffer
    localparam [2:0] S_DWRITE = 3'd5;  // the direct 8x8s' vectors

    reg [2:0] state;

    // A block's motion in one list: {refIdx (signed, -1 = none), mvy, mvx}.
    localparam integer MW = 38;

    // ---------------------------------------------------------------
    // Picture, slice and macroblock position
    // ---------------------------------------------------------------
    reg [MBX_W-1:0] width_mbs;
    reg [11:0]      mb_x;
    reg [11:0]      mb_y;
    reg [11:0]      first_x;
    reg [11:0]      first_y;
    reg             need_first;
    reg             sl_b;           // a B slice
    reg [CAW-1:0]   mb_addr;        // this macroblock's address
    reg [CAW-1:0]   next_addr;      // the next one's

    reg [4:0]       kind;
    reg [7:0]       sub_types;      // two bits each: 8x8, 8x4, 4x8, 4x4
    reg [3:0]       sub_direct;     // the 8x8s predicted in direct mode
    reg [5:0]       ref0 [0:3];     // refIdxL0 per mbPartIdx
    reg [5:0]       ref1 [0:3];     // refIdxL1
    reg             inter_mb;       // this macroblock gets MV tokens
    reg             emitted;        // and has had them

    // The shape of a B sub-macroblock, Table 7-18: types 1 to 3 are 8x8,
    // then 8x4 and 4x8 alternate up to 9, and 10 to 12 are 4x4.
    function [1:0] b_shape;
        input [3:0] t;
        begin
            case (t)
                4'd4, 4'd6, 4'd8:    b_shape = 2'd1;
                4'd5, 4'd7, 4'd9:    b_shape = 2'd2;
                4'd10, 4'd11, 4'd12: b_shape = 2'd3;
                default:             b_shape = 2'd0;
            endcase
        end
    endfunction

    // Availability of the neighbouring macroblocks, 6.4.9 with the slice
    // rule. "Row above is in the slice" is (mb_y - 1, x) >= (first_y,
    // first_x) in raster order.
    wire        above_row_after = (mb_y > first_y + 12'd1);
    wire        above_row_same  = (mb_y == first_y + 12'd1);
    wire        avail_a = (mb_x != 12'd0) &&
                          ((mb_y != first_y) || (mb_x > first_x));
    wire        avail_b = (mb_y != 12'd0) &&
                          (above_row_after || (above_row_same && mb_x >= first_x));
    wire        avail_c = (mb_y != 12'd0) &&
                          (mb_x + 12'd1 < {{(12-MBX_W){1'b0}}, width_mbs}) &&
                          (above_row_after || (above_row_same && mb_x + 12'd1 >= first_x));
    wire        avail_d = (mb_y != 12'd0) && (mb_x != 12'd0) &&
                          (above_row_after || (above_row_same && mb_x >= first_x + 12'd1));

    // ---------------------------------------------------------------
    // Motion storage
    // ---------------------------------------------------------------
    // The current macroblock, per list, indexed in raster order of 4x4
    // blocks (4 * row + column), which is what the neighbour arithmetic
    // wants; luma4x4BlkIdx is only the order the tokens leave in. Two
    // distributed RAMs written one block a cycle, with a bit a block
    // saying the list has a vector there: a block that was not written --
    // an intra macroblock's, or one that does not use the list -- reads
    // as "none". One read address serves the prediction, the emission and
    // the commit, which are never at once.
    localparam [MW-1:0] NONE = {6'h3F, 16'd0, 16'd0};

    reg [MW-1:0] cur0  [0:15];
    reg [MW-1:0] cur1  [0:15];
    reg          cur_we;
    reg          cur_wl;            // the list written
    reg [3:0]    cur_wa;
    reg [MW-1:0] cur_wd;
    always @(posedge clk) begin
        if (cur_we && !cur_wl) cur0[cur_wa] <= cur_wd;
        if (cur_we &&  cur_wl) cur1[cur_wa] <= cur_wd;
    end
    reg [15:0]   dec0, dec1;
    reg [3:0]    cur_ra;
    wire [MW-1:0] cur0_rd = dec0[cur_ra] ? cur0[cur_ra] : NONE;
    wire [MW-1:0] cur1_rd = dec1[cur_ra] ? cur1[cur_ra] : NONE;

    reg [MW-1:0] left0  [0:3];
    reg [MW-1:0] left1  [0:3];
    reg [MW-1:0] above0 [0:5];      // [0] above-left, [1..4] above, [5] above-right
    reg [MW-1:0] above1 [0:5];
    reg [MW-1:0] prev_above3_0;     // the previous macroblock's above[4]
    reg [MW-1:0] prev_above3_1;

    reg [2*MW-1:0] lb [0:LB_DEPTH-1];
    reg [2*MW-1:0] lb_q;
    reg [LB_AW-1:0] lb_raddr;
    reg [LB_AW-1:0] lb_waddr;
    reg [2*MW-1:0] lb_wdata;
    reg          lb_we;

    always @(posedge clk) begin
        if (lb_we) lb[lb_waddr] <= lb_wdata;
        lb_q <= lb[lb_raddr];
    end

    // colZeroFlag of every picture, four bits a macroblock.
    reg [3:0]    cz [0:(1 << (FB + CAW)) - 1];
    reg [3:0]    cz_q;
    reg [FB+CAW-1:0] cz_ra, cz_wa;
    reg [3:0]    cz_wd;
    reg          cz_we;
    always @(posedge clk) begin
        if (cz_we) cz[cz_wa] <= cz_wd;
        cz_q <= cz[cz_ra];
    end

    // ---------------------------------------------------------------
    // The partition being predicted
    // ---------------------------------------------------------------
    reg [1:0]  p_part;              // mbPartIdx
    reg [1:0]  p_sub;               // subMbPartIdx
    reg        p_skip;
    reg        p_list;              // the list
    reg        p_direct;            // the whole macroblock's neighbours (8.4.1.2.2)
    reg signed [15:0] mvd_x;
    reg signed [15:0] mvd_y;
    reg [3:0]  p_step;

    // Geometry of (p_part, p_sub) in 4x4 units: corner, width, height.
    //
    // A register, `geo`, written with the partition from the values the
    // partition is being given, not worked out from them afterwards. It
    // was worked out, and the macroblock kind's decode and the choice of
    // the sub-macroblock's shape stood in front of the neighbour lookup:
    // `p_part` and `p_direct` through the lookup into `na` to `nd` was
    // the whole decoder's latest path on both seeds routed on 4 December
    // 2026, 9.94 and 10.14 ns. Nothing `geom` reads changes while a
    // partition is predicted: `kind` and `sub_types` are written in
    // S_PASS by tokens that come before the partition's, and `p_list`,
    // which direct prediction turns over in S_PRED, is not an input.
    function [9:0] geom;            // {gx, gy, gw, gh}
        input [1:0] part;
        input [1:0] sub;
        input [4:0] knd;
        input [7:0] subs;
        reg   [1:0] st, x, y;
        reg   [2:0] w, h;
        begin
            case (part)
                2'd0: st = subs[7:6];
                2'd1: st = subs[5:4];
                2'd2: st = subs[3:2];
                default: st = subs[1:0];
            endcase
            x = 2'd0; y = 2'd0; w = 3'd4; h = 3'd4;
            if (knd == 5'd5 || knd == 5'd12) begin                      // 16x8
                y = {part[0], 1'b0}; h = 3'd2;
            end else if (knd == 5'd6 || knd == 5'd13) begin             // 8x16
                x = {part[0], 1'b0}; w = 3'd2;
            end else if (knd == 5'd7 || knd == 5'd8 || knd == 5'd14) begin  // 8x8
                x = {part[0], 1'b0};
                y = {part[1], 1'b0};
                case (st)
                    2'd0: begin w = 3'd2; h = 3'd2; end
                    2'd1: begin w = 3'd2; h = 3'd1; y = {part[1], sub[0]}; end
                    2'd2: begin w = 3'd1; h = 3'd2; x = {part[0], sub[0]}; end
                    default: begin
                        w = 3'd1; h = 3'd1;
                        x = {part[0], sub[0]};
                        y = {part[1], sub[1]};
                    end
                endcase
            end
            geom = {x, y, w, h};
        end
    endfunction
    // The whole macroblock: P_Skip and every direct prediction.
    localparam [9:0] GEO_MB = {2'd0, 2'd0, 3'd4, 3'd4};
    reg  [9:0] geo;
    wire [1:0] gx = geo[9:8];
    wire [1:0] gy = geo[7:6];
    wire [2:0] gw = geo[5:3];
    wire [2:0] gh = geo[2:0];
    wire is_16x8 = !p_direct && (kind == 5'd5 || kind == 5'd12);
    wire is_8x16 = !p_direct && (kind == 5'd6 || kind == 5'd13);

    // Steps 0..3: the neighbours A, B, C, D, one lookup a cycle through
    // one multiplexer, registered. Step 4 replaces C by D when C is not
    // available.
    reg  [2:0] q_xo, q_yo;
    always @* begin
        case (p_step[1:0])
            2'd0:    begin q_xo = {1'b0, gx};             q_yo = {1'b0, gy} + 3'd1; end  // A
            2'd1:    begin q_xo = {1'b0, gx} + 3'd1;      q_yo = {1'b0, gy};        end  // B
            2'd2:    begin q_xo = {1'b0, gx} + gw + 3'd1; q_yo = {1'b0, gy};        end  // C
            default: begin q_xo = {1'b0, gx};             q_yo = {1'b0, gy};        end  // D
        endcase
    end

    // ---------------------------------------------------------------
    // Neighbour lookup, in units of 4x4 blocks
    // ---------------------------------------------------------------
    // (xn, yn) is relative to the macroblock, -1..4 and -1..3, offset by
    // one so that both are unsigned: xo = xn + 1, yo = yn + 1. A block of
    // this macroblock is available when it is before the partition's
    // corner in luma4x4BlkIdx order, whose index is the row's and the
    // column's bits interleaved.
    wire [1:0] q_bx = q_xo[1:0] - 2'd1;
    wire [1:0] q_by = q_yo[1:0] - 2'd1;
    wire       q_earlier = ({q_by[1], q_bx[1], q_by[0], q_bx[0]} < {gy[1], gx[1], gy[0], gx[0]});
    reg  [MW:0] nb_q;               // {available, motion}
    always @* begin
        if (q_yo == 3'd0) begin
            if (q_xo == 3'd0)
                nb_q = {avail_d, !avail_d ? NONE : p_list ? above1[0] : above0[0]};
            else if (q_xo == 3'd5)
                nb_q = {avail_c, !avail_c ? NONE : p_list ? above1[5] : above0[5]};
            else
                nb_q = {avail_b, !avail_b ? NONE : p_list ? above1[q_xo] : above0[q_xo]};
        end else if (q_xo == 3'd0) begin
            nb_q = {avail_a, !avail_a ? NONE : p_list ? left1[q_by] : left0[q_by]};
        end else if (q_xo == 3'd5 || !q_earlier) begin
            nb_q = {1'b0, NONE};
        end else begin
            nb_q = {1'b1, p_list ? cur1_rd : cur0_rd};
        end
    end

    function signed [15:0] median3;
        input signed [15:0] a;
        input signed [15:0] b;
        input signed [15:0] c;
        reg   signed [15:0] lo;
        reg   signed [15:0] hi;
        begin
            lo = (a < b) ? a : b;
            hi = (a < b) ? b : a;
            median3 = (c < lo) ? lo : ((c > hi) ? hi : c);
        end
    endfunction

    reg [MW:0] na, nb, nc, nd;

    // Step 5: which neighbour predicts, 8.4.1.3, registered with the
    // median's inputs after 8.4.1.3.1's first rule. Step 6: the predictor.
    wire signed [5:0]  ra = na[37:32];
    wire signed [5:0]  rb = nb[37:32];
    wire signed [5:0]  rc = nc[37:32];
    // Direct prediction's refIdx, 8-184 to 8-186: MinPositive of the
    // three, which is the smallest as unsigned numbers, -1 being the
    // largest of those.
    wire [5:0]         r_bc  = (nb[37:32] < nc[37:32]) ? nb[37:32] : nc[37:32];
    wire [5:0]         d_min = (na[37:32] < r_bc) ? na[37:32] : r_bc;
    wire [5:0]         p_ref = p_direct ? d_min : p_skip ? 6'd0 :
                               p_list ? ref1[p_part] : ref0[p_part];
    wire               bc_gone = !nb[MW] && !nc[MW] && na[MW];
    wire signed [5:0]  rb2 = bc_gone ? ra : rb;
    wire signed [5:0]  rc2 = bc_gone ? ra : rc;
    wire               ma  = (ra  == p_ref);
    wire               mbm = (rb2 == p_ref);
    wire               mcm = (rc2 == p_ref);
    localparam [2:0] PK_MED = 3'd0, PK_A = 3'd1, PK_B = 3'd2, PK_C = 3'd3,
                     PK_B2 = 3'd4, PK_C2 = 3'd5;
    reg  [2:0]         pick;
    always @* begin
        if (is_16x8 && p_part == 2'd0 && rb == p_ref)       pick = PK_B;
        else if (is_16x8 && p_part == 2'd1 && ra == p_ref)  pick = PK_A;
        else if (is_8x16 && p_part == 2'd0 && ra == p_ref)  pick = PK_A;
        else if (is_8x16 && p_part == 2'd1 && rc == p_ref)  pick = PK_C;
        else if (ma && !mbm && !mcm)  pick = PK_A;
        else if (!ma && mbm && !mcm)  pick = PK_B2;
        else if (!ma && !mbm && mcm)  pick = PK_C2;
        else pick = PK_MED;
    end
    reg  [2:0]         pick_q;
    reg  [31:0]        mb2q, mc2q;  // B and C after the first median rule
    wire [15:0]        med_y = median3(na[31:16], mb2q[31:16], mc2q[31:16]);
    wire [15:0]        med_x = median3(na[15:0],  mb2q[15:0],  mc2q[15:0]);
    reg  [31:0]        mvp;         // {y, x}
    always @* begin
        case (pick_q)
            PK_A:    mvp = na[31:0];
            PK_B:    mvp = nb[31:0];
            PK_C:    mvp = nc[31:0];
            PK_B2:   mvp = mb2q;
            PK_C2:   mvp = mc2q;
            default: mvp = {med_y, med_x};
        endcase
    end
    reg  [31:0]        mvp_q;

    // P_Skip's zero rule, 8.4.1.1.
    wire skip_zero = !na[MW] || !nb[MW] ||
                     (ra == 6'd0 && na[31:0] == 32'd0) ||
                     (rb == 6'd0 && nb[31:0] == 32'd0);

    reg [31:0] mv_final;
    reg [1:0]  w_r, w_c;            // the block being written

    // ---------------------------------------------------------------
    // Spatial direct prediction, 8.4.1.2.2
    // ---------------------------------------------------------------
    reg  [5:0]  d_ref0, d_ref1;     // refIdxL0, refIdxL1 before the "both none" rule
    reg  [31:0] d_mv0, d_mv1;       // the predicted vectors
    reg  [1:0]  dw_q;               // the 8x8 being written
    reg         dw_l;               // its list
    reg  [1:0]  dw_b;               // its block
    wire        d_zero  = d_ref0[5] && d_ref1[5];           // directZeroPrediction
    wire [5:0]  dw_raw  = dw_l ? d_ref1 : d_ref0;
    wire [5:0]  dw_ref  = d_zero ? 6'd0 : dw_raw;
    wire        dw_use  = d_zero || !dw_raw[5];
    wire        dw_colz = col_short && cz_q[dw_q];
    wire [31:0] dw_mv   = (d_zero || (dw_ref == 6'd0 && dw_colz)) ? 32'd0 :
                          dw_l ? d_mv1 : d_mv0;
    wire        dw_on   = sub_direct[dw_q];
    wire [3:0]  dw_a    = {dw_q[1], dw_b[1], dw_q[0], dw_b[0]};

    always @* begin
        if (state == S_DWRITE) begin
            cur_we = dw_on && dw_use;
            cur_wl = dw_l;
            cur_wa = dw_a;
            cur_wd = {dw_ref, dw_mv};
        end else begin
            cur_we = (state == S_PRED) && (p_step == 4'd8);
            cur_wl = p_list;
            cur_wa = {gy + w_r, gx + w_c};
            cur_wd = {p_ref, mv_final};
        end
    end

    // ---------------------------------------------------------------
    // Emission of the MV tokens
    // ---------------------------------------------------------------
    reg [5:0]  e_cnt;               // {list, block, component}
    reg        e_fin;               // the vectors are out
    reg [31:0] held;                // the MB_CBP that waits behind them
    // luma4x4BlkIdx to raster: bits {b3, b1} are the row, {b2, b0} the column.
    wire       e_list = e_cnt[5];
    wire [3:0] e_blk = e_cnt[4:1];
    wire [3:0] e_raster = {e_blk[3], e_blk[1], e_blk[2], e_blk[0]};
    wire       e_used = e_list ? dec1[e_raster] : dec0[e_raster];
    wire [MW-1:0] e_mv = e_list ? cur1_rd : cur0_rd;
    wire [31:0] e_tok = e_cnt[0]
        ? {T_MV, e_list, e_blk, 1'b1, e_mv[36:32], e_mv[28:16]}
        : {T_MV, e_list, e_blk, 1'b0, 2'b00, e_mv[15:0]};
    // A block the list does not use is passed over, both its tokens.
    wire [6:0] e_next = e_used ? {1'b0, e_cnt} + 7'd1 : {1'b0, e_cnt[5:1], 1'b0} + 7'd2;

    // ---------------------------------------------------------------
    // The stream
    // ---------------------------------------------------------------
    // The output is a two-entry queue, so that `in_ready` is a function
    // of registers only: a stage behind this one cannot make a
    // combinational path through it to the stage in front.
    reg  [31:0] oq0, oq1;
    reg  [1:0]  oq_n;
    assign      out_tok   = oq0;
    assign      out_valid = (oq_n != 2'd0);
    wire        o_pop     = out_valid && out_ready;
    wire        out_free  = (oq_n != 2'd2);
    reg         o_push;
    reg  [31:0] o_d;
    always @(posedge clk) begin
        if (!rst_n) begin
            oq0 <= 32'd0; oq1 <= 32'd0; oq_n <= 2'd0;
        end else begin
            case ({o_push, o_pop})
                2'b10: begin
                    if (oq_n == 2'd0) oq0 <= o_d;
                    else              oq1 <= o_d;
                    oq_n <= oq_n + 2'd1;
                end
                2'b01: begin
                    oq0  <= oq1;
                    oq_n <= oq_n - 2'd1;
                end
                2'b11: begin
                    if (oq_n == 2'd1) oq0 <= o_d;
                    else begin oq0 <= oq1; oq1 <= o_d; end
                end
                default: ;
            endcase
        end
    end

    assign     in_ready = (state == S_PASS) && out_free;
    wire       take     = in_valid && in_ready;
    wire [7:0] tag      = in_tok[31:24];
    wire       passes   = !(tag == T_MVD) && !(tag == T_MB_CBP && inter_mb && !emitted);
    always @* begin
        o_push = 1'b0;
        o_d    = in_tok;
        if (state == S_PASS) begin
            o_push = take && passes;
        end else if (state == S_EMIT) begin
            o_push = out_free && (e_fin || e_used);
            o_d    = e_fin ? held : e_tok;
        end
    end

    reg [2:0]  ld_ix;               // line-buffer reads issued
    reg [3:0]  cm_ix;               // commit steps done
    // The bottom row (12..15) for the line buffer, then the right column
    // (3, 7, 11, 15) for the next macroblock's left, then block 0, the
    // last of the four corners colZeroFlag is taken from.
    wire [3:0] cm_ra = cm_ix[3] ? 4'd0 : cm_ix[2] ? {cm_ix[1:0], 2'd3} : {2'd3, cm_ix[1:0]};
    always @* begin
        case (state)
            S_EMIT:   cur_ra = e_raster;
            S_COMMIT: cur_ra = cm_ra;
            default:  cur_ra = {q_by, q_bx};
        endcase
    end
    // 8.4.1.2.2's colZeroFlag, as far as the block itself decides it:
    // refIdx 0 and a vector within one quarter sample of zero, from list
    // 0 if the block uses it, else from list 1.
    function unit;                  // -1, 0 or 1
        input [15:0] c;
        begin
            unit = (c[15:1] == 15'd0) || (c == 16'hFFFF);
        end
    endfunction
    function still;
        input [MW-1:0] v;
        begin
            still = (v[37:32] == 6'd0) && unit(v[15:0]) && unit(v[31:16]);
        end
    endfunction
    wire       cm_cz = cur0_rd[37] ? still(cur1_rd) : still(cur0_rd);
    reg  [2:0] cz_acc;              // the bits of 8x8s 1, 2 and 3
    integer    k;

    always @(posedge clk) begin
        if (!rst_n) begin
            state       <= S_PASS;
            width_mbs   <= {MBX_W{1'b0}};
            mb_x        <= 12'd0;
            mb_y        <= 12'd0;
            first_x     <= 12'd0;
            first_y     <= 12'd0;
            need_first  <= 1'b0;
            sl_b        <= 1'b0;
            mb_addr     <= {CAW{1'b0}};
            next_addr   <= {CAW{1'b0}};
            kind        <= 5'd0;
            sub_types   <= 8'd0;
            sub_direct  <= 4'd0;
            inter_mb    <= 1'b0;
            emitted     <= 1'b0;
            dec0        <= 16'd0;
            dec1        <= 16'd0;
            prev_above3_0 <= NONE;
            prev_above3_1 <= NONE;
            p_part      <= 2'd0;
            p_sub       <= 2'd0;
            p_skip      <= 1'b0;
            p_list      <= 1'b0;
            p_direct    <= 1'b0;
            geo         <= GEO_MB;
            p_step      <= 4'd0;
            w_r         <= 2'd0;
            w_c         <= 2'd0;
            mvd_x       <= 16'sd0;
            mvd_y       <= 16'sd0;
            na          <= {1'b0, NONE};
            nb          <= {1'b0, NONE};
            nc          <= {1'b0, NONE};
            nd          <= {1'b0, NONE};
            mv_final    <= 32'd0;
            mvp_q       <= 32'd0;
            mb2q        <= 32'd0;
            mc2q        <= 32'd0;
            pick_q      <= 3'd0;
            d_ref0      <= 6'd0;
            d_ref1      <= 6'd0;
            d_mv0       <= 32'd0;
            d_mv1       <= 32'd0;
            dw_q        <= 2'd0;
            dw_l        <= 1'b0;
            dw_b        <= 2'd0;
            e_cnt       <= 6'd0;
            e_fin       <= 1'b0;
            held        <= 32'd0;
            ld_ix       <= 3'd0;
            cm_ix       <= 4'd0;
            lb_we       <= 1'b0;
            lb_waddr    <= {LB_AW{1'b0}};
            lb_raddr    <= {LB_AW{1'b0}};
            lb_wdata    <= {NONE, NONE};
            cz_we       <= 1'b0;
            cz_ra       <= {(FB+CAW){1'b0}};
            cz_wa       <= {(FB+CAW){1'b0}};
            cz_wd       <= 4'd0;
            cz_acc      <= 3'd0;
            for (k = 0; k < 4; k = k + 1) begin
                left0[k] <= NONE;
                left1[k] <= NONE;
                ref0[k]  <= 6'd0;
                ref1[k]  <= 6'd0;
            end
            for (k = 0; k < 6; k = k + 1) begin
                above0[k] <= NONE;
                above1[k] <= NONE;
            end
        end else begin
            lb_we <= 1'b0;
            cz_we <= 1'b0;

            case (state)
            S_PASS: if (take) begin
                // Everything but MVD goes straight out; MB_CBP of an inter
                // macroblock waits behind the vectors.
                if (tag == T_MVD) begin
                    p_part   <= in_tok[22:21];
                    p_sub    <= in_tok[20:19];
                    p_list   <= in_tok[23];
                    p_skip   <= 1'b0;
                    p_direct <= 1'b0;
                    geo      <= geom(in_tok[22:21], in_tok[20:19], kind, sub_types);
                    if (!in_tok[18]) begin
                        mvd_x <= in_tok[15:0];
                    end else begin
                        mvd_y  <= in_tok[15:0];
                        p_step <= 4'd0;
                        state  <= S_PRED;
                    end
                end else if (tag == T_MB_CBP && inter_mb && !emitted) begin
                    held  <= in_tok;
                    e_cnt <= 6'd0;
                    e_fin <= 1'b0;
                    state <= S_EMIT;
                end

                case (tag)
                    T_SPS_DIMS:    width_mbs <= in_tok[12+MBX_W-1:12];
                    T_SLICE_HDR:   sl_b <= (in_tok[23:20] == 4'd1);
                    T_SLICE_FIRST: begin
                        need_first <= 1'b1;
                        next_addr  <= in_tok[CAW-1:0];
                    end
                    T_MB_START: begin
                        mb_x <= in_tok[23:12];
                        mb_y <= in_tok[11:0];
                        if (need_first) begin
                            first_x    <= in_tok[23:12];
                            first_y    <= in_tok[11:0];
                            need_first <= 1'b0;
                        end
                        mb_addr   <= next_addr;
                        next_addr <= next_addr + 1'b1;
                        ld_ix <= 3'd0;
                        state <= S_LOAD;
                    end
                    T_MB_TYPE: begin
                        kind     <= in_tok[23:19];
                        dec0     <= 16'd0;
                        dec1     <= 16'd0;
                        emitted  <= 1'b0;
                        inter_mb <= (in_tok[23:19] >= 5'd4) && (in_tok[23:19] <= 5'd15);
                        if (in_tok[23:19] == 5'd9) begin
                            p_part   <= 2'd0;
                            p_sub    <= 2'd0;
                            p_skip   <= 1'b1;
                            p_list   <= 1'b0;
                            p_direct <= 1'b0;
                            geo      <= GEO_MB;
                            mvd_x    <= 16'sd0;
                            mvd_y    <= 16'sd0;
                            p_step   <= 4'd0;
                            state    <= S_PRED;
                        end
                        // B_Direct_16x16 and B_Skip: all four 8x8s.
                        if (in_tok[23:19] == 5'd10 || in_tok[23:19] == 5'd15) begin
                            sub_direct <= 4'b1111;
                            p_skip     <= 1'b0;
                            p_list     <= 1'b0;
                            p_direct   <= 1'b1;
                            geo        <= GEO_MB;
                            p_step     <= 4'd0;
                            state      <= S_PRED;
                        end
                    end
                    T_SUB_MB_TYPE: begin
                        if (kind == 5'd14) begin
                            sub_types  <= {b_shape(in_tok[15:12]), b_shape(in_tok[11:8]),
                                           b_shape(in_tok[7:4]), b_shape(in_tok[3:0])};
                            sub_direct <= {in_tok[3:0] == 4'd0, in_tok[7:4] == 4'd0,
                                           in_tok[11:8] == 4'd0, in_tok[15:12] == 4'd0};
                            // The direct 8x8s have their vectors before any
                            // other is predicted from them.
                            if (in_tok[3:0] == 4'd0 || in_tok[7:4] == 4'd0 ||
                                in_tok[11:8] == 4'd0 || in_tok[15:12] == 4'd0) begin
                                p_skip   <= 1'b0;
                                p_list   <= 1'b0;
                                p_direct <= 1'b1;
                                geo      <= GEO_MB;
                                p_step   <= 4'd0;
                                state    <= S_PRED;
                            end
                        end else begin
                            sub_types <= {in_tok[13:12], in_tok[9:8],
                                          in_tok[5:4], in_tok[1:0]};
                        end
                    end
                    T_REF_IDX: begin
                        if (in_tok[23]) ref1[in_tok[22:21]] <= {1'b0, in_tok[4:0]};
                        else            ref0[in_tok[22:21]] <= {1'b0, in_tok[4:0]};
                    end
                    T_MB_END: begin
                        cm_ix <= 4'd0;
                        state <= S_COMMIT;
                    end
                    default: ;
                endcase
            end

            // Six reads: above-left comes from the previous macroblock,
            // then entries 4x .. 4x+4 of the line buffer, each landing a
            // cycle after its address. In a B slice, not before the
            // slice's lists are known: the co-located picture's bits are
            // read beside them.
            S_LOAD: if (!(ld_ix == 3'd0 && sl_b && !map_valid)) begin
                ld_ix    <= ld_ix + 3'd1;
                if (ld_ix <= 3'd4) lb_raddr <= mb_x[LB_AW-3:0] * 4 + ld_ix;
                if (ld_ix == 3'd0) begin
                    above0[0] <= prev_above3_0;
                    above1[0] <= prev_above3_1;
                    cz_ra     <= {col_frame, mb_addr};
                end
                if (ld_ix >= 3'd2) begin
                    above0[ld_ix - 3'd1] <= lb_q[MW-1:0];
                    above1[ld_ix - 3'd1] <= lb_q[2*MW-1:MW];
                end
                if (ld_ix == 3'd6) state <= S_PASS;
            end

            S_PRED: begin
                p_step <= p_step + 4'd1;
                case (p_step)
                    4'd0: na <= nb_q;
                    4'd1: nb <= nb_q;
                    4'd2: nc <= nb_q;
                    4'd3: nd <= nb_q;
                    4'd4: if (!nc[MW]) nc <= nd;
                    4'd5: begin
                        pick_q <= pick;
                        mb2q   <= bc_gone ? na[31:0] : nb[31:0];
                        mc2q   <= bc_gone ? na[31:0] : nc[31:0];
                    end
                    4'd6: mvp_q <= mvp;
                    4'd7: begin
                        if (p_skip && skip_zero) mv_final <= 32'd0;
                        else mv_final <= {mvp_q[31:16] + mvd_y, mvp_q[15:0] + mvd_x};
                        // Direct: this list's refIdx and vector are kept,
                        // and the other list's are worked out the same way.
                        if (p_direct) begin
                            if (!p_list) begin
                                d_ref0 <= d_min;
                                d_mv0  <= mvp_q;
                                p_list <= 1'b1;
                                p_step <= 4'd0;
                            end else begin
                                d_ref1 <= d_min;
                                d_mv1  <= mvp_q;
                                dw_q   <= 2'd0;
                                dw_l   <= 1'b0;
                                dw_b   <= 2'd0;
                                state  <= S_DWRITE;
                            end
                        end
                    end
                    default: begin
                        // One block a cycle, row by row.
                        if (p_list) dec1[{gy + w_r, gx + w_c}] <= 1'b1;
                        else        dec0[{gy + w_r, gx + w_c}] <= 1'b1;
                        if (w_c + 2'd1 == gw[1:0] || gw == 3'd4 && w_c == 2'd3) begin
                            w_c <= 2'd0;
                            if (w_r + 2'd1 == gh[1:0] || gh == 3'd4 && w_r == 2'd3) begin
                                w_r   <= 2'd0;
                                state <= S_PASS;
                            end else begin
                                w_r <= w_r + 2'd1;
                            end
                        end else begin
                            w_c <= w_c + 2'd1;
                        end
                        p_step <= p_step;
                    end
                endcase
            end

            // The direct 8x8s, one block of one list a cycle; an 8x8 that
            // is not direct is passed over.
            S_DWRITE: begin
                if (dw_on && dw_use) begin
                    if (dw_l) dec1[dw_a] <= 1'b1;
                    else      dec0[dw_a] <= 1'b1;
                end
                if (dw_on && !(dw_b == 2'd3 && dw_l)) begin
                    dw_b <= dw_b + 2'd1;
                    if (dw_b == 2'd3) dw_l <= 1'b1;
                end else begin
                    dw_b <= 2'd0;
                    dw_l <= 1'b0;
                    dw_q <= dw_q + 2'd1;
                    if (dw_q == 2'd3) begin
                        p_direct <= 1'b0;
                        state    <= S_PASS;
                    end
                end
            end

            // The vectors of each list in turn, then the MB_CBP they were
            // held for.
            S_EMIT: begin
                if (e_fin) begin
                    if (out_free) begin
                        emitted <= 1'b1;
                        state   <= S_PASS;
                    end
                end else if (!e_used || out_free) begin
                    e_cnt <= e_next[5:0];
                    // Past the last block, or at list 1 with nothing in it.
                    if (e_next[6] || (e_next[5] && dec1 == 16'd0)) e_fin <= 1'b1;
                end
            end

            // The bottom row goes into the line buffer, the right column
            // becomes the next macroblock's left, above[4] is kept as its
            // above-left, and the corners' colZeroFlag bits are written.
            S_COMMIT: begin
                cm_ix <= cm_ix + 4'd1;
                if (cm_ix[3:2] == 2'b00) begin
                    lb_we    <= 1'b1;
                    lb_waddr <= mb_x[LB_AW-3:0] * 4 + cm_ix[1:0];
                    lb_wdata <= {cur1_rd, cur0_rd};
                end else if (!cm_ix[3]) begin
                    left0[cm_ix[1:0]] <= cur0_rd;
                    left1[cm_ix[1:0]] <= cur1_rd;
                end
                case (cm_ix)
                    4'd0: cz_acc[1] <= cm_cz;       // block 12: 8x8 2
                    4'd3: cz_acc[2] <= cm_cz;       // block 15: 8x8 3
                    4'd4: cz_acc[0] <= cm_cz;       // block 3:  8x8 1
                    default: ;
                endcase
                if (cm_ix == 4'd8) begin
                    cz_we <= 1'b1;
                    cz_wa <= {frame_idx, mb_addr};
                    cz_wd <= {cz_acc, cm_cz};       // block 0:  8x8 0
                    prev_above3_0 <= above0[4];
                    prev_above3_1 <= above1[4];
                    state <= S_PASS;
                end
            end

            default: state <= S_PASS;
            endcase
        end
    end
endmodule
