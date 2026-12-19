// vr4300_fpu — CP1, the VR4300's floating-point unit.
//
// What it does
//   Holds the 32 floating-point registers and FCSR, and runs every COP1
//   instruction the core does not finish by itself: the moves into it,
//   CTC1, and the arithmetic — add, subtract, multiply, divide, square
//   root, absolute value, negate, move, the conversions between single,
//   double, word and long with their four explicit roundings, and the
//   sixteen compares. tools/vr4300_model.py is the same thing as a
//   program (`Cpu.fp_*`), tests/ip_vr4300.rs holds this to it on
//   testdata/ip/vr4300_cp1_corpus.txt, and README.md says what the model
//   was held to.
//
//   The core holds the instruction in `ir` and general register `rt` in
//   `gpr` for as long as this is working. `start` for one cycle begins
//   an instruction; `done` is high for the one cycle in which its
//   effects are being written, and `fault` with it says the instruction
//   raised a floating-point exception instead and wrote nothing but
//   FCSR's cause field.
//
//   Three things are combinational and need no `start`: `rd_val`, what
//   MFC1, DMFC1 or CFC1 in `ir` reads; `st_word` and `st_long`, what
//   SWC1 or SDC1 in `ir` stores; and `cond`, FCSR's condition bit, for
//   the branches. `ld_we` writes what LWC1 or LDC1 in `ir` loaded.
//
//   The arithmetic is exact. Operands are unpacked to a sign, an
//   exponent and a 53-bit significand (a single's in the top 24 bits),
//   each operation leaves a 64-bit magnitude with an exponent and a
//   sticky bit, and one path normalises, rounds in the mode FCSR selects
//   and packs. A cycle each for: unpacking and classifying; aligning and
//   adding (two); normalising; rounding; writing. Multiply spends seven
//   clocks producing the product. Divide and square root produce a bit
//   a cycle. With the core's fetch and decode, against a memory that
//   answers at once, an instruction takes
//
//     3 clocks    MTC1, DMTC1, CTC1, MOV, ABS, NEG, a compare
//     4 or 5      a conversion (5 when it rounds to an integer or
//                 starts from one)
//     7           ADD, SUB
//     12          MUL
//     61 and 60   DIV and SQRT
//
//   in either precision, and MFC1, DMFC1, CFC1 and the branches 2, since
//   they never come here. tests/ip_vr4300.rs counts them.
//
//   What is the part's and not IEEE 754's — all of it measured on
//   consoles by n64-systemtest, and README.md says how that reaches
//   this file:
//
//     - a NaN with its top fraction bit clear, or a denormal, as an
//       operand is the unimplemented-operation exception;
//     - any other NaN as an operand is Invalid, and the result when that
//       is not enabled is 7FBFFFFF or 7FF7FFFF_FFFFFFFF;
//     - a result below the smallest normal number, judged before
//       rounding, is unimplemented unless FCSR.FS is set and neither
//       Underflow nor Inexact is enabled; then it is flushed to zero, or
//       to the smallest normal number if the rounding mode points away
//       from zero;
//     - a conversion to a word is unimplemented beyond 2^31, to a long
//       from 2^53, and from a long outside 55 bits;
//     - a compare takes denormals as numbers, and a NaN with its top
//       fraction bit set makes even the non-signalling compares Invalid;
//     - every operation but MOV clears the cause bits first;
//     - with Status.FR clear an operation ignores the low bit of `fs`
//       and not of `ft` or `fd`; MTC1, MFC1, LWC1 and SWC1 on an odd
//       register reach the upper half of the even one below it, and the
//       64-bit forms reach that even register; a result is always
//       written to all 64 bits, a single or a word with zeros above it.
//
// What it does not do
//   Nothing here is fast: one operation at a time, a bit a cycle where
//   that was the simple thing. The cycle counts are this unit's own and
//   are not the part's. FCR0 reads A00 and the other control registers
//   read zero.
module vr4300_fpu #(
    parameter SS_ENABLE = 0,
    parameter SS_SERIAL = 0
) (
    input  wire        clk,
    input  wire        rst_n,
    // Clock enable: low holds every flip-flop and register here, so the
    // core's `ce` pauses the operation in flight with its state preserved.
    // The register file keeps its single-write-port shape under it. This
    // unit's state is accessible through the save port while paused.
    input  wire        ce,

    input  wire [31:0] ir,
    input  wire [63:0] gpr,
    input  wire        fr,          // Status.FR

    input  wire        start,
    output wire        done,
    output wire        fault,

    input  wire        ld_we,       // LWC1 or LDC1 completes
    input  wire        ld_dword,
    input  wire [63:0] ld_data,

    output wire [63:0] rd_val,
    output wire [31:0] st_word,
    output wire [63:0] st_long,
    output wire        cond,

    // With ce low, words 0..31 hold the physical registers (independent
    // of Status.FR), 32..35 the control and work registers. The serial
    // format stops the core only between operations (`idle`), where the
    // work registers hold nothing the next operation reads: it keeps
    // their places in the words, reads them as zero and loads only the
    // control register's fields of word 32.
    input  wire [5:0]   ss_addr,
    input  wire         ss_we,
    input  wire [127:0] ss_wd,
    output wire [127:0] ss_rd,
    // No operation is in flight.
    output wire         idle
);
    localparam [3:0] F_IDLE  = 4'd0;
    localparam [3:0] F_ALIGN = 4'd1;
    localparam [3:0] F_ADD   = 4'd2;
    localparam [3:0] F_MUL   = 4'd3;
    localparam [3:0] F_DIV   = 4'd4;
    localparam [3:0] F_SQRT  = 4'd5;
    localparam [3:0] F_INT   = 4'd6;
    localparam [3:0] F_INT2  = 4'd7;
    localparam [3:0] F_NORM  = 4'd8;
    localparam [3:0] F_ROUND = 4'd9;
    localparam [3:0] F_DONE  = 4'd10;

    // FCSR's exceptions, in the order of its fields.
    localparam [5:0] X_NONE = 6'b000000;
    localparam [5:0] X_I    = 6'b000001;
    localparam [5:0] X_UI   = 6'b000011;
    localparam [5:0] X_OI   = 6'b000101;
    localparam [5:0] X_Z    = 6'b001000;
    localparam [5:0] X_V    = 6'b010000;
    localparam [5:0] X_E    = 6'b100000;

    wire [5:0] op = ir[31:26];
    wire [4:0] rs = ir[25:21];
    wire [4:0] ft = ir[20:16];
    wire [4:0] fs = ir[15:11];
    wire [4:0] fd = ir[10:6];
    wire [5:0] fn = ir[5:0];

    // -----------------------------------------------------------------
    // The registers.
    // -----------------------------------------------------------------
    reg [63:0] fgr [0:31];
    reg        c_fs;        // FCSR 24
    reg        c_c;         // FCSR 23
    reg [5:0]  c_cause;     // FCSR 17:12
    reg [4:0]  c_en;        // FCSR 11:7
    reg [4:0]  c_fl;        // FCSR 6:2
    reg [1:0]  c_rm;        // FCSR 1:0
    wire [31:0] fcsr = {7'd0, c_fs, c_c, 5'd0, c_cause, c_en, c_fl, c_rm};

    // Moves, loads and stores read the register selected by Status.FR
    // and the instruction, including the half preserved on a word write.
    wire        mem_op = (op != 6'd17);
    wire [4:0]  a_raw  = mem_op ? ft : fs;
    wire [4:0]  a_idx  = {a_raw[4:1], a_raw[0] & fr};
    wire        a_hi   = ~fr & a_raw[0];
    // Arithmetic always reads fs. Keep the load/store selection off
    // the register-to-classification and magnitude comparison paths.
    wire [63:0] ra     = fgr[{fs[4:1], fs[0] & fr}];
    wire [63:0] old    = fgr[a_idx];
    wire [63:0] rb     = fgr[ft];
    wire [31:0] a_word = a_hi ? old[63:32] : old[31:0];

    assign rd_val  = (rs == 5'd0) ? {{32{a_word[31]}}, a_word}
                   : (rs == 5'd1) ? old
                   : (fs == 5'd0) ? 64'h0000_0000_0000_0A00
                   : (fs == 5'd31) ? {32'd0, fcsr} : 64'd0;
    assign st_word = a_word;
    assign st_long = old;
    assign cond    = c_c;

    // -----------------------------------------------------------------
    // The operands, unpacked.
    // -----------------------------------------------------------------
    wire is_s = (rs == 5'd16);      // single; double otherwise

    wire        a_s   = is_s ? ra[31] : ra[63];
    wire [10:0] a_e   = is_s ? {3'd0, ra[30:23]} : ra[62:52];
    wire [51:0] a_f   = is_s ? {ra[22:0], 29'd0} : ra[51:0];
    wire        a_max = is_s ? (&ra[30:23]) : (&ra[62:52]);
    wire        a_ez  = (a_e == 11'd0);
    wire        a_fz  = (a_f == 52'd0);
    wire        a_inf = a_max & a_fz;
    wire        a_nan = a_max & ~a_fz;
    wire        a_loud = a_nan & a_f[51];
    wire        a_ref = (a_nan & ~a_f[51]) | (a_ez & ~a_fz);
    wire        a_zero = a_ez & a_fz;
    wire [52:0] a_m   = {1'b1, a_f};
    wire [12:0] a_x   = {2'd0, a_e} - (is_s ? 13'd127 : 13'd1023);

    wire        b_s   = is_s ? rb[31] : rb[63];
    wire [10:0] b_e   = is_s ? {3'd0, rb[30:23]} : rb[62:52];
    wire [51:0] b_f   = is_s ? {rb[22:0], 29'd0} : rb[51:0];
    wire        b_max = is_s ? (&rb[30:23]) : (&rb[62:52]);
    wire        b_ez  = (b_e == 11'd0);
    wire        b_fz  = (b_f == 52'd0);
    wire        b_inf = b_max & b_fz;
    wire        b_nan = b_max & ~b_fz;
    wire        b_loud = b_nan & b_f[51];
    wire        b_ref = (b_nan & ~b_f[51]) | (b_ez & ~b_fz);
    wire        b_zero = b_ez & b_fz;
    wire [52:0] b_m   = {1'b1, b_f};
    wire [12:0] b_x   = {2'd0, b_e} - (is_s ? 13'd127 : 13'd1023);

    // Magnitudes as the bits are: which is larger, and whether equal.
    wire [62:0] a_mag = {a_e, a_f};
    wire [62:0] b_mag = {b_e, b_f};
    wire        m_lt  = (a_mag < b_mag);
    wire        m_eq  = (a_mag == b_mag);
    // Only ADD and SUB exchange operands. The other operations
    // take their significands straight from the register file.
    wire        swap_xy = fn[5:1] == 5'd0 && m_lt;
    wire        m_z   = a_zero & b_zero;

    // The constants of a format, for a result of sign `s`.
    function [63:0] k_nan;
        input single;
        k_nan = single ? 64'h0000_0000_7FBF_FFFF : 64'h7FF7_FFFF_FFFF_FFFF;
    endfunction
    function [63:0] k_inf;
        input single;
        input s;
        k_inf = single ? {32'd0, s, 8'hFF, 23'd0} : {s, 11'h7FF, 52'd0};
    endfunction
    function [63:0] k_zero;
        input single;
        input s;
        k_zero = single ? {32'd0, s, 31'd0} : {s, 63'd0};
    endfunction

    // Whether to round away from zero.
    function round_up;
        input [1:0] rm;
        input       s;
        input       odd;
        input       half;
        input       sticky;
        case (rm)
            2'd0:    round_up = half & (sticky | odd);
            2'd1:    round_up = 1'b0;
            2'd2:    round_up = ~s & (half | sticky);
            default: round_up = s & (half | sticky);
        endcase
    endfunction

    // Signed comparison of two 13-bit exponents.
    function slt13;
        input [12:0] x;
        input [12:0] y;
        slt13 = (x[12] != y[12]) ? x[12] : (x < y);
    endfunction

    // -----------------------------------------------------------------
    // Working state.
    // -----------------------------------------------------------------
    reg [3:0]  state;
    reg        x_s;         // the first, or larger, operand
    reg [12:0] x_x;
    reg [52:0] x_m;
    reg        y_s;         // the second, or smaller
    reg [12:0] y_x;
    reg [52:0] y_m;
    reg [63:0] mag;         // the result's magnitude, and scratch
    reg        r_s;
    reg [12:0] r_x;         // the weight of mag[63], as a power of two
    reg        sticky;
    reg        t_s;         // the result is a single
    reg [55:0] sh;          // the multiplier, or the radicand
    reg [57:0] rem;
    reg [7:0]  low8;
    reg [5:0]  cnt;
    reg        i_word;      // a conversion to a word, not a long
    reg [1:0]  i_rm;

    // What F_DONE does.
    reg [63:0] k_res;
    reg [5:0]  k_flags;
    reg        k_apply;     // the cause bits are this operation's
    reg        k_wr;        // write `fd` unless it faults
    reg        k_cw;        // write the condition bit unless it faults
    reg        k_c;
    reg        k_ctc;       // CTC1: fault on what was just written

    wire in_done = (state == F_DONE);
    wire f_fault = k_ctc   ? ((c_cause & {1'b1, c_en}) != 6'd0)
                 : k_apply ? (k_flags[5] | ((k_flags[4:0] & c_en) != 5'd0))
                 :           1'b0;
    assign done  = in_done;
    assign fault = in_done & f_fault;

    // -----------------------------------------------------------------
    // The right shifter: aligning the smaller operand of a sum, and
    // bringing a number's integer part down to bit 1.
    // -----------------------------------------------------------------
    wire        sr_int = (state == F_INT);
    wire [63:0] sr_in  = sr_int ? {x_m, 11'd0} : {1'b0, y_m, 10'd0};
    wire [12:0] sr_n   = sr_int ? (13'd62 - x_x) : (x_x - y_x);
    wire        sr_far = (sr_n[12:6] != 7'd0);
    wire [127:0] sr_w  = {sr_in, 64'd0} >> sr_n[5:0];
    wire [63:0] sr_out = sr_far ? 64'd0 : sr_w[127:64];
    wire        sr_st  = sr_far ? 1'b1 : (sr_w[63:0] != 64'd0);

    // The sum or difference of magnitudes: the larger sits at 62:10.
    wire [63:0] add_big = {1'b0, x_m, 10'd0};
    wire [63:0] add_res = (x_s == y_s) ? (add_big + mag)
                                       : (add_big - mag - {63'd0, sticky});

    // Seven clocks. In the parallel format keep the eight-bit recurrence
    // so existing snapshots can resume between any two digits. In
    // the fast build use six nine-bit digits, with the products a
    // clock ahead of the accumulation. The first clock fills the
    // product registers. No register-to-register path then crosses
    // both a DSP multiplier and the accumulator carry chain.
    // The serial format stops between operations, so the product
    // registers are never part of a snapshot.
    localparam SERIAL = SS_ENABLE != 0 && SS_SERIAL != 0;
    localparam STAGE_MUL = SS_ENABLE == 0 || SERIAL;
    localparam DIGIT = STAGE_MUL ? 9 : 8;
    wire [DIGIT-1:0] mul_b = sh[DIGIT-1:0];
    wire [23+DIGIT:0] mul_p0 = x_m[23:0] * mul_b;
    wire [23+DIGIT:0] mul_p1 = x_m[47:24] * mul_b;
    wire [4+DIGIT:0] mul_p2 = x_m[52:48] * mul_b;
    // The outer products are disjoint. The upper starts at bit 48.
    wire [52+DIGIT:0] mul_p02 = {mul_p2, {(24-DIGIT){1'b0}}, mul_p0};
    reg [52+DIGIT:0] p02_q;
    reg [23+DIGIT:0] p1_q;
    wire save_wr = (SS_ENABLE != 0) && !ce && ss_we;
    always @(posedge clk) begin
        if (STAGE_MUL && ce && state == F_MUL) begin
            p02_q <= mul_p02;
            p1_q <= mul_p1;
        end
    end
    wire [52+DIGIT:0] outer_p = STAGE_MUL ? p02_q : mul_p02;
    wire [23+DIGIT:0] inner_p = STAGE_MUL ? p1_q : mul_p1;
    wire [53+DIGIT:0] mul_sum = {{DIGIT{1'b0}}, mag[53:0]} + {6'd0, inner_p, 24'd0}
                              + {1'b0, outer_p};
    // Before the last addition the accumulator has shifted right
    // 45 or 48 bits. Retain bits 105:48 in both cases.
    localparam EXTRA = STAGE_MUL ? 3 : 0;

    // A step of the divide.
    wire        div_ge  = (rem[53:0] >= {1'b0, y_m});
    wire [53:0] div_sub = rem[53:0] - {1'b0, y_m};
    wire [53:0] div_rem = div_ge ? {div_sub[52:0], 1'b0} : {rem[52:0], 1'b0};

    // A step of the square root: two bits of the radicand.
    wire [59:0] sq_t     = {rem, sh[53:52]};
    wire [59:0] sq_trial = {3'd0, mag[54:0], 2'b01};
    wire        sq_ge    = (sq_t >= sq_trial);
    wire [59:0] sq_sub   = sq_t - sq_trial;

    // Normalising: the leading one to bit 63, a power of two at a time.
    wire [63:0] n5 = (mag[63:32] == 32'd0) ? {mag[31:0], 32'd0} : mag;
    wire [63:0] n4 = (n5[63:48] == 16'd0) ? {n5[47:0], 16'd0} : n5;
    wire [63:0] n3 = (n4[63:56] == 8'd0)  ? {n4[55:0], 8'd0}  : n4;
    wire [63:0] n2 = (n3[63:60] == 4'd0)  ? {n3[59:0], 4'd0}  : n3;
    wire [63:0] n1 = (n2[63:62] == 2'd0)  ? {n2[61:0], 2'd0}  : n2;
    wire [63:0] n0 = (n1[63] == 1'b0)     ? {n1[62:0], 1'b0}  : n1;
    wire [5:0]  nlz = {(mag[63:32] == 32'd0), (n5[63:48] == 16'd0),
                       (n4[63:56] == 8'd0),   (n3[63:60] == 4'd0),
                       (n2[63:62] == 2'd0),   (n1[63] == 1'b0)};

    // Rounding a normalised magnitude to 24 or 53 bits.
    wire [52:0] rd_mant = t_s ? {mag[63:40], 29'd0} : mag[63:11];
    wire        rd_half = t_s ? mag[39] : mag[10];
    wire        rd_st   = sticky | (t_s ? (mag[38:0] != 39'd0) : (mag[9:0] != 10'd0));
    wire        rd_odd  = t_s ? mag[40] : mag[11];
    wire        rd_up   = round_up(c_rm, r_s, rd_odd, rd_half, rd_st);
    wire [53:0] rd_sum  = {1'b0, rd_mant} + (rd_up ? (t_s ? 54'd536870912 : 54'd1) : 54'd0);
    // Rounding carries only when every retained bit is set.
    // The low bits of the sum are already zero in that case.
    wire        rd_carry = rd_up && (&mag[63:40]) && (t_s || (&mag[39:11]));
    wire [12:0] rd_x     = r_x + {12'd0, rd_carry};
    wire [51:0] rd_frac  = rd_sum[51:0];
    wire [12:0] e_min   = t_s ? 13'h1F82 : 13'h1C02;       // -126, -1022
    wire [12:0] e_max   = t_s ? 13'd127  : 13'd1023;
    wire        rd_tiny = slt13(r_x, e_min);
    wire        rd_over = slt13(e_max, rd_x);
    wire        rd_toinf = (c_rm == 2'd0) | ((c_rm == 2'd2) & ~r_s)
                         | ((c_rm == 2'd3) & r_s);
    wire [12:0] bias0 = r_x + (t_s ? 13'd127 : 13'd1023);
    wire [12:0] bias1 = r_x + (t_s ? 13'd128 : 13'd1024);
    wire [12:0] rd_bias = rd_carry ? bias1 : bias0;
    wire [63:0] rd_pack = t_s ? {32'd0, r_s, rd_bias[7:0], rd_frac[51:29]}
                              : {r_s, rd_bias[10:0], rd_frac};
    wire [63:0] rd_big  = t_s ? {32'd0, r_s, 8'hFE, 23'h7FFFFF}
                              : {r_s, 11'h7FE, 52'hFFFFFFFFFFFFF};
    wire [63:0] rd_min  = t_s ? {32'd0, r_s, 8'h01, 23'd0} : {r_s, 11'h001, 52'd0};
    wire        rd_away = ((c_rm == 2'd2) & ~r_s) | ((c_rm == 2'd3) & r_s);

    // Rounding the integer the shifter left in `mag`: bit 0 is the half.
    wire        iv_up   = round_up(i_rm, r_s, mag[1], mag[0], sticky);
    wire [63:0] iv_mag  = {1'b0, mag[63:1]} + {63'd0, iv_up};
    wire        iv_over = i_word ? ((iv_mag[63:32] != 32'd0)
                                    | (iv_mag[31] & ((iv_mag[30:0] != 31'd0) | ~r_s)))
                                 : (iv_mag[63:53] != 11'd0);
    // -(m + up) = ~m + (1 - up). Fold the sign into the rounding
    // adder while checking the unsigned magnitude in parallel.
    wire [63:0] iv_bits = {1'b0, mag[63:1]} ^ {64{r_s}};
    wire [63:0] iv_val  = iv_bits + {63'd0, iv_up ^ r_s};

    // A word or a long as a magnitude, for the conversions from them.
    wire [63:0] in_int  = (rs == 5'd20) ? {{32{ra[31]}}, ra[31:0]} : ra;
    wire [63:0] in_abs  = in_int[63] ? (~in_int + 64'd1) : in_int;
    wire        in_wide = (rs == 5'd21) & (in_int[63:55] != 9'd0)
                        & (in_int[63:55] != 9'h1FF);

    // The compares.
    wire cmp_un = a_nan | b_nan;
    wire cmp_eq = ~cmp_un & m_eq & ((a_s == b_s) | m_z);
    wire cmp_lt = ~cmp_un & ~m_z
                & ((a_s & ~b_s) | (~a_s & ~b_s & m_lt) | (a_s & b_s & ~m_lt & ~m_eq));

    // What a move or a load writes: a word goes into the half that
    // Status.FR picks, and the other half stays. A load has mem_op
    // set. Select the data before ld_we arrives from the cache.
    // Only F_DONE writes a computed result.
    wire        mv_word = mem_op ? ~ld_dword : (rs == 5'd4);
    wire [63:0] mv_src  = mem_op ? ld_data : gpr;
    wire [63:0] mv_data = ~mv_word ? mv_src
                        : a_hi ? {mv_src[31:0], old[31:0]} : {old[63:32], mv_src[31:0]};
    wire        mv_we   = ld_we | (start & (state == F_IDLE) & ((rs == 5'd4) | (rs == 5'd5)));

    wire        res_we  = in_done & k_wr & ~f_fault;

    // One write port, so that the registers are a memory and not 2 048
    // flip-flops behind two 32-way multiplexers.
    wire        fgr_we = mv_we | res_we;
    wire [4:0]  fgr_wa = in_done ? fd : a_idx;
    wire [63:0] fgr_wd = in_done ? k_res : mv_data;
    wire save_fgr = save_wr && !ss_addr[5];
    wire [4:0] write_addr = save_fgr ? ss_addr[4:0] : fgr_wa;
    always @(posedge clk) begin
        if (save_fgr || (ce && fgr_we))
            fgr[write_addr] <= save_fgr ? ss_wd[63:0] : fgr_wd;
    end

    // Keep the operands, partial remainder and pending writeback as
    // well as FCSR. The save boundary can split a divide or square root.
    wire [19:0] csr_save = {c_fs, c_c, c_cause, c_en, c_fl, c_rm};
    wire [123:0] control = SERIAL ? {state, csr_save, 100'd0}
                         : {state, csr_save, x_s, x_x, x_m, r_s, r_x, sticky, t_s,
                            i_word, i_rm, cnt, low8};
    wire [122:0] operand = SERIAL ? 123'd0 : {y_s, y_x, y_m, sh};
    wire [121:0] partial = SERIAL ? 122'd0 : {mag, rem};
    wire [74:0] result = SERIAL ? 75'd0
                       : {k_res, k_flags, k_apply, k_wr, k_cw, k_c, k_ctc};
    assign ss_rd = (SS_ENABLE == 0) ? 128'd0
                 : !ss_addr[5] ? {64'd0, fgr[ss_addr[4:0]]}
                 : ss_addr == 6'd32 ? {4'd0, control}
                 : ss_addr == 6'd33 ? {5'd0, operand}
                 : ss_addr == 6'd34 ? {6'd0, partial}
                 : ss_addr == 6'd35 ? {53'd0, result}
                 : 128'd0;
    assign idle = (state == F_IDLE);

    // An operation that is finished the moment it is classified.
    task finish;
        input [5:0]  flags;
        input [63:0] value;
        begin
            k_flags <= flags;
            k_res   <= value;
            k_wr    <= 1'b1;
            state   <= F_DONE;
        end
    endtask

    wire sub_b_s = b_s ^ fn[0];     // the second operand's sign in a sum

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state   <= F_IDLE;
            c_fs    <= 1'b0;
            c_c     <= 1'b0;
            c_cause <= 6'd0;
            c_en    <= 5'd0;
            c_fl    <= 5'd0;
            c_rm    <= 2'd0;
            x_s     <= 1'b0;
            x_x     <= 13'd0;
            x_m     <= 53'd0;
            y_s     <= 1'b0;
            y_x     <= 13'd0;
            y_m     <= 53'd0;
            mag     <= 64'd0;
            r_s     <= 1'b0;
            r_x     <= 13'd0;
            sticky  <= 1'b0;
            t_s     <= 1'b0;
            sh      <= 56'd0;
            rem     <= 58'd0;
            low8    <= 8'd0;
            cnt     <= 6'd0;
            i_word  <= 1'b0;
            i_rm    <= 2'd0;
            k_res   <= 64'd0;
            k_flags <= 6'd0;
            k_apply <= 1'b0;
            k_wr    <= 1'b0;
            k_cw    <= 1'b0;
            k_c     <= 1'b0;
            k_ctc   <= 1'b0;
        end else if (save_wr && SERIAL) begin
            // Stopped between operations. Each one writes the work
            // registers it goes on to read, so only the control
            // register carries over.
            if (ss_addr == 6'd32)
                {c_fs, c_c, c_cause, c_en, c_fl, c_rm} <= ss_wd[119:100];
        end else if (save_wr) begin
            case (ss_addr)
                6'd32: {state, c_fs, c_c, c_cause, c_en, c_fl, c_rm,
                        x_s, x_x, x_m, r_s, r_x, sticky, t_s,
                        i_word, i_rm, cnt, low8} <= ss_wd[123:0];
                6'd33: {y_s, y_x, y_m, sh} <= ss_wd[122:0];
                6'd34: {mag, rem} <= ss_wd[121:0];
                6'd35: {k_res, k_flags, k_apply, k_wr, k_cw, k_c, k_ctc} <= ss_wd[74:0];
                default: ;
            endcase
        end else if (ce) begin
            case (state)
                F_IDLE: if (start) begin
                    // Start the scratch registers in parallel with the
                    // operand classification. Exceptional paths skip them.
                    x_m <= swap_xy ? b_m : a_m;
                    x_x <= swap_xy ? b_x : a_x;
                    y_m <= swap_xy ? a_m : b_m;
                    // Multiply consumes b. Square root wants the
                    // radicand in [1, 4) with an even exponent.
                    sh <= fn[1] ? {3'd0, b_m}
                        : a_x[0] ? {2'd0, a_m, 1'b0} : {3'd0, a_m};
                    mag <= rs[2] ? in_abs : fn[5] ? {a_m,11'd0} : 64'd0;
                    rem <= fn == 6'd3 ? {5'd0, a_m} : 58'd0;
                    k_flags <= X_NONE;
                    k_res   <= 64'd0;
                    k_apply <= 1'b1;
                    k_wr    <= 1'b0;
                    k_cw    <= 1'b0;
                    k_ctc   <= 1'b0;
                    sticky  <= 1'b0;
                    t_s     <= is_s;
                    state   <= F_DONE;
                    case (rs)
                        5'd4, 5'd5: k_apply <= 1'b0;        // MTC1, DMTC1
                        5'd6: begin                         // CTC1
                            k_apply <= 1'b0;
                            if (fs == 5'd31) begin
                                c_fs    <= gpr[24];
                                c_c     <= gpr[23];
                                c_cause <= gpr[17:12];
                                c_en    <= gpr[11:7];
                                c_fl    <= gpr[6:2];
                                c_rm    <= gpr[1:0];
                                k_ctc   <= 1'b1;
                            end
                        end
                        5'd20, 5'd21: begin                 // from a word or long
                            t_s <= (fn == 6'd32);
                            if ((fn != 6'd32 && fn != 6'd33) || in_wide) begin
                                k_flags <= X_E;
                            end else if (in_int == 64'd0) begin
                                k_wr <= 1'b1;
                            end else begin
                                r_s   <= in_int[63];
                                r_x   <= 13'd63;
                                state <= F_NORM;
                            end
                        end
                        5'd16, 5'd17: begin
                            if (fn == 6'd6) begin           // MOV
                                k_apply <= 1'b0;
                                k_res   <= ra;
                                k_wr    <= 1'b1;
                            end else if (fn[5:2] == 4'd0) begin
                                // ADD, SUB, MUL, DIV.
                                if (a_ref | b_ref) begin
                                    k_flags <= X_E;
                                end else if (a_nan | b_nan) begin
                                    finish(X_V, k_nan(is_s));
                                end else if (~fn[1]) begin
                                    if (a_inf & b_inf) begin
                                        if (a_s == sub_b_s) finish(X_NONE, k_inf(is_s, a_s));
                                        else                finish(X_V, k_nan(is_s));
                                    end else if (a_inf) begin
                                        finish(X_NONE, k_inf(is_s, a_s));
                                    end else if (b_inf) begin
                                        finish(X_NONE, k_inf(is_s, sub_b_s));
                                    end else if (a_zero & b_zero) begin
                                        finish(X_NONE, k_zero(is_s,
                                               (a_s == sub_b_s) ? a_s : (c_rm == 2'd3)));
                                    end else if (a_zero) begin
                                        finish(X_NONE, is_s ? {32'd0, sub_b_s, rb[30:0]}
                                                            : {sub_b_s, rb[62:0]});
                                    end else if (b_zero) begin
                                        finish(X_NONE, is_s ? {32'd0, ra[31:0]} : ra);
                                    end else begin
                                        x_s <= m_lt ? sub_b_s : a_s;
                                        y_s <= m_lt ? a_s : sub_b_s;
                                        y_x <= m_lt ? a_x : b_x;
                                        state <= F_ALIGN;
                                    end
                                end else if (~fn[0]) begin  // MUL
                                    if ((a_inf & b_zero) | (a_zero & b_inf)) begin
                                        finish(X_V, k_nan(is_s));
                                    end else if (a_inf | b_inf) begin
                                        finish(X_NONE, k_inf(is_s, a_s ^ b_s));
                                    end else if (a_zero | b_zero) begin
                                        finish(X_NONE, k_zero(is_s, a_s ^ b_s));
                                    end else begin
                                        low8  <= 8'd0;
                                        r_s   <= a_s ^ b_s;
                                        r_x   <= a_x + b_x + 13'd1;
                                        cnt   <= 6'd0;
                                        state <= F_MUL;
                                    end
                                end else begin              // DIV
                                    if ((a_inf & b_inf) | (a_zero & b_zero)) begin
                                        finish(X_V, k_nan(is_s));
                                    end else if (a_inf) begin
                                        finish(X_NONE, k_inf(is_s, a_s ^ b_s));
                                    end else if (b_inf | a_zero) begin
                                        finish(X_NONE, k_zero(is_s, a_s ^ b_s));
                                    end else if (b_zero) begin
                                        finish(X_Z, k_inf(is_s, a_s ^ b_s));
                                    end else begin
                                        r_s   <= a_s ^ b_s;
                                        r_x   <= a_x - b_x;
                                        cnt   <= 6'd0;
                                        state <= F_DIV;
                                    end
                                end
                            end else if (fn == 6'd4 || fn == 6'd5 || fn == 6'd7) begin
                                if (a_ref) begin
                                    k_flags <= X_E;
                                end else if (a_nan) begin
                                    finish(X_V, k_nan(is_s));
                                end else if (fn == 6'd5) begin              // ABS
                                    finish(X_NONE, is_s ? {32'd0, 1'b0, ra[30:0]}
                                                        : {1'b0, ra[62:0]});
                                end else if (fn == 6'd7) begin              // NEG
                                    finish(X_NONE, is_s ? {32'd0, ~ra[31], ra[30:0]}
                                                        : {~ra[63], ra[62:0]});
                                end else if (a_zero) begin                  // SQRT
                                    finish(X_NONE, k_zero(is_s, a_s));
                                end else if (a_s) begin
                                    finish(X_V, k_nan(is_s));
                                end else if (a_inf) begin
                                    finish(X_NONE, k_inf(is_s, 1'b0));
                                end else begin
                                    r_x   <= {a_x[12], a_x[12:1]};
                                    r_s   <= 1'b0;
                                    cnt   <= 6'd0;
                                    state <= F_SQRT;
                                end
                            end else if (fn[5:3] == 3'b001 || fn == 6'd36 || fn == 6'd37) begin
                                // To a word or a long.
                                i_word <= fn[5] ? ~fn[0] : fn[2];
                                i_rm   <= fn[5] ? c_rm : fn[1:0];
                                r_s    <= a_s;
                                if (a_ref | a_nan | a_inf) begin
                                    k_flags <= X_E;
                                end else if (a_zero) begin
                                    k_wr <= 1'b1;
                                end else if (~a_x[12] & (a_x[11:0] >= 12'd53)) begin
                                    k_flags <= X_E;
                                end else begin
                                    state <= F_INT;
                                end
                            end else if (fn == 6'd32 || fn == 6'd33) begin
                                // Between single and double.
                                t_s <= (fn == 6'd32);
                                if (is_s == (fn == 6'd32)) begin
                                    k_flags <= X_E;
                                end else if (a_ref) begin
                                    k_flags <= X_E;
                                end else if (a_nan) begin
                                    finish(X_V, k_nan(fn == 6'd32));
                                end else if (a_zero) begin
                                    finish(X_NONE, k_zero(fn == 6'd32, a_s));
                                end else if (a_inf) begin
                                    finish(X_NONE, k_inf(fn == 6'd32, a_s));
                                end else begin
                                    r_s   <= a_s;
                                    r_x   <= a_x;
                                    state <= F_ROUND;
                                end
                            end else if (fn[5:4] == 2'b11) begin
                                // The compares.
                                if (cmp_un & (fn[3] | a_loud | b_loud)) k_flags <= X_V;
                                k_cw <= 1'b1;
                                k_c  <= (fn[0] & cmp_un) | (fn[1] & cmp_eq) | (fn[2] & cmp_lt);
                            end else begin
                                k_flags <= X_E;
                            end
                        end
                        default: k_flags <= X_E;            // DCFC1, DCTC1, the rest
                    endcase
                end

                F_ALIGN: begin
                    mag    <= sr_out;
                    sticky <= sr_st;
                    state  <= F_ADD;
                end
                F_ADD: begin
                    mag   <= add_res;
                    r_s   <= x_s;
                    r_x   <= x_x + 13'd1;
                    state <= F_NORM;
                end

                F_MUL: begin
                    sh <= sh >> DIGIT;
                    cnt <= cnt + 6'd1;
                    if (!STAGE_MUL || cnt != 0) begin
                        // Fold the ninth dropped bit into the eighth.
                        // Only the zero test matters in the staged unit.
                        low8 <= {mul_sum[DIGIT-1:DIGIT-7], |mul_sum[DIGIT-8:0]};
                        if (cnt == 6'd6) begin
                            sticky <= sticky | (low8 != 8'd0) | (STAGE_MUL && |mul_sum[2:0]);
                            mag <= {mul_sum[57+EXTRA:EXTRA], 6'd0};
                            state <= F_NORM;
                        end else begin
                            sticky <= sticky | (low8 != 8'd0);
                            mag <= {10'd0, mul_sum[53+DIGIT:DIGIT]};
                        end
                    end
                end

                F_DIV: begin
                    rem[53:0] <= div_rem;
                    mag       <= {mag[62:0], div_ge};
                    cnt       <= cnt + 6'd1;
                    if (cnt == 6'd55) begin
                        mag    <= {mag[54:0], div_ge, 8'd0};
                        sticky <= (div_rem != 54'd0);
                        state  <= F_NORM;
                    end
                end

                F_SQRT: begin
                    rem <= sq_ge ? sq_sub[57:0] : sq_t[57:0];
                    sh  <= {sh[53:0], 2'b00};
                    mag <= {mag[62:0], sq_ge};
                    cnt <= cnt + 6'd1;
                    if (cnt == 6'd54) begin
                        mag    <= {mag[53:0], sq_ge, 9'd0};
                        sticky <= sq_ge ? (sq_sub != 60'd0) : (sq_t != 60'd0);
                        state  <= F_NORM;
                    end
                end

                F_INT: begin
                    mag    <= sr_out;
                    sticky <= sr_st;
                    state  <= F_INT2;
                end
                F_INT2: begin
                    if (iv_over) begin
                        k_flags <= X_E;
                    end else begin
                        k_flags <= (mag[0] | sticky) ? X_I : X_NONE;
                        k_res   <= i_word ? {32'd0, iv_val[31:0]} : iv_val;
                        k_wr    <= 1'b1;
                    end
                    state <= F_DONE;
                end

                F_NORM: begin
                    if (mag == 64'd0) begin
                        // Only a difference can be nothing at all.
                        finish(X_NONE, k_zero(t_s, c_rm == 2'd3));
                    end else begin
                        mag   <= n0;
                        r_x   <= r_x - {7'd0, nlz};
                        state <= F_ROUND;
                    end
                end

                F_ROUND: begin
                    k_wr  <= 1'b1;
                    state <= F_DONE;
                    if (rd_tiny) begin
                        if (~c_fs | c_en[1] | c_en[0]) begin
                            k_flags <= X_E;
                        end else begin
                            k_flags <= X_UI;
                            k_res   <= rd_away ? rd_min : k_zero(t_s, r_s);
                        end
                    end else if (rd_over) begin
                        k_flags <= X_OI;
                        k_res   <= rd_toinf ? k_inf(t_s, r_s) : rd_big;
                    end else begin
                        k_flags <= (rd_half | rd_st) ? X_I : X_NONE;
                        k_res   <= rd_pack;
                    end
                end

                F_DONE: begin
                    if (k_apply) begin
                        c_cause <= k_flags;
                        if (~f_fault) c_fl <= c_fl | k_flags[4:0];
                    end
                    if (k_cw & ~f_fault) c_c <= k_c;
                    state <= F_IDLE;
                end

                default: state <= F_IDLE;
            endcase
        end
    end
endmodule
