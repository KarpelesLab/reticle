// sd_extent_reader -- a byte address and a length in front of `sd_host`:
// the read port `mp4_demux` has, for a file that lies on the card as one
// contiguous run of blocks starting at `base_lba`.
//
// The port
//   `rd_req` with `rd_addr` and `rd_len` until `rd_ack`, which comes one
//   cycle after the request is seen; then exactly `rd_len` bytes on
//   `rd_data` / `rd_valid` / `rd_ready`, or `rd_err` for one cycle in
//   place of the bytes still owed. One request at a time. `rd_addr` is
//   a byte offset into the extent; nothing here knows how long the
//   extent is, and a read past its end reads whatever block follows.
//
// Two ways to serve a request
//   A request of at most SMALL bytes that lies inside one block is
//   served from a cache of 2**CACHE_BITS blocks, direct mapped on the
//   low bits of the block number: a hit costs two cycles a byte and no
//   card access, a miss reads the block (CMD17) into the cache first and
//   gives nothing out until its CRC has been checked. That is for the
//   demultiplexer's table reads, four to twelve bytes at a time from a
//   dozen cursors that each move forwards slowly.
//
//   Anything else is streamed: one read of every block the range
//   touches (CMD18, or CMD17 for one), the bytes before the range and
//   after it dropped, the bytes of it passed straight through with the
//   client's back-pressure. The cache is neither used nor changed. The
//   **last byte is held back until the host says the read was good**: a
//   block's CRC is known only after its bytes, so this is what makes
//   `rd_err` arrive before the client has been given everything -- a
//   client that acts on a read only once it is complete never acts on a
//   bad one.
//
// What it does not do
//   No extent list: a fragmented file needs the mapping from file offset
//   to block done in front of this, request by request. No read-ahead,
//   no write, no retry: a failed read is `rd_err` and the client's to
//   repeat. `invalidate` empties the cache, for a changed card.
module sd_extent_reader #(
    // Bits of the host's block count; 24 covers any 32-bit length.
    parameter CNT_W      = 24,
    // The cache holds 2**CACHE_BITS blocks of 512 bytes; 1 to 6.
    parameter CACHE_BITS = 4,
    // The longest request the cache serves, in bytes; 1 to 512.
    parameter SMALL      = 16
) (
    input  wire             clk,
    input  wire             rst_n,

    // The extent's first block, held while a request is in progress.
    input  wire [31:0]      base_lba,
    input  wire             invalidate,

    // The client.
    input  wire             rd_req,
    input  wire [31:0]      rd_addr,
    input  wire [31:0]      rd_len,
    output reg              rd_ack,
    output wire [7:0]       rd_data,
    output wire             rd_valid,
    input  wire             rd_ready,
    output reg              rd_err,

    // `sd_host`: its request, its bytes, its `done` and `err_code`, and
    // its `failed`.
    output wire             h_cmd_valid,
    input  wire             h_cmd_ready,
    output reg  [31:0]      h_cmd_lba,
    output reg  [CNT_W-1:0] h_cmd_count,
    input  wire [7:0]       h_data,
    input  wire             h_valid,
    output wire             h_ready,
    input  wire             h_done,
    input  wire [3:0]       h_err_code,
    input  wire             h_failed
);
    localparam CB   = CACHE_BITS;
    localparam SETS = 1 << CB;
    localparam TAGW = 23 - CB;

    localparam [3:0] A_IDLE = 4'd0,
                     A_TAG  = 4'd10,  // the set's tag out of its memory
                     A_LOOK = 4'd1,   // is the block in the cache
                     A_CMD  = 4'd2,   // ask the host
                     A_FILL = 4'd3,   // a block into the cache
                     A_RD   = 4'd4,   // a byte of the cache out of the memory
                     A_OUT  = 4'd5,   // ... and to the client
                     A_SKIP = 4'd6,   // bytes before the range
                     A_PASS = 4'd7,   // the range, but for its last byte
                     A_DROP = 4'd8,   // bytes after it, until `done`
                     A_LAST = 4'd9;   // the last byte

    reg  [3:0]      st;
    reg  [22:0]     blk;        // block of the extent the request starts in
    reg  [8:0]      off;        // offset in it
    reg  [8:0]      ptr;        // bytes to skip; the fill and read pointer
    reg  [31:0]     cnt;        // bytes still owed
    reg             cached;
    reg  [7:0]      last_q;

    reg  [7:0]      mem [0:512*SETS-1];
    reg  [7:0]      mem_q;
    reg  [TAGW-1:0] tag [0:SETS-1];
    reg  [TAGW-1:0] tag_q;
    reg  [SETS-1:0] held;       // the set holds the block its tag names

    wire [CB-1:0]   set   = blk[CB-1:0];
    wire [32:0]     span  = {1'b0, rd_len} + {24'd0, rd_addr[8:0]};
    wire [32:0]     upto  = span + 33'd511;
    wire            hit   = held[set] && (tag_q == blk[22:CB]);
    wire            one   = (cnt == 32'd1);
    wire            bad   = (h_err_code != 4'd0);

    assign h_cmd_valid = (st == A_CMD) && !h_failed;
    assign h_ready     = (st == A_FILL) || (st == A_SKIP) || (st == A_DROP)
                         || (st == A_PASS && (one || rd_ready));
    assign rd_valid    = (st == A_OUT) || (st == A_LAST)
                         || (st == A_PASS && h_valid && !one);
    assign rd_data     = (st == A_OUT) ? mem_q : (st == A_LAST) ? last_q : h_data;

    always @(posedge clk) begin
        if (st == A_FILL && h_valid)
            mem[{set, ptr}] <= h_data;
        mem_q <= mem[{set, ptr}];
        if (st == A_FILL && h_done && !bad)
            tag[set] <= blk[22:CB];
        tag_q <= tag[set];
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            st          <= A_IDLE;
            blk         <= 23'd0;
            off         <= 9'd0;
            ptr         <= 9'd0;
            cnt         <= 32'd0;
            cached       <= 1'b0;
            last_q      <= 8'd0;
            held        <= {SETS{1'b0}};
            rd_ack      <= 1'b0;
            rd_err      <= 1'b0;
            h_cmd_lba   <= 32'd0;
            h_cmd_count <= {CNT_W{1'b0}};
        end else begin
            rd_ack <= 1'b0;
            rd_err <= 1'b0;

            case (st)
                A_IDLE: if (rd_req && !rd_ack) begin
                    rd_ack <= 1'b1;
                    blk    <= rd_addr[31:9];
                    off    <= rd_addr[8:0];
                    ptr    <= rd_addr[8:0];
                    cnt    <= rd_len;
                    cached  <= (rd_len <= SMALL) && (span <= 33'd512);
                    h_cmd_count <= upto[32:9];
                    if (rd_len != 32'd0)
                        st <= A_TAG;
                end

                A_TAG: st <= A_LOOK;

                // `tag_q` is the tag of the set `blk` names, read in the
                // cycle before.
                A_LOOK: begin
                    h_cmd_lba <= base_lba + {9'd0, blk};
                    if (cached && hit)
                        st <= A_RD;
                    else begin
                        if (cached)
                            held[set] <= 1'b0;
                        st <= A_CMD;
                    end
                end

                A_CMD: begin
                    if (h_failed) begin
                        rd_err <= 1'b1;
                        st     <= A_IDLE;
                    end else if (h_cmd_ready) begin
                        if (cached) begin
                            ptr <= 9'd0;
                            st  <= A_FILL;
                        end else
                            st <= (ptr == 9'd0) ? A_PASS : A_SKIP;
                    end
                end

                // The whole block goes in, from its first byte.
                A_FILL: begin
                    if (h_valid)
                        ptr <= ptr + 9'd1;
                    if (h_done) begin
                        if (bad) begin
                            rd_err <= 1'b1;
                            st     <= A_IDLE;
                        end else begin
                            held[set] <= 1'b1;
                            ptr       <= off;
                            st        <= A_RD;
                        end
                    end
                end

                A_RD: st <= A_OUT;

                A_OUT: if (rd_ready) begin
                    ptr <= ptr + 9'd1;
                    cnt <= cnt - 32'd1;
                    st  <= one ? A_IDLE : A_RD;
                end

                A_SKIP: begin
                    if (h_valid) begin
                        ptr <= ptr - 9'd1;
                        if (ptr == 9'd1)
                            st <= A_PASS;
                    end
                    if (h_done) begin
                        rd_err <= 1'b1;
                        st     <= A_IDLE;
                    end
                end

                A_PASS: begin
                    if (h_valid && h_ready) begin
                        cnt <= cnt - 32'd1;
                        if (one) begin
                            last_q <= h_data;
                            st     <= A_DROP;
                        end
                    end
                    if (h_done) begin
                        rd_err <= 1'b1;
                        st     <= A_IDLE;
                    end
                end

                A_DROP: if (h_done) begin
                    if (bad) begin
                        rd_err <= 1'b1;
                        st     <= A_IDLE;
                    end else
                        st <= A_LAST;
                end

                A_LAST: if (rd_ready)
                    st <= A_IDLE;

                default: st <= A_IDLE;
            endcase

            if (invalidate)
                held <= {SETS{1'b0}};
        end
    end
endmodule
