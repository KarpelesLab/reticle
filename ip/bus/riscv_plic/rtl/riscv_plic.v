// riscv_plic — the RISC-V Platform-Level Interrupt Controller, with the
// register map a device tree's `riscv,plic0` (and `sifive,plic-1.0.0`)
// names, which is the one OpenSBI and Linux drive.
//
// Specified from the RISC-V Platform-Level Interrupt Controller
// Specification, version 1.0.0 (riscv-plic-spec, CC-BY-4.0). README.md
// says which statements are that document's and which are this block's
// own choices.
//
// Register map (byte offsets in a 64 MiB window; i a source, c a context)
//
//   0x000000 + 4*i                 priority[i]        PRIO_BITS, WARL
//   0x001000 + 4*(i/32)            pending, bit i%32  read only
//   0x002000 + 0x80*c + 4*(i/32)   enable[c], bit i%32
//   0x200000 + 0x1000*c            threshold[c]       PRIO_BITS, WARL
//   0x200004 + 0x1000*c            claim / complete for c
//
//   Source 0 does not exist: its priority, pending and enable bits read
//   zero. Every other offset reads zero and ignores a write. A register
//   is written a byte lane at a time under `be`.
//
// The bus
//   The 64-bit request/ready slave of `riscv_clint`: the master holds
//   `req`, `we`, `addr`, `wdata` and `be` until an edge sees `ready`,
//   which comes after one wait state. `addr` is a byte address with its
//   low three bits ignored. **`be` qualifies reads as well as writes**,
//   because one register here has a read side effect: a read claims
//   only when a lane of the claim register's half (be[7:4]) is selected,
//   so a 32-bit load of the threshold at +0 does not claim, and a
//   64-bit load of that doubleword does.
//
// Gateways
//   Level triggered. `src[i]` high with no request of source i in flight
//   sets pending[i] and puts the request in flight; a claim clears
//   pending; a completion ends the flight, after which a level still
//   high pends again. `src` must be synchronous to `clk`.
//
// The claim
//   For each context, the pending source that is enabled for it and
//   whose priority exceeds its threshold -- the highest priority winning
//   and the lowest ID breaking a tie -- is found by a tree of
//   comparisons, log2(SOURCES + 1) levels deep, into a register every
//   clock; `eip[c]` is that register being non-zero, and a claim read
//   returns it. The register is one clock behind the state it was
//   computed from, which no access can see: the bus performs an access
//   at most every other clock, and the clock between two refreshes it.
module riscv_plic #(
    // Interrupt sources, 1 .. SOURCES.
    parameter SOURCES   = 31,
    // Bits of a priority and of a threshold.
    parameter PRIO_BITS = 3,
    // Contexts: a hart in a privilege mode each.
    parameter CONTEXTS  = 2
) (
    input  wire                  clk,
    input  wire                  rst_n,

    input  wire                  req,
    input  wire                  we,
    input  wire [25:0]           addr,
    input  wire [63:0]           wdata,
    input  wire [7:0]            be,
    output reg  [63:0]           rdata,
    output reg                   ready,

    // src[i] is interrupt source i; there is no source 0.
    input  wire [SOURCES:1]      src,
    // One interrupt line per context.
    output wire [CONTEXTS-1:0]   eip
);
    localparam PB  = PRIO_BITS;
    localparam IDW = $clog2(SOURCES + 1);
    // Leaves of the claim tree: a power of two, leaf j is source j.
    localparam W   = 1 << IDW;
    // Contributors to a read: every source, every enable bit, every
    // context.
    localparam NPART = SOURCES + CONTEXTS * SOURCES + CONTEXTS;

    wire action = req && !ready;
    wire wr     = action && we;
    wire rd     = action && !we;

    // ---------------------------------------------------------------
    // Decode, once for each 32-bit half of the doubleword. Half h is
    // word {addr[25:3], h}.
    // ---------------------------------------------------------------
    wire [23:0] wa0 = {addr[25:3], 1'b0};
    wire [23:0] wa1 = {addr[25:3], 1'b1};

    wire        prio0 = wa0[23:10] == 14'd0;
    wire        prio1 = wa1[23:10] == 14'd0;
    wire        pend0 = wa0[23:5] == 19'h20;
    wire        pend1 = wa1[23:5] == 19'h20;
    // Enables: 32 words a context from word 0x800.
    wire [18:0] enc0  = wa0[23:5] - 19'h40;
    wire [18:0] enc1  = wa1[23:5] - 19'h40;
    wire        en0   = wa0[23:5] >= 19'h40 && enc0 < CONTEXTS;
    wire        en1   = wa1[23:5] >= 19'h40 && enc1 < CONTEXTS;
    // Threshold and claim: 1024 words a context from word 0x80000, page 0x200.
    wire [13:0] cxc0  = wa0[23:10] - 14'h200;
    wire [13:0] cxc1  = wa1[23:10] - 14'h200;
    wire        cx0   = wa0[23:10] >= 14'h200 && cxc0 < CONTEXTS;
    wire        cx1   = wa1[23:10] >= 14'h200 && cxc1 < CONTEXTS;

    wire [31:0] wd0 = wdata[31:0];
    wire [31:0] wd1 = wdata[63:32];
    wire        any0 = be[3:0] != 4'd0;
    wire        any1 = be[7:4] != 4'd0;
    // The byte lanes of each half, as a bit mask.
    wire [31:0] m0 = {{8{be[3]}}, {8{be[2]}}, {8{be[1]}}, {8{be[0]}}};
    wire [31:0] m1 = {{8{be[7]}}, {8{be[6]}}, {8{be[5]}}, {8{be[4]}}};

    // ---------------------------------------------------------------
    // State, flattened for the claim tree. Each bit has one driver.
    // ---------------------------------------------------------------
    wire [SOURCES*PB-1:0]       prio_v;
    wire [SOURCES-1:0]          pend_v;
    wire [CONTEXTS*SOURCES-1:0] en_v;
    wire [CONTEXTS*PB-1:0]      thr_v;
    wire [CONTEXTS*IDW-1:0]     best_v;
    // A claim read, and a completion write, at context c.
    wire [CONTEXTS-1:0]         claim_v;
    wire [CONTEXTS-1:0]         complete_v;
    // A completion's ID is a source's only if its upper bits are zero.
    wire                        wd1_small = (wd1 >> IDW) == 32'd0;
    // What each contributor puts on the 64 bits of a read.
    wire [64*NPART-1:0]         part;
    wire [63:0]                 rd_val;

    genvar i, c, b, k;
    generate
        // -----------------------------------------------------------
        // Sources: priority, pending, gateway.
        // -----------------------------------------------------------
        for (i = 1; i <= SOURCES; i = i + 1) begin : source
            localparam [9:0] ID   = i;
            localparam [4:0] WORD = i / 32;
            localparam       BIT  = i % 32;

            reg [PB-1:0] p;
            reg          pend;
            reg          flight;

            // This source claimed by context c, or completed through it.
            // "If the completion ID does not match an interrupt source
            // that is currently enabled for the target, the completion
            // is silently ignored."
            wire done_id = wd1_small && wd1[IDW-1:0] == ID[IDW-1:0];
            wire [CONTEXTS-1:0] cl;
            wire [CONTEXTS-1:0] co;
            for (c = 0; c < CONTEXTS; c = c + 1) begin : col
                assign cl[c] = claim_v[c] && best_v[c*IDW +: IDW] == ID[IDW-1:0];
                assign co[c] = complete_v[c] && en_v[c*SOURCES + i-1] && done_id;
            end

            wire wr_p0 = wr && prio0 && wa0[9:0] == ID && any0;
            wire wr_p1 = wr && prio1 && wa1[9:0] == ID && any1;

            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    p      <= {PB{1'b0}};
                    pend   <= 1'b0;
                    flight <= 1'b0;
                end else begin
                    if (wr_p0)
                        p <= (p & ~m0[PB-1:0]) | (wd0[PB-1:0] & m0[PB-1:0]);
                    else if (wr_p1)
                        p <= (p & ~m1[PB-1:0]) | (wd1[PB-1:0] & m1[PB-1:0]);

                    // The gateway: a level with nothing in flight pends.
                    // A claim needs a request in flight, so the two never
                    // meet; a completion and a new request can, and the
                    // request wins.
                    if (src[i] && !flight) begin
                        pend   <= 1'b1;
                        flight <= 1'b1;
                    end else begin
                        if (|cl) pend   <= 1'b0;
                        if (|co) flight <= 1'b0;
                    end
                end
            end

            assign prio_v[(i-1)*PB +: PB] = p;
            assign pend_v[i-1]            = pend;

            assign part[64*(i-1) +: 64] =
                  ((prio0 && wa0[9:0] == ID) ? {32'd0, {(32-PB){1'b0}}, p} : 64'd0)
                | ((prio1 && wa1[9:0] == ID) ? {{(32-PB){1'b0}}, p, 32'd0} : 64'd0)
                | ((pend0 && wa0[4:0] == WORD) ? ({63'd0, pend} << BIT)        : 64'd0)
                | ((pend1 && wa1[4:0] == WORD) ? ({63'd0, pend} << (32 + BIT)) : 64'd0);
        end

        // -----------------------------------------------------------
        // Contexts: enables, threshold, the claim tree, claim and
        // completion.
        // -----------------------------------------------------------
        for (c = 0; c < CONTEXTS; c = c + 1) begin : context
            reg [PB-1:0]  thr;
            reg [IDW-1:0] best;

            wire is0 = cx0 && cxc0 == c;
            wire is1 = cx1 && cxc1 == c;
            // Threshold: word 0 of the context, the low half.
            wire wr_thr  = wr && is0 && wa0[9:0] == 10'd0 && any0;
            // Claim / complete: word 1, the high half.
            wire at_cc   = is1 && wa1[9:0] == 10'd1 && any1;
            assign claim_v[c]    = rd && at_cc;
            assign complete_v[c] = wr && at_cc;

            for (i = 1; i <= SOURCES; i = i + 1) begin : enable
                localparam [9:0] ID   = i;
                localparam [4:0] WORD = i / 32;
                localparam       BIT  = i % 32;
                localparam       LANE = BIT / 8;

                reg e;
                always @(posedge clk or negedge rst_n) begin
                    if (!rst_n)
                        e <= 1'b0;
                    else if (wr && en0 && enc0 == c && wa0[4:0] == WORD && be[LANE])
                        e <= wd0[BIT];
                    else if (wr && en1 && enc1 == c && wa1[4:0] == WORD && be[4 + LANE])
                        e <= wd1[BIT];
                end
                assign en_v[c*SOURCES + i-1] = e;
                assign part[64*(SOURCES + c*SOURCES + i-1) +: 64] =
                      ((en0 && enc0 == c && wa0[4:0] == WORD) ? ({63'd0, e} << BIT)        : 64'd0)
                    | ((en1 && enc1 == c && wa1[4:0] == WORD) ? ({63'd0, e} << (32 + BIT)) : 64'd0);
            end

            // The tree's leaves: leaf k is source k's priority if it is
            // pending and enabled here, else zero; leaf 0, and any leaf
            // past SOURCES, is zero. The threshold is applied once, at
            // the root: if the highest priority does not exceed it, none
            // does, and if it does, the winner is the one that would win
            // among the sources over it.
            wire [W*PB-1:0] leaves;
            for (k = 0; k < W; k = k + 1) begin : leaf
                if (k >= 1 && k <= SOURCES) begin : used
                    wire [PB-1:0] pk = prio_v[(k-1)*PB +: PB];
                    wire ok = pend_v[k-1] && en_v[c*SOURCES + k-1];
                    assign leaves[k*PB +: PB] = ok ? pk : {PB{1'b0}};
                end else begin : unused
                    assign leaves[k*PB +: PB] = {PB{1'b0}};
                end
            end
            wire [PB-1:0]  top_p;
            wire [IDW-1:0] top_i;
            riscv_plic_tree #(.LEVELS(IDW), .PB(PB)) u_tree (
                .prio   (leaves),
                .best_p (top_p),
                .best_i (top_i)
            );
            wire [IDW-1:0] winner = (top_p > thr) ? top_i : {IDW{1'b0}};

            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    thr  <= {PB{1'b0}};
                    best <= {IDW{1'b0}};
                end else begin
                    best <= winner;
                    if (wr_thr)
                        thr <= (thr & ~m0[PB-1:0]) | (wd0[PB-1:0] & m0[PB-1:0]);
                end
            end

            assign thr_v[c*PB +: PB]    = thr;
            assign best_v[c*IDW +: IDW] = best;
            assign eip[c] = best != {IDW{1'b0}};
            assign part[64*(SOURCES + CONTEXTS*SOURCES + c) +: 64] =
                  ((is0 && wa0[9:0] == 10'd0) ? {32'd0, {(32-PB){1'b0}}, thr} : 64'd0)
                | ((is1 && wa1[9:0] == 10'd1) ? {{(32-IDW){1'b0}}, best, 32'd0} : 64'd0);
        end

        // -----------------------------------------------------------
        // The read: bit b is the OR of bit b of every contributor.
        // -----------------------------------------------------------
        for (b = 0; b < 64; b = b + 1) begin : bit_or
            wire [NPART-1:0] column;
            for (k = 0; k < NPART; k = k + 1) begin : of
                assign column[k] = part[64*k + b];
            end
            assign rd_val[b] = |column;
        end
    endgenerate

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ready <= 1'b0;
            rdata <= 64'd0;
        end else begin
            ready <= action;
            if (action)
                rdata <= we ? 64'd0 : rd_val;
        end
    end
endmodule

// The claim tree: the highest of 2**LEVELS priorities and its index, the
// lower index winning a tie. Each half is a tree one level shallower, so
// an index bit is chosen only at the level that decides it.
module riscv_plic_tree #(
    parameter LEVELS = 5,
    parameter PB     = 3
) (
    input  wire [(1 << LEVELS)*PB-1:0] prio,
    output wire [PB-1:0]               best_p,
    output wire [LEVELS-1:0]           best_i
);
    localparam HALF = (1 << LEVELS) / 2;

    generate
        if (LEVELS == 1) begin : pair
            wire [PB-1:0] a = prio[0 +: PB];
            wire [PB-1:0] b = prio[PB +: PB];
            wire left = a >= b;
            assign best_p = left ? a : b;
            assign best_i = !left;
        end else begin : halves
            wire [PB-1:0]     lp, rp;
            wire [LEVELS-2:0] li, ri;
            riscv_plic_tree #(.LEVELS(LEVELS - 1), .PB(PB)) u_lo (
                .prio   (prio[0 +: HALF*PB]),
                .best_p (lp),
                .best_i (li)
            );
            riscv_plic_tree #(.LEVELS(LEVELS - 1), .PB(PB)) u_hi (
                .prio   (prio[HALF*PB +: HALF*PB]),
                .best_p (rp),
                .best_i (ri)
            );
            wire left = lp >= rp;
            assign best_p = left ? lp : rp;
            assign best_i = left ? {1'b0, li} : {1'b1, ri};
        end
    endgenerate
endmodule
