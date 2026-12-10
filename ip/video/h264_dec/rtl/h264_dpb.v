// h264_dpb — the decoded picture buffer manager of the H.264 decoder:
// which SDRAM frame slot each picture is written to, which slot every
// ref_idx of a slice names, which pictures stay as references, and which
// frame a display shows next.
//
// What it does
//   It sits in the token stream behind `h264_mvpred`, directly in front
//   of the fork to `h264_recon` and `h264_inter`. Every token passes
//   through unchanged and in order; the slice-level tokens the parser
//   surfaces for this block are read on the way:
//
//   * 8.2.1, picture order count, for all three pic_order_cnt_types, frames
//     only: for type 0, PicOrderCntMsb from `SLICE_POC`'s pic_order_cnt_lsb
//     and the previous reference picture's; for types 1 and 2, FrameNumOffset
//     from frame_num; the special case after memory_management_control_
//     operation 5; and for type 1 (8.2.1.2) the expected count from the
//     `SPS_POC1` tokens' offset cycle, a serial divide and multiply.
//   * 8.2.4.1 and 8.2.4.2.1, the initial list 0 of a P slice: the
//     short-term references by descending PicNum (FrameNumWrap, for
//     frames), then the long-term ones by ascending LongTermPicNum, cut
//     to num_ref_idx_l0_active.
//   * 8.2.4.2.3, the two initial lists of a B slice: the short-term
//     references by PicOrderCnt, those before the current picture going
//     down and those after it going up, list 0 starting with the first
//     kind and list 1 with the second; then the long-term ones; and list
//     1's first two entries exchanged when the two lists, before they are
//     cut to their active lengths, are the same and longer than one.
//   * 8.2.4.3, list modification: each `RPLM` operation of either list,
//     with the picNumLXPred arithmetic modulo MaxPicNum, the insertion and
//     the removal of the later duplicate.
//   * 8.4.1.2.3 and 8.4.2.3.1, DistScaleFactor: for a B slice, by
//     refIdxL0 and refIdxL1, from the order counts of the two pictures
//     and the current one -- what implicit weights and temporal direct
//     vectors are made of. See "The scale factors".
//   * 8.2.5, marking, once the picture is decoded: the sliding window
//     (8.2.5.3), every memory_management_control_operation 1..6
//     (8.2.5.4), an IDR picture's long_term_reference_flag (8.2.5.1).
//   * C.4.5.3, output by "bumping": the picture with the smallest
//     picture order count leaves when the buffer is full, when more
//     pictures wait than `reorder_max` allows, before an IDR picture or
//     an operation 5, and on `flush`.
//
// A picture, step by step
//   SLICE_FIRST 0   the token is held while a slot is found: one that is
//                   not a reference, not waiting for output and not with
//                   the display. `frame_idx` then names it until the next
//                   picture's. An IDR picture's first slice unmarks every
//                   reference first, so their slots can be had.
//   SLICE_REF       (frame_num, num_ref_idx_l0_active) the picture order
//                   count, on the picture's first slice; for a P slice the
//                   initial list, a scan of the sixteen slots per entry.
//   RPLM            one modification each, before the next token is taken.
//   DRPM, MMCO      kept, from the first slice, until the picture is done.
//   SLICE_QP        the lists are final: `map_valid` rises with them on
//                   `map_frames` and `map1_frames`, which is what
//                   `h264_inter` waits for at this token. In a B slice
//                   the scale factors are worked out first.
//   MV              the vertical half carries refIdxLX; `out_tok_pic` is
//                   the same token with the slot the index names in its
//                   list in place of it, so that `h264_recon` compares
//                   pictures and not indices when it derives boundary
//                   strengths (8.7.2.1).
//   PIC_END         passes, and nothing more is taken until `pic_done`
//                   says the picture's last burst is in SDRAM. Then the
//                   marking, the picture's own entry, and the bumping.
//   So no token of picture n + 1 reaches `h264_inter` before picture n is
//   whole in memory, and no picture is handed to the display before it is.
//
// The display
//   `disp_valid` with `disp_frame` and `disp_poc`: the next picture in
//   output order. Once taken (`disp_ready`) the slot belongs to the
//   display until it gives it back with `rel_valid` and `rel_frame`; a
//   display that keeps showing a frame keeps its slot. Releasing a frame
//   in the cycle it is handed over means it was never kept.
//
// The slots
//   NSLOT of them, at most sixteen (the frame index is four bits in
//   `h264_recon` and `h264_inter`). The buffer of C.4.5.3 is
//   min(MaxDpbFrames, NSLOT - 2) frames: MaxDpbFrames is Table A-1's
//   MaxDpbMbs for level_idc over the picture's size in macroblocks, at
//   most 16, and two slots are kept for the picture being decoded and
//   the one on screen. The VUI is not parsed, so max_dec_frame_buffering
//   and max_num_reorder_frames are not known: `reorder_max` stands in for
//   the second (16 or more means "not known", and the buffer's fullness
//   alone decides). pic_order_cnt_type 2 needs neither: its output order
//   is its decoding order (8.2.1.3), and every picture is output as soon
//   as it is decoded.
//
// The scale factors
//   `iw_data` is the entry `iw_addr` = {refIdxL0, refIdxL1} of a table
//   made at each B slice's `SLICE_QP`, before `map_valid`:
//     [10:0] DistScaleFactor (8-197 and 8-201 with 8-202), signed;
//     [11]   RefPicList1[refIdxL1] is a long-term picture;
//     [12]   RefPicList0[refIdxL0] is one, or the two pictures have the
//            same order count -- no factor exists, and [10:0] is zero.
//   With weighted_bipred_idc 2 every pair of entries the slice may name
//   has its entry; otherwise only refIdxL1 0 does, which is all temporal
//   direct prediction asks for. A pair is some thirty cycles: two reads
//   of the slots' order counts, a fifteen-step division for tx and an
//   eight-step multiplication by tb.
//   The table is the passing slice's. A reader behind this block must
//   have finished with a slice before it lets the next one's `SLICE_QP`
//   be taken here: `h264_inter` drains at the `SLICE_HDR` in front of it.
//   It has two read ports: `iw_*` for h264_inter's implicit weights and
//   `dsf_*` for h264_mvpred's temporal direct vectors, which in front of
//   this block reads only {refIdxL0, 0} while its macroblock waits, and
//   is done with a slice before that slice's last token reaches here.
//
// What it does not do
//   * Nothing here depends on how a B slice's direct vectors are made,
//     but `h264_mvpred` keeps the co-located motion an 8x8 only: a B
//     slice of a sequence with direct_8x8_inference_flag 0 raises
//     `status[7]` here, because nothing else says its direct macroblocks
//     are wrong; so does `col_miss`, h264_mvpred's word that a temporal
//     direct macroblock's co-located vectors were not kept. (Until 3
//     December 2026 every B slice raised it; until 4 December every one
//     with direct_spatial_mv_pred_flag 0.)
//   * Explicit weighted prediction is `h264_inter`'s, and it does it now
//     (8.4.2.3.2, P slices). Until it did, a P slice whose PPS sets
//     weighted_pred_flag raised `status[7]` here, because nothing else
//     said the samples were wrong; it no longer does.
//   * Gaps in frame_num (8.2.5.2): `status[1]`, and no frame is invented.
//   * Fields and MBAFF, which the parser refuses.
//   * Errors: an `ERROR` token raises `status[0]`. A picture that loses a
//     slice never ends, here as in `h264_recon`.
//
// `status` is sticky until reset:
//   [0] an `ERROR` token passed            [4] more than 32 MMCOs in a slice
//   [1] a gap in frame_num                 [5] the stream needs a tool this
//                                              build left out, or a PPS id
//                                              it keeps none for (`ERROR` 7)
//   [2] an RPLM or MMCO named a picture    [6] a picture was output early,
//       that is not a reference                to free a slot
//   [3] no slot can ever be freed          [7] a B slice whose direct
//                                              prediction is not built, or
//                                              `col_miss`: the picture is
//                                              not decoded right
module h264_dpb #(
    // Frame slots this decoder may use, 3 to 16.
    parameter integer NSLOT = 16,
    // B slices, 1 by default. At 0 nothing of list 1, the initial lists
    // by order count, RefPicList1[0] or the scale factors is built: the
    // outputs that carry them are constant, and a B slice header is taken
    // as a P one would be (h264_parse, built the same way, refuses B
    // slices before this sees one).
    parameter integer EN_B = 1,
    // pic_order_cnt_type 1, 1 by default. At 0 its order count (the
    // SPS_POC1 parameters, the serial divide and multiply, the expected
    // count) is not built and SPS_POC1 tokens are dropped unread:
    // h264_parse, built the same way, refuses a slice whose SPS has type
    // 1 before this sees one (10 December 2026).
    parameter integer EN_POC1 = 1
) (
    input  wire        clk,
    input  wire        rst_n,

    // The token stream, from h264_mvpred.
    input  wire [31:0] in_tok,
    input  wire        in_valid,
    output wire        in_ready,

    // To the fork: `out_tok` is the stream as it came, for h264_inter;
    // `out_tok_pic` has each vertical MV's refIdx replaced by the frame
    // slot it names, for h264_recon. One handshake for both.
    output wire [31:0] out_tok,
    output wire [31:0] out_tok_pic,
    output wire        out_valid,
    input  wire        out_ready,

    // h264_recon: where the picture goes, and when it is all there.
    output wire [3:0]  frame_idx,
    input  wire        pic_done,

    // h264_inter: refIdxL0 -> frame slot, refIdxL0 0 in bits 3:0, and
    // which entries name a picture at all; the same for list 1.
    output wire [63:0] map_frames,
    output wire [15:0] map_used,
    output wire [63:0] map1_frames,
    output wire [15:0] map1_used,
    output reg         map_valid,

    // RefPicList1[0], the co-located picture of direct prediction: its
    // slot, and whether it is a short-term reference (8.4.1.2.2).
    output wire [3:0]  col_frame,
    output wire        col_short,

    // The scale factors of the passing B slice, by {refIdxL0, refIdxL1}:
    // a read port for h264_inter's implicit weights and one for
    // h264_mvpred's temporal direct vectors.
    input  wire [7:0]  iw_addr,
    output wire [12:0] iw_data,
    input  wire [7:0]  dsf_addr,
    output wire [12:0] dsf_data,

    // From h264_mvpred: a temporal direct macroblock whose co-located
    // vectors were not kept (status[7]).
    input  wire        col_miss,

    // Output order.
    input  wire [4:0]  reorder_max,
    input  wire        flush,
    output reg         disp_valid,
    input  wire        disp_ready,
    output reg  [3:0]  disp_frame,
    output reg  [31:0] disp_poc,
    input  wire        rel_valid,
    input  wire [3:0]  rel_frame,

    output reg  [7:0]  status
);
    localparam [7:0] T_SPS_DIMS    = 8'h01;
    localparam [7:0] T_SLICE_HDR   = 8'h02;
    localparam [7:0] T_SLICE_QP    = 8'h03;
    localparam [7:0] T_SLICE_DBLK  = 8'h04;
    localparam [7:0] T_SLICE_REF   = 8'h05;
    localparam [7:0] T_SLICE_FIRST = 8'h06;
    localparam [7:0] T_SPS_INFO    = 8'h07;
    localparam [7:0] T_SPS_POC     = 8'h08;
    localparam [7:0] T_SPS_POC1    = 8'h1A;
    localparam [7:0] T_SLICE_POC   = 8'h0A;
    localparam [7:0] T_RPLM        = 8'h0B;
    localparam [7:0] T_DRPM        = 8'h0E;
    localparam [7:0] T_MMCO        = 8'h0F;
    localparam [7:0] T_MV          = 8'h16;
    localparam [7:0] T_PIC_END     = 8'h41;
    localparam [7:0] T_ERROR       = 8'h7F;

    // The slots that exist.
    localparam [15:0] SLOTS = (NSLOT >= 16) ? 16'hFFFF : ((16'd1 << NSLOT) - 16'd1);
    // The most frames the buffer of C.4.5.3 may hold here.
    localparam [4:0]  DPB_CAP = NSLOT - 2;

    // -----------------------------------------------------------------
    // States
    // -----------------------------------------------------------------
    localparam [5:0]
        S_IDLE    = 6'd0,   // taking tokens
        S_PUSH    = 6'd1,   // the held token goes on
        S_AL_DIV  = 6'd2,   // MaxDpbFrames: MaxDpbMbs / PicSizeInMbs
        S_AL_FIND = 6'd3,   // a free slot
        S_POC1    = 6'd4,   // PicOrderCntMsb or FrameNumOffset
        S_POC2    = 6'd5,   // TopFieldOrderCnt, or FrameNumOffset + frame_num
        S_POC3    = 6'd23,  // PicOrderCnt
        S_LI_SCAN = 6'd6,   // initial list: the next entry, over the slots
        S_LI_NEXT = 6'd7,
        S_RP_PRE1 = 6'd8,   // modification: picNumLXPred -/+ the difference
        S_RP_PRE2 = 6'd9,   //   picNumLXNoWrap, modulo MaxPicNum
        S_RP_PRE3 = 6'd24,  //   picNumLX
        S_RP_SCAN = 6'd10,  //   the picture it names
        S_RP_INS  = 6'd11,  //   was it found
        S_RP_COMP = 6'd12,  //   remove the later duplicate
        S_RP_SHFT = 6'd41,  //   move the entries up, one a cycle, and insert
        S_PE_WAIT = 6'd13,  // PIC_END: until the picture is in memory
        S_PE_IDR  = 6'd14,
        S_MM_NEXT = 6'd15,  // marking: the next operation
        S_MM_SCAN = 6'd16,  //   over the slots
        S_SW_SCAN = 6'd17,  // sliding window: the smallest FrameNumWrap
        S_SW_DO   = 6'd18,
        S_STORE   = 6'd19,  // the picture's own entry
        S_BP_CHK  = 6'd20,  // bumping: is one due
        S_BP_SCAN = 6'd21,  //   the smallest picture order count waiting
        S_BP_OUT  = 6'd22,  //   to the display
        S_LB_INIT = 6'd25,  // a B slice's lists: from the picture's order count
        S_LB_CNT  = 6'd26,  //   the short-term references before and after it
        S_LI_DONE = 6'd27,  // a list is built: the next, or the exchange
        S_DS_NEXT = 6'd28,  // scale factors: the next pair of entries
        S_DS_P0   = 6'd29,  //   the order count of list 0's
        S_DS_P1   = 6'd30,  //   and of list 1's: tb and td
        S_DS_DIV0 = 6'd31,
        S_DS_DIV  = 6'd32,  //   tx = (16384 + |td / 2|) / td
        S_DS_MUL  = 6'd33,  //   tb * tx
        S_DS_FIN  = 6'd34,  //   (.. + 32) >> 6, clipped
        S_DS_WR   = 6'd35,
        // pic_order_cnt_type 1 (8.2.1.2): expectedPicOrderCnt, frames
        S_P1_ABS  = 6'd36,  // absFrameNum, then absFrameNum - 1
        S_P1_DIV  = 6'd37,  // picOrderCntCycleCnt, frameNumInPicOrderCntCycle
        S_P1_MUL0 = 6'd38,
        S_P1_MUL  = 6'd39,  // picOrderCntCycleCnt * ExpectedDelta
        S_P1_FIN  = 6'd40;  // + the cycle's partial sum, + non-ref offset

    // How the bumping was entered.
    localparam [1:0] B_FULL = 2'd0,   // while the buffer is over-full
                     B_ALL  = 2'd1,   // until nothing waits
                     B_ONE  = 2'd2;   // one picture, to free a slot

    reg [5:0]  st;
    reg [5:0]  bret;            // where the bumping returns to
    reg [1:0]  bmode;
    reg        bone;            // B_ONE has output its picture

    wire [7:0]  tag  = in_tok[31:24];
    wire [23:0] data = in_tok[23:0];

    // -----------------------------------------------------------------
    // The output queue: two entries, so `in_ready` is a function of
    // registers. An entry is {vertical MV of list 0, slot, token}.
    // -----------------------------------------------------------------
    reg  [36:0] q0, q1;
    reg  [1:0]  qn;
    wire        push;
    wire [36:0] push_d;
    wire        pop = out_valid && out_ready;

    assign out_valid   = (qn != 2'd0);
    assign out_tok     = q0[31:0];
    assign out_tok_pic = q0[36] ? {q0[31:18], 1'b0, q0[35:32], q0[12:0]} : q0[31:0];
    assign in_ready    = (st == S_IDLE) && (qn != 2'd2);
    wire   take        = in_valid && in_ready;

    always @(posedge clk) begin
        if (!rst_n) begin
            qn <= 2'd0;
            q0 <= 37'd0;
            q1 <= 37'd0;
        end else begin
            case ({push, pop})
                2'b10: begin
                    if (qn == 2'd0) q0 <= push_d; else q1 <= push_d;
                    qn <= qn + 2'd1;
                end
                2'b01: begin
                    q0 <= q1;
                    qn <= qn - 2'd1;
                end
                2'b11: begin
                    if (qn == 2'd1) q0 <= push_d;
                    else begin
                        q0 <= q1;
                        q1 <= push_d;
                    end
                end
                default: ;
            endcase
        end
    end

    // -----------------------------------------------------------------
    // The sequence and the slice
    // -----------------------------------------------------------------
    reg [7:0]  w_mbs, h_mbs;        // PicWidthInMbs, FrameHeightInMbs
    reg [7:0]  level;               // level_idc
    reg [4:0]  max_refs;            // max_num_ref_frames, 0..16
    reg        d8inf;               // direct_8x8_inference_flag
    reg [1:0]  poc_type;
    reg [4:0]  l2_fn;               // log2 MaxFrameNum, 4..16
    reg [4:0]  l2_poc;              // log2 MaxPicOrderCntLsb, 4..16

    reg        sl_p;                // a P slice
    reg        sl_b;                // a B slice
    reg        sl_imp;              // ...with weighted_bipred_idc 2
    reg        idr;
    reg        is_ref;              // nal_ref_idc != 0
    reg        first_slice;         // of its picture
    reg [15:0] cur_fn;              // frame_num
    reg [4:0]  nact;                // num_ref_idx_l0_active, 0..16
    reg [4:0]  nact1;               // num_ref_idx_l1_active, 0..16
    reg [15:0] poc_lsb;
    reg signed [21:0] dbot;         // delta_pic_order_cnt_bottom
    reg signed [21:0] pd0, pd1;     // delta_pic_order_cnt[0], [1] (type 1)

    // pic_order_cnt_type 1 parameters (8.2.1.2), from the SPS_POC1 tokens:
    // the cycle length, offset_for_non_ref_pic, offset_for_top_to_bottom_field,
    // ExpectedDeltaPerPicOrderCntCycle, and a partial sum of
    // offset_for_ref_frame[] per entry of the cycle. CYCMAX entries, the most
    // h264_parse keeps; a longer cycle never reaches here.
    localparam integer CYCMAX = 64;
    reg [7:0]  p1_n;                // num_ref_frames_in_pic_order_cnt_cycle
    reg signed [31:0] p1_onrp;      // offset_for_non_ref_pic
    reg signed [31:0] p1_ottb;      // offset_for_top_to_bottom_field
    reg signed [31:0] p1_delta;     // ExpectedDeltaPerPicOrderCntCycle
    reg signed [23:0] p1_sum [0:CYCMAX-1];
    reg [8:0]  p1_k;                // which SPS_POC1 token is next
    // The serial divide and multiply of the expected count.
    reg [31:0] p1_num;              // absFrameNum - 1, shifted out from the top
    reg [31:0] p1_quo;              // picOrderCntCycleCnt
    reg [7:0]  p1_rem;              // frameNumInPicOrderCntCycle
    reg signed [31:0] p1_prod;      // |picOrderCntCycleCnt * ExpectedDelta|
    reg signed [31:0] p1_mc;        // the multiplicand, shifted up
    reg [31:0] p1_mp;               // the multiplier, shifted down
    reg [5:0]  p1_cnt;
    reg        p1_pos;              // absFrameNum > 0
    wire [8:0] p1_remn = {p1_rem, p1_num[31]};
    wire       p1_sub  = (p1_remn >= {1'b0, p1_n});
    wire signed [23:0] p1_s = p1_sum[p1_rem[5:0]];

    reg        no_out, ltr, adaptive;   // dec_ref_pic_marking's flags
    reg [23:0] mm [0:31];           // the picture's MMCOs, as the tokens' data
    reg [5:0]  mm_n;                // how many, 0..32
    reg [5:0]  mi;
    reg [23:0] mop;                 // the one being carried out

    wire [16:0] max_fn  = 17'd1 << l2_fn;
    wire [16:0] max_lsb = 17'd1 << l2_poc;

    // -----------------------------------------------------------------
    // The slots
    // -----------------------------------------------------------------
    reg [15:0] is_short, is_long;   // reference marking
    reg [15:0] waits;               // needed for output
    reg [15:0] held;                // with the display
    reg [15:0] s_fn  [0:15];        // FrameNum
    reg [3:0]  s_lt  [0:15];        // LongTermFrameIdx
    reg [31:0] s_poc [0:15];        // PicOrderCnt

    reg [3:0]  cur;                 // the picture being decoded
    reg signed [31:0] poc;          // its PicOrderCnt
    reg signed [31:0] msb;          // its PicOrderCntMsb, or FrameNumOffset
    reg        mmco5;
    reg        cur_long;
    reg [3:0]  cur_lt;
    reg        done_seen;           // pic_done since the picture's PIC_END
    reg        pic_open;            // between SLICE_FIRST 0 and the marking

    // What the next picture's order count starts from (8.2.1).
    reg signed [31:0] prev_msb;     // prevPicOrderCntMsb, or prevFrameNumOffset
    reg [21:0] prev_lsb;            // prevPicOrderCntLsb
    reg [15:0] prev_fn;             // prevFrameNum
    reg [15:0] prev_ref_fn;         // PrevRefFrameNum

    reg [4:0]  dpb_n;               // frames the buffer of C.4.5.3 holds
    reg [19:0] acc;
    reg [4:0]  quo;

    assign frame_idx = cur;

    // The slots' numbers are distributed RAM with one write port each:
    // the picture's own entry, and for LongTermFrameIdx also the
    // short-term picture operation 3 makes long-term.
    wire        st_store;
    wire        lt_mm;
    always @(posedge clk) begin
        if (st_store) begin
            // 7.4.3 and 8.2.1: after operation 5 the picture counts as
            // frame_num 0 and its order count starts again.
            s_fn[cur]  <= mmco5 ? 16'd0 : cur_fn;
            s_poc[cur] <= mmco5 ? 32'd0 : poc;
        end
        if (st_store || lt_mm) s_lt[st_store ? cur : si] <= st_store ? cur_lt : mop[19:16];
    end

    // How many of sixteen bits are set: four lookups and a small tree,
    // not a chain of fifteen adders.
    function [2:0] ones4;
        input [3:0] v;
        begin
            case (v)
                4'b0000:                            ones4 = 3'd0;
                4'b0001, 4'b0010, 4'b0100, 4'b1000: ones4 = 3'd1;
                4'b0111, 4'b1011, 4'b1101, 4'b1110: ones4 = 3'd3;
                4'b1111:                            ones4 = 3'd4;
                default:                            ones4 = 3'd2;
            endcase
        end
    endfunction

    function [4:0] ones;
        input [15:0] v;
        reg [3:0] lo, hi;
        begin
            lo = {1'b0, ones4(v[3:0])} + {1'b0, ones4(v[7:4])};
            hi = {1'b0, ones4(v[11:8])} + {1'b0, ones4(v[15:12])};
            ones = {1'b0, lo} + {1'b0, hi};
        end
    endfunction

    function [3:0] lowest;
        input [15:0] v;
        reg [3:0] k;
        integer n;
        begin
            lowest = 4'd0;
            k = 4'd15;
            for (n = 0; n < 16; n = n + 1) begin
                if (v[k]) lowest = k;
                k = k - 4'd1;
            end
        end
    endfunction

    // Table A-1's MaxDpbMbs by level_idc. A level this does not know is
    // given the largest, which the cap of sixteen frames then bounds.
    function [19:0] max_dpb_mbs;
        input [7:0] lvl;
        begin
            case (lvl)
                8'd9, 8'd10:        max_dpb_mbs = 20'd396;
                8'd11:              max_dpb_mbs = 20'd900;
                8'd12, 8'd13, 8'd20: max_dpb_mbs = 20'd2376;
                8'd21:              max_dpb_mbs = 20'd4752;
                8'd22, 8'd30:       max_dpb_mbs = 20'd8100;
                8'd31:              max_dpb_mbs = 20'd18000;
                8'd32:              max_dpb_mbs = 20'd20480;
                8'd40, 8'd41:       max_dpb_mbs = 20'd32768;
                8'd42:              max_dpb_mbs = 20'd34816;
                8'd50:              max_dpb_mbs = 20'd110400;
                8'd51, 8'd52:       max_dpb_mbs = 20'd184320;
                default:            max_dpb_mbs = 20'd696320;
            endcase
        end
    endfunction

    // PicSizeInMbs, a register: the product into the division's compare
    // was the block's longest path (10.24 ns routed), and the size is set
    // by SPS_DIMS many cycles before SLICE_FIRST starts the division.
    reg  [15:0] pic_mbs;
    always @(posedge clk) pic_mbs <= w_mbs * h_mbs;
    wire [15:0] used     = is_short | is_long | waits;
    wire [15:0] free     = ~(used | held) & SLOTS;
    wire [4:0]  n_wait   = ones(waits);
    wire [4:0]  n_used   = ones(used);
    wire [4:0]  n_refs   = ones(is_short | is_long);
    // The display has two frames or more.
    wire        held_two = ((held & (held - 16'd1)) != 16'd0);
    // pic_order_cnt_type 2's output order is its decoding order.
    wire [4:0]  reorder  = (poc_type == 2'd2) ? 5'd0 : reorder_max;

    // -----------------------------------------------------------------
    // The scan over the slots, and what it compares
    // -----------------------------------------------------------------
    reg  [3:0]  si;
    reg         bv;                 // a best so far
    reg  [3:0]  best;
    reg  signed [16:0] bwrap;       // its FrameNumWrap
    reg  [3:0]  blt;                // its LongTermFrameIdx
    reg  signed [31:0] bpoc;        // its PicOrderCnt

    // FrameNumWrap (8-27) of slot si: frames after the current one in
    // frame_num count as MaxFrameNum earlier.
    wire [15:0] fn_si   = s_fn[si];
    wire signed [17:0] wrap_si = (fn_si > cur_fn) ? $signed({2'b00, fn_si}) - $signed({1'b0, max_fn})
                                                  : $signed({2'b00, fn_si});
    wire signed [16:0] wrap17 = wrap_si[16:0];
    wire [3:0]  lt_si   = s_lt[si];
    wire signed [31:0] poc_si = s_poc[si];

    // -----------------------------------------------------------------
    // List 0: seventeen entries of {names a picture, slot}; the
    // seventeenth is the one 8.2.4.3 makes the list longer by.
    // -----------------------------------------------------------------
    reg [4:0]  lst [0:16];
    reg [4:0]  lst1 [0:16];         // list 1, the same
    reg [4:0]  li;                  // entries of the initial list so far
    // What the scan is choosing among: a P slice's short-term pictures by
    // descending FrameNumWrap, a B slice's by descending PicOrderCnt
    // below the current picture's or by ascending above it, or the
    // long-term ones by ascending LongTermFrameIdx.
    localparam [1:0] M_WRAP = 2'd0, M_DESC = 2'd1, M_ASC = 2'd2, M_LONG = 2'd3;
    reg [1:0]  lmode;
    reg        lsecond;             // a B list's second short-term run
    reg        l_list;              // the list being built
    reg        lfirst;              // nothing chosen in this phase yet
    reg signed [16:0] last_wrap;
    reg [3:0]  last_lt;
    reg signed [31:0] last_poc;     // the order count chosen last, or the picture's
    reg [4:0]  nb, na;              // short-term references before and after it
    reg        swap1;               // the two full lists are equal and longer than one
    // List 1 is built two long when its first two entries will change
    // places, however short it is cut.
    wire [4:0] l1_len   = (swap1 && nact1 == 5'd1) ? 5'd2 : nact1;
    wire [4:0] l_target = l_list ? l1_len : nact;

    reg        r_list;              // the list an RPLM is for
    reg        r_l1;                // list 1's operations have started
    reg [4:0]  ridx;                // refIdxLX of 8.2.4.3
    reg [15:0] pred;                // picNumLXPred
    reg [1:0]  r_idc;
    reg [16:0] r_val;
    reg signed [18:0] nowrap;       // picNumL0NoWrap
    wire [17:0] rp_d = {1'b0, r_val} + 18'd1;   // abs_diff_pic_num_minus1 + 1
    reg signed [16:0] key;          // picNumL0, or picNumX of an MMCO
    reg        found;
    reg [3:0]  tgt;
    reg [4:0]  ci, ni;

    genvar g;
    generate
        for (g = 0; g < 16; g = g + 1) begin : map
            wire [4:0] e = lst[g];
            wire [4:0] f = lst1[g];
            assign map_frames[4 * g +: 4]  = e[3:0];
            assign map_used[g]             = e[4] && (g < nact);
            assign map1_frames[4 * g +: 4] = (EN_B != 0) ? f[3:0] : 4'd0;
            assign map1_used[g]            = (EN_B != 0) && f[4] && (g < nact1);
        end
    endgenerate
    wire [4:0] col_e  = (EN_B != 0) ? lst1[0] : 5'd0;
    assign col_frame  = col_e[3:0];
    assign col_short  = col_e[4] && is_short[col_e[3:0]];

    // The frame slot refIdxLX of the token on the input names, and the
    // entry the closing-up of 8.2.4.3 is looking at.
    wire [4:0] mv_entry = (EN_B != 0 && data[23]) ? lst1[{1'b0, data[16:13]}]
                                                  : lst[{1'b0, data[16:13]}];
    wire [4:0] lst_ci   = (EN_B != 0 && r_list) ? lst1[ci] : lst[ci];
    wire [4:0] nact_r   = (EN_B != 0 && r_list) ? nact1 : nact;

    // One write port a list, at one index: the initial list's next entry
    // (`li`), or the entry a modification moves, inserts or closes up
    // (`ni`), from `lst_ci` or the picture it names. Until 10 December
    // 2026 a modification moved every entry above refIdxLX up at once
    // and each of the three writes had its own choice of entry: some 600
    // lookup tables of h264_dpb's 2 986 in the Constrained Baseline build
    // were the modification (README.md, *The fourth round*).
    wire       lw_init = (st == S_LI_NEXT) && (li != l_target) && bv;
    wire       lw_ins  = (st == S_RP_SHFT) && (ni == ridx);
    wire       lw_rp   = (st == S_RP_SHFT) ||
                         ((st == S_RP_COMP) && (lst_ci != {1'b1, tgt}));
    wire       lw_we   = lw_init || lw_rp;
    wire       lw_l1   = (EN_B != 0) && (lw_init ? l_list : r_list);
    wire [4:0] lw_a    = lw_init ? li : ni;
    wire [4:0] lw_d    = lw_init ? {1'b1, best} : lw_ins ? {1'b1, tgt} : lst_ci;
    wire       mv_vert  = (tag == T_MV) && data[18];

    // -----------------------------------------------------------------
    // The scale factors (8.4.1.2.3, 8.4.2.3.1)
    // -----------------------------------------------------------------
    reg [12:0] dsf_tab [0:255];
    assign iw_data  = (EN_B != 0) ? dsf_tab[iw_addr] : 13'd0;
    assign dsf_data = (EN_B != 0) ? dsf_tab[dsf_addr] : 13'd0;
    reg [3:0]  di, dj;              // refIdxL0, refIdxL1
    reg signed [31:0] d_p0;         // PicOrderCnt of list 0's picture
    reg        d_l0, d_l1;          // each is long-term
    reg signed [7:0] d_tb, d_td;
    reg        d_same;              // the two order counts are equal
    reg [14:0] d_num;               // 16384 + |td / 2|, shifted out from the top
    reg [7:0]  d_den;               // |td|, 1..128
    reg [8:0]  d_rem;
    reg [14:0] d_q;                 // |tx|
    reg [3:0]  d_cnt;
    reg [7:0]  d_a;                 // |tb|, shifted out from the bottom
    reg [21:0] d_qs;                // |tx| << step
    reg [21:0] d_m;                 // |tb * tx|
    reg [10:0] d_dsf;
    wire [4:0] d_e0 = lst[{1'b0, di}];
    wire [4:0] d_e1 = lst1[{1'b0, dj}];
    // With implicit weights every pair; else refIdxL1 0 alone.
    wire [4:0] d_n1 = sl_imp ? nact1 : 5'd1;
    function signed [7:0] clip8;    // Clip3(-128, 127, x)
        input signed [32:0] x;
        begin
            if (x < -33'sd128)     clip8 = -8'sd128;
            else if (x > 33'sd127) clip8 = 8'sd127;
            else                   clip8 = x[7:0];
        end
    endfunction
    wire signed [32:0] d_tb_w = {poc[31], poc} - {d_p0[31], d_p0};
    wire [7:0]  d_td_abs = d_td[7] ? (~d_td + 8'd1) : d_td;
    wire [7:0]  d_tb_abs = d_tb[7] ? (~d_tb + 8'd1) : d_tb;
    wire [8:0]  d_rem_n  = {d_rem[7:0], d_num[14]};
    wire        d_sub    = (d_rem_n >= {1'b0, d_den});
    // tb * tx, signed, then (.. + 32) >> 6 and Clip3(-1024, 1023, ..).
    wire signed [22:0] d_prod = (d_tb[7] ^ d_td[7]) ? -$signed({1'b0, d_m}) : $signed({1'b0, d_m});
    wire signed [22:0] d_rnd  = (d_prod + 23'sd32) >>> 6;
    wire [10:0] d_clip = (d_rnd < -23'sd1024) ? 11'h400 :
                         (d_rnd > 23'sd1023)  ? 11'h3FF : d_rnd[10:0];
    wire        d_plain = d_l0 || d_same;
    wire        d_wr = (EN_B != 0) && (st == S_DS_WR);
    always @(posedge clk) begin
        if (d_wr) dsf_tab[{di, dj}] <= {d_plain, d_l1, d_plain ? 11'd0 : d_dsf};
    end

    // Every token goes straight on, except SLICE_FIRST 0, which is held
    // in S_PUSH's name until the picture has its slot.
    wire       first0 = (tag == T_SLICE_FIRST) && (data == 24'd0);
    // SPS_POC1 tokens are read here and not passed on: the stages behind
    // this one never see them, so their input stays byte-identical.
    wire       is_poc1 = (tag == T_SPS_POC1);
    assign push   = (take && !first0 && !is_poc1) || ((st == S_PUSH) && (qn != 2'd2));
    assign push_d = (st == S_PUSH) ? {5'd0, T_SLICE_FIRST, 24'd0}
                                   : {mv_vert, mv_entry[3:0], in_tok};

    // An operation's picNumX (8-39): CurrPicNum - (difference + 1).
    wire signed [17:0] mm_pnx = {2'b00, cur_fn} + ~{2'b00, mop[15:0]};

    // PicOrderCntMsb (8-3) and FrameNumOffset (8-6, 8-11).
    wire [21:0] lsb22   = {6'd0, poc_lsb};
    wire [21:0] half22  = {6'd0, max_lsb[16:1]};
    // 8.2.1.1: an IDR picture starts from prevPicOrderCntMsb and
    // prevPicOrderCntLsb 0 and is then worked out like any other, so one
    // whose pic_order_cnt_lsb is past half way has a negative Msb.
    wire [21:0] pl22    = idr ? 22'd0 : prev_lsb;
    wire        msb_up  = (lsb22 < pl22) && (pl22 - lsb22 >= half22);
    wire        msb_dn  = (lsb22 > pl22) && (lsb22 - pl22 > half22);
    wire signed [31:0] max_lsb_s = $signed({15'd0, max_lsb});
    wire signed [31:0] max_fn_s  = $signed({15'd0, max_fn});
    wire signed [31:0] fn_s      = $signed({16'd0, cur_fn});
    wire signed [31:0] lsb_s     = $signed({16'd0, poc_lsb});
    wire signed [31:0] dbot_s    = {{10{dbot[21]}}, dbot};
    // What PicOrderCntMsb or FrameNumOffset moves by from the previous
    // picture's.
    wire signed [31:0] msb_step  = (poc_type == 2'd0)
                                   ? (msb_up ? max_lsb_s : msb_dn ? -max_lsb_s : 32'sd0)
                                   : ((prev_fn > cur_fn) ? max_fn_s : 32'sd0);
    // Then 8-4 and 8-9 for a frame (the smaller of top and bottom), or
    // 8-12 and 8-13: twice the sum, less one for a non-reference picture.
    wire signed [31:0] poc_last  = (poc_type == 2'd0)
                                   ? poc + ((dbot < 22'sd0) ? dbot_s : 32'sd0)
                                   : (poc <<< 1) - (is_ref ? 32'sd0 : 32'sd1);
    wire [15:0] fn_next = (prev_ref_fn + 16'd1) & (max_fn[15:0] - 16'd1);

    // pic_order_cnt_type 1 (8.2.1.2). `msb` holds FrameNumOffset here.
    //   absFrameNum = (N != 0) ? FrameNumOffset + frame_num : 0, less one for
    //   a non-reference picture with a positive one.
    wire signed [31:0] p1_afn0 = (p1_n != 8'd0) ? (msb + fn_s) : 32'sd0;
    wire signed [31:0] p1_afn  = (!is_ref && (p1_afn0 > 32'sd0)) ? (p1_afn0 - 32'sd1) : p1_afn0;
    //   expectedPicOrderCnt = picOrderCntCycleCnt * ExpectedDelta + the cycle's
    //   partial sum when absFrameNum > 0, plus offset_for_non_ref_pic for a
    //   non-reference picture.
    wire signed [31:0] p1_cyc_val  = p1_delta[31] ? -p1_prod : p1_prod;
    wire signed [31:0] p1_sum_s    = {{8{p1_s[23]}}, p1_s};
    wire signed [31:0] p1_expected = (p1_pos ? (p1_cyc_val + p1_sum_s) : 32'sd0)
                                     + (is_ref ? 32'sd0 : p1_onrp);
    //   TopFieldOrderCnt and BottomFieldOrderCnt; PicOrderCnt is the smaller.
    wire signed [31:0] p1_d0_s = {{10{pd0[21]}}, pd0};
    wire signed [31:0] p1_d1_s = {{10{pd1[21]}}, pd1};
    wire signed [31:0] p1_top  = p1_expected + p1_d0_s;
    wire signed [31:0] p1_bot  = p1_top + p1_ottb + p1_d1_s;

    assign st_store = (st == S_STORE);
    assign lt_mm    = (st == S_MM_SCAN) && (mop[23:21] == 3'd3) && is_short[si] &&
                      (wrap_si == mm_pnx);

    integer c;

    always @(posedge clk) begin
        if (!rst_n) begin
            st <= S_IDLE; bret <= S_IDLE; bmode <= B_FULL; bone <= 1'b0;
            w_mbs <= 8'd1; h_mbs <= 8'd1; level <= 8'd0; max_refs <= 5'd0;
            poc_type <= 2'd0; l2_fn <= 5'd4; l2_poc <= 5'd4; d8inf <= 1'b0;
            sl_p <= 1'b0; sl_b <= 1'b0; sl_imp <= 1'b0;
            idr <= 1'b0; is_ref <= 1'b0; first_slice <= 1'b0;
            cur_fn <= 16'd0; nact <= 5'd0; nact1 <= 5'd0; poc_lsb <= 16'd0; dbot <= 22'sd0;
            no_out <= 1'b0; ltr <= 1'b0; adaptive <= 1'b0;
            mm_n <= 6'd0; mi <= 6'd0; mop <= 24'd0;
            is_short <= 16'd0; is_long <= 16'd0; waits <= 16'd0; held <= 16'd0;
            cur <= 4'd0; poc <= 32'sd0; msb <= 32'sd0; mmco5 <= 1'b0;
            cur_long <= 1'b0; cur_lt <= 4'd0; done_seen <= 1'b0; pic_open <= 1'b0;
            prev_msb <= 32'sd0; prev_lsb <= 22'd0; prev_fn <= 16'd0; prev_ref_fn <= 16'd0;
            dpb_n <= 5'd1; acc <= 20'd0; quo <= 5'd0;
            si <= 4'd0; bv <= 1'b0; best <= 4'd0; bwrap <= 17'sd0; blt <= 4'd0; bpoc <= 32'sd0;
            li <= 5'd0; lmode <= M_WRAP; lsecond <= 1'b0; l_list <= 1'b0; lfirst <= 1'b0;
            for (c = 0; c < 17; c = c + 1) begin
                lst[c]  <= 5'd0;
                lst1[c] <= 5'd0;
            end
            last_wrap <= 17'sd0; last_lt <= 4'd0; last_poc <= 32'sd0;
            nb <= 5'd0; na <= 5'd0; swap1 <= 1'b0;
            r_list <= 1'b0; r_l1 <= 1'b0;
            di <= 4'd0; dj <= 4'd0; d_p0 <= 32'sd0; d_l0 <= 1'b0; d_l1 <= 1'b0;
            d_tb <= 8'sd0; d_td <= 8'sd0; d_same <= 1'b0;
            d_num <= 15'd0; d_den <= 8'd0; d_rem <= 9'd0; d_q <= 15'd0; d_cnt <= 4'd0;
            d_a <= 8'd0; d_qs <= 22'd0; d_m <= 22'd0; d_dsf <= 11'd0;
            ridx <= 5'd0; pred <= 16'd0; r_idc <= 2'd0; r_val <= 17'd0;
            nowrap <= 19'sd0; key <= 17'sd0; found <= 1'b0; tgt <= 4'd0;
            ci <= 5'd0; ni <= 5'd0;
            pd0 <= 22'sd0; pd1 <= 22'sd0;
            p1_n <= 8'd0; p1_onrp <= 32'sd0; p1_ottb <= 32'sd0; p1_delta <= 32'sd0;
            p1_k <= 9'd0; p1_num <= 32'd0; p1_quo <= 32'd0; p1_rem <= 8'd0;
            p1_prod <= 32'sd0; p1_mc <= 32'sd0; p1_mp <= 32'd0; p1_cnt <= 6'd0;
            p1_pos <= 1'b0;
            map_valid <= 1'b0;
            disp_valid <= 1'b0; disp_frame <= 4'd0; disp_poc <= 32'd0;
            status <= 8'd0;
        end else begin
            if (pic_done) done_seen <= 1'b1;
            if (rel_valid) held[rel_frame] <= 1'b0;
            if (EN_B != 0 && col_miss) status[7] <= 1'b1;
            // The lists' write port. No state that writes an entry
            // otherwise (S_POC1's clearing, S_LI_DONE's exchange) writes
            // through it.
            for (c = 0; c < 17; c = c + 1)
                if (lw_we && lw_a == c) begin
                    if (lw_l1) lst1[c] <= lw_d;
                    else       lst[c]  <= lw_d;
                end

            case (st)
            // ---------------------------------------------------------
            S_IDLE: if (take) begin
                case (tag)
                    T_SPS_DIMS: begin
                        w_mbs <= data[19:12];
                        h_mbs <= data[7:0];
                    end
                    T_SPS_INFO: begin
                        level    <= data[15:8];
                        max_refs <= data[7:3];
                        d8inf    <= data[1];
                    end
                    T_SPS_POC: begin
                        poc_type <= data[23:22];
                        l2_fn    <= data[21:17];
                        l2_poc   <= data[16:12];
                        // The SPS_POC1 tokens of a type-1 SPS follow: count
                        // them from zero.
                        p1_k     <= 9'd0;
                    end
                    // pic_order_cnt_type 1 parameters (8.2.1.2), in order: the
                    // cycle length, offset_for_non_ref_pic,
                    // offset_for_top_to_bottom_field, then one partial sum of
                    // offset_for_ref_frame[] per cycle entry.
                    T_SPS_POC1: if (EN_POC1 != 0) begin
                        case (p1_k)
                            9'd0: p1_n    <= data[7:0];
                            9'd1: p1_onrp <= {{8{data[23]}}, data[23:0]};
                            9'd2: p1_ottb <= {{8{data[23]}}, data[23:0]};
                            default: begin
                                p1_sum[(p1_k - 9'd3) & 9'h03F] <= data[23:0];
                                if (p1_k - 9'd3 == {1'b0, p1_n} - 9'd1)
                                    p1_delta <= {{8{data[23]}}, data[23:0]};
                            end
                        endcase
                        p1_k <= p1_k + 9'd1;
                    end
                    T_SLICE_HDR: begin
                        sl_p      <= (data[23:20] == 4'd0);
                        sl_b      <= (EN_B != 0) && (data[23:20] == 4'd1);
                        sl_imp    <= (EN_B != 0) && (data[23:20] == 4'd1) && (data[12:11] == 2'd2);
                        idr       <= data[19];
                        is_ref    <= (data[18:17] != 2'd0);
                        map_valid <= 1'b0;
                        // What the stages behind this cannot decode: a B
                        // slice whose colZeroFlag is per 4x4 block...
                        if (EN_B != 0 && data[23:20] == 4'd1 && !d8inf) status[7] <= 1'b1;
                    end
                    T_SLICE_FIRST: begin
                        first_slice <= (data == 24'd0);
                        if (data == 24'd0) begin
                            poc_lsb   <= 16'd0;
                            dbot      <= 22'sd0;
                            pd0       <= 22'sd0;
                            pd1       <= 22'sd0;
                            no_out    <= 1'b0;
                            ltr       <= 1'b0;
                            adaptive  <= 1'b0;
                            mm_n      <= 6'd0;
                            mmco5     <= 1'b0;
                            cur_long  <= 1'b0;
                            cur_lt    <= 4'd0;
                            done_seen <= 1'b0;
                            pic_open  <= 1'b1;
                            // 8.2.1: an IDR picture leaves no reference.
                            if (idr) begin
                                is_short <= 16'd0;
                                is_long  <= 16'd0;
                            end
                            acc <= max_dpb_mbs(level);
                            quo <= 5'd0;
                            st  <= S_AL_DIV;
                        end
                    end
                    T_SLICE_POC: if (first_slice) begin
                        if (data[23:22] == 2'd0) poc_lsb <= data[15:0];
                        if (data[23:22] == 2'd1) dbot    <= data[21:0];
                        if (data[23:22] == 2'd2) pd0     <= data[21:0];
                        if (data[23:22] == 2'd3) pd1     <= data[21:0];
                    end
                    T_SLICE_REF: begin
                        cur_fn <= data[15:0];
                        nact   <= (sl_p || sl_b) ? {1'b0, data[23:20]} + 5'd1 : 5'd0;
                        nact1  <= sl_b ? {1'b0, data[19:16]} + 5'd1 : 5'd0;
                        st     <= S_POC1;
                    end
                    T_RPLM: if ((sl_p && !data[23]) || (EN_B != 0 && sl_b)) begin
                        r_idc  <= data[22:21];
                        r_val  <= data[16:0];
                        r_list <= (EN_B != 0) && data[23];
                        // List 1's operations start from the picture's
                        // own number again, at its first entry.
                        if (EN_B != 0 && data[23] && !r_l1) begin
                            r_l1 <= 1'b1;
                            ridx <= 5'd0;
                            pred <= cur_fn;
                        end
                        st     <= S_RP_PRE1;
                    end
                    T_DRPM: if (first_slice) begin
                        no_out   <= data[2];
                        ltr      <= data[1];
                        adaptive <= data[0];
                    end
                    T_MMCO: if (first_slice) begin
                        if (mm_n == 6'd32) status[4] <= 1'b1;
                        else begin
                            mm[mm_n[4:0]] <= data;
                            mm_n <= mm_n + 6'd1;
                        end
                    end
                    // (A B slice with temporal direct prediction raised
                    // it here too until h264_mvpred built that, 4
                    // December 2026; h264_mvpred says when it cannot.)
                    T_SLICE_QP: begin
                        if (sl_b) begin
                            di <= 4'd0;
                            dj <= 4'd0;
                            st <= S_DS_NEXT;
                        end else begin
                            map_valid <= 1'b1;
                        end
                    end
                    T_PIC_END:  st <= S_PE_WAIT;
                    T_ERROR: begin
                        status[0] <= 1'b1;
                        // h264_parse's E_FEATURE: the stream needs a tool
                        // this build left out.
                        if (data[23:16] == 8'd7) status[5] <= 1'b1;
                    end
                    default: ;
                endcase
            end else if (flush && !in_valid && !pic_open && (qn == 2'd0) && (waits != 16'd0)) begin
                bmode <= B_ALL;
                bret  <= S_IDLE;
                st    <= S_BP_CHK;
            end

            S_PUSH: if (qn != 2'd2) st <= S_IDLE;

            // ---------------------------------------------------------
            // A new picture: the buffer's size, then a slot.
            // ---------------------------------------------------------
            S_AL_DIV: begin
                if ((acc >= {4'd0, pic_mbs}) && (quo != 5'd16) && (pic_mbs != 16'd0)) begin
                    acc <= acc - {4'd0, pic_mbs};
                    quo <= quo + 5'd1;
                end else begin
                    dpb_n <= (quo == 5'd0) ? 5'd1 : (quo > DPB_CAP) ? DPB_CAP : quo;
                    st    <= S_AL_FIND;
                end
            end

            S_AL_FIND: begin
                if (free != 16'd0) begin
                    cur <= lowest(free);
                    st  <= S_PUSH;
                end else if ((waits != 16'd0) && !held_two) begin
                    // Every slot is taken: a picture goes out early, so
                    // that the display gives back the one it has.
                    status[6] <= 1'b1;
                    bmode <= B_ONE;
                    bone  <= 1'b0;
                    bret  <= S_AL_FIND;
                    st    <= S_BP_CHK;
                end else if ((waits == 16'd0) && (held == 16'd0)) begin
                    // Every slot is a reference: the stream asks for more
                    // frames than there are.
                    status[3] <= 1'b1;
                end
            end

            // ---------------------------------------------------------
            // Picture order count (8.2.1), frames
            // ---------------------------------------------------------
            S_POC1: begin
                if (!idr && (cur_fn != prev_ref_fn) && (cur_fn != fn_next)) status[1] <= 1'b1;
                msb <= (idr ? 32'sd0 : prev_msb) + (((poc_type != 2'd0) && idr) ? 32'sd0 : msb_step);
                st <= first_slice ? ((EN_POC1 != 0 && poc_type == 2'd1) ? S_P1_ABS : S_POC2)
                                  : (sl_p ? S_LI_SCAN : sl_b ? S_LB_INIT : S_IDLE);
                // The initial lists start here for every slice.
                li <= 5'd0; lmode <= M_WRAP; lsecond <= 1'b0; l_list <= 1'b0; lfirst <= 1'b1;
                swap1 <= 1'b0;
                for (c = 0; c < 17; c = c + 1) begin
                    lst[c]  <= 5'd0;
                    lst1[c] <= 5'd0;
                end
                si <= 4'd0; bv <= 1'b0;
                ridx <= 5'd0; pred <= cur_fn; r_l1 <= 1'b0;
            end

            S_POC2: begin
                poc <= msb + ((poc_type == 2'd0) ? lsb_s : fn_s);
                st  <= S_POC3;
            end

            S_POC3: begin
                poc <= ((poc_type != 2'd0) && idr) ? 32'sd0 : poc_last;
                st  <= sl_p ? S_LI_SCAN : sl_b ? S_LB_INIT : S_IDLE;
            end

            // ---------------------------------------------------------
            // pic_order_cnt_type 1 (8.2.1.2), frames
            // ---------------------------------------------------------
            S_P1_ABS: if (EN_POC1 != 0) begin
                p1_pos  <= (p1_afn > 32'sd0);
                p1_rem  <= 8'd0;
                p1_prod <= 32'sd0;
                if (p1_afn > 32'sd0) begin
                    // absFrameNum - 1 drives the serial divide by N.
                    p1_num <= p1_afn - 32'sd1;
                    p1_quo <= 32'd0;
                    p1_cnt <= 6'd32;
                    st     <= S_P1_DIV;
                end else begin
                    st <= S_P1_FIN;
                end
            end

            // picOrderCntCycleCnt = (absFrameNum - 1) / N and
            // frameNumInPicOrderCntCycle = (absFrameNum - 1) % N, a bit a step.
            S_P1_DIV: if (EN_POC1 != 0) begin
                p1_rem <= p1_sub ? (p1_remn[7:0] - p1_n) : p1_remn[7:0];
                p1_quo <= {p1_quo[30:0], p1_sub};
                p1_num <= {p1_num[30:0], 1'b0};
                p1_cnt <= p1_cnt - 6'd1;
                if (p1_cnt == 6'd1) st <= S_P1_MUL0;
            end

            S_P1_MUL0: if (EN_POC1 != 0) begin
                p1_prod <= 32'sd0;
                p1_mc   <= p1_delta[31] ? -p1_delta : p1_delta;   // |ExpectedDelta|
                p1_mp   <= p1_quo;                                 // picOrderCntCycleCnt
                p1_cnt  <= 6'd32;
                st      <= S_P1_MUL;
            end

            // |picOrderCntCycleCnt * ExpectedDelta|, a bit a step; the sign is
            // ExpectedDelta's and is applied in S_P1_FIN.
            S_P1_MUL: if (EN_POC1 != 0) begin
                if (p1_mp[0]) p1_prod <= p1_prod + p1_mc;
                p1_mc  <= p1_mc <<< 1;
                p1_mp  <= p1_mp >> 1;
                p1_cnt <= p1_cnt - 6'd1;
                if (p1_cnt == 6'd1) st <= S_P1_FIN;
            end

            S_P1_FIN: if (EN_POC1 != 0) begin
                poc <= (p1_top <= p1_bot) ? p1_top : p1_bot;
                st  <= sl_p ? S_LI_SCAN : sl_b ? S_LB_INIT : S_IDLE;
            end

            // ---------------------------------------------------------
            // A B slice (8.2.4.2.3): how many short-term references are
            // before the picture in output order and how many after,
            // which says whether the two full lists will be equal.
            // ---------------------------------------------------------
            S_LB_INIT: if (EN_B != 0) begin
                last_poc <= poc;
                nb <= 5'd0;
                na <= 5'd0;
                si <= 4'd0;
                st <= S_LB_CNT;
            end

            S_LB_CNT: if (EN_B != 0) begin
                if (is_short[si] && (poc_si < last_poc)) nb <= nb + 5'd1;
                if (is_short[si] && (poc_si > last_poc)) na <= na + 5'd1;
                si <= si + 4'd1;
                if (si == 4'd15) begin
                    lmode <= M_DESC;
                    st    <= S_LI_SCAN;
                end
            end

            // ---------------------------------------------------------
            // The initial lists (8.2.4.2.1, 8.2.4.2.3): one entry a scan
            // ---------------------------------------------------------
            S_LI_SCAN: begin
                case (lmode)
                    M_WRAP: if (is_short[si] && (lfirst || (wrap17 < last_wrap)) &&
                                (!bv || (wrap17 > bwrap))) begin
                        bv <= 1'b1; best <= si; bwrap <= wrap17;
                    end
                    M_DESC: if (EN_B != 0 && is_short[si] && (poc_si < last_poc) &&
                                (!bv || (poc_si > bpoc))) begin
                        bv <= 1'b1; best <= si; bpoc <= poc_si;
                    end
                    M_ASC: if (EN_B != 0 && is_short[si] && (poc_si > last_poc) &&
                               (!bv || (poc_si < bpoc))) begin
                        bv <= 1'b1; best <= si; bpoc <= poc_si;
                    end
                    default: if (is_long[si] && (lfirst || (lt_si > last_lt)) &&
                                 (!bv || (lt_si < blt))) begin
                        bv <= 1'b1; best <= si; blt <= lt_si;
                    end
                endcase
                si <= si + 4'd1;
                if (si == 4'd15) st <= S_LI_NEXT;
            end

            S_LI_NEXT: begin
                bv <= 1'b0;
                si <= 4'd0;
                if (li == l_target) begin
                    st <= S_LI_DONE;
                end else if (bv) begin
                    // The entry is written through the list's port.
                    li        <= li + 5'd1;
                    lfirst    <= 1'b0;
                    last_wrap <= bwrap;
                    last_lt   <= blt;
                    if (EN_B != 0) last_poc <= bpoc;
                    st        <= (li + 5'd1 == l_target) ? S_LI_DONE : S_LI_SCAN;
                end else if (lmode != M_LONG) begin
                    // This run is exhausted: a B list's other short-term
                    // run, from the picture's own order count again, or
                    // the long-term pictures.
                    if (EN_B == 0 || lmode == M_WRAP || lsecond) lmode <= M_LONG;
                    else                            lmode <= (lmode == M_DESC) ? M_ASC : M_DESC;
                    lsecond  <= 1'b1;
                    lfirst   <= 1'b1;
                    if (EN_B != 0) last_poc <= poc;
                    st       <= S_LI_SCAN;
                end else begin
                    st <= S_LI_DONE;
                end
            end

            S_LI_DONE: begin
                si <= 4'd0;
                bv <= 1'b0;
                if (EN_B == 0 || !sl_b) begin
                    st <= S_IDLE;
                end else if (!l_list) begin
                    // List 1: the pictures after this one first. Equal
                    // full lists are one run only, or none, and more
                    // than one picture.
                    swap1    <= (n_refs > 5'd1) && (nb == 5'd0 || na == 5'd0);
                    l_list   <= 1'b1;
                    li       <= 5'd0;
                    lmode    <= M_ASC;
                    lsecond  <= 1'b0;
                    lfirst   <= 1'b1;
                    last_poc <= poc;
                    st       <= S_LI_SCAN;
                end else begin
                    if (swap1) begin
                        lst1[0] <= lst1[1];
                        lst1[1] <= lst1[0];
                    end
                    st <= S_IDLE;
                end
            end

            // ---------------------------------------------------------
            // DistScaleFactor for each pair of entries (8-197 .. 8-202)
            // ---------------------------------------------------------
            S_DS_NEXT: if (EN_B != 0) begin
                si <= d_e0[3:0];
                if ({1'b0, di} >= nact) begin
                    map_valid <= 1'b1;
                    st <= S_IDLE;
                end else if (!d_e0[4] || !d_e1[4]) begin
                    // An entry names no picture: nothing to work out.
                    d_l0   <= 1'b1;
                    d_l1   <= 1'b0;
                    d_same <= 1'b0;
                    st     <= S_DS_FIN;
                end else begin
                    st <= S_DS_P0;
                end
            end

            S_DS_P0: if (EN_B != 0) begin
                d_p0 <= poc_si;
                d_l0 <= is_long[si];
                si   <= d_e1[3:0];
                st   <= S_DS_P1;
            end

            S_DS_P1: if (EN_B != 0) begin
                d_tb   <= clip8(d_tb_w);
                d_td   <= clip8({poc_si[31], poc_si} - {d_p0[31], d_p0});
                d_same <= (poc_si == d_p0);
                d_l1   <= is_long[si];
                st     <= S_DS_DIV0;
            end

            S_DS_DIV0: if (EN_B != 0) begin
                d_num <= 15'd16384 + {8'd0, d_td_abs[7:1]};
                d_den <= d_td_abs;
                d_rem <= 9'd0;
                d_q   <= 15'd0;
                d_cnt <= 4'd15;
                st    <= d_same ? S_DS_FIN : S_DS_DIV;
            end

            S_DS_DIV: if (EN_B != 0) begin
                d_rem <= d_sub ? d_rem_n - {1'b0, d_den} : d_rem_n;
                d_q   <= {d_q[13:0], d_sub};
                d_num <= {d_num[13:0], 1'b0};
                d_cnt <= d_cnt - 4'd1;
                if (d_cnt == 4'd1) begin
                    d_a   <= d_tb_abs;
                    d_qs  <= {7'd0, d_q[13:0], d_sub};
                    d_m   <= 22'd0;
                    d_cnt <= 4'd8;
                    st    <= S_DS_MUL;
                end
            end

            S_DS_MUL: if (EN_B != 0) begin
                if (d_a[0]) d_m <= d_m + d_qs;
                d_qs  <= {d_qs[20:0], 1'b0};
                d_a   <= {1'b0, d_a[7:1]};
                d_cnt <= d_cnt - 4'd1;
                if (d_cnt == 4'd1) st <= S_DS_FIN;
            end

            S_DS_FIN: if (EN_B != 0) begin
                d_dsf <= d_clip;
                st    <= S_DS_WR;
            end

            S_DS_WR: if (EN_B != 0) begin
                if ({1'b0, dj} + 5'd1 >= d_n1) begin
                    dj <= 4'd0;
                    di <= di + 4'd1;
                    // Sixteen entries: the count would wrap to the first.
                    if (di == 4'd15) begin
                        map_valid <= 1'b1;
                        st <= S_IDLE;
                    end else begin
                        st <= S_DS_NEXT;
                    end
                end else begin
                    dj <= dj + 4'd1;
                    st <= S_DS_NEXT;
                end
            end

            // ---------------------------------------------------------
            // One modification of list 0 (8.2.4.3.1, 8.2.4.3.2)
            // ---------------------------------------------------------
            S_RP_PRE1: begin
                // 8-34, 8-35: picNumL0Pred less or plus the difference...
                if (r_idc == 2'd0) nowrap <= $signed({3'd0, pred}) - $signed({1'b0, rp_d});
                else               nowrap <= $signed({3'd0, pred}) + $signed({1'b0, rp_d});
                st <= S_RP_PRE2;
            end

            S_RP_PRE2: begin
                // ...modulo MaxPicNum.
                if (nowrap < 19'sd0)                         nowrap <= nowrap + $signed({2'b00, max_fn});
                else if (nowrap >= $signed({2'b00, max_fn})) nowrap <= nowrap - $signed({2'b00, max_fn});
                st <= S_RP_PRE3;
            end

            S_RP_PRE3: begin
                if (r_idc != 2'd2) begin
                    pred <= nowrap[15:0];
                    // 8-36: picNumL0.
                    if (nowrap > $signed({3'd0, cur_fn}))
                        key <= nowrap[16:0] - max_fn;
                    else
                        key <= nowrap[16:0];
                end
                si    <= 4'd0;
                found <= 1'b0;
                st    <= (ridx < nact_r) ? S_RP_SCAN : S_IDLE;
            end

            S_RP_SCAN: begin
                if (r_idc == 2'd2) begin
                    if (is_long[si] && (r_val == {13'd0, lt_si})) begin
                        found <= 1'b1; tgt <= si;
                    end
                end else begin
                    if (is_short[si] && (wrap17 == key)) begin
                        found <= 1'b1; tgt <= si;
                    end
                end
                si <= si + 4'd1;
                if (si == 4'd15) st <= S_RP_INS;
            end

            S_RP_INS: begin
                if (!found) begin
                    status[2] <= 1'b1;
                    st <= S_IDLE;
                end else begin
                    // 8-37 / 8-38: the entries from refIdxLX to
                    // num_ref_idx_lX_active_minus1 move up one, from the
                    // top down, a cycle each (`ni` the entry written,
                    // `ci` the one below it, read)...
                    ni <= nact_r;
                    ci <= nact_r - 5'd1;
                    st <= S_RP_SHFT;
                end
            end

            S_RP_SHFT: begin
                // ...then the picture goes in at refIdxLX, and what
                // follows is closed up over its other occurrence.
                if (ni == ridx) begin
                    ridx <= ridx + 5'd1;
                    ci   <= ridx + 5'd1;
                    ni   <= ridx + 5'd1;
                    st   <= S_RP_COMP;
                end else begin
                    ni <= ni - 5'd1;
                    ci <= ci - 5'd1;
                end
            end

            S_RP_COMP: begin
                if (lst_ci != {1'b1, tgt}) begin
                    ni <= ni + 5'd1;
                end
                ci <= ci + 5'd1;
                if (ci == nact_r) st <= S_IDLE;
            end

            // ---------------------------------------------------------
            // The picture is decoded: marking (8.2.5)
            // ---------------------------------------------------------
            S_PE_WAIT: if (done_seen) begin
                done_seen <= 1'b0;
                mi <= 6'd0;
                if (idr)                 st <= S_PE_IDR;
                else if (!is_ref)        st <= S_STORE;
                else if (adaptive)       st <= S_MM_NEXT;
                else begin
                    si <= 4'd0; bv <= 1'b0;
                    // 8.2.5.3: only when the buffer has no room.
                    st <= ((n_refs >= ((max_refs == 5'd0) ? 5'd1 : max_refs)) &&
                           (is_short != 16'd0)) ? S_SW_SCAN : S_STORE;
                end
            end

            S_PE_IDR: begin
                // C.4.4: the pictures before an IDR picture are output, or
                // dropped when no_output_of_prior_pics_flag says so.
                cur_long <= ltr;
                cur_lt   <= 4'd0;
                if (no_out) begin
                    waits <= 16'd0;
                    st    <= S_STORE;
                end else begin
                    bmode <= B_ALL;
                    bret  <= S_STORE;
                    st    <= S_BP_CHK;
                end
            end

            S_MM_NEXT: begin
                if (mi == mm_n) begin
                    st <= S_STORE;
                end else begin
                    mop <= mm[mi[4:0]];
                    mi  <= mi + 6'd1;
                    si  <= 4'd0;
                    st  <= S_MM_SCAN;
                end
            end

            S_MM_SCAN: begin
                case (mop[23:21])
                    // 8.2.5.4.1: a short-term picture, by picNumX.
                    3'd1: if (is_short[si] && (wrap_si == mm_pnx)) begin
                        is_short[si] <= 1'b0;
                    end
                    // 8.2.5.4.2: a long-term picture, by LongTermPicNum.
                    3'd2: if (is_long[si] && (mop[15:0] == {12'd0, lt_si})) begin
                        is_long[si] <= 1'b0;
                    end
                    // 8.2.5.4.3: a short-term picture becomes long-term,
                    // and whatever had its index goes.
                    3'd3: begin
                        if (is_long[si] && (mop[20:16] == {1'b0, lt_si})) is_long[si] <= 1'b0;
                        if (is_short[si] && (wrap_si == mm_pnx)) begin
                            is_short[si] <= 1'b0;
                            is_long[si]  <= 1'b1;
                        end
                    end
                    // 8.2.5.4.4: MaxLongTermFrameIdx.
                    3'd4: if (is_long[si] && ({1'b0, lt_si} >= mop[20:16])) is_long[si] <= 1'b0;
                    // 8.2.5.4.5: everything.
                    3'd5: begin
                        is_short <= 16'd0;
                        is_long  <= 16'd0;
                        mmco5    <= 1'b1;
                    end
                    // 8.2.5.4.6: the current picture becomes long-term.
                    3'd6: begin
                        if (is_long[si] && (mop[20:16] == {1'b0, lt_si})) is_long[si] <= 1'b0;
                        cur_long <= 1'b1;
                        cur_lt   <= mop[19:16];
                    end
                    default: ;
                endcase
                si <= si + 4'd1;
                if (si == 4'd15) begin
                    if (mop[23:21] == 3'd5) begin
                        // C.4.4: what was decoded before goes out first.
                        bmode <= B_ALL;
                        bret  <= S_MM_NEXT;
                        st    <= S_BP_CHK;
                    end else begin
                        st <= S_MM_NEXT;
                    end
                end
            end

            // The sliding window (8.2.5.3): the short-term picture with
            // the smallest FrameNumWrap goes.
            S_SW_SCAN: begin
                if (is_short[si] && (!bv || (wrap17 < bwrap))) begin
                    bv <= 1'b1; best <= si; bwrap <= wrap17;
                end
                si <= si + 4'd1;
                if (si == 4'd15) st <= S_SW_DO;
            end

            S_SW_DO: begin
                if (bv) is_short[best] <= 1'b0;
                st <= S_STORE;
            end

            // The picture's own entry, and what the next one's order
            // count starts from.
            S_STORE: begin
                if (is_ref) begin
                    if (cur_long) is_long[cur]  <= 1'b1;
                    else          is_short[cur] <= 1'b1;
                end
                waits[cur] <= 1'b1;
                pic_open   <= 1'b0;
                if (mmco5) begin
                    prev_fn     <= 16'd0;
                    prev_ref_fn <= 16'd0;
                    prev_msb    <= 32'sd0;
                    prev_lsb    <= (dbot < 22'sd0) ? (~dbot + 22'd1) : 22'd0;
                end else begin
                    if (poc_type != 2'd0) begin
                        prev_msb <= msb;
                        prev_fn  <= cur_fn;
                    end
                    if (is_ref) begin
                        prev_ref_fn <= cur_fn;
                        if (poc_type == 2'd0) begin
                            prev_msb <= msb;
                            prev_lsb <= {6'd0, poc_lsb};
                        end
                    end
                end
                bmode <= B_FULL;
                bret  <= S_IDLE;
                st    <= S_BP_CHK;
            end

            // ---------------------------------------------------------
            // Bumping (C.4.5.3)
            // ---------------------------------------------------------
            S_BP_CHK: begin
                si <= 4'd0;
                bv <= 1'b0;
                case (bmode)
                    B_ALL:   st <= (waits != 16'd0) ? S_BP_SCAN : bret;
                    B_ONE:   st <= (!bone && (waits != 16'd0)) ? S_BP_SCAN : bret;
                    default: st <= ((waits != 16'd0) && ((n_wait > reorder) || (n_used > dpb_n)))
                                   ? S_BP_SCAN : bret;
                endcase
            end

            S_BP_SCAN: begin
                if (waits[si] && (!bv || (poc_si < bpoc))) begin
                    bv <= 1'b1; best <= si; bpoc <= poc_si;
                end
                si <= si + 4'd1;
                if (si == 4'd15) st <= S_BP_OUT;
            end

            S_BP_OUT: begin
                if (!disp_valid) begin
                    disp_valid <= 1'b1;
                    disp_frame <= best;
                    disp_poc   <= bpoc;
                end else if (disp_ready) begin
                    disp_valid  <= 1'b0;
                    waits[best] <= 1'b0;
                    // A frame given back in the same cycle was never kept.
                    if (!(rel_valid && (rel_frame == best))) held[best] <= 1'b1;
                    bone <= 1'b1;
                    st   <= S_BP_CHK;
                end
            end

            default: st <= S_IDLE;
            endcase
        end
    end

    wire unused = &{1'b0, mv_entry[4]};
endmodule
