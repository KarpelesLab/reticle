// n64_rdp — the Nintendo 64's rasteriser, as far as it is built.
//
// What is here: the DP registers and the transfer they start; the fetch
// of a command list from RDRAM and the decode of every command's length;
// the attribute commands this stage uses; the edge walker with scissor
// and coverage; fill mode; TMEM, its three loads and the tile
// descriptors; copy mode from a 16-bit texel to a 16-bit image; and
// 1-cycle mode for a flat or a shaded primitive — shade interpolated over a triangle, the colour combiner
// over SHADE and its register inputs, the blender's first input passed
// through — written to 16- and 32-bit images with the ninth bits, in
// bursts.
//
// What is not, and README.md lists it: textured pixels outside copy
// mode, depth, blending, the Z-buffer, image read, 2-cycle mode's first
// cycle, XBUS, an 8-bit image outside fill mode.
//
// The specification is the executor's RDP, tests/n64/rdp.rs, rule for
// rule; where each rule was read, and which of them a console's
// framebuffers hold, is said there and in docs/n64.md section 10.
//
// How it goes. One primitive is in flight at a time. A scanline is
// walked a subline a clock. A shaded triangle's attributes are then
// brought to the line's first pixel by one datapath stepped over them, a
// clock an attribute and one more, its three products in DSP48E1s. The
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
                3'd3: in_a = {2'd0, prim};
                3'd4: in_a = {2'd0, shade};
                3'd5: in_a = {2'd0, env};
                3'd6: in_a = 10'd256;
                default: in_a = 10'd0;
            endcase
            case (sel_b[2:0])
                3'd3: in_b = {2'd0, prim};
                3'd4: in_b = {2'd0, shade};
                3'd5: in_b = {2'd0, env};
                3'd6: in_b = 10'd256;
                default: in_b = 10'd0;
            endcase
            case (sel_c[2:0])
                3'd3: in_c = {2'd0, prim};
                3'd4: in_c = {2'd0, shade};
                3'd5: in_c = {2'd0, env};
                3'd6: in_c = {2'd0, prim_lod};
                default: in_c = 10'd0;
            endcase
            case (sel_d)
                3'd3: in_d = {2'd0, prim};
                3'd4: in_d = {2'd0, shade};
                3'd5: in_d = {2'd0, env};
                3'd6: in_d = 10'd256;
                default: in_d = 10'd0;
            endcase
        end else begin
            case (sel_a)
                4'd3: in_a = {2'd0, prim};
                4'd4: in_a = {2'd0, shade};
                4'd5: in_a = {2'd0, env};
                4'd6: in_a = 10'd256;
                default: in_a = 10'd0;
            endcase
            case (sel_b)
                4'd3: in_b = {2'd0, prim};
                4'd4: in_b = {2'd0, shade};
                4'd5: in_b = {2'd0, env};
                4'd6: in_b = {2'd0, key_c};
                4'd7: in_b = k4_s;
                default: in_b = 10'd0;
            endcase
            case (sel_c)
                5'd3:  in_c = {2'd0, prim};
                5'd4:  in_c = {2'd0, shade};
                5'd5:  in_c = {2'd0, env};
                5'd6:  in_c = {2'd0, key_s};
                5'd10: in_c = {2'd0, prim_a};
                5'd11: in_c = {2'd0, shade_a};
                5'd12: in_c = {2'd0, env_a};
                5'd14: in_c = {2'd0, prim_lod};
                5'd15: in_c = k5_s;
                default: in_c = 10'd0;
            endcase
            case (sel_d)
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

// One texture coordinate, s10.5 in 32 bits, as a texel index of a tile
// for copy mode: shifted as the tile says, made relative to the tile's
// corner, then mirrored and masked. No clamp.
module n64_rdp_wrap (
    input  wire signed [31:0] coord,
    input  wire [3:0]  shift,       // 0 to 10 right, 11 to 15 left by 16 less it
    input  wire [11:0] low,         // the tile's corner, u10.2
    input  wire        mirror,
    input  wire [3:0]  mask,        // bits kept; none keeps all
    output wire [9:0]  texel
);
    wire [4:0]         left    = 5'd16 - {1'b0, shift};
    wire signed [31:0] shifted = shift <= 4'd10 ? coord >>> shift : coord << left;
    wire signed [31:0] rel     = shifted - $signed({17'd0, low, 3'd0});
    wire [15:0]        whole   = rel[20:5];
    wire [15:0]        bit_m   = whole >> mask;
    wire [15:0]        turned  = (mirror && bit_m[0]) ? ~whole : whole;
    wire [15:0]        keep    = (16'd1 << mask) - 16'd1;
    wire [15:0]        kept    = mask == 4'd0 ? whole : (turned & keep);
    assign texel = kept[9:0];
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
    reg        om_aa, om_ac, om_ad, om_tlut;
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
    wire [2:0]  tix    = op == 6'h36 ? 3'd0 : c[26:24];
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
    reg [23:0] tb;                      // low S and low T: all a draw reads
    wire [1:0]  t_size    = ta[43:42];
    wire [8:0]  t_line    = ta[41:33];
    wire [8:0]  t_tmem    = ta[32:24];
    wire [3:0]  t_pal     = ta[23:20];
    wire        t_mir_t   = ta[18];
    wire [3:0]  t_mask_t  = ta[17:14];
    wire [3:0]  t_shift_t = ta[13:10];
    wire        t_mir_s   = ta[8];
    wire [3:0]  t_mask_s  = ta[7:4];
    wire [3:0]  t_shift_s = ta[3:0];
    wire [11:0] t_sl      = tb[23:12];
    wire [11:0] t_tl      = tb[11:0];

    // A rectangle's texture coordinates: S, T, DsDx, DtDy; whether it is
    // flipped; its upper-left pixel.
    reg [63:0] r_st;
    reg        r_flip;
    reg [9:0]  r_x0, r_y0;

    // ---- the primitive ---------------------------------------------------------
    reg        e_lm, p_shade;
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

    // ---- a triangle's shade ----------------------------------------------------
    // The coefficient words go to the four channels sixteen bits each as
    // they are fetched: words 4 to 11 of a triangle that has them.
    wire        sh_ld = state == S_DEC && w0[61:59] == 3'b001 && w0[58]
                      && have >= 5'd4 && have < 5'd12;
    reg  [2:0]  an;
    wire [19:0] a_v;
    wire [1:0]  off_x, off_y;
    wire        v1_step;
    wire [99:0]  sh_start;
    wire [127:0] sh_dx;
    wire [107:0] sh_de, sh_dy;
    wire [31:0]  sh_now;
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
                .v_d   (a_v),
                .step  (v1_step),
                .off_x (off_x),
                .off_y (off_y),
                .shade (sh_now[31 - 8 * g -: 8])
            );
        end
    endgenerate

    // One datapath brings an attribute to a line's first pixel, an
    // attribute a clock and its sum the clock after:
    //   the edge's value   START + DE * lines, less its low nine bits
    //   back up the edge   + 3/4 (DE - DY), each less its low nine bits,
    //                      when the value was taken on the last subline
    //   to the pixel       - the edge's eight bits of fraction * DX's
    //                      upper 24; then the low ten bits dropped
    //   along the line     + DX less its low five * pixels from the edge's
    reg  [24:0] a_start;
    reg  [31:0] a_dx;
    reg  [26:0] a_de, a_dy;
    always @(*) begin
        case (an[1:0])
            2'd0: begin
                a_start = sh_start[24:0];
                a_dx    = sh_dx[31:0];
                a_de    = sh_de[26:0];
                a_dy    = sh_dy[26:0];
            end
            2'd1: begin
                a_start = sh_start[49:25];
                a_dx    = sh_dx[63:32];
                a_de    = sh_de[53:27];
                a_dy    = sh_dy[53:27];
            end
            2'd2: begin
                a_start = sh_start[74:50];
                a_dx    = sh_dx[95:64];
                a_de    = sh_de[80:54];
                a_dy    = sh_dy[80:54];
            end
            default: begin
                a_start = sh_start[99:75];
                a_dx    = sh_dx[127:96];
                a_de    = sh_de[107:81];
                a_dy    = sh_dy[107:81];
            end
        endcase
    end
    wire signed [24:0] f_de   = a_de[24:0];
    wire signed [12:0] f_ln   = {1'b0, sp_ln};
    wire signed [37:0] p_edge = f_de * f_ln;
    wire signed [23:0] f_dx8  = a_dx[31:8];
    wire signed [8:0]  f_frac = {1'b0, mx[15:8]};
    wire signed [32:0] p_frac = f_dx8 * f_frac;
    wire signed [19:0] f_dx5  = a_dx[24:5];
    wire signed [12:0] f_nx   = {3'b000, lx} - {mx[27], mx[27:16]};
    wire signed [32:0] p_run  = f_dx5 * f_nx;
    wire [17:0] a_t  = a_de[26:9] - a_dy[26:9];
    wire [17:0] a_t3 = a_t + {a_t[16:0], 1'b0};
    reg  [24:0] m_s, m_e, m_f;
    reg  [19:0] m_x;
    reg  [17:0] m_d;
    always @(posedge clk) begin
        m_s <= a_start;
        m_e <= p_edge[24:0];
        m_f <= p_frac[24:0];
        m_x <= p_run[19:0];
        m_d <= lean_out ? 18'd0 : a_t3;
    end
    wire [24:0] a_edge = m_s + m_e;
    wire [24:0] a_base = {a_edge[24:9], 9'd0} + {m_d, 7'd0} - m_f;
    assign a_v = {a_base[24:10], 5'd0} + m_x;

    // ---- the pixel pipeline ------------------------------------------------------
    reg  [4:0]  gcnt;
    reg  [3:0]  gi;
    wire        g_v = state == S_PIX && gcnt != 5'd0;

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

    // ---- copy mode: a texel to a pixel -------------------------------------------
    // Its own pipeline, off the same pixel offered:
    //   0  DsDx and DtDy times the pixels along and the lines down
    //   1  S and T; each shifted, made relative, mirrored and masked
    //   2  the row's place in TMEM: the tile's line times T
    //   3  the texel's address; TMEM read
    //   4  the texel out of its word; the palette read
    //   5  the texel or its palette entry, and alpha compare; the buffer
    wire [9:0]  c_dx = xq - r_x0;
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
    reg         vc1, vc2, vc3, vc4, vc5;
    reg  [3:0]  ic1, ic2, ic3, ic4, ic5;
    // In copy mode S moves a quarter of DsDx a pixel: the part moves
    // four pixels a step. Flipped, it is T that follows X.
    wire signed [26:0] step_s = r_flip ? ps1 : ps1 >>> 2;
    wire signed [26:0] step_t = r_flip ? pt1 >>> 2 : pt1;
    wire signed [27:0] sum_s  = $signed({st_s0, 5'd0}) + step_s;
    wire signed [27:0] sum_t  = $signed({st_t0, 5'd0}) + step_t;
    wire [9:0]  ss_w, ts_w;
    n64_rdp_wrap u_wrap_s (
        .coord  ({{9{sum_s[27]}}, sum_s[27:5]}),
        .shift  (t_shift_s),
        .low    (t_sl),
        .mirror (t_mir_s),
        .mask   (t_mask_s),
        .texel  (ss_w)
    );
    n64_rdp_wrap u_wrap_t (
        .coord  ({{9{sum_t[27]}}, sum_t[27:5]}),
        .shift  (t_shift_t),
        .low    (t_tl),
        .mirror (t_mir_t),
        .mask   (t_mask_t),
        .texel  (ts_w)
    );
    reg  [9:0]  ss2, ts2, ss3;
    wire [18:0] pr_row = t_line * ts2;
    reg  [8:0]  row3;
    reg         todd3;
    // A texel's byte address: the row's, plus S in the tile's size, with
    // bit 2 turned on an odd row. A 32-bit texel is at half that address
    // in both halves.
    wire [8:0]  tx_row = t_tmem + row3;
    wire [11:0] tx_off = t_size == 2'd0 ? {3'd0, ss3[9:1]} : t_size == 2'd1 ? {2'd0, ss3}
                                                            : {1'b0, ss3, 1'b0};
    wire [11:0] tx_a   = ({tx_row, 3'd0} + tx_off) ^ {9'd0, todd3, 2'b00};
    wire [10:0] tx_a32 = ({tx_row, 2'd0} + {ss3, 1'b0}) ^ {8'd0, todd3, 2'b00};
    assign tr_word = t_size == 2'd3 ? tx_a32[10:1] : tx_a[10:1];
    reg         half4, odd4, nib4;
    wire [7:0]  tx_even = half4 ? q_he : q_le;
    wire [7:0]  tx_odd  = half4 ? q_ho : q_lo;
    wire [7:0]  tx_byte = odd4 ? tx_odd : tx_even;
    wire [3:0]  tx_nib  = nib4 ? tx_byte[3:0] : tx_byte[7:4];
    // A CI4's index has the tile's palette above it.
    assign pal_ix = t_size == 2'd0 ? {t_pal, tx_nib} : tx_byte;
    reg  [15:0] raw5;
    wire [15:0] c_value = om_tlut ? {q_pe, q_po} : raw5;
    // On a 16-bit image alpha compare passes a texel whose lowest bit is
    // set.
    wire        c_put   = !(om_ac && !c_value[0]);
    always @(posedge clk) begin
        ps1   <= pr_s;
        pt1   <= pr_t;
        vc1   <= g_v;
        ic1   <= gi;
        ss2   <= ss_w;
        ts2   <= ts_w;
        vc2   <= vc1;
        ic2   <= ic1;
        row3  <= pr_row[8:0];
        ss3   <= ss2;
        todd3 <= ts2[0];
        vc3   <= vc2;
        ic3   <= ic2;
        vc4   <= vc3;
        ic4   <= ic3;
        half4 <= tx_a[11];
        odd4  <= tx_a[0];
        nib4  <= ss3[0];
        vc5   <= vc4;
        ic5   <= ic4;
        raw5  <= {tx_even, tx_odd};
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
    always @(posedge clk) begin
        if (copy_mode ? vc5 : v4)
            pbuf[copy_mode ? ic5 : i4] <= copy_mode ? {c_put, 11'd0, c_value}
                                                    : {put4 && draws, cw4, rgb};
    end
    wire        idle_pipe = !(v1 || v2 || v3 || v4 || vc1 || vc2 || vc3 || vc4 || vc5);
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
                    tb    <= tb_now[47:24];
                    if (op[5:3] == 3'b001) begin
                        e_lm <= c[55];
                        e_yl <= c[45:32];
                        e_ym <= c[29:16];
                        e_yh <= c[13:0];
                        p_shade <= op[2];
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
                    an     <= 3'd0;
                    state  <= !drawable ? S_WALK : fill_mode ? S_BREQ
                            : (p_shade && !copy_mode) ? S_ATTR : S_CHUNK;
                end
                S_ATTR: begin
                    an <= an + 3'd1;
                    if (an == 3'd4)
                        state <= S_CHUNK;
                end
                S_CHUNK: begin
                    gcnt  <= c_n;
                    gi    <= 4'd0;
                    pleft <= pleft - {6'd0, c_n};
                    nleft <= img_size == 2'd3 ? {6'd0, c_n, 1'b0} : {7'd0, c_n};
                    j     <= 12'd0;
                    state <= S_PIX;
                end
                S_PIX: begin
                    if (gcnt != 5'd0) begin
                        xq   <= xq + 10'd1;
                        gi   <= gi + 4'd1;
                        gcnt <= gcnt - 5'd1;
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
