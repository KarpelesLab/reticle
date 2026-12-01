// armv4t_timing — the core behind four pins, for a routed timing estimate.
//
// The core as the top of its own design has 207 ports, and a place and
// route of that times the pads. Here every input comes off a shift
// register fed by one pin, and every output is registered and folded by
// exclusive-or onto one pin, so what the flow times is the core's own
// register-to-register paths and nothing of a neighbour. It computes
// nothing useful and is not meant to be simulated or loaded on a part.
module armv4t_timing (
    input  wire clk,
    input  wire rst_n,
    input  wire si,
    output reg  so
);
    // imem_ready, imem_abort, dmem_ready, dmem_abort, irq, fiq, and the
    // two words read.
    reg [69:0] in_q;
    always @(posedge clk) in_q <= {in_q[68:0], si};

    wire [31:0] imem_addr;
    wire        imem_req;
    wire [31:0] dmem_addr;
    wire        dmem_req;
    wire        dmem_we;
    wire [3:0]  dmem_be;
    wire [31:0] dmem_wdata;

    armv4t #(
        .TRACE(0)
    ) core (
        .clk(clk),
        .rst_n(rst_n),
        .imem_addr(imem_addr),
        .imem_req(imem_req),
        .imem_ready(in_q[0]),
        .imem_rdata(in_q[37:6]),
        .imem_abort(in_q[1]),
        .dmem_addr(dmem_addr),
        .dmem_req(dmem_req),
        .dmem_we(dmem_we),
        .dmem_be(dmem_be),
        .dmem_wdata(dmem_wdata),
        .dmem_ready(in_q[2]),
        .dmem_rdata(in_q[69:38]),
        .dmem_abort(in_q[3]),
        .irq(in_q[4]),
        .fiq(in_q[5]),
        .trace_valid(),
        .trace_pc(),
        .trace_insn(),
        .trace_thumb(),
        .trace_exc(),
        .trace_cpsr(),
        .trace_spsr(),
        .trace_reg_we(),
        .trace_reg_addr(),
        .trace_reg_data(),
        .trace_mem_valid(),
        .trace_mem_we(),
        .trace_mem_addr(),
        .trace_mem_be(),
        .trace_mem_data()
    );

    reg [102:0] out_q;
    always @(posedge clk) begin
        out_q <= {imem_addr, imem_req, dmem_addr, dmem_req, dmem_we,
                  dmem_be, dmem_wdata};
        so    <= ^out_q;
    end
endmodule
