// row_wr — `blk_wr` for rows of eight, four, two or one sample: what a
// decoder writing a picture at a fraction of its size needs, since a
// block decoded to a half, a quarter or an eighth of its size has rows
// of four, two or one sample.
//
// What it does
//   A row is `8 >> r_w` samples of one plane at (x, y), x a multiple of
//   that width: r_w = 0 is `blk_wr`'s row of eight (four words, `cmd_len`
//   3), 1 a row of four (two words, `cmd_len` 1), 2 a row of two (one
//   word, `cmd_len` 0) and 3 one sample (one word, `cmd_len` 0, with
//   `wr_be` 01 for an even x and 10 for an odd one, so the other sample
//   of the word is kept). A row never crosses a tile line, since its
//   width divides 32. Sample i of the row is `r_data[8i +: 8]`, the even
//   sample of each word in its low byte; the lanes above the row's width
//   are ignored. One row is held while its burst goes out and the next
//   is taken in the cycle its last beat is, as `blk_wr` does; `idle`
//   says every beat taken has been accepted.
//
// What it does not do
//   Read, or check that x is a multiple of the width (a row that is not
//   would write the wrong samples, not cross a row).
module row_wr #(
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
    input  wire [1:0]  r_w,
    input  wire [63:0] r_data,
    output reg         cmd_valid,
    input  wire        cmd_ready,
    output wire        cmd_we,
    output reg  [23:0] cmd_addr,
    output reg  [3:0]  cmd_len,
    output reg         wr_valid,
    input  wire        wr_ready,
    output wire [15:0] wr_data,
    output reg  [1:0]  wr_be,
    output wire        idle
);
    assign cmd_we = 1'b1;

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

    wire last_beat = wr_valid & wr_ready & (beat == cmd_len[1:0]);
    assign idle    = ~cmd_valid & ~wr_valid;
    assign r_ready = idle | last_beat;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            cmd_valid <= 1'b0;
            cmd_addr <= 24'd0;
            cmd_len <= 4'd0;
            wr_valid <= 1'b0;
            wr_be <= 2'b11;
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
                if (beat == cmd_len[1:0]) wr_valid <= 1'b0;
            end
            if (r_valid & r_ready) begin
                cmd_valid <= 1'b1;
                cmd_addr <= addr;
                // Words less one: 3, 1, 0, 0.
                cmd_len <= (r_w == 2'd0) ? 4'd3 : (r_w == 2'd1) ? 4'd1 : 4'd0;
                // One sample goes in both bytes; the enables pick its own.
                data <= (r_w == 2'd3) ? {48'd0, r_data[7:0], r_data[7:0]} : r_data;
                wr_be <= (r_w != 2'd3) ? 2'b11 : r_x[0] ? 2'b10 : 2'b01;
            end
        end
    end
endmodule
