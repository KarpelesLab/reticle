// idct_red — the reduced inverse DCTs: an 8x8 block's twelve-bit
// coefficients in, by address, and N x N nine-bit samples out, N = 4, 2
// or 1, which is the block decoded to a half, a quarter or an eighth of
// its size. `jpeg_dec` decodes to a fraction of a picture's size with it.
//
// What it does
//   T.81 defines no reduced decode, so the arithmetic is this design's
//   choice (the package README, "The reduced transforms", says why and
//   how it relates to libjpeg's scaled decode). Each output is the
//   N-point inverse DCT of the block's lowest N x N coefficients, kept at
//   the 8-point transform's normalisation, so a flat block keeps its
//   level:
//
//       f_N[y][x] = 1/4 sum over u, v < N of C(u) C(v) F[v][u]
//                   cos((2x+1) u pi / 2N) cos((2y+1) v pi / 2N)
//
//   C(0) = 1/sqrt(2), C(k) = 1 otherwise. Every result is saturated to
//   [-256, 255], as `idct8`'s are; the +128 is the caller's.
//
//   * N = 1 (`c_sc` 3): f = (F[0][0] + 4) >>> 3, exactly F[0][0] / 8
//     rounded half up.
//   * N = 2 (`c_sc` 2): the cosines are all +-1/sqrt(2), so the transform
//     is a 2x2 Hadamard: f[y][x] = (F00 +- F01 +- F10 +- F11 + 4) >>> 3,
//     F01's sign negative at x = 1, F10's at y = 1, F11's their product.
//     Exact: the real-number transform rounded half up.
//   * N = 4 (`c_sc` 1): `idct8`'s arithmetic on the even half of its
//     constants. cos((2n+1) k pi / 8) = cos((2n+1) 2k pi / 16), so the
//     4-point constants K4[n][k] = round(8192 C(k)/2 cos((2n+1) k pi/8))
//     are exactly `idct8`'s K[n][2k]: 2896, 3784, 2896, 1567 for n = 0
//     and 2896, 1567, -2896, -3784 for n = 1, with K4[3-n][k] =
//     (-1)^k K4[n][k]. Pass 1 down the four columns rounds to four
//     fractional bits ((s + 2^8) >>> 9), pass 2 along the rows to an
//     integer ((s + 2^16) >>> 17), then saturates. So the result is,
//     bit for bit, what `idct8` would give for the block with F[v][u]
//     moved to F[2v][2u] and every other coefficient zero, read at its
//     top-left 4 x 4: which is how the test's model computes it.
//
//   The coefficient port is `idct8`'s: two banks, the caller writes
//   F[v][u] at v*8 + u while `c_ready` is high, in any order, only the
//   non-zero ones, and ends the block with `c_done` (with or after its
//   last write), giving the block's `c_sc` and `c_tag` then. A
//   coefficient with u or v of 4 or more is dropped on the way in, so
//   the caller may send them all; a bank holds sixteen words and a mask,
//   and an unwritten word reads as zero.
//
//   Rows come out in order, block after block: `o_data[9x +: 9]` is
//   f_N[o_row][x] for x < N, signed, the lanes above N zero; `o_last`
//   marks a block's row N - 1.
//
// Timing
//   N = 4 is two multipliers in `idct8`'s schedule at half its size:
//   four reads a vector, one input a cycle, even inputs to E[0..1], odd
//   to O[0..1]; a shadow takes them when the vector's last product
//   arrives, and out[n] = E[n] + O[n], out[3-n] = E[n] - O[n] are formed
//   one a cycle from it while the next vector accumulates. Pass 1's
//   outputs go into a sixteen-word transpose memory, pass 2's into the
//   row. 32 reads a block and one cycle to start the next: 33 cycles a
//   block. Pass 2 starts the cycle after pass 1's last read; row y reads
//   mid[y][3] four cycles after that read and 4y cycles later, and it
//   was written at the end of cycle 3 + y, so in time with nothing to
//   spare for row 0 (README, "The reduced transforms").
//   N = 2 and N = 1 need no multiplier: the four lowest coefficients are
//   also caught in registers as they are written, and a row comes a
//   cycle from them, once nothing of an N = 4 block is still in the
//   pipeline (so rows stay in order when blocks of different sizes
//   follow each other): 2 and 1 cycles a block.
//   The only stall is the output: a row that is ready while the one
//   before has not been taken stops everything but the coefficient port.
module idct_red #(
    parameter TAGW = 8
) (
    input  wire            clk,
    input  wire            rst_n,
    // Coefficients of the next block.
    output wire            c_ready,
    input  wire            c_we,
    input  wire [5:0]      c_addr,
    input  wire [11:0]     c_data,
    input  wire            c_done,
    input  wire [1:0]      c_sc,        // 1: 4x4, 2: 2x2, 3: 1x1; 0 is taken as 1
    input  wire [TAGW-1:0] c_tag,
    // Rows: o_data[9x +: 9] is f_N[o_row][x], signed.
    output reg             o_valid,
    input  wire            o_ready,
    output reg  [1:0]      o_row,
    output reg             o_last,
    output reg  [35:0]     o_data,
    output reg  [TAGW-1:0] o_tag
);
    // ------------------------------------------------------------------
    // The two banks: sixteen twelve-bit words each, at {bank, v, u}, and
    // a mask that makes an unwritten word zero. The four lowest
    // coefficients are also kept in registers of their own, which is all
    // N = 2 and N = 1 read.
    // ------------------------------------------------------------------
    reg [11:0]  cm [0:31];
    reg [15:0]  nz0, nz1;
    reg [1:0]   full;
    reg         fb;          // the bank being filled
    reg         cb;          // the bank read next
    reg [1:0]   sc0, sc1;
    reg [TAGW-1:0] tag0, tag1;
    // F[0][0], F[0][1], F[1][0], F[1][1]: bank b's in bits [12b +: 12].
    reg [23:0]  lo00, lo01, lo10, lo11;

    assign c_ready = ~full[fb];

    wire        c_keep = c_we & c_ready & ~c_addr[5] & ~c_addr[2];
    wire [3:0]  c_wa   = {c_addr[4:3], c_addr[1:0]};

    wire [1:0]  sc_cb  = cb ? sc1 : sc0;
    wire        dir_cb = sc_cb[1];       // 2x2 or 1x1: no multiplier

    // ------------------------------------------------------------------
    // N = 4. The read sequencer: vectors 0..3 are pass 1's columns,
    // 4..7 pass 2's rows; k is the input index within the vector.
    // ------------------------------------------------------------------
    reg        rd_act;
    reg [2:0]  rd_vec;
    reg [1:0]  rd_k;
    reg [TAGW-1:0] rd_tag;

    wire adv;                   // everything of N = 4 advances together

    // Pass 2's input: mid[y][u] at {y, u}, 18 bits signed.
    reg [17:0] tm [0:15];

    wire [3:0]  c_rd  = {rd_k, rd_vec[1:0]};                 // v = k, u = vec
    wire        c_nz  = cb ? nz1[c_rd] : nz0[c_rd];
    wire [11:0] c_val = c_nz ? cm[{cb, c_rd}] : 12'd0;
    wire [17:0] t_val = tm[{rd_vec[1:0], rd_k}];             // y = vec, u = k
    wire [17:0] rd_x  = rd_vec[2] ? t_val : {{6{c_val[11]}}, c_val};

    wire start4    = ~rd_act & full[cb] & ~dir_cb;
    wire bank_done = adv & rd_act & ~rd_vec[2] & (rd_vec[1:0] == 2'd3) & (rd_k == 2'd3);

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            rd_act <= 1'b0;
            rd_vec <= 3'd0;
            rd_k <= 2'd0;
            rd_tag <= {TAGW{1'b0}};
        end else if (adv) begin
            if (start4) begin
                rd_act <= 1'b1;
                rd_vec <= 3'd0;
                rd_k <= 2'd0;
                rd_tag <= cb ? tag1 : tag0;
            end else if (rd_act) begin
                rd_k <= rd_k + 2'd1;
                if (rd_k == 2'd3) begin
                    rd_vec <= rd_vec + 3'd1;
                    if (rd_vec == 3'd7) rd_act <= 1'b0;
                end
            end
        end
    end

    // Stage 1: the input and its index.
    reg               s1_v, s1_last;
    reg [1:0]         s1_k;
    reg [2:0]         s1_vec;
    reg signed [17:0] s1_x;
    reg [TAGW-1:0]    s1_tag;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            s1_v <= 1'b0;
            s1_last <= 1'b0;
            s1_k <= 2'd0;
            s1_vec <= 3'd0;
            s1_x <= 18'sd0;
            s1_tag <= {TAGW{1'b0}};
        end else if (adv) begin
            s1_v <= rd_act;
            s1_last <= rd_act & (rd_k == 2'd3);
            s1_k <= rd_k;
            s1_vec <= rd_vec;
            s1_x <= rd_x;
            s1_tag <= rd_tag;
        end
    end

    // K4[n][k] for n = 0, 1.
    function signed [12:0] kc;
        input       n;
        input [1:0] k;
        begin
            case ({n, k})
                3'b0_00, 3'b0_10, 3'b1_00: kc = 13'sd2896;
                3'b0_01:                   kc = 13'sd3784;
                3'b0_11, 3'b1_01:          kc = 13'sd1567;
                3'b1_10:                   kc = -13'sd2896;
                default:                   kc = -13'sd3784;   // 3'b1_11
            endcase
        end
    endfunction

    // Stage 2: two products. In pass 2 an input is under 2^16 in
    // magnitude (pass 1's largest is 2048 * 11143 / 512, 44 572) and the
    // constants' magnitudes sum to 11 143, so every product and every sum
    // below is under 2^29: 30 bits hold E + O and E - O.
    reg               s2_v, s2_last, s2_odd, s2_first;
    reg [2:0]         s2_vec;
    reg signed [29:0] s2_p0, s2_p1;
    reg [TAGW-1:0]    s2_tag;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            s2_v <= 1'b0;
            s2_last <= 1'b0;
            s2_odd <= 1'b0;
            s2_first <= 1'b0;
            s2_vec <= 3'd0;
            s2_p0 <= 30'sd0;
            s2_p1 <= 30'sd0;
            s2_tag <= {TAGW{1'b0}};
        end else if (adv) begin
            s2_v <= s1_v;
            s2_last <= s1_last;
            s2_odd <= s1_k[0];
            // k = 0 starts E, k = 1 starts O.
            s2_first <= ~s1_k[1];
            s2_vec <= s1_vec;
            s2_p0 <= s1_x * kc(1'b0, s1_k);
            s2_p1 <= s1_x * kc(1'b1, s1_k);
            s2_tag <= s1_tag;
        end
    end

    // Stage 3: the accumulators, and the shadow they hand over to.
    reg signed [29:0] e0, e1, o0, o1;
    reg signed [29:0] she0, she1, sho0, sho1;
    reg [2:0]         sh_vec;
    reg [TAGW-1:0]    sh_tag;

    wire signed [29:0] o0n = (s2_first ? 30'sd0 : o0) + s2_p0;
    wire signed [29:0] o1n = (s2_first ? 30'sd0 : o1) + s2_p1;
    wire handoff = adv & s2_v & s2_last;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            e0 <= 30'sd0; e1 <= 30'sd0; o0 <= 30'sd0; o1 <= 30'sd0;
            she0 <= 30'sd0; she1 <= 30'sd0; sho0 <= 30'sd0; sho1 <= 30'sd0;
            sh_vec <= 3'd0;
            sh_tag <= {TAGW{1'b0}};
        end else if (adv) begin
            if (s2_v) begin
                if (s2_odd) begin
                    o0 <= o0n;
                    o1 <= o1n;
                end else begin
                    e0 <= (s2_first ? 30'sd0 : e0) + s2_p0;
                    e1 <= (s2_first ? 30'sd0 : e1) + s2_p1;
                end
            end
            if (handoff) begin
                // k = 3 is odd: O is completed by this cycle's products.
                she0 <= e0; she1 <= e1;
                sho0 <= o0n; sho1 <= o1n;
                sh_vec <= s2_vec;
                sh_tag <= s2_tag;
            end
        end
    end

    // ------------------------------------------------------------------
    // Stage 4: four outputs, one a cycle, out[m] for m = 0..3: E[m] + O[m]
    // for m = 0, 1, and E[3-m] - O[3-m] for m = 2, 3.
    // ------------------------------------------------------------------
    reg        se_act;
    reg [1:0]  se_m;
    reg [35:0] asm_d;            // the row so far

    wire        se_j   = se_m[1] ? ~se_m[0] : se_m[0];
    wire signed [29:0] se_e = se_j ? she1 : she0;
    wire signed [29:0] se_o = se_j ? sho1 : sho0;
    wire signed [29:0] se_s = se_m[1] ? (se_e - se_o) : (se_e + se_o);
    wire [1:0]  se_pos = se_m;
    wire        se_p2  = sh_vec[2];
    // Pass 1: round to four fractional bits.
    wire signed [29:0] se_r1 = (se_s + 30'sd256) >>> 9;
    // Pass 2: round to an integer and saturate.
    wire signed [29:0] se_r2 = (se_s + 30'sd65536) >>> 17;
    wire [8:0] se_sat = (se_r2 > 30'sd255)  ? 9'd255 :
                        (se_r2 < -30'sd256) ? 9'h100 : se_r2[8:0];

    // The row is complete at m = 3.
    wire se_emit = se_act & se_p2 & (se_m == 2'd3);
    assign adv = ~(se_emit & o_valid & ~o_ready);

    reg [35:0] row_now;
    always @(*) begin
        row_now = asm_d;
        row_now[se_pos*9 +: 9] = se_sat;
    end

    always @(posedge clk) begin
        if (adv & se_act & ~se_p2) tm[{se_pos, sh_vec[1:0]}] <= se_r1[17:0];
    end

    // ------------------------------------------------------------------
    // N = 2 and N = 1, from the four registers.
    // ------------------------------------------------------------------
    wire [11:0] f00 = cb ? lo00[23:12] : lo00[11:0];
    wire [11:0] f01 = cb ? lo01[23:12] : lo01[11:0];
    wire [11:0] f10 = cb ? lo10[23:12] : lo10[11:0];
    wire [11:0] f11 = cb ? lo11[23:12] : lo11[11:0];
    wire signed [13:0] ha = $signed({{2{f00[11]}}, f00}) + $signed({{2{f01[11]}}, f01});
    wire signed [13:0] hb = $signed({{2{f00[11]}}, f00}) - $signed({{2{f01[11]}}, f01});
    wire signed [13:0] hc = $signed({{2{f10[11]}}, f10}) + $signed({{2{f11[11]}}, f11});
    wire signed [13:0] hd = $signed({{2{f10[11]}}, f10}) - $signed({{2{f11[11]}}, f11});

    // (s + 4) >>> 3, saturated to [-256, 255].
    function [8:0] r3;
        input signed [14:0] s;
        reg   signed [14:0] t;
        begin
            t = (s + 15'sd4) >>> 3;
            r3 = (t > 15'sd255) ? 9'd255 : (t < -15'sd256) ? 9'h100 : t[8:0];
        end
    endfunction

    reg        d_row;           // the next row of a 2x2 block
    wire       busy4 = rd_act | s1_v | s2_v | se_act;
    wire       dgo   = ~busy4 & full[cb] & dir_cb & (~o_valid | o_ready);
    wire       d_end = ~sc_cb[0] ? d_row : 1'b1;     // 2x2: after row 1; 1x1: at once
    // Row 0 is (a + c, b + d), row 1 (a - c, b - d).
    wire signed [14:0] h_x0 = d_row ? ({ha[13], ha} - {hc[13], hc}) : ({ha[13], ha} + {hc[13], hc});
    wire signed [14:0] h_x1 = d_row ? ({hb[13], hb} - {hd[13], hd}) : ({hb[13], hb} + {hd[13], hd});
    wire [35:0] d_data = sc_cb[0] ? {27'd0, r3({{3{f00[11]}}, f00})} :
                                    {18'd0, r3(h_x1), r3(h_x0)};
    wire       dfree = dgo & d_end;

    // ------------------------------------------------------------------
    // The banks' bookkeeping and the output.
    // ------------------------------------------------------------------
    wire bank_free = bank_done | dfree;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            full <= 2'b00;
            nz0 <= 16'd0;
            nz1 <= 16'd0;
            fb <= 1'b0;
            cb <= 1'b0;
            sc0 <= 2'd1;
            sc1 <= 2'd1;
            tag0 <= {TAGW{1'b0}};
            tag1 <= {TAGW{1'b0}};
            lo00 <= 24'd0; lo01 <= 24'd0; lo10 <= 24'd0; lo11 <= 24'd0;
            d_row <= 1'b0;
        end else begin
            // A freed bank is never the one being written: it was full.
            if (bank_free) begin
                if (cb) nz1 <= 16'd0;
                else nz0 <= 16'd0;
                lo00[12 * cb +: 12] <= 12'd0;
                lo01[12 * cb +: 12] <= 12'd0;
                lo10[12 * cb +: 12] <= 12'd0;
                lo11[12 * cb +: 12] <= 12'd0;
            end
            if (c_keep) begin
                if (fb) nz1[c_wa] <= 1'b1;
                else nz0[c_wa] <= 1'b1;
                if (c_wa == 4'b00_00) lo00[12 * fb +: 12] <= c_data;
                if (c_wa == 4'b00_01) lo01[12 * fb +: 12] <= c_data;
                if (c_wa == 4'b01_00) lo10[12 * fb +: 12] <= c_data;
                if (c_wa == 4'b01_01) lo11[12 * fb +: 12] <= c_data;
            end
            if (c_done & c_ready) begin
                if (fb) begin
                    sc1 <= (c_sc == 2'd0) ? 2'd1 : c_sc;
                    tag1 <= c_tag;
                end else begin
                    sc0 <= (c_sc == 2'd0) ? 2'd1 : c_sc;
                    tag0 <= c_tag;
                end
                fb <= ~fb;
                full[fb] <= 1'b1;
            end
            // Never both on one bank in one cycle: c_done needs c_ready.
            if (bank_free) begin
                full[cb] <= 1'b0;
                cb <= ~cb;
            end
            if (dgo) d_row <= ~d_end;
        end
    end

    always @(posedge clk) begin
        if (c_keep) cm[{fb, c_wa}] <= c_data;
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            se_act <= 1'b0;
            se_m <= 2'd0;
            asm_d <= 36'd0;
            o_valid <= 1'b0;
            o_row <= 2'd0;
            o_last <= 1'b0;
            o_data <= 36'd0;
            o_tag <= {TAGW{1'b0}};
        end else begin
            if (o_valid & o_ready) o_valid <= 1'b0;
            if (adv) begin
                if (se_act) begin
                    if (se_p2) asm_d <= row_now;
                    se_m <= se_m + 2'd1;
                    if (se_m == 2'd3) se_act <= 1'b0;
                end
                if (se_emit) begin
                    o_valid <= 1'b1;
                    o_row <= sh_vec[1:0];
                    o_last <= (sh_vec[1:0] == 2'd3);
                    o_data <= row_now;
                    o_tag <= sh_tag;
                end
                // A handoff restarts the outputs; it comes at the earliest
                // in the cycle that finishes the vector before.
                if (handoff) begin
                    se_act <= 1'b1;
                    se_m <= 2'd0;
                end
            end
            if (dgo) begin
                o_valid <= 1'b1;
                o_row <= {1'b0, d_row};
                o_last <= d_end;
                o_data <= d_data;
                o_tag <= cb ? tag1 : tag0;
            end
        end
    end
endmodule
