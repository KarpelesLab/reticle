// audio_rate — the audio clock, as a fractional divider of the system clock.
//
// What it does
//   Makes `tick` pulse 128 times per sample period of the rate `sfi`
//   names — AAC's sampling_frequency_index, 3 to 12: 48, 44.1, 32, 24,
//   22.05, 16, 12, 11.025, 8 and 7.35 kHz. 128 ticks a sample are the
//   half periods of an I2S bit clock of 64 bits a frame.
//
//   It is a phase accumulator, but not a binary one. Every one of those
//   rates is a multiple of 25 Hz, so with
//
//       MOD = CLK_HZ / 25        INC = 128 * fs / 25
//
//   the accumulator adds INC every clock, and when the sum reaches MOD it
//   subtracts MOD and ticks. After n clocks it has ticked exactly
//   floor(n * INC / MOD) times: the tick rate is CLK_HZ * INC / MOD, which
//   is 128 * fs **exactly** whenever CLK_HZ is a multiple of 25 Hz. (A
//   binary accumulator of 32 bits would be within about 0.01 ppm, which
//   is as good in practice; this one is 22 bits at 100 MHz and has no
//   error to state.) No tick is ever a whole clock period late against
//   the ideal instant, and the lateness does not accumulate.
//
// What it does not do
//   It makes no clock: `tick` is an enable in the `clk` domain. The
//   instants are quantised to `clk`, so every period that is not a whole
//   number of clocks alternates between the two nearest whole numbers —
//   one clock period of jitter, peak to peak, on every edge derived from
//   it. A converter that takes its conversion clock from these edges
//   hears that; README.md has the figures.
//
//   An `sfi` outside 3 to 12 stops the ticks. CLK_HZ must be at least
//   2 * 128 * 48000 = 12.288 MHz for two ticks never to be adjacent, and
//   a CLK_HZ that is not a multiple of 25 Hz makes every rate fast by
//   (CLK_HZ mod 25) / CLK_HZ.
module audio_rate #(
    // The frequency of `clk`, in Hz.
    parameter CLK_HZ = 100000000,
    // Derived from CLK_HZ; do not override.
    parameter MOD    = CLK_HZ / 25,
    // Derived from CLK_HZ; do not override.
    parameter AW     = $clog2(MOD)
) (
    input  wire       clk,
    input  wire       rst_n,
    // AAC's sampling_frequency_index.
    input  wire [3:0] sfi,
    // 128 pulses a sample period, one clock wide.
    output reg        tick
);
    // 128 * fs / 25 for each rate.
    reg [17:0] inc;
    always @* begin
        case (sfi)
            4'd3:    inc = 18'd245760;  // 48 000
            4'd4:    inc = 18'd225792;  // 44 100
            4'd5:    inc = 18'd163840;  // 32 000
            4'd6:    inc = 18'd122880;  // 24 000
            4'd7:    inc = 18'd112896;  // 22 050
            4'd8:    inc = 18'd81920;   // 16 000
            4'd9:    inc = 18'd61440;   // 12 000
            4'd10:   inc = 18'd56448;   // 11 025
            4'd11:   inc = 18'd40960;   //  8 000
            4'd12:   inc = 18'd37632;   //  7 350
            default: inc = 18'd0;
        endcase
    end

    localparam [AW:0] MOD_V = MOD;

    reg  [17:0]   inc_q;
    reg  [AW-1:0] acc;
    wire [AW:0]   sum  = {1'b0, acc} + {{(AW-17){1'b0}}, inc_q};
    wire          over = (sum >= MOD_V);
    wire [AW:0]   left = sum - MOD_V;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            inc_q <= 18'd0;
            acc   <= {AW{1'b0}};
            tick  <= 1'b0;
        end else begin
            inc_q <= inc;
            acc   <= over ? left[AW-1:0] : sum[AW-1:0];
            tick  <= over;
        end
    end
endmodule
