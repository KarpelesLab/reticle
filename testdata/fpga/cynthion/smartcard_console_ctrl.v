// The console's half of the vendor control interface: the display, the two
// button lines and the wiring monitor of `smartcard_console.v`.
//
// Three modules, each with one job:
//
//   vendor_split   one vendor bulk pair, two record handlers. Records 01..04
//                  go to `mcu_ctrl` (smartcard_mcu_ctrl.v), which is CHECKED
//                  on a part and is not touched; every other type comes here.
//   console_ctrl   the records below.
//   line_watch     the level of every PMOD line and how often it moved.
//
// THE RECORDS, `type(1) | len(2 BE) | payload`, beside `mcu_ctrl`'s own
// 01..04 and 81..84, which are unchanged:
//
//   host -> fpga
//     05 DISPLAY_REQ           copy the display memory now and send it
//     06 DISPLAY_AUTO en(1)    send it after every frame the device completes
//     07 BUTTONS state(1) ms(2 BE)
//                              state bit 0 LEFT, bit 1 RIGHT: 1 presses, 0
//                              releases. ms = 0 holds until the next BUTTONS;
//                              otherwise both are released after ms
//                              milliseconds, timed here
//     08 LINES_REQ             the wiring monitor
//     09 DISPLAY_STATUS_REQ
//     0A DISPLAY_RESET         zero the SPI receiver, the display model and
//                              the dropped-frame count
//     0B VCC_GANG mask(1)      bit n: spare pad n is driven with the card's
//                              VCC, level for level, instead of being an
//                              input. For a card one pad cannot feed: the
//                              pads named are wired to the card's VCC beside
//                              the first. Taken only while VCC is off
//
//   fpga -> host
//     85 FRAME_PAGE  seq(1) page(1) flags(1) frames(2 BE) data(128)
//                    one of the eight pages of one copy; `seq` is the same in
//                    all eight and counts copies. flags: 7 display on,
//                    6 inverse, 5 all on, 4 charge pump, 3 segment remap,
//                    2 COM reversed, as DISPLAY_STATUS has them; 1 the device
//                    wrote to the display memory while it was being copied
//                    (the copy may mix two frames); 0 asked for by
//                    DISPLAY_REQ rather than sent after a frame.
//                    `frames` is how many frames the device had completed.
//                    A byte is eight vertically stacked pixels, bit 0 on top:
//                    the pixel at (x, y) is bit y % 8 of byte x of page y / 8.
//     88 LINES       29 bytes, below
//     89 DISPLAY_STATUS  21 bytes, below
//     84 ERROR code(1)   `mcu_ctrl`'s record. 01 a VCC_GANG while VCC is on
//                    (nothing changes); 02 a record this does not know, of
//                    the wrong length or naming a pad there is not; 03 a
//                    press asked for while the card is not running (nothing
//                    is driven)
//
//   LINES, 29 bytes. The edge counts saturate at 255 and are zeroed by the
//   read, so each LINES says what moved since the one before.
//      0      layout version, 01
//      1      what this end is doing: 0 VCC, 1 card clock, 2 RST released,
//             3 the UART owns the I/O line, 4 running, 5 LEFT driven,
//             6 RIGHT driven
//      2      levels at the pads: 0 I/O, 1 SCLK, 2 MOSI, 3 DC, 4 CS,
//             5 LEFT, 6 RIGHT
//      3      levels of the six spare pads, bit n is spare[n]
//      4..10  edges on I/O, SCLK, MOSI, DC, CS, LEFT, RIGHT
//     11..16  edges on spare[0..5]
//     17..18  characters received from the card      (these four saturate
//     19..20  characters sent to it                   at FFFF and count from
//     21..22  of those received, with bad parity      configuration)
//     23..24  characters lost because the host was not reading: must be 0
//     25..26  the bit time in 60 MHz cycles
//     27      how many times VCC has been raised, modulo 256
//     28      the VCC_GANG mask in force
//
//   DISPLAY_STATUS, 21 bytes. The counts saturate at FFFF and restart when
//   the card starts running and on DISPLAY_RESET.
//      0      7 display on, 6 inverse, 5 all on, 4 charge pump, 3 segment
//             remap, 2 COM reversed, 1 DISPLAY_AUTO, 0 a copy is being made
//             or sent
//      1      contrast          2  column pointer      3  page pointer
//      4      addressing mode in 3:2, arguments a command still waits for
//             in 1:0
//      5..6   frames completed        7..8   data bytes written
//      9..10  command bytes          11..12  commands the model does not know
//     13..14  SPI bit errors         15..16  SPI overruns
//     17..18  bytes in which DC moved
//     19..20  frames not sent because the one before was still going out
//
// WHAT A RECORD MAY DO TO A PAD
//   Three records reach a pad, and each is fenced. BUTTONS drives a button
//   line only while the card is running. VCC_GANG makes a spare pad a second
//   VCC pad, which then carries exactly the sequencer's VCC and nothing else:
//   low while the card is off, so naming the wrong pad pulls that pad low and
//   does no more until the card is next powered. It is refused while VCC is
//   on, and a bus reset withdraws it as soon as VCC is off. Nothing a record
//   says can raise VCC, the clock or the reset: those are the sequencer's.
//
// WHY A COPY
//   The display memory is live: the device may redraw while a page is on its
//   way to the host. So a frame is first copied to a second memory, in 1024
//   clocks (17 us at 60 MHz), and sent from there. Whether the device ever
//   draws inside those 17 us is not known, so it is not assumed: flag bit 1
//   says when it did.
//
// WHY EIGHT RECORDS AND NOT ONE
//   A page is 136 bytes on the wire and the arbiter in `vendor_split` hands
//   the pipe over at a record's end, so one of `mcu_ctrl`'s notices waits for
//   one page at most rather than for a whole frame. 136 is also not a
//   multiple of the endpoint's 64-byte packet, so every record ends in a short
//   packet and a host reading into a large buffer is given it at once.
//
// CHECKED in simulation by `smartcard_console_ctrl_tb.v`. On a part the
// records have been answered over the real endpoint, with the card off and
// with it on (docs/card-bench.md); no frame the device drew and no press has.

// ===================================================================
// vendor_split — records 01..04 to handler A, the rest to handler B, and
// their answers back onto the one IN pipe a record at a time.
//
// The split follows the same framing both handlers parse, type then two
// length bytes then that many payload bytes, so the three stay in step
// without sharing state. Neither handler ever refuses a byte.
// ===================================================================
module vendor_split (
    input  wire       clk,
    input  wire       rst_n,
    // A bus reset: `console_ctrl` abandons the record it was sending, so the
    // pipe is taken back from it. `mcu_ctrl` finishes its own and keeps it.
    input  wire       usb_reset,

    input  wire [7:0] vout_data,
    input  wire       vout_valid,
    output wire       vout_ready,
    output wire [7:0] vin_data,
    output wire       vin_valid,
    input  wire       vin_ready,
    output wire       vin_commit,

    // A: `mcu_ctrl`, record types 01..04.
    output wire [7:0] a_out_data,
    output wire       a_out_valid,
    input  wire [7:0] a_in_data,
    input  wire       a_in_valid,
    output wire       a_in_ready,
    input  wire       a_in_commit,

    // B: `console_ctrl`, every other type.
    output wire [7:0] b_out_data,
    output wire       b_out_valid,
    input  wire [7:0] b_in_data,
    input  wire       b_in_valid,
    output wire       b_in_ready,
    input  wire       b_in_commit
);
    // ---- host -> fpga ----
    localparam [1:0] D_TYPE = 2'd0, D_LENH = 2'd1, D_LENL = 2'd2, D_PAY = 2'd3;
    reg [1:0]  dstate;
    reg        to_a;
    reg [7:0]  dlenh;
    reg [15:0] dleft;

    wire is_a_type = (vout_data >= 8'h01) && (vout_data <= 8'h04);
    wire route_a   = (dstate == D_TYPE) ? is_a_type : to_a;

    assign vout_ready  = 1'b1;
    assign a_out_data  = vout_data;
    assign b_out_data  = vout_data;
    assign a_out_valid = vout_valid &  route_a;
    assign b_out_valid = vout_valid & ~route_a;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            dstate <= D_TYPE; to_a <= 1'b0; dlenh <= 8'd0; dleft <= 16'd0;
        end else if (vout_valid) begin
            case (dstate)
                D_TYPE: begin to_a <= is_a_type; dstate <= D_LENH; end
                D_LENH: begin dlenh <= vout_data; dstate <= D_LENL; end
                D_LENL: begin
                    dleft  <= {dlenh, vout_data};
                    dstate <= ({dlenh, vout_data} == 16'd0) ? D_TYPE : D_PAY;
                end
                default: begin
                    dleft <= dleft - 16'd1;
                    if (dleft == 16'd1) dstate <= D_TYPE;
                end
            endcase
        end
    end

    // ---- fpga -> host ----
    // The pipe belongs to one handler from the first byte of a record to the
    // byte that carries its commit. Both handlers hold `valid` and the byte
    // until a cycle in which their ready is high, so waiting loses nothing.
    reg locked;
    reg owner_b;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            locked <= 1'b0; owner_b <= 1'b0;
        end else if (!locked) begin
            if (a_in_valid)                    begin locked <= 1'b1; owner_b <= 1'b0; end
            else if (b_in_valid && !usb_reset) begin locked <= 1'b1; owner_b <= 1'b1; end
        end else if ((vin_valid && vin_ready && vin_commit) || (usb_reset && owner_b)) begin
            locked <= 1'b0;
        end
    end

    assign vin_data   = owner_b ? b_in_data   : a_in_data;
    assign vin_valid  = locked & (owner_b ? b_in_valid  : a_in_valid);
    assign vin_commit = locked & (owner_b ? b_in_commit : a_in_commit);
    assign a_in_ready = locked & ~owner_b & vin_ready;
    assign b_in_ready = locked &  owner_b & vin_ready;
endmodule

// ===================================================================
// line_watch — each line through two flip-flops, its level, and an eight-bit
// count of its edges that saturates and is zeroed by `clear`.
//
// The lines are asynchronous to `clk`. An edge is a difference between two
// consecutive samples, so a line faster than half of `clk` is undercounted:
// the count answers "did it move, and a little or a lot", not "how often".
// ===================================================================
module line_watch #(
    parameter integer N = 13
) (
    input  wire           clk,
    input  wire           rst_n,
    input  wire [N-1:0]   line,
    input  wire           clear,
    output wire [N-1:0]   level,
    output wire [N*8-1:0] edges
);
    reg [N-1:0] meta, sync, prev;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            meta <= {N{1'b0}}; sync <= {N{1'b0}}; prev <= {N{1'b0}};
        end else begin
            meta <= line; sync <= meta; prev <= sync;
        end
    end
    assign level = sync;

    // The first two samples after reset are the reset value and not the
    // line, so nothing is counted until a real sample is in `prev`.
    reg [1:0] settle;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) settle <= 2'd0;
        else if (settle != 2'd3) settle <= settle + 2'd1;
    end
    wire settled = (settle == 2'd3);

    genvar g;
    generate
        for (g = 0; g < N; g = g + 1) begin : per_line
            reg  [7:0] cnt;
            wire       moved = settled && (sync[g] != prev[g]);
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n)                    cnt <= 8'd0;
                else if (clear)                cnt <= moved ? 8'd1 : 8'd0;
                else if (moved && cnt != 8'hFF) cnt <= cnt + 8'd1;
            end
            assign edges[g*8 +: 8] = cnt;
        end
    endgenerate
endmodule

// ===================================================================
// console_ctrl — records 05..0A in, 85 88 89 and 84 out.
// ===================================================================
module console_ctrl #(
    // System clocks per millisecond, for a timed press. Two or more.
    parameter integer MS_CYCLES = 60_000
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        usb_reset,
    input  wire        running,        // the card is powered and out of reset

    // Records from the host, the types `vendor_split` does not give `mcu_ctrl`.
    input  wire [7:0]  out_data,
    input  wire        out_valid,

    // Records to the host.
    output reg  [7:0]  in_data,
    output reg         in_valid,
    input  wire        in_ready,
    output reg         in_commit,

    // The two button lines: high while this end is to drive the line to its
    // pressed level. Never high unless the card is running.
    output wire        press_left,
    output wire        press_right,

    // The spare pads that are to be driven with the card's VCC. Changes only
    // while `seq_state[0]`, VCC, is low.
    output reg  [5:0]  vcc_gang,

    // ---- what LINES reports ----
    input  wire [4:0]  seq_state,      // running, io_on, rst, clock, vcc
    input  wire [12:0] line_level,     // io sclk mosi dc cs left right spare[0..5]
    input  wire [103:0] line_edges,    // eight bits a line, the same order
    output wire        lines_clear,    // the counts are being taken: zero them
    input  wire [15:0] rx_chars,
    input  wire [15:0] tx_chars,
    input  wire [15:0] parity_errors,
    input  wire [15:0] rx_lost,
    input  wire [15:0] etu_div,
    input  wire [7:0]  activations,

    // ---- the display model ----
    output reg         disp_clear,     // one cycle: zero the receiver and the model
    input  wire        display_on,
    input  wire        inverse,
    input  wire        all_on,
    input  wire        charge_pump,
    input  wire        seg_remap,
    input  wire        com_reverse,
    input  wire [7:0]  contrast,
    input  wire [7:0]  col_ptr,
    input  wire [7:0]  page_ptr,
    input  wire [1:0]  addr_mode,
    input  wire [1:0]  pending_args,
    input  wire [15:0] frames,
    input  wire [15:0] data_bytes,
    input  wire [15:0] cmd_bytes,
    input  wire [15:0] unknown_cmds,
    input  wire [15:0] bit_errors,
    input  wire [15:0] overruns,
    input  wire [15:0] dc_changes,

    // The display memory's read port: `fb_rd_data` is the byte at
    // `fb_rd_addr` one clock later.
    output wire [9:0]  fb_rd_addr,
    input  wire [7:0]  fb_rd_data,
    input  wire        frame_done,     // one cycle: a whole frame has been written
    input  wire        fb_write        // one cycle: a data byte went into the memory
);
    localparam [7:0] R_FRAME = 8'h05, R_AUTO = 8'h06, R_BUTTONS = 8'h07,
                     R_LINES = 8'h08, R_DSTAT = 8'h09, R_DRESET = 8'h0A,
                     R_GANG = 8'h0B;
    localparam [7:0] T_ERROR = 8'h84, T_PAGE = 8'h85, T_LINES = 8'h88, T_DSTAT = 8'h89;
    localparam [7:0] ERR_CARD_ON = 8'h01, ERR_PROTOCOL = 8'h02, ERR_CARD_OFF = 8'h03;
    localparam [7:0] LINES_VERSION = 8'h01;

    localparam integer PAY_BYTES = 29;              // the longest register payload
    localparam integer PAY_BITS  = PAY_BYTES * 8;

    // ---------------- the record parser ----------------
    localparam [1:0] P_TYPE = 2'd0, P_LENH = 2'd1, P_LENL = 2'd2, P_PAY = 2'd3;
    reg [1:0]  pstate;
    reg [7:0]  rtype;
    reg [7:0]  rlenh;
    reg [15:0] rlen;
    reg [15:0] rleft;         // payload bytes still to come, this one included
    reg [1:0]  pidx;          // which payload byte this is: 0, 1, then 2 for the rest
    reg [7:0]  p0, p1;        // the first two payload bytes

    wire [15:0] len_at_lenl = {rlenh, out_data};
    wire rec_end_empty = out_valid && pstate == P_LENL && len_at_lenl == 16'd0;
    wire rec_end_pay   = out_valid && pstate == P_PAY  && rleft == 16'd1;
    wire rec_end       = rec_end_empty | rec_end_pay;
    wire [15:0] rec_len = rec_end_empty ? 16'd0 : rlen;

    // The record that has just ended, held for the clock after its last byte,
    // so that what it asks for is decided from registers and not from a byte
    // in flight. `p0` and `p1` are still its own: the next record's payload is
    // three bytes away at the least.
    reg        c_stb;
    reg [7:0]  c_type;
    reg [15:0] c_len;
    reg [7:0]  c_last;        // its last byte
    reg        gang_drop;     // a bus reset wants `vcc_gang` withdrawn

    // ---------------- requests the parser raises ----------------
    reg        req_err;
    reg [7:0]  err_code;
    reg        req_lines;
    reg        req_dstat;
    reg        req_frame;
    reg        auto;

    // ---------------- buttons ----------------
    reg [1:0]  hold;          // bit 0 LEFT, bit 1 RIGHT
    reg        timed;
    reg [15:0] ms_left;
    localparam integer PRESC_W = $clog2(MS_CYCLES);
    localparam [PRESC_W-1:0] PRESC_LAST = MS_CYCLES - 1;
    reg [PRESC_W-1:0] presc;
    assign press_left  = hold[0] & running;
    assign press_right = hold[1] & running;

    // ---------------- the frame copy ----------------
    // F_COPY reads the display memory an address a clock and writes each byte
    // to the copy the clock after; F_SEND offers the eight pages to the
    // record sender one at a time.
    localparam [1:0] F_IDLE = 2'd0, F_COPY = 2'd1, F_SEND = 2'd2;
    reg [1:0]  fstate;
    reg [10:0] cp_cnt;        // the address being read, 0 .. 1023, then 1024
    reg        cp_vld;        // `fb_rd_data` is the byte for `cp_wa`
    reg [9:0]  cp_wa;
    reg [7:0]  fr_seq;
    reg [7:0]  fr_flags;      // bits 7..2 and 0, latched when the copy starts
    reg        fr_torn;
    reg [15:0] fr_frames;
    reg [3:0]  fr_page;       // the next page to send, 0 .. 7, then 8
    reg [15:0] dropped;

    assign fb_rd_addr = cp_cnt[9:0];

    reg  [9:0] sn_rd_addr;
    wire [7:0] sn_rd_data;
    ram_sdp #(.WIDTH(8), .DEPTH(1024)) snap (
        .wr_clk(clk), .wr_en(cp_vld), .wr_addr(cp_wa), .wr_data(fb_rd_data),
        .rd_clk(clk), .rd_en(1'b1), .rd_addr(sn_rd_addr), .rd_data(sn_rd_data)
    );

    // ---------------- the record sender ----------------
    localparam [1:0] O_IDLE = 2'd0, O_HEAD = 2'd1, O_REG = 2'd2, O_RAM = 2'd3;
    reg [1:0]  ostate;
    reg [7:0]  otype;
    reg [15:0] olen;
    reg [1:0]  hidx;
    reg [PAY_BITS-1:0] opay;  // the next byte in the high byte
    reg [5:0]  oreg_left;
    reg [7:0]  oram_left;
    reg        oprep;         // a clock for the copy's registered read to settle

    wire [7:0] head_byte = (hidx == 2'd0) ? otype
                         : (hidx == 2'd1) ? olen[15:8]
                                          : olen[7:0];
    wire head_last = (hidx == 2'd2) && (oreg_left == 6'd0) && (oram_left == 8'd0);
    wire reg_last  = (oreg_left == 6'd1) && (oram_left == 8'd0);
    wire ram_last  = (oram_left == 8'd1);

    // The counts go into `opay` on the same edge that zeroes them, so an edge
    // is in one LINES or the next and never in neither.
    assign lines_clear = (ostate == O_IDLE) && !req_err && req_lines && !usb_reset;

    wire [7:0] lines_state  = {1'b0, press_right, press_left, seq_state};
    wire [7:0] lines_levels = {1'b0, line_level[6:0]};
    wire [7:0] lines_spares = {2'b00, line_level[12:7]};
    wire [PAY_BITS-1:0] lines_pay = {
        LINES_VERSION, lines_state, lines_levels, lines_spares,
        line_edges[7:0],    line_edges[15:8],  line_edges[23:16], line_edges[31:24],
        line_edges[39:32],  line_edges[47:40], line_edges[55:48],
        line_edges[63:56],  line_edges[71:64], line_edges[79:72],
        line_edges[87:80],  line_edges[95:88], line_edges[103:96],
        rx_chars, tx_chars, parity_errors, rx_lost, etu_div, activations,
        {2'b00, vcc_gang}
    };
    wire [7:0] dstat_flags = {display_on, inverse, all_on, charge_pump,
                              seg_remap, com_reverse, auto, (fstate != F_IDLE)};
    wire [167:0] dstat_pay = {
        dstat_flags, contrast, col_ptr, page_ptr, {4'd0, addr_mode, pending_args},
        frames, data_bytes, cmd_bytes, unknown_cmds, bit_errors, overruns,
        dc_changes, dropped
    };

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            pstate <= P_TYPE; rtype <= 8'd0; rlenh <= 8'd0; rlen <= 16'd0;
            rleft <= 16'd0; pidx <= 2'd0; p0 <= 8'd0; p1 <= 8'd0;
            c_stb <= 1'b0; c_type <= 8'd0; c_len <= 16'd0; c_last <= 8'd0;
            vcc_gang <= 6'd0; gang_drop <= 1'b0;
            req_err <= 1'b0; err_code <= 8'd0; req_lines <= 1'b0;
            req_dstat <= 1'b0; req_frame <= 1'b0; auto <= 1'b0;
            hold <= 2'b00; timed <= 1'b0; ms_left <= 16'd0; presc <= {PRESC_W{1'b0}};
            fstate <= F_IDLE; cp_cnt <= 11'd0; cp_vld <= 1'b0; cp_wa <= 10'd0;
            fr_seq <= 8'd0; fr_flags <= 8'd0; fr_torn <= 1'b0; fr_frames <= 16'd0;
            fr_page <= 4'd0; dropped <= 16'd0;
            sn_rd_addr <= 10'd0;
            ostate <= O_IDLE; otype <= 8'd0; olen <= 16'd0; hidx <= 2'd0;
            opay <= {PAY_BITS{1'b0}}; oreg_left <= 6'd0; oram_left <= 8'd0;
            oprep <= 1'b0;
            in_data <= 8'd0; in_valid <= 1'b0; in_commit <= 1'b0;
            disp_clear <= 1'b0;
        end else begin
            disp_clear  <= 1'b0;

            // ---------------- a timed press runs out ----------------
            if (timed && hold != 2'b00) begin
                if (presc == PRESC_LAST) begin
                    presc <= {PRESC_W{1'b0}};
                    if (ms_left <= 16'd1) begin hold <= 2'b00; timed <= 1'b0; end
                    ms_left <= ms_left - 16'd1;
                end else begin
                    presc <= presc + 1'b1;
                end
            end

            // ---------------- the parser ----------------
            if (out_valid) begin
                case (pstate)
                    P_TYPE: begin rtype <= out_data; pstate <= P_LENH; end
                    P_LENH: begin rlenh <= out_data; pstate <= P_LENL; end
                    P_LENL: begin
                        rlen   <= len_at_lenl;
                        rleft  <= len_at_lenl;
                        pidx   <= 2'd0;
                        pstate <= (len_at_lenl == 16'd0) ? P_TYPE : P_PAY;
                    end
                    default: begin
                        if (pidx == 2'd0) p0 <= out_data;
                        if (pidx == 2'd1) p1 <= out_data;
                        if (pidx != 2'd2) pidx <= pidx + 2'd1;
                        rleft <= rleft - 16'd1;
                        if (rleft == 16'd1) pstate <= P_TYPE;
                    end
                endcase
            end

            // A whole record has arrived; its last byte is `out_data`.
            c_stb <= rec_end;
            if (rec_end) begin
                c_type <= rtype;
                c_len  <= rec_len;
                c_last <= out_data;
            end

            // A bus reset's withdrawal of the gang waits for VCC to be off: a
            // pad is not taken away from a supply that is up.
            if (gang_drop && !seq_state[0]) begin
                vcc_gang  <= 6'd0;
                gang_drop <= 1'b0;
            end

            // ---------------- what the record asks for ----------------
            if (c_stb) begin
                if (c_type == R_FRAME && c_len == 16'd0) begin
                    req_frame <= 1'b1;
                end else if (c_type == R_AUTO && c_len == 16'd1) begin
                    auto <= (c_last != 8'd0);
                end else if (c_type == R_BUTTONS && c_len == 16'd3) begin
                    // state in p0, ms in {p1, c_last}.
                    if (!running && p0[1:0] != 2'b00) begin
                        hold     <= 2'b00;
                        timed    <= 1'b0;
                        req_err  <= 1'b1;
                        err_code <= ERR_CARD_OFF;
                    end else begin
                        hold    <= p0[1:0];
                        timed   <= ({p1, c_last} != 16'd0);
                        ms_left <= {p1, c_last};
                        presc   <= {PRESC_W{1'b0}};
                    end
                end else if (c_type == R_LINES && c_len == 16'd0) begin
                    req_lines <= 1'b1;
                end else if (c_type == R_DSTAT && c_len == 16'd0) begin
                    req_dstat <= 1'b1;
                end else if (c_type == R_DRESET && c_len == 16'd0) begin
                    disp_clear <= 1'b1;
                    dropped    <= 16'd0;
                end else if (c_type == R_GANG && c_len == 16'd1 && c_last[7:6] == 2'b00) begin
                    if (seq_state[0]) begin
                        req_err  <= 1'b1;
                        err_code <= ERR_CARD_ON;
                    end else begin
                        vcc_gang  <= c_last[5:0];
                        gang_drop <= 1'b0;
                    end
                end else begin
                    req_err  <= 1'b1;
                    err_code <= ERR_PROTOCOL;
                end
            end

            // ---------------- the frame copy ----------------
            cp_vld <= 1'b0;
            case (fstate)
                F_IDLE: if (req_frame || (auto && frame_done)) begin
                    fr_flags  <= {display_on, inverse, all_on, charge_pump, seg_remap,
                                  com_reverse, 1'b0, req_frame};
                    fr_frames <= frames;
                    fr_seq    <= fr_seq + 8'd1;
                    fr_torn   <= 1'b0;
                    cp_cnt    <= 11'd0;
                    fstate    <= F_COPY;
                    if (req_frame) req_frame <= 1'b0;
                end
                F_COPY: begin
                    if (fb_write) fr_torn <= 1'b1;
                    if (!cp_cnt[10]) begin
                        cp_vld <= 1'b1;
                        cp_wa  <= cp_cnt[9:0];
                        cp_cnt <= cp_cnt + 11'd1;
                    end else if (!cp_vld) begin
                        // The last byte has been written.
                        fr_page <= 4'd0;
                        fstate  <= F_SEND;
                    end
                end
                // F_SEND. The copy is not taken again until the last page has
                // left it, or a new frame would land in the middle of an old one.
                default: if (fr_page[3] && ostate == O_IDLE) fstate <= F_IDLE;
            endcase
            // A frame completed while the one before is still being copied or
            // sent is counted and not sent.
            if (auto && frame_done && fstate != F_IDLE && dropped != 16'hFFFF)
                dropped <= dropped + 16'd1;

            // ---------------- the record sender ----------------
            case (ostate)
                O_IDLE: begin
                    in_valid  <= 1'b0;
                    in_commit <= 1'b0;
                    hidx      <= 2'd0;
                    oprep     <= 1'b0;
                    if (req_err) begin
                        req_err   <= 1'b0;
                        otype     <= T_ERROR; olen <= 16'd1;
                        opay      <= {err_code, {(PAY_BITS-8){1'b0}}};
                        oreg_left <= 6'd1; oram_left <= 8'd0;
                        ostate    <= O_HEAD;
                    end else if (req_lines) begin
                        req_lines   <= 1'b0;     // `lines_clear` is high this cycle
                        otype       <= T_LINES; olen <= 16'd29;
                        opay        <= lines_pay;
                        oreg_left   <= 6'd29; oram_left <= 8'd0;
                        ostate      <= O_HEAD;
                    end else if (req_dstat) begin
                        req_dstat <= 1'b0;
                        otype     <= T_DSTAT; olen <= 16'd21;
                        opay      <= {dstat_pay, {(PAY_BITS-168){1'b0}}};
                        oreg_left <= 6'd21; oram_left <= 8'd0;
                        ostate    <= O_HEAD;
                    end else if (fstate == F_SEND && !fr_page[3]) begin
                        otype      <= T_PAGE; olen <= 16'd133;
                        opay       <= {fr_seq, {4'd0, fr_page},
                                       {fr_flags[7:2], fr_torn, fr_flags[0]}, fr_frames,
                                       {(PAY_BITS-40){1'b0}}};
                        oreg_left  <= 6'd5; oram_left <= 8'd128;
                        sn_rd_addr <= {fr_page[2:0], 7'd0};
                        fr_page    <= fr_page + 4'd1;
                        ostate     <= O_HEAD;
                    end
                end
                O_HEAD: begin
                    if (!in_valid) begin
                        in_data   <= head_byte;
                        in_valid  <= 1'b1;
                        in_commit <= head_last;
                    end else if (in_ready) begin
                        in_valid  <= 1'b0;
                        in_commit <= 1'b0;
                        if (hidx == 2'd2) begin
                            if (oreg_left != 6'd0)      ostate <= O_REG;
                            else if (oram_left != 8'd0) ostate <= O_RAM;
                            else                        ostate <= O_IDLE;
                        end else begin
                            hidx <= hidx + 2'd1;
                        end
                    end
                end
                O_REG: begin
                    if (!in_valid) begin
                        in_data   <= opay[PAY_BITS-1 -: 8];
                        in_valid  <= 1'b1;
                        in_commit <= reg_last;
                    end else if (in_ready) begin
                        in_valid  <= 1'b0;
                        in_commit <= 1'b0;
                        opay      <= {opay[PAY_BITS-9:0], 8'd0};
                        oreg_left <= oreg_left - 6'd1;
                        if (oreg_left == 6'd1)
                            ostate <= (oram_left != 8'd0) ? O_RAM : O_IDLE;
                    end
                end
                default: begin   // O_RAM: `sn_rd_addr` has been stable a clock or more
                    if (oprep) begin
                        oprep <= 1'b0;
                    end else if (!in_valid) begin
                        in_data   <= sn_rd_data;
                        in_valid  <= 1'b1;
                        in_commit <= ram_last;
                    end else if (in_ready) begin
                        in_valid   <= 1'b0;
                        in_commit  <= 1'b0;
                        oram_left  <= oram_left - 8'd1;
                        sn_rd_addr <= sn_rd_addr + 10'd1;
                        oprep      <= 1'b1;
                        if (oram_left == 8'd1) ostate <= O_IDLE;
                    end
                end
            endcase

            // ---------------- what ends a press or a session ----------------
            // A line is never driven into a card that is not running: the
            // LEFT line's pressed level is high.
            if (!running) begin
                hold  <= 2'b00;
                timed <= 1'b0;
            end
            // A bus reset starts a new session: nothing of the old one is left
            // to come out in front of the new host's first answer.
            if (usb_reset) begin
                hold      <= 2'b00;
                timed     <= 1'b0;
                gang_drop <= 1'b1;
                c_stb     <= 1'b0;
                auto      <= 1'b0;
                req_err   <= 1'b0;
                req_lines <= 1'b0;
                req_dstat <= 1'b0;
                req_frame <= 1'b0;
                fstate    <= F_IDLE;
                ostate    <= O_IDLE;
                in_valid  <= 1'b0;
                in_commit <= 1'b0;
            end
        end
    end
endmodule
