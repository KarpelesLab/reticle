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
//   to O[0..1], out[n] = E[n] + O[n] and out[3-n] = E[n] - O[n] formed
//   in the cycle after a shadow takes them; pass 1's outputs go into a
//   sixteen-word transpose register, pass 2's are the row. 32 reads a
//   block and one cycle to start the next: 33 cycles a block. Row y of
//   pass 2 reads column 3 of the transpose register in the cycle after
//   it is written (counted in the README).
//   N = 2 and N = 1 need no multiplier: a row a cycle straight from the
//   bank, once nothing of an N = 4 block is still in the pipeline (so
//   rows stay in order when blocks of different sizes follow each
//   other), 2 and 1 cycles a block.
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
    // The two banks: sixteen twelve-bit words each, at {bank, v, u}.
    // ------------------------------------------------------------------
    reg [383:0] cf;
    reg [15:0]  nz0, nz1;
    reg [1:0]   full;
    reg         fb;          // the bank being filled
    reg         cb;          // the bank read next
    reg [1:0]   sc0, sc1;
    reg [TAGW-1:0] tag0, tag1;

    assign c_ready = ~full[fb];

    wire        c_keep = c_we & c_ready & ~c_addr[5] & ~c_addr[2];
    wire [3:0]  c_wa   = {c_addr[4:3], c_addr[1:0]};

    // A coefficient of bank cb, zero where nothing was written.
    function [11:0] coef;
        input [383:0] mem;
        input [15:0]  nzm;
        input         bank;
        input [3:0]   a;
        begin
            coef = nzm[a] ? mem[12 * {bank, a} +: 12] : 12'd0;
        end
    endfunction

    wire [15:0] nz_cb  = cb ? nz1 : nz0;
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

    // Pass 2's input: mid[y][u] at {y, u}, 18 bits signed each.
    reg [287:0] tm;

    wire [11:0] c_val = coef(cf, nz_cb, cb, {rd_k, rd_vec[1:0]});   // v = k, u = vec
    wire [17:0] t_val = tm[18 * {rd_vec[1:0], rd_k} +: 18];         // y = vec, u = k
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

    // Stage 2: two products.
    reg               s2_v, s2_last, s2_odd, s2_first;
    reg [2:0]         s2_vec;
    reg signed [30:0] s2_p0, s2_p1;
    reg [TAGW-1:0]    s2_tag;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            s2_v <= 1'b0;
            s2_last <= 1'b0;
            s2_odd <= 1'b0;
            s2_first <= 1'b0;
            s2_vec <= 3'd0;
            s2_p0 <= 31'sd0;
            s2_p1 <= 31'sd0;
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

    // Stage 3: the accumulators and their shadow. In pass 2 an input is
    // under 2^16 in magnitude (pass 1's largest is 2048 * 11143 / 512,
    // 44 572) and the constants' magnitudes sum to 11 143, so every sum
    // is under 2^29 and 31 bits hold E + O and E - O.
    reg signed [30:0] e0, e1, o0, o1;
    reg signed [30:0] she0, she1, sho0, sho1;
    reg [2:0]         sh_vec;
    reg [TAGW-1:0]    sh_tag;
    reg               se_act;

    wire signed [30:0] o0n = (s2_first ? 31'sd0 : o0) + s2_p0;
    wire signed [30:0] o1n = (s2_first ? 31'sd0 : o1) + s2_p1;
    wire handoff = adv & s2_v & s2_last;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            e0 <= 31'sd0; e1 <= 31'sd0; o0 <= 31'sd0; o1 <= 31'sd0;
            she0 <= 31'sd0; she1 <= 31'sd0; sho0 <= 31'sd0; sho1 <= 31'sd0;
            sh_vec <= 3'd0;
            sh_tag <= {TAGW{1'b0}};
            se_act <= 1'b0;
        end else if (adv) begin
            if (s2_v) begin
                if (s2_odd) begin
                    o0 <= o0n;
                    o1 <= o1n;
                end else begin
                    e0 <= (s2_first ? 31'sd0 : e0) + s2_p0;
                    e1 <= (s2_first ? 31'sd0 : e1) + s2_p1;
                end
            end
            se_act <= handoff;
            if (handoff) begin
                // k = 3 is odd: O is completed by this cycle's products.
                she0 <= e0; she1 <= e1;
                sho0 <= o0n; sho1 <= o1n;
                sh_vec <= s2_vec;
                sh_tag <= s2_tag;
            end
        end
    end

    // Stage 4: the vector's four outputs at once.
    wire signed [30:0] q0 = she0 + sho0;
    wire signed [30:0] q1 = she1 + sho1;
    wire signed [30:0] q2 = she1 - sho1;
    wire signed [30:0] q3 = she0 - sho0;

    // Pass 1: round to four fractional bits.
    function [17:0] r1;
        input signed [30:0] s;
        reg   signed [30:0] t;
        begin
            t = (s + 31'sd256) >>> 9;
            r1 = t[17:0];
        end
    endfunction

    // Pass 2: round to an integer and saturate.
    function [8:0] r2;
        input signed [30:0] s;
        reg   signed [30:0] t;
        begin
            t = (s + 31'sd65536) >>> 17;
            r2 = (t > 31'sd255) ? 9'd255 : (t < -31'sd256) ? 9'h100 : t[8:0];
        end
    endfunction

    wire emit4 = se_act & sh_vec[2];
    assign adv = ~(emit4 & o_valid & ~o_ready);

    always @(posedge clk) begin
        if (adv & se_act & ~sh_vec[2]) begin
            tm[18 * {2'd0, sh_vec[1:0]} +: 18] <= r1(q0);
            tm[18 * {2'd1, sh_vec[1:0]} +: 18] <= r1(q1);
            tm[18 * {2'd2, sh_vec[1:0]} +: 18] <= r1(q2);
            tm[18 * {2'd3, sh_vec[1:0]} +: 18] <= r1(q3);
        end
    end

    // ------------------------------------------------------------------
    // N = 2 and N = 1, straight from the bank.
    // ------------------------------------------------------------------
    wire [11:0] f00 = coef(cf, nz_cb, cb, 4'b00_00);
    wire [11:0] f01 = coef(cf, nz_cb, cb, 4'b00_01);
    wire [11:0] f10 = coef(cf, nz_cb, cb, 4'b01_00);
    wire [11:0] f11 = coef(cf, nz_cb, cb, 4'b01_01);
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
    wire signed [14:0] h_y0x0 = {ha[13], ha} + {hc[13], hc};
    wire signed [14:0] h_y0x1 = {hb[13], hb} + {hd[13], hd};
    wire signed [14:0] h_y1x0 = {ha[13], ha} - {hc[13], hc};
    wire signed [14:0] h_y1x1 = {hb[13], hb} - {hd[13], hd};
    wire [35:0] d_data = sc_cb[0] ? {27'd0, r3({{3{f00[11]}}, f00})} :
                         d_row    ? {18'd0, r3(h_y1x1), r3(h_y1x0)} :
                                    {18'd0, r3(h_y0x1), r3(h_y0x0)};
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
            d_row <= 1'b0;
        end else begin
            if (c_keep) begin
                if (fb) nz1[c_wa] <= 1'b1;
                else nz0[c_wa] <= 1'b1;
            end
            if (bank_free) begin
                if (cb) nz1 <= 16'd0;
                else nz0 <= 16'd0;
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
        if (c_keep) cf[12 * {fb, c_wa} +: 12] <= c_data;
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            o_valid <= 1'b0;
            o_row <= 2'd0;
            o_last <= 1'b0;
            o_data <= 36'd0;
            o_tag <= {TAGW{1'b0}};
        end else begin
            if (o_valid & o_ready) o_valid <= 1'b0;
            if (adv & emit4) begin
                o_valid <= 1'b1;
                o_row <= sh_vec[1:0];
                o_last <= (sh_vec[1:0] == 2'd3);
                o_data <= {r2(q3), r2(q2), r2(q1), r2(q0)};
                o_tag <= sh_tag;
            end else if (dgo) begin
                o_valid <= 1'b1;
                o_row <= {1'b0, d_row};
                o_last <= d_end;
                o_data <= d_data;
                o_tag <= cb ? tag1 : tag0;
            end
        end
    end
endmodule
