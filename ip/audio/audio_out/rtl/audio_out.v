// audio_out — a PCM sink that plays: FIFO, sample clock, I2S and one-bit pins.
//
// What it does
//   Takes `aac_dec`'s sample stream — sixteen-bit samples on valid/ready,
//   left then right, `in_last` on a frame's last — pairs the samples up,
//   holds DEPTH pairs in a FIFO and plays one pair per sample period of
//   the rate `cfg_sfi` names, on two outputs at once:
//
//     I2S       `i2s_bclk` at 64 bits a frame, `i2s_lrclk` low for the
//               left channel, `i2s_sdata` most significant bit first, one
//               bit clock after the `i2s_lrclk` edge, changing on the
//               falling edge of `i2s_bclk` for the converter to sample on
//               the rising one. Sixteen data bits, then zeros.
//     one bit   `sd_left` and `sd_right`, a first-order sigma-delta
//               stream each, for an RC filter on a bare pin.
//
//   The sample clock is `audio_rate`'s fractional divider of `clk`: 128
//   ticks a sample period, exact in the long run. See that module.
//
//   Mono is played on both channels. Which a frame is, is read off the
//   stream and not off a configuration input: a left sample followed by a
//   right one is a stereo pair; a left sample followed by another left
//   one, or carrying `in_last`, is mono.
//
//   `samples_played` counts the pairs taken out of the FIFO and played,
//   modulo 2^32. It is the stream's own position — a sample period in
//   which there was nothing to play does not advance it — so it is the
//   timebase an audio-master A/V synchroniser reads. `level` is the pairs
//   waiting. `sample_tick` pulses once a sample period, the cycle after
//   the pair for that period is taken.
//
//   `enable` low plays silence, takes nothing from the FIFO and reports no
//   underrun, while the I2S clocks keep running: that is how a player
//   lets the FIFO fill before starting, and how it pauses.
//
//   Underrun: a sample period that starts with `enable` high and the FIFO
//   empty. `underrun` is high for that whole period. With UNDERRUN_HOLD 1
//   the last pair played is played again (zeros if none ever was); with
//   0, zeros.
//
// What it does not do
//   No master clock for a converter: `audio_rate` says why its edges are
//   not fit to be one. No volume, no mute ramp, no resampling. A change
//   of `cfg_sfi` takes effect at once, on what is already in the FIFO.
//   The half-assembled pair (a left sample waiting for its right) is not
//   in `level`.
module audio_out #(
    // The frequency of `clk`, in Hz; a multiple of 25, at least 12 288 000.
    parameter CLK_HZ        = 100000000,
    // Sample pairs the FIFO holds; a power of two.
    parameter DEPTH         = 2048,
    // On an underrun: 1 repeats the last pair, 0 plays zeros.
    parameter UNDERRUN_HOLD = 1,
    // Clocks per step of the one-bit modulators, 1 to 255.
    parameter SD_DIV        = 4,
    // Derived from DEPTH; do not override.
    parameter LEVEL_WIDTH   = $clog2(DEPTH) + 1
) (
    input  wire                   clk,
    input  wire                   rst_n,

    // AAC's sampling_frequency_index, 3 to 12: `aac_dec`'s `stat_sfi`.
    input  wire [3:0]             cfg_sfi,
    // Play. Low is silence with the FIFO left alone.
    input  wire                   enable,

    // The sample stream: `aac_dec`'s `out_*`.
    input  wire [15:0]            in_data,
    input  wire                   in_right,
    input  wire                   in_last,
    input  wire                   in_valid,
    output reg                    in_ready,

    output reg                    i2s_bclk,
    output reg                    i2s_lrclk,
    output reg                    i2s_sdata,

    output wire                   sd_left,
    output wire                   sd_right,

    // One cycle per sample period.
    output reg                    sample_tick,
    // This sample period had nothing to play.
    output reg                    underrun,
    // Pairs waiting in the FIFO, 0 to DEPTH.
    output wire [LEVEL_WIDTH-1:0] level,
    // Pairs played, modulo 2^32.
    output reg  [31:0]            samples_played
);
    // ---------------------------------------------------------------
    // Samples into pairs, pairs into the FIFO.
    // ---------------------------------------------------------------
    reg  [15:0] left_q;    // a left sample waiting for what follows it
    reg         have_left;
    reg         flush;     // left_q is a mono frame's last: push it alone

    wire        full, empty;
    wire [31:0] pair;
    wire        pop;

    wire take       = in_valid && in_ready;
    wire push_pair  = take && in_right;
    wire push_prev  = take && !in_right && have_left;
    wire push_flush = flush && !full;
    wire push       = push_pair || push_prev || push_flush;
    wire [31:0] push_data =
        push_pair ? {have_left ? left_q : in_data, in_data} : {left_q, left_q};

    wire flush_next = (take && !in_right && in_last) || (flush && full);

    // The FIFO: a block RAM and two pointers. The read is a clocked one
    // with an enable and no reset, which is the shape a block RAM has;
    // `pair` therefore holds the last pair popped until the next pop,
    // which is also what an underrun repeats. `fifo_sync` is not used
    // because its registered read has a reset, and the flow builds a
    // memory read into a resettable register out of lookup-table RAM.
    reg  [LEVEL_WIDTH-1:0] wr_ptr;
    reg  [LEVEL_WIDTH-1:0] rd_ptr;

    assign level = wr_ptr - rd_ptr;
    assign empty = (wr_ptr == rd_ptr);
    assign full  = level[LEVEL_WIDTH-1];

    ram_sdp #(.WIDTH(32), .DEPTH(DEPTH)) u_mem (
        .wr_clk  (clk),
        .wr_en   (push),
        .wr_addr (wr_ptr[LEVEL_WIDTH-2:0]),
        .wr_data (push_data),
        .rd_clk  (clk),
        .rd_en   (pop),
        .rd_addr (rd_ptr[LEVEL_WIDTH-2:0]),
        .rd_data (pair)
    );

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            wr_ptr <= {LEVEL_WIDTH{1'b0}};
            rd_ptr <= {LEVEL_WIDTH{1'b0}};
        end else begin
            if (push) wr_ptr <= wr_ptr + 1'b1;
            if (pop)  rd_ptr <= rd_ptr + 1'b1;
        end
    end

    localparam [LEVEL_WIDTH:0] DEPTH_V = DEPTH;
    wire [LEVEL_WIDTH:0] level_after = {1'b0, level} + {{LEVEL_WIDTH{1'b0}}, push};

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            left_q    <= 16'd0;
            have_left <= 1'b0;
            flush     <= 1'b0;
            in_ready  <= 1'b0;
        end else begin
            if (take && !in_right) begin
                left_q    <= in_data;
                have_left <= 1'b1;
            end else if (push_pair || push_flush) begin
                have_left <= 1'b0;
            end
            flush    <= flush_next;
            // Room for the push the next sample may cause, counted
            // without the pop that may free a place this cycle.
            in_ready <= !flush_next && (level_after < DEPTH_V);
        end
    end

    // ---------------------------------------------------------------
    // The sample clock and the I2S frame: 128 ticks, two to a bit.
    // ---------------------------------------------------------------
    wire tick;
    audio_rate #(.CLK_HZ(CLK_HZ)) u_rate (
        .clk (clk), .rst_n (rst_n), .sfi (cfg_sfi), .tick (tick)
    );

    reg  [6:0] phase;      // {channel, bit of 32, half}
    wire [6:0] next = phase + 7'd1;
    wire       frame_start = tick && (next == 7'd0);

    assign pop = frame_start && enable && !empty;

    reg         silent;    // this period plays zeros
    reg         primed;    // a pair has been popped: `pair` is a sample
    wire [15:0] play_l = silent ? 16'd0 : pair[31:16];
    wire [15:0] play_r = silent ? 16'd0 : pair[15:0];
    reg  [14:0] shift;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            phase          <= 7'd127;
            i2s_bclk       <= 1'b1;
            i2s_lrclk      <= 1'b1;
            i2s_sdata      <= 1'b0;
            shift          <= 15'd0;
            silent         <= 1'b1;
            primed         <= 1'b0;
            sample_tick    <= 1'b0;
            underrun       <= 1'b0;
            samples_played <= 32'd0;
        end else begin
            sample_tick <= frame_start;
            if (frame_start) begin
                underrun <= enable && empty;
                silent   <= !enable || (empty && (UNDERRUN_HOLD == 0 || !primed));
                if (pop) begin
                    primed         <= 1'b1;
                    samples_played <= samples_played + 32'd1;
                end
            end
            if (tick) begin
                phase    <= next;
                i2s_bclk <= next[0];
                if (!next[0]) begin
                    i2s_lrclk <= next[6];
                    if (next[5:1] == 5'd1)
                        {i2s_sdata, shift} <= next[6] ? play_r : play_l;
                    else
                        {i2s_sdata, shift} <= {shift, 1'b0};
                end
            end
        end
    end

    // ---------------------------------------------------------------
    // The one-bit outputs.
    // ---------------------------------------------------------------
    localparam [7:0] SD_RELOAD = SD_DIV - 1;

    reg [7:0] sd_cnt;
    reg       sd_step;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            sd_cnt  <= 8'd0;
            sd_step <= 1'b0;
        end else begin
            sd_step <= (sd_cnt == 8'd0);
            sd_cnt  <= (sd_cnt == 8'd0) ? SD_RELOAD : sd_cnt - 8'd1;
        end
    end

    audio_sdm u_sd_l (
        .clk (clk), .rst_n (rst_n), .step (sd_step), .pcm (play_l), .out (sd_left)
    );
    audio_sdm u_sd_r (
        .clk (clk), .rst_n (rst_n), .step (sd_step), .pcm (play_r), .out (sd_right)
    );
endmodule
