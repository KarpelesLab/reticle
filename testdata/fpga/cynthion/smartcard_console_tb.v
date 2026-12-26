// Drives `smartcard_console_core` (in smartcard_console.v) the way the part
// will be driven: a model card on the contact, a model SPI master on the
// display bus, the far side's pulls on the two button lines, the host's serial
// port and its vendor records. Prints one PASS line, or one FAIL line per
// fault.
//
// Every clock, the things that keep the card safe when a logic pin is its
// supply: while VCC is low the clock and reset are low and the contact is
// pulled low; no button line is driven unless the card is running; so no
// line is ever driven high into a card that has no power; and the set of
// spare pads ganged onto VCC never changes while VCC is up.
//
// WHAT THIS WOULD CATCH and WHAT IT WOULD NOT
//   It is the only test in which the pieces meet, so it is what catches a
//   block wired to the wrong signal: the responder not reaching the contact
//   (the answer to a flash read is decoded off the line and compared with the
//   image the host loaded), the display memory read at the wrong address or
//   through the wrong port (every byte of a drawn frame comes back in a
//   FRAME_PAGE), the display blocks not held in reset while the supply comes
//   up (a whole command byte is clocked in before the card runs and must not
//   be counted), a monitor line in the wrong place (each is moved a different
//   number of times), a press that survives deactivation.
//   It does NOT show that any of this works on a part. The card model answers
//   at the bit time it is told and never errs, the SPI master is eight clocks
//   a bit with clean edges, and a pull-up here is a wire: rise times, the
//   display bus's real rate against a 60 MHz sampler, and whether one pin can
//   feed the card are all questions for the board. The USB device is not in
//   it either; `usb_cdc_vendor.v` has its own test.
`timescale 1ns / 1ps
module smartcard_console_tb;
    localparam integer MS_CYCLES = 20;
    localparam integer ETU       = 24;      // 60 MHz / 2 500 000 baud: F/D = 4 at 10 MHz

    reg clk = 1'b0;
    always #8 clk = ~clk;
    reg rst_n = 1'b0;
    reg configured = 1'b0, usb_reset = 1'b0, dtr = 1'b0;
    reg [31:0] baud = 32'd2_500_000;

    // ---- the serial port ----
    reg  [7:0] out_data = 8'd0;
    reg        out_valid = 1'b0;
    wire       out_ready;
    wire [7:0] in_data;
    wire       in_valid;
    reg  [7:0] hostrx [0:63];
    integer    nhost = 0;
    always @(posedge clk) if (in_valid) begin
        hostrx[nhost] = in_data;
        nhost = nhost + 1;
    end

    // ---- the vendor pipe ----
    reg  [7:0] vout_data = 8'd0;
    reg        vout_valid = 1'b0;
    wire       vout_ready;
    wire [7:0] vin_data;
    wire       vin_valid, vin_commit;

    reg  [7:0] cur [0:255];
    integer    curn = 0;
    reg  [7:0] rtype [0:63];
    integer    rlen [0:63];
    reg  [7:0] rpay [0:16383];
    integer    nrec = 0;
    integer    frame_errors = 0;
    integer    k;
    always @(posedge clk) if (vin_valid) begin
        cur[curn] = vin_data;
        curn = curn + 1;
        if (curn >= 3 && curn == 3 + {cur[1], cur[2]}) begin
            if (!vin_commit) frame_errors = frame_errors + 1;
            rtype[nrec] = cur[0];
            rlen[nrec]  = {cur[1], cur[2]};
            for (k = 3; k < curn; k = k + 1) rpay[nrec * 256 + k - 3] = cur[k];
            nrec = nrec + 1;
            curn = 0;
        end else if (vin_commit) begin
            frame_errors = frame_errors + 1;
        end
    end
    function [7:0] pb; input integer r; input integer i;
        pb = rpay[r * 256 + i];
    endfunction
    function [15:0] pw; input integer r; input integer i;
        pw = {rpay[r * 256 + i], rpay[r * 256 + i + 1]};
    endfunction

    // ---- the contact: a pull-up, this end's open drain, and the card's ----
    wire card_vcc, card_rst, card_clk, io_low, running;
    reg  card_tx = 1'b1;
    wire io_i = card_tx & ~io_low;

    // ---- the display bus ----
    reg spi_sclk = 1'b0, spi_mosi = 1'b0, spi_dc = 1'b0, spi_cs_n = 1'b1;

    // ---- the button lines: LEFT pulled down, RIGHT pulled up to the card's
    // own supply, each taken to the other level by a press ----
    wire press_left, press_right;
    wire btn_left_i  = press_left;
    wire btn_right_i = card_vcc & ~press_right;

    // The spare pads: whatever is outside, except one this end has been told
    // to drive, which is at VCC's level because the top level drives it so.
    reg  [5:0] spare = 6'b000000;
    wire [5:0] vcc_gang;
    wire [5:0] spare_pad = (spare & ~vcc_gang) | ({6{card_vcc}} & vcc_gang);
    wire [5:0] led;

    smartcard_console_core #(
        .CARD_DIV(6), .VCC_SETTLE(50), .RST_HOLD(10), .DEACT_STEP(20), .OFF_MIN(40),
        .MS_CYCLES(MS_CYCLES)
    ) dut (
        .clk(clk), .rst_n(rst_n),
        .configured(configured), .usb_reset(usb_reset),
        .dtr(dtr), .baud(baud), .parity(8'd0),
        .out_data(out_data), .out_valid(out_valid), .out_ready(out_ready),
        .in_data(in_data), .in_valid(in_valid), .in_ready(1'b1),
        .vout_data(vout_data), .vout_valid(vout_valid), .vout_ready(vout_ready),
        .vin_data(vin_data), .vin_valid(vin_valid), .vin_ready(1'b1), .vin_commit(vin_commit),
        .card_vcc(card_vcc), .card_rst(card_rst), .card_clk(card_clk),
        .io_i(io_i), .io_low(io_low),
        .spi_sclk(spi_sclk), .spi_mosi(spi_mosi), .spi_dc(spi_dc), .spi_cs_n(spi_cs_n),
        .btn_left_i(btn_left_i), .btn_right_i(btn_right_i),
        .press_left(press_left), .press_right(press_right),
        .spare(spare_pad), .vcc_gang(vcc_gang),
        .running(running), .led(led)
    );

    integer errors = 0;
    task chk(input bad, input [8*88-1:0] what);
        if (bad) begin $display("FAIL: %0s", what); errors = errors + 1; end
    endtask

    // ---- what must hold in every clock ----
    reg [5:0] gang_was = 6'd0;
    reg       vcc_was = 1'b0;
    always @(negedge clk) if (rst_n) begin
        if (card_vcc && vcc_was && vcc_gang !== gang_was) begin
            $display("FAIL: the VCC gang changed while VCC was up at %0t", $time);
            errors = errors + 1;
        end
        gang_was = vcc_gang;
        vcc_was  = card_vcc;
        if (!card_vcc && (card_clk || card_rst)) begin
            $display("FAIL: a line is up while VCC is off (clk %b rst %b) at %0t",
                     card_clk, card_rst, $time);
            errors = errors + 1;
        end
        // The contact is this end's to pull low only inside a character the
        // host sent, and the host sends none before the card runs.
        if (io_low && !running) begin
            $display("FAIL: the contact was pulled low with the card not running at %0t", $time);
            errors = errors + 1;
        end
        if (io_low) io_lows = io_lows + 1;
        if ((press_left || press_right) && !running) begin
            $display("FAIL: a button line is driven while the card is not running at %0t", $time);
            errors = errors + 1;
        end
    end

    // ---- the card: one character, direct convention, even parity ----
    task card_char(input [7:0] b);
        integer n;
        begin
            @(negedge clk); card_tx = 1'b0;
            repeat (ETU) @(negedge clk);
            for (n = 0; n < 8; n = n + 1) begin
                card_tx = b[n];
                repeat (ETU) @(negedge clk);
            end
            card_tx = ^b;
            repeat (ETU) @(negedge clk);
            card_tx = 1'b1;
            repeat (2 * ETU) @(negedge clk);
        end
    endtask

    // ---- and what this end sends it, read off this end's own drive ----
    reg  [7:0] cardrx [0:63];
    integer    ncard = 0;
    integer    card_parity_errors = 0;
    integer    io_lows = 0, io_lows_atr = -1;
    reg  [8:0] sh;
    integer    bn;
    always begin
        @(negedge clk);
        if (running && io_low) begin
            repeat (ETU + ETU / 2) @(negedge clk);          // the middle of bit 0
            for (bn = 0; bn < 9; bn = bn + 1) begin
                sh[bn] = ~io_low;
                repeat (ETU) @(negedge clk);
            end
            if (^sh) card_parity_errors = card_parity_errors + 1;
            cardrx[ncard] = sh[7:0];
            ncard = ncard + 1;
        end
    end

    // ---- the display's master: mode 0, most significant bit first ----
    task spi_byte(input dcv, input [7:0] b);
        integer n;
        begin
            @(negedge clk); spi_dc = dcv; spi_cs_n = 1'b0;
            repeat (4) @(negedge clk);
            for (n = 7; n >= 0; n = n - 1) begin
                spi_mosi = b[n];
                repeat (4) @(negedge clk); spi_sclk = 1'b1;
                repeat (4) @(negedge clk); spi_sclk = 1'b0;
            end
            spi_mosi = 1'b0;
            repeat (4) @(negedge clk); spi_cs_n = 1'b1;
            repeat (6) @(negedge clk);
        end
    endtask
    function [7:0] pix; input integer addr;
        reg [31:0] v;
        begin
            v   = addr * 5 + 17 + (addr >> 7);
            pix = v[7:0];
        end
    endfunction

    // ---- the host ----
    task vb(input [7:0] d);
        begin
            @(negedge clk); vout_data = d; vout_valid = 1'b1;
            @(negedge clk); vout_valid = 1'b0;
        end
    endtask
    task rec0(input [7:0] t);
        begin vb(t); vb(8'h00); vb(8'h00); end
    endtask
    task rec1(input [7:0] t, input [7:0] p);
        begin vb(t); vb(8'h00); vb(8'h01); vb(p); end
    endtask
    task buttons(input [7:0] state, input [15:0] ms);
        begin vb(8'h07); vb(8'h00); vb(8'h03); vb(state); vb(ms[15:8]); vb(ms[7:0]); end
    endtask
    task host_byte(input [7:0] d);
        begin
            @(negedge clk); out_data = d; out_valid = 1'b1;
            @(negedge clk); out_valid = 1'b0;
        end
    endtask
    task wait_rec(input integer n, input integer maxc);
        integer c;
        begin
            c = 0;
            while (nrec < n && c < maxc) begin @(posedge clk); c = c + 1; end
            if (nrec < n) begin
                $display("FAIL: timed out waiting for record %0d (have %0d)", n, nrec);
                errors = errors + 1;
            end
        end
    endtask
    task wait_card(input integer n, input integer maxc);
        integer c;
        begin
            c = 0;
            while (ncard < n && c < maxc) begin @(posedge clk); c = c + 1; end
            if (ncard < n) begin
                $display("FAIL: timed out waiting for character %0d on the contact (have %0d)", n, ncard);
                errors = errors + 1;
            end
        end
    endtask

    // The contact's edges, counted here and not by the design, to hold its
    // monitor's count against.
    reg     io_was = 1'b0;
    integer io_edges = 0;
    always @(negedge clk) begin
        if (io_i !== io_was) io_edges = io_edges + 1;
        io_was = io_i;
    end

    // How long RIGHT is driven, counted in the middle of each clock.
    reg     count_en = 1'b0;
    integer held = 0;
    always @(negedge clk) if (count_en && press_right) held = held + 1;

    integer i, r, bad, c;
    initial begin
        repeat (4) @(posedge clk);
        rst_n = 1'b1;
        configured = 1'b1;
        repeat (60) @(posedge clk);          // the bit time is worked out from the baud rate

        // ============ off ============
        r = nrec; rec0(8'h08); wait_rec(r + 1, 2000);
        chk(rtype[r] !== 8'h88 || rlen[r] !== 29, "LINES is not an 0x88 of 29 bytes");
        chk(pb(r, 28) !== 8'h00 || vcc_gang !== 6'd0, "a spare pad is ganged onto VCC before anybody asked");
        chk(pb(r, 1) !== 8'h00, "LINES says something is on with the card off");
        // The contact reads high here because nothing pulls it low: this end
        // does not, card off or on, and the model card's line idles high.
        chk(pb(r, 2) !== 8'b0001_0001, "with the card off only CS and the released contact should read high");
        chk(pw(r, 25) !== 16'd24, "the bit time is not 24 clocks at 2 500 000 baud");
        chk(pb(r, 27) !== 8'd0, "the card has been powered before anybody asked");
        io_edges = 0;
        r = nrec; buttons(8'h01, 16'd0); wait_rec(r + 1, 2000);
        chk(rtype[r] !== 8'h84 || pb(r, 0) !== 8'h03, "a press with the card off did not answer ERROR 03");

        // Spare pads 0 and 1 beside the VCC pad, asked for while it is off.
        rec1(8'h0B, 8'h03);
        repeat (3) @(posedge clk);
        chk(vcc_gang !== 6'b000011, "VCC_GANG 03 with the card off was not taken");
        chk(spare_pad !== 6'd0, "a ganged pad is not low while VCC is low");

        // The image: sixteen bytes at 0x0100, and the responder enabled.
        vb(8'h01); vb(8'h00); vb(8'h12); vb(8'h01); vb(8'h00);
        for (i = 0; i < 16; i = i + 1) vb(8'hA0 + i[7:0]);
        rec1(8'h02, 8'h01);

        // ============ activation, with a display bus that is not quiet ============
        // A whole command byte is clocked in while the supply settles. It must
        // not be counted: the display blocks are in reset until the card runs.
        dtr = 1'b1;
        repeat (10) @(posedge clk);
        chk(!card_vcc, "DTR did not raise VCC");
        chk(running, "the card is running before its clock has started");
        spi_byte(1'b0, 8'hA5);
        c = 0;
        while (!running && c < 2000) begin @(posedge clk); c = c + 1; end
        chk(!running, "the card never started running");
        repeat (20) @(posedge clk);
        r = nrec; rec0(8'h09); wait_rec(r + 1, 2000);
        chk(rtype[r] !== 8'h89 || rlen[r] !== 21, "DISPLAY_STATUS is not an 0x89 of 21 bytes");
        chk(pw(r, 9) !== 16'd0 || pw(r, 7) !== 16'd0 || pw(r, 11) !== 16'd0,
            "a byte clocked in before the card ran was counted");
        chk(pw(r, 13) !== 16'd0 || pw(r, 15) !== 16'd0, "the display bus's noise before the card ran was counted as errors");
        chk(pb(r, 0) !== 8'h00 || pb(r, 1) !== 8'h7F || pb(r, 4) !== 8'b0000_1000,
            "the display model did not start in its power-on state");

        // ============ card -> host, host -> card ============
        card_char(8'h3B); card_char(8'h90); card_char(8'h98); card_char(8'h10); card_char(8'h00);
        // From reset, through power-up and the card's first five characters,
        // this end has not pulled the contact low for one clock.
        chk(io_lows != 0, "the contact was pulled low before anything had been sent to the card");
        host_byte(8'hFF); host_byte(8'h10); host_byte(8'h98); host_byte(8'h77);
        wait_card(4, 20000);
        chk(cardrx[0] !== 8'hFF || cardrx[1] !== 8'h10 || cardrx[2] !== 8'h98 || cardrx[3] !== 8'h77,
            "the host's bytes did not reach the contact");
        repeat (3 * ETU) @(posedge clk);
        card_char(8'hFF); card_char(8'h10); card_char(8'h98); card_char(8'h77);

        // ============ a timed flash read, answered here ============
        // 33 | 0007 | LL = 0010, kind 02, OFF = 00000100, then the end of the
        // turn 60 | 0002 | 00 00. The answer is 12 | 0010 | image[0x100..0x10F].
        card_char(8'h33); card_char(8'h00); card_char(8'h07);
        card_char(8'h00); card_char(8'h10); card_char(8'h02);
        card_char(8'h00); card_char(8'h00); card_char(8'h01); card_char(8'h00);
        card_char(8'h60); card_char(8'h00); card_char(8'h02); card_char(8'h00);
        r = nrec;
        card_char(8'h00);
        wait_card(4 + 19, 40000);
        bad = 0;
        if (cardrx[4] !== 8'h12 || cardrx[5] !== 8'h00 || cardrx[6] !== 8'h10) bad = bad + 1;
        for (i = 0; i < 16; i = i + 1)
            if (cardrx[7 + i] !== 8'hA0 + i[7:0]) bad = bad + 1;
        chk(bad != 0, "the flash read was not answered on the contact from the loaded image");
        chk(card_parity_errors != 0, "a character sent to the card had bad parity");
        wait_rec(r + 1, 4000);
        chk(rtype[r] !== 8'h81 || rlen[r] !== 10, "the answer did not produce a NOTICE");
        chk(pw(r, 0) !== 16'h0000 || pw(r, 2) !== 16'h0100 || pw(r, 4) !== 16'h0010,
            "the NOTICE does not carry the read's offset and length");
        // The host saw every byte the card sent, in order, and none of ours.
        repeat (20) @(posedge clk);
        chk(nhost != 24, "the host did not receive exactly the card's 24 characters");
        chk(hostrx[0] !== 8'h3B || hostrx[4] !== 8'h00 || hostrx[5] !== 8'hFF || hostrx[8] !== 8'h77
            || hostrx[9] !== 8'h33 || hostrx[19] !== 8'h60 || hostrx[23] !== 8'h00,
            "the card's characters did not reach the host in order");

        // ============ the display ============
        rec1(8'h06, 8'h01);                             // DISPLAY_AUTO
        spi_byte(1'b0, 8'hAE);
        spi_byte(1'b0, 8'h20); spi_byte(1'b0, 8'h00);   // horizontal addressing
        spi_byte(1'b0, 8'h21); spi_byte(1'b0, 8'h00); spi_byte(1'b0, 8'h7F);
        spi_byte(1'b0, 8'h22); spi_byte(1'b0, 8'h00); spi_byte(1'b0, 8'h07);
        spi_byte(1'b0, 8'hAF);
        r = nrec;
        for (i = 0; i < 1024; i = i + 1) spi_byte(1'b1, pix(i));
        wait_rec(r + 8, 20000);
        bad = 0;
        for (i = 0; i < 8; i = i + 1) begin
            if (rtype[r + i] !== 8'h85 || rlen[r + i] !== 133) bad = bad + 1;
            if (pb(r + i, 0) !== 8'd1 || pb(r + i, 1) !== i[7:0]) bad = bad + 1;
            if (pb(r + i, 2) !== 8'b1000_0000 || pw(r + i, 3) !== 16'd1) bad = bad + 1;
            for (c = 0; c < 128; c = c + 1)
                if (pb(r + i, 5 + c) !== pix(i * 128 + c)) bad = bad + 1;
        end
        if (bad != 0) begin
            $display("FAIL: the frame the master drew came back with %0d field(s) or byte(s) wrong", bad);
            errors = errors + 1;
        end
        r = nrec; rec0(8'h09); wait_rec(r + 1, 2000);
        chk(pb(r, 0) !== 8'b1000_0010, "DISPLAY_STATUS does not say the display is on and DISPLAY_AUTO set");
        chk(pb(r, 2) !== 8'h00 || pb(r, 3) !== 8'h00 || pb(r, 4) !== 8'h00,
            "the pointer is not back at the origin in horizontal mode after a frame");
        chk(pw(r, 5) !== 16'd1 || pw(r, 7) !== 16'd1024 || pw(r, 9) !== 16'd10,
            "one frame of 1024 data bytes and 10 command bytes was not what was counted");
        chk(pw(r, 11) !== 16'd0 || pw(r, 13) !== 16'd0 || pw(r, 15) !== 16'd0 || pw(r, 17) !== 16'd0,
            "a clean display bus reported an unknown command, a bit error, an overrun or a DC change");
        chk(pw(r, 19) !== 16'd0, "a frame was counted as dropped");

        // DISPLAY_RESET zeroes the counts and the model, not the memory.
        rec1(8'h06, 8'h00);
        rec0(8'h0A);
        repeat (40) @(posedge clk);
        r = nrec; rec0(8'h09); wait_rec(r + 1, 2000);
        chk(pb(r, 0) !== 8'h00 || pw(r, 5) !== 16'd0 || pw(r, 7) !== 16'd0 || pw(r, 9) !== 16'd0,
            "DISPLAY_RESET did not zero the display model and its counts");
        r = nrec; rec0(8'h05); wait_rec(r + 8, 20000);
        bad = 0;
        for (i = 0; i < 8; i = i + 1) begin
            if (rtype[r + i] !== 8'h85 || pb(r + i, 0) !== 8'd2 || pb(r + i, 2) !== 8'b0000_0001) bad = bad + 1;
            for (c = 0; c < 128; c = c + 1)
                if (pb(r + i, 5 + c) !== pix(i * 128 + c)) bad = bad + 1;
        end
        chk(bad != 0, "the display memory did not keep its frame across DISPLAY_RESET");

        // ============ the monitor and the buttons ============
        // Since the LINES at the start: the display bus's clock and select
        // have moved far more than 255 times, the contact as often as this
        // bench counted, DC once (commands, then data), LEFT once (the press
        // below) and RIGHT once (its pull-up came up with the card).
        repeat (3) begin
            @(negedge clk); spare[2] = ~spare[2];
            repeat (4) @(negedge clk);
        end
        @(negedge clk); spare[5] = 1'b1;
        repeat (4) @(negedge clk);
        buttons(8'h01, 16'd0);
        repeat (6) @(posedge clk);
        chk(!press_left || press_right, "BUTTONS 01 did not press LEFT alone");
        r = nrec; rec0(8'h08); wait_rec(r + 1, 2000);
        chk(pb(r, 1) !== 8'b0011_1111, "LINES does not show the card running and LEFT driven");
        chk(pb(r, 2) !== 8'b0111_1001, "LINES levels: I/O, DC, CS, LEFT and RIGHT should read high");
        chk(pb(r, 3) !== 8'b0010_0111, "LINES spare levels are not the two ganged pads, spare 2 and spare 5");
        chk(io_edges < 100 || io_edges > 254, "this bench's own count of the contact's edges is not one a count of eight bits can be held to");
        chk(pb(r, 4) !== io_edges[7:0], "the contact's edge count is not the number of edges it made");
        chk(pb(r, 5) !== 8'hFF || pb(r, 8) !== 8'hFF, "SCLK and CS did not saturate their edge counts");
        chk(pb(r, 6) === 8'h00, "MOSI was never seen to move");
        chk(pb(r, 7) !== 8'd1, "DC did not move exactly once, from commands to data");
        chk(pb(r, 9) !== 8'd1 || pb(r, 10) !== 8'd1, "LEFT and RIGHT did not each move once");
        chk(pb(r, 11) !== 8'd1 || pb(r, 12) !== 8'd1 || pb(r, 13) !== 8'd3 || pb(r, 14) !== 8'd0
            || pb(r, 15) !== 8'd0 || pb(r, 16) !== 8'd1,
            "the spare pads' edge counts are out of place (the two ganged ones rose once, with VCC)");
        chk(pb(r, 28) !== 8'h03, "LINES does not report the gang");
        chk(pw(r, 17) !== 16'd24 || pw(r, 19) !== 16'd23 || pw(r, 21) !== 16'd0 || pw(r, 23) !== 16'd0,
            "24 characters in, 23 out, no parity error and none lost was not what was counted");
        chk(pb(r, 27) !== 8'd1, "the card was not powered exactly once");
        // It cannot be changed under a card that is powered.
        r = nrec; rec1(8'h0B, 8'h00); wait_rec(r + 1, 2000);
        chk(rtype[r] !== 8'h84 || pb(r, 0) !== 8'h01, "a VCC_GANG with the card on did not answer ERROR 01");
        chk(vcc_gang !== 6'b000011, "the gang was changed under a powered card");
        // The read zeroed the counts.
        r = nrec; rec0(8'h08); wait_rec(r + 1, 2000);
        chk(pb(r, 4) !== 8'd0 || pb(r, 5) !== 8'd0 || pb(r, 9) !== 8'd0 || pb(r, 13) !== 8'd0,
            "a second LINES still shows the first one's edges");

        // RIGHT for two milliseconds, with LEFT let go by the same record.
        held = 0; count_en = 1'b1;
        buttons(8'h02, 16'd2);
        repeat (2) @(posedge clk);
        chk(press_left, "BUTTONS 02 did not release LEFT");
        repeat (4 * MS_CYCLES) @(posedge clk);
        count_en = 1'b0;
        chk(held != 2 * MS_CYCLES, "a press of 2 ms was not held for 2 ms");

        // ============ deactivation with a button held ============
        buttons(8'h03, 16'd0);
        repeat (6) @(posedge clk);
        chk(!press_left || !press_right, "BUTTONS 03 did not press both");
        dtr = 1'b0;
        c = 0;
        while (card_vcc && c < 2000) begin @(posedge clk); c = c + 1; end
        chk(card_vcc, "dropping DTR did not take VCC down");
        repeat (10) @(posedge clk);
        r = nrec; rec0(8'h08); wait_rec(r + 1, 2000);
        chk(pb(r, 1) !== 8'h00, "LINES says something is still on after deactivation");
        // Since the LINES before the timed press: LEFT let go, pressed, let go
        // (3); RIGHT pressed, let go, pressed, let go, then down with its
        // supply (5); the contact not moved at all, because this end lets go
        // of it on the way down as at every other time.
        chk(pb(r, 9) !== 8'd3 || pb(r, 10) !== 8'd5,
            "LEFT did not move three times and RIGHT five across the presses and the power-down");
        chk(pb(r, 4) !== 8'd0, "the contact moved at deactivation: this end pulled it low");
        chk(pb(r, 2) !== 8'b0001_1001, "with the card off again only DC, CS and the released contact should read high");
        chk(pb(r, 3) !== 8'b0010_0100 || pb(r, 11) !== 8'd1 || pb(r, 12) !== 8'd1,
            "the two ganged pads did not fall once, with VCC");
        chk(pb(r, 28) !== 8'h03, "the gang did not outlast the power cycle it was asked for");

        // ============ the edge trace of that activation ============
        // It filled long before the end: CS alone moved more than 256 times.
        // What is held to is its start, which is the order of the activation:
        // VCC, then the card clock, then RST, each at a later time than the
        // one before.
        r = nrec; rec1(8'h0C, 8'h00); wait_rec(r + 1, 4000);
        chk(rtype[r] !== 8'h8C || rlen[r] !== 132 || pb(r, 0) !== 8'h01 || pb(r, 1) !== 8'h00,
            "TRACE is not an 0x8C of 132 bytes carrying its version and page 0");
        chk(pw(r, 2) !== 16'd256, "the trace of a whole session did not fill");
        chk((pb(r, 4) & 8'b1001_1010) !== 8'b0001_0000 || {pb(r, 5), pw(r, 6)} !== 24'd0,
            "the trace does not begin at time 0 with VCC up and the clock, RST and this end's drive all off");
        bad = 0; c = 0;                 // c: 0 nothing yet, 1 the clock seen, 2 RST seen after it
        for (i = 1; i < 32; i = i + 1) begin
            if ({pb(r, 5 + 4 * i), pw(r, 6 + 4 * i)} < {pb(r, 1 + 4 * i), pw(r, 2 + 4 * i)}) bad = bad + 1;
            if (c == 0 && pb(r, 4 + 4 * i) & 8'h08) bad = bad + 1;     // RST before the clock
            if (c == 0 && pb(r, 4 + 4 * i) & 8'h80) c = 1;
            if (c == 1 && pb(r, 4 + 4 * i) & 8'h08) c = 2;
        end
        chk(bad != 0, "the trace's times run backwards, or it shows RST released before the clock ran");
        chk(c != 2, "the trace's first page does not show the clock starting and then RST released");

        chk(frame_errors != 0, "a record's commit was not on its last byte and only there");
        if (errors == 0)
            $display("PASS: the card path, the flash answer, a drawn frame, the monitor, the trace, both buttons, the gang and the power order all hold");
        $finish;
    end
endmodule
