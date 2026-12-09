// n64_pi — the Nintendo 64's Parallel Interface: its registers, the
// processor's direct access to the cartridge bus, and the DMA between
// that bus and RDRAM.
//
// What it does
//   Written from the n64brew wiki's "Parallel Interface" and "Memory
//   map" pages; README.md says which sentence each behaviour is.
//
//   The registers, on the register port of docs/n64.md §3.2 at
//   0460_0000 (mirrored every 0x40 bytes; only the number is decoded):
//
//     00  PI_DRAM_ADDR   bits 23:1
//     04  PI_CART_ADDR   bits 31:1
//     08  PI_RD_LEN      a write starts RDRAM -> bus; reads 7F
//     0C  PI_WR_LEN      a write starts bus -> RDRAM; reads 7F, or 7F
//                        less the RDRAM misalignment after a transfer
//                        shorter than eight bytes
//     10  PI_STATUS      read: DMA busy (0), I/O busy (1), DMA error
//                        (2, never set), interrupt (3). Write: bit 0
//                        stops a DMA, bit 1 clears the interrupt
//     14..20, 24..30     LAT, PWD, PGS, RLS of domains 1 and 2
//
//   The bus is 16 bits wide and is a port of transactions here, not
//   pins: `cart_req` held with `cart_we`, `cart_addr` and `cart_wdata`
//   until an edge sees `cart_ready`. A device that is not there answers
//   a read with `cart_none`, and the PI then returns what the wiki says
//   the open bus returns: the low sixteen bits of the last address *put
//   on the bus*, which for a direct access is the access's own address
//   in both halves of the word, and for a DMA the address of the page
//   being read, repeated until the next page.
//
//   Direct access (`io_*`, one 32-bit word of the processor's bus). A
//   read is two bus reads, at the address and two bytes on. A write is
//   latched and the processor released at once; the two bus writes
//   happen behind it with I/O busy set, and another write is dropped
//   until I/O busy clears. I/O busy stays set for IO_HOLD clocks after
//   the bus writes are done, standing for a console's slower bus: a
//   read of any address in that time returns the latched word and
//   clears it, and a read while the bus writes are still going waits
//   for them and does the same. PI_CART_ADDR ends up four past the
//   address either way.
//
//   `io_odd` is bit 1 of the address the processor's access was made
//   at, which a word's address does not carry (`vr4300`'s `bus_lo[1]`,
//   set only by a byte or a halfword load in the second half of a
//   word). The bus is read from the address as given, so with it set
//   the two reads are two bytes further on: a halfword load at an
//   address ending in 2 returns the halfword after the one it asked
//   for, which is what n64-systemtest's "cart: Read16" and "cart:
//   Read8" record of a console. The open-bus value and PI_CART_ADDR
//   are left as for the word's own address: neither is measured there.
//   A write does not look at it.
//
//   DMA from the bus into RDRAM, block by block, as the wiki describes
//   what a console is observed to do — including what it does with a
//   misaligned RDRAM address or an odd length:
//
//     * a block is the smallest of what is left, the bytes to the end
//       of the 2 KiB RDRAM page, and 128 — the internal buffer — less,
//       in the first block, the RDRAM address's misalignment (2, 4 or
//       6), because the first block fills the buffer from that index;
//     * the block is fetched from the bus in whole words, so an odd
//       block fetches one byte more than it has;
//     * a block after the first is written back whole, extra byte and
//       all: an odd transfer writes one byte too many;
//     * the first block is written back to the byte — but the part
//       counts its end from index 0 of the buffer and not from the
//       misalignment, so the last `misalignment` bytes of it are not
//       written at all (a transfer of 8 at misalignment 6 writes 2
//       bytes), and when the block ends one byte short of its room —
//       the buffer's end, or the RDRAM page's — that byte is written
//       too;
//     * after every block PI_DRAM_ADDR is the block's eight-byte
//       boundary plus the bytes it counts as written (the extra byte
//       included, the misalignment not), rounded up to eight: an
//       aligned transfer of 129 bytes leaves it 136 on, and one of 8 at
//       misalignment 6 leaves it at the next boundary, 2 on. This and
//       the next rule are n64-systemtest's measurements
//       (`cart_memory/dma.rs`), as the executor of tests/n64 fits them;
//       the wiki reads differently for the first and says nothing of
//       the second. See README.md;
//     * when the first block was cut by the page's end within its first
//       eight bytes, the next block is short by the misalignment too.
//       PI_CART_ADDR advances by the bytes fetched.
//
//   The interrupt is raised when the last block is done, and both
//   address registers are left where the transfer ended, so writing a
//   length again continues it.
//
//   DMA from RDRAM to the bus is the same blocks without the first
//   block's special cases: the wiki says only that it is expected to be
//   similar and has not been measured. See README.md.
//
// What it does not do
//   Timing. LAT, PWD, RLS are registers and nothing more: the bus port
//   is as fast as whatever answers it, and PGS only decides when the
//   open-bus address is renewed. A DMA here takes as long as the SDRAM
//   takes, not as long as a console's cartridge does.
//
//   A DMA to an RDRAM address above 8 MiB writes nothing and reads
//   zeros. A register write to an address or a length while a DMA runs
//   is dropped; what the part does then was not found documented.
module n64_pi #(
    // Clocks a written word stays readable after its bus writes are
    // done, chosen: n64-systemtest finds it there after a loop of 10
    // and gone after one of 110 (`cart_memory/write.rs`), which on
    // examples/n64 are some 100 and 700 clocks.
    parameter IO_HOLD = 256,
    parameter SS_ENABLE = 0             // 1: wire up the save-state ports
) (
    input  wire        clk,
    input  wire        rst_n,

    // The registers.
    input  wire        reg_req,
    input  wire        reg_we,
    input  wire [19:2] reg_addr,
    input  wire [31:0] reg_wdata,
    output wire        reg_ready,
    output wire [31:0] reg_rdata,
    output wire        irq,

    // The processor's direct access to the bus: a word of its bus.
    input  wire        io_req,
    input  wire        io_we,
    input  wire [31:2] io_addr,
    input  wire        io_odd,
    input  wire [31:0] io_wdata,
    output wire        io_ready,
    output wire [31:0] io_rdata,

    // One port of n64_rdram.
    output wire        cmd_valid,
    input  wire        cmd_ready,
    output wire        cmd_we,
    output wire [21:0] cmd_addr,
    output wire [3:0]  cmd_len,
    output wire        wr_valid,
    input  wire        wr_ready,
    output wire [17:0] wr_data,
    output wire [1:0]  wr_be,
    input  wire        rd_valid,
    input  wire [17:0] rd_data,
    input  wire        rd_last,

    // The bus, sixteen bits at a time.
    output wire        cart_req,
    output wire        cart_we,
    output wire [31:1] cart_addr,
    output wire [15:0] cart_wdata,
    input  wire        cart_ready,
    input  wire        cart_none,
    input  wire [15:0] cart_rdata,

    // Save-state. `ss_o` is every functional scalar flip-flop of the
    // block — the FSM state, the software-visible registers (addresses,
    // the write-length read-back, the interrupt and I/O-busy flags, the
    // four domains' timing registers), the DMA engine's control and
    // block accounting, and the direct-access latches — concatenated in
    // the fixed order documented at the `SS_*` block below, which the
    // restore branch repeats verbatim. To restore, drive `ss_i` with a
    // value read from `ss_o` and hold `ss_we` high: while it is high the
    // block is frozen at `ss_i` (its ordinary updates and its own write
    // of the buffer are suppressed) so the buffer's addressed save port
    // can be streamed back under it; the last `ss_we` edge leaves every
    // scalar at `ss_i`. Everything is parameter-gated: with `SS_ENABLE`
    // zero `ss_we` does nothing and the buffer save port is compile-time
    // dead, so the distributed RAM keeps inferring and a consumer that
    // leaves it off pays nothing.
    output wire [356:0] ss_o,
    input  wire [356:0] ss_i,
    input  wire         ss_we,

    // The 64-word DMA buffer rides an addressed save port that borrows
    // its one write port; the read is behind a literal-parameter gate so
    // it folds away at `SS_ENABLE` zero.
    input  wire [5:0]   ss_buf_addr,
    input  wire         ss_buf_we,
    input  wire [15:0]  ss_buf_wd,
    output wire [15:0]  ss_buf_rd
);
    // Save-state gate: set only when `SS_ENABLE` is nonzero and `ss_we`
    // is high, it selects the scalar restore branch and holds the
    // buffer's ordinary write enable clear.
    wire ss_load = (SS_ENABLE != 0) & ss_we;

    localparam [3:0] S_IDLE   = 4'd0,
                     S_IOR0   = 4'd1,    // direct read, upper half
                     S_IOR1   = 4'd2,    // direct read, lower half
                     S_IOW0   = 4'd3,    // direct write, upper half
                     S_IOW1   = 4'd4,    // direct write, lower half
                     S_WPLAN  = 4'd5,    // bus -> RDRAM: size a block
                     S_WFETCH = 4'd6,    //   fill the buffer from the bus
                     S_WRANGE = 4'd7,    //   which bytes go back
                     S_WCMD   = 4'd8,    //   a burst's command
                     S_WDATA  = 4'd9,    //   its beats
                     S_NEXT   = 4'd10,   // either way: account for a block
                     S_RPLAN  = 4'd11,   // RDRAM -> bus: size a block
                     S_RCMD   = 4'd12,   //   a burst's command
                     S_RDATA  = 4'd13,   //   its words, into the buffer
                     S_RPUT   = 4'd14;   //   the buffer, onto the bus

    reg [3:0]  state;

    // The registers software sees.
    reg [23:1] dram;
    reg [31:1] cart;
    reg        irq_f;
    reg        io_busy;
    reg [6:0]  wr_len_rb;
    reg [7:0]  lat1, lat2, pwd1, pwd2;
    reg [3:0]  pgs1, pgs2;
    reg [1:0]  rls1, rls2;

    // A DMA asked for and one under way.
    reg        dma_pend;
    reg        dma_run;
    reg        dma_dir;       // 1: bus -> RDRAM
    reg        stop;          // PI_STATUS bit 0 was written
    reg [24:0] rem;           // bytes still to transfer
    reg        first;         // the block in hand is the first
    reg        short;         // the transfer is shorter than 8 bytes
    reg [1:0]  cut;           // the block after a short first one is this
                              // many words short of the buffer

    // The block in hand.
    reg [1:0]  mis;           // its misalignment, in words
    reg        ext;           // a first block written one byte long
    reg [7:0]  blk;           // its size in bytes, 1 to 128
    reg [7:0]  hi;            // write-back ends before this buffer byte
    reg [23:3] base;          // the eight bytes the buffer's index 0 is
    reg [6:0]  idx;           // a word of the buffer
    reg [5:0]  last;          // the last word wanted, 0 to 63
    reg [4:0]  cnt;           // beats left in a burst
    reg [15:0] open_lo;       // the address last put on the bus

    // Direct access.
    reg        io_ack;
    reg [31:0] io_latch;      // the word being written
    reg        io_wdone;      // its bus writes are done
    reg [8:0]  io_hold;       // clocks it stays readable after that
    reg [31:0] io_word;       // the word read
    reg [31:2] io_a;
    reg        io_o;          // the read in progress was asked for two bytes on

    reg [15:0] buffer [0:63];
    wire [15:0] buf_q = buffer[idx[5:0]];

    wire       dma_busy = dma_pend || dma_run;

    // ------------------------------------------------------------------
    // Sizing a block
    // ------------------------------------------------------------------
    wire [1:0]  mis_now   = (first && dma_dir) ? dram[2:1] : 2'd0;
    wire [11:0] page_left = 12'h800 - {1'b0, dram[10:1], 1'b0};
    wire [1:0]  skew_now  = first ? mis_now : cut;
    wire [7:0]  cap       = 8'd128 - {5'd0, skew_now, 1'b0};
    wire [7:0]  blk_a     = (rem > {17'd0, cap}) ? cap : rem[7:0];
    wire [7:0]  blk_now   = ({4'd0, blk_a} > page_left) ? page_left[7:0] : blk_a;
    // The room the block had: the buffer's, or the page's if less.
    wire [8:0]  room_now  = ({4'd0, cap} > page_left) ? page_left[8:0] : {1'b0, cap};
    // Words of a block, an odd one rounded up.
    wire [6:0]  blk_words = blk[7:1] + {6'd0, blk[0]};
    // Which buffer bytes go back to RDRAM: from the misalignment to
    // before `hi_now`. The first block is counted from index 0 of the
    // buffer, though it was put at the misalignment; and it takes the
    // byte after it when it ended one byte short of its room, the
    // buffer's or the page's. Any other block goes back whole, an odd
    // one with its extra byte.
    wire [7:0]  hi_now    = !first ? {blk_words, 1'b0}
                          : ext ? blk + 8'd1 : blk;
    // The bytes the block counts as written, from the misalignment's
    // eight: RDRAM's address goes on by them, rounded up to eight.
    wire [8:0]  hi_up     = {1'b0, hi} + 9'd7;
    wire [7:0]  hi_m1     = hi_now - 8'd1;
    wire [7:0]  blk_m1    = blk_now - 8'd1;

    // The pages of the bus: 2^(PGS + 2) bytes, by the address's domain.
    wire        dom2      = (cart[31:24] == 8'h05) || (cart[31:27] == 5'b00001);
    wire [3:0]  pgs       = dom2 ? pgs2 : pgs1;
    wire [16:0] page_mask = (17'd2 << pgs) - 17'd1;
    wire [31:1] cart_next = cart + 31'd1;
    wire        page_turn = ((cart_next[17:1] & page_mask) == 17'd0);

    // A burst into or out of RDRAM ends at a sixteen-word boundary of
    // the console's memory, so it never crosses a 512-word row.
    wire [21:0] w_addr    = {base[22:3], 2'b00} + {15'd0, idx};
    wire [21:0] r_addr    = dram[22:1] + {15'd0, idx};
    wire [21:0] b_addr    = dma_dir ? w_addr : r_addr;
    wire [4:0]  to_edge   = 5'd16 - {1'b0, b_addr[3:0]};
    wire [6:0]  to_last   = {1'b0, last} - idx;          // words minus one
    wire [4:0]  burst     = (to_last >= {2'd0, to_edge}) ? to_edge
                                                         : to_last[4:0] + 5'd1;
    wire [4:0]  burst_m1  = burst - 5'd1;
    wire        beyond    = dma_dir ? base[23] : dram[23];

    assign cmd_valid = (state == S_WCMD) || (state == S_RCMD);
    assign cmd_we    = (state == S_WCMD);
    assign cmd_addr  = b_addr;
    assign cmd_len   = burst_m1[3:0];
    assign wr_valid  = (state == S_WDATA);
    assign wr_data   = {2'b00, buf_q};
    // The upper byte of a word is the lower address: it is always
    // inside the range, whose start is even. The lower byte may be the
    // one past the end.
    assign wr_be     = {1'b1, ({idx, 1'b1} < hi)};

    // ------------------------------------------------------------------
    // The bus
    // ------------------------------------------------------------------
    wire io_second = (state == S_IOR1) || (state == S_IOW1);
    wire io_state  = (state == S_IOR0) || (state == S_IOR1) ||
                     (state == S_IOW0) || (state == S_IOW1);

    assign cart_req   = io_state || (state == S_WFETCH) || (state == S_RPUT);
    assign cart_we    = (state == S_IOW0) || (state == S_IOW1) || (state == S_RPUT);
    assign cart_addr  = io_state ? ({io_a, io_second} + {30'd0, io_o}) : cart;
    assign cart_wdata = (state == S_IOW0) ? io_latch[31:16]
                      : (state == S_IOW1) ? io_latch[15:0]
                      : (beyond ? 16'd0 : buf_q);

    wire [15:0] cart_seen = cart_none ? open_lo : cart_rdata;

    // ------------------------------------------------------------------
    // The registers
    // ------------------------------------------------------------------
    reg         ack;
    reg  [31:0] rdata;
    wire        go  = reg_req && !ack;
    wire [3:0]  num = reg_addr[5:2];

    assign reg_ready = ack;
    assign reg_rdata = rdata;
    assign irq       = irq_f;

    wire io_go = io_req && !io_ack;

    assign io_ready = io_ack;
    assign io_rdata = io_word;

    // One write port, so that the buffer is distributed RAM and not a
    // thousand flip-flops: the bus fills it one way, RDRAM the other.
    wire        buf_we = (state == S_WFETCH && cart_ready) ||
                         (state == S_RDATA && rd_valid);
    wire [15:0] buf_d  = (state == S_WFETCH) ? cart_seen : rd_data[15:0];

    // The save port borrows the one write port: a single muxed write,
    // the save side behind the literal-parameter gate so it folds away
    // at `SS_ENABLE` zero and the buffer keeps its one clocked write. The
    // save read is behind the same gate, so the extra read port vanishes
    // unused.
    wire        buf_ss_wr = (SS_ENABLE != 0) & ss_buf_we;
    wire        buf_we_mx = buf_ss_wr | (buf_we & ~ss_load);
    wire [5:0]  buf_aw_mx = buf_ss_wr ? ss_buf_addr : idx[5:0];
    wire [15:0] buf_wd_mx = buf_ss_wr ? ss_buf_wd   : buf_d;
    always @(posedge clk) begin
        if (buf_we_mx)
            buffer[buf_aw_mx] <= buf_wd_mx;
    end
    assign ss_buf_rd = (SS_ENABLE != 0) ? buffer[ss_buf_addr] : 16'd0;

    // ------------------------------------------------------------------
    // Save-state output. The scalar concatenation, low field last; its
    // order is repeated verbatim by the restore branch in the main block
    // below, so the two cannot drift. The buffer is streamed through its
    // own addressed port and is not here.
    // ------------------------------------------------------------------
    assign ss_o = {
        state, dram, cart, irq_f, io_busy, wr_len_rb,
        lat1, lat2, pwd1, pwd2, pgs1, pgs2, rls1, rls2,
        dma_pend, dma_run, dma_dir, stop, rem, first, short, cut, mis, ext,
        blk, hi, base, idx, last, cnt, open_lo,
        io_ack, io_latch, io_wdone, io_hold, io_word, io_a, io_o,
        ack, rdata
    };

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state     <= S_IDLE;
            dram      <= 23'd0;
            cart      <= 31'd0;
            irq_f     <= 1'b0;
            io_busy   <= 1'b0;
            wr_len_rb <= 7'h7F;
            lat1 <= 8'd0; lat2 <= 8'd0; pwd1 <= 8'd0; pwd2 <= 8'd0;
            pgs1 <= 4'd0; pgs2 <= 4'd0; rls1 <= 2'd0; rls2 <= 2'd0;
            dma_pend  <= 1'b0;
            dma_run   <= 1'b0;
            dma_dir   <= 1'b0;
            stop      <= 1'b0;
            rem       <= 25'd0;
            first     <= 1'b0;
            short     <= 1'b0;
            cut       <= 2'd0;
            mis       <= 2'd0;
            ext       <= 1'b0;
            blk       <= 8'd0;
            hi        <= 8'd0;
            base      <= 21'd0;
            idx       <= 7'd0;
            last      <= 6'd0;
            cnt       <= 5'd0;
            open_lo   <= 16'd0;
            io_ack    <= 1'b0;
            io_latch  <= 32'd0;
            io_wdone  <= 1'b0;
            io_hold   <= 9'd0;
            io_word   <= 32'd0;
            io_a      <= 30'd0;
            io_o      <= 1'b0;
            ack       <= 1'b0;
            rdata     <= 32'd0;
        end else if (ss_load) begin
            // A restore loads every scalar flop from `ss_i`, in the
            // `ss_o` order; the buffer is streamed through its own port.
            {state, dram, cart, irq_f, io_busy, wr_len_rb,
             lat1, lat2, pwd1, pwd2, pgs1, pgs2, rls1, rls2,
             dma_pend, dma_run, dma_dir, stop, rem, first, short, cut, mis, ext,
             blk, hi, base, idx, last, cnt, open_lo,
             io_ack, io_latch, io_wdone, io_hold, io_word, io_a, io_o,
             ack, rdata} <= ss_i;
        end else begin
            ack    <= go;
            io_ack <= 1'b0;

            // ----------------------------------------------------------
            // Register access
            // ----------------------------------------------------------
            if (go && !reg_we) begin
                case (num)
                    4'd0:  rdata <= {8'd0, dram, 1'b0};
                    4'd1:  rdata <= {cart, 1'b0};
                    4'd2:  rdata <= 32'h0000_007F;
                    4'd3:  rdata <= {25'd0, wr_len_rb};
                    4'd4:  rdata <= {28'd0, irq_f, 1'b0, io_busy, dma_busy};
                    4'd5:  rdata <= {24'd0, lat1};
                    4'd6:  rdata <= {24'd0, pwd1};
                    4'd7:  rdata <= {28'd0, pgs1};
                    4'd8:  rdata <= {30'd0, rls1};
                    4'd9:  rdata <= {24'd0, lat2};
                    4'd10: rdata <= {24'd0, pwd2};
                    4'd11: rdata <= {28'd0, pgs2};
                    4'd12: rdata <= {30'd0, rls2};
                    default: rdata <= 32'd0;
                endcase
            end
            if (go && reg_we) begin
                case (num)
                    4'd0: if (!dma_busy) dram <= reg_wdata[23:1];
                    4'd1: if (!dma_busy) cart <= reg_wdata[31:1];
                    4'd2, 4'd3: begin
                        if (!dma_busy) begin
                            dma_pend <= 1'b1;
                            dma_dir  <= num[0];
                            rem      <= {1'b0, reg_wdata[23:0]} + 25'd1;
                            short    <= (reg_wdata[23:0] < 24'd7);
                            first    <= 1'b1;
                            stop     <= 1'b0;
                        end
                    end
                    4'd4: begin
                        if (reg_wdata[0]) begin
                            dma_pend <= 1'b0;
                            stop     <= dma_run;
                        end
                        if (reg_wdata[1])
                            irq_f <= 1'b0;
                    end
                    4'd5:  lat1 <= reg_wdata[7:0];
                    4'd6:  pwd1 <= reg_wdata[7:0];
                    4'd7:  pgs1 <= reg_wdata[3:0];
                    4'd8:  rls1 <= reg_wdata[1:0];
                    4'd9:  lat2 <= reg_wdata[7:0];
                    4'd10: pwd2 <= reg_wdata[7:0];
                    4'd11: pgs2 <= reg_wdata[3:0];
                    4'd12: rls2 <= reg_wdata[1:0];
                    default: ;
                endcase
            end

            // ----------------------------------------------------------
            // Direct access while a write is latched: a write is
            // dropped; a read waits for the bus writes to be done, then
            // returns the word written and ends I/O busy.
            // ----------------------------------------------------------
            if (io_busy && io_wdone) begin
                if (io_hold <= 9'd1)
                    io_busy <= 1'b0;
                else
                    io_hold <= io_hold - 9'd1;
            end
            if (io_go && io_busy) begin
                if (io_we) begin
                    io_ack  <= 1'b1;
                end else if (io_wdone) begin
                    io_ack  <= 1'b1;
                    io_word <= io_latch;
                    io_busy <= 1'b0;
                end
            end

            case (state)
                S_IDLE: begin
                    if (io_go && !io_busy) begin
                        io_a    <= io_addr;
                        io_o    <= io_odd && !io_we;
                        open_lo <= {io_addr[15:2], 2'b00};
                        if (io_we) begin
                            io_latch <= io_wdata;
                            io_busy  <= 1'b1;
                            io_wdone <= 1'b0;
                            io_ack   <= 1'b1;
                            state    <= S_IOW0;
                        end else begin
                            state    <= S_IOR0;
                        end
                    end else if (dma_pend && !(go && reg_we && num == 4'd4 && reg_wdata[0])) begin
                        dma_pend <= 1'b0;
                        dma_run  <= 1'b1;
                        state    <= dma_dir ? S_WPLAN : S_RPLAN;
                    end
                end

                // ------------------------------------------------------
                // Direct access
                // ------------------------------------------------------
                S_IOR0: begin
                    if (cart_ready) begin
                        io_word[31:16] <= cart_seen;
                        state          <= S_IOR1;
                    end
                end
                S_IOR1: begin
                    if (cart_ready) begin
                        io_word[15:0] <= cart_seen;
                        io_ack        <= 1'b1;
                        cart          <= {io_a, 1'b0} + 31'd2;
                        state         <= S_IDLE;
                    end
                end
                S_IOW0: begin
                    if (cart_ready)
                        state <= S_IOW1;
                end
                S_IOW1: begin
                    if (cart_ready) begin
                        io_wdone <= 1'b1;
                        io_hold  <= IO_HOLD[8:0];
                        if (IO_HOLD == 0)
                            io_busy <= 1'b0;
                        cart    <= {io_a, 1'b0} + 31'd2;
                        state   <= S_IDLE;
                    end
                end

                // ------------------------------------------------------
                // The bus into RDRAM
                // ------------------------------------------------------
                S_WPLAN: begin
                    mis     <= mis_now;
                    blk     <= blk_now;
                    ext     <= first && ({1'b0, blk_now} + 9'd1 == room_now);
                    base    <= dram[23:3];
                    idx     <= {5'd0, mis_now};
                    open_lo <= {cart[15:1], 1'b0};
                    if (first)
                        wr_len_rb <= short ? (7'h7F - {4'd0, mis_now, 1'b0}) : 7'h7F;
                    if (stop) begin
                        stop    <= 1'b0;
                        dma_run <= 1'b0;
                        state   <= S_IDLE;
                    end else begin
                        state   <= S_WFETCH;
                    end
                end
                S_WFETCH: begin
                    if (cart_ready) begin
                        cart <= cart_next;
                        if (page_turn)
                            open_lo <= {cart_next[15:1], 1'b0};
                        idx  <= idx + 7'd1;
                        if (idx + 7'd1 == {5'd0, mis} + blk_words)
                            state <= S_WRANGE;
                    end
                end
                S_WRANGE: begin
                    hi   <= hi_now;
                    last <= hi_m1[6:1];
                    idx  <= {5'd0, mis};
                    // Nothing to write: the misalignment ate the block,
                    // or the address is above the console's memory.
                    if (hi_now <= {5'd0, mis, 1'b0} || beyond)
                        state <= S_NEXT;
                    else
                        state <= S_WCMD;
                end
                S_WCMD: begin
                    if (cmd_ready) begin
                        cnt   <= burst;
                        state <= S_WDATA;
                    end
                end
                S_WDATA: begin
                    if (wr_ready) begin
                        idx <= idx + 7'd1;
                        cnt <= cnt - 5'd1;
                        if (cnt == 5'd1)
                            state <= (idx == {1'b0, last}) ? S_NEXT : S_WCMD;
                    end
                end

                // ------------------------------------------------------
                // RDRAM onto the bus
                // ------------------------------------------------------
                S_RPLAN: begin
                    mis     <= 2'd0;
                    blk     <= blk_now;
                    idx     <= 7'd0;
                    last    <= blk_m1[6:1];
                    open_lo <= {cart[15:1], 1'b0};
                    if (stop) begin
                        stop    <= 1'b0;
                        dma_run <= 1'b0;
                        state   <= S_IDLE;
                    end else begin
                        state   <= beyond ? S_RPUT : S_RCMD;
                    end
                end
                S_RCMD: begin
                    if (cmd_ready)
                        state <= S_RDATA;
                end
                S_RDATA: begin
                    if (rd_valid) begin
                        idx <= idx + 7'd1;
                        if (rd_last) begin
                            if (idx == {1'b0, last}) begin
                                idx   <= 7'd0;
                                state <= S_RPUT;
                            end else begin
                                state <= S_RCMD;
                            end
                        end
                    end
                end
                S_RPUT: begin
                    if (cart_ready) begin
                        cart <= cart_next;
                        idx  <= idx + 7'd1;
                        if (idx == {1'b0, last})
                            state <= S_NEXT;
                    end
                end

                // ------------------------------------------------------
                // A block is done
                // ------------------------------------------------------
                S_NEXT: begin
                    if (dma_dir)
                        dram <= {base + {15'd0, hi_up[8:3]}, 2'b00};
                    else
                        dram <= dram + {16'd0, blk_words};
                    cut   <= (first && dma_dir && {5'd0, mis, 1'b0} + hi <= 8'd8) ? mis : 2'd0;
                    rem   <= rem - {17'd0, blk};
                    first <= 1'b0;
                    if (rem == {17'd0, blk}) begin
                        stop    <= 1'b0;
                        dma_run <= 1'b0;
                        irq_f   <= 1'b1;
                        state   <= S_IDLE;
                    end else if (stop) begin
                        stop    <= 1'b0;
                        dma_run <= 1'b0;
                        state   <= S_IDLE;
                    end else begin
                        state   <= dma_dir ? S_WPLAN : S_RPLAN;
                    end
                end
                default: state <= S_IDLE;
            endcase
        end
    end
endmodule
