module sing_oddr_2(input clk, input c0, input c1, input c2, input c3, output reg r, output p0, output p1);
  wire gclk; BUFG bg(.I(clk), .O(gclk));
  ODDR u0(.Q(p0), .C(gclk), .CE(c0), .D1(c2), .D2(c3), .R(c1), .S(1'b0));
  ODDR #(.IS_C_INVERTED(1'b1)) u1(.Q(p1), .C(gclk), .CE(c0), .D1(c2), .D2(c3), .R(1'b0), .S(1'b0));
  always @(posedge gclk) r <= 1'b0;
endmodule
