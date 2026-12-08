// A 28-bit counter whose top four bits are four pads: the smallest clocked
// design that places, routes and writes a bitstream for the XC7A200T in its
// FBG484 package (tests/fpga_xray_fbg484.rs). Nothing built from it has
// been loaded into a part.
module counter (
    input  wire       clk,
    output wire [3:0] led
);
  reg [27:0] n = 28'd0;
  always @(posedge clk) n <= n + 28'd1;
  assign led = n[27:24];
endmodule
