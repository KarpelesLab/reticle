module idelay_sing(input clk, input c0, input c1, input c2, input c3, output reg r, input p0, input p1);
  wire gclk; BUFG bg(.I(clk), .O(gclk));
  wire d0;
  IDELAYE2 #(.IDELAY_VALUE(31),.HIGH_PERFORMANCE_MODE("TRUE")) u0(.IDATAIN(p0), .DATAOUT(d0));
  wire d1;
  IDELAYE2 #(.IDELAY_TYPE("VARIABLE"),.CINVCTRL_SEL("TRUE")) u1(.IDATAIN(p1), .DATAOUT(d1), .C(gclk), .CE(c0), .INC(c1), .CINVCTRL(c2));
  wire rdy; IDELAYCTRL ctl(.REFCLK(gclk), .RST(c3), .RDY(rdy));
  always @(posedge gclk) r <= d0 ^ d1 ^ rdy;
endmodule
