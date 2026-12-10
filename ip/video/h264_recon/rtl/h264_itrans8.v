// h264_itrans8 — the 8x8 inverse transform of ITU-T H.264 §8.5.13.2.
//
// What it does
//   Takes a block's sixty-four scaled coefficients d[i][j] one a cycle
//   in raster order — row i = 0 first, j = 0..7 along it — and gives
//   back r = (m + 32) >> 6 (8-354's counterpart for 8x8) as sixteen
//   words of four ten-bit residuals: rows in order, the left half of a
//   row and then the right. That is the residual buffer's own layout,
//   a row of a 4x4 block a word, so an 8x8-transformed macroblock looks
//   to the stage after this one like any other.
//
//   The order of the passes is the specification's: each row first
//   ("each (horizontal) row of scaled transform coefficients is
//   transformed"), then each column of the result. The `>> 1`s and
//   `>> 2`s truncate, so the other order is a different function.
//
// One butterfly, and two shift registers instead of a transposition
//   The one-dimensional transform is written once (`bf`) and used for a
//   row on the cycle its eighth coefficient arrives and for a column on
//   each of the eight cycles after the block's last row.
//
//   A row's eight results go into the top eight lanes of `s`, a chain
//   of sixty-four sixteen-bit lanes that moves down one lane a cycle
//   while coefficients arrive. Eight rows later lane 8k + j holds
//   g[k][j], and lanes 0, 8, .. 56 are column 0. Eight more shifts walk
//   the columns past those eight taps. Nothing is ever selected out of
//   the chain by a computed index: the registers turn under the taps,
//   as `h264_deblock`'s do, and a lane costs its flip-flops only.
//
//   A column's eight results belong to eight different rows, so each
//   row keeps a chain of its own (`o0`..`o7`, ten bits a lane) that
//   takes one result a cycle; after the eighth it holds the row, column
//   0 lowest, and the sixteen words are read out of them.
//
// Widths
//   8.5.13.2's bitstream constraint keeps every intermediate value of a
//   conforming stream inside sixteen bits, so the chain holds sixteen;
//   the butterfly itself is twenty wide, the margin `h264_itrans4` had
//   until 10 December 2026. The same constraint keeps r inside -512..511.
//
// Timing
//   `in_valid` high for the block's 64 coefficients, with or without
//   gaps. **At least one cycle must pass between a block's last
//   coefficient and the next block's first**: the eighth column shares
//   the butterfly with nothing only then. `busy` is high from a block's
//   first coefficient until its last word has left; the words of a
//   block come out on the sixteen cycles that follow its column pass
//   and the register behind it, which is 10 to 25 cycles after its last
//   coefficient. (9 to 24 until 3 December 2026: a column's butterfly
//   and its rounding were one cycle, and with the rest of `h264_recon`
//   inside 9 ns that was its latest path, 9.9.)
module h264_itrans8 (
    input  wire               clk,
    input  wire               rst_n,
    input  wire               in_valid,
    input  wire signed [15:0] in_d,
    input  wire        [1:0]  in_tag,
    output wire               busy,
    output reg                out_valid,
    output reg         [3:0]  out_idx,      // {row[2:0], right half}
    output reg         [1:0]  out_tag,
    // Columns 0..3 or 4..7 of the row, the leftmost in bits 9:0.
    output reg         [39:0] out_data
);
    // The one-dimensional transform of 8.5.13.2, eight in and eight
    // out. The clause's two sets of intermediate values, e and f, are a
    // and b here, each numbered as the clause numbers it: a0 is e0 = d0 +
    // d4, a4 is e2 = d0 - d4, a2 is e4, a6 is e6 and the odd ones are
    // e1, e3, e5, e7 in order; b likewise for f.
    function [159:0] bf;
        input signed [19:0] v0, v1, v2, v3, v4, v5, v6, v7;
        reg signed [19:0] a0, a1, a2, a3, a4, a5, a6, a7;
        reg signed [19:0] b0, b1, b2, b3, b4, b5, b6, b7;
        begin
            a0 = v0 + v4;
            a4 = v0 - v4;
            a2 = (v2 >>> 1) - v6;
            a6 = v2 + (v6 >>> 1);
            b0 = a0 + a6;
            b2 = a4 + a2;
            b4 = a4 - a2;
            b6 = a0 - a6;
            a1 = v5 - v3 - v7 - (v7 >>> 1);
            a3 = v1 + v7 - v3 - (v3 >>> 1);
            a5 = v7 - v1 + v5 + (v5 >>> 1);
            a7 = v3 + v5 + v1 + (v1 >>> 1);
            b1 = a1 + (a7 >>> 2);
            b7 = a7 - (a1 >>> 2);
            b3 = a3 + (a5 >>> 2);
            b5 = (a3 >>> 2) - a5;
            bf = {b0 - b7, b2 - b5, b4 - b3, b6 - b1,
                  b6 + b1, b4 + b3, b2 + b5, b0 + b7};
        end
    endfunction

    function signed [19:0] sx;
        input [15:0] v;
        begin
            sx = {{4{v[15]}}, v};
        end
    endfunction

    // r = (m + 32) >> 6, ten bits.
    function [9:0] fin;
        input signed [19:0] m;
        reg signed [19:0] r;
        begin
            r = (m + 20'sd32) >>> 6;
            fin = r[9:0];
        end
    endfunction

    // The row being gathered.
    reg signed [15:0] g0, g1, g2, g3, g4, g5, g6;
    reg        [2:0]  in_col;
    reg        [2:0]  in_row;
    reg        [1:0]  blk_tag;

    // The chain: lane n at [16 n +: 16]. Not reset: every lane a column
    // reads was written by the rows of the same block, and a chain with
    // no reset is one the flow can keep in shift-register lookup tables
    // between the taps.
    reg [1023:0] s;

    // The column pass and the read-out.
    reg        colp;
    reg [2:0]  col;
    reg        outp;
    reg [3:0]  outn;
    reg [1:0]  col_tag;
    reg [79:0] o0, o1, o2, o3, o4, o5, o6, o7;
    // A column's eight results, between the butterfly and their rounding.
    reg         colq;
    reg [159:0] yq;

    assign busy = in_valid || (in_col != 3'd0) || (in_row != 3'd0) || colp || colq || outp ||
                  out_valid;

    wire row_end = in_valid && (in_col == 3'd7);

    // The butterfly's eight inputs: the column at the taps, or the row.
    // Chosen in front of it, so that there is one butterfly: a choice
    // between two calls of `bf` is two of them.
    wire [15:0] x0 = colp ? s[15:0]    : g0;
    wire [15:0] x1 = colp ? s[143:128] : g1;
    wire [15:0] x2 = colp ? s[271:256] : g2;
    wire [15:0] x3 = colp ? s[399:384] : g3;
    wire [15:0] x4 = colp ? s[527:512] : g4;
    wire [15:0] x5 = colp ? s[655:640] : g5;
    wire [15:0] x6 = colp ? s[783:768] : g6;
    wire [15:0] x7 = colp ? s[911:896] : in_d;
    wire [159:0] y = bf(sx(x0), sx(x1), sx(x2), sx(x3), sx(x4), sx(x5), sx(x6), sx(x7));

    // The row's results as the chain keeps them.
    wire [127:0] yrow = {y[155:140], y[135:120], y[115:100], y[95:80],
                         y[75:60],   y[55:40],   y[35:20],   y[15:0]};

    // The word being read out: row outn[3:1], half outn[0].
    reg [79:0] orow;
    always @* begin
        case (outn[3:1])
            3'd0:    orow = o0;
            3'd1:    orow = o1;
            3'd2:    orow = o2;
            3'd3:    orow = o3;
            3'd4:    orow = o4;
            3'd5:    orow = o5;
            3'd6:    orow = o6;
            default: orow = o7;
        endcase
    end

    // The chain shifts in a process of its own, on the clock alone, so
    // that its having no reset is said rather than left for the flow to
    // warn about (S0013: a register assigned beside an asynchronous reset
    // but not under it). The same flip-flops as when it shared the
    // process below.
    always @(posedge clk) begin
        if (in_valid || colp) s <= {16'd0, s[1023:16]};
        if (row_end) s[1023:896] <= yrow;
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            g0 <= 16'sd0; g1 <= 16'sd0; g2 <= 16'sd0; g3 <= 16'sd0;
            g4 <= 16'sd0; g5 <= 16'sd0; g6 <= 16'sd0;
            in_col <= 3'd0; in_row <= 3'd0; blk_tag <= 2'd0;
            colp <= 1'b0; col <= 3'd0; outp <= 1'b0; outn <= 4'd0; col_tag <= 2'd0;
            colq <= 1'b0; yq <= 160'd0;
            o0 <= 80'd0; o1 <= 80'd0; o2 <= 80'd0; o3 <= 80'd0;
            o4 <= 80'd0; o5 <= 80'd0; o6 <= 80'd0; o7 <= 80'd0;
            out_valid <= 1'b0; out_idx <= 4'd0; out_tag <= 2'd0; out_data <= 40'd0;
        end else begin
            out_valid <= 1'b0;

            // ---- rows in ----
            if (in_valid) begin
                if (in_col == 3'd0 && in_row == 3'd0) blk_tag <= in_tag;
                case (in_col)
                    3'd0: g0 <= in_d;
                    3'd1: g1 <= in_d;
                    3'd2: g2 <= in_d;
                    3'd3: g3 <= in_d;
                    3'd4: g4 <= in_d;
                    3'd5: g5 <= in_d;
                    3'd6: g6 <= in_d;
                    default: begin
                        in_row <= in_row + 3'd1;
                        if (in_row == 3'd7) begin
                            colp    <= 1'b1;
                            col     <= 3'd0;
                            col_tag <= blk_tag;
                        end
                    end
                endcase
                in_col <= in_col + 3'd1;
            end

            // ---- columns ----
            colq <= colp;
            if (colp) begin
                yq  <= y;
                col <= col + 3'd1;
                if (col == 3'd7) colp <= 1'b0;
            end
            if (colq) begin
                o0 <= {fin(yq[19:0]),    o0[79:10]};
                o1 <= {fin(yq[39:20]),   o1[79:10]};
                o2 <= {fin(yq[59:40]),   o2[79:10]};
                o3 <= {fin(yq[79:60]),   o3[79:10]};
                o4 <= {fin(yq[99:80]),   o4[79:10]};
                o5 <= {fin(yq[119:100]), o5[79:10]};
                o6 <= {fin(yq[139:120]), o6[79:10]};
                o7 <= {fin(yq[159:140]), o7[79:10]};
                // The last column: the words go out from the next cycle.
                if (!colp) begin
                    outp <= 1'b1;
                    outn <= 4'd0;
                end
            end

            // ---- words out ----
            if (outp) begin
                out_valid <= 1'b1;
                out_idx   <= outn;
                out_tag   <= col_tag;
                out_data  <= outn[0] ? orow[79:40] : orow[39:0];
                outn      <= outn + 4'd1;
                if (outn == 4'd15) outp <= 1'b0;
            end
        end
    end
endmodule
