// sdsp — the Super Nintendo's S-DSP: eight voices of BRR samples through
// Gaussian interpolation and an envelope, mixed to sixteen-bit stereo,
// with the echo.
//
// Where it comes from
//   Three public documents, all read while this was written: Fullsnes
//   ("SNES APU DSP ..." and "SNES APU Low Level Timings"), the SNESdev
//   wiki's "DSP envelopes", and anomie's S-DSP document in the revision
//   with jwdonal's notes. No emulator's source and no other core's was
//   read. **There is no independent data to hold it to**: what
//   `tests/ip_sdsp.rs` compares it with, sample for sample, is
//   `tools/sdsp_model.py`, the same reading written a second time in
//   Python. `README.md` says what that does and does not prove, and
//   lists every place the three documents disagree and which was built.
//
// One sample
//   `tick` asks for one stereo sample; `audio_valid` pulses when it is
//   on `audio_l` and `audio_r`. In between the block works through the
//   eight voices in order and then the echo on a small state machine,
//   one memory or register access a clock, several hundred clocks in
//   all. **The part's own schedule — which of its 32 steps reads which
//   register — is not reproduced**: every register is read when its
//   voice is reached, and a write that lands while a sample is being
//   worked out is seen by the voices not yet reached.
//
// The rules, each as the model has it. Where the documents differ the
// README says so; this is what is built.
//
//   The rate counter. A counter goes 0, $77FF, $77FE ... 1, 0, one step
//   a sample. A five-bit rate R has a period (2048, 1536, 1280, 1024 ...
//   5, 4, 3, 2, 1; rate 0 never) and an offset by R modulo 3 (536, 0,
//   1040); a step is due when counter plus offset is a multiple of the
//   period. Here the periods are taken apart — a power of two times one,
//   three or five — so that no division is built: the counter's low
//   bits and its residues modulo three and five. `sdsp_model.py
//   selftest` compares the two forms over every rate and count.
//
//   Key on and key off are looked at on every second sample, key off
//   first: it puts the voice into release. A write to KON replaces what
//   was pending. Bit 7 of FLG, on every sample, puts the voice into
//   release and zeroes its envelope.
//
//   A key on. The sample in which it is seen is still the voice's old
//   one. Then the envelope is zero and in attack, the position is zero,
//   and five samples are silent: the start address is read from the
//   directory in the first, and the envelope begins to move in the
//   fifth. The sixth is the first heard, at position zero.
//
//   BRR. Nine-byte blocks: a header of shift, filter, and the loop and
//   end bits, then sixteen nibbles. A nibble is shifted left by the
//   shift and right by one; shifts 13 to 15 give -2048 for a negative
//   nibble and 0 otherwise. Filters 1 to 3 add the documented
//   combinations of the two samples before, the sum is clamped to
//   sixteen bits and then *wraps* to fifteen. A block whose header has
//   the end bit sets the voice's bit of ENDX when it is started; if the
//   loop bit is clear it also puts the voice into release with a zero
//   envelope. After an end block comes the directory's loop address.
//   Decoding goes on whatever the envelope is doing. **A sample is
//   decoded when the interpolation first needs it**, three ahead of the
//   position; the part decodes four at a time into a ring of twelve and
//   so meets a block's header some samples sooner.
//
//   Position. Twelve fraction bits, and two that say where in its group
//   of four samples the position is. Each sample adds the pitch,
//   fourteen bits; the sum is limited to $7FFF, which is seven samples
//   and a fraction past the start of the group; its whole part is how
//   many more samples are decoded before the next output.
//
//   Pitch modulation. The pitch plus (pitch times the previous voice's
//   output this sample >> 4) >> 10. Not for voice 0, and not for a voice
//   playing noise.
//
//   Interpolation. The four newest samples, weighted by table entries
//   255-i, 511-i, 256+i and i, where i is the top eight bits of the
//   fraction. Each product is shifted right ten; the second and third
//   additions wrap at sixteen bits and the fourth saturates; the result
//   is halved. The table is `sdsp_gauss`.
//
//   Noise. Fifteen bits, starting at $4000, stepped at the rate in FLG:
//   shifted right with bit 0 exclusive-or bit 1 entering at the top. A
//   voice with its NON bit set outputs it in place of its sample.
//
//   Envelope. Eleven bits. The voice's output is sample times envelope
//   >> 11, and ENVX and OUTX are written each sample. Release takes 8
//   off every sample. Otherwise a new value is computed every sample:
//   attack adds 32, or 1024 at rate 31; decay and sustain take off
//   ((envelope - 1) >> 8) + 1; with ADSR off, GAIN below $80 is sixteen
//   times itself, and above it down 32, down exponentially, up 32, or
//   "bent": up 32 while *the value computed the sample before* is below
//   $600 and up 8 from there. Then, in this order: if the phase's rate
//   is due (always, for direct gain) the envelope becomes the new value
//   limited to 0 and $7FF; decay becomes sustain when the envelope's top
//   three bits equal the sustain level; attack becomes decay when the
//   new value, before limiting, is past $7FF or below zero; and the new
//   value is kept for the bent rule. The phase is tracked in GAIN mode
//   too, with the level taken from GAIN's top three bits.
//
//   Mixing. Each voice's output times its volume >> 6 into a left and a
//   right sum that saturate at sixteen bits after every voice, and
//   likewise into the echo's sums for the voices in EON. Each main sum
//   times the master volume >> 7, wrapped to sixteen bits, plus the
//   echo filter's output times the echo volume >> 7, wrapped, the sum
//   saturated; zero when FLG bit 6 mutes. **The last inversion Fullsnes
//   lists is the console's amplifier, not this part, and is not
//   applied.**
//
//   Echo. A ring of four-byte entries in the sound RAM at ESA * $100,
//   EDL * 512 of them (one when EDL is zero). Each sample the entry at
//   the ring's index is read — left then right, sixteen bits each,
//   halved — into a history of eight; the eight times the coefficients
//   at $xF, each >> 6, are summed oldest first, wrapping at sixteen
//   bits, the newest added last and saturated, and the low bit cleared.
//   Unless FLG bit 5 forbids it, the echo sum plus that output times EFB
//   >> 7 (wrapped), saturated and its low bit cleared, is written back
//   to the same entry. ESA is used a sample after it is read, and EDL is
//   taken only when the index is zero. The address wraps at $FFFF.
//
// The ports
//   `mem_*` is a byte-wide master on the sound RAM: `mem_rd` with
//   `mem_addr` in one clock, the byte on `mem_rdata` in the next;
//   `mem_wr` with `mem_addr` and `mem_wdata` for one clock writes.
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
module sdsp #(
    // 1 builds the save-state read/write paths of the three memories
    // (`regs`, `vst`, `fir`). At 0 (the default) every one of those paths
    // is a compile-time-dead branch of a `SS_ENABLE`-gated condition, so
    // each memory keeps its single functional read and write port and
    // infers as block or distributed RAM — a consumer that does not save
    // state, `snes_apu` among them, pays nothing and ties the ports off.
    // The scalar `ss_o`/`ss_i` capture is always driven; the scalars are
    // flip-flops either way. See `regs`, `vst` and `fir` below.
    parameter SS_ENABLE = 0
) (
    input  wire        clk,
    input  wire        rst_n,

    input  wire        tick,
    input  wire        stall,

    output reg  [15:0] mem_addr,
    output reg         mem_rd,
    output reg         mem_wr,
    output reg  [7:0]  mem_wdata,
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
    output reg         overrun,

    // Save-state. `ss_o` carries every functional scalar flip-flop of this
    // block, in the fixed order laid out at the `SS_*` localparams below.
    // To restore the scalars, drive `ss_i` with a value previously read
    // from `ss_o` and raise `ss_we` for one clock in a clock the block is
    // idle in (`busy` low — between samples); they load on the edge. Width
    // is `SS_W`. (The upper bits of the vector, above the scalars, are a
    // reserved, always-zero region: the three memories used to ride there
    // but now have byte/word-addressed ports of their own — see below —
    // and the region is kept only so the vector width, and the tie-off a
    // consumer writes, does not change with `SS_ENABLE`.)
    //
    // Three memories are too RAM-shaped to ride a wire vector — reading
    // all of their entries at once would be a read port per entry and would
    // force them to flip-flops — so each has an addressed save port that
    // borrows its one functional read and write port the way the ppu2c02
    // OAM port does, live only when `SS_ENABLE` builds it:
    //
    //   * the 128-entry register file `regs`, a byte at a time through
    //     `ss_reg_*` (the way the sound RAM behind `mem_*` is; that RAM is
    //     the parent's, saved there, not here);
    //   * the eight voices' decode/envelope state `vst`, one 143-bit entry
    //     at a time through `ss_vst_*`;
    //   * the echo history ring `fir`, one 30-bit entry at a time through
    //     `ss_fir_*`.
    //
    // For each: `*_dout` is the addressed entry combinationally when the
    // port is built and a compile-time zero otherwise (so the extra,
    // asynchronous read port folds away and the memory keeps its one
    // functional read); `*_we` with `*_addr` and `*_din` writes one entry
    // through the one write port, muxed so the memory stays single-write.
    // Stream every entry with the block held (`stall` high) so its own
    // accesses stand aside.
    //
    // Two one-clock pipeline registers are deliberately left out: the
    // Gaussian ROM's output and `regs_q`, the register-file read latch.
    // Both are dead between samples (refreshed before the next read), so
    // a save taken while idle need not carry them — which is the reason
    // the save must be taken only while idle.
    output wire [2298:0] ss_o,
    input  wire [2298:0] ss_i,
    input  wire          ss_we,

    input  wire [6:0]     ss_reg_addr,
    input  wire           ss_reg_we,
    input  wire [7:0]     ss_reg_din,
    output wire [7:0]     ss_reg_dout,

    input  wire [2:0]     ss_vst_addr,
    input  wire           ss_vst_we,
    input  wire [142:0]   ss_vst_din,
    output wire [142:0]   ss_vst_dout,

    input  wire [2:0]     ss_fir_addr,
    input  wire           ss_fir_we,
    input  wire [29:0]    ss_fir_din,
    output wire [29:0]    ss_fir_dout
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
    localparam [5:0] S_PLAY  = 6'd6;   // playing, or in the silence after a key on
    localparam [5:0] S_DCHK  = 6'd7;   // another sample to decode?
    localparam [5:0] S_DIR0  = 6'd8;   // the directory entry, low byte
    localparam [5:0] S_DIR1  = 6'd9;
    localparam [5:0] S_DIR2  = 6'd10;
    localparam [5:0] S_HI    = 6'd11;  // the block's header
    localparam [5:0] S_HC    = 6'd12;
    localparam [5:0] S_NIB   = 6'd13;  // a byte of two nibbles
    localparam [5:0] S_NC    = 6'd14;
    localparam [5:0] S_F0    = 6'd15;  // the filter's terms
    localparam [5:0] S_F1    = 6'd16;  // their sum, into the taps
    localparam [5:0] S_GA    = 6'd17;  // a table entry
    localparam [5:0] S_GB    = 6'd18;  // times a tap
    localparam [5:0] S_GC    = 6'd19;
    localparam [5:0] S_GD    = 6'd20;  // added
    localparam [5:0] S_GE    = 6'd21;  // the sample, or noise, times the envelope
    localparam [5:0] S_GF    = 6'd22;
    localparam [5:0] S_GG    = 6'd23;
    localparam [5:0] S_WENV  = 6'd24;  // ENVX
    localparam [5:0] S_WOUT  = 6'd25;  // OUTX
    localparam [5:0] S_CTL   = 6'd26;  // soft reset, key off, key on
    localparam [5:0] S_KDN   = 6'd27;  // one of the five silent samples
    localparam [5:0] S_ENV   = 6'd28;  // the envelope's step
    localparam [5:0] S_MS    = 6'd29;  // times a volume
    localparam [5:0] S_MM    = 6'd30;
    localparam [5:0] S_MA    = 6'd31;  // into the mix
    localparam [5:0] S_PS    = 6'd32;  // the pitch, modulated or not
    localparam [5:0] S_PM    = 6'd33;
    localparam [5:0] S_PA    = 6'd34;
    localparam [5:0] S_PF    = 6'd35;  // the position moves on
    localparam [5:0] S_SAVE  = 6'd36;
    localparam [5:0] S_E0    = 6'd37;  // the echo entry: four bytes
    localparam [5:0] S_E1    = 6'd38;
    localparam [5:0] S_E2    = 6'd39;
    localparam [5:0] S_E3    = 6'd40;
    localparam [5:0] S_E4    = 6'd41;
    localparam [5:0] S_E5    = 6'd42;  // into the history
    localparam [5:0] S_FT    = 6'd43;  // a tap times its coefficient
    localparam [5:0] S_FTM   = 6'd44;
    localparam [5:0] S_FTA   = 6'd45;
    localparam [5:0] S_FS    = 6'd46;  // a channel times the master volume
    localparam [5:0] S_FM    = 6'd47;
    localparam [5:0] S_FA    = 6'd48;  // the filter's output times the echo volume
    localparam [5:0] S_FB    = 6'd49;
    localparam [5:0] S_FC    = 6'd50;  // the sample; and times the feedback
    localparam [5:0] S_FD    = 6'd51;
    localparam [5:0] S_FE    = 6'd52;  // what goes back into the buffer
    localparam [5:0] S_W0    = 6'd53;  // its low byte
    localparam [5:0] S_W1    = 6'd54;  // its high byte
    localparam [5:0] S_EEND  = 6'd55;  // the ring moves on

    localparam [1:0] E_ATTACK  = 2'd0;
    localparam [1:0] E_DECAY   = 2'd1;
    localparam [1:0] E_SUSTAIN = 2'd2;
    localparam [1:0] E_RELEASE = 2'd3;

    // -----------------------------------------------------------------
    // Save-state layout — the bit offset of each block inside ss_o/ss_i.
    // SS_W = 2299 bits total.
    //
    //   [914:0]       the scalar flip-flops (SS_SCALAR). The order
    //                 matches the one concatenation that reads them and
    //                 the one that restores them, so the two cannot drift
    //                 apart silently.
    //   [2298:915]    a reserved, always-zero region (SS_VST..). The three
    //                 memories (`regs`, `vst`, `fir`) used to ride here; to
    //                 keep them inferring as RAM they moved to addressed
    //                 ports, and this region stays only so the vector width
    //                 — and a consumer's tie-off — does not change. `SS_VST`
    //                 and `SS_FIR` now name only the start of that region,
    //                 which `ss_o` drives to zero.
    // -----------------------------------------------------------------
    localparam SS_SCALAR   = 0;
    localparam SS_SCALAR_W = 915;
    localparam SS_VST      = SS_SCALAR + SS_SCALAR_W;   // 915
    localparam SS_FIR      = SS_VST + 8 * 143;          // 2059
    localparam SS_W        = SS_FIR + 8 * 30;           // 2299

    reg [5:0] st;
    wire go = ~stall & ~reg_rd & ~reg_wr;
    assign busy = (st != S_IDLE);

    // -----------------------------------------------------------------
    // The registers a program writes that every sample needs: copies,
    // beside the 128-byte array it reads them back from.
    // -----------------------------------------------------------------
    reg [7:0] mvoll;
    reg [7:0] mvolr;
    reg [7:0] evoll;
    reg [7:0] evolr;
    reg [7:0] efb;
    reg [7:0] flg;
    reg [7:0] koff;
    reg [7:0] kon_pend;   // written and not yet looked at
    reg [7:0] pmon;
    reg [7:0] non;
    reg [7:0] eon;
    reg [7:0] dir;
    reg [7:0] esa;
    reg [3:0] edl;
    reg [63:0] firc;      // the eight coefficients, FIR0 lowest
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
    // The register file's save port borrows the one write port and the one
    // read port, the way the ppu2c02 OAM port does. The write address, data
    // and enable, and the read of the addressed byte, are selected by a
    // `generate` on `SS_ENABLE`: when it is zero the save side is not
    // elaborated at all — the write reduces to the one functional
    // `regs[rw_addr] <= rw_data` and `ss_reg_dout` is a constant — so the
    // file keeps one clocked read and one write and infers as block RAM
    // with no extra logic. When the port is built the write is one muxed
    // statement (still one write port) and the read is combinational.
    wire [6:0] reg_wr_at;
    wire [7:0] reg_wr_d;
    wire       reg_wr_en;
    generate
        if (SS_ENABLE != 0) begin : g_reg_sv
            assign ss_reg_dout = regs[ss_reg_addr];
            assign reg_wr_at   = ss_reg_we ? ss_reg_addr : rw_addr;
            assign reg_wr_d    = ss_reg_we ? ss_reg_din  : rw_data;
            assign reg_wr_en   = ss_reg_we | rw_en;
        end else begin : g_reg_plain
            assign ss_reg_dout = 8'h00;
            assign reg_wr_at   = rw_addr;
            assign reg_wr_d    = rw_data;
            assign reg_wr_en   = rw_en;
        end
    endgenerate
    always @(posedge clk) begin
        if (reg_wr_en) regs[reg_wr_at] <= reg_wr_d;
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
    reg [1:0]  w_gpos;    // the position's place in its group of four
    reg [2:0]  w_need;    // samples to decode before the next output
    reg signed [14:0] t0; // the four newest samples, oldest first
    reg signed [14:0] t1;
    reg signed [14:0] t2;
    reg signed [14:0] t3;
    reg [10:0] w_env;
    reg [11:0] w_hid;     // the envelope's last computed value, unlimited
    reg [1:0]  w_est;
    reg [2:0]  w_kd;      // the silent samples after a key on, counted down
    reg        w_first;   // `w_addr` is a start address: do not step past it

    // 143 bits a voice, eight voices: read as it is addressed, so that
    // it is lookup-table memory and not a block RAM a hundred times too
    // large.
    reg  [142:0] vst [0:7];
    reg          vst_we;
    wire [142:0] vst_r = vst[v];
    wire [142:0] vst_pack =
        {w_addr, w_cnt, w_hdr, w_byte, w_frac, w_gpos, w_need,
         t0, t1, t2, t3, w_env, w_hid, w_est, w_kd, w_first};
    // The save port borrows the one read and the one write port, selected by
    // a `generate` on `SS_ENABLE` exactly as the register file above. At the
    // default the save side is not elaborated — the write reduces to the one
    // functional `vst[v] <= vst_pack` and `ss_vst_dout` is a constant — so
    // `vst` keeps one read (`vst_r`) and one write (`vst_we`) and infers as
    // distributed RAM with no extra logic. When built, the write is one
    // muxed statement (one write port) and the read is combinational.
    wire [2:0]   vst_wr_at;
    wire [142:0] vst_wr_d;
    wire         vst_wr_en;
    generate
        if (SS_ENABLE != 0) begin : g_vst_sv
            assign ss_vst_dout = vst[ss_vst_addr];
            assign vst_wr_at   = ss_vst_we ? ss_vst_addr : v;
            assign vst_wr_d    = ss_vst_we ? ss_vst_din  : vst_pack;
            assign vst_wr_en   = ss_vst_we | vst_we;
        end else begin : g_vst_plain
            assign ss_vst_dout = {143{1'b0}};
            assign vst_wr_at   = v;
            assign vst_wr_d    = vst_pack;
            assign vst_wr_en   = vst_we;
        end
    endgenerate
    always @(posedge clk) begin
        if (vst_wr_en) vst[vst_wr_at] <= vst_wr_d;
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
    reg [7:0]  koff_now;
    reg [14:0] cnt;       // the rate counter
    reg [1:0]  cnt3;      // and its residues modulo three
    reg [2:0]  cnt5;      // and five
    reg [14:0] lfsr;

    reg signed [15:0] main_l;
    reg signed [15:0] main_r;
    reg signed [15:0] echo_l;    // the voices in EON
    reg signed [15:0] echo_r;
    reg signed [14:0] out_e;     // the voice's output, envelope applied
    reg signed [14:0] prev_out;  // and the voice before's
    reg signed [15:0] acc;
    reg [14:0] step;
    reg [7:0]  tmp;
    reg [1:0]  k;
    reg        lr;
    reg        dstart;    // the directory's start entry, not its loop
    reg        playing;

    // The echo.
    reg [12:0] e_idx;     // the ring's index, in entries
    reg [12:0] e_max;     // and its length
    reg [7:0]  esa_l;     // ESA as it was read the sample before
    reg [2:0]  fptr;      // where the newest of the history is
    reg [2:0]  fk;
    reg signed [14:0] ein_l;
    reg signed [14:0] ein_r;
    reg signed [15:0] firo_l;    // the filter's output
    reg signed [15:0] firo_r;
    reg signed [15:0] mainv;     // a main sum times the master volume
    reg [15:0] wback;            // what is written back

    reg  [29:0] fir [0:7];
    reg         fir_we;
    wire [2:0]  fir_ra = fptr + 3'd1 + fk;
    wire [29:0] fir_r = fir[fir_ra];
    wire [29:0] fir_pack = {ein_l, ein_r};
    // Saved through the same `generate`-selected addressed single-port
    // pattern as `vst`: at the default the save side is not elaborated, the
    // write reduces to the one functional `fir[fptr] <= fir_pack`, and `fir`
    // keeps its single write (`fir_we`) and single read (`fir_r`) and infers
    // as distributed RAM.
    wire [2:0]  fir_wr_at;
    wire [29:0] fir_wr_d;
    wire        fir_wr_en;
    generate
        if (SS_ENABLE != 0) begin : g_fir_sv
            assign ss_fir_dout = fir[ss_fir_addr];
            assign fir_wr_at   = ss_fir_we ? ss_fir_addr : fptr;
            assign fir_wr_d    = ss_fir_we ? ss_fir_din  : fir_pack;
            assign fir_wr_en   = ss_fir_we | fir_we;
        end else begin : g_fir_plain
            assign ss_fir_dout = {30{1'b0}};
            assign fir_wr_at   = fptr;
            assign fir_wr_d    = fir_pack;
            assign fir_wr_en   = fir_we;
        end
    endgenerate
    always @(posedge clk) begin
        if (fir_wr_en) fir[fir_wr_at] <= fir_wr_d;
    end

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

    // A voice into the main mix and into the echo's.
    wire signed [29:0] mix_term = prod >>> 6;
    wire signed [29:0] mix_cur  = lr ? {{14{main_r[15]}}, main_r} : {{14{main_l[15]}}, main_l};
    wire signed [29:0] mix_sum  = mix_cur + mix_term;
    wire signed [15:0] mix_sat  = (mix_sum > 30'sd32767) ? 16'sh7FFF
                                : (mix_sum < -30'sd32768) ? 16'sh8000 : mix_sum[15:0];
    wire signed [29:0] emx_cur  = lr ? {{14{echo_r[15]}}, echo_r} : {{14{echo_l[15]}}, echo_l};
    wire signed [29:0] emx_sum  = emx_cur + mix_term;
    wire signed [15:0] emx_sat  = (emx_sum > 30'sd32767) ? 16'sh7FFF
                                : (emx_sum < -30'sd32768) ? 16'sh8000 : emx_sum[15:0];

    // A sixteen-bit value times a volume, >> 7, wrapped to sixteen bits;
    // and that added to another sixteen-bit value and saturated.
    wire signed [15:0] vol_w = prod[22:7];
    wire signed [15:0] sum_a = (st == S_FC) ? mainv : (lr ? echo_r : echo_l);
    wire signed [16:0] sum_s = {sum_a[15], sum_a} + {vol_w[15], vol_w};
    wire signed [15:0] sum_sat = (sum_s > 17'sd32767) ? 16'sh7FFF
                               : (sum_s < -17'sd32768) ? 16'sh8000 : sum_s[15:0];

    // The echo filter: a tap times a coefficient, >> 6.
    wire signed [14:0] fir_tap = lr ? fir_r[14:0] : fir_r[29:15];
    wire [7:0]         fir_c   = firc[{fk, 3'b000} +: 8];
    wire signed [19:0] f_term  = prod >>> 6;
    wire signed [19:0] f_acc   = {{4{acc[15]}}, acc} + f_term;
    wire signed [15:0] f_sat   = (f_acc > 20'sd32767) ? 16'sh7FFF
                               : (f_acc < -20'sd32768) ? 16'sh8000 : f_acc[15:0];

    // Pitch modulation: the pitch plus the pitch times the voice before.
    wire signed [14:0] pm_sh = prev_out >>> 4;
    wire signed [29:0] pm_term = prod >>> 10;
    wire signed [29:0] pm_sum = {16'd0, r_pitch} + pm_term;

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
                // Bent: by the value computed the sample before.
                default: e_new = env_s + ((w_hid < 12'h600) ? 13'sd32 : 13'sd8);
            endcase
        end
    end
    wire        e_over = (e_new > 13'sd2047) | (e_new < 13'sd0);
    wire [10:0] e_lim = (e_new < 13'sd0) ? 11'h000
                      : (e_new > 13'sd2047) ? 11'h7FF : e_new[10:0];
    wire        e_due = e_always | fires;
    wire [10:0] e_next = e_due ? e_lim : w_env;
    wire [2:0]  e_level = adsr_on ? r_adsr2[7:5] : r_gain[7:5];
    wire [10:0] e_rel = (w_env < 11'd8) ? 11'd0 : (w_env - 11'd8);

    // The directory entry of the voice's source.
    wire [15:0] dir_entry = {dir, 8'h00} + {6'd0, r_srcn, 2'b00};

    // The position: its place in the group and its fraction, plus the
    // step, limited to seven samples and a fraction.
    wire [15:0] pos_raw = {2'b00, w_gpos, w_frac} + {1'b0, step};
    wire [14:0] pos_lim = (pos_raw > 16'h7FFF) ? 15'h7FFF : pos_raw[14:0];

    // The echo entry's address, and the ring's next index.
    wire [15:0] e_addr = {esa_l, 8'h00} + {1'b0, e_idx, 2'b00};
    wire [12:0] e_len  = (e_idx == 13'd0) ? {edl, 9'd0} : e_max;
    wire [12:0] e_inc  = e_idx + 13'd1;

    // -----------------------------------------------------------------
    // What the state machine asks of the memory and of the registers in
    // this clock. Functions of state only, and of `go`.
    // -----------------------------------------------------------------
    always @* begin
        mem_addr  = w_addr;
        mem_rd    = 1'b0;
        mem_wr    = 1'b0;
        mem_wdata = wback[7:0];
        e_raddr   = {v, 1'b0, ridx};
        e_rreq    = 1'b0;
        e_waddr   = {v, 4'h8};
        e_wdata   = {1'b0, w_env[10:4]};
        e_wreq    = 1'b0;
        vst_we    = 1'b0;
        fir_we    = 1'b0;
        case (st)
            S_RI: e_rreq = 1'b1;
            S_DIR0: begin
                mem_addr = dir_entry + {14'd0, ~dstart, 1'b0};
                mem_rd   = go;
            end
            S_DIR1: begin
                mem_addr = dir_entry + {14'd0, ~dstart, 1'b1};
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
            S_E0: begin mem_addr = e_addr; mem_rd = go; end
            S_E1: begin mem_addr = e_addr + 16'd1; mem_rd = go; end
            S_E2: begin mem_addr = e_addr + 16'd2; mem_rd = go; end
            S_E3: begin mem_addr = e_addr + 16'd3; mem_rd = go; end
            S_E5: fir_we = go;
            S_W0: begin
                mem_addr = e_addr + {14'd0, lr, 1'b0};
                mem_wr   = go & ~flg[5];
            end
            S_W1: begin
                mem_addr  = e_addr + {14'd0, lr, 1'b1};
                mem_wdata = wback[15:8];
                mem_wr    = go & ~flg[5];
            end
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
            evoll     <= 8'h00;
            evolr     <= 8'h00;
            efb       <= 8'h00;
            flg       <= 8'hE0;
            koff      <= 8'h00;
            kon_pend  <= 8'h00;
            pmon      <= 8'h00;
            non       <= 8'h00;
            eon       <= 8'h00;
            dir       <= 8'h00;
            esa       <= 8'h00;
            edl       <= 4'h0;
            firc      <= 64'd0;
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
            w_gpos    <= 2'd0;
            w_need    <= 3'd0;
            t0        <= 15'sd0;
            t1        <= 15'sd0;
            t2        <= 15'sd0;
            t3        <= 15'sd0;
            w_env     <= 11'h000;
            w_hid     <= 12'h000;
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
            koff_now  <= 8'h00;
            cnt       <= 15'd0;
            cnt3      <= 2'd0;
            cnt5      <= 3'd0;
            lfsr      <= 15'h4000;
            main_l    <= 16'sd0;
            main_r    <= 16'sd0;
            echo_l    <= 16'sd0;
            echo_r    <= 16'sd0;
            out_e     <= 15'sd0;
            prev_out  <= 15'sd0;
            acc       <= 16'sd0;
            step      <= 15'h0000;
            tmp       <= 8'h00;
            k         <= 2'd0;
            lr        <= 1'b0;
            dstart    <= 1'b0;
            playing   <= 1'b0;
            e_idx     <= 13'd0;
            e_max     <= 13'd0;
            esa_l     <= 8'h00;
            fptr      <= 3'd0;
            fk        <= 3'd0;
            ein_l     <= 15'sd0;
            ein_r     <= 15'sd0;
            firo_l    <= 16'sd0;
            firo_r    <= 16'sd0;
            mainv     <= 16'sd0;
            wback     <= 16'h0000;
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
        end else if ((SS_ENABLE != 0) && ss_we) begin
            // Restore: load every scalar flip-flop from `ss_i`, the whole
            // state on one edge, ahead of the functional update. Behind the
            // `SS_ENABLE` gate so a consumer that does not save state pays
            // nothing for the restore mux on each scalar. The arrays are
            // restored through their addressed ports above; the
            // Gaussian ROM register is left alone (dead while idle).
            {st, mvoll, mvolr, evoll, evolr, efb, flg, koff, kon_pend, pmon,
             non, eon, dir, esa, edl, firc, endx,
             e_rpend, e_rhold, m_pend, m_hold, c_pend, c_endx, reg_rdata,
             v, v_init,
             w_addr, w_cnt, w_hdr, w_byte, w_frac, w_gpos, w_need,
             t0, t1, t2, t3, w_env, w_hid, w_est, w_kd, w_first,
             r_voll, r_volr, r_pitch, r_srcn, r_adsr1, r_adsr2, r_gain, ridx,
             tick_pend, poll, kon_now, koff_now, cnt, cnt3, cnt5, lfsr,
             main_l, main_r, echo_l, echo_r, out_e, prev_out, acc, step, tmp,
             k, lr, dstart, playing,
             e_idx, e_max, esa_l, fptr, fk, ein_l, ein_r, firo_l, firo_r,
             mainv, wback,
             fs, fp1, fp2, mul_a, mul_b, prod,
             audio_valid, audio_l, audio_r, overrun} <= ss_i[SS_SCALAR +: SS_SCALAR_W];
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
                    7'h2C: evoll <= reg_wdata;
                    7'h3C: evolr <= reg_wdata;
                    7'h4C: kon_pend <= reg_wdata;
                    7'h5C: koff <= reg_wdata;
                    7'h6C: flg <= reg_wdata;
                    7'h7C: endx <= 8'h00;
                    7'h0D: efb <= reg_wdata;
                    7'h2D: pmon <= reg_wdata;
                    7'h3D: non <= reg_wdata;
                    7'h4D: eon <= reg_wdata;
                    7'h5D: dir <= reg_wdata;
                    7'h6D: esa <= reg_wdata;
                    7'h7D: edl <= reg_wdata[3:0];
                    default: ;
                endcase
                if (reg_addr[3:0] == 4'hF)
                    firc[{reg_addr[6:4], 3'b000} +: 8] <= reg_wdata;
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
                            koff_now <= koff;
                        end else begin
                            kon_now  <= 8'h00;
                            koff_now <= 8'h00;
                        end
                        main_l   <= 16'sd0;
                        main_r   <= 16'sd0;
                        echo_l   <= 16'sd0;
                        echo_r   <= 16'sd0;
                        prev_out <= 15'sd0;
                        v        <= 3'd0;
                        st       <= S_NOISE;
                    end
                    S_NOISE: begin
                        if (fires) lfsr <= {lfsr[0] ^ lfsr[1], lfsr[14:1]};
                        st <= S_VLOAD;
                    end
                    S_VLOAD: begin
                        if (v_init[v]) begin
                            {w_addr, w_cnt, w_hdr, w_byte, w_frac, w_gpos, w_need,
                             t0, t1, t2, t3, w_env, w_hid, w_est, w_kd, w_first} <= vst_r;
                        end else begin
                            // A voice nothing has keyed on yet.
                            w_addr  <= 16'h0000;
                            w_cnt   <= 5'd16;
                            w_hdr   <= 8'h00;
                            w_byte  <= 8'h00;
                            w_frac  <= 12'h000;
                            w_gpos  <= 2'd0;
                            w_need  <= 3'd4;
                            t0      <= 15'sd0;
                            t1      <= 15'sd0;
                            t2      <= 15'sd0;
                            t3      <= 15'sd0;
                            w_env   <= 11'h000;
                            w_hid   <= 12'h000;
                            w_est   <= E_RELEASE;
                            w_kd    <= 3'd0;
                            w_first <= 1'b1;
                        end
                        v_init[v] <= 1'b1;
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
                        ridx <= ridx + 3'd1;
                        st   <= (ridx == 3'd7) ? S_PLAY : S_RI;
                    end
                    S_PLAY: begin
                        playing <= (w_kd == 3'd0);
                        out_e   <= 15'sd0;
                        st      <= (w_kd == 3'd0) ? S_DCHK : S_WENV;
                    end
                    S_DCHK: begin
                        k <= 2'd0;
                        if (w_need == 3'd0) st <= S_GA;
                        else if (w_first) st <= S_HI;
                        else if (w_cnt == 5'd16) begin
                            if (w_hdr[0]) begin
                                dstart <= 1'b0;
                                st     <= S_DIR0;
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
                        st     <= dstart ? S_KDN : S_HI;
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
                    S_WOUT: st <= S_CTL;
                    S_CTL: begin
                        // Soft reset on every sample; at a poll, key off
                        // and then key on.
                        if (flg[7]) begin
                            w_est <= E_RELEASE;
                            w_env <= 11'h000;
                        end
                        if (koff_now[v]) w_est <= E_RELEASE;
                        if (kon_now[v]) begin
                            w_kd    <= 3'd5;
                            w_env   <= 11'h000;
                            w_hid   <= 12'h000;
                            w_est   <= E_ATTACK;
                            w_first <= 1'b1;
                            w_cnt   <= 5'd16;
                            w_frac  <= 12'h000;
                            w_gpos  <= 2'd0;
                            w_need  <= 3'd4;
                            endx[v] <= 1'b0;
                            st      <= S_MS;
                        end else if (~playing) begin
                            // The start address, in the first of the
                            // five silent samples.
                            dstart <= 1'b1;
                            st     <= (w_kd == 3'd5) ? S_DIR0 : S_KDN;
                        end else st <= S_ENV;
                        lr <= 1'b0;
                    end
                    S_KDN: begin
                        w_kd <= w_kd - 3'd1;
                        st   <= (w_kd == 3'd1) ? S_ENV : S_SAVE;
                    end
                    S_ENV: begin
                        if (w_est == E_RELEASE) begin
                            w_env <= e_rel;
                            w_hid <= {1'b0, e_rel};
                        end else begin
                            w_env <= e_next;
                            w_hid <= e_new[11:0];
                            if (w_est == E_DECAY && e_next[10:8] == e_level)
                                w_est <= E_SUSTAIN;
                            else if (w_est == E_ATTACK && e_over)
                                w_est <= E_DECAY;
                        end
                        lr <= 1'b0;
                        st <= playing ? S_MS : S_SAVE;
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
                        if (lr) begin
                            main_r <= mix_sat;
                            if (eon[v]) echo_r <= emx_sat;
                        end else begin
                            main_l <= mix_sat;
                            if (eon[v]) echo_l <= emx_sat;
                        end
                        lr <= 1'b1;
                        // A voice just keyed on, or in its silence, moves
                        // its position no further.
                        st <= ~lr ? S_MS : ((w_kd == 3'd0) ? S_PS : S_SAVE);
                    end
                    S_PS: begin
                        step  <= {1'b0, r_pitch};
                        mul_a <= {3'b000, r_pitch};
                        mul_b <= pm_sh[12:0];
                        st    <= (pmon[v] && !non[v] && v != 3'd0) ? S_PM : S_PF;
                    end
                    S_PM: begin
                        prod <= mul_a * mul_b;
                        st   <= S_PA;
                    end
                    S_PA: begin
                        step <= pm_sum[14:0];
                        st   <= S_PF;
                    end
                    S_PF: begin
                        w_frac <= pos_lim[11:0];
                        w_gpos <= pos_lim[13:12];
                        w_need <= pos_lim[14:12] - {1'b0, w_gpos};
                        st     <= S_SAVE;
                    end
                    S_SAVE: begin
                        prev_out <= out_e;
                        v        <= v + 3'd1;
                        st       <= (v == 3'd7) ? S_E0 : S_VLOAD;
                    end

                    // The echo: the entry at the ring's index.
                    S_E0: st <= S_E1;
                    S_E1: begin
                        tmp <= m_data;
                        st  <= S_E2;
                    end
                    S_E2: begin
                        ein_l <= {m_data, tmp[7:1]};
                        st    <= S_E3;
                    end
                    S_E3: begin
                        tmp <= m_data;
                        st  <= S_E4;
                    end
                    S_E4: begin
                        ein_r <= {m_data, tmp[7:1]};
                        st    <= S_E5;
                    end
                    S_E5: begin
                        lr  <= 1'b0;
                        fk  <= 3'd0;
                        acc <= 16'sd0;
                        st  <= S_FT;
                    end
                    // Eight taps, oldest first, for the left and then
                    // for the right.
                    S_FT: begin
                        mul_a <= {{2{fir_tap[14]}}, fir_tap};
                        mul_b <= {{5{fir_c[7]}}, fir_c};
                        st    <= S_FTM;
                    end
                    S_FTM: begin
                        prod <= mul_a * mul_b;
                        st   <= S_FTA;
                    end
                    S_FTA: begin
                        acc <= f_acc[15:0];
                        fk  <= fk + 3'd1;
                        if (fk == 3'd7) begin
                            acc <= 16'sd0;
                            if (lr) firo_r <= {f_sat[15:1], 1'b0};
                            else firo_l <= {f_sat[15:1], 1'b0};
                            lr <= ~lr;
                            st <= lr ? S_FS : S_FT;
                        end else st <= S_FT;
                    end

                    // A channel: main times the master volume, plus the
                    // filter's output times the echo volume.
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
                        mainv <= vol_w;
                        mul_a <= lr ? {firo_r[15], firo_r} : {firo_l[15], firo_l};
                        mul_b <= lr ? {{5{evolr[7]}}, evolr} : {{5{evoll[7]}}, evoll};
                        st    <= S_FB;
                    end
                    S_FB: begin
                        prod <= mul_a * mul_b;
                        st   <= S_FC;
                    end
                    S_FC: begin
                        if (lr) audio_r <= flg[6] ? 16'h0000 : sum_sat;
                        else audio_l <= flg[6] ? 16'h0000 : sum_sat;
                        // The same output times the feedback.
                        mul_b <= {{5{efb[7]}}, efb};
                        st    <= S_FD;
                    end
                    S_FD: begin
                        prod <= mul_a * mul_b;
                        st   <= S_FE;
                    end
                    S_FE: begin
                        wback <= {sum_sat[15:1], 1'b0};
                        st    <= S_W0;
                    end
                    S_W0: st <= S_W1;
                    S_W1: begin
                        lr <= 1'b1;
                        st <= lr ? S_EEND : S_FS;
                    end
                    S_EEND: begin
                        esa_l <= esa;
                        if (e_idx == 13'd0) e_max <= e_len;
                        e_idx <= (e_inc >= e_len) ? 13'd0 : e_inc;
                        fptr  <= fptr + 3'd1;
                        audio_valid <= 1'b1;
                        st    <= S_IDLE;
                    end
                    default: st <= S_IDLE;
                endcase
            end
        end
    end

    // -----------------------------------------------------------------
    // Save-state capture: the scalar flip-flops onto `ss_o`. The scalar
    // order here is the one the restore branch in the clock above reads
    // back, field for field. `vst` and `fir` are not here — they are read
    // through their addressed ports — so the rest of the vector is a
    // reserved, always-zero region.
    // -----------------------------------------------------------------
    assign ss_o[SS_SCALAR +: SS_SCALAR_W] =
        {st, mvoll, mvolr, evoll, evolr, efb, flg, koff, kon_pend, pmon,
         non, eon, dir, esa, edl, firc, endx,
         e_rpend, e_rhold, m_pend, m_hold, c_pend, c_endx, reg_rdata,
         v, v_init,
         w_addr, w_cnt, w_hdr, w_byte, w_frac, w_gpos, w_need,
         t0, t1, t2, t3, w_env, w_hid, w_est, w_kd, w_first,
         r_voll, r_volr, r_pitch, r_srcn, r_adsr1, r_adsr2, r_gain, ridx,
         tick_pend, poll, kon_now, koff_now, cnt, cnt3, cnt5, lfsr,
         main_l, main_r, echo_l, echo_r, out_e, prev_out, acc, step, tmp,
         k, lr, dstart, playing,
         e_idx, e_max, esa_l, fptr, fk, ein_l, ein_r, firo_l, firo_r,
         mainv, wback,
         fs, fp1, fp2, mul_a, mul_b, prod,
         audio_valid, audio_l, audio_r, overrun};

    // The reserved region above the scalars, driven to zero. The three
    // memories that used to ride it now have addressed ports (reading all
    // of their entries at once, as a vector did, is a read port per entry
    // and would force them to flip-flops), and the region is kept only so
    // the vector width does not change with `SS_ENABLE`.
    assign ss_o[SS_VST +: (SS_W - SS_VST)] = {(SS_W - SS_VST){1'b0}};
endmodule
