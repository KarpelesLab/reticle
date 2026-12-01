// audio_sdm — a first-order sigma-delta modulator: sixteen bits to one pin.
//
// What it does
//   Turns a signed sixteen-bit sample into a one-bit stream whose density
//   of ones is the sample: an RC low-pass on the pin is the whole DAC. On
//   every `step` it adds the sample, offset to unsigned, to a sixteen-bit
//   accumulator, and the carry out of that addition is the pin. After N
//   steps of a constant sample u (0 to 65535) from an accumulator at a,
//   the pin has been high exactly floor((a + N * u) / 65536) times.
//
// What it does not do
//   First order only: its quantisation noise falls 9 dB for each doubling
//   of the step rate and it has idle tones on constant inputs. The pin's
//   unequal rise and fall times add distortion in proportion to how often
//   it toggles, which no modulator order fixes and which is why `step`
//   need not be every clock. Full scale is never quite reached: +32767
//   is a density of 65535 / 65536.
module audio_sdm (
    input  wire        clk,
    input  wire        rst_n,
    // One modulator step per clock where this is high.
    input  wire        step,
    // The sample, two's complement.
    input  wire [15:0] pcm,
    output reg         out
);
    reg  [15:0] acc;
    wire [16:0] sum = {1'b0, acc} + {1'b0, ~pcm[15], pcm[14:0]};

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            acc <= 16'd0;
            out <= 1'b0;
        end else if (step) begin
            acc <= sum[15:0];
            out <= sum[16];
        end
    end
endmodule
