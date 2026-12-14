// vr4300_muldiv — HI, LO and the eight multiplies and divides.
//
// What it does
//   Holds the HI and LO registers and computes into them. `start` with
//   an operation begins it; `done` is high for the one cycle in which
//   the results are being written, so they are in `hi` and `lo` from the
//   next edge. `op` is the low three bits of the instruction's function
//   field:
//
//     000 MULT   001 MULTU   010 DIV   011 DIVU
//     100 DMULT  101 DMULTU  110 DDIV  111 DDIVU
//
//   The operands must be held from `start` until `done`: they are read
//   on every cycle rather than copied, which is free in a processor
//   whose instruction register does not move while it waits.
//
//   Multiplication takes the multiplier eight bits a cycle, low byte
//   first, into a product that shifts right: five cycles for the 32-bit
//   forms and eight for the 64-bit ones, plus one to place the result.
//   The 64-bit product is formed unsigned and DMULT corrects its upper
//   half, since a negative operand read as unsigned is 2^64 too large.
//
//   Division is restoring, a bit a cycle, on magnitudes: 32 or 64
//   cycles, plus one to give the quotient and remainder their signs.
//   That is where the results nobody would design on purpose come from,
//   and they are the part's (README.md has the measurements):
//
//     by zero      the quotient is all ones before its sign is applied,
//                  so DIV gives -1 for a dividend that is not negative
//                  and +1 for one that is; the remainder is the dividend.
//     overflow     the most negative number divided by -1 comes back
//                  unchanged with a remainder of zero.
//
//   Operands that are not sign-extended words. MULT multiplies all 64
//   bits of `a` by `b` sign-extended from bit 34, and DIV divides `a`
//   sign-extended from bit 31 by `b` sign-extended from bit 34: what
//   n64brew records of the part. MULTU and DIVU zero-extend the low
//   words of both, which is this core's choice.
//
//   `wr_hi` and `wr_lo` are MTHI and MTLO.
//
// What it does not do
//   The part's manual gives 5, 8, 37 and 69 cycles of its own clock
//   for MULT, DMULT, DIV and DDIV; this takes 6, 9, 33 and 65 of this
//   one, and nothing here tries to match. n64brew records that DIV's quotient is
//   wrong in a way nobody has characterised when bits 63 and 31 of the
//   divisor differ; this gives the quotient the description above
//   implies. And the early-model multiplier fault is not reproduced.
module vr4300_muldiv #(
    // 1 arms the save-state restore. The capture `ss_o` and the clock
    // enable `ce` are present either way; at the default 0 the restore
    // branch is compile-time dead.
    parameter SS_ENABLE = 0
) (
    input  wire        clk,
    input  wire        rst_n,
    // Clock enable: low holds every flip-flop here, so the core's `ce`
    // pauses the multiply or divide in flight with its state preserved.
    input  wire        ce,

    input  wire        start,
    input  wire [2:0]  op,
    input  wire [63:0] a,
    input  wire [63:0] b,
    output wire        busy,
    output wire        done,

    input  wire        wr_hi,
    input  wire        wr_lo,

    output wire [63:0] hi,
    output wire [63:0] lo,

    // Save-state: every flip-flop here, concatenated, 265 bits wide. The
    // parent's `ss_*` vector carries it. Restore by driving `ss_i` and
    // raising `ss_we` with `ce` low; the load wins over the paused update.
    output wire [264:0] ss_o,
    input  wire [264:0] ss_i,
    input  wire         ss_we
);
    wire ss_load = (SS_ENABLE != 0) & ss_we;
    wire op_dword    = op[2];
    wire op_div      = op[1];
    wire op_unsigned = op[0];

    localparam [1:0] M_IDLE = 2'd0;
    localparam [1:0] M_MUL  = 2'd1;
    localparam [1:0] M_DIV  = 2'd2;
    localparam [1:0] M_FIN  = 2'd3;

    reg [1:0]  mode;
    reg [6:0]  count;       // steps left, at most 64
    reg [63:0] hi_r;        // product's upper part, or the remainder
    reg [63:0] lo_r;        // multiplier then product, or the quotient
    reg [63:0] divisor;     // its magnitude
    // The multiplicand, kept from the start: `a` comes out of the
    // register file through the instruction's decode, and with the
    // multiplier's three products and two sums behind it that was 14 ns.
    reg [63:0] mcand_r;

    assign hi   = hi_r;
    assign lo   = lo_r;
    assign ss_o = {mode, count, hi_r, lo_r, divisor, mcand_r};
    assign busy = (mode != M_IDLE);
    assign done = (mode == M_FIN);

    // -----------------------------------------------------------------
    // Operands as each operation reads them.
    // -----------------------------------------------------------------
    wire [63:0] b35 = {{29{b[34]}}, b[34:0]};

    // The multiplicand: MULTU's is a zero-extended word.
    wire [63:0] mcand = (~op_dword & op_unsigned) ? {32'd0, a[31:0]} : a;
    // The multiplier: 40 bits for the word forms, 64 for the others.
    wire [63:0] mplier = op_dword    ? b
                       : op_unsigned ? {32'd0, b[31:0]}
                       :               {24'd0, b35[39:0]};

    wire [63:0] dvd_s = op_dword ? a : {{32{a[31]}}, a[31:0]};
    wire [63:0] dvs_s = op_dword ? b : b35;
    wire        dvd_neg = ~op_unsigned & dvd_s[63];
    wire        dvs_neg = ~op_unsigned & dvs_s[63];
    wire [63:0] dvd_u = op_dword ? a : {32'd0, a[31:0]};
    wire [63:0] dvs_u = op_dword ? b : {32'd0, b[31:0]};
    wire [63:0] dvd_mag = op_unsigned ? dvd_u : dvd_neg ? (64'd0 - dvd_s) : dvd_s;
    wire [63:0] dvs_mag = op_unsigned ? dvs_u : dvs_neg ? (64'd0 - dvs_s) : dvs_s;

    // -----------------------------------------------------------------
    // One step of each.
    // -----------------------------------------------------------------
    // Eight multiplier bits: the upper part plus mcand times a byte is
    // 72 bits, of which the low eight leave for the lower part. The
    // multiplicand is cut in three so that each piece times a byte is a
    // multiply a DSP block holds (24 by 8 at most), where one 64 by 8
    // would be built out of lookup tables.
    wire [7:0]  mbyte = lo_r[7:0];
    wire [31:0] pp0 = mcand_r[23:0]  * mbyte;
    wire [31:0] pp1 = mcand_r[47:24] * mbyte;
    wire [23:0] pp2 = mcand_r[63:48] * mbyte;
    // The low and high products occupy disjoint lanes. Concatenate
    // them as in the FPU, leaving one three-input add per byte.
    wire [71:0] pp02 = {pp2, 16'd0, pp0};
    wire [71:0] mul_sum = {8'd0, hi_r} + {16'd0, pp1, 24'd0} + pp02;

    // One quotient bit: the remainder takes the dividend's next bit and
    // gives up the divisor if it can.
    wire [64:0] rem_sh  = {hi_r, lo_r[63]};
    wire [64:0] rem_sub = rem_sh - {1'b0, divisor};
    wire        q_bit   = ~rem_sub[64];

    // -----------------------------------------------------------------
    // Placing the result.
    // -----------------------------------------------------------------
    // After five steps the product's low 64 bits straddle the two
    // registers; a negative 40-bit multiplier was read 2^40 too large.
    wire [23:0] word_fix = (~op_unsigned & b[34]) ? mcand[23:0] : 24'd0;
    wire [23:0] word_top = hi_r[23:0] - word_fix;
    wire [63:0] word_product = {word_top, lo_r[63:24]};

    wire [63:0] dmult_hi = hi_r - (a[63] ? b : 64'd0) - (b[63] ? a : 64'd0);

    wire        q_neg = dvd_neg ^ dvs_neg;
    wire [63:0] quot  = q_neg   ? (64'd0 - lo_r) : lo_r;
    wire [63:0] rem   = dvd_neg ? (64'd0 - hi_r) : hi_r;

    reg [63:0] fin_hi;
    reg [63:0] fin_lo;
    always @(*) begin
        case ({op_dword, op_div})
            2'b00: begin
                fin_hi = {{32{word_product[63]}}, word_product[63:32]};
                fin_lo = {{32{word_product[31]}}, word_product[31:0]};
            end
            2'b01: begin
                fin_hi = {{32{rem[31]}}, rem[31:0]};
                fin_lo = {{32{quot[31]}}, quot[31:0]};
            end
            2'b10: begin
                fin_hi = op_unsigned ? hi_r : dmult_hi;
                fin_lo = lo_r;
            end
            default: begin
                fin_hi = rem;
                fin_lo = quot;
            end
        endcase
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            mode    <= M_IDLE;
            count   <= 7'd0;
            hi_r    <= 64'd0;
            lo_r    <= 64'd0;
            divisor <= 64'd0;
            mcand_r <= 64'd0;
        end else if (ss_load) begin
            {mode, count, hi_r, lo_r, divisor, mcand_r} <= ss_i;
        end else if (ce) begin
            case (mode)
                M_IDLE: begin
                    if (start) begin
                        hi_r <= 64'd0;
                        if (op_div) begin
                            mode    <= M_DIV;
                            count   <= op_dword ? 7'd64 : 7'd32;
                            // A word dividend starts at the top, so
                            // its bits leave first.
                            lo_r    <= op_dword ? dvd_mag : {dvd_mag[31:0], 32'd0};
                            divisor <= dvs_mag;
                        end else begin
                            mode    <= M_MUL;
                            count   <= op_dword ? 7'd8 : 7'd5;
                            lo_r    <= mplier;
                            mcand_r <= mcand;
                        end
                    end else begin
                        if (wr_hi) hi_r <= a;
                        if (wr_lo) lo_r <= a;
                    end
                end
                M_MUL: begin
                    hi_r  <= mul_sum[71:8];
                    lo_r  <= {mul_sum[7:0], lo_r[63:8]};
                    count <= count - 7'd1;
                    if (count == 7'd1) mode <= M_FIN;
                end
                M_DIV: begin
                    hi_r  <= q_bit ? rem_sub[63:0] : rem_sh[63:0];
                    lo_r  <= {lo_r[62:0], q_bit};
                    count <= count - 7'd1;
                    if (count == 7'd1) mode <= M_FIN;
                end
                default: begin
                    hi_r <= fin_hi;
                    lo_r <= fin_lo;
                    mode <= M_IDLE;
                end
            endcase
        end
    end
endmodule
