// ycbcr_rgb — limited-range Y'CbCr to full-range R'G'B', in integers.
//
// What it does
//   Converts one pixel in two clocked steps. The arithmetic is exact and
//   is this, with every quantity an integer and `>>` an arithmetic shift
//   (it rounds towards minus infinity):
//
//       R = clip((KY * (Y - 16) + KRV * (Cr - 128) + 2048) >> 12)
//       G = clip((KY * (Y - 16) - KGU * (Cb - 128) - KGV * (Cr - 128) + 2048) >> 12)
//       B = clip((KY * (Y - 16) + KBU * (Cb - 128) + 2048) >> 12)
//
//   where clip limits to 0..255. The constants are the matrix's real
//   coefficients times 4096, rounded to the nearest integer:
//
//       KY  = 255/219                          4769 for both
//       KRV = 2 (1 - Kr) * 255/224             7343 (BT.709)   6537 (BT.601)
//       KGU = 2 Kb (1 - Kb) / Kg * 255/224      873            1605
//       KGV = 2 Kr (1 - Kr) / Kg * 255/224     2183            3330
//       KBU = 2 (1 - Kb) * 255/224             8652            8263
//
//   with Kr, Kb = 0.2126, 0.0722 for BT.709 and 0.299, 0.114 for BT.601,
//   and Kg = 1 - Kr - Kb. 255/219 and 255/224 are the limited range
//   (16..235, 16..240) stretched to full.
//
//   `en` advances both steps, so a caller that stalls the pixel stream
//   stalls this with it.
//
// What it does not do
//   No full-range input, no other matrix (BT.2020), no gamma, no dither.
//   Values outside the limited range are not refused: they convert by
//   the same formula and clip, so Y = 255 is white.
module ycbcr_rgb #(
    // 1 is BT.709, 0 is BT.601.
    parameter MATRIX = 1
) (
    input  wire       clk,
    input  wire       en,
    input  wire [7:0] y,
    input  wire [7:0] cb,
    input  wire [7:0] cr,
    output reg  [7:0] r,
    output reg  [7:0] g,
    output reg  [7:0] b
);
    localparam signed [14:0] KY  = 15'sd4769;
    localparam signed [14:0] KRV = (MATRIX != 0) ? 15'sd7343 : 15'sd6537;
    localparam signed [14:0] KGU = (MATRIX != 0) ? 15'sd873  : 15'sd1605;
    localparam signed [14:0] KGV = (MATRIX != 0) ? 15'sd2183 : 15'sd3330;
    localparam signed [14:0] KBU = (MATRIX != 0) ? 15'sd8652 : 15'sd8263;

    wire signed [9:0] ys  = $signed({2'b00, y})  - 10'sd16;
    wire signed [9:0] cbs = $signed({2'b00, cb}) - 10'sd128;
    wire signed [9:0] crs = $signed({2'b00, cr}) - 10'sd128;

    // The first step: the products, the luma one with the rounding in.
    reg signed [23:0] p_y;
    reg signed [23:0] p_rv;
    reg signed [23:0] p_g;
    reg signed [23:0] p_bu;

    wire signed [23:0] s_r = p_y + p_rv;
    wire signed [23:0] s_g = p_y - p_g;
    wire signed [23:0] s_b = p_y + p_bu;

    function [7:0] clip;
        input signed [23:0] v;
        begin
            if (v[23])
                clip = 8'd0;
            else if (v[22:20] != 3'd0)
                clip = 8'd255;
            else
                clip = v[19:12];
        end
    endfunction

    always @(posedge clk) begin
        if (en) begin
            p_y  <= KY * ys + 24'sd2048;
            p_rv <= KRV * crs;
            p_g  <= KGU * cbs + KGV * crs;
            p_bu <= KBU * cbs;
            r    <= clip(s_r);
            g    <= clip(s_g);
            b    <= clip(s_b);
        end
    end
endmodule
