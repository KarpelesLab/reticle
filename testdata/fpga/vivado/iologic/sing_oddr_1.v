module sing_oddr_1(input clk, input c0, input c1, input c2, input c3, output reg r, output p0, output p1);
  wire gclk; BUFG bg(.I(clk), .O(gclk));
  ODDR #(.DDR_CLK_EDGE("SAME_EDGE")) u0(.Q(p0), .C(gclk), .CE(c0), .D1(c2), .D2(c3), .R(1'b0), .S(1'b0));
  ODDR #(.INIT(1'b1)) u1(.Q(p1), .C(gclk), .CE(c0), .D1(c2), .D2(c3), .R(1'b0), .S(1'b0));
  always @(posedge gclk) r <= 1'b0;
endmodule
