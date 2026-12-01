module obuft_tristate(input clk, input c0, input c1, input c2, input c3, output reg r, output p0, output p1, output p2, output p3);
  OBUFT u0(.I(c2), .T(c0), .O(p0));
  OBUFT u1(.I(c3), .T(c1), .O(p1));
  OBUFT u2(.I(c0), .T(c2), .O(p2));
  OBUFT u3(.I(c1), .T(c3), .O(p3));
  always @(posedge clk) r <= c0 ^ c1 ^ c2 ^ c3;
endmodule
