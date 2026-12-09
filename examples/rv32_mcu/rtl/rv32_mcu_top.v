// rv32_mcu_top — a payload design with rv32i_serial_mcu dropped into it.
//
// The "payload" here is deliberately small: three registers of its own
// and two LEDs it owns. What the example shows is the glue a design needs
// to add a processor, which is this file and nothing else:
//
//   * a power-on reset, so the firmware runs as soon as the FPGA is
//     configured, with no reset pin;
//   * the payload's registers on the MCU's payload bus, read with a plain
//     case statement and written on `pbus_stb & pbus_we`, `pbus_ready`
//     tied high because they answer at once;
//   * pins to GPIO: four LEDs out, a button and the serial drive window
//     in, through a two-flop synchroniser, because neither is synchronous
//     to the MCU's clock;
//   * the serial transmit pin.
//
// Payload registers (firmware: MCU_PBUS(n), see fw/main.c)
//   0  ID, read only: 32'h5254434c, "RTCL"
//   1  the payload's LEDs, two bits, read and write: led[5:4]
//   2  button presses the payload counted, eight bits, read only
//   3  TICK, read only: the parameter of that name, clocks per blink step,
//      so the firmware learns the clock from the design and a simulation
//      can shorten it without rebuilding the firmware
//
// THE CLOCK. The board's clock is CLK_HZ; the MCU and the payload run on
// it divided by SYS_DIV, a power of two, from a counter bit: by 2 by
// default, so 30 MHz on a Cynthion. Reticle has no delay model for the
// ECP5, only a level count: 9 LUT levels between registers, all of them
// the core's, and docs/fpga-trellis.md measured 12 levels working at
// 60 MHz on that part and 19 failing. SYS_DIV = 1 there is still a board
// experiment rather than the default (README.md, "The clock", says why
// and what the run must check). On a Basys 3 the flow does time the routed
// design, and the MCU closes 100 MHz undivided with 1.57 ns to spare:
// board/basys3.rcf builds it with SYS_DIV = 1. A divided clock is a
// flip-flop's output that no create_clock names, so where the flow times
// anything it times only the divider, never the MCU. (The multi-cycle `rv32i` this example was first
// built around was 43 levels and needed 4.) The UART divisor and the
// blink step follow from CLK_HZ / SYS_DIV unless they are given.
//
// THE SERIAL PIN ON A CYNTHION. Ball T14 is the FPGA's UART transmit pin
// and is wired, with no resistor, to the debug microcontroller's JTAG
// TMS (`testdata/fpga/cynthion/usb_ulpi_trace.rcf` has the whole story).
// So with WINDOW = 1 the pad drives only inside a window, from 2^OPEN_BIT
// to 2^SHUT_BIT board clocks after configuration (0.28 s to 17.9 s at
// 60 MHz, whatever SYS_DIV is),
// and is high impedance before and after; `-pullup yes` in the board file
// idles it high. The window's two latches are written `q <= q | e`, the
// spelling `usb_ulpi_trace.v` found the part needed. The firmware reads
// the window on GPIO_IN bit 1, synchronised into its own clock, and
// waits for it before printing. **Do not
// start a JTAG transaction while the window is open.** WINDOW = 0 drives
// the pin always, for a board where it is a plain serial pin (Basys 3).
module rv32_mcu_top #(
    // The board's clock, and the divider in front of the MCU (see above).
    parameter integer CLK_HZ     = 60000000,
    parameter integer SYS_DIV    = 2,
    // MCU clocks per UART bit, for 115200 baud, rounded.
    parameter integer CLK_DIV    = (CLK_HZ / SYS_DIV + 57600) / 115200,
    // MCU clocks per step of the firmware's blink: a quarter second.
    parameter integer TICK       = CLK_HZ / SYS_DIV / 4,
    // 1: LEDs light and the button reads pressed when their pins are low,
    // as on a Cynthion. 0: active high, as on a Basys 3.
    parameter integer ACTIVE_LOW = 1,
    // The serial drive window (see above).
    parameter integer WINDOW     = 1,
    parameter integer OPEN_BIT   = 24,
    parameter integer SHUT_BIT   = 30,
    // The core's, passed to the MCU: bits a clock and the machine-mode
    // CSRs. The firmware needs CSR = 1 (its timer interrupt); the others
    // are here so that every configuration can be built and timed in
    // this context (tests/rv32i_serial_timing.rs).
    parameter integer CHUNK      = 4,
    parameter integer CSR        = 1,
    // The firmware, relative to where the tool runs: the commands in
    // README.md run from examples/rv32_mcu.
    parameter         MEM_FILE   = "fw/firmware.hex"
) (
    input  wire       clk,
    input  wire       button,
    output wire [5:0] led,
    // `inout` although nothing reads it: the ECP5 flow builds a pad with
    // an output enable (a `BB`) for an inout port, and refuses a `1'bz`
    // on a plain output, which is how usb_ulpi_trace.v declares T14 too.
    inout  wire       uart_tx
);
    localparam integer DIV_BITS = $clog2(SYS_DIV);

    // -----------------------------------------------------------------
    // The MCU's clock: the board's, divided by SYS_DIV.
    // -----------------------------------------------------------------
    wire sys_clk;
    generate
        if (SYS_DIV > 1) begin : g_divide
            reg [DIV_BITS-1:0] divider = {DIV_BITS{1'b0}};
            always @(posedge clk) begin
                divider <= divider + 1'b1;
            end
            assign sys_clk = divider[DIV_BITS-1];
        end else begin : g_undivided
            assign sys_clk = clk;
        end
    endgenerate

    // -----------------------------------------------------------------
    // Power-on reset: low for eight clocks after configuration.
    // -----------------------------------------------------------------
    reg [3:0] por = 4'd0;
    always @(posedge sys_clk) begin
        if (!por[3]) por <= por + 4'd1;
    end
    wire rst_n = por[3];

    // -----------------------------------------------------------------
    // The serial drive window, counted in board clocks.
    // -----------------------------------------------------------------
    wire window;
    generate
        if (WINDOW != 0) begin : g_window
            reg [SHUT_BIT:0] age = {(SHUT_BIT+1){1'b0}};
            reg win_open = 1'b0;
            reg win_shut = 1'b0;
            always @(posedge clk) begin
                age      <= age + 1'b1;
                win_open <= win_open | age[OPEN_BIT];
                win_shut <= win_shut | age[SHUT_BIT];
            end
            assign window = win_open & ~win_shut;
        end else begin : g_always
            assign window = 1'b1;
        end
    endgenerate

    // -----------------------------------------------------------------
    // The button and the window, synchronised into the MCU's clock: the
    // button is a pin, synchronous to nothing, and the window comes from
    // the board's clock. Bit 0 is "pressed", bit 1 "window open".
    // -----------------------------------------------------------------
    reg [1:0] in_meta = 2'b00;
    reg [1:0] in_sync = 2'b00;
    always @(posedge sys_clk) begin
        in_meta <= {window, ACTIVE_LOW != 0 ? ~button : button};
        in_sync <= in_meta;
    end
    wire pressed = in_sync[0];

    // -----------------------------------------------------------------
    // The MCU
    // -----------------------------------------------------------------
    wire [3:0]  gpio_out;
    wire        mcu_tx;
    wire [1:0]  pbus_addr;
    wire        pbus_stb;
    wire        pbus_we;
    wire [31:0] pbus_wdata;
    reg  [31:0] pbus_rdata;

    rv32i_serial_mcu #(
        .MEM_WORDS  (1024),
        .MEM_FILE   (MEM_FILE),
        .GPIO_OUT_W (4),
        .GPIO_IN_W  (2),
        .CLK_DIV    (CLK_DIV),
        .PBUS_AW    (2),
        .CHUNK      (CHUNK),
        .CSR        (CSR)
    ) u_mcu (
        .clk        (sys_clk),
        .rst_n      (rst_n),
        .gpio_out   (gpio_out),
        .gpio_in    (in_sync),
        .uart_tx    (mcu_tx),
        .irq_ext    (1'b0),
        .pbus_addr  (pbus_addr),
        .pbus_stb   (pbus_stb),
        .pbus_we    (pbus_we),
        .pbus_be    (),
        .pbus_wdata (pbus_wdata),
        .pbus_ready (1'b1),
        .pbus_rdata (pbus_rdata),
        .dbg_pc     (),
        .dbg_retire (),
        .dbg_trap   ()
    );

    // -----------------------------------------------------------------
    // The payload: its registers on the payload bus.
    // -----------------------------------------------------------------
    reg [1:0] payload_leds;
    reg [7:0] presses;
    reg       pressed_q;
    always @(posedge sys_clk or negedge rst_n) begin
        if (!rst_n) begin
            payload_leds <= 2'b00;
            presses      <= 8'd0;
            pressed_q    <= 1'b0;
        end else begin
            pressed_q <= pressed;
            if (pressed & ~pressed_q) presses <= presses + 8'd1;
            if (pbus_stb & pbus_we & (pbus_addr == 2'd1))
                payload_leds <= pbus_wdata[1:0];
        end
    end

    always @(*) begin
        case (pbus_addr)
            2'd0:    pbus_rdata = 32'h5254434c;
            2'd1:    pbus_rdata = {30'd0, payload_leds};
            2'd2:    pbus_rdata = {24'd0, presses};
            default: pbus_rdata = TICK;
        endcase
    end

    // -----------------------------------------------------------------
    // Pins
    // -----------------------------------------------------------------
    wire [5:0] lit = {payload_leds, gpio_out};
    assign led     = ACTIVE_LOW != 0 ? ~lit : lit;
    assign uart_tx = window ? mcu_tx : 1'bz;
endmodule
