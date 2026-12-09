// n64_ai — the Nintendo 64's Audio Interface: six registers and a DMA
// that reads 16-bit stereo samples out of RDRAM at the rate software
// sets.
//
// What it does
//   Written from the n64brew wiki's "Audio Interface" page; README.md
//   says which sentence each behaviour is.
//
//   The registers, on the register port of docs/n64.md §3.2 at
//   0450_0000, mirrored every 0x20 bytes:
//
//     00  AI_DRAM_ADDR  write: where the next buffer is, bits 23:3
//     04  AI_LENGTH     write: its length in bytes, bits 17:3, which
//                       gives the buffer to the DMA. Read: the bytes
//                       left of the one playing
//     08  AI_CONTROL    write: bit 0 enables the DMA
//     0C  AI_STATUS     read: FULL (31 and 0), BUSY (30), ENABLED (25),
//                       and ones in bits 24 and 20. Any write clears
//                       the interrupt
//     10  AI_DACRATE    write: fourteen bits, the sample period
//     14  AI_BITRATE    write: four bits, held
//
//   The four write-only registers read as AI_LENGTH does.
//
//   One buffer plays and one waits. A length written while nothing
//   plays starts that buffer; written while one plays it waits, and
//   FULL is set; written while one waits it is dropped. When the buffer
//   playing ends the one waiting starts. `irq` rises whenever a buffer
//   STARTS, which is the page's point: software queues the next one
//   while this one plays.
//
//   A sample is taken every AI_DACRATE + 1 pulses of `vclk_en`, the
//   console's video clock, while the DMA is enabled and a buffer plays:
//   four bytes, left then right, each sixteen bits big-endian, through
//   one port of `n64_rdram`. `aud_valid` is high for one cycle with
//   each, and `aud_l` and `aud_r` hold it until the next.
//
// What it does not do
//   Make sound when there is none to make: with no buffer playing there
//   is no strobe, and the outputs hold the last sample. A board that
//   wants silence there watches for the strobe to stop.
//
//   The serial DAC. AI_BITRATE is held and unused, and AI_STATUS's
//   COUNT, word clock and bit clock read zero.
//
//   The part's delayed carry, by which a buffer ending exactly at an
//   8 KiB boundary plays the next one from 0x2000 further on. A buffer
//   above 8 MiB wraps into the console's memory. A length of zero is
//   dropped.
module n64_ai #(
    parameter SS_ENABLE = 0
) (
    input  wire        clk,
    input  wire        rst_n,
    // One pulse per period of the video clock.
    input  wire        vclk_en,

    input  wire        reg_req,
    input  wire        reg_we,
    input  wire [19:2] reg_addr,
    input  wire [31:0] reg_wdata,
    output wire        reg_ready,
    output wire [31:0] reg_rdata,
    output wire        irq,

    // One port of n64_rdram; it only reads, two words at a time.
    output wire        cmd_valid,
    input  wire        cmd_ready,
    output wire [21:0] cmd_addr,
    output wire [3:0]  cmd_len,
    input  wire        rd_valid,
    input  wire [17:0] rd_data,
    input  wire        rd_last,

    output wire        aud_valid,
    output wire [15:0] aud_l,
    output wire [15:0] aud_r,

    // Save-state. `ss_o` is every functional flip-flop of the block — the
    // six registers, the interrupt flag, the BUSY/FULL state, the playing
    // and waiting buffers' address/length double-buffer, the sample clock,
    // the DMA state and the sample FIFO — concatenated in the fixed order
    // the `ss_o` assign and the restore branch below share; keep the two
    // identical. To restore, drive `ss_i` with a value read from `ss_o`
    // and hold `ss_we` high: the block then stands frozen at `ss_i`, and
    // the last `ss_we` edge leaves every flip-flop at `ss_i`. Width is
    // `SS_W` (200). There is no memory here — the sample FIFO is two
    // registers — so the whole state rides `ss_o`. Everything is
    // parameter-gated: with `SS_ENABLE` zero `ss_we` does nothing, so a
    // consumer that leaves the port off pays nothing.
    output wire [199:0] ss_o,
    input  wire [199:0] ss_i,
    input  wire         ss_we
);
    // `ss_load` is the one gate: set only when SS_ENABLE is nonzero and
    // `ss_we` is high, it selects the restore branch of the process below.
    localparam SS_W = 200;
    wire ss_load = (SS_ENABLE != 0) & ss_we;

    reg [23:3] dram;           // AI_DRAM_ADDR
    reg        enable;
    reg [13:0] dacrate;
    reg [3:0]  bitrate;
    reg        irq_f;

    reg        busy, full;
    reg [23:2] cur;            // the sample to read next
    reg [17:2] rem;            // samples left of the buffer playing
    reg [23:3] nxt_addr;       // the buffer waiting
    reg [17:3] nxt_len;

    reg [13:0] cnt;            // video clocks to the next sample
    reg        due;            // a sample period has ended
    reg [1:0]  fs;             // 0 idle, 1 command, 2 data
    reg [15:0] left_q, right_q;
    reg        valid_q;

    reg        ack;
    reg [31:0] rdata;
    wire       go  = reg_req && !ack;
    wire [2:0] num = reg_addr[4:2];

    assign reg_ready = ack;
    assign reg_rdata = rdata;
    assign irq       = irq_f;

    assign cmd_valid = (fs == 2'd1);
    assign cmd_addr  = {cur[22:2], 1'b0};
    assign cmd_len   = 4'd1;
    assign aud_valid = valid_q;
    assign aud_l     = left_q;
    assign aud_r     = right_q;

    wire [14:0] new_len   = reg_wdata[17:3];
    wire        len_write = go && reg_we && (num == 3'd1) && (new_len != 15'd0);
    // The buffer playing gives its last sample this cycle.
    wire        last_done = (fs == 2'd2) && rd_valid && rd_last && (rem == 16'd1);

    // Every flip-flop, in the order the restore branch loads them. This
    // assign and that branch are the only two places the order appears;
    // keep them identical.
    assign ss_o = {
        dram, enable, dacrate, bitrate, irq_f, busy, full,
        cur, rem, nxt_addr, nxt_len, cnt, due, fs,
        left_q, right_q, valid_q, ack, rdata};

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            dram <= 21'd0; enable <= 1'b0; dacrate <= 14'd0; bitrate <= 4'd0;
            irq_f <= 1'b0; busy <= 1'b0; full <= 1'b0;
            cur <= 22'd0; rem <= 16'd0; nxt_addr <= 21'd0; nxt_len <= 15'd0;
            cnt <= 14'd0; due <= 1'b0; fs <= 2'd0;
            left_q <= 16'd0; right_q <= 16'd0; valid_q <= 1'b0;
            ack <= 1'b0; rdata <= 32'd0;
        end else if (ss_load) begin
            // ---- a save-state restore ----
            // Load every flip-flop from `ss_i`, in the order `ss_o` above
            // concatenates them. While `ss_we` is held the block takes this
            // branch every clock, so it stands frozen at `ss_i`.
            {dram, enable, dacrate, bitrate, irq_f, busy, full,
             cur, rem, nxt_addr, nxt_len, cnt, due, fs,
             left_q, right_q, valid_q, ack, rdata} <= ss_i;
        end else begin
            ack     <= go;
            valid_q <= 1'b0;

            // The sample clock.
            if (vclk_en) begin
                if (cnt == 14'd0) begin
                    cnt <= dacrate;
                    due <= 1'b1;
                end else begin
                    cnt <= cnt - 14'd1;
                end
            end

            // One sample.
            case (fs)
                2'd0: begin
                    if (due) begin
                        due <= 1'b0;
                        if (enable && busy)
                            fs <= 2'd1;
                    end
                end
                2'd1: begin
                    if (cmd_ready)
                        fs <= 2'd2;
                end
                default: begin
                    if (rd_valid) begin
                        left_q  <= right_q;
                        right_q <= rd_data[15:0];
                        if (rd_last) begin
                            valid_q <= 1'b1;
                            cur     <= cur + 22'd1;
                            rem     <= rem - 16'd1;
                            fs      <= 2'd0;
                        end
                    end
                end
            endcase

            // The buffer playing ends: the one waiting starts.
            if (last_done) begin
                if (full) begin
                    cur   <= {nxt_addr, 1'b0};
                    rem   <= {nxt_len, 1'b0};
                    full  <= 1'b0;
                    irq_f <= 1'b1;
                end else begin
                    busy <= 1'b0;
                end
            end

            // A buffer given.
            if (len_write) begin
                if (!busy) begin
                    cur   <= {dram, 1'b0};
                    rem   <= {new_len, 1'b0};
                    busy  <= 1'b1;
                    irq_f <= 1'b1;
                end else if (last_done && !full) begin
                    // It arrives as the last sample leaves: it starts.
                    cur   <= {dram, 1'b0};
                    rem   <= {new_len, 1'b0};
                    busy  <= 1'b1;
                    irq_f <= 1'b1;
                end else if (!full || last_done) begin
                    nxt_addr <= dram;
                    nxt_len  <= new_len;
                    full     <= 1'b1;
                end
            end

            if (go && !reg_we) begin
                if (num == 3'd3)
                    rdata <= {full, busy, 4'd0, enable, 1'b1, 3'd0, 1'b1, 19'd0, full};
                else
                    rdata <= {14'd0, rem, 2'b00};
            end
            if (go && reg_we) begin
                case (num)
                    3'd0: dram    <= reg_wdata[23:3];
                    3'd2: enable  <= reg_wdata[0];
                    3'd3: irq_f   <= 1'b0;
                    3'd4: dacrate <= reg_wdata[13:0];
                    3'd5: bitrate <= reg_wdata[3:0];
                    default: ;
                endcase
            end
        end
    end
endmodule
