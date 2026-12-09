// mcu_tb: rv32i_serial_mcu running a program, with a model of a host
// design's registers on its payload bus. Driven by
// tests/ip_rv32i_serial_mcu.rs, which reads the serial pin's waveform,
// the GPIO pins and the lines this prints.
//
// The payload registers, as selftest.c expects them:
//   0  ID, read only, 32'h5254434c ("RTCL")
//   1  a plain register, byte-writable
//   2  a plain register, byte-writable
//   3  a write raises irq_ext
//   4  a write drops irq_ext
// `pbus_ready` comes one clock after `pbus_stb` rises, so every transfer
// has a wait state and the handshake is exercised rather than tied off.
//
// Every completed transfer is printed: a write as `pbus w <addr> <be>
// <data>`, with the lanes it does not write shown as zero, and a read as
// `pbus r <addr> <data>`.
// The bench stops when the program writes 8'ha5 to the GPIO pins, or at
// TIMEOUT clocks.
`timescale 1ns / 1ns

module mcu_tb;
    parameter MEM_FILE = "selftest.hex";
    parameter CLK_DIV  = 8;
    parameter TIMEOUT  = 2000000;

    reg clk = 1'b0;
    always #5 clk = ~clk;

    // Reset for the first four clocks.
    reg [2:0] por = 3'd0;
    always @(posedge clk) if (!por[2]) por <= por + 3'd1;
    wire rst_n = por[2];

    wire [7:0]  gpio_out;
    wire        uart_tx;
    wire [7:0]  pbus_addr;
    wire        pbus_stb;
    wire        pbus_we;
    wire [3:0]  pbus_be;
    wire [31:0] pbus_wdata;
    reg         pbus_ready = 1'b0;
    reg  [31:0] pbus_rdata;
    reg         irq_ext = 1'b0;

    rv32i_serial_mcu #(
        .MEM_WORDS  (1024),
        .MEM_FILE   (MEM_FILE),
        .CLK_DIV    (CLK_DIV)
    ) dut (
        .clk        (clk),
        .rst_n      (rst_n),
        .gpio_out   (gpio_out),
        .gpio_in    (8'h5a),
        .uart_tx    (uart_tx),
        .irq_ext    (irq_ext),
        .pbus_addr  (pbus_addr),
        .pbus_stb   (pbus_stb),
        .pbus_we    (pbus_we),
        .pbus_be    (pbus_be),
        .pbus_wdata (pbus_wdata),
        .pbus_ready (pbus_ready),
        .pbus_rdata (pbus_rdata),
        .dbg_pc     (),
        .dbg_retire (),
        .dbg_trap   ()
    );

    reg [31:0] reg_a = 32'd0;
    reg [31:0] reg_b = 32'd0;

    always @(*) begin
        case (pbus_addr)
            8'd0:    pbus_rdata = 32'h5254434c;
            8'd1:    pbus_rdata = reg_a;
            8'd2:    pbus_rdata = reg_b;
            default: pbus_rdata = 32'd0;
        endcase
    end

    wire transfer = pbus_stb & pbus_ready;
    wire [31:0] lanes = {{8{pbus_be[3]}}, {8{pbus_be[2]}}, {8{pbus_be[1]}}, {8{pbus_be[0]}}};
    always @(posedge clk) begin
        pbus_ready <= pbus_stb & ~pbus_ready;
        if (transfer) begin
            if (pbus_we) begin
                // Only the lanes written: what a core leaves on the others
                // is its own business.
                $display("pbus w %0d %b %h", pbus_addr, pbus_be, pbus_wdata & lanes);
                if (pbus_addr == 8'd1) begin
                    if (pbus_be[0]) reg_a[7:0]   <= pbus_wdata[7:0];
                    if (pbus_be[1]) reg_a[15:8]  <= pbus_wdata[15:8];
                    if (pbus_be[2]) reg_a[23:16] <= pbus_wdata[23:16];
                    if (pbus_be[3]) reg_a[31:24] <= pbus_wdata[31:24];
                end
                if (pbus_addr == 8'd2) begin
                    if (pbus_be[0]) reg_b[7:0]   <= pbus_wdata[7:0];
                    if (pbus_be[1]) reg_b[15:8]  <= pbus_wdata[15:8];
                    if (pbus_be[2]) reg_b[23:16] <= pbus_wdata[23:16];
                    if (pbus_be[3]) reg_b[31:24] <= pbus_wdata[31:24];
                end
                if (pbus_addr == 8'd3) irq_ext <= 1'b1;
                if (pbus_addr == 8'd4) irq_ext <= 1'b0;
            end else begin
                // No byte enables: a read is a whole word, and what a
                // core leaves on `pbus_be` during one means nothing.
                $display("pbus r %0d %h", pbus_addr, pbus_rdata);
            end
        end
    end

    integer cycles = 0;
    always @(posedge clk) begin
        cycles = cycles + 1;
        if (gpio_out == 8'ha5) begin
            // Let the last character's stop bit finish first.
            repeat (CLK_DIV * 12) @(posedge clk);
            $display("finished after %0d clocks", cycles);
            $finish;
        end
        if (cycles == TIMEOUT) begin
            $display("timed out");
            $finish;
        end
    end
endmodule
