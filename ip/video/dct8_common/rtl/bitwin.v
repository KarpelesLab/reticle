// bitwin — a window onto a bitstream: bytes in, the next 32 bits out,
// and any number of them up to 32 consumed in a cycle.
//
// What it does
//   The window is a 64-bit register held aligned: its bit 63 is the
//   oldest unconsumed bit, `count` bits are valid below it, and the rest
//   are zero. `peek` is its top 32 bits, straight from the register:
//   `peek[31]` is the next bit and `peek[31 - i]` the i-th after it, MSB
//   first as both standards write their codes (T.81 F.1.2.3, H.262 5.4),
//   and bits past `count` read as zero. Consuming `skip` bits shifts the
//   window left by `skip`; a byte taken lands just below the bits that
//   remain. A byte is taken whenever `count` is 56 or less, so a consumer
//   that wants 32 bits has them once the input keeps up.
//
//   A `skip` larger than `count` empties the window, as if it were
//   `count`: a byte taken in that cycle is then the window's first. (So
//   a decoder at the end of a stream may ask for more than is left.)
//
//   `count mod 8` is how many bits remain of the byte being read, so a
//   consumer aligns to a byte by skipping that many (H.262's
//   next_start_code(), T.81's restart). `clr` empties the window.
//
// Why aligned
//   A decoder's next `skip` is a function of `peek` — the code it finds
//   there — so the path from the window through the decoder and back
//   into the window is the one every bit parser's clock is bound by. As
//   first written the window held the bytes as they came and `peek` was a
//   shift of them by `count`, so that path began with a 64-bit shift by a
//   seven-bit amount and ended with `count`'s subtraction: on the
//   XC7A100T, 14.0 ns of 10 in `mpeg2_dec`, about 3 of them that shift.
//   Held aligned, `peek` is a register and the shift is by `skip` alone.
//
// What it does not do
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
    reg [63:0] a;

    assign in_ready = ~clr & (count <= 7'd56);
    assign peek     = a[63:32];

    wire       take = in_valid & in_ready;
    // The byte goes in below the `count` bits there are, before the
    // shift, so that where it goes does not wait for `skip`; and the
    // count with it, `skip` subtracted last. Asked for more than there
    // is, the window is the byte alone, or empty. (As first written the
    // byte was placed below what remained after the shift, which put the
    // subtraction and a shift by its result after `skip`: 12.3 ns of 10.)
    wire [63:0] ins   = take ? ({in_byte, 56'd0} >> count[5:0]) : 64'd0;
    wire [7:0]  cnt8  = {1'b0, count} + {4'd0, take, 3'd0};
    wire        over  = ({1'b0, skip} > count);
    wire [7:0]  left  = cnt8 - {2'd0, skip};

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            a <= 64'd0;
            count <= 7'd0;
        end else if (clr) begin
            a <= 64'd0;
            count <= 7'd0;
        end else if (over) begin
            a <= take ? {in_byte, 56'd0} : 64'd0;
            count <= {3'd0, take, 3'd0};
        end else begin
            a <= (a | ins) << skip;
            count <= left[6:0];
        end
    end
endmodule
