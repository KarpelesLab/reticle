// uart16550_harness — `uart16550` behind four pins, for measuring it
// through `reticle fpga`; not part of the package's sources.
//
// Every input comes out of a shift register fed from `din` and every
// output goes into a register whose bits are XORed down to `dout`, the
// shape of `testdata/fpga/rv32imac/rv32imac_harness.v`, so the build
// keeps all of the block and its timing is its own register-to-register
// paths.
//
// What the harness adds: 84 flip-flops of input shift register, 71 of
// output register, one for `dout`, and the XOR tree.
module uart16550_harness #(
    parameter REG_SHIFT = 0
) (
    input  wire clk,
    input  wire rst_n,
    input  wire din,
    output reg  dout
);
    localparam NI = 1 + 1 + 5 + 64 + 8 + 5;
    localparam NO = 64 + 1 + 6;

    reg [NI-1:0] in_q;
    reg [NO-1:0] out_q;

    wire [63:0] rdata;
    wire        ready;
    wire        sout, rts_n, dtr_n, out1_n, out2_n, irq;

    uart16550 #(.REG_SHIFT(REG_SHIFT)) u_uart (
        .clk    (clk),
        .rst_n  (rst_n),
        .req    (in_q[0]),
        .we     (in_q[1]),
        .addr   (in_q[6:2]),
        .wdata  (in_q[70:7]),
        .be     (in_q[78:71]),
        .rdata  (rdata),
        .ready  (ready),
        .sin    (in_q[79]),
        .sout   (sout),
        .cts_n  (in_q[80]),
        .dsr_n  (in_q[81]),
        .ri_n   (in_q[82]),
        .dcd_n  (in_q[83]),
        .rts_n  (rts_n),
        .dtr_n  (dtr_n),
        .out1_n (out1_n),
        .out2_n (out2_n),
        .irq    (irq)
    );

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            in_q  <= {NI{1'b0}};
            out_q <= {NO{1'b0}};
            dout  <= 1'b0;
        end else begin
            in_q  <= {in_q[NI-2:0], din};
            out_q <= {irq, out2_n, out1_n, dtr_n, rts_n, sout, ready, rdata};
            dout  <= ^out_q;
        end
    end
endmodule
