// rv32_mcu_tb: the example top with its times shortened, so a simulation
// sees the whole story in about half a million board clocks rather than
// seconds of them. The bench sets SYS_DIV to 4 (the top's default is 2),
// so the divider is exercised and the MCU runs on every fourth board
// clock; in MCU clocks, 8 a serial bit and a blink step every 2000. The serial window is counted in
// board clocks and is open from 2^10 to 2^19 of them.
//
// The button (active low, as on a Cynthion) is pressed from MCU clock
// 30000 to MCU clock 40000. tests/ip_rv32i_serial_mcu.rs reads the serial
// pin and the LEDs; this bench only drives and stops.
`timescale 1ns / 1ns

module rv32_mcu_tb;
    localparam DIV = 4;

    reg clk = 1'b0;
    always #5 clk = ~clk;

    reg        button = 1'b1;
    wire [5:0] led;
    wire       uart_tx;

    rv32_mcu_top #(
        .SYS_DIV  (DIV),
        .CLK_DIV  (8),
        .TICK     (2000),
        .OPEN_BIT (10),
        .SHUT_BIT (19)
    ) dut (
        .clk     (clk),
        .button  (button),
        .led     (led),
        .uart_tx (uart_tx)
    );

    integer cycles = 0;
    always @(posedge clk) begin
        cycles = cycles + 1;
        if (cycles == 30000 * DIV) button <= 1'b0;
        if (cycles == 40000 * DIV) button <= 1'b1;
        if (cycles == 140000 * DIV) $finish;
    end
endmodule
