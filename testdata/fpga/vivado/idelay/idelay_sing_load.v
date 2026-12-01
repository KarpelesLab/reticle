module idelay_sing_load(input clk, input c0, input c1, input c2, input c3, output reg r, input p0, input p1);
  wire gclk; BUFG bg(.I(clk), .O(gclk));
  wire d0;
  IDELAYE2 #(.IDELAY_TYPE("VAR_LOAD_PIPE"),.PIPE_SEL("TRUE")) u0(.IDATAIN(p0), .DATAOUT(d0), .C(gclk), .CE(c0), .INC(c1), .LD(c2), .CNTVALUEIN({c3, c2, c1, c0, c3}), .LDPIPEEN(c3), .REGRST(c0));
  wire d1;
  IDELAYE2 #(.IDELAY_TYPE("VAR_LOAD"),.IDELAY_VALUE(16)) u1(.IDATAIN(p1), .DATAOUT(d1), .C(gclk), .CE(c0), .INC(c1), .LD(c2), .CNTVALUEIN({c3, c2, c1, c0, c3}));
  wire rdy; IDELAYCTRL ctl(.REFCLK(gclk), .RST(c3), .RDY(rdy));
  always @(posedge gclk) r <= d0 ^ d1 ^ rdy;
endmodule
