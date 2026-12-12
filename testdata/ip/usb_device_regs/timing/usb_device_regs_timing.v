// usb_device_regs_timing — the block behind seven pins, for a routed
// timing estimate.
//
// The block as the top of its own design has 175 pads, and a place and
// route of that times the pads. Here the processor's side of it comes off
// a shift register in the processor's clock and the transceiver's side
// off one in the transceiver's, each fed by one pin, and every output is
// registered in its own clock and folded by exclusive-or onto a pin of
// its own, so what the flow times is the block's register-to-register
// paths in each of its two clocks. It computes nothing useful and is not
// meant to be simulated or loaded on a part.
//
// **This says nothing about the ULPI pins themselves.** A transceiver
// clocks its data, `dir` and `nxt` out against its own 60 MHz, and a
// board's input and output delays on those pins are a property of the
// board; a design that uses this block constrains them there. **Nor
// about the four crossings between the two clocks**, which
// `ip/usb/usb_device_regs/README.md` lists with the constraint each
// needs: the two clocks here are two pads, and the flow times nothing
// between two pads' clocks.
module usb_device_regs_timing (
    input  wire clk,
    input  wire clk60,
    input  wire rst_n,
    input  wire si,
    input  wire si60,
    output reg  so,
    output reg  so60
);
    // req, we, addr, wdata, be.
    reg [81:0] bus_q;
    always @(posedge clk) bus_q <= {bus_q[80:0], si};

    // ulpi_data_i, ulpi_dir, ulpi_nxt, hold.
    reg [10:0] phy_q;
    always @(posedge clk60) phy_q <= {phy_q[9:0], si60};

    wire [63:0] rdata;
    wire        ready, irq_data, irq_state;
    wire [7:0]  ulpi_data_o;
    wire        ulpi_data_oe, ulpi_stp, ulpi_rst_n, active;

    usb_device_regs dut (
        .clk          (clk),
        .rst_n        (rst_n),
        .req          (bus_q[81]),
        .we           (bus_q[80]),
        .addr         (bus_q[79:72]),
        .wdata        (bus_q[63:0]),
        .be           (bus_q[71:64]),
        .rdata        (rdata),
        .ready        (ready),
        .irq_data     (irq_data),
        .irq_state    (irq_state),
        .clk60        (clk60),
        .hold         (phy_q[10]),
        .active       (active),
        .ulpi_data_i  (phy_q[7:0]),
        .ulpi_data_o  (ulpi_data_o),
        .ulpi_data_oe (ulpi_data_oe),
        .ulpi_dir     (phy_q[8]),
        .ulpi_nxt     (phy_q[9]),
        .ulpi_stp     (ulpi_stp),
        .ulpi_rst_n   (ulpi_rst_n)
    );

    reg [66:0] bus_out_q;
    always @(posedge clk) begin
        bus_out_q <= {rdata, ready, irq_data, irq_state};
        so        <= ^bus_out_q;
    end

    reg [11:0] phy_out_q;
    always @(posedge clk60) begin
        phy_out_q <= {ulpi_data_o, ulpi_data_oe, ulpi_stp, ulpi_rst_n, active};
        so60      <= ^phy_out_q;
    end
endmodule
