// n64_rdp — the Nintendo 64's rasteriser, as far as it is built.
//
// What is here: the DP registers and the transfer they start; the fetch
// of a command list from RDRAM and the decode of every command's length;
// the attribute commands this stage uses; the edge walker with scissor
// and coverage; fill mode; TMEM, its three loads and the tile
// descriptors; copy mode from a 16-bit texel to a 16-bit image; and
// 1-cycle mode for a flat, a shaded or a textured primitive — shade
// and the texture's coordinates interpolated over a triangle, the
// perspective division, a tile's shift, clamp, mirror and mask, a texel
// of any format the model has, point sampled or filtered, the colour
// combiner over SHADE, TEX0 and its register inputs, the blender's
// first input passed through — written to 16- and 32-bit images with
// the ninth bits, in bursts.
//
// What is not, and README.md lists it: level of detail, TEX1, depth,
// blending, the Z-buffer, image read, 2-cycle mode's first cycle, XBUS,
// an 8-bit image outside fill mode.
//
// The specification is the executor's RDP, tests/n64/rdp.rs, rule for
// rule; where each rule was read, and which of them a console's
// framebuffers hold, is said there and in docs/n64.md section 10.
//
// How it goes. One primitive is in flight at a time. A scanline is
// walked a subline a clock. A triangle's attributes are then brought to
// the line's first pixel by one datapath stepped over them, a clock an
// attribute and one more, its three products in DSP48E1s. The
// line is drawn in pieces of up to sixteen pixels: a piece's pixels go
// down the pixel pipeline one a clock into a small buffer, and the
// buffer goes out as bursts that never cross a 512-word row
// (docs/n64.md 3.3). Fill mode goes round the pipeline, straight to the
// bursts.
//
// The pixel pipeline, a stage a clock:
//   0  the pixel offered: its X, and its eight samples against the
//      line's four sublines
//   1  coverage counted; SHADE corrected to the first covered sample and
//      clamped
//   2  the combiner's four inputs chosen, A - B formed
//   3  (A - B) * C + D with its half: a DSP48E1 a channel
//   4  clamp, alpha compare, the blender's first input; into the buffer
//
// A pixel whose combiner reads the texture goes down the texture's
// pipeline first, which is described where it is, and enters this one
// at stage 0 when its texel is two clocks from stage 2.

// One channel of shade: its coefficients as a triangle gives them, its
// value at the pixel in stage 1, and SHADE as the combiner sees it.
//
// Only what reaches the nine bits from bit 16 is kept: the value's low
// 25 bits, DE and DY's low 27 (a quarter of each is taken), and all of
// DX, whose upper 24 bits are multiplied.
module n64_rdp_shade (
    input  wire        clk,
    // Sixteen bits of a coefficient word, and which of the eight words.
    input  wire        ld,
    input  wire [2:0]  ld_i,
    input  wire [15:0] ld_d,
    output reg  [24:0] start,
    output reg  [31:0] dx,
    output reg  [26:0] de,
    output reg  [26:0] dy,
    // The value at a line's first pixel, bits 24:5, and a step along X.
    input  wire        v_we,
    input  wire [19:0] v_d,
    input  wire        step,
    // The first covered sample, in quarters across and down.
    input  wire [1:0]  off_x,
    input  wire [1:0]  off_y,
    output wire [7:0]  shade
);
    reg [19:0] v;
    always @(posedge clk) begin
        if (ld) begin
            case (ld_i)
                3'd0: start[24:16] <= ld_d[8:0];
                3'd1: dx[31:16]    <= ld_d;
                3'd2: start[15:0]  <= ld_d;
                3'd3: dx[15:0]     <= ld_d;
                3'd4: de[26:16]    <= ld_d[10:0];
                3'd5: dy[26:16]    <= ld_d[10:0];
                3'd6: de[15:0]     <= ld_d;
                3'd7: dy[15:0]     <= ld_d;
            endcase
        end
        if (v_we)
            v <= v_d;
        else if (step)
            v <= v + dx[24:5];
    end
    // The value plus a quarter of DX for each quarter across and of DY
    // for each down, the sum's two low bits dropped.
    wire [26:0] corr = (off_x[0] ? dx[26:0] : 27'd0) + (off_x[1] ? {dx[25:0], 1'b0} : 27'd0)
                     + (off_y[0] ? dy : 27'd0) + (off_y[1] ? {dy[25:0], 1'b0} : 27'd0);
    wire [24:0] at   = {v, 5'd0} + corr[26:2];
    wire [8:0]  nine = at[24:16];
    assign shade = !nine[8] ? nine[7:0] : !nine[7] ? 8'hFF : 8'h00;
endmodule

// One channel of the colour combiner: its four inputs chosen, then
// (A - B) * C + D * 256 + 128 in a DSP48E1 — the difference and the
// other two in its input registers, the sum in its P — of which the nine
// bits from bit 8 are the result. ALPHA is the fourth channel, whose
// selects are three bits and mean other things.
module n64_rdp_comb #(
    parameter ALPHA = 0
) (
    input  wire       clk,
    input  wire [3:0] sel_a,
    input  wire [3:0] sel_b,
    input  wire [4:0] sel_c,
    input  wire [2:0] sel_d,
    // This channel of each colour, and the alphas.
    input  wire [7:0] prim,
    input  wire [7:0] env,
    input  wire [7:0] shade,
    input  wire [7:0] tex,
    input  wire [7:0] tex_a,
    input  wire [7:0] key_c,
    input  wire [7:0] key_s,
    input  wire [7:0] prim_a,
    input  wire [7:0] env_a,
    input  wire [7:0] shade_a,
    input  wire [7:0] prim_lod,
    input  wire [8:0] k4,
    input  wire [8:0] k5,
    output wire [8:0] nine
);
    // Inputs as ten-bit two's complement: 0 to 256, or a signed K.
    reg [9:0] in_a, in_b, in_c, in_d;
    wire [9:0] k4_s = {k4[8], k4};
    wire [9:0] k5_s = {k5[8], k5};
    always @(*) begin
        in_a = 10'd0;
        in_b = 10'd0;
        in_c = 10'd0;
        in_d = 10'd0;
        if (ALPHA != 0) begin
            case (sel_a[2:0])
                3'd1: in_a = {2'd0, tex_a};
                3'd3: in_a = {2'd0, prim};
                3'd4: in_a = {2'd0, shade};
                3'd5: in_a = {2'd0, env};
                3'd6: in_a = 10'd256;
                default: in_a = 10'd0;
            endcase
            case (sel_b[2:0])
                3'd1: in_b = {2'd0, tex_a};
                3'd3: in_b = {2'd0, prim};
                3'd4: in_b = {2'd0, shade};
                3'd5: in_b = {2'd0, env};
                3'd6: in_b = 10'd256;
                default: in_b = 10'd0;
            endcase
            case (sel_c[2:0])
                3'd1: in_c = {2'd0, tex_a};
                3'd3: in_c = {2'd0, prim};
                3'd4: in_c = {2'd0, shade};
                3'd5: in_c = {2'd0, env};
                3'd6: in_c = {2'd0, prim_lod};
                default: in_c = 10'd0;
            endcase
            case (sel_d)
                3'd1: in_d = {2'd0, tex_a};
                3'd3: in_d = {2'd0, prim};
                3'd4: in_d = {2'd0, shade};
                3'd5: in_d = {2'd0, env};
                3'd6: in_d = 10'd256;
                default: in_d = 10'd0;
            endcase
        end else begin
            case (sel_a)
                4'd1: in_a = {2'd0, tex};
                4'd3: in_a = {2'd0, prim};
                4'd4: in_a = {2'd0, shade};
                4'd5: in_a = {2'd0, env};
                4'd6: in_a = 10'd256;
                default: in_a = 10'd0;
            endcase
            case (sel_b)
                4'd1: in_b = {2'd0, tex};
                4'd3: in_b = {2'd0, prim};
                4'd4: in_b = {2'd0, shade};
                4'd5: in_b = {2'd0, env};
                4'd6: in_b = {2'd0, key_c};
                4'd7: in_b = k4_s;
                default: in_b = 10'd0;
            endcase
            case (sel_c)
                5'd1:  in_c = {2'd0, tex};
                5'd3:  in_c = {2'd0, prim};
                5'd4:  in_c = {2'd0, shade};
                5'd5:  in_c = {2'd0, env};
                5'd6:  in_c = {2'd0, key_s};
                5'd8:  in_c = {2'd0, tex_a};
                5'd10: in_c = {2'd0, prim_a};
                5'd11: in_c = {2'd0, shade_a};
                5'd12: in_c = {2'd0, env_a};
                5'd14: in_c = {2'd0, prim_lod};
                5'd15: in_c = k5_s;
                default: in_c = 10'd0;
            endcase
            case (sel_d)
                3'd1: in_d = {2'd0, tex};
                3'd3: in_d = {2'd0, prim};
                3'd4: in_d = {2'd0, shade};
                3'd5: in_d = {2'd0, env};
                3'd6: in_d = 10'd256;
                default: in_d = 10'd0;
            endcase
        end
    end

    reg  signed [10:0] ab;
    reg  signed [9:0]  cc;
    reg  signed [9:0]  dd;
    reg  signed [16:0] p;
    wire signed [20:0] prod = ab * cc;
    wire signed [20:0] sum  = prod + $signed({dd, 8'd128});
    always @(posedge clk) begin
        ab <= {in_a[9], in_a} - {in_b[9], in_b};
        cc <= in_c;
        dd <= in_d;
        p  <= sum[16:0];
    end
    assign nine = p[16:8];
endmodule

// One of a triangle's texture attributes — S, T or W — as the command
// gives it, and its value at the pixel in hand. All 32 bits count: the
// upper sixteen of the value are the coordinate, s10.5.
module n64_rdp_tattr (
    input  wire        clk,
    input  wire        ld,
    input  wire [2:0]  ld_i,
    input  wire [15:0] ld_d,
    output reg  [31:0] start,
    output reg  [31:0] dx,
    output reg  [31:0] de,
    output reg  [31:0] dy,
    // The value at a line's first pixel, bits 31:5, and a step along X.
    input  wire        v_we,
    input  wire [26:0] v_d,
    input  wire        step,
    output wire [15:0] at
);
    reg [26:0] v;
    always @(posedge clk) begin
        if (ld) begin
            case (ld_i)
                3'd0: start[31:16] <= ld_d;
                3'd1: dx[31:16]    <= ld_d;
                3'd2: start[15:0]  <= ld_d;
                3'd3: dx[15:0]     <= ld_d;
                3'd4: de[31:16]    <= ld_d;
                3'd5: dy[31:16]    <= ld_d;
                3'd6: de[15:0]     <= ld_d;
                3'd7: dy[15:0]     <= ld_d;
            endcase
        end
        if (v_we)
            v <= v_d;
        else if (step)
            v <= v + dx[31:5];
    end
    assign at = v[26:11];
endmodule

// One texture coordinate as a tile sees it: shifted as the tile says and
// made relative to the tile's corner; then, when the tile clamps, held
// between its two corners, where it has no fraction. The texel is the
// low sixteen bits of a signed index — all that the mirror and the mask
// can reach — and the fraction is the filter's five bits.
//
// The coordinate is s10.5 in sixteen bits, sign extended; copy mode's
// runs to 23 and is not clamped, and of that only what reaches the
// sixteen bits of the texel is right.
module n64_rdp_axis (
    input  wire signed [22:0] coord,
    input  wire [3:0]  shift,       // 0 to 10 right, 11 to 15 left by 16 less it
    input  wire [11:0] low,         // the tile's corners, u10.2
    input  wire [11:0] high,
    input  wire        clamp,
    output wire [15:0] texel,
    output wire [4:0]  frac
);
    wire [4:0]         left    = 5'd16 - {1'b0, shift};
    wire signed [27:0] wide    = coord;
    wire signed [27:0] shifted = shift <= 4'd10 ? wide >>> shift : wide << left[2:0];
    wire [21:0]        rel     = shifted[21:0] - {7'd0, low, 3'd0};
    wire [12:0]        max     = {1'b0, high} - {1'b0, low};
    wire               under   = rel[21];
    wire               over    = !under && (max[12] || rel[21:3] >= {7'd0, max[11:0]});
    wire [9:0]         top     = max[12] ? 10'd0 : max[11:2];
    assign texel = !clamp ? rel[20:5] : under ? 16'd0 : over ? {6'd0, top} : rel[20:5];
    assign frac  = clamp && (under || over) ? 5'd0 : rel[4:0];
endmodule

// A texel index inside its tile: mirrored, then masked.
module n64_rdp_wrap (
    input  wire [15:0] whole,
    input  wire        mirror,
    input  wire [3:0]  mask,        // bits kept; none keeps all
    output wire [9:0]  texel
);
    wire [15:0]        bit_m   = whole >> mask;
    wire [15:0]        turned  = (mirror && bit_m[0]) ? ~whole : whole;
    wire [15:0]        keep    = (16'd1 << mask) - 16'd1;
    wire [15:0]        kept    = mask == 4'd0 ? whole : (turned & keep);
    assign texel = kept[9:0];
endmodule

// One channel of the texture filter. A filtered pixel's four texels
// come one a clock, the corner the fractions are nearest first: the
// second and third are that corner's two neighbours, each weighted by
// its fraction of thirty-two, and the fourth is the far corner, which
// only the mean of four reads. Point sampled, a texel is the result.
//
// The product is made outside, of the neighbour less the first texel
// with 256 added so that it is never below nothing; the 256 fractions
// too many are taken off here.
module n64_rdp_filt1 (
    input  wire        clk,
    input  wire        v,
    input  wire        filt,
    input  wire [1:0]  slot,
    input  wire [5:0]  wt,
    input  wire        mid,
    input  wire [7:0]  t,
    output wire [9:0]  d,
    input  wire [13:0] prod,
    output reg  [7:0]  out
);
    reg  [7:0]  base;
    reg  [13:0] acc;
    reg  [9:0]  sum;
    assign d = {2'b01, t} - {2'b00, base};
    wire [13:0] acc_n = (slot == 2'd1 ? {1'b0, base, 5'd16} : acc) + prod - {wt, 8'd0};
    wire [9:0]  sum_n = sum + {2'd0, t};
    wire [9:0]  mean  = sum_n + 10'd2;
    always @(posedge clk) begin
        if (v) begin
            if (!filt) begin
                out <= t;
            end else begin
                case (slot)
                    2'd0: begin
                        base <= t;
                        sum  <= {2'd0, t};
                    end
                    2'd3: out <= mid ? mean[9:2] : acc[12:5];
                    default: begin
                        acc <= acc_n;
                        sum <= sum_n;
                    end
                endcase
            end
        end
    end
endmodule

// The filter's four channels, two to a multiplier: the two differences
// fourteen bits apart in one operand, which a product of ten bits by
// six — 511 by 32 at most — does not cross.
module n64_rdp_filt (
    input  wire        clk,
    input  wire        v,
    input  wire        filt,
    input  wire [1:0]  slot,
    input  wire [5:0]  wt,
    input  wire        mid,
    input  wire [31:0] t,
    output wire [31:0] out
);
    wire [39:0] d;
    wire [23:0] pair0 = {d[9:0], 4'd0, d[19:10]};
    wire [23:0] pair1 = {d[29:20], 4'd0, d[39:30]};
    wire [29:0] prod0 = pair0 * wt;
    wire [29:0] prod1 = pair1 * wt;
    wire [55:0] prod  = {prod1[13:0], prod1[27:14], prod0[13:0], prod0[27:14]};
    genvar c;
    generate
        for (c = 0; c < 4; c = c + 1) begin : g_ch
            n64_rdp_filt1 u_ch (
                .clk  (clk),
                .v    (v),
                .filt (filt),
                .slot (slot),
                .wt   (wt),
                .mid  (mid),
                .t    (t[8 * c +: 8]),
                .d    (d[10 * c +: 10]),
                .prod (prod[14 * c +: 14]),
                .out  (out[8 * c +: 8])
            );
        end
    endgenerate
endmodule

module n64_rdp (
    input  wire        clk,
    input  wire        rst_n,

    // The processor's register port: 0410_0000, eight registers, repeating.
    input  wire        reg_req,
    input  wire        reg_we,
    input  wire [19:2] reg_addr,
    input  wire [31:0] reg_wdata,
    output reg         reg_ready,
    output reg  [31:0] reg_rdata,
    output reg         irq,
    // MI_MODE bit 11 clears the flag: a pulse from n64_mi.
    input  wire        dp_clear,

    // The same registers as the RSP's COP0 8 to 15.
    input  wire        dp_req,
    input  wire        dp_we,
    input  wire [2:0]  dp_addr,
    input  wire [31:0] dp_wdata,
    output reg         dp_ready,
    output reg  [31:0] dp_rdata,

    // The console's RDRAM port.
    output wire        cmd_valid,
    input  wire        cmd_ready,
    output wire        cmd_we,
    output wire [21:0] cmd_addr,
    output wire [3:0]  cmd_len,
    output wire        wr_valid,
    input  wire        wr_ready,
    output wire [17:0] wr_data,
    output wire [1:0]  wr_be,
    input  wire        rd_valid,
    input  wire [17:0] rd_data,
    input  wire        rd_last,

    // High while a list is being fetched or drawn, for a testbench.
    output wire        busy
);
    localparam [4:0] S_IDLE  = 5'd0;
    localparam [4:0] S_FREQ  = 5'd1;
    localparam [4:0] S_FDAT  = 5'd2;
    localparam [4:0] S_DEC   = 5'd3;
    localparam [4:0] S_EXEC  = 5'd4;
    localparam [4:0] S_INIT  = 5'd5;
    localparam [4:0] S_WALK  = 5'd6;
    localparam [4:0] S_SPAN0 = 5'd7;
    localparam [4:0] S_SPAN1 = 5'd8;
    localparam [4:0] S_ATTR  = 5'd9;
    localparam [4:0] S_CHUNK = 5'd10;
    localparam [4:0] S_PIX   = 5'd11;
    localparam [4:0] S_BREQ  = 5'd12;
    localparam [4:0] S_BDAT  = 5'd13;
    localparam [4:0] S_LD0   = 5'd14;
    localparam [4:0] S_LD1   = 5'd15;
    localparam [4:0] S_LRQ   = 5'd16;
    localparam [4:0] S_LRD   = 5'd17;
    localparam [4:0] S_LWR   = 5'd18;
    localparam [4:0] S_LADV  = 5'd19;
    localparam [4:0] S_LTL   = 5'd20;

    reg [4:0] state;

    // ---- the DP registers ----------------------------------------------------
    reg [23:3] r_start, r_end, r_cur;
    reg        xbus, freeze, flush, pipe_busy, start_pend;

    wire        cpu_act = reg_req & ~reg_ready;
    wire        rsp_act = dp_req & ~dp_ready & ~cpu_act;
    wire        act     = cpu_act | rsp_act;
    wire        a_we    = cpu_act ? reg_we : dp_we;
    wire [2:0]  a_addr  = cpu_act ? reg_addr[4:2] : dp_addr;
    wire [31:0] a_wd    = cpu_act ? reg_wdata : dp_wdata;

    // CBUF_READY always; GCLK is PIPE_BUSY here, nothing stalls it.
    wire [31:0] status = {21'd0, start_pend, 2'b00, 1'b1, 1'b0, pipe_busy,
                          1'b0, pipe_busy, flush, freeze, xbus};
    reg  [31:0] rd_mux;
    always @(*) begin
        case (a_addr)
            3'd0:    rd_mux = {8'd0, r_start, 3'd0};
            3'd1:    rd_mux = {8'd0, r_end, 3'd0};
            3'd2:    rd_mux = {8'd0, r_cur, 3'd0};
            3'd3:    rd_mux = status;
            default: rd_mux = 32'd0;
        endcase
    end

    // ---- the command in hand ---------------------------------------------------
    reg [1:0]  rcnt;
    reg [63:0] word;
    reg [4:0]  have;
    reg [61:0] w0;

    function [4:0] need;
        input [5:0] op;
        begin
            if (op[5:3] == 3'b001)
                need = 5'd4 + {op[2], 3'd0} + {op[1], 3'd0} + {op[0], 1'b0};
            else if (op == 6'h24 || op == 6'h25)
                need = 5'd2;
            else
                need = 5'd1;
        end
    endfunction

    wire [5:0] op_now  = (have == 5'd0) ? word[61:56] : w0[61:56];
    wire       whole   = (have + 5'd1) == need(op_now);
    wire [61:0] c      = w0;
    wire [5:0]  op     = w0[61:56];

    // ---- attributes ------------------------------------------------------------
    reg [1:0]  om_cyc, om_p, om_cvg;
    reg        om_aa, om_ac, om_ad, om_tlut, om_ia, om_persp, om_filt, om_mid;
    reg [3:0]  cc_a, cc_b;
    reg [4:0]  cc_c;
    reg [2:0]  cc_d, ca_a, ca_b, ca_c, ca_d;
    reg [11:0] sc_xh, sc_yh, sc_xl, sc_yl;
    reg        sc_field, sc_odd;
    reg [31:0] fill, blend, prim, env;
    reg [23:0] fog, key_center, key_scale;
    reg [7:0]  prim_lod;
    reg [8:0]  k4, k5;
    reg [1:0]  img_size;
    reg [10:0] img_width;
    reg [23:0] img_addr;
    reg [1:0]  tex_size;
    reg [10:0] tex_width;
    reg [23:0] tex_addr;

    // The eight tile descriptors, in two memories because two commands
    // write them: SET_TILE's fields, and the extent that SET_TILE_SIZE
    // and every load leave. A primitive's tile is copied out when it
    // starts.
    reg [46:0] tile_a [0:7];
    reg [47:0] tile_b [0:7];
    wire [2:0]  tix    = op == 6'h36 ? 3'd0 : op[5:3] == 3'b001 ? c[50:48] : c[26:24];
    wire [46:0] ta_now = tile_a[tix];
    wire [47:0] tb_now = tile_b[tix];
    always @(posedge clk) begin
        if (state == S_EXEC && op == 6'h35)
            tile_a[c[26:24]] <= {c[55:51], c[49:32], c[23:0]};
    end
    always @(posedge clk) begin
        if (state == S_EXEC && (op == 6'h30 || op == 6'h32 || op == 6'h33 || op == 6'h34))
            tile_b[c[26:24]] <= {c[55:44], c[43:32], c[23:12], c[11:0]};
    end
    reg [46:0] ta;
    reg [47:0] tb;
    wire [2:0]  t_fmt     = ta[46:44];
    wire [1:0]  t_size    = ta[43:42];
    wire [8:0]  t_line    = ta[41:33];
    wire [8:0]  t_tmem    = ta[32:24];
    wire [3:0]  t_pal     = ta[23:20];
    wire        t_clamp_t = ta[19];
    wire        t_mir_t   = ta[18];
    wire [3:0]  t_mask_t  = ta[17:14];
    wire [3:0]  t_shift_t = ta[13:10];
    wire        t_clamp_s = ta[9];
    wire        t_mir_s   = ta[8];
    wire [3:0]  t_mask_s  = ta[7:4];
    wire [3:0]  t_shift_s = ta[3:0];
    wire [11:0] t_sl      = tb[47:36];
    wire [11:0] t_tl      = tb[35:24];
    wire [11:0] t_sh      = tb[23:12];
    wire [11:0] t_th      = tb[11:0];

    // A rectangle's texture coordinates: S, T, DsDx, DtDy; whether it is
    // flipped; its upper-left pixel.
    reg [63:0] r_st;
    reg        r_flip;
    reg [9:0]  r_x0, r_y0;

    // ---- the primitive ---------------------------------------------------------
    reg        e_lm, p_shade, p_tex, p_rect;
    reg [13:0] e_yh, e_ym, e_yl;
    reg [27:0] e_xh, e_xm, e_xl;
    reg [29:0] e_dxh, e_dxm, e_dxl;

    function [7:0] pick;
        input [31:0] colour;
        input [1:0]  which;
        begin
            case (which)
                2'd0: pick = colour[31:24];
                2'd1: pick = colour[23:16];
                2'd2: pick = colour[15:8];
                default: pick = colour[7:0];
            endcase
        end
    endfunction

    // ---- the edge walker -------------------------------------------------------
    reg [27:0] major, minor, dq_major, dq_minor;
    reg [13:0] k;
    reg [12:0] sp_l0, sp_l1, sp_l2, sp_l3, sp_r0, sp_r1, sp_r2, sp_r3;
    reg [3:0]  sp_v;
    reg        all_under, all_over;
    reg [9:0]  sp_y;
    // For a triangle's attributes: how many lines below YH's this one is,
    // and the major edge on the subline they are taken at — the line's
    // last when the edge leans into the primitive, else its first.
    reg [11:0] sp_ln;
    reg [27:0] mx;
    wire       lean_out = e_dxh[29] != e_lm;

    function lt14;                       // signed a < b
        input [13:0] a;
        input [13:0] b;
        begin
            lt14 = {~a[13], a[12:0]} < {~b[13], b[12:0]};
        end
    endfunction

    wire [13:0] sy_h    = {2'd0, sc_yh};
    wire [13:0] sy_l    = {2'd0, sc_yl};
    wire [13:0] y_first = lt14(e_yh, sy_h) ? sy_h : e_yh;
    wire [13:0] y_end   = lt14(e_yl, sy_l) ? e_yl : sy_l;
    wire        walking = lt14(k, y_end) || k[1:0] != 2'd0;

    wire        at_ym    = k == e_ym;
    wire [27:0] minor_e  = at_ym ? {e_xl[27:1], 1'b0} : minor;
    wire [27:0] dq_min_e = at_ym ? {e_dxl[29:3], 1'b0} : dq_minor;
    wire [27:0] x_l      = e_lm ? major : minor_e;
    wire [27:0] x_r      = e_lm ? minor_e : major;
    wire        crossed  = lt14(x_r[27:14], x_l[27:14]);

    // An edge in eighths of a pixel with the last bit sticky, clipped.
    wire [12:0] clip_l = {sc_xh, 1'b0};
    wire [12:0] clip_r = {sc_xl, 1'b0};
    wire [14:0] l8     = {x_l[27:14], |x_l[13:1]};
    wire [14:0] r8     = {x_r[27:14], |x_r[13:1]};
    wire        l_und  = l8[14] || (!l8[13] && l8[12:0] < clip_l);
    wire        r_und  = r8[14] || (!r8[13] && r8[12:0] < clip_l);
    wire        l_ovr  = !l8[14] && (l8[13] || l8[12:0] >= clip_r);
    wire        r_ovr  = !r8[14] && (r8[13] || r8[12:0] >= clip_r);
    wire [12:0] l_low  = l_und ? clip_l : l8[12:0];
    wire [12:0] r_low  = r_und ? clip_l : r8[12:0];
    wire        l_top  = l_und ? clip_l >= clip_r : l_ovr;
    wire        r_top  = r_und ? clip_l >= clip_r : r_ovr;
    wire [12:0] l_clip = l_top ? clip_r : l_low;
    wire [12:0] r_clip = r_top ? clip_r : r_low;

    wire        v_now  = !lt14(k, y_first) && lt14(k, y_end) && !crossed;
    wire        und_n  = ((k[1:0] == 2'd0) | all_under) & l_und & r_und;
    wire        ovr_n  = ((k[1:0] == 2'd0) | all_over) & l_ovr & r_ovr;
    wire [2:0]  v_prev = (k[1:0] == 2'd0) ? 3'd0 : sp_v[2:0];
    wire        field_ok = !sc_field || (k[2] == sc_odd);
    wire        line_ok  = (k[1:0] == 2'd3) && (v_now || v_prev != 3'd0) && !und_n && !ovr_n && field_ok;

    // ---- a line: its bounds, its address, its words ----------------------------
    reg [9:0]  lx, rx;
    reg [20:0] yw;
    reg [22:0] wa;
    reg [11:0] nleft, j;
    reg [10:0] pleft;
    reg [4:0]  bcnt;
    reg        s_odd, e_even;
    reg [1:0]  rb;

    function [9:0] min10;
        input [9:0] a;
        input [9:0] b;
        begin
            min10 = a < b ? a : b;
        end
    endfunction
    function [9:0] max10;
        input [9:0] a;
        input [9:0] b;
        begin
            max10 = a > b ? a : b;
        end
    endfunction

    wire [9:0] lx_n = min10(min10(sp_v[0] ? sp_l0[12:3] : 10'h3FF, sp_v[1] ? sp_l1[12:3] : 10'h3FF),
                            min10(sp_v[2] ? sp_l2[12:3] : 10'h3FF, sp_v[3] ? sp_l3[12:3] : 10'h3FF));
    wire [9:0] rx_n = max10(max10(sp_v[0] ? sp_r0[12:3] : 10'h000, sp_v[1] ? sp_r1[12:3] : 10'h000),
                            max10(sp_v[2] ? sp_r2[12:3] : 10'h000, sp_v[3] ? sp_r3[12:3] : 10'h000));

    wire        fill_mode = om_cyc == 2'd3;
    wire        copy_mode = om_cyc == 2'd2;
    wire [21:0] pix_l = {1'b0, yw} + {12'd0, lx};
    wire [21:0] pix_r = {1'b0, yw} + {12'd0, rx};
    function [23:0] scaled;              // a pixel index as a byte offset
        input [21:0] index;
        input [1:0]  size;
        begin
            case (size)
                2'd3: scaled = {index, 2'b00};
                2'd2: scaled = {1'b0, index, 1'b0};
                2'd1: scaled = {2'b00, index};
                default: scaled = {3'b000, index[21:1]};
            endcase
        end
    endfunction
    wire [23:0] byte_s = img_addr + scaled(pix_l, img_size);
    wire [23:0] byte_e = img_addr + scaled(pix_r, img_size)
                       + {22'd0, img_size == 2'd3, img_size[1]};
    wire [23:0] row_b  = img_addr + scaled({1'b0, yw}, img_size);
    wire [10:0] pixels = {1'b0, rx} - {1'b0, lx} + 11'd1;
    wire [11:0] n_fill = byte_e[12:1] - byte_s[12:1] + 12'd1;
    // Copy mode is built from a 16-bit texel to a 16-bit image only.
    wire        drawable = lx <= rx && (fill_mode ? img_size != 2'd0
                                      : copy_mode ? img_size == 2'd2 : img_size[1]);

    // The burst: as many words as are left, sixteen at most, to the row's end.
    wire [9:0]  to_row = 10'd512 - {1'b0, wa[8:0]};
    wire [4:0]  blen   = (nleft > 12'd16 ? 5'd16 : nleft[4:0]) > (to_row > 10'd16 ? 5'd16 : to_row[4:0])
                       ? (to_row > 10'd16 ? 5'd16 : to_row[4:0])
                       : (nleft > 12'd16 ? 5'd16 : nleft[4:0]);
    wire [4:0]  blen_m = blen - 5'd1;

    // ---- the loads: RDRAM to TMEM -------------------------------------------------
    // TMEM is 4 KiB in four memories of a byte: its lower and upper half,
    // each as the bytes at even and at odd addresses. A sixteen-bit texel
    // is one address in two of them and a 32-bit one — red and green
    // below, blue and alpha above — one address in all four. The palette's
    // entries are read from a copy of their own: the first two bytes of
    // every 64-bit word of the upper half, which is the copy of each
    // entry that is read.
    //
    // A load is a run of bytes from the texture image to 64-bit words of
    // TMEM: read in bursts into sixteen words, then written a byte a
    // clock. LOAD_BLOCK is one run whose words move a line down as its
    // counter says; LOAD_TILE a run a row; LOAD_TLUT a run whose every
    // two bytes are written four times.
    localparam [1:0] L_BLOCK = 2'd0, L_TILE = 2'd1, L_TLUT = 2'd2;
    reg [1:0]  ld_kind;
    reg        ld_32;
    reg [11:0] ld_sl, ld_tl, ld_dxt;
    reg [9:0]  ld_row, ld_rows;
    reg [10:0] ld_words, ld_w;
    reg [21:0] ld_cnt;
    reg [22:0] ld_pix;
    reg [8:0]  wto;
    reg        wodd, skip, fph;
    reg [2:0]  bi;
    reg [13:0] bleft;
    reg [12:0] swords;
    reg [22:0] sw;
    reg [4:0]  lbn, fcnt, fidx;
    reg [7:0]  e0, e1;
    reg [1:0]  tc;
    reg [15:0] lfifo [0:15];

    // What a load command asks for: its texels a row, and whether it
    // loads anything.
    wire        op_block = op == 6'h33;
    wire [11:0] lc_n   = op_block ? c[23:12] - c[55:44] + 12'd1
                                  : {2'd0, c[23:14]} - {2'd0, c[55:46]} + 12'd1;
    wire        lc_ok  = op_block ? (c[23:12] >= c[55:44] && lc_n <= 12'd2048)
                       : (c[23:14] >= c[55:46] && (op == 6'h30 || c[11:2] >= c[43:34]));
    // 64-bit words for that many texels of the image's size.
    wire [12:0] lc_up  = {1'b0, lc_n} + (tex_size == 2'd0 ? 13'd15 : tex_size == 2'd1 ? 13'd7
                                       : tex_size == 2'd2 ? 13'd3 : 13'd1);
    wire [10:0] lc_w   = op == 6'h30 ? lc_n[10:0]
                       : tex_size == 2'd0 ? {2'd0, lc_up[12:4]} : tex_size == 2'd1 ? {1'b0, lc_up[12:3]}
                       : tex_size == 2'd2 ? lc_up[12:2] : lc_up[11:1];

    // Where a run begins in RDRAM: the image, plus a pixel index in the
    // image's size — or in sixteen bits, for a palette.
    wire [11:0] ld_y    = ld_tl + {2'd0, ld_row};
    wire [22:0] ld_pidx = ld_y * tex_width + {11'd0, ld_sl};
    wire [24:0] ld_off  = ld_kind == L_TLUT ? {1'b0, ld_pix, 1'b0}
                        : tex_size == 2'd0 ? {3'd0, ld_pix[22:1]} : tex_size == 2'd1 ? {2'd0, ld_pix}
                        : tex_size == 2'd2 ? {1'b0, ld_pix, 1'b0} : {ld_pix, 2'b00};
    wire [23:0] ld_from = tex_addr + ld_off[23:0];
    wire [13:0] ld_bytes = ld_kind == L_TLUT ? {2'd0, ld_words, 1'b0} : {ld_words, 3'd0};
    wire [14:0] ld_srcw  = {1'b0, ld_bytes} + {14'd0, ld_from[0]} + 15'd1;

    // The 64-bit word of TMEM in hand: the tile's address, the words
    // before it, and its line's worth of the tile's line — the line being
    // LOAD_BLOCK's counter above its eleven fraction bits, or LOAD_TILE's
    // row. An odd line has its 32-bit halves exchanged.
    wire [8:0]  ld_line = ld_kind == L_BLOCK ? ld_cnt[19:11] : ld_kind == L_TILE ? ld_row[8:0] : 9'd0;
    wire [17:0] ld_lt   = t_line * ld_line;
    wire [8:0]  wto_f   = t_tmem + ld_w[8:0] + ld_lt[8:0];

    wire [9:0]  l_row   = 10'd512 - {1'b0, sw[8:0]};
    wire [4:0]  l_most  = swords > 13'd16 ? 5'd16 : swords[4:0];
    wire [4:0]  l_len   = l_row < {5'd0, l_most} ? l_row[4:0] : l_most;
    wire [4:0]  l_len_m = l_len - 5'd1;
    always @(posedge clk) begin
        // Beyond the eight megabytes there is nothing, and it reads zero.
        if (state == S_LRD && rd_valid)
            lfifo[fcnt[3:0]] <= sw[22] ? 16'd0 : rd_data[15:0];
    end
    wire [15:0] f_word  = lfifo[fidx[3:0]];
    wire [7:0]  f_byte  = fph ? f_word[7:0] : f_word[15:8];
    wire        f_more  = fidx != lbn;
    wire        f_take  = state == S_LWR && f_more && !skip && bleft != 14'd0;
    // Where a byte of the word in hand goes. Texels of 32 bits go in
    // halves: of each four bytes two below and two above.
    wire [11:0] w_dest  = ld_32 ? {bi[1], wto[8:1], wto[0] ^ wodd, bi[2], bi[0]}
                                : {wto, bi[2] ^ wodd, bi[1:0]};
    wire        w_plain = f_take && ld_kind != L_TLUT;
    wire        w_four  = state == S_LTL;
    wire        tw_half = w_four ? wto[8] : w_dest[11];
    wire [9:0]  tw_word = w_four ? {wto[7:0], tc} : w_dest[10:1];
    wire        tw_even = w_four || (w_plain && !w_dest[0]);
    wire        tw_odd  = w_four || (w_plain && w_dest[0]);
    wire [7:0]  tw_de   = w_four ? e0 : f_byte;
    wire [7:0]  tw_do   = w_four ? e1 : f_byte;
    wire        loading = state == S_LWR || state == S_LTL;

    wire [9:0]  tr_word;
    wire [7:0]  pal_ix;
    reg  [7:0]  tm_le [0:1023];
    reg  [7:0]  tm_lo [0:1023];
    reg  [7:0]  tm_he [0:1023];
    reg  [7:0]  tm_ho [0:1023];
    reg  [7:0]  pl_e [0:255];
    reg  [7:0]  pl_o [0:255];
    reg  [7:0]  q_le, q_lo, q_he, q_ho, q_pe, q_po;
    wire [9:0]  tm_ad = loading ? tw_word : tr_word;
    wire [7:0]  pl_ad = loading ? tw_word[9:2] : pal_ix;
    wire        pl_we = tw_half && tw_word[1:0] == 2'd0;
    always @(posedge clk) begin
        if (tw_even && !tw_half)
            tm_le[tm_ad] <= tw_de;
        q_le <= tm_le[tm_ad];
    end
    always @(posedge clk) begin
        if (tw_odd && !tw_half)
            tm_lo[tm_ad] <= tw_do;
        q_lo <= tm_lo[tm_ad];
    end
    always @(posedge clk) begin
        if (tw_even && tw_half)
            tm_he[tm_ad] <= tw_de;
        q_he <= tm_he[tm_ad];
    end
    always @(posedge clk) begin
        if (tw_odd && tw_half)
            tm_ho[tm_ad] <= tw_do;
        q_ho <= tm_ho[tm_ad];
    end
    always @(posedge clk) begin
        if (tw_even && pl_we)
            pl_e[pl_ad] <= tw_de;
        q_pe <= pl_e[pl_ad];
    end
    always @(posedge clk) begin
        if (tw_odd && pl_we)
            pl_o[pl_ad] <= tw_do;
        q_po <= pl_o[pl_ad];
    end

    // The pixel offered to the pipeline, and its eight samples on the
    // chequerboard against the line's four sublines.
    reg  [9:0]  xq;
    wire [12:0] p_a0 = {xq, 3'b000};
    wire [12:0] p_a2 = {xq, 3'b100};
    wire [12:0] p_b1 = {xq, 3'b010};
    wire [12:0] p_b3 = {xq, 3'b110};
    wire [7:0]  hit  = {sp_v[3] && sp_l3 <= p_b3 && p_b3 < sp_r3,
                        sp_v[3] && sp_l3 <= p_b1 && p_b1 < sp_r3,
                        sp_v[2] && sp_l2 <= p_a2 && p_a2 < sp_r2,
                        sp_v[2] && sp_l2 <= p_a0 && p_a0 < sp_r2,
                        sp_v[1] && sp_l1 <= p_b3 && p_b3 < sp_r1,
                        sp_v[1] && sp_l1 <= p_b1 && p_b1 < sp_r1,
                        sp_v[0] && sp_l0 <= p_a2 && p_a2 < sp_r0,
                        sp_v[0] && sp_l0 <= p_a0 && p_a0 < sp_r0};

    // Fill mode: the fill colour's four bytes over and over, by the byte's
    // place in its row.
    wire [1:0]  d0    = {wa[0], 1'b0} - rb;
    wire [1:0]  d1    = d0 + 2'd1;
    wire [7:0]  f_hi  = pick(fill, d0);
    wire [7:0]  f_lo  = pick(fill, d1);
    wire        f_n1  = img_size == 2'd1 ? f_hi[0] : f_lo[0];
    wire [1:0]  f_be  = {!(j == 12'd0 && s_odd), !(nleft == 12'd1 && e_even)};

    // ---- a triangle's shade and texture coordinates ---------------------------
    // The coefficient words go to their channels sixteen bits each as
    // they are fetched: shade's are words 4 to 11 of a triangle that has
    // them, and the texture's the eight after, or those eight.
    wire        tri_w = state == S_DEC && w0[61:59] == 3'b001;
    wire        sh_ld = tri_w && w0[58] && have >= 5'd4 && have < 5'd12;
    wire        tx_ld = tri_w && w0[57]
                      && (w0[58] ? have >= 5'd12 && have < 5'd20 : have >= 5'd4 && have < 5'd12);
    reg  [3:0]  an;
    wire [26:0] a_v;
    wire [1:0]  off_x, off_y;
    wire        v1_step;
    wire        t_step;
    wire [99:0]  sh_start;
    wire [127:0] sh_dx;
    wire [107:0] sh_de, sh_dy;
    wire [31:0]  sh_now;
    wire [95:0]  tx_start, tx_dx, tx_de, tx_dy;
    wire [47:0]  tx_now;
    genvar g;
    generate
        for (g = 0; g < 4; g = g + 1) begin : g_sh
            n64_rdp_shade u_shade (
                .clk   (clk),
                .ld    (sh_ld),
                .ld_i  ({~have[2], have[1:0]}),
                .ld_d  (word[63 - 16 * g -: 16]),
                .start (sh_start[25 * g +: 25]),
                .dx    (sh_dx[32 * g +: 32]),
                .de    (sh_de[27 * g +: 27]),
                .dy    (sh_dy[27 * g +: 27]),
                .v_we  (state == S_ATTR && an == g + 1),
                .v_d   (a_v[19:0]),
                .step  (v1_step),
                .off_x (off_x),
                .off_y (off_y),
                .shade (sh_now[31 - 8 * g -: 8])
            );
        end
        // S, T and W.
        for (g = 0; g < 3; g = g + 1) begin : g_tx
            n64_rdp_tattr u_tattr (
                .clk   (clk),
                .ld    (tx_ld),
                .ld_i  ({!have[2], have[1:0]}),
                .ld_d  (word[63 - 16 * g -: 16]),
                .start (tx_start[32 * g +: 32]),
                .dx    (tx_dx[32 * g +: 32]),
                .de    (tx_de[32 * g +: 32]),
                .dy    (tx_dy[32 * g +: 32]),
                .v_we  (state == S_ATTR && an == g + 5),
                .v_d   (a_v),
                .step  (t_step),
                .at    (tx_now[16 * g +: 16])
            );
        end
    endgenerate

    // One datapath brings an attribute to a line's first pixel, an
    // attribute a clock and its sum the clock after, in 32 bits of which
    // shade uses the low 25:
    //   the edge's value   START + DE * lines, less its low nine bits
    //   back up the edge   + 3/4 (DE - DY), each less its low nine bits,
    //                      when the value was taken on the last subline
    //   to the pixel       - the edge's eight bits of fraction * DX's
    //                      upper 24; then the low ten bits dropped
    //   along the line     + DX less its low five * pixels from the edge's
    // DE by the lines and DX by the pixels are each two products, the
    // operand's low seventeen bits and the rest.
    reg  [31:0] a_start, a_dx, a_de, a_dy;
    always @(*) begin
        case (an[2:0])
            3'd0: begin
                a_start = {7'd0, sh_start[24:0]};
                a_dx    = sh_dx[31:0];
                a_de    = {5'd0, sh_de[26:0]};
                a_dy    = {5'd0, sh_dy[26:0]};
            end
            3'd1: begin
                a_start = {7'd0, sh_start[49:25]};
                a_dx    = sh_dx[63:32];
                a_de    = {5'd0, sh_de[53:27]};
                a_dy    = {5'd0, sh_dy[53:27]};
            end
            3'd2: begin
                a_start = {7'd0, sh_start[74:50]};
                a_dx    = sh_dx[95:64];
                a_de    = {5'd0, sh_de[80:54]};
                a_dy    = {5'd0, sh_dy[80:54]};
            end
            3'd3: begin
                a_start = {7'd0, sh_start[99:75]};
                a_dx    = sh_dx[127:96];
                a_de    = {5'd0, sh_de[107:81]};
                a_dy    = {5'd0, sh_dy[107:81]};
            end
            3'd4: begin
                a_start = tx_start[31:0];
                a_dx    = tx_dx[31:0];
                a_de    = tx_de[31:0];
                a_dy    = tx_dy[31:0];
            end
            3'd5: begin
                a_start = tx_start[63:32];
                a_dx    = tx_dx[63:32];
                a_de    = tx_de[63:32];
                a_dy    = tx_dy[63:32];
            end
            default: begin
                a_start = tx_start[95:64];
                a_dx    = tx_dx[95:64];
                a_de    = tx_de[95:64];
                a_dy    = tx_dy[95:64];
            end
        endcase
    end
    wire signed [17:0] f_del  = {1'b0, a_de[16:0]};
    wire signed [14:0] f_deh  = a_de[31:17];
    wire signed [12:0] f_ln   = {1'b0, sp_ln};
    wire signed [30:0] p_el   = f_del * f_ln;
    wire signed [27:0] p_eh   = f_deh * f_ln;
    wire signed [23:0] f_dx8  = a_dx[31:8];
    wire signed [8:0]  f_frac = {1'b0, mx[15:8]};
    wire signed [32:0] p_frac = f_dx8 * f_frac;
    wire signed [17:0] f_dxl  = {1'b0, a_dx[21:5]};
    wire signed [9:0]  f_dxh  = a_dx[31:22];
    wire signed [12:0] f_nx   = {3'b000, lx} - {mx[27], mx[27:16]};
    wire signed [30:0] p_xl   = f_dxl * f_nx;
    wire signed [22:0] p_xh   = f_dxh * f_nx;
    wire [24:0] a_t  = {{2{a_de[31]}}, a_de[31:9]} - {{2{a_dy[31]}}, a_dy[31:9]};
    wire [24:0] a_t3 = a_t + {a_t[23:0], 1'b0};
    reg  [31:0] m_s, m_f;
    reg  [28:0] m_el;
    reg  [14:0] m_eh;
    reg  [26:0] m_xl;
    reg  [9:0]  m_xh;
    reg  [24:0] m_d;
    always @(posedge clk) begin
        m_s  <= a_start;
        m_el <= p_el[28:0];
        m_eh <= p_eh[14:0];
        m_f  <= p_frac[31:0];
        m_xl <= p_xl[26:0];
        m_xh <= p_xh[9:0];
        m_d  <= lean_out ? 25'd0 : a_t3;
    end
    wire [31:0] a_edge = m_s + {3'd0, m_el} + {m_eh, 17'd0};
    wire [31:0] a_base = {a_edge[31:9], 9'd0} + {m_d, 7'd0} - m_f;
    assign a_v = {a_base[31:10], 5'd0} + m_xl + {m_xh, 17'd0};

    // ---- the pixel pipeline ------------------------------------------------------
    // A pixel is offered to the texture's pipeline when the combiner
    // reads the texture, or the mode is copy, and comes to this one when
    // its texel is two clocks from the combiner; otherwise it is offered
    // here. A filtered pixel is offered four times, a texel each.
    reg  [4:0]  gcnt;
    reg  [3:0]  gi;
    reg  [1:0]  fs;
    wire        cc_tex   = cc_a == 4'd1 || cc_b == 4'd1 || cc_c == 5'd1 || cc_c == 5'd8
                        || cc_d == 3'd1 || ca_a == 3'd1 || ca_b == 3'd1 || ca_c == 3'd1
                        || ca_d == 3'd1;
    wire        tex_path = copy_mode || cc_tex;
    wire        filt     = om_filt && !copy_mode;
    wire        fs_last  = !filt || fs == 2'd3;
    wire        offer    = state == S_PIX && gcnt != 5'd0;
    wire        t_v      = offer && tex_path;
    assign      t_step   = t_v && fs_last;
    wire        tex_done;
    wire        g_v      = copy_mode ? 1'b0 : tex_path ? tex_done : offer;
    wire [31:0] tex0;

    // Stage 1: coverage, and where SHADE is taken.
    reg         v1;
    reg  [3:0]  i1;
    reg  [7:0]  h1;
    wire [3:0]  cvg  = {3'd0, h1[0]} + {3'd0, h1[1]} + {3'd0, h1[2]} + {3'd0, h1[3]}
                     + {3'd0, h1[4]} + {3'd0, h1[5]} + {3'd0, h1[6]} + {3'd0, h1[7]};
    wire        put  = om_aa ? cvg != 4'd0 : h1[0];
    // Nothing blends and memory's coverage is full: clamp and wrap both
    // write the coverage less one, zap and save write full.
    wire [2:0]  cvg_w = om_cvg[1] ? 3'd7 : cvg[2:0] - 3'd1;
    // The first sample inside, in the order they are counted: two a
    // subline, at quarters 0 and 2 on even sublines and 1 and 3 on odd.
    wire [2:0]  first = h1[0] ? 3'd0 : h1[1] ? 3'd1 : h1[2] ? 3'd2 : h1[3] ? 3'd3
                      : h1[4] ? 3'd4 : h1[5] ? 3'd5 : h1[6] ? 3'd6 : 3'd7;
    assign off_y   = first[2:1];
    assign off_x   = {first[0], first[1]};
    assign v1_step = v1;

    // Stage 2: the combiner's inputs; 3: its sum.
    reg         v2, v3, v4, put2, put3, put4;
    reg  [3:0]  i2, i3, i4;
    reg  [2:0]  cw2, cw3, cw4;
    reg  [31:0] sh2;
    wire [35:0] nines;
    generate
        for (g = 0; g < 4; g = g + 1) begin : g_cc
            n64_rdp_comb #(.ALPHA(g == 3)) u_comb (
                .clk      (clk),
                .sel_a    (g == 3 ? {1'b0, ca_a} : cc_a),
                .sel_b    (g == 3 ? {1'b0, ca_b} : cc_b),
                .sel_c    (g == 3 ? {2'b00, ca_c} : cc_c),
                .sel_d    (g == 3 ? ca_d : cc_d),
                .prim     (prim[31 - 8 * g -: 8]),
                .env      (env[31 - 8 * g -: 8]),
                .shade    (sh2[31 - 8 * g -: 8]),
                .tex      (tex0[31 - 8 * g -: 8]),
                .tex_a    (tex0[7:0]),
                .key_c    (pick({key_center, 8'd0}, g)),
                .key_s    (pick({key_scale, 8'd0}, g)),
                .prim_a   (prim[7:0]),
                .env_a    (env[7:0]),
                .shade_a  (sh2[7:0]),
                .prim_lod (prim_lod),
                .k4       (k4),
                .k5       (k5),
                .nine     (nines[35 - 9 * g -: 9])
            );
        end
    endgenerate

    // Stage 4: the clamp, alpha compare, and the blender's first input.
    function [7:0] clamp9;
        input [8:0] nine;
        begin
            clamp9 = !nine[8] ? nine[7:0] : !nine[7] ? 8'hFF : 8'h00;
        end
    endfunction
    wire [7:0] comb_r = clamp9(nines[35:27]);
    wire [7:0] comb_g = clamp9(nines[26:18]);
    wire [7:0] comb_b = clamp9(nines[17:9]);
    wire [7:0] comb_a = clamp9(nines[8:0]);
    wire draws = !(om_ac && !om_ad && comb_a < blend[7:0]);

    reg [23:0] rgb;
    always @(*) begin
        case (om_p)
            2'd0: rgb = {comb_r, comb_g, comb_b};
            2'd1: rgb = 24'd0;
            2'd2: rgb = blend[31:8];
            default: rgb = fog;
        endcase
    end

    // ---- the texture: a pixel to its texel ---------------------------------------
    // A pipeline of its own, which copy mode goes down too:
    //   A  DsDx and DtDy times the pixels along and the lines down, or a
    //      triangle's S, T and W
    //   P  with perspective, four stages more: W normalised and its
    //      reciprocal's table; the reciprocal; S and T times it; the
    //      shift and the clamp
    //   B  each coordinate shifted, made relative and clamped
    //   C  the corner of the four this texel is; mirrored and masked
    //   D  the row's place in TMEM: the tile's line times T
    //   E  the texel's address; TMEM read
    //   F  the texel out of its word; the palette read
    //   G  the texel as four channels — or, in copy mode, as it is, into
    //      the buffer
    //   H  the filter
    reg  [9:0]  xt;
    wire [9:0]  c_dx = xt - r_x0;
    wire [9:0]  c_dy = sp_y - r_y0;
    wire signed [15:0] st_s0 = r_st[63:48];
    wire signed [15:0] st_t0 = r_st[47:32];
    wire signed [15:0] st_ds = r_st[31:16];
    wire signed [15:0] st_dt = r_st[15:0];
    wire signed [10:0] al_s  = {1'b0, r_flip ? c_dy : c_dx};
    wire signed [10:0] al_t  = {1'b0, r_flip ? c_dx : c_dy};
    wire signed [26:0] pr_s  = st_ds * al_s;
    wire signed [26:0] pr_t  = st_dt * al_t;
    reg  signed [26:0] ps1, pt1;
    reg  [15:0] as1, at1, aw1;
    reg         va;
    // In copy mode S moves a quarter of DsDx a pixel: the part moves
    // four pixels a step. Flipped, it is T that follows X.
    wire signed [26:0] step_s = (copy_mode && !r_flip) ? ps1 >>> 2 : ps1;
    wire signed [26:0] step_t = (copy_mode && r_flip) ? pt1 >>> 2 : pt1;
    wire signed [27:0] sum_s  = $signed({st_s0, 5'd0}) + step_s;
    wire signed [27:0] sum_t  = $signed({st_t0, 5'd0}) + step_t;
    // Outside copy mode a coordinate is sixteen bits and wraps.
    wire signed [22:0] co_s = copy_mode ? sum_s[27:5]
                            : p_rect ? {{7{sum_s[20]}}, sum_s[20:5]} : {{7{as1[15]}}, as1};
    wire signed [22:0] co_t = copy_mode ? sum_t[27:5]
                            : p_rect ? {{7{sum_t[20]}}, sum_t[20:5]} : {{7{at1[15]}}, at1};

    // Perspective: S and T divided by W, with 7FFF as one, through one
    // reciprocal — W's fifteen bits shifted up until the top one is set,
    // its next six a table's entry, its low eight an interpolation to the
    // next that rounds the reciprocal down. A rectangle's W is nothing,
    // and a W of nothing or less saturates the coordinate by its sign.
    function [3:0] lz15;
        input [14:0] w;
        begin
            lz15 = w[14] ? 4'd0 : w[13] ? 4'd1 : w[12] ? 4'd2 : w[11] ? 4'd3
                 : w[10] ? 4'd4 : w[9] ? 4'd5 : w[8] ? 4'd6 : w[7] ? 4'd7
                 : w[6] ? 4'd8 : w[5] ? 4'd9 : w[4] ? 4'd10 : w[3] ? 4'd11
                 : w[2] ? 4'd12 : w[1] ? 4'd13 : 4'd14;
        end
    endfunction
    // floor(2^21 / (64 + i)), and above it how far that is above the
    // next entry.
    function [24:0] rcp_rom;
        input [5:0] i;
        begin
            case (i)
                6'd0: rcp_rom = {9'd505, 16'd32768};
                6'd1: rcp_rom = {9'd488, 16'd32263};
                6'd2: rcp_rom = {9'd475, 16'd31775};
                6'd3: rcp_rom = {9'd460, 16'd31300};
                6'd4: rcp_rom = {9'd447, 16'd30840};
                6'd5: rcp_rom = {9'd434, 16'd30393};
                6'd6: rcp_rom = {9'd422, 16'd29959};
                6'd7: rcp_rom = {9'd410, 16'd29537};
                6'd8: rcp_rom = {9'd399, 16'd29127};
                6'd9: rcp_rom = {9'd389, 16'd28728};
                6'd10: rcp_rom = {9'd377, 16'd28339};
                6'd11: rcp_rom = {9'd368, 16'd27962};
                6'd12: rcp_rom = {9'd359, 16'd27594};
                6'd13: rcp_rom = {9'd349, 16'd27235};
                6'd14: rcp_rom = {9'd340, 16'd26886};
                6'd15: rcp_rom = {9'd332, 16'd26546};
                6'd16: rcp_rom = {9'd324, 16'd26214};
                6'd17: rcp_rom = {9'd315, 16'd25890};
                6'd18: rcp_rom = {9'd309, 16'd25575};
                6'd19: rcp_rom = {9'd300, 16'd25266};
                6'd20: rcp_rom = {9'd294, 16'd24966};
                6'd21: rcp_rom = {9'd287, 16'd24672};
                6'd22: rcp_rom = {9'd280, 16'd24385};
                6'd23: rcp_rom = {9'd274, 16'd24105};
                6'd24: rcp_rom = {9'd268, 16'd23831};
                6'd25: rcp_rom = {9'd262, 16'd23563};
                6'd26: rcp_rom = {9'd256, 16'd23301};
                6'd27: rcp_rom = {9'd250, 16'd23045};
                6'd28: rcp_rom = {9'd245, 16'd22795};
                6'd29: rcp_rom = {9'd240, 16'd22550};
                6'd30: rcp_rom = {9'd235, 16'd22310};
                6'd31: rcp_rom = {9'd230, 16'd22075};
                6'd32: rcp_rom = {9'd225, 16'd21845};
                6'd33: rcp_rom = {9'd221, 16'd21620};
                6'd34: rcp_rom = {9'd216, 16'd21399};
                6'd35: rcp_rom = {9'd212, 16'd21183};
                6'd36: rcp_rom = {9'd208, 16'd20971};
                6'd37: rcp_rom = {9'd203, 16'd20763};
                6'd38: rcp_rom = {9'd200, 16'd20560};
                6'd39: rcp_rom = {9'd196, 16'd20360};
                6'd40: rcp_rom = {9'd192, 16'd20164};
                6'd41: rcp_rom = {9'd188, 16'd19972};
                6'd42: rcp_rom = {9'd185, 16'd19784};
                6'd43: rcp_rom = {9'd181, 16'd19599};
                6'd44: rcp_rom = {9'd179, 16'd19418};
                6'd45: rcp_rom = {9'd174, 16'd19239};
                6'd46: rcp_rom = {9'd172, 16'd19065};
                6'd47: rcp_rom = {9'd169, 16'd18893};
                6'd48: rcp_rom = {9'd166, 16'd18724};
                6'd49: rcp_rom = {9'd162, 16'd18558};
                6'd50: rcp_rom = {9'd160, 16'd18396};
                6'd51: rcp_rom = {9'd158, 16'd18236};
                6'd52: rcp_rom = {9'd154, 16'd18078};
                6'd53: rcp_rom = {9'd152, 16'd17924};
                6'd54: rcp_rom = {9'd149, 16'd17772};
                6'd55: rcp_rom = {9'd147, 16'd17623};
                6'd56: rcp_rom = {9'd145, 16'd17476};
                6'd57: rcp_rom = {9'd142, 16'd17331};
                6'd58: rcp_rom = {9'd139, 16'd17189};
                6'd59: rcp_rom = {9'd138, 16'd17050};
                6'd60: rcp_rom = {9'd135, 16'd16912};
                6'd61: rcp_rom = {9'd133, 16'd16777};
                6'd62: rcp_rom = {9'd131, 16'd16644};
                default: rcp_rom = {9'd129, 16'd16513};
            endcase
        end
    endfunction
    wire        persp = om_persp && !copy_mode;
    wire [15:0] w16   = p_rect ? 16'd0 : aw1;
    wire [3:0]  w_lz  = lz15(w16[14:0]);
    wire [14:0] w_n   = w16[14:0] << w_lz;
    wire [24:0] w_rom = rcp_rom(w_n[13:8]);
    reg  [15:0] q1_s, q1_t, q1_point, q2_s, q2_t, q2_rcp, q4_s, q4_t;
    reg  [8:0]  q1_diff;
    reg  [7:0]  q1_f;
    reg  [3:0]  q1_sh, q2_sh, q3_sh;
    reg         q1_sat, q2_sat, q3_sat, q3_sn, q3_tn;
    reg         vq1, vq2, vq3, vq4;
    wire [16:0] r_prod = q1_diff * q1_f;
    wire [17:0] r_up   = {1'b0, r_prod} + 18'd255;
    wire [15:0] r_rcp  = q1_point - {6'd0, r_up[17:8]};
    wire signed [15:0] m_qs = q2_s;
    wire signed [15:0] m_qt = q2_t;
    wire signed [16:0] m_qr = {1'b0, q2_rcp};
    wire signed [32:0] pp_s = m_qs * m_qr;
    wire signed [32:0] pp_t = m_qt * m_qr;
    reg  signed [32:0] q3_ps, q3_pt;
    // The product, down fourteen bits less the shift, held to sixteen.
    wire [46:0] qw_s = {{14{q3_ps[32]}}, q3_ps} << q3_sh;
    wire [46:0] qw_t = {{14{q3_pt[32]}}, q3_pt} << q3_sh;
    wire        qo_s = qw_s[46:29] != {18{qw_s[46]}};
    wire        qo_t = qw_t[46:29] != {18{qw_t[46]}};
    wire [15:0] qd_s = q3_sat ? {q3_sn, {15{!q3_sn}}}
                     : qo_s ? {qw_s[46], {15{!qw_s[46]}}} : qw_s[29:14];
    wire [15:0] qd_t = q3_sat ? {q3_tn, {15{!q3_tn}}}
                     : qo_t ? {qw_t[46], {15{!qw_t[46]}}} : qw_t[29:14];

    wire signed [22:0] ax_s = persp ? {{7{q4_s[15]}}, q4_s} : co_s;
    wire signed [22:0] ax_t = persp ? {{7{q4_t[15]}}, q4_t} : co_t;
    wire        ax_v = persp ? vq4 : va;
    wire [15:0] si_w, ti_w;
    wire [4:0]  sf_w, tf_w;
    // A tile clamps when it asks to, and when it has no mask.
    n64_rdp_axis u_axis_s (
        .coord  (ax_s),
        .shift  (t_shift_s),
        .low    (t_sl),
        .high   (t_sh),
        .clamp  (!copy_mode && (t_clamp_s || t_mask_s == 4'd0)),
        .texel  (si_w),
        .frac   (sf_w)
    );
    n64_rdp_axis u_axis_t (
        .coord  (ax_t),
        .shift  (t_shift_t),
        .low    (t_tl),
        .high   (t_th),
        .clamp  (!copy_mode && (t_clamp_t || t_mask_t == 4'd0)),
        .texel  (ti_w),
        .frac   (tf_w)
    );
    reg  [15:0] si_b, ti_b;
    reg  [4:0]  sf_b, tf_b;
    reg         vb;
    // Which of the four texels round the coordinate this one is: the
    // near corner first when the fractions add to less than one, then
    // the one across and the one down; else the far corner first, then
    // the one down and the one across. Each neighbour has its fraction
    // of thirty-two, counted from the first.
    reg  [1:0]  slot;
    wire [5:0]  f_sum  = {1'b0, sf_b} + {1'b0, tf_b};
    wire        f_near = !f_sum[5];
    wire [1:0]  corner = !filt ? 2'd0 : f_near ? slot : ~slot;
    wire [5:0]  wt_s   = f_near ? {1'b0, sf_b} : 6'd32 - {1'b0, sf_b};
    wire [5:0]  wt_t   = f_near ? {1'b0, tf_b} : 6'd32 - {1'b0, tf_b};
    wire [9:0]  ss_w, ts_w;
    n64_rdp_wrap u_wrap_s (
        .whole  (si_b + {15'd0, corner[0]}),
        .mirror (t_mir_s),
        .mask   (t_mask_s),
        .texel  (ss_w)
    );
    n64_rdp_wrap u_wrap_t (
        .whole  (ti_b + {15'd0, corner[1]}),
        .mirror (t_mir_t),
        .mask   (t_mask_t),
        .texel  (ts_w)
    );
    reg  [9:0]  ss_c, ts_c, ss_d;
    reg  [1:0]  slot_c, slot_d, slot_e, slot_f, slot_g;
    reg  [5:0]  wt_c, wt_d, wt_e, wt_f, wt_g;
    reg         mid_c, mid_d, mid_e, mid_f, mid_g;
    reg         vc, vd, ve, vf, vg;
    wire [18:0] pr_row = t_line * ts_c;
    reg  [8:0]  row_d;
    reg         todd_d;
    // A texel's byte address: the row's, plus S in the tile's size, with
    // bit 2 turned on an odd row. A 32-bit texel is at half that address
    // in both halves.
    wire [8:0]  tx_row = t_tmem + row_d;
    wire [11:0] tx_off = t_size == 2'd0 ? {3'd0, ss_d[9:1]} : t_size == 2'd1 ? {2'd0, ss_d}
                                                            : {1'b0, ss_d, 1'b0};
    wire [11:0] tx_a   = ({tx_row, 3'd0} + tx_off) ^ {9'd0, todd_d, 2'b00};
    wire [10:0] tx_a32 = ({tx_row, 2'd0} + {ss_d, 1'b0}) ^ {8'd0, todd_d, 2'b00};
    assign tr_word = t_size == 2'd3 ? tx_a32[10:1] : tx_a[10:1];
    reg         half_e, odd_e, nib_e;
    wire [7:0]  tx_even = half_e ? q_he : q_le;
    wire [7:0]  tx_odd  = half_e ? q_ho : q_lo;
    wire [7:0]  tx_byte = odd_e ? tx_odd : tx_even;
    wire [3:0]  tx_nib  = nib_e ? tx_byte[3:0] : tx_byte[7:4];
    wire [31:0] raw_w   = t_size == 2'd3 ? {q_le, q_lo, q_he, q_ho}
                        : t_size == 2'd2 ? {16'd0, tx_even, tx_odd}
                        : t_size == 2'd1 ? {24'd0, tx_byte} : {28'd0, tx_nib};
    // A CI4's index has the tile's palette above it; a wider texel's is
    // its low byte.
    assign pal_ix = t_size == 2'd0 ? {t_pal, tx_nib} : raw_w[7:0];
    reg  [31:0] raw_f;
    wire [15:0] pal_w   = {q_pe, q_po};
    wire [15:0] c_value = om_tlut ? pal_w : raw_f[15:0];
    // On a 16-bit image alpha compare passes a texel whose lowest bit is
    // set.
    wire        c_put   = !(om_ac && !c_value[0]);

    // A texel as four channels. Five bits widen by their top three; an
    // RGBA16's alpha is its lowest bit; IA is intensity and alpha; I is
    // the same in all four.
    function [31:0] sixteen;
        input [15:0] w;
        input        ia;
        begin
            sixteen = ia ? {w[15:8], w[15:8], w[15:8], w[7:0]}
                         : {w[15:11], w[15:13], w[10:6], w[10:8], w[5:1], w[5:3], {8{w[0]}}};
        end
    endfunction
    wire [31:0] tex_pal  = sixteen(pal_w, om_ia);
    wire [31:0] tex_rgba = sixteen(raw_f[15:0], 1'b0);
    wire [31:0] tex_ia   = sixteen(raw_f[15:0], 1'b1);
    reg  [31:0] tex_w;
    always @(*) begin
        if (om_tlut)
            tex_w = tex_pal;
        else begin
            case ({t_fmt, t_size})
                5'b000_10: tex_w = tex_rgba;
                5'b000_11: tex_w = raw_f;
                5'b011_10: tex_w = tex_ia;
                5'b011_01: tex_w = {{6{raw_f[7:4]}}, {2{raw_f[3:0]}}};
                5'b011_00: tex_w = {{3{raw_f[3:1], raw_f[3:1], raw_f[3:2]}}, {8{raw_f[0]}}};
                default: begin
                    if (t_size == 2'd1 && t_fmt != 3'd1)
                        tex_w = {4{raw_f[7:0]}};
                    else if (t_size == 2'd0)
                        tex_w = {8{raw_f[3:0]}};
                    else
                        tex_w = 32'd0;
                end
            endcase
        end
    end
    reg  [31:0] tx_g;
    assign tex_done = vf && (!filt || slot_f == 2'd3) && !copy_mode;
    n64_rdp_filt u_filt (
        .clk  (clk),
        .v    (vg),
        .filt (filt),
        .slot (slot_g),
        .wt   (wt_g),
        .mid  (mid_g),
        .t    (tx_g),
        .out  (tex0)
    );
    always @(posedge clk) begin
        ps1    <= pr_s;
        pt1    <= pr_t;
        as1    <= tx_now[15:0];
        at1    <= tx_now[31:16];
        aw1    <= tx_now[47:32];
        va     <= t_v;
        q1_s   <= co_s[15:0];
        q1_t   <= co_t[15:0];
        q1_sat <= w16[15] || w16[14:0] == 15'd0;
        q1_sh  <= w_lz;
        q1_point <= w_rom[15:0];
        q1_diff  <= w_rom[24:16];
        q1_f   <= w_n[7:0];
        vq1    <= va && persp;
        q2_s   <= q1_s;
        q2_t   <= q1_t;
        q2_sat <= q1_sat;
        q2_sh  <= q1_sh;
        q2_rcp <= r_rcp;
        vq2    <= vq1;
        q3_ps  <= pp_s;
        q3_pt  <= pp_t;
        q3_sat <= q2_sat;
        q3_sh  <= q2_sh;
        q3_sn  <= q2_s[15];
        q3_tn  <= q2_t[15];
        vq3    <= vq2;
        q4_s   <= qd_s;
        q4_t   <= qd_t;
        vq4    <= vq3;
        si_b   <= si_w;
        ti_b   <= ti_w;
        sf_b   <= sf_w;
        tf_b   <= tf_w;
        vb     <= ax_v;
        ss_c   <= ss_w;
        ts_c   <= ts_w;
        slot_c <= slot;
        wt_c   <= slot[0] ? wt_s : wt_t;
        mid_c  <= om_mid && sf_b == 5'd16 && tf_b == 5'd16;
        vc     <= vb;
        row_d  <= pr_row[8:0];
        ss_d   <= ss_c;
        todd_d <= ts_c[0];
        slot_d <= slot_c;
        wt_d   <= wt_c;
        mid_d  <= mid_c;
        vd     <= vc;
        half_e <= tx_a[11];
        odd_e  <= tx_a[0];
        nib_e  <= ss_d[0];
        slot_e <= slot_d;
        wt_e   <= wt_d;
        mid_e  <= mid_d;
        ve     <= vd;
        raw_f  <= raw_w;
        slot_f <= slot_e;
        wt_f   <= wt_e;
        mid_f  <= mid_e;
        vf     <= ve;
        tx_g   <= tex_w;
        slot_g <= slot_f;
        wt_g   <= wt_f;
        mid_g  <= mid_f;
        vg     <= vf && !copy_mode;
    end

    // A piece's pixels, as they will be written: whether, the coverage,
    // the colour — or, in copy mode, whether and the sixteen bits.
    reg  [27:0] pbuf [0:15];
    always @(posedge clk) begin
        v1   <= g_v;
        i1   <= gi;
        h1   <= hit;
        v2   <= v1;
        i2   <= i1;
        put2 <= put;
        cw2  <= cvg_w;
        sh2  <= sh_now;
        v3   <= v2;
        i3   <= i2;
        put3 <= put2;
        cw3  <= cw2;
        v4   <= v3;
        i4   <= i3;
        put4 <= put3;
        cw4  <= cw3;
    end
    wire        c_we = copy_mode && vf;
    always @(posedge clk) begin
        if (c_we || v4)
            pbuf[c_we ? gi : i4] <= c_we ? {c_put, 11'd0, c_value}
                                         : {put4 && draws, cw4, rgb};
    end
    wire        idle_pipe = !(v1 || v2 || v3 || v4 || va || vq1 || vq2 || vq3 || vq4
                              || vb || vc || vd || ve || vf || vg);
    wire [27:0] b_q   = pbuf[img_size == 2'd3 ? {1'b0, j[3:1]} : j[3:0]];
    wire        b_put = b_q[27];
    wire [2:0]  b_cw  = b_q[26:24];
    wire [23:0] b_rgb = b_q[23:0];

    wire [17:0] one_data = copy_mode ? {b_rgb[0], b_rgb[0], b_rgb[15:0]} : img_size == 2'd3
        ? (j[0] ? {2'b00, b_rgb[7:0], b_cw, 5'd0} : {1'b0, b_rgb[8], b_rgb[23:8]})
        : {b_cw[1:0], b_rgb[23:19], b_rgb[15:11], b_rgb[7:3], b_cw[2]};

    // A piece: sixteen pixels at most, eight of 32 bits.
    wire [4:0]  c_max = img_size == 2'd3 ? 5'd8 : 5'd16;
    wire [4:0]  c_n   = pleft > {6'd0, c_max} ? c_max : pleft[4:0];

    assign wr_data  = fill_mode ? {f_n1, f_lo[0], f_hi, f_lo} : one_data;
    // Nothing is written beyond the eight megabytes the port addresses.
    assign wr_be    = wa[22] ? 2'b00 : fill_mode ? f_be : {2{b_put}};
    assign wr_valid = state == S_BDAT;
    assign cmd_valid = state == S_FREQ || state == S_BREQ || state == S_LRQ;
    assign cmd_we   = state == S_BREQ;
    assign cmd_addr = state == S_BREQ ? wa[21:0] : state == S_LRQ ? sw[21:0]
                    : {r_cur[22:3], 2'b00};
    assign cmd_len  = state == S_BREQ ? blen_m[3:0] : state == S_LRQ ? l_len_m[3:0] : 4'd3;

    wire want = !freeze && (flush ? (r_cur != r_end || have != 5'd0) : r_cur < r_end);
    assign busy = state != S_IDLE || want;

    always @(posedge clk) begin
        if (!rst_n) begin
            state      <= S_IDLE;
            r_start    <= 21'd0;
            r_end      <= 21'd0;
            r_cur      <= 21'd0;
            xbus       <= 1'b0;
            freeze     <= 1'b0;
            flush      <= 1'b0;
            pipe_busy  <= 1'b0;
            start_pend <= 1'b0;
            irq        <= 1'b0;
            reg_ready  <= 1'b0;
            dp_ready   <= 1'b0;
            have       <= 5'd0;
            rcnt       <= 2'd0;
        end else begin
            if (dp_clear)
                irq <= 1'b0;
            // A pixel into this pipeline, or a copied one into the buffer.
            if (g_v)
                xq <= xq + 10'd1;
            if (g_v || c_we)
                gi <= gi + 4'd1;
            if (vb)
                slot <= filt ? slot + 2'd1 : 2'd0;

            case (state)
                S_IDLE: begin
                    if (!freeze && flush) begin
                        r_cur <= r_end;
                        have  <= 5'd0;
                    end else if (want) begin
                        state <= S_FREQ;
                    end
                end
                S_FREQ: begin
                    rcnt <= 2'd0;
                    if (cmd_ready)
                        state <= S_FDAT;
                end
                S_FDAT: begin
                    if (rd_valid) begin
                        word <= {word[47:0], rd_data[15:0]};
                        rcnt <= rcnt + 2'd1;
                        if (rcnt == 2'd3) begin
                            r_cur <= r_cur + 21'd1;
                            state <= S_DEC;
                        end
                    end
                end
                S_DEC: begin
                    if (have == 5'd0)
                        w0 <= word[61:0];
                    // A triangle's three edges, in the order they come.
                    if (have == 5'd1) begin
                        r_st  <= word;
                        e_xl  <= word[59:32];
                        e_dxl <= word[29:0];
                    end
                    if (have == 5'd2) begin
                        e_xh  <= word[59:32];
                        e_dxh <= word[29:0];
                    end
                    if (have == 5'd3) begin
                        e_xm  <= word[59:32];
                        e_dxm <= word[29:0];
                    end
                    if (whole) begin
                        have  <= 5'd0;
                        state <= S_EXEC;
                    end else begin
                        have  <= have + 5'd1;
                        state <= S_IDLE;
                    end
                end
                S_EXEC: begin
                    state <= S_IDLE;
                    ta    <= ta_now;
                    tb    <= tb_now;
                    if (op[5:3] == 3'b001) begin
                        e_lm <= c[55];
                        e_yl <= c[45:32];
                        e_ym <= c[29:16];
                        e_yh <= c[13:0];
                        p_shade <= op[2];
                        p_tex   <= op[1];
                        p_rect  <= 1'b0;
                        // What a triangle draws in copy mode is not
                        // described: nothing, here.
                        if (!copy_mode)
                            state <= S_INIT;
                    end else if (op == 6'h24 || op == 6'h25 || op == 6'h36) begin
                        // A left-major primitive with upright edges; in fill
                        // and copy mode its last line counts whatever its
                        // fraction.
                        e_lm  <= 1'b1;
                        e_yh  <= {2'd0, c[11:0]};
                        e_ym  <= {2'd0, c[43:34], om_cyc[1] ? 2'b11 : c[33:32]};
                        e_yl  <= {2'd0, c[43:34], om_cyc[1] ? 2'b11 : c[33:32]};
                        e_xh  <= {2'd0, c[23:12], 14'd0};
                        e_xm  <= {2'd0, c[55:44], 14'd0};
                        e_xl  <= {2'd0, c[55:44], 14'd0};
                        e_dxh <= 30'd0;
                        e_dxm <= 30'd0;
                        e_dxl <= 30'd0;
                        p_shade <= 1'b0;
                        p_tex   <= 1'b0;
                        p_rect  <= 1'b1;
                        // A plain rectangle is a textured one with every
                        // texture attribute zero.
                        if (op == 6'h36)
                            r_st <= 64'd0;
                        r_flip <= op == 6'h25;
                        r_x0   <= c[23:14];
                        r_y0   <= c[11:2];
                        state  <= S_INIT;
                    end else if (op == 6'h30 || op == 6'h33 || op == 6'h34) begin
                        ld_kind  <= op == 6'h33 ? L_BLOCK : op == 6'h34 ? L_TILE : L_TLUT;
                        ld_32    <= op != 6'h30 && ta_now[43:42] == 2'd3;
                        ld_sl    <= op_block ? c[55:44] : {2'd0, c[55:46]};
                        ld_tl    <= op_block ? c[43:32] : {2'd0, c[43:34]};
                        ld_dxt   <= c[11:0];
                        ld_row   <= 10'd0;
                        ld_rows  <= c[11:2] - c[43:34];
                        ld_words <= lc_w;
                        if (lc_ok && lc_w != 11'd0)
                            state <= S_LD0;
                    end else begin
                        case (op)
                            6'h29: begin
                                pipe_busy <= 1'b0;
                                irq       <= 1'b1;
                            end
                            6'h2A: begin
                                key_center[15:0] <= {c[31:24], c[15:8]};
                                key_scale[15:0]  <= {c[23:16], c[7:0]};
                            end
                            6'h2B: begin
                                key_center[23:16] <= c[15:8];
                                key_scale[23:16]  <= c[7:0];
                            end
                            6'h2C: begin
                                k4 <= c[17:9];
                                k5 <= c[8:0];
                            end
                            6'h2D: begin
                                sc_xh    <= c[55:44];
                                sc_yh    <= c[43:32];
                                sc_xl    <= c[23:12];
                                sc_yl    <= c[11:0];
                                sc_field <= c[25];
                                sc_odd   <= c[24];
                            end
                            6'h2F: begin
                                om_cyc <= c[53:52];
                                om_p   <= c[31:30];
                                om_cvg <= c[9:8];
                                om_aa  <= c[3];
                                om_ad  <= c[1];
                                om_ac  <= c[0];
                                om_tlut <= c[47];
                                om_ia   <= c[46];
                                om_persp <= c[51];
                                om_filt <= c[45];
                                om_mid  <= c[44];
                            end
                            6'h37: fill <= c[31:0];
                            6'h38: fog <= c[31:8];
                            6'h39: blend <= c[31:0];
                            6'h3A: begin
                                prim_lod <= c[39:32];
                                prim     <= c[31:0];
                            end
                            6'h3B: env <= c[31:0];
                            6'h3C: begin
                                cc_a <= c[40:37];
                                cc_c <= c[36:32];
                                cc_b <= c[27:24];
                                ca_a <= c[23:21];
                                ca_c <= c[20:18];
                                cc_d <= c[8:6];
                                ca_b <= c[5:3];
                                ca_d <= c[2:0];
                            end
                            6'h3D: begin
                                tex_size  <= c[52:51];
                                tex_width <= {1'b0, c[41:32]} + 11'd1;
                                tex_addr  <= c[23:0];
                            end
                            6'h3F: begin
                                img_size  <= c[52:51];
                                img_width <= {1'b0, c[41:32]} + 11'd1;
                                img_addr  <= c[23:0];
                            end
                            default: ;
                        endcase
                    end
                end
                S_INIT: begin
                    major    <= {e_xh[27:1], 1'b0};
                    minor    <= {e_xm[27:1], 1'b0};
                    dq_major <= {e_dxh[29:3], 1'b0};
                    dq_minor <= {e_dxm[29:3], 1'b0};
                    k        <= {e_yh[13:2], 2'b00};
                    state    <= S_WALK;
                end
                S_WALK: begin
                    if (!walking) begin
                        state <= S_IDLE;
                    end else begin
                        case (k[1:0])
                            2'd0: begin
                                sp_l0 <= l_clip;
                                sp_r0 <= r_clip;
                            end
                            2'd1: begin
                                sp_l1 <= l_clip;
                                sp_r1 <= r_clip;
                            end
                            2'd2: begin
                                sp_l2 <= l_clip;
                                sp_r2 <= r_clip;
                            end
                            2'd3: begin
                                sp_l3 <= l_clip;
                                sp_r3 <= r_clip;
                            end
                        endcase
                        case (k[1:0])
                            2'd0: sp_v <= {3'd0, v_now};
                            2'd1: sp_v[1] <= v_now;
                            2'd2: sp_v[2] <= v_now;
                            2'd3: sp_v[3] <= v_now;
                        endcase
                        all_under <= und_n;
                        all_over  <= ovr_n;
                        sp_y      <= k[11:2];
                        sp_ln     <= k[13:2] - e_yh[13:2];
                        if (k[1:0] == (lean_out ? 2'd0 : 2'd3))
                            mx <= major;
                        major     <= major + dq_major;
                        minor     <= minor_e + dq_min_e;
                        dq_minor  <= dq_min_e;
                        k         <= k + 14'd1;
                        if (line_ok)
                            state <= S_SPAN0;
                    end
                end
                S_SPAN0: begin
                    lx    <= lx_n;
                    rx    <= rx_n;
                    yw    <= sp_y * img_width;
                    state <= S_SPAN1;
                end
                S_SPAN1: begin
                    wa     <= byte_s[23:1];
                    s_odd  <= byte_s[0];
                    e_even <= !byte_e[0];
                    rb     <= row_b[1:0];
                    nleft  <= n_fill;
                    j      <= 12'd0;
                    pleft  <= pixels;
                    xq     <= lx;
                    xt     <= lx;
                    an     <= p_shade ? 4'd0 : 4'd4;
                    state  <= !drawable ? S_WALK : fill_mode ? S_BREQ
                            : ((p_shade || p_tex) && !copy_mode) ? S_ATTR : S_CHUNK;
                end
                S_ATTR: begin
                    an <= an + 4'd1;
                    if (an == (p_tex ? 4'd7 : 4'd4))
                        state <= S_CHUNK;
                end
                S_CHUNK: begin
                    gcnt  <= c_n;
                    gi    <= 4'd0;
                    fs    <= 2'd0;
                    slot  <= 2'd0;
                    pleft <= pleft - {6'd0, c_n};
                    nleft <= img_size == 2'd3 ? {6'd0, c_n, 1'b0} : {7'd0, c_n};
                    j     <= 12'd0;
                    state <= S_PIX;
                end
                S_PIX: begin
                    if (gcnt != 5'd0) begin
                        if (!tex_path || fs_last) begin
                            xt   <= xt + 10'd1;
                            gcnt <= gcnt - 5'd1;
                        end
                        if (tex_path)
                            fs <= fs_last ? 2'd0 : fs + 2'd1;
                    end else if (idle_pipe) begin
                        state <= S_BREQ;
                    end
                end
                S_BREQ: begin
                    bcnt <= blen;
                    if (cmd_ready)
                        state <= S_BDAT;
                end
                S_BDAT: begin
                    if (wr_ready) begin
                        wa    <= wa + 23'd1;
                        j     <= j + 12'd1;
                        nleft <= nleft - 12'd1;
                        bcnt  <= bcnt - 5'd1;
                        if (bcnt == 5'd1)
                            state <= nleft != 12'd1 ? S_BREQ
                                   : (fill_mode || pleft == 11'd0) ? S_WALK : S_CHUNK;
                    end
                end
                S_LD0: begin
                    ld_pix <= ld_pidx;
                    ld_w   <= 11'd0;
                    ld_cnt <= 22'd0;
                    state  <= S_LD1;
                end
                S_LD1: begin
                    sw     <= ld_from[23:1];
                    skip   <= ld_from[0];
                    bleft  <= ld_bytes;
                    swords <= ld_srcw[13:1];
                    bi     <= 3'd0;
                    wto    <= wto_f;
                    wodd   <= ld_line[0];
                    state  <= S_LRQ;
                end
                S_LRQ: begin
                    lbn  <= l_len;
                    fcnt <= 5'd0;
                    if (cmd_ready)
                        state <= S_LRD;
                end
                S_LRD: begin
                    if (rd_valid) begin
                        fcnt   <= fcnt + 5'd1;
                        sw     <= sw + 23'd1;
                        swords <= swords - 13'd1;
                        if (fcnt + 5'd1 == lbn) begin
                            fidx  <= 5'd0;
                            fph   <= 1'b0;
                            state <= S_LWR;
                        end
                    end
                end
                S_LWR: begin
                    if (!f_more) begin
                        // The burst is used up: another, the next row, or
                        // the end.
                        if (bleft != 14'd0) begin
                            state <= S_LRQ;
                        end else if (ld_kind == L_TILE && ld_row != ld_rows) begin
                            ld_row <= ld_row + 10'd1;
                            state  <= S_LD0;
                        end else begin
                            state <= S_IDLE;
                        end
                    end else begin
                        fph <= !fph;
                        if (fph)
                            fidx <= fidx + 5'd1;
                        if (skip) begin
                            skip <= 1'b0;
                        end else if (bleft != 14'd0) begin
                            bleft <= bleft - 14'd1;
                            bi    <= bi + 3'd1;
                            if (ld_kind == L_TLUT) begin
                                if (!bi[0]) begin
                                    e0 <= f_byte;
                                end else begin
                                    e1    <= f_byte;
                                    tc    <= 2'd0;
                                    state <= S_LTL;
                                end
                            end else if (bi == 3'd7) begin
                                ld_w   <= ld_w + 11'd1;
                                ld_cnt <= ld_cnt + {10'd0, ld_dxt};
                                state  <= S_LADV;
                            end
                        end
                    end
                end
                S_LADV: begin
                    wto   <= wto_f;
                    wodd  <= ld_line[0];
                    state <= S_LWR;
                end
                S_LTL: begin
                    tc <= tc + 2'd1;
                    if (tc == 2'd3) begin
                        wto   <= wto + 9'd1;
                        state <= S_LWR;
                    end
                end
                default: state <= S_IDLE;
            endcase

            // The register ports; a write lands whatever the list is doing.
            reg_ready <= cpu_act;
            dp_ready  <= rsp_act;
            if (cpu_act)
                reg_rdata <= rd_mux;
            if (rsp_act)
                dp_rdata <= rd_mux;
            if (act && a_we) begin
                case (a_addr)
                    3'd0: begin
                        // Taken once, then held until END is written.
                        if (!start_pend) begin
                            r_start    <= a_wd[23:3];
                            start_pend <= 1'b1;
                        end
                    end
                    3'd1: begin
                        r_end <= a_wd[23:3];
                        if (start_pend) begin
                            r_cur      <= r_start;
                            start_pend <= 1'b0;
                            have       <= 5'd0;
                        end
                        if (!freeze && !flush)
                            pipe_busy <= 1'b1;
                    end
                    3'd3: begin
                        xbus   <= a_wd[1] | (xbus & ~a_wd[0]);
                        freeze <= a_wd[3] | (freeze & ~a_wd[2]);
                        flush  <= a_wd[5] | (flush & ~a_wd[4]);
                        if (!(a_wd[3] | (freeze & ~a_wd[2])) && !(a_wd[5] | (flush & ~a_wd[4])))
                            pipe_busy <= 1'b1;
                    end
                    default: ;
                endcase
            end
        end
    end
endmodule
