// smartcard_console — the MCU-flash bridge of `smartcard_serial_mcu.v` for a
// secure element that also drives a display and reads two buttons: the card's
// contact as a USB serial port, the MCU's 32 KB flash image answered from
// block RAM, the element's display bus received into a frame buffer the host
// can read, and its two button lines pressed from the host.
//
// WHAT IS THE SAME AS `smartcard_serial_mcu.v`
//   Everything the host already uses. The serial port (1209:0001, DTR raises
//   and drops the card, the baud rate is the bit time, odd parity is the
//   inverse convention), the "smartcard-ctl" vendor interface, and its records
//   01..04 and 81..84, which are handled by the same `mcu_ctrl` and the same
//   `mcu_flash_resp`, unmodified. A host written for that bridge works with
//   this one and sees nothing new, because nothing new is sent unasked.
//
//   ONE THING IS NOT THE SAME: THE CARD CLOCK. It is 10 MHz here (`CARD_DIV`
//   6) and 7.5 MHz there, so every rate is a third higher. The bit time is
//   still 60 MHz / baud, and the card's is F/D card clocks, so the host sets
//   10e6 / (F/D): 26882 baud for the ATR and the PPS (F/D = 372), 2500000
//   after a PPS1 of 87 (F/D = 4), 1250000 after 97 (F/D = 8). A rate copied
//   from the other bridge (20161, 1875000) is wrong here by a third, and a
//   wrong rate does not fail: it sends different bytes. QUOTED, from this
//   device's documentation by its owner: the clock may be 5 to 15 MHz.
//
// WHAT IS NEW
//   * The display. `ip/bus/spi_display_rx` receives the element's four-wire
//     SPI and `ip/video/ssd1306_slave` keeps the display memory; this end is
//     the panel and nothing here drives those four wires. Both are held in
//     reset until the card is running, so the noise of a supply coming up is
//     not counted as traffic (docs/card-bench.md has a capture of it).
//   * The buttons. A line is released except while the host presses it, and
//     is never driven unless the card is running.
//   * The monitor. Every PMOD pad, the six this design does not use included,
//     is watched: its level and how often it moved. That is how a wire on the
//     wrong pin is found without a rebuild.
//   * More VCC pads, if one is not enough. Each of the six spare pads can be
//     made to carry the card's VCC beside the first (record VCC_GANG), for a
//     card wired to several of them in parallel. Until the host asks, a spare
//     pad is an input.
//   The records are in `smartcard_console_ctrl.v`.
//
// THE PINS ARE IN `smartcard_console.rcf` AND NOWHERE ELSE
//   This file names no ball and no header pin. To move a wire, change that
//   signal's line in the .rcf and build again; the two levels a button is
//   pressed to are the parameters below. A build is about seven minutes, or
//   five with `--place-effort 1` (docs/card-bench.md).
//
// VCC COMES FROM A LOGIC OUTPUT
//   As in `smartcard_serial.v`, whose header has the reasons: every line is
//   driven low while the card is off, VCC included, and nothing but the
//   sequencer raises it. A spare pad that VCC_GANG adds carries that same
//   signal and no other. Whether one pin can carry this element is not known;
//   docs/card-bench.md says what to look at and what to do if it cannot.
//
// WHAT IS CHECKED AND WHAT IS NOT
//   `smartcard_console_tb.v` drives `smartcard_console_core` — a model card on
//   the contact, a model SPI master on the display bus, records on the vendor
//   pipe — and `smartcard_console_ctrl_tb.v` drives the records alone. Those
//   are CHECKED in simulation. On a part it has enumerated, answered its
//   records, and powered the card once from the VCC pad and read a whole ATR
//   with no parity error. No more: not a byte sent to the card, not a frame
//   from the display bus, not a press. docs/card-bench.md has what was seen.
module smartcard_console #(
    parameter integer CARD_DIV   = 6,         // card clock = 60 MHz / CARD_DIV = 10 MHz
    parameter integer VCC_SETTLE = 600_000,   // sys cycles from VCC to CLK (10 ms)
    parameter integer RST_HOLD   = 500,       // card clocks RST stays low after CLK starts
    parameter integer DEACT_STEP = 6_000,     // sys cycles between deactivation steps (100 us)
    parameter integer OFF_MIN    = 12_000_000, // sys cycles VCC stays off at the least (200 ms)
    // The level a press drives each button line to. A line idles at the other
    // level, held there by the far side, and is released when not pressed.
    parameter         LEFT_PRESS_LEVEL  = 1'b1,
    parameter         RIGHT_PRESS_LEVEL = 1'b0
) (
    input  wire        clk,            // 60 MHz

    // The card contact.
    output wire        card_vcc,
    output wire        card_rst,       // high = run
    output wire        card_clk,
    inout  wire        card_io,        // open drain

    // The element's display bus. All four are listened to and never driven
    // while the card has power; OFF_HOLD has them held low while it has none.
    inout  wire        spi_sclk,
    inout  wire        spi_mosi,
    inout  wire        spi_dc,
    inout  wire        spi_cs_n,

    // The element's two button lines.
    inout  wire        btn_left,
    inout  wire        btn_right,

    // The PMOD pads nothing above uses. Watched, and released unless the
    // host has made one a second VCC pad. Six ports and not a bus, so that
    // each is a pad with its own enable, as the two button lines are.
    inout  wire        spare0,
    inout  wire        spare1,
    inout  wire        spare2,
    inout  wire        spare3,
    inout  wire        spare4,
    inout  wire        spare5,

    inout  wire [7:0]  ulpi_data,
    input  wire        ulpi_dir,
    input  wire        ulpi_nxt,
    output wire        ulpi_stp,
    output wire        ulpi_rst_n,
    output wire        ulpi_clk,

    output wire        led0_n,         // card powered
    output wire        led1_n,         // a byte from the card
    output wire        led2_n,         // USB configured
    output wire        led3_n,         // the responder answered a flash read
    output wire        led4_n,         // the image is loaded and enabled
    output wire        led5_n          // card running (out of reset)
);
    // ---- power-on reset ----
    // FULL_RESET runs it again: the whole design, the USB device and its
    // transceiver included, goes back to where configuration left it, and the
    // host sees the device leave and come back. What it does not do, and a
    // reconfiguration does, is let go of the pads and clear the block RAMs.
    wire       full_reset;
    reg [15:0] por = 16'd0;
    always @(posedge clk) por <= full_reset ? 16'd0 : {por[14:0], 1'b1};
    wire rst_n = por[15];

    // ---- USB: the composite CDC serial port + vendor control interface ----
    wire [31:0] baud;
    wire [7:0]  parity;
    wire        dtr, configured, usb_reset;
    wire [7:0]  out_data; wire out_valid, out_ready;
    wire [7:0]  in_data;  wire in_valid, in_ready;
    wire [7:0]  vout_data; wire vout_valid, vout_ready;
    wire [7:0]  vin_data;  wire vin_valid, vin_ready, vin_commit;
    wire [7:0]  ulpi_data_o; wire ulpi_data_oe;
    wire        running;

    usb_cdc_vendor_ulpi #(.VENDOR_ADDR(6'h39), .VENDOR_DATA(8'h06)) acm (
        .clk60(clk), .rst_n(rst_n),
        .ulpi_data_i(ulpi_data), .ulpi_data_o(ulpi_data_o), .ulpi_data_oe(ulpi_data_oe),
        .ulpi_dir(ulpi_dir), .ulpi_nxt(ulpi_nxt), .ulpi_stp(ulpi_stp), .ulpi_rst_n(ulpi_rst_n),
        .address(), .configured(configured), .usb_reset(usb_reset), .phy_ready(),
        .out_data(out_data), .out_valid(out_valid), .out_last(), .out_ready(out_ready),
        .in_data(in_data), .in_valid(in_valid), .in_ready(in_ready), .in_commit(in_valid & in_ready),
        .baud(baud), .char_format(), .parity(parity), .data_bits(), .dtr(dtr), .rts(),
        .serial_state({5'b00000, 1'b1, running}),   // DSR always, DCD while running
        .vout_data(vout_data), .vout_valid(vout_valid), .vout_last(), .vout_ready(vout_ready),
        .vin_data(vin_data), .vin_valid(vin_valid), .vin_ready(vin_ready), .vin_commit(vin_commit)
    );
    assign ulpi_data = ulpi_data_oe ? ulpi_data_o : 8'bz;
    assign ulpi_clk  = clk;

    // ---- everything else ----
    wire       io_low, press_left, press_right;
    wire [5:0] vcc_gang;
    wire [5:0] led;

    // CORE_RESET: the core's reset held for sixteen clocks, out of a flip-flop
    // so that nothing asynchronous sees the logic that decides it. The USB
    // device is not in it and keeps its address, its configuration and the
    // line coding, so the host notices nothing; the core takes them up again
    // as it does after configuration. The core only asks while VCC is off, so
    // every pad it drives is already at the level reset puts it at.
    wire       core_reset;
    reg  [4:0] core_hold = 5'd0;
    reg        core_rst_n = 1'b0;
    always @(posedge clk) begin
        if (!rst_n)                 core_hold <= 5'd0;
        else if (core_reset)        core_hold <= 5'd16;
        else if (core_hold != 5'd0) core_hold <= core_hold - 5'd1;
        core_rst_n <= rst_n & (core_hold == 5'd0) & ~core_reset;
    end

    smartcard_console_core #(
        .CARD_DIV(CARD_DIV), .VCC_SETTLE(VCC_SETTLE), .RST_HOLD(RST_HOLD),
        .DEACT_STEP(DEACT_STEP), .OFF_MIN(OFF_MIN)
    ) core (
        .clk(clk), .rst_n(core_rst_n),
        .configured(configured), .usb_reset(usb_reset),
        .dtr(dtr), .baud(baud), .parity(parity),
        .out_data(out_data), .out_valid(out_valid), .out_ready(out_ready),
        .in_data(in_data), .in_valid(in_valid), .in_ready(in_ready),
        .vout_data(vout_data), .vout_valid(vout_valid), .vout_ready(vout_ready),
        .vin_data(vin_data), .vin_valid(vin_valid), .vin_ready(vin_ready), .vin_commit(vin_commit),
        .card_vcc(card_vcc), .card_rst(card_rst), .card_clk(card_clk),
        .io_i(card_io), .io_low(io_low),
        .spi_sclk(spi_sclk), .spi_mosi(spi_mosi), .spi_dc(spi_dc), .spi_cs_n(spi_cs_n),
        .btn_left_i(btn_left), .btn_right_i(btn_right),
        .press_left(press_left), .press_right(press_right),
        .spare({spare5, spare4, spare3, spare2, spare1, spare0}),
        .vcc_gang(vcc_gang),
        .running(running), .core_reset(core_reset), .full_reset(full_reset),
        .off_hold(off_hold), .led(led)
    );

    // OFF_HOLD. With VCC off this end drives VCC, RST, CLK and the contact
    // low and, until this was written, let go of the other six: pads with no
    // pull, MEASURED to stay wherever they were left for 0.75 ms and more.
    // A reconfiguration is the one time all ten have a pull on them. `hold`
    // falls at the clock VCC rises, as the contact's own low does.
    wire off_hold;
    wire hold = off_hold & ~card_vcc;
    assign spi_sclk = hold ? 1'b0 : 1'bz;
    assign spi_mosi = hold ? 1'b0 : 1'bz;
    assign spi_dc   = hold ? 1'b0 : 1'bz;
    assign spi_cs_n = hold ? 1'b0 : 1'bz;

    // The pads this end ever lets go of. The contact is open drain: pulled
    // low or released, never driven high. A button line is driven to its
    // pressed level or released, never held at its idle level, which would
    // fight whoever presses the real button.
    assign card_io   = io_low      ? 1'b0              : 1'bz;
    assign btn_left  = hold ? 1'b0 : press_left  ? LEFT_PRESS_LEVEL  : 1'bz;
    assign btn_right = hold ? 1'b0 : press_right ? RIGHT_PRESS_LEVEL : 1'bz;

    // A spare pad is released, or it is VCC: the sequencer's own output, low
    // while the card is off and high while it is on, and never anything else.
    assign spare0 = vcc_gang[0] ? card_vcc : 1'bz;
    assign spare1 = vcc_gang[1] ? card_vcc : 1'bz;
    assign spare2 = vcc_gang[2] ? card_vcc : 1'bz;
    assign spare3 = vcc_gang[3] ? card_vcc : 1'bz;
    assign spare4 = vcc_gang[4] ? card_vcc : 1'bz;
    assign spare5 = vcc_gang[5] ? card_vcc : 1'bz;

    assign led0_n = ~led[0];
    assign led1_n = ~led[1];
    assign led2_n = ~led[2];
    assign led3_n = ~led[3];
    assign led4_n = ~led[4];
    assign led5_n = ~led[5];
endmodule

// ===================================================================
// smartcard_console_core — the console without its USB transceiver and
// without its tristates, so a testbench can put a model card on the contact:
// `reticle sim` resolves two drivers on a net but has no pull-up, so a
// released open-drain line reads `z` there rather than high.
//
// The card path — sequencer, character layer, the two FIFOs, the image, the
// responder ahead of the host's bytes — is `smartcard_serial_mcu.v`'s, wired
// the same way. What is added sits beside it and touches it in one place:
// the vendor pipe, which `vendor_split` shares between `mcu_ctrl` and
// `console_ctrl`.
// ===================================================================
module smartcard_console_core #(
    parameter integer CARD_DIV   = 6,
    parameter integer VCC_SETTLE = 600_000,
    parameter integer RST_HOLD   = 500,
    parameter integer DEACT_STEP = 6_000,
    parameter integer OFF_MIN    = 12_000_000,
    parameter integer MS_CYCLES  = 60_000     // sys cycles per millisecond
) (
    input  wire        clk,            // 60 MHz
    input  wire        rst_n,

    // From the USB device.
    input  wire        configured,
    input  wire        usb_reset,
    input  wire        dtr,
    input  wire [31:0] baud,
    input  wire [7:0]  parity,
    input  wire [7:0]  out_data,       // serial port, host -> card
    input  wire        out_valid,
    output wire        out_ready,
    output wire [7:0]  in_data,        // serial port, card -> host
    output wire        in_valid,
    input  wire        in_ready,
    input  wire [7:0]  vout_data,      // vendor interface, host -> fpga
    input  wire        vout_valid,
    output wire        vout_ready,
    output wire [7:0]  vin_data,       // vendor interface, fpga -> host
    output wire        vin_valid,
    input  wire        vin_ready,
    output wire        vin_commit,

    // The card contact. `io_low` pulls the line low; otherwise it is released.
    output wire        card_vcc,
    output wire        card_rst,
    output wire        card_clk,
    input  wire        io_i,
    output wire        io_low,

    // The display bus.
    input  wire        spi_sclk,
    input  wire        spi_mosi,
    input  wire        spi_dc,
    input  wire        spi_cs_n,

    // The button lines as the pads read them, and whether to drive each to
    // its pressed level.
    input  wire        btn_left_i,
    input  wire        btn_right_i,
    output wire        press_left,
    output wire        press_right,

    // The spare pads as they read, and which of them the top level is to
    // drive with `card_vcc`.
    input  wire [5:0]  spare,
    output wire [5:0]  vcc_gang,

    output wire        running,        // powered and out of reset
    output wire        core_reset,     // one cycle: the host asked for CORE_RESET
    output wire        full_reset,     // one cycle: the host asked for FULL_RESET
    output wire        off_hold,       // the host asked for OFF_HOLD
    output wire [5:0]  led
);
    localparam integer DEFAULT_ETU = 372 * CARD_DIV;   // the ATR's rate

    // ---- power, clock, reset and the bit rate: `smartcard_seq` in smartcard_serial.v ----
    wire        io_on;
    wire [15:0] etu_div;
    smartcard_seq #(
        .CARD_DIV(CARD_DIV), .VCC_SETTLE(VCC_SETTLE), .RST_HOLD(RST_HOLD), .DEACT_STEP(DEACT_STEP),
        .OFF_MIN(OFF_MIN)
    ) seq (
        .clk(clk), .rst_n(rst_n), .dtr(dtr), .configured(configured), .baud(baud),
        .card_vcc(card_vcc), .card_rst(card_rst), .card_clk(card_clk),
        .io_on(io_on), .running(running), .etu_div(etu_div)
    );

    // Whether the card clock is running, for the monitor. The sequencer does
    // not say, so it is worked out from what it does say: the clock has been
    // seen high since VCC rose, and the I/O line has not been taken low since,
    // which the sequencer does one step after stopping the clock. It lags the
    // truth by half a card clock at the start and by that step at the end.
    reg clk_seen;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n)          clk_seen <= 1'b0;
        else if (!card_vcc)  clk_seen <= 1'b0;
        else if (card_clk)   clk_seen <= 1'b1;
        else if (!io_on)     clk_seen <= 1'b0;
    end

    // ---- the character layer ----
    wire [7:0]  u_rx_data; wire u_rx_valid;
    wire        u_tx_ready;
    wire        io_oe, io_o;
    wire [7:0]  tx_q; wire tx_empty, tx_full;
    wire [15:0] rx_chars, tx_chars, parity_errors;

    // The responder owns the UART's transmit port ahead of the host's FIFO.
    wire [7:0] resp_tx_data; wire resp_tx_valid, resp_tx_active, resp_tx_ready;
    wire [7:0] u_tx_data  = resp_tx_active ? resp_tx_data : tx_q;
    wire       u_tx_valid = resp_tx_active ? resp_tx_valid : (~tx_empty & running);

    iso7816_uart #(.ETU_DIV(DEFAULT_ETU), .PARITY_RETRY(0)) u (
        .clk(clk), .rst_n(rst_n), .active(io_on),
        .etu_div(etu_div), .guard_etu(8'd0), .convention(parity == 8'd1),
        .wt_etu(24'hFFFFFF),
        .tx_data(u_tx_data), .tx_valid(u_tx_valid), .tx_ready(u_tx_ready), .tx_abort(),
        .rx_data(u_rx_data), .rx_ready(1'b1), .rx_valid(u_rx_valid),
        .rx_parity_error(), .rx_overrun(), .rx_timeout(),
        .io_i(io_i), .io_oe(io_oe), .io_o(io_o),
        .tx_char_count(tx_chars), .rx_char_count(rx_chars),
        .parity_error_count(parity_errors),
        .repeat_count(), .timeout_count()
    );
    // The contact is pulled low for a zero bit of a character the host sent,
    // and for nothing else: not while the card is off, not on the way down,
    // not to flag a parity error (PARITY_RETRY is 0 above). The older bridges
    // hold it low whenever the card has no power, and this one did until its
    // owner said what the device makes of that: it times its first character
    // and gives up on a line that is not its own.
    assign io_low = io_oe && !io_o;
    assign resp_tx_ready = resp_tx_active & u_tx_ready;

    // host -> card. Frozen while the responder owns the line, so the answer
    // goes out whole and ahead of any bytes already queued.
    wire tx_take = ~resp_tx_active & ~tx_empty & running & u_tx_ready;
    fifo_sync #(.WIDTH(8), .DEPTH(512), .FWFT(1), .ADDR_WIDTH(9), .CNT_WIDTH(10)) txfifo (
        .clk(clk), .rst_n(rst_n & running),
        .wr_en(out_valid & ~tx_full & running), .wr_data(out_data), .full(tx_full),
        .rd_en(tx_take), .rd_data(tx_q), .empty(tx_empty), .count()
    );
    assign out_ready = ~tx_full | ~running;

    // card -> host
    wire rx_empty, rx_full;
    fifo_sync #(.WIDTH(8), .DEPTH(1024), .FWFT(1), .ADDR_WIDTH(10), .CNT_WIDTH(11)) rxfifo (
        .clk(clk), .rst_n(rst_n),
        .wr_en(u_rx_valid & ~rx_full & io_on), .wr_data(u_rx_data), .full(rx_full),
        .rd_en(in_valid & in_ready), .rd_data(in_data), .empty(rx_empty), .count()
    );
    assign in_valid = ~rx_empty;

    // A character the card sent and the full FIFO could not take. The bridge
    // this comes from dropped it without a word; a host that sees this count
    // move knows the stream it read has a hole in it.
    reg [15:0] rx_lost;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) rx_lost <= 16'd0;
        else if (u_rx_valid && rx_full && io_on && rx_lost != 16'hFFFF)
            rx_lost <= rx_lost + 16'd1;
    end

    // How many times the card has been powered.
    reg       vcc_was;
    reg [7:0] activations;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            vcc_was <= 1'b0; activations <= 8'd0;
        end else begin
            vcc_was <= card_vcc;
            if (card_vcc && !vcc_was) activations <= activations + 8'd1;
        end
    end

    // ---- the 32 KB flash image, one write port and one read port ----
    wire        img_wr;
    wire [14:0] img_wr_addr;
    wire [7:0]  img_wr_data;
    // The read port is shared: the responder has priority, the CRC walk takes
    // it when the responder is idle.
    wire [14:0] resp_rd_addr; wire resp_rd_en;
    wire [14:0] crc_rd_addr;
    wire [7:0]  img_rd_data;
    wire [14:0] img_rd_addr = resp_rd_en ? resp_rd_addr : crc_rd_addr;

    ram_sdp #(.WIDTH(8), .DEPTH(32768)) img (
        .wr_clk(clk), .wr_en(img_wr), .wr_addr(img_wr_addr), .wr_data(img_wr_data),
        .rd_clk(clk), .rd_en(1'b1), .rd_addr(img_rd_addr), .rd_data(img_rd_data)
    );

    // ---- the responder: watch the element's bytes, answer kind-2 reads ----
    wire        en_answer, img_loaded;
    wire        trig_stb, answered_stb, resp_busy;
    wire [79:0] notice;
    wire        notice_stb;

    mcu_flash_resp resp (
        .clk(clk), .rst_n(rst_n),
        .running(running),
        .rx_data(u_rx_data), .rx_valid(u_rx_valid),
        .enabled(en_answer), .loaded(img_loaded),
        .rd_addr(resp_rd_addr), .rd_en(resp_rd_en), .rd_data(img_rd_data),
        .tx_data(resp_tx_data), .tx_valid(resp_tx_valid), .tx_active(resp_tx_active),
        .tx_ready(resp_tx_ready),
        .trig_stb(trig_stb), .answered_stb(answered_stb), .busy(resp_busy),
        .notice(notice), .notice_stb(notice_stb)
    );

    // ---- the vendor pipe, shared by the two record handlers ----
    wire [7:0] a_out_data; wire a_out_valid;
    wire [7:0] a_in_data;  wire a_in_valid, a_in_ready, a_in_commit;
    wire [7:0] b_out_data; wire b_out_valid;
    wire [7:0] b_in_data;  wire b_in_valid, b_in_ready, b_in_commit;

    vendor_split split (
        .clk(clk), .rst_n(rst_n), .usb_reset(usb_reset),
        .vout_data(vout_data), .vout_valid(vout_valid), .vout_ready(vout_ready),
        .vin_data(vin_data), .vin_valid(vin_valid), .vin_ready(vin_ready), .vin_commit(vin_commit),
        .a_out_data(a_out_data), .a_out_valid(a_out_valid),
        .a_in_data(a_in_data), .a_in_valid(a_in_valid), .a_in_ready(a_in_ready),
        .a_in_commit(a_in_commit),
        .b_out_data(b_out_data), .b_out_valid(b_out_valid),
        .b_in_data(b_in_data), .b_in_valid(b_in_valid), .b_in_ready(b_in_ready),
        .b_in_commit(b_in_commit)
    );

    // Records 01..04: upload, enable, status, CRC, notices. Unmodified.
    mcu_ctrl ctrl (
        .clk(clk), .rst_n(rst_n), .usb_reset(usb_reset),
        .running(running),
        .vout_data(a_out_data), .vout_valid(a_out_valid), .vout_ready(),
        .vin_data(a_in_data), .vin_valid(a_in_valid), .vin_ready(a_in_ready),
        .vin_commit(a_in_commit),
        .img_wr(img_wr), .img_wr_addr(img_wr_addr), .img_wr_data(img_wr_data),
        .crc_rd_addr(crc_rd_addr), .crc_rd_data(img_rd_data), .resp_busy(resp_busy),
        .enabled(en_answer), .loaded(img_loaded),
        .trig_stb(trig_stb), .answered_stb(answered_stb),
        .notice(notice), .notice_stb(notice_stb)
    );

    // ---- the display: the wire, then the panel ----
    // Held in reset until the card is running, and for sixteen clocks on
    // DISPLAY_RESET, which zeroes every counter and the panel's state. The
    // display memory itself is not cleared by either: it holds what was last
    // drawn until something draws over it.
    wire      disp_clear;
    reg [4:0] clear_cnt;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n)                  clear_cnt <= 5'd0;
        else if (disp_clear)         clear_cnt <= 5'd16;
        else if (clear_cnt != 5'd0)  clear_cnt <= clear_cnt - 5'd1;
    end
    // Out of a flip-flop, so the two blocks' asynchronous reset never sees a
    // glitch of the logic that decides it.
    reg disp_rst_n;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) disp_rst_n <= 1'b0;
        else        disp_rst_n <= running & (clear_cnt == 5'd0);
    end

    wire [7:0]  link_byte;
    wire        link_is_data, link_valid;
    wire [15:0] spi_bit_errors, spi_dc_changes, spi_overruns;

    spi_display_rx #(.COUNT_WIDTH(16)) wire_rx (
        .clk(clk), .rst_n(disp_rst_n),
        .sclk(spi_sclk), .mosi(spi_mosi), .dc(spi_dc), .cs_n(spi_cs_n),
        .rx_byte(link_byte), .rx_is_data(link_is_data), .rx_valid(link_valid),
        .cmd_byte_count(), .data_byte_count(), .frame_count(),
        .bit_error_count(spi_bit_errors), .dc_change_count(spi_dc_changes),
        .overrun_count(spi_overruns), .infer_resync_count(),
        .sclk_active(), .bit_count(), .last_bit_count(),
        .framed(), .framing_error(), .dc_error(), .overrun()
    );

    wire [9:0]  fb_rd_addr;
    wire [7:0]  fb_rd_data;
    wire        frame_done;
    wire        display_on, inverse, all_on, charge_pump, seg_remap, com_reverse;
    wire [7:0]  contrast, col_ptr, page_ptr;
    wire [1:0]  addr_mode, pending_args;
    wire [15:0] ssd_cmds, ssd_datas, ssd_frames, ssd_unknown;

    // 128 x 64: eight pages of 128 bytes, which is what FRAME_PAGE carries.
    ssd1306_slave #(
        .COLUMNS(128), .PAGES(8), .COUNT_WIDTH(16), .BLOCK_RAM(1)
    ) panel (
        .clk(clk), .rst_n(disp_rst_n),
        .in_byte(link_byte), .in_is_data(link_is_data), .in_valid(link_valid),
        .rd_addr({6'd0, fb_rd_addr}), .rd_data(fb_rd_data),
        .frame_done(frame_done),
        .display_on(display_on), .inverse(inverse), .all_on(all_on),
        .contrast(contrast), .addr_mode(addr_mode),
        .charge_pump(charge_pump), .seg_remap(seg_remap),
        .com_reverse(com_reverse),
        .col_ptr(col_ptr), .page_ptr(page_ptr),
        .pending_args(pending_args),
        .cmd_count(ssd_cmds), .data_count(ssd_datas),
        .frame_count(ssd_frames), .unknown_cmds(ssd_unknown)
    );

    // ---- the monitor: every PMOD pad this design does not drive outright ----
    wire [12:0]  line_level;
    wire [103:0] line_edges;
    wire         lines_clear;
    line_watch #(.N(13)) watch (
        .clk(clk), .rst_n(rst_n),
        .line({spare, btn_right_i, btn_left_i, spi_cs_n, spi_dc, spi_mosi, spi_sclk, io_i}),
        .clear(lines_clear),
        .level(line_level), .edges(line_edges)
    );

    // ---- records 05..0B: the display, the buttons, the monitor, the gang ----
    console_ctrl #(.MS_CYCLES(MS_CYCLES)) console (
        .clk(clk), .rst_n(rst_n), .usb_reset(usb_reset),
        .running(running),
        .out_data(b_out_data), .out_valid(b_out_valid),
        .in_data(b_in_data), .in_valid(b_in_valid), .in_ready(b_in_ready),
        .in_commit(b_in_commit),
        .press_left(press_left), .press_right(press_right),
        .vcc_gang(vcc_gang), .core_reset(core_reset), .full_reset(full_reset),
        .off_hold(off_hold),
        .seq_state({running, io_on, card_rst, clk_seen, card_vcc}),
        .line_level(line_level), .line_edges(line_edges), .lines_clear(lines_clear),
        .rx_chars(rx_chars), .tx_chars(tx_chars), .parity_errors(parity_errors),
        .rx_lost(rx_lost), .etu_div(etu_div), .activations(activations),
        .io_drive(io_oe && !io_o),
        .disp_clear(disp_clear),
        .display_on(display_on), .inverse(inverse), .all_on(all_on),
        .charge_pump(charge_pump), .seg_remap(seg_remap), .com_reverse(com_reverse),
        .contrast(contrast), .col_ptr(col_ptr), .page_ptr(page_ptr),
        .addr_mode(addr_mode), .pending_args(pending_args),
        .frames(ssd_frames), .data_bytes(ssd_datas), .cmd_bytes(ssd_cmds),
        .unknown_cmds(ssd_unknown), .bit_errors(spi_bit_errors),
        .overruns(spi_overruns), .dc_changes(spi_dc_changes),
        .fb_rd_addr(fb_rd_addr), .fb_rd_data(fb_rd_data),
        .frame_done(frame_done), .fb_write(link_valid & link_is_data)
    );

    // ---- LEDs, as `smartcard_serial_mcu.v` has them ----
    reg rx_led, ans_led;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            rx_led <= 1'b0; ans_led <= 1'b0;
        end else begin
            if (u_rx_valid)   rx_led  <= ~rx_led;
            if (answered_stb) ans_led <= ~ans_led;
        end
    end
    assign led = {running, img_loaded & en_answer, ans_led, configured, rx_led, card_vcc};
endmodule
