// n64_sd_cache — the cartridge ROM on an SD card, cached in the SDRAM the
// console does not otherwise use. It sits between `n64_cart_sd` and two
// things `n64_core` already has: the `sd_host` and the SDRAM's ROM client
// port, which is idle when the ROM does not live in the SDRAM.
//
// Why it exists
//   `sd_extent_reader`'s cache is 2**CACHE_BITS blocks of block RAM, a
//   few kilobytes, so a game re-reads the card for nearly everything it
//   loads, a block and a command at a time. Beside RDRAM and its ninth
//   bits a 32 MiB SDRAM has some 20 MiB that nothing uses when the ROM
//   comes from a card. All of it is the cache here: a block is read from
//   the card once and from the SDRAM afterwards.
//
// The port
//   `rd_req` with `rd_addr`, the sixteen-bit word of the ROM file (byte
//   offset / 2), held until `rd_done`, which is one cycle with `rd_data`
//   — the byte at the lower address in bits 15:8, the order of a `.z64` —
//   or with `rd_err` and a zero word when the card failed the read.
//
// The mapping
//   The area is WORDS sixteen-bit words from BASE: SLOTS = WORDS / 256
//   slots of one 512-byte block each, whatever number that is — it is
//   not rounded to a power of two, so every whole block of the area is
//   used (the 255 words a WORDS that is not a multiple of 256 would
//   leave over are not; n64_core's numbers leave none). Block `b` of the
//   file lives in slot `b mod SLOTS` and its tag is `b / SLOTS`, a
//   direct-mapped cache. The division is by comparison with the WAYS - 1
//   multiples of SLOTS that lie inside the file (WAYS = ceil(blocks of
//   ROM_BYTES / SLOTS)), registered, then one subtraction: no divider.
//   A tag is a valid bit and clog2(WAYS) bits in a block RAM of SLOTS
//   entries. **When ROM_BYTES fits the area WAYS is one, the mapping is
//   the identity and nothing is ever evicted.** Otherwise a block evicts
//   the one block that shares its slot.
//
// A read
//   The sixteen words around the last word served are kept in a line
//   buffer, so fifteen of every sixteen sequential reads — a PI DMA is
//   that — are answered from it in two cycles, without the SDRAM. A read
//   outside it looks its block up (four cycles); a block that is held is
//   one sixteen-word burst on the SDRAM port, which refills the buffer.
//
// A miss
//   The block is read from the card with the blocks behind it, up to RUN
//   in one request (CMD18): a run stops early at the end of the file, at
//   the last slot (so that a run is consecutive slots), and at a block
//   the cache already holds. The run's slots are marked empty first, the
//   bytes go through a FIFO into the SDRAM sixteen words a burst, and
//   **the slots are marked held only when the host's `done` has said the
//   whole request was good** — the host learns of a bad CRC only after
//   the bytes, and says only that the request failed, not which block. A
//   failed request leaves all its slots empty and the read ends with
//   `rd_err`, as `n64_cart_sd` ends one today. Nothing is retried.
//
// Read-ahead in the background
//   With PREFETCH, once no read has been asked for in 2**IDLE_BITS
//   cycles the cache walks the file from where the last miss's run ended
//   (from block 0 after a reset), wrapping at its end, and reads runs of
//   blocks into slots that are **empty** — it never evicts. A read that
//   arrives while a run is in flight waits for that run to end: the host
//   has no way to cut a request short. That is why it waits for quiet: a
//   DMA asks for a word every few tens of cycles, and a run begun in the
//   gap between two of them would make every word wait for a run. After
//   one pass with nothing left to fill it stops
//   until the next miss; a failed background read stops it likewise, and
//   reports nothing — the block is still empty, and the read that wants
//   it will ask the card itself.
//
// The host's bytes are taken as they come
//   A byte is taken in the cycle `h_valid` shows it. `h_ready` is low
//   only when the FIFO is full, which an `sd_host` honours by stopping
//   the card clock. A host that ignores `h_ready` — one in SPI mode that
//   hands over a byte in the cycle it arrives — loses that byte; the run
//   is then short of its count when `done` comes, is not marked held,
//   and is read again one block at a time, which cannot fill the FIFO
//   (FIFO_BITS is at least 9: a block is 256 words and the FIFO is empty
//   when a request starts). So nothing depends on `h_ready` but speed.
//   The FIFO empties a burst of sixteen words in some forty cycles, so
//   it does not fill unless the SDRAM is kept from this port for long.
//
// Emptying it
//   `clr` is the console's reset as a level (`hold`, or `rst_n`): every
//   slot is marked empty, which is SLOTS cycles after `clr` falls, and
//   reads wait for it. A change of `rom_base_lba` does the same on its
//   own, within two cycles of the change. `rst_n` is the SDRAM
//   controller's reset and not the console's, because **a burst that has
//   begun on the SDRAM port is always finished**: a write whose words
//   stopped coming would leave the controller waiting for them and take
//   the next write's words in their place. So `clr` in the middle of a
//   burst supplies the words still owed (to slots it is about to mark
//   empty) and waits for a read's words before anything else.
//
// What it does not do
//   Write the card. Hold a block across a reset. Cut a run short for a
//   read that is waiting.
module n64_sd_cache #(
    // Maximum extent size for sizing the tags. The cartridge supplies
    // the actual number of blocks and filters out-of-range requests.
    parameter [31:0] ROM_BYTES = 32'h0200_0000,
    // The SDRAM area, in sixteen-bit words: BASE a multiple of 256, so
    // that a slot is half of one of the part's 512-word rows.
    parameter [23:0] BASE      = 24'h600000,
    parameter [23:0] WORDS     = 24'h9FFE00,
    // Bits of the host's block count.
    parameter        CNT_W     = 24,
    // Blocks in one card read, at most; 1 to 127.
    parameter        RUN       = 8,
    // 1: read ahead in the background, after 2**IDLE_BITS cycles in
    // which no read was asked for.
    parameter        PREFETCH  = 1,
    parameter        IDLE_BITS = 12,
    // The FIFO between the card and the SDRAM holds 2**FIFO_BITS words;
    // at least 9.
    parameter        FIFO_BITS = 9,
    parameter        SS_ENABLE = 0
) (
    input  wire             clk,
    // The SDRAM controller's reset.
    input  wire             rst_n,
    // High: the console is in reset. Synchronous.
    input  wire             clr,

    input  wire [31:0]      rom_base_lba,
    input  wire [19:0]      blocks,       // stable from release of clr until reset

    input  wire             rd_req,
    input  wire [27:1]      rd_addr,
    output reg              rd_done,
    output reg              rd_err,
    output reg  [15:0]      rd_data,

    // `sd_host`.
    output wire             h_cmd_valid,
    input  wire             h_cmd_ready,
    output reg  [31:0]      h_cmd_lba,
    output reg  [CNT_W-1:0] h_cmd_count,
    input  wire [7:0]       h_data,
    input  wire             h_valid,
    output wire             h_ready,
    input  wire             h_done,
    input  wire [3:0]       h_err_code,
    input  wire             h_failed,

    // One client port of `sdram_burst`. Every write enables both bytes.
    output wire             s_cmd_valid,
    input  wire             s_cmd_ready,
    output wire             s_cmd_we,
    output wire [23:0]      s_cmd_addr,
    output wire [3:0]       s_cmd_len,
    output wire             s_wr_valid,
    input  wire             s_wr_ready,
    output wire [15:0]      s_wr_data,
    input  wire             s_rd_valid,
    input  wire [15:0]      s_rd_data,
    input  wire             s_rd_last,
    input  wire             ss_pause,
    output wire             ss_idle
);
    localparam SLOTS  = WORDS / 256;
    localparam BLOCKS = (ROM_BYTES + 511) / 512;
    localparam WAYS   = (BLOCKS + SLOTS - 1) / SLOTS;
    localparam SW     = (SLOTS <= 2) ? 1 : $clog2(SLOTS);
    localparam TW     = (WAYS <= 2) ? 1 : $clog2(WAYS);
    localparam NW     = $clog2(RUN + 1);
    localparam FB     = FIFO_BITS;

    localparam [4:0] S_FLUSH = 5'd0,   // bursts in flight are finished
                     S_CLR   = 5'd1,   // every slot is marked empty
                     S_IDLE  = 5'd2,
                     S_LB    = 5'd3,   // the word is in the line buffer
                     S_MAP1  = 5'd4,   // the block's tag
                     S_MAP2  = 5'd5,   // its slot
                     S_TAG   = 5'd6,   // the slot's tag out of its memory
                     S_LOOK  = 5'd7,   // is the block held
                     S_RCMD  = 5'd8,   // a line is asked of the SDRAM
                     S_RDAT  = 5'd9,   // its words
                     S_INV   = 5'd10,  // a slot of the run is marked empty
                     S_ETAG  = 5'd11,  // the next slot's tag
                     S_ELOOK = 5'd12,  // may the run go on into it
                     S_CMD   = 5'd13,  // the run is asked of the host
                     S_RECV  = 5'd14,  // its bytes
                     S_DRAIN = 5'd15,  // the last of them into the SDRAM
                     S_VAL   = 5'd16,  // the run's slots are marked held
                     S_FAIL  = 5'd17,  // the run is not to be trusted
                     S_PTAG  = 5'd18,  // read-ahead: the next slot's tag
                     S_PLOOK = 5'd19;  // read-ahead: is it empty

    reg  [4:0]      state;
    reg  [31:0]     lba_q;
    reg             stale;        // `rom_base_lba` moved
    // The read being served.
    reg  [18:0]     blk;
    reg  [7:0]      woff;         // the word of the block
    reg  [TW-1:0]   c_tag;
    reg  [19:0]     c_base;
    // The line buffer.
    reg  [15:0]     lbuf [0:15];
    reg  [15:0]     lbuf_q;
    reg             lb_valid;
    reg  [22:0]     lb_addr;      // {block, line of it}
    reg  [3:0]      k;
    // The run: its first block, the slot and the tag that block has, the
    // blocks in it, and a cursor over them.
    reg  [18:0]     r_blk;
    reg  [SW-1:0]   r_slot;
    reg  [TW-1:0]   r_tag;
    reg  [NW-1:0]   n;
    reg  [NW-1:0]   v;
    reg  [SW:0]     e_slot;
    reg  [19:0]     e_blk;
    reg             pf;           // the run is read-ahead
    reg             single;       // the run is one block: a retry
    reg             bad;
    reg  [NW+8:0]   bcnt;         // bytes of the run received
    reg             phase;
    reg  [7:0]      hi;
    // Read-ahead: the next block to look at, and how many are left to.
    reg  [18:0]     p_blk;
    reg  [SW-1:0]   p_slot;
    reg  [TW-1:0]   p_tag;
    reg  [19:0]     pf_left;
    reg  [IDLE_BITS:0] quiet;     // cycles since a read was asked for
    reg  [SW-1:0]   clr_idx;

    // ------------------------------------------------------------------
    // The tags: {held, tag} a slot.
    // ------------------------------------------------------------------
    reg  [TW:0]     tags [0:SLOTS-1];
    reg  [TW:0]     tag_q;
    wire            t_we = (state == S_CLR) || (state == S_INV) || (state == S_VAL);
    wire [SW-1:0]   t_wa = (state == S_CLR) ? clr_idx : e_slot[SW-1:0];
    wire [TW:0]     t_wd = (state == S_VAL) ? {1'b1, r_tag} : {(TW+1){1'b0}};
    wire [SW-1:0]   t_ra = (state == S_PTAG) ? p_slot : e_slot[SW-1:0];
    always @(posedge clk) begin
        if (t_we)
            tags[t_wa] <= t_wd;
        tag_q <= tags[t_ra];
    end

    // A block's tag and the first block of its tag, by comparison with
    // the multiples of SLOTS inside the file.
    reg  [TW-1:0]   m_tag;
    reg  [19:0]     m_base;
    reg  [31:0]     m_mul;
    integer         i;
    always @* begin
        m_tag  = {TW{1'b0}};
        m_base = 20'd0;
        m_mul  = 32'd0;
        for (i = 1; i < WAYS; i = i + 1) begin
            m_mul = i * SLOTS;
            if ({13'd0, blk} >= m_mul) begin
                m_tag  = i[TW-1:0];
                m_base = m_mul[19:0];
            end
        end
    end
    wire [19:0]     m_slot = {1'b0, blk} - c_base;

    // ------------------------------------------------------------------
    // The FIFO and the SDRAM port.
    // ------------------------------------------------------------------
    reg  [15:0]     fifo [0:(1<<FB)-1];
    reg  [15:0]     fifo_q;
    reg  [FB:0]     wptr, rptr;
    wire [FB:0]     level = wptr - rptr;
    wire            full  = level[FB];
    // A run that failed, or a reset: what is in the FIFO is dropped and
    // a burst in flight is finished with whatever is at hand.
    wire            junk  = (state == S_FAIL) || (state == S_FLUSH);
    // The run still owes bytes: one that sent more than was asked for
    // must not reach the slots behind the run's.
    wire            owed  = (bcnt[NW+8:9] != n);
    wire            take  = (state == S_RECV) && h_valid && !full && owed;
    wire            push  = take && phase;

    reg  [1:0]      ws;           // 0 idle, 1 a write is offered, 2 its words
    reg  [4:0]      wr_left;
    reg             bv;           // `fifo_q` is the word at `rptr`
    reg  [23:0]     w_addr;
    reg  [23:0]     r_addr;
    reg             rd_pend;      // a read's words are still to come
    wire            w_go   = ((state == S_RECV) || (state == S_DRAIN)) &&
                             (level[FB:4] != {(FB-3){1'b0}});
    wire            w_idle = (ws == 2'd0);
    assign ss_idle = (state == S_IDLE) && !stale && w_idle && !rd_pend && level == 0;
    wire            beat   = (ws == 2'd2) && (bv || junk) && s_wr_ready;
    wire [15:0]     slot_at = BASE[23:8] + {{(16-SW){1'b0}}, r_slot};

    assign s_cmd_valid = (state == S_RCMD) || (ws == 2'd1);
    assign s_cmd_we    = (ws == 2'd1);
    assign s_cmd_addr  = (ws == 2'd1) ? w_addr : r_addr;
    assign s_cmd_len   = 4'd15;
    assign s_wr_valid  = (ws == 2'd2) && (bv || junk);
    assign s_wr_data   = fifo_q;

    assign h_cmd_valid = (state == S_CMD) && !h_failed;
    assign h_ready     = !((state == S_RECV) && full);

    always @(posedge clk) begin
        if (push)
            fifo[wptr[FB-1:0]] <= {hi, h_data};
        fifo_q <= fifo[rptr[FB-1:0]];
        if (state == S_RDAT && s_rd_valid)
            lbuf[k] <= s_rd_data;
        lbuf_q <= lbuf[rd_addr[4:1]];
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ws      <= 2'd0;
            wr_left <= 5'd0;
            bv      <= 1'b0;
            w_addr  <= 24'd0;
            wptr    <= {(FB+1){1'b0}};
            rptr    <= {(FB+1){1'b0}};
            rd_pend <= 1'b0;
        end else begin
            if (push)
                wptr <= wptr + 1'b1;
            case (ws)
                2'd0: if (w_go && !junk)
                    ws <= 2'd1;
                2'd1: begin
                    if (s_cmd_ready) begin
                        ws      <= 2'd2;
                        wr_left <= 5'd16;
                        bv      <= 1'b1;
                        w_addr  <= w_addr + 24'd16;
                    end else if (junk)
                        ws <= 2'd0;
                end
                2'd2: begin
                    if (beat) begin
                        rptr    <= rptr + 1'b1;
                        wr_left <= wr_left - 5'd1;
                        bv      <= 1'b0;
                        if (wr_left == 5'd1)
                            ws <= 2'd0;
                    end else
                        bv <= 1'b1;
                end
                default: ws <= 2'd0;
            endcase
            if (state == S_CMD)
                w_addr <= {slot_at, 8'd0};
            if (junk) begin
                wptr <= {(FB+1){1'b0}};
                rptr <= {(FB+1){1'b0}};
            end
            if (s_cmd_valid && s_cmd_ready && !s_cmd_we)
                rd_pend <= 1'b1;
            else if (s_rd_valid && s_rd_last)
                rd_pend <= 1'b0;
        end
    end

    // ------------------------------------------------------------------
    // The cache.
    // ------------------------------------------------------------------
    wire [SW:0]   e_next   = e_slot + 1'b1;
    wire [NW-1:0] n_next   = n + 1'b1;
    wire          e_wraps  = (e_next == SLOTS);
    wire          p_last   = ({1'b0, p_blk} == blocks - 20'd1);
    wire          p_wraps  = (p_slot == SLOTS - 1);
    wire [19:0]   pf_all   = (PREFETCH != 0) ? blocks : 20'd0;
    wire          short    = (bcnt != {n, 9'd0});

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state       <= S_FLUSH;
            lba_q       <= 32'd0;
            stale       <= 1'b0;
            blk         <= 19'd0;
            woff        <= 8'd0;
            c_tag       <= {TW{1'b0}};
            c_base      <= 20'd0;
            lb_valid    <= 1'b0;
            lb_addr     <= 23'd0;
            k           <= 4'd0;
            r_blk       <= 19'd0;
            r_slot      <= {SW{1'b0}};
            r_tag       <= {TW{1'b0}};
            r_addr      <= 24'd0;
            n           <= {NW{1'b0}};
            v           <= {NW{1'b0}};
            e_slot      <= {(SW+1){1'b0}};
            e_blk       <= 20'd0;
            pf          <= 1'b0;
            single      <= 1'b0;
            bad         <= 1'b0;
            bcnt        <= {(NW+9){1'b0}};
            phase       <= 1'b0;
            hi          <= 8'd0;
            p_blk       <= 19'd0;
            p_slot      <= {SW{1'b0}};
            p_tag       <= {TW{1'b0}};
            pf_left     <= 20'd0;
            quiet       <= {(IDLE_BITS+1){1'b0}};
            clr_idx     <= {SW{1'b0}};
            rd_done     <= 1'b0;
            rd_err      <= 1'b0;
            rd_data     <= 16'd0;
            h_cmd_lba   <= 32'd0;
            h_cmd_count <= {CNT_W{1'b0}};
        end else begin
            rd_done <= 1'b0;
            rd_err  <= 1'b0;
            lba_q   <= rom_base_lba;
            if (rd_req)
                quiet <= {(IDLE_BITS+1){1'b0}};
            else if (!quiet[IDLE_BITS])
                quiet <= quiet + 1'b1;

            case (state)
                // Everything is forgotten, and once no burst is owed a
                // word the slots are emptied.
                S_FLUSH: begin
                    stale    <= 1'b0;
                    lb_valid <= 1'b0;
                    single   <= 1'b0;
                    p_blk    <= 19'd0;
                    p_slot   <= {SW{1'b0}};
                    p_tag    <= {TW{1'b0}};
                    pf_left  <= pf_all;
                    clr_idx  <= {SW{1'b0}};
                    if (w_idle && !rd_pend)
                        state <= S_CLR;
                end

                S_CLR: begin
                    clr_idx <= clr_idx + 1'b1;
                    if (clr_idx == SLOTS - 1)
                        state <= S_IDLE;
                end

                S_IDLE: begin
                    if (stale)
                        state <= S_FLUSH;
                    else if (rd_req && !rd_done) begin
                        blk  <= rd_addr[27:9];
                        woff <= rd_addr[8:1];
                        if (lb_valid && lb_addr == rd_addr[27:5])
                            state <= S_LB;
                        else
                            state <= S_MAP1;
                    end else if (pf_left != 20'd0 && quiet[IDLE_BITS] &&
                                 !h_failed && (SS_ENABLE == 0 || !ss_pause))
                        state <= S_PTAG;
                end

                // `lbuf_q` is the word `rd_addr` names, read in the
                // cycle before.
                S_LB: begin
                    rd_data <= lbuf_q;
                    rd_done <= 1'b1;
                    state   <= S_IDLE;
                end

                S_MAP1: begin
                    c_tag  <= m_tag;
                    c_base <= m_base;
                    state  <= S_MAP2;
                end

                S_MAP2: begin
                    e_slot <= m_slot[SW:0];
                    e_blk  <= {1'b0, blk};
                    state  <= S_TAG;
                end

                S_TAG: begin
                    r_slot <= e_slot[SW-1:0];
                    state  <= S_LOOK;
                end

                S_LOOK: begin
                    r_tag  <= c_tag;
                    r_blk  <= blk;
                    n      <= {NW{1'b0}};
                    pf     <= 1'b0;
                    r_addr <= {slot_at, woff[7:4], 4'd0};
                    if (tag_q == {1'b1, c_tag})
                        state <= S_RCMD;
                    else
                        state <= S_INV;
                end

                S_RCMD: begin
                    lb_valid <= 1'b0;
                    k        <= 4'd0;
                    if (s_cmd_ready)
                        state <= S_RDAT;
                end

                // The line goes into the buffer and the word asked for
                // is taken as it passes.
                S_RDAT: if (s_rd_valid) begin
                    k <= k + 4'd1;
                    if (k == woff[3:0])
                        rd_data <= s_rd_data;
                    if (s_rd_last) begin
                        lb_valid <= 1'b1;
                        lb_addr  <= {blk, woff[7:4]};
                        rd_done  <= 1'b1;
                        state    <= S_IDLE;
                    end
                end

                // The slot under the cursor joins the run and is marked
                // empty: what it held is about to be written over.
                S_INV: begin
                    n           <= n_next;
                    e_slot      <= e_next;
                    e_blk       <= e_blk + 20'd1;
                    h_cmd_lba   <= lba_q + {13'd0, r_blk};
                    h_cmd_count <= n_next;
                    if (single || n_next == RUN || e_wraps ||
                        e_blk == blocks - 20'd1)
                        state <= S_CMD;
                    else
                        state <= S_ETAG;
                end

                S_ETAG: state <= S_ELOOK;

                // The run stops at a block the cache holds already, and
                // read-ahead at any slot that holds anything.
                S_ELOOK: begin
                    if (tag_q[TW] && (pf || tag_q[TW-1:0] == r_tag))
                        state <= S_CMD;
                    else
                        state <= S_INV;
                end

                S_CMD: begin
                    bcnt  <= {(NW+9){1'b0}};
                    phase <= 1'b0;
                    bad   <= h_failed;
                    if (h_failed)
                        state <= S_FAIL;
                    else if (h_cmd_ready)
                        state <= S_RECV;
                end

                S_RECV: begin
                    if (take) begin
                        bcnt  <= bcnt + 1'b1;
                        phase <= !phase;
                        if (!phase)
                            hi <= h_data;
                    end
                    if (h_done) begin
                        bad   <= (h_err_code != 4'd0);
                        state <= S_DRAIN;
                    end
                end

                // A run is good when the host said so and every byte of
                // it was taken; then its last words go into the SDRAM.
                S_DRAIN: begin
                    e_slot <= {1'b0, r_slot};
                    v      <= n;
                    if (bad || short || stale)
                        state <= S_FAIL;
                    else if (w_idle && level == {(FB+1){1'b0}})
                        state <= S_VAL;
                end

                S_VAL: begin
                    e_slot <= e_next;
                    v      <= v - 1'b1;
                    if (v == 1) begin
                        single <= 1'b0;
                        // Read-ahead goes on from the block after the
                        // run.
                        if (e_blk == blocks) begin
                            p_blk  <= 19'd0;
                            p_slot <= {SW{1'b0}};
                            p_tag  <= {TW{1'b0}};
                        end else if (e_wraps) begin
                            p_blk  <= e_blk[18:0];
                            p_slot <= {SW{1'b0}};
                            p_tag  <= r_tag + 1'b1;
                        end else begin
                            p_blk  <= e_blk[18:0];
                            p_slot <= e_next[SW-1:0];
                            p_tag  <= r_tag;
                        end
                        if (pf) begin
                            pf_left <= (pf_left > {{(20-NW){1'b0}}, n})
                                       ? pf_left - {{(20-NW){1'b0}}, n} : 20'd0;
                            state   <= S_IDLE;
                        end else begin
                            pf_left <= pf_all;
                            state   <= S_RCMD;
                        end
                    end
                end

                // The slots stay empty. A run that lost bytes is read
                // again a block at a time; a read the card failed ends
                // with `rd_err`, and read-ahead that failed stops.
                S_FAIL: if (w_idle) begin
                    if (stale)
                        state <= S_IDLE;
                    else if (!bad && !single) begin
                        single <= 1'b1;
                        n      <= {NW{1'b0}};
                        e_slot <= {1'b0, r_slot};
                        e_blk  <= {1'b0, r_blk};
                        state  <= S_INV;
                    end else begin
                        single <= 1'b0;
                        if (pf)
                            pf_left <= 20'd0;
                        else begin
                            rd_data <= 16'd0;
                            rd_err  <= 1'b1;
                            rd_done <= 1'b1;
                        end
                        state <= S_IDLE;
                    end
                end

                S_PTAG: state <= S_PLOOK;

                S_PLOOK: begin
                    if (tag_q[TW]) begin
                        pf_left <= pf_left - 20'd1;
                        if (p_last) begin
                            p_blk  <= 19'd0;
                            p_slot <= {SW{1'b0}};
                            p_tag  <= {TW{1'b0}};
                        end else begin
                            p_blk  <= p_blk + 19'd1;
                            p_slot <= p_wraps ? {SW{1'b0}} : p_slot + 1'b1;
                            p_tag  <= p_wraps ? p_tag + 1'b1 : p_tag;
                        end
                        state <= S_IDLE;
                    end else begin
                        r_blk  <= p_blk;
                        r_slot <= p_slot;
                        r_tag  <= p_tag;
                        e_blk  <= {1'b0, p_blk};
                        e_slot <= {1'b0, p_slot};
                        n      <= {NW{1'b0}};
                        pf     <= 1'b1;
                        state  <= S_INV;
                    end
                end

                default: state <= S_FLUSH;
            endcase

            if (rom_base_lba != lba_q)
                stale <= 1'b1;
            if (clr) begin
                state   <= S_FLUSH;
                rd_done <= 1'b0;
                rd_err  <= 1'b0;
            end
        end
    end
endmodule
