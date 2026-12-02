// usb_hid_decode — one HID input report turned into buttons and sticks: a
// wire a button and eight signed bits an axis, held until the next report
// says otherwise.
//
// What it does
//   Two kinds of report, and `keyboard` says which.
//
//   **A game controller's**, laid out however its report descriptor said,
//   which `usb_hid_report` has reduced to a few positions. The report is
//   walked a bit a cycle, and each bit is put where the map says it
//   belongs: into one of sixteen buttons, into the top eight bits of one
//   of six axes, into the hat switch, or into one of the four D-pad
//   usages. One bit a cycle and one multiplexer, rather than a multiplexer
//   for every output, because a report is at most a few hundred bits,
//   arrives no more often than once a millisecond, and nothing waits for
//   it.
//
//   **The sticks.** Each axis comes out of the walk as the top eight bits
//   of its range, and is made signed by turning its top bit over if the
//   descriptor's range was unsigned, so that the middle of every axis is
//   zero: -128 at the low end, 127 at the high. `usb_hid_report`'s header
//   says what "the range" is and where that is exact. The left stick is X
//   and Y. The right stick is **Z and Rz when the descriptor has both, and
//   Rx and Ry otherwise**: a pad that has all four uses Z and Rz for the
//   stick and the other pair for its triggers, and a pad with only Rx and
//   Ry has nowhere else to put a second stick. That rule is from what such
//   pads are said to send and not from any document — the usage tables
//   call all six "a linear translation" or "a rotation" and say nothing
//   about sticks (HUT §4.2) — and **no pad has been read to check it**.
//
//   **The sign of Y is the report's**: values increase "from far to near"
//   (HID 1.11 §5.9), so pushing a stick away is negative. A console whose
//   stick counts the other way negates it.
//
//   Directions come from all three places a controller puts them, ORed.
//   An **axis** is a direction when it is in the outer quarter of its
//   range — below -64 or from 64 up — which a D-pad reported as an axis
//   always is and a stick is when it is pushed more than half way. A **hat
//   switch** counts clockwise from north in steps of 45 degrees, or of 90
//   when it has four positions, and any value outside its range is the
//   null state, nothing pressed (HUT §4.3; HID 1.11 §5.10 and Appendix
//   D.1). And the four **D-pad usages** are a bit each (HUT §4.7).
//
//   **A boot keyboard's**, which is always eight bytes: modifiers, a
//   reserved byte and six key codes (HID 1.11 Appendix B.1). Each of the
//   twelve named buttons has a key code parameter and is down when any of
//   the six slots holds it; the six by twelve comparisons are done one a
//   cycle with one comparator. A report whose first slot is `01h` is the
//   keyboard saying it cannot tell which keys are down (HUT §10,
//   ErrorRollOver), and it changes nothing.
//
//   The outputs change **together**, in one cycle at the end of the walk,
//   so no reader sees half of a report.
//
// What it does not do
//   Which HID button is A is not something a report descriptor says: the
//   Button page numbers them and gives them no meaning (HUT §12). `MAP_*`
//   are how a board says, and `btn` is all sixteen for a board that would
//   rather decide for itself. The defaults are a guess at the commonest
//   cheap pad and **no controller has been plugged into this to check
//   them**.
//
//   Nothing here knows about a trigger or a key pressed with a modifier;
//   the raw report is the escape for both. A keyboard has no sticks.
module usb_hid_decode #(
    // 8, 16 or 32: see `usb_hid_report`.
    parameter integer REPORT_BYTES = 8,
    // Which of the sixteen HID buttons, counted from 0, each named button
    // of a game controller is.
    parameter [3:0] MAP_A      = 4'd1,
    parameter [3:0] MAP_B      = 4'd2,
    parameter [3:0] MAP_X      = 4'd0,
    parameter [3:0] MAP_Y      = 4'd3,
    parameter [3:0] MAP_L      = 4'd4,
    parameter [3:0] MAP_R      = 4'd5,
    parameter [3:0] MAP_SELECT = 4'd8,
    parameter [3:0] MAP_START  = 4'd9,
    // Which key of a keyboard each is (HUT §10, the Keyboard page): the
    // arrows, X, Z, S, A, Q, W, Return and Tab.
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
    input  wire       clk,
    input  wire       rst_n,

    // High while there is no device to believe: everything is released.
    input  wire       clear,
    // One cycle: `report` holds a new report and stays until the next.
    input  wire       go,
    input  wire       keyboard,
    input  wire [REPORT_BYTES*8-1:0] report,

    // The map, from `usb_hid_report`.
    input  wire                              map_has_id,
    input  wire [7:0]                        map_id,
    input  wire                              btn_valid,
    input  wire [$clog2(REPORT_BYTES*8)-1:0] btn_off,
    input  wire [4:0]                        btn_cnt,
    input  wire [5:0]                          ax_valid,
    input  wire [6*$clog2(REPORT_BYTES*8)-1:0] ax_hi,
    input  wire [23:0]                         ax_nb,
    input  wire [5:0]                          ax_sgn,
    input  wire [3:0]                          dp_valid,
    input  wire [4*$clog2(REPORT_BYTES*8)-1:0] dp_pos,
    input  wire                              hat_valid,
    input  wire [$clog2(REPORT_BYTES*8)-1:0] hat_off,
    input  wire                              hat_one,
    input  wire                              hat_four,
    input  wire                              hat_wide,

    // The sixteen HID buttons in the report's own order — or, for a
    // keyboard, its modifier byte in the low eight.
    output wire [15:0] btn,
    // The named ones: up, down, left, right, A, B, X, Y, L, R, start and
    // select, from bit 0.
    output wire [11:0] pad,
    // The sticks, signed, zero in the middle: left X and Y in the low
    // sixteen bits, right X and Y above them. A stick is valid when the
    // descriptor had both of its axes.
    output wire [31:0] sticks,
    output wire        stick_l_valid,
    output wire        stick_r_valid
);
    localparam integer NBITS = REPORT_BYTES * 8;
    localparam integer PW    = $clog2(NBITS);

    localparam [1:0] W_IDLE = 2'd0;
    localparam [1:0] W_PAD  = 2'd1;   // a controller's report, a bit a cycle
    localparam [1:0] W_KEYS = 2'd2;   // a keyboard's, a comparison a cycle
    localparam [1:0] W_END  = 2'd3;   // the outputs, all at once

    reg [1:0]    w;
    reg [PW-1:0] p;
    reg [2:0]    slot;
    reg [3:0]    key;
    reg          was_keys;

    // What the walk has gathered so far.
    reg [15:0] btn_t;
    reg [11:0] key_t;
    reg [3:0]  hat_t;
    wire [47:0] ax_t;
    wire [3:0]  dp_t;

    reg [15:0] btn_q;
    reg [11:0] pad_q;
    reg [31:0] sticks_q;
    reg        l_valid_q, r_valid_q;

    assign btn           = btn_q;
    assign pad           = pad_q;
    assign sticks        = sticks_q;
    assign stick_l_valid = l_valid_q;
    assign stick_r_valid = r_valid_q;

    // The bit the walk is at, and how far that is into each field.
    wire          cur    = report[p];
    wire [PW-1:0] d_btn  = p - btn_off;
    wire [PW-1:0] d_hat  = p - hat_off;
    wire          in_btn = btn_valid & (p >= btn_off)
                         & (d_btn < {{(PW-5){1'b0}}, btn_cnt});
    wire          in_hat = hat_valid & (p >= hat_off)
                         & (d_hat < (hat_wide ? 4 : 3));

    // The key code in the slot being looked at, and the one being looked
    // for. Slots are bytes 2 to 7 of the report.
    wire [7:0] slot_code = report[{slot + 3'd2, 3'b000} +: 8];
    reg  [7:0] want;
    always @(*) begin
        case (key)
            4'd0:    want = KEY_UP;
            4'd1:    want = KEY_DOWN;
            4'd2:    want = KEY_LEFT;
            4'd3:    want = KEY_RIGHT;
            4'd4:    want = KEY_A;
            4'd5:    want = KEY_B;
            4'd6:    want = KEY_X;
            4'd7:    want = KEY_Y;
            4'd8:    want = KEY_L;
            4'd9:    want = KEY_R;
            4'd10:   want = KEY_START;
            default: want = KEY_SELECT;
        endcase
    end

    // What the walk gathers of each axis and of each D-pad usage, a
    // register set a slot. A bit `d` below the top of an axis's range is
    // bit `7 - d` of its eight.
    wire walk_begin = (w == W_IDLE) & go;
    genvar g;
    generate
        for (g = 0; g < 6; g = g + 1) begin : g_axis
            reg  [7:0]    t;
            wire [PW-1:0] hi = ax_hi[g*PW +: PW];
            wire [PW-1:0] d  = hi - p;
            wire          in = ax_valid[g] & (p <= hi)
                             & (d < {{(PW-4){1'b0}}, ax_nb[g*4 +: 4]});
            // Signed, whichever way the descriptor had it, and zero for
            // an axis the controller has not got.
            assign ax_t[g*8 +: 8] = ax_valid[g] ? {t[7] ^ ~ax_sgn[g], t[6:0]}
                                                : 8'd0;
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n)            t <= 8'd0;
                else if (walk_begin)   t <= 8'd0;
                else if (w == W_PAD && in) t[3'd7 - d[2:0]] <= cur;
            end
        end
        for (g = 0; g < 4; g = g + 1) begin : g_dpad
            reg t;
            assign dp_t[g] = t;
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n)          t <= 1'b0;
                else if (walk_begin) t <= 1'b0;
                else if (w == W_PAD && dp_valid[g]
                         && p == dp_pos[g*PW +: PW]) t <= cur;
            end
        end
    endgenerate

    // The sticks. Z and Rz are slots 2 and 5, Rx and Ry 3 and 4.
    wire        right_z = ax_valid[2] & ax_valid[5];
    wire [7:0]  lx = ax_t[0 +: 8];
    wire [7:0]  ly = ax_t[8 +: 8];
    wire [7:0]  rx = right_z ? ax_t[16 +: 8] : ax_t[24 +: 8];
    wire [7:0]  ry = right_z ? ax_t[40 +: 8] : ax_t[32 +: 8];
    // The outer quarters of the left stick, as directions.
    wire x_low  = ax_valid[0] & (lx[7:6] == 2'b10);
    wire x_high = ax_valid[0] & (lx[7:6] == 2'b01);
    wire y_low  = ax_valid[1] & (ly[7:6] == 2'b10);
    wire y_high = ax_valid[1] & (ly[7:6] == 2'b01);

    // The hat as eighths of a turn clockwise from north. Out of range is
    // the null state.
    wire [3:0] hat_v  = hat_t - {3'd0, hat_one};
    wire [3:0] hat_8  = hat_four ? {hat_v[2:0], 1'b0} : hat_v;
    wire       hat_ok = hat_valid & (hat_four ? (hat_v < 4'd4)
                                              : (hat_v < 4'd8));
    wire hat_up    = hat_ok & (hat_8 == 4'd7 || hat_8 == 4'd0 || hat_8 == 4'd1);
    wire hat_right = hat_ok & (hat_8 >= 4'd1 && hat_8 <= 4'd3);
    wire hat_down  = hat_ok & (hat_8 >= 4'd3 && hat_8 <= 4'd5);
    wire hat_left  = hat_ok & (hat_8 >= 4'd5 && hat_8 <= 4'd7);

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            w        <= W_IDLE;
            p        <= 0;
            slot     <= 3'd0;
            key      <= 4'd0;
            was_keys <= 1'b0;
            btn_t    <= 16'd0;
            key_t    <= 12'd0;
            hat_t    <= 4'd0;
            btn_q    <= 16'd0;
            pad_q    <= 12'd0;
            sticks_q <= 32'd0;
            l_valid_q <= 1'b0;
            r_valid_q <= 1'b0;
        end else if (clear) begin
            w         <= W_IDLE;
            btn_q     <= 16'd0;
            pad_q     <= 12'd0;
            sticks_q  <= 32'd0;
            l_valid_q <= 1'b0;
            r_valid_q <= 1'b0;
        end else begin
            case (w)
                W_IDLE: begin
                    if (go) begin
                        p     <= 0;
                        slot  <= 3'd0;
                        key   <= 4'd0;
                        btn_t <= 16'd0;
                        key_t <= 12'd0;
                        hat_t <= 4'd0;
                        if (keyboard) begin
                            // ErrorRollOver in the first slot: the
                            // keyboard does not know, so neither do we.
                            if (report[23:16] != 8'h01) w <= W_KEYS;
                        end else if (!map_has_id
                                     || report[7:0] == map_id) begin
                            // Only the report the map is of.
                            w <= W_PAD;
                        end
                    end
                end
                W_PAD: begin
                    if (in_btn) btn_t[d_btn[3:0]] <= cur;
                    if (in_hat) hat_t[d_hat[1:0]] <= cur;
                    if (p == NBITS[PW-1:0] - 1'b1) begin
                        was_keys <= 1'b0;
                        w        <= W_END;
                    end else begin
                        p <= p + 1'b1;
                    end
                end
                W_KEYS: begin
                    if (slot_code == want) key_t[key] <= 1'b1;
                    if (key == 4'd11) begin
                        key <= 4'd0;
                        if (slot == 3'd5) begin
                            was_keys <= 1'b1;
                            w        <= W_END;
                        end else begin
                            slot <= slot + 3'd1;
                        end
                    end else begin
                        key <= key + 4'd1;
                    end
                end
                default: begin
                    if (was_keys) begin
                        btn_q <= {8'd0, report[7:0]};
                        pad_q <= key_t;
                    end else begin
                        btn_q <= btn_t;
                        pad_q <= {btn_t[MAP_SELECT], btn_t[MAP_START],
                                  btn_t[MAP_R], btn_t[MAP_L],
                                  btn_t[MAP_Y], btn_t[MAP_X],
                                  btn_t[MAP_B], btn_t[MAP_A],
                                  hat_right | x_high | dp_t[2],
                                  hat_left  | x_low  | dp_t[3],
                                  hat_down  | y_high | dp_t[1],
                                  hat_up    | y_low  | dp_t[0]};
                        sticks_q  <= {ry, rx, ly, lx};
                        l_valid_q <= ax_valid[0] & ax_valid[1];
                        r_valid_q <= right_z | (ax_valid[3] & ax_valid[4]);
                    end
                    w <= W_IDLE;
                end
            endcase
        end
    end
endmodule
