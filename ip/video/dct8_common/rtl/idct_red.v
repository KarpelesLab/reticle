// idct_red — the reduced inverse DCTs: an 8x8 block's twelve-bit
// coefficients in, by address, and N x N nine-bit samples out, N = 4, 2
// or 1, which is the block decoded to a half, a quarter or an eighth of
// its size. `jpeg_dec` decodes to a fraction of a picture's size with it.
//
// What it does
//   T.81 defines no reduced decode, so the arithmetic is this design's
//   choice (the package README, "The reduced transforms"). Each output
//   sample is the **average of T.81 A.3.3's inverse DCT over the s x s
//   samples it stands for** (s = 8 / N): a box filter of the whole-size
//   block, computed straight from the coefficients. The transform is
//   separable and so is the average, so each dimension is
//
//       out[n] = sum over k = 0..7 of F[k] M[n][k],
//       M[n][k] = 1/s sum over x = sn .. sn+s-1 of C(k)/2 cos((2x+1) k pi / 16)
//
//   with C(0) = 1/sqrt(2), C(k) = 1 otherwise. Summing the cosines in
//   closed form: at N = 4, M[n][k] = C(k)/2 cos(k pi/16) cos((2n+1) k pi/8);
//   at N = 2, M[n][k] = C(k)/2 cos(k pi/16) cos(k pi/8) cos((2n+1) k pi/4);
//   at N = 1, M[0][k] is C(0)/2 for k = 0 and 0 otherwise. All eight
//   coefficients count: the higher ones fold onto the lower outputs, and
//   leaving them out (a 4-point IDCT of the lowest 4x4) is a sharp
//   low-pass that rings, which is what this module first computed.
//
//   In fixed point, as `idct8`: the constants are round(8192 M[n][k]),
//   thirteen-bit signed, and M[N-1-n][k] = (-1)^k M[n][k] holds after
//   rounding, so only n < N/2 is held. Pass 1 (down the eight columns,
//   N outputs each) rounds to four fractional bits, (s + 2^8) >>> 9;
//   pass 2 (along the N rows, eight inputs each) to an integer,
//   (s + 2^16) >>> 17, then saturates to [-256, 255]. At N = 1 the
//   average is F[0][0] / 8 exactly, and that is what is computed,
//   (F[0][0] + 4) >>> 3, not the two passes (2896^2 / 2^26 is not quite
//   1/8). The +128 is the caller's.
//
//     N = 4, n = 0:  2896  3711  2676  1303  0  -871 -1108 -738
//     N = 4, n = 1:  2896  1537 -2676 -3146  0  2102  1108 -306
//     N = 2, n = 0:  2896  2624     0  -922  0   616     0 -522
//
//   The coefficient port is `idct8`'s: two banks of 64 words, the caller
//   writes F[v][u] at v*8 + u while `c_ready` is high, in any order,
//   only the non-zero ones, and ends the block with `c_done` (with or
//   after its last write), giving the block's `c_sc` and `c_tag` then. A
//   64-bit mask per bank makes an unwritten word read as zero.
//
//   Rows come out in order, block after block: `o_data[9x +: 9]` is
//   f_N[o_row][x] for x < N, signed, the lanes above N zero; `o_last`
//   marks a block's row N - 1.
//
// Timing
//   Four multipliers take two inputs a cycle, F[2j] and F[2j+1] of a
//   vector: the even one builds E[0..1], the odd one O[0..1], and
//   out[n] = E[n] + O[n], out[N-1-n] = E[n] - O[n]. So a vector of eight
//   is four cycles. A shadow takes the four sums when a vector's last
//   products arrive, and the outputs are formed one a cycle from it
//   (four cycles; at N = 2 each of the two twice) while the next vector
//   accumulates. Pass 1's outputs go into a 32-word transpose memory,
//   pass 2's into the row. N = 4: eight vectors and four, 48 reads, and
//   one cycle to start the next block: 49 cycles a block; N = 2: 41.
//   Pass 2 starts the cycle after pass 1's last read, at cycle c; row y
//   reads mid[y][7] at cycle c + 4 + 4y, written at the end of cycle
//   c + 3 + y (N = 4; at N = 2, c + 3 + 2y): in time.
//   N = 1 needs no multiplier: F[0][0] is caught in a register as it is
//   written and the sample comes a cycle after, once nothing of a larger
//   block is still in the pipeline, so rows stay in order: 1 cycle a
//   block.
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
    // The two banks: 64 twelve-bit words each, at {bank, v, u}, and a
    // mask that makes an unwritten word zero; F[0][0] also in a register
    // of its own, which is all N = 1 reads.
    // ------------------------------------------------------------------
    reg [11:0]  cm [0:127];
    reg [63:0]  nz0, nz1;
    reg [1:0]   full;
    reg         fb;          // the bank being filled
    reg         cb;          // the bank read next
    reg [1:0]   sc0, sc1;
    reg [TAGW-1:0] tag0, tag1;
    reg [23:0]  dc;          // bank b's F[0][0] in bits [12b +: 12]

    assign c_ready = ~full[fb];

    wire        c_keep = c_we & c_ready;
    wire [1:0]  sc_cb  = cb ? sc1 : sc0;
    wire        one_cb = (sc_cb == 2'd3);       // 1x1: no multiplier
    wire        two_cb = (sc_cb == 2'd2);       // 2x2

    // ------------------------------------------------------------------
    // The read sequencer: vectors 0..7 are pass 1's columns, 8.. pass 2's
    // rows; j is the pair of inputs, k = 2j and 2j + 1.
    // ------------------------------------------------------------------
    reg        rd_act;
    reg [3:0]  rd_vec;
    reg [1:0]  rd_j;
    reg        rd_two;
    reg [TAGW-1:0] rd_tag;

    wire adv;                   // everything but the port advances together

    // Pass 2's input: mid[n][u] at {n, u}, 18 bits signed.
    reg [17:0] tm [0:31];

    wire [5:0]  c_ae  = {rd_j, 1'b0, rd_vec[2:0]};           // v = 2j,     u = vec
    wire [5:0]  c_ao  = {rd_j, 1'b1, rd_vec[2:0]};           // v = 2j + 1
    wire        nz_e  = cb ? nz1[c_ae] : nz0[c_ae];
    wire        nz_o  = cb ? nz1[c_ao] : nz0[c_ao];
    wire [11:0] c_ve  = nz_e ? cm[{cb, c_ae}] : 12'd0;
    wire [11:0] c_vo  = nz_o ? cm[{cb, c_ao}] : 12'd0;
    wire [17:0] t_ve  = tm[{rd_vec[1:0], rd_j, 1'b0}];       // y = vec, u = 2j
    wire [17:0] t_vo  = tm[{rd_vec[1:0], rd_j, 1'b1}];
    wire [17:0] rd_xe = rd_vec[3] ? t_ve : {{6{c_ve[11]}}, c_ve};
    wire [17:0] rd_xo = rd_vec[3] ? t_vo : {{6{c_vo[11]}}, c_vo};

    wire start     = ~rd_act & full[cb] & ~one_cb;
    wire last_vec  = rd_vec == (rd_two ? 4'd9 : 4'd11);
    wire bank_done = adv & rd_act & (rd_vec == 4'd7) & (rd_j == 2'd3);

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            rd_act <= 1'b0;
            rd_vec <= 4'd0;
            rd_j <= 2'd0;
            rd_two <= 1'b0;
            rd_tag <= {TAGW{1'b0}};
        end else if (adv) begin
            if (start) begin
                rd_act <= 1'b1;
                rd_vec <= 4'd0;
                rd_j <= 2'd0;
                rd_two <= two_cb;
                rd_tag <= cb ? tag1 : tag0;
            end else if (rd_act) begin
                rd_j <= rd_j + 2'd1;
                if (rd_j == 2'd3) begin
                    rd_vec <= rd_vec + 4'd1;
                    if (last_vec) rd_act <= 1'b0;
                end
            end
        end
    end

    // Stage 1: the two inputs and their index.
    reg               s1_v, s1_last, s1_two;
    reg [1:0]         s1_j;
    reg [3:0]         s1_vec;
    reg signed [17:0] s1_xe, s1_xo;
    reg [TAGW-1:0]    s1_tag;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            s1_v <= 1'b0;
            s1_last <= 1'b0;
            s1_two <= 1'b0;
            s1_j <= 2'd0;
            s1_vec <= 4'd0;
            s1_xe <= 18'sd0;
            s1_xo <= 18'sd0;
            s1_tag <= {TAGW{1'b0}};
        end else if (adv) begin
            s1_v <= rd_act;
            s1_last <= rd_act & (rd_j == 2'd3);
            s1_two <= rd_two;
            s1_j <= rd_j;
            s1_vec <= rd_vec;
            s1_xe <= rd_xe;
            s1_xo <= rd_xo;
            s1_tag <= rd_tag;
        end
    end

    // M[n][k] for n = 0, 1 (N = 4), or n = 0 given for both (N = 2, whose
    // n = 1 is then E - O).
    function signed [12:0] kc;
        input       two;
        input       n;
        input [2:0] k;
        begin
            if (two) begin
                case (k)
                    3'd0:    kc = 13'sd2896;
                    3'd1:    kc = 13'sd2624;
                    3'd3:    kc = -13'sd922;
                    3'd5:    kc = 13'sd616;
                    3'd7:    kc = -13'sd522;
                    default: kc = 13'sd0;
                endcase
            end else begin
                case ({n, k})
                    4'b0_000, 4'b1_000: kc = 13'sd2896;
                    4'b0_001: kc = 13'sd3711;
                    4'b0_010: kc = 13'sd2676;
                    4'b0_011: kc = 13'sd1303;
                    4'b0_101: kc = -13'sd871;
                    4'b0_110: kc = -13'sd1108;
                    4'b0_111: kc = -13'sd738;
                    4'b1_001: kc = 13'sd1537;
                    4'b1_010: kc = -13'sd2676;
                    4'b1_011: kc = -13'sd3146;
                    4'b1_101: kc = 13'sd2102;
                    4'b1_110: kc = 13'sd1108;
                    4'b1_111: kc = -13'sd306;
                    default:  kc = 13'sd0;    // k = 4
                endcase
            end
        end
    endfunction

    // Stage 2: four products. Each row of constants sums to at most
    // 13 771 in magnitude, so pass 1's outputs are under 2^16 (2048 *
    // 13771 / 512 = 55 083) and pass 2's sums under 2^30: 31 bits hold
    // every product, E, O, E + O and E - O.
    reg               s2_v, s2_last, s2_first, s2_two;
    reg [3:0]         s2_vec;
    reg signed [30:0] s2_pe0, s2_pe1, s2_po0, s2_po1;
    reg [TAGW-1:0]    s2_tag;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            s2_v <= 1'b0;
            s2_last <= 1'b0;
            s2_first <= 1'b0;
            s2_two <= 1'b0;
            s2_vec <= 4'd0;
            s2_pe0 <= 31'sd0;
            s2_pe1 <= 31'sd0;
            s2_po0 <= 31'sd0;
            s2_po1 <= 31'sd0;
            s2_tag <= {TAGW{1'b0}};
        end else if (adv) begin
            s2_v <= s1_v;
            s2_last <= s1_last;
            s2_first <= (s1_j == 2'd0);
            s2_two <= s1_two;
            s2_vec <= s1_vec;
            s2_pe0 <= s1_xe * kc(s1_two, 1'b0, {s1_j, 1'b0});
            s2_pe1 <= s1_xe * kc(s1_two, 1'b1, {s1_j, 1'b0});
            s2_po0 <= s1_xo * kc(s1_two, 1'b0, {s1_j, 1'b1});
            s2_po1 <= s1_xo * kc(s1_two, 1'b1, {s1_j, 1'b1});
            s2_tag <= s1_tag;
        end
    end

    // Stage 3: the accumulators, and the shadow they hand over to.
    reg signed [30:0] e0, e1, o0, o1;
    reg signed [30:0] she0, she1, sho0, sho1;
    reg [3:0]         sh_vec;
    reg               sh_two;
    reg [TAGW-1:0]    sh_tag;

    wire signed [30:0] e0n = (s2_first ? 31'sd0 : e0) + s2_pe0;
    wire signed [30:0] e1n = (s2_first ? 31'sd0 : e1) + s2_pe1;
    wire signed [30:0] o0n = (s2_first ? 31'sd0 : o0) + s2_po0;
    wire signed [30:0] o1n = (s2_first ? 31'sd0 : o1) + s2_po1;
    wire handoff = adv & s2_v & s2_last;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            e0 <= 31'sd0; e1 <= 31'sd0; o0 <= 31'sd0; o1 <= 31'sd0;
            she0 <= 31'sd0; she1 <= 31'sd0; sho0 <= 31'sd0; sho1 <= 31'sd0;
            sh_vec <= 4'd0;
            sh_two <= 1'b0;
            sh_tag <= {TAGW{1'b0}};
        end else if (adv) begin
            if (s2_v) begin
                e0 <= e0n; e1 <= e1n; o0 <= o0n; o1 <= o1n;
            end
            if (handoff) begin
                // j = 3: this cycle's products complete both E and O.
                she0 <= e0n; she1 <= e1n;
                sho0 <= o0n; sho1 <= o1n;
                sh_vec <= s2_vec;
                sh_two <= s2_two;
                sh_tag <= s2_tag;
            end
        end
    end

    // ------------------------------------------------------------------
    // Stage 4: four outputs, one a cycle, m = 0..3: E[0] + O[0],
    // E[1] + O[1], E[1] - O[1], E[0] - O[0] — out[m] at N = 4; at N = 2,
    // where E[1] = E[0] and O[1] = O[0], out[0] twice and out[1] twice.
    // ------------------------------------------------------------------
    reg        se_act;
    reg [1:0]  se_m;
    reg [35:0] asm_d;            // the row so far

    wire        se_j   = se_m[1] ^ se_m[0];
    wire signed [30:0] se_e = se_j ? she1 : she0;
    wire signed [30:0] se_o = se_j ? sho1 : sho0;
    wire signed [30:0] se_s = se_m[1] ? (se_e - se_o) : (se_e + se_o);
    wire [1:0]  se_pos = sh_two ? {1'b0, se_m[1]} : se_m;
    wire        se_p2  = sh_vec[3];
    // Pass 1: round to four fractional bits.
    wire signed [30:0] se_r1 = (se_s + 31'sd256) >>> 9;
    // Pass 2: round to an integer and saturate.
    wire signed [30:0] se_r2 = (se_s + 31'sd65536) >>> 17;
    wire [8:0] se_sat = (se_r2 > 31'sd255)  ? 9'd255 :
                        (se_r2 < -31'sd256) ? 9'h100 : se_r2[8:0];

    // The row is complete at m = 3.
    wire se_emit = se_act & se_p2 & (se_m == 2'd3);
    assign adv = ~(se_emit & o_valid & ~o_ready);

    reg [35:0] row_now;
    always @(*) begin
        row_now = asm_d;
        row_now[se_pos*9 +: 9] = se_sat;
        if (sh_two) row_now[35:18] = 18'd0;
    end

    always @(posedge clk) begin
        if (adv & se_act & ~se_p2) tm[{se_pos, sh_vec[2:0]}] <= se_r1[17:0];
    end

    // ------------------------------------------------------------------
    // N = 1, from the register.
    // ------------------------------------------------------------------
    wire [11:0] f00   = cb ? dc[23:12] : dc[11:0];
    wire [12:0] d_sum = {f00[11], f00} + 13'd4;
    wire signed [9:0] d_q = d_sum[12:3];                     // (F + 4) >>> 3
    wire [8:0]  d_sat = (d_q > 10'sd255) ? 9'd255 : d_q[8:0];
    wire        busy  = rd_act | s1_v | s2_v | se_act;
    wire        dgo   = ~busy & full[cb] & one_cb & (~o_valid | o_ready);

    // ------------------------------------------------------------------
    // The banks' bookkeeping and the output.
    // ------------------------------------------------------------------
    wire bank_free = bank_done | dgo;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            full <= 2'b00;
            nz0 <= 64'd0;
            nz1 <= 64'd0;
            fb <= 1'b0;
            cb <= 1'b0;
            sc0 <= 2'd1;
            sc1 <= 2'd1;
            tag0 <= {TAGW{1'b0}};
            tag1 <= {TAGW{1'b0}};
            dc <= 24'd0;
        end else begin
            // A freed bank is never the one being written: it was full.
            if (bank_free) begin
                if (cb) nz1 <= 64'd0;
                else nz0 <= 64'd0;
                dc[12 * cb +: 12] <= 12'd0;
            end
            if (c_keep) begin
                if (fb) nz1[c_addr] <= 1'b1;
                else nz0[c_addr] <= 1'b1;
                if (c_addr == 6'd0) dc[12 * fb +: 12] <= c_data;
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
        end
    end

    always @(posedge clk) begin
        if (c_keep) cm[{fb, c_addr}] <= c_data;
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
                    o_last <= sh_two ? sh_vec[0] : (sh_vec[1:0] == 2'd3);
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
                o_row <= 2'd0;
                o_last <= 1'b1;
                o_data <= {27'd0, d_sat};
                o_tag <= cb ? tag1 : tag0;
            end
        end
    end
endmodule
