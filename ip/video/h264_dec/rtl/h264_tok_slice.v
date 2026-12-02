// h264_tok_slice — two tokens of queue between two stages of the H.264
// decoder, so that neither stage's handshake is in the other's logic.
//
// What it does
//   Takes a token when it has room and offers the oldest it holds. It
//   holds two, so a stage in front that sends a token every cycle and a
//   stage behind that takes one every cycle lose nothing to it: a token
//   is one cycle later, and the stream is as fast as it was.
//
// Why it exists
//   `in_ready` and `out_valid` are each one flip-flop, and `out_tok` is a
//   register. A stage whose own logic hangs on "may I send" — the
//   parser's does: the bits it consumes this cycle depend on whether its
//   output slot is free — then reads a flip-flop beside it instead of the
//   next stage's state through that stage's decode, across the die. It
//   was added on 3 December 2026 for the decoder's timing
//   (`ip/video/h264_dec/README.md`, *Timing*); nothing about the token
//   stream needs it.
module h264_tok_slice (
    input  wire        clk,
    input  wire        rst_n,

    input  wire [31:0] in_tok,
    input  wire        in_valid,
    output wire        in_ready,

    output wire [31:0] out_tok,
    output wire        out_valid,
    input  wire        out_ready
);
    reg [31:0] d0, d1;          // d0 is the oldest
    reg        v0, v1;          // d0 holds a token; d1 does too

    // v1 implies v0: the queue is full exactly when v1 is set.
    assign in_ready  = !v1;
    assign out_valid = v0;
    assign out_tok   = d0;

    wire push = in_valid && in_ready;
    wire pop  = out_valid && out_ready;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            d0 <= 32'd0;
            d1 <= 32'd0;
            v0 <= 1'b0;
            v1 <= 1'b0;
        end else begin
            case ({push, pop})
                2'b10: begin
                    if (!v0) d0 <= in_tok;
                    else     d1 <= in_tok;
                    v0 <= 1'b1;
                    v1 <= v0;
                end
                2'b01: begin
                    d0 <= d1;
                    v0 <= v1;
                    v1 <= 1'b0;
                end
                // One in and one out: a push needs !v1, so one token is
                // held and the new one takes its place.
                2'b11: d0 <= in_tok;
                default: ;
            endcase
        end
    end
endmodule
