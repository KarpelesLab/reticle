// apu2a03 — the sound and timing unit of an NES-compatible console.
//
// What it does
//   The publicly documented behaviour of the sound half of the Ricoh
//   2A03: two pulse channels, a triangle, a noise channel and the delta
//   modulation channel that plays samples out of the cartridge, the
//   frame counter that clocks their envelopes, sweeps and length
//   counters, the two interrupt sources, and the status register at
//   $4015. It is implemented from the published description of the
//   part and holds no sample, no music and no game data.
//
//   Everything advances on `ce`, one pulse per processor cycle, and the
//   block keeps the one piece of timing the rest of a console needs
//   from it: `put`, which half of the two-cycle sound clock this cycle
//   is. A DMA unit may read the bus on a *get* cycle (`put` low) and
//   write it on a *put* cycle, and several things below happen on one
//   half and not the other.
//
//   The registers, at $4000-$4017 of the processor's map. `addr` is the
//   low five address bits; `we` and `re` say that the cycle `ce` ends
//   is a write or a read of one of them:
//
//     $4000-$4003  pulse 1: duty, envelope, sweep, timer, length
//     $4004-$4007  pulse 2
//     $4008-$400B  triangle: linear counter, timer, length
//     $400C-$400F  noise: envelope, mode and period, length
//     $4010-$4013  DMC: IRQ enable, loop, rate; level; address; length
//     $4015        w: the five channel enables   r: status
//     $4017        w: frame counter mode and interrupt inhibit
//
//   $4015 read gives the four length counters as "still counting", the
//   DMC as "bytes remaining", and the two interrupt flags in bits 6 and
//   7. **Bit 5 is not driven**: `dout[5]` is zero and a board must put
//   its open bus there. Reading clears the frame interrupt flag — not
//   at once, but at the end of the next put cycle, so a read on a get
//   cycle leaves the flag standing for one cycle more.
//
//   The frame counter. It counts processor cycles from the reset a
//   write to $4017 causes, which lands three cycles after a write made
//   on a put cycle and four after one made on a get cycle. In four-step
//   mode it clocks the envelopes and the linear counter at 7457, 14913,
//   22371 and 29829, the length counters and sweeps at 14913 and 29829,
//   and sets the interrupt flag at 29828, 29829 and 29830, which is
//   also cycle 0 of the next round. In five-step mode the fourth step
//   is silent, the fifth is at 37281 and there is no interrupt; setting
//   the mode bit also clocks everything once at the reset. The flag is
//   raised at 29828 and 29829 even with interrupts inhibited — a
//   program can read it — and is then put down again at 29830 without
//   the interrupt line having moved.
//
//   The DMC. A timer counts processor cycles; each time it runs out
//   the output level moves two up or down by the low bit of a shift
//   register, and every eighth time the shift register is refilled from
//   a one-byte buffer. An empty buffer with bytes still to play raises
//   `dmc_req` with the address on `dmc_addr`; whoever owns the bus
//   stops the processor, reads that address on a get cycle and answers
//   with `dmc_ack` and the byte. **This block does not touch the bus or
//   the processor itself**: stealing the cycles is the console's
//   business, and `examples/nes/rtl/nes_console.v` is where the halt,
//   the dummy cycle and the alignment cycle are. A refill after the
//   buffer empties is requested so that the first attempt to stop the
//   processor falls on a put cycle; the first byte after $4015 starts
//   a sample is requested for the get cycle of the second sound-clock
//   cycle after the write. Both are what makes a refill cost four
//   cycles and a start three.
//
//   `irq` is the two flags together, active high.
//
//   `pcm` is the five channels mixed.
//
// What it does not do
//   **Nothing checks the sound.** The interrupt flags, the length
//   counters, the frame counter's cycle numbers and the DMC's requests
//   are what a program can observe and what the tests of this block
//   observe. The waveforms are built from the same documentation and
//   no test listens to them.
//
//   **The mixer is linear.** The part's two resistor networks are not;
//   `pcm` is a weighted sum with the weights of the usual linear
//   approximation — pulse 96, triangle 109, noise 63, DMC 43, over a
//   full scale of 65535 after the shift — so loud passages are louder
//   here than on a console.
//
//   **NTSC only.** The noise and DMC period tables and the frame
//   counter's cycle numbers are the RP2A03's, not the RP2A07's.
//
//   **The second of the DMC's two glitches.** A sample that ends in the
//   sound-clock cycle before a refill would have been asked for still
//   raises `dmc_req`, for one cycle and with no `dmc_ack` expected —
//   the part starts that fetch and abandons it, and so does this. The
//   other glitch, on chips made after 1990, where a one-byte sample
//   started at the wrong moment is fetched twice, is not reproduced. A
//   write to $4011 that collides with the output unit's own step is
//   simply taken.
//
//   No power-on randomness: `put` starts low, the timers start where
//   reset puts them, and the frame counter starts as if $4017 had just
//   been written with zero.
module apu2a03 (
    input  wire        clk,
    input  wire        rst_n,
    // One processor cycle. Everything here moves on it.
    input  wire        ce,

    // The registers. `we` and `re` are levels during the cycle `ce`
    // ends.
    input  wire [4:0]  addr,
    input  wire [7:0]  din,
    input  wire        we,
    input  wire        re,
    // $4015. Bit 5 is zero here and open bus on the part.
    output wire [7:0]  dout,

    // The frame counter's and the DMC's interrupt, active high.
    output wire        irq,
    // High in the second half of a sound-clock cycle.
    output wire        put,

    // The DMC's memory reader. `dmc_ack` with the byte on `dmc_din`
    // ends a request.
    output wire        dmc_req,
    output wire [15:0] dmc_addr,
    input  wire        dmc_ack,
    input  wire [7:0]  dmc_din,

    // The mix, unsigned.
    output wire [15:0] pcm,

    // Save-state. `ss_o` is every functional flip-flop of this block,
    // concatenated in the fixed order documented at the `SS_*` localparams
    // below. To restore, drive `ss_i` with a value previously read from
    // `ss_o` and raise `ss_we` for one clock with `ce` low (the block
    // paused); the whole state is loaded on that edge. Width is `SS_W`.
    output wire [351:0] ss_o,
    input  wire [351:0] ss_i,
    input  wire         ss_we
);
    // -----------------------------------------------------------------
    // The sound clock
    // -----------------------------------------------------------------
    reg put_r;
    assign put = put_r;

    wire wr = we & ce;
    wire rd = re & ce;

    // -----------------------------------------------------------------
    // Save-state layout — the bit offset of each block inside ss_o/ss_i.
    // SS_W = 352 bits total. Order within a block matches that block's
    // concatenation in its `ss_o[...] = {...}` assign and its restore
    // branch, so the two cannot drift apart silently.
    // -----------------------------------------------------------------
    localparam SS_W       = 352;
    localparam SS_FRAME   = 0;    localparam SS_FRAME_W = 28;  // frame/clock/enables
    localparam SS_P0      = 28;   localparam SS_PW      = 62;  // pulse 0, then pulse 1
    localparam SS_TRI     = 152;  localparam SS_TRI_W   = 51;  // triangle
    localparam SS_NOISE   = 203;  localparam SS_NOISE_W = 55;  // noise
    localparam SS_DMC     = 258;  localparam SS_DMC_W   = 94;  // delta modulation

    // -----------------------------------------------------------------
    // The frame counter
    // -----------------------------------------------------------------
    localparam [15:0] FC_Q1   = 16'd7456;
    localparam [15:0] FC_H2   = 16'd14912;
    localparam [15:0] FC_Q3   = 16'd22370;
    localparam [15:0] FC_IRQ  = 16'd29827;
    localparam [15:0] FC_H4   = 16'd29828;
    localparam [15:0] FC_END4 = 16'd29829;
    localparam [15:0] FC_H5   = 16'd37280;
    localparam [15:0] FC_END5 = 16'd37281;

    reg [15:0] fc;
    reg        fc_mode5;
    reg        fc_inhibit;
    reg [2:0]  fc_delay;     // cycles until a $4017 write resets the count
    reg        frame_flag;
    reg        clr_pend;     // a $4015 read is waiting to clear the flag

    wire fc_reset_now = (fc_delay == 3'd1);

    reg quarter;
    reg half;
    always @* begin
        quarter = 1'b0;
        half    = 1'b0;
        if (fc_reset_now) begin
            quarter = fc_mode5;
            half    = fc_mode5;
        end else if ((fc == FC_Q1) || (fc == FC_Q3)) begin
            quarter = 1'b1;
        end else if (fc == FC_H2) begin
            quarter = 1'b1;
            half    = 1'b1;
        end else if (fc_mode5 ? (fc == FC_H5) : (fc == FC_H4)) begin
            quarter = 1'b1;
            half    = 1'b1;
        end
    end

    wire fc_wrap = fc_mode5 ? (fc == FC_END5) : (fc == FC_END4);

    // -----------------------------------------------------------------
    // The length table
    // -----------------------------------------------------------------
    function [7:0] length_of;
        input [4:0] i;
        begin
            case (i)
                5'd0:  length_of = 8'd10;
                5'd1:  length_of = 8'd254;
                5'd2:  length_of = 8'd20;
                5'd3:  length_of = 8'd2;
                5'd4:  length_of = 8'd40;
                5'd5:  length_of = 8'd4;
                5'd6:  length_of = 8'd80;
                5'd7:  length_of = 8'd6;
                5'd8:  length_of = 8'd160;
                5'd9:  length_of = 8'd8;
                5'd10: length_of = 8'd60;
                5'd11: length_of = 8'd10;
                5'd12: length_of = 8'd14;
                5'd13: length_of = 8'd12;
                5'd14: length_of = 8'd26;
                5'd15: length_of = 8'd14;
                5'd16: length_of = 8'd12;
                5'd17: length_of = 8'd16;
                5'd18: length_of = 8'd24;
                5'd19: length_of = 8'd18;
                5'd20: length_of = 8'd48;
                5'd21: length_of = 8'd20;
                5'd22: length_of = 8'd96;
                5'd23: length_of = 8'd22;
                5'd24: length_of = 8'd192;
                5'd25: length_of = 8'd24;
                5'd26: length_of = 8'd72;
                5'd27: length_of = 8'd26;
                5'd28: length_of = 8'd16;
                5'd29: length_of = 8'd28;
                5'd30: length_of = 8'd32;
                default: length_of = 8'd30;
            endcase
        end
    endfunction

    wire [7:0] len_new = length_of(din[7:3]);

    // -----------------------------------------------------------------
    // The two pulse channels
    // -----------------------------------------------------------------
    reg  [3:0] en_r;         // $4015 bits 0-3
    // A write to $4015 acts in the cycle it is made: a channel switched
    // off has no length left by the end of it.
    wire [3:0] en_now = (wr & (addr == 5'h15)) ? din[3:0] : en_r;

    wire [7:0] p_out;        // four bits a channel
    wire [1:0] p_len_nz;

    genvar g;
    generate
        for (g = 0; g < 2; g = g + 1) begin : g_pulse
            wire sel0 = wr & (addr == (g * 4));
            wire sel1 = wr & (addr == (g * 4 + 1));
            wire sel2 = wr & (addr == (g * 4 + 2));
            wire sel3 = wr & (addr == (g * 4 + 3));

            reg [1:0]  duty;
            reg        halt;         // length halt, and envelope loop
            reg        constant;
            reg [3:0]  volume;       // or the envelope's period
            reg        sw_en;
            reg [2:0]  sw_period;
            reg        sw_negate;
            reg [2:0]  sw_shift;
            reg        sw_reload;
            reg [2:0]  sw_div;
            reg [10:0] period;
            reg [10:0] timer;
            reg [2:0]  step;
            reg [7:0]  length;
            reg        env_start;
            reg [3:0]  env_div;
            reg [3:0]  env_decay;

            // Pulse 1 subtracts in ones' complement and pulse 2 in
            // two's, which is the one difference between them.
            wire [10:0] change = period >> sw_shift;
            wire [11:0] target = sw_negate
                               ? ({1'b0, period} - {1'b0, change}
                                  - ((g == 0) ? 12'd1 : 12'd0))
                               : ({1'b0, period} + {1'b0, change});
            wire        muted  = (period < 11'd8) | (~sw_negate & target[11]);

            reg wave;
            always @* begin
                case (duty)
                    2'd0:    wave = (step == 3'd1);
                    2'd1:    wave = (step == 3'd1) | (step == 3'd2);
                    2'd2:    wave = (step >= 3'd1) & (step <= 3'd4);
                    default: wave = ~((step == 3'd1) | (step == 3'd2));
                endcase
            end

            assign p_out[g * 4 +: 4] = (wave & (length != 8'd0) & ~muted)
                            ? (constant ? volume : env_decay) : 4'd0;
            assign p_len_nz[g] = (length != 8'd0);

            assign ss_o[(SS_P0 + g*SS_PW) +: SS_PW] =
                {duty, halt, constant, volume, sw_en, sw_period, sw_negate,
                 sw_shift, sw_reload, sw_div, period, timer, step, length,
                 env_start, env_div, env_decay};

            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    duty      <= 2'd0;
                    halt      <= 1'b0;
                    constant  <= 1'b0;
                    volume    <= 4'd0;
                    sw_en     <= 1'b0;
                    sw_period <= 3'd0;
                    sw_negate <= 1'b0;
                    sw_shift  <= 3'd0;
                    sw_reload <= 1'b0;
                    sw_div    <= 3'd0;
                    period    <= 11'd0;
                    timer     <= 11'd0;
                    step      <= 3'd0;
                    length    <= 8'd0;
                    env_start <= 1'b0;
                    env_div   <= 4'd0;
                    env_decay <= 4'd0;
                end else if (ss_we) begin
                    {duty, halt, constant, volume, sw_en, sw_period, sw_negate,
                     sw_shift, sw_reload, sw_div, period, timer, step, length,
                     env_start, env_div, env_decay} <= ss_i[(SS_P0 + g*SS_PW) +: SS_PW];
                end else if (ce) begin
                    // The timer runs at half the processor's rate.
                    if (put_r) begin
                        if (timer == 11'd0) begin
                            timer <= period;
                            step  <= step - 3'd1;
                        end else begin
                            timer <= timer - 11'd1;
                        end
                    end
                    if (quarter) begin
                        if (env_start) begin
                            env_start <= 1'b0;
                            env_decay <= 4'd15;
                            env_div   <= volume;
                        end else if (env_div == 4'd0) begin
                            env_div <= volume;
                            if (env_decay != 4'd0) env_decay <= env_decay - 4'd1;
                            else if (halt)         env_decay <= 4'd15;
                        end else begin
                            env_div <= env_div - 4'd1;
                        end
                    end
                    if (half) begin
                        if (!halt && (length != 8'd0)) length <= length - 8'd1;
                        if ((sw_div == 3'd0) && sw_en && (sw_shift != 3'd0) && !muted)
                            period <= target[10:0];
                        if ((sw_div == 3'd0) || sw_reload) begin
                            sw_div    <= sw_period;
                            sw_reload <= 1'b0;
                        end else begin
                            sw_div <= sw_div - 3'd1;
                        end
                    end
                    if (sel0) begin
                        duty     <= din[7:6];
                        halt     <= din[5];
                        constant <= din[4];
                        volume   <= din[3:0];
                    end
                    if (sel1) begin
                        sw_en     <= din[7];
                        sw_period <= din[6:4];
                        sw_negate <= din[3];
                        sw_shift  <= din[2:0];
                        sw_reload <= 1'b1;
                    end
                    if (sel2) period[7:0] <= din;
                    if (sel3) begin
                        period[10:8] <= din[2:0];
                        step         <= 3'd0;
                        env_start    <= 1'b1;
                        // A reload that meets the counter's own clock
                        // loses to it unless the counter was at zero.
                        if (en_now[g] && !(half && (length != 8'd0))) length <= len_new;
                    end
                    if (!en_now[g]) length <= 8'd0;
                end
            end
        end
    endgenerate

    // -----------------------------------------------------------------
    // The triangle
    // -----------------------------------------------------------------
    reg        t_control;
    reg [6:0]  t_linear_load;
    reg [6:0]  t_linear;
    reg        t_reload;
    reg [10:0] t_period;
    reg [10:0] t_timer;
    reg [4:0]  t_step;
    reg [7:0]  t_length;

    wire [3:0] t_out = t_step[4] ? t_step[3:0] : ~t_step[3:0];

    assign ss_o[SS_TRI +: SS_TRI_W] =
        {t_control, t_linear_load, t_linear, t_reload, t_period, t_timer,
         t_step, t_length};

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            t_control     <= 1'b0;
            t_linear_load <= 7'd0;
            t_linear      <= 7'd0;
            t_reload      <= 1'b0;
            t_period      <= 11'd0;
            t_timer       <= 11'd0;
            t_step        <= 5'd0;
            t_length      <= 8'd0;
        end else if (ss_we) begin
            {t_control, t_linear_load, t_linear, t_reload, t_period, t_timer,
             t_step, t_length} <= ss_i[SS_TRI +: SS_TRI_W];
        end else if (ce) begin
            if (t_timer == 11'd0) begin
                t_timer <= t_period;
                if ((t_linear != 7'd0) && (t_length != 8'd0)) t_step <= t_step + 5'd1;
            end else begin
                t_timer <= t_timer - 11'd1;
            end
            if (quarter) begin
                if (t_reload)               t_linear <= t_linear_load;
                else if (t_linear != 7'd0)  t_linear <= t_linear - 7'd1;
                if (!t_control) t_reload <= 1'b0;
            end
            if (half && !t_control && (t_length != 8'd0)) t_length <= t_length - 8'd1;
            if (wr && (addr == 5'h08)) begin
                t_control     <= din[7];
                t_linear_load <= din[6:0];
            end
            if (wr && (addr == 5'h0A)) t_period[7:0] <= din;
            if (wr && (addr == 5'h0B)) begin
                t_period[10:8] <= din[2:0];
                t_reload       <= 1'b1;
                if (en_now[2] && !(half && (t_length != 8'd0))) t_length <= len_new;
            end
            if (!en_now[2]) t_length <= 8'd0;
        end
    end

    // -----------------------------------------------------------------
    // The noise channel
    // -----------------------------------------------------------------
    reg        n_halt;
    reg        n_constant;
    reg [3:0]  n_volume;
    reg        n_mode;
    reg [3:0]  n_rate;
    reg [11:0] n_timer;
    reg [14:0] n_lfsr;
    reg [7:0]  n_length;
    reg        n_env_start;
    reg [3:0]  n_env_div;
    reg [3:0]  n_env_decay;

    reg [11:0] n_period;
    always @* begin
        case (n_rate)
            4'd0:    n_period = 12'd4;
            4'd1:    n_period = 12'd8;
            4'd2:    n_period = 12'd16;
            4'd3:    n_period = 12'd32;
            4'd4:    n_period = 12'd64;
            4'd5:    n_period = 12'd96;
            4'd6:    n_period = 12'd128;
            4'd7:    n_period = 12'd160;
            4'd8:    n_period = 12'd202;
            4'd9:    n_period = 12'd254;
            4'd10:   n_period = 12'd380;
            4'd11:   n_period = 12'd508;
            4'd12:   n_period = 12'd762;
            4'd13:   n_period = 12'd1016;
            4'd14:   n_period = 12'd2034;
            default: n_period = 12'd4068;
        endcase
    end

    wire       n_feedback = n_lfsr[0] ^ (n_mode ? n_lfsr[6] : n_lfsr[1]);
    wire [3:0] n_out = (~n_lfsr[0] & (n_length != 8'd0))
                     ? (n_constant ? n_volume : n_env_decay) : 4'd0;

    assign ss_o[SS_NOISE +: SS_NOISE_W] =
        {n_halt, n_constant, n_volume, n_mode, n_rate, n_timer, n_lfsr,
         n_length, n_env_start, n_env_div, n_env_decay};

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            n_halt      <= 1'b0;
            n_constant  <= 1'b0;
            n_volume    <= 4'd0;
            n_mode      <= 1'b0;
            n_rate      <= 4'd0;
            n_timer     <= 12'd0;
            n_lfsr      <= 15'd1;
            n_length    <= 8'd0;
            n_env_start <= 1'b0;
            n_env_div   <= 4'd0;
            n_env_decay <= 4'd0;
        end else if (ss_we) begin
            {n_halt, n_constant, n_volume, n_mode, n_rate, n_timer, n_lfsr,
             n_length, n_env_start, n_env_div, n_env_decay} <= ss_i[SS_NOISE +: SS_NOISE_W];
        end else if (ce) begin
            if (n_timer == 12'd0) begin
                n_timer <= n_period - 12'd1;
                n_lfsr  <= {n_feedback, n_lfsr[14:1]};
            end else begin
                n_timer <= n_timer - 12'd1;
            end
            if (quarter) begin
                if (n_env_start) begin
                    n_env_start <= 1'b0;
                    n_env_decay <= 4'd15;
                    n_env_div   <= n_volume;
                end else if (n_env_div == 4'd0) begin
                    n_env_div <= n_volume;
                    if (n_env_decay != 4'd0) n_env_decay <= n_env_decay - 4'd1;
                    else if (n_halt)         n_env_decay <= 4'd15;
                end else begin
                    n_env_div <= n_env_div - 4'd1;
                end
            end
            if (half && !n_halt && (n_length != 8'd0)) n_length <= n_length - 8'd1;
            if (wr && (addr == 5'h0C)) begin
                n_halt     <= din[5];
                n_constant <= din[4];
                n_volume   <= din[3:0];
            end
            if (wr && (addr == 5'h0E)) begin
                n_mode <= din[7];
                n_rate <= din[3:0];
            end
            if (wr && (addr == 5'h0F)) begin
                n_env_start <= 1'b1;
                if (en_now[3] && !(half && (n_length != 8'd0))) n_length <= len_new;
            end
            if (!en_now[3]) n_length <= 8'd0;
        end
    end

    // -----------------------------------------------------------------
    // The delta modulation channel
    // -----------------------------------------------------------------
    reg        d_irq_en;
    reg        d_loop;
    reg [3:0]  d_rate;
    reg [6:0]  d_level;
    reg [7:0]  d_addr_load;
    reg [7:0]  d_len_load;
    reg [14:0] d_addr;       // the address is $8000 and up: bit 15 is one
    reg [11:0] d_bytes;
    reg [7:0]  d_buffer;
    reg        d_full;
    reg [7:0]  d_shift;
    reg [2:0]  d_bits;
    reg        d_silence;
    reg [8:0]  d_timer;
    reg        d_flag;
    reg [2:0]  d_start;      // cycles until a start written to $4015 lands
    reg        d_req;
    reg        d_live1;      // bytes were left one cycle ago,
    reg        d_live2;      // and two
    reg        d_abort;      // the request up now is one that will be dropped

    // A rate written in the very cycle the timer reloads is the rate it
    // reloads with.
    wire [3:0] d_rate_now = (wr & (addr == 5'h10)) ? din[3:0] : d_rate;

    reg [8:0] d_period;
    always @* begin
        case (d_rate_now)
            4'd0:    d_period = 9'd428;
            4'd1:    d_period = 9'd380;
            4'd2:    d_period = 9'd340;
            4'd3:    d_period = 9'd320;
            4'd4:    d_period = 9'd286;
            4'd5:    d_period = 9'd254;
            4'd6:    d_period = 9'd226;
            4'd7:    d_period = 9'd214;
            4'd8:    d_period = 9'd190;
            4'd9:    d_period = 9'd160;
            4'd10:   d_period = 9'd142;
            4'd11:   d_period = 9'd128;
            4'd12:   d_period = 9'd106;
            4'd13:   d_period = 9'd84;
            4'd14:   d_period = 9'd72;
            default: d_period = 9'd54;
        endcase
    end

    assign dmc_req  = d_req;
    assign dmc_addr = {1'b1, d_addr};

    wire        d_tick     = (d_timer == 9'd0);
    wire        d_byte_end = d_tick & (d_bits == 3'd0);
    wire [11:0] d_len_full = {d_len_load, 4'd1};
    wire [14:0] d_addr_full = {1'b1, d_addr_load, 6'd0};

    assign ss_o[SS_DMC +: SS_DMC_W] =
        {d_irq_en, d_loop, d_rate, d_level, d_addr_load, d_len_load, d_addr,
         d_bytes, d_buffer, d_full, d_shift, d_bits, d_silence, d_timer,
         d_flag, d_start, d_req, d_live1, d_live2, d_abort};

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            d_irq_en    <= 1'b0;
            d_loop      <= 1'b0;
            d_rate      <= 4'd0;
            d_level     <= 7'd0;
            d_addr_load <= 8'd0;
            d_len_load  <= 8'd0;
            d_addr      <= 15'd0;
            d_bytes     <= 12'd0;
            d_buffer    <= 8'd0;
            d_full      <= 1'b0;
            d_shift     <= 8'd0;
            d_bits      <= 3'd0;
            d_silence   <= 1'b1;
            // Two short of a period, so the timer always runs out at
            // the end of a get cycle and a refill is first asked for
            // on a put cycle.
            d_timer     <= 9'd426;
            d_flag      <= 1'b0;
            d_start     <= 3'd0;
            d_req       <= 1'b0;
            d_live1     <= 1'b0;
            d_live2     <= 1'b0;
            d_abort     <= 1'b0;
        end else if (ss_we) begin
            {d_irq_en, d_loop, d_rate, d_level, d_addr_load, d_len_load, d_addr,
             d_bytes, d_buffer, d_full, d_shift, d_bits, d_silence, d_timer,
             d_flag, d_start, d_req, d_live1, d_live2, d_abort} <= ss_i[SS_DMC +: SS_DMC_W];
        end else if (ce) begin
            d_live1 <= (d_bytes != 12'd0);
            d_live2 <= d_live1;
            // A request that was only the ghost of a sample just ended
            // lasts one cycle.
            if (d_abort) begin
                d_req   <= 1'b0;
                d_abort <= 1'b0;
            end

            // ---- the output unit --------------------------------
            if (d_tick) begin
                d_timer <= d_period - 9'd1;
                if (!d_silence) begin
                    if (d_shift[0]) begin
                        if (d_level <= 7'd125) d_level <= d_level + 7'd2;
                    end else begin
                        if (d_level >= 7'd2)   d_level <= d_level - 7'd2;
                    end
                end
                d_shift <= {1'b0, d_shift[7:1]};
                d_bits  <= d_bits - 3'd1;
                if (d_byte_end) begin
                    if (d_full) begin
                        d_silence <= 1'b0;
                        d_shift   <= d_buffer;
                        d_full    <= 1'b0;
                        if (d_bytes != 12'd0) begin
                            d_req <= 1'b1;
                        end else if (d_live1 | d_live2) begin
                            // The sample ended in the last sound-clock
                            // cycle: the part starts the fetch anyway
                            // and gives it up after one cycle.
                            d_req   <= 1'b1;
                            d_abort <= 1'b1;
                        end
                    end else begin
                        d_silence <= 1'b1;
                    end
                end
            end else begin
                d_timer <= d_timer - 9'd1;
            end

            // ---- the memory reader ------------------------------
            if (dmc_ack) begin
                d_req    <= 1'b0;
                d_buffer <= dmc_din;
                d_full   <= 1'b1;
                d_addr   <= d_addr + 15'd1;
                if (d_bytes == 12'd1) begin
                    if (d_loop) begin
                        d_bytes <= d_len_full;
                        d_addr  <= d_addr_full;
                    end else begin
                        d_bytes <= 12'd0;
                        if (d_irq_en) d_flag <= 1'b1;
                    end
                end else if (d_bytes != 12'd0) begin
                    d_bytes <= d_bytes - 12'd1;
                end
            end

            // ---- a start that $4015 asked for ---------------------
            if (d_start != 3'd0) begin
                d_start <= d_start - 3'd1;
                if (d_start == 3'd1) begin
                    if (d_bytes == 12'd0) begin
                        d_bytes <= d_len_full;
                        d_addr  <= d_addr_full;
                        if (!d_full && !(d_byte_end && d_full)) d_req <= 1'b1;
                    end
                end
            end

            // ---- the registers ----------------------------------
            if (wr && (addr == 5'h10)) begin
                d_irq_en <= din[7];
                d_loop   <= din[6];
                d_rate   <= din[3:0];
                if (!din[7]) d_flag <= 1'b0;
            end
            if (wr && (addr == 5'h11)) d_level     <= din[6:0];
            if (wr && (addr == 5'h12)) d_addr_load <= din;
            if (wr && (addr == 5'h13)) d_len_load  <= din;
            if (wr && (addr == 5'h15)) begin
                d_flag <= 1'b0;
                if (din[4]) begin
                    // The first attempt to stop the processor is on the
                    // get cycle of the second sound-clock cycle after
                    // this one.
                    d_start <= put_r ? 3'd2 : 3'd3;
                end else begin
                    // Stopping empties the count of bytes left. A
                    // fetch already asked for is not taken back.
                    d_bytes <= 12'd0;
                    d_start <= 3'd0;
                end
            end
        end
    end

    // -----------------------------------------------------------------
    // The frame counter's state, the enables and the sound clock
    // -----------------------------------------------------------------
    assign ss_o[SS_FRAME +: SS_FRAME_W] =
        {put_r, en_r, fc, fc_mode5, fc_inhibit, fc_delay, frame_flag, clr_pend};

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            put_r      <= 1'b0;
            en_r       <= 4'd0;
            fc         <= 16'd0;
            fc_mode5   <= 1'b0;
            fc_inhibit <= 1'b0;
            fc_delay   <= 3'd0;
            frame_flag <= 1'b0;
            clr_pend   <= 1'b0;
        end else if (ss_we) begin
            {put_r, en_r, fc, fc_mode5, fc_inhibit, fc_delay, frame_flag, clr_pend}
                <= ss_i[SS_FRAME +: SS_FRAME_W];
        end else if (ce) begin
            put_r <= ~put_r;

            if (fc_reset_now || fc_wrap) fc <= 16'd0;
            else                         fc <= fc + 16'd1;
            if (fc_delay != 3'd0) fc_delay <= fc_delay - 3'd1;

            // A read's clear lands at the end of a put cycle, and the
            // counter's own sets come after it so that they win.
            if (rd && (addr == 5'h15)) clr_pend <= 1'b1;
            if (put_r && (clr_pend || (rd && (addr == 5'h15)))) begin
                frame_flag <= 1'b0;
                clr_pend   <= 1'b0;
            end
            if (!fc_mode5) begin
                if ((fc == FC_IRQ) || (fc == FC_H4)) frame_flag <= 1'b1;
                if (fc == FC_END4)                   frame_flag <= ~fc_inhibit;
            end

            if (wr && (addr == 5'h15)) en_r <= din[3:0];
            if (wr && (addr == 5'h17)) begin
                fc_mode5   <= din[7];
                fc_inhibit <= din[6];
                // Counted so that the count is zero in the third
                // cycle after a write on a put cycle and the fourth
                // after one on a get cycle.
                fc_delay   <= put_r ? 3'd2 : 3'd3;
                if (din[6]) frame_flag <= 1'b0;
            end
        end
    end

    assign irq  = (frame_flag & ~fc_inhibit) | d_flag;
    assign dout = {d_flag, frame_flag, 1'b0, (d_bytes != 12'd0),
                   (n_length != 8'd0), (t_length != 8'd0), p_len_nz};

    // -----------------------------------------------------------------
    // The mix: a weighted sum, which the part's is not.
    // -----------------------------------------------------------------
    //
    // The weights are written as the shifts they are — 96 = 64 + 32,
    // 109 = 64 + 32 + 8 + 4 + 1, 63 = 64 - 1, 43 = 32 + 8 + 2 + 1 — so
    // that no tool reaches for a multiplier to scale a four-bit number.
    wire [13:0] mix_p = {9'd0, {1'b0, p_out[3:0]} + {1'b0, p_out[7:4]}};
    wire [13:0] mix_t = {10'd0, t_out};
    wire [13:0] mix_n = {10'd0, n_out};
    wire [13:0] mix_d = {7'd0, d_level};
    wire [13:0] mix_sum = (mix_p << 6) + (mix_p << 5)
                        + (mix_t << 6) + (mix_t << 5) + (mix_t << 3) + (mix_t << 2) + mix_t
                        + (mix_n << 6) - mix_n
                        + (mix_d << 5) + (mix_d << 3) + (mix_d << 1) + mix_d;
    assign pcm = {mix_sum, 2'b00};
endmodule
