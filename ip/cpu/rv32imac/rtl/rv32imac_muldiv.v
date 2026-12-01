// rv32imac_muldiv — the M extension's eight operations for `rv32imac`.
//
// What it does
//   MUL, MULH, MULHSU, MULHU, DIV, DIVU, REM and REMU, selected by `op`,
//   which is the instruction's funct3. The execute stage raises `start`
//   for one cycle with the operands; some cycles later `done` rises with
//   `result` and both hold until `clear`, which the stage raises when the
//   instruction leaves it or is thrown away.
//
//   Division is restoring long division on magnitudes, one quotient bit a
//   cycle: thirty-two cycles, then the sign is put back. The two results
//   the manual specifies instead of a trap come out of that datapath
//   rather than being special cases beside it:
//
//     divide by zero   quotient all ones, remainder the dividend. A
//                      divisor of zero never borrows, so every quotient
//                      bit is a one and the dividend shifts through the
//                      remainder untouched; the only thing added is that
//                      the quotient is then not negated.
//     overflow         -2^31 / -1 is -2^31 with remainder 0. The
//                      magnitude of -2^31 is 2^31 as an unsigned number,
//                      the signs agree, so nothing is negated.
//
//   With MUL_FAST the multiply is one signed 33 x 33 product, which is
//   what goes on DSP blocks, between two registers: `done` rises two
//   clocks after `start`, one to hold the operands and one for the
//   product. The first of those is there for the clock rate and for
//   nothing else — with the operands straight from the execute stage's
//   forwarding the multiplier was the longest path in the core. Without
//   MUL_FAST the multiply shares the divider's registers: shift-and-add
//   on magnitudes, a bit a clock, and a 64-bit negation at the end. With
//   DIVIDER = 0 the four divisions are not built (the core then reports
//   them as illegal instructions).
//
// What it does not do
//   No early termination: `done` rises thirty-three clocks after `start`
//   for every division, and for every multiplication without MUL_FAST,
//   however small the operands, so that the timing says nothing about
//   them.
module rv32imac_muldiv #(
    // 1 builds DIV, DIVU, REM and REMU.
    parameter DIVIDER  = 1,
    // 1 multiplies with one registered product, 0 by shift and add.
    parameter MUL_FAST = 1
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        start,
    input  wire        clear,
    input  wire [2:0]  op,
    input  wire [31:0] a,
    input  wire [31:0] b,
    output wire        done,
    output wire [31:0] result
);
    localparam [1:0] S_IDLE = 2'd0;
    localparam [1:0] S_RUN  = 2'd1;
    localparam [1:0] S_DONE = 2'd2;

    reg [1:0]  state;
    reg [4:0]  count;
    reg [31:0] hi;
    reg [31:0] lo;
    reg [31:0] dvs;
    reg        neg_q;
    reg        neg_r;

    wire is_div = op[2];

    // Which operands are two's complement: DIV and REM take both that
    // way, MULH both, MULHSU the first only.
    wire a_signed = is_div ? ~op[0] : (op[1:0] == 2'b01) | (op[1:0] == 2'b10);
    wire b_signed = is_div ? ~op[0] : (op[1:0] == 2'b01);
    wire a_neg    = a_signed & a[31];
    wire b_neg    = b_signed & b[31];
    wire [31:0] a_mag = a_neg ? (32'd0 - a) : a;
    wire [31:0] b_mag = b_neg ? (32'd0 - b) : b;

    // One step of the division: the remainder and the next dividend bit,
    // less the divisor if that does not borrow.
    wire [32:0] div_sh   = {hi, lo[31]};
    wire [33:0] div_diff = {1'b0, div_sh} - {2'b00, dvs};
    // One step of the multiplication: add the multiplicand if the low
    // multiplier bit says so, and shift the pair right.
    wire [32:0] mul_sum  = {1'b0, hi} + (lo[0] ? {1'b0, dvs} : 33'd0);

    wire fast_mul = (MUL_FAST != 0);
    wire has_div  = (DIVIDER != 0);

    // The single product is taken from registers and into a register:
    // the operands wait a clock in `dvs` and `lo`, with the sign each has
    // as a 33-bit two's complement number in `neg_r` and `neg_q`, so the
    // multiplier has a clock to itself and nothing of the execute stage
    // in front of it.
    reg [63:0] product;
    wire signed [32:0] fa = {neg_r, dvs};
    wire signed [32:0] fb = {neg_q, lo};
    wire signed [65:0] fp = fa * fb;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state   <= S_IDLE;
            count   <= 5'd0;
            hi      <= 32'd0;
            lo      <= 32'd0;
            dvs     <= 32'd0;
            neg_q   <= 1'b0;
            neg_r   <= 1'b0;
            product <= 64'd0;
        end else if (clear) begin
            state <= S_IDLE;
        end else begin
            case (state)
                S_IDLE: begin
                    if (start) begin
                        count <= 5'd31;
                        hi    <= 32'd0;
                        if (is_div) begin
                            lo    <= a_mag;
                            dvs   <= b_mag;
                            neg_q <= (a_neg ^ b_neg) & (b != 32'd0);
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
                        product <= fp[63:0];
                        state   <= S_DONE;
                    end else begin
                        if (is_div) begin
                            if (div_diff[33]) begin
                                hi <= div_sh[31:0];
                                lo <= {lo[30:0], 1'b0};
                            end else begin
                                hi <= div_diff[31:0];
                                lo <= {lo[30:0], 1'b1};
                            end
                        end else begin
                            hi <= mul_sum[32:1];
                            lo <= {mul_sum[0], lo[31:1]};
                        end
                        if (count == 5'd0) state <= S_DONE;
                        else               count <= count - 5'd1;
                    end
                end
                default: begin
                    // S_DONE: hold the result until `clear`.
                    state <= S_DONE;
                end
            endcase
        end
    end

    wire [31:0] quotient  = neg_q ? (32'd0 - lo) : lo;
    wire [31:0] remainder = neg_r ? (32'd0 - hi) : hi;
    wire [63:0] slow_raw  = {hi, lo};
    wire [63:0] slow_prod = neg_q ? (64'd0 - slow_raw) : slow_raw;
    wire [63:0] prod      = fast_mul ? product : slow_prod;

    assign done   = (state == S_DONE);
    assign result = is_div ? (op[1] ? remainder : quotient)
                           : ((op[1:0] == 2'b00) ? prod[31:0] : prod[63:32]);
endmodule
