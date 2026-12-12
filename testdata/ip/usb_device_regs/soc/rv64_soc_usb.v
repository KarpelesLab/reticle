// rv64_soc_usb — examples/rv64_soc's processor, boot ROM, interrupt
// controller and console with usb_device_regs as its one device, for
// tests/rv64_soc_usb.rs.
//
// `rv64_soc_base` brings its device windows out as ports, each a
// request/ready slave port and an interrupt line. This top puts the USB
// controller in the first of them and nothing in the others:
//
//   0x1001_0000   usb_device_regs' registers (the window rv64_soc gives
//                 h264_accel, which is why the ports below are named for
//                 it: the names are rv64_soc_base's, not this design's)
//   PLIC 11       irq_data
//   PLIC 12       irq_state (the line rv64_soc gives the GPU)
//
// The processor runs in `clk` and the controller's Link in `clk60`, the
// transceiver's clock; the two are unrelated here as on a board, and the
// registers cross between them inside usb_device_regs. Main memory is two
// ports out of the top, answered by the test, as in rv64_soc.
//
// Not a board: a simulation top, and a pattern for a system that wants
// the controller. Such a system gives it a window and two interrupt
// sources of its own.
module rv64_soc_usb #(
    parameter ROM_FILE       = "sw/bootrom.hex",
    parameter RAM_ABITS      = 26,
    parameter RESET_CYCLES   = 300,
    parameter SE0_CYCLES     = 150,
    parameter LINE_TRIES     = 40000,
    parameter SUSPEND_CYCLES = 180000
) (
    input  wire                 clk,
    input  wire                 rst_n,

    output wire                 uart_tx,
    input  wire                 uart_rx,

    output wire                 ram_i_req,
    output wire [RAM_ABITS-1:0] ram_i_addr,
    input  wire                 ram_i_ready,
    input  wire [63:0]          ram_i_rdata,

    output wire                 ram_d_req,
    output wire                 ram_d_we,
    output wire [RAM_ABITS-1:0] ram_d_addr,
    output wire [7:0]           ram_d_be,
    output wire [63:0]          ram_d_wdata,
    input  wire                 ram_d_ready,
    input  wire [63:0]          ram_d_rdata,

    input  wire                 clk60,
    input  wire [7:0]           ulpi_data_i,
    output wire [7:0]           ulpi_data_o,
    output wire                 ulpi_data_oe,
    input  wire                 ulpi_dir,
    input  wire                 ulpi_nxt,
    output wire                 ulpi_stp,
    output wire                 ulpi_rst_n
);
    wire        usb_req, usb_we, usb_ready;
    wire [11:0] usb_addr;
    wire [63:0] usb_wdata, usb_rdata;
    wire [7:0]  usb_be;
    wire        usb_irq_data, usb_irq_state;
    // High while the controller has the transceiver: always, here, but
    // for the first clocks after a reset.
    wire        usb_active;

    wire        gpu_s_req, trng_s_req;

    rv64_soc_base #(
        .ROM_FILE  (ROM_FILE),
        .RAM_ABITS (RAM_ABITS),
        .EXT_ZKR   (0)
    ) base (
        .clk          (clk),
        .rst_n        (rst_n),
        .uart_tx      (uart_tx),
        .uart_rx      (uart_rx),
        .ram_i_req    (ram_i_req),
        .ram_i_addr   (ram_i_addr),
        .ram_i_ready  (ram_i_ready),
        .ram_i_rdata  (ram_i_rdata),
        .ram_d_req    (ram_d_req),
        .ram_d_we     (ram_d_we),
        .ram_d_addr   (ram_d_addr),
        .ram_d_be     (ram_d_be),
        .ram_d_wdata  (ram_d_wdata),
        .ram_d_ready  (ram_d_ready),
        .ram_d_rdata  (ram_d_rdata),
        // The first device window: the USB controller.
        .h264_s_req   (usb_req),
        .h264_s_we    (usb_we),
        .h264_s_addr  (usb_addr),
        .h264_s_wdata (usb_wdata),
        .h264_s_be    (usb_be),
        .h264_s_rdata (usb_rdata),
        .h264_s_ready (usb_ready),
        .h264_m_req   (1'b0),
        .h264_m_we    (1'b0),
        .h264_m_addr  (64'd0),
        .h264_m_wdata (64'd0),
        .h264_m_be    (8'd0),
        .h264_m_rdata (),
        .h264_m_ready (),
        .h264_irq     (usb_irq_data),
        // The second: nothing there but the controller's other interrupt.
        .gpu_s_req    (gpu_s_req),
        .gpu_s_we     (),
        .gpu_s_addr   (),
        .gpu_s_wdata  (),
        .gpu_s_be     (),
        .gpu_s_rdata  (64'd0),
        .gpu_s_ready  (gpu_s_req),
        .gpu_m_req    (1'b0),
        .gpu_m_we     (1'b0),
        .gpu_m_addr   (64'd0),
        .gpu_m_wdata  (64'd0),
        .gpu_m_be     (8'd0),
        .gpu_m_rdata  (),
        .gpu_m_ready  (),
        .gpu_irq      (usb_irq_state),
        // The third: nothing.
        .trng_s_req   (trng_s_req),
        .trng_s_we    (),
        .trng_s_addr  (),
        .trng_s_wdata (),
        .trng_s_be    (),
        .trng_s_rdata (64'd0),
        .trng_s_ready (trng_s_req),
        .trng_irq     (1'b0),
        .trng_seed    (32'd0),
        .trng_seed_rd ()
    );

    usb_device_regs #(
        .RESET_CYCLES   (RESET_CYCLES),
        .SE0_CYCLES     (SE0_CYCLES),
        .LINE_TRIES     (LINE_TRIES),
        .SUSPEND_CYCLES (SUSPEND_CYCLES)
    ) usb (
        .clk          (clk),
        .rst_n        (rst_n),
        .req          (usb_req),
        .we           (usb_we),
        .addr         (usb_addr[7:0]),
        .wdata        (usb_wdata),
        .be           (usb_be),
        .rdata        (usb_rdata),
        .ready        (usb_ready),
        .irq_data     (usb_irq_data),
        .irq_state    (usb_irq_state),
        .clk60        (clk60),
        .hold         (1'b0),
        .active       (usb_active),
        .ulpi_data_i  (ulpi_data_i),
        .ulpi_data_o  (ulpi_data_o),
        .ulpi_data_oe (ulpi_data_oe),
        .ulpi_dir     (ulpi_dir),
        .ulpi_nxt     (ulpi_nxt),
        .ulpi_stp     (ulpi_stp),
        .ulpi_rst_n   (ulpi_rst_n)
    );
endmodule
