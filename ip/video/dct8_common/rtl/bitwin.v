// bitwin — a window onto a bitstream: bytes in, the next 32 bits out,
// and any number of them up to 32 consumed in a cycle.
//
// What it does
//   Bytes enter at the bottom of a 64-bit register, so that the oldest
//   unconsumed bit is bit `count - 1`. `peek[31]` is that bit and
//   `peek[31 - i]` the i-th after it: the window is MSB first, as both
//   standards write their codes (T.81 F.1.2.3, H.262 5.4). Consuming
//   `skip` bits only lowers `count`; nothing moves but the one shift
//   that forms `peek`. A byte is taken whenever `count` is 56 or less,
//   so a consumer that wants 32 bits has them once the input keeps up.
//
//   `count mod 8` is how many bits remain of the byte being read, so a
//   consumer aligns to a byte by skipping that many (H.262's
//   next_start_code(), T.81's restart). `clr` empties the window.
//
// What it does not do
//   No check that `skip` is at most `count`: the consumer looks at
//   `count` first. Bits of `peek` past `count` read as zero.
//   No byte-stuffing or start-code handling: those are the codec's and
//   sit in front of `in_*`.
module bitwin (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        clr,
    input  wire [7:0]  in_byte,
    input  wire        in_valid,
    output wire        in_ready,
    output wire [31:0] peek,
    output reg  [6:0]  count,
    input  wire [5:0]  skip
);
    reg [63:0] w;

    assign in_ready = ~clr & (count <= 7'd56);

    // w[count - 1] lands on bit 63; below `count` - 32 come zeros, so a
    // window holding fewer than 32 bits reads as if zero-padded.
    wire [127:0] lifted = {w, 64'd0} >> count;
    assign peek = lifted[63:32];

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            w <= 64'd0;
            count <= 7'd0;
        end else if (clr) begin
            count <= 7'd0;
        end else if (in_valid & in_ready) begin
            w <= {w[55:0], in_byte};
            count <= count - {1'b0, skip} + 7'd8;
        end else begin
            count <= count - {1'b0, skip};
        end
    end
endmodule
