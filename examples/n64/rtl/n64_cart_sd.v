// n64_cart_sd — the console's cartridge bus with its ROM streamed from an
// SD card, in place of the ROM-in-SDRAM path `n64_cart` serves. It is the
// SD side of `n64_core`'s `ROM_SOURCE`: the two carts are interchangeable
// behind the PI, and the SDRAM one stays the default.
//
// Why it exists
//   `n64_cart` keeps the ROM image in the same 32 MiB SDRAM as the 8 MiB
//   of RDRAM, so it tops out near 21 MiB (ROM_WORDS). A full 32 MiB ROM
//   does not fit. The SD card is read-only mass storage that does not
//   share the SDRAM, so the ROM can be the whole 32 MiB and more.
//
// What it does
//   Answers `n64_pi`'s bus port sixteen bits at a time, exactly as
//   `n64_cart` does.
//
//   The ROM. PI addresses 1000_0000 upward are a byte offset into the
//   ROM file: byte {cart_addr[27:1], 0} and the byte after it, read
//   through `sd_extent_reader` and returned as one word with the byte at
//   the lower address in bits 15:8 — the order a `.z64` file has. The
//   offset is byte-addressed and 28 bits wide, so a ROM up to 256 MiB is
//   reachable without any SDRAM cap; ROM_BYTES is where "nothing answers"
//   begins (32 MiB by default) and beyond it the bus is open, as a real
//   cartridge's is. A write to the ROM is accepted and does nothing.
//
//   Where the ROM sits on the card is the caller's to say. `rom_base_lba`
//   is an input a board or loader drives at run time: it works out where
//   the ROM data lies — a FAT/exFAT directory lookup, a partition entry,
//   or a fixed place — and hands in the first 512-byte block. **No file
//   system is parsed in hardware**; this streams from the block it is
//   told to, one contiguous extent, through `sd_extent_reader`.
//
//   SD is slow, and that is correct. A read the extent reader's cache
//   misses is a 512-byte block read off the card (CMD17), tens of
//   thousands of `clk` cycles; a hit is a couple. A PI-DMA burst is a run
//   of sequential sixteen-bit reads, so the first word of each 512-byte
//   block misses and the next 255 hit — the ROM comes in a block at a
//   time and the PI simply stalls longer on the miss. The ready/valid
//   handshake to the PI is held across however long the card takes, so a
//   slow read never drops or corrupts a word.
//
//   A read the card fails (`rd_err`) completes the PI access with a zero
//   word rather than hanging the bus. The PI stays live; the program sees
//   a bad word, which is the honest result of a bad card.
//
//   IS-Viewer, at 13FF_0000, and `cart_none` open bus elsewhere are
//   `n64_cart`'s, kept here unchanged.
//
//   With SDRAM_CACHE the ROM is read through `n64_sd_cache` in place of
//   `sd_extent_reader`: every block read off the card is kept in an area
//   of the SDRAM (SDRAM_BASE, SDRAM_WORDS) on the client port `s_*`, so
//   the card is asked for a block once and the SDRAM afterwards. What a
//   program reads is the same word for word — the ROM, the cap, the zero
//   word of a failed read — and only how long it waits changes.
//   `n64_sd_cache`'s header has the cache. At the default 0 that module
//   is not named, `s_*` is tied off and `s_rst_n` is not looked at.
//
// What it does not do
//   Parse a file system or map a fragmented file (one contiguous extent
//   only — the caller places it). Save memory (0800_0000), the 64DD, the
//   rest of IS-Viewer's registers (read zero). A ROM over 32 MiB needs
//   ROM_BYTES raised; a 64 MiB ROM with its own address mapper is out of
//   scope. It reads the card and never writes it.
module n64_cart_sd #(
    // Where "nothing answers" begins, a byte offset from 1000_0000. The
    // default is 32 MiB, the point of this cart; raise it for a larger
    // image, up to the 256 MiB the 28-bit offset reaches.
    parameter [31:0] ROM_BYTES  = 32'h0200_0000,
    parameter        ISV_BYTES  = 512,
    // Passed to `sd_extent_reader`. CNT_W is the host's block count,
    // which must match the `sd_host` it is wired to; the cache holds
    // 2**CACHE_BITS blocks of 512 bytes.
    parameter        CNT_W      = 24,
    parameter        CACHE_BITS = 4,
    // 1: the ROM is cached in the SDRAM by `n64_sd_cache`, whose these
    // are: the area in sixteen-bit words, the blocks in one card read,
    // and whether it reads ahead in the background. CACHE_BITS then does
    // nothing.
    parameter        SDRAM_CACHE    = 0,
    parameter [23:0] SDRAM_BASE     = 24'h600000,
    parameter [23:0] SDRAM_WORDS    = 24'h9FFE00,
    parameter        SDRAM_RUN      = 8,
    parameter        SDRAM_PREFETCH = 1,
    // With LIMIT_BLOCKS, rom_blocks can shorten the extent at run time.
    // Otherwise ROM_BYTES alone determines where the open bus begins.
    parameter        LIMIT_BLOCKS = 0,
    parameter        SS_ENABLE = 0
) (
    input  wire        clk,
    // The console's reset. With SDRAM_CACHE it is also read as a level,
    // so it must be a register of `clk`, as `n64_core`'s is.
    input  wire        rst_n,
    // The SDRAM controller's reset (SDRAM_CACHE only): a burst on `s_*`
    // is finished whatever `rst_n` does.
    input  wire        s_rst_n,

    // The ROM file's first block on the card, driven by the caller at run
    // time (see the header). Held while a read is in progress.
    input  wire [31:0] rom_base_lba,
    // Number of 512-byte blocks, set under reset and held until reset.
    // Zero means an empty extent when LIMIT_BLOCKS is enabled.
    input  wire [19:0] rom_blocks,

    input  wire        cart_req,
    input  wire        cart_we,
    input  wire [31:1] cart_addr,
    input  wire [15:0] cart_wdata,
    output wire        cart_ready,
    output wire        cart_none,
    output wire [15:0] cart_rdata,

    // `sd_host`, reached through the `sd_extent_reader` inside: its
    // request, its bytes, its `done`/`err_code` and its `failed`. These
    // map one-to-one onto `sd_host`'s command and read ports.
    output wire             h_cmd_valid,
    input  wire             h_cmd_ready,
    output wire [31:0]      h_cmd_lba,
    output wire [CNT_W-1:0] h_cmd_count,
    input  wire [7:0]       h_data,
    input  wire             h_valid,
    output wire             h_ready,
    input  wire             h_done,
    input  wire [3:0]       h_err_code,
    input  wire             h_failed,

    // One client port of `sdram_burst` (SDRAM_CACHE only; idle
    // otherwise). Its writes enable both bytes.
    output wire        s_cmd_valid,
    input  wire        s_cmd_ready,
    output wire        s_cmd_we,
    output wire [23:0] s_cmd_addr,
    output wire [3:0]  s_cmd_len,
    output wire        s_wr_valid,
    input  wire        s_wr_ready,
    output wire [15:0] s_wr_data,
    input  wire        s_rd_valid,
    input  wire [15:0] s_rd_data,
    input  wire        s_rd_last,

    output wire        text_valid,
    output wire [7:0]  text_data,
    input  wire        text_ready,
    output wire        ss_idle,
    input  wire        ss_pause
);
    localparam ISV_WORDS = ISV_BYTES / 2;
    localparam IW        = $clog2(ISV_WORDS);
    localparam LW        = $clog2(ISV_BYTES + 1);

    localparam [2:0] S_IDLE = 3'd0,
                     S_REQ  = 3'd1,   // the extent read is offered
                     S_HI   = 3'd2,   // its high byte is on the way
                     S_LO   = 3'd3,   // its low byte is on the way
                     S_BUF  = 3'd4,   // the buffer's word is being read
                     S_LOAD = 3'd5,   // text: a word of the buffer
                     S_SEND = 3'd6,   // text: a byte of it
                     S_CACHE = 3'd7;  // the word is asked of the cache

    reg [2:0]    state;
    reg          done;
    reg          none;
    reg [15:0]   q;
    reg [LW-1:0] len;
    reg [IW:0]   pos;          // a byte of the buffer
    reg          req;          // `rd_req` to the extent reader

    reg [15:0]   isv [0:ISV_WORDS-1];
    reg [15:0]   isv_q;

    wire        go      = cart_req && !done;
    wire        in_rom  = (cart_addr[31:28] == 4'h1);
    wire        in_isv  = (cart_addr[31:16] == 16'h13FF);
    // The byte offset into the ROM file, and whether it is inside the ROM.
    wire [31:0] rom_addr = {4'd0, cart_addr[27:1], 1'b0};
    localparam [19:0] MAX_BLOCKS = (ROM_BYTES + 511) / 512;
    wire [19:0] blocks = (LIMIT_BLOCKS != 0 && rom_blocks < MAX_BLOCKS)
                       ? rom_blocks : MAX_BLOCKS;
    wire        rom_ok = in_rom && !in_isv && (rom_addr < ROM_BYTES)
                       && ({1'b0, rom_addr[27:9]} < blocks);
    // IS-Viewer: the length is byte 0x14, word 0x0B; the buffer starts at
    // byte 0x20, word 0x10.
    wire [14:0] isv_off = cart_addr[15:1];
    wire [14:0] buf_off = isv_off - 15'h10;
    wire        in_buf  = in_isv && (isv_off >= 15'h10) &&
                          (buf_off < ISV_WORDS);
    wire        is_len  = in_isv && (isv_off == 15'h0B);
    wire [15:0] len_cap = (cart_wdata > ISV_BYTES) ? ISV_BYTES : cart_wdata;
    wire [IW+1:0] pos_next = {1'b0, pos} + {{(IW+1){1'b0}}, 1'b1};

    wire [IW-1:0] isv_at = (state == S_IDLE) ? buf_off[IW-1:0] : pos[IW:1];

    // The ROM's source: the extent reader, byte-addressed, reading two
    // bytes a PI word; or the SDRAM cache, a word at a time.
    wire        re_ack, re_valid, re_err;
    wire [7:0]  re_data;
    wire        rd_ready = (state == S_HI) || (state == S_LO);
    wire        c_done, c_err;
    wire [15:0] c_data;
    wire cache_idle;
    assign ss_idle = state == S_IDLE && !done && cache_idle;

    generate
    if (SDRAM_CACHE == 0) begin : g_stream
        assign cache_idle = 1'b1;
        sd_extent_reader #(
            .CNT_W(CNT_W), .CACHE_BITS(CACHE_BITS), .SMALL(16)
        ) reader (
            .clk(clk), .rst_n(rst_n),
            .base_lba(rom_base_lba), .invalidate(1'b0),
            .rd_req(req), .rd_addr(rom_addr), .rd_len(32'd2),
            .rd_ack(re_ack), .rd_data(re_data), .rd_valid(re_valid),
            .rd_ready(rd_ready), .rd_err(re_err),
            .h_cmd_valid(h_cmd_valid), .h_cmd_ready(h_cmd_ready),
            .h_cmd_lba(h_cmd_lba), .h_cmd_count(h_cmd_count),
            .h_data(h_data), .h_valid(h_valid), .h_ready(h_ready),
            .h_done(h_done), .h_err_code(h_err_code), .h_failed(h_failed)
        );
        assign c_done      = 1'b0;
        assign c_err       = 1'b0;
        assign c_data      = 16'd0;
        assign s_cmd_valid = 1'b0;
        assign s_cmd_we    = 1'b0;
        assign s_cmd_addr  = 24'd0;
        assign s_cmd_len   = 4'd0;
        assign s_wr_valid  = 1'b0;
        assign s_wr_data   = 16'd0;
    end else begin : g_cache
        n64_sd_cache #(
            .SS_ENABLE(SS_ENABLE),
            .ROM_BYTES(ROM_BYTES), .BASE(SDRAM_BASE), .WORDS(SDRAM_WORDS),
            .CNT_W(CNT_W), .RUN(SDRAM_RUN), .PREFETCH(SDRAM_PREFETCH)
        ) cache (
            .clk(clk), .rst_n(s_rst_n), .clr(!rst_n),
            .ss_pause(ss_pause), .ss_idle(cache_idle),
            .rom_base_lba(rom_base_lba), .blocks(blocks),
            .rd_req(state == S_CACHE), .rd_addr(cart_addr[27:1]),
            .rd_done(c_done), .rd_err(c_err), .rd_data(c_data),
            .h_cmd_valid(h_cmd_valid), .h_cmd_ready(h_cmd_ready),
            .h_cmd_lba(h_cmd_lba), .h_cmd_count(h_cmd_count),
            .h_data(h_data), .h_valid(h_valid), .h_ready(h_ready),
            .h_done(h_done), .h_err_code(h_err_code), .h_failed(h_failed),
            .s_cmd_valid(s_cmd_valid), .s_cmd_ready(s_cmd_ready),
            .s_cmd_we(s_cmd_we), .s_cmd_addr(s_cmd_addr),
            .s_cmd_len(s_cmd_len),
            .s_wr_valid(s_wr_valid), .s_wr_ready(s_wr_ready),
            .s_wr_data(s_wr_data),
            .s_rd_valid(s_rd_valid), .s_rd_data(s_rd_data),
            .s_rd_last(s_rd_last)
        );
        assign re_ack   = 1'b0;
        assign re_valid = 1'b0;
        assign re_err   = 1'b0;
        assign re_data  = 8'd0;
    end
    endgenerate

    assign cart_ready = done;
    assign cart_none  = none;
    assign cart_rdata = q;
    assign text_valid = (state == S_SEND);
    assign text_data  = pos[0] ? isv_q[7:0] : isv_q[15:8];

    always @(posedge clk) begin
        isv_q <= isv[isv_at];
        if (state == S_IDLE && go && cart_we && in_buf)
            isv[buf_off[IW-1:0]] <= cart_wdata;
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state <= S_IDLE;
            done  <= 1'b0;
            none  <= 1'b0;
            q     <= 16'd0;
            len   <= {LW{1'b0}};
            pos   <= {(IW+1){1'b0}};
            req   <= 1'b0;
        end else begin
            done <= 1'b0;
            case (state)
                S_IDLE: begin
                    if (go) begin
                        none <= 1'b0;
                        q    <= 16'd0;
                        if (cart_we) begin
                            done <= 1'b1;
                            if (is_len && len_cap != 16'd0) begin
                                len   <= len_cap[LW-1:0];
                                pos   <= {(IW+1){1'b0}};
                                state <= S_LOAD;
                            end
                        end else if (rom_ok && SDRAM_CACHE != 0) begin
                            state <= S_CACHE;
                        end else if (rom_ok) begin
                            req   <= 1'b1;
                            state <= S_REQ;
                        end else if (in_buf) begin
                            state <= S_BUF;
                        end else begin
                            none <= !in_isv;
                            done <= 1'b1;
                        end
                    end
                end
                // The extent reader takes the request one cycle after it
                // sees it; drop `rd_req` then and wait for the two bytes.
                S_REQ: begin
                    if (re_ack) begin
                        req   <= 1'b0;
                        state <= S_HI;
                    end
                end
                // The byte at the lower address is the word's high half.
                S_HI: begin
                    if (re_err) begin
                        q     <= 16'd0;
                        done  <= 1'b1;
                        state <= S_IDLE;
                    end else if (re_valid) begin
                        q[15:8] <= re_data;
                        state   <= S_LO;
                    end
                end
                S_LO: begin
                    if (re_err) begin
                        done  <= 1'b1;
                        state <= S_IDLE;
                    end else if (re_valid) begin
                        q[7:0] <= re_data;
                        done   <= 1'b1;
                        state  <= S_IDLE;
                    end
                end
                // The cache answers with the word, or with a zero word
                // for a read the card failed.
                S_CACHE: begin
                    if (c_done) begin
                        q     <= c_err ? 16'd0 : c_data;
                        done  <= 1'b1;
                        state <= S_IDLE;
                    end
                end
                S_BUF: begin
                    q     <= isv_q;
                    done  <= 1'b1;
                    state <= S_IDLE;
                end
                S_LOAD: begin
                    state <= S_SEND;
                end
                S_SEND: begin
                    if (text_ready) begin
                        pos <= pos_next[IW:0];
                        if (pos_next == len)
                            state <= S_IDLE;
                        else
                            state <= S_LOAD;
                    end
                end
                default: state <= S_IDLE;
            endcase
        end
    end
endmodule
