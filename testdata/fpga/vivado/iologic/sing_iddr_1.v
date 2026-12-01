module sing_iddr_1(input clk, input c0, input c1, input c2, input c3, output reg r, input p0, input p1);
  wire gclk; BUFG bg(.I(clk), .O(gclk));
  wire q1_0, q2_0;
  IDDR #(.DDR_CLK_EDGE("SAME_EDGE")) u0(.Q1(q1_0), .Q2(q2_0), .C(gclk), .CE(c0), .D(p0), .R(1'b0), .S(1'b0));
  wire q1_1, q2_1;
  IDDR #(.INIT_Q1(1'b1)) u1(.Q1(q1_1), .Q2(q2_1), .C(gclk), .CE(c0), .D(p1), .R(1'b0), .S(1'b0));
  always @(posedge gclk) r <= q1_0 ^ q2_0 ^ q1_1 ^ q2_1;
endmodule
