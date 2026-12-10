// trng_measure_tb — `trng_measure` with the TRNG's simulation stand-in
// (NOT ENTROPY), driven over its serial port as the host script drives it:
// every command once, every byte it answers printed. What it checks is the
// protocol, not the TRNG.
//
//   reticle sim ip/crypto/trng/fpga/trng_measure_tb.v \
//       ip/crypto/trng/fpga/trng_measure.v ip/crypto/trng/rtl/*.v \
//       ip/crypto/sha256/rtl/sha256_core.v ip/bus/uart/rtl/uart.v \
//       ip/bus/uart/rtl/uart_tx.v ip/bus/uart/rtl/uart_rx.v \
//       ip/bus/uart/rtl/uart_baud_div.v --top trng_measure_tb
`timescale 1ns / 1ps
module trng_measure_tb;
    reg  clk = 1'b0;
    reg  rx  = 1'b1;
    wire tx;
    wire vcc_en;
    wire [1:0] led;

    always #5 clk = ~clk;

    trng_measure #(.STANDIN_NOT_ENTROPY (1)) dut (
        .clk         (clk),
        .uart_rx_pin (rx),
        .uart_tx_pin (tx),
        .vcc_en      (vcc_en),
        .led         (led)
    );

    // 2 Mbaud: 500 ns a bit.
    task send(input [7:0] b);
        integer k;
        begin
            rx = 1'b0; #500;
            for (k = 0; k < 8; k = k + 1) begin
                rx = b[k]; #500;
            end
            rx = 1'b1; #500;
        end
    endtask

    // The receiver: prints each byte it decodes, counts them.
    integer nrx = 0;
    reg [7:0] last;
    always @(negedge tx) begin : rxer
        integer k;
        reg [7:0] b;
        #250;
        if (!tx) begin
            for (k = 0; k < 8; k = k + 1) begin
                #500 b[k] = tx;
            end
            #500;
            last = b;
            nrx = nrx + 1;
            $display("rx %0d: %02x", nrx, b);
        end
    end

    always @(posedge clk)
        if (vcc_en !== 1'b0) begin
            $display("FAIL: vcc_en is %b", vcc_en);
            $finish;
        end

    initial begin
        #2000;
        $display("-- S");
        send(8'h53);
        #(60 * 5000);
        $display("-- D 1");
        send(8'h44); send(8'h01); send(8'h00);
        #20000;
        $display("-- S");
        send(8'h53);
        #(60 * 5000);
        $display("-- R 64");
        send(8'h52); send(8'd64); send(8'd0); send(8'd0); send(8'd0);
        #(20 * 5000);
        $display("-- C 2");
        send(8'h43); send(8'd2); send(8'd0);
        #200000;
        $display("-- X 16 skip 2, twice: the stand-in restarts where it was, so the two differ");
        send(8'h58); send(8'd16); send(8'd0); send(8'd0); send(8'd0); send(8'd2); send(8'd0);
        #(20 * 5000 + 50000);
        send(8'h58); send(8'd16); send(8'd0); send(8'd0); send(8'd0); send(8'd2); send(8'd0);
        #(20 * 5000 + 50000);
        $display("-- W EN|RAW");
        send(8'h57); send(8'h03); send(8'h00); send(8'h00); send(8'h00);
        #20000;
        $display("done: %0d bytes", nrx);
        $finish;
    end
endmodule
