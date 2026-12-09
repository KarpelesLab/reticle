// usb_hid_pads — two players: two `usb_hid_host`s on two ULPI ports, with
// what a console wants of each brought into the console's own clock.
//
// Why two ports and not one port and a hub
//   A second pad is reached the cheapest way there is: a second copy of
//   the block on a second transceiver. Nothing in `usb_hid_host` is shared
//   or scheduled, so each player is exactly the one-pad block, tested as
//   it is, and one player's controller being unplugged, failing to
//   enumerate or turning out to be a keyboard does nothing to the other.
//   The alternative — two pads behind one hub on one port — needs a second
//   address, a second class driver's state and report map, the hub scan
//   carrying on after a device is up, and a scheduler for one pipe
//   between two devices; README.md §7 has what it would cost. A board with
//   two transceivers, which the one this library's consoles are built for
//   has, does not need it.
//
//   Each port still needs whatever `usb_hid_host` needs on its own: on a
//   board whose ports only sink VBUS, a powered hub (or another source of
//   five volts) between the port and the controller. Two ports, two of
//   those. Supplying them is not something a design can do.
//
// The two clocks, and the crossing
//   A ULPI transceiver drives its own 60 MHz clock, so the two ports are
//   two clock domains, `p1_clk60` and `p2_clk60`, unrelated to each other
//   and to `clk`, the console's. Each port's block runs entirely in its
//   own; nothing passes between the two ports at all.
//
//   What a console reads — present, twelve buttons, the left stick — is a
//   bundle of thirty bits that must arrive whole: a stick's eight bits
//   torn between two reports would be a value the controller never sent.
//   So each port's bundle crosses into `clk` by a request and acknowledge
//   (`usb_hid_pad_xfer`, below): the port's side holds a copy, toggles a
//   request, and does not change the copy until the console's side has
//   taken it and its acknowledge has come back. A two-flop synchroniser on
//   each of the two toggles is the only path between domains. A change is
//   on the console's wires some four `clk` cycles and four port cycles
//   after the block made it, which against a report a millisecond is
//   nothing; a change that comes while one is crossing waits for it and
//   then goes, so the last state always arrives.
//
//   Everything else on the ports — the transceiver's pins and the status
//   outputs a board shows on lights — is in that port's own clock, and the
//   names say which.
//
// Which is player one
//   Port 1 is `p1_*` and player one, port 2 is `p2_*` and player two,
//   always: there is no assignment by order of plugging in, so a pad moved
//   from one socket to the other changes player.
//
// What is not here
//   The right stick, the sixteen numbered buttons and the raw report: a
//   board that wants them instantiates `usb_hid_host` twice itself, as
//   this does, and takes them across the same way. `MAP_*` and `KEY_*` are
//   `usb_hid_host`'s defaults for both players.
//
//   `rst_n` is asynchronous, as `usb_hid_host`'s is, and goes to all three
//   domains; a design that takes it from a button releases it through a
//   synchroniser in each.
module usb_hid_pads #(
    // Per port: the transceiver register a board may need written, and
    // which line is full speed's J — both properties of how each port is
    // wired, so each port has its own. `usb_hid_host`'s.
    parameter [5:0]   P1_VENDOR_ADDR = 6'h00,
    parameter [7:0]   P1_VENDOR_DATA = 8'h00,
    parameter [1:0]   P1_FS_LINE     = 2'b01,
    parameter [5:0]   P2_VENDOR_ADDR = 6'h00,
    parameter [7:0]   P2_VENDOR_DATA = 8'h00,
    parameter [1:0]   P2_FS_LINE     = 2'b01,
    // Both ports': `usb_hid_host`'s, at its defaults.
    parameter integer RESET_CYCLES    = 300,
    parameter integer REG_TRIES       = 16,
    parameter integer FRAME_CYCLES    = 60000,
    parameter integer TIMEOUT_CYCLES  = 4096,
    parameter integer RETRIES         = 3,
    parameter integer TX_PER_BYTE     = 44,
    parameter integer TX_OVERHEAD     = 100,
    parameter integer GAP_CYCLES      = 12,
    parameter integer TURNAROUND      = 9,
    parameter integer LS_GAP_CYCLES   = 10,
    parameter integer LS_TURNAROUND   = 100,
    parameter integer WIRE_TOKEN_LS   = 1650,
    parameter integer DEBOUNCE_CYCLES = 6_000_000,
    parameter integer RESET_HOLD      = 3_600_000,
    parameter integer RESET_RECOVERY  = 1_200_000,
    parameter integer ADDR_SETTLE     = 300_000,
    parameter integer NAK_CYCLES      = 30_000_000,
    parameter integer DETACH_CYCLES   = 15_000,
    parameter integer HUB_POWER_WAIT  = 6_000_000,
    parameter integer HUB_RESET_WAIT  = 1_800_000,
    parameter integer HUB_SCAN_WAIT   = 600_000,
    parameter integer LOW_SPEED       = 1,
    parameter integer HUB             = 1,
    parameter integer KEYBOARD        = 1,
    parameter integer POLL_CAP        = 8,
    parameter integer LOST_POLLS      = 3
) (
    // The console's clock, which every `pN_` output below the ports'
    // status is in.
    input  wire        clk,
    input  wire        rst_n,
    // Low keeps both ports from driving anything.
    input  wire        en,

    // Port 1: its transceiver's clock and ULPI bus.
    input  wire        p1_clk60,
    input  wire [7:0]  p1_ulpi_data_i,
    output wire [7:0]  p1_ulpi_data_o,
    output wire        p1_ulpi_data_oe,
    input  wire        p1_ulpi_dir,
    input  wire        p1_ulpi_nxt,
    output wire        p1_ulpi_stp,
    output wire        p1_ulpi_rst_n,
    // Port 2: the same.
    input  wire        p2_clk60,
    input  wire [7:0]  p2_ulpi_data_i,
    output wire [7:0]  p2_ulpi_data_o,
    output wire        p2_ulpi_data_oe,
    input  wire        p2_ulpi_dir,
    input  wire        p2_ulpi_nxt,
    output wire        p2_ulpi_stp,
    output wire        p2_ulpi_rst_n,

    // Player one, in `clk`. The buttons are `usb_hid_host`'s twelve named
    // ones in this order, high while held: up, down, left, right, A, B, X,
    // Y, L, R, start, select (bit 0 to bit 11). The stick is the left one,
    // eight signed bits, Y as the report has it — pushed away negative —
    // and `p1_stick_valid` says the pad has one.
    output wire        p1_present,
    output wire [11:0] p1_buttons,
    output wire [7:0]  p1_stick_x,
    output wire [7:0]  p1_stick_y,
    output wire        p1_stick_valid,
    // Player two, in `clk`.
    output wire        p2_present,
    output wire [11:0] p2_buttons,
    output wire [7:0]  p2_stick_x,
    output wire [7:0]  p2_stick_y,
    output wire        p2_stick_valid,

    // Each port's state for a board to show, in **that port's** clock:
    // `usb_hid_host`'s outputs of the same names.
    output wire        p1_attached,
    output wire        p1_hub,
    output wire        p1_unsupported,
    output wire        p1_failed,
    output wire [4:0]  p1_stage,
    output wire        p2_attached,
    output wire        p2_hub,
    output wire        p2_unsupported,
    output wire        p2_failed,
    output wire [4:0]  p2_stage
);
    wire [29:0] p1_bundle, p2_bundle;
    wire [29:0] p1_out, p2_out;

    usb_hid_pad_port #(
        .VENDOR_ADDR (P1_VENDOR_ADDR), .VENDOR_DATA (P1_VENDOR_DATA),
        .FS_LINE (P1_FS_LINE),
        .RESET_CYCLES (RESET_CYCLES), .REG_TRIES (REG_TRIES),
        .FRAME_CYCLES (FRAME_CYCLES), .TIMEOUT_CYCLES (TIMEOUT_CYCLES),
        .RETRIES (RETRIES), .TX_PER_BYTE (TX_PER_BYTE),
        .TX_OVERHEAD (TX_OVERHEAD), .GAP_CYCLES (GAP_CYCLES),
        .TURNAROUND (TURNAROUND), .LS_GAP_CYCLES (LS_GAP_CYCLES),
        .LS_TURNAROUND (LS_TURNAROUND), .WIRE_TOKEN_LS (WIRE_TOKEN_LS),
        .DEBOUNCE_CYCLES (DEBOUNCE_CYCLES),
        .RESET_HOLD (RESET_HOLD), .RESET_RECOVERY (RESET_RECOVERY),
        .ADDR_SETTLE (ADDR_SETTLE), .NAK_CYCLES (NAK_CYCLES),
        .DETACH_CYCLES (DETACH_CYCLES), .HUB_POWER_WAIT (HUB_POWER_WAIT),
        .HUB_RESET_WAIT (HUB_RESET_WAIT), .HUB_SCAN_WAIT (HUB_SCAN_WAIT),
        .LOW_SPEED (LOW_SPEED), .HUB (HUB), .KEYBOARD (KEYBOARD),
        .POLL_CAP (POLL_CAP), .LOST_POLLS (LOST_POLLS)
    ) u_p1 (
        .clk60        (p1_clk60),
        .rst_n        (rst_n),
        .en           (en),
        .ulpi_data_i  (p1_ulpi_data_i),
        .ulpi_data_o  (p1_ulpi_data_o),
        .ulpi_data_oe (p1_ulpi_data_oe),
        .ulpi_dir     (p1_ulpi_dir),
        .ulpi_nxt     (p1_ulpi_nxt),
        .ulpi_stp     (p1_ulpi_stp),
        .ulpi_rst_n   (p1_ulpi_rst_n),
        .bundle       (p1_bundle),
        .attached     (p1_attached),
        .hub          (p1_hub),
        .unsupported  (p1_unsupported),
        .failed       (p1_failed),
        .stage        (p1_stage)
    );

    usb_hid_pad_port #(
        .VENDOR_ADDR (P2_VENDOR_ADDR), .VENDOR_DATA (P2_VENDOR_DATA),
        .FS_LINE (P2_FS_LINE),
        .RESET_CYCLES (RESET_CYCLES), .REG_TRIES (REG_TRIES),
        .FRAME_CYCLES (FRAME_CYCLES), .TIMEOUT_CYCLES (TIMEOUT_CYCLES),
        .RETRIES (RETRIES), .TX_PER_BYTE (TX_PER_BYTE),
        .TX_OVERHEAD (TX_OVERHEAD), .GAP_CYCLES (GAP_CYCLES),
        .TURNAROUND (TURNAROUND), .LS_GAP_CYCLES (LS_GAP_CYCLES),
        .LS_TURNAROUND (LS_TURNAROUND), .WIRE_TOKEN_LS (WIRE_TOKEN_LS),
        .DEBOUNCE_CYCLES (DEBOUNCE_CYCLES),
        .RESET_HOLD (RESET_HOLD), .RESET_RECOVERY (RESET_RECOVERY),
        .ADDR_SETTLE (ADDR_SETTLE), .NAK_CYCLES (NAK_CYCLES),
        .DETACH_CYCLES (DETACH_CYCLES), .HUB_POWER_WAIT (HUB_POWER_WAIT),
        .HUB_RESET_WAIT (HUB_RESET_WAIT), .HUB_SCAN_WAIT (HUB_SCAN_WAIT),
        .LOW_SPEED (LOW_SPEED), .HUB (HUB), .KEYBOARD (KEYBOARD),
        .POLL_CAP (POLL_CAP), .LOST_POLLS (LOST_POLLS)
    ) u_p2 (
        .clk60        (p2_clk60),
        .rst_n        (rst_n),
        .en           (en),
        .ulpi_data_i  (p2_ulpi_data_i),
        .ulpi_data_o  (p2_ulpi_data_o),
        .ulpi_data_oe (p2_ulpi_data_oe),
        .ulpi_dir     (p2_ulpi_dir),
        .ulpi_nxt     (p2_ulpi_nxt),
        .ulpi_stp     (p2_ulpi_stp),
        .ulpi_rst_n   (p2_ulpi_rst_n),
        .bundle       (p2_bundle),
        .attached     (p2_attached),
        .hub          (p2_hub),
        .unsupported  (p2_unsupported),
        .failed       (p2_failed),
        .stage        (p2_stage)
    );

    usb_hid_pad_xfer #(.W (30)) u_x1 (
        .rst_n (rst_n),
        .sclk  (p1_clk60),
        .d     (p1_bundle),
        .dclk  (clk),
        .q     (p1_out)
    );

    usb_hid_pad_xfer #(.W (30)) u_x2 (
        .rst_n (rst_n),
        .sclk  (p2_clk60),
        .d     (p2_bundle),
        .dclk  (clk),
        .q     (p2_out)
    );

    // A bundle is {stick valid, Y, X, buttons, present}.
    assign p1_present     = p1_out[0];
    assign p1_buttons     = p1_out[12:1];
    assign p1_stick_x     = p1_out[20:13];
    assign p1_stick_y     = p1_out[28:21];
    assign p1_stick_valid = p1_out[29];
    assign p2_present     = p2_out[0];
    assign p2_buttons     = p2_out[12:1];
    assign p2_stick_x     = p2_out[20:13];
    assign p2_stick_y     = p2_out[28:21];
    assign p2_stick_valid = p2_out[29];
endmodule

// One port: `usb_hid_host` with what a console reads packed into a bundle,
// all in the port's clock.
module usb_hid_pad_port #(
    parameter [5:0]   VENDOR_ADDR     = 6'h00,
    parameter [7:0]   VENDOR_DATA     = 8'h00,
    parameter [1:0]   FS_LINE         = 2'b01,
    parameter integer RESET_CYCLES    = 300,
    parameter integer REG_TRIES       = 16,
    parameter integer FRAME_CYCLES    = 60000,
    parameter integer TIMEOUT_CYCLES  = 4096,
    parameter integer RETRIES         = 3,
    parameter integer TX_PER_BYTE     = 44,
    parameter integer TX_OVERHEAD     = 100,
    parameter integer GAP_CYCLES      = 12,
    parameter integer TURNAROUND      = 9,
    parameter integer LS_GAP_CYCLES   = 10,
    parameter integer LS_TURNAROUND   = 100,
    parameter integer WIRE_TOKEN_LS   = 1650,
    parameter integer DEBOUNCE_CYCLES = 6_000_000,
    parameter integer RESET_HOLD      = 3_600_000,
    parameter integer RESET_RECOVERY  = 1_200_000,
    parameter integer ADDR_SETTLE     = 300_000,
    parameter integer NAK_CYCLES      = 30_000_000,
    parameter integer DETACH_CYCLES   = 15_000,
    parameter integer HUB_POWER_WAIT  = 6_000_000,
    parameter integer HUB_RESET_WAIT  = 1_800_000,
    parameter integer HUB_SCAN_WAIT   = 600_000,
    parameter integer LOW_SPEED       = 1,
    parameter integer HUB             = 1,
    parameter integer KEYBOARD        = 1,
    parameter integer POLL_CAP        = 8,
    parameter integer LOST_POLLS      = 3
) (
    input  wire        clk60,
    input  wire        rst_n,
    input  wire        en,
    input  wire [7:0]  ulpi_data_i,
    output wire [7:0]  ulpi_data_o,
    output wire        ulpi_data_oe,
    input  wire        ulpi_dir,
    input  wire        ulpi_nxt,
    output wire        ulpi_stp,
    output wire        ulpi_rst_n,
    output wire [29:0] bundle,
    output wire        attached,
    output wire        hub,
    output wire        unsupported,
    output wire        failed,
    output wire [4:0]  stage
);
    wire        connected, stick_l_valid;
    wire [7:0]  stick_lx, stick_ly;
    wire        b_up, b_down, b_left, b_right, b_a, b_b, b_x, b_y;
    wire        b_l, b_r, b_start, b_select;

    usb_hid_host #(
        .RESET_CYCLES (RESET_CYCLES), .VENDOR_ADDR (VENDOR_ADDR),
        .VENDOR_DATA (VENDOR_DATA), .REG_TRIES (REG_TRIES),
        .FRAME_CYCLES (FRAME_CYCLES), .TIMEOUT_CYCLES (TIMEOUT_CYCLES),
        .RETRIES (RETRIES), .TX_PER_BYTE (TX_PER_BYTE),
        .TX_OVERHEAD (TX_OVERHEAD), .GAP_CYCLES (GAP_CYCLES),
        .TURNAROUND (TURNAROUND), .LS_GAP_CYCLES (LS_GAP_CYCLES),
        .LS_TURNAROUND (LS_TURNAROUND), .WIRE_TOKEN_LS (WIRE_TOKEN_LS),
        .DEBOUNCE_CYCLES (DEBOUNCE_CYCLES),
        .RESET_HOLD (RESET_HOLD), .RESET_RECOVERY (RESET_RECOVERY),
        .ADDR_SETTLE (ADDR_SETTLE), .NAK_CYCLES (NAK_CYCLES),
        .DETACH_CYCLES (DETACH_CYCLES), .HUB_POWER_WAIT (HUB_POWER_WAIT),
        .HUB_RESET_WAIT (HUB_RESET_WAIT), .HUB_SCAN_WAIT (HUB_SCAN_WAIT),
        .FS_LINE (FS_LINE), .LOW_SPEED (LOW_SPEED), .HUB (HUB),
        .KEYBOARD (KEYBOARD), .POLL_CAP (POLL_CAP), .LOST_POLLS (LOST_POLLS)
    ) u_host (
        .clk60         (clk60),
        .rst_n         (rst_n),
        .en            (en),
        .ulpi_data_i   (ulpi_data_i),
        .ulpi_data_o   (ulpi_data_o),
        .ulpi_data_oe  (ulpi_data_oe),
        .ulpi_dir      (ulpi_dir),
        .ulpi_nxt      (ulpi_nxt),
        .ulpi_stp      (ulpi_stp),
        .ulpi_rst_n    (ulpi_rst_n),
        .connected     (connected),
        .btn_up        (b_up),
        .btn_down      (b_down),
        .btn_left      (b_left),
        .btn_right     (b_right),
        .btn_a         (b_a),
        .btn_b         (b_b),
        .btn_x         (b_x),
        .btn_y         (b_y),
        .btn_l         (b_l),
        .btn_r         (b_r),
        .btn_start     (b_start),
        .btn_select    (b_select),
        .btn           (),
        .stick_lx      (stick_lx),
        .stick_ly      (stick_ly),
        .stick_l_valid (stick_l_valid),
        .stick_rx      (),
        .stick_ry      (),
        .stick_r_valid (),
        .report        (),
        .report_len    (),
        .report_strobe (),
        .keyboard      (),
        .mapped        (),
        .unsupported   (unsupported),
        .phy_ready     (),
        .line_state    (),
        .vbus_state    (),
        .attached      (attached),
        .low_speed     (),
        .hub           (hub),
        .stage         (stage),
        .failed        (failed),
        .fail_stage    (),
        .fail_status   ()
    );

    assign bundle = {stick_l_valid, stick_ly, stick_lx,
                     b_select, b_start, b_r, b_l, b_y, b_x, b_b, b_a,
                     b_right, b_left, b_down, b_up, connected};
endmodule

// A bundle of `W` bits from `sclk` to `dclk`, whole: a request and
// acknowledge by toggles, each through two flip-flops. `hold` changes only
// while the two toggles agree, which is when the far side is not reading
// it, so the far side never takes it mid-change.
module usb_hid_pad_xfer #(
    parameter integer W = 30
) (
    input  wire         rst_n,
    input  wire         sclk,
    input  wire [W-1:0] d,
    input  wire         dclk,
    output reg  [W-1:0] q
);
    reg [W-1:0] hold;
    reg         req;
    reg [1:0]   ack_sync;
    reg [1:0]   req_sync;
    reg         ack;

    always @(posedge sclk or negedge rst_n) begin
        if (!rst_n) begin
            hold     <= {W{1'b0}};
            req      <= 1'b0;
            ack_sync <= 2'b00;
        end else begin
            ack_sync <= {ack_sync[0], ack};
            if (req == ack_sync[1] && d != hold) begin
                hold <= d;
                req  <= ~req;
            end
        end
    end

    always @(posedge dclk or negedge rst_n) begin
        if (!rst_n) begin
            req_sync <= 2'b00;
            ack      <= 1'b0;
            q        <= {W{1'b0}};
        end else begin
            req_sync <= {req_sync[0], req};
            if (req_sync[1] != ack) begin
                q   <= hold;
                ack <= req_sync[1];
            end
        end
    end
endmodule
