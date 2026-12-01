// A four-pin harness that times `audio_out` by itself: its inputs are
// shifted in from one pin and its outputs, registered, are XORed onto
// another, so the routed estimate is of the block's own register to
// register paths and of nothing a real neighbour would add.
// ip/audio/audio_out/README.md, "Resources and timing", has the command.
module audio_out_timing (
    input  wire clk,
    input  wire rst_n,
    input  wire din,
    output reg  dout
);
    reg [23:0] sh;
    always @(posedge clk)
        sh <= {sh[22:0], din};

    wire        in_ready, i2s_bclk, i2s_lrclk, i2s_sdata, sd_left, sd_right;
    wire        sample_tick, underrun;
    wire [11:0] level;
    wire [31:0] samples_played;

    audio_out u_dut (
        .clk (clk), .rst_n (rst_n),
        .cfg_sfi (sh[3:0]), .enable (sh[4]),
        .in_data (sh[20:5]), .in_right (sh[21]), .in_last (sh[22]),
        .in_valid (sh[23]), .in_ready (in_ready),
        .i2s_bclk (i2s_bclk), .i2s_lrclk (i2s_lrclk), .i2s_sdata (i2s_sdata),
        .sd_left (sd_left), .sd_right (sd_right),
        .sample_tick (sample_tick), .underrun (underrun),
        .level (level), .samples_played (samples_played)
    );

    reg [51:0] seen;
    always @(posedge clk) begin
        seen <= {in_ready, i2s_bclk, i2s_lrclk, i2s_sdata, sd_left, sd_right,
                 sample_tick, underrun, level, samples_played};
        dout <= ^seen;
    end
endmodule
