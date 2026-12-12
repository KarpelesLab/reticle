// usb_device_regs — a full-speed USB device controller for a processor:
// packets in hardware, everything above them in software.
//
// What it does
//   `usb_device_regs_core` is the device — a ULPI transceiver below it,
//   the address, the toggles, the handshakes and four 64-byte buffers in
//   it, and a set of registers — and it runs in the transceiver's 60 MHz
//   clock, because ULPI gives a Link a handful of those clocks to answer
//   in. This block puts its registers on the request/ready port
//   `riscv_clint`, `riscv_plic` and `uart16550` have (their READMEs, "The
//   bus"), in **the processor's clock**:
//
//     req, we, addr, wdata, be    held by the master until `ready`
//     rdata, ready                `ready` for one clock; the edge that
//                                 sees it is the transfer
//
//   An access crosses to `clk60` and its answer crosses back through one
//   `usb_device_regs_xing`: a request toggle, an answer toggle, and the
//   words held still. It costs about three clocks of each domain on top of
//   the register's own one to nine. `README.md` in this package lists
//   every signal that crosses and the constraint each needs.
//
//   `irq_data` and `irq_state` are levels, in `clk`, each through two
//   flip-flops: a packet has moved, and the bus has changed state. A
//   write that clears the last pending bit has taken its interrupt down
//   by the time its `ready` is seen.
//
//   `addr` is the byte address in a 256-byte window; bits 2:0 are not
//   looked at, and a register is the doubleword. `be` is not looked at
//   either except where the table says: the low three bytes of CTRL,
//   IPEND, IENABLE and the buffers' control registers are written by
//   lanes, and a data register moves one byte for each lane from lane 0,
//   so a byte, halfword, word or doubleword access moves 1, 2, 4 or 8.
//
//   A TRANSCEIVER WITH NO CLOCK must not stop a processor. If `clk60`
//   does not answer an access within BUS_TIMEOUT clocks of `clk`, the
//   access ends anyway — a read with zero, which no register of a live
//   controller reads as at address 0 — and so does every access after it
//   until the lost one has come home. `BUS_TIMEOUT = 0` waits for ever.
//
//   `CDC = 0` is the same block for a processor that runs in the 60 MHz
//   clock itself: `clk` and `clk60` are then one net, the crossing and
//   the timeout are not built, and an access is three clocks, or up to
//   eleven for a data register.
//
//   `hold`, in any clock, keeps the controller off the bus with every
//   ULPI output released, for a design whose transceiver another core
//   also uses; `active`, in `clk60`, is high while this block has the
//   bus. `usb_device_regs_core` says exactly what is released and how two
//   cores are joined.
//
// What it does not do
//   No enumeration, no descriptor, no class: those are the processor's.
//   No DMA: a packet's bytes go through a data register, eight an access.
//   Register indices 14 to 31 are free — they read zero and ignore
//   writes — and are where a command that hands a buffer on without the
//   processor would go.
//
//   One reset, `rst_n`, asynchronous and active low; each clock's half
//   comes out of it through its own two flip-flops.
module usb_device_regs #(
    // 1: `clk` is any clock. 0: `clk` is `clk60`.
    parameter        CDC            = 1,
    // Clocks of `clk` an access may wait for `clk60`; 0 is for ever.
    parameter        BUS_TIMEOUT    = 1024,
    parameter        RESET_CYCLES   = 300,
    parameter        SE0_CYCLES     = 150,
    parameter        LINE_TRIES     = 40000,
    parameter [5:0]  VENDOR_ADDR    = 6'h00,
    parameter [7:0]  VENDOR_DATA    = 8'h00,
    parameter [6:0]  TURNAROUND     = 7'd9,
    parameter        SUSPEND_CYCLES = 180000,
    parameter [3:0]  BULK_OUT_EP    = 4'd1,
    parameter [3:0]  BULK_IN_EP     = 4'd1,
    parameter [3:0]  INT_IN_EP      = 4'd2
) (
    // The processor's side.
    input  wire        clk,
    input  wire        rst_n,
    input  wire        req,
    input  wire        we,
    input  wire [7:0]  addr,
    input  wire [63:0] wdata,
    input  wire [7:0]  be,
    output wire [63:0] rdata,
    output wire        ready,
    output wire        irq_data,
    output wire        irq_state,

    // The transceiver's side.
    input  wire        clk60,
    input  wire        hold,
    output wire        active,
    input  wire [7:0]  ulpi_data_i,
    output wire [7:0]  ulpi_data_o,
    output wire        ulpi_data_oe,
    input  wire        ulpi_dir,
    input  wire        ulpi_nxt,
    output wire        ulpi_stp,
    output wire        ulpi_rst_n
);
    // {we, the register's index, be, wdata}.
    localparam REQ_W = 1 + 5 + 8 + 64;

    // Each clock's reset: asserted with `rst_n`, released on its own edge.
    reg [1:0] rst_bus_q;
    reg [1:0] rst_phy_q;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) rst_bus_q <= 2'b00;
        else        rst_bus_q <= {rst_bus_q[0], 1'b1};
    end
    always @(posedge clk60 or negedge rst_n) begin
        if (!rst_n) rst_phy_q <= 2'b00;
        else        rst_phy_q <= {rst_phy_q[0], 1'b1};
    end
    wire rst_bus_n = rst_bus_q[1];
    wire rst_phy_n = rst_phy_q[1];

    wire             r_go;
    wire [REQ_W-1:0] r_req;
    wire             r_done;
    wire [63:0]      r_rdata;
    wire             c_irq_data, c_irq_state;
    wire             hold_phy;

    cdc_sync #(
        .WIDTH  (1),
        .STAGES (2),
        .INIT   (1)
    ) u_hold (
        .clk   (clk60),
        .rst_n (rst_phy_n),
        .d     (hold),
        .q     (hold_phy)
    );

    usb_device_regs_core #(
        .RESET_CYCLES   (RESET_CYCLES),
        .SE0_CYCLES     (SE0_CYCLES),
        .LINE_TRIES     (LINE_TRIES),
        .VENDOR_ADDR    (VENDOR_ADDR),
        .VENDOR_DATA    (VENDOR_DATA),
        .TURNAROUND     (TURNAROUND),
        .SUSPEND_CYCLES (SUSPEND_CYCLES),
        .BULK_OUT_EP    (BULK_OUT_EP),
        .BULK_IN_EP     (BULK_IN_EP),
        .INT_IN_EP      (INT_IN_EP)
    ) u_core (
        .clk          (clk60),
        .rst_n        (rst_phy_n),
        .hold         (hold_phy),
        .active       (active),
        .ulpi_data_i  (ulpi_data_i),
        .ulpi_data_o  (ulpi_data_o),
        .ulpi_data_oe (ulpi_data_oe),
        .ulpi_dir     (ulpi_dir),
        .ulpi_nxt     (ulpi_nxt),
        .ulpi_stp     (ulpi_stp),
        .ulpi_rst_n   (ulpi_rst_n),
        .r_go         (r_go),
        .r_we         (r_req[77]),
        .r_idx        (r_req[76:72]),
        .r_be         (r_req[71:64]),
        .r_wdata      (r_req[63:0]),
        .r_done       (r_done),
        .r_rdata      (r_rdata),
        .irq_data     (c_irq_data),
        .irq_state    (c_irq_state)
    );

    wire [REQ_W-1:0] bus_req = {we, addr[7:3], be, wdata};

    // An access wanted and not yet begun: `ready` is this block's own
    // answer to the request still on the port.
    reg  busy;
    reg  ready_q;
    wire want = req & ~ready_q & ~busy;

    assign ready = ready_q;

    generate
        if (CDC != 0) begin : crossed
            wire        x_busy, x_done;
            wire [63:0] x_ans;
            reg  [63:0] rdata_q;
            reg  [15:0] waited;

            usb_device_regs_xing #(
                .REQ_W (REQ_W),
                .ANS_W (64)
            ) u_xing (
                .a_clk   (clk),
                .a_rst_n (rst_bus_n),
                .a_go    (want & ~x_busy),
                .a_req   (bus_req),
                .a_busy  (x_busy),
                .a_done  (x_done),
                .a_ans   (x_ans),
                .b_clk   (clk60),
                .b_rst_n (rst_phy_n),
                .b_go    (r_go),
                .b_req   (r_req),
                .b_done  (r_done),
                .b_ans   (r_rdata)
            );

            always @(posedge clk or negedge rst_bus_n) begin
                if (!rst_bus_n) begin
                    busy    <= 1'b0;
                    ready_q <= 1'b0;
                    rdata_q <= 64'd0;
                    waited  <= 16'd0;
                end else begin
                    ready_q <= 1'b0;
                    if (want) begin
                        if (x_busy) begin
                            // An access that was given up on is still out
                            // there: this one is not made at all.
                            ready_q <= 1'b1;
                            rdata_q <= 64'd0;
                        end else begin
                            busy   <= 1'b1;
                            waited <= 16'd0;
                        end
                    end else if (busy) begin
                        if (x_done) begin
                            busy    <= 1'b0;
                            ready_q <= 1'b1;
                            rdata_q <= x_ans;
                        end else if (BUS_TIMEOUT != 0 && waited == BUS_TIMEOUT - 1) begin
                            busy    <= 1'b0;
                            ready_q <= 1'b1;
                            rdata_q <= 64'd0;
                        end else begin
                            waited <= waited + 16'd1;
                        end
                    end
                end
            end

            assign rdata = rdata_q;

            // Two lines, two synchronisers: each is its own signal, and
            // nothing reads the pair as one value.
            cdc_sync #(
                .WIDTH  (1),
                .STAGES (2),
                .INIT   (0)
            ) u_irq_data (
                .clk   (clk),
                .rst_n (rst_bus_n),
                .d     (c_irq_data),
                .q     (irq_data)
            );

            cdc_sync #(
                .WIDTH  (1),
                .STAGES (2),
                .INIT   (0)
            ) u_irq_state (
                .clk   (clk),
                .rst_n (rst_bus_n),
                .d     (c_irq_state),
                .q     (irq_state)
            );
        end else begin : direct
            // One clock: the strobe is the request and the core's own
            // register is `rdata`. `ready` is the core's answer a clock
            // later, which is the clock its interrupt lines have caught
            // up with what the access did.
            assign r_go  = want;
            assign r_req = bus_req;

            always @(posedge clk or negedge rst_bus_n) begin
                if (!rst_bus_n) begin
                    busy    <= 1'b0;
                    ready_q <= 1'b0;
                end else begin
                    ready_q <= r_done;
                    if (want)        busy <= 1'b1;
                    else if (r_done) busy <= 1'b0;
                end
            end

            assign rdata     = r_rdata;
            assign irq_data  = c_irq_data;
            assign irq_state = c_irq_state;
        end
    endgenerate
endmodule
