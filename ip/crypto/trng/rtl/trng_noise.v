// trng_noise — the noise source: NRO free-running ring oscillators, each
// sampled in the system clock through a two-flop synchroniser, the
// sampled bits XORed into one raw sample a clock.
//
// NIST SP 800-90B §3.1.6 counts "a source with eight ring oscillators,
// where the sampled bits are ... XORed together" as ONE noise source, so
// `sample` is the noise source's output and everything after it (the
// health tests, the conditioner) sees one binary sample a clock, of
// which trng.v keeps one in DIV.
//
// The rings
//   Ring i is RING_LEN(i) stages, an odd number from the primes 3, 5, 7,
//   11, ...: stage 0 is a NAND of the last stage and `en`, the others are
//   inverters, so with `en` high the ring has an odd number of
//   inversions and no stable state, and with `en` low it settles (stage
//   0 high) and stops. Distinct prime lengths give rings with no common
//   small period, which is the usual answer to rings locking to one
//   another (the RISC-V scalar crypto spec's entropy-source appendix
//   names that hazard, "Huyghens synchronization"); whether the rings on
//   a part lock is a measurement, not a claim this file makes.
//
//   Every stage net is `(* keep *)`. The flow keeps a ring without it
//   (the AIG cover makes every net on a cycle that does not settle a
//   boundary, src/synth/aig/blast.rs), but that is how it happens to
//   work, and `keep` is the promise (src/synth/keep.rs): a kept net
//   keeps its own driver, so each stage is its own lookup table. README.md,
//   "Through the flow", has what `reticle fpga` made of it.
//   The rings are meant: `ALLOW_COMBINATORIAL_LOOPS` on `s` (Vivado's
//   attribute) tells synthesis's loop check (S0047, src/synth/loops.rs)
//   not to warn about them.
//
// The sampling
//   Each ring output goes through two flip-flops in `clk` (the first may
//   go metastable; the second gives it a clock to resolve), and the NRO
//   second-stage bits are XORed and registered: `sample` is a new raw
//   bit every clock, three clocks after the rings were sampled. The
//   timing analysis of `reticle fpga` cuts a combinational loop where it
//   meets it (src/fpga/route.rs, `analyse`) and times what is left: a
//   path that starts somewhere in a ring, runs round it to the cut and
//   ends at the first synchroniser flip-flop. It is no path at all (the
//   input is asynchronous, which is what the two flops are for), and on
//   the Basys 3 build it is the one late endpoint the flow reports.
//   README.md, "Through the flow", has the reading this replaced.
//
// The simulation stand-in — NOT ENTROPY
//   No simulator here can run a ring: a loop of zero-delay inverters
//   either hangs an event-driven engine or is refused as a combinational
//   loop by the compiled one. With STANDIN_NOT_ENTROPY = 1 the rings are
//   not built at all and `trng_standin_NOT_ENTROPY` drives the
//   synchronisers instead: a 64-bit xorshift generator, deterministic, a
//   fixed seed, PREDICTABLE BY ANYONE WHO READS THIS FILE. It exists so
//   that the health tests, the conditioner and the register interface can
//   be simulated. It is selected only by that parameter, which defaults
//   to 0 everywhere, and a build with it says so in every register that
//   describes the block (trng.v, VERSION[31], PARAMS[31], STATUS[31],
//   seed[23]); README.md, "The stand-in", has the interlocks.
//
//   SIM_FAULT plants a fault in the stand-in, for the tests of the health
//   tests: 0 none, 1 stuck at zero, 2 biased (each sample 1 with
//   probability 7/8), 3 alternating (0101...), 4 healthy for 4096
//   steps and then stuck at zero. It has no effect on the
//   rings.
module trng_noise #(
    // Ring oscillators, 2 to 16.
    parameter NRO                 = 8,
    // 1: the deterministic stand-in instead of the rings. NOT ENTROPY.
    parameter STANDIN_NOT_ENTROPY = 0,
    // A planted fault in the stand-in (above); 0 in any real build.
    parameter SIM_FAULT           = 0
) (
    input  wire clk,
    input  wire rst_n,
    // The rings run while this is high.
    input  wire en,
    // The raw sample, a new one every clock.
    output reg  sample
);
    // The ring lengths: the odd primes from 3.
    function integer ring_len;
        input integer i;
        case (i)
            0:  ring_len = 3;
            1:  ring_len = 5;
            2:  ring_len = 7;
            3:  ring_len = 11;
            4:  ring_len = 13;
            5:  ring_len = 17;
            6:  ring_len = 19;
            7:  ring_len = 23;
            8:  ring_len = 29;
            9:  ring_len = 31;
            10: ring_len = 37;
            11: ring_len = 41;
            12: ring_len = 43;
            13: ring_len = 47;
            14: ring_len = 53;
            default: ring_len = 59;
        endcase
    endfunction

    // What the synchronisers sample: the rings, or the stand-in.
    wire [NRO-1:0] osc;

    genvar r;
    generate
        if (STANDIN_NOT_ENTROPY) begin : standin
            trng_standin_NOT_ENTROPY #(
                .N         (NRO),
                .SIM_FAULT (SIM_FAULT)
            ) u_standin (
                .clk   (clk),
                .rst_n (rst_n),
                .en    (en),
                .bits  (osc)
            );
        end else begin : rings
            for (r = 0; r < NRO; r = r + 1) begin : ring
                trng_ring #(.STAGES (ring_len(r))) u_ring (
                    .en  (en),
                    .out (osc[r])
                );
            end
        end
    endgenerate

    // Two flip-flops a ring, then the XOR, registered.
    (* ASYNC_REG = "TRUE" *) reg [NRO-1:0] meta;
    (* ASYNC_REG = "TRUE" *) reg [NRO-1:0] sync;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            meta   <= {NRO{1'b0}};
            sync   <= {NRO{1'b0}};
            sample <= 1'b0;
        end else begin
            meta   <= osc;
            sync   <= meta;
            sample <= ^sync;
        end
    end
endmodule

// trng_ring — one ring oscillator of STAGES (odd) stages: a NAND with `en`
// and STAGES - 1 inverters. A deliberate combinational loop; see
// trng_noise above. Never simulate it: it is the reason the stand-in
// exists.
module trng_ring #(
    parameter STAGES = 3
) (
    input  wire en,
    output wire out
);
    (* keep, ALLOW_COMBINATORIAL_LOOPS = "TRUE" *) wire [STAGES-1:0] s;

    assign s[0] = ~(s[STAGES-1] & en);
    genvar k;
    generate
        for (k = 1; k < STAGES; k = k + 1) begin : stage
            assign s[k] = ~s[k-1];
        end
    endgenerate

    assign out = s[STAGES-1];
endmodule

// trng_standin_NOT_ENTROPY — THE SIMULATION STAND-IN. NOT A RANDOM NUMBER
// GENERATOR. NOT ENTROPY. Every bit it produces follows from a constant
// in this file.
//
// A 64-bit xorshift generator (shifts 13, 7, 17), one step a clock while
// `en` is high, its low N bits on `bits`; it holds while `en` is low, as
// a stopped ring would. SIM_FAULT replaces that with a planted fault
// whose XOR over `bits` is: 1 always zero; 2 one with probability 7/8
// (the generator's low three bits under 7); 3 alternating, a change
// every clock; 4 healthy for 4096 steps, then always zero (a source that
// dies while running).
module trng_standin_NOT_ENTROPY #(
    parameter N         = 8,
    parameter SIM_FAULT = 0
) (
    input  wire         clk,
    input  wire         rst_n,
    input  wire         en,
    output wire [N-1:0] bits
);
    reg  [63:0] x;
    reg         alt;
    reg  [12:0] steps;
    wire [63:0] x1 = x ^ (x << 13);
    wire [63:0] x2 = x1 ^ (x1 >> 7);
    wire [63:0] x3 = x2 ^ (x2 << 17);

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            x     <= 64'h9E37_79B9_7F4A_7C15;
            alt   <= 1'b0;
            steps <= 13'd0;
        end else if (en) begin
            x     <= x3;
            alt   <= ~alt;
            if (!steps[12])
                steps <= steps + 13'd1;
        end
    end

    wire biased = x[2:0] < 3'd7;

    assign bits = SIM_FAULT == 1 ? {N{1'b0}} :
                  SIM_FAULT == 2 ? {{(N-1){1'b0}}, biased} :
                  SIM_FAULT == 3 ? {{(N-1){1'b0}}, alt} :
                  SIM_FAULT == 4 && steps[12] ? {N{1'b0}} :
                  x[N-1:0];
endmodule
