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
//   is what this block does, with a counter for each.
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
//   >= 22 (RCT_C is at least 21 for any H <= 1 and alpha <= 2^-20) that
//   is at most 2^-21; at the default RCT_C of 81, at most 2^-81. That bound is this block's
//   arithmetic, not the document's.
//
// `window_done` pulses with the last sample of every APT window; trng.v
// counts the start-up test (§4.3 item 4: the continuous tests over at
// least 1024 consecutive samples) in windows of it.
//
// Every test compares a registered count against a constant, so its path
// is one comparison long: the first build on an XC7A35T, which subtracted
// to get the zeros and compared counts with each other in the same clock,
// timed at 11.06 ns against 10.
//
// Telemetry for the measurement of a part, all since `clear`: the longest
// run (the RCT's B) and the most frequent value's count in any completed
// window (max of the two APT counts). Both are a few clocks behind the
// samples, and saturate at 16 bits.
module trng_health #(
    parameter RCT_C = 81,
    parameter APT_C = 823,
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
    reg [15:0] n0;      // zeros in this APT window so far
    // The window maximum's pipeline: a completed window's two counts,
    // then the larger, then against apt_max.
    reg [15:0] w1, w0, whi;
    reg        p1, p2;

    wire same = have && sample == a;
    wire diff = have && sample != a;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            have        <= 1'b0;
            a           <= 1'b0;
            b           <= 16'd0;
            alt         <= 16'd0;
            n           <= 16'd0;
            n1          <= 16'd0;
            n0          <= 16'd0;
            w1          <= 16'd0;
            w0          <= 16'd0;
            whi         <= 16'd0;
            p1          <= 1'b0;
            p2          <= 1'b0;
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
            n0          <= 16'd0;
            w1          <= 16'd0;
            w0          <= 16'd0;
            whi         <= 16'd0;
            p1          <= 1'b0;
            p2          <= 1'b0;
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
            // The telemetry, behind the tests.
            if (b > run_max)
                run_max <= b;
            p1  <= 1'b0;
            p2  <= p1;
            whi <= w1 > w0 ? w1 : w0;
            if (p2 && whi > apt_max)
                apt_max <= whi;
            if (valid) begin
                have <= 1'b1;
                a    <= sample;
                // A run reaching the cutoff fails once, with the sample
                // that makes it C long: B was C - 1 and this one repeats.
                // B saturates at C, so a longer run does not fail again.
                b        <= same ? (b == RCT_C ? b : b + 16'd1) : 16'd1;
                rct_fail <= same && b == RCT_C - 1;
                alt      <= diff ? (alt == RCT_C ? alt : alt + 16'd1) : 16'd0;
                alt_fail <= diff && alt == RCT_C - 1;
                // Either count reaching C fails, once a window.
                apt_fail <= sample ? n1 == APT_C - 1 : n0 == APT_C - 1;
                if (n == APT_W - 1) begin
                    window_done <= 1'b1;
                    w1 <= n1 + {15'd0, sample};
                    w0 <= n0 + {15'd0, !sample};
                    p1 <= 1'b1;
                    n  <= 16'd0;
                    n1 <= 16'd0;
                    n0 <= 16'd0;
                end else begin
                    n  <= n + 16'd1;
                    n1 <= n1 + {15'd0, sample};
                    n0 <= n0 + {15'd0, !sample};
                end
            end
        end
    end
endmodule
