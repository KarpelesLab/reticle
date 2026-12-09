// blk_wr — the frame-memory writer both decoders share: a row of eight
// finished samples in, one four-word write burst out on an
// `sdram_burst` client port, at the place `frame_addr` gives it.
//
// What it does
//   A row is eight samples of one plane at (x, y), x a multiple of 8:
//   a quarter of a 32-sample tile line, so its four words are
//   consecutive and never cross the row (`ip/memory/sdram_burst`,
//   "The frame layout"). Each row is one command (`cmd_len` 3) and its
//   four beats, the even sample of each pair in the low byte. A block
//   is eight rows; a decoder that writes rows in any order still gets
//   each one at its own place, which is what lets H.262's field DCT
//   (6.1.3, Figure 6-14) write a block's rows to alternate lines.
//
//   One row is held while its burst goes out, and the next is taken in
//   the cycle the last beat is: a row every six cycles when the port
//   never waits. `idle` is high when nothing taken is still to be
//   written, which a decoder waits for before it calls a picture done:
//   then the last beat of its last burst has been accepted.
//
// What it does not do
//   Read. The port's `cmd_we` is always 1, and a decoder's reads go
//   through a port of their own.
module blk_wr #(
    parameter TW = 40,
    parameter TH = 23
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        r_valid,
    output wire        r_ready,
    input  wire [3:0]  r_slot,
    input  wire [1:0]  r_plane,
    input  wire [10:0] r_x,
    input  wire [10:0] r_y,
    input  wire [63:0] r_data,
    output reg         cmd_valid,
    input  wire        cmd_ready,
    output wire        cmd_we,
    output reg  [23:0] cmd_addr,
    output wire [3:0]  cmd_len,
    output reg         wr_valid,
    input  wire        wr_ready,
    output wire [15:0] wr_data,
    output wire [1:0]  wr_be,
    output wire        idle
);
    assign cmd_we  = 1'b1;
    assign cmd_len = 4'd3;
    assign wr_be   = 2'b11;

    wire [23:0] addr;
    wire [4:0]  run_unused;
    frame_addr #(.TW(TW), .TH(TH)) u_fa (
        .frame({1'b0, r_slot}), .plane(r_plane), .x(r_x), .y(r_y),
        .addr(addr), .run(run_unused)
    );

    reg [63:0] data;
    reg [1:0]  beat;
    assign wr_data = (beat == 2'd0) ? data[15:0] : (beat == 2'd1) ? data[31:16] :
                     (beat == 2'd2) ? data[47:32] : data[63:48];

    wire last_beat = wr_valid & wr_ready & (beat == 2'd3);
    assign idle    = ~cmd_valid & ~wr_valid;
    assign r_ready = idle | last_beat;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            cmd_valid <= 1'b0;
            cmd_addr <= 24'd0;
            wr_valid <= 1'b0;
            data <= 64'd0;
            beat <= 2'd0;
        end else begin
            if (cmd_valid & cmd_ready) begin
                cmd_valid <= 1'b0;
                wr_valid <= 1'b1;
                beat <= 2'd0;
            end
            if (wr_valid & wr_ready) begin
                beat <= beat + 2'd1;
                if (beat == 2'd3) wr_valid <= 1'b0;
            end
            if (r_valid & r_ready) begin
                cmd_valid <= 1'b1;
                cmd_addr <= addr;
                data <= r_data;
            end
        end
    end
endmodule
