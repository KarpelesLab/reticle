// n64_blkdev — a block-device port on the console's cartridge bus. N64
// software reads and writes 512-byte blocks, by LBA, of a block device the
// board supplies; this module is the console side of it, and the storage is
// whatever the board connects to the generic block port out the far side.
//
// It follows the same philosophy as `n64_cart_sd`'s ROM-on-a-card: the
// console RTL stays storage-agnostic, and the board decides what the blocks
// live on. Where `n64_cart_sd` only reads (a ROM image), this reads AND
// writes. The board wires the generic block port to its storage; an SD card
// serves both directions through `ip/memory/sd_host`'s `sd_block` adapter
// (`sd_host` with `WRITE = 1`), or a RAM or other flash controller may.
//
// Why it is where it is
//   This is a register+buffer device on the cartridge bus, in the same mould
//   as IS-Viewer (`n64_cart`). It decodes a 64 KiB window at `13FE_0000`,
//   the page immediately below IS-Viewer's `13FF_0000`. Both sit in the top
//   128 KiB of the 64 MiB Cartridge Domain 1 Address 2 ROM region
//   (`1000_0000`–`13FF_FFFF` of the n64brew PI map): an area no commercial
//   ROM reaches (images end well below 64 MiB), which is exactly why
//   homebrew and emulators put memory-mapped devices there. IS-Viewer took
//   the last page; this takes the one before it. The cart-bus mux in
//   `n64_core` answers this window from here and never shows the address to
//   the ROM cartridge, so the ROM, IS-Viewer and open-bus windows are left
//   exactly as they were.
//
// What it does
//   Registers, 16-bit cartridge words at `13FE_0000` (word index is
//   `cart_addr[15:1]`), read back as written so software can detect the
//   device:
//
//     word 0  (byte 00)  LBA[15:0]        R/W  first block of the transfer
//     word 1  (byte 02)  LBA[31:16]       R/W
//     word 2  (byte 04)  COUNT            R/W  blocks, 1..BLOCKS (0 or over
//                                              is clamped to BLOCKS at GO)
//     word 3  (byte 06)  DIR              R/W  bit 0: 0 read (device→buffer),
//                                              1 write (buffer→device)
//     word 4  (byte 08)  GO               W    any write starts a transfer
//                                              with the current LBA/COUNT/DIR
//                                              (ignored while BUSY); reads 0
//     word 5  (byte 0A)  STATUS           R    bit 0 BUSY, bit 1 DONE,
//                                              bit 2 ERR
//
//   DONE is set when a transfer finishes and held until the next GO; ERR is
//   the block port's `blk_err` from that transfer, held the same way.
//   Software polls STATUS, and must not touch the data buffer while BUSY.
//
//   The data buffer, `BLOCKS` × 512 bytes, at byte `1000` (word `0800`) of
//   the window. Sixteen bits a word, the byte at the lower address in bits
//   15:8 — the `.z64`/big-endian order `n64_cart` uses, so a PI-DMA burst
//   moves it to or from RDRAM unchanged. For a write the N64 fills the
//   buffer (direct cartridge writes, or a PI DMA into it) and then writes
//   GO; for a read it writes GO, polls DONE, then drains the buffer. The
//   buffer is a one-write-port RAM shared in time: the N64 reaches it only
//   while idle, the block port only during a transfer, so the two never
//   collide.
//
//   The cartridge handshake is IS-Viewer's: a one-cycle `cart_ready` a
//   access, `cart_req` held until then. Register accesses are answered in
//   one cycle even during a transfer, so a STATUS poll never stalls the
//   bus; a buffer read takes one extra cycle for the RAM, as `n64_cart`'s
//   does. `cart_none` is never raised — the mux owns the window.
//
//   The block port (the "port"). A request is `blk_req` with `blk_lba`,
//   `blk_count` (512-byte blocks) and `blk_write`, held until `blk_ack`.
//   Then the data streams a byte at a time, 512 × `blk_count` bytes in LBA
//   order: for a read on `blk_rdata`/`blk_rvalid`/`blk_rready`, for a write
//   on `blk_wdata`/`blk_wvalid`/`blk_wready`. `blk_done` pulses one cycle
//   after the last byte, with `blk_err`. Every handshake tolerates a slow
//   backing — the stream simply waits — so storage as slow as a card drops
//   nothing, the same as `n64_cart_sd`'s SD path.
//
// What it does not do
//   No file system and no placement: the LBA is handed to the board as-is,
//   which decides where the block lives, exactly as `rom_base_lba` does for
//   the ROM. Both directions reach whatever the board wires to the generic
//   port — an SD card through `sd_block`/`sd_host` (CMD24/CMD25), a RAM, a
//   different flash controller. Up to BLOCKS blocks a transfer, 512 bytes
//   each; a longer run is several transfers. It is simulation-only and has
//   not run on a part.
module n64_blkdev #(
    // Blocks the data buffer holds, and the most a single transfer moves.
    parameter BLOCKS = 2
) (
    input  wire        clk,
    input  wire        rst_n,

    // The cartridge bus, as the mux in `n64_core` hands it over: only
    // accesses to this device's window arrive here. `cart_none` is the
    // mux's, not this module's.
    input  wire        cart_req,
    input  wire        cart_we,
    input  wire [31:1] cart_addr,
    input  wire [15:0] cart_wdata,
    output wire        cart_ready,
    output wire [15:0] cart_rdata,

    // The generic block port. The board wires storage to it, both
    // directions: an SD card through `sd_block`/`sd_host`, or a RAM or
    // other flash controller. 512-byte blocks.
    output reg         blk_req,
    output wire [31:0] blk_lba,
    output wire [7:0]  blk_count,
    output wire        blk_write,
    input  wire        blk_ack,
    output wire [7:0]  blk_wdata,
    output wire        blk_wvalid,
    input  wire        blk_wready,
    input  wire [7:0]  blk_rdata,
    input  wire        blk_rvalid,
    output wire        blk_rready,
    input  wire        blk_done,
    input  wire        blk_err
);
    localparam BUF_WORDS = BLOCKS * 256;          // 16-bit words in the buffer
    localparam AW        = $clog2(BUF_WORDS);      // its address width
    localparam WCW       = $clog2(BUF_WORDS + 1);  // a word count, 0..BUF_WORDS
    localparam [14:0] BUF_BASE = 15'h0800;         // buffer at byte 1000

    // ------------------------------------------------------------------
    // The registers
    // ------------------------------------------------------------------
    reg [15:0] r_lba_lo, r_lba_hi;
    reg [7:0]  r_count;
    reg        r_dir;

    // The address a cartridge access names, and what it selects.
    wire [14:0] word   = cart_addr[15:1];
    wire        is_reg = (word < 15'h0008);
    wire [2:0]  regsel = word[2:0];
    wire [14:0] boff   = word - BUF_BASE;               // word into the buffer
    wire        is_buf = (word >= BUF_BASE) && (boff < BUF_WORDS);
    wire [AW-1:0] n_word = boff[AW-1:0];

    // ------------------------------------------------------------------
    // The transfer engine (drives BUSY, DONE, ERR and the block port)
    // ------------------------------------------------------------------
    localparam [2:0] T_IDLE  = 3'd0,
                     T_REQ   = 3'd1,   // blk_req offered, waiting for blk_ack
                     T_RD    = 3'd2,   // device→buffer, a byte a beat
                     T_WLOAD = 3'd3,   // write: the RAM word is on its way
                     T_WHI   = 3'd4,   // write: its high byte is offered
                     T_WLO   = 3'd5,   // write: its low byte is offered
                     T_FIN   = 3'd6;   // waiting for blk_done after a write

    reg [2:0]     tstate;
    reg           busy, done_bit, err_bit;
    reg [7:0]     count_l;             // the clamped block count, latched
    reg           dir_l;               // the direction, latched
    reg [AW-1:0]  t_word;              // the buffer word the port is at
    reg           t_half;              // read: the high byte has arrived
    reg [7:0]     rd_hi;               // read: that high byte
    reg [WCW-1:0] w_left;              // write: buffer words still to send

    // Read: the buffer write of a completed byte pair, combinational so it
    // lands the same cycle the low byte arrives (a registered enable would
    // write the cycle late, with the previous pair's data).
    wire        t_we = (tstate == T_RD) && blk_rvalid && t_half;
    wire [15:0] t_wd = {rd_hi, blk_rdata};

    assign blk_lba   = {r_lba_hi, r_lba_lo};
    assign blk_count = count_l;
    assign blk_write = dir_l;

    // The clamp: 1..BLOCKS, 0 or over becoming BLOCKS.
    wire [7:0] cnt_cap = (r_count == 8'd0)        ? 8'd1
                       : (r_count > BLOCKS[7:0])  ? BLOCKS[7:0]
                       :                            r_count;

    // GO: a write to word 4 while not busy. One cycle, because `cart_ready`
    // drops `cart_req`'s hold the cycle after.
    wire go_cmd = cart_req && !cart_ready && cart_we && is_reg && (regsel == 3'd4);

    assign blk_rready = (tstate == T_RD);
    assign blk_wvalid = (tstate == T_WHI) || (tstate == T_WLO);

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            tstate   <= T_IDLE;
            busy     <= 1'b0;
            done_bit <= 1'b0;
            err_bit  <= 1'b0;
            count_l  <= 8'd0;
            dir_l    <= 1'b0;
            t_word   <= {AW{1'b0}};
            t_half   <= 1'b0;
            rd_hi    <= 8'd0;
            w_left   <= {WCW{1'b0}};
            blk_req  <= 1'b0;
        end else begin
            case (tstate)
                T_IDLE: begin
                    if (go_cmd) begin
                        busy     <= 1'b1;
                        done_bit <= 1'b0;
                        err_bit  <= 1'b0;
                        count_l  <= cnt_cap;
                        dir_l    <= r_dir;
                        t_word   <= {AW{1'b0}};
                        t_half   <= 1'b0;
                        // Words to move: COUNT * 256. The product is clamped
                        // to BLOCKS * 256 = BUF_WORDS, so WCW bits hold it.
                        w_left   <= cnt_cap * 9'd256;
                        blk_req  <= 1'b1;
                        tstate   <= T_REQ;
                    end
                end
                T_REQ: begin
                    if (blk_ack) begin
                        blk_req <= 1'b0;
                        tstate  <= dir_l ? T_WLOAD : T_RD;
                    end
                end
                // Device→buffer: a byte a beat, two to a word, high first.
                // The write of the pair lands when the low byte arrives.
                T_RD: begin
                    if (blk_done) begin
                        err_bit  <= blk_err;
                        done_bit <= 1'b1;
                        busy     <= 1'b0;
                        tstate   <= T_IDLE;
                    end else if (blk_rvalid) begin
                        if (!t_half) begin
                            rd_hi  <= blk_rdata;
                            t_half <= 1'b1;
                        end else begin
                            // `t_we`/`t_wd` write buf[t_word] this cycle.
                            t_word <= t_word + {{(AW-1){1'b0}}, 1'b1};
                            t_half <= 1'b0;
                        end
                    end
                end
                // Buffer→device: the RAM read is registered, so wait a cycle
                // for `buf_q` before offering the word's two bytes.
                T_WLOAD: tstate <= T_WHI;
                T_WHI: if (blk_wready) tstate <= T_WLO;
                T_WLO: begin
                    if (blk_wready) begin
                        if (w_left == {{(WCW-1){1'b0}}, 1'b1}) begin
                            tstate <= T_FIN;
                        end else begin
                            w_left <= w_left - {{(WCW-1){1'b0}}, 1'b1};
                            t_word <= t_word + {{(AW-1){1'b0}}, 1'b1};
                            tstate <= T_WLOAD;
                        end
                    end
                end
                T_FIN: begin
                    if (blk_done) begin
                        err_bit  <= blk_err;
                        done_bit <= 1'b1;
                        busy     <= 1'b0;
                        tstate   <= T_IDLE;
                    end
                end
                default: tstate <= T_IDLE;
            endcase
        end
    end

    // ------------------------------------------------------------------
    // The cartridge-bus responder (always live, even during a transfer)
    // ------------------------------------------------------------------
    localparam [0:0] C_IDLE = 1'b0, C_BUF = 1'b1;
    reg        cstate;
    reg        ready;
    reg [15:0] q;

    wire go_acc = cart_req && !ready;

    // The register read-back.
    wire [15:0] reg_rd = (regsel == 3'd0) ? r_lba_lo
                       : (regsel == 3'd1) ? r_lba_hi
                       : (regsel == 3'd2) ? {8'd0, r_count}
                       : (regsel == 3'd3) ? {15'd0, r_dir}
                       : (regsel == 3'd5) ? {13'd0, err_bit, done_bit, busy}
                       :                     16'd0;

    // The N64 writes the buffer only while idle; the mux below hands the
    // RAM's one write port to the transfer engine while busy.
    wire n_buf_we = (cstate == C_IDLE) && go_acc && cart_we && is_buf && !busy;

    assign cart_ready = ready;
    assign cart_rdata = q;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            cstate   <= C_IDLE;
            ready    <= 1'b0;
            q        <= 16'd0;
            r_lba_lo <= 16'd0;
            r_lba_hi <= 16'd0;
            r_count  <= 8'd0;
            r_dir    <= 1'b0;
        end else begin
            ready <= 1'b0;
            case (cstate)
                C_IDLE: begin
                    if (go_acc) begin
                        q <= 16'd0;
                        if (cart_we) begin
                            ready <= 1'b1;
                            if (is_reg) begin
                                case (regsel)
                                    3'd0: r_lba_lo <= cart_wdata;
                                    3'd1: r_lba_hi <= cart_wdata;
                                    3'd2: r_count  <= cart_wdata[7:0];
                                    3'd3: r_dir    <= cart_wdata[0];
                                    default: ;  // GO (4) starts the engine;
                                                // others drop
                                endcase
                            end
                            // A buffer write lands through the RAM block.
                        end else if (is_buf) begin
                            cstate <= C_BUF;   // the RAM read needs a cycle
                        end else begin
                            q     <= is_reg ? reg_rd : 16'd0;
                            ready <= 1'b1;
                        end
                    end
                end
                C_BUF: begin
                    q      <= buf_q;
                    ready  <= 1'b1;
                    cstate <= C_IDLE;
                end
                default: cstate <= C_IDLE;
            endcase
        end
    end

    // ------------------------------------------------------------------
    // The data buffer: one write port, one registered read port, shared in
    // time between the N64 (idle) and the block port (a transfer). It infers
    // as a RAM, not a wall of flip-flops.
    // ------------------------------------------------------------------
    reg [15:0] buf_mem [0:BUF_WORDS-1];
    reg [15:0] buf_q;

    wire [AW-1:0] buf_raddr = busy ? t_word : n_word;
    wire          buf_we    = busy ? t_we   : n_buf_we;
    wire [AW-1:0] buf_waddr = busy ? t_word : n_word;
    wire [15:0]   buf_wd    = busy ? t_wd   : cart_wdata;

    assign blk_wdata = (tstate == T_WHI) ? buf_q[15:8] : buf_q[7:0];

    always @(posedge clk) begin
        buf_q <= buf_mem[buf_raddr];
        if (buf_we)
            buf_mem[buf_waddr] <= buf_wd;
    end
endmodule
