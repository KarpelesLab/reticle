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
//   * 8.4.1.2.3, temporal direct prediction, for the same macroblocks of
//     a slice with direct_spatial_mv_pred_flag 0, an 8x8 at a time: the
//     co-located block's vector mvCol and the picture it refers to
//     (below); refIdxL0 the lowest index of list 0 naming that picture
//     (MapColToList0), or 0 when the block is intra; refIdxL1 0; then
//     mvL0 = (DistScaleFactor * mvCol + 128) >> 8 and mvL1 = mvL0 -
//     mvCol, or mvCol and 0 when RefPicList0[refIdxL0] is long-term or
//     has RefPicList1[0]'s order count. DistScaleFactor is `h264_dpb`'s,
//     its entry {refIdxL0, 0} of the slice's table, read on `dsf_addr`
//     (bit 12 of the word is "no factor"); the products are two
//     multiplications by a registered factor, a step of their own.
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
// The co-located vectors (temporal direct)
//   Per 8x8 of a picture, the corner block's motion as colZeroFlag picks
//   it -- list 0's if the block uses list 0, else list 1's -- in 32 bits:
//   whether it has any (an intra block has none), the frame slot of the
//   picture its refIdx names in the slice's list (`map_frames` or
//   `map1_frames`), and the vector, 14 bits across and 13 down as `MV`
//   carries them. A frame slot, not a refIdx, because the B slice that
//   reads it has lists of its own; a slot still names the same picture
//   then, since a picture a conforming B slice can name is one that was
//   kept. 128 bits a macroblock, written at each commit of a reference
//   picture (nal_ref_idc != 0; nothing else can be RefPicList1[0]).
//
//   It is kept for the 2^MCB reference pictures decoded last, not for
//   every slot: at 1280x720 a picture is 3 600 x 128 bits, some sixteen
//   RAMB36E1, and sixteen slots of them would be four times the part's
//   block RAM. Each reference picture takes the place of the oldest at
//   its `SLICE_FIRST` 0; `ms_of` and `ms_ok` say, per frame slot, which
//   place a picture's vectors are in and whether they still are. A
//   macroblock whose co-located picture is not among them (`col_hit`
//   low) is predicted as if the co-located block were intra and raises
//   `col_miss`, sticky, which `h264_dec` reports as `status[7]`. A
//   reference picture takes its place as it starts, so its own direct
//   macroblocks have 2^MCB - 1 earlier ones to find theirs in. With
//   MCB 1 that is enough for B pictures between two references and for
//   a pyramid of three, whose reference B picture is the co-located
//   picture of the B pictures beside it (the corpus's temporal streams
//   in `tests/ip_h264_dec.rs` say so with `status` 0). A deeper pyramid
//   needs more: with seven B pictures between references, the third
//   reference B picture's co-located picture is the P picture three
//   reference pictures back, which needs MCB 2 (worked out, not run).
//
//   Every macroblock now waits for `map_valid`, P and I slices too: the
//   vectors it commits are written with the slots of its slice's lists.
//   The argument above for a B slice's `map_valid` is the same for any
//   slice.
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
//   Direct prediction with direct_8x8_inference_flag 0, whose co-located
//   block is every 4x4 block and not the 8x8's corner (`h264_dpb` raises
//   `status[7]`). A co-located picture older than the 2^MCB reference
//   pictures decoded last (`col_miss`). MBAFF and field pictures
//   (frame_mbs_only_flag = 1 is what the parser accepts), and with them
//   the field cases of 8.4.1.2.3. *Until 4 December 2026 this began
//   with temporal direct prediction: a B slice with
//   direct_spatial_mv_pred_flag 0 got the spatial vectors.*
module h264_mvpred #(
    // The widest picture, in macroblocks: 80 is 1280 samples.
    parameter integer MAX_WIDTH_MBS = 80,
    // Macroblocks of a picture colZeroFlag is kept for, a power of two:
    // 4096 holds 1280x720's 3600.
    parameter integer MAX_MBS = 4096,
    // Frame index bits.
    parameter integer FB = 4,
    // Pictures whose vectors temporal direct prediction can read, as a
    // power of two: the 2^MCB reference pictures decoded last.
    parameter integer MCB = 1,
    // B slices, 1 by default. At 0 there is no list 1, no direct
    // prediction and no colZeroFlag or co-located memory: a P-only
    // block, whose B ports are left unread and `col_miss` low.
    // h264_parse, built the same way, refuses B slices before this sees
    // one.
    parameter integer EN_B = 1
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
    input  wire        col_short,
    // The passing slice's lists, refIdx to frame slot, and which entries
    // of list 0 name a picture; and its scale factor for {refIdxL0, 0},
    // read a cycle after the address: h264_dpb's, under `map_valid`.
    input  wire [63:0] map_frames,
    input  wire [63:0] map1_frames,
    input  wire [15:0] map_used,
    output wire [7:0]  dsf_addr,
    input  wire [12:0] dsf_data,
    // Sticky: a temporal direct macroblock's co-located picture was not
    // one of those whose vectors are kept, and its vectors are wrong.
    output reg         col_miss
);
    localparam integer LB_DEPTH = 4 * MAX_WIDTH_MBS;
    localparam integer LB_AW    = $clog2(LB_DEPTH);
    localparam integer MBX_W    = $clog2(MAX_WIDTH_MBS + 1);
    localparam integer CAW      = $clog2(MAX_MBS);

    localparam [7:0] T_SPS_DIMS    = 8'h01;
    localparam [7:0] T_SLICE_HDR   = 8'h02;
    localparam [7:0] T_SLICE_DBLK  = 8'h04;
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
    localparam [2:0] S_TDIR   = 3'd6;  // temporal direct, an 8x8 at a time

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
    reg             sl_ref;         // of a reference picture (nal_ref_idc != 0)
    reg             sl_tmp_r;       // a B slice with temporal direct prediction
    wire            sl_tmp = (EN_B != 0) && sl_tmp_r;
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
        if (cur_we &&  cur_wl && EN_B != 0) cur1[cur_wa] <= cur_wd;
    end
    reg [15:0]   dec0, dec1_r;
    wire [15:0]  dec1 = (EN_B != 0) ? dec1_r : 16'd0;
    reg [3:0]    cur_ra;
    wire [MW-1:0] cur0_rd = dec0[cur_ra] ? cur0[cur_ra] : NONE;
    wire [MW-1:0] cur1_rd = dec1[cur_ra] ? cur1[cur_ra] : NONE;

    // The neighbours, a distributed RAM a list: entries 0..5 the row
    // above (0 above-left, 1..4 above, 5 above-right), 8..11 the left
    // column. One write a cycle, as S_LOAD brings the row above in and
    // S_COMMIT keeps the right column, and one read, the neighbour
    // lookup's (or S_COMMIT's of entry 4). Until 10 December 2026 they
    // were ten registers a list behind six- and four-way choices.
    reg [MW-1:0] nbm0 [0:15];
    reg [MW-1:0] nbm1 [0:15];
    reg [MW-1:0] prev_above3_0;     // the previous macroblock's above[4]
    reg [MW-1:0] prev_above3_1;
    integer nbi;
    initial begin
        for (nbi = 0; nbi < 16; nbi = nbi + 1) begin
            nbm0[nbi] = NONE;
            nbm1[nbi] = NONE;
        end
    end

    // List 1's half only with B slices.
    localparam integer LBW = (EN_B != 0) ? 2 * MW : MW;
    reg [LBW-1:0] lb [0:LB_DEPTH-1];
    reg [LBW-1:0] lb_rd;
    reg [LB_AW-1:0] lb_raddr;
    reg [LB_AW-1:0] lb_waddr;
    reg [2*MW-1:0] lb_wdata;
    reg          lb_we;

    always @(posedge clk) begin
        if (lb_we) lb[lb_waddr] <= lb_wdata[LBW-1:0];
        lb_rd <= lb[lb_raddr];
    end
    wire [2*MW-1:0] lb_q;
    generate
        if (EN_B != 0) begin : g_lb2
            assign lb_q = lb_rd;
        end else begin : g_lb1
            assign lb_q = {NONE, lb_rd};
        end
    endgenerate

    // colZeroFlag of every picture, four bits a macroblock.
    wire [3:0]   cz_q;
    reg [FB+CAW-1:0] cz_ra, cz_wa;
    reg [3:0]    cz_wd;
    reg          cz_we;
    generate
        if (EN_B != 0) begin : g_cz
            reg [3:0] cz [0:(1 << (FB + CAW)) - 1];
            reg [3:0] cz_rd;
            always @(posedge clk) begin
                if (cz_we) cz[cz_wa] <= cz_wd;
                cz_rd <= cz[cz_ra];
            end
            assign cz_q = cz_rd;
        end else begin : g_no_cz
            assign cz_q = 4'd0;
        end
    endgenerate

    // The co-located vectors of the 2^MCB reference pictures decoded
    // last, for temporal direct prediction: per macroblock, per 8x8, the
    // corner block's motion of 8.4.1.2.1 -- list 0's if the block uses
    // it, else list 1's -- as {used, the frame slot its reference names,
    // mvCol x (14 bits), mvCol y (13 bits)}; "used" 0 is intra. 8x8 0 is
    // in bits 31:0. `ms_of` says which of them a frame slot's picture
    // is in, and `ms_ok` whether it is still there.
    localparam integer CW = 32;
    wire [4*CW-1:0] cmv_q;
    reg [MCB+CAW-1:0] cmv_ra, cmv_wa;
    reg [4*CW-1:0] cmv_wd;
    reg          cmv_we;
    generate
        if (EN_B != 0) begin : g_cmv
            reg [4*CW-1:0] cmv [0:(1 << (MCB + CAW)) - 1];
            reg [4*CW-1:0] cmv_rd;
            always @(posedge clk) begin
                if (cmv_we) cmv[cmv_wa] <= cmv_wd;
                cmv_rd <= cmv[cmv_ra];
            end
            assign cmv_q = cmv_rd;
        end else begin : g_no_cmv
            assign cmv_q = {(4*CW){1'b0}};
        end
    endgenerate
    reg [MCB-1:0] ms_of [0:15];
    reg [15:0]   ms_ok;
    reg [MCB-1:0] ms_cur;           // the picture being decoded's
    reg [MCB-1:0] ms_nxt;           // the next reference picture's
    reg          pic_ref;           // the picture being decoded is a reference
    reg          col_hit;           // RefPicList1[0]'s vectors are kept

    // ---------------------------------------------------------------
    // The partition being predicted
    // ---------------------------------------------------------------
    reg [1:0]  p_part;              // mbPartIdx
    reg [1:0]  p_sub;               // subMbPartIdx
    reg        p_skip;
    reg        p_list_r;            // the list
    reg        p_direct_r;          // the whole macroblock's neighbours (8.4.1.2.2)
    wire       p_list   = (EN_B != 0) && p_list_r;
    wire       p_direct = (EN_B != 0) && p_direct_r;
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
    wire [3:0]  nb_ra  = (state == S_COMMIT) ? 4'd4 :
                         (q_yo == 3'd0) ? {1'b0, q_xo} : {2'b10, q_by};
    wire [MW-1:0] nb_rd0 = nbm0[nb_ra];
    wire [MW-1:0] nb_rd1 = nbm1[nb_ra];
    wire [MW-1:0] nb_rd  = p_list ? nb_rd1 : nb_rd0;
    always @* begin
        if (q_yo == 3'd0) begin
            if (q_xo == 3'd0)
                nb_q = {avail_d, !avail_d ? NONE : nb_rd};
            else if (q_xo == 3'd5)
                nb_q = {avail_c, !avail_c ? NONE : nb_rd};
            else
                nb_q = {avail_b, !avail_b ? NONE : nb_rd};
        end else if (q_xo == 3'd0) begin
            nb_q = {avail_a, !avail_a ? NONE : nb_rd};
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

    // ---------------------------------------------------------------
    // Temporal direct prediction, 8.4.1.2.3
    // ---------------------------------------------------------------
    // Per direct 8x8 tq, in steps: 0 the co-located block's entry, its
    // reference found in list 0 (MapColToList0: the lowest index naming
    // that frame slot) and the scale factor's address; 1 the factor;
    // 2 the products; 3 mvL0; 4 mvL1; 5 to 12 the four blocks of list 0
    // and then of list 1.
    reg  [1:0]  tq;
    reg  [3:0]  t_step;
    reg  [3:0]  t_ref0;             // refIdxL0
    reg  signed [13:0] t_mx;        // mvCol, as the memory holds it
    reg  signed [12:0] t_my;
    reg  signed [10:0] t_dsf;
    reg         t_plain;            // no factor: mvL0 = mvCol, mvL1 = 0
    reg  signed [24:0] t_px;        // DistScaleFactor * mvCol
    reg  signed [23:0] t_py;
    reg  [3:0]  dsf_ref;            // refIdxL0 of the factor read; refIdxL1 is 0
    assign      dsf_addr = {dsf_ref, 4'd0};
    wire [15:0] t_mx16 = {{2{t_mx[13]}}, t_mx};
    wire [15:0] t_my16 = {{3{t_my[12]}}, t_my};
    wire [CW-1:0] t_e = cmv_q[tq * CW +: CW];
    wire        t_used = col_hit && t_e[31];
    // MapColToList0: the lowest index of list 0 naming the frame slot.
    wire [15:0] t_hit;
    genvar      gi;
    generate
        for (gi = 0; gi < 16; gi = gi + 1) begin : col_map
            assign t_hit[gi] = map_used[gi] && (map_frames[4 * gi +: 4] == t_e[30:27]);
        end
    endgenerate
    function [3:0] lowest16;
        input [15:0] h;
        reg   [3:0]  k;
        integer      m;
        begin
            lowest16 = 4'd0;
            k = 4'd15;
            for (m = 0; m < 16; m = m + 1) begin
                if (h[k]) lowest16 = k;
                k = k - 4'd1;
            end
        end
    endfunction
    wire [3:0]  t_find = lowest16(t_hit);
    // The products, every cycle, with no reset and no enable: step 2 is
    // the cycle their operands have been still for, and step 3 reads
    // them. The flow maps each to a DSP48E1.
    always @(posedge clk) begin
        t_px <= t_dsf * t_mx;
        t_py <= t_dsf * t_my;
    end
    // (DistScaleFactor * mvCol + 128) >> 8, to the 16 bits a vector has.
    wire signed [24:0] t_px_r = t_px + 25'sd128;
    wire signed [23:0] t_py_r = t_py + 24'sd128;
    wire [2:0]  t_w   = t_step[2:0] - 3'd5;     // steps 5..12: {list, block}
    wire        t_wl  = (t_step >= 4'd9);
    wire [1:0]  t_wb  = t_w[1:0];
    wire        t_wr  = (state == S_TDIR) && (t_step >= 4'd5);

    // The co-located entry of a corner block being committed: list 0's
    // motion if it uses list 0, else list 1's, with its reference as the
    // frame slot the slice's list names.
    wire        ce_l1   = cur0_rd[37];
    wire [MW-1:0] ce_v  = ce_l1 ? cur1_rd : cur0_rd;
    wire [3:0]  ce_slot = ce_l1 ? map1_frames[4 * ce_v[35:32] +: 4]
                                : map_frames[4 * ce_v[35:32] +: 4];
    wire [CW-1:0] ce    = {~ce_v[37], ce_slot, ce_v[13:0], ce_v[28:16]};
    reg  [3*CW-1:0] ce_acc;         // 8x8s 1, 2 and 3

    always @* begin
        if (EN_B != 0 && state == S_TDIR) begin
            cur_we = t_wr && sub_direct[tq];
            cur_wl = t_wl;
            cur_wa = {tq[1], t_wb[1], tq[0], t_wb[0]};
            cur_wd = t_wl ? {6'd0, d_mv1} : {2'b00, t_ref0, d_mv0};
        end else if (EN_B != 0 && state == S_DWRITE) begin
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
            sl_ref      <= 1'b0;
            sl_tmp_r    <= 1'b0;
            ms_ok       <= 16'd0;
            ms_cur      <= {MCB{1'b0}};
            ms_nxt      <= {MCB{1'b0}};
            pic_ref     <= 1'b0;
            col_hit     <= 1'b0;
            col_miss    <= 1'b0;
            cmv_we      <= 1'b0;
            cmv_ra      <= {(MCB+CAW){1'b0}};
            cmv_wa      <= {(MCB+CAW){1'b0}};
            cmv_wd      <= {(4*CW){1'b0}};
            ce_acc      <= {(3*CW){1'b0}};
            dsf_ref     <= 4'd0;
            tq          <= 2'd0;
            t_step      <= 4'd0;
            t_ref0      <= 4'd0;
            t_mx        <= 14'sd0;
            t_my        <= 13'sd0;
            t_dsf       <= 11'sd0;
            t_plain     <= 1'b0;
            mb_addr     <= {CAW{1'b0}};
            next_addr   <= {CAW{1'b0}};
            kind        <= 5'd0;
            sub_types   <= 8'd0;
            sub_direct  <= 4'd0;
            inter_mb    <= 1'b0;
            emitted     <= 1'b0;
            dec0        <= 16'd0;
            dec1_r      <= 16'd0;
            prev_above3_0 <= NONE;
            prev_above3_1 <= NONE;
            p_part      <= 2'd0;
            p_sub       <= 2'd0;
            p_skip      <= 1'b0;
            p_list_r    <= 1'b0;
            p_direct_r  <= 1'b0;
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
                ref0[k]  <= 6'd0;
                ref1[k]  <= 6'd0;
            end
            for (k = 0; k < 16; k = k + 1) ms_of[k] <= {MCB{1'b0}};
        end else begin
            lb_we  <= 1'b0;
            cz_we  <= 1'b0;
            cmv_we <= 1'b0;

            case (state)
            S_PASS: if (take) begin
                // Everything but MVD goes straight out; MB_CBP of an inter
                // macroblock waits behind the vectors.
                if (tag == T_MVD) begin
                    p_part   <= in_tok[22:21];
                    p_sub    <= in_tok[20:19];
                    p_list_r <= in_tok[23];
                    p_skip   <= 1'b0;
                    p_direct_r <= 1'b0;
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
                    T_SLICE_HDR: begin
                        sl_b   <= (in_tok[23:20] == 4'd1);
                        sl_ref <= (in_tok[18:17] != 2'd0);
                        sl_tmp_r <= 1'b0;
                    end
                    T_SLICE_DBLK:  sl_tmp_r <= sl_b && !in_tok[21];
                    T_SLICE_FIRST: begin
                        need_first <= 1'b1;
                        next_addr  <= in_tok[CAW-1:0];
                        // A picture starts. A reference picture's vectors
                        // go where the oldest kept ones were.
                        if (in_tok[23:0] == 24'd0) begin
                            pic_ref <= sl_ref;
                            if (sl_ref) begin
                                ms_cur <= ms_nxt;
                                ms_nxt <= ms_nxt + 1'b1;
                                for (k = 0; k < 16; k = k + 1)
                                    if (ms_of[k] == ms_nxt) ms_ok[k] <= 1'b0;
                            end
                        end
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
                        dec1_r     <= 16'd0;
                        emitted  <= 1'b0;
                        inter_mb <= (in_tok[23:19] >= 5'd4) &&
                                    (in_tok[23:19] <= ((EN_B != 0) ? 5'd15 : 5'd9));
                        if (in_tok[23:19] == 5'd9) begin
                            p_part   <= 2'd0;
                            p_sub    <= 2'd0;
                            p_skip   <= 1'b1;
                            p_list_r   <= 1'b0;
                            p_direct_r <= 1'b0;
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
                            p_list_r     <= 1'b0;
                            p_direct_r   <= 1'b1;
                            geo        <= GEO_MB;
                            p_step     <= 4'd0;
                            tq         <= 2'd0;
                            t_step     <= 4'd0;
                            state      <= sl_tmp ? S_TDIR : S_PRED;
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
                                p_list_r   <= 1'b0;
                                p_direct_r <= 1'b1;
                                geo      <= GEO_MB;
                                p_step   <= 4'd0;
                                tq       <= 2'd0;
                                t_step   <= 4'd0;
                                state    <= sl_tmp ? S_TDIR : S_PRED;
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
            // cycle after its address. Not before the slice's lists are
            // known: the co-located picture's bits and vectors are read
            // beside them, and this macroblock's are written with the
            // frame slots the lists name.
            S_LOAD: if (!(ld_ix == 3'd0 && !map_valid)) begin
                ld_ix    <= ld_ix + 3'd1;
                if (ld_ix <= 3'd4) lb_raddr <= mb_x[LB_AW-3:0] * 4 + ld_ix;
                if (ld_ix == 3'd0) begin
                    cz_ra     <= {col_frame, mb_addr};
                    cmv_ra    <= {ms_of[col_frame], mb_addr};
                    col_hit   <= ms_ok[col_frame];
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
                                p_list_r <= 1'b1;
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
                        if (p_list) dec1_r[{gy + w_r, gx + w_c}] <= 1'b1;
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
            S_DWRITE: if (EN_B != 0) begin
                if (dw_on && dw_use) begin
                    if (dw_l) dec1_r[dw_a] <= 1'b1;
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
                        p_direct_r <= 1'b0;
                        state    <= S_PASS;
                    end
                end
            end

            // Temporal direct: each direct 8x8 in turn.
            S_TDIR: if (EN_B != 0) begin
                t_step <= t_step + 4'd1;
                case (t_step)
                    4'd0: begin
                        if (!sub_direct[tq]) t_step <= 4'd12;
                        // refIdxCol < 0 (intra): refIdxL0 0, mvCol 0.
                        t_ref0   <= t_used ? t_find : 4'd0;
                        t_mx     <= t_used ? t_e[26:13] : 14'sd0;
                        t_my     <= t_used ? t_e[12:0] : 13'sd0;
                        dsf_ref  <= t_used ? t_find : 4'd0;
                        if (sub_direct[tq] && !col_hit) col_miss <= 1'b1;
                    end
                    4'd1: begin
                        t_dsf   <= dsf_data[10:0];
                        t_plain <= dsf_data[12];
                    end
                    4'd3: d_mv0 <= t_plain ? {t_my16, t_mx16} : {t_py_r[23:8], t_px_r[23:8]};
                    4'd4: d_mv1 <= t_plain ? 32'd0 : {d_mv0[31:16] - t_my16, d_mv0[15:0] - t_mx16};
                    4'd12: begin
                        t_step <= 4'd0;
                        tq     <= tq + 2'd1;
                        if (tq == 2'd3) begin
                            p_direct_r <= 1'b0;
                            state    <= S_PASS;
                        end
                    end
                    default: ;
                endcase
                if (t_wr && sub_direct[tq]) begin
                    if (t_wl) dec1_r[{tq[1], t_wb[1], tq[0], t_wb[0]}] <= 1'b1;
                    else      dec0[{tq[1], t_wb[1], tq[0], t_wb[0]}] <= 1'b1;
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
                end
                case (cm_ix)
                    4'd0: begin                     // block 12: 8x8 2
                        cz_acc[1] <= cm_cz;
                        ce_acc[CW +: CW] <= ce;
                    end
                    4'd3: begin                     // block 15: 8x8 3
                        cz_acc[2] <= cm_cz;
                        ce_acc[2 * CW +: CW] <= ce;
                    end
                    4'd4: begin                     // block 3:  8x8 1
                        cz_acc[0] <= cm_cz;
                        ce_acc[0 +: CW] <= ce;
                    end
                    default: ;
                endcase
                if (cm_ix == 4'd8) begin
                    cz_we <= 1'b1;
                    cz_wa <= {frame_idx, mb_addr};
                    cz_wd <= {cz_acc, cm_cz};       // block 0:  8x8 0
                    if (pic_ref) begin
                        cmv_we <= 1'b1;
                        cmv_wa <= {ms_cur, mb_addr};
                        cmv_wd <= {ce_acc, ce};
                        ms_of[frame_idx] <= ms_cur;
                        ms_ok[frame_idx] <= 1'b1;
                    end
                    prev_above3_0 <= nb_rd0;   // entry 4: nb_ra in S_COMMIT
                    prev_above3_1 <= nb_rd1;
                    state <= S_PASS;
                end
            end

            default: state <= S_PASS;
            endcase
        end
    end

    // The neighbours' one write port (`nbm0`, `nbm1`): S_LOAD's entries
    // 0 (the previous macroblock's above[4]) and 1..5 (the line buffer's,
    // each a cycle after its address), and S_COMMIT's left column.
    wire          ld_go  = (state == S_LOAD) && !(ld_ix == 3'd0 && !map_valid);
    wire          nb_wl  = ld_go && (ld_ix == 3'd0 || ld_ix >= 3'd2);
    wire          nb_wc  = (state == S_COMMIT) && (cm_ix[3:2] == 2'b01);
    wire [3:0]    nb_wa  = nb_wc ? {2'b10, cm_ix[1:0]} : (ld_ix == 3'd0) ? 4'd0 : {1'b0, ld_ix - 3'd1};
    wire [MW-1:0] nb_wd0 = nb_wc ? cur0_rd : (ld_ix == 3'd0) ? prev_above3_0 : lb_q[MW-1:0];
    wire [MW-1:0] nb_wd1 = nb_wc ? cur1_rd : (ld_ix == 3'd0) ? prev_above3_1 : lb_q[2*MW-1:MW];
    always @(posedge clk) begin
        if (nb_wl || nb_wc) begin
            nbm0[nb_wa] <= nb_wd0;
            if (EN_B != 0) nbm1[nb_wa] <= nb_wd1;
        end
    end
endmodule
