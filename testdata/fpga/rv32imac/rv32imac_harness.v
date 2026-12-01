// rv32imac_harness — `rv32imac` behind four pins, for measuring it.
//
// The core has some hundred and forty bus pins, which is more than says
// anything useful about it once they are IO cells with pad delays. Here
// every input comes out of a shift register fed from `din` and every
// output goes into a register whose bits are XORed down to `dout`, so
// the build keeps all of the core, and its timing is the core's own
// register-to-register paths plus the one level of registers a real
// neighbour would also present.
//
// What the harness itself adds to the figures: 69 flip-flops of input
// shift register, 139 of output register and one for `dout`, and the
// XOR tree. `rv32i_harness.v` is the same thing around `rv32i`, so the
// two cores are compared like for like.
//
// The parameters are the core's, passed through, for `--param`.
module rv32imac_harness #(
    parameter EXT_M       = 1,
    parameter DIVIDER     = 1,
    parameter MUL_FAST    = 1,
    parameter EXT_A       = 1,
    parameter EXT_C       = 1,
    parameter EXT_U       = 1,
    parameter BRANCH_PRED = 2,
    parameter BHT_BITS    = 6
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
    wire        sleep;

    rv32imac #(
        .RESET_VECTOR (32'h0000_0000),
        .EXT_M        (EXT_M),
        .DIVIDER      (DIVIDER),
        .MUL_FAST     (MUL_FAST),
        .EXT_A        (EXT_A),
        .EXT_C        (EXT_C),
        .EXT_U        (EXT_U),
        .BRANCH_PRED  (BRANCH_PRED),
        .BHT_BITS     (BHT_BITS),
        .RVFI         (0)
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
        .dbg_trap     (dbg_trap),
        .sleep        (sleep)
    );

    reg [138:0] out_q;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            in_q  <= 69'd0;
            out_q <= 139'd0;
            dout  <= 1'b0;
        end else begin
            in_q  <= {in_q[67:0], din};
            out_q <= {sleep, dbg_trap, dbg_retire, dbg_pc, dmem_wdata, dmem_be, dmem_we,
                      dmem_req, dmem_addr, imem_req, imem_addr};
            dout  <= ^out_q;
        end
    end
endmodule
