// snes_console — the board of a Super Nintendo compatible console, as
// far as it goes without a picture unit or a sound module.
//
// `docs/snes.md` is the plan. This is its step 2 and the bus half of its
// step 5: the processor chip (`cpu5a22`, which holds `w65c816`), the
// 128 KiB of work RAM with its serial port at $2180, a LoROM cartridge
// held in block RAM, two controllers, and the two places the packages
// still being written plug into — the picture unit's registers and
// raster, and the sound module's four ports — brought out as ports with
// the names `docs/snes.md` sections 3.4 and 3.5 give them, so that
// putting `ppu5c77` and `snes_apu` in is two instances and no new logic.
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
//   ROM is LoROM: offset = {bank[6:0], addr[14:0]}, repeated through
//   whatever ROM_BYTES leaves of the 4 MiB. No battery RAM.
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
module snes_console #(
    // The cartridge. The path is relative to wherever the tool that
    // reads it runs; README.md's commands run from this directory.
    parameter ROM_FILE  = "sw/hello.hex",
    // A power of two. 32 KiB is one LoROM bank and all a test needs.
    parameter ROM_BYTES = 32768,
    // 1: the two TEST registers and the serial transmitter.
    parameter UART      = 1,
    // System clocks per serial bit: 85.909 MHz / 115200 baud.
    parameter CLK_DIV   = 746,
    // Passed to cpu5a22: the 40-clock refresh pause.
    parameter REFRESH   = 1,
    // What is added to a 24-bit accumulator every system clock to make
    // `aclk_en`; a carry out is a pulse. 2.048 MHz from 85.909 MHz.
    parameter ACLK_INC  = 399961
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
    output wire        apu_aclk_en,
    output wire [1:0]  apu_port_addr,
    output wire [7:0]  apu_port_din,
    input  wire [7:0]  apu_port_dout,
    output wire        apu_port_rd,
    output wire        apu_port_wr,

    // Two standard controllers, 1 = pressed:
    // {B, Y, Select, Start, Up, Down, Left, Right, A, X, L, R}.
    input  wire [11:0] joy1,
    input  wire [11:0] joy2,

    // The TEST serial port, 8N1.
    output wire        uart_tx,

    output wire        dbg_cycle,
    output wire        dbg_sync,
    output wire        dbg_dma,
    output wire        dbg_refresh,
    output wire        dbg_stopped
);
    localparam ROM_BITS = $clog2(ROM_BYTES);

    // -----------------------------------------------------------------
    // The processor chip
    // -----------------------------------------------------------------
    wire [23:0] a_addr;
    wire [7:0]  a_dout;
    reg  [7:0]  a_din;
    wire        a_rd, a_wr, a_valid;
    wire [7:0]  b_addr, b_dout;
    reg  [7:0]  b_din;
    wire        b_rd, b_wr, b_valid;
    wire        joy_latch, joy1_clk, joy2_clk;
    wire [1:0]  joy1_d, joy2_d;
    wire [7:0]  io_out;
    wire [7:0]  open_bus;

    cpu5a22 #(
        .REFRESH (REFRESH)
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
        .b_addr      (b_addr),
        .b_dout      (b_dout),
        .b_din       (b_din),
        .b_rd        (b_rd),
        .b_wr        (b_wr),
        .b_valid     (b_valid),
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
        .dbg_cycle   (dbg_cycle),
        .dbg_sync    (dbg_sync),
        .dbg_dma     (dbg_dma),
        .dbg_refresh (dbg_refresh),
        .dbg_waiting (),
        .dbg_stopped (dbg_stopped)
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
        else if (mclk_en) dot_phase <= dot_last ? 3'd0 : dot_phase + 3'd1;
    end
    assign ppu_dot_en = mclk_en & dot_last;
    assign ppu_wrio7  = io_out[7];

    // The sound module's oscillator is its own on the part, so its
    // enable is not a division of the master clock: section 4 of the plan.
    reg  [23:0] aclk_acc;
    wire [24:0] aclk_sum = {1'b0, aclk_acc} + ACLK_INC;
    reg         aclk_q;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            aclk_acc <= 24'd0;
            aclk_q   <= 1'b0;
        end else begin
            aclk_acc <= aclk_sum[23:0];
            aclk_q   <= aclk_sum[24];
        end
    end
    assign apu_aclk_en = aclk_q;

    // -----------------------------------------------------------------
    // Bus A decode
    // -----------------------------------------------------------------
    wire [7:0]  bank     = a_addr[23:16];
    wire        sys      = ~bank[6] & ~a_addr[15];
    wire        wram_hi  = (bank[7:1] == 7'b0111_111);           // $7E-$7F
    wire        wram_lo  = sys & (a_addr[14:13] == 2'd0);        // 8 KiB
    wire        sel_wram = wram_hi | wram_lo;
    wire        sel_rom  = ~wram_hi & (a_addr[15] | bank[6]);
    wire        sel_uart = (UART != 0) & sys & (a_addr[14:1] == 14'h1800);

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
    reg  [7:0]  wram [0:131071];
    reg  [16:0] wmadd;
    reg  [7:0]  wram_q;

    wire        wm_port     = b_valid & b_wmd;
    wire        wm_a        = a_valid & sel_wram;
    wire        wm_clash    = wm_port & wm_a;
    wire [16:0] wram_a_addr = wram_hi ? a_addr[16:0] : {4'd0, a_addr[12:0]};
    wire [16:0] wram_addr   = wm_port ? wmadd : wram_a_addr;
    wire        wram_we     = wm_port ? (b_wr & ~wm_clash) : (a_wr & sel_wram);
    wire [7:0]  wram_wdata  = wm_port ? b_dout : a_dout;

    always @(posedge clk) begin
        if (wram_we) wram[wram_addr] <= wram_wdata;
        wram_q <= wram[wram_addr];
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            wmadd <= 17'd0;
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

    // -----------------------------------------------------------------
    // The cartridge: LoROM, in block RAM
    // -----------------------------------------------------------------
    reg [7:0] rom [0:ROM_BYTES-1];
    initial $readmemh(ROM_FILE, rom);

    wire [21:0] rom_offset = {bank[6:0], a_addr[14:0]};
    reg  [7:0]  rom_q;
    always @(posedge clk) begin
        rom_q <= rom[rom_offset[ROM_BITS-1:0]];
    end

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
        end else if (a_wr & sel_uart & ~a_addr[0]) begin
            tx_byte    <= a_dout;
            tx_pending <= 1'b1;
        end else if (tx_pending & tx_ready) begin
            tx_pending <= 1'b0;
        end
    end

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
        end else begin
            joy1_clk_q <= joy1_clk;
            joy2_clk_q <= joy2_clk;
            if (joy_latch)                   pad1 <= {joy1, 4'b0000};
            else if (joy1_clk & ~joy1_clk_q) pad1 <= {pad1[14:0], 1'b1};
            if (joy_latch)                   pad2 <= {joy2, 4'b0000};
            else if (joy2_clk & ~joy2_clk_q) pad2 <= {pad2[14:0], 1'b1};
        end
    end
    // The second data line of each port is a multitap's; none is here.
    assign joy1_d = {1'b0, pad1[15]};
    assign joy2_d = {1'b0, pad2[15]};

    // -----------------------------------------------------------------
    // Read data
    // -----------------------------------------------------------------
    always @(*) begin
        if (sel_wram)                  a_din = wram_q;
        else if (sel_rom)              a_din = rom_q;
        else if (sel_uart & a_addr[0]) a_din = {7'd0, tx_free};
        else                           a_din = open_bus;
    end

    always @(*) begin
        if (b_ppu)      b_din = ppu_b_oe ? ppu_b_dout : open_bus;
        else if (b_apu) b_din = apu_port_dout;
        else if (b_wmd) b_din = wram_q;
        else            b_din = open_bus;
    end
endmodule
