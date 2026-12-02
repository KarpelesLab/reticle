// n64_rsp_timing — n64_rsp behind four pins, for a routed timing estimate.
//
// The RSP has 261 port bits and inside a console every one of them is a
// register or a memory a few tiles away. Routed to pads instead, the pad
// delays would be most of the estimate and none of the RSP. So the 118
// inputs are shifted in from one pin, the 218 outputs are registered and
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
    reg  [117:0] in_r;
    reg  [217:0] out_r;

    wire        reg_ready, irq, dp_req, dp_we, dbg_step;
    wire [31:0] reg_rdata;
    wire [31:0] dp_wdata;
    wire [31:0] dbg_data;
    wire [2:0]  dp_addr;
    wire [11:0] dbg_pc;
    wire [4:0]  dbg_reg;
    wire        cmd_valid, cmd_we, wr_valid;
    wire [21:0] cmd_addr;
    wire [3:0]  cmd_len;
    wire [17:0] wr_data;
    wire [1:0]  wr_be;
    wire        xbus_ready;
    wire [63:0] xbus_data;

    n64_rsp u_rsp (
        .clk(clk), .rst_n(in_r[0]),
        .reg_req(in_r[1]), .reg_we(in_r[2]), .reg_addr(in_r[20:3]),
        .reg_wdata(in_r[52:21]), .reg_ready(reg_ready), .reg_rdata(reg_rdata),
        .irq(irq),
        .dp_req(dp_req), .dp_we(dp_we), .dp_addr(dp_addr), .dp_wdata(dp_wdata),
        .dp_ready(in_r[53]), .dp_rdata(in_r[85:54]),
        .cmd_valid(cmd_valid), .cmd_ready(in_r[86]), .cmd_we(cmd_we),
        .cmd_addr(cmd_addr), .cmd_len(cmd_len),
        .wr_valid(wr_valid), .wr_ready(in_r[87]), .wr_data(wr_data), .wr_be(wr_be),
        .rd_valid(in_r[88]), .rd_data(in_r[106:89]), .rd_last(in_r[107]),
        .xbus_req(in_r[108]), .xbus_addr(in_r[117:109]),
        .xbus_ready(xbus_ready), .xbus_data(xbus_data),
        .dbg_step(dbg_step), .dbg_pc(dbg_pc), .dbg_reg(dbg_reg), .dbg_data(dbg_data)
    );

    always @(posedge clk) begin
        if (sh) in_r <= {in_r[116:0], si};
        out_r <= {reg_ready, reg_rdata, irq, dp_req, dp_we, dp_addr, dp_wdata,
                  dbg_step, dbg_pc, dbg_reg, dbg_data,
                  cmd_valid, cmd_we, cmd_addr, cmd_len, wr_valid, wr_data, wr_be,
                  xbus_ready, xbus_data};
        so    <= ^out_r;
    end
endmodule
