// A magnitude: `x[15] ? ~x + 1 : x`, registered in and out, on a Basys 3's
// switches and LEDs. Every lane of the negation's carry chain has one
// function of one signal, `~x[i]`, as both its propagate and its generate.
module dut (input wire clk, input wire s, input wire [15:0] sw, output wire [11:0] led);
  reg [15:0] x = 16'd0;
  reg [15:0] q = 16'd0;
  wire [15:0] mag = x[15] ? (~x + 16'd1) : x;
  always @(posedge clk) begin
    x <= s ? sw : {sw[7:0], sw[15:8]};
    q <= mag;
  end
  assign led = q[11:0] ^ {8'd0, q[15:12]};
endmodule
