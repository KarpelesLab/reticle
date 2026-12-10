// trng_health — the continuous health tests on the raw binary samples,
// before any conditioning (NIST SP 800-90B §4.3 item 6).
//
// The Repetition Count Test, SP 800-90B §4.4.1
//   A is the first sample, B = 1; for each next sample X: if X = A then
//   B = B + 1, and B >= C is a failure; else A = X, B = 1. Implemented as
//   written, with C = RCT_C. A run is signalled once, when B reaches C.
//
// The Adaptive Proportion Test, SP 800-90B §4.4.2, binary
//   Windows of W = 1024 samples (the document's window for a binary
//   source): A is a window's first sample, B counts the samples equal to
//   A in the window, the first included, and B >= C is a failure. The
//   document lets a binary source also check W - B >= C, so that a value
//   occurring too often is caught in the window it occurs in; that is
//   done here, and it makes the test the same as counting both values,
//   ones and zeros, and failing when either count reaches C = APT_C. It
//   is what this block does: `n1` and the samples so far give both counts.
//
// An alternation test, developer-defined (SP 800-90B §4.3 item 8, §4.5)
//   §4.3 item 8 asks for tests of a source's known failure modes, and
//   names "periodic outputs like 101...01". Neither approved test sees a
//   0101 pattern: its runs are one long and its windows half ones. A ring
//   locked to the sampling clock fails exactly that way. So a third
//   counter counts consecutive changes, and RCT_C of them (RCT_C + 1
//   samples alternating) is a failure. Its false-positive rate is bounded
//   without the entropy estimate: for independent samples with
//   P(1) = p, a given run of n samples alternates with probability at
//   most 2 (p(1-p))^floor(n/2) <= 2 * 4^-floor(n/2), and with n = RCT_C + 1
//   >= 22 (RCT_C is at least 21 for any H <= 1 and alpha = 2^-20) that is
//   at most 2^-21, under the RCT's own alpha. That bound is this block's
//   arithmetic, not the document's.
//
// `window_done` pulses with the last sample of every APT window; trng.v
// counts the start-up test (§4.3 item 4: the continuous tests over at
// least 1024 consecutive samples) in windows of it.
//
// Telemetry for the measurement of a part, all since `clear`: the longest
// run (the RCT's B) and the most frequent value's count in any completed
// window (max of the two APT counts). Both saturate at 16 bits.
module trng_health #(
    parameter RCT_C = 41,
    parameter APT_C = 793,
    parameter APT_W = 1024
) (
    input  wire        clk,
    input  wire        rst_n,
    // Zero every test's state; the next sample starts afresh.
    input  wire        clear,
    // A raw sample to test, in the clock `valid` is high.
    input  wire        valid,
    input  wire        sample,
    // One clock each, in the clock after the failing sample.
    output reg         rct_fail,
    output reg         apt_fail,
    output reg         alt_fail,
    // One clock, after the last sample of an APT window.
    output reg         window_done,
    output reg  [15:0] run_max,
    output reg  [15:0] apt_max
);
    reg        have;    // a previous sample exists
    reg        a;       // the RCT's A: the previous sample
    reg [15:0] b;       // the RCT's B, saturating at RCT_C
    reg [15:0] alt;     // consecutive changes, saturating at RCT_C
    reg [15:0] n;       // samples in this APT window so far
    reg [15:0] n1;      // ones in this APT window so far

    wire [15:0] b_next   = (have && sample == a) ? (b == RCT_C ? b : b + 16'd1) : 16'd1;
    wire [15:0] alt_next = (have && sample != a) ? (alt == RCT_C ? alt : alt + 16'd1) : 16'd0;
    wire [15:0] n_next   = n + 16'd1;
    wire [15:0] n1_next  = n1 + {15'd0, sample};
    wire [15:0] n0_next  = n_next - n1_next;
    wire [15:0] hi_next  = n1_next > n0_next ? n1_next : n0_next;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            have        <= 1'b0;
            a           <= 1'b0;
            b           <= 16'd0;
            alt         <= 16'd0;
            n           <= 16'd0;
            n1          <= 16'd0;
            rct_fail    <= 1'b0;
            apt_fail    <= 1'b0;
            alt_fail    <= 1'b0;
            window_done <= 1'b0;
            run_max     <= 16'd0;
            apt_max     <= 16'd0;
        end else if (clear) begin
            have        <= 1'b0;
            a           <= 1'b0;
            b           <= 16'd0;
            alt         <= 16'd0;
            n           <= 16'd0;
            n1          <= 16'd0;
            rct_fail    <= 1'b0;
            apt_fail    <= 1'b0;
            alt_fail    <= 1'b0;
            window_done <= 1'b0;
            run_max     <= 16'd0;
            apt_max     <= 16'd0;
        end else begin
            rct_fail    <= 1'b0;
            apt_fail    <= 1'b0;
            alt_fail    <= 1'b0;
            window_done <= 1'b0;
            if (valid) begin
                have <= 1'b1;
                a    <= sample;
                b    <= b_next;
                alt  <= alt_next;
                // A run reaching the cutoff fails once, in the sample
                // that makes it C long.
                rct_fail <= b_next == RCT_C && b != RCT_C;
                alt_fail <= alt_next == RCT_C && alt != RCT_C;
                if (b_next > run_max)
                    run_max <= b_next;
                // Either count reaching C fails, once a window.
                apt_fail <= (n1_next == APT_C && n1 != APT_C)
                         || (n0_next == APT_C && (n - n1) != APT_C);
                if (n_next == APT_W) begin
                    window_done <= 1'b1;
                    n  <= 16'd0;
                    n1 <= 16'd0;
                    if (hi_next > apt_max)
                        apt_max <= hi_next;
                end else begin
                    n  <= n_next;
                    n1 <= n1_next;
                end
            end
        end
    end
endmodule
