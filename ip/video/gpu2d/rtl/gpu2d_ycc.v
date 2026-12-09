// gpu2d_ycc — Y'CbCr to RGB565 for YUV_BLIT, one pixel a clock, the
// matrix and the range chosen per command.
//
// What it does
//   Three clocked steps from (y, cb, cr, mat) to an RGB565 pixel. The
//   arithmetic is exact and is README.md's "The colour conversion": with
//   every quantity an integer, `>>` an arithmetic shift and clip limiting
//   to 0..255,
//
//       R8 = clip((KY * (Y - Y0) + KRV * (Cr - 128) + 2048) >> 12)
//       G8 = clip((KY * (Y - Y0) - KGU * (Cb - 128) - KGV * (Cr - 128) + 2048) >> 12)
//       B8 = clip((KY * (Y - Y0) + KBU * (Cb - 128) + 2048) >> 12)
//
//   then each channel narrowed to its RGB565 width by rounding to the
//   nearest: r5 = (31 R8 + 127) / 255, g6 = (63 G8 + 127) / 255,
//   b5 = (31 B8 + 127) / 255 (`/` rounds down; no quotient is ever a tie).
//   The division by 255 of t < 65 535 is (t + (t >> 8) + 1) >> 8.
//
//   `mat[0]` picks BT.709 (1) or BT.601 (0), `mat[1]` full range (1) or
//   limited (0). Limited range is `frame_scanout`'s `ycbcr_rgb` constant
//   for constant (Y0 = 16, KY = 4769): the same R8, G8, B8 for every
//   input. Full range has Y0 = 0 and KY = 4096 (JFIF's).
//
//   | mat | KRV  | KGU  | KGV  | KBU  |
//   |-----|------|------|------|------|
//   | 0   | 6537 | 1605 | 3330 | 8263 |   BT.601 limited
//   | 1   | 7343 |  873 | 2183 | 8652 |   BT.709 limited
//   | 2   | 5743 | 1410 | 2925 | 7258 |   BT.601 full (JFIF)
//   | 3   | 6450 |  767 | 1917 | 7601 |   BT.709 full
//
//   `en` advances all three steps.
//
// What it does not do
//   No other matrix, no gamma, no dither.
module gpu2d_ycc (
    input  wire        clk,
    input  wire        en,
    input  wire [1:0]  mat,
    input  wire [7:0]  y,
    input  wire [7:0]  cb,
    input  wire [7:0]  cr,
    output reg  [15:0] rgb
);
    reg signed [14:0] ky, krv, kgu, kgv, kbu;
    always @* begin
        case (mat)
        2'd0: begin ky = 15'sd4769; krv = 15'sd6537; kgu = 15'sd1605; kgv = 15'sd3330; kbu = 15'sd8263; end
        2'd1: begin ky = 15'sd4769; krv = 15'sd7343; kgu = 15'sd873;  kgv = 15'sd2183; kbu = 15'sd8652; end
        2'd2: begin ky = 15'sd4096; krv = 15'sd5743; kgu = 15'sd1410; kgv = 15'sd2925; kbu = 15'sd7258; end
        default: begin ky = 15'sd4096; krv = 15'sd6450; kgu = 15'sd767; kgv = 15'sd1917; kbu = 15'sd7601; end
        endcase
    end

    wire signed [9:0] ys  = $signed({2'b00, y}) - (mat[1] ? 10'sd0 : 10'sd16);
    wire signed [9:0] cbs = $signed({2'b00, cb}) - 10'sd128;
    wire signed [9:0] crs = $signed({2'b00, cr}) - 10'sd128;

    // Step 1: the products, the luma one with the rounding in.
    reg signed [23:0] p_y, p_rv, p_g, p_bu;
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

    // Step 2: the 8-bit channels.
    reg  [7:0] r8, g8, b8;

    // Step 3: narrowed, rounding to the nearest.
    wire [12:0] tr = {5'd0, r8} * 13'd31 + 13'd127;
    wire [13:0] tg = {6'd0, g8} * 14'd63 + 14'd127;
    wire [12:0] tb = {5'd0, b8} * 13'd31 + 13'd127;
    wire [13:0] qr = {1'b0, tr} + {9'd0, tr[12:8]} + 14'd1;
    wire [14:0] qg = {1'b0, tg} + {9'd0, tg[13:8]} + 15'd1;
    wire [13:0] qb = {1'b0, tb} + {9'd0, tb[12:8]} + 14'd1;

    always @(posedge clk) begin
        if (en) begin
            p_y  <= ky * ys + 24'sd2048;
            p_rv <= krv * crs;
            p_g  <= kgu * cbs + kgv * crs;
            p_bu <= kbu * cbs;
            r8   <= clip(s_r);
            g8   <= clip(s_g);
            b8   <= clip(s_b);
            rgb  <= {qr[12:8], qg[13:8], qb[12:8]};
        end
    end
endmodule
