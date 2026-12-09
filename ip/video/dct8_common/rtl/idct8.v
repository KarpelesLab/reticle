// idct8 — the 8x8 inverse DCT both decoders of this library share:
// twelve-bit coefficients in, by address, and rows of eight nine-bit
// samples out.
//
// What it does
//   Computes f[y][x] from F[v][u], the real-number IDCT of ITU-T H.262
//   Annex A (and T.81 A.3.3, the same transform), in fixed point that
//   passes the accuracy test Annex A asks for: `tests/ip_dct8_common.rs`
//   runs the random-block procedure and the Annex's four numbered
//   requirements, and the package README gives the figures.
//
//   It is separable: eight one-dimensional transforms down the columns
//   (pass 1), then eight along the rows (pass 2). Each one-dimensional
//   transform is
//
//       out[n] = sum over k of in[k] * K[n][k],
//       K[n][k] = round(8192 * C(k)/2 * cos((2n+1) k pi / 16))
//
//   with C(0) = 1/sqrt(2) and C(k) = 1 otherwise, so that the two passes
//   together carry Annex A's 2/N = 1/4. The constants are thirteen-bit
//   signed numbers (the largest is 4017). Pass 1 keeps four fractional
//   bits: its sums are rounded by adding 2^8 and shifting right by 9.
//   Pass 2's are rounded by adding 2^16 and shifting by 17, then
//   saturated to [-256, 255], Annex A's requirement 1. The two shifts
//   are arithmetic, which makes each rounding "to nearest, half up".
//   Thirteen and four were chosen by measuring the test over every
//   pair from 11 to 15 and 2 to 5: the pair below it, 13 and 3, fails
//   the overall mean square error (0.022 against 0.02).
//
//   Even and odd. K[7-n][k] = (-1)^k K[n][k] holds for the rounded
//   constants too, so each transform needs only four products per
//   input: the even inputs build E[n], the odd ones O[n], n = 0..3,
//   and out[n] = E[n] + O[n], out[7-n] = E[n] - O[n]. Four multipliers
//   take one input a cycle: eight cycles a transform, 128 a block,
//   and the block after starts as soon as the last row has been read.
//
// The pipeline
//   read (one coefficient a cycle) -> four products -> E/O accumulate ->
//   a shadow copy of E/O -> eight outputs, one a cycle. The outputs of
//   pass 1 go into a 64-word transpose memory, those of pass 2 into the
//   output row. A vector's last product reaches the accumulators in the
//   cycle the shadow takes them, so vectors follow each other with no
//   gap; and pass 2 can begin the cycle after pass 1's last read, since
//   row y reads column 7 of the transpose memory at least five cycles
//   after it was written (README, "The schedule"). The only stall is
//   the output: when a row is complete and the one before has not been
//   taken, everything but the coefficient port waits.
//
// The coefficient port
//   Two banks of 64 words. The caller writes F[v][u] at address
//   v*8 + u while `c_ready` is high, in any order, only the non-zero
//   ones, and ends the block with `c_done` (in the cycle after its last
//   write, or in the same one). A 64-bit mask per bank says which words
//   were written, so the bank needs no clearing: an unwritten word reads
//   as zero. `c_mm` with `c_done` toggles the least significant bit of
//   F[7][7], which is the whole of H.262's mismatch control (7.4.4,
//   NOTE 1) once the caller has the parity of the sum. `c_tag` is
//   returned with each of the block's rows on `o_tag`.
//
// What it does not do
//   No saturation of the input: a coefficient is twelve bits by the
//   port's width, and saturating to [-2048, 2047] is the caller's
//   (H.262 7.4.3). No level shift: JPEG's +128 is the caller's.
module idct8 #(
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
    input  wire            c_mm,
    input  wire [TAGW-1:0] c_tag,
    // Rows: o_data[9x +: 9] is f[o_row][x], signed.
    output reg             o_valid,
    input  wire            o_ready,
    output reg  [2:0]      o_row,
    output reg  [71:0]     o_data,
    output reg  [TAGW-1:0] o_tag
);
    // ------------------------------------------------------------------
    // The two coefficient banks
    // ------------------------------------------------------------------
    reg [11:0] cm [0:127];
    reg [63:0] nz0, nz1;
    reg [1:0]  full;
    reg [1:0]  t77;
    reg        fb;          // the bank being filled
    reg        cb;          // the bank pass 1 reads next
    reg [TAGW-1:0] tag0, tag1;

    assign c_ready = ~full[fb];

    // ------------------------------------------------------------------
    // The read sequencer: vectors 0..7 are pass 1's columns, 8..15 pass
    // 2's rows; k is the input index within the vector.
    // ------------------------------------------------------------------
    reg        rd_act;
    reg [3:0]  rd_vec;
    reg [2:0]  rd_k;
    reg [TAGW-1:0] rd_tag;

    // Everything below the coefficient port advances together.
    wire adv;

    // Pass 2's input: the transpose memory, 18 bits signed.
    reg [17:0] tm [0:63];

    wire [5:0]  c_rd   = {rd_k, rd_vec[2:0]};          // column u = vec, row v = k
    wire [6:0]  c_rda  = {cb, c_rd};
    wire        c_nz   = cb ? nz1[c_rd] : nz0[c_rd];
    wire [11:0] c_raw  = c_nz ? cm[c_rda] : 12'd0;
    wire        c_tog  = (c_rd == 6'd63) && (cb ? t77[1] : t77[0]);
    wire [11:0] c_val  = {c_raw[11:1], c_raw[0] ^ c_tog};
    wire [17:0] t_val  = tm[{rd_vec[2:0], rd_k}];       // row y = vec, column u = k
    wire [17:0] rd_x   = rd_vec[3] ? t_val : {{6{c_val[11]}}, c_val};

    // A block can start when pass 1 has a full bank.
    wire start_blk = ~rd_act & full[cb];
    // Pass 1's last read of a bank frees it.
    wire bank_done = adv & rd_act & ~rd_vec[3] & (rd_vec[2:0] == 3'd7) & (rd_k == 3'd7);

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            full <= 2'b00;
            nz0 <= 64'd0;
            nz1 <= 64'd0;
            t77 <= 2'b00;
            fb <= 1'b0;
            cb <= 1'b0;
            tag0 <= {TAGW{1'b0}};
            tag1 <= {TAGW{1'b0}};
        end else begin
            if (c_we & c_ready) begin
                if (fb) nz1[c_addr] <= 1'b1;
                else nz0[c_addr] <= 1'b1;
            end
            if (bank_done) begin
                if (cb) begin
                    nz1 <= 64'd0;
                    t77[1] <= 1'b0;
                end else begin
                    nz0 <= 64'd0;
                    t77[0] <= 1'b0;
                end
            end
            if (c_done & c_ready) begin
                if (fb) begin
                    t77[1] <= c_mm;
                    tag1 <= c_tag;
                end else begin
                    t77[0] <= c_mm;
                    tag0 <= c_tag;
                end
                fb <= ~fb;
            end
            // full: set by c_done, cleared by the last read; never both
            // on one bank in one cycle, since c_done needs c_ready.
            if (c_done & c_ready) full[fb] <= 1'b1;
            if (bank_done) begin
                full[cb] <= 1'b0;
                cb <= ~cb;
            end
        end
    end

    always @(posedge clk) begin
        if (c_we & c_ready) cm[{fb, c_addr}] <= c_data;
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            rd_act <= 1'b0;
            rd_vec <= 4'd0;
            rd_k <= 3'd0;
            rd_tag <= {TAGW{1'b0}};
        end else if (adv) begin
            if (start_blk) begin
                rd_act <= 1'b1;
                rd_vec <= 4'd0;
                rd_k <= 3'd0;
                rd_tag <= cb ? tag1 : tag0;
            end else if (rd_act) begin
                rd_k <= rd_k + 3'd1;
                if (rd_k == 3'd7) begin
                    rd_vec <= rd_vec + 4'd1;
                    if (rd_vec == 4'd15) rd_act <= 1'b0;
                end
            end
        end
    end

    // ------------------------------------------------------------------
    // Stage 1: the input and its index. Stage 2: four products.
    // ------------------------------------------------------------------
    reg               s1_v, s1_last;
    reg [2:0]         s1_k;
    reg [3:0]         s1_vec;
    reg signed [17:0] s1_x;
    reg [TAGW-1:0]    s1_tag;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            s1_v <= 1'b0;
            s1_last <= 1'b0;
            s1_k <= 3'd0;
            s1_vec <= 4'd0;
            s1_x <= 18'sd0;
            s1_tag <= {TAGW{1'b0}};
        end else if (adv) begin
            s1_v <= rd_act;
            s1_last <= rd_act & (rd_k == 3'd7);
            s1_k <= rd_k;
            s1_vec <= rd_vec;
            s1_x <= rd_x;
            s1_tag <= rd_tag;
        end
    end

    // K[n][k] for n = 0..3.
    function signed [12:0] kc;
        input [1:0] n;
        input [2:0] k;
        begin
            case ({n, k})
                5'b00_000, 5'b01_000, 5'b10_000, 5'b11_000: kc = 13'sd2896;
                5'b00_001: kc = 13'sd4017;
                5'b00_010: kc = 13'sd3784;
                5'b00_011: kc = 13'sd3406;
                5'b00_100: kc = 13'sd2896;
                5'b00_101: kc = 13'sd2276;
                5'b00_110: kc = 13'sd1567;
                5'b00_111: kc = 13'sd799;
                5'b01_001: kc = 13'sd3406;
                5'b01_010: kc = 13'sd1567;
                5'b01_011: kc = -13'sd799;
                5'b01_100: kc = -13'sd2896;
                5'b01_101: kc = -13'sd4017;
                5'b01_110: kc = -13'sd3784;
                5'b01_111: kc = -13'sd2276;
                5'b10_001: kc = 13'sd2276;
                5'b10_010: kc = -13'sd1567;
                5'b10_011: kc = -13'sd4017;
                5'b10_100: kc = -13'sd2896;
                5'b10_101: kc = 13'sd799;
                5'b10_110: kc = 13'sd3784;
                5'b10_111: kc = 13'sd3406;
                5'b11_001: kc = 13'sd799;
                5'b11_010: kc = -13'sd3784;
                5'b11_011: kc = -13'sd2276;
                5'b11_100: kc = 13'sd2896;
                5'b11_101: kc = 13'sd3406;
                5'b11_110: kc = -13'sd1567;
                default:   kc = -13'sd4017;   // 5'b11_111
            endcase
        end
    endfunction

    reg               s2_v, s2_last, s2_odd, s2_first;
    reg [3:0]         s2_vec;
    reg signed [30:0] s2_p0, s2_p1, s2_p2, s2_p3;
    reg [TAGW-1:0]    s2_tag;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            s2_v <= 1'b0;
            s2_last <= 1'b0;
            s2_odd <= 1'b0;
            s2_first <= 1'b0;
            s2_vec <= 4'd0;
            s2_p0 <= 31'sd0;
            s2_p1 <= 31'sd0;
            s2_p2 <= 31'sd0;
            s2_p3 <= 31'sd0;
            s2_tag <= {TAGW{1'b0}};
        end else if (adv) begin
            s2_v <= s1_v;
            s2_last <= s1_last;
            s2_odd <= s1_k[0];
            // k = 0 starts E, k = 1 starts O.
            s2_first <= (s1_k[2:1] == 2'd0);
            s2_vec <= s1_vec;
            s2_p0 <= s1_x * kc(2'd0, s1_k);
            s2_p1 <= s1_x * kc(2'd1, s1_k);
            s2_p2 <= s1_x * kc(2'd2, s1_k);
            s2_p3 <= s1_x * kc(2'd3, s1_k);
            s2_tag <= s1_tag;
        end
    end

    // ------------------------------------------------------------------
    // Stage 3: the accumulators, and the shadow they hand over to.
    // |E|, |O| < 2^30 in pass 2 (|pass-1 output| < 2^17 times four
    // constants whose magnitudes sum to under 2^14), so 32 bits hold
    // E + O and E - O.
    // ------------------------------------------------------------------
    reg signed [31:0] e0, e1, e2, e3, o0, o1, o2, o3;
    reg signed [31:0] she0, she1, she2, she3, sho0, sho1, sho2, sho3;
    reg [3:0]         sh_vec;
    reg [TAGW-1:0]    sh_tag;

    wire signed [31:0] p0x = {s2_p0[30], s2_p0};
    wire signed [31:0] p1x = {s2_p1[30], s2_p1};
    wire signed [31:0] p2x = {s2_p2[30], s2_p2};
    wire signed [31:0] p3x = {s2_p3[30], s2_p3};
    wire signed [31:0] o0n = (s2_first ? 32'sd0 : o0) + p0x;
    wire signed [31:0] o1n = (s2_first ? 32'sd0 : o1) + p1x;
    wire signed [31:0] o2n = (s2_first ? 32'sd0 : o2) + p2x;
    wire signed [31:0] o3n = (s2_first ? 32'sd0 : o3) + p3x;
    wire handoff = adv & s2_v & s2_last;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            e0 <= 32'sd0; e1 <= 32'sd0; e2 <= 32'sd0; e3 <= 32'sd0;
            o0 <= 32'sd0; o1 <= 32'sd0; o2 <= 32'sd0; o3 <= 32'sd0;
            she0 <= 32'sd0; she1 <= 32'sd0; she2 <= 32'sd0; she3 <= 32'sd0;
            sho0 <= 32'sd0; sho1 <= 32'sd0; sho2 <= 32'sd0; sho3 <= 32'sd0;
            sh_vec <= 4'd0;
            sh_tag <= {TAGW{1'b0}};
        end else if (adv) begin
            if (s2_v) begin
                if (s2_odd) begin
                    o0 <= o0n; o1 <= o1n; o2 <= o2n; o3 <= o3n;
                end else begin
                    e0 <= (s2_first ? 32'sd0 : e0) + p0x;
                    e1 <= (s2_first ? 32'sd0 : e1) + p1x;
                    e2 <= (s2_first ? 32'sd0 : e2) + p2x;
                    e3 <= (s2_first ? 32'sd0 : e3) + p3x;
                end
            end
            if (handoff) begin
                // k = 7 is odd: O is completed by this cycle's products.
                she0 <= e0; she1 <= e1; she2 <= e2; she3 <= e3;
                sho0 <= o0n; sho1 <= o1n; sho2 <= o2n; sho3 <= o3n;
                sh_vec <= s2_vec;
                sh_tag <= s2_tag;
            end
        end
    end

    // ------------------------------------------------------------------
    // Stage 4: eight outputs, one a cycle. m = 0..3 is out[m] = E + O,
    // m = 4..7 is out[7 - (m-4)] = E - O.
    // ------------------------------------------------------------------
    reg        se_act;
    reg [2:0]  se_m;
    reg [71:0] asm_d;          // the row so far

    wire [1:0]  se_j  = se_m[1:0];
    wire signed [31:0] se_e = (se_j == 2'd0) ? she0 : (se_j == 2'd1) ? she1 :
                              (se_j == 2'd2) ? she2 : she3;
    wire signed [31:0] se_o = (se_j == 2'd0) ? sho0 : (se_j == 2'd1) ? sho1 :
                              (se_j == 2'd2) ? sho2 : sho3;
    wire signed [31:0] se_s = se_m[2] ? (se_e - se_o) : (se_e + se_o);
    wire [2:0]  se_pos = se_m[2] ? (3'd7 - {1'b0, se_j}) : {1'b0, se_j};
    wire        se_p2  = sh_vec[3];
    // Pass 1: round to four fractional bits.
    wire signed [31:0] se_r1 = (se_s + 32'sd256) >>> 9;
    // Pass 2: round to an integer and saturate.
    wire signed [31:0] se_r2 = (se_s + 32'sd65536) >>> 17;
    wire [8:0] se_sat = (se_r2 > 32'sd255)  ? 9'd255 :
                        (se_r2 < -32'sd256) ? 9'h100 : se_r2[8:0];

    // The row is complete at m = 7 (position 4); it needs the output.
    wire se_emit = se_act & se_p2 & (se_m == 3'd7);
    assign adv = ~(se_emit & o_valid & ~o_ready);

    // The row with this cycle's sample in place.
    reg [71:0] row_now;
    always @(*) begin
        row_now = asm_d;
        row_now[se_pos*9 +: 9] = se_sat;
    end

    always @(posedge clk) begin
        if (adv & se_act & ~se_p2) tm[{se_pos, sh_vec[2:0]}] <= se_r1[17:0];
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            se_act <= 1'b0;
            se_m <= 3'd0;
            asm_d <= 72'd0;
            o_valid <= 1'b0;
            o_row <= 3'd0;
            o_data <= 72'd0;
            o_tag <= {TAGW{1'b0}};
        end else begin
            if (o_valid & o_ready) o_valid <= 1'b0;
            if (adv) begin
                if (se_act) begin
                    if (se_p2) asm_d <= row_now;
                    se_m <= se_m + 3'd1;
                    if (se_m == 3'd7) se_act <= 1'b0;
                end
                if (se_emit) begin
                    o_valid <= 1'b1;
                    o_row <= sh_vec[2:0];
                    o_data <= row_now;
                    o_tag <= sh_tag;
                end
                // A handoff restarts the outputs; it comes at the earliest
                // in the cycle that finishes the vector before.
                if (handoff) begin
                    se_act <= 1'b1;
                    se_m <= 3'd0;
                end
            end
        end
    end
endmodule
