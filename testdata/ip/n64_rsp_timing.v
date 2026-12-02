// n64_rsp_timing — n64_rsp behind four pins, for a routed timing estimate.
//
// The RSP has 190 port bits and inside a console every one of them is a
// register or a memory a few tiles away. Routed to pads instead, the pad
// delays would be most of the estimate and none of the RSP. So the 86
// inputs are shifted in from one pin, the 104 outputs are registered and
// folded onto one, and the paths the timer sees are the RSP's own.
//
// ip/cpu/n64_rsp/README.md has the figure and the command. It computes
// nothing useful and is not a test of the RSP.
module n64_rsp_timing (
    input  wire clk,
    input  wire sh,
    input  wire si,
    output reg  so
);
    reg  [85:0]  in_r;
    reg  [103:0] out_r;

    wire        reg_ready, irq, dp_req, dp_we, dbg_step;
    wire [31:0] reg_rdata;
    wire [31:0] dp_wdata;
    wire [31:0] dbg_data;
    wire [2:0]  dp_addr;
    wire [11:0] dbg_pc;
    wire [4:0]  dbg_reg;

    n64_rsp u_rsp (
        .clk(clk), .rst_n(in_r[0]),
        .reg_req(in_r[1]), .reg_we(in_r[2]), .reg_addr(in_r[20:3]),
        .reg_wdata(in_r[52:21]), .reg_ready(reg_ready), .reg_rdata(reg_rdata),
        .irq(irq),
        .dp_req(dp_req), .dp_we(dp_we), .dp_addr(dp_addr), .dp_wdata(dp_wdata),
        .dp_ready(in_r[53]), .dp_rdata(in_r[85:54]),
        .dbg_step(dbg_step), .dbg_pc(dbg_pc), .dbg_reg(dbg_reg), .dbg_data(dbg_data)
    );

    always @(posedge clk) begin
        if (sh) in_r <= {in_r[84:0], si};
        out_r <= {reg_ready, reg_rdata, irq, dp_req, dp_we, dp_addr, dp_wdata,
                  dbg_step, dbg_pc, dbg_reg, dbg_data};
        so    <= ^out_r;
    end
endmodule
