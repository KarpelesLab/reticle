// rv64imac_cache — a set-associative, write-through cache engine shared by
// `rv64imac_icache` and `rv64imac_dcache`. It is a STANDALONE block: it is
// not yet wired into `rv64imac.v` (that is a later, deliberate step), and
// this header is the contract that step follows.
//
// What it does
//   It sits between a requester (the hart) and a next-level memory, with
//   the SAME request/ready handshake on both sides as `rv64imac`'s
//   `imem_*` and `dmem_*` ports: the requester holds a request and its
//   address until a rising edge sees `*_ready`, and that edge is the
//   transfer. Addresses are 64-bit doubleword aligned, data is 64 bits,
//   and `*_be` has eight lanes.
//
//   hart side   `c_req` with `c_addr` (and, when writing, `c_we`, `c_be`,
//               `c_wdata`) is answered on `c_ready` / `c_rdata`. Reads
//               return the whole doubleword; the requester takes its own
//               lanes from it, exactly as the core does off `dmem_rdata`.
//   memory side `mem_req` with `mem_addr` / `mem_we` / `mem_be` /
//               `mem_wdata`, answered on `mem_ready` / `mem_rdata`. A line
//               is filled a doubleword per transfer, reading whole
//               doublewords (`mem_be` = `8'hFF`), the same way a page-table
//               read asks for all eight lanes. This port chains straight
//               to whatever answered the core before.
//
// Microarchitecture
//   `SETS` sets, `WAYS` ways, `LINE_WORDS` doublewords per line, all powers
//   of two (`SETS` >= 2, `WAYS` >= 1, `LINE_WORDS` >= 2). The address splits
//   into, from the bottom: 3 byte bits (always zero, doubleword aligned),
//   `log2(LINE_WORDS)` word-in-line bits, `log2(SETS)` index bits, and the
//   rest is the tag.
//
//   Per way the data array is an inferred single-write-port synchronous RAM
//   (one clocked read into a register, one clocked write), the `ram_sdp` /
//   register-file idiom, so it maps to block RAM rather than a wall of
//   flip-flops. The tag array is read asynchronously (distributed RAM) on
//   the request's own address in the clock the request is taken, compared
//   there, and the hit registered (`r_hit`): with the tags in block RAM the
//   compare came after the RAM's clock-to-out in LOOK, and went on through
//   `c_ready` into the pipeline, which was the cached build's longest path.
//   The answer comes in the same clock as before, because nothing a compare
//   in LOOK would read changes between the two clocks: a tag is written
//   only in FILL, and the valid bits only in FILL or by an invalidation in
//   an IDLE clock, which takes no request.
//
//   Tags read a clock ahead (`EARLY = 1`, the D-cache's). Read on the live
//   address, the tags' distributed RAM put its read address, the core's
//   `m_result`, on the read-address pins of 72 RAM64M, and the placer
//   pulled that register beside the RAMs, away from the X stage that loads
//   it: the cached build's latest path. With EARLY the tags are in two block RAMs written
//   alike at a fill, read synchronously, one on `c_xaddr` (the core's X
//   address, which is the next access's) and one on the live address, each
//   index registered beside what it read (`pa_idx`, `pb_idx`). A request is
//   compared on whichever read was made on its index at the last edge, and
//   waits a clock in IDLE when neither was (`tags_ok`): an access in its
//   first clock in M finds X's read, one later in M or a walker's PTE read
//   finds the live read of the clock before, and only an address that
//   changed on the edge before and was not X's waits. A read is never
//   stale when compared: a tag is written only on the last edge of FILL,
//   and the next compare is in IDLE, after DONE, on reads made after it.
//
//   The valid bits are a packed `SETS`-wide vector of flip-flops per way, because a line must be
//   invalidated in one cycle and a RAM cannot be bulk-cleared; they are the
//   only per-line flip-flops. Replacement is a global round-robin victim,
//   biased to fill an invalid way first; any policy is correct, this one is
//   cheap.
//
//   The access takes a small fixed walk: IDLE latches the request and
//   starts the array read; LOOK compares the tags; a read hit answers in
//   LOOK; a read miss fills the line (FILL) and answers the requested word;
//   a write goes through to memory (WRTHRU); an uncacheable access bypasses
//   (BYPASS). DONE presents the answer from a register, so `c_ready` is a
//   function of registered state only and never combinationally depends on
//   `mem_ready` — there is no through-path and no loop. The least latency is
//   one wait state (a hit answers the cycle after the request), which is
//   exactly the clocked-memory behaviour `rv64imac`'s bus already tolerates.
//
// Write policy: write-through, no write-allocate, and why
//   This is a single-hart system with no DMA and no cache coherency to keep,
//   and its LR/SC reservation is one physical doubleword that the core
//   tracks on the bus, not here. Write-through keeps the cache contents
//   equal to memory at every instant: every store reaches memory in order,
//   and a cached doubleword always matches memory. So the core's existing
//   bus-level reservation and AMO logic is unaffected — an LR reads the same
//   value whether it hits or misses, and an SC's store reaches memory like
//   any other. A write-back cache would be correct too but would have to
//   force LR/SC/AMO to memory, or widen the reservation granule to cover a
//   dirty line, to preserve that model; write-through needs neither and is
//   the simplest safe choice, so it is the one taken.
//
//   On a write hit the cached word is updated (read-modify-merged with
//   `c_be`, so the data array only ever takes full-doubleword writes and
//   needs no byte-write-enable) and the store is sent through. On a write
//   miss nothing is allocated; the store is sent through. A read miss fills
//   the line read-only — it has no memory side effects, so a speculative
//   fetch or load whose result is thrown away is safe, which is the
//   `imem_*` contract (a request cannot be withdrawn, but its answer may be
//   discarded).
//
// Cacheability and invalidation
//   `c_cacheable` low makes the access bypass the cache entirely: the
//   request (address, `c_we`, `c_be`, `c_wdata`) is forwarded to memory
//   unchanged — the byte lanes included, so a device whose reads have side
//   effects still decodes them — and nothing is looked up or allocated.
//   Integration drives it from the core's PMA/address decode so that MMIO is
//   never cached. `c_inval` clears every valid bit: that is what the core
//   must drive for FENCE.I (on the I-cache) and for SFENCE.VMA and a write to
//   `satp` (on the D-cache). It is applied while the cache is idle; a pulse
//   raised while the cache is mid-access is latched (`inval_pend`) and
//   applied the moment the cache next returns to idle, and no request is
//   accepted until it has been — so a one-cycle pulse is enough even when a
//   speculative fill is in flight (the I-cache fetches ahead, so FENCE.I can
//   land on it mid-fill), and the freshly filled line is dropped too. A fence
//   drains the pipeline, so the cache is usually idle already.
//
// Integration contract (the later round)
//   Rename the core's memory ports and splice a cache into each:
//     I side  core.imem_* -> icache c-side (imem_*); icache mem-side ->
//             the net that fed the core's imem_* before.
//     D side  core.dmem_* -> dcache c-side (dmem_*); dcache mem-side ->
//             the net that fed the core's dmem_* before.
//   New core-driven inputs: `icache.inval` from FENCE.I, `dcache.inval`
//   from SFENCE.VMA / `satp` writes, and `dcache.cacheable` from the
//   address decode (deassert for the device window). Nothing on the
//   hart-facing side of the handshake changes, so the splice is a drop-in.
//   Coherency/reservation caveat: correctness relies on write-through
//   keeping cache == memory; do not change the policy without revisiting the
//   LR/SC reservation model above.
module rv64imac_cache #(
    // Sets, ways and doublewords per line; powers of two.
    parameter SETS       = 64,
    parameter WAYS       = 2,
    parameter LINE_WORDS = 4,
    // How the tags are read; see "Tags read a clock ahead" above. 0: in
    // distributed RAM, asynchronously on the live address. 1: in block
    // RAM, synchronously, a clock ahead, on `c_xaddr` and on the address
    // of the clock before.
    parameter EARLY      = 0
) (
    input  wire        clk,
    input  wire        rst_n,

    // Hart-facing port: the core's `imem_*` / `dmem_*`, directions flipped.
    input  wire        c_inval,
    input  wire        c_cacheable,
    input  wire        c_req,
    input  wire        c_we,
    input  wire [7:0]  c_be,
    input  wire [63:0] c_addr,
    // With EARLY: the address a request may carry in the next clock (the
    // core's X stage's), whose tags are read on this clock's edge. Only a
    // hint: a request that does not carry it waits a clock for its tags.
    input  wire [63:0] c_xaddr,
    input  wire [63:0] c_wdata,
    output wire        c_ready,
    output wire [63:0] c_rdata,

    // Memory-facing port: the same handshake to the next level.
    output wire        mem_req,
    output wire        mem_we,
    output wire [7:0]  mem_be,
    output wire [63:0] mem_addr,
    output wire [63:0] mem_wdata,
    input  wire        mem_ready,
    input  wire [63:0] mem_rdata
);
    localparam WOFF = $clog2(LINE_WORDS);
    localparam IDX  = $clog2(SETS);
    localparam TAG  = 64 - 3 - WOFF - IDX;
    localparam WB   = (WAYS < 2) ? 1 : $clog2(WAYS);
    localparam DAW  = IDX + WOFF;

    localparam [2:0] S_IDLE   = 3'd0;
    localparam [2:0] S_LOOK   = 3'd1;
    localparam [2:0] S_FILL   = 3'd2;
    localparam [2:0] S_WRTHRU = 3'd3;
    localparam [2:0] S_BYPASS = 3'd4;
    localparam [2:0] S_DONE   = 3'd5;

    reg  [2:0]  state;
    reg  [63:0] r_addr;
    reg         r_we;
    reg  [7:0]  r_be;
    reg  [63:0] r_wdata;
    reg         r_cache;
    reg  [63:0] r_resp;
    reg  [WOFF-1:0] fill_cnt;
    reg  [WB-1:0]   r_way;
    reg  [WB-1:0]   victim;
    // A `c_inval` raised while the cache is busy is remembered here and
    // applied the moment the cache is next idle. No request is taken while it
    // is pending, so a line filled after the pulse is still dropped.
    reg             inval_pend;

    // The request's fields, held stable by the requester for the access.
    wire [IDX-1:0]  index      = r_addr[3+WOFF +: IDX];
    wire [WOFF-1:0] r_word     = r_addr[3 +: WOFF];
    wire [TAG-1:0]  r_tag      = r_addr[3+WOFF+IDX +: TAG];
    wire [IDX-1:0]  live_index = c_addr[3+WOFF +: IDX];
    wire [WOFF-1:0] live_word  = c_addr[3 +: WOFF];
    wire [TAG-1:0]  live_tag   = c_addr[3+WOFF+IDX +: TAG];
    wire [IDX-1:0]  x_index    = c_xaddr[3+WOFF +: IDX];

    // With EARLY, which index each port's tags were read on at the last
    // edge, and whether either is the live request's: a request is taken
    // only once its tags have been read (`tags_ok`).
    reg  [IDX-1:0]  pa_idx, pb_idx;
    wire            use_a   = (EARLY != 0) & (pa_idx == live_index);
    wire            tags_ok = (EARLY == 0) | use_a | (pb_idx == live_index);
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            pa_idx <= {IDX{1'b0}};
            pb_idx <= {IDX{1'b0}};
        end else begin
            pa_idx <= x_index;
            pb_idx <= live_index;
        end
    end

    // Lanes of `r_be` spread to the 64 data bits they cover.
    wire [63:0] be_mask = {{8{r_be[7]}}, {8{r_be[6]}}, {8{r_be[5]}}, {8{r_be[4]}},
                           {8{r_be[3]}}, {8{r_be[2]}}, {8{r_be[1]}}, {8{r_be[0]}}};

    wire [WAYS-1:0]    way_hit;
    wire [WAYS-1:0]    way_hit_live;   // on `c_addr`, in the clock it is taken
    reg  [WAYS-1:0]    r_hit;          // ... registered: `way_hit` in LOOK
    wire [WAYS-1:0]    way_valid;
    wire [WAYS*64-1:0] way_data;

    // The hitting way's data, ORed together (ways are disjoint, so at most
    // one bit of `way_hit` is set and no priority is needed). A fixed `[63:0]`
    // slice of a shifting copy, never a part-select on a loop variable.
    reg  [63:0]        hit_data;
    reg  [WAYS*64-1:0] sh_d;
    reg  [WAYS-1:0]    sh_h;
    integer            di;
    always @(*) begin
        hit_data = 64'd0;
        sh_d     = way_data;
        sh_h     = way_hit;
        for (di = 0; di < WAYS; di = di + 1) begin
            hit_data = hit_data | (sh_d[63:0] & {64{sh_h[0]}});
            sh_d     = sh_d >> 64;
            sh_h     = sh_h >> 1;
        end
    end

    // The word written back on a write hit: the old word with the written
    // lanes replaced. So the data array only ever stores full doublewords.
    wire [63:0] merged = (hit_data & ~be_mask) | (r_wdata & be_mask);
    wire        hit    = |way_hit;

    // The way to fill: the first invalid way at this index, else the
    // round-robin victim.
    reg  [WB-1:0]   fill_way;
    reg             fill_found;
    reg  [WB-1:0]   fill_idx;
    reg  [WAYS-1:0] sh_v;
    integer         vi;
    always @(*) begin
        fill_way   = victim;
        fill_found = 1'b0;
        fill_idx   = {WB{1'b0}};
        sh_v       = way_valid;
        for (vi = 0; vi < WAYS; vi = vi + 1) begin
            if (~sh_v[0] & ~fill_found) begin
                fill_way   = fill_idx;
                fill_found = 1'b1;
            end
            sh_v     = sh_v >> 1;
            fill_idx = fill_idx + 1'b1;
        end
    end

    // The line is a power of two long, so its last word is all ones.
    wire fill_last = (fill_cnt == {WOFF{1'b1}});

    // An invalidation is pending (now, or latched from a pulse during an
    // access) and the cache is idle, so it is applied this cycle and no
    // request is taken.
    wire do_inval = (state == S_IDLE) & (c_inval | inval_pend);

    // Per-way storage. Tag and data are inferred RAMs; valid bits are the
    // only per-line flip-flops.
    genvar gw;
    generate
        for (gw = 0; gw < WAYS; gw = gw + 1) begin : g_way
            reg [SETS-1:0] vld;
            reg [TAG-1:0]  tag_mem [0:SETS-1];
            reg [63:0]     data_mem [0:(SETS*LINE_WORDS)-1];
            reg [63:0]     data_q;

            wire sel      = (r_way == gw[WB-1:0]);
            wire wr_hit   = (state == S_LOOK) & r_cache & r_we & way_hit[gw];
            wire wr_fill  = (state == S_FILL) & mem_ready & sel;
            wire arr_we   = wr_hit | wr_fill;
            wire [DAW-1:0] arr_wa = wr_fill ? {index, fill_cnt} : {index, r_word};
            wire [63:0]    arr_wd = wr_fill ? mem_rdata : merged;
            wire [DAW-1:0] arr_ra = {live_index, live_word};

            always @(posedge clk) begin
                if (arr_we) data_mem[arr_wa] <= arr_wd;
                data_q <= data_mem[arr_ra];
            end

            // The tags: with EARLY = 0 one distributed RAM read on the
            // live index; with EARLY = 1 two block RAMs written alike, one
            // read on X's index and one on the live index, each a clock
            // before the compare.
            wire [TAG-1:0] tag_live;
            if (EARLY == 0) begin : g_tag_async
                always @(posedge clk) begin
                    if (wr_fill & fill_last) tag_mem[index] <= r_tag;
                end
                assign tag_live = tag_mem[live_index];
            end else begin : g_tag_early
                reg [TAG-1:0] tag_a [0:SETS-1];
                reg [TAG-1:0] tag_b [0:SETS-1];
                reg [TAG-1:0] ta_q, tb_q;
                always @(posedge clk) begin
                    if (wr_fill & fill_last) tag_a[index] <= r_tag;
                    ta_q <= tag_a[x_index];
                end
                always @(posedge clk) begin
                    if (wr_fill & fill_last) tag_b[index] <= r_tag;
                    tb_q <= tag_b[live_index];
                end
                assign tag_live = use_a ? ta_q : tb_q;
            end

            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    vld <= {SETS{1'b0}};
                end else if (do_inval) begin
                    vld <= {SETS{1'b0}};
                end else if (wr_fill & fill_last) begin
                    vld[index] <= 1'b1;
                end
            end

            assign way_hit_live[gw]       = vld[live_index]
                                          & (tag_live == live_tag);
            assign way_hit[gw]            = r_hit[gw];
            assign way_valid[gw]          = vld[index];
            assign way_data[gw*64 +: 64]  = data_q;
        end
    endgenerate

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state    <= S_IDLE;
            r_addr   <= 64'd0;
            r_we     <= 1'b0;
            r_be     <= 8'd0;
            r_wdata  <= 64'd0;
            r_cache  <= 1'b0;
            r_resp   <= 64'd0;
            fill_cnt <= {WOFF{1'b0}};
            r_way    <= {WB{1'b0}};
            victim   <= {WB{1'b0}};
            inval_pend <= 1'b0;
            r_hit    <= {WAYS{1'b0}};
        end else begin
            // Latch an invalidation request until the cache is idle and it is
            // applied (`do_inval`, in the per-way blocks).
            if (c_inval)                  inval_pend <= 1'b1;
            else if (state == S_IDLE)     inval_pend <= 1'b0;

            case (state)
                S_IDLE: begin
                    if (c_inval | inval_pend) begin
                        // Valids cleared by `do_inval`; take no request while
                        // one is pending, so no line is filled before it lands.
                    end else if (c_req & tags_ok) begin
                        r_addr  <= c_addr;
                        r_we    <= c_we;
                        r_be    <= c_be;
                        r_wdata <= c_wdata;
                        r_cache <= c_cacheable;
                        r_hit   <= way_hit_live;
                        state   <= S_LOOK;
                    end
                end
                S_LOOK: begin
                    if (!r_cache) begin
                        state <= r_we ? S_WRTHRU : S_BYPASS;
                    end else if (r_we) begin
                        // A write hit also updates the array, via wr_hit.
                        state <= S_WRTHRU;
                    end else if (hit) begin
                        state <= S_IDLE;
                    end else begin
                        r_way    <= fill_way;
                        fill_cnt <= {WOFF{1'b0}};
                        state    <= S_FILL;
                    end
                end
                S_FILL: begin
                    if (mem_ready) begin
                        if (fill_cnt == r_word) r_resp <= mem_rdata;
                        if (fill_last) begin
                            victim <= victim + 1'b1;
                            state  <= S_DONE;
                        end else begin
                            fill_cnt <= fill_cnt + 1'b1;
                        end
                    end
                end
                S_WRTHRU: begin
                    if (mem_ready) state <= S_DONE;
                end
                S_BYPASS: begin
                    if (mem_ready) begin
                        r_resp <= mem_rdata;
                        state  <= S_DONE;
                    end
                end
                S_DONE: begin
                    state <= S_IDLE;
                end
                default: state <= S_IDLE;
            endcase
        end
    end

    assign c_ready   = (state == S_DONE)
                     | ((state == S_LOOK) & r_cache & ~r_we & hit);
    assign c_rdata   = (state == S_LOOK) ? hit_data : r_resp;

    assign mem_req   = (state == S_FILL) | (state == S_WRTHRU) | (state == S_BYPASS);
    assign mem_we    = (state == S_WRTHRU);
    assign mem_be    = (state == S_FILL) ? 8'hFF : r_be;
    assign mem_wdata = r_wdata;
    assign mem_addr  = (state == S_FILL)
                     ? {r_addr[63:3+WOFF], fill_cnt, 3'b000}
                     : {r_addr[63:3], 3'b000};
endmodule
