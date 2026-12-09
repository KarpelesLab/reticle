// riscv_plic_harness — `riscv_plic` behind four pins, for measuring it
// through `reticle fpga`; not part of the package's sources.
//
// Every input comes out of a shift register fed from `din` and every
// output goes into a register whose bits are XORed down to `dout`, the
// shape of `testdata/fpga/rv32imac/rv32imac_harness.v`, so the build
// keeps all of the block and its timing is its own register-to-register
// paths.
//
// What the harness adds, at the defaults: 131 flip-flops of input shift
// register, 67 of output register, one for `dout`, and the XOR tree.
module riscv_plic_harness #(
    parameter SOURCES   = 31,
    parameter PRIO_BITS = 3,
    parameter CONTEXTS  = 2
) (
    input  wire clk,
    input  wire rst_n,
    input  wire din,
    output reg  dout
);
    localparam NI = 1 + 1 + 26 + 64 + 8 + SOURCES;
    localparam NO = 64 + 1 + CONTEXTS;

    reg [NI-1:0] in_q;
    reg [NO-1:0] out_q;

    wire [63:0]         rdata;
    wire                ready;
    wire [CONTEXTS-1:0] eip;

    riscv_plic #(
        .SOURCES   (SOURCES),
        .PRIO_BITS (PRIO_BITS),
        .CONTEXTS  (CONTEXTS)
    ) u_plic (
        .clk   (clk),
        .rst_n (rst_n),
        .req   (in_q[0]),
        .we    (in_q[1]),
        .addr  (in_q[27:2]),
        .wdata (in_q[91:28]),
        .be    (in_q[99:92]),
        .rdata (rdata),
        .ready (ready),
        .src   (in_q[NI-1:100]),
        .eip   (eip)
    );

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            in_q  <= {NI{1'b0}};
            out_q <= {NO{1'b0}};
            dout  <= 1'b0;
        end else begin
            in_q  <= {in_q[NI-2:0], din};
            out_q <= {eip, ready, rdata};
            dout  <= ^out_q;
        end
    end
endmodule
