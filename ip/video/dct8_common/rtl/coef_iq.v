// coef_iq — inverse quantisation for both decoders: a quantised level
// at a scan position in, the coefficient at its natural address out,
// ready for `idct8`'s port.
//
// What it does
//   One formula serves T.81 and H.262. H.262 7.4.2.3 reconstructs
//
//       F'' = ((2 * QF + k) * W * quantiser_scale) / 32
//
//   with k = 0 in intra blocks and Sign(QF) in non-intra ones, "/"
//   truncating toward zero (4.1). Its intra DC (7.4.1) is
//   intra_dc_mult * QF, which is the same formula with W =
//   intra_dc_mult, quantiser_scale = 16 and k = 0; and JPEG's
//   dequantisation (T.81 F.2.1.4, Figure A.6) is QF * Q, the same
//   again with W = Q. So the caller gives W either from one of four
//   matrices held here (`i_wsel`) or directly (`i_wovr`, `i_w`), a
//   scale (`i_qs`, 1 to 112) and k's switch (`i_nonintra`). The
//   result is saturated to [-2048, 2047] (H.262 7.4.3), which is the
//   twelve bits `idct8` takes and which no valid baseline JPEG
//   reaches.
//
//   The scan position becomes the natural address through `scan8`,
//   zig-zag or alternate (H.262 7.3, T.81 Figure A.6).
//
//   The matrices are held in natural order and written in the zig-zag
//   order both standards transmit them in: `m_we` writes `m_data` at
//   zig-zag position `m_k` of matrix `m_sel` (H.262 7.3.1: matrix
//   download always uses scan[0]; T.81 B.2.4.1: DQT's elements are in
//   zig-zag order). So a coefficient at scan position k with the
//   alternate scan finds its weight at its own natural address.
//
//   `o_par` is the parity of the sum of the coefficients output since
//   the last `i_first` (H.262 7.4.4, NOTE 1): sum even is `o_par` low,
//   and the caller toggles F[7][7] (`idct8`'s `c_mm`). A coefficient
//   that comes out zero adds nothing to it, so a level that is
//   dropped (never output) and one output as zero are the same.
//
// Timing
//   Three stages: the weight is looked up and W * scale formed, then
//   the product with |2 QF + k|, then the shift and the saturation.
//   One level a cycle; `o_valid` three cycles after `i_valid`. No
//   back-pressure: the caller does not offer a level `idct8` cannot
//   take, which `idct8`'s `c_ready` (held a whole block) makes easy.
module coef_iq (
    input  wire        clk,
    input  wire        rst_n,
    // Matrix writes, zig-zag order.
    input  wire        m_we,
    input  wire [1:0]  m_sel,
    input  wire [5:0]  m_k,
    input  wire [7:0]  m_data,
    // A level.
    input  wire        i_valid,
    input  wire        i_first,     // the first level of a block
    input  wire [5:0]  i_k,         // its scan position
    input  wire        i_alt,       // alternate scan
    input  wire [11:0] i_level,     // QF, signed
    input  wire [1:0]  i_wsel,
    input  wire        i_wovr,
    input  wire [7:0]  i_w,
    input  wire [6:0]  i_qs,
    input  wire        i_nonintra,
    // The coefficient.
    output reg         o_valid,
    output reg  [5:0]  o_addr,
    output reg  [11:0] o_coef,
    output reg         o_par
);
    reg [7:0] wm [0:255];

    wire [5:0] m_nat;
    scan8 u_mscan (.k(m_k), .alt(1'b0), .nat(m_nat));
    always @(posedge clk) begin
        if (m_we) wm[{m_sel, m_nat}] <= m_data;
    end

    wire [5:0] nat;
    scan8 u_scan (.k(i_k), .alt(i_alt), .nat(nat));
    wire [7:0] w = i_wovr ? i_w : wm[{i_wsel, nat}];

    // |2 QF + k|: 2|QF| + 1 for a non-intra level, 2|QF| otherwise, at
    // most 4097 (QF = -2048, non-intra).
    wire        neg  = i_level[11];
    // Unsigned, so -2048 is 2048 here.
    wire [11:0] mag  = neg ? (12'd0 - i_level) : i_level;
    wire [12:0] mag2 = {mag, 1'b0} | {12'd0, i_nonintra & (i_level != 12'd0)};

    // Stage 1.
    reg        a_v, a_neg, a_first;
    reg [5:0]  a_nat;
    reg [12:0] a_m2;
    reg [14:0] a_wq;   // W * scale, at most 255 * 112
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            a_v <= 1'b0;
            a_neg <= 1'b0;
            a_first <= 1'b0;
            a_nat <= 6'd0;
            a_m2 <= 13'd0;
            a_wq <= 15'd0;
        end else begin
            a_v <= i_valid;
            a_neg <= neg;
            a_first <= i_valid & i_first;
            a_nat <= nat;
            a_m2 <= mag2;
            a_wq <= w * i_qs;
        end
    end

    // Stage 2: the product, at most 4097 * 28560 < 2^27.
    reg        b_v, b_neg, b_first;
    reg [5:0]  b_nat;
    reg [26:0] b_p;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            b_v <= 1'b0;
            b_neg <= 1'b0;
            b_first <= 1'b0;
            b_nat <= 6'd0;
            b_p <= 27'd0;
        end else begin
            b_v <= a_v;
            b_neg <= a_neg;
            b_first <= a_first;
            b_nat <= a_nat;
            b_p <= a_m2 * a_wq;
        end
    end

    // Stage 3: / 32 toward zero is the magnitude shifted; then the sign
    // and the saturation.
    wire [21:0] q    = b_p[26:5];
    wire        big  = b_neg ? (q > 22'd2048) : (q > 22'd2047);
    wire [11:0] qm   = big ? (b_neg ? 12'h800 : 12'h7FF) : q[11:0];
    wire [11:0] coef = (b_neg & ~big) ? (12'd0 - qm) : qm;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            o_valid <= 1'b0;
            o_addr <= 6'd0;
            o_coef <= 12'd0;
            o_par <= 1'b0;
        end else begin
            o_valid <= b_v;
            o_addr <= b_nat;
            o_coef <= coef;
            if (b_v) o_par <= (b_first ? 1'b0 : o_par) ^ coef[0];
        end
    end
endmodule
