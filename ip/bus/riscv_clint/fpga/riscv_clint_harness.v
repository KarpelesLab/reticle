// riscv_clint_harness — `riscv_clint` behind four pins, for measuring it
// through `reticle fpga`; not part of the package's sources.
//
// The block has some two hundred bus and interrupt pins, which as IO
// cells with pad delays say nothing about the block. Here every input
// comes out of a shift register fed from `din` and every output goes into
// a register whose bits are XORed down to `dout`, the shape of
// `testdata/fpga/rv32imac/rv32imac_harness.v`, so the build keeps all of
// the block and its timing is its own register-to-register paths.
//
// What the harness adds: 91 flip-flops of input shift register, 131 of
// output register, one for `dout`, and the XOR tree.
module riscv_clint_harness #(
    parameter HARTS = 1
) (
    input  wire clk,
    input  wire rst_n,
    input  wire din,
    output reg  dout
);
    localparam NI = 1 + 1 + 16 + 64 + 8 + 1;
    localparam NO = 64 + 1 + 2 * HARTS + 64;

    reg [NI-1:0] in_q;
    reg [NO-1:0] out_q;

    wire [63:0]      rdata;
    wire             ready;
    wire [HARTS-1:0] msip;
    wire [HARTS-1:0] mtip;
    wire [63:0]      mtime;

    riscv_clint #(.HARTS(HARTS)) u_clint (
        .clk     (clk),
        .rst_n   (rst_n),
        .req     (in_q[0]),
        .we      (in_q[1]),
        .addr    (in_q[17:2]),
        .wdata   (in_q[81:18]),
        .be      (in_q[89:82]),
        .rdata   (rdata),
        .ready   (ready),
        .tick    (in_q[90]),
        .msip    (msip),
        .mtip    (mtip),
        .mtime_o (mtime)
    );

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            in_q  <= {NI{1'b0}};
            out_q <= {NO{1'b0}};
            dout  <= 1'b0;
        end else begin
            in_q  <= {in_q[NI-2:0], din};
            out_q <= {mtime, mtip, msip, ready, rdata};
            dout  <= ^out_q;
        end
    end
endmodule
