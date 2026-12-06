module sing_oserdes_1(input clk, input clkd, input c0, input c1, input c2, input c3, output reg r, output p0, output p1);
  wire gclk; BUFG bg(.I(clk), .O(gclk));
  wire gdiv; BUFG bd(.I(clkd), .O(gdiv));
  reg [15:0] sh; always @(posedge gdiv) sh <= {sh[14:0], c3};
  OSERDESE2 u0(.OQ(p0), .CLK(gclk), .CLKDIV(gdiv), .OCE(1'b0), .RST(c1), .D1(sh[0]), .D2(sh[1]), .D3(sh[2]), .D4(sh[3]), .D5(sh[4]), .D6(sh[5]), .D7(sh[6]), .D8(sh[7]));
  wire oq_1, tq_1;
  OBUFT t1(.I(oq_1), .T(tq_1), .O(p1));
  OSERDESE2 u1(.OQ(oq_1), .TQ(tq_1), .CLK(gclk), .CLKDIV(gdiv), .OCE(c0), .RST(c1), .D1(sh[0]), .D2(sh[1]), .D3(sh[2]), .D4(sh[3]), .D5(sh[4]), .D6(sh[5]), .D7(sh[6]), .D8(sh[7]), .T1(sh[8]), .T2(sh[9]), .T3(sh[10]), .T4(sh[11]), .TCE(c0));
  always @(posedge gdiv) r <= sh[15];
endmodule
