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
//   With MUL_FAST the multiply is a signed 65 x 65 product in two
//   clocks: four 33 x 33 partial products between two registers, then
//   their sum into a third: `done` three clocks after `start`. One
//   product in one clock was the core's longest path once the data TLB
//   was registered (15.93 ns by the routed estimate). Without MUL_FAST the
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
    // 1 multiplies with one registered product, 0 by shift and add.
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
    localparam [1:0] S_IDLE = 2'd0;
    localparam [1:0] S_RUN  = 2'd1;
    localparam [1:0] S_DONE = 2'd2;
    localparam [1:0] S_SUM  = 2'd3;

    reg [1:0]  state;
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
    // signed numbers, split at bit 32: a high part of 33 signed bits and a
    // low part of 32 unsigned ones (a 33-bit signed number with a zero on
    // top), so that fa * fb = hh << 64 + (hl + lh) << 32 + ll.
    reg [127:0] product;
    wire signed [32:0] fa_h = {neg_r, dvs[63:32]};
    wire signed [32:0] fa_l = {1'b0, dvs[31:0]};
    wire signed [32:0] fb_h = {neg_q, lo[63:32]};
    wire signed [32:0] fb_l = {1'b0, lo[31:0]};
    wire signed [65:0] pp_hh = fa_h * fb_h;
    wire signed [65:0] pp_hl = fa_h * fb_l;
    wire signed [65:0] pp_lh = fa_l * fb_h;
    wire signed [65:0] pp_ll = fa_l * fb_l;
    reg  signed [65:0] r_hh;
    reg  signed [65:0] r_hl;
    reg  signed [65:0] r_lh;
    reg  signed [65:0] r_ll;
    wire [127:0] fp = ({{62{r_hh[65]}}, r_hh} << 64)
                    + ({{62{r_hl[65]}}, r_hl} << 32)
                    + ({{62{r_lh[65]}}, r_lh} << 32)
                    + {{62{r_ll[65]}}, r_ll};

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state   <= S_IDLE;
            count   <= 6'd0;
            hi      <= 64'd0;
            lo      <= 64'd0;
            dvs     <= 64'd0;
            neg_q   <= 1'b0;
            neg_r   <= 1'b0;
            product <= 128'd0;
            r_hh    <= 66'd0;
            r_hl    <= 66'd0;
            r_lh    <= 66'd0;
            r_ll    <= 66'd0;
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
                        r_hh  <= pp_hh;
                        r_hl  <= pp_hl;
                        r_lh  <= pp_lh;
                        r_ll  <= pp_ll;
                        state <= S_SUM;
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
                S_SUM: begin
                    product <= fp;
                    state   <= S_DONE;
                end
                default: begin
                    state <= S_DONE;
                end
            endcase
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
