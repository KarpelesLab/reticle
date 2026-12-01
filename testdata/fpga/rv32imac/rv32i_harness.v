// rv32i_harness — `rv32i` behind the same four pins as
// `rv32imac_harness.v`, so that the two cores' figures are measured the
// same way: inputs from a shift register, outputs into a register XORed
// down to one pin. See that file for why and for what the harness adds
// (here 69 + 138 + 1 flip-flops).
module rv32i_harness #(
    parameter REGFILE_BRAM = 0
) (
    input  wire clk,
    input  wire rst_n,
    input  wire din,
    output reg  dout
);
    reg [68:0] in_q;

    wire [31:0] imem_addr;
    wire        imem_req;
    wire [31:0] dmem_addr;
    wire        dmem_req;
    wire        dmem_we;
    wire [3:0]  dmem_be;
    wire [31:0] dmem_wdata;
    wire [31:0] dbg_pc;
    wire        dbg_retire;
    wire        dbg_trap;

    rv32i #(
        .RESET_VECTOR (32'h0000_0000),
        .REGFILE_BRAM (REGFILE_BRAM)
    ) u_cpu (
        .clk          (clk),
        .rst_n        (rst_n),
        .imem_addr    (imem_addr),
        .imem_req     (imem_req),
        .imem_ready   (in_q[0]),
        .imem_rdata   (in_q[32:1]),
        .dmem_addr    (dmem_addr),
        .dmem_req     (dmem_req),
        .dmem_we      (dmem_we),
        .dmem_be      (dmem_be),
        .dmem_wdata   (dmem_wdata),
        .dmem_ready   (in_q[33]),
        .dmem_rdata   (in_q[65:34]),
        .irq_timer    (in_q[66]),
        .irq_software (in_q[67]),
        .irq_external (in_q[68]),
        .dbg_pc       (dbg_pc),
        .dbg_retire   (dbg_retire),
        .dbg_trap     (dbg_trap)
    );

    reg [137:0] out_q;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            in_q  <= 69'd0;
            out_q <= 138'd0;
            dout  <= 1'b0;
        end else begin
            in_q  <= {in_q[67:0], din};
            out_q <= {dbg_trap, dbg_retire, dbg_pc, dmem_wdata, dmem_be, dmem_we,
                      dmem_req, dmem_addr, imem_req, imem_addr};
            dout  <= ^out_q;
        end
    end
endmodule
