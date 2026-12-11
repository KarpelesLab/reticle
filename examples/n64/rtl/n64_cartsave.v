// n64_cartsave — cartridge save SRAM on the N64 cartridge bus: the common
// 32 KiB battery-backed static RAM in cartridge domain 2, at physical
// 0x0800_0000, read and written by PI DMA the way the ROM in domain 1 is.
//
// What it does
//   Answers `n64_pi`'s cartridge bus, sixteen bits at a time, for the
//   SAVE_KIB kibibytes of domain 2 from 0x0800_0000. A read returns the
//   stored halfword; a write stores it. There is no CRC and no banking —
//   a plain save chip — so a byte written reads back unchanged, which is
//   what persists a game's save across a power cycle on a real cartridge.
//
//   The halfword at a cartridge address holds the byte at the lower
//   address in bits 15:8, the big-endian order a `.z64` image and the PI
//   both use, so a PI DMA of this region into RDRAM lands byte-for-byte.
//
//   Everything outside the SAVE_KIB window is `cart_none` — the PI's open
//   bus — so a surrounding mux can give this module the domain-2 window
//   and leave the ROM cartridge (`n64_cart`) the rest, the way `n64_core`
//   gives the optional block device its own 13FE_0000 window and falls
//   the rest through to the ROM.
//
//   The storage infers as block RAM: one 16-bit-wide memory of
//   SAVE_KIB*512 words with a registered read, not a wall of flip-flops.
//   32 KiB is sixteen thousand words, which is a handful of block RAMs on
//   any part this example targets, not tens of thousands of registers.
//
// What it does not do
//   FlashRAM and the 64DD, which also answer domain 2 but through a
//   command interface and a disk drive, not as flat memory; and SRAM
//   banking past 32 KiB (the 96 KiB parts). Those are follow-ups. At the
//   default SAVE_KIB = 0 the memory folds away entirely and the module is
//   open bus everywhere — byte-for-byte the domain-2 behaviour from before
//   any save chip existed, which is why it stays the default.
module n64_cartsave #(
    parameter integer SAVE_KIB = 0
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
    if (SAVE_KIB <= 0) begin : g_absent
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
    end else begin : g_sram
        localparam integer WORDS = SAVE_KIB * 512;          // 16-bit words
        localparam integer AW    = $clog2(WORDS);
        localparam [31:0]  LO    = 32'h0800_0000;            // domain 2
        localparam [31:0]  HI    = LO + SAVE_KIB * 1024;     // exclusive

        reg  [15:0]   mem [0:WORDS-1];
        reg  [15:0]   mem_q;
        reg           reading;

        wire          in_save = (addr >= LO) && (addr < HI);
        wire [AW-1:0] word    = addr[AW:1];

        // The block RAM: a registered read, and a write in the cycle the
        // request is taken.
        always @(posedge clk) begin
            mem_q <= mem[word];
            if (go && cart_we && in_save)
                mem[word] <= cart_wdata;
        end

        always @(posedge clk or negedge rst_n) begin
            if (!rst_n) begin
                done    <= 1'b0;
                none    <= 1'b0;
                q       <= 16'd0;
                reading <= 1'b0;
            end else begin
                done    <= 1'b0;
                reading <= 1'b0;
                if (reading) begin
                    // The read word the memory latched last cycle.
                    q    <= mem_q;
                    done <= 1'b1;
                    none <= 1'b0;
                end else if (go) begin
                    if (in_save && cart_we) begin
                        // The write lands on this edge; answer at once.
                        done <= 1'b1;
                        none <= 1'b0;
                    end else if (in_save) begin
                        // The read word is on its way out of the memory.
                        reading <= 1'b1;
                    end else begin
                        // Outside the window: the PI's open bus.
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
