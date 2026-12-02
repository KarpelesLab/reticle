// A harness that places and routes sd_host and sd_extent_reader, wired
// as a design wires them, on the XC7A100T-FGG484 with few enough pins to
// constrain: the extent's first block, the address and the length come
// in serially, and every other port of the client side has a register
// between it and its pin, so the figure is the two blocks' own. The
// card's pins are as a board has them: CLK out, CMD through a
// three-state buffer, DAT in. For timing only: nothing would use this.
// ip/memory/sd_host/README.md, "Timing", has the command.
//
// Give the flow an --output-dir: it writes a netlist named after the top,
// and next to this file that would be this file.
module sd_host_fpga #(
    parameter CLK_HZ     = 166000000,
    parameter HIGH_SPEED = 1
) (
    input  wire       clk,
    input  wire       rst_n,
    input  wire       restart,
    input  wire       arg_bit,
    input  wire       arg_shift,
    input  wire       rd_req,
    output reg        rd_ack,
    output reg  [7:0] rd_data,
    output reg        rd_valid,
    input  wire       rd_ready,
    output reg        rd_err,
    output reg        ready,
    output reg        failed,
    output reg        card_hc,
    output reg        card_hs,
    output reg  [3:0] err_code,
    output wire       sd_clk,
    inout  wire       sd_cmd,
    input  wire [3:0] sd_dat
);
    reg  [95:0] arg_q;
    reg         restart_q, rd_req_q, rd_ready_q;

    wire        w_ack, w_valid, w_err, w_ready, w_failed, w_hc, w_hs;
    wire [7:0]  w_data;
    wire [3:0]  w_code;
    wire        h_cmd_valid, h_cmd_ready, h_valid, h_ready, h_done;
    wire [31:0] h_cmd_lba;
    wire [23:0] h_cmd_count;
    wire [7:0]  h_data;
    wire        cmd_o, cmd_oe;

    assign sd_cmd = cmd_oe ? cmd_o : 1'bz;

    sd_host #(.CLK_HZ(CLK_HZ), .HIGH_SPEED(HIGH_SPEED), .CNT_W(24)) host (
        .clk(clk), .rst_n(rst_n), .restart(restart_q), .ready(w_ready), .failed(w_failed),
        .card_hc(w_hc), .card_hs(w_hs),
        .cmd_valid(h_cmd_valid), .cmd_ready(h_cmd_ready), .cmd_lba(h_cmd_lba),
        .cmd_count(h_cmd_count),
        .rd_data(h_data), .rd_valid(h_valid), .rd_last(), .rd_ready(h_ready),
        .done(h_done), .err_code(w_code), .err_cmd(), .err_resp(),
        .sd_clk(sd_clk), .sd_cmd_o(cmd_o), .sd_cmd_oe(cmd_oe),
        .sd_cmd_i(sd_cmd), .sd_dat_i(sd_dat)
    );

    sd_extent_reader #(.CNT_W(24), .CACHE_BITS(4), .SMALL(16)) reader (
        .clk(clk), .rst_n(rst_n), .base_lba(arg_q[95:64]), .invalidate(restart_q),
        .rd_req(rd_req_q), .rd_addr(arg_q[63:32]), .rd_len(arg_q[31:0]), .rd_ack(w_ack),
        .rd_data(w_data), .rd_valid(w_valid), .rd_ready(rd_ready_q), .rd_err(w_err),
        .h_cmd_valid(h_cmd_valid), .h_cmd_ready(h_cmd_ready), .h_cmd_lba(h_cmd_lba),
        .h_cmd_count(h_cmd_count), .h_data(h_data), .h_valid(h_valid), .h_ready(h_ready),
        .h_done(h_done), .h_err_code(w_code), .h_failed(w_failed)
    );

    always @(posedge clk) begin
        if (arg_shift)
            arg_q <= {arg_q[94:0], arg_bit};
        restart_q  <= restart;
        rd_req_q   <= rd_req;
        rd_ready_q <= rd_ready;
        rd_ack     <= w_ack;
        rd_data    <= w_data;
        rd_valid   <= w_valid;
        rd_err     <= w_err;
        ready      <= w_ready;
        failed     <= w_failed;
        card_hc    <= w_hc;
        card_hs    <= w_hs;
        err_code   <= w_code;
    end
endmodule
