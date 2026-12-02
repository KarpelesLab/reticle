// usb_hid_class — what a host does to a HID device once it is configured:
// find its interrupt IN endpoint, tell it what to send, and ask for a
// report every few milliseconds for as long as it is there.
//
// What it does
//   It stands on the pipe of `ip/usb/usb_host_ulpi`'s `usb_host_port` and
//   is everything about HID that is not a transaction. From `up` rising:
//
//     1.  **The configuration descriptor, read again**, through the pipe,
//         with `usb_hid_cfg` walking it for a HID interface and its
//         interrupt IN endpoint. The enumeration read it once already; it
//         is read again here because the pipe can read all of it where
//         the enumeration keeps to seven bits of length, and because one
//         way of reading a descriptor and checking the read is enough.
//     2.  **SET_PROTOCOL(boot)**, for a keyboard of the boot subclass and
//         only for one: `21h 0Bh`, wValue 0, wIndex the interface (HID
//         1.11 §7.2.6). After it the keyboard sends the eight bytes of
//         Appendix B.1 whatever its report descriptor says, which is why
//         that descriptor is then not read at all.
//     3.  **SET_IDLE(0)**: `21h 0Ah`, wValue 0 (§7.2.4) — "indefinite",
//         send a report when something changes and NAK otherwise. A device
//         that is not a keyboard need not implement it and says so with a
//         STALL, which is an answer and not a failure; the same goes for
//         step 2.
//     4.  **The report descriptor**, for anything not in boot protocol:
//         `81h 06h`, wValue `2200h`, wIndex the interface (§7.1.1), with
//         the length the HID descriptor gave, and `usb_hid_report` reading
//         it into a map.
//     5.  **One IN on the endpoint every `bInterval` frames**, counted in
//         this host's own frames and capped at `POLL_CAP`, since asking
//         more often than a device asked to be asked is allowed and only
//         gets a NAK. The toggle is kept here: "an interrupt endpoint is
//         initialized to the DATA0 PID by any configuration event" (USB
//         2.0 §8.5.4) and it turns over with every
//         report **accepted**, and a report that arrives with the toggle
//         of the one before it is that one again — the device did not hear
//         the acknowledgement — and is dropped (§8.6.4).
//
//   A report is assembled in a buffer of its own and copied to `report`
//   whole, so `report` is never half of one, and `report_strobe` is the
//   cycle it changed. `usb_hid_decode` turns it into buttons.
//
//   **What can go wrong, and what is done about each.**
//
//     a NAK                nothing has changed. That is what a device with
//                          nothing to say answers, most of the time.
//     a STALL              the endpoint is halted. CLEAR_FEATURE
//                          (ENDPOINT_HALT) — `02h 01h`, wValue 0, wIndex
//                          the endpoint with bit 7 set (USB 2.0 §9.4.1) —
//                          which also puts the toggle back to DATA0
//                          (§9.4.5), and then polling goes on.
//     nothing, `LOST_POLLS`
//     times running        the device has gone, or might as well have:
//                          `c_lost`, and `usb_host_port` goes round again.
//     a byte out of order
//     in a descriptor      a packet was broken and asked for again, and
//                          the parser has already eaten the broken one.
//                          The whole read is done again, `TRIES` times.
//     no HID interface     `unsupported`, and nothing more is sent until
//                          the device is unplugged.
//
//   And `up` falling, at any point, is the end of all of it: back to the
//   start, every button released.
//
// What it does not do
//   No output reports, so no keyboard LEDs and no rumble: the pipe has no
//   control transfer with an OUT data stage and this asks for no interrupt
//   OUT. No GET_REPORT. One interface of one device.
//
//   **Not XInput.** An Xbox-style controller is not a HID device: its
//   interface is class `FFh`, vendor specific, and it has no report
//   descriptor to read. `usb_hid_cfg` looks for class `03h`, does not find
//   it, and this reports `unsupported`. Many such pads have a switch or a
//   button chord that makes them a HID device instead, and that is the
//   form this can read.
module usb_hid_class #(
    // The width of a control read's length on the pipe: 9 to 15.
    parameter integer LEN_W = 10,
    // How much of a report is kept, in bytes: 8, 16 or 32. A power of
    // two, so that a position in it is a whole number of bits and no
    // register here is a bit wider than what it counts.
    parameter integer REPORT_BYTES = 8,
    // Put a boot keyboard in boot protocol and read it as buttons. Zero
    // treats a keyboard like any other HID device.
    parameter integer KEYBOARD = 1,
    // The most frames between two polls, whatever `bInterval` says: 1 to
    // 255.
    parameter integer POLL_CAP = 8,
    // How many polls in a row may end in a timeout before the device is
    // called lost: 1 to 15. Each is `usb_host_sie`'s own retries already.
    parameter integer LOST_POLLS = 3,
    // How many times a descriptor is read before giving up on it: 1 to 3.
    parameter integer TRIES = 3,
    // `usb_hid_decode`'s.
    parameter [3:0] MAP_A      = 4'd1,
    parameter [3:0] MAP_B      = 4'd2,
    parameter [3:0] MAP_X      = 4'd0,
    parameter [3:0] MAP_Y      = 4'd3,
    parameter [3:0] MAP_L      = 4'd4,
    parameter [3:0] MAP_R      = 4'd5,
    parameter [3:0] MAP_SELECT = 4'd8,
    parameter [3:0] MAP_START  = 4'd9,
    parameter [7:0] KEY_UP     = 8'h52,
    parameter [7:0] KEY_DOWN   = 8'h51,
    parameter [7:0] KEY_LEFT   = 8'h50,
    parameter [7:0] KEY_RIGHT  = 8'h4F,
    parameter [7:0] KEY_A      = 8'h1B,
    parameter [7:0] KEY_B      = 8'h1D,
    parameter [7:0] KEY_X      = 8'h16,
    parameter [7:0] KEY_Y      = 8'h04,
    parameter [7:0] KEY_L      = 8'h14,
    parameter [7:0] KEY_R      = 8'h1A,
    parameter [7:0] KEY_START  = 8'h28,
    parameter [7:0] KEY_SELECT = 8'h2B
) (
    input  wire        clk,
    input  wire        rst_n,

    // From `usb_host_port`: the device is configured, how long its
    // configuration descriptor is, and one pulse a frame.
    input  wire        up,
    input  wire [15:0] cfg_total,
    input  wire        sof_sent,

    // Its pipe.
    output wire        c_start,
    output wire [1:0]  c_kind,
    output wire [63:0] c_setup,
    output wire [3:0]  c_endp,
    output wire        c_lost,
    input  wire        c_busy,
    input  wire        c_done,
    input  wire [2:0]  c_status,
    input  wire [6:0]  c_rx_len,
    input  wire        c_rx_toggle,
    input  wire [7:0]  c_data,
    input  wire        c_valid,
    input  wire [LEN_W-1:0] c_index,

    // A HID device is being polled; it is a keyboard in boot protocol; its
    // report descriptor gave a map; the device has no HID interface.
    output wire        connected,
    output wire        keyboard,
    output wire        mapped,
    output wire        unsupported,

    // The last report, whole, zero beyond its own length.
    output wire [REPORT_BYTES*8-1:0] report,
    output wire [6:0]  report_len,
    output wire        report_strobe,

    output wire [15:0] btn,
    output wire [11:0] pad,
    output wire [31:0] sticks,
    output wire        stick_l_valid,
    output wire        stick_r_valid
);
    localparam integer NBITS = REPORT_BYTES * 8;
    localparam integer PW    = $clog2(NBITS);

    // What the pipe's `c_kind` selects.
    localparam [1:0] PK_NODATA = 2'd0;
    localparam [1:0] PK_READ   = 2'd1;
    localparam [1:0] PK_IN     = 2'd2;

    // What `c_status` says.
    localparam [2:0] ST_ACK   = 3'd0;
    localparam [2:0] ST_NAK   = 3'd1;
    localparam [2:0] ST_STALL = 3'd2;
    localparam [2:0] ST_DATA  = 3'd3;

    localparam [3:0] S_IDLE    = 4'd0;   // no device
    localparam [3:0] S_CFG     = 4'd1;   // the configuration descriptor
    localparam [3:0] S_PROTO   = 4'd2;   // SET_PROTOCOL(boot)
    localparam [3:0] S_SETIDLE = 4'd3;   // SET_IDLE(0)
    localparam [3:0] S_RDESC   = 4'd4;   // the report descriptor
    localparam [3:0] S_WAIT    = 4'd5;   // frames going by
    localparam [3:0] S_POLL    = 4'd6;   // one IN
    localparam [3:0] S_CLEAR   = 4'd7;   // CLEAR_FEATURE(ENDPOINT_HALT)
    localparam [3:0] S_NONE    = 4'd8;   // not a HID device
    localparam [3:0] S_LOST    = 4'd9;   // it stopped answering

    reg [3:0] s;
    // A transfer of state `s` has been asked for and not yet taken, and
    // one has been taken and not yet finished.
    reg       ask;
    reg       running;

    // Three counters that count to a parameter, each as wide as the
    // parameter makes it and no wider: a register with a bit nothing can
    // set is this repository's standing hazard, and `usb_host_enum`'s
    // header has what one cost.
    localparam integer TW = (TRIES > 1)      ? $clog2(TRIES)      : 1;
    localparam integer EW = (LOST_POLLS > 1) ? $clog2(LOST_POLLS) : 1;
    localparam integer FW = (POLL_CAP > 1)   ? $clog2(POLL_CAP)   : 1;

    reg [TW-1:0]     tries;
    reg [LEN_W-1:0]  expect;
    reg              dirty;
    reg              p_start;

    reg          kbd_q;
    reg          toggle;
    reg [EW-1:0] errs;
    reg [FW-1:0] frames;

    reg [NBITS-1:0] stage_q;
    reg [NBITS-1:0] report_q;
    reg [6:0]       len_q;
    reg             strobe_q;

    // ------------------------------------------------------------------
    // The two descriptors, as they are read.
    // ------------------------------------------------------------------
    wire in_order = c_valid & (c_index == expect) & ~dirty;

    wire             found, boot_kbd;
    wire [7:0]       iface, interval;
    wire [3:0]       ep;
    wire [LEN_W-1:0] rdesc_len;

    usb_hid_cfg #(
        .LEN_W (LEN_W)
    ) u_cfg (
        .clk       (clk),
        .rst_n     (rst_n),
        .start     (p_start & (s == S_CFG)),
        .valid     (in_order & (s == S_CFG)),
        .data      (c_data),
        .found     (found),
        .iface     (iface),
        .boot_kbd  (boot_kbd),
        .ep        (ep),
        .interval  (interval),
        .rdesc_len (rdesc_len)
    );

    wire          map_any, map_has_id;
    wire [7:0]    map_id;
    wire          btn_valid;
    wire          hat_valid, hat_one, hat_four, hat_wide;
    wire [PW-1:0] btn_off, hat_off;
    wire [4:0]    btn_cnt;
    wire [5:0]      ax_valid, ax_sgn;
    wire [6*PW-1:0] ax_hi;
    wire [23:0]     ax_nb;
    wire [3:0]      dp_valid;
    wire [4*PW-1:0] dp_pos;

    usb_hid_report #(
        .REPORT_BYTES (REPORT_BYTES)
    ) u_report (
        .clk        (clk),
        .rst_n      (rst_n),
        // Forgotten with the configuration descriptor's parse as well, so
        // that a map never outlives the device it was read from.
        .start      (p_start),
        .valid      (in_order & (s == S_RDESC)),
        .data       (c_data),
        .mapped     (map_any),
        .map_has_id (map_has_id),
        .map_id     (map_id),
        .btn_valid  (btn_valid),
        .btn_off    (btn_off),
        .btn_cnt    (btn_cnt),
        .ax_valid   (ax_valid),
        .ax_hi      (ax_hi),
        .ax_nb      (ax_nb),
        .ax_sgn     (ax_sgn),
        .dp_valid   (dp_valid),
        .dp_pos     (dp_pos),
        .hat_valid  (hat_valid),
        .hat_off    (hat_off),
        .hat_one    (hat_one),
        .hat_four   (hat_four),
        .hat_wide   (hat_wide)
    );

    assign connected   = (s == S_WAIT) | (s == S_POLL) | (s == S_CLEAR);
    assign keyboard    = kbd_q;
    assign mapped      = map_any & ~kbd_q;
    assign unsupported = (s == S_NONE);

    assign report        = report_q;
    assign report_len    = len_q;
    assign report_strobe = strobe_q;

    usb_hid_decode #(
        .REPORT_BYTES (REPORT_BYTES),
        .MAP_A (MAP_A), .MAP_B (MAP_B), .MAP_X (MAP_X), .MAP_Y (MAP_Y),
        .MAP_L (MAP_L), .MAP_R (MAP_R),
        .MAP_SELECT (MAP_SELECT), .MAP_START (MAP_START),
        .KEY_UP (KEY_UP), .KEY_DOWN (KEY_DOWN),
        .KEY_LEFT (KEY_LEFT), .KEY_RIGHT (KEY_RIGHT),
        .KEY_A (KEY_A), .KEY_B (KEY_B), .KEY_X (KEY_X), .KEY_Y (KEY_Y),
        .KEY_L (KEY_L), .KEY_R (KEY_R),
        .KEY_START (KEY_START), .KEY_SELECT (KEY_SELECT)
    ) u_decode (
        .clk        (clk),
        .rst_n      (rst_n),
        .clear      (~connected),
        .go         (strobe_q),
        .keyboard   (kbd_q),
        .report     (report_q),
        .map_has_id (map_has_id),
        .map_id     (map_id),
        .btn_valid  (btn_valid),
        .btn_off    (btn_off),
        .btn_cnt    (btn_cnt),
        .ax_valid   (ax_valid),
        .ax_hi      (ax_hi),
        .ax_nb      (ax_nb),
        .ax_sgn     (ax_sgn),
        .dp_valid   (dp_valid),
        .dp_pos     (dp_pos),
        .hat_valid  (hat_valid),
        .hat_off    (hat_off),
        .hat_one    (hat_one),
        .hat_four   (hat_four),
        .hat_wide   (hat_wide),
        .btn        (btn),
        .pad        (pad),
        .sticks        (sticks),
        .stick_l_valid (stick_l_valid),
        .stick_r_valid (stick_r_valid)
    );

    // ------------------------------------------------------------------
    // What is asked of the pipe, which is a function of the state: the
    // pipe samples it in the cycle it takes `c_start`, and the state does
    // not change while a request is out.
    // ------------------------------------------------------------------
    // The configuration descriptor's whole length, or as much of it as
    // the pipe's length can say.
    wire [LEN_W-1:0] cfg_len = (cfg_total[15:LEN_W] != 0)
                                   ? {LEN_W{1'b1}} : cfg_total[LEN_W-1:0];

    // The eight bytes of a SETUP packet, byte 0 in the low bits (USB 2.0
    // §9.3).
    function [63:0] request;
        input [7:0]  kind;
        input [7:0]  code;
        input [15:0] value;
        input [15:0] index;
        input [15:0] length;
        begin
            request = {length[15:8], length[7:0], index[15:8], index[7:0],
                       value[15:8], value[7:0], code, kind};
        end
    endfunction

    wire [15:0] cfg_len16   = {{(16-LEN_W){1'b0}}, cfg_len};
    wire [15:0] rdesc_len16 = {{(16-LEN_W){1'b0}}, rdesc_len};

    assign c_setup =
          (s == S_CFG)     ? request(8'h80, 8'h06, 16'h0200, 16'h0000,
                                     cfg_len16)
        : (s == S_PROTO)   ? request(8'h21, 8'h0B, 16'h0000, {8'h00, iface},
                                     16'h0000)
        : (s == S_SETIDLE) ? request(8'h21, 8'h0A, 16'h0000, {8'h00, iface},
                                     16'h0000)
        : (s == S_RDESC)   ? request(8'h81, 8'h06, 16'h2200, {8'h00, iface},
                                     rdesc_len16)
                           : request(8'h02, 8'h01, 16'h0000,
                                     {8'h00, 4'h8, ep}, 16'h0000);
    assign c_kind  = (s == S_POLL) ? PK_IN
                   : (s == S_CFG || s == S_RDESC) ? PK_READ
                                                  : PK_NODATA;
    assign c_endp  = ep;
    assign c_start = ask;
    assign c_lost  = (s == S_LOST);

    // How many frames go by between two polls: what the device asked for,
    // at least one and at most `POLL_CAP`.
    wire [7:0] every = (interval == 8'd0) ? 8'd1
                     : (interval > POLL_CAP[7:0]) ? POLL_CAP[7:0]
                                                  : interval;

    // A boot keyboard that is to be read as one.
    wire as_kbd = (KEYBOARD != 0) & boot_kbd;

    // The frame count after this frame, and whether each of the three
    // counters is at its last value.
    wire [8:0] frames_n   = frames + 9'd1;
    wire       last_try   = (tries == TRIES - 1);
    wire       last_error = (errs == LOST_POLLS - 1);

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            s        <= S_IDLE;
            ask      <= 1'b0;
            running  <= 1'b0;
            tries    <= 0;
            expect   <= 0;
            dirty    <= 1'b0;
            p_start  <= 1'b0;
            kbd_q    <= 1'b0;
            toggle   <= 1'b0;
            errs     <= 0;
            frames   <= 0;
            stage_q  <= 0;
            report_q <= 0;
            len_q    <= 7'd0;
            strobe_q <= 1'b0;
        end else begin
            p_start  <= 1'b0;
            strobe_q <= 1'b0;

            // A request is held until the pipe has it.
            if (ask && c_busy) begin
                ask     <= 1'b0;
                running <= 1'b1;
            end

            // The bytes of a descriptor are counted, so that one arriving
            // out of order is noticed. The bytes of a report are stored by
            // where they belong, so that one arriving twice does no harm.
            if (c_valid && (s == S_CFG || s == S_RDESC)) begin
                if (c_index == expect) expect <= expect + 1'b1;
                else                   dirty  <= 1'b1;
            end
            if (c_valid && s == S_POLL && c_index < REPORT_BYTES) begin
                stage_q[{c_index[PW-4:0], 3'b000} +: 8] <= c_data;
            end

            if (!up) begin
                // No device, or not yet, or no longer.
                s        <= S_IDLE;
                ask      <= 1'b0;
                running  <= 1'b0;
                kbd_q    <= 1'b0;
                report_q <= 0;
                len_q    <= 7'd0;
            end else begin
                case (s)
                    S_IDLE: begin
                        tries   <= 0;
                        expect  <= 0;
                        dirty   <= 1'b0;
                        p_start <= 1'b1;
                        ask     <= 1'b1;
                        s       <= S_CFG;
                    end
                    S_CFG: begin
                        if (running && c_done) begin
                            running <= 1'b0;
                            expect  <= 0;
                            dirty   <= 1'b0;
                            if (c_status == ST_ACK && !dirty) begin
                                tries <= 0;
                                if (!found) begin
                                    s <= S_NONE;
                                end else begin
                                    kbd_q  <= as_kbd;
                                    toggle <= 1'b0;
                                    errs   <= 0;
                                    ask    <= 1'b1;
                                    s      <= as_kbd ? S_PROTO : S_SETIDLE;
                                end
                            end else if (last_try) begin
                                s <= S_LOST;
                            end else begin
                                tries   <= tries + 1'b1;
                                p_start <= 1'b1;
                                ask     <= 1'b1;
                            end
                        end
                    end
                    S_PROTO: begin
                        if (running && c_done) begin
                            running <= 1'b0;
                            if (c_status == ST_ACK
                                    || c_status == ST_STALL) begin
                                ask <= 1'b1;
                                s   <= S_SETIDLE;
                            end else begin
                                s <= S_LOST;
                            end
                        end
                    end
                    S_SETIDLE: begin
                        if (running && c_done) begin
                            running <= 1'b0;
                            frames  <= 0;
                            if (c_status != ST_ACK
                                    && c_status != ST_STALL) begin
                                s <= S_LOST;
                            end else if (kbd_q || rdesc_len == 0) begin
                                // Boot protocol, or no report descriptor
                                // to read: the raw report is all there is.
                                s <= S_WAIT;
                            end else begin
                                expect <= 0;
                                dirty  <= 1'b0;
                                ask    <= 1'b1;
                                s      <= S_RDESC;
                            end
                        end
                    end
                    S_RDESC: begin
                        if (running && c_done) begin
                            running <= 1'b0;
                            expect  <= 0;
                            dirty   <= 1'b0;
                            frames  <= 0;
                            if (c_status == ST_ACK && !dirty) begin
                                s <= S_WAIT;
                            end else if (c_status != ST_ACK
                                         && c_status != ST_STALL) begin
                                s <= S_LOST;
                            end else if (c_status == ST_STALL
                                         || last_try) begin
                                // It will not say, or cannot be read: no
                                // map, and the raw report is still there.
                                p_start <= 1'b1;
                                s       <= S_WAIT;
                            end else begin
                                tries   <= tries + 1'b1;
                                p_start <= 1'b1;
                                ask     <= 1'b1;
                            end
                        end
                    end
                    S_WAIT: begin
                        if (sof_sent) begin
                            if (frames_n >= {1'b0, every}) begin
                                frames  <= 0;
                                stage_q <= 0;
                                ask     <= 1'b1;
                                s       <= S_POLL;
                            end else begin
                                // Below `every`, which is at most
                                // `POLL_CAP`, so it fits.
                                frames <= frames_n[FW-1:0];
                            end
                        end
                    end
                    S_POLL: begin
                        if (running && c_done) begin
                            running <= 1'b0;
                            s       <= S_WAIT;
                            if (c_status == ST_DATA) begin
                                errs <= 0;
                                if (c_rx_toggle == toggle) begin
                                    report_q <= stage_q;
                                    len_q    <= c_rx_len;
                                    strobe_q <= 1'b1;
                                    toggle   <= ~toggle;
                                end
                            end else if (c_status == ST_NAK) begin
                                errs <= 0;
                            end else if (c_status == ST_STALL) begin
                                errs <= 0;
                                ask  <= 1'b1;
                                s    <= S_CLEAR;
                            end else if (last_error) begin
                                s <= S_LOST;
                            end else begin
                                errs <= errs + 1'b1;
                            end
                        end
                    end
                    S_CLEAR: begin
                        if (running && c_done) begin
                            running <= 1'b0;
                            if (c_status == ST_ACK) begin
                                toggle <= 1'b0;
                                s      <= S_WAIT;
                            end else begin
                                s <= S_LOST;
                            end
                        end
                    end
                    default: begin
                        // S_NONE and S_LOST: until `up` falls.
                    end
                endcase
            end
        end
    end
endmodule
