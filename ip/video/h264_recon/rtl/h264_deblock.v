// h264_deblock — the deblocking filter of ITU-T H.264 §8.7, one
// macroblock at a time, and the picture's way out.
//
// What it does
//   On `go`, copies the macroblock in the current slot (`cur_*`) into a
//   working store of its own, with the bottom rows of the macroblock
//   above from its line buffer; filters its edges, the left one across
//   the right-hand columns of the macroblock before it, which the store
//   still holds, and the top one across those bottom rows; then sends
//   on every sample that no later macroblock can change any more, as row
//   records to `h264_frame_wr`. It never writes a slot back.
//
// The working store
//   Eight banks of 128 bytes in lookup-table memory (`h264_dbf_bank`),
//   each with one write and one read port. Sample (X, Y) of a plane is
//   in bank (X + Y) mod 8, so the eight samples of a line across an edge
//   — eight in a row for a vertical edge, eight in a column for a
//   horizontal one — are in eight different banks and are read in one
//   cycle, and the six a line writes back are in six. Luma X runs over
//   two macroblocks, 0 to 31, and chroma X over 0 to 15: the macroblock
//   at column mb_x is in half mb_x mod 2, and the one before it, the
//   left one, in the other half, so an edge's left side is X - 4 modulo
//   the width and no copy is made between them. Y is −4..15 (luma) or
//   −2..7 (chroma); the negative rows are the macroblock above's bottom
//   rows, for the current macroblock's sixteen (or eight) columns.
//   Addresses within a bank:
//     luma,   Y >= 0: {0, Y[3:0], X[4:3]}      0..63
//     luma,   Y <  0: {1000, Y[1:0], X[3]}     64..71
//     chroma, Y <  0: {10100, c, Y[0]}         80..83   (c: 0 Cb, 1 Cr)
//     chroma, Y >= 0: {11, c, Y[2:0], X[3]}    96..127
//   Given its bank, the rest of X is (bank − Y) mod 8, so no two
//   samples share an entry.
//
//   An operation is a run of eight consecutive positions, along a row
//   (from (Xs, Ys) to (Xs + 7, Ys)) or along a column; position k is in
//   bank (Xs + Ys + k) mod 8, so the banks are the positions turned by
//   rot = (Xs + Ys) mod 8, and each bank's address is computed from the
//   position it holds. A line across an edge is the run p3..q3; a word
//   of four samples read for the output is positions 0..3 of a run; a
//   word copied in is written at positions 1..4.
//
// The order the specification requires, and the order this uses
//   §8.7: per macroblock, luma then each chroma component; vertical
//   edges left to right, then horizontal edges top to bottom. Here a
//   line is started every cycle: luma's vertical edge 0 down its sixteen
//   rows, then edge 1, 2 and 3; luma's horizontal edge 0 across its
//   sixteen columns, then 1, 2, 3; then Cb's two vertical edges, its two
//   horizontal ones, and Cr's. That is the same function: a line reads
//   what the line before it on the same row (or column) wrote, and that
//   line was started 16 cycles earlier (8 for chroma), where a result is
//   back in the store four cycles after its line starts. A horizontal
//   line and every vertical line touching its samples are at least 22
//   cycles apart (8 in chroma).
//
//   The pipeline: cycle 0 works out the banks' addresses and the
//   thresholds' indices, 1 reads the banks and looks up the thresholds,
//   2 and 3 are the filter's two halves (`h264_dbf_filter_a`, `_b`),
//   and 4 writes the result back. A word copied in from the slot or the
//   line buffer goes down the same pipeline as a line with a bS of 0,
//   which the filter passes through unchanged.
//
// Cycles a macroblock
//   96 to copy the slot in (and 24 for the rows above, when there are
//   any), 196 to filter (192 lines and four to drain), and then the
//   rows that leave: five cycles a luma row and three a chroma row,
//   which is 32 for the rows above and 128 for a whole macroblock.
//   Inside a picture that is 96 + 24 + 196 + 32 + 128 + 2 = 478; at the
//   end of a macroblock row, where two macroblocks leave, 606.
//
// What leaves, and when
//   A sample is final once nothing after it can filter it. After this
//   macroblock: the left macroblock's rows 0..11 (its columns 13..15
//   were the last thing to change, just now); the above macroblock's
//   rows 12..15 (its top edge was filtered just now); and, at the end of
//   a row, this macroblock's rows 0..11 too. Rows 12..15 of a macroblock
//   go to the line buffer instead, to be filtered as the rows above and
//   sent by the macroblock below — except in the last row of the
//   picture, where nothing comes below and all sixteen rows go at once.
//   Chroma likewise with rows 0..5 and 6..7.
//
// The parameters of the macroblock (all held from `go` to `done`)
//   The 32 boundary strengths, three bits each, already derived by
//   8.7.2.1 upstream, are in a memory of their own here, written through
//   `bs_*` at {macroblock % 8, segment} and read at `slot`, the
//   macroblock's: vertical edge e (x = 4e) segment k (rows 4k..4k+3) at
//   segment 4e + k, horizontal edge e (y = 4e) segment k (columns
//   4k..4k+3) at 16 + 4e + k. (Until 10 December 2026 they came as a
//   96-bit input with the rest of the descriptor, in that order.) A chroma edge takes the bS of
//   the luma edge through the luma sample (2x, 2y) (8.7.2's chroma rule):
//   chroma edge 0 is luma edge 0, chroma edge 1 (x or y = 4) luma edge 2,
//   and chroma line l segment l / 2.
//   `filt_*` are filterLeftMbEdgeFlag, filterTopMbEdgeFlag and
//   filterInternalEdgesFlag (8.7 step 2), with the picture edges and
//   disable_deblocking_filter_idc already folded in.
//   The QPs are each macroblock's QPY (0 for I_PCM) and the QPC that
//   8.5.8 gives for it in each chroma component, for this macroblock and
//   the ones to the left and above; `off_a` and `off_b` are FilterOffsetA
//   and FilterOffsetB of this macroblock's slice (8.7.2: "the slice that
//   contains ... q0").
//   `t8x8` is transform_size_8x8_flag: luma edges 1 and 3 are left
//   unfiltered when it is set (8.7: "only the solid bold luma edges
//   are filtered", the dashed ones of its figure being those two). The
//   rule for 4:2:0 chroma does not mention the flag, so chroma is
//   filtered as ever. The bS of the edges that remain was derived
//   upstream with the 8x8 block's coefficients.
//
// Output records (`op_*`, 34 bits)
//   [33:32] = 1, a header: [31:28] frame, [27:26] plane (0 Y, 1 Cb, 2 Cr),
//           [25:15] y, [14:4] x of the first sample, [2:0] words - 1;
//   [33:32] = 0, a word of four samples, the first lowest;
//   [33:32] = 2, the end of the picture, after its last word.
//   A record is started only when `op_room` says eight entries are free.
//
// Until 10 December 2026 the band being filtered was in registers —
// four rows of the macroblock, the four above and the four columns to
// the left, 1 152 flip-flops each with five to seven sources — and the
// filtered bands were written back into the slots and sent from there:
// 6 058 lookup tables mapped alone, and 575 cycles a macroblock.
module h264_deblock #(
    parameter integer MAX_W_MBS = 80
) (
    input  wire        clk,
    input  wire        rst_n,

    input  wire        go,
    output wire        busy,
    output reg         done,

    input  wire [6:0]  mb_x,
    input  wire [6:0]  mb_y,
    input  wire        last_col,
    input  wire        last_row,
    input  wire [3:0]  frame,
    input  wire        filt_left,
    input  wire        filt_top,
    input  wire        filt_inner,
    input  wire        t8x8,
    input  wire [2:0]  slot,
    input  wire        bs_we,
    input  wire [7:0]  bs_wa,
    input  wire [2:0]  bs_wd,
    input  wire [5:0]  qp_y,
    input  wire [5:0]  qp_y_left,
    input  wire [5:0]  qp_y_top,
    input  wire [5:0]  qp_cb,
    input  wire [5:0]  qp_cb_left,
    input  wire [5:0]  qp_cb_top,
    input  wire [5:0]  qp_cr,
    input  wire [5:0]  qp_cr_left,
    input  wire [5:0]  qp_cr_top,
    input  wire signed [4:0] off_a,
    input  wire signed [4:0] off_b,

    // The current macroblock's slot: a read port answering a cycle
    // later. It is read once, word by word, and never written.
    output reg  [6:0]  cur_ra,      // combinational: data the next cycle
    input  wire [31:0] cur_rd,

    // Row records for the frame writer.
    output reg         op_valid,
    output reg  [33:0] op_data,
    input  wire        op_room
);
    // -----------------------------------------------------------------
    // The line buffer: luma rows 12..15 and chroma rows 6..7 of every
    // macroblock of the row above, a word per four samples.
    // -----------------------------------------------------------------
    // Rows are 512 words apart (luma) and 256 (chroma), powers of two,
    // so an address is bits put side by side: up to 128 macroblocks
    // across, of which a 1280-sample picture uses 80.
    localparam integer LB_N = 3072;
    reg [31:0] lbuf [0:LB_N-1];
    reg [31:0] lb_q;
    reg        lb_we;
    reg [11:0] lb_wa;
    reg [31:0] lb_wd;
    reg [11:0] lb_ra;             // combinational, like cur_ra

    integer n;
    initial begin
        for (n = 0; n < LB_N; n = n + 1) lbuf[n] = 32'd0;
    end

    always @(posedge clk) begin
        if (lb_we) lbuf[lb_wa] <= lb_wd;
        lb_q <= lbuf[lb_ra];
    end

    // Where row `r` of a component of the macroblock at column `x`
    // lives in the line buffer (luma r = 0..3 for rows 12..15, chroma
    // r = 0..1 for rows 6..7), word `w` of it.
    function [11:0] lb_addr;
        input [1:0] plane;
        input [1:0] r;
        input [6:0] x;
        input [1:0] w;
        begin
            case (plane)
                2'd0:    lb_addr = {1'b0, r, x, w};
                2'd1:    lb_addr = {3'b100, r[0], x, w[0]};
                default: lb_addr = {3'b101, r[0], x, w[0]};
            endcase
        end
    endfunction

    // -----------------------------------------------------------------
    // The working store
    // -----------------------------------------------------------------
    // The address of sample (X, Y) of `plane` in its bank.
    function [6:0] w_addr;
        input [1:0]       plane;
        input [4:0]       x;
        input signed [4:0] y;
        begin
            if (plane == 2'd0)
                w_addr = y[4] ? {4'b1000, y[1:0], x[3]} : {1'b0, y[3:0], x[4:3]};
            else
                w_addr = y[4] ? {5'b10100, plane[1], y[0]} : {2'b11, plane[1], y[2:0], x[3]};
        end
    endfunction

    // Eight bytes turned by `r` bytes: position k of `v` goes to k + r.
    function [63:0] rotl8;
        input [63:0] v;
        input [2:0]  r;
        begin
            case (r)
                3'd0:    rotl8 = v;
                3'd1:    rotl8 = {v[55:0], v[63:56]};
                3'd2:    rotl8 = {v[47:0], v[63:48]};
                3'd3:    rotl8 = {v[39:0], v[63:40]};
                3'd4:    rotl8 = {v[31:0], v[63:32]};
                3'd5:    rotl8 = {v[23:0], v[63:24]};
                3'd6:    rotl8 = {v[15:0], v[63:16]};
                default: rotl8 = {v[7:0],  v[63:8]};
            endcase
        end
    endfunction

    // And back: position k of the result is byte k + r of `v`.
    function [63:0] rotr8;
        input [63:0] v;
        input [2:0]  r;
        begin
            case (r)
                3'd0:    rotr8 = v;
                3'd1:    rotr8 = {v[7:0],  v[63:8]};
                3'd2:    rotr8 = {v[15:0], v[63:16]};
                3'd3:    rotr8 = {v[23:0], v[63:24]};
                3'd4:    rotr8 = {v[31:0], v[63:32]};
                3'd5:    rotr8 = {v[39:0], v[63:40]};
                3'd6:    rotr8 = {v[47:0], v[63:48]};
                default: rotr8 = {v[55:0], v[63:56]};
            endcase
        end
    endfunction

    // The eight banks' ports.
    reg  [55:0] ra_r;           // read addresses, bank j at [7 j +: 7]
    reg  [2:0]  rrot;
    wire [63:0] bank_rd;
    reg  [55:0] s3_ra;          // write addresses, from the read ones
    reg  [2:0]  s3_rot;
    reg  [1:0]  s3_mk;
    reg  [47:0] s3_out;         // p2 lowest .. q2 highest: positions 1..6
    reg  [7:0]  wmask;

    // Which positions an operation writes back, by kind: a luma line
    // p2..q2, a chroma line p0 and q0 (8.7.2.3 and .4 change nothing
    // else of it), a word copied in positions 1..4.
    localparam [1:0] MK_NONE   = 2'd0;
    localparam [1:0] MK_LUMA   = 2'd1;
    localparam [1:0] MK_CHROMA = 2'd2;
    localparam [1:0] MK_LOAD   = 2'd3;
    always @* begin
        case (s3_mk)
            MK_LUMA:   wmask = 8'b0111_1110;
            MK_CHROMA: wmask = 8'b0001_1000;
            MK_LOAD:   wmask = 8'b0001_1110;
            default:   wmask = 8'b0000_0000;
        endcase
    end
    wire [63:0] wd_banks = rotl8({8'd0, s3_out, 8'd0}, s3_rot);
    reg  [7:0]  we_b;           // bank j's write enable at [j]
    always @* begin
        case (s3_rot)
            3'd0:    we_b = wmask;
            3'd1:    we_b = {wmask[6:0], wmask[7]};
            3'd2:    we_b = {wmask[5:0], wmask[7:6]};
            3'd3:    we_b = {wmask[4:0], wmask[7:5]};
            3'd4:    we_b = {wmask[3:0], wmask[7:4]};
            3'd5:    we_b = {wmask[2:0], wmask[7:3]};
            3'd6:    we_b = {wmask[1:0], wmask[7:2]};
            default: we_b = {wmask[0],   wmask[7:1]};
        endcase
    end

    h264_dbf_bank bank0 (.clk(clk), .we(we_b[0]),  .wa(s3_ra[6:0]),   .wd(wd_banks[7:0]),
                         .ra(ra_r[6:0]),   .rd(bank_rd[7:0]));
    h264_dbf_bank bank1 (.clk(clk), .we(we_b[1]), .wa(s3_ra[13:7]),  .wd(wd_banks[15:8]),
                         .ra(ra_r[13:7]),  .rd(bank_rd[15:8]));
    h264_dbf_bank bank2 (.clk(clk), .we(we_b[2]), .wa(s3_ra[20:14]), .wd(wd_banks[23:16]),
                         .ra(ra_r[20:14]), .rd(bank_rd[23:16]));
    h264_dbf_bank bank3 (.clk(clk), .we(we_b[3]), .wa(s3_ra[27:21]), .wd(wd_banks[31:24]),
                         .ra(ra_r[27:21]), .rd(bank_rd[31:24]));
    h264_dbf_bank bank4 (.clk(clk), .we(we_b[4]), .wa(s3_ra[34:28]), .wd(wd_banks[39:32]),
                         .ra(ra_r[34:28]), .rd(bank_rd[39:32]));
    h264_dbf_bank bank5 (.clk(clk), .we(we_b[5]), .wa(s3_ra[41:35]), .wd(wd_banks[47:40]),
                         .ra(ra_r[41:35]), .rd(bank_rd[47:40]));
    h264_dbf_bank bank6 (.clk(clk), .we(we_b[6]), .wa(s3_ra[48:42]), .wd(wd_banks[55:48]),
                         .ra(ra_r[48:42]), .rd(bank_rd[55:48]));
    h264_dbf_bank bank7 (.clk(clk), .we(we_b[7]), .wa(s3_ra[55:49]), .wd(wd_banks[63:56]),
                         .ra(ra_r[55:49]), .rd(bank_rd[63:56]));

    // What was read, in position order.
    wire [63:0] rd_pos  = rotr8(bank_rd, rrot);
    wire [31:0] rd_word = rd_pos[31:0];

    // -----------------------------------------------------------------
    // Control
    // -----------------------------------------------------------------
    localparam [2:0] PH_IDLE  = 3'd0;
    localparam [2:0] PH_LOAD  = 3'd1;   // copy the slot and the rows above in
    localparam [2:0] PH_FILT  = 3'd2;   // the 192 lines
    localparam [2:0] PH_EMITP = 3'd3;   // send the macroblock above's bottom rows
    localparam [2:0] PH_EMIT  = 3'd4;   // send what is final
    localparam [2:0] PH_EOP   = 3'd5;
    localparam [2:0] PH_DONE  = 3'd6;

    reg [2:0] ph;
    reg [7:0] t;              // step inside a phase: LOAD 0..119, FILT 0..195
    reg       emit_cur;       // PH_EMIT: sending the current macroblock (else the left)

    assign busy = (ph != PH_IDLE);

    wire       has_left = (mb_x != 7'd0);
    wire       has_top  = (mb_y != 7'd0);
    wire       h        = mb_x[0];          // the current macroblock's half

    // -----------------------------------------------------------------
    // Cycle 0: what this cycle starts — a copy, a line or a read for
    // the output — as a run of eight positions.
    // -----------------------------------------------------------------
    reg        o_col;         // along a column (else a row)
    reg [1:0]  o_plane;
    reg [4:0]  o_xs;
    reg signed [4:0] o_ys;

    // PH_LOAD: t 0..95 the slot's words in its order (luma rows of
    // four words, then Cb and Cr rows of two), t 96..119 the line
    // buffer's for the rows above (luma 16 words, Cb 4, Cr 4).
    wire        ld_top   = t[6:5] == 2'b11;               // t >= 96
    wire [4:0]  ld_j     = t[4:0];                        // t - 96, below 24
    wire [1:0]  ld_plane = ld_top ? ((ld_j[4]) ? (ld_j[2] ? 2'd2 : 2'd1) : 2'd0)
                                  : (!t[6] ? 2'd0 : (t[4] ? 2'd2 : 2'd1));
    wire        ld_luma  = (ld_plane == 2'd0);
    wire [1:0]  ld_w     = ld_top ? (ld_luma ? ld_j[1:0] : {1'b0, ld_j[0]})
                                  : (ld_luma ? t[1:0] : {1'b0, t[0]});
    wire [3:0]  ld_row   = ld_luma ? t[5:2] : {1'b0, t[3:1]};
    wire [1:0]  ld_trow  = ld_luma ? ld_j[3:2] : {1'b0, ld_j[1]};
    wire        ld_last  = t == (has_top ? 8'd119 : 8'd95);

    // PH_FILT: t 0..63 luma vertical (edge t[5:4], row t[3:0]), 64..127
    // luma horizontal (edge t[5:4], column t[3:0]), 128..191 chroma
    // (component t[5], horizontal t[4], edge t[3], row or column t[2:0]).
    wire        f_issue  = (ph == PH_FILT) && !(t[7] && t[6]);
    wire        f_luma   = !t[7];
    wire        f_vert   = f_luma ? !t[6] : !t[4];
    wire [1:0]  f_eb     = f_luma ? t[5:4] : {1'b0, t[3]};
    wire [3:0]  f_pos    = f_luma ? t[3:0] : {1'b0, t[2:0]};
    wire [1:0]  f_plane  = f_luma ? 2'd0 : (t[5] ? 2'd2 : 2'd1);
    wire [4:0]  f_eb4    = {1'b0, f_eb, 2'b00} - 5'd4;     // 4 e - 4

    // The edge's luma edge index and the segment the line is in.
    wire [1:0] f_le   = f_luma ? f_eb : {f_eb[0], 1'b0};
    wire [1:0] seg    = f_luma ? f_pos[3:2] : f_pos[2:1];
    reg  [2:0] bsm [0:255];
    always @(posedge clk) begin
        if (bs_we) bsm[bs_wa] <= bs_wd;
    end
    wire [2:0] op_bs_raw = bsm[{slot, !f_vert, f_le, seg}];

    // Is this edge filtered at all?
    wire mb_edge  = (f_eb == 2'd0);
    wire edge_on  = mb_edge ? (f_vert ? filt_left : filt_top)
                            : (filt_inner && !(f_luma && t8x8 && f_eb[0]));
    wire [2:0] op_bs = edge_on ? op_bs_raw : 3'd0;

    // indexA and indexB (8-453 to 8-455) of the line two cycles on, with
    // the QP of the macroblock on the other side of its edge in qPav:
    // this one's inside it, the left one's on its left edge, the one
    // above's on its top edge. A register, two cycles behind the line it
    // is made for, since a line starts every cycle of PH_FILT; before
    // that phase it is made for its first line, on the left edge. The
    // QPs and offsets it is made of are registered first: the
    // descriptor's ring is a block RAM, which answers 2.2 ns into the
    // cycle. (Until 10 December 2026 all three kinds of edge had their
    // indices made every cycle, and the line's edge chose among them.)
    reg  [5:0] qq_r, qn_r;
    reg  signed [4:0] oa_r, ob_r;
    function [11:0] index_ab;             // {indexA, indexB}
        input [5:0] qp_p;
        input [5:0] qp_q;
        reg [6:0] qpav;
        reg signed [7:0] ia_s, ib_s;
        begin
            qpav = ({1'b0, qp_p} + {1'b0, qp_q} + 7'd1) >> 1;
            ia_s = $signed({1'b0, qpav}) + {{3{oa_r[4]}}, oa_r};
            ib_s = $signed({1'b0, qpav}) + {{3{ob_r[4]}}, ob_r};
            index_ab = {ia_s[7] ? 6'd0 : ((ia_s > 8'sd51) ? 6'd51 : ia_s[5:0]),
                        ib_s[7] ? 6'd0 : ((ib_s > 8'sd51) ? 6'd51 : ib_s[5:0])};
        end
    endfunction

    // The line two cycles on, as PH_FILT's t numbers lines (above).
    wire [7:0] ix_t     = (ph != PH_FILT) ? 8'd0 : t + 8'd2;
    wire       ix_luma  = !ix_t[7];
    wire       ix_vert  = ix_luma ? !ix_t[6] : !ix_t[4];
    wire       ix_mbe   = ix_luma ? (ix_t[5:4] == 2'd0) : !ix_t[3];
    wire [1:0] ix_plane = ix_luma ? 2'd0 : (ix_t[5] ? 2'd2 : 2'd1);
    wire [5:0] qp_q = (ix_plane == 2'd0) ? qp_y : (ix_plane == 2'd1) ? qp_cb : qp_cr;
    wire [5:0] qp_l = (ix_plane == 2'd0) ? qp_y_left : (ix_plane == 2'd1) ? qp_cb_left : qp_cr_left;
    wire [5:0] qp_t = (ix_plane == 2'd0) ? qp_y_top  : (ix_plane == 2'd1) ? qp_cb_top  : qp_cr_top;
    wire [5:0] qp_n = !ix_mbe ? qp_q : ix_vert ? qp_l : qp_t;
    reg  [11:0] f_ix;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            f_ix <= 12'd0;
            qq_r <= 6'd0; qn_r <= 6'd0; oa_r <= 5'sd0; ob_r <= 5'sd0;
        end else begin
            qq_r <= qp_q;
            qn_r <= qp_n;
            oa_r <= off_a;
            ob_r <= off_b;
            f_ix <= index_ab(qn_r, qq_r);
        end
    end

    // -----------------------------------------------------------------
    // Emission
    // -----------------------------------------------------------------
    // PH_EMITP walks the rows above: er 0..3 luma (its rows 12..15),
    // 4..5 Cb and 6..7 Cr (rows 6..7). PH_EMIT walks a macroblock's
    // rows: luma 0..15, Cb 0..7, Cr 0..7 (32 rows); each either goes out
    // (header and words) or into the line buffer. A row's step ek 0
    // sends its header and reads its first word; step k sends word
    // k - 1 and reads word k.
    reg [5:0]  er;            // emission row, all planes
    reg [2:0]  ek;            // step inside the row
    wire [1:0] p_plane = !er[2] ? 2'd0 : (er[1] ? 2'd2 : 2'd1);
    wire [1:0] e_plane = (ph == PH_EMITP) ? p_plane :
                         (er[5:4] == 2'b00 ? 2'd0 : (er[3] ? 2'd2 : 2'd1));
    wire       e_luma  = (e_plane == 2'd0);
    wire [3:0] e_row   = e_luma ? er[3:0] : {1'b0, er[2:0]};
    wire [2:0] e_nw    = e_luma ? 3'd4 : 3'd2;
    wire       e_tolb  = (ph == PH_EMIT) && !last_row && (e_luma ? (e_row >= 4'd12) : (e_row >= 4'd6));
    wire [6:0] e_mbx   = (ph == PH_EMITP || emit_cur) ? mb_x : (mb_x - 7'd1);
    wire [1:0] e_lbr   = e_luma ? e_row[1:0] : {1'b0, e_row[0]};
    // The row's Y in the store: the rows above are negative.
    wire signed [4:0] e_ys = (ph == PH_EMITP) ? (e_luma ? {3'b111, er[1:0]} : {4'b1111, er[0]})
                                              : {1'b0, e_row};
    wire [1:0] e_aw    = ek[1:0];             // the word read this step

    // A header for row `row` of `p` at macroblock column `x`, macroblock
    // row `y` (in units of its own plane).
    function [33:0] header;
        input [3:0]  fr;
        input [1:0]  p;
        input [6:0]  x;
        input [10:0] yrow;
        begin
            header = {2'b01, fr, p, yrow,
                      (p == 2'd0) ? {x, 4'd0} : {1'b0, x, 3'd0},
                      1'b0, (p == 2'd0) ? 3'd3 : 3'd1};
        end
    endfunction

    // The row's y in its plane, for its header: the rows above (PH_EMITP)
    // are luma 12..15 and chroma 6..7 of the macroblock row above,
    // 16 (mb_y - 1) + 12 + r and 8 (mb_y - 1) + 6 + r; this macroblock's
    // are 16 mb_y + row and 8 mb_y + row. Bits side by side, where they
    // were additions.
    wire        e_up   = (ph == PH_EMITP);
    wire [6:0]  e_my   = e_up ? (mb_y - 7'd1) : mb_y;
    wire [10:0] e_yrow = e_luma ? {e_my, e_up ? {2'b11, er[1:0]} : e_row}
                                : {1'b0, e_my, e_up ? {2'b11, er[0]} : e_row[2:0]};

    // What this cycle sends (see the end of the sequence).
    wire        e_any  = (ph == PH_EMITP) || (ph == PH_EMIT);
    wire        op_hdr = e_any && (ek == 3'd0) && op_room && !e_tolb;
    wire        op_wrd = e_any && (ek != 3'd0) && !e_tolb;
    wire        op_eop = (ph == PH_EOP) && op_room;
    wire        lb_go  = (ph == PH_EMIT) && (ek != 3'd0) && e_tolb;

    // The run cycle 0 starts, and whether its result is written back.
    reg        o_go;          // a copy or a line: down the pipeline
    reg        o_ld;          // a copy: its data from the slot or the line buffer
    reg        o_lsrc;        // ... the line buffer
    reg [1:0]  o_mk;
    always @* begin
        o_col   = 1'b0;
        o_plane = 2'd0;
        o_xs    = 5'd0;
        o_ys    = 5'sd0;
        o_go    = 1'b0;
        o_ld    = 1'b0;
        o_lsrc  = 1'b0;
        o_mk    = MK_NONE;
        cur_ra  = t[6:0];
        lb_ra   = ld_luma ? lb_addr(2'd0, ld_trow, mb_x, ld_w)
                          : lb_addr(ld_plane, ld_trow, mb_x, ld_w);
        case (ph)
            PH_LOAD: begin
                // A word at X0 = 16 h + 4 w (8 h + 4 w), written at
                // positions 1..4 of a run from X0 - 1.
                o_go    = 1'b1;
                o_ld    = 1'b1;
                o_lsrc  = ld_top;
                o_mk    = MK_LOAD;
                o_plane = ld_plane;
                o_xs    = (ld_luma ? {h, ld_w, 2'b00} : {1'b0, h, ld_w[0], 2'b00}) - 5'd1;
                o_ys    = ld_top ? (ld_luma ? {3'b111, ld_trow} : {4'b1111, ld_trow[0]})
                                 : {1'b0, ld_row};
            end
            PH_FILT: begin
                o_go    = f_issue;
                o_mk    = f_issue ? (f_luma ? MK_LUMA : MK_CHROMA) : MK_NONE;
                o_plane = f_plane;
                o_col   = !f_vert;
                if (f_vert) begin
                    // Row f_pos, from X = 4 e - 4 of this half.
                    o_xs = (f_luma ? {h, 4'd0} : {1'b0, h, 3'd0}) + f_eb4;
                    o_ys = {1'b0, f_pos};
                end else begin
                    // Column f_pos of this half, from Y = 4 e - 4.
                    o_xs = f_luma ? {h, f_pos} : {1'b0, h, f_pos[2:0]};
                    o_ys = f_eb4;
                end
            end
            default: begin
                // PH_EMITP and PH_EMIT: word e_aw of the row.
                o_plane = e_plane;
                o_xs    = e_luma ? {e_mbx[0], e_aw, 2'b00} : {1'b0, e_mbx[0], e_aw[0], 2'b00};
                o_ys    = e_ys;
            end
        endcase
    end

    // Each bank's address, from the position it holds.
    wire [2:0] o_rot = o_xs[2:0] + o_ys[2:0];
    reg  [55:0] o_ra;
    reg  [2:0]  bk;
    reg  [4:0]  bx;
    reg  signed [4:0] by;
    reg  [3:0]  j;
    always @* begin
        o_ra = 56'd0;
        for (j = 4'd0; j < 4'd8; j = j + 4'd1) begin
            bk = j[2:0] - o_rot;
            bx = o_col ? o_xs : o_xs + {2'b00, bk};
            by = o_col ? o_ys + $signed({2'b00, bk}) : o_ys;
            o_ra[7 * j +: 7] = w_addr(o_plane, bx, by);
        end
    end

    // -----------------------------------------------------------------
    // The pipeline
    // -----------------------------------------------------------------
    reg         p0_v, p0_ld, p0_lsrc, p0_chroma;
    reg  [1:0]  p0_mk;
    reg  [2:0]  p0_bs;
    reg  [11:0] p0_ix;

    // Cycle 1: the banks read, the thresholds looked up.
    wire [7:0] tb_alpha;
    wire [4:0] tb_beta;
    wire [4:0] tb_tc0;
    h264_dbf_tables tables (
        .index_a(p0_ix[11:6]), .index_b(p0_ix[5:0]), .bs(p0_bs),
        .alpha(tb_alpha), .beta(tb_beta), .tc0(tb_tc0)
    );
    wire [31:0] ld_word = p0_lsrc ? lb_q : cur_rd;

    reg         s1_v, s1_chroma;
    reg  [1:0]  s1_mk;
    reg  [55:0] s1_ra;
    reg  [2:0]  s1_rot;
    reg  [63:0] s1_win;
    reg  [2:0]  s1_bs;
    reg  [7:0]  s1_alpha;
    reg  [4:0]  s1_beta, s1_tc0;

    wire [137:0] f_mid;
    h264_dbf_filter_a filter_a (
        .p3(s1_win[7:0]),   .p2(s1_win[15:8]),  .p1(s1_win[23:16]), .p0(s1_win[31:24]),
        .q0(s1_win[39:32]), .q1(s1_win[47:40]), .q2(s1_win[55:48]), .q3(s1_win[63:56]),
        .bs(s1_bs), .chroma(s1_chroma),
        .alpha(s1_alpha), .beta(s1_beta), .tc0(s1_tc0),
        .mid(f_mid)
    );

    // Cycle 2: what the line decided.
    reg         s2_v;
    reg  [1:0]  s2_mk;
    reg  [55:0] s2_ra;
    reg  [2:0]  s2_rot;
    reg  [137:0] s2_mid;

    wire [7:0] f_p2, f_p1, f_p0, f_q0, f_q1, f_q2;
    h264_dbf_filter_b filter_b (
        .mid(s2_mid),
        .p2o(f_p2), .p1o(f_p1), .p0o(f_p0), .q0o(f_q0), .q1o(f_q1), .q2o(f_q2)
    );

    // Cycle 3 registers the six results (s3_*); cycle 4 writes them.

    // -----------------------------------------------------------------
    // The sequence
    // -----------------------------------------------------------------
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ph <= PH_IDLE; t <= 8'd0; emit_cur <= 1'b0;
            done <= 1'b0;
            ra_r <= 56'd0; rrot <= 3'd0;
            p0_v <= 1'b0; p0_ld <= 1'b0; p0_lsrc <= 1'b0; p0_chroma <= 1'b0;
            p0_mk <= MK_NONE; p0_bs <= 3'd0; p0_ix <= 12'd0;
            s1_v <= 1'b0; s1_chroma <= 1'b0; s1_mk <= MK_NONE; s1_ra <= 56'd0; s1_rot <= 3'd0;
            s1_win <= 64'd0; s1_bs <= 3'd0; s1_alpha <= 8'd0; s1_beta <= 5'd0; s1_tc0 <= 5'd0;
            s2_v <= 1'b0; s2_mk <= MK_NONE; s2_ra <= 56'd0; s2_rot <= 3'd0; s2_mid <= 138'd0;
            s3_mk <= MK_NONE; s3_ra <= 56'd0; s3_rot <= 3'd0; s3_out <= 48'd0;
            er <= 6'd0; ek <= 3'd0;
            lb_we <= 1'b0; lb_wa <= 12'd0; lb_wd <= 32'd0;
            op_valid <= 1'b0; op_data <= 34'd0;
        end else begin
            done     <= 1'b0;

            // ---- the pipeline, every cycle ----
            ra_r      <= o_ra;
            rrot      <= o_rot;
            p0_v      <= o_go;
            p0_ld     <= o_ld;
            p0_lsrc   <= o_lsrc;
            p0_mk     <= o_mk;
            p0_chroma <= (o_plane != 2'd0);
            p0_bs     <= (ph == PH_FILT) ? op_bs : 3'd0;
            p0_ix     <= f_ix;

            s1_v      <= p0_v;
            s1_mk     <= p0_v ? p0_mk : MK_NONE;
            s1_chroma <= p0_chroma;
            s1_ra     <= ra_r;
            s1_rot    <= rrot;
            s1_win    <= p0_ld ? {24'd0, ld_word, 8'd0} : rd_pos;
            s1_bs     <= p0_ld ? 3'd0 : p0_bs;
            s1_alpha  <= tb_alpha;
            s1_beta   <= tb_beta;
            s1_tc0    <= tb_tc0;

            s2_v      <= s1_v;
            s2_mk     <= s1_v ? s1_mk : MK_NONE;
            s2_ra     <= s1_ra;
            s2_rot    <= s1_rot;
            s2_mid    <= f_mid;

            s3_mk     <= s2_v ? s2_mk : MK_NONE;
            s3_ra     <= s2_ra;
            s3_rot    <= s2_rot;
            s3_out    <= {f_q2, f_q1, f_q0, f_p0, f_p1, f_p2};

            case (ph)
                PH_IDLE: if (go) begin
                    ph <= PH_LOAD;
                    t  <= 8'd0;
                end

                // Cycle t asks the slot (or the line buffer) for word t;
                // it answers the cycle after, in the pipeline's cycle 1.
                PH_LOAD: begin
                    t <= t + 8'd1;
                    if (ld_last) begin
                        ph <= PH_FILT;
                        t  <= 8'd0;
                    end
                end

                // A line a cycle, then four cycles for the last to land.
                PH_FILT: begin
                    t <= t + 8'd1;
                    if (t == 8'd195) begin
                        t  <= 8'd0;
                        er <= 6'd0;
                        ek <= 3'd0;
                        if (has_top) begin
                            ph <= PH_EMITP;
                        end else if (has_left) begin
                            ph       <= PH_EMIT;
                            emit_cur <= 1'b0;
                        end else if (last_col) begin
                            ph       <= PH_EMIT;
                            emit_cur <= 1'b1;
                        end else begin
                            ph <= PH_DONE;
                        end
                    end
                end

                // The macroblock above's bottom rows, final now: luma
                // rows -4..-1 (its rows 12..15), chroma -2..-1 (6..7).
                PH_EMITP: begin
                    if (ek == 3'd0) begin
                        if (op_room) ek <= 3'd1;
                    end else begin
                        if (ek == e_nw) begin
                            ek <= 3'd0;
                            er <= er + 6'd1;
                            if (er == 6'd7) begin
                                er <= 6'd0;
                                if (has_left) begin
                                    ph       <= PH_EMIT;
                                    emit_cur <= 1'b0;
                                end else if (last_col) begin
                                    ph       <= PH_EMIT;
                                    emit_cur <= 1'b1;
                                end else begin
                                    ph <= PH_DONE;
                                end
                            end
                        end else begin
                            ek <= ek + 3'd1;
                        end
                    end
                end

                // What is final: a row either goes out as a header and
                // its words, or into the line buffer.
                PH_EMIT: begin
                    if (ek == 3'd0) begin
                        if (e_tolb || op_room) ek <= 3'd1;
                    end else begin
                        // Word ek - 1 has been read (`lb_go`, `op_wrd`).
                        if (ek == e_nw) begin
                            ek <= 3'd0;
                            er <= er + 6'd1;
                            if (er == 6'd31) begin
                                er <= 6'd0;
                                if (!emit_cur && last_col) begin
                                    emit_cur <= 1'b1;
                                end else if (last_col && last_row) begin
                                    ph <= PH_EOP;
                                end else begin
                                    ph <= PH_DONE;
                                end
                            end
                        end else begin
                            ek <= ek + 3'd1;
                        end
                    end
                end

                PH_EOP: if (op_room) ph <= PH_DONE;

                PH_DONE: begin
                    done <= 1'b1;
                    ph   <= PH_IDLE;
                end

                default: ph <= PH_IDLE;
            endcase

            // What the emission writes, by enables of their own out of
            // the case: a row's header, a word of it, the picture's end,
            // or a word into the line buffer. Inside the case each bit of
            // op_data and of the line buffer's write had a choice
            // between itself and its values too (until 10 December 2026).
            op_valid <= op_hdr || op_wrd || op_eop;
            if (op_hdr || op_wrd || op_eop)
                op_data <= op_hdr ? header(frame, e_plane, e_mbx, e_yrow) :
                           op_eop ? {2'b10, 32'd0} : {2'b00, rd_word};
            lb_we <= lb_go;
            if (lb_go) begin
                lb_wa <= lb_addr(e_plane, e_lbr, e_mbx, ek[1:0] - 2'd1);
                lb_wd <= rd_word;
            end
        end
    end

endmodule
