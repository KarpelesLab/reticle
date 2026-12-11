// n64_cartflash — cartridge save FlashRAM on the N64 cartridge bus: the
// 128 KiB (1 Mbit) flash save of cartridge domain 2, at physical
// 0x0800_0000, reached not as flat memory but through a command/status
// register the way the Macronix part commercial cartridges carry is.
//
// What it does
//   Answers `n64_pi`'s cartridge bus, sixteen bits at a time, for the
//   FLASH_KIB kibibytes of domain 2. Unlike the SRAM of `n64_cartsave`,
//   which is plain memory, a flash chip is driven by commands written to
//   a register at 0x0801_0000 and answers a status/identifier word at
//   0x0800_0000; the array is read and the page buffer filled by PI DMA
//   from 0x0800_0000 the way the ROM in domain 1 is.
//
//   The documented core command set, each a 32-bit value the PI writes
//   as two halfwords (the opcode is the top byte, in the high halfword;
//   an offset is the low halfword):
//
//     0xE1000000  status mode   — a read of 0x0800_0000 returns SILICON_ID
//     0xF0000000  read mode     — a read / DMA of 0x0800_0000 returns the
//                                 flash array, flat, like the SRAM chip
//     0xB4000000  page mode     — a DMA to 0x0800_0000 fills the 128-byte
//                                 page buffer (64 halfwords)
//     0xA5xxxxxx  set write page— the 128-byte page the next write commits
//     0xD2000000  execute       — in page mode, commits the buffer into
//                                 the chosen page; in erase mode, sets the
//                                 chosen page to all ones
//     0x78000000  erase mode    — arms an erase
//     0x4Bxxxxxx  set erase page— the 128-byte page the next erase clears
//
//   A write sequence is 0xB4, a 128-byte DMA, 0xA5|page, 0xD2; an erase
//   sequence is 0x4B|page, 0x78, 0xD2. At reset the chip is in status
//   mode, as the part powers up.
//
//   The storage infers as block RAM: one 16-bit-wide memory of
//   FLASH_KIB*512 words with a registered read, not a wall of flip-flops.
//   Because a block RAM has one write port, an execute does not commit all
//   64 words of a page at once — it streams them one per cycle through a
//   small state machine, holding `cart_ready` low until the page is in,
//   exactly the handshake the PI already waits on. 128 KiB is 65 536
//   words, a handful of block RAMs, not a million registers. The page
//   buffer is 64 halfwords, small enough to be distributed RAM.
//
//   Everything outside the registers and the data window is `cart_none` —
//   the PI's open bus — so a surrounding mux can give this module the
//   domain-2 window and leave the ROM cartridge (`n64_cart`) the rest.
//
// What it does not do
//   The erase-before-write constraint of real flash (a program can only
//   clear bits; a page must be erased to ones first). This model writes a
//   page by replacing it, which is what high-level emulation does and what
//   the executor's model does, so the two lockstep; it is not the silicon.
//   The exact SILICON_ID is a reading of the documented Macronix value,
//   not something measured here, and is a parameter for that reason.
//   Sector granularity larger than a page, the 64DD and SRAM banking are
//   out of scope. At the default FLASH_KIB = 0 the memory folds away and
//   the module is open bus everywhere — byte-for-byte the domain-2
//   behaviour from before any save chip existed, which is why it stays the
//   default.
module n64_cartflash #(
    parameter integer FLASH_KIB   = 0,
    parameter [63:0]  SILICON_ID  = 64'h1111_8001_00C2_001D
) (
    input  wire        clk,
    input  wire        rst_n,

    input  wire        cart_req,
    input  wire        cart_we,
    input  wire [31:1] cart_addr,
    input  wire [15:0] cart_wdata,
    output wire        cart_ready,
    output wire        cart_none,
    output wire [15:0] cart_rdata
);
    reg        done;
    reg        none;
    reg [15:0] q;

    assign cart_ready = done;
    assign cart_none  = none;
    assign cart_rdata = q;

    // The PI holds `cart_req` until it sees `cart_ready`, so a request is
    // taken only while no answer is already being presented.
    wire        go   = cart_req && !done;
    // The full byte address the halfword bus names.
    wire [31:0] addr = {cart_addr, 1'b0};

    generate
    if (FLASH_KIB <= 0) begin : g_absent
        // No save chip fitted: the whole bus is open, answered in the
        // cycle after it is asked, exactly as the PI's open bus reads.
        always @(posedge clk or negedge rst_n) begin
            if (!rst_n) begin
                done <= 1'b0;
                none <= 1'b0;
                q    <= 16'd0;
            end else begin
                done <= go;
                none <= go;
                if (go) q <= 16'd0;
            end
        end
    end else begin : g_flash
        localparam integer WORDS  = FLASH_KIB * 512;         // 16-bit words
        localparam integer AW     = $clog2(WORDS);
        localparam integer PAGEHW = 64;                      // halfwords/page
        localparam integer PAGES  = WORDS / PAGEHW;
        localparam integer PW     = $clog2(PAGES);
        localparam [31:0]  LO     = 32'h0800_0000;           // domain 2
        localparam [31:0]  HI     = LO + FLASH_KIB * 1024;   // exclusive
        localparam [31:0]  CMD    = 32'h0801_0000;           // command reg

        // Modes.
        localparam [1:0] M_STATUS = 2'd0;
        localparam [1:0] M_READ   = 2'd1;
        localparam [1:0] M_PAGE   = 2'd2;
        localparam [1:0] M_ERASE  = 2'd3;

        reg  [15:0]    mem [0:WORDS-1];
        reg  [15:0]    pbuf [0:PAGEHW-1];
        reg  [15:0]    mem_q;

        reg  [1:0]     mode;
        reg  [15:0]    cmd_hi;        // high halfword of a split command
        reg  [PW-1:0]  write_page;
        reg  [PW-1:0]  erase_page;

        reg            reading;       // a registered array read is on its way
        reg            committing;    // an execute is streaming a page
        reg            commit_erase;
        reg  [PW-1:0]  commit_page;
        reg  [6:0]     commit_idx;    // 0..64

        wire           in_data = (addr >= LO) && (addr < HI);
        wire           is_cmd0 = (addr == CMD);
        wire           is_cmd1 = (addr == CMD + 32'd2);
        wire [AW-1:0]  word    = addr[AW:1];
        wire [5:0]     bidx    = addr[6:1];

        // The halfword of SILICON_ID a status read at `addr` returns,
        // big-endian: 0x0800_0000 is the most significant.
        reg  [15:0]    id_half;
        always @(*) begin
            case (word[1:0])
                2'd0:    id_half = SILICON_ID[63:48];
                2'd1:    id_half = SILICON_ID[47:32];
                2'd2:    id_half = SILICON_ID[31:16];
                default: id_half = SILICON_ID[15:0];
            endcase
        end

        // The block RAM. One write port: a page is committed one word per
        // cycle while `committing`, and the page buffer is filled a word at
        // a time by a DMA write in page mode.
        wire [AW-1:0] mem_waddr = {commit_page, commit_idx[5:0]};
        wire [15:0]   mem_wdata = commit_erase ? 16'hFFFF : pbuf[commit_idx[5:0]];
        always @(posedge clk) begin
            mem_q <= mem[word];
            if (committing)
                mem[mem_waddr] <= mem_wdata;
            if (go && cart_we && in_data && !is_cmd0 && !is_cmd1 && mode == M_PAGE)
                pbuf[bidx] <= cart_wdata;
        end

        always @(posedge clk or negedge rst_n) begin
            if (!rst_n) begin
                done         <= 1'b0;
                none         <= 1'b0;
                q            <= 16'd0;
                mode         <= M_STATUS;
                cmd_hi       <= 16'd0;
                write_page   <= {PW{1'b0}};
                erase_page   <= {PW{1'b0}};
                reading      <= 1'b0;
                committing   <= 1'b0;
                commit_erase <= 1'b0;
                commit_page  <= {PW{1'b0}};
                commit_idx   <= 7'd0;
            end else begin
                done <= 1'b0;
                if (committing) begin
                    // Stream the page in; answer the execute when the last
                    // word lands.
                    commit_idx <= commit_idx + 7'd1;
                    if (commit_idx == 7'd63) begin
                        committing <= 1'b0;
                        done       <= 1'b1;
                        none       <= 1'b0;
                    end
                end else if (reading) begin
                    q       <= mem_q;
                    done    <= 1'b1;
                    none    <= 1'b0;
                    reading <= 1'b0;
                end else if (go) begin
                    if (is_cmd0 && cart_we) begin
                        // Latch the high halfword; act when the low one
                        // arrives.
                        cmd_hi <= cart_wdata;
                        done   <= 1'b1;
                        none   <= 1'b0;
                    end else if (is_cmd1 && cart_we) begin
                        done <= 1'b1;
                        none <= 1'b0;
                        case (cmd_hi[15:8])
                            8'hE1: mode <= M_STATUS;
                            8'hF0: mode <= M_READ;
                            8'hB4: mode <= M_PAGE;
                            8'h78: mode <= M_ERASE;
                            8'hA5: write_page <= cart_wdata[PW-1:0];
                            8'h4B: erase_page <= cart_wdata[PW-1:0];
                            8'hD2: begin
                                if (mode == M_PAGE || mode == M_ERASE) begin
                                    // Hold this transaction open while the
                                    // page streams in.
                                    done         <= 1'b0;
                                    committing   <= 1'b1;
                                    commit_idx   <= 7'd0;
                                    commit_erase <= (mode == M_ERASE);
                                    commit_page  <= (mode == M_ERASE)
                                                        ? erase_page : write_page;
                                end
                            end
                            default: ; // unknown opcode: answered, no effect
                        endcase
                    end else if (in_data && cart_we && mode == M_PAGE) begin
                        // A page-buffer fill write; the RAM block took it.
                        done <= 1'b1;
                        none <= 1'b0;
                    end else if (in_data && !cart_we) begin
                        if (mode == M_STATUS) begin
                            q    <= id_half;
                            done <= 1'b1;
                            none <= 1'b0;
                        end else begin
                            // The array word is on its way out of the RAM.
                            reading <= 1'b1;
                        end
                    end else begin
                        // Outside our registers and window: open bus.
                        done <= 1'b1;
                        none <= 1'b1;
                        q    <= 16'd0;
                    end
                end
            end
        end
    end
    endgenerate
endmodule
