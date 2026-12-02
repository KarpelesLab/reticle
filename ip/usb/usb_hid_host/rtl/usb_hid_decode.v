// usb_hid_decode — one HID input report turned into buttons: a wire a
// button, held until the next report says otherwise.
//
// What it does
//   Two kinds of report, and `keyboard` says which.
//
//   **A game controller's**, laid out however its report descriptor said,
//   which `usb_hid_report` has reduced to a few positions. The report is
//   walked a bit a cycle, and each bit is put where the map says it
//   belongs: into one of sixteen buttons, into the top two bits of X or of
//   Y, or into the hat switch. One bit a cycle and one multiplexer, rather
//   than a multiplexer for every output, because a report is at most a few
//   hundred bits, arrives no more often than once a millisecond, and
//   nothing waits for it.
//
//   Directions come from both places a controller puts them, and the two
//   are ORed. An **axis** is a direction when it is in the outer quarter
//   of its range — its top two bits `00` or `11`, after the sign bit of a
//   signed axis is turned over — which a D-pad reported as an axis always
//   is and a stick is when it is pushed more than half way. Y grows
//   towards the user, so its low end is up (HID 1.11 §5.9). A **hat
//   switch** counts clockwise from north in steps of 45 degrees, or of 90
//   when it has four positions, and any value outside its range is the
//   null state, nothing pressed (HUT §4.3; HID 1.11 §5.10 and Appendix
//   D.1).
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
//   Nothing here knows about a second stick, a trigger or a key pressed
//   with a modifier; the raw report is the escape for all three.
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
    input  wire                              x_valid,
    input  wire [$clog2(REPORT_BYTES*8)-1:0] x_hi,
    input  wire                              x_signed,
    input  wire                              y_valid,
    input  wire [$clog2(REPORT_BYTES*8)-1:0] y_hi,
    input  wire                              y_signed,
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
    output wire [11:0] pad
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
    reg [1:0]  x_t, y_t;
    reg [3:0]  hat_t;

    reg [15:0] btn_q;
    reg [11:0] pad_q;

    assign btn = btn_q;
    assign pad = pad_q;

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

    // An axis as a quarter of its range, 0 the low end: a signed one has
    // its top bit turned over, which is adding half the range.
    wire [1:0] xq = {x_t[1] ^ x_signed, x_t[0]};
    wire [1:0] yq = {y_t[1] ^ y_signed, y_t[0]};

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
            x_t      <= 2'd0;
            y_t      <= 2'd0;
            hat_t    <= 4'd0;
            btn_q    <= 16'd0;
            pad_q    <= 12'd0;
        end else if (clear) begin
            w     <= W_IDLE;
            btn_q <= 16'd0;
            pad_q <= 12'd0;
        end else begin
            case (w)
                W_IDLE: begin
                    if (go) begin
                        p     <= 0;
                        slot  <= 3'd0;
                        key   <= 4'd0;
                        btn_t <= 16'd0;
                        key_t <= 12'd0;
                        x_t   <= 2'd0;
                        y_t   <= 2'd0;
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
                    if (x_valid && p == x_hi - 1'b1) x_t[0] <= cur;
                    if (x_valid && p == x_hi)        x_t[1] <= cur;
                    if (y_valid && p == y_hi - 1'b1) y_t[0] <= cur;
                    if (y_valid && p == y_hi)        y_t[1] <= cur;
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
                                  hat_right | (x_valid & (xq == 2'b11)),
                                  hat_left  | (x_valid & (xq == 2'b00)),
                                  hat_down  | (y_valid & (yq == 2'b11)),
                                  hat_up    | (y_valid & (yq == 2'b00))};
                    end
                    w <= W_IDLE;
                end
            endcase
        end
    end
endmodule
