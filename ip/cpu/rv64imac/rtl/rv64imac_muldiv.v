// rv64imac_muldiv — the RV64 M extension's thirteen operations for
// `rv64imac`.
//
// What it does
//   MUL, MULH, MULHSU, MULHU, DIV, DIVU, REM and REMU on 64 bits, and
//   MULW, DIVW, DIVUW, REMW and REMUW on 32, selected by `op` (the
//   instruction's funct3) and `word` (the instruction is OP-32). The
//   execute stage raises `start` for one cycle with the operands; some
//   cycles later `done` rises with `result` and both hold until `clear`,
//   which the stage raises when the instruction leaves it or is thrown
//   away. Started as a copy of `rv32imac_muldiv` with every width doubled.
//
//   A word operation runs on 64-bit operands made from the low 32 bits
//   of each register — sign extended, or zero extended for DIVUW and
//   REMUW — and its result is the low 32 bits of the 64-bit result, sign
//   extended. For DIVW that gives the manual's answers with no special
//   case: -2^31 / -1 is +2^31 in 64 bits, whose low word is -2^31; a
//   divisor of zero gives all ones, which is -1; a remainder by zero is
//   the dividend.
//
//   Division is restoring long division on magnitudes, one quotient bit
//   a cycle: sixty-four cycles, then the sign is put back. Divide by zero
//   (quotient all ones, remainder the dividend) and overflow (-2^63 / -1
//   is -2^63 remainder 0) come out of the datapath as they do in
//   `rv32imac_muldiv`, for the same reasons.
//
//   With MUL_FAST the multiply is a signed 65 x 65 product in three
//   clocks: sixteen 18 x 18 partial products, one DSP48E1 each, between
//   two registers, then each row's sum into a third and the rows' sum
//   into a fourth: `done` four clocks after `start`. One product in one
//   clock was the core's longest path once the data TLB was registered
//   (15.93 ns by the routed estimate); four 33 x 33 products in one clock
//   and their sum in the next was one of them again once the pipeline
//   was shortened (2026-12-10). Without MUL_FAST the
//   multiply shares the divider's registers: shift and add on
//   magnitudes, a bit a clock, and a 128-bit negation at the end. With
//   DIVIDER = 0 the divisions are not built (the core then reports them
//   as illegal instructions).
//
// What it does not do
//   No early termination: a division, and a multiplication without
//   MUL_FAST, always takes sixty-five clocks — word operations too.
module rv64imac_muldiv #(
    // 1 builds the divisions.
    parameter DIVIDER  = 1,
    // 1 multiplies with sixteen registered DSP products, 0 by shift and add.
    parameter MUL_FAST = 1
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        start,
    input  wire        clear,
    input  wire [2:0]  op,
    input  wire        word,
    input  wire [63:0] a_in,
    input  wire [63:0] b_in,
    output wire        done,
    output wire [63:0] result
);
    localparam [2:0] S_IDLE = 3'd0;
    localparam [2:0] S_RUN  = 3'd1;
    localparam [2:0] S_DONE = 3'd2;
    localparam [2:0] S_SUM  = 3'd3;
    localparam [2:0] S_ROW  = 3'd4;

    reg [2:0]  state;
    reg [5:0]  count;
    reg [63:0] hi;
    reg [63:0] lo;
    reg [63:0] dvs;
    reg        neg_q;
    reg        neg_r;

    wire is_div = op[2];

    // Word operands: sign extended, except DIVUW and REMUW.
    wire        w_zext = word & is_div & op[0];
    wire [63:0] a = ~word ? a_in : w_zext ? {32'd0, a_in[31:0]} : {{32{a_in[31]}}, a_in[31:0]};
    wire [63:0] b = ~word ? b_in : w_zext ? {32'd0, b_in[31:0]} : {{32{b_in[31]}}, b_in[31:0]};

    // Which operands are two's complement: DIV and REM take both that
    // way, MULH both, MULHSU the first only. MUL and MULW need only the
    // low half of the product, which signedness does not change.
    wire a_signed = is_div ? ~op[0] : (op[1:0] == 2'b01) | (op[1:0] == 2'b10);
    wire b_signed = is_div ? ~op[0] : (op[1:0] == 2'b01);
    wire a_neg    = a_signed & a[63];
    wire b_neg    = b_signed & b[63];
    wire [63:0] a_mag = a_neg ? (64'd0 - a) : a;
    wire [63:0] b_mag = b_neg ? (64'd0 - b) : b;

    // One step of the division.
    wire [64:0] div_sh   = {hi, lo[63]};
    wire [65:0] div_diff = {1'b0, div_sh} - {2'b00, dvs};
    // One step of the multiplication.
    wire [64:0] mul_sum  = {1'b0, hi} + (lo[0] ? {1'b0, dvs} : 65'd0);

    wire fast_mul = (MUL_FAST != 0);
    wire has_div  = (DIVIDER != 0);

    // fa * fb, with fa = {neg_r, dvs} and fb = {neg_q, lo} as 65-bit
    // signed numbers, each split into four pieces at bits 17, 34 and 51:
    // three of 17 unsigned bits and a top one of 14 signed bits, each an
    // 18-bit signed number, which one DSP48E1 multiplies on its own. So
    // fa * fb = sum over i, j of a_i * b_j << 17 * (i + j). The sixteen
    // products are registered (`r_pp`), each row's four are summed into a
    // register (`r_row`, a clock), and the four rows into `product` (a
    // clock). Four 33 x 33 partial products, each two cascaded DSP48E1 and
    // a fabric adder in one clock, were among the core's longest paths
    // once its pipeline was shortened (10.45 to 11.64 ns, by placement).
    reg [127:0] product;
    function signed [17:0] piece;
        input [64:0] x;
        input [1:0]  k;
        begin
            case (k)
                2'd0:    piece = {1'b0, x[16:0]};
                2'd1:    piece = {1'b0, x[33:17]};
                2'd2:    piece = {1'b0, x[50:34]};
                default: piece = {{4{x[64]}}, x[64:51]};
            endcase
        end
    endfunction
    wire [64:0] fa = {neg_r, dvs};
    wire [64:0] fb = {neg_q, lo};
    reg  [16*36-1:0] r_pp;     // a_i * b_j at (4 * i + j) * 36
    reg  [4*92-1:0]  r_row;    // row i: sum over j of a_i * b_j << 17 * j
    wire [16*36-1:0] pp;
    wire [4*92-1:0]  row;
    genvar gi, gj;
    generate
        for (gi = 0; gi < 4; gi = gi + 1) begin : g_row
            for (gj = 0; gj < 4; gj = gj + 1) begin : g_col
                wire signed [17:0] a_p = piece(fa, gi);
                wire signed [17:0] b_p = piece(fb, gj);
                wire signed [35:0] p   = a_p * b_p;
                assign pp[(4*gi+gj)*36 +: 36] = p;
            end
            wire [35:0] t0 = r_pp[(4*gi+0)*36 +: 36];
            wire [35:0] t1 = r_pp[(4*gi+1)*36 +: 36];
            wire [35:0] t2 = r_pp[(4*gi+2)*36 +: 36];
            wire [35:0] t3 = r_pp[(4*gi+3)*36 +: 36];
            assign row[gi*92 +: 92] = {{56{t0[35]}}, t0}
                                    + ({{56{t1[35]}}, t1} << 17)
                                    + ({{56{t2[35]}}, t2} << 34)
                                    + ({{56{t3[35]}}, t3} << 51);
        end
    endgenerate
    wire [91:0] w0 = r_row[0*92 +: 92];
    wire [91:0] w1 = r_row[1*92 +: 92];
    wire [91:0] w2 = r_row[2*92 +: 92];
    wire [91:0] w3 = r_row[3*92 +: 92];
    wire [127:0] fp = {{36{w0[91]}}, w0}
                    + ({{36{w1[91]}}, w1} << 17)
                    + ({{36{w2[91]}}, w2} << 34)
                    + ({{36{w3[91]}}, w3} << 51);

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state   <= S_IDLE;
            count   <= 6'd0;
            hi      <= 64'd0;
            lo      <= 64'd0;
            dvs     <= 64'd0;
            neg_q   <= 1'b0;
            neg_r   <= 1'b0;
        end else if (clear) begin
            state <= S_IDLE;
        end else begin
            case (state)
                S_IDLE: begin
                    if (start) begin
                        count <= 6'd63;
                        hi    <= 64'd0;
                        if (is_div) begin
                            lo    <= a_mag;
                            dvs   <= b_mag;
                            neg_q <= (a_neg ^ b_neg) & (b != 64'd0);
                            neg_r <= a_neg;
                            state <= has_div ? S_RUN : S_DONE;
                        end else if (fast_mul) begin
                            lo    <= b;
                            dvs   <= a;
                            neg_q <= b_neg;
                            neg_r <= a_neg;
                            state <= S_RUN;
                        end else begin
                            lo    <= b_mag;
                            dvs   <= a_mag;
                            neg_q <= a_neg ^ b_neg;
                            neg_r <= 1'b0;
                            state <= S_RUN;
                        end
                    end
                end
                S_RUN: begin
                    if (~is_div & fast_mul) begin
                        state <= S_ROW;
                    end else begin
                        if (is_div) begin
                            if (div_diff[65]) begin
                                hi <= div_sh[63:0];
                                lo <= {lo[62:0], 1'b0};
                            end else begin
                                hi <= div_diff[63:0];
                                lo <= {lo[62:0], 1'b1};
                            end
                        end else begin
                            hi <= mul_sum[64:1];
                            lo <= {mul_sum[0], lo[63:1]};
                        end
                        if (count == 6'd0) state <= S_DONE;
                        else               count <= count - 6'd1;
                    end
                end
                S_ROW: begin
                    state <= S_SUM;
                end
                S_SUM: begin
                    state <= S_DONE;
                end
                default: begin
                    state <= S_DONE;
                end
            endcase
        end
    end

    // The fast multiplier's three stages are loaded on the state alone,
    // not on `clear` or the operation: each is read only in the state
    // after the one that loads it, and a multiplication always passes
    // through all three before `done`, so what a cancelled one or a
    // division leaves in them is never read. Behind `clear` (X moving or
    // the pipeline flushing, which comes late out of M's decision), the
    // enables of their 1072 flip-flops took that decision across the die
    // to the DSP columns: the triggers build's latest paths once the
    // datapath's were gone.
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            product <= 128'd0;
            r_pp    <= {(16*36){1'b0}};
            r_row   <= {(4*92){1'b0}};
        end else begin
            if (state == S_RUN) r_pp    <= pp;
            if (state == S_ROW) r_row   <= row;
            if (state == S_SUM) product <= fp;
        end
    end

    wire [63:0]  quotient  = neg_q ? (64'd0 - lo) : lo;
    wire [63:0]  remainder = neg_r ? (64'd0 - hi) : hi;
    wire [127:0] slow_raw  = {hi, lo};
    wire [127:0] slow_prod = neg_q ? (128'd0 - slow_raw) : slow_raw;
    wire [127:0] prod      = fast_mul ? product : slow_prod;

    wire [63:0] full = is_div ? (op[1] ? remainder : quotient)
                              : ((op[1:0] == 2'b00) ? prod[63:0] : prod[127:64]);

    assign done   = (state == S_DONE);
    assign result = word ? {{32{full[31]}}, full[31:0]} : full;
endmodule
