// n64_rdp — the Nintendo 64's rasteriser, as far as it is built.
//
// What is here: the DP registers and the transfer they start; the fetch
// of a command list from RDRAM or DMEM and the decode of its commands;
// the attribute commands this stage uses; the edge walker with scissor
// and coverage; fill mode; TMEM, its three loads and the tile
// descriptors; copy mode from a 16-bit texel to a 16-bit image; and
// 1-cycle and 2-cycle mode for a flat, a shaded or a textured primitive
// — shade, the texture's coordinates and depth interpolated over a
// triangle, the perspective division, a tile's shift, clamp, mirror and
// mask, a texel of any format the model has, point sampled or
// filtered, a second texture, both cycles of the colour combiner, the
// alpha fixup, image read, both passes of the blender, the depth
// compare and update against a Z-buffer, and dither — written to 16-
// and 32-bit images with the ninth bits, in bursts.
//
// What is not, and README.md lists it: level of detail, noise, alpha
// dither, an 8-bit image outside fill mode.
//
// The specification is the executor's RDP, tests/n64/rdp.rs, rule for
// rule; where each rule was read, and which of them a console's
// framebuffers hold, is said there and in docs/n64.md section 10.
//
// How it goes. One primitive is in flight at a time. A scanline is
// walked a subline a clock. A triangle's attributes are then brought to
// the line's first pixel by one datapath stepped over them, a clock an
// attribute and one more, its three products in DSP48E1s. The
// line is drawn in pieces of up to sixteen pixels: a piece's depth and
// then its colour are read in bursts when the modes ask, its pixels go
// down the pixel pipeline one a clock into a small buffer, and the
// buffer goes out as bursts that never cross a 512-word row
// (docs/n64.md 3.3), the colour and then the depth. Fill mode goes
// round the pipeline, straight to the bursts.
//
// The pixel pipeline, a stage a clock:
//   0  the pixel offered: its X, and its eight samples against the
//      line's four sublines
//   1  coverage counted; SHADE and depth corrected to the first covered
//      sample, SHADE clamped
//   2  the combiner's four inputs chosen, A - B formed
//   3  (A - B) * C + D with its half: a DSP48E1 a channel
//   4  clamp, alpha compare, the alpha fixup; memory's depth taken apart
//      and compared with the pixel's
//   5  the blender, a pass in two stages; into the buffer
// and in 2-cycle mode 2 and 3, and the blender, twice. Dither is made
// as the buffer goes out.
//
// A pixel whose combiner reads the texture goes down the texture's
// pipeline first, which is described where it is, and enters this one
// at stage 0 when its texel is two clocks from stage 2.

// One channel of shade: its coefficients as a triangle gives them, its
// value at the pixel in stage 1, and SHADE as the combiner sees it.
//
// Only what reaches the nine bits from bit 16 is kept: the value's low
// 25 bits, DE and DY's low 27 (a quarter of each is taken), and all of
// DX, whose upper 24 bits, less the lowest, are multiplied.
//
// The correction to the first covered sample is taken without the low
// fourteen bits of anything: a quarter of DX's bits 26:14 for each
// quarter across and of DY's for each down, in 13 bits, of which bits
// 12:2 are added to the value's bits 24:14 (angrylion-rdp-plus,
// measured; this was all of DX and DY, with the sum's bits 26:2 added
// to the whole value, docs/n64.md section 10). Depth's is the same
// without ten bits (n64_rdp_zattr).
module n64_rdp_shade #(
    parameter SS_ENABLE = 0
) (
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
    output wire [7:0]  shade,
    // Save-state: this channel's flip-flops, loaded on `ss_we`.
    output wire [130:0] ss_o,
    input  wire [130:0] ss_i,
    input  wire         ss_we
);
    wire ss_load = (SS_ENABLE != 0) & ss_we;
    reg [19:0] v;
    assign ss_o = (SS_ENABLE != 0) ? {v, start, dx, de, dy} : 131'd0;
    always @(posedge clk) begin
        if (ss_load) begin
            {v, start, dx, de, dy} <= ss_i;
        end else begin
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
    end
    // The value's bits 24:14 plus a quarter of DX's bits 26:14 for each
    // quarter across and of DY's for each down, the sum's two low bits
    // dropped.
    wire [12:0] corr = (off_x[0] ? dx[26:14] : 13'd0) + (off_x[1] ? {dx[25:14], 1'b0} : 13'd0)
                     + (off_y[0] ? dy[26:14] : 13'd0) + (off_y[1] ? {dy[25:14], 1'b0} : 13'd0);
    wire [10:0] at   = v[19:9] + corr[12:2];
    wire [8:0]  nine = at[10:2];
    assign shade = !nine[8] ? nine[7:0] : !nine[7] ? 8'hFF : 8'h00;
endmodule

// One channel of the colour combiner: its four inputs chosen, then
// (A - B) * C + D * 256 + 128 in a DSP48E1 — the difference and the
// other two in its input registers, the sum in its P — of which the nine
// bits from bit 8 are the result. ALPHA is the fourth channel, whose
// selects are three bits and mean other things.
module n64_rdp_comb #(
    parameter ALPHA = 0,
    parameter SS_ENABLE = 0
) (
    input  wire       clk,
    // Save-state: this channel's pipeline flip-flops, loaded on `ss_we`.
    output wire [47:0] ss_o,
    input  wire [47:0] ss_i,
    input  wire        ss_we,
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
    input  wire [7:0] tex1,
    input  wire [7:0] tex1_a,
    // The cycle before's result, this channel's and alpha's: nine bits
    // signed, or nothing in a first cycle.
    input  wire [9:0] comb,
    input  wire [9:0] comb_al,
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
    // COMBINED has two extensions. A and B have the clamp's range
    // (-128 to 383). Only the multiplier C takes signed nine bits.
    // D is shifted left eight, so its extension falls above p[16].
    wire [9:0] comb_ab = {&comb[8:7], comb[8:0]};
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
                3'd0: in_a = comb_ab;
                3'd1: in_a = {2'd0, tex_a};
                3'd2: in_a = {2'd0, tex1_a};
                3'd3: in_a = {2'd0, prim};
                3'd4: in_a = {2'd0, shade};
                3'd5: in_a = {2'd0, env};
                3'd6: in_a = 10'd256;
                default: in_a = 10'd0;
            endcase
            case (sel_b[2:0])
                3'd0: in_b = comb_ab;
                3'd1: in_b = {2'd0, tex_a};
                3'd2: in_b = {2'd0, tex1_a};
                3'd3: in_b = {2'd0, prim};
                3'd4: in_b = {2'd0, shade};
                3'd5: in_b = {2'd0, env};
                3'd6: in_b = 10'd256;
                default: in_b = 10'd0;
            endcase
            case (sel_c[2:0])
                3'd1: in_c = {2'd0, tex_a};
                3'd2: in_c = {2'd0, tex1_a};
                3'd3: in_c = {2'd0, prim};
                3'd4: in_c = {2'd0, shade};
                3'd5: in_c = {2'd0, env};
                3'd6: in_c = {2'd0, prim_lod};
                default: in_c = 10'd0;
            endcase
            case (sel_d)
                3'd0: in_d = comb;
                3'd1: in_d = {2'd0, tex_a};
                3'd2: in_d = {2'd0, tex1_a};
                3'd3: in_d = {2'd0, prim};
                3'd4: in_d = {2'd0, shade};
                3'd5: in_d = {2'd0, env};
                3'd6: in_d = 10'd256;
                default: in_d = 10'd0;
            endcase
        end else begin
            case (sel_a)
                4'd0: in_a = comb_ab;
                4'd1: in_a = {2'd0, tex};
                4'd2: in_a = {2'd0, tex1};
                4'd3: in_a = {2'd0, prim};
                4'd4: in_a = {2'd0, shade};
                4'd5: in_a = {2'd0, env};
                4'd6: in_a = 10'd256;
                default: in_a = 10'd0;
            endcase
            case (sel_b)
                4'd0: in_b = comb_ab;
                4'd1: in_b = {2'd0, tex};
                4'd2: in_b = {2'd0, tex1};
                4'd3: in_b = {2'd0, prim};
                4'd4: in_b = {2'd0, shade};
                4'd5: in_b = {2'd0, env};
                4'd6: in_b = {2'd0, key_c};
                4'd7: in_b = k4_s;
                default: in_b = 10'd0;
            endcase
            case (sel_c)
                5'd0:  in_c = comb;
                5'd1:  in_c = {2'd0, tex};
                5'd2:  in_c = {2'd0, tex1};
                5'd7:  in_c = comb_al;
                5'd9:  in_c = {2'd0, tex1_a};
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
                3'd0: in_d = comb;
                3'd1: in_d = {2'd0, tex};
                3'd2: in_d = {2'd0, tex1};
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
    wire ss_load = (SS_ENABLE != 0) & ss_we;
    assign ss_o = (SS_ENABLE != 0) ? {ab, cc, dd, p} : 48'd0;
    always @(posedge clk) begin
        if (ss_load) begin
            {ab, cc, dd, p} <= ss_i;
        end else begin
            ab <= {in_a[9], in_a} - {in_b[9], in_b};
            cc <= in_c;
            dd <= in_d;
            p  <= sum[16:0];
        end
    end
    assign nine = p[16:8];
endmodule

// One of a triangle's texture attributes — S, T or W — as the command
// gives it, and its value at the pixel in hand. All 32 bits count: the
// upper sixteen of the value are the coordinate, s10.5.
module n64_rdp_tattr #(
    parameter SS_ENABLE = 0
) (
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
    output wire [15:0] at,
    // Save-state: this coordinate's flip-flops, loaded on `ss_we`.
    output wire [154:0] ss_o,
    input  wire [154:0] ss_i,
    input  wire         ss_we
);
    wire ss_load = (SS_ENABLE != 0) & ss_we;
    reg [26:0] v;
    assign ss_o = (SS_ENABLE != 0) ? {v, start, dx, de, dy} : 155'd0;
    always @(posedge clk) begin
        if (ss_load) begin
            {v, start, dx, de, dy} <= ss_i;
        end else begin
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
    end
    assign at = v[26:11];
endmodule

// A triangle's depth: its four coefficients as the command's two words
// give them, its value at the pixel in hand, corrected to the first
// covered sample, and the pixel's depth from that, u15.3 — the value's
// bits 30:13 where its top two bits are 00 or 01, the farthest where
// they are 10 and nothing where they are 11 (`Rdp::depth`). And dz,
// which is the triangle's and not a pixel's: the sizes of DzDx's and
// DzDy's upper halves — a negative one's ones' complement — summed, and
// the number of bits the sum takes, held to 15 (angrylion-rdp-plus,
// measured; this was the two's complements' sum rounded up to a power
// of two, docs/n64.md section 10).
//
// The value is stepped by all of DX, where shade drops its low five
// bits (angrylion-rdp-plus; this stepped bits 31:5, as S, T and W are,
// docs/n64.md section 10). The correction is taken without the low ten
// bits of anything: a quarter of DX's bits 31:10 for each quarter across
// and of DY's for each down, in 24 bits, of which bits 23:2 are added to
// the value's bits 31:10. (It was all 32 bits of each, with bits 33:2 of
// the sum added, and depth went below nothing as nothing; both are
// angrylion-rdp-plus's, measured, docs/n64.md section 10.)
//
// The depth is registered twice: the correction in the stage after the
// pixel's coverage, the sum in the one after that.
module n64_rdp_zattr #(
    parameter SS_ENABLE = 0
) (
    input  wire        clk,
    input  wire        ld,
    input  wire        ld_hi,
    input  wire [63:0] ld_d,
    output reg  [31:0] start,
    output reg  [31:0] dx,
    output reg  [31:0] de,
    output reg  [31:0] dy,
    input  wire        v_we,
    input  wire [26:0] v_d,
    // DX's low five bits times the pixels from the edge, which the value
    // at the line's first pixel, bits 31:5, does not have.
    input  wire [18:0] v_lo,
    input  wire        step,
    input  wire [1:0]  off_x,
    input  wire [1:0]  off_y,
    output reg  [17:0] z,
    output reg  [3:0]  dz,
    // Save-state: depth's flip-flops, loaded on `ss_we`. The two clocked
    // blocks own disjoint fields, so each restores its own slice.
    output wire [241:0] ss_o,
    input  wire [241:0] ss_i,
    input  wire         ss_we
);
    wire ss_load = (SS_ENABLE != 0) & ss_we;
    reg [31:0] v;
    reg [21:0] v2, d2;
    always @(posedge clk) begin
        if (ss_load) begin
            {v, start, dx, de, dy} <= ss_i[82 +: 160];
        end else begin
            if (ld) begin
                if (ld_hi) begin
                    de <= ld_d[63:32];
                    dy <= ld_d[31:0];
                end else begin
                    start <= ld_d[63:32];
                    dx    <= ld_d[31:0];
                end
            end
            if (v_we)
                v <= {v_d, 5'd0} + {{13{v_lo[18]}}, v_lo};
            else if (step)
                v <= dx + v;
        end
    end
    wire [23:0] sx  = {{2{dx[31]}}, dx[31:10]};
    wire [23:0] sy  = {{2{dy[31]}}, dy[31:10]};
    wire [23:0] cor = (off_x[0] ? sx : 24'd0) + (off_x[1] ? {sx[22:0], 1'b0} : 24'd0)
                    + (off_y[0] ? sy : 24'd0) + (off_y[1] ? {sy[22:0], 1'b0} : 24'd0);
    // The value's bits 31:10, corrected.
    wire [21:0] sum = v2 + d2;
    // The sizes of DzDx's and DzDy's upper halves, a negative one's its
    // ones' complement (-8.0 is 7), summed; dz is how many bits that takes.
    wire [14:0] ax  = dx[31] ? ~dx[30:16] : dx[30:16];
    wire [14:0] ay  = dy[31] ? ~dy[30:16] : dy[30:16];
    reg  [15:0] dsum;
    function [3:0] bitlen15;
        input [14:0] x;
        begin
            bitlen15 = x[14] ? 4'd15 : x[13] ? 4'd14 : x[12] ? 4'd13 : x[11] ? 4'd12
                     : x[10] ? 4'd11 : x[9] ? 4'd10 : x[8] ? 4'd9 : x[7] ? 4'd8
                     : x[6] ? 4'd7 : x[5] ? 4'd6 : x[4] ? 4'd5 : x[3] ? 4'd4
                     : x[2] ? 4'd3 : x[1] ? 4'd2 : x[0] ? 4'd1 : 4'd0;
        end
    endfunction
    assign ss_o = (SS_ENABLE != 0) ? {v, start, dx, de, dy, v2, d2, z, dsum, dz} : 242'd0;
    always @(posedge clk) begin
        if (ss_load) begin
            {v2, d2, z, dsum, dz} <= ss_i[0 +: 82];
        end else begin
            v2   <= v[31:10];
            d2   <= cor[23:2];
            z    <= !sum[21] ? sum[20:3] : sum[20] ? 18'd0 : 18'h3FFFF;
            // The coefficients are still while a primitive is drawn, and are
            // loaded clocks before its first pixel: these two follow them.
            dsum <= {1'b0, ax} + {1'b0, ay};
            dz   <= dsum[15] ? 4'd15 : bitlen15(dsum[14:0]);
        end
    end
endmodule

// One texture coordinate as a tile sees it: shifted as the tile says and
// made relative to the tile's corner; then, when the tile clamps, held
// between its two corners, where it has no fraction. Past the far corner
// it is that corner's whole texel less the near one's (this was the
// difference of the corners taken whole, which nothing held;
// angrylion-rdp-plus has this, docs/n64.md section 10). The texel is the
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
    wire [10:0]        whole   = {1'b0, high[11:2]} - {1'b0, low[11:2]};
    wire [9:0]         top     = whole[10] ? 10'd0 : whole[9:0];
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

// One channel of the texture filter. A filtered pixel's texels
// come one a clock, the corner the fractions are nearest first: the
// second and third are that corner's two neighbours, each weighted by
// its fraction of thirty-two. Only mid-texel mode requests the fourth
// corner for the mean. Point sampled, a texel is the result.
//
// The product is made outside, of the neighbour less the first texel
// with 256 added so that it is never below nothing; the 256 fractions
// too many are taken off here.
module n64_rdp_filt1 #(
    parameter SS_ENABLE = 0
) (
    input  wire        clk,
    input  wire        v,
    input  wire        filt,
    input  wire [1:0]  slot,
    input  wire [5:0]  wt,
    input  wire        mid,
    input  wire [7:0]  t,
    output wire [9:0]  d,
    input  wire [13:0] prod,
    output wire [7:0]  res,
    // Save-state: this channel's accumulators, loaded on `ss_we`.
    output wire [31:0] ss_o,
    input  wire [31:0] ss_i,
    input  wire        ss_we
);
    reg  [7:0]  base;
    reg  [13:0] acc;
    reg  [9:0]  sum;
    assign d = {2'b01, t} - {2'b00, base};
    wire [13:0] acc_n = (slot == 2'd1 ? {1'b0, base, 5'd16} : acc) + prod - {wt, 8'd0};
    wire [9:0]  sum_n = sum + {2'd0, t};
    wire [9:0]  mean  = sum_n + 10'd2;
    // Normally the second neighbour completes the weighted sum.
    // Keep the fourth corner for the optional four-way average.
    assign res = !filt ? t : slot == 2'd2 ? acc_n[12:5]
               : mid ? mean[9:2] : acc[12:5];
    wire ss_load = (SS_ENABLE != 0) & ss_we;
    assign ss_o = (SS_ENABLE != 0) ? {base, acc, sum} : 32'd0;
    always @(posedge clk) begin
        if (ss_load) begin
            {base, acc, sum} <= ss_i;
        end else if (v && filt) begin
            case (slot)
                2'd0: begin
                    base <= t;
                    sum  <= {2'd0, t};
                end
                2'd3: ;
                default: begin
                    acc <= acc_n;
                    sum <= sum_n;
                end
            endcase
        end
    end
endmodule

// The filter's four channels, two to a multiplier: the two differences
// fourteen bits apart in one operand, which a product of ten bits by
// six — 511 by 32 at most — does not cross.
module n64_rdp_filt #(
    parameter SS_ENABLE = 0
) (
    input  wire        clk,
    input  wire        v,
    input  wire        filt,
    input  wire [1:0]  slot,
    input  wire [5:0]  wt,
    input  wire        mid,
    input  wire [31:0] t,
    output wire [31:0] res,
    // Save-state: the four channels' accumulators, loaded on `ss_we`.
    output wire [127:0] ss_o,
    input  wire [127:0] ss_i,
    input  wire         ss_we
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
            n64_rdp_filt1 #(.SS_ENABLE (SS_ENABLE)) u_ch (
                .clk  (clk),
                .v    (v),
                .filt (filt),
                .slot (slot),
                .wt   (wt),
                .mid  (mid),
                .t    (t[8 * c +: 8]),
                .d    (d[10 * c +: 10]),
                .prod (prod[14 * c +: 14]),
                .res  (res[8 * c +: 8]),
                .ss_o (ss_o[32 * c +: 32]),
                .ss_i (ss_i[32 * c +: 32]),
                .ss_we (ss_we)
            );
        end
    endgenerate
endmodule

// One texture read port. All copies receive the same loads. Each
// corner wraps, mirrors, addresses TMEM and selects its own palette
// entry, including on a seam or across odd and even rows.
module n64_rdp_tap #(
    parameter SS_ENABLE = 0,
    parameter SS_SYNC = 0
) (
    input wire clk, ss_load, ss_tmem_wr,
    input wire [9:0] ss_tmem_addr,
    input wire [47:0] ss_tmem_wd, tq_i,
    output wire [47:0] ss_tmem_rd, tq_o,
    input wire [162:0] ss_i,
    output wire [162:0] ss_o,
    input wire loading, tw_even, tw_odd, tw_half,
    input wire [9:0] tw_word,
    input wire [7:0] tw_de, tw_do,
    input wire [1:0] slot, tg_b, tg_c, tg_d, tg_e, tg_f,
    input wire filt, om_filt, om_ac, om_ia, om_tlut, om_mid, copy_mode, vb,
    input wire [15:0] si_b, ti_b,
    input wire [4:0] sf_b, tf_b,
    input wire [46:0] ta, ta2,
    output wire [15:0] copy_colour,
    output wire copy_put,
    output wire [31:0] colour,
    output wire [5:0] weight,
    output wire [1:0] index,
    output wire middle,
    output wire [4:0] valid
);
    wire [9:0]  tr_word;
    wire [7:0]  pal_ix;
    reg  [7:0]  tm_le [0:1023];
    reg  [7:0]  tm_lo [0:1023];
    reg  [7:0]  tm_he [0:1023];
    reg  [7:0]  tm_ho [0:1023];
    // The upper half again, as the palette: an entry's four copies, the
    // filter's four taps reading one each.
    reg  [7:0]  pl_e [0:1023];
    reg  [7:0]  pl_o [0:1023];
    reg  [1:0]  cor_c, cor_d, cor_e;
    wire [7:0]  q_le, q_lo, q_he, q_ho, q_pe, q_po;
    reg  [7:0]  r_le, r_lo, r_he, r_ho, r_pe, r_po;
    wire [47:0] raw_tq = {r_le, r_lo, r_he, r_ho, r_pe, r_po};
    reg         load_q;
    reg  [47:0] saved_tq;
    always @(posedge clk) begin
        load_q <= ss_load;
        if (ss_load) saved_tq <= tq_i;
    end
    assign {q_le, q_lo, q_he, q_ho, q_pe, q_po} =
        (SS_ENABLE != 0 && load_q) ? saved_tq : raw_tq;
    wire scan_tmem = (SS_SYNC != 0) && ss_load;
    wire [9:0]  tm_ad = loading ? tw_word : tr_word;
    wire [9:0]  pl_ad = loading ? tw_word : {pal_ix, cor_e};
    wire        pl_we = tw_half;
    // While paused, use the same registered outputs for streaming.
    // Keep their pre-pause values separately for the first running edge.
    assign ss_tmem_rd = (SS_ENABLE == 0) ? 48'd0 : (SS_SYNC != 0) ? raw_tq :
        {tm_le[ss_tmem_addr], tm_lo[ss_tmem_addr], tm_he[ss_tmem_addr],
         tm_ho[ss_tmem_addr], pl_e[ss_tmem_addr], pl_o[ss_tmem_addr]};
    wire        le_we = ss_tmem_wr | ((tw_even && !tw_half) & ~ss_load);
    wire [9:0]  le_aw = ss_tmem_wr ? ss_tmem_addr : tm_ad;
    wire [7:0]  le_wd = ss_tmem_wr ? ss_tmem_wd[47:40] : tw_de;
    always @(posedge clk) begin
        if (le_we)
            tm_le[le_aw] <= le_wd;
        r_le <= tm_le[scan_tmem ? ss_tmem_addr : tm_ad];
    end
    wire        lo_we = ss_tmem_wr | ((tw_odd && !tw_half) & ~ss_load);
    wire [9:0]  lo_aw = ss_tmem_wr ? ss_tmem_addr : tm_ad;
    wire [7:0]  lo_wd = ss_tmem_wr ? ss_tmem_wd[39:32] : tw_do;
    always @(posedge clk) begin
        if (lo_we)
            tm_lo[lo_aw] <= lo_wd;
        r_lo <= tm_lo[scan_tmem ? ss_tmem_addr : tm_ad];
    end
    wire        he_we = ss_tmem_wr | ((tw_even && tw_half) & ~ss_load);
    wire [9:0]  he_aw = ss_tmem_wr ? ss_tmem_addr : tm_ad;
    wire [7:0]  he_wd = ss_tmem_wr ? ss_tmem_wd[31:24] : tw_de;
    always @(posedge clk) begin
        if (he_we)
            tm_he[he_aw] <= he_wd;
        r_he <= tm_he[scan_tmem ? ss_tmem_addr : tm_ad];
    end
    wire        ho_we = ss_tmem_wr | ((tw_odd && tw_half) & ~ss_load);
    wire [9:0]  ho_aw = ss_tmem_wr ? ss_tmem_addr : tm_ad;
    wire [7:0]  ho_wd = ss_tmem_wr ? ss_tmem_wd[23:16] : tw_do;
    always @(posedge clk) begin
        if (ho_we)
            tm_ho[ho_aw] <= ho_wd;
        r_ho <= tm_ho[scan_tmem ? ss_tmem_addr : tm_ad];
    end
    wire        pe_we = ss_tmem_wr | ((tw_even && pl_we) & ~ss_load);
    wire [9:0]  pe_aw = ss_tmem_wr ? ss_tmem_addr : pl_ad;
    wire [7:0]  pe_wd = ss_tmem_wr ? ss_tmem_wd[15:8] : tw_de;
    always @(posedge clk) begin
        if (pe_we)
            pl_e[pe_aw] <= pe_wd;
        r_pe <= pl_e[scan_tmem ? ss_tmem_addr : pl_ad];
    end
    wire        po_we = ss_tmem_wr | ((tw_odd && pl_we) & ~ss_load);
    wire [9:0]  po_aw = ss_tmem_wr ? ss_tmem_addr : pl_ad;
    wire [7:0]  po_wd = ss_tmem_wr ? ss_tmem_wd[7:0] : tw_do;
    always @(posedge clk) begin
        if (po_we)
            pl_o[po_aw] <= po_wd;
        r_po <= pl_o[scan_tmem ? ss_tmem_addr : pl_ad];
    end
    assign tq_o = (SS_ENABLE != 0) ? {q_le, q_lo, q_he, q_ho, q_pe, q_po} : 48'd0;
    wire [5:0]  f_sum  = {1'b0, sf_b} + {1'b0, tf_b};
    wire        f_near = !f_sum[5];
    wire [1:0]  corner = !filt ? 2'd0 : f_near ? slot : ~slot;
    wire [5:0]  wt_s   = f_near ? {1'b0, sf_b} : 6'd32 - {1'b0, sf_b};
    wire [5:0]  wt_t   = f_near ? {1'b0, tf_b} : 6'd32 - {1'b0, tf_b};
    wire [46:0] w_ta = tg_b[1] ? ta2 : ta;
    wire        t_mir_t   = w_ta[18];
    wire [3:0]  t_mask_t  = w_ta[17:14];
    wire        t_mir_s   = w_ta[8];
    wire [3:0]  t_mask_s  = w_ta[7:4];
    wire [9:0]  ss_w, ts_w;
    n64_rdp_wrap u_wrap_s (
        .whole  (si_b + {15'd0, corner[0] && om_filt}),
        .mirror (t_mir_s),
        .mask   (t_mask_s),
        .texel  (ss_w)
    );
    n64_rdp_wrap u_wrap_t (
        .whole  (ti_b + {15'd0, corner[1] && om_filt}),
        .mirror (t_mir_t),
        .mask   (t_mask_t),
        .texel  (ts_w)
    );
    reg  [9:0]  ss_c, ts_c, ss_d;
    reg  [1:0]  slot_c, slot_d, slot_e, slot_f, slot_g;
    reg  [5:0]  wt_c, wt_d, wt_e, wt_f, wt_g;
    reg         mid_c, mid_d, mid_e, mid_f, mid_g;
    reg         vc, vd, ve, vf, vg;
    wire [8:0]  c_line = tg_c[1] ? ta2[41:33] : ta[41:33];
    wire [18:0] pr_row = c_line * ts_c;
    reg  [8:0]  row_d;
    reg         todd_d;
    // A texel's byte address: the row's, plus S in the tile's size, with
    // bit 2 turned on an odd row. A 32-bit texel is two bytes of each
    // half at the address a 16-bit one has (this said half the row's
    // address, which nothing held; docs/n64.md section 10).
    wire [8:0]  d_tmem = tg_d[1] ? ta2[32:24] : ta[32:24];
    wire [1:0]  d_size = tg_d[1] ? ta2[43:42] : ta[43:42];
    wire [1:0]  e_size = tg_e[1] ? ta2[43:42] : ta[43:42];
    wire [3:0]  t_pal  = tg_e[1] ? ta2[23:20] : ta[23:20];
    wire [1:0]  f_size = tg_f[1] ? ta2[43:42] : ta[43:42];
    wire [2:0]  t_fmt  = tg_f[1] ? ta2[46:44] : ta[46:44];
    wire [8:0]  tx_row = d_tmem + row_d;
    wire [11:0] tx_off = d_size == 2'd0 ? {3'd0, ss_d[9:1]} : d_size == 2'd1 ? {2'd0, ss_d}
                                                            : {1'b0, ss_d, 1'b0};
    wire [11:0] tx_a   = ({tx_row, 3'd0} + tx_off) ^ {9'd0, todd_d, 2'b00};
    assign tr_word = tx_a[10:1];
    reg         half_e, odd_e, nib_e;
    wire [7:0]  tx_even = half_e ? q_he : q_le;
    wire [7:0]  tx_odd  = half_e ? q_ho : q_lo;
    wire [7:0]  tx_byte = odd_e ? tx_odd : tx_even;
    wire [3:0]  tx_nib  = nib_e ? tx_byte[3:0] : tx_byte[7:4];
    wire [31:0] raw_w   = e_size == 2'd3 ? {q_le, q_lo, q_he, q_ho}
                        : e_size == 2'd2 ? {16'd0, tx_even, tx_odd}
                        : e_size == 2'd1 ? {24'd0, tx_byte} : {28'd0, tx_nib};
    // A CI4's index has the tile's palette above it; a CI8's is its
    // byte, and a 16- or 32-bit texel's its top byte (this said the low
    // byte, which nothing held; docs/n64.md section 10).
    assign pal_ix = e_size == 2'd0 ? {t_pal, tx_nib} : e_size == 2'd1 ? raw_w[7:0]
                  : e_size == 2'd2 ? raw_w[15:8] : raw_w[31:24];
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
            case ({t_fmt, f_size})
                5'b000_10: tex_w = tex_rgba;
                5'b000_11: tex_w = raw_f;
                5'b011_10: tex_w = tex_ia;
                5'b011_01: tex_w = {{6{raw_f[7:4]}}, {2{raw_f[3:0]}}};
                5'b011_00: tex_w = {{3{raw_f[3:1], raw_f[3:1], raw_f[3:2]}}, {8{raw_f[0]}}};
                default: begin
                    if (f_size == 2'd1 && t_fmt != 3'd1)
                        tex_w = {4{raw_f[7:0]}};
                    else if (f_size == 2'd0)
                        tex_w = {8{raw_f[3:0]}};
                    else
                        tex_w = 32'd0;
                end
            endcase
        end
    end
    reg  [31:0] tx_g;

    assign copy_colour = c_value;
    assign copy_put = c_put;
    assign colour = tx_g;
    assign weight = wt_g;
    assign index = slot_g;
    assign middle = mid_g;
    assign valid = {vc,vd,ve,vf,vg};

    assign ss_o = {ss_c, ts_c, slot_c, cor_c, cor_d, cor_e, wt_c, mid_c, vc,
         row_d, ss_d, todd_d, slot_d, wt_d, mid_d, vd,
         half_e, odd_e, nib_e, slot_e, wt_e, mid_e, ve,
         raw_f, slot_f, wt_f, mid_f, vf,
         tx_g, slot_g, wt_g, mid_g, vg};
    always @(posedge clk) begin
      if (ss_load) begin
        {ss_c, ts_c, slot_c, cor_c, cor_d, cor_e, wt_c, mid_c, vc,
         row_d, ss_d, todd_d, slot_d, wt_d, mid_d, vd,
         half_e, odd_e, nib_e, slot_e, wt_e, mid_e, ve,
         raw_f, slot_f, wt_f, mid_f, vf,
         tx_g, slot_g, wt_g, mid_g, vg} <= ss_i;
      end else begin
        ss_c   <= ss_w;
        ts_c   <= ts_w;
        slot_c <= slot;
        cor_c  <= corner;
        cor_d  <= cor_c;
        cor_e  <= cor_d;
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
    end
endmodule

module n64_rdp #(
    parameter SS_ENABLE = 0,
    // Use clocked snapshot reads for the large on-chip RAMs.
    parameter SS_SYNC = 0,
    parameter PARALLEL_TAPS = 0
) (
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

    // Command words from the RSP's DMEM. Hold the request and address
    // through the cycle with xbus_ready high and the 64-bit word valid.
    output wire        xbus_req,
    output wire [11:3] xbus_addr,
    input  wire        xbus_ready,
    input  wire [63:0] xbus_data,

    // The console's RDRAM port.
    output wire        cmd_valid,
    output wire        cmd_nine,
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
    output wire        busy,

    // Save-state. `ss_o` is every functional flip-flop of this stage and
    // of its shade, texture, depth, combiner and filter submodules,
    // concatenated in the fixed order documented at the `SS_*` localparams
    // below. To restore, drive `ss_i` with a value previously read from
    // `ss_o` and hold `ss_we` high: while it is high the whole stage is
    // frozen at `ss_i` (its normal updates and its own writes of every
    // memory are suppressed) so the four addressed memory ports can be
    // streamed back under it; the last `ss_we` edge leaves every scalar at
    // `ss_i`. Width is `SS_W`. Everything here is parameter-gated: with
    // `SS_ENABLE` zero `ss_we` does nothing, the memory save reads fold to
    // constants, and a consumer that leaves these ports unconnected pays
    // nothing — every array keeps its original ports and still infers as
    // memory.
    // Width is `SS_W` (5212); the ANSI header cannot see a body localparam,
    // so the literal is written here and checked against `SS_W` below.
    output wire [5211:0]   ss_o,
    input  wire [5211:0]   ss_i,
    input  wire            ss_we,

    // TMEM and the palette copy, six byte banks on one 1024-word address:
    // {tm_le, tm_lo, tm_he, tm_ho, pl_e, pl_o}.
    input  wire [9:0]  ss_tmem_addr,
    input  wire        ss_tmem_we,
    input  wire [47:0] ss_tmem_wd,
    output wire [47:0] ss_tmem_rd,

    // The eight tile descriptors, both memories on one address: {tile_a
    // (47), tile_b (48)}.
    input  wire [2:0]  ss_tile_addr,
    input  wire        ss_tile_we,
    input  wire [94:0] ss_tile_wd,
    output wire [94:0] ss_tile_rd,

    // The per-piece buffers, sixteen words on one address:
    // {ma (18), mb (18), zr (18), zo (18), pbuf (28), lfifo (16), acok
    // (1)}. `mb` is only eight deep; its save write is ignored above eight
    // and its read aliases the low three address bits.
    input  wire [3:0]   ss_buf_addr,
    input  wire         ss_buf_we,
    input  wire [116:0] ss_buf_wd,
    output wire [116:0] ss_buf_rd,

    // Texture results for one piece, with the tile and launch flags.
    input  wire [5:0]   ss_tex_addr,
    input  wire         ss_tex_we,
    input  wire [33:0]  ss_tex_wd,
    output wire [33:0]  ss_tex_rd
);
    // ---- save-state layout ----------------------------------------------------
    // The order each field occupies in `ss_o`/`ss_i`. The submodule
    // segments are driven by the instances; the scalar segments by the
    // `assign ss_o[...]` near each one and restored in the matching clocked
    // block. SS_MAIN is last and biggest; its `assign` and its restore
    // branch share one identical reg list so they cannot drift.
    localparam SS_SH   = 0;                    // 4 * 131  shade channels
    localparam SS_TX   = SS_SH   + 4 * 131;    // 3 * 155  S, T, W
    localparam SS_ZA   = SS_TX   + 3 * 155;    // 242      depth
    localparam SS_CC   = SS_ZA   + 242;        // 4 * 48   combiner channels
    localparam SS_FL   = SS_CC   + 4 * 48;     // 4 * 32   filter channels
    localparam SS_ATTR = SS_FL   + 4 * 32;     // 189      the attribute datapath
    localparam SS_RB   = SS_ATTR + 189;        // 58       rb_s, rb_t
    localparam SS_TEX  = SS_RB   + 58;         // 659      the texture pipeline
    localparam SS_PIX  = SS_TEX  + 659;        // 610      the pixel pipeline
    localparam SS_AC   = SS_PIX  + 610;        // 1        a1_prev
    localparam SS_TQ   = SS_AC   + 1;          // 48       the TMEM read latches
    localparam SS_MAIN = SS_TQ   + 48;         // 2047     the main block
    localparam SS_FIFO = SS_MAIN + 2047;        // 12       texture cursors
    localparam SS_PAIR = SS_FIFO + 12;          // 2        image read and output flags
    localparam SS_NEXT = SS_PAIR + 2;          // 35       texture load request
    localparam SS_W    = SS_NEXT + 35;

    // `ss_load` gates every scalar restore and freezes the stage: nonzero
    // `SS_ENABLE` and `ss_we` high. A memory save write is gated by that
    // memory's own `we` (streamed one port at a time with `ss_we` held),
    // the way the RSP's addressed ports are. At the default all fold to a
    // constant zero, so the restore and the save writes are dead code.
    wire ss_load    = (SS_ENABLE != 0) & ss_we;
    wire ss_tmem_wr = (SS_ENABLE != 0) & ss_tmem_we;
    wire ss_buf_wr  = (SS_ENABLE != 0) & ss_buf_we;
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
    localparam [4:0] S_RREQ  = 5'd21;
    localparam [4:0] S_RDAT  = 5'd22;
    localparam [4:0] S_XREQ  = 5'd23;
    localparam [4:0] S_XDROP = 5'd24;
    localparam [4:0] S_MORE  = 5'd25;
    localparam [4:0] S_FDROP = 5'd26;
    localparam [4:0] S_CANCEL = 5'd27;
    localparam [4:0] S_AHEAD = 5'd28;
    localparam [4:0] S_SEND  = 5'd29;
    localparam [4:0] S_PAIR  = 5'd30;

    reg [4:0] state;

    // ---- the DP registers ----------------------------------------------------
    reg [23:3] r_start, r_end, r_cur, next_end;
    reg        end_pend;
    reg        xbus, freeze, flush, pipe_busy, start_pend;

    wire        cpu_act = reg_req & ~reg_ready;
    wire        rsp_act = dp_req & ~dp_ready & ~cpu_act;
    wire        act     = cpu_act | rsp_act;
    wire        a_we    = cpu_act ? reg_we : dp_we;
    wire [2:0]  a_addr  = cpu_act ? reg_addr[4:2] : dp_addr;
    wire [31:0] a_wd    = cpu_act ? reg_wdata : dp_wdata;
    // An END following a new START may arrive while the previous list
    // is still being read. Keep its bound until its last command has
    // run. Further END writes extend the queued list. A frozen list
    // or one being flushed can still be replaced immediately.
    wire        transfer = !xbus && !freeze && !flush && r_cur < r_end;
    wire        advance = end_pend && state == S_IDLE && !freeze && (flush || r_cur >= r_end);
    wire        enqueue = transfer || (end_pend && !advance);
    wire        restart = act && a_we && a_addr == 3'd1 && start_pend && !enqueue;

    // CBUF_READY always; GCLK is PIPE_BUSY here, nothing stalls it.
    wire [31:0] status = {21'd0, start_pend, end_pend, 1'b0, 1'b1, 1'b0, pipe_busy,
                          1'b0, pipe_busy, flush, freeze, xbus};
    reg  [31:0] rd_mux;
    always @(*) begin
        case (a_addr)
            3'd0:    rd_mux = {8'd0, r_start, 3'd0};
            3'd1:    rd_mux = {8'd0, end_pend ? next_end : r_end, 3'd0};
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

    // The first doubleword says how long the instruction is. Fetch
    // the rest up to four at a time, never past that instruction, END
    // or a 32-byte boundary. Latch length minus one in rcnt while the
    // command waits for its grant, even if the list grows meanwhile.
    wire [4:0] remaining = need(op) - have;
    wire [2:0] room = (r_cur[23:5] == r_end[23:5])
                    ? {1'b0, r_end[4:3]} - {1'b0, r_cur[4:3]}
                    : 3'd4 - {1'b0, r_cur[4:3]};
    wire [2:0] take = have == 5'd0 ? 3'd1
                    : remaining < {2'd0, room} ? remaining[2:0] : room;

    // ---- attributes ------------------------------------------------------------
    reg [1:0]  om_cyc, om_cvg;
    reg        om_aa, om_ac, om_ad, om_tlut, om_ia, om_persp, om_filt, om_mid;
    reg        om_force, om_cvgxa, om_acs, om_coc, om_imrd;
    // Depth: its source, compare, update and mode; and the colour's
    // dither, of which noise (2) is not built and none is 3.
    reg        om_zsrc, om_zcmp, om_zupd;
    reg [1:0]  om_zmode, om_dith;
    // The blender's selects, P, A, M and B, a pass after a pass.
    reg [15:0] om_bl;
    // The combiner's first cycle, which 2-cycle mode has.
    reg [3:0]  cc0_a, cc0_b;
    reg [4:0]  cc0_c;
    reg [2:0]  cc0_d, ca0_a, ca0_b, ca0_c, ca0_d;
    reg [7:0]  fog_a;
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
    // The Z-buffer's address in sixteen-bit words, and the primitive
    // depth: its whole part as u15.3 has it, and its delta's exponent.
    reg [22:0] zimg;
    reg [14:0] pz_z;
    reg [3:0]  pz_dz;

    // The eight tile descriptors, in two memories because two commands
    // write them: SET_TILE's fields, and the extent that SET_TILE_SIZE
    // and every load leave. A primitive's tile is copied out when it
    // starts.
    reg [46:0] tile_a [0:7];
    reg [47:0] tile_b [0:7];
    reg  [2:0]  p_tile;
    wire [2:0]  tix    = state == S_INIT ? p_tile + 3'd1
                       : op == 6'h36 ? 3'd0 : op[5:3] == 3'b001 ? c[50:48] : c[26:24];
    wire [46:0] ta_now = tile_a[tix];
    wire [47:0] tb_now = tile_b[tix];
    // The save port borrows each tile memory's one write, muxed in so the
    // default build keeps exactly the original single write port.
    wire        ss_tile_wr = (SS_ENABLE != 0) & ss_tile_we;
    wire        ta_we = ss_tile_wr | ((state == S_EXEC && op == 6'h35) & ~ss_load);
    wire [2:0]  ta_aw = ss_tile_wr ? ss_tile_addr : c[26:24];
    wire [46:0] ta_wd = ss_tile_wr ? ss_tile_wd[94:48] : {c[55:51], c[49:32], c[23:0]};
    wire        tb_we = ss_tile_wr | ((state == S_EXEC &&
                        (op == 6'h30 || op == 6'h32 || op == 6'h33 || op == 6'h34)) & ~ss_load);
    wire [2:0]  tb_aw = ss_tile_wr ? ss_tile_addr : c[26:24];
    wire [47:0] tb_wd = ss_tile_wr ? ss_tile_wd[47:0] : {c[55:44], c[43:32], c[23:12], c[11:0]};
    assign ss_tile_rd = (SS_ENABLE != 0) ? {tile_a[ss_tile_addr], tile_b[ss_tile_addr]} : 95'd0;
    always @(posedge clk) begin
        if (ta_we)
            tile_a[ta_aw] <= ta_wd;
    end
    always @(posedge clk) begin
        if (tb_we)
            tile_b[tb_aw] <= tb_wd;
    end
    // The primitive's tile, which a load's is too, and the next one,
    // which is 2-cycle mode's second texture.
    reg [46:0] ta, ta2;
    reg [47:0] tb, tb2;
    wire [8:0]  t_line    = ta[41:33];
    wire [8:0]  t_tmem    = ta[32:24];

    // A rectangle's texture coordinates: S, T, DsDx, DtDy; whether it is
    // flipped; its upper-left pixel.
    reg [63:0] r_st;
    reg        r_flip;
    reg [9:0]  r_x0, r_y0;
    reg [1:0]  r_xf;

    // ---- the primitive ---------------------------------------------------------
    reg        e_lm, p_shade, p_tex, p_rect, p_z;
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
    // 2-cycle mode's alpha compare takes the first cycle's alpha of the
    // next pixel in the walker's order `[W: Commands, Set Other Modes,
    // Hazards]`, after the alpha fixup with that pixel's coverage, and at
    // a line's end the pixel one past the span (angrylion-rdp-plus,
    // docs/n64.md section 10). So a pixel that is not drawn goes down the
    // pipeline as a ghost: with the major edge on the left after each
    // piece, the next piece's first pixel or the one past the line; on
    // the right before the line, the one past its walker's end — `fgl`.
    // A ghost writes nothing, and one after a piece moves nothing on.
    wire       acn = om_cyc == 2'd1 && om_ac && !om_ad;
    wire       fgl = acn && !e_lm;
    reg [20:0] yw;
    reg [22:0] wa;
    reg [11:0] nleft, j;
    reg [10:0] pleft;
    reg [4:0]  bcnt;
    reg [22:0] wsave;
    reg [5:0]  pwords, rwords;
    // Whether the piece in hand is its line's first.
    reg        line0;
    // Depth's words: the next piece's first, this piece's, its pixels,
    // and whether the burst in hand is of depth.
    reg [22:0] zw, zs;
    reg [4:0]  pn;
    reg        zph;
    reg        s_odd, e_even;
    reg [1:0]  rb;

    // The position of a sixteen-bit value's highest one, nothing for
    // nothing: primitive dz's "cheap integer log2".
    function [3:0] top16;
        input [15:0] x;
        begin
            top16 = x[15] ? 4'd15 : x[14] ? 4'd14 : x[13] ? 4'd13 : x[12] ? 4'd12
                  : x[11] ? 4'd11 : x[10] ? 4'd10 : x[9] ? 4'd9 : x[8] ? 4'd8
                  : x[7] ? 4'd7 : x[6] ? 4'd6 : x[5] ? 4'd5 : x[4] ? 4'd4
                  : x[3] ? 4'd3 : x[2] ? 4'd2 : x[1] ? 4'd1 : 4'd0;
        end
    endfunction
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
    // A tile base and pitch count eight bytes in each half of TMEM.
    // Each RGBA32 source word contributes only four bytes to each
    // half. Convert the row address to those units before adding the
    // source-word index. Sampling already uses the full row pitch.
    wire [8:0]  ld_base = t_tmem + ld_lt[8:0];
    wire [8:0]  wto_f   = (ld_32 ? {ld_base[7:0], 1'b0} : ld_base) + ld_w[8:0];

    wire [9:0]  l_row   = 10'd512 - {1'b0, sw[8:0]};
    wire [4:0]  l_most  = swords > 13'd16 ? 5'd16 : swords[4:0];
    wire [4:0]  l_len   = l_row < {5'd0, l_most} ? l_row[4:0] : l_most;
    wire [4:0]  l_len_m = l_len - 5'd1;
    wire        lfifo_we = ss_buf_wr | ((state == S_LRD && rd_valid) & ~ss_load);
    wire [3:0]  lfifo_aw = ss_buf_wr ? ss_buf_addr : fcnt[3:0];
    wire [15:0] lfifo_wd = ss_buf_wr ? ss_buf_wd[16:1] : (sw[22] ? 16'd0 : rd_data[15:0]);
    always @(posedge clk) begin
        // Beyond the eight megabytes there is nothing, and it reads zero.
        if (lfifo_we)
            lfifo[lfifo_aw] <= lfifo_wd;
    end
    wire [15:0] f_word  = lfifo[fidx[3:0]];
    wire [7:0]  f_byte  = fph ? f_word[7:0] : f_word[15:8];
    wire        f_more  = fidx != lbn;
    wire        f_take  = state == S_LWR && f_more && !skip && bleft != 14'd0;
    // Where a byte of the word in hand goes. Texels of 32 bits go in
    // halves: of each four bytes two below and two above.
    wire [11:0] w_dest  = ld_32 ? {bi[1], wto[8:1], wto[0] ^ wodd, bi[2], bi[0]}
                                : {wto, bi[2] ^ wodd, bi[1:0]};
    // An aligned texture beat supplies both bytes of one bank pair.
    // Write it as it arrives. An odd start sets skip for its first
    // burst and leaves an odd number of bytes for all later bursts.
    // Keep the byte path for those loads and for palette replication.
    wire        direct = !skip && !bleft[0] && ld_kind != L_TLUT;
    // An aligned load takes every returned beat directly into TMEM.
    // Issue the remaining reads independently, up to the arbiter's
    // grant limit. sw and swords still count the data in return order.
    reg [21:0] next_sw;
    reg [12:0] unissued;
    wire next_load = state == S_LRD && direct && unissued != 13'd0;
    wire [9:0] next_row = 10'd512 - {1'b0, next_sw[8:0]};
    wire [4:0] next_max = unissued > 13'd16 ? 5'd16 : unissued[4:0];
    wire [4:0] next_len = next_row < {5'd0, next_max} ? next_row[4:0] : next_max;
    assign ss_o[SS_NEXT +: 35] = {next_sw, unissued};
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            next_sw  <= 22'd0;
            unissued <= 13'd0;
        end else if (ss_load) begin
            {next_sw, unissued} <= ss_i[SS_NEXT +: 35];
        end else if (state == S_LRQ && cmd_ready) begin
            next_sw  <= sw[21:0] + {17'd0, l_len};
            unissued <= swords - {8'd0, l_len};
        end else if (next_load && cmd_ready) begin
            next_sw  <= next_sw + {17'd0, next_len};
            unissued <= unissued - {8'd0, next_len};
        end
    end

    wire        pair_in = state == S_LRD && rd_valid && direct;
    wire        w_plain = f_take && ld_kind != L_TLUT;
    wire        w_four  = state == S_LTL;
    wire        tw_half = w_four ? wto[8] : w_dest[11];
    wire [9:0]  tw_word = w_four ? {wto[7:0], tc} : w_dest[10:1];
    wire        tw_even = pair_in || w_four || (w_plain && !w_dest[0]);
    wire        tw_odd  = pair_in || w_four || (w_plain && w_dest[0]);
    wire [7:0]  tw_de   = pair_in ? lfifo_wd[15:8] : w_four ? e0 : f_byte;
    wire [7:0]  tw_do   = pair_in ? lfifo_wd[7:0] : w_four ? e1 : f_byte;
    wire        loading = state == S_LWR || state == S_LTL || state == S_LRD;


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
    wire        tri_w = (state == S_DEC || state == S_MORE) && w0[61:59] == 3'b001;
    wire        sh_ld = tri_w && w0[58] && have >= 5'd4 && have < 5'd12;
    wire        tx_ld = tri_w && w0[57]
                      && (w0[58] ? have >= 5'd12 && have < 5'd20 : have >= 5'd4 && have < 5'd12);
    // Depth's two words come after both.
    wire [4:0]  z_at  = 5'd4 + {1'b0, w0[58], 3'd0} + {1'b0, w0[57], 3'd0};
    wire        zx_ld = tri_w && w0[56] && (have == z_at || have == z_at + 5'd1);
    reg  [3:0]  an;
    wire [26:0] a_v;
    reg  [18:0] m_lo;
    wire [1:0]  off_x, off_y;
    wire        v1_step;
    wire        t_step;
    wire        lb;
    wire [99:0]  sh_start;
    wire [127:0] sh_dx;
    wire [107:0] sh_de, sh_dy;
    wire [31:0]  sh_now;
    wire [95:0]  tx_start, tx_dx, tx_de, tx_dy;
    wire [47:0]  tx_now;
    wire [31:0]  z_start, z_dx, z_de, z_dy;
    wire [17:0]  z_now;
    wire [3:0]   z_dzp;
    genvar g;
    generate
        for (g = 0; g < 4; g = g + 1) begin : g_sh
            n64_rdp_shade #(.SS_ENABLE (SS_ENABLE)) u_shade (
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
                .shade (sh_now[31 - 8 * g -: 8]),
                .ss_o  (ss_o[SS_SH + 131 * g +: 131]),
                .ss_i  (ss_i[SS_SH + 131 * g +: 131]),
                .ss_we (ss_we)
            );
        end
        // S, T and W.
        for (g = 0; g < 3; g = g + 1) begin : g_tx
            n64_rdp_tattr #(.SS_ENABLE (SS_ENABLE)) u_tattr (
                .clk   (clk),
                .ld    (tx_ld),
                .ld_i  ({!have[2], have[1:0]}),
                .ld_d  (word[63 - 16 * g -: 16]),
                .start (tx_start[32 * g +: 32]),
                .dx    (tx_dx[32 * g +: 32]),
                .de    (tx_de[32 * g +: 32]),
                .dy    (tx_dy[32 * g +: 32]),
                .v_we  (state == S_ATTR && an == g + 5 && p_tex),
                .v_d   (a_v),
                .step  (t_step),
                .at    (tx_now[16 * g +: 16]),
                .ss_o  (ss_o[SS_TX + 155 * g +: 155]),
                .ss_i  (ss_i[SS_TX + 155 * g +: 155]),
                .ss_we (ss_we)
            );
        end
    endgenerate
    n64_rdp_zattr #(.SS_ENABLE (SS_ENABLE)) u_zattr (
        .clk   (clk),
        .ld    (zx_ld),
        .ld_hi (have != z_at),
        .ld_d  (word),
        .start (z_start),
        .dx    (z_dx),
        .de    (z_de),
        .dy    (z_dy),
        .v_we  (state == S_ATTR && an == 4'd8),
        .v_d   (a_v),
        .v_lo  (m_lo),
        .step  (v1_step),
        .off_x (off_x),
        .off_y (off_y),
        .z     (z_now),
        .dz    (z_dzp),
        .ss_o  (ss_o[SS_ZA +: 242]),
        .ss_i  (ss_i[SS_ZA +: 242]),
        .ss_we (ss_we)
    );

    // One datapath brings an attribute to a line's first pixel, an
    // attribute a clock and its sum the clock after, in 32 bits of which
    // shade uses the low 25 — shade's four, then S, T and W, then depth,
    // as many as the triangle has and the modes want:
    //   the edge's value   START + DE * lines, less its low nine bits
    //   back up the edge   + 3/4 (DE - DY), each less its low nine bits,
    //                      when the value was taken on the last subline
    //   to the pixel       - the edge's eight bits of fraction * DX
    //                      less its low nine bits, over 256; then the
    //                      low ten bits dropped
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
            3'd6: begin
                a_start = tx_start[95:64];
                a_dx    = tx_dx[95:64];
                a_de    = tx_de[95:64];
                a_dy    = tx_dy[95:64];
            end
            default: begin
                a_start = z_start;
                a_dx    = z_dx;
                a_de    = z_de;
                a_dy    = z_dy;
            end
        endcase
    end
    wire signed [17:0] f_del  = {1'b0, a_de[16:0]};
    wire signed [14:0] f_deh  = a_de[31:17];
    wire signed [12:0] f_ln   = {1'b0, sp_ln};
    wire signed [30:0] p_el   = f_del * f_ln;
    wire signed [27:0] p_eh   = f_deh * f_ln;
    // DX without its low nine bits, at the scale of its upper 24
    // (angrylion-rdp-plus; this took the upper 24 whole, docs/n64.md
    // section 10).
    wire signed [23:0] f_dx8  = {a_dx[31:9], 1'b0};
    wire signed [8:0]  f_frac = {1'b0, mx[15:8]};
    wire signed [32:0] p_frac = f_dx8 * f_frac;
    wire signed [17:0] f_dxl  = {1'b0, a_dx[21:5]};
    wire signed [9:0]  f_dxh  = a_dx[31:22];
    // TEX1 is the first texture of the pixel before when the major edge
    // is on the right: the texture's attributes then start a pixel back.
    wire signed [12:0] f_nx0  = {3'b000, lx} - {12'd0, fgl} - {mx[27], mx[27:16]};
    wire signed [12:0] f_nx   = f_nx0 - {12'd0, lb && an[2] && an[1:0] != 2'd3};
    wire signed [30:0] p_xl   = f_dxl * f_nx;
    wire signed [22:0] p_xh   = f_dxh * f_nx;
    // Depth keeps all of DX along the line, from the edge's pixel too:
    // its low five bits times the pixels from the edge, at the value's
    // own scale (this dropped them at the line's first pixel and kept
    // them after it, which the model never did).
    wire signed [5:0]  f_dx5  = {1'b0, a_dx[4:0]};
    wire signed [18:0] p_lo   = f_dx5 * f_nx;
    wire [24:0] a_t  = {{2{a_de[31]}}, a_de[31:9]} - {{2{a_dy[31]}}, a_dy[31:9]};
    wire [24:0] a_t3 = a_t + {a_t[23:0], 1'b0};
    reg  [31:0] m_s, m_f;
    reg  [28:0] m_el;
    reg  [14:0] m_eh;
    reg  [26:0] m_xl;
    reg  [9:0]  m_xh;
    reg  [24:0] m_d;
    assign ss_o[SS_ATTR +: 189] = (SS_ENABLE != 0) ? {m_lo, m_s, m_el, m_eh, m_f, m_xl, m_xh, m_d} : 189'd0;
    always @(posedge clk) begin
        if (ss_load) begin
            {m_lo, m_s, m_el, m_eh, m_f, m_xl, m_xh, m_d} <= ss_i[SS_ATTR +: 189];
        end else begin
            m_lo <= p_lo;
            m_s  <= a_start;
            m_el <= p_el[28:0];
            m_eh <= p_eh[14:0];
            m_f  <= p_frac[31:0];
            m_xl <= p_xl[26:0];
            m_xh <= p_xh[9:0];
            m_d  <= lean_out ? 25'd0 : a_t3;
        end
    end
    wire [31:0] a_edge = m_s + {3'd0, m_el} + {m_eh, 17'd0};
    wire [31:0] a_base = {a_edge[31:9], 9'd0} + {m_d, 7'd0} - m_f;
    assign a_v = {a_base[31:10], 5'd0} + m_xl + {m_xh, 17'd0};

    // ---- the pixel pipeline ------------------------------------------------------
    // A pixel whose combiner reads no texture is offered here. One that
    // does is offered to the texture's pipeline, once for each texel of
    // each texture it needs, and comes here when the last is made.
    //
    // The textures a pixel may need are three: its first, TEX0; its
    // second, the next tile's, which 2-cycle mode has; and TEX1 where
    // that is the first texture of the line's next pixel — the one after
    // when the major edge is on the left, the one before when it is on
    // the right. So with the edge on the left the texture's pipeline
    // runs a pixel ahead: a piece begins with its first pixel's first
    // texture, and each pixel is then its second texture and the next
    // pixel's first. On the right a line begins with the texture of the
    // pixel before its first.
    //
    // In 2-cycle mode a pixel uses the combiner twice and the blender
    // twice, two clocks apart, so pixels come three clocks apart.
    reg  [4:0]  gcnt;
    reg  [3:0]  gi;
    // The piece's ghost: after its end (`bg_p`) or before its start
    // (`fg_p`); the pixel cursor (see overlap below); whether the one
    // launching is the ghost; and the ghost at stage 1.
    reg         bg_p, fg_p, gh1;
    reg  [4:0]  gk;
    reg  [1:0]  fs, hold;
    reg         grp, pro, piece0;
    wire        two   = om_cyc == 2'd1;
    wire        s1_t0 = cc_a == 4'd1 || cc_b == 4'd1 || cc_c == 5'd1 || cc_c == 5'd8
                     || cc_d == 3'd1 || ca_a == 3'd1 || ca_b == 3'd1 || ca_c == 3'd1
                     || ca_d == 3'd1;
    wire        s1_t1 = cc_a == 4'd2 || cc_b == 4'd2 || cc_c == 5'd2 || cc_c == 5'd9
                     || cc_d == 3'd2 || ca_a == 3'd2 || ca_b == 3'd2 || ca_c == 3'd2
                     || ca_d == 3'd2;
    wire        s0_t0 = cc0_a == 4'd1 || cc0_b == 4'd1 || cc0_c == 5'd1 || cc0_c == 5'd8
                     || cc0_d == 3'd1 || ca0_a == 3'd1 || ca0_b == 3'd1 || ca0_c == 3'd1
                     || ca0_d == 3'd1;
    wire        s0_t1 = cc0_a == 4'd2 || cc0_b == 4'd2 || cc0_c == 5'd2 || cc0_c == 5'd9
                     || cc0_d == 3'd2 || ca0_a == 3'd2 || ca0_b == 3'd2 || ca0_c == 3'd2
                     || ca0_d == 3'd2;
    // The last cycle's TEX1 is the next pixel's first texture; the first
    // cycle's, and the last's TEX0 after it, are the second texture.
    wire        need_n   = !copy_mode && s1_t1;
    wire        need_0   = copy_mode || (two ? s0_t0 : s1_t0) || need_n;
    wire        need_1   = !copy_mode && two && (s0_t1 || s1_t0);
    wire        tex_path = need_0 || need_1;
    wire        la       = need_n && e_lm;
    assign      lb       = need_n && !e_lm;
    wire        has2     = need_0 && need_1;
    // Point sampling through a palette uses the filter too. Each tap
    // reads its own copy of the entry for the same texel.
    wire        filt     = (om_filt || om_tlut) && !copy_mode;
    // Depth in this primitive: read before a piece, written after it;
    // and a triangle's, brought to the line's first pixel with the rest.
    wire        z_rd     = om_zcmp && !om_cyc[1];
    wire        z_wr     = om_zupd && !om_cyc[1];
    wire        z_attr   = p_z && (om_zcmp || om_zupd) && !om_zsrc;
    // Without mid-texel averaging the opposite corner has zero
    // weight. Issue just the base and the two adjacent taps.
    wire [1:0]  last_tap = om_mid ? 2'd3 : 2'd2;
    localparam WIDE = PARALLEL_TAPS != 0 && SS_ENABLE == 0;
    wire        fs_last  = WIDE || !filt || fs == last_tap;
    // A flat one-cycle rectangle can launch each pixel as its colour
    // arrives. The blender reads that entry several clocks later. No
    // texture taps, ghost pixels or second passes can slow the launch.
    wire        stream = p_rect && om_cyc == 2'd0 && img_size == 2'd2
                       && !tex_path && !zph;
    // During a paired transfer each launch consumes one new colour
    // and one freed output slot. Both counts refer to completed beats.
    wire        paired = state == S_SEND || state == S_PAIR;
    wire        ready_pixel = state == S_PAIR && {1'b0, gi} < rwords[4:0]
                            && {1'b0, gi} < j[4:0];
    // Start writing as the blender finishes the first visible pixels.
    // A ghost needs gk to locate its alpha test. A streaming rectangle
    // can reuse the buffer for a second piece. Leave both on their own
    // schedules. The test must stay constant through the depth write.
    wire        overlap = !om_cyc[1] && !acn
                        && !(p_rect && !two && img_size == 2'd2 && !tex_path && om_imrd);
    wire        blending = state == S_PIX || (overlap && (state == S_BREQ || state == S_BDAT));
    wire        go       = (blending || (state == S_RDAT && rd_valid && stream)
                         || ready_pixel)
                         && gcnt != 5'd0 && hold == 2'd0;
    wire        offer    = go && !tex_path;
    // Texture coordinates and TMEM depend on neither depth nor colour.
    // Advance them even while the memory port is stalled. The consumer
    // below enforces the combiner's two-cycle spacing.
    wire        t_v      = tex_path && gcnt != 5'd0
                         && (state == S_RREQ || state == S_RDAT || state == S_PIX);
    // The texture being fetched: the second, or the first; whether the
    // pixel comes here when it is made; and whether S, T and W move on a
    // pixel after it.
    wire        g_t1     = !pro && (has2 ? (la ? !grp : grp) : !need_0);
    wire        g_last   = pro || !has2 || grp;
    wire        g_lau    = !pro && g_last;
    // A piece's ghost after its end moves nothing on, nor does the last
    // pixel before it where that would fetch past it: the next piece
    // begins where this one's pixels end.
    wire        g_step   = pro ? (lb || !need_1)
                         : (bg_p && gcnt == 5'd1) ? 1'b0
                         : !la ? g_last : has2 ? !grp : gcnt != (bg_p ? 5'd2 : 5'd1);
    assign      t_step   = t_v && fs_last && g_step;
    // One piece has at most sixteen pixels, one ghost and one priming
    // texel. Two textures per pixel give at most 35 results. Even if
    // RDRAM stalls for the whole piece the six-bit cursors cannot wrap.
    reg  [5:0]  tex_in, tex_out;
    reg  [33:0] results [0:63];
    wire [33:0] head = results[tex_out];
    wire        queued = tex_in != tex_out;
    // In a 16-bit read, j counts complete pixels. Wait for the word
    // to the right as well when the first blend pass can read it.
    // Ghosts and 32-bit images wait for the whole piece.
    wire        available = state == S_RDAT && (!zph || !om_imrd)
                          && img_size == 2'd2 && !acn
                          && {1'b0, gi} + {4'd0, two && !e_lm} < j[4:0];
    wire        consume = (blending || available) && queued
                        && (hold == 2'd0 || !head[32]);
    wire        g_v      = tex_path ? (consume && head[32]) : offer;
    wire        g_gh     = bg_p ? gk == pn : fg_p && gk == 5'd0;

    // Stage 1: coverage, and where SHADE is taken.
    reg         v1;
    reg  [3:0]  i1;
    reg  [7:0]  h1;
    wire [3:0]  cvg  = {3'd0, h1[0]} + {3'd0, h1[1]} + {3'd0, h1[2]} + {3'd0, h1[3]}
                     + {3'd0, h1[4]} + {3'd0, h1[5]} + {3'd0, h1[6]} + {3'd0, h1[7]};
    wire        put  = om_aa ? cvg != 4'd0 : h1[0];
    // The first sample inside, in the order they are counted: two a
    // subline, at quarters 0 and 2 on even sublines and 1 and 3 on odd.
    // A pixel with none is taken at its corner: one is drawn by no rule,
    // but 2-cycle mode's alpha compare reads the first cycle of one.
    wire [2:0]  first = h1[0] ? 3'd0 : h1[1] ? 3'd1 : h1[2] ? 3'd2 : h1[3] ? 3'd3
                      : h1[4] ? 3'd4 : h1[5] ? 3'd5 : h1[6] ? 3'd6 : h1[7] ? 3'd7 : 3'd0;
    assign off_y   = first[2:1];
    assign off_x   = {first[0], first[1]};
    assign v1_step = v1 && !(gh1 && bg_p);

    // Stage 2: the combiner's inputs; 3: its sum; and in 2-cycle mode
    // both again, with the first sum as COMBINED. What goes with a pixel
    // down the stages: SHADE's alpha, the coverage counted, whether it
    // is drawn, its place in the piece.
    reg         v2, v3, v2b, v3b, v4;
    reg  [17:0] s2, s3, s2b, s3b, s4;
    // The shade interpolators retain the last triangle's coefficients.
    // For a rectangle, give both the combiner and the blender the
    // executor's zero for this otherwise unspecified input.
    wire [31:0] shade_in = p_rect ? 32'd0 : sh_now;
    reg  [31:0] sh2, c_t0, c_t1, c_tn;
    reg  [31:0] t0_cur, t0_prev, t1_cur;
    wire [35:0] nines;
    // The first cycle's selects in the first cycle of two.
    wire        set0  = two && !v2b;
    wire [3:0]  u_a   = set0 ? cc0_a : cc_a;
    wire [3:0]  u_b   = set0 ? cc0_b : cc_b;
    wire [4:0]  u_c   = set0 ? cc0_c : cc_c;
    wire [2:0]  u_d   = set0 ? cc0_d : cc_d;
    wire [2:0]  u_aa  = set0 ? ca0_a : ca_a;
    wire [2:0]  u_ab  = set0 ? ca0_b : ca_b;
    wire [2:0]  u_ac  = set0 ? ca0_c : ca_c;
    wire [2:0]  u_ad  = set0 ? ca0_d : ca_d;
    // In the second cycle TEX0 is the second texture and TEX1 the next
    // pixel's first, which TEX1 is in 1-cycle mode too.
    wire [31:0] tx0   = v2b ? c_t1 : c_t0;
    wire [31:0] tx1   = set0 ? c_t1 : c_tn;
    generate
        for (g = 0; g < 4; g = g + 1) begin : g_cc
            n64_rdp_comb #(.ALPHA(g == 3), .SS_ENABLE (SS_ENABLE)) u_comb (
                .clk      (clk),
                .ss_o     (ss_o[SS_CC + 48 * g +: 48]),
                .ss_i     (ss_i[SS_CC + 48 * g +: 48]),
                .ss_we    (ss_we),
                .sel_a    (g == 3 ? {1'b0, u_aa} : u_a),
                .sel_b    (g == 3 ? {1'b0, u_ab} : u_b),
                .sel_c    (g == 3 ? {2'b00, u_ac} : u_c),
                .sel_d    (g == 3 ? u_ad : u_d),
                .prim     (prim[31 - 8 * g -: 8]),
                .env      (env[31 - 8 * g -: 8]),
                .shade    (sh2[31 - 8 * g -: 8]),
                .tex      (tx0[31 - 8 * g -: 8]),
                .tex_a    (tx0[7:0]),
                .tex1     (tx1[31 - 8 * g -: 8]),
                .tex1_a   (tx1[7:0]),
                .comb     (v2b ? {nines[35 - 9 * g], nines[35 - 9 * g -: 9]} : 10'd0),
                .comb_al  (v2b ? {nines[8], nines[8:0]} : 10'd0),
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

    // Stage 4: the clamp, and the alpha fixup: with cvg_x_alpha the
    // coverage is the top of alpha — 255 counting as 256 — times the
    // coverage, rounded, less three bits; with alpha_cvg_select the
    // alpha is that product, or thirty-two times the coverage.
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
    wire [3:0]  cv4   = s4[8:5];
    wire [8:0]  fx_a  = comb_a == 8'hFF ? 9'd256 : {1'b0, comb_a};
    wire [12:0] fx_m  = (cv4[0] ? {4'd0, fx_a} : 13'd0) + (cv4[1] ? {3'd0, fx_a, 1'b0} : 13'd0)
                      + (cv4[2] ? {2'd0, fx_a, 2'b00} : 13'd0) + (cv4[3] ? {1'b0, fx_a, 3'b000} : 13'd0);
    wire [12:0] fx_r  = fx_m + 13'd4;
    wire [8:0]  fx_p  = fx_r[11:3];
    wire [3:0]  cv_n  = om_cvgxa ? fx_p[8:5] : cv4;
    wire [7:0]  al_n  = !om_acs ? comb_a
                      : om_cvgxa ? (fx_p[8] ? 8'hFF : fx_p[7:0])
                      : cv4[3] ? 8'hFF : {cv4[2:0], 5'd0};
    // The same fixup on the first cycle's alpha of 2-cycle mode, with the
    // coverage of its own pixel, as it leaves stage 3 the first time: what
    // alpha compare sees for the pixel before it in the walker's order.
    wire [7:0]  a1_c  = clamp9(nines[8:0]);
    wire [3:0]  a1_v  = s2b[8:5];
    wire [8:0]  a1_x  = a1_c == 8'hFF ? 9'd256 : {1'b0, a1_c};
    wire [12:0] a1_m  = (a1_v[0] ? {4'd0, a1_x} : 13'd0) + (a1_v[1] ? {3'd0, a1_x, 1'b0} : 13'd0)
                      + (a1_v[2] ? {2'd0, a1_x, 2'b00} : 13'd0) + (a1_v[3] ? {1'b0, a1_x, 3'b000} : 13'd0);
    wire [12:0] a1_r  = a1_m + 13'd4;
    wire [8:0]  a1_p  = a1_r[11:3];
    wire [7:0]  a1_n  = !om_acs ? a1_c
                      : om_cvgxa ? (a1_p[8] ? 8'hFF : a1_p[7:0])
                      : a1_v[3] ? 8'hFF : {a1_v[2:0], 5'd0};
    wire        a1_ok = a1_n >= blend[7:0];
    // Each pixel's verdict, by its place in the piece: on the left the
    // pixel after it gives it, on the right the one before, whose verdict
    // is held from the piece before or the line's ghost.
    reg         acok [0:15];
    reg         a1_prev;
    wire        ac_we = v2b && (bg_p ? (s2b[17] || s2b[3:0] != 4'd0) : !s2b[17]);
    wire [3:0]  ac_i  = bg_p ? s2b[3:0] - 4'd1 : s2b[3:0];
    // `acok` rides the buffer save port (its one bit); `a1_prev` rides the
    // scalar vector.
    wire        acok_we = ss_buf_wr | (ac_we & ~ss_load);
    wire [3:0]  acok_aw = ss_buf_wr ? ss_buf_addr : ac_i;
    wire        acok_wd = ss_buf_wr ? ss_buf_wd[0] : (bg_p ? a1_ok : a1_prev);
    assign ss_o[SS_AC +: 1] = (SS_ENABLE != 0) ? a1_prev : 1'b0;
    always @(posedge clk) begin
        if (acok_we)
            acok[acok_aw] <= acok_wd;
        if (ss_load)
            a1_prev <= ss_i[SS_AC +: 1];
        else if (v2b)
            a1_prev <= a1_ok;
    end
    reg  [23:0] rgb5;
    reg  [7:0]  al5, sha5;
    reg  [3:0]  cv5, i5;
    reg         put5, gh5;
    reg         vb0, vb1, vn;

    // ---- depth -----------------------------------------------------------------------
    // The pixel's depth goes down the stages with it; in stage 4 the
    // word a piece's read left for it is taken apart and the two are
    // compared, and the word to write is made (`Rdp::depth`,
    // `z_decode`, `z_encode`, and the compare in `cycle_pixel`).
    reg  [17:0] z2b, z3b, z4;
    reg  [17:0] zr [0:15];
    reg  [17:0] zo [0:15];
    // A word's fourteen upper bits: three of exponent, how many ones the
    // depth begins with, and eleven of mantissa, the bits after the zero
    // that follows them.
    function [17:0] z_dec;
        input [13:0] w;
        begin
            case (w[13:11])
                3'd0: z_dec = {1'b0, w[10:0], 6'd0};
                3'd1: z_dec = {2'b10, w[10:0], 5'd0};
                3'd2: z_dec = {3'b110, w[10:0], 4'd0};
                3'd3: z_dec = {4'b1110, w[10:0], 3'd0};
                3'd4: z_dec = {5'b11110, w[10:0], 2'd0};
                3'd5: z_dec = {6'b111110, w[10:0], 1'b0};
                3'd6: z_dec = {7'b1111110, w[10:0]};
                default: z_dec = {7'b1111111, w[10:0]};
            endcase
        end
    endfunction
    function [13:0] z_enc;
        input [17:0] z;
        begin
            z_enc = !z[17] ? {3'd0, z[16:6]} : !z[16] ? {3'd1, z[15:5]}
                  : !z[15] ? {3'd2, z[14:4]} : !z[14] ? {3'd3, z[13:3]}
                  : !z[13] ? {3'd4, z[12:2]} : !z[12] ? {3'd5, z[11:1]}
                  : !z[11] ? {3'd6, z[10:0]} : {3'd7, z[10:0]};
        end
    endfunction
    // With z_source_sel the primitive's depth and its dz; else the
    // pixel's and the triangle's.
    wire [17:0] z_px   = om_zsrc ? {pz_z, 3'd0} : z4;
    wire [3:0]  dz_px  = om_zsrc ? pz_dz : z_dzp;
    wire [17:0] zm_w   = zr[s4[3:0]];
    wire [17:0] z_old  = z_dec(zm_w[15:2]);
    wire [3:0]  dz_old = {zm_w[1:0], zm_w[17:16]};
    // Where the stored depth is coarse, its exponent one of the three
    // lowest, memory's dz counts twice over and at least twice the
    // format's step there (angrylion-rdp-plus; docs/n64.md section 10).
    wire [2:0]  zm_e   = zm_w[15:13];
    wire [4:0]  dz_w1  = {1'b0, dz_old} + 5'd1;
    wire [4:0]  dz_fl  = 5'd4 - {2'd0, zm_e};
    wire [4:0]  dz_wd  = zm_e < 3'd3 ? (dz_w1 > dz_fl ? dz_w1 : dz_fl) : {1'b0, dz_old};
    wire [4:0]  dz_max = {1'b0, dz_px} > dz_wd ? {1'b0, dz_px} : dz_wd;
    // The slack is the larger dz's power of two, eight times over: u15.3.
    wire [19:0] slack  = 20'd8 << dz_max;
    wire [20:0] z_lo   = {3'd0, z_px} + {1'd0, slack};
    wire [20:0] old_hi = {3'd0, z_old} + {1'd0, slack};
    reg         zf5, zn5, zi5, zx5;
    reg  [17:0] zw5;
    // For the blender, the pixel's dz and memory's as exponents: the
    // pixel's is the primitive's, or a triangle's from its depth
    // coefficients, or 0 for one without; memory's the Z-buffer's when
    // depth is compared and 15 when it is not. How far each is above the
    // other moves A or B right when B is memory's coverage.
    wire [3:0]  dz_bp  = om_zsrc ? pz_dz : p_z ? z_dzp : 4'd0;
    wire [3:0]  dz_bm  = om_zcmp ? dz_old : 4'd15;
    reg  [3:0]  sa5, sb5;

    // ---- the blender ---------------------------------------------------------------
    // Memory's colour and coverage, as a piece's read left them; black
    // and full when the image is not read.
    reg  [17:0] ma [0:15];
    reg  [17:0] mb [0:7];
    wire [17:0] m_w0  = ma[img_size == 2'd3 ? {1'b0, i5[2:0]} : i5];
    wire [17:0] m_w1  = mb[i5[2:0]];
    wire [23:0] m_rgb = !om_imrd ? 24'd0
                      : img_size == 2'd3 ? {m_w0[15:0], m_w1[15:8]}
                      : {m_w0[15:11], 3'd0, m_w0[10:6], 3'd0, m_w0[5:1], 3'd0};
    wire [2:0]  m_cvg = !om_imrd ? 3'd7 : img_size == 2'd3 ? m_w1[7:5] : {m_w0[0], m_w0[17:16]};
    // In 2-cycle mode the first pass takes memory's colour and coverage
    // from the pixel before in the walker's order `[W: Commands, Set
    // Other Modes, Hazards]`: the one to the left when the major edge is
    // on the left, to the right when it is on the right — each pixel of
    // the span, drawn or not, reads it. At a line's start in the walker's
    // order it is the last pixel the walker read, on the line before or
    // in the primitive before (angrylion-rdp-plus, docs/n64.md section
    // 10). The walker's order is the RTL's on the left; on the right a
    // line's last pixel here is its first there, and its first here its
    // last there.
    function [26:0] mem_dec;
        input [17:0] w0;
        input [17:0] w1;
        begin
            mem_dec = !om_imrd ? {24'd0, 3'd7}
                    : img_size == 2'd3 ? {w0[15:0], w1[15:8], w1[7:5]}
                    : {w0[15:11], 3'd0, w0[10:6], 3'd0, w0[5:1], 3'd0, w0[0], w0[17:16]};
        end
    endfunction
    wire [3:0]  c_i    = s4[3:0];
    wire [3:0]  q_i    = e_lm ? c_i - 4'd1 : c_i + 4'd1;
    wire [26:0] mem_c  = mem_dec(ma[img_size == 2'd3 ? {1'b0, c_i[2:0]} : c_i], mb[c_i[2:0]]);
    wire [26:0] mem_q  = mem_dec(ma[img_size == 2'd3 ? {1'b0, q_i[2:0]} : q_i], mb[q_i[2:0]]);
    wire        px_l0  = line0 && c_i == 4'd0;
    wire        px_ln  = pleft == 11'd0 && {1'b0, c_i} == pn - 5'd1;
    reg  [26:0] carry, lxm, pm5;

    // A pass is P * A + M * B on five-bit factors. In 2-cycle mode the
    // first pass is always made, by the first selects, and what it gives
    // is the second's input; the last pass is made when the pixel
    // blends, and divides when it blends without being forced.
    reg  [13:0] pp_r, pp_g, pp_b, mm_r, mm_g, mm_b;
    wire [14:0] num_r = {1'b0, pp_r} + {1'b0, mm_r};
    wire [14:0] num_g = {1'b0, pp_g} + {1'b0, mm_g};
    wire [14:0] num_b = {1'b0, pp_b} + {1'b0, mm_b};
    wire        fin   = !two || vb1;
    wire [1:0]  bs_p  = vb1 ? om_bl[13:12] : om_bl[15:14];
    wire [1:0]  bs_a  = vb1 ? om_bl[9:8] : om_bl[11:10];
    wire [1:0]  bs_m  = vb1 ? om_bl[5:4] : om_bl[7:6];
    wire [1:0]  bs_b  = vb1 ? om_bl[1:0] : om_bl[3:2];
    wire [23:0] b_in  = vb1 ? {num_r[12:5], num_g[12:5], num_b[12:5]} : rgb5;
    function [23:0] b_colour;
        input [1:0]  sel;
        input [23:0] in;
        input [23:0] mem;
        input [23:0] bl;
        input [23:0] fg;
        begin
            case (sel)
                2'd0: b_colour = in;
                2'd1: b_colour = mem;
                2'd2: b_colour = bl;
                default: b_colour = fg;
            endcase
        end
    endfunction
    wire        b_pv  = !fin;
    wire [23:0] b_mem = b_pv ? pm5[26:3] : m_rgb;
    wire [2:0]  b_mcv = b_pv ? pm5[2:0] : m_cvg;
    wire [23:0] b_p   = b_colour(bs_p, b_in, b_mem, blend[31:8], fog);
    wire [23:0] b_m   = b_colour(bs_m, b_in, b_mem, blend[31:8], fog);
    wire [7:0]  b_a8  = bs_a == 2'd0 ? al5 : bs_a == 2'd1 ? fog_a : bs_a == 2'd2 ? sha5 : 8'd0;
    wire [4:0]  b_a   = b_a8[7:3];
    wire [4:0]  b_b   = bs_b == 2'd0 ? ~b_a : bs_b == 2'd1 ? {b_mcv, 2'b00}
                      : bs_b == 2'd2 ? 5'd31 : 5'd0;
    wire        b_dv  = fin && !om_force;
    // Against memory's coverage, A and B are first moved right by how far
    // the pixel's dz and memory's are apart, then A loses its low two
    // bits and B has them (angrylion-rdp-plus; this was the masking
    // alone, and only when not dividing, docs/n64.md section 10). B
    // counts one more, dividing or not.
    wire        b_adj = bs_b == 2'd1;
    wire [4:0]  a_sh  = b_a >> sa5;
    wire [4:0]  b_sh  = b_b >> sb5;
    wire [4:0]  a_u   = b_adj ? {a_sh[4:2], 2'b00} : b_a;
    wire [4:0]  b_u   = b_adj ? b_sh | 5'd3 : b_b;
    wire [5:0]  f_a   = {1'b0, a_u};
    wire [5:0]  f_b   = {1'b0, b_u} + 6'd1;
    // Two channels to a multiplier, fourteen bits apart.
    wire [21:0] k_p   = {b_p[23:16], 6'd0, b_p[15:8]};
    wire [21:0] k_m   = {b_m[23:16], 6'd0, b_m[15:8]};
    wire [27:0] x_p   = k_p * f_a;
    wire [27:0] x_m   = k_m * f_b;
    // Blue alone, as high in its operand as red is: so placed it is a
    // multiply the flow gives a block.
    wire [21:0] k_pb  = {b_p[7:0], 14'd0};
    wire [21:0] k_mb  = {b_m[7:0], 14'd0};
    wire [27:0] w_pb  = k_pb * f_a;
    wire [27:0] w_mb  = k_mb * f_b;
    wire [13:0] x_pb  = w_pb[27:14];
    wire [13:0] x_mb  = w_mb[27:14];
    // What the pixel is, decided in its last pass.
    wire [4:0]  cv_sum   = {1'b0, cv5} + {2'd0, m_cvg};
    wire        overflow = cv_sum >= 5'd8;
    // The depth compare, by the mode; and an edge blends only where the
    // pixel is not in front of memory by more than the slack.
    wire        z_pass   = !om_zcmp || (om_zmode == 2'd3 ? zf5 && zn5 && !zx5
                                       : om_zmode == 2'd2 ? zi5 || zx5
                                       : zx5 || (overflow ? zi5 : zn5));
    wire        z_far    = !om_zcmp || zf5;
    wire        blend_en = om_force || (om_aa && !overflow && z_far);
    wire        keep_mem = om_coc && !overflow;
    wire        b_full   = bs_a == 2'd0 && bs_b == 2'd0 && al5 == 8'hFF;
    // In 2-cycle mode alpha compare is the next pixel's, `acok`.
    wire        draws    = !(om_ac && !om_ad && !two && al5 < blend[7:0]);
    wire [2:0]  cvg_clamp = !blend_en ? cv5[2:0] - 3'd1 : overflow ? 3'd7 : cv_sum[2:0];
    wire [2:0]  cvg_w    = om_cvg == 2'd0 ? cvg_clamp : om_cvg == 2'd1 ? cv_sum[2:0]
                         : om_cvg == 2'd2 ? 3'd7 : m_cvg;
    // The divisor is A and B without their low two bits, and four: a
    // multiple of four, so one of fifteen, and the quotient is a product
    // with its reciprocal — 2^17 over it, rounded up, which is exact for
    // every sum there can be.
    wire [3:0]  b_k   = {1'b0, a_u[4:2]} + {1'b0, b_u[4:2]} + 4'd1;
    function [17:0] rcp15;
        input [3:0] k;
        begin
            case (k)
                4'd1:  rcp15 = 18'd131072;
                4'd2:  rcp15 = 18'd65536;
                4'd3:  rcp15 = 18'd43691;
                4'd4:  rcp15 = 18'd32768;
                4'd5:  rcp15 = 18'd26215;
                4'd6:  rcp15 = 18'd21846;
                4'd7:  rcp15 = 18'd18725;
                4'd8:  rcp15 = 18'd16384;
                4'd9:  rcp15 = 18'd14564;
                4'd10: rcp15 = 18'd13108;
                4'd11: rcp15 = 18'd11916;
                4'd12: rcp15 = 18'd10923;
                4'd13: rcp15 = 18'd10083;
                4'd14: rcp15 = 18'd9363;
                default: rcp15 = 18'd8739;
            endcase
        end
    endfunction
    wire [17:0] b_rcp = rcp15(b_k);
    reg  [23:0] alt_f;
    reg  [17:0] rcp_f;
    reg  [3:0]  i_f;
    reg  [2:0]  cw_f;
    reg  [17:0] zw_f;
    reg         use_f, dv_f, put_f, gh_f;
    wire [30:0] q_r   = num_r[14:2] * rcp_f;
    wire [30:0] q_g   = num_g[14:2] * rcp_f;
    wire [30:0] q_b   = num_b[14:2] * rcp_f;
    function [7:0] quot;
        input [30:0] q;
        begin
            // Its low eight bits: it wraps, as the forced sum does
            // (this held it to 255; docs/n64.md section 10).
            quot = q[24:17];
        end
    endfunction
    wire [23:0] pass  = dv_f ? {quot(q_r), quot(q_g), quot(q_b)}
                             : {num_r[12:5], num_g[12:5], num_b[12:5]};
    wire [23:0] rgb   = use_f ? pass : alt_f;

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
    // What goes with a texel: whether it is the second texture's, and
    // whether its pixel is launched when it is made.
    reg  [1:0]  tg_a, tg_q1, tg_q2, tg_q3, tg_q4, tg_b, tg_c, tg_d, tg_e, tg_f, tg_g;
    // In copy mode S moves a quarter of DsDx a pixel: the part moves
    // four pixels a step. Flipped, it is T that follows X.
    wire signed [26:0] step_s = (copy_mode && !r_flip) ? ps1 >>> 2 : ps1;
    wire signed [26:0] step_t = (copy_mode && r_flip) ? pt1 >>> 2 : pt1;
    wire signed [27:0] sum_s  = $signed({st_s0, 5'd0}) + step_s;
    wire signed [27:0] sum_t  = $signed({st_t0, 5'd0}) + step_t;
    // Outside copy mode a rectangle's coordinates are a triangle's: the
    // one that follows X starts a quarter of its step back for each
    // quarter its left edge is into the pixel, at half the precision of
    // the five bits below s10.5 (the model's attr_at; this said the
    // coordinate started whole at the corner pixel, which
    // angrylion-rdp-plus does not, docs/n64.md section 10). A coordinate
    // is sixteen bits and wraps.
    wire signed [18:0] fq_s  = r_flip ? 19'sd0 : $signed({1'b0, r_xf}) * st_ds;
    wire signed [18:0] fq_t  = r_flip ? $signed({1'b0, r_xf}) * st_dt : 19'sd0;
    // The start less that quarter-step is the rectangle's alone, so it is
    // made a clock ahead from the registers the command loaded, as PS1 and
    // PT1 are: a coordinate is then one addition, not a multiply and a sum
    // of three (this was all of it in front of the axis, 14.1 ns of the 16
    // placed and routed, where the texture's pipeline had been 11.2).
    reg  signed [28:0] rb_s, rb_t;
    assign ss_o[SS_RB +: 58] = (SS_ENABLE != 0) ? {rb_s, rb_t} : 58'd0;
    always @(posedge clk) begin
        if (ss_load) begin
            {rb_s, rb_t} <= ss_i[SS_RB +: 58];
        end else begin
            rb_s <= $signed({st_s0, 6'd0}) - ((fq_s + 19'sd1) >>> 1);
            rb_t <= $signed({st_t0, 6'd0}) - ((fq_t + 19'sd1) >>> 1);
        end
    end
    wire signed [28:0] r6_s  = rb_s + $signed({ps1, 1'b0});
    wire signed [28:0] r6_t  = rb_t + $signed({pt1, 1'b0});
    wire signed [22:0] co_s = copy_mode ? sum_s[27:5]
                            : p_rect ? {{7{r6_s[21]}}, r6_s[21:6]} : {{7{as1[15]}}, as1};
    wire signed [22:0] co_t = copy_mode ? sum_t[27:5]
                            : p_rect ? {{7{r6_t[21]}}, r6_t[21:6]} : {{7{at1[15]}}, at1};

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
    wire [1:0]  ax_tg = persp ? tg_q4 : tg_a;
    // The tile each stage reads, the primitive's or the next.
    wire [46:0] x_ta = ax_tg[1] ? ta2 : ta;
    wire [47:0] x_tb = ax_tg[1] ? tb2 : tb;
    wire        t_clamp_t = x_ta[19];
    wire [3:0]  x_mask_t  = x_ta[17:14];
    wire [3:0]  t_shift_t = x_ta[13:10];
    wire        t_clamp_s = x_ta[9];
    wire [3:0]  x_mask_s  = x_ta[7:4];
    wire [3:0]  t_shift_s = x_ta[3:0];
    wire [11:0] t_sl      = x_tb[47:36];
    wire [11:0] t_tl      = x_tb[35:24];
    wire [11:0] t_sh      = x_tb[23:12];
    wire [11:0] t_th      = x_tb[11:0];
    wire [15:0] si_w, ti_w;
    wire [4:0]  sf_w, tf_w;
    // A tile clamps when it asks to, and when it has no mask.
    n64_rdp_axis u_axis_s (
        .coord  (ax_s),
        .shift  (t_shift_s),
        .low    (t_sl),
        .high   (t_sh),
        .clamp  (!copy_mode && (t_clamp_s || x_mask_s == 4'd0)),
        .texel  (si_w),
        .frac   (sf_w)
    );
    n64_rdp_axis u_axis_t (
        .coord  (ax_t),
        .shift  (t_shift_t),
        .low    (t_tl),
        .high   (t_th),
        .clamp  (!copy_mode && (t_clamp_t || x_mask_t == 4'd0)),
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
    wire [162:0] tap_state;
    wire [15:0] c_value;
    wire c_put, vc, vd, ve, vf, vg;
    wire [4:0] valid_g;
    assign {vc, vd, ve, vf, vg} = valid_g;
    wire [31:0] tx_g;
    wire [5:0] wt_g;
    wire [1:0] slot_g;
    wire mid_g;
    n64_rdp_tap #(.SS_ENABLE(SS_ENABLE), .SS_SYNC(SS_SYNC)) u_tap0 (
        .clk(clk), .loading(loading), .tw_even(tw_even), .tw_odd(tw_odd), .tw_half(tw_half),
        .tw_word(tw_word), .tw_de(tw_de), .tw_do(tw_do),
        .slot(WIDE ? 2'd0 : slot), .tg_b(tg_b), .tg_c(tg_c), .tg_d(tg_d), .tg_e(tg_e), .tg_f(tg_f),
        .filt(filt), .om_filt(om_filt), .om_ac(om_ac), .om_ia(om_ia),
        .om_tlut(om_tlut), .om_mid(om_mid), .copy_mode(copy_mode), .vb(vb),
        .si_b(si_b), .ti_b(ti_b), .sf_b(sf_b), .tf_b(tf_b), .ta(ta), .ta2(ta2),
        .ss_load(ss_load), .ss_tmem_wr(ss_tmem_wr), .ss_tmem_addr(ss_tmem_addr),
        .ss_tmem_wd(ss_tmem_wd), .ss_tmem_rd(ss_tmem_rd),
        .tq_i(ss_i[SS_TQ +: 48]), .tq_o(ss_o[SS_TQ +: 48]),
        .ss_i(ss_i[SS_TEX + 96 +: 163]), .ss_o(tap_state),
        .copy_colour(c_value), .copy_put(c_put), .valid(valid_g),
        .index(slot_g), .middle(mid_g),
        .colour(tx_g), .weight(wt_g)
    );

    wire [31:0] wide_colour;
    wire [1:0] wide_tag;
    wire pending_taps, wide_valid;
    generate if (WIDE) begin : g_wide
        wire [31:0] tap1, tap2, tap3;
        wire [5:0] wt_s;
        wire [95:0] adjacent;
        wire [17:0] weights;
        genvar tap;
        for (tap = 0; tap < 3; tap = tap + 1) begin : g_corner
            localparam [1:0] CORNER = tap + 1;
            n64_rdp_tap other (
                .clk(clk), .loading(loading), .tw_even(tw_even), .tw_odd(tw_odd), .tw_half(tw_half),
                .tw_word(tw_word), .tw_de(tw_de), .tw_do(tw_do),
                .slot(CORNER), .tg_b(tg_b), .tg_c(tg_c), .tg_d(tg_d), .tg_e(tg_e), .tg_f(tg_f),
                .filt(filt), .om_filt(om_filt), .om_ac(om_ac), .om_ia(om_ia),
                .om_tlut(om_tlut), .om_mid(om_mid), .copy_mode(copy_mode), .vb(vb),
                .si_b(si_b), .ti_b(ti_b), .sf_b(sf_b), .tf_b(tf_b), .ta(ta), .ta2(ta2),
                .ss_load(1'b0), .ss_tmem_wr(1'b0), .ss_tmem_addr(10'd0),
                .ss_tmem_wd(48'd0), .ss_tmem_rd(), .tq_i(48'd0), .tq_o(),
                .ss_i(163'd0), .ss_o(), .copy_colour(), .copy_put(),
                .valid(), .index(), .middle(),
                .colour(adjacent[tap * 32 +: 32]), .weight(weights[tap * 6 +: 6])
            );
        end
        assign {tap3, tap2, tap1} = adjacent;
        assign wt_s = weights[5:0];

        // A triangle's weights sum to 32. In parallel, accumulate
        // nonnegative contributions and round once, as in the folded
        // filter. The opposite corner only enters the middle average.
        reg v_h, v_i, mid_h;
        reg [1:0] tag_h, tag_i;
        always @(posedge clk) begin
            v_h <= vg;
            v_i <= v_h;
            tag_h <= tg_g;
            tag_i <= tag_h;
            mid_h <= mid_g;
        end
        assign wide_tag = tag_i;
        assign pending_taps = v_h || v_i;
        assign wide_valid = v_i;
        wire [5:0] wt_base = 6'd32 - wt_s - wt_g;
        genvar ch;
        for (ch = 0; ch < 4; ch = ch + 1) begin : g_channel
            wire [7:0] b = tx_g[8*ch +: 8];
            wire [7:0] x = tap1[8*ch +: 8];
            wire [7:0] y = tap2[8*ch +: 8];
            wire [7:0] d = tap3[8*ch +: 8];
            reg [13:0] pb, px, py;
            reg [9:0] mean;
            reg [7:0] value;
            wire [13:0] sum = pb + px + py + 14'd16;
            always @(posedge clk) begin
                pb <= b * wt_base;
                px <= x * wt_s;
                py <= y * wt_g;
                mean <= {2'd0,b} + {2'd0,x} + {2'd0,y} + {2'd0,d} + 10'd2;
                value <= mid_h ? mean[9:2] : sum[12:5];
            end
            assign wide_colour[8*ch +: 8] = value;
        end
    end else begin : g_narrow
        assign wide_tag = 2'd0;
        assign pending_taps = 1'b0;
        assign wide_valid = 1'b0;
        assign wide_colour = 32'd0;
    end endgenerate

    wire [31:0] tex_res;
    wire res_v = WIDE ? wide_valid : vg && (!filt || slot_g == last_tap);
    wire ss_tex_wr = (SS_ENABLE != 0) && ss_tex_we;
    wire [5:0] tex_aw = ss_tex_wr ? ss_tex_addr : tex_in;
    wire [33:0] tex_wd = ss_tex_wr ? ss_tex_wd : WIDE ? {wide_tag, wide_colour} : {tg_g, tex_res};
    assign ss_tex_rd = (SS_ENABLE != 0) ? results[ss_tex_addr] : 34'd0;
    assign ss_o[SS_FIFO +: 12] = {tex_in, tex_out};
    always @(posedge clk) begin
        if (ss_tex_wr || (res_v && !ss_load))
            results[tex_aw] <= tex_wd;
    end
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            tex_in  <= 6'd0;
            tex_out <= 6'd0;
        end else if (ss_load) begin
            {tex_in, tex_out} <= ss_i[SS_FIFO +: 12];
        end else if (state == S_CHUNK) begin
            tex_in  <= 6'd0;
            tex_out <= 6'd0;
        end else begin
            if (res_v)   tex_in  <= tex_in + 6'd1;
            if (consume) tex_out <= tex_out + 6'd1;
        end
    end
    n64_rdp_filt #(.SS_ENABLE (SS_ENABLE)) u_filt (
        .clk  (clk),
        .v    (vg),
        .filt (filt),
        .slot (slot_g),
        .wt   (wt_g),
        .mid  (mid_g),
        .t    (tx_g),
        .res  (tex_res),
        .ss_o (ss_o[SS_FL +: 128]),
        .ss_i (ss_i[SS_FL +: 128]),
        .ss_we (ss_we)
    );
    // The texture pipeline's flip-flops, one identical list for the save
    // concatenation and the restore load.
    assign ss_o[SS_TEX +: 659] = (SS_ENABLE == 0) ? 659'd0 :
        {ps1, pt1, as1, at1, aw1, va,
         tg_a, tg_q1, tg_q2, tg_q3, tg_q4, tg_b, tg_c, tg_d, tg_e, tg_f, tg_g,
         q1_s, q1_t, q1_sat, q1_sh, q1_point, q1_diff, q1_f, vq1,
         q2_s, q2_t, q2_sat, q2_sh, q2_rcp, vq2,
         q3_ps, q3_pt, q3_sat, q3_sh, q3_sn, q3_tn, vq3,
         q4_s, q4_t, vq4,
         si_b, ti_b, sf_b, tf_b, vb,
         tap_state,
         t1_cur, t0_prev, t0_cur};
    always @(posedge clk) begin
      if (ss_load) begin
        {ps1, pt1, as1, at1, aw1, va,
         tg_a, tg_q1, tg_q2, tg_q3, tg_q4, tg_b, tg_c, tg_d, tg_e, tg_f, tg_g,
         q1_s, q1_t, q1_sat, q1_sh, q1_point, q1_diff, q1_f, vq1,
         q2_s, q2_t, q2_sat, q2_sh, q2_rcp, vq2,
         q3_ps, q3_pt, q3_sat, q3_sh, q3_sn, q3_tn, vq3,
         q4_s, q4_t, vq4,
         si_b, ti_b, sf_b, tf_b, vb,
         t1_cur, t0_prev, t0_cur} <= {ss_i[SS_TEX + 259 +: 400], ss_i[SS_TEX +: 96]};
      end else begin
        ps1    <= pr_s;
        pt1    <= pr_t;
        as1    <= tx_now[15:0];
        at1    <= tx_now[31:16];
        aw1    <= tx_now[47:32];
        va     <= t_v;
        tg_a   <= {g_t1, g_lau};
        tg_q1  <= tg_a;
        tg_q2  <= tg_q1;
        tg_q3  <= tg_q2;
        tg_q4  <= tg_q3;
        tg_b   <= ax_tg;
        tg_c   <= tg_b;
        tg_d   <= tg_c;
        tg_e   <= tg_d;
        tg_f   <= tg_e;
        tg_g   <= tg_f;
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
        // Retain the preceding texel in consumer order, even if TMEM
        // has already supplied the entire piece.
        if (consume) begin
            if (head[33]) begin
                t1_cur <= head[31:0];
            end else begin
                t0_prev <= t0_cur;
                t0_cur  <= head[31:0];
            end
        end
      end
    end

    // A piece's pixels, as they will be written: whether, the coverage,
    // the colour — or, in copy mode, whether and the sixteen bits.
    reg  [27:0] pbuf [0:15];
    // The pixel pipeline's flip-flops, one identical list for the save
    // concatenation and the restore load.
    assign ss_o[SS_PIX +: 610] = (SS_ENABLE == 0) ? 610'd0 :
        {v1, i1, h1, v2, gh1, s2, sh2, c_t0, c_tn, c_t1,
         v3, s3, v2b, s2b, v3b, s3b, v4, s4,
         rgb5, al5, sha5, cv5, put5, i5, gh5,
         zf5, zn5, zi5, zx5, zw5, sa5, pm5, carry, lxm, sb5,
         z2b, z3b, z4, vb0, vb1, vn,
         pp_r, pp_g, pp_b, mm_r, mm_g, mm_b,
         alt_f, use_f, dv_f, rcp_f, cw_f, put_f, zw_f, i_f, gh_f};
    always @(posedge clk) begin
      if (ss_load) begin
        {v1, i1, h1, v2, gh1, s2, sh2, c_t0, c_tn, c_t1,
         v3, s3, v2b, s2b, v3b, s3b, v4, s4,
         rgb5, al5, sha5, cv5, put5, i5, gh5,
         zf5, zn5, zi5, zx5, zw5, sa5, pm5, carry, lxm, sb5,
         z2b, z3b, z4, vb0, vb1, vn,
         pp_r, pp_g, pp_b, mm_r, mm_g, mm_b,
         alt_f, use_f, dv_f, rcp_f, cw_f, put_f, zw_f, i_f, gh_f} <= ss_i[SS_PIX +: 610];
      end else begin
        v1   <= g_v;
        i1   <= gi;
        h1   <= hit;
        v2   <= v1;
        gh1  <= g_gh;
        s2   <= {gh1, shade_in[7:0], cvg, put, i1};
        if (v1) begin
            sh2  <= shade_in;
            // With the texture a pixel ahead, the last made is the next
            // pixel's.
            c_t0 <= la ? t0_prev : t0_cur;
            c_tn <= la ? t0_cur : t0_prev;
            c_t1 <= t1_cur;
        end
        v3   <= v2;
        s3   <= s2;
        v2b  <= two && v3;
        s2b  <= s3;
        v3b  <= v2b;
        s3b  <= s2b;
        v4   <= two ? v3b : v3;
        s4   <= two ? s3b : s3;
        if (v4) begin
            rgb5 <= {comb_r, comb_g, comb_b};
            al5  <= al_n;
            sha5 <= s4[16:9];
            cv5  <= cv_n;
            // A pixel anti-aliased to no coverage is not drawn.
            put5 <= s4[4] && !(om_cvgxa && om_aa && cv_n == 4'd0);
            i5   <= s4[3:0];
            gh5  <= s4[17];
            // Farther (not in front by more than the slack), nearer
            // (not behind by more), in front, and memory the farthest.
            zf5  <= z_lo >= {3'd0, z_old};
            zn5  <= {3'd0, z_px} <= old_hi;
            zi5  <= z_px < z_old;
            zx5  <= z_old == 18'h3FFFF;
            // dz's lower two bits are the ninth bits, its upper two the
            // word's lowest.
            zw5  <= {dz_px[1:0], z_enc(z_px), dz_px[3:2]};
            sa5  <= dz_bp > dz_bm ? dz_bp - dz_bm : 4'd0;
            // A ghost reads no memory: it is past the walker's span or
            // will be read again in its own piece.
            if (s4[17]) begin
            end else if (e_lm) begin
                pm5   <= c_i == 4'd0 ? carry : mem_q;
                carry <= mem_c;
            end else begin
                // The carry is still the line before's at the line's
                // last pixel here: it moves only then.
                pm5 <= !px_ln ? mem_q : carry;
                if (px_l0)
                    lxm <= mem_c;
                if (px_ln)
                    carry <= px_l0 ? mem_c : lxm;
            end
            sb5  <= dz_bm > dz_bp ? dz_bm - dz_bp : 4'd0;
        end
        z2b  <= z_now;
        z3b  <= z2b;
        z4   <= two ? z3b : z_now;
        vb0  <= v4;
        vb1  <= two && vb0;
        vn   <= two ? vb1 : vb0;
        pp_r <= x_p[27:14];
        pp_g <= x_p[13:0];
        pp_b <= x_pb;
        mm_r <= x_m[27:14];
        mm_g <= x_m[13:0];
        mm_b <= x_mb;
        // With color_on_cvg a pixel that does not overflow is the pass's
        // M; one that does not blend, or whose alpha is all of it, its P.
        alt_f <= keep_mem ? b_m : b_p;
        use_f <= !keep_mem && blend_en && !b_full;
        dv_f  <= b_dv;
        rcp_f <= b_rcp;
        cw_f  <= cvg_w;
        put_f <= put5 && draws && z_pass;
        zw_f  <= zw5;
        i_f   <= i5;
        gh_f  <= gh5;
      end
    end
    // The per-piece buffers share one save address `ss_buf_addr`; each
    // borrows its one write port, muxed so the default build is unchanged.
    // `mb` is only eight deep: its save write is ignored at and above
    // eight, and its save read aliases the low three bits.
    wire         ma_we = ss_buf_wr | (paired && rd_valid && !ss_load)
                       | ((state == S_RDAT && rd_valid && !zph
                         && !(img_size == 2'd3 && j[0])) & ~ss_load);
    wire [3:0]   ma_aw = ss_buf_wr ? ss_buf_addr : paired ? rwords[3:0]
                       : (img_size == 2'd3 ? {1'b0, j[3:1]} : j[3:0]);
    wire [17:0]  ma_wd = ss_buf_wr ? ss_buf_wd[116:99] : (wa[22] ? 18'd0 : rd_data);
    always @(posedge clk) begin
        if (ma_we)
            ma[ma_aw] <= ma_wd;
    end
    wire         mb_we = (ss_buf_wr & ~ss_buf_addr[3])
                       | ((state == S_RDAT && rd_valid && !zph && img_size == 2'd3 && j[0]) & ~ss_load);
    wire [2:0]   mb_aw = ss_buf_wr ? ss_buf_addr[2:0] : j[3:1];
    wire [17:0]  mb_wd = ss_buf_wr ? ss_buf_wd[98:81] : (wa[22] ? 18'd0 : rd_data);
    always @(posedge clk) begin
        if (mb_we)
            mb[mb_aw] <= mb_wd;
    end
    wire         zr_we = ss_buf_wr | ((state == S_RDAT && rd_valid && zph) & ~ss_load);
    wire [3:0]   zr_aw = ss_buf_wr ? ss_buf_addr : j[3:0];
    wire [17:0]  zr_wd = ss_buf_wr ? ss_buf_wd[80:63] : (wa[22] ? 18'd0 : rd_data);
    always @(posedge clk) begin
        if (zr_we)
            zr[zr_aw] <= zr_wd;
    end
    wire         zo_we = ss_buf_wr | ((vn && !gh_f) & ~ss_load);
    wire [3:0]   zo_aw = ss_buf_wr ? ss_buf_addr : i_f;
    wire [17:0]  zo_wd = ss_buf_wr ? ss_buf_wd[62:45] : zw_f;
    always @(posedge clk) begin
        if (zo_we)
            zo[zo_aw] <= zo_wd;
    end
    wire        c_we = copy_mode && vf;
    wire         pbuf_we = ss_buf_wr | ((c_we || (vn && !gh_f)) & ~ss_load);
    wire [3:0]   pbuf_aw = ss_buf_wr ? ss_buf_addr : (c_we ? gi : i_f);
    wire [27:0]  pbuf_wd = ss_buf_wr ? ss_buf_wd[44:17]
                         : (c_we ? {c_put, 11'd0, c_value} : {put_f, cw_f, rgb});
    always @(posedge clk) begin
        if (pbuf_we)
            pbuf[pbuf_aw] <= pbuf_wd;
    end
    assign ss_buf_rd = (SS_ENABLE != 0)
        ? {ma[ss_buf_addr], mb[ss_buf_addr[2:0]], zr[ss_buf_addr], zo[ss_buf_addr],
           pbuf[ss_buf_addr], lfifo[ss_buf_addr], acok[ss_buf_addr]}
        : 117'd0;
    wire        idle_pipe = !(v1 || v2 || v3 || v2b || v3b || v4 || vb0 || vb1 || vn
                              || va || vq1 || vq2 || vq3 || vq4
                              || vb || vc || vd || ve || vf || vg || pending_taps || queued);
    // A pixel's place in the piece as its words go out: a word a pixel
    // for depth, and two for a 32-bit colour.
    wire [3:0]  b_i   = (img_size == 2'd3 && !zph) ? {1'b0, j[3:1]} : j[3:0];
    wire [27:0] b_q   = pbuf[b_i];
    wire        b_put = b_q[27] && (!acn || acok[b_i]);
    wire [2:0]  b_cw  = b_q[26:24];
    wire [23:0] b_rgb = b_q[23:0];

    // Dither, as the colour goes out: by the pixel's X — a piece begins
    // a multiple of four pixels into its line — and its Y, or Y's bits
    // 2:1 when the scissor keeps one field, an entry of the magic square
    // or of the Bayer matrix; a channel whose low three bits exceed it
    // goes up to the next multiple of eight, held to 255.
    wire [1:0]  d_x   = lx[1:0] + b_i[1:0];
    wire [1:0]  d_y   = sc_field ? sp_y[2:1] : sp_y[1:0];
    function [2:0] d_th;
        input       bayer;
        input [3:0] at;
        begin
            case ({bayer, at})
                5'h00: d_th = 3'd0; 5'h01: d_th = 3'd6; 5'h02: d_th = 3'd1; 5'h03: d_th = 3'd7;
                5'h04: d_th = 3'd4; 5'h05: d_th = 3'd2; 5'h06: d_th = 3'd5; 5'h07: d_th = 3'd3;
                5'h08: d_th = 3'd3; 5'h09: d_th = 3'd5; 5'h0A: d_th = 3'd2; 5'h0B: d_th = 3'd4;
                5'h0C: d_th = 3'd7; 5'h0D: d_th = 3'd1; 5'h0E: d_th = 3'd6; 5'h0F: d_th = 3'd0;
                5'h10: d_th = 3'd0; 5'h11: d_th = 3'd4; 5'h12: d_th = 3'd1; 5'h13: d_th = 3'd5;
                5'h14: d_th = 3'd4; 5'h15: d_th = 3'd0; 5'h16: d_th = 3'd5; 5'h17: d_th = 3'd1;
                5'h18: d_th = 3'd3; 5'h19: d_th = 3'd7; 5'h1A: d_th = 3'd2; 5'h1B: d_th = 3'd6;
                5'h1C: d_th = 3'd7; 5'h1D: d_th = 3'd3; 5'h1E: d_th = 3'd6; default: d_th = 3'd2;
            endcase
        end
    endfunction
    wire [2:0]  d_t   = d_th(om_dith[0], {d_y, d_x});
    function [7:0] dith;
        input [7:0] c;
        input [2:0] t;
        begin
            dith = c[2:0] <= t ? c : c[7:3] == 5'd31 ? 8'hFF : {c[7:3] + 5'd1, 3'd0};
        end
    endfunction
    wire [23:0] d_rgb = om_dith[1] ? b_rgb
                      : {dith(b_rgb[23:16], d_t), dith(b_rgb[15:8], d_t), dith(b_rgb[7:0], d_t)};

    wire [17:0] one_data = copy_mode ? {b_rgb[0], b_rgb[0], b_rgb[15:0]} : zph ? zo[j[3:0]]
        : img_size == 2'd3
        ? (j[0] ? {2'b00, d_rgb[7:0], b_cw, 5'd0} : {1'b0, d_rgb[8], d_rgb[23:8]})
        : {b_cw[1:0], d_rgb[23:19], d_rgb[15:11], d_rgb[7:3], b_cw[2]};

    // A piece: sixteen pixels at most, eight of 32 bits — twelve and four
    // in 2-cycle mode with the major edge on the right, whose first pass
    // takes memory from the pixel to the right of each: a piece that is
    // not its line's last reads one pixel past its end. (A multiple of
    // four still, which dither's X wants.)
    wire        c_ext = two && !e_lm;
    wire [4:0]  c_max = img_size == 2'd3 ? (c_ext ? 5'd4 : 5'd8) : (c_ext ? 5'd12 : 5'd16);
    wire [4:0]  c_n   = pleft > {6'd0, c_max} ? c_max : pleft[4:0];
    wire [4:0]  c_rn  = c_n + {4'd0, c_ext && pleft > {6'd0, c_n}};

    assign wr_data  = fill_mode ? {f_n1, f_lo[0], f_hi, f_lo} : one_data;
    // Nothing is written beyond the eight megabytes the port addresses.
    assign wr_be    = wa[22] ? 2'b00 : fill_mode ? f_be : {2{b_put}};
    // This port receives reads in issue order. During the last depth
    // burst offer the colour read as well if the entire piece fits
    // in a single row. A delayed grant sees the same request in S_RREQ.
    reg colour_sent, any_put;
    wire read_ahead = state == S_RDAT && zph && om_imrd && !colour_sent
                    && nleft == {7'd0, bcnt} && wsave[8:0] <= 9'd496;
    wire take_colour = read_ahead && cmd_ready;
    assign ss_o[SS_PAIR +: 2] = {colour_sent, any_put};
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            colour_sent <= 1'b0;
            any_put     <= 1'b0;
        end else if (ss_load) begin
            {colour_sent, any_put} <= ss_i[SS_PAIR +: 2];
        end else if (state == S_CHUNK) begin
            colour_sent <= 1'b0;
            any_put     <= 1'b0;
        end else begin
            if (take_colour)
                colour_sent <= 1'b1;
            // Alpha lookahead may mask more pixels at writeback.
            // Only suppress the bursts when no pixel could be written.
            if ((c_we && c_put) || (vn && !gh_f && put_f))
                any_put <= 1'b1;
        end
    end

    // In order, one result per pixel, even for a masked pixel. Both
    // halves of a 32-bit colour must wait for the same result. The
    // depth burst follows the entire colour burst.
    wire buffered = !overlap || zph || {1'b0, b_i} < gk;
    assign wr_valid = (state == S_BDAT && buffered) || (state == S_PAIR && !j[4]);
    assign cmd_valid = state == S_FREQ || state == S_CANCEL || state == S_BREQ || state == S_LRQ
                    || state == S_RREQ || state == S_AHEAD || state == S_SEND || read_ahead || next_load;
    assign cmd_we   = state == S_BREQ || state == S_SEND;
    // An image read with coverage destination SAVE preserves both
    // hidden bits of each 16-bit colour. Only this port writes them.
    // The top coverage bit stays in the ordinary colour word.
    wire preserve = !zph && img_size == 2'd2 && !om_cyc[1] && om_imrd && om_cvg == 2'd3;
    // In a flat rectangle that cannot use coverage to select a colour,
    // decide depth or scale a blend, skip its hidden read too. Keep the
    // last piece for the carry into a subsequent two-cycle primitive.
    wire skip_read = stream && preserve && pleft != 11'd0 && !om_aa && !om_coc
                     && !om_zcmp && om_bl[3:2] != 2'd1;
    assign cmd_nine = (state == S_BREQ && !preserve)
                   || (state == S_RREQ && (zph || img_size != 2'd3) && !skip_read)
                   || (read_ahead && img_size != 2'd3);
    // Only pair complete, disjoint pieces in one memory row. The
    // last piece still needs its coverage, and depth can alias colour.
    wire chain = skip_read && !z_wr && pleft > 11'd16 && !wa[22] && wa[8:0] <= 9'd480;
    wire        img_rw   = state == S_BREQ || state == S_RREQ || state == S_SEND;
    assign cmd_addr = next_load ? next_sw
                    : read_ahead ? wsave[21:0]
                    : state == S_AHEAD ? wa[21:0] + 22'd16
                    : img_rw ? wa[21:0] : state == S_LRQ ? sw[21:0]
                    : state == S_CANCEL ? {word[22:3], 2'b00} : {r_cur[22:3], 2'b00};
    assign cmd_len  = next_load ? next_len[3:0] - 4'd1
                    : read_ahead ? rwords[3:0] - 4'd1
                    : state == S_AHEAD ? 4'd15
                    : img_rw ? blen_m[3:0] : state == S_LRQ ? l_len_m[3:0] : {rcnt, 2'b11};

    // Only the DMEM address wraps at 4 KiB. Until the word arrives its
    // register holds the requested offset, stable even if a new START
    // and END replace CURRENT. Both it and the state are in SS_MAIN.
    assign xbus_req  = !ss_load && (state == S_XREQ || state == S_XDROP);
    assign xbus_addr = word[11:3];

    wire want = !freeze && (flush ? (r_cur != r_end || have != 5'd0) : r_cur < r_end);
    assign busy = state != S_IDLE || want || advance;

    // The main block's flip-flops, one identical list for the save
    // concatenation and the restore load below.
    assign ss_o[SS_MAIN +: 2047] = (SS_ENABLE == 0) ? 2047'd0 :
        {next_end, end_pend, state, r_start, r_end, r_cur, xbus, freeze, flush, pipe_busy, start_pend,
         irq, reg_ready, dp_ready, have, rcnt, zph, xq, gk, gi, xt, slot,
         word, w0, r_st, e_xl, e_dxl, e_xh, e_dxh, e_xm, e_dxm,
         ta, tb, p_tile, e_lm, e_yl, e_ym, e_yh, p_shade, p_tex, p_z, p_rect,
         r_flip, r_x0, r_xf, r_y0,
         ld_kind, ld_32, ld_sl, ld_tl, ld_dxt, ld_row, ld_rows, ld_words,
         key_center, key_scale, k4, k5, pz_z, pz_dz, zimg,
         sc_xh, sc_yh, sc_xl, sc_yl, sc_field, sc_odd,
         om_cyc, om_cvg, om_aa, om_ad, om_ac, om_tlut, om_ia, om_persp, om_filt, om_mid,
         om_bl, om_force, om_acs, om_cvgxa, om_coc, om_imrd, om_zsrc, om_zcmp, om_zupd, om_zmode, om_dith,
         fill, fog, fog_a, blend, prim_lod, prim, env,
         cc0_a, cc0_b, cc0_c, cc0_d, ca0_a, ca0_b, ca0_c, ca0_d,
         cc_a, cc_b, cc_c, cc_d, ca_a, ca_b, ca_c, ca_d,
         tex_size, tex_width, tex_addr, img_size, img_width, img_addr,
         ta2, tb2, major, minor, dq_major, dq_minor, k,
         sp_l0, sp_l1, sp_l2, sp_l3, sp_r0, sp_r1, sp_r2, sp_r3, sp_v,
         all_under, all_over, sp_y, sp_ln, mx,
         lx, rx, yw, wa, s_odd, e_even, rb, nleft, j, pleft, piece0,
         zw, an, gcnt, bg_p, fg_p, fs, hold, grp, pro, line0,
         wsave, zs, pn, bcnt, pwords, rwords, reg_rdata, dp_rdata,
         ld_pix, ld_w, ld_cnt, sw, skip, bleft, swords, bi, wto, wodd,
         lbn, fcnt, fidx, e0, e1, tc, fph};

    always @(posedge clk) begin
        if (!rst_n) begin
            state      <= S_IDLE;
            r_start    <= 21'd0;
            r_end      <= 21'd0;
            next_end   <= 21'd0;
            end_pend   <= 1'b0;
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
            zph        <= 1'b0;
        end else if (ss_load) begin
            // A save-state restore: every main-block flip-flop loaded from
            // `ss_i`, in the order `ss_o` concatenates them above. Held
            // while `ss_we` is high, so the block stands frozen at `ss_i`
            // and its memory writes stay off while the addressed ports are
            // streamed back under it.
            {next_end, end_pend, state, r_start, r_end, r_cur, xbus, freeze, flush, pipe_busy, start_pend,
             irq, reg_ready, dp_ready, have, rcnt, zph, xq, gk, gi, xt, slot,
             word, w0, r_st, e_xl, e_dxl, e_xh, e_dxh, e_xm, e_dxm,
             ta, tb, p_tile, e_lm, e_yl, e_ym, e_yh, p_shade, p_tex, p_z, p_rect,
             r_flip, r_x0, r_xf, r_y0,
             ld_kind, ld_32, ld_sl, ld_tl, ld_dxt, ld_row, ld_rows, ld_words,
             key_center, key_scale, k4, k5, pz_z, pz_dz, zimg,
             sc_xh, sc_yh, sc_xl, sc_yl, sc_field, sc_odd,
             om_cyc, om_cvg, om_aa, om_ad, om_ac, om_tlut, om_ia, om_persp, om_filt, om_mid,
             om_bl, om_force, om_acs, om_cvgxa, om_coc, om_imrd, om_zsrc, om_zcmp, om_zupd, om_zmode, om_dith,
             fill, fog, fog_a, blend, prim_lod, prim, env,
             cc0_a, cc0_b, cc0_c, cc0_d, ca0_a, ca0_b, ca0_c, ca0_d,
             cc_a, cc_b, cc_c, cc_d, ca_a, ca_b, ca_c, ca_d,
             tex_size, tex_width, tex_addr, img_size, img_width, img_addr,
             ta2, tb2, major, minor, dq_major, dq_minor, k,
             sp_l0, sp_l1, sp_l2, sp_l3, sp_r0, sp_r1, sp_r2, sp_r3, sp_v,
             all_under, all_over, sp_y, sp_ln, mx,
             lx, rx, yw, wa, s_odd, e_even, rb, nleft, j, pleft, piece0,
             zw, an, gcnt, bg_p, fg_p, fs, hold, grp, pro, line0,
             wsave, zs, pn, bcnt, pwords, rwords, reg_rdata, dp_rdata,
             ld_pix, ld_w, ld_cnt, sw, skip, bleft, swords, bi, wto, wodd,
             lbn, fcnt, fidx, e0, e1, tc, fph} <= ss_i[SS_MAIN +: 2047];
        end else begin
            if (dp_clear)
                irq <= 1'b0;
            // A pixel into this pipeline, or a copied one into the buffer.
            if (g_v && !(g_gh && bg_p))
                xq <= xq + 10'd1;
            if (overlap ? vn : g_v)
                gk <= gk + 5'd1;
            if (g_v || c_we)
                gi <= gi + 4'd1;
            if (t_step)
                xt <= xt + 10'd1;
            if (vb)
                slot <= (filt && slot != last_tap) ? slot + 2'd1 : 2'd0;

            if (hold != 2'd0)
                hold <= hold - 2'd1;
            if (offer && two)
                hold <= 2'd2;
            if (consume && head[32] && two)
                hold <= 2'd2;
            if (t_v) begin
                fs <= fs_last ? 2'd0 : fs + 2'd1;
                if (fs_last) begin
                    if (pro) begin
                        pro <= 1'b0;
                    end else if (!g_last) begin
                        grp <= 1'b1;
                    end else begin
                        grp  <= 1'b0;
                        gcnt <= gcnt - 5'd1;
                    end
                end
            end

            case (state)
                S_IDLE: begin
                    if (advance) begin
                        r_cur      <= r_start;
                        r_end      <= next_end;
                        have       <= 5'd0;
                        start_pend <= 1'b0;
                        end_pend   <= 1'b0;
                        pipe_busy  <= !freeze && !flush;
                    end else if (!freeze && flush) begin
                        r_cur <= r_end;
                        have  <= 5'd0;
                    end else if (want && !restart) begin
                        if (xbus) begin
                            word[11:3] <= r_cur[11:3];
                            state <= S_XREQ;
                        end else begin
                            rcnt <= take[1:0] - 2'd1;
                            state <= S_FREQ;
                        end
                    end
                end
                S_XREQ, S_XDROP: begin
                    // A replacement list cannot cancel an outstanding
                    // read at the RSP. Drain its response before fetching
                    // from the new CURRENT. An END extension keeps it.
                    if (xbus_ready) begin
                        if (state == S_XDROP || restart)
                            state <= S_IDLE;
                        else begin
                            word  <= xbus_data;
                            r_cur <= r_cur + 21'd1;
                            state <= S_DEC;
                        end
                    end else if (restart) begin
                        state <= S_XDROP;
                    end
                end
                S_FREQ, S_CANCEL: begin
                    if (cmd_ready) begin
                        rcnt <= 2'd0;
                        state <= (restart || state == S_CANCEL) ? S_FDROP : S_FDAT;
                    end else if (restart && state == S_FREQ) begin
                        word[22:3] <= r_cur[22:3];
                        state <= S_CANCEL;
                    end
                end
                S_FDROP: if (rd_valid && rd_last) state <= S_IDLE;
                S_FDAT: begin
                    if (restart)
                        state <= (rd_valid && rd_last) ? S_IDLE : S_FDROP;
                    else if (rd_valid) begin
                        word <= {word[47:0], rd_data[15:0]};
                        rcnt <= rcnt + 2'd1;
                        if (rcnt == 2'd3) begin
                            r_cur <= r_cur + 21'd1;
                            state <= rd_last ? S_DEC : S_MORE;
                        end
                    end
                end
                S_DEC, S_MORE: begin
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
                    // Decode the complete doubleword while accepting the
                    // first beat of the next one. There may be a gap.
                    if (state == S_MORE) begin
                        state <= restart ? S_FDROP : S_FDAT;
                        if (rd_valid) begin
                            word <= {word[47:0], rd_data[15:0]};
                            rcnt <= 2'd1;
                        end
                    end
                end
                S_EXEC: begin
                    state <= S_IDLE;
                    ta    <= ta_now;
                    tb    <= tb_now;
                    p_tile <= tix;
                    if (op[5:3] == 3'b001) begin
                        e_lm <= c[55];
                        e_yl <= c[45:32];
                        e_ym <= c[29:16];
                        e_yh <= c[13:0];
                        p_shade <= op[2];
                        p_tex   <= op[1];
                        p_z     <= op[0];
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
                        p_z     <= 1'b0;
                        p_rect  <= 1'b1;
                        // A plain rectangle is a textured one with every
                        // texture attribute zero.
                        if (op == 6'h36)
                            r_st <= 64'd0;
                        r_flip <= op == 6'h25;
                        r_x0   <= c[23:14];
                        r_xf   <= c[13:12];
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
                            6'h2E: begin
                                pz_z  <= c[30:16];
                                pz_dz <= top16(c[15:0]);
                            end
                            6'h3E: zimg <= c[23:1];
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
                                om_cvg <= c[9:8];
                                om_aa  <= c[3];
                                om_ad  <= c[1];
                                om_ac  <= c[0];
                                om_tlut <= c[47];
                                om_ia   <= c[46];
                                om_persp <= c[51];
                                om_filt <= c[45];
                                om_mid  <= c[44];
                                om_bl   <= c[31:16];
                                om_force <= c[14];
                                om_acs  <= c[13];
                                om_cvgxa <= c[12];
                                om_coc  <= c[7];
                                om_imrd <= c[6];
                                om_zsrc <= c[2];
                                om_zcmp <= c[4];
                                om_zupd <= c[5];
                                om_zmode <= c[11:10];
                                om_dith <= c[39:38];
                            end
                            6'h37: fill <= c[31:0];
                            6'h38: begin
                                fog   <= c[31:8];
                                fog_a <= c[7:0];
                            end
                            6'h39: blend <= c[31:0];
                            6'h3A: begin
                                prim_lod <= c[39:32];
                                prim     <= c[31:0];
                            end
                            6'h3B: env <= c[31:0];
                            6'h3C: begin
                                cc0_a <= c[55:52];
                                cc0_c <= c[51:47];
                                ca0_a <= c[46:44];
                                ca0_c <= c[43:41];
                                cc0_b <= c[31:28];
                                cc0_d <= c[17:15];
                                ca0_b <= c[14:12];
                                ca0_d <= c[11:9];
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
                    ta2      <= ta_now;
                    tb2      <= tb_now;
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
                    xq     <= lx - {9'd0, fgl};
                    xt     <= (lb ? lx - 10'd1 : lx) - {9'd0, fgl};
                    piece0 <= 1'b1;
                    zw     <= zimg + {2'd0, yw} + {13'd0, lx};
                    an     <= p_shade ? 4'd0 : p_tex ? 4'd4 : 4'd7;
                    state  <= !drawable ? S_WALK : fill_mode ? S_BREQ
                            : ((p_shade || p_tex || z_attr) && !copy_mode) ? S_ATTR : S_CHUNK;
                end
                S_ATTR: begin
                    // Shade's four, S, T and W, depth: what the triangle has.
                    an <= (an == 4'd4 && !p_tex) ? 4'd7 : an + 4'd1;
                    if (an == (z_attr ? 4'd8 : p_tex ? 4'd7 : 4'd4))
                        state <= S_CHUNK;
                end
                S_CHUNK: begin
                    // And the ghost, which is launched first or last.
                    gcnt  <= c_n + {4'd0, acn && (e_lm || piece0)};
                    gi    <= (fgl && piece0) ? 4'hF : 4'd0;
                    gk    <= 5'd0;
                    bg_p  <= acn && e_lm;
                    fg_p  <= fgl && piece0;
                    fs    <= 2'd0;
                    slot  <= 2'd0;
                    hold  <= 2'd0;
                    grp   <= 1'b0;
                    // The texture's pipeline begins a piece, or a line,
                    // with a first texture that launches nothing.
                    pro    <= la || (lb && piece0);
                    piece0 <= 1'b0;
                    pleft <= pleft - {6'd0, c_n};
                    nleft <= (om_imrd && !copy_mode)
                           ? (img_size == 2'd3 ? {6'd0, c_rn, 1'b0} : {7'd0, c_rn})
                           : (img_size == 2'd3 ? {6'd0, c_n, 1'b0} : {7'd0, c_n});
                    pwords <= img_size == 2'd3 ? {c_n, 1'b0} : {1'b0, c_n};
                    rwords <= img_size == 2'd3 ? {c_rn, 1'b0} : {1'b0, c_rn};
                    line0  <= piece0;
                    wsave <= wa;
                    j     <= 12'd0;
                    zs    <= zw;
                    zw    <= zw + {18'd0, c_n};
                    pn    <= c_n;
                    // With a depth compare the piece's depth is read
                    // first, and with image read its colour.
                    if (z_rd && !copy_mode) begin
                        wa    <= zw;
                        nleft <= {7'd0, c_n};
                        zph   <= 1'b1;
                        state <= S_RREQ;
                    end else begin
                        state <= (om_imrd && !copy_mode) ? S_RREQ : S_PIX;
                    end
                end
                S_RREQ: begin
                    bcnt <= blen;
                    if (cmd_ready)
                        state <= S_RDAT;
                end
                S_RDAT: begin
                    if (offer)
                        gcnt <= gcnt - 5'd1;
                    if (rd_valid) begin
                        wa    <= wa + 23'd1;
                        j     <= j + 12'd1;
                        nleft <= nleft - 12'd1;
                        bcnt  <= bcnt - 5'd1;
                        if (bcnt == 5'd1) begin
                            if (nleft != 12'd1) begin
                                state <= S_RREQ;
                            end else begin
                                wa    <= wsave;
                                j     <= 12'd0;
                                nleft <= {6'd0, (zph && om_imrd) ? rwords : pwords};
                                zph   <= 1'b0;
                                // An accepted image read can follow Z
                                // on the very next clock.
                                if (zph && (colour_sent || take_colour)) begin
                                    bcnt  <= rwords[4:0];
                                    state <= S_RDAT;
                                end else begin
                                    state <= (zph && om_imrd) ? S_RREQ : S_PIX;
                                end
                            end
                        end
                    end
                end
                S_PIX: begin
                    if (offer)
                        gcnt <= gcnt - 5'd1;
                    if (gcnt == 5'd0 && chain) begin
                        state <= S_AHEAD;
                    end else if (overlap && any_put && (gcnt == 5'd0 || (!tex_path && !two))) begin
                        // All texture taps have issued. The queue and
                        // blender can drain while the port takes data.
                        state <= S_BREQ;
                    end else if (gcnt == 5'd0 && idle_pipe) begin
                        if (any_put) begin
                            state <= S_BREQ;
                        end else begin
                            wa    <= wa + {17'd0, pwords};
                            state <= pleft == 11'd0 ? S_WALK : S_CHUNK;
                        end
                    end
                end
                S_AHEAD: begin
                    // All sixteen pixels have launched. The blender
                    // reads each input and deposits its result in less
                    // than sixteen clocks, so neither cursor can catch
                    // its previous lap, even with no stalls.
                    if (cmd_ready) begin
                        rwords <= 6'd0;
                        gcnt   <= 5'd16;
                        gk     <= 5'd0;
                        line0  <= 1'b0;
                        pleft  <= pleft - 11'd16;
                        state  <= S_SEND;
                    end
                end
                S_SEND, S_PAIR: begin
                    // Request the previous piece's write immediately.
                    // The new read can finish before the grant, during
                    // the write or after the last output beat.
                    if (rd_valid)
                        rwords <= rwords + 6'd1;
                    if (state == S_SEND && cmd_ready)
                        state <= S_PAIR;
                    if (wr_valid && wr_ready) begin
                        j  <= j + 12'd1;
                        wa <= wa + 23'd1;
                    end
                    if (offer) begin
                        gcnt <= gcnt - 5'd1;
                        if (gcnt == 5'd1) begin
                            j     <= 12'd0;
                            state <= S_PIX;
                        end
                    end
                end
                S_BREQ: begin
                    if (overlap && offer)
                        gcnt <= gcnt - 5'd1;
                    bcnt <= blen;
                    if (cmd_ready)
                        state <= S_BDAT;
                end
                S_BDAT: begin
                    if (overlap && offer)
                        gcnt <= gcnt - 5'd1;
                    if (wr_valid && wr_ready) begin
                        wa    <= wa + 23'd1;
                        j     <= j + 12'd1;
                        nleft <= nleft - 12'd1;
                        bcnt  <= bcnt - 5'd1;
                        // After a piece's colour, its depth; then the colour's
                        // end, where the next piece begins.
                        if (bcnt == 5'd1) begin
                            if (nleft != 12'd1) begin
                                state <= S_BREQ;
                            end else if (!zph && z_wr && !fill_mode && !copy_mode) begin
                                zph   <= 1'b1;
                                wa    <= zs;
                                j     <= 12'd0;
                                nleft <= {7'd0, pn};
                                state <= S_BREQ;
                            end else begin
                                if (zph)
                                    wa <= wsave + {17'd0, pwords};
                                zph   <= 1'b0;
                                state <= (fill_mode || pleft == 11'd0) ? S_WALK : S_CHUNK;
                            end
                        end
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
                        if (direct) begin
                            bleft <= bleft - 14'd2;
                            bi    <= bi + 3'd2;
                            // Advance the DXT accumulator a beat early
                            // so the row address is ready on word wrap.
                            if (bi == 3'd4) begin
                                ld_w   <= ld_w + 11'd1;
                                ld_cnt <= ld_cnt + {10'd0, ld_dxt};
                            end
                            if (bi == 3'd6) begin
                                wto  <= wto_f;
                                wodd <= ld_line[0];
                            end
                        end
                        if (direct ? swords == 13'd1 : fcnt + 5'd1 == lbn) begin
                            fidx  <= direct ? lbn : 5'd0;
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
                        if (start_pend && enqueue) begin
                            next_end <= a_wd[23:3];
                            end_pend <= 1'b1;
                        end else begin
                            r_end <= a_wd[23:3];
                            if (start_pend) begin
                                r_cur      <= r_start;
                                start_pend <= 1'b0;
                                have       <= 5'd0;
                            end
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
