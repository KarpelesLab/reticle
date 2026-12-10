// trng — a true random number generator for a RISC-V system: ring
// oscillators (trng_noise), the NIST SP 800-90B continuous health tests
// on their raw samples (trng_health), a conditioner (trng_cond), a
// register port on the request/ready bus of riscv_clint, and a seed port
// shaped like the Zkr `seed` CSR.
//
// README.md is the account of it: what each part assumes, what was
// checked, and what only a part can say. SIMULATION PROVES NOTHING ABOUT
// ENTROPY, and with STANDIN_NOT_ENTROPY = 1 there is none at all.
//
// Register map (byte offsets in a 4 KiB window; every register 32 bits,
// two to a doubleword, the one at 4 mod 8 in the high half)
//
//   0x00 ID        RO  0x474E5254, "TRNG" in memory order
//   0x04 VERSION   RO  [23:16] major, [15:8] minor, [7:0] patch: 0.1.0;
//                      [31] STANDIN: the simulation stand-in, NOT ENTROPY
//   0x08 PARAMS    RO  [4:0] NRO, [8] COND (1 SHA-256, 0 XOR fold),
//                      [15:12] MSG_BLOCKS (COND 1), [23:16] FOLD (COND 0),
//                      [31] STANDIN
//   0x0C CUTOFF    RO  [15:0] RCT_C, [31:16] APT_C
//   0x10 CTRL      RW  [0] EN, [1] RAW (noise-test mode), [2] IE (an
//                      interrupt while DATA holds a word), [3] EIE (an
//                      interrupt while ERROR), [8] RESTART (write 1;
//                      reads 0): clear the error and the counters, zero
//                      every test's state and the output, run the
//                      start-up test again
//   0x14 STATUS    RO  [0] READY (DATA holds a word), [1] ERROR (sticky),
//                      [2] STARTUP (the start-up test is running),
//                      [3] RCT, [4] APT, [5] ALT (which tests failed,
//                      sticky with ERROR), [6] RAW_READY, [7] RUNNING
//                      (start-up passed, no error), [9:8] the seed port's
//                      OPST, [31] STANDIN
//   0x18 DIV       RW  [15:0] a raw sample every DIV clocks, a new value
//                      from the sample after next (0 reads as
//                      written and counts as 1); reset SAMPLE_DIV
//   0x1C DATA      RO  32 conditioned bits, read to consume; 0 and nothing
//                      consumed when READY is low
//   0x20 RAW       RO  RAW mode: 32 consecutive raw samples, bit 0 the
//                      earliest, read to consume; 0 when RAW_READY is low
//   0x24 RAW_LOST  RO  [15:0] RAW words dropped for want of a read
//   0x28 FAILS     RO  [15:0] RCT failures, [31:16] APT failures
//   0x2C ALT_FAILS RO  [15:0] alternation failures
//   0x30 SAMPLES   RO  raw samples tested, modulo 2^32
//   0x34 MAXIMA    RO  [15:0] longest run, [31:16] the most frequent
//                      value's count in a completed APT window
//
//   All counters are since the last RESTART (or reset, or EN rising, or
//   RAW falling), and saturate but SAMPLES. Anything else reads zero and
//   ignores a write.
//
// The bus: riscv_clint's (its README, "The bus"): a request/ready slave,
// 64 bits, one wait state. A read is consuming only for the register
// whose byte lanes `be` selects: a 32-bit load of DATA (be 0xF0 at
// 0x18) consumes it, a 32-bit load of DIV at 0x18 (be 0x0F) does not.
//
// The seed port (Zkr shape; RISC-V scalar crypto, "The seed CSR")
//   seed = {OPST[1:0], 6'b0, custom[7:0], entropy[15:0]}, with OPST
//   BIST 00, WAIT 01, ES16 10, DEAD 11, entropy zero unless ES16, and
//   custom[7] (seed[23]) = STANDIN. `seed_rd` is high in the clock a
//   core reads it (a CSRRW of `seed`): in ES16 that read takes the 16 bits
//   and wipes them (the next state is ES16 again only if more entropy is
//   ready); in BIST it counts as the poll that releases a latched alarm.
//   BIST: after reset, while the start-up test runs, while RAW mode is on
//   (the spec's noise_test: no ES16 while raw samples are visible), while
//   EN is low; and latched after any return to the start-up test until
//   one read has seen it. DEAD: ERROR. WAIT: running, nothing ready.
//
// Output: conditioned 256-bit blocks go into an 8-word pool; each word
// goes to exactly one of DATA or the seed port (which serves it as two
// 16-bit halves), the seed port first, and every word is zeroed as it
// leaves. A health failure, RESTART, EN low or RAW mode empties the pool,
// both holding registers and the conditioner.
//
// Interrupt: `irq` = IE & READY | EIE & ERROR, a level.
module trng #(
    // Ring oscillators, 2 to 16.
    parameter NRO                 = 8,
    // The raw-sample rate: one every SAMPLE_DIV clocks out of reset.
    parameter SAMPLE_DIV          = 64,
    // Conditioning: 1 SHA-256 over MSG_BLOCKS * 512 samples; 0 XOR fold
    // of FOLD samples a bit. Two blocks: 1 024 samples a 256-bit block,
    // 512 bits of min-entropy at H = 0.5, over SP 800-90C's 256 + 64.
    parameter COND                = 1,
    parameter MSG_BLOCKS          = 2,
    parameter FOLD                = 4,
    // SP 800-90B cutoffs, for the min-entropy per raw sample assumed
    // (README.md, "The health tests"): H = 0.5, alpha = 2^-40. H is the
    // Basys 3 measurement (0.82) derated; alpha is the document's smallest
    // recommended rate, because a failure here is sticky.
    parameter RCT_C               = 81,
    parameter APT_C               = 823,
    // EN out of reset: 1 runs the source with no driver, which a seed
    // CSR read at boot needs.
    parameter EN_RESET            = 1,
    // 1: the simulation stand-in instead of the rings. NOT ENTROPY.
    parameter STANDIN_NOT_ENTROPY = 0,
    // A planted fault in the stand-in, for the tests; 0 otherwise.
    parameter SIM_FAULT           = 0
) (
    input  wire        clk,
    input  wire        rst_n,

    input  wire        req,
    input  wire        we,
    input  wire [11:0] addr,
    input  wire [63:0] wdata,
    input  wire [7:0]  be,
    output reg  [63:0] rdata,
    output reg         ready,

    output wire        irq,

    // The Zkr-shaped seed port.
    output wire [31:0] seed,
    input  wire        seed_rd,

    // Every raw sample, for a measurement harness: `raw_valid` is high in
    // the clock `raw` is a new sample, whatever the mode.
    output wire        raw,
    output wire        raw_valid
);
    localparam [31:0] ID      = 32'h474E_5254;
    localparam [31:0] VERSION = {STANDIN_NOT_ENTROPY != 0, 7'd0, 8'd0, 8'd1, 8'd0};
    localparam [7:0]  FOLD8   = COND ? 0 : FOLD;
    localparam [3:0]  MSG4    = COND ? MSG_BLOCKS : 0;
    localparam [4:0]  NRO5    = NRO;
    localparam [15:0] RCT16   = RCT_C;
    localparam [15:0] APT16   = APT_C;
    localparam [31:0] PARAMS  = {STANDIN_NOT_ENTROPY != 0, 7'd0, FOLD8, MSG4,
                                 3'd0, COND != 0, 3'd0, NRO5};
    localparam [31:0] CUTOFF  = {APT16, RCT16};

    localparam [1:0] BIST = 2'b00;
    localparam [1:0] WAIT = 2'b01;
    localparam [1:0] ES16 = 2'b10;
    localparam [1:0] DEAD = 2'b11;

    // -----------------------------------------------------------------
    // Control
    // -----------------------------------------------------------------
    reg        en, raw_mode, ie, eie;
    reg [15:0] div;
    reg        startup;     // the start-up test is running
    reg        error;
    reg        f_rct, f_apt, f_alt;
    reg        bist_latch;

    wire [8:0] dw     = addr[11:3];
    wire       action = req && !ready;
    wire       wr     = action && we;
    wire       rd     = action && !we;
    wire [63:0] mask  = {{8{be[7]}}, {8{be[6]}}, {8{be[5]}}, {8{be[4]}},
                         {8{be[3]}}, {8{be[2]}}, {8{be[1]}}, {8{be[0]}}};
    wire       lo     = |be[3:0];
    wire       hi     = |be[7:4];

    // CTRL is dw 2 low, DIV dw 3 low, DATA dw 3 high, RAW dw 4 low.
    wire [31:0] ctrl_w  = wdata[31:0] & mask[31:0];
    wire        ctrl_wr = wr && dw == 9'd2 && lo;
    wire        restart_req = ctrl_wr && be[1] && wdata[8];
    wire [31:0] ctrl_rd = {28'd0, eie, ie, raw_mode, en};
    wire [31:0] ctrl_new = (ctrl_rd & ~mask[31:0]) | ctrl_w;

    // Entering the start-up test: RESTART, EN rising, RAW falling.
    wire en_next  = ctrl_wr ? ctrl_new[0] : en;
    wire raw_next = ctrl_wr ? ctrl_new[1] : raw_mode;
    wire restart  = restart_req || (en_next && !en) || (raw_mode && !raw_next);
    // Emptying the output: all of the above, and stopping, and RAW.
    wire flush    = restart || !en_next || raw_next;

    // -----------------------------------------------------------------
    // The noise source and the sample clock
    // -----------------------------------------------------------------
    wire noise;
    trng_noise #(
        .NRO                 (NRO),
        .STANDIN_NOT_ENTROPY (STANDIN_NOT_ENTROPY),
        .SIM_FAULT           (SIM_FAULT)
    ) u_noise (
        .clk    (clk),
        .rst_n  (rst_n),
        .en     (en),
        .sample (noise)
    );

    // A down-counter to the next sample, so that `tick` is one comparison
    // with zero: a sum compared with DIV in the same clock was a late path
    // on an XC7A35T. DIV is read at each reload, so a new DIV applies from
    // the sample after the next.
    reg  [15:0] div_left;
    wire [15:0] div_eff = div == 16'd0 ? 16'd1 : div;
    wire        tick    = en && div_left == 16'd0;

    assign raw       = noise;
    assign raw_valid = tick;

    // -----------------------------------------------------------------
    // Health tests
    // -----------------------------------------------------------------
    wire        rct_fail, apt_fail, alt_fail, window_done;
    wire [15:0] run_max, apt_max;
    trng_health #(
        .RCT_C (RCT_C),
        .APT_C (APT_C),
        .APT_W (1024)
    ) u_health (
        .clk         (clk),
        .rst_n       (rst_n),
        .clear       (restart),
        .valid       (tick),
        .sample      (noise),
        .rct_fail    (rct_fail),
        .apt_fail    (apt_fail),
        .alt_fail    (alt_fail),
        .window_done (window_done),
        .run_max     (run_max),
        .apt_max     (apt_max)
    );
    wire any_fail = rct_fail || apt_fail || alt_fail;
    wire running  = en && !startup && !error;

    // -----------------------------------------------------------------
    // Conditioning and the pool
    // -----------------------------------------------------------------
    reg  [255:0] pool;
    reg  [3:0]   left;          // words in the pool, 0..8
    reg  [31:0]  data_q;
    reg          data_ok;
    reg  [31:0]  seed_q;
    reg  [1:0]   seed_n;        // 16-bit halves in seed_q, 0..2

    wire         blk_valid;
    wire [255:0] blk;
    wire         cond_busy;
    wire         kill     = flush || any_fail || error;
    wire         blk_take = blk_valid && left == 4'd0 && !kill;

    trng_cond #(
        .COND       (COND),
        .MSG_BLOCKS (MSG_BLOCKS),
        .FOLD       (FOLD)
    ) u_cond (
        .clk       (clk),
        .rst_n     (rst_n),
        .clear     (kill),
        .go        (running && !raw_mode && left == 4'd0),
        .valid     (tick),
        .sample    (noise),
        .blk_valid (blk_valid),
        .blk       (blk),
        .blk_take  (blk_take),
        .busy      (cond_busy)
    );

    // -----------------------------------------------------------------
    // The seed port
    // -----------------------------------------------------------------
    wire [1:0] opst = error                                   ? DEAD :
                      (!en || startup || raw_mode || bist_latch) ? BIST :
                      seed_n != 2'd0                          ? ES16 : WAIT;
    assign seed = {opst, 6'd0, STANDIN_NOT_ENTROPY != 0, 7'd0,
                   opst == ES16 ? seed_q[15:0] : 16'd0};
    wire seed_take = seed_rd && opst == ES16;

    // -----------------------------------------------------------------
    // The raw tap
    // -----------------------------------------------------------------
    reg [31:0] raw_sr;
    reg [5:0]  raw_n;
    reg [31:0] raw_q;
    reg        raw_ok;
    reg [15:0] raw_lost;

    // -----------------------------------------------------------------
    // Counters
    // -----------------------------------------------------------------
    reg [15:0] n_rct, n_apt, n_alt;
    reg [31:0] samples;

    // Consuming reads, by lane.
    wire take_data = rd && dw == 9'd3 && hi;
    wire take_raw  = rd && dw == 9'd4 && lo;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            en         <= EN_RESET != 0;
            raw_mode   <= 1'b0;
            ie         <= 1'b0;
            eie        <= 1'b0;
            div        <= SAMPLE_DIV;
            div_left   <= SAMPLE_DIV > 1 ? SAMPLE_DIV - 1 : 0;
            startup    <= EN_RESET != 0;
            error      <= 1'b0;
            f_rct      <= 1'b0;
            f_apt      <= 1'b0;
            f_alt      <= 1'b0;
            bist_latch <= 1'b0;
            pool       <= 256'd0;
            left       <= 4'd0;
            data_q     <= 32'd0;
            data_ok    <= 1'b0;
            seed_q     <= 32'd0;
            seed_n     <= 2'd0;
            raw_sr     <= 32'd0;
            raw_n      <= 6'd0;
            raw_q      <= 32'd0;
            raw_ok     <= 1'b0;
            raw_lost   <= 16'd0;
            n_rct      <= 16'd0;
            n_apt      <= 16'd0;
            n_alt      <= 16'd0;
            samples    <= 32'd0;
        end else begin
            // ---- control ----
            if (ctrl_wr) begin
                en       <= ctrl_new[0];
                raw_mode <= ctrl_new[1];
                ie       <= ctrl_new[2];
                eie      <= ctrl_new[3];
            end
            if (wr && dw == 9'd3 && lo)
                div <= (div & ~mask[15:0]) | (wdata[15:0] & mask[15:0]);

            div_left <= (!en || tick) ? div_eff - 16'd1 : div_left - 16'd1;

            // ---- the state of the source ----
            if (restart) begin
                startup <= 1'b1;
                error   <= 1'b0;
                f_rct   <= 1'b0;
                f_apt   <= 1'b0;
                f_alt   <= 1'b0;
                // A return to BIST from anywhere but reset is an alarm
                // the seed port holds until it is polled.
                bist_latch <= 1'b1;
                n_rct   <= 16'd0;
                n_apt   <= 16'd0;
                n_alt   <= 16'd0;
                samples <= 32'd0;
                raw_lost <= 16'd0;
            end else begin
                if (any_fail) begin
                    error <= 1'b1;
                    if (rct_fail) begin
                        f_rct <= 1'b1;
                        if (n_rct != 16'hFFFF) n_rct <= n_rct + 16'd1;
                    end
                    if (apt_fail) begin
                        f_apt <= 1'b1;
                        if (n_apt != 16'hFFFF) n_apt <= n_apt + 16'd1;
                    end
                    if (alt_fail) begin
                        f_alt <= 1'b1;
                        if (n_alt != 16'hFFFF) n_alt <= n_alt + 16'd1;
                    end
                end
                // The start-up test: one whole APT window, 1024 samples,
                // with no failure (a failure in it sets ERROR above and
                // ERROR outranks it).
                if (startup && window_done && !any_fail)
                    startup <= 1'b0;
                if (tick)
                    samples <= samples + 32'd1;
                if (seed_rd && opst == BIST && !startup && en && !raw_mode)
                    bist_latch <= 1'b0;
            end

            // ---- the pool and its two consumers ----
            if (flush || any_fail || error) begin
                pool    <= 256'd0;
                left    <= 4'd0;
                data_q  <= 32'd0;
                data_ok <= 1'b0;
                seed_q  <= 32'd0;
                seed_n  <= 2'd0;
            end else begin
                if (blk_take) begin
                    pool <= blk;
                    left <= 4'd8;
                end else if (left != 4'd0 && (seed_n == 2'd0 || !data_ok)) begin
                    pool <= {pool[223:0], 32'd0};
                    left <= left - 4'd1;
                end
                // The seed port first, then DATA, a word a clock.
                if (left != 4'd0 && seed_n == 2'd0) begin
                    seed_q <= pool[255:224];
                    seed_n <= 2'd2;
                end else if (seed_take) begin
                    seed_q <= {16'd0, seed_q[31:16]};
                    seed_n <= seed_n - 2'd1;
                end
                if (left != 4'd0 && seed_n != 2'd0 && !data_ok) begin
                    data_q  <= pool[255:224];
                    data_ok <= 1'b1;
                end else if (take_data && data_ok) begin
                    data_q  <= 32'd0;
                    data_ok <= 1'b0;
                end
            end

            // ---- the raw tap ----
            if (restart || !raw_mode) begin
                raw_sr <= 32'd0;
                raw_n  <= 6'd0;
                raw_q  <= 32'd0;
                raw_ok <= 1'b0;
            end else begin
                if (take_raw && raw_ok) begin
                    raw_q  <= 32'd0;
                    raw_ok <= 1'b0;
                end
                if (tick) begin
                    raw_sr <= {noise, raw_sr[31:1]};
                    if (raw_n == 6'd31) begin
                        raw_n <= 6'd0;
                        if (!raw_ok || take_raw) begin
                            raw_q  <= {noise, raw_sr[31:1]};
                            raw_ok <= 1'b1;
                        end else if (raw_lost != 16'hFFFF) begin
                            raw_lost <= raw_lost + 16'd1;
                        end
                    end else begin
                        raw_n <= raw_n + 6'd1;
                    end
                end
            end
        end
    end

    // -----------------------------------------------------------------
    // Reads
    // -----------------------------------------------------------------
    wire [31:0] status = {STANDIN_NOT_ENTROPY != 0, 21'd0, opst,
                          running, raw_ok, f_alt, f_apt, f_rct,
                          startup && en, error, data_ok};

    reg [63:0] rd_word;
    always @(*) begin
        case (dw)
            9'd0:    rd_word = {VERSION, ID};
            9'd1:    rd_word = {CUTOFF, PARAMS};
            9'd2:    rd_word = {status, ctrl_rd};
            9'd3:    rd_word = {data_q, 16'd0, div};
            9'd4:    rd_word = {16'd0, raw_lost, raw_q};
            9'd5:    rd_word = {16'd0, n_alt, n_apt, n_rct};
            9'd6:    rd_word = {apt_max, run_max, samples};
            default: rd_word = 64'd0;
        endcase
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ready <= 1'b0;
            rdata <= 64'd0;
        end else begin
            ready <= action;
            if (action)
                rdata <= we ? 64'd0 : rd_word;
        end
    end

    assign irq = (ie && data_ok) || (eie && error);
endmodule
