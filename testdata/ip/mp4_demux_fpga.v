// A harness that gives mp4_demux few enough pins to place and route on
// the XC7A100T-FGG484: the file size comes in serially, and the info, the
// sample fields, the read address and length and the status go out a
// byte at a time through a registered multiplexer. Every port has a
// register between it and its pin, so the figure is the demultiplexer's
// own, its combinational `rd_ready` included. For timing only: nothing
// would use this. ip/video/mp4_demux/README.md, "Timing", has the command.
//
// Give the flow an --output-dir: it writes a netlist named after the top,
// and next to this file that would be this file.
module mp4_demux_fpga (
    input  wire       clk,
    input  wire       rst_n,
    input  wire       start,
    input  wire       size_bit,
    input  wire       size_shift,
    output reg        rd_req,
    input  wire       rd_ack,
    input  wire [7:0] rd_data,
    input  wire       rd_valid,
    output reg        rd_ready_q,
    input  wire       rd_err,
    output reg  [7:0] s_data,
    output reg        v_valid,
    input  wire       v_ready,
    input  wire       v_hold,
    output reg        a_valid,
    input  wire       a_ready,
    input  wire       a_hold,
    input  wire [5:0] sel,
    output reg  [7:0] wide
);
    reg  [31:0] size_q;
    reg         start_q, rd_ack_q, rd_valid_q, rd_err_q;
    reg  [7:0]  rd_data_q;
    reg         v_ready_q, v_hold_q, a_ready_q, a_hold_q;
    reg  [5:0]  sel_q;

    wire        w_busy, w_done, w_err, w_rd_req, w_rd_ready, w_info, w_hv, w_ha;
    wire [4:0]  w_code;
    wire [31:0] w_addr, w_len, w_vts, w_ved, w_ats, w_aed, w_dts, w_cto;
    wire [3:0]  w_sfi;
    wire [1:0]  w_chan;
    wire [7:0]  w_data;
    wire        w_first, w_last, w_end, w_sync, w_vv, w_av;

    mp4_demux u (
        .clk(clk), .rst_n(rst_n), .start(start_q), .cfg_size(size_q),
        .busy(w_busy), .done(w_done), .err(w_err), .err_code(w_code),
        .rd_req(w_rd_req), .rd_addr(w_addr), .rd_len(w_len), .rd_ack(rd_ack_q),
        .rd_data(rd_data_q), .rd_valid(rd_valid_q), .rd_ready(w_rd_ready), .rd_err(rd_err_q),
        .info_valid(w_info), .has_video(w_hv), .has_audio(w_ha),
        .v_timescale(w_vts), .v_edit(w_ved), .a_timescale(w_ats), .a_edit(w_aed),
        .a_sfi(w_sfi), .a_chan(w_chan),
        .s_data(w_data), .s_first(w_first), .s_last(w_last), .s_end(w_end), .s_sync(w_sync),
        .s_dts(w_dts), .s_cto(w_cto),
        .v_valid(w_vv), .v_ready(v_ready_q), .v_hold(v_hold_q),
        .a_valid(w_av), .a_ready(a_ready_q), .a_hold(a_hold_q)
    );

    wire [511:0] all = {232'd0, 3'd0, w_code, 2'd0, w_chan, w_sfi,
                        w_busy, w_done, w_err, w_info, w_hv, w_ha, w_first, w_last,
                        6'd0, w_end, w_sync,
                        w_cto, w_dts, w_aed, w_ats, w_ved, w_vts, w_len, w_addr};
    reg  [511:0] all_q;

    always @(posedge clk) begin
        if (size_shift)
            size_q <= {size_q[30:0], size_bit};
        start_q <= start;
        rd_ack_q <= rd_ack;
        rd_valid_q <= rd_valid;
        rd_data_q <= rd_data;
        rd_err_q <= rd_err;
        v_ready_q <= v_ready;
        v_hold_q <= v_hold;
        a_ready_q <= a_ready;
        a_hold_q <= a_hold;
        sel_q <= sel;
        rd_req <= w_rd_req;
        rd_ready_q <= w_rd_ready;
        s_data <= w_data;
        v_valid <= w_vv;
        a_valid <= w_av;
        all_q <= all;
        wide <= all_q[{sel_q, 3'd0} +: 8];
    end
endmodule
