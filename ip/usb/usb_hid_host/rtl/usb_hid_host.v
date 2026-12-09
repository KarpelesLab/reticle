// usb_hid_host — a game controller, or a keyboard used as one, read over
// USB and brought out as wires: one bit a button, for as long as it is
// held.
//
// What it does
//   Two blocks and the wires between them. `usb_host_port`, from
//   `ip/usb/usb_host_ulpi`, is a USB host behind a ULPI transceiver — the
//   bus, the frames, the reset, the enumeration — built here with all
//   three of the things that make it a port to be used rather than looked
//   at: it talks to a **low-speed** device as well as a full-speed one, it
//   **goes round again** when the device is unplugged or stops answering,
//   and it drives **one hub** to reach the first device behind it.
//   `usb_hid_class` is the HID class on that port's pipe, and its header
//   says what it asks a device and what it makes of the answers.
//
//   Plug a controller in and, some hundreds of milliseconds later,
//   `connected` rises and the twelve button outputs follow the controller.
//   Unplug it and they all fall with `connected`. Nothing has to be
//   strobed, acknowledged or reset in between.
//
//   The buttons a console wants are named, and the two sticks are four
//   signed bytes. `btn` is all sixteen HID buttons for a board that
//   numbers them its own way, and `report` is the last report whole, for
//   a board that wants something this did not decode — a trigger, a
//   keyboard's other keys.
//
// What it does not do
//   Everything `usb_hid_class`, `usb_hid_report` and `usb_host_enum` say
//   they do not, and the short list is: not XInput; no output reports; one
//   device, so not two pads behind one hub; and a report descriptor read
//   for six axes, one hat, the D-pad usages and the Button page, not
//   parsed in general.
//
//   **It does not switch VBUS and it does not read a switch.** A port that
//   has to supply power needs a board that does it. On a board whose port
//   only sinks, the device needs a powered hub in between, which is the
//   case `HUB` is there for.
//
//   The clock is the transceiver's 60 MHz and everything here is in it.
//   The eight data lines are split into `ulpi_data_i`, `ulpi_data_o` and
//   `ulpi_data_oe`, as every bidirectional pin in this library is, and the
//   three-state buffers belong to the top of the design.
//
//   **One arrangement has run on a part** (issue #18): a USB3320 on an
//   XC7A100T, a powered hub, and a low-speed pad on the hub's port 4, which
//   enumerated and delivered its buttons once the SETUP-to-DATA timing,
//   `NAK_CYCLES`, `WIRE_TOKEN_LS` and the hub-port skip of that issue were
//   in. Everything else has only been simulated, against a model of a
//   transceiver and of five devices written here from the same documents as
//   the block itself; README.md says exactly what that does and does not
//   establish, and that the hardware is one board, one hub and one pad.
module usb_hid_host #(
    // `usb_ulpi_host_link`'s. `VENDOR_ADDR` and `VENDOR_DATA` are one
    // transceiver register a board may need written — the one that
    // exchanges DP and DM, where a board crosses them.
    parameter integer RESET_CYCLES = 300,
    parameter [5:0]   VENDOR_ADDR  = 6'h00,
    parameter [7:0]   VENDOR_DATA  = 8'h00,
    parameter integer REG_TRIES    = 16,
    // `usb_host_sie`'s. `TX_PER_BYTE`, `TX_OVERHEAD`, `LS_GAP_CYCLES` and
    // `WIRE_TOKEN_LS` are hardware-measured (issue #18); the engine's header
    // is where the measurement is written down.
    parameter integer FRAME_CYCLES   = 60000,
    parameter integer TIMEOUT_CYCLES = 4096,
    parameter integer RETRIES        = 3,
    parameter integer TX_PER_BYTE    = 44,
    parameter integer TX_OVERHEAD    = 100,
    parameter integer GAP_CYCLES     = 12,
    parameter integer TURNAROUND     = 9,
    parameter integer LS_GAP_CYCLES  = 10,
    parameter integer LS_TURNAROUND  = 100,
    parameter integer WIRE_TOKEN_LS  = 1650,
    // `usb_host_enum`'s. These are the waits USB measures in
    // milliseconds, and a simulation makes them small. `NAK_CYCLES` is
    // hardware-measured (issue #18).
    parameter integer DEBOUNCE_CYCLES = 6_000_000,
    parameter integer RESET_HOLD      = 3_600_000,
    parameter integer RESET_RECOVERY  = 1_200_000,
    parameter integer ADDR_SETTLE     = 300_000,
    parameter integer NAK_CYCLES      = 30_000_000,
    parameter integer DETACH_CYCLES   = 15_000,
    parameter integer HUB_POWER_WAIT  = 6_000_000,
    parameter integer HUB_RESET_WAIT  = 1_800_000,
    parameter integer HUB_SCAN_WAIT   = 600_000,
    parameter [6:0]   DEV_ADDR        = 7'd1,
    parameter [1:0]   FS_LINE         = 2'b01,
    // What the port will talk to.
    parameter integer LOW_SPEED = 1,
    parameter integer HUB       = 1,
    // `usb_hid_class`'s. `REPORT_BYTES` is 8, 16 or 32.
    parameter integer LEN_W        = 10,
    parameter integer REPORT_BYTES = 8,
    parameter integer KEYBOARD     = 1,
    parameter integer POLL_CAP     = 8,
    parameter integer LOST_POLLS   = 3,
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
    input  wire       clk60,
    input  wire       rst_n,
    // Low keeps the port from driving anything: no reset, no frame.
    input  wire       en,

    // The ULPI bus to the transceiver.
    input  wire [7:0] ulpi_data_i,
    output wire [7:0] ulpi_data_o,
    output wire       ulpi_data_oe,
    input  wire       ulpi_dir,
    input  wire       ulpi_nxt,
    output wire       ulpi_stp,
    output wire       ulpi_rst_n,

    // A HID device is there and being read.
    output wire       connected,

    // The buttons, high while held.
    output wire       btn_up,
    output wire       btn_down,
    output wire       btn_left,
    output wire       btn_right,
    output wire       btn_a,
    output wire       btn_b,
    output wire       btn_x,
    output wire       btn_y,
    output wire       btn_l,
    output wire       btn_r,
    output wire       btn_start,
    output wire       btn_select,
    // The sixteen HID buttons in the report's own order, or a keyboard's
    // modifier byte in the low eight.
    output wire [15:0] btn,

    // The sticks, each axis eight signed bits with zero in the middle,
    // -128 at the low end of the descriptor's range and 127 at the high.
    // Y is as the report has it: pushed away is negative. A stick is
    // valid when the controller's descriptor had both of its axes; the
    // right one is Z and Rz, or Rx and Ry on a pad without those.
    output wire [7:0]  stick_lx,
    output wire [7:0]  stick_ly,
    output wire        stick_l_valid,
    output wire [7:0]  stick_rx,
    output wire [7:0]  stick_ry,
    output wire        stick_r_valid,

    // The last report, whole, zero beyond `report_len`; `report_strobe`
    // is the cycle it changed.
    output wire [REPORT_BYTES*8-1:0] report,
    output wire [6:0]  report_len,
    output wire        report_strobe,

    // What kind of device it turned out to be: a keyboard in boot
    // protocol; a controller whose report descriptor gave a map; a device
    // with no HID interface at all, which is what an XInput pad is.
    output wire       keyboard,
    output wire       mapped,
    output wire       unsupported,

    // The port, for a board that wants to show why nothing is happening.
    // With a hub on the port, `hub_port` is the port being reached and
    // `pst_enable`/`pst_ls` are two bits of its last-read status — together
    // they are what shows a non-controller behind a hub being passed over
    // so the ports after it are still scanned (issue #18).
    output wire       phy_ready,
    output wire [1:0] line_state,
    output wire [1:0] vbus_state,
    output wire       attached,
    output wire       low_speed,
    output wire       hub,
    output wire [3:0] hub_port,
    output wire       pst_enable,
    output wire       pst_ls,
    output wire [4:0] stage,
    output wire       failed,
    output wire [4:0] fail_stage,
    output wire [2:0] fail_status
);
    wire        up, sof_sent;
    wire [15:0] cfg_total;
    wire        c_start, c_lost, c_busy, c_done, c_rx_toggle, c_valid;
    wire [1:0]  c_kind;
    wire [63:0] c_setup;
    wire [3:0]  c_endp;
    wire [2:0]  c_status;
    wire [6:0]  c_rx_len;
    wire [7:0]  c_data;
    wire [LEN_W-1:0] c_index;
    wire [11:0] pad;
    wire [31:0] sticks;

    usb_host_port #(
        .RESET_CYCLES    (RESET_CYCLES),
        .VENDOR_ADDR     (VENDOR_ADDR),
        .VENDOR_DATA     (VENDOR_DATA),
        .REG_TRIES       (REG_TRIES),
        .FRAME_CYCLES    (FRAME_CYCLES),
        .TIMEOUT_CYCLES  (TIMEOUT_CYCLES),
        .RETRIES         (RETRIES),
        .TX_PER_BYTE     (TX_PER_BYTE),
        .TX_OVERHEAD     (TX_OVERHEAD),
        .GAP_CYCLES      (GAP_CYCLES),
        .TURNAROUND      (TURNAROUND),
        .LS_GAP_CYCLES   (LS_GAP_CYCLES),
        .LS_TURNAROUND   (LS_TURNAROUND),
        .WIRE_TOKEN_LS   (WIRE_TOKEN_LS),
        .DEBOUNCE_CYCLES (DEBOUNCE_CYCLES),
        .RESET_HOLD      (RESET_HOLD),
        .RESET_RECOVERY  (RESET_RECOVERY),
        .ADDR_SETTLE     (ADDR_SETTLE),
        .NAK_CYCLES      (NAK_CYCLES),
        .DEV_ADDR        (DEV_ADDR),
        .FS_LINE         (FS_LINE),
        .LOW_SPEED       (LOW_SPEED),
        .REARM           (1),
        .DETACH_CYCLES   (DETACH_CYCLES),
        .HUB             (HUB),
        .HUB_POWER_WAIT  (HUB_POWER_WAIT),
        .HUB_RESET_WAIT  (HUB_RESET_WAIT),
        .HUB_SCAN_WAIT   (HUB_SCAN_WAIT),
        .LEN_W           (LEN_W)
    ) u_port (
        .clk60        (clk60),
        .rst_n        (rst_n),
        .ulpi_data_i  (ulpi_data_i),
        .ulpi_data_o  (ulpi_data_o),
        .ulpi_data_oe (ulpi_data_oe),
        .ulpi_dir     (ulpi_dir),
        .ulpi_nxt     (ulpi_nxt),
        .ulpi_stp     (ulpi_stp),
        .ulpi_rst_n   (ulpi_rst_n),
        .phy_ready    (phy_ready),
        .rx_cmd       (),
        .rx_cmd_seen  (),
        .line_state   (line_state),
        .vbus_state   (vbus_state),
        .id_pin       (),
        .enum_en      (en),
        // The register port is the enumeration's from the start: this
        // block has no probing of its own to do.
        .reg_start    (1'b0),
        .reg_write    (1'b0),
        .reg_addr     (6'd0),
        .reg_wdata    (8'd0),
        .reg_rdata    (),
        .reg_done     (),
        .reg_ok       (),
        .reg_busy     (),
        // The class raises `unsupported` for a device it cannot use. Behind
        // a hub that means pass the port over and reach the next; on a
        // device straight on the port it has no effect (issue #18).
        .skip         (unsupported),
        .frame        (),
        .sof_sent     (sof_sent),
        .stage        (stage),
        .attached     (attached),
        .low_speed    (low_speed),
        .up           (up),
        .failed       (failed),
        .fail_stage   (fail_stage),
        .fail_status  (fail_status),
        .dev_addr     (),
        .maxpkt0      (),
        .cfg_total    (cfg_total),
        .cfg_value    (),
        .hub          (hub),
        .hub_port     (hub_port),
        .pst_enable   (pst_enable),
        .pst_ls       (pst_ls),
        .desc_data    (),
        .desc_valid   (),
        .desc_index   (),
        .desc_tag     (),
        .desc_done    (),
        .desc_len     (),
        .c_start      (c_start),
        .c_kind       (c_kind),
        .c_setup      (c_setup),
        .c_endp       (c_endp),
        .c_lost       (c_lost),
        .c_busy       (c_busy),
        .c_done       (c_done),
        .c_status     (c_status),
        .c_rx_len     (c_rx_len),
        .c_rx_toggle  (c_rx_toggle),
        .c_data       (c_data),
        .c_valid      (c_valid),
        .c_index      (c_index)
    );

    usb_hid_class #(
        .LEN_W        (LEN_W),
        .REPORT_BYTES (REPORT_BYTES),
        .KEYBOARD     (KEYBOARD),
        .POLL_CAP     (POLL_CAP),
        .LOST_POLLS   (LOST_POLLS),
        .MAP_A (MAP_A), .MAP_B (MAP_B), .MAP_X (MAP_X), .MAP_Y (MAP_Y),
        .MAP_L (MAP_L), .MAP_R (MAP_R),
        .MAP_SELECT (MAP_SELECT), .MAP_START (MAP_START),
        .KEY_UP (KEY_UP), .KEY_DOWN (KEY_DOWN),
        .KEY_LEFT (KEY_LEFT), .KEY_RIGHT (KEY_RIGHT),
        .KEY_A (KEY_A), .KEY_B (KEY_B), .KEY_X (KEY_X), .KEY_Y (KEY_Y),
        .KEY_L (KEY_L), .KEY_R (KEY_R),
        .KEY_START (KEY_START), .KEY_SELECT (KEY_SELECT)
    ) u_class (
        .clk           (clk60),
        .rst_n         (rst_n),
        .up            (up),
        .cfg_total     (cfg_total),
        .sof_sent      (sof_sent),
        .c_start       (c_start),
        .c_kind        (c_kind),
        .c_setup       (c_setup),
        .c_endp        (c_endp),
        .c_lost        (c_lost),
        .c_busy        (c_busy),
        .c_done        (c_done),
        .c_status      (c_status),
        .c_rx_len      (c_rx_len),
        .c_rx_toggle   (c_rx_toggle),
        .c_data        (c_data),
        .c_valid       (c_valid),
        .c_index       (c_index),
        .connected     (connected),
        .keyboard      (keyboard),
        .mapped        (mapped),
        .unsupported   (unsupported),
        .report        (report),
        .report_len    (report_len),
        .report_strobe (report_strobe),
        .btn           (btn),
        .pad           (pad),
        .sticks        (sticks),
        .stick_l_valid (stick_l_valid),
        .stick_r_valid (stick_r_valid)
    );

    assign stick_lx = sticks[7:0];
    assign stick_ly = sticks[15:8];
    assign stick_rx = sticks[23:16];
    assign stick_ry = sticks[31:24];

    assign btn_up     = pad[0];
    assign btn_down   = pad[1];
    assign btn_left   = pad[2];
    assign btn_right  = pad[3];
    assign btn_a      = pad[4];
    assign btn_b      = pad[5];
    assign btn_x      = pad[6];
    assign btn_y      = pad[7];
    assign btn_l      = pad[8];
    assign btn_r      = pad[9];
    assign btn_start  = pad[10];
    assign btn_select = pad[11];
endmodule
