// n64_rdp_timing — n64_rdp behind four pins, for a routed timing estimate.
//
// Inside a console every active port bit of the RDP connects to a
// register or a memory a few tiles away. Routed to pads instead, the pad
// delays would be most of the estimate and none of the RDP. So the 178
// inputs are shifted in from one pin, the 128 outputs are registered and
// folded onto one, and the paths the timer sees are the RDP's own.
//
// ip/video/n64_rdp/README.md has the figure and the command. It computes
// nothing useful and is not a test of the RDP.
module n64_rdp_timing (
    input  wire clk,
    input  wire sh,
    input  wire si,
    output reg  so
);
    reg  [177:0] in_r;
    reg  [127:0] out_r;

    wire        reg_ready, irq, dp_ready, cmd_valid, cmd_nine, cmd_we, wr_valid, busy;
    wire [31:0] reg_rdata, dp_rdata;
    wire [21:0] cmd_addr;
    wire [3:0]  cmd_len;
    wire [17:0] wr_data;
    wire [1:0]  wr_be;
    wire        xbus_req;
    wire [11:3] xbus_addr;

    n64_rdp u_rdp (
        .clk(clk), .rst_n(in_r[0]),
        .reg_req(in_r[1]), .reg_we(in_r[2]), .reg_addr(in_r[20:3]),
        .reg_wdata(in_r[52:21]), .reg_ready(reg_ready), .reg_rdata(reg_rdata),
        .irq(irq), .dp_clear(in_r[53]),
        .dp_req(in_r[54]), .dp_we(in_r[55]), .dp_addr(in_r[58:56]),
        .dp_wdata(in_r[90:59]), .dp_ready(dp_ready), .dp_rdata(dp_rdata),
        .cmd_valid(cmd_valid), .cmd_nine(cmd_nine), .cmd_ready(in_r[91]), .cmd_we(cmd_we),
        .cmd_addr(cmd_addr), .cmd_len(cmd_len),
        .wr_valid(wr_valid), .wr_ready(in_r[92]), .wr_data(wr_data), .wr_be(wr_be),
        .rd_valid(in_r[93]), .rd_data(in_r[111:94]), .rd_last(in_r[112]),
        .xbus_req(xbus_req), .xbus_addr(xbus_addr),
        .xbus_ready(in_r[113]), .xbus_data(in_r[177:114]),
        .busy(busy)
    );

    always @(posedge clk) begin
        if (sh) in_r <= {in_r[176:0], si};
        out_r <= {xbus_req, xbus_addr, reg_ready, reg_rdata, irq, dp_ready, dp_rdata,
                  cmd_valid, cmd_nine, cmd_we, cmd_addr, cmd_len, wr_valid, wr_data, wr_be, busy};
        so    <= ^out_r;
    end
endmodule
