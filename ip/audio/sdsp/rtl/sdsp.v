// sdsp — the Super Nintendo's S-DSP: eight voices of BRR samples through
// Gaussian interpolation and an envelope, mixed to sixteen-bit stereo.
//
// Where it comes from
//   Fullsnes ("SNES APU DSP BRR Samples", "... BRR Pitch", "... ADSR/Gain
//   Envelope", "... Volume Registers", "... Control Registers") for the
//   formulas, and the SNESdev wiki's "DSP envelopes" for the shared rate
//   counter, both read while this was written. No emulator's source and
//   no other core's was read. **There is no independent data to hold it
//   to**: what `tests/ip_sdsp.rs` compares it with, sample for sample, is
//   `tools/sdsp_model.py`, the same reading written a second time in
//   Python. `README.md` says what that does and does not prove.
//
// What is built, and what is not
//   Built: BRR decoding with its four filters, the pitch counter, the
//   four-point Gaussian interpolation, the envelope in ADSR and in all
//   five GAIN forms, noise, pitch modulation, key on and key off, the
//   end flags, per-voice and master volume, mute and soft reset.
//   **Not built: the echo.** Its registers ($0D, $2C, $3C, $4D, $6D, $7D
//   and the eight at $xF) can be written and read back and do nothing;
//   the echo buffer in sound RAM is neither read nor written.
//
// One sample
//   `tick` asks for one stereo sample; `audio_valid` pulses when it is
//   on `audio_l` and `audio_r`. In between the block works through the
//   eight voices in order on a small state machine, one memory or
//   register access a clock, a few hundred clocks in all. **The part's
//   own schedule — which of its 32 steps reads which register — is not
//   reproduced**: every register is read when its voice is reached, and a
//   write that lands while a sample is being worked out is seen by the
//   voices not yet reached. A program can observe that difference only
//   by writing a register within one sample of when the part reads it.
//
// The rules, each as the model has it. *Quoted* means it is the
// documentation's formula; *chosen* means the documentation does not
// decide it and this is a reading.
//
//   The rate counter (quoted, the wiki). A counter goes 0, $77FF, $77FE
//   ... 1, 0, one step a sample. A five-bit rate R has a period
//   (2048, 1536, 1280, 1024 ... 5, 4, 3, 2, 1; rate 0 never) and an
//   offset by R modulo 3 (536, 0, 1040); a step is due when counter plus
//   offset is a multiple of the period. Here the periods are taken apart
//   — a power of two times one, three or five — so that no division is
//   built: the counter's low bits and its residues modulo three and
//   five. `sdsp_model.py selftest` compares the two forms over every
//   rate and count.
//
//   Key on and key off (quoted) are looked at on every second sample. A
//   write to KON replaces what was pending. A voice keyed on is silent
//   for five samples, during which nothing is decoded and its envelope
//   stays at zero; then it plays from the start address of its
//   directory entry. Key off, and bit 7 of FLG on every sample, put the
//   voice into release; bit 7 also zeroes the envelope.
//
//   BRR (quoted). Nine-byte blocks: a header of shift, filter, and the
//   loop and end bits, then sixteen nibbles. A nibble is shifted left by
//   the shift and right by one; shifts 13 to 15 give -2048 for a
//   negative nibble and 0 otherwise. Filters 1 to 3 add the documented
//   combinations of the two samples before, the sum is clamped to
//   sixteen bits and then *wraps* to fifteen. A block whose header has
//   the end bit sets the voice's bit of ENDX **when it is started**; if
//   the loop bit is clear it also puts the voice into release with a
//   zero envelope. After an end block comes the directory's loop
//   address. Decoding goes on whatever the envelope is doing.
//
//   When the directory is read (chosen): at the moment a block is
//   fetched, not at the key on.
//
//   Position (quoted). Twelve fraction bits. Each sample adds the pitch,
//   fourteen bits; the whole part of the sum is how many more samples
//   are decoded before the next output — at most four.
//
//   Pitch modulation (quoted, with one choice). The step is the pitch
//   times (the previous voice's output this sample >> 4, plus $400),
//   >> 10. Fullsnes notes that it is cropped "somewhere" to the fastest
//   pitch and does not say where: here the step is limited to $3FFF.
//
//   Interpolation (quoted). The four newest samples, weighted by table
//   entries 255-i, 511-i, 256+i and i, where i is the top eight bits of
//   the fraction. Each product is shifted right ten; the second and
//   third additions wrap at sixteen bits and the fourth saturates; the
//   result is halved. The table is `sdsp_gauss`.
//
//   Noise (quoted). Fifteen bits, starting at $4000, stepped at the rate
//   in FLG: shifted right with bit 0 exclusive-or bit 1 entering at the
//   top. A voice with its NON bit set outputs it in place of its sample.
//
//   Envelope (quoted). Eleven bits. The voice's output is sample times
//   envelope >> 11, and ENVX and OUTX are written each sample. Release
//   takes 8 off every sample. Otherwise, at the rate of the phase:
//   attack adds 32, or 1024 at rate 31; decay and sustain take off
//   ((envelope - 1) >> 8) + 1. Attack becomes decay at $7E0 and above;
//   decay becomes sustain at or below (sustain level + 1) * $100. With
//   ADSR off, GAIN below $80 sets the envelope to sixteen times itself
//   at once, and above it steps at its low five bits: down 32, down
//   exponentially, up 32, or up 32 below $600 and 8 from there. Always
//   limited to 0 and $7FF. The phase is tracked in GAIN mode too, with
//   the boundary taken from GAIN's top three bits, as Fullsnes says the
//   part does.
//
//   Mixing (quoted). Each voice's output times its volume >> 6 into a
//   left and a right sum that saturate at sixteen bits after every
//   voice; each sum times the master volume >> 7, saturated; zero when
//   FLG bit 6 mutes. **The last inversion Fullsnes lists is the
//   console's amplifier, not this part, and is not applied.**
//
// The ports
//   `mem_*` is a byte-wide master on the sound RAM: `mem_rd` with
//   `mem_addr` in one clock, the byte on `mem_rdata` in the next.
//   `reg_*` is the processor's side of the 128 registers: `reg_wr` with
//   `reg_addr` and `reg_wdata` for one clock writes; `reg_rd` for one
//   clock reads, and `reg_rdata` holds the byte from two clocks later
//   until the next read. `stall` high for a clock keeps the block off
//   the memory in that clock; it is how `snes_apu` shares the one RAM
//   with the processor. The block also holds itself in any clock with
//   `reg_rd` or `reg_wr`.
//
//   `overrun` goes high, and stays, if a `tick` arrives before the
//   sample before it is finished: the samples are then wrong, and the
//   clock is too slow for the rate asked of it.
module sdsp (
    input  wire        clk,
    input  wire        rst_n,

    input  wire        tick,
    input  wire        stall,

    output reg  [15:0] mem_addr,
    output reg         mem_rd,
    input  wire [7:0]  mem_rdata,

    input  wire [6:0]  reg_addr,
    input  wire [7:0]  reg_wdata,
    input  wire        reg_wr,
    input  wire        reg_rd,
    output reg  [7:0]  reg_rdata,

    output reg         audio_valid,
    output reg  [15:0] audio_l,
    output reg  [15:0] audio_r,

    output wire        busy,
    output reg         overrun
);
    // -----------------------------------------------------------------
    // States. One state is one clock in which the block is not held.
    // -----------------------------------------------------------------
    localparam [5:0] S_IDLE  = 6'd0;
    localparam [5:0] S_BEGIN = 6'd1;   // the counter, the key on poll
    localparam [5:0] S_NOISE = 6'd2;
    localparam [5:0] S_VLOAD = 6'd3;   // the voice's state out of its memory
    localparam [5:0] S_RI    = 6'd4;   // ask for one of the voice's registers
    localparam [5:0] S_RC    = 6'd5;   // and take it
    localparam [5:0] S_KON   = 6'd6;
    localparam [5:0] S_KOFF  = 6'd7;
    localparam [5:0] S_KD    = 6'd8;   // the silence after a key on
    localparam [5:0] S_DCHK  = 6'd9;   // another sample to decode?
    localparam [5:0] S_DIR0  = 6'd10;  // the directory entry, low byte
    localparam [5:0] S_DIR1  = 6'd11;
    localparam [5:0] S_DIR2  = 6'd12;
    localparam [5:0] S_HI    = 6'd13;  // the block's header
    localparam [5:0] S_HC    = 6'd14;
    localparam [5:0] S_NIB   = 6'd15;  // a byte of two nibbles
    localparam [5:0] S_NC    = 6'd16;
    localparam [5:0] S_F0    = 6'd17;  // the filter's terms
    localparam [5:0] S_F1    = 6'd18;  // their sum, into the taps
    localparam [5:0] S_GA    = 6'd19;  // a table entry
    localparam [5:0] S_GB    = 6'd20;  // times a tap
    localparam [5:0] S_GC    = 6'd21;
    localparam [5:0] S_GD    = 6'd22;  // added
    localparam [5:0] S_GE    = 6'd23;  // the sample, or noise, times the envelope
    localparam [5:0] S_GF    = 6'd24;
    localparam [5:0] S_GG    = 6'd25;
    localparam [5:0] S_WENV  = 6'd26;  // ENVX
    localparam [5:0] S_WOUT  = 6'd27;  // OUTX
    localparam [5:0] S_ENV   = 6'd28;  // the envelope's step
    localparam [5:0] S_ENV2  = 6'd29;  // decay to sustain
    localparam [5:0] S_MS    = 6'd30;  // times a volume
    localparam [5:0] S_MM    = 6'd31;
    localparam [5:0] S_MA    = 6'd32;  // into the mix
    localparam [5:0] S_PS    = 6'd33;  // the pitch, modulated or not
    localparam [5:0] S_PM    = 6'd34;
    localparam [5:0] S_PA    = 6'd35;
    localparam [5:0] S_PF    = 6'd36;  // the position moves on
    localparam [5:0] S_SAVE  = 6'd37;
    localparam [5:0] S_FS    = 6'd38;  // a channel times the master volume
    localparam [5:0] S_FM    = 6'd39;
    localparam [5:0] S_FA    = 6'd40;

    localparam [1:0] E_ATTACK  = 2'd0;
    localparam [1:0] E_DECAY   = 2'd1;
    localparam [1:0] E_SUSTAIN = 2'd2;
    localparam [1:0] E_RELEASE = 2'd3;

    reg [5:0] st;
    wire go = ~stall & ~reg_rd & ~reg_wr;
    assign busy = (st != S_IDLE);

    // -----------------------------------------------------------------
    // The registers a program writes that every sample needs: copies,
    // beside the 128-byte array it reads them back from.
    // -----------------------------------------------------------------
    reg [7:0] mvoll;
    reg [7:0] mvolr;
    reg [7:0] flg;
    reg [7:0] koff;
    reg [7:0] kon_pend;   // written and not yet looked at
    reg [7:0] pmon;
    reg [7:0] non;
    reg [7:0] eon;
    reg [7:0] dir;
    reg [7:0] endx;

    // The 128 registers. One read a clock, the processor's first.
    reg  [7:0] regs [0:127];
    reg  [7:0] regs_q;
    reg  [6:0] e_raddr;   // the address the state machine reads
    reg        e_rreq;
    reg  [6:0] e_waddr;
    reg  [7:0] e_wdata;
    reg        e_wreq;
    wire [6:0] rr_addr = reg_rd ? reg_addr : e_raddr;
    wire       rw_en   = reg_wr | (go & e_wreq);
    wire [6:0] rw_addr = reg_wr ? reg_addr : e_waddr;
    wire [7:0] rw_data = reg_wr ? reg_wdata : e_wdata;
    always @(posedge clk) begin
        if (rw_en) regs[rw_addr] <= rw_data;
        regs_q <= regs[rr_addr];
    end

    // What a read returned is taken the clock after it was asked for,
    // whoever asks next: the state machine may be held for a while.
    reg       e_rpend;
    reg [7:0] e_rhold;
    wire [7:0] e_rdata = e_rpend ? regs_q : e_rhold;
    reg       m_pend;
    reg [7:0] m_hold;
    wire [7:0] m_data = m_pend ? mem_rdata : m_hold;
    reg       c_pend;
    reg       c_endx;

    // -----------------------------------------------------------------
    // The voice being worked on, and the eight voices' memory.
    // -----------------------------------------------------------------
    reg [2:0]  v;
    reg [7:0]  v_init;    // the voice has state in the memory
    reg [15:0] w_addr;    // the block being decoded
    reg [4:0]  w_cnt;     // nibbles of it decoded: 16 is all
    reg [7:0]  w_hdr;
    reg [7:0]  w_byte;
    reg [11:0] w_frac;
    reg [2:0]  w_need;    // samples to decode before the next output
    reg signed [14:0] t0; // the four newest samples, oldest first
    reg signed [14:0] t1;
    reg signed [14:0] t2;
    reg signed [14:0] t3;
    reg [10:0] w_env;
    reg [1:0]  w_est;
    reg [2:0]  w_kd;
    reg        w_first;   // the next block is the directory's start

    reg [128:0] vst [0:7];
    reg [128:0] vst_q;
    reg        vst_we;
    always @(posedge clk) begin
        if (vst_we) vst[v] <= {w_addr, w_cnt, w_hdr, w_byte, w_frac, w_need,
                               t0, t1, t2, t3, w_env, w_est, w_kd, w_first};
        vst_q <= vst[v];
    end

    // The voice's eight registers.
    reg [7:0]  r_voll;
    reg [7:0]  r_volr;
    reg [13:0] r_pitch;
    reg [7:0]  r_srcn;
    reg [7:0]  r_adsr1;
    reg [7:0]  r_adsr2;
    reg [7:0]  r_gain;
    reg [2:0]  ridx;

    // -----------------------------------------------------------------
    // The sample's own state.
    // -----------------------------------------------------------------
    reg        tick_pend;
    reg        poll;
    reg [7:0]  kon_now;
    reg [7:0]  koff_l;
    reg [14:0] cnt;       // the rate counter
    reg [1:0]  cnt3;      // and its residues modulo three
    reg [2:0]  cnt5;      // and five
    reg [14:0] lfsr;

    reg signed [15:0] main_l;
    reg signed [15:0] main_r;
    reg signed [14:0] out_e;     // the voice's output, envelope applied
    reg signed [14:0] prev_out;  // and the voice before's
    reg signed [15:0] acc;
    reg [13:0] step;
    reg [7:0]  tmp;
    reg [1:0]  k;
    reg        lr;
    reg        doff;      // the directory's loop entry, not its start
    reg        skip;

    // -----------------------------------------------------------------
    // When a step at a five-bit rate is due.
    // -----------------------------------------------------------------
    // One rate is asked about at a time: the noise generator's, or the
    // envelope's (`e_rate`, below).
    reg  [4:0] e_rate;
    wire [4:0] q_rate = (st == S_NOISE) ? flg[4:0] : e_rate;

    // A rate as its place in the table: its row, rate / 3, and its
    // kind, rate % 3.
    reg [3:0] q_row;
    reg [1:0] q_kind;
    always @* begin
        case (q_rate)
            5'd0:  begin q_row = 4'd0; q_kind = 2'd0; end
            5'd1:  begin q_row = 4'd0; q_kind = 2'd1; end
            5'd2:  begin q_row = 4'd0; q_kind = 2'd2; end
            5'd3:  begin q_row = 4'd1; q_kind = 2'd0; end
            5'd4:  begin q_row = 4'd1; q_kind = 2'd1; end
            5'd5:  begin q_row = 4'd1; q_kind = 2'd2; end
            5'd6:  begin q_row = 4'd2; q_kind = 2'd0; end
            5'd7:  begin q_row = 4'd2; q_kind = 2'd1; end
            5'd8:  begin q_row = 4'd2; q_kind = 2'd2; end
            5'd9:  begin q_row = 4'd3; q_kind = 2'd0; end
            5'd10: begin q_row = 4'd3; q_kind = 2'd1; end
            5'd11: begin q_row = 4'd3; q_kind = 2'd2; end
            5'd12: begin q_row = 4'd4; q_kind = 2'd0; end
            5'd13: begin q_row = 4'd4; q_kind = 2'd1; end
            5'd14: begin q_row = 4'd4; q_kind = 2'd2; end
            5'd15: begin q_row = 4'd5; q_kind = 2'd0; end
            5'd16: begin q_row = 4'd5; q_kind = 2'd1; end
            5'd17: begin q_row = 4'd5; q_kind = 2'd2; end
            5'd18: begin q_row = 4'd6; q_kind = 2'd0; end
            5'd19: begin q_row = 4'd6; q_kind = 2'd1; end
            5'd20: begin q_row = 4'd6; q_kind = 2'd2; end
            5'd21: begin q_row = 4'd7; q_kind = 2'd0; end
            5'd22: begin q_row = 4'd7; q_kind = 2'd1; end
            5'd23: begin q_row = 4'd7; q_kind = 2'd2; end
            5'd24: begin q_row = 4'd8; q_kind = 2'd0; end
            5'd25: begin q_row = 4'd8; q_kind = 2'd1; end
            5'd26: begin q_row = 4'd8; q_kind = 2'd2; end
            5'd27: begin q_row = 4'd9; q_kind = 2'd0; end
            5'd28: begin q_row = 4'd9; q_kind = 2'd1; end
            5'd29: begin q_row = 4'd9; q_kind = 2'd2; end
            5'd30: begin q_row = 4'd10; q_kind = 2'd0; end
            default: begin q_row = 4'd10; q_kind = 2'd1; end
        endcase
    end

    // The period is a power of two times one, three or five; the power
    // is this many low bits that have to be zero.
    wire [3:0]  q_bits = (q_kind == 2'd1) ? (4'd11 - q_row) : (4'd9 - q_row);
    wire [11:0] q_keep = ~(12'hFFF << q_bits);
    wire [11:0] cnt_p16 = cnt[11:0] + 12'h010;   // low bits of counter + 1040
    wire [11:0] cnt_p24 = cnt[11:0] + 12'h018;   // and of counter + 536
    wire [11:0] q_low = (q_kind == 2'd1) ? cnt[11:0]
                      : (q_kind == 2'd2) ? cnt_p16 : cnt_p24;
    wire        q_lowz = ((q_low & q_keep) == 12'h000);
    wire        q_res  = (q_kind == 2'd1) ? 1'b1
                       : (q_kind == 2'd2) ? (cnt3 == 2'd1) : (cnt5 == 3'd4);
    wire        fires  = (q_rate == 5'd0) ? 1'b0
                       : (q_rate == 5'd31) ? 1'b1
                       : (q_rate == 5'd30) ? ~cnt[0]
                       : (q_lowz & q_res);

    // -----------------------------------------------------------------
    // BRR: one nibble through the header's shift and filter.
    // -----------------------------------------------------------------
    wire [3:0] nib_u = w_cnt[0] ? w_byte[3:0] : w_byte[7:4];
    wire signed [16:0] nib_s = {{13{nib_u[3]}}, nib_u};
    wire [3:0] brr_shift = w_hdr[7:4];
    wire signed [16:0] nib_sh = nib_s <<< brr_shift;
    wire signed [20:0] brr_s = (brr_shift > 4'd12)
                             ? (nib_u[3] ? -21'sd2048 : 21'sd0)
                             : {{5{nib_sh[16]}}, nib_sh[16:1]};
    wire signed [20:0] old   = {{6{t3[14]}}, t3};
    wire signed [20:0] older = {{6{t2[14]}}, t2};
    wire signed [20:0] old_n   = -old;
    wire signed [20:0] old_n3  = -(old + (old <<< 1));
    wire signed [20:0] old_n13 = -(old + (old <<< 2) + (old <<< 3));
    wire signed [20:0] older_3 = older + (older <<< 1);
    reg  signed [20:0] f_p1;
    reg  signed [20:0] f_p2;
    always @* begin
        case (w_hdr[3:2])
            2'd0: begin f_p1 = 21'sd0; f_p2 = 21'sd0; end
            2'd1: begin f_p1 = old + (old_n >>> 4); f_p2 = 21'sd0; end
            2'd2: begin
                f_p1 = (old <<< 1) + (old_n3 >>> 5);
                f_p2 = (older >>> 4) - older;
            end
            default: begin
                f_p1 = (old <<< 1) + (old_n13 >>> 6);
                f_p2 = (older_3 >>> 4) - older;
            end
        endcase
    end
    reg signed [20:0] fs;
    reg signed [20:0] fp1;
    reg signed [20:0] fp2;
    wire signed [20:0] f_sum = fs + fp1 + fp2;
    // Clamped to sixteen bits, and then the low fifteen: it wraps.
    wire [14:0] f_new = (f_sum > 21'sd32767) ? 15'h7FFF
                      : (f_sum < -21'sd32768) ? 15'h0000
                      : f_sum[14:0];

    // -----------------------------------------------------------------
    // The Gaussian table, and the one multiplier.
    // -----------------------------------------------------------------
    wire [7:0] gi = w_frac[11:4];
    reg  [8:0] g_addr;
    always @* begin
        case (k)
            2'd0: g_addr = {1'b0, ~gi};   // 255 - i
            2'd1: g_addr = {1'b1, ~gi};   // 511 - i
            2'd2: g_addr = {1'b1, gi};    // 256 + i
            default: g_addr = {1'b0, gi};
        endcase
    end
    wire [10:0] g_q;
    sdsp_gauss u_gauss (.clk(clk), .addr(g_addr), .data(g_q));

    reg signed [14:0] tap_k;
    always @* begin
        case (k)
            2'd0: tap_k = t0;
            2'd1: tap_k = t1;
            2'd2: tap_k = t2;
            default: tap_k = t3;
        endcase
    end

    reg signed [16:0] mul_a;
    reg signed [12:0] mul_b;
    reg signed [29:0] prod;

    // A product shifted and added to a sixteen-bit sum: wrapped, and
    // saturated.
    wire signed [19:0] g_term = prod >>> 10;
    wire signed [19:0] g_sum  = {{4{acc[15]}}, acc} + g_term;
    wire signed [15:0] g_sat  = (g_sum > 20'sd32767) ? 16'sh7FFF
                              : (g_sum < -20'sd32768) ? 16'sh8000 : g_sum[15:0];

    wire signed [14:0] smp = non[v] ? lfsr : acc[15:1];

    wire signed [29:0] mix_term = prod >>> 6;
    wire signed [29:0] mix_cur  = lr ? {{14{main_r[15]}}, main_r} : {{14{main_l[15]}}, main_l};
    wire signed [29:0] mix_sum  = mix_cur + mix_term;
    wire signed [15:0] mix_sat  = (mix_sum > 30'sd32767) ? 16'sh7FFF
                                : (mix_sum < -30'sd32768) ? 16'sh8000 : mix_sum[15:0];

    wire signed [29:0] fin_term = prod >>> 7;
    wire signed [15:0] fin_sat  = (fin_term > 30'sd32767) ? 16'sh7FFF
                                : (fin_term < -30'sd32768) ? 16'sh8000 : fin_term[15:0];

    // Pitch modulation: the voice before, as a factor of 0 to 2047.
    wire signed [14:0] pm_sh = prev_out >>> 4;
    wire [11:0] pm_factor = pm_sh[11:0] + 12'h400;
    wire [19:0] pm_step = prod[29:10];

    // -----------------------------------------------------------------
    // The envelope's step.
    // -----------------------------------------------------------------
    wire        adsr_on = r_adsr1[7];
    wire [10:0] env_m1  = w_env - 11'd1;
    wire [3:0]  exp_dec = (w_env == 11'd0) ? 4'd0 : ({1'b0, env_m1[10:8]} + 4'd1);
    wire signed [12:0] env_s   = {2'b00, w_env};
    wire signed [12:0] env_exp = env_s - {9'd0, exp_dec};
    reg         e_always;
    reg  signed [12:0] e_new;
    always @* begin
        e_always = 1'b0;
        e_rate   = 5'd0;
        e_new    = env_s;
        if (adsr_on) begin
            case (w_est)
                E_ATTACK: begin
                    e_rate = {r_adsr1[3:0], 1'b1};
                    e_new  = env_s + ((r_adsr1[3:0] == 4'hF) ? 13'sd1024 : 13'sd32);
                end
                E_DECAY: begin
                    e_rate = {1'b1, r_adsr1[6:4], 1'b0};
                    e_new  = env_exp;
                end
                default: begin
                    e_rate = r_adsr2[4:0];
                    e_new  = env_exp;
                end
            endcase
        end else if (~r_gain[7]) begin
            e_always = 1'b1;
            e_new    = {2'b00, r_gain[6:0], 4'h0};
        end else begin
            e_rate = r_gain[4:0];
            case (r_gain[6:5])
                2'd0: e_new = env_s - 13'sd32;
                2'd1: e_new = env_exp;
                2'd2: e_new = env_s + 13'sd32;
                default: e_new = env_s + ((w_env < 11'h600) ? 13'sd32 : 13'sd8);
            endcase
        end
    end
    wire [10:0] e_lim = (e_new < 13'sd0) ? 11'h000
                      : (e_new > 13'sd2047) ? 11'h7FF : e_new[10:0];
    wire        e_due = e_always | fires;
    wire [2:0]  e_bound = adsr_on ? r_adsr2[7:5] : r_gain[7:5];
    wire [3:0]  e_bound1 = {1'b0, e_bound} + 4'd1;

    // The directory entry of the voice's source.
    wire [15:0] dir_entry = {dir, 8'h00} + {6'd0, r_srcn, 2'b00};

    wire [14:0] pos_sum = {3'b000, w_frac} + {1'b0, step};

    // -----------------------------------------------------------------
    // What the state machine asks of the memory and of the registers in
    // this clock. Functions of state only.
    // -----------------------------------------------------------------
    always @* begin
        mem_addr = w_addr;
        mem_rd   = 1'b0;
        e_raddr  = {v, 1'b0, ridx};
        e_rreq   = 1'b0;
        e_waddr  = {v, 4'h8};
        e_wdata  = {1'b0, w_env[10:4]};
        e_wreq   = 1'b0;
        vst_we   = 1'b0;
        case (st)
            S_RI: e_rreq = 1'b1;
            S_DIR0: begin
                mem_addr = dir_entry + {14'd0, doff, 1'b0};
                mem_rd   = go;
            end
            S_DIR1: begin
                mem_addr = dir_entry + {14'd0, doff, 1'b1};
                mem_rd   = go;
            end
            S_HI: mem_rd = go;
            S_NIB: begin
                mem_addr = w_addr + 16'd1 + {13'd0, w_cnt[3:1]};
                mem_rd   = go & ~w_cnt[0];
            end
            S_WENV: e_wreq = 1'b1;
            S_WOUT: begin
                e_waddr = {v, 4'h9};
                e_wdata = out_e[14:7];
                e_wreq  = 1'b1;
            end
            S_SAVE: vst_we = go;
            default: ;
        endcase
    end

    // -----------------------------------------------------------------
    // The clock.
    // -----------------------------------------------------------------
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            st        <= S_IDLE;
            mvoll     <= 8'h00;
            mvolr     <= 8'h00;
            flg       <= 8'hE0;
            koff      <= 8'h00;
            kon_pend  <= 8'h00;
            pmon      <= 8'h00;
            non       <= 8'h00;
            eon       <= 8'h00;
            dir       <= 8'h00;
            endx      <= 8'h00;
            e_rpend   <= 1'b0;
            e_rhold   <= 8'h00;
            m_pend    <= 1'b0;
            m_hold    <= 8'h00;
            c_pend    <= 1'b0;
            c_endx    <= 1'b0;
            reg_rdata <= 8'h00;
            v         <= 3'd0;
            v_init    <= 8'h00;
            w_addr    <= 16'h0000;
            w_cnt     <= 5'd0;
            w_hdr     <= 8'h00;
            w_byte    <= 8'h00;
            w_frac    <= 12'h000;
            w_need    <= 3'd0;
            t0        <= 15'sd0;
            t1        <= 15'sd0;
            t2        <= 15'sd0;
            t3        <= 15'sd0;
            w_env     <= 11'h000;
            w_est     <= E_RELEASE;
            w_kd      <= 3'd0;
            w_first   <= 1'b0;
            r_voll    <= 8'h00;
            r_volr    <= 8'h00;
            r_pitch   <= 14'h0000;
            r_srcn    <= 8'h00;
            r_adsr1   <= 8'h00;
            r_adsr2   <= 8'h00;
            r_gain    <= 8'h00;
            ridx      <= 3'd0;
            tick_pend <= 1'b0;
            poll      <= 1'b0;
            kon_now   <= 8'h00;
            koff_l    <= 8'h00;
            cnt       <= 15'd0;
            cnt3      <= 2'd0;
            cnt5      <= 3'd0;
            lfsr      <= 15'h4000;
            main_l    <= 16'sd0;
            main_r    <= 16'sd0;
            out_e     <= 15'sd0;
            prev_out  <= 15'sd0;
            acc       <= 16'sd0;
            step      <= 14'h0000;
            tmp       <= 8'h00;
            k         <= 2'd0;
            lr        <= 1'b0;
            doff      <= 1'b0;
            skip      <= 1'b0;
            fs        <= 21'sd0;
            fp1       <= 21'sd0;
            fp2       <= 21'sd0;
            mul_a     <= 17'sd0;
            mul_b     <= 13'sd0;
            prod      <= 30'sd0;
            audio_valid <= 1'b0;
            audio_l   <= 16'h0000;
            audio_r   <= 16'h0000;
            overrun   <= 1'b0;
        end else begin
            audio_valid <= 1'b0;

            // A sample is asked for.
            if (tick) begin
                if (tick_pend | (st != S_IDLE)) overrun <= 1'b1;
                tick_pend <= 1'b1;
            end

            // Reads come back the clock after they were asked for.
            e_rpend <= go & e_rreq;
            if (e_rpend) e_rhold <= regs_q;
            m_pend <= mem_rd;
            if (m_pend) m_hold <= mem_rdata;
            c_pend <= reg_rd;
            c_endx <= (reg_addr == 7'h7C);
            if (c_pend) reg_rdata <= c_endx ? endx : regs_q;

            // The processor writes a register.
            if (reg_wr) begin
                case (reg_addr)
                    7'h0C: mvoll <= reg_wdata;
                    7'h1C: mvolr <= reg_wdata;
                    7'h4C: kon_pend <= reg_wdata;
                    7'h5C: koff <= reg_wdata;
                    7'h6C: flg <= reg_wdata;
                    7'h7C: endx <= 8'h00;
                    7'h2D: pmon <= reg_wdata;
                    7'h3D: non <= reg_wdata;
                    7'h4D: eon <= reg_wdata;
                    7'h5D: dir <= reg_wdata;
                    default: ;
                endcase
            end

            if (go) begin
                case (st)
                    S_IDLE: begin
                        if (tick_pend) begin
                            tick_pend <= tick;
                            st <= S_BEGIN;
                        end
                    end
                    S_BEGIN: begin
                        if (cnt == 15'd0) begin
                            cnt  <= 15'h77FF;
                            cnt3 <= 2'd2;
                            cnt5 <= 3'd4;
                        end else begin
                            cnt  <= cnt - 15'd1;
                            cnt3 <= (cnt3 == 2'd0) ? 2'd2 : (cnt3 - 2'd1);
                            cnt5 <= (cnt5 == 3'd0) ? 3'd4 : (cnt5 - 3'd1);
                        end
                        poll <= ~poll;
                        if (~poll) begin
                            kon_now  <= kon_pend;
                            kon_pend <= 8'h00;
                            koff_l   <= koff;
                        end else begin
                            kon_now <= 8'h00;
                        end
                        main_l   <= 16'sd0;
                        main_r   <= 16'sd0;
                        prev_out <= 15'sd0;
                        v        <= 3'd0;
                        st       <= S_NOISE;
                    end
                    S_NOISE: begin
                        if (fires) lfsr <= {lfsr[0] ^ lfsr[1], lfsr[14:1]};
                        st <= S_VLOAD;
                    end
                    S_VLOAD: begin
                        ridx <= 3'd0;
                        st   <= S_RI;
                    end
                    S_RI: st <= S_RC;
                    S_RC: begin
                        case (ridx)
                            3'd0: r_voll <= e_rdata;
                            3'd1: r_volr <= e_rdata;
                            3'd2: r_pitch[7:0] <= e_rdata;
                            3'd3: r_pitch[13:8] <= e_rdata[5:0];
                            3'd4: r_srcn <= e_rdata;
                            3'd5: r_adsr1 <= e_rdata;
                            3'd6: r_adsr2 <= e_rdata;
                            default: r_gain <= e_rdata;
                        endcase
                        if (ridx == 3'd0) begin
                            if (v_init[v]) begin
                                {w_addr, w_cnt, w_hdr, w_byte, w_frac, w_need,
                                 t0, t1, t2, t3, w_env, w_est, w_kd, w_first} <= vst_q;
                            end else begin
                                // A voice nothing has keyed on yet.
                                w_addr  <= 16'h0000;
                                w_cnt   <= 5'd16;
                                w_hdr   <= 8'h00;
                                w_byte  <= 8'h00;
                                w_frac  <= 12'h000;
                                w_need  <= 3'd4;
                                t0      <= 15'sd0;
                                t1      <= 15'sd0;
                                t2      <= 15'sd0;
                                t3      <= 15'sd0;
                                w_env   <= 11'h000;
                                w_est   <= E_RELEASE;
                                w_kd    <= 3'd0;
                                w_first <= 1'b1;
                            end
                            v_init[v] <= 1'b1;
                        end
                        ridx <= ridx + 3'd1;
                        st   <= (ridx == 3'd7) ? S_KON : S_RI;
                    end
                    S_KON: begin
                        if (kon_now[v]) begin
                            w_kd    <= 3'd5;
                            w_env   <= 11'h000;
                            w_est   <= E_ATTACK;
                            w_first <= 1'b1;
                            w_cnt   <= 5'd16;
                            w_frac  <= 12'h000;
                            w_need  <= 3'd4;
                            endx[v] <= 1'b0;
                        end
                        st <= S_KOFF;
                    end
                    S_KOFF: begin
                        if (flg[7] | koff_l[v]) begin
                            w_est <= E_RELEASE;
                            if (flg[7]) w_env <= 11'h000;
                        end
                        st <= S_KD;
                    end
                    S_KD: begin
                        if (w_kd != 3'd0) begin
                            w_kd  <= w_kd - 3'd1;
                            out_e <= 15'sd0;
                            skip  <= 1'b1;
                            st    <= S_WENV;
                        end else begin
                            skip <= 1'b0;
                            st   <= S_DCHK;
                        end
                    end
                    S_DCHK: begin
                        k <= 2'd0;
                        if (w_need == 3'd0) st <= S_GA;
                        else if (w_first) begin
                            doff <= 1'b0;
                            st   <= S_DIR0;
                        end else if (w_cnt == 5'd16) begin
                            if (w_hdr[0]) begin
                                doff <= 1'b1;
                                st   <= S_DIR0;
                            end else begin
                                w_addr <= w_addr + 16'd9;
                                st     <= S_HI;
                            end
                        end else st <= S_NIB;
                    end
                    S_DIR0: st <= S_DIR1;
                    S_DIR1: begin
                        tmp <= m_data;
                        st  <= S_DIR2;
                    end
                    S_DIR2: begin
                        w_addr <= {m_data, tmp};
                        st     <= S_HI;
                    end
                    S_HI: st <= S_HC;
                    S_HC: begin
                        w_hdr   <= m_data;
                        w_cnt   <= 5'd0;
                        w_first <= 1'b0;
                        if (m_data[0]) begin
                            endx[v] <= 1'b1;
                            if (~m_data[1]) begin
                                w_est <= E_RELEASE;
                                w_env <= 11'h000;
                            end
                        end
                        st <= S_NIB;
                    end
                    S_NIB: st <= w_cnt[0] ? S_F0 : S_NC;
                    S_NC: begin
                        w_byte <= m_data;
                        st     <= S_F0;
                    end
                    S_F0: begin
                        fs  <= brr_s;
                        fp1 <= f_p1;
                        fp2 <= f_p2;
                        st  <= S_F1;
                    end
                    S_F1: begin
                        t0     <= t1;
                        t1     <= t2;
                        t2     <= t3;
                        t3     <= f_new;
                        w_cnt  <= w_cnt + 5'd1;
                        w_need <= w_need - 3'd1;
                        st     <= S_DCHK;
                    end
                    // The table's entry is registered at the end of this
                    // state, from an address that is a function of `k`.
                    S_GA: st <= S_GB;
                    S_GB: begin
                        mul_a <= {{2{tap_k[14]}}, tap_k};
                        mul_b <= {2'b00, g_q};
                        st    <= S_GC;
                    end
                    S_GC: begin
                        prod <= mul_a * mul_b;
                        st   <= S_GD;
                    end
                    S_GD: begin
                        if (k == 2'd0) acc <= g_term[15:0];
                        else if (k == 2'd3) acc <= g_sat;
                        else acc <= g_sum[15:0];
                        k  <= k + 2'd1;
                        st <= (k == 2'd3) ? S_GE : S_GA;
                    end
                    S_GE: begin
                        mul_a <= {{2{smp[14]}}, smp};
                        mul_b <= {2'b00, w_env};
                        st    <= S_GF;
                    end
                    S_GF: begin
                        prod <= mul_a * mul_b;
                        st   <= S_GG;
                    end
                    S_GG: begin
                        out_e <= prod[25:11];
                        st    <= S_WENV;
                    end
                    S_WENV: st <= S_WOUT;
                    S_WOUT: st <= skip ? S_SAVE : S_ENV;
                    S_ENV: begin
                        if (w_est == E_RELEASE) begin
                            w_env <= (w_env < 11'd8) ? 11'd0 : (w_env - 11'd8);
                        end else if (e_due) begin
                            w_env <= e_lim;
                            if (w_est == E_ATTACK && e_lim >= 11'h7E0) w_est <= E_DECAY;
                        end
                        st <= S_ENV2;
                    end
                    S_ENV2: begin
                        if (w_est == E_DECAY && {1'b0, w_env} <= {e_bound1, 8'h00})
                            w_est <= E_SUSTAIN;
                        lr <= 1'b0;
                        st <= S_MS;
                    end
                    S_MS: begin
                        mul_a <= {{2{out_e[14]}}, out_e};
                        mul_b <= lr ? {{5{r_volr[7]}}, r_volr} : {{5{r_voll[7]}}, r_voll};
                        st    <= S_MM;
                    end
                    S_MM: begin
                        prod <= mul_a * mul_b;
                        st   <= S_MA;
                    end
                    S_MA: begin
                        if (lr) main_r <= mix_sat;
                        else main_l <= mix_sat;
                        lr <= 1'b1;
                        st <= lr ? S_PS : S_MS;
                    end
                    S_PS: begin
                        step  <= r_pitch;
                        mul_a <= {3'b000, r_pitch};
                        mul_b <= {1'b0, pm_factor};
                        st    <= (pmon[v] && v != 3'd0) ? S_PM : S_PF;
                    end
                    S_PM: begin
                        prod <= mul_a * mul_b;
                        st   <= S_PA;
                    end
                    S_PA: begin
                        step <= (pm_step > 20'h03FFF) ? 14'h3FFF : pm_step[13:0];
                        st   <= S_PF;
                    end
                    S_PF: begin
                        w_frac <= pos_sum[11:0];
                        w_need <= pos_sum[14:12];
                        st     <= S_SAVE;
                    end
                    S_SAVE: begin
                        prev_out <= out_e;
                        v        <= v + 3'd1;
                        lr       <= 1'b0;
                        st       <= (v == 3'd7) ? S_FS : S_VLOAD;
                    end
                    S_FS: begin
                        mul_a <= lr ? {main_r[15], main_r} : {main_l[15], main_l};
                        mul_b <= lr ? {{5{mvolr[7]}}, mvolr} : {{5{mvoll[7]}}, mvoll};
                        st    <= S_FM;
                    end
                    S_FM: begin
                        prod <= mul_a * mul_b;
                        st   <= S_FA;
                    end
                    S_FA: begin
                        if (lr) begin
                            audio_r     <= flg[6] ? 16'h0000 : fin_sat;
                            audio_valid <= 1'b1;
                            st          <= S_IDLE;
                        end else begin
                            audio_l <= flg[6] ? 16'h0000 : fin_sat;
                            lr      <= 1'b1;
                            st      <= S_FS;
                        end
                    end
                    default: st <= S_IDLE;
                endcase
            end
        end
    end
endmodule
