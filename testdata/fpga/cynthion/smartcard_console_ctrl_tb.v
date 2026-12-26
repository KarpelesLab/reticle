// Drives the console's vendor pipe as `smartcard_console.v` wires it:
// `vendor_split` in front of the unmodified `mcu_ctrl` and the new
// `console_ctrl`, with a modelled image, a modelled display memory and a
// bulk-IN sink that paces like packets in flight. Prints one PASS line, or one
// FAIL line per fault.
//
// WHAT THIS WOULD CATCH and WHAT IT WOULD NOT
//   The sink frames what it receives by each record's own length and checks
//   that the commit rides on a record's last byte and on no other, so a notice
//   let into the middle of a page, a page of the wrong length or a record cut
//   short is caught whatever the bytes are. It catches `mcu_ctrl` behaving
//   differently behind the split (the CRC is the value Python's zlib.crc32
//   gives, as in `smartcard_mcu_ctrl_tb.v`), a LINES or DISPLAY_STATUS field
//   out of place (every field is given a different value), a page sent from
//   the live memory rather than the copy (the memory is rewritten while the
//   pages go out), a press that outlives its time, the card, or a bus reset,
//   a VCC_GANG taken while VCC is on or dropped while it is, and anything of
//   an old session coming out after a bus reset.
//   It drives byte streams, so it does NOT exercise `usb_bulk_ep`'s packets or
//   enumeration, and the display memory here is a model: that the real
//   `ssd1306_slave` and SPI receiver feed this block is
//   `smartcard_console_tb.v`'s to show.
`timescale 1ns / 1ps
module smartcard_console_ctrl_tb;
    localparam integer MS_CYCLES = 20;

    reg clk = 1'b0;
    always #8 clk = ~clk;
    reg rst_n = 1'b0;
    reg usb_reset = 1'b0;
    reg running = 1'b0;

    reg  [7:0] vout_data = 8'd0;
    reg        vout_valid = 1'b0;
    wire       vout_ready;
    wire [7:0] vin_data;
    wire       vin_valid, vin_commit;

    wire [7:0] a_out_data; wire a_out_valid;
    wire [7:0] a_in_data;  wire a_in_valid, a_in_ready, a_in_commit;
    wire [7:0] b_out_data; wire b_out_valid;
    wire [7:0] b_in_data;  wire b_in_valid, b_in_ready, b_in_commit;

    // ---- the sink: one record at a time, framed by its own length ----
    reg  [7:0] cur [0:255];
    integer    curn = 0;
    reg  [7:0] rtype [0:63];
    integer    rlen [0:63];
    reg  [7:0] rpay [0:16383];     // 64 records of up to 256 bytes
    integer    nrec = 0;
    integer    frame_errors = 0;
    integer    gap = 0;            // clocks the sink is not ready after a byte
    reg [7:0]  pace = 8'd0;
    wire       vin_ready = (pace == 8'd0);
    integer    k;
    always @(posedge clk) begin
        if (vin_valid && vin_ready) begin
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
            pace <= gap[7:0];
        end else if (pace != 8'd0) begin
            pace <= pace - 8'd1;
        end
    end

    function [7:0] pb; input integer r; input integer i;
        pb = rpay[r * 256 + i];
    endfunction
    function [15:0] pw; input integer r; input integer i;
        pw = {rpay[r * 256 + i], rpay[r * 256 + i + 1]};
    endfunction
    function [31:0] pd; input integer r; input integer i;
        pd = {rpay[r * 256 + i], rpay[r * 256 + i + 1], rpay[r * 256 + i + 2], rpay[r * 256 + i + 3]};
    endfunction

    // ---- the modelled 32 KB image, as smartcard_mcu_ctrl_tb.v has it ----
    wire        img_wr;
    wire [14:0] img_wr_addr;
    wire [7:0]  img_wr_data;
    wire [14:0] crc_rd_addr;
    reg  [7:0]  mem [0:32767];
    always @(posedge clk) if (img_wr) mem[img_wr_addr] <= img_wr_data;
    reg  [7:0]  crc_rd_q;
    always @(posedge clk) crc_rd_q <= mem[crc_rd_addr];

    reg        trig_stb = 1'b0, answered_stb = 1'b0;
    reg [79:0] notice = 80'd0;
    reg        notice_stb = 1'b0;
    wire       enabled, loaded;

    // ---- the modelled display memory: a registered read, one clock ----
    wire [9:0] fb_rd_addr;
    reg  [7:0] fb [0:1023];
    reg  [7:0] fb_q;
    always @(posedge clk) fb_q <= fb[fb_rd_addr];
    reg        frame_done = 1'b0, fb_write = 1'b0;

    // ---- what LINES and DISPLAY_STATUS are given, every field different ----
    reg  [3:0]   seq_low = 4'b0101;            // io_on, rst, clock, vcc
    reg          io_drive = 1'b0;              // the UART pulling the contact low
    wire         core_reset, full_reset, off_hold;
    integer      cresets = 0, fresets = 0;
    always @(posedge clk) if (core_reset) cresets = cresets + 1;
    always @(posedge clk) if (full_reset) fresets = fresets + 1;
    reg  [7:0]   tr_want;                      // the levels the trace should hold
    integer      tr_t;
    reg  [12:0]  line_level = 13'b1_0110_1001_1010;
    reg  [103:0] line_edges;
    reg  [15:0]  frames = 16'h0A0B;
    wire         lines_clear, disp_clear;
    wire         press_left, press_right;
    wire [5:0]   vcc_gang;
    integer      clears = 0, dclears = 0;
    always @(posedge clk) begin
        if (lines_clear) clears  = clears + 1;
        if (disp_clear)  dclears = dclears + 1;
    end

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

    mcu_ctrl a (
        .clk(clk), .rst_n(rst_n), .usb_reset(usb_reset), .running(running),
        .vout_data(a_out_data), .vout_valid(a_out_valid), .vout_ready(),
        .vin_data(a_in_data), .vin_valid(a_in_valid), .vin_ready(a_in_ready),
        .vin_commit(a_in_commit),
        .img_wr(img_wr), .img_wr_addr(img_wr_addr), .img_wr_data(img_wr_data),
        .crc_rd_addr(crc_rd_addr), .crc_rd_data(crc_rd_q), .resp_busy(1'b0),
        .enabled(enabled), .loaded(loaded),
        .trig_stb(trig_stb), .answered_stb(answered_stb), .notice(notice), .notice_stb(notice_stb)
    );

    console_ctrl #(.MS_CYCLES(MS_CYCLES)) b (
        .clk(clk), .rst_n(rst_n), .usb_reset(usb_reset), .running(running),
        .out_data(b_out_data), .out_valid(b_out_valid),
        .in_data(b_in_data), .in_valid(b_in_valid), .in_ready(b_in_ready),
        .in_commit(b_in_commit),
        .press_left(press_left), .press_right(press_right),
        .vcc_gang(vcc_gang),
        .seq_state({running, seq_low}),
        .line_level(line_level), .line_edges(line_edges), .lines_clear(lines_clear),
        .rx_chars(16'h1122), .tx_chars(16'h3344), .parity_errors(16'h5566),
        .rx_lost(16'h7788), .etu_div(16'h0B9A), .activations(8'hC3),
        .io_drive(io_drive), .core_reset(core_reset), .full_reset(full_reset), .off_hold(off_hold),
        .disp_clear(disp_clear),
        .display_on(1'b1), .inverse(1'b0), .all_on(1'b1), .charge_pump(1'b0),
        .seg_remap(1'b1), .com_reverse(1'b0),
        .contrast(8'hCF), .col_ptr(8'h7E), .page_ptr(8'h05),
        .addr_mode(2'b10), .pending_args(2'b01),
        .frames(frames), .data_bytes(16'h0C0D), .cmd_bytes(16'h0E0F),
        .unknown_cmds(16'h1011), .bit_errors(16'h1213), .overruns(16'h1415),
        .dc_changes(16'h1617),
        .fb_rd_addr(fb_rd_addr), .fb_rd_data(fb_q),
        .frame_done(frame_done), .fb_write(fb_write)
    );

    integer errors = 0;
    task chk(input bad, input [8*88-1:0] what);
        if (bad) begin $display("FAIL: %0s", what); errors = errors + 1; end
    endtask

    // In every clock: a press is never driven into a card that is not
    // running, and the gang never changes while VCC is on.
    reg [5:0] gang_was = 6'd0;
    reg       vcc_was = 1'b0;
    always @(posedge clk) begin
        if (rst_n && !running && (press_left || press_right)) begin
            $display("FAIL: a button line is driven while the card is not running at %0t", $time);
            errors = errors + 1;
        end
        if (rst_n && seq_low[0] && vcc_was && vcc_gang !== gang_was) begin
            $display("FAIL: the VCC gang changed while VCC was on at %0t", $time);
            errors = errors + 1;
        end
        gang_was = vcc_gang;
        vcc_was  = seq_low[0];
    end

    task vb(input [7:0] d);
        begin
            @(negedge clk); vout_data = d; vout_valid = 1'b1;
            @(negedge clk); vout_valid = 1'b0;
        end
    endtask
    task rec0(input [7:0] t);                       // an empty record
        begin vb(t); vb(8'h00); vb(8'h00); end
    endtask
    task rec1(input [7:0] t, input [7:0] p);
        begin vb(t); vb(8'h00); vb(8'h01); vb(p); end
    endtask
    task buttons(input [7:0] state, input [15:0] ms);
        begin vb(8'h07); vb(8'h00); vb(8'h03); vb(state); vb(ms[15:8]); vb(ms[7:0]); end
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
    // Nothing more may arrive: the pipe stays quiet for `c` clocks.
    task quiet(input integer n, input integer c, input [8*88-1:0] what);
        begin
            repeat (c) @(posedge clk);
            chk(nrec != n || curn != 0, what);
        end
    endtask

    // The eight pages of one copy, records `first` to `first + 7`: each of the
    // right shape, all of one copy, in order, and carrying `pattern`.
    function [7:0] pat; input integer sel; input integer addr;
        reg [31:0] v;
        begin
            v   = (sel == 0) ? (addr * 7 + 3) : (addr * 13 + 101 + (addr >> 8));
            pat = v[7:0];
        end
    endfunction
    task check_frame(input integer first, input integer sel, input [7:0] want_seq,
                     input [7:0] want_flags, input [15:0] want_frames);
        integer pg, i, bad;
        begin
            bad = 0;
            for (pg = 0; pg < 8; pg = pg + 1) begin
                if (rtype[first + pg] !== 8'h85)      bad = bad + 1;
                if (rlen[first + pg] !== 133)         bad = bad + 1;
                if (pb(first + pg, 0) !== want_seq)   bad = bad + 1;
                if (pb(first + pg, 1) !== pg[7:0])    bad = bad + 1;
                if (pb(first + pg, 2) !== want_flags) bad = bad + 1;
                if (pw(first + pg, 3) !== want_frames) bad = bad + 1;
                for (i = 0; i < 128; i = i + 1)
                    if (pb(first + pg, 5 + i) !== pat(sel, pg * 128 + i)) bad = bad + 1;
            end
            if (bad != 0) begin
                $display("FAIL: the frame from record %0d has %0d field(s) or byte(s) wrong", first, bad);
                errors = errors + 1;
            end
        end
    endtask

    // How long LEFT is driven, counted in the middle of each clock.
    reg     count_en = 1'b0;
    integer held = 0;
    always @(negedge clk) if (count_en && press_left) held = held + 1;

    integer i, m, n0, r;
    initial begin
        for (i = 0; i < 32768; i = i + 1) mem[i] = 8'hFF;
        for (i = 0; i < 1024; i = i + 1) fb[i] = pat(0, i);
        for (i = 0; i < 13; i = i + 1) line_edges[i*8 +: 8] = 8'h20 + i[7:0];

        repeat (4) @(posedge clk);
        rst_n = 1'b1;
        repeat (4) @(posedge clk);

        // ============ `mcu_ctrl` behind the split is `mcu_ctrl` ============
        // LOAD 8 bytes 00..07 at offset 0, ENABLE, STATUS, CRC: the values
        // `smartcard_mcu_ctrl_tb.v` asserts of the block on its own.
        vb(8'h01); vb(8'h00); vb(8'h0A); vb(8'h00); vb(8'h00);
        for (i = 0; i < 8; i = i + 1) vb(i[7:0]);
        repeat (4) @(posedge clk);
        chk(!loaded, "LOAD through the split did not set loaded");
        for (i = 0; i < 8; i = i + 1)
            chk(mem[i] !== i[7:0], "LOAD through the split wrote the wrong image byte");
        rec1(8'h02, 8'h01);
        repeat (4) @(posedge clk);
        chk(!enabled, "ENABLE through the split did not enable");
        rec0(8'h03);
        wait_rec(1, 2000);
        chk(rtype[0] !== 8'h82 || rlen[0] !== 10, "STATUS through the split is not an 0x82 of 10 bytes");
        chk(pb(0, 0) !== 8'd1 || pb(0, 1) !== 8'd1, "STATUS through the split has the flags wrong");
        rec0(8'h04);
        wait_rec(2, 200000);
        chk(rtype[1] !== 8'h83 || pd(1, 0) !== 32'h3811_4b10, "the CRC through the split is wrong");

        // ============ a record nobody knows ============
        rec0(8'h7F);
        wait_rec(3, 2000);
        chk(rtype[2] !== 8'h84 || rlen[2] !== 1 || pb(2, 0) !== 8'h02,
            "an unknown empty record did not answer ERROR 02");
        // With a payload, whose bytes look like records: one error, and the
        // stream is still in step for what follows.
        vb(8'h7E); vb(8'h00); vb(8'h03); vb(8'h08); vb(8'h00); vb(8'h00);
        wait_rec(4, 2000);
        chk(rtype[3] !== 8'h84 || pb(3, 0) !== 8'h02, "an unknown record with a payload did not answer ERROR 02");
        // A known type of the wrong length.
        rec1(8'h08, 8'h00);
        wait_rec(5, 2000);
        chk(rtype[4] !== 8'h84 || pb(4, 0) !== 8'h02, "a LINES_REQ with a payload did not answer ERROR 02");
        quiet(5, 200, "something besides the three errors was sent");
        chk(clears != 0, "a refused record zeroed the edge counts");

        // ============ LINES ============
        rec0(8'h08);
        wait_rec(6, 2000);
        chk(rtype[5] !== 8'h88 || rlen[5] !== 29, "LINES is not an 0x88 of 29 bytes");
        chk(pb(5, 0) !== 8'h01, "LINES byte 0 is not the layout version");
        chk(pb(5, 1) !== 8'b0000_0101, "LINES byte 1 is not the sequencer's state with nothing driven");
        chk(pb(5, 2) !== 8'b0001_1010, "LINES byte 2 is not the seven line levels");
        chk(pb(5, 3) !== 8'b0010_1101, "LINES byte 3 is not the six spare levels");
        for (i = 0; i < 13; i = i + 1)
            chk(pb(5, 4 + i) !== 8'h20 + i[7:0], "a LINES edge count is out of place");
        chk(pw(5, 17) !== 16'h1122, "LINES received-character count out of place");
        chk(pw(5, 19) !== 16'h3344, "LINES sent-character count out of place");
        chk(pw(5, 21) !== 16'h5566, "LINES parity-error count out of place");
        chk(pw(5, 23) !== 16'h7788, "LINES lost-character count out of place");
        chk(pw(5, 25) !== 16'h0B9A, "LINES bit time out of place");
        chk(pb(5, 27) !== 8'hC3, "LINES activation count out of place");
        chk(pb(5, 28) !== 8'h00, "LINES says a spare pad is ganged before anybody asked");
        chk(clears != 1, "LINES did not zero the edge counts exactly once");

        // ============ DISPLAY_STATUS ============
        rec0(8'h09);
        wait_rec(7, 2000);
        chk(rtype[6] !== 8'h89 || rlen[6] !== 21, "DISPLAY_STATUS is not an 0x89 of 21 bytes");
        chk(pb(6, 0) !== 8'b1010_1000, "DISPLAY_STATUS flags wrong");
        chk(pb(6, 1) !== 8'hCF || pb(6, 2) !== 8'h7E || pb(6, 3) !== 8'h05,
            "DISPLAY_STATUS contrast, column or page out of place");
        chk(pb(6, 4) !== 8'b0000_1001, "DISPLAY_STATUS mode and pending arguments wrong");
        chk(pw(6, 5) !== 16'h0A0B || pw(6, 7) !== 16'h0C0D || pw(6, 9) !== 16'h0E0F,
            "DISPLAY_STATUS frames, data bytes or command bytes out of place");
        chk(pw(6, 11) !== 16'h1011 || pw(6, 13) !== 16'h1213 || pw(6, 15) !== 16'h1415,
            "DISPLAY_STATUS unknown commands, bit errors or overruns out of place");
        chk(pw(6, 17) !== 16'h1617 || pw(6, 19) !== 16'h0000,
            "DISPLAY_STATUS DC changes or dropped frames out of place");

        // ============ buttons ============
        // Off: a press is refused and nothing is driven.
        buttons(8'h03, 16'd0);
        wait_rec(8, 2000);
        chk(rtype[7] !== 8'h84 || pb(7, 0) !== 8'h03, "a press with the card off did not answer ERROR 03");
        chk(press_left || press_right, "a press with the card off drove a line");
        // A release with the card off is not an error.
        buttons(8'h00, 16'd0);
        quiet(8, 100, "a release with the card off answered something");

        running = 1'b1;
        repeat (4) @(posedge clk);
        chk(press_left || press_right, "the refused press took effect when the card started");
        buttons(8'h01, 16'd0); repeat (2) @(posedge clk);
        chk(!press_left || press_right, "BUTTONS 01 did not press LEFT alone");
        repeat (5 * MS_CYCLES) @(posedge clk);
        chk(!press_left, "a hold with no time was released by itself");
        buttons(8'h02, 16'd0); repeat (2) @(posedge clk);
        chk(press_left || !press_right, "BUTTONS 02 did not press RIGHT alone");
        buttons(8'h03, 16'd0); repeat (2) @(posedge clk);
        chk(!press_left || !press_right, "BUTTONS 03 did not press both");
        rec0(8'h08);
        wait_rec(9, 2000);
        chk(pb(8, 1) !== 8'b0111_0101, "LINES does not say both lines are driven");
        buttons(8'h00, 16'd0); repeat (2) @(posedge clk);
        chk(press_left || press_right, "BUTTONS 00 did not release both");

        // Timed: three milliseconds is exactly 3 * MS_CYCLES clocks.
        held = 0; count_en = 1'b1;
        buttons(8'h01, 16'd3);
        repeat (6 * MS_CYCLES) @(posedge clk);
        count_en = 1'b0;
        chk(held != 3 * MS_CYCLES, "a press of 3 ms was not held for 3 ms");
        chk(press_left, "a timed press was not released");

        // The card stopping releases a hold, and it does not come back.
        buttons(8'h03, 16'd0); repeat (2) @(posedge clk);
        running = 1'b0; @(posedge clk); @(negedge clk);
        chk(press_left || press_right, "a hold outlived the card");
        running = 1'b1; repeat (4) @(posedge clk);
        chk(press_left || press_right, "a hold came back with the card");
        quiet(9, 50, "the button checks left an unexpected record");

        // ============ a frame on request ============
        frames = 16'h0001;
        rec0(8'h05);
        wait_rec(17, 20000);
        check_frame(9, 0, 8'd1, 8'b1010_1001, 16'h0001);

        // ============ a frame after each one the device completes ============
        rec1(8'h06, 8'h01);
        repeat (4) @(posedge clk);
        frames = 16'h0002;
        @(negedge clk); frame_done = 1'b1; @(negedge clk); frame_done = 1'b0;
        wait_rec(25, 20000);
        check_frame(17, 0, 8'd2, 8'b1010_1000, 16'h0002);

        // ============ sent from the copy, not from the memory ============
        // The device redraws once the copy is made, while a slow host is
        // still being sent the pages; a second frame that completes meanwhile
        // is counted and not sent; and one of `mcu_ctrl`'s notices gets out
        // between two pages rather than after all eight.
        repeat (8) @(posedge clk);                   // the last page has left the copy
        gap = 6;
        frames = 16'h0003;
        @(negedge clk); frame_done = 1'b1; @(negedge clk); frame_done = 1'b0;
        repeat (1100) @(posedge clk);                // the copy is 1024 clocks
        for (i = 0; i < 1024; i = i + 1) fb[i] = pat(1, i);
        @(negedge clk); frame_done = 1'b1; @(negedge clk); frame_done = 1'b0;
        notice = {32'h0000_1234, 16'h0010, 32'h0000_0064};
        @(negedge clk); notice_stb = 1'b1; @(negedge clk); notice_stb = 1'b0;
        wait_rec(34, 60000);
        gap = 0;
        // Nine records: eight pages and the notice, which is not the last.
        n0 = -1;
        for (i = 25; i < 34; i = i + 1) if (rtype[i] === 8'h81) n0 = i;
        chk(n0 < 25 || n0 >= 33, "the notice was not sent between two pages of the frame");
        if (n0 >= 25 && n0 < 33) begin
            chk(rlen[n0] !== 10 || pd(n0, 0) !== 32'h0000_1234 || pw(n0, 4) !== 16'h0010
                || pd(n0, 6) !== 32'h0000_0064, "the notice sent between two pages is not whole");
            // Close the gap the notice left, so the pages are consecutive.
            for (i = n0; i < 33; i = i + 1) begin
                rtype[i] = rtype[i + 1];
                rlen[i]  = rlen[i + 1];
                for (m = 0; m < 256; m = m + 1) rpay[i * 256 + m] = rpay[(i + 1) * 256 + m];
            end
            check_frame(25, 0, 8'd3, 8'b1010_1000, 16'h0003);
        end
        quiet(34, 3000, "the frame that completed during a send was sent anyway");
        rec0(8'h09);
        wait_rec(35, 2000);
        chk(pw(34, 19) !== 16'd1, "the frame that could not be sent was not counted as dropped");
        chk(pb(34, 0) !== 8'b1010_1010, "DISPLAY_STATUS does not say DISPLAY_AUTO is on and no copy is in flight");

        // ============ the device draws while the copy is being made ============
        repeat (8) @(posedge clk);
        @(negedge clk); frame_done = 1'b1; @(negedge clk); frame_done = 1'b0;
        repeat (100) @(posedge clk);
        @(negedge clk); fb_write = 1'b1; @(negedge clk); fb_write = 1'b0;
        wait_rec(43, 20000);
        chk(pb(35, 2) !== 8'b1010_1010 || pb(42, 2) !== 8'b1010_1010,
            "a write during the copy is not flagged in the pages");
        chk(pb(35, 0) !== 8'd4, "the copy count did not go to 4");

        // ============ DISPLAY_RESET ============
        rec0(8'h0A);
        repeat (4) @(posedge clk);
        chk(dclears != 1, "DISPLAY_RESET did not pulse the display's clear exactly once");
        rec0(8'h09);
        wait_rec(44, 2000);
        chk(pw(43, 19) !== 16'd0, "DISPLAY_RESET did not zero the dropped-frame count");

        // ============ more pads on VCC ============
        // Refused while VCC is on, whatever it asks for.
        r = nrec; rec1(8'h0B, 8'h05); wait_rec(r + 1, 2000);
        chk(rtype[r] !== 8'h84 || pb(r, 0) !== 8'h01, "a VCC_GANG with VCC on did not answer ERROR 01");
        chk(vcc_gang !== 6'd0, "a VCC_GANG with VCC on was taken");
        // Taken while it is off, and reported.
        seq_low[0] = 1'b0;
        rec1(8'h0B, 8'h05); repeat (3) @(posedge clk);
        chk(vcc_gang !== 6'b000101, "VCC_GANG 05 did not gang spare pads 0 and 2");
        r = nrec; rec0(8'h08); wait_rec(r + 1, 2000);
        chk(pb(r, 28) !== 8'h05, "LINES does not report the gang");
        // A pad there is not: refused, and nothing changes.
        r = nrec; rec1(8'h0B, 8'h45); wait_rec(r + 1, 2000);
        chk(rtype[r] !== 8'h84 || pb(r, 0) !== 8'h02, "a VCC_GANG naming a seventh pad did not answer ERROR 02");
        chk(vcc_gang !== 6'b000101, "a refused VCC_GANG changed the gang");
        // And with VCC on it cannot be taken away either.
        seq_low[0] = 1'b1;
        r = nrec; rec1(8'h0B, 8'h00); wait_rec(r + 1, 2000);
        chk(rtype[r] !== 8'h84 || pb(r, 0) !== 8'h01, "a VCC_GANG 00 with VCC on did not answer ERROR 01");
        chk(vcc_gang !== 6'b000101, "the gang was taken off a supply that was up");

        // ============ the edge trace ============
        // VCC rose four lines up, which armed it: entry 0 is the levels then,
        // at time 0. Three changes at known distances are entries 1 to 3, and
        // two more only two clocks apart are entry 4 and, late because entry 4
        // was still being written, entry 5 -- one entry for both lines' state.
        tr_want = {seq_low[1], line_level[5], line_level[6], seq_low[0],
                   seq_low[2], line_level[4], io_drive, line_level[0]};
        @(negedge clk); line_level[0] = ~line_level[0];
        repeat (10) @(negedge clk); io_drive = 1'b1;
        repeat (7) @(negedge clk);  line_level[4] = ~line_level[4];
        repeat (20) @(negedge clk); seq_low[2] = ~seq_low[2];
        repeat (2) @(negedge clk);  line_level[6] = ~line_level[6];
        repeat (10) @(negedge clk);
        r = nrec; rec1(8'h0C, 8'h00); wait_rec(r + 1, 4000);
        chk(rtype[r] !== 8'h8C || rlen[r] !== 132, "TRACE is not an 0x8C of 132 bytes");
        chk(pb(r, 0) !== 8'h01 || pb(r, 1) !== 8'h00, "TRACE does not carry its version and the page asked for");
        chk(pw(r, 2) !== 16'd6, "the trace does not hold six entries: the state as VCC rose, and five changes");
        chk(pb(r, 4) !== tr_want || {pb(r, 5), pw(r, 6)} !== 24'd0,
            "entry 0 is not the levels as VCC rose, at time 0");
        chk(pb(r, 8) !== (tr_want ^ 8'h01), "entry 1 is not the contact moving");
        chk(pb(r, 12) !== (tr_want ^ 8'h03), "entry 2 is not the UART taking the contact low");
        chk(pb(r, 16) !== (tr_want ^ 8'h07), "entry 3 is not CS moving");
        chk(pb(r, 20) !== (tr_want ^ 8'h0F), "entry 4 is not RST moving");
        chk(pb(r, 24) !== (tr_want ^ 8'h2F), "entry 5 is not RIGHT moving");
        tr_t = {pb(r, 9), pw(r, 10)};
        chk({pb(r, 13), pw(r, 14)} !== tr_t + 10, "entry 2 is not ten clocks after entry 1");
        chk({pb(r, 17), pw(r, 18)} !== tr_t + 17, "entry 3 is not seven clocks after entry 2");
        chk({pb(r, 21), pw(r, 22)} !== tr_t + 37, "entry 4 is not twenty clocks after entry 3");
        chk({pb(r, 25), pw(r, 26)} !== tr_t + 42,
            "a change two clocks into an entry's write was not recorded as that write ended, five clocks after it began");
        // A page there is not is refused; the last one there is, is not.
        r = nrec; rec1(8'h0C, 8'h08); wait_rec(r + 1, 2000);
        chk(rtype[r] !== 8'h84 || pb(r, 0) !== 8'h02, "a TRACE_REQ for a ninth page did not answer ERROR 02");
        r = nrec; rec1(8'h0C, 8'h07); wait_rec(r + 1, 4000);
        chk(rtype[r] !== 8'h8C || rlen[r] !== 132 || pb(r, 1) !== 8'h07 || pw(r, 2) !== 16'd6,
            "TRACE page 7 is not page 7 of the same six entries");
        line_level[0] = ~line_level[0]; line_level[4] = ~line_level[4];
        line_level[6] = ~line_level[6]; seq_low[2] = ~seq_low[2]; io_drive = 1'b0;

        // ============ CORE_RESET ============
        // Refused under a powered card, and asked for once, for one clock,
        // when VCC is off. What it resets is the top level's business.
        r = nrec; rec0(8'h0D); wait_rec(r + 1, 2000);
        chk(rtype[r] !== 8'h84 || pb(r, 0) !== 8'h01, "a CORE_RESET with VCC on did not answer ERROR 01");
        chk(cresets != 0, "a CORE_RESET with VCC on was passed on");
        seq_low[0] = 1'b0;
        rec0(8'h0D);
        quiet(r + 1, 40, "a CORE_RESET that was taken was answered");
        chk(cresets != 1, "a CORE_RESET with VCC off was not passed on for exactly one clock");
        chk(fresets != 0, "a CORE_RESET was passed on as a FULL_RESET too");
        seq_low[0] = 1'b1;
        // FULL_RESET, the same two ways.
        r = nrec; rec0(8'h0E); wait_rec(r + 1, 2000);
        chk(rtype[r] !== 8'h84 || pb(r, 0) !== 8'h01, "a FULL_RESET with VCC on did not answer ERROR 01");
        chk(fresets != 0, "a FULL_RESET with VCC on was passed on");
        seq_low[0] = 1'b0;
        rec0(8'h0E);
        quiet(r + 1, 40, "a FULL_RESET that was taken was answered");
        chk(fresets != 1 || cresets != 1, "a FULL_RESET with VCC off was not passed on once, and alone");
        seq_low[0] = 1'b1;
        // OFF_HOLD: off at reset, refused with VCC on, taken with it off,
        // reported in LINES beside the gang, and 02 is not a value.
        chk(off_hold !== 1'b0, "OFF_HOLD is on before anybody asked");
        r = nrec; rec1(8'h0F, 8'h01); wait_rec(r + 1, 2000);
        chk(rtype[r] !== 8'h84 || pb(r, 0) !== 8'h01, "an OFF_HOLD with VCC on did not answer ERROR 01");
        chk(off_hold !== 1'b0, "an OFF_HOLD with VCC on was taken");
        seq_low[0] = 1'b0;
        rec1(8'h0F, 8'h01); repeat (3) @(posedge clk);
        chk(off_hold !== 1'b1, "OFF_HOLD 01 with VCC off was not taken");
        r = nrec; rec0(8'h08); wait_rec(r + 1, 2000);
        chk(pb(r, 28) !== 8'h45, "LINES does not report OFF_HOLD beside the gang");
        r = nrec; rec1(8'h0F, 8'h02); wait_rec(r + 1, 2000);
        chk(rtype[r] !== 8'h84 || pb(r, 0) !== 8'h02, "OFF_HOLD 02 did not answer ERROR 02");
        chk(off_hold !== 1'b1, "a refused OFF_HOLD changed it");
        rec1(8'h0F, 8'h00); repeat (3) @(posedge clk);
        chk(off_hold !== 1'b0, "OFF_HOLD 00 did not release the lines");
        seq_low[0] = 1'b1;

        // ============ a bus reset in the middle of a frame ============
        // The old session's pages stop, a hold is released, DISPLAY_AUTO is
        // off, and the next answer is the next thing on the pipe.
        buttons(8'h01, 16'd0);
        gap = 6;
        r = nrec; rec0(8'h05);
        wait_rec(r + 2, 20000);                       // two pages of eight
        @(negedge clk); usb_reset = 1'b1; @(negedge clk); usb_reset = 1'b0;
        @(posedge clk); @(negedge clk);
        chk(press_left, "a bus reset did not release a hold");
        // The gang is the new session's to ask for again, but it is not taken
        // off a supply that is up: it goes when VCC does.
        repeat (20) @(posedge clk);
        chk(vcc_gang !== 6'b000101, "a bus reset took the gang off a supply that was up");
        seq_low[0] = 1'b0; repeat (3) @(posedge clk);
        chk(vcc_gang !== 6'd0, "a bus reset did not withdraw the gang once VCC was off");
        seq_low[0] = 1'b1;
        n0 = nrec;
        nrec = 0; curn = 0;                           // the endpoint's own buffer is reset with the bus
        gap = 0;
        repeat (2000) @(posedge clk);
        chk(nrec != 0 || curn != 0, "pages of the old session came out after the bus reset");
        @(negedge clk); frame_done = 1'b1; @(negedge clk); frame_done = 1'b0;
        quiet(0, 3000, "DISPLAY_AUTO survived the bus reset");
        rec0(8'h03);
        wait_rec(1, 2000);
        chk(rtype[0] !== 8'h82 || rlen[0] !== 10, "`mcu_ctrl` could not answer after the bus reset");
        chk(pb(0, 0) !== 8'd0, "the bus reset did not clear the image's state");
        rec0(8'h08);
        wait_rec(2, 2000);
        chk(rtype[1] !== 8'h88 || rlen[1] !== 29, "`console_ctrl` could not answer after the bus reset");
        rec0(8'h05);
        wait_rec(10, 20000);
        check_frame(2, 1, 8'd6, 8'b1010_1001, 16'h0003);

        chk(frame_errors != 0, "a record's commit was not on its last byte and only there");
        if (errors == 0)
            $display("PASS: the old records are unchanged behind the split, and frames, buttons, the monitor, the trace, the gang and a bus reset all hold");
        $finish;
    end
endmodule
