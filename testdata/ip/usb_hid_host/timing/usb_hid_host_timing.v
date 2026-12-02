// usb_hid_host_timing — the block behind four pins, for a routed timing
// estimate.
//
// The block as the top of its own design has 150 pads, and a place and
// route of that times the pads. Here its ten ULPI inputs come off a shift
// register fed by one pin, and every output is registered and folded by
// exclusive-or onto one pin, so what the flow times is the block's own
// register-to-register paths. It computes nothing useful and is not meant
// to be simulated or loaded on a part.
//
// **This says nothing about the ULPI pins themselves.** A USB3320 clocks
// its data, `dir` and `nxt` out against its own 60 MHz and a board's
// input and output delays on those thirteen pins are a property of the
// board; a design that uses this block constrains them there.
module usb_hid_host_timing (
    input  wire clk,
    input  wire rst_n,
    input  wire si,
    output reg  so
);
    // ulpi_data_i, ulpi_dir, ulpi_nxt.
    reg [9:0] in_q;
    always @(posedge clk) in_q <= {in_q[8:0], si};

    wire [7:0]  ulpi_data_o;
    wire        ulpi_data_oe, ulpi_stp, ulpi_rst_n;
    wire        connected;
    wire        btn_up, btn_down, btn_left, btn_right;
    wire        btn_a, btn_b, btn_x, btn_y, btn_l, btn_r;
    wire        btn_start, btn_select;
    wire [15:0] btn;
    wire [7:0]  stick_lx, stick_ly, stick_rx, stick_ry;
    wire        stick_l_valid, stick_r_valid;
    wire [63:0] report;
    wire [6:0]  report_len;
    wire        report_strobe;
    wire        keyboard, mapped, unsupported;
    wire        phy_ready, attached, low_speed, hub, failed;
    wire [1:0]  line_state, vbus_state;
    wire [4:0]  stage, fail_stage;
    wire [2:0]  fail_status;

    usb_hid_host dut (
        .clk60         (clk),
        .rst_n         (rst_n),
        .en            (1'b1),
        .ulpi_data_i   (in_q[7:0]),
        .ulpi_data_o   (ulpi_data_o),
        .ulpi_data_oe  (ulpi_data_oe),
        .ulpi_dir      (in_q[8]),
        .ulpi_nxt      (in_q[9]),
        .ulpi_stp      (ulpi_stp),
        .ulpi_rst_n    (ulpi_rst_n),
        .connected     (connected),
        .btn_up        (btn_up),
        .btn_down      (btn_down),
        .btn_left      (btn_left),
        .btn_right     (btn_right),
        .btn_a         (btn_a),
        .btn_b         (btn_b),
        .btn_x         (btn_x),
        .btn_y         (btn_y),
        .btn_l         (btn_l),
        .btn_r         (btn_r),
        .btn_start     (btn_start),
        .btn_select    (btn_select),
        .btn           (btn),
        .stick_lx      (stick_lx),
        .stick_ly      (stick_ly),
        .stick_l_valid (stick_l_valid),
        .stick_rx      (stick_rx),
        .stick_ry      (stick_ry),
        .stick_r_valid (stick_r_valid),
        .report        (report),
        .report_len    (report_len),
        .report_strobe (report_strobe),
        .keyboard      (keyboard),
        .mapped        (mapped),
        .unsupported   (unsupported),
        .phy_ready     (phy_ready),
        .line_state    (line_state),
        .vbus_state    (vbus_state),
        .attached      (attached),
        .low_speed     (low_speed),
        .hub           (hub),
        .stage         (stage),
        .failed        (failed),
        .fail_stage    (fail_stage),
        .fail_status   (fail_status)
    );

    reg [170:0] out_q;
    always @(posedge clk) begin
        out_q <= {stick_lx, stick_ly, stick_rx, stick_ry,
                  stick_l_valid, stick_r_valid,
                  ulpi_data_o, ulpi_data_oe, ulpi_stp, ulpi_rst_n,
                  connected, btn_up, btn_down, btn_left, btn_right,
                  btn_a, btn_b, btn_x, btn_y, btn_l, btn_r,
                  btn_start, btn_select, btn, report, report_len,
                  report_strobe, keyboard, mapped, unsupported,
                  phy_ready, line_state, vbus_state, attached, low_speed,
                  hub, stage, failed, fail_stage, fail_status};
        so    <= ^out_q;
    end
endmodule
