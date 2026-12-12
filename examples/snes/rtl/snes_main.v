// snes_main — the processor's side of a Super Nintendo compatible
// console: everything on bus A, and bus B's decoder.
//
// The processor chip (`cpu5a22`, which holds `w65c816`), the 128 KiB of
// work RAM with its serial port at $2180, a LoROM cartridge held in
// block RAM, two controllers, and the two places the picture unit and
// the sound module plug into, brought out as ports with the names
// `docs/snes.md` sections 3.4 and 3.5 give them. `snes_console` puts
// `ppu5c77` and `snes_apu` on those ports; `tb/snes_far_side.v` puts a
// raster and two register files there instead, for the tests that time
// the processor chip and need neither.
//
// It is **board-neutral**: no pin, no PLL, no video timing. A board top
// gives it a clock, says which clocks are master clocks, and hands it
// controller state as plain wires.
//
// The map, bus A:
//
//   $00-$3F, $80-$BF : $0000-$1FFF  work RAM, the first 8 KiB
//                      $2100-$21FF  bus B (below)
//                      $3000        TEST: write a byte to the serial port
//                      $3001        TEST: bit 0 = a byte would be taken
//                      $4016-$437F  the processor chip's own registers
//                      $8000-$FFFF  ROM
//   $40-$7D, $C0-$FF                ROM, both halves of the bank
//   $7E-$7F                         work RAM, all of it
//   anything else                   reads as the last byte on the bus;
//                                   writes are ignored
//
// The cartridge
//   `cart_hirom` chooses the map [SDW "Memory map"]; it is an input and
//   not a parameter so that a board can set it per image, from the
//   image's header or from the user. It must not change while the
//   console runs.
//
//     LoROM   offset = {bank[6:0], addr[14:0]}: 32 KiB to a bank, the
//             lower half of banks $40-$7D and $C0-$FF a copy of the upper
//     HiROM   offset = {bank[5:0], addr[15:0]}: 64 KiB to a bank in
//             $40-$7D and $C0-$FF, and the upper halves of those banks
//             again at $00-$3F and $80-$BF : $8000-$FFFF
//
//   and the offset is ANDed with `cart_rom_mask` — the image's size less
//   one, for a size that is a power of two — which is what repeats a
//   small image through the space.
//
//   **Battery RAM** is 32 KiB of block RAM here, present when
//   `cart_ram_en` is high, its address ANDed with `cart_ram_mask`:
//
//     LoROM   $70-$7D, $F0-$FF : $0000-$7FFF
//     HiROM   $20-$3F, $A0-$BF : $6000-$7FFF
//
//   It has no battery. **The board keeps it**, through a side port:
//
//     save_en     high: the memory is the board's and not the cartridge's
//     save_addr   the byte, 0 to SRAM_BYTES - 1, with no mask applied
//     save_we, save_din   write it
//     save_dout   the byte at `save_addr`, one clock after the address
//     save_dirty  one clock whenever the program writes battery RAM
//
//   `snes_console` lets `save_en` through only while the console is
//   held, so a board restores a file before it drops `hold` and reads
//   the memory out after raising it; `save_dirty` is how it knows there
//   is something new to read out.
//
//   **Where the ROM is.** ROM_INTERNAL = 1 holds ROM_BYTES of it in
//   block RAM, loaded from ROM_FILE: for tests and small programs.
//   ROM_INTERNAL = 0 brings out a port for a memory that takes its time:
//
//     rom_rd      one clock: read the byte at `rom_addr`, which holds
//                 until the next `rom_rd`
//     rom_ready   high once `rom_data` is that byte, and until the next
//                 `rom_rd`; ignored in the clock of `rom_rd` itself
//     rom_late    goes high, and stays high until reset, if the
//                 processor ever took a byte before it had come
//     rom_quiet   high for a clock when **no `rom_rd` can come for at
//                 least twelve clocks more**, and high throughout reset.
//                 It is for a memory with housekeeping to do — an
//                 SDRAM's refresh — that would otherwise meet a read.
//                 It comes in the seventh clock of a bus cycle that asked
//                 for no byte, and when a byte arrives early in its
//                 cycle; a bus cycle is 24 clocks at the least and asks
//                 in its third. It is also high while `snes_console`'s
//                 save-state port holds the console still.
//
//   **The processor is not made to wait.** A bus cycle is as long as
//   the part's, to the master clock, whatever the memory does; a memory
//   that is late gives the processor the byte before and `rom_late` says
//   so. `rom_rd` rises in the fifth clock of an access (the address is
//   new in the fourth and is registered here) and the byte is taken in
//   the last, so with four clocks to the master clock the memory has
//   **eighteen clocks from the clock of `rom_rd` to the last clock in
//   which `rom_ready` may first be high** on a six-master-clock cycle,
//   and twenty-six on an eight. The byte is asked for once: a cycle
//   that reads the address of the cycle before asks for nothing.
//
//   The two TEST registers are not part of a Super Nintendo. $3000 is in
//   a range the machine leaves to the expansion port; a cartridge with a
//   coprocessor there would collide with them, and UART = 0 removes them.
//   They exist so that a program can say something before there is a
//   picture to say it on.
//
// Bus B:
//
//   $2100-$213F  the picture unit            -> ppu_b_*
//   $2140-$217F  the sound module's ports    -> apu_port_*, mirrored
//   $2180        work RAM data: read or write the byte at WMADD, then
//                add one to WMADD
//   $2181-$2183  WMADD, 17 bits
//   the rest     reads as the last byte on the bus, and so does a
//                picture unit register that `ppu_b_oe` says is not driven
//
//   A DMA between work RAM on bus A and $2180 on bus B asks one memory
//   for two addresses at once. The part cannot do it either [SDW]: here
//   nothing is written and WMADD does not move.
//
// Work RAM and ROM are read on a clock edge so that they become block
// RAM. An access holds its address for at least six master clocks before
// the processor chip takes the byte, so the clock that costs is free.
module snes_main #(
    // The cartridge. The path is relative to wherever the tool that
    // reads it runs; README.md's commands run from this directory.
    parameter ROM_FILE  = "sw/hello.hex",
    // A power of two. 32 KiB is one LoROM bank and all a test needs.
    parameter ROM_BYTES = 32768,
    // 1: the ROM is ROM_BYTES of block RAM. 0: it is behind `rom_*`.
    parameter ROM_INTERNAL = 1,
    // Work RAM and battery RAM, powers of two. **A console has 131072
    // and up to 32768.** Less repeats through the space, and is for a
    // build that has to fit somewhere smaller than the machine.
    parameter WRAM_BYTES = 131072,
    parameter SRAM_BYTES = 32768,
    // 1: the two TEST registers and the serial transmitter.
    parameter UART      = 1,
    // System clocks per serial bit: 85.909 MHz / 115200 baud.
    parameter CLK_DIV   = 746,
    // Passed to cpu5a22: the 40-clock refresh pause.
    parameter REFRESH   = 1,
    // Passed to cpu5a22: 0 makes every ROM cycle eight master clocks.
    parameter FASTROM   = 1,
    // Build the save-state ports below. At the default 0 they compile out:
    // `cpu5a22`'s `ss_we` is held low, the work-RAM stream folds away and
    // the array keeps its single read/write port, so this block is
    // byte-for-byte the one without it. `snes_console` passes its own
    // SS_ENABLE down; the save-state test sets it to 1.
    parameter SS_ENABLE = 0
) (
    input  wire        clk,
    input  wire        rst_n,
    // One pulse per master clock (21.477 MHz).
    input  wire        mclk_en,

    // The picture unit, `ppu5c77`: its register port, and its raster.
    // Each name after `ppu_` is the port of that package it connects to.
    // `ppu_dot_en` comes every four master clocks, or six while the unit
    // says the dot it is on is a long one. `ppu_wrio7` is $4201 bit 7.
    output wire        ppu_dot_en,
    input  wire        ppu_dot_long,
    output wire        ppu_wrio7,
    input  wire        ppu_b_oe,
    output wire [5:0]  ppu_b_addr,
    output wire [7:0]  ppu_b_din,
    input  wire [7:0]  ppu_b_dout,
    output wire        ppu_b_rd,
    output wire        ppu_b_wr,
    input  wire [8:0]  ppu_h,
    input  wire [8:0]  ppu_v,
    input  wire        ppu_hblank,
    input  wire        ppu_vblank,

    // The sound module, `snes_apu`: its four ports.
    output wire [1:0]  apu_port_addr,
    output wire [7:0]  apu_port_din,
    input  wire [7:0]  apu_port_dout,
    output wire        apu_port_rd,
    output wire        apu_port_wr,

    // Two standard controllers, 1 = pressed:
    // {B, Y, Select, Start, Up, Down, Left, Right, A, X, L, R}.
    input  wire [11:0] joy1,
    input  wire [11:0] joy2,

    // The cartridge: its map, its sizes, and the ROM when it is outside.
    input  wire        cart_hirom,
    input  wire [21:0] cart_rom_mask,
    input  wire        cart_ram_en,
    input  wire [14:0] cart_ram_mask,
    output reg  [21:0] rom_addr,
    output reg         rom_rd,
    input  wire [7:0]  rom_data,
    input  wire        rom_ready,
    output reg         rom_late,
    output reg         rom_quiet,
    // For whoever stops the console without resetting it (`snes_console`'s
    // save-state port). `rom_pending` is high while the ROM port has a
    // byte to ask for or is waiting for one: the console must not run
    // again until it is low, or the processor is given the byte before.
    // `rom_idle` in says no bus cycle can begin for twelve clocks more,
    // and makes `rom_quiet` high while the port has nothing to wait for.
    // Tie `rom_idle` low where nothing stops the console.
    output wire        rom_pending,
    input  wire        rom_idle,

    // Battery RAM's side port, for whoever keeps it.
    input  wire        save_en,
    input  wire [14:0] save_addr,
    input  wire        save_we,
    input  wire [7:0]  save_din,
    output wire [7:0]  save_dout,
    output wire        save_dirty,

    // The TEST serial port, 8N1.
    output wire        uart_tx,

    output wire        dbg_cycle,
    output wire        dbg_sync,
    output wire        dbg_dma,
    output wire        dbg_refresh,
    output wire        dbg_stopped,

    // -----------------------------------------------------------------
    // Save-state (dead unless SS_ENABLE is non-zero)
    //
    // `ss_o`/`ss_i` carry `cpu5a22`'s own scalar vector and this block's
    // glue: the dot-enable phase, the work-RAM serial address WMADD, the
    // two controller shift registers and their clock latches, the
    // registered bus-B read byte, and the serial transmitter's byte and
    // pending flag. The processor chip's DMA channel files stream through
    // `ss_ch_*` (straight to `cpu5a22`), and the 128 KiB work RAM through
    // `ss_wram_*`, borrowing the array's one read/write port. `ss_we`
    // loads the vector ahead of the frozen functional update, in every
    // clock it is high, with the chip paused (`mclk_en` held low);
    // `snes_console` holds it for several, and says why. Width is 676.
    output wire [675:0] ss_o,
    input  wire [675:0] ss_i,
    input  wire         ss_we,

    input  wire [2:0]   ss_ch_addr,
    input  wire         ss_ch_we,
    input  wire [95:0]  ss_ch_wdata,
    output wire [95:0]  ss_ch_rdata,

    input  wire [16:0]  ss_wram_addr,
    input  wire         ss_wram_re,
    input  wire         ss_wram_we,
    input  wire [7:0]   ss_wram_wdata,
    output wire [7:0]   ss_wram_rdata
);
    localparam WRAM_BITS = $clog2(WRAM_BYTES);
    localparam SRAM_BITS = $clog2(SRAM_BYTES);
    localparam ROM_WORDS = (ROM_INTERNAL != 0) ? ROM_BYTES : 2;
    localparam ROM_BITS  = $clog2(ROM_WORDS);

    // -----------------------------------------------------------------
    // Save-state layout — `cpu5a22`'s vector, then this block's glue.
    // -----------------------------------------------------------------
    localparam SS_CPU_W = 605;   // cpu5a22.ss_o
    localparam SS_CPU   = 0;
    localparam SS_GLUE  = SS_CPU + SS_CPU_W;   // 605

    localparam M_DOTPH  = SS_GLUE + 0;    // dot_phase  [2:0]
    localparam M_WMADD  = SS_GLUE + 3;    // wmadd      [16:0]
    localparam M_PAD1   = SS_GLUE + 20;   // pad1       [15:0]
    localparam M_PAD2   = SS_GLUE + 36;   // pad2       [15:0]
    localparam M_J1CLK  = SS_GLUE + 52;   // joy1_clk_q
    localparam M_J2CLK  = SS_GLUE + 53;   // joy2_clk_q
    localparam M_BDINQ  = SS_GLUE + 54;   // b_din_q    [7:0]
    localparam M_TXBYTE = SS_GLUE + 62;   // tx_byte    [7:0]
    localparam M_TXPEND = SS_GLUE + 70;   // tx_pending

    wire ss_load    = (SS_ENABLE != 0) & ss_we;
    wire ss_wram_wg = (SS_ENABLE != 0) & ss_wram_we;
    wire ss_wram_rg = (SS_ENABLE != 0) & ss_wram_re;
    wire rom_idle_g = (SS_ENABLE != 0) & rom_idle;
    wire [675:0] ss_i_g = (SS_ENABLE != 0) ? ss_i : 676'd0;

    // -----------------------------------------------------------------
    // The processor chip
    // -----------------------------------------------------------------
    wire [23:0] a_addr;
    wire [7:0]  a_dout;
    reg  [7:0]  a_din;
    wire        a_rd, a_wr, a_valid;
    wire [7:0]  c_b_addr, b_dout;
    reg  [7:0]  b_din_q;
    wire        b_rd, b_wr, c_b_valid;
    wire        joy_latch, joy1_clk, joy2_clk;
    wire [1:0]  joy1_d, joy2_d;
    wire [7:0]  io_out;
    wire [7:0]  open_bus;
    wire        cpu_quiet_raw;

    cpu5a22 #(
        .REFRESH (REFRESH),
        .FASTROM (FASTROM),
        .SS_ENABLE (SS_ENABLE)
    ) u_cpu (
        .clk         (clk),
        .rst_n       (rst_n),
        .mclk_en     (mclk_en),
        .a_addr      (a_addr),
        .a_dout      (a_dout),
        .a_din       (a_din),
        .a_rd        (a_rd),
        .a_wr        (a_wr),
        .a_valid     (a_valid),
        .b_addr      (c_b_addr),
        .b_dout      (b_dout),
        .b_din       (b_din_q),
        .b_rd        (b_rd),
        .b_wr        (b_wr),
        .b_valid     (c_b_valid),
        .hblank      (ppu_hblank),
        .vblank      (ppu_vblank),
        .h           (ppu_h),
        .v           (ppu_v),
        .joy_latch   (joy_latch),
        .joy1_clk    (joy1_clk),
        .joy2_clk    (joy2_clk),
        .joy1_d      (joy1_d),
        .joy2_d      (joy2_d),
        // Nothing pulls the I/O port's lines down.
        .io_out      (io_out),
        .io_in       (io_out),
        // No cartridge here has an interrupt line.
        .irq_ext     (1'b0),
        .open_bus    (open_bus),
        .quiet       (cpu_quiet_raw),
        .dbg_cycle   (dbg_cycle),
        .dbg_sync    (dbg_sync),
        .dbg_dma     (dbg_dma),
        .dbg_hdma    (),
        .dbg_refresh (dbg_refresh),
        .dbg_waiting (),
        .dbg_stopped (dbg_stopped),
        // Save-state, brought up to this block's port. The channel files
        // stream straight through `ss_ch_*`.
        .ss_o        (ss_o[SS_CPU +: SS_CPU_W]),
        .ss_i        (ss_i_g[SS_CPU +: SS_CPU_W]),
        .ss_we       (ss_load),
        .ss_ch_addr  (ss_ch_addr),
        .ss_ch_we    ((SS_ENABLE != 0) & ss_ch_we),
        .ss_ch_wdata (ss_ch_wdata),
        .ss_ch_rdata (ss_ch_rdata)
    );

    // -----------------------------------------------------------------
    // The enables the two missing packages run on
    // -----------------------------------------------------------------
    // A dot is four master clocks, or six when the picture unit, which
    // owns the H counter, says this one is long (docs/snes.md 3.4).
    reg  [2:0] dot_phase;
    wire       dot_last = (dot_phase == (ppu_dot_long ? 3'd5 : 3'd3));
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n)       dot_phase <= 3'd0;
        else if (ss_load) dot_phase <= ss_i_g[M_DOTPH +: 3];
        else if (mclk_en) dot_phase <= dot_last ? 3'd0 : dot_phase + 3'd1;
    end
    assign ss_o[M_DOTPH +: 3] = dot_phase;
    assign ppu_dot_en = mclk_en & dot_last;
    assign ppu_wrio7  = io_out[7];

    // -----------------------------------------------------------------
    // Bus A decode
    // -----------------------------------------------------------------
    wire [7:0]  bank     = a_addr[23:16];
    wire        sys      = ~bank[6] & ~a_addr[15];
    wire        wram_hi  = (bank[7:1] == 7'b0111_111);           // $7E-$7F
    wire        wram_lo  = sys & (a_addr[14:13] == 2'd0);        // 8 KiB
    wire        sel_wram = wram_hi | wram_lo;
    wire        in_cart  = ~wram_hi & (a_addr[15] | bank[6]);
    wire        sram_lo  = ~cart_hirom & (bank[6:4] == 3'b111) & ~a_addr[15] & ~wram_hi;
    wire        sram_hi  =  cart_hirom & (bank[6:5] == 2'b01) & (a_addr[15:13] == 3'b011);
    wire        sel_sram = cart_ram_en & (sram_lo | sram_hi);
    wire        sel_rom  = in_cart & ~sel_sram;
    wire        sel_uart = (UART != 0) & sys & (a_addr[14:1] == 14'h1800);

    // -----------------------------------------------------------------
    // Bus B. Its address comes out of the processor chip from a
    // register, and its read data goes back through one here: the
    // picture unit's is a multiplexer over sixty-four registers, and an
    // access holds its address for the whole of a bus cycle, so the
    // clock costs nothing.
    // -----------------------------------------------------------------
    wire [7:0] b_addr  = c_b_addr;
    wire       b_valid = c_b_valid;

    // -----------------------------------------------------------------
    // Bus B decode
    // -----------------------------------------------------------------
    wire b_ppu = (b_addr[7:6] == 2'b00);
    wire b_apu = (b_addr[7:6] == 2'b01);
    wire b_wmd = (b_addr == 8'h80);
    wire b_wma = (b_addr[7:2] == 6'b1000_00) & (b_addr[1:0] != 2'd0);

    assign ppu_b_addr = b_addr[5:0];
    assign ppu_b_din  = b_dout;
    assign ppu_b_rd   = b_rd & b_ppu;
    assign ppu_b_wr   = b_wr & b_ppu;

    assign apu_port_addr = b_addr[1:0];
    assign apu_port_din  = b_dout;
    assign apu_port_rd   = b_rd & b_apu;
    assign apu_port_wr   = b_wr & b_apu;

    // -----------------------------------------------------------------
    // Work RAM: one memory, reached by its address on bus A or through
    // $2180 on bus B, never both.
    // -----------------------------------------------------------------
    reg  [7:0]  wram [0:WRAM_BYTES-1];
    reg  [16:0] wmadd;
    reg  [7:0]  wram_q;

    wire        wm_port     = b_valid & b_wmd;
    wire        wm_a        = a_valid & sel_wram;
    wire        wm_clash    = wm_port & wm_a;
    wire [16:0] wram_a_addr = wram_hi ? a_addr[16:0] : {4'd0, a_addr[12:0]};
    wire [16:0] wram_addr   = wm_port ? wmadd : wram_a_addr;
    wire        wram_we     = wm_port ? (b_wr & ~wm_clash) : (a_wr & sel_wram);
    wire [7:0]  wram_wdata  = wm_port ? b_dout : a_dout;

    // The save stream borrows the one read/write port while the chip is
    // paused; at SS_ENABLE = 0 the gated strobes are zero and this is the
    // plain machine, so `wram` keeps its single port and stays block RAM.
    wire        ss_wram_g   = ss_wram_wg | ss_wram_rg;
    wire [16:0] wram_addr_e = ss_wram_g ? ss_wram_addr : wram_addr;
    wire        wram_we_e   = wram_we | ss_wram_wg;
    wire [7:0]  wram_wdata_e = ss_wram_wg ? ss_wram_wdata : wram_wdata;

    always @(posedge clk) begin
        if (wram_we_e) wram[wram_addr_e[WRAM_BITS-1:0]] <= wram_wdata_e;
        wram_q <= wram[wram_addr_e[WRAM_BITS-1:0]];
    end
    assign ss_wram_rdata = wram_q;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            wmadd <= 17'd0;
        end else if (ss_load) begin
            wmadd <= ss_i_g[M_WMADD +: 17];
        end else if (b_wr & b_wma) begin
            case (b_addr[1:0])
                2'd1:    wmadd[7:0]  <= b_dout;
                2'd2:    wmadd[15:8] <= b_dout;
                default: wmadd[16]   <= b_dout[0];
            endcase
        end else if ((b_rd | b_wr) & b_wmd & ~wm_clash) begin
            wmadd <= wmadd + 17'd1;
        end
    end
    assign ss_o[M_WMADD +: 17] = wmadd;

    // -----------------------------------------------------------------
    // The cartridge
    // -----------------------------------------------------------------
    wire [21:0] rom_offset = (cart_hirom ? {bank[5:0], a_addr[15:0]}
                                         : {bank[6:0], a_addr[14:0]})
                             & cart_rom_mask;
    wire        rom_want   = a_valid & sel_rom;

    // Inside: block RAM. With the ROM outside it is two bytes of nothing.
    reg [7:0] rom [0:ROM_WORDS-1];
    initial if (ROM_INTERNAL != 0) $readmemh(ROM_FILE, rom);

    reg [7:0] rom_q;
    always @(posedge clk) begin
        rom_q <= rom[rom_offset[ROM_BITS-1:0]];
    end

    // Outside: ask once for each new address, keep what comes.
    reg        rom_have;   // `rom_byte` is the byte at `rom_addr`
    reg        rom_asked;  // ... or has been asked for
    reg        rom_rd_q;   // `rom_rd` a clock ago: `rom_ready` is stale
    reg [7:0]  rom_byte;
    wire       rom_new = rom_want & ((rom_offset != rom_addr) | ~rom_asked);
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            rom_addr  <= 22'd0;
            rom_rd    <= 1'b0;
            rom_rd_q  <= 1'b0;
            rom_have  <= 1'b0;
            rom_asked <= 1'b0;
            rom_byte  <= 8'h00;
            rom_late  <= 1'b0;
        end else if (ROM_INTERNAL == 0) begin
            rom_rd   <= 1'b0;
            rom_rd_q <= rom_rd;
            if (rom_new) begin
                rom_addr  <= rom_offset;
                rom_rd    <= 1'b1;
                rom_asked <= 1'b1;
                rom_have  <= 1'b0;
            end else if (rom_asked & ~rom_have & ~rom_rd & ~rom_rd_q & rom_ready) begin
                rom_byte <= rom_data;
                rom_have <= 1'b1;
            end
            // The byte is taken now: was it there, and for this address?
            if (a_rd & sel_rom & (rom_new | ~rom_have)) rom_late <= 1'b1;
        end
    end

    // When the ROM can be left alone. `cpu_quiet` comes in the fourth
    // clock of a bus cycle, a clock after any `rom_rd` of that cycle,
    // and says the address holds for five master clocks more: the next
    // `rom_rd` is at least 23 clocks off. A byte that arrives within
    // eight clocks of it leaves 14.
    // The processor chip says `quiet` in a cycle's first clock, and its
    // address is new three clocks later: so it is looked at then.
    reg  [2:0] quiet_q;
    wire       cpu_quiet = quiet_q[2];
    reg  [3:0] q_age;
    wire       rom_busy = rom_new | rom_rd | (rom_asked & ~rom_have);
    wire       rom_got  = rom_asked & ~rom_have & ~rom_rd & ~rom_rd_q & rom_ready;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            q_age     <= 4'd15;
            quiet_q   <= 3'b000;
            rom_quiet <= 1'b1;
        end else begin
            quiet_q <= {quiet_q[1:0], cpu_quiet_raw};
            if (cpu_quiet)           q_age <= 4'd0;
            else if (q_age != 4'd15) q_age <= q_age + 4'd1;
            rom_quiet <= (ROM_INTERNAL != 0)
                       | (cpu_quiet & ~rom_busy)
                       | (rom_got & ~rom_new & (q_age <= 4'd7))
                       | (rom_idle_g & ~rom_busy);
        end
    end
    assign rom_pending = (ROM_INTERNAL == 0) & rom_busy;

    // Battery RAM, which has no battery.
    reg  [7:0]  sram [0:SRAM_BYTES-1];
    reg  [7:0]  sram_q;
    wire [14:0] sram_addr = (cart_hirom ? {bank[1:0], a_addr[12:0]} : a_addr[14:0])
                            & cart_ram_mask;
    wire             sram_cpu_we = a_wr & sel_sram;
    wire [14:0]      sram_at  = save_en ? save_addr : sram_addr;
    wire             sram_we  = save_en ? save_we : sram_cpu_we;
    wire [7:0]       sram_d   = save_en ? save_din : a_dout;
    always @(posedge clk) begin
        if (sram_we) sram[sram_at[SRAM_BITS-1:0]] <= sram_d;
        sram_q <= sram[sram_at[SRAM_BITS-1:0]];
    end
    assign save_dout  = sram_q;
    assign save_dirty = sram_cpu_we & ~save_en;

    // -----------------------------------------------------------------
    // The TEST serial port
    // -----------------------------------------------------------------
    reg  [7:0] tx_byte;
    reg        tx_pending;
    wire       tx_ready;
    wire       tx_free = tx_ready & ~tx_pending;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            tx_byte    <= 8'd0;
            tx_pending <= 1'b0;
        end else if (ss_load) begin
            tx_byte    <= ss_i_g[M_TXBYTE +: 8];
            tx_pending <= ss_i_g[M_TXPEND];
        end else if (a_wr & sel_uart & ~a_addr[0]) begin
            tx_byte    <= a_dout;
            tx_pending <= 1'b1;
        end else if (tx_pending & tx_ready) begin
            tx_pending <= 1'b0;
        end
    end
    assign ss_o[M_TXBYTE +: 8] = tx_byte;
    assign ss_o[M_TXPEND]      = tx_pending;
    // The serial transmitter's own shift state lives inside `u_uart` and
    // is not on a port, so it is not in the vector: a board that saves
    // state should drain the transmitter (hold with no byte pending)
    // before taking the save, or build with UART = 0 as the test does.

    generate
        if (UART != 0) begin : g_uart
            uart #(
                .CLK_DIV (CLK_DIV)
            ) u_uart (
                .clk             (clk),
                .rst_n           (rst_n),
                .div             (16'd0),
                .tx_data         (tx_byte),
                .tx_valid        (tx_pending),
                .tx_ready        (tx_ready),
                .tx              (uart_tx),
                .rx              (1'b1),
                .rx_data         (),
                .rx_valid        (),
                .rx_error        (),
                .rx_frame_error  (),
                .rx_parity_error (),
                .rx_break        ()
            );
        end else begin : g_no_uart
            assign tx_ready = 1'b1;
            assign uart_tx  = 1'b1;
        end
    endgenerate

    // -----------------------------------------------------------------
    // Two controllers: sixteen bits each, B first, then ones for ever
    // -----------------------------------------------------------------
    reg [15:0] pad1, pad2;
    reg        joy1_clk_q, joy2_clk_q;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            pad1       <= 16'h0000;
            pad2       <= 16'h0000;
            joy1_clk_q <= 1'b1;
            joy2_clk_q <= 1'b1;
        end else if (ss_load) begin
            pad1       <= ss_i_g[M_PAD1 +: 16];
            pad2       <= ss_i_g[M_PAD2 +: 16];
            joy1_clk_q <= ss_i_g[M_J1CLK];
            joy2_clk_q <= ss_i_g[M_J2CLK];
        end else begin
            joy1_clk_q <= joy1_clk;
            joy2_clk_q <= joy2_clk;
            if (joy_latch)                   pad1 <= {joy1, 4'b0000};
            else if (joy1_clk & ~joy1_clk_q) pad1 <= {pad1[14:0], 1'b1};
            if (joy_latch)                   pad2 <= {joy2, 4'b0000};
            else if (joy2_clk & ~joy2_clk_q) pad2 <= {pad2[14:0], 1'b1};
        end
    end
    assign ss_o[M_PAD1 +: 16] = pad1;
    assign ss_o[M_PAD2 +: 16] = pad2;
    assign ss_o[M_J1CLK]      = joy1_clk_q;
    assign ss_o[M_J2CLK]      = joy2_clk_q;
    // The second data line of each port is a multitap's; none is here.
    assign joy1_d = {1'b0, pad1[15]};
    assign joy2_d = {1'b0, pad2[15]};

    // -----------------------------------------------------------------
    // Read data
    // -----------------------------------------------------------------
    always @(*) begin
        if (sel_wram)                  a_din = wram_q;
        else if (sel_sram)             a_din = sram_q;
        else if (sel_rom)              a_din = (ROM_INTERNAL != 0) ? rom_q : rom_byte;
        else if (sel_uart & a_addr[0]) a_din = {7'd0, tx_free};
        else                           a_din = open_bus;
    end

    reg [7:0] b_din;
    always @(*) begin
        if (b_ppu)      b_din = ppu_b_oe ? ppu_b_dout : open_bus;
        else if (b_apu) b_din = apu_port_dout;
        else if (b_wmd) b_din = wram_q;
        else            b_din = open_bus;
    end
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n)       b_din_q <= 8'h00;
        else if (ss_load) b_din_q <= ss_i_g[M_BDINQ +: 8];
        else              b_din_q <= b_din;
    end
    assign ss_o[M_BDINQ +: 8] = b_din_q;
endmodule
