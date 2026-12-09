// row_add — reconstruction of a row: eight prediction samples plus
// eight inverse-transformed ones, each limited to [0, 255].
//
// What it does
//   H.262 7.6.8: d[y][x] = saturate(p[y][x] + f[y][x]) to the range of
//   eight-bit samples; T.81 A.3.1 and F.2.1.5's level shift, which is
//   the same sum with every prediction sample 128 and the result
//   clamped to [0, 255] (A.3.1 shifts by 2^(P-1); 8-bit is the only
//   precision `jpeg_dec` takes). Lane i is bits [8i +: 8] of `pred` and
//   `out`, and the signed [9i +: 9] of `res` (`idct8`'s row). An intra
//   block of H.262 has no prediction: its caller gives zeros.
//   Combinational.
module row_add (
    input  wire [63:0] pred,
    input  wire [71:0] res,
    output wire [63:0] out
);
    genvar i;
    generate
        for (i = 0; i < 8; i = i + 1) begin : lane
            wire signed [10:0] s = $signed({3'b000, pred[8*i +: 8]}) +
                                   $signed({{2{res[9*i+8]}}, res[9*i +: 9]});
            assign out[8*i +: 8] = s[10] ? 8'd0 : (s[9:8] != 2'b00) ? 8'd255 : s[7:0];
        end
    endgenerate
endmodule
