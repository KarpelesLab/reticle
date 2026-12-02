// snes_tb — runs the console and reads what its program says on the
// TEST serial port.
//
// `snes_far_side` is the raster and the two register files that stand in
// for the picture unit and the sound module. This file adds a clock, a
// reset and a UART receiver of its own, written from the 8N1 frame
// rather than taken from the library, and prints the first line it
// receives.
`timescale 1ns / 1ns

module snes_tb;
    // One master clock per clock, and eight clocks to a serial bit: a
    // simulation has no baud rate to meet.
    localparam CLK_DIV  = 8;
    localparam HALF     = 1;
    localparam BIT_TIME = CLK_DIV * 2 * HALF;
    localparam TIMEOUT  = 400000;

    reg  clk   = 1'b0;
    reg  rst_n = 1'b0;
    wire uart_tx;

    initial #(8 * 2 * HALF) rst_n = 1'b1;

    snes_far_side #(
        .CLK_DIV (CLK_DIV)
    ) dut (
        .clk         (clk),
        .rst_n       (rst_n),
        .joy1        (12'd0),
        .joy2        (12'd0),
        .uart_tx     (uart_tx),
        .mclk_en     (),
        .h           (),
        .v           (),
        .dbg_cycle   (),
        .dbg_sync    (),
        .dbg_dma     (),
        .dbg_refresh (),
        .dbg_stopped ()
    );

    always #HALF clk = ~clk;

    reg [7:0]      rx_byte;
    reg [8*64-1:0] line;
    integer        i;

    initial begin
        line = 0;
        forever begin
            @(negedge uart_tx);
            #(BIT_TIME / 2);
            if (uart_tx !== 1'b0) begin
                $display("snes_tb: glitch on uart_tx at %0t", $time);
            end else begin
                for (i = 0; i < 8; i = i + 1) begin
                    #(BIT_TIME);
                    rx_byte[i] = uart_tx;
                end
                #(BIT_TIME);
                if (uart_tx !== 1'b1) begin
                    $display("snes_tb: framing error at %0t", $time);
                    $finish;
                end
                if (rx_byte == 8'h0A) begin
                    $display("%s", line);
                    $finish;
                end
                line = {line[8*63-1:0], rx_byte};
            end
        end
    end

    initial begin
        #(TIMEOUT);
        $display("snes_tb: timed out with nothing but \"%s\" received", line);
        $finish;
    end
endmodule
