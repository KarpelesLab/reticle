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
//   `func` is the instruction's low six bits. The functions 48 and above
//   are the single-lane instructions, whose results the caller computes;
//   for those this gives only what they do to every lane, which is to
//   copy `vt` into the low third of the accumulator.
//
//   The rules are the executor's (tests/n64/rsp.rs), instruction for
//   instruction, and README.md says where those came from: for most of
//   this file, from recollection held to a test ROM, and from no
//   document.
//
// What it does not do
//   Multiply. `p` is the signed product of the operands, each extended to
//   17 bits as its instruction reads it — signed or unsigned — and is the
//   caller's, so that it can be a DSP block and be registered.
module n64_rsp_lane (
    input  wire [5:0]  func,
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

    output reg  [15:0] res,
    output reg         res_we,
    output reg  [47:0] acc_n,
    output reg         c_n,
    output reg         ne_n,
    output reg         cl_n,
    output reg         ch_n,
    output reg         ce_n
);
    // A 48-bit value's middle, clamped as a signed number.
    function [15:0] clamp_mid;
        input [47:0] v;
        begin
            if (v[47] & ~(&v[46:31]))       clamp_mid = 16'h8000;
            else if (~v[47] & (|v[46:31]))  clamp_mid = 16'h7FFF;
            else                            clamp_mid = v[31:16];
        end
    endfunction
    // Its low part, which saturates when what is above is not a sign.
    function [15:0] clamp_low;
        input [47:0] v;
        begin
            if (v[47] & ~(&v[46:31]))       clamp_low = 16'h0000;
            else if (~v[47] & (|v[46:31]))  clamp_low = 16'hFFFF;
            else                            clamp_low = v[15:0];
        end
    endfunction
    // A 32-bit signed number clamped to 16.
    function [15:0] clamp32;
        input [31:0] v;
        begin
            if (v[31] & ~(&v[30:15]))       clamp32 = 16'h8000;
            else if (~v[31] & (|v[30:15]))  clamp32 = 16'h7FFF;
            else                            clamp32 = v[15:0];
        end
    endfunction

    // The multiplies: what the product adds to the accumulator.
    reg  [47:0] term;
    always @(*) begin
        case (func[2:0])
            3'd0, 3'd1: term = {{13{p[33]}}, p, 1'b0};
            3'd4:       term = {32'd0, p[31:16]};
            3'd5, 3'd6: term = {{14{p[33]}}, p};
            default:    term = {p[31:0], 16'd0};
        endcase
    end
    wire [47:0] mul_base = func[3] ? acc
                         : (func[2:1] == 2'b00) ? 48'h0000_0000_8000 : 48'd0;
    wire [47:0] mul_sum  = mul_base + term;
    // VMULU and VMACU clamp to an unsigned number.
    wire [15:0] mul_unsigned = mul_sum[47] ? 16'h0000
                             : (|mul_sum[46:31]) ? 16'hFFFF : mul_sum[31:16];

    // VRNDP, VRNDN.
    wire [47:0] rnd_term = vs_odd ? {{16{vt[15]}}, vt, 16'd0} : {{32{vt[15]}}, vt};
    wire        rnd_add  = (func == 6'd2) ? ~acc[47] : acc[47];
    wire [47:0] rnd_sum  = rnd_add ? (acc + rnd_term) : acc;

    // VMULQ.
    wire [33:0] mq_p   = p[33] ? (p + 34'd31) : p;
    wire [31:0] mq_hlf = {mq_p[32], mq_p[31:1]};

    // VMACQ: a step of 32 toward zero on the upper 32 bits.
    wire [31:0] aq_hi   = acc[47:16];
    wire        aq_lt   = aq_hi[31] & ~(&aq_hi[30:5]);              // below -32
    wire        aq_gt   = ~aq_hi[31] & ((|aq_hi[30:6]) | (aq_hi[5] & (|aq_hi[4:0])));
    wire [31:0] aq_new  = (aq_lt & ~aq_hi[5]) ? (aq_hi + 32'd32)
                        : (aq_gt & ~aq_hi[5]) ? (aq_hi - 32'd32) : aq_hi;
    wire [31:0] aq_hlf  = {aq_new[31], aq_new[31:1]};

    // Sums and differences, as signed and as unsigned numbers.
    wire [17:0] s_vs   = {{2{vs[15]}}, vs};
    wire [17:0] s_vt   = {{2{vt[15]}}, vt};
    wire [17:0] add_s  = s_vs + s_vt + {17'd0, c};
    wire [17:0] sub_s  = s_vs - s_vt - {17'd0, c};
    wire [16:0] add_u  = {1'b0, vs} + {1'b0, vt};
    wire [16:0] sub_u  = {1'b0, vs} - {1'b0, vt};
    wire [16:0] sum_x  = {vs[15], vs} + {vt[15], vt};       // signed, no carry in
    wire [16:0] dif_x  = {vs[15], vs} - {vt[15], vt};
    wire [15:0] neg_vt = ~vt + 16'd1;
    wire        eq     = (vs == vt);
    wire        lt_s   = (vs[15] != vt[15]) ? vs[15] : (vs < vt);
    wire        differ = vs[15] ^ vt[15];
    wire        inv_eq = (vs == ~vt);

    function [15:0] clamp18;
        input [17:0] v;
        begin
            if (v[17] & ~(&v[16:15]))       clamp18 = 16'h8000;
            else if (~v[17] & (|v[16:15]))  clamp18 = 16'h7FFF;
            else                            clamp18 = v[15:0];
        end
    endfunction

    // VCL.
    wire cl_zero = (add_u[15:0] == 16'd0);
    wire cl_le   = ne ? cl : (ce ? (cl_zero | ~add_u[16]) : (cl_zero & ~add_u[16]));
    wire cl_ge   = ne ? ch : ~sub_u[16];
    // VCH and VCR.
    wire ch_sum0 = (sum_x == 17'd0);
    wire ch_le   = sum_x[16] | ch_sum0;
    wire cr_le   = sum_x[16];
    wire cx_ge   = ~dif_x[16];

    // Every clamp there is, outside the block that chooses among them.
    wire [15:0] k_mul_low = clamp_low(mul_sum);
    wire [15:0] k_mul_mid = clamp_mid(mul_sum);
    wire [15:0] k_rnd     = clamp_mid(rnd_sum);
    wire [15:0] k_mq      = clamp32(mq_hlf);
    wire [15:0] k_aq      = clamp32(aq_hlf);
    wire [15:0] k_add     = clamp18(add_s);
    wire [15:0] k_sub     = clamp18(sub_s);

    reg pick;
    always @(*) begin
        res    = 16'd0;
        res_we = 1'b1;
        acc_n  = acc;
        c_n    = c;
        ne_n   = ne;
        cl_n   = cl;
        ch_n   = ch;
        ce_n   = ce;
        pick   = 1'b0;
        casez (func)
            6'b00?000, 6'b00?001, 6'b00?1??: begin          // the multiplies
                acc_n = mul_sum;
                case (func[2:0])
                    3'd1:       res = mul_unsigned;
                    3'd4, 3'd6: res = k_mul_low;
                    default:    res = k_mul_mid;
                endcase
            end
            6'd2, 6'd10: begin                              // VRNDP, VRNDN
                acc_n = rnd_sum;
                res   = k_rnd;
            end
            6'd3: begin                                     // VMULQ
                acc_n = {mq_p[31:0], 16'd0};
                res   = k_mq & 16'hFFF0;
            end
            6'd11: begin                                    // VMACQ
                acc_n = {aq_new, acc[15:0]};
                res   = k_aq & 16'hFFF0;
            end
            6'd16: begin                                    // VADD
                acc_n[15:0] = add_s[15:0];
                res  = k_add;
                c_n  = 1'b0;
                ne_n = 1'b0;
            end
            6'd17: begin                                    // VSUB
                acc_n[15:0] = sub_s[15:0];
                res  = k_sub;
                c_n  = 1'b0;
                ne_n = 1'b0;
            end
            6'd19: begin                                    // VABS
                if (vs[15]) begin
                    acc_n[15:0] = neg_vt;
                    res = (vt == 16'h8000) ? 16'h7FFF : neg_vt;
                end else if (vs == 16'd0) begin
                    acc_n[15:0] = 16'd0;
                    res = 16'd0;
                end else begin
                    acc_n[15:0] = vt;
                    res = vt;
                end
            end
            6'd20: begin                                    // VADDC
                acc_n[15:0] = add_u[15:0];
                res  = add_u[15:0];
                c_n  = add_u[16];
                ne_n = 1'b0;
            end
            6'd21: begin                                    // VSUBC
                acc_n[15:0] = sub_u[15:0];
                res  = sub_u[15:0];
                c_n  = sub_u[16];
                ne_n = ~eq;
            end
            // Numbers that are no instruction: the sum to the accumulator
            // and zero to the register.
            6'd18, 6'd22, 6'd23, 6'd24, 6'd25, 6'd26, 6'd27, 6'd28,
            6'd30, 6'd31, 6'd46, 6'd47,
            6'd56, 6'd57, 6'd58, 6'd59, 6'd60, 6'd61, 6'd62: begin
                acc_n[15:0] = add_u[15:0];
                res = 16'd0;
            end
            6'd29: begin                                    // VSAR
                case (e)
                    4'd8:    res = acc[47:32];
                    4'd9:    res = acc[31:16];
                    4'd10:   res = acc[15:0];
                    default: res = 16'd0;
                endcase
            end
            6'd32, 6'd33, 6'd34, 6'd35: begin               // VLT, VEQ, VNE, VGE
                case (func[1:0])
                    2'd0:    pick = lt_s | (eq & ne & c);
                    2'd1:    pick = eq & ~ne;
                    2'd2:    pick = ~eq | ne;
                    default: pick = (~lt_s & ~eq) | (eq & ~(ne & c));
                endcase
                res  = pick ? vs : vt;
                acc_n[15:0] = res;
                cl_n = pick;
                ch_n = 1'b0;
                c_n  = 1'b0;
                ne_n = 1'b0;
            end
            6'd36: begin                                    // VCL
                if (c) begin
                    res  = cl_le ? neg_vt : vs;
                    cl_n = cl_le;
                end else begin
                    res  = cl_ge ? vt : vs;
                    ch_n = cl_ge;
                end
                acc_n[15:0] = res;
                c_n  = 1'b0;
                ne_n = 1'b0;
                ce_n = 1'b0;
            end
            6'd37: begin                                    // VCH
                if (differ) begin
                    ch_n = vt[15];
                    cl_n = ch_le;
                    ce_n = (sum_x == 17'h1FFFF);
                    c_n  = 1'b1;
                    ne_n = ~ch_sum0 & ~inv_eq;
                    res  = ch_le ? neg_vt : vs;
                end else begin
                    cl_n = vt[15];
                    ch_n = cx_ge;
                    ce_n = 1'b0;
                    c_n  = 1'b0;
                    ne_n = (dif_x != 17'd0) & ~inv_eq;
                    res  = cx_ge ? vt : vs;
                end
                acc_n[15:0] = res;
            end
            6'd38: begin                                    // VCR
                if (differ) begin
                    ch_n = vt[15];
                    cl_n = cr_le;
                    res  = cr_le ? ~vt : vs;
                end else begin
                    cl_n = vt[15];
                    ch_n = cx_ge;
                    res  = cx_ge ? vt : vs;
                end
                acc_n[15:0] = res;
                c_n  = 1'b0;
                ne_n = 1'b0;
                ce_n = 1'b0;
            end
            6'd39: begin                                    // VMRG
                res  = cl ? vs : vt;
                acc_n[15:0] = res;
                c_n  = 1'b0;
                ne_n = 1'b0;
            end
            6'd40: begin res = vs & vt;    acc_n[15:0] = res; end
            6'd41: begin res = ~(vs & vt); acc_n[15:0] = res; end
            6'd42: begin res = vs | vt;    acc_n[15:0] = res; end
            6'd43: begin res = ~(vs | vt); acc_n[15:0] = res; end
            6'd44: begin res = vs ^ vt;    acc_n[15:0] = res; end
            6'd45: begin res = ~(vs ^ vt); acc_n[15:0] = res; end
            // The single-lane instructions: every lane's low accumulator
            // takes `vt`; the one result is the caller's.
            6'd48, 6'd49, 6'd50, 6'd51, 6'd52, 6'd53, 6'd54: begin
                acc_n[15:0] = vt;
                res_we = 1'b0;
            end
            default: res_we = 1'b0;                         // VNOP, VNULL
        endcase
    end
endmodule
