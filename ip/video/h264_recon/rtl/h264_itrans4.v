// h264_itrans4 — the 4x4 inverse transform of ITU-T H.264 §8.5.12.2,
// and the 4x4 Hadamard of §8.5.10 (8-320) on the same butterflies.
//
// What it does
//   Takes a block's sixteen scaled coefficients d[i][j] one a cycle in
//   raster order — row i = 0 first, j = 0..3 along it — and gives back
//   the sixteen results a row of four at a time, rows in order.
//
//   `had` low: the transform of 8-338 to 8-353 followed by 8-354,
//   r = (h + 32) >> 6, ten bits signed each. The bitstream constraint on
//   h (8-353's range note, at most 2^15 - 33) keeps r inside -512..511,
//   so ten bits are the whole answer for a conforming stream.
//
//   `had` high: the Hadamard f = A c A of 8-320, A = [1 1 1 1; 1 1 -1 -1;
//   1 -1 -1 1; 1 -1 1 -1], unscaled, sixteen bits signed each. It is the
//   same pair of passes with the two `>> 1`s of 8-340 / 8-341 removed:
//   e0 + e3 = d0 + d1 + d2 + d3, e1 + e2 = d0 + d1 - d2 - d3,
//   e1 - e2 = d0 - d1 - d2 + d3 and e0 - e3 = d0 - d1 + d2 - d3, which
//   are A's four rows.
//
// Widths
//   Sixteen bits throughout, which is what 8.5.12's constraints give a
//   conforming stream: every d, e, f, g and h of 8-338 to 8-353 within
//   -2^15..2^15 - 1 (h within 2^15 - 33, so h + 32 does not wrap), and
//   8.5.10's f of the Hadamard likewise. The Hadamard's row pass has no
//   constraint of its own, but it has no shift either: it is additions
//   and subtractions only, so worked modulo 2^16 it gives every f that
//   the constraint allows exactly. A stream that breaks the constraints
//   comes out wrong here, as it may (until 10 December 2026 this was
//   twenty bits wide, four of them a margin nothing conforming uses).
//
// The order of the passes is the specification's: rows first
// ("each (horizontal) row ... is transformed"), then columns. The
// `>> 1`s truncate, so the other order is not the same function.
//
// Timing
//   `in_valid` may be high every cycle: a block's last coefficient
//   arrives, and its four rows leave over the four cycles after the
//   next edge while the next block's rows are already coming in. `tag`
//   travels with the block. `had` is sampled with the block's first
//   coefficient and must not change until its last.
//
//   A Hadamard block's rows leave slower: each is held four cycles,
//   `out_col` counting 0..3 under it, so that the caller can take one
//   value a cycle through one multiplier. Nothing may enter for the
//   sixteen cycles a Hadamard block takes to leave (h264_residual waits
//   for it anyway).
//
// The column pass works out one row of results a cycle, the row being
// sent next, straight from the row pass's four registers: output row k
// of column j is a +- b with a = x0 +- x2 and b = x1 +- x3 (one of them
// halved, 8-340 / 8-341), the signs and the halving chosen by k. The
// next block's first row lands in `rows0` on the edge the last of these
// rows is registered, so the registers hold for exactly as long as they
// are read. (Until 10 December 2026 four whole butterflies worked out
// all sixteen results on one edge into four more 80-bit registers, and
// a four-way choice sent them: the same sums, regrouped, twice the
// adders and 320 flip-flops more.)
module h264_itrans4 (
    input  wire               clk,
    input  wire               rst_n,
    input  wire               in_valid,
    input  wire signed [15:0] in_d,
    input  wire               had,
    input  wire        [5:0]  in_tag,
    output reg                out_valid,
    output reg         [1:0]  out_row,
    // With `out_had`, which value of the row is the one being taken now.
    output reg         [1:0]  out_col,
    output reg         [5:0]  out_tag,
    output reg                out_had,
    // Row `out_row`, column j in bits [16*j +: 16]. With `had` low only
    // the low ten bits of each are meaningful (and sign-extended).
    output wire        [63:0] out_data
);
    // One one-dimensional transform: four in, four out, sixteen bits.
    function [63:0] butterfly;
        input signed [15:0] x0, x1, x2, x3;
        input               h;
        reg signed [15:0] e0, e1, e2, e3;
        begin
            e0 = x0 + x2;                                    // 8-338
            e1 = x0 - x2;                                    // 8-339
            e2 = h ? (x1 - x3) : ((x1 >>> 1) - x3);          // 8-340
            e3 = h ? (x1 + x3) : (x1 + (x3 >>> 1));          // 8-341
            butterfly = {e0 - e3, e1 - e2, e1 + e2, e0 + e3}; // 8-342 .. 8-345
        end
    endfunction

    // The row being gathered.
    reg signed [15:0] g0, g1, g2;
    reg        [1:0]  in_col;
    reg        [1:0]  in_rowi;
    reg               blk_had;
    reg        [5:0]  blk_tag;

    // The row pass results, row by row: f[i][j] at rows[i][16*j +: 16].
    reg        [63:0] rows0, rows1, rows2, rows3;

    wire        [63:0] row_out = butterfly(g0, g1, g2, in_d, blk_had);

    // The column pass, one output row a cycle: row `ck` of each column.
    reg               col_go;
    reg        [5:0]  col_tag;
    reg               col_had;
    wire       [1:0]  ck   = col_go ? 2'd0 : out_row + 2'd1;
    wire              k03  = (ck == 2'd0) || (ck == 2'd3);
    wire              hd   = col_go ? col_had : out_had;
    function [15:0] colrow;
        input signed [15:0] x0, x1, x2, x3;
        input        [1:0]  k;
        input               k03, h;
        reg signed [15:0] a, p, q, b;
        begin
            a = (k == 2'd1 || k == 2'd2) ? (x0 - x2) : (x0 + x2);   // e1 : e0
            p = (k03 || h) ? x1 : (x1 >>> 1);
            q = (k03 && !h) ? (x3 >>> 1) : x3;
            b = k03 ? (p + q) : (p - q);                            // e3 : e2
            colrow = k[1] ? (a - b) : (a + b);                      // 8-342 .. 8-345
        end
    endfunction
    wire       [63:0] crow = {colrow(rows0[63:48], rows1[63:48], rows2[63:48], rows3[63:48], ck, k03, hd),
                              colrow(rows0[47:32], rows1[47:32], rows2[47:32], rows3[47:32], ck, k03, hd),
                              colrow(rows0[31:16], rows1[31:16], rows2[31:16], rows3[31:16], ck, k03, hd),
                              colrow(rows0[15:0],  rows1[15:0],  rows2[15:0],  rows3[15:0],  ck, k03, hd)};

    // A row's last coefficient: its row pass is written.
    wire              row_we = in_valid && (in_col == 2'd3);

    // The row being sent.
    reg        [63:0] sel;
    // The next row goes in: at a block's column pass, and after each row
    // but the last -- a Hadamard row after its fourth value.
    wire next_row = out_valid && (out_row != 2'd3) && (!out_had || out_col == 2'd3);

    // 8-354 on each, or the Hadamard result as it stands.
    function [15:0] finish;
        input signed [15:0] h;
        input               hd;
        reg signed [15:0] r;
        begin
            r = (h + 16'sd32) >>> 6;
            finish = hd ? h : {{6{r[9]}}, r[9:0]};
        end
    endfunction

    assign out_data = {finish(sel[63:48], out_had), finish(sel[47:32], out_had),
                       finish(sel[31:16], out_had), finish(sel[15:0],  out_had)};

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            g0 <= 16'sd0; g1 <= 16'sd0; g2 <= 16'sd0;
            in_col <= 2'd0; in_rowi <= 2'd0;
            blk_had <= 1'b0; blk_tag <= 6'd0;
            rows0 <= 64'd0; rows1 <= 64'd0; rows2 <= 64'd0; rows3 <= 64'd0;
            col_go <= 1'b0; col_tag <= 6'd0; col_had <= 1'b0;
            sel <= 64'd0;
            out_valid <= 1'b0; out_row <= 2'd0; out_col <= 2'd0; out_tag <= 6'd0; out_had <= 1'b0;
        end else begin
            col_go <= 1'b0;
            if (in_valid) begin
                if (in_col == 2'd0 && in_rowi == 2'd0) begin
                    blk_had <= had;
                    blk_tag <= in_tag;
                end
                if (in_col == 2'd3) begin
                    if (in_rowi == 2'd3) begin
                        col_go  <= 1'b1;
                        col_tag <= blk_tag;
                        col_had <= blk_had;
                    end
                    in_rowi <= in_rowi + 2'd1;
                end
                in_col <= in_col + 2'd1;
            end
            // Each register by its own enable and with one value: written
            // inside the case above, the flow gave each bit a choice
            // between itself and that value as well (until 10 December
            // 2026, some 200 lookup tables).
            if (in_valid && in_col == 2'd0) g0 <= in_d;
            if (in_valid && in_col == 2'd1) g1 <= in_d;
            if (in_valid && in_col == 2'd2) g2 <= in_d;
            if (row_we && in_rowi == 2'd0) rows0 <= row_out;
            if (row_we && in_rowi == 2'd1) rows1 <= row_out;
            if (row_we && in_rowi == 2'd2) rows2 <= row_out;
            if (row_we && in_rowi == 2'd3) rows3 <= row_out;

            // Column pass: output row ck of every column.
            if (col_go || next_row) sel <= crow;
            if (col_go) begin
                out_valid <= 1'b1;
                out_row   <= 2'd0;
                out_col   <= 2'd0;
                out_tag   <= col_tag;
                out_had   <= col_had;
            end else if (out_valid) begin
                if (out_had) out_col <= out_col + 2'd1;
                if (next_row) out_row <= out_row + 2'd1;
                else if (!out_had || out_col == 2'd3) out_valid <= 1'b0;
            end
        end
    end
endmodule
