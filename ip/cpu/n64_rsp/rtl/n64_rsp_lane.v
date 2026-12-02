// n64_rsp_lane — one of the eight lanes of the RSP's vector unit.
//
// What it does
//   Everything a computational or select instruction does to one 16-bit
//   lane, in one piece of combinational logic: from the two operands, the
//   product of them the caller made a cycle earlier, this lane's 48 bits
//   of accumulator and its five flag bits, it gives the lane's result,
//   the accumulator's next value and the flags' next values. A value an
//   instruction leaves alone comes out as it went in, so the caller may
//   store all of them every time.
//
//   There are two adders in it and no more. One, of 48 bits, is the
//   accumulator's: every multiply, the two roundings, VMULQ and VMACQ are
//   a base plus a term, and for every other instruction the term is
//   nothing and the base is the accumulator, so that its upper 32 bits
//   pass through it untouched. The other, of 16 bits, is vs plus or minus
//   vt with a carry in, and serves the adds, the compares and the clips;
//   which of plus and minus a clip wants depends on the lane's own flags
//   and signs. A third piece negates vt, for the results that are -vt.
//
//   `ctl` says which of all that an instruction is, and is the same for
//   the eight lanes: n64_rsp decodes it once (its `v_ctl`), where this
//   file once decoded the function number in every lane. Its fields:
//
//     1:0    which shift of the product is the term
//     3:2    the term: the product, a rounding, VMACQ's step, nothing
//     5:4    the base: the accumulator, nothing, a half, VMULQ's 31
//     7:6    which clamp of the 48-bit sum is the result
//     10:8   the 16-bit adder: plus, plus with carry, minus with borrow,
//            minus, as VCL wants, as VCH and VCR want
//     14:11  the kind of result, the R_ constants below
//
//   The rules are the executor's (tests/n64/rsp.rs), instruction for
//   instruction, and README.md says where those came from: for most of
//   this file, from recollection held to a test ROM, and from no
//   document.
//
// What it does not do
//   Multiply. `p` is the signed product of the operands, each extended to
//   17 bits as its instruction reads it — signed or unsigned — and is the
//   caller's, so that it can be a DSP block and be registered. Nor the
//   single-lane instructions' one result, which is the caller's too; for
//   those this only copies `vt` into the low third of the accumulator.
module n64_rsp_lane (
    input  wire [5:0]  func,
    input  wire [14:0] ctl,
    input  wire [3:0]  e,           // the element field, for VSAR
    input  wire        vs_odd,      // the vs register's number is odd
    input  wire [15:0] vs,
    input  wire [15:0] vt,          // after the broadcast
    input  wire [33:0] p,
    input  wire [47:0] acc,
    input  wire        c,           // VCO, low half: carry
    input  wire        ne,          // VCO, high half: not equal
    input  wire        cl,          // VCC, low half
    input  wire        ch,          // VCC, high half
    input  wire        ce,          // VCE

    output wire [15:0] res,
    output wire        res_we,
    output wire [47:0] acc_n,
    output reg         c_n,
    output reg         ne_n,
    output reg         cl_n,
    output reg         ch_n,
    output reg         ce_n
);
    localparam [3:0] R_BIG  = 4'd0;     // a clamp of the 48-bit sum
    localparam [3:0] R_SAT  = 4'd1;     // VADD, VSUB
    localparam [3:0] R_SUM  = 4'd2;     // VADDC, VSUBC
    localparam [3:0] R_ZERO = 4'd3;     // no instruction: the sum, and zero
    localparam [3:0] R_LOG  = 4'd4;     // the six logical ones
    localparam [3:0] R_SAR  = 4'd5;
    localparam [3:0] R_CMP  = 4'd6;     // VLT, VEQ, VNE, VGE
    localparam [3:0] R_CL   = 4'd7;
    localparam [3:0] R_CH   = 4'd8;
    localparam [3:0] R_CR   = 4'd9;
    localparam [3:0] R_MRG  = 4'd10;
    localparam [3:0] R_ABS  = 4'd11;
    localparam [3:0] R_ONE  = 4'd12;    // a single-lane instruction
    // Anything else: nothing.

    wire [1:0] p_sel = ctl[1:0];
    wire [1:0] t_sel = ctl[3:2];
    wire [1:0] b_sel = ctl[5:4];
    wire [1:0] k_sel = ctl[7:6];
    wire [2:0] n_sel = ctl[10:8];
    wire [3:0] kind  = ctl[14:11];

    // -----------------------------------------------------------------
    // The 48-bit adder.
    // -----------------------------------------------------------------
    // VMACQ steps the upper 32 bits by 32 toward zero, if bit 5 is clear.
    wire [31:0] aq_hi = acc[47:16];
    wire        aq_lt = aq_hi[31] & ~(&aq_hi[30:5]);                // below -32
    wire        aq_gt = ~aq_hi[31] & ((|aq_hi[30:6]) | (aq_hi[5] & (|aq_hi[4:0])));
    wire        aq_up = aq_lt & ~aq_hi[5];
    wire        aq_dn = aq_gt & ~aq_hi[5];
    // VRNDP adds while the accumulator is not negative, VRNDN while it is.
    wire        rnd_add = func[3] ? acc[47] : ~acc[47];

    wire [47:0] t_p   = (p_sel == 2'd0) ? {{13{p[33]}}, p, 1'b0}
                      : (p_sel == 2'd1) ? {32'd0, p[31:16]}
                      : (p_sel == 2'd2) ? {{14{p[33]}}, p}
                      :                   {p[31:0], 16'd0};
    wire [47:0] t_rnd = ~rnd_add ? 48'd0
                      : vs_odd   ? {{16{vt[15]}}, vt, 16'd0} : {{32{vt[15]}}, vt};
    wire [47:0] t_aq  = aq_up ? 48'h0000_0020_0000
                      : aq_dn ? 48'hFFFF_FFE0_0000 : 48'd0;
    wire [47:0] term  = (t_sel == 2'd0) ? t_p
                      : (t_sel == 2'd1) ? t_rnd
                      : (t_sel == 2'd2) ? t_aq : 48'd0;
    wire [47:0] base  = (b_sel == 2'd0) ? acc
                      : (b_sel == 2'd2) ? 48'h0000_0000_8000
                      : (b_sel == 2'd3) ? (p[33] ? 48'h0000_001F_0000 : 48'd0)
                      :                   48'd0;
    wire [47:0] big = base + term;

    // The clamps of it. Above bit 31 it is all sign, or it saturates.
    wire        big_neg = big[47] & ~(&big[46:31]);
    wire        big_pos = ~big[47] & (|big[46:31]);
    wire [15:0] k_mid   = big_neg ? 16'h8000 : big_pos ? 16'h7FFF : big[31:16];
    wire [15:0] k_low   = big_neg ? 16'h0000 : big_pos ? 16'hFFFF : big[15:0];
    wire [15:0] k_uns   = big[47] ? 16'h0000 : big_pos ? 16'hFFFF : big[31:16];
    // VMULQ and VMACQ give half the upper part, clamped, less four bits.
    wire        q_neg   = big[47] & ~(&big[46:32]);
    wire        q_pos   = ~big[47] & (|big[46:32]);
    wire [15:0] k_q     = (q_neg ? 16'h8000 : q_pos ? 16'h7FFF : big[32:17]) & 16'hFFF0;
    wire [15:0] k_big   = (k_sel == 2'd0) ? k_mid : (k_sel == 2'd1) ? k_low
                        : (k_sel == 2'd2) ? k_uns : k_q;

    // -----------------------------------------------------------------
    // The 16-bit adder.
    // -----------------------------------------------------------------
    wire differ = vs[15] ^ vt[15];
    reg  n_sub;
    reg  n_cin;
    always @(*) begin
        case (n_sel)
            3'd1:    begin n_sub = 1'b0;    n_cin = c;       end    // VADD
            3'd2:    begin n_sub = 1'b1;    n_cin = ~c;      end    // VSUB
            3'd3:    begin n_sub = 1'b1;    n_cin = 1'b1;    end
            3'd4:    begin n_sub = ~c;      n_cin = ~c;      end    // VCL
            3'd5:    begin n_sub = ~differ; n_cin = ~differ; end    // VCH, VCR
            default: begin n_sub = 1'b0;    n_cin = 1'b0;    end
        endcase
    end
    wire [15:0] n_b  = n_sub ? ~vt : vt;
    wire [16:0] n_r  = {1'b0, vs} + {1'b0, n_b} + {16'd0, n_cin};
    wire [15:0] r    = n_r[15:0];
    wire        co   = n_r[16];
    wire        r0   = (r == 16'd0);
    wire        rf   = (r == 16'hFFFF);
    // The same as signed numbers: it overflows when the operands agree in
    // sign and the result does not.
    wire        n_ov = (vs[15] == n_b[15]) & (r[15] != vs[15]);
    wire [15:0] k_s  = n_ov ? (vs[15] ? 16'h8000 : 16'h7FFF) : r;
    wire [15:0] neg_vt = ~vt + 16'd1;
    // After a subtraction: equal, and less as signed numbers.
    wire        lt_s = differ ? vs[15] : ~co;

    // VLT, VEQ, VNE, VGE: whether vs is the one.
    reg  pick;
    always @(*) begin
        case (func[1:0])
            2'd0:    pick = lt_s | (r0 & ne & c);
            2'd1:    pick = r0 & ~ne;
            2'd2:    pick = ~r0 | ne;
            default: pick = (~lt_s & ~r0) | (r0 & ~(ne & c));
        endcase
    end
    // VCL: the low half of a clip that VCH began.
    wire cl_le = ne ? cl : (ce ? (r0 | ~co) : (r0 & ~co));
    wire cl_ge = ne ? ch : co;
    // VCH and VCR, when the signs differ, look at the sum.
    wire ch_le = r[15] | r0;

    // -----------------------------------------------------------------
    // The results that are one of the operands: which.
    // -----------------------------------------------------------------
    localparam [2:0] P_VS = 3'd0, P_VT = 3'd1, P_NEG = 3'd2, P_NOT = 3'd3, P_ZERO = 3'd4;
    reg [2:0] p_k;
    always @(*) begin
        case (kind)
            R_CMP:   p_k = pick ? P_VS : P_VT;
            R_CL:    p_k = c ? (cl_le ? P_NEG : P_VS) : (cl_ge ? P_VT : P_VS);
            R_CH:    p_k = differ ? (ch_le ? P_NEG : P_VS) : (co ? P_VT : P_VS);
            R_CR:    p_k = differ ? (r[15] ? P_NOT : P_VS) : (co ? P_VT : P_VS);
            R_MRG:   p_k = cl ? P_VS : P_VT;
            // VABS: vt with the sign of vs.
            R_ABS:   p_k = vs[15] ? P_NEG : (vs == 16'd0) ? P_ZERO : P_VT;
            default: p_k = P_VT;
        endcase
    end
    wire [15:0] pk = (p_k == P_VS)  ? vs
                   : (p_k == P_VT)  ? vt
                   : (p_k == P_NEG) ? neg_vt
                   : (p_k == P_NOT) ? ~vt : 16'd0;
    // The most negative number has no negative: VABS gives the largest.
    wire        abs_top = (kind == R_ABS) & vs[15] & (vt == 16'h8000);

    wire [15:0] lg_raw = func[2] ? (vs ^ vt) : func[1] ? (vs | vt) : (vs & vt);
    wire [15:0] lg     = func[0] ? ~lg_raw : lg_raw;
    wire [15:0] sar    = (e == 4'd8)  ? acc[47:32]
                       : (e == 4'd9)  ? acc[31:16]
                       : (e == 4'd10) ? acc[15:0] : 16'd0;

    wire is_pk = (kind == R_CMP) | (kind == R_CL) | (kind == R_CH) | (kind == R_CR)
               | (kind == R_MRG) | (kind == R_ABS);
    assign res = (kind == R_BIG)  ? k_big
               : (kind == R_SAT)  ? k_s
               : (kind == R_SUM)  ? r
               : (kind == R_LOG)  ? lg
               : (kind == R_SAR)  ? sar
               : abs_top          ? 16'h7FFF
               : is_pk            ? pk : 16'd0;
    assign res_we = (kind <= R_ABS);

    // The accumulator: its upper part is always the adder's, which for
    // most instructions has added nothing; its low part is the adder's,
    // or the small sum, or the result.
    wire [15:0] acc_lo = ((kind == R_SAT) | (kind == R_SUM) | (kind == R_ZERO)) ? r
                       : (kind == R_LOG) ? lg
                       : is_pk           ? pk
                       : (kind == R_ONE) ? vt
                       :                   big[15:0];
    assign acc_n = {big[47:16], acc_lo};

    // The flags.
    always @(*) begin
        c_n  = c;
        ne_n = ne;
        cl_n = cl;
        ch_n = ch;
        ce_n = ce;
        case (kind)
            R_SAT: begin
                c_n  = 1'b0;
                ne_n = 1'b0;
            end
            R_SUM: begin                                    // VADDC, VSUBC
                c_n  = func[0] ? ~co : co;
                ne_n = func[0] & ~r0;
            end
            R_CMP: begin
                cl_n = pick;
                ch_n = 1'b0;
                c_n  = 1'b0;
                ne_n = 1'b0;
            end
            R_CL: begin
                if (c) cl_n = cl_le;
                else   ch_n = cl_ge;
                c_n  = 1'b0;
                ne_n = 1'b0;
                ce_n = 1'b0;
            end
            R_CH: begin
                if (differ) begin
                    ch_n = vt[15];
                    cl_n = ch_le;
                    ce_n = rf;
                    c_n  = 1'b1;
                    ne_n = ~r0 & ~rf;
                end else begin
                    cl_n = vt[15];
                    ch_n = co;
                    ce_n = 1'b0;
                    c_n  = 1'b0;
                    ne_n = ~r0;
                end
            end
            R_CR: begin
                if (differ) begin
                    ch_n = vt[15];
                    cl_n = r[15];
                end else begin
                    cl_n = vt[15];
                    ch_n = co;
                end
                c_n  = 1'b0;
                ne_n = 1'b0;
                ce_n = 1'b0;
            end
            R_MRG: begin
                c_n  = 1'b0;
                ne_n = 1'b0;
            end
            default: ;
        endcase
    end
endmodule
