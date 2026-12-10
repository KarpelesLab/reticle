// trng_harness — `trng` behind four pins, for building it through
// `reticle fpga`; not part of the package's sources.
//
// The shape of ip/bus/riscv_clint/fpga/riscv_clint_harness.v: every bus
// input comes out of a shift register fed from `din`, every output goes
// into a register whose bits are XORed down to `dout`, so the build keeps
// all of the block, rings included, and its timing is its own
// register-to-register paths. Built with the rings (the default,
// STANDIN_NOT_ENTROPY = 0): this is the build that shows what the flow
// makes of a ring oscillator.
//
// What the harness adds: 87 flip-flops of input shift register, 100 of
// output register, one for `dout`, and the XOR tree.
module trng_harness #(
    parameter NRO        = 8,
    parameter COND       = 1,
    parameter MSG_BLOCKS = 1
) (
    input  wire clk,
    input  wire rst_n,
    input  wire din,
    output reg  dout
);
    localparam NI = 1 + 1 + 12 + 64 + 8 + 1;
    localparam NO = 64 + 1 + 1 + 32 + 1 + 1;

    reg [NI-1:0] in_q;
    reg [NO-1:0] out_q;

    wire [63:0] rdata;
    wire        ready;
    wire        irq;
    wire [31:0] seed;
    wire        raw;
    wire        raw_valid;

    trng #(
        .NRO        (NRO),
        .COND       (COND),
        .MSG_BLOCKS (MSG_BLOCKS)
    ) u_trng (
        .clk       (clk),
        .rst_n     (rst_n),
        .req       (in_q[0]),
        .we        (in_q[1]),
        .addr      (in_q[13:2]),
        .wdata     (in_q[77:14]),
        .be        (in_q[85:78]),
        .rdata     (rdata),
        .ready     (ready),
        .irq       (irq),
        .seed      (seed),
        .seed_rd   (in_q[86]),
        .raw       (raw),
        .raw_valid (raw_valid)
    );

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            in_q  <= {NI{1'b0}};
            out_q <= {NO{1'b0}};
            dout  <= 1'b0;
        end else begin
            in_q  <= {in_q[NI-2:0], din};
            out_q <= {raw_valid, raw, seed, irq, ready, rdata};
            dout  <= ^out_q;
        end
    end
endmodule
