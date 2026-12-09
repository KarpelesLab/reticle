// rv32i_serial_mcu — a small RISC-V microcontroller to drop into a design.
//
// What it is
//   A processor, one on-chip RAM that holds the program and its data, and
//   a handful of cheap peripherals, behind ports a host design can wire
//   with no glue of its own: a clock, an active-low reset, some GPIO, a
//   serial transmit pin and a "payload bus" through which the firmware
//   reads and writes the host design's own registers.
//
//   The program is data, not HDL: the RAM is loaded from MEM_FILE with
//   `$readmemh` when the FPGA is configured (or when a simulation starts),
//   and `tools/rv32_firmware.sh` turns C into that file with clang and
//   ld.lld; no RISC-V GCC is needed. `README.md` has the whole flow.
//
// The core
//   The core is instantiated in exactly one place, marked CORE below. It
//   is meant to be `rv32i_serial`, the chunk-serial RV32I core, and is
//   `rv32i`, the multi-cycle one, until that package is in the library:
//   the two have the same ports, so switching is that one instance (and
//   the `depends` line of `reticle.ip`). CHUNK and CSR are passed to
//   `rv32i_serial` and ignored by `rv32i`.
//
// Memory map (byte addresses)
//
//   0x0000_0000  RAM      MEM_WORDS x 32 bits: program, data and stack.
//                         The core resets to address 0. Bits above the
//                         RAM's size are ignored, so it repeats through
//                         the lower half of the address space.
//   0x8000_0000  MCU peripherals, one 32-bit register per word:
//                +0x00  GPIO_OUT   rw  the gpio_out pins
//                +0x04  GPIO_IN    r   the gpio_in pins
//                +0x08  UART       w   send the low byte; the store waits
//                                      until the transmitter takes it
//                                  r   bit 0: the transmitter is busy
//                +0x0C  TIMER      r   a free-running count of clocks
//                +0x10  TIMECMP    rw  irq_timer is raised when TIMER
//                                      equals it, and stays raised until
//                                      TIMECMP is written again
//                anything else in the window reads zero, writes vanish
//   0xC000_0000  the payload bus: word N of this window is the host's
//                register N, pbus_addr = byte address bits PBUS_AW+1..2.
//
//   Decoding uses address bits 31 and 30 and the bits inside each region,
//   nothing else, because a full decode is LUTs that buy nothing here.
//
// Timing
//   Every access has one wait state: `*_ready` rises the cycle after the
//   access is served, from a flip-flop, with the data from flip-flops.
//   The RAM is read on a clock edge (that is what makes it block RAM) and
//   peripheral reads are registered into `io_q`, so no path runs from the
//   core's outputs back to its inputs through this module. The two core
//   ports share the RAM's one port: a data access goes first and a fetch
//   waits for it. A core that never asks on both ports at once — both
//   candidate cores fetch and access data in different states — never
//   waits for the other. A UART store while the transmitter is busy
//   waits for it; a payload access takes one clock to register the
//   request, then as long as the host takes to raise `pbus_ready`.
//
// The payload bus
//   Every output is a flip-flop. `pbus_stb` rises for one transfer; the
//   transfer is the rising edge on which `pbus_stb` and `pbus_ready` are
//   both high, `pbus_stb` falls after it, and `pbus_addr`, `pbus_we`,
//   `pbus_be` and `pbus_wdata` are stable from the cycle `pbus_stb`
//   rises until that edge. A read takes `pbus_rdata` on that edge. A
//   host whose registers answer at once ties `pbus_ready` high and acts
//   on `pbus_stb & pbus_we` as a write enable: each access is then one
//   clock of `pbus_stb`, exactly once. Reads are always whole words;
//   `pbus_be` says which bytes a store writes, as on the core's own data
//   port.
//
// What it does not do
//   No second RAM, no flash, no cache, no bus error: an access to the
//   payload bus that the host never answers hangs the core. Firmware is
//   loaded at configuration only; a reset restarts the program but does
//   not reload the RAM, so initialised data the program has changed stays
//   changed (crt0 zeroes .bss on every start, which is the part that
//   matters for C). The GPIO inputs and `irq_ext` are sampled on `clk`
//   and must already be synchronous to it.
module rv32i_serial_mcu #(
    // The RAM, in 32-bit words; a power of two. 1024 words is 4 KiB.
    parameter integer MEM_WORDS  = 1024,
    // The firmware image `$readmemh` loads: one 32-bit word per line,
    // the word at address 0 first, as tools/rv32_firmware.sh writes it.
    parameter         MEM_FILE   = "firmware.hex",
    // GPIO widths, 1 to 32. Pins nobody reads cost nothing: their logic
    // is removed by synthesis.
    parameter integer GPIO_OUT_W = 8,
    parameter integer GPIO_IN_W  = 8,
    // The serial transmitter: 1 to build it. CLK_DIV is clocks per bit,
    // at least 2: 60 MHz / 115200 baud is 521.
    parameter integer UART_EN    = 1,
    parameter integer CLK_DIV    = 521,
    // The timer and its compare interrupt: 1 to build them.
    parameter integer TIMER_EN   = 1,
    // Payload bus address width, in words, 1 to 28.
    parameter integer PBUS_AW    = 8,
    // Passed to rv32i_serial: bits per step of its datapath, and 1 for
    // the machine-mode CSRs, traps and interrupts. Ignored by rv32i.
    parameter integer CHUNK      = 4,
    parameter integer CSR        = 1
) (
    input  wire                  clk,
    input  wire                  rst_n,

    output wire [GPIO_OUT_W-1:0] gpio_out,
    input  wire [GPIO_IN_W-1:0]  gpio_in,

    // 8N1, idle high. Held high when UART_EN is 0.
    output wire                  uart_tx,

    // An interrupt from the host design, level sensitive, to the core's
    // machine external interrupt.
    input  wire                  irq_ext,

    output wire [PBUS_AW-1:0]    pbus_addr,
    output wire                  pbus_stb,
    output wire                  pbus_we,
    output wire [3:0]            pbus_be,
    output wire [31:0]           pbus_wdata,
    input  wire                  pbus_ready,
    input  wire [31:0]           pbus_rdata,

    // The core's retirement trace, for a testbench or a logic analyser;
    // leave them open otherwise.
    output wire [31:0]           dbg_pc,
    output wire                  dbg_retire,
    output wire                  dbg_trap
);
    localparam integer MEM_BITS = $clog2(MEM_WORDS);
    localparam integer DIV_BITS = $clog2(CLK_DIV);

    // -----------------------------------------------------------------
    // The core
    // -----------------------------------------------------------------
    wire [31:0] imem_addr;
    wire        imem_req;
    wire        imem_ready;
    wire [31:0] imem_rdata;

    wire [31:0] dmem_addr;
    wire        dmem_req;
    wire        dmem_we;
    wire [3:0]  dmem_be;
    wire [31:0] dmem_wdata;
    wire        dmem_ready;
    wire [31:0] dmem_rdata;

    wire        timer_irq;

    // CORE. The stand-in until `rv32i_serial` is in the library. The
    // switch is this instance:
    //
    //     rv32i_serial #(
    //         .RESET_VECTOR (32'h0000_0000),
    //         .CHUNK        (CHUNK),
    //         .CSR          (CSR)
    //     ) u_cpu ( ...the same ports... , .rvfi_* left open );
    //
    // and `depends rv32i_serial ^1.0.0` in reticle.ip.
    rv32i #(
        .RESET_VECTOR (32'h0000_0000),
        // The register file in block RAM, which is what keeps the
        // multi-cycle core small; it costs no cycle.
        .REGFILE_BRAM (1)
    ) u_cpu (
        .clk          (clk),
        .rst_n        (rst_n),
        .imem_addr    (imem_addr),
        .imem_req     (imem_req),
        .imem_ready   (imem_ready),
        .imem_rdata   (imem_rdata),
        .dmem_addr    (dmem_addr),
        .dmem_req     (dmem_req),
        .dmem_we      (dmem_we),
        .dmem_be      (dmem_be),
        .dmem_wdata   (dmem_wdata),
        .dmem_ready   (dmem_ready),
        .dmem_rdata   (dmem_rdata),
        .irq_timer    (timer_irq),
        .irq_software (1'b0),
        .irq_external (irq_ext),
        .dbg_pc       (dbg_pc),
        .dbg_retire   (dbg_retire),
        .dbg_trap     (dbg_trap)
    );

    // -----------------------------------------------------------------
    // Address decode
    // -----------------------------------------------------------------
    wire sel_io   = dmem_addr[31];
    wire sel_pbus = dmem_addr[31] & dmem_addr[30];
    wire sel_per  = dmem_addr[31] & ~dmem_addr[30];
    wire [2:0] per_reg = dmem_addr[4:2];

    // -----------------------------------------------------------------
    // The data port's handshake
    // -----------------------------------------------------------------
    // Every data access ends the same way: `d_rdy` rises for one cycle,
    // from a flip-flop, with the answer on `dmem_rdata` from flip-flops
    // (the RAM's output register, or `io_q`). So nothing the core drives
    // reaches back into the core through this module in the same cycle,
    // which is what keeps the MCU from adding to the core's logic depth:
    // `dmem_addr` is an adder's output in a multi-cycle core.
    //
    // `d_go` is the cycle an access is served: at once for the RAM and
    // the peripherals (a UART store waits for the transmitter), and on
    // the payload bus's transfer edge. `~d_rdy` keeps one request from
    // being served twice while the core still holds it, which matters
    // for anything with a side effect: a UART store sends a byte.
    wire uart_busy;
    wire per_ready = ~(dmem_we & (per_reg == 3'd2) & uart_busy);
    reg  pbus_stb_q;
    wire pbus_done = pbus_stb_q & pbus_ready;
    wire d_go = dmem_req & ~d_rdy & (~sel_io  ? 1'b1 :
                                     sel_pbus ? pbus_done :
                                                per_ready);
    reg  d_rdy;
    reg  i_rdy;
    reg  io_sel_q;
    reg  [31:0] io_q;
    reg  [31:0] io_rdata;

    // A data access has the RAM's port while the core asks for one; a
    // fetch takes it otherwise. The choice is `dmem_req` alone, not the
    // region, so that the decode is not in front of the RAM's address.
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            d_rdy    <= 1'b0;
            i_rdy    <= 1'b0;
            io_sel_q <= 1'b0;
        end else begin
            d_rdy    <= d_go;
            i_rdy    <= imem_req & ~dmem_req & ~i_rdy;
            io_sel_q <= sel_io;
        end
    end
    always @(posedge clk) begin
        if (d_go) io_q <= io_rdata;
    end

    assign dmem_ready = d_rdy;
    assign dmem_rdata = io_sel_q ? io_q : ram_q;

    // -----------------------------------------------------------------
    // The RAM
    // -----------------------------------------------------------------
    reg [31:0] mem [0:MEM_WORDS-1];
    initial $readmemh(MEM_FILE, mem);

    wire [MEM_BITS-1:0] ram_index = dmem_req ? dmem_addr[MEM_BITS+1:2]
                                             : imem_addr[MEM_BITS+1:2];
    wire ram_we = dmem_req & ~sel_io & dmem_we & ~d_rdy;

    reg [31:0] ram_q;
    always @(posedge clk) begin
        if (ram_we & dmem_be[0]) mem[ram_index][7:0]   <= dmem_wdata[7:0];
        if (ram_we & dmem_be[1]) mem[ram_index][15:8]  <= dmem_wdata[15:8];
        if (ram_we & dmem_be[2]) mem[ram_index][23:16] <= dmem_wdata[23:16];
        if (ram_we & dmem_be[3]) mem[ram_index][31:24] <= dmem_wdata[31:24];
        ram_q <= mem[ram_index];
    end

    assign imem_ready = i_rdy;
    assign imem_rdata = ram_q;

    // -----------------------------------------------------------------
    // Peripherals
    // -----------------------------------------------------------------
    // The edge a peripheral store happens on.
    wire per_we = d_go & dmem_we & sel_per;

    // GPIO
    reg [GPIO_OUT_W-1:0] gpio_q;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n)
            gpio_q <= {GPIO_OUT_W{1'b0}};
        else if (per_we & (per_reg == 3'd0))
            gpio_q <= dmem_wdata[GPIO_OUT_W-1:0];
    end
    assign gpio_out = gpio_q;

    // UART transmitter: a start bit, eight data bits LSB first, a stop
    // bit. `tx_shift[0]` is the line; ones shift in behind the data, so
    // the line is already high for the stop bit and when idle. `tx_left`
    // counts the bit times still to send, ten at most.
    wire uart_go = per_we & (per_reg == 3'd2);
    generate
        if (UART_EN != 0) begin : g_uart
            reg [8:0]          tx_shift;
            reg [3:0]          tx_left;
            reg [DIV_BITS-1:0] tx_div;
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    tx_shift <= 9'h1ff;
                    tx_left  <= 4'd0;
                    tx_div   <= {DIV_BITS{1'b0}};
                end else if (uart_go) begin
                    tx_shift <= {dmem_wdata[7:0], 1'b0};
                    tx_left  <= 4'd10;
                    tx_div   <= CLK_DIV - 1;
                end else if (tx_left != 4'd0) begin
                    if (tx_div == {DIV_BITS{1'b0}}) begin
                        tx_shift <= {1'b1, tx_shift[8:1]};
                        tx_left  <= tx_left - 4'd1;
                        tx_div   <= CLK_DIV - 1;
                    end else begin
                        tx_div   <= tx_div - 1'b1;
                    end
                end
            end
            assign uart_busy = tx_left != 4'd0;
            assign uart_tx   = tx_shift[0];
        end else begin : g_no_uart
            assign uart_busy = 1'b0;
            assign uart_tx   = 1'b1;
        end
    endgenerate

    // Timer: a free-running count and a compare. `timer_hit` is sticky
    // from the clock on which the count equals TIMECMP until TIMECMP is
    // written, so an interrupt is not lost to a handler that is late, and
    // writing TIMECMP is how a handler acknowledges it.
    wire [31:0] timer_count;
    wire [31:0] timer_cmp;
    wire        timer_hit;
    generate
        if (TIMER_EN != 0) begin : g_timer
            reg [31:0] count;
            reg [31:0] cmp;
            reg        hit;
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    count <= 32'd0;
                    cmp   <= 32'hffff_ffff;
                    hit   <= 1'b0;
                end else begin
                    count <= count + 32'd1;
                    if (per_we & (per_reg == 3'd4)) begin
                        cmp <= dmem_wdata;
                        hit <= 1'b0;
                    end else if (count == cmp) begin
                        hit <= 1'b1;
                    end
                end
            end
            assign timer_count = count;
            assign timer_cmp   = cmp;
            assign timer_hit   = hit;
        end else begin : g_no_timer
            assign timer_count = 32'd0;
            assign timer_cmp   = 32'd0;
            assign timer_hit   = 1'b0;
        end
    endgenerate
    assign timer_irq = timer_hit;

    // Zero-extended by the assignment, which a replication of zero width
    // at GPIO_*_W = 32 could not be.
    wire [31:0] gpio_out_word = gpio_q;
    wire [31:0] gpio_in_word  = gpio_in;

    // What a peripheral or payload read returns, taken into `io_q` on the
    // cycle the access is served.
    always @(*) begin
        if (sel_pbus)
            io_rdata = pbus_rdata;
        else
            case (per_reg)
                3'd0:    io_rdata = gpio_out_word;
                3'd1:    io_rdata = gpio_in_word;
                3'd2:    io_rdata = {31'd0, uart_busy};
                3'd3:    io_rdata = timer_count;
                3'd4:    io_rdata = timer_cmp;
                default: io_rdata = 32'd0;
            endcase
    end

    // -----------------------------------------------------------------
    // The payload bus
    // -----------------------------------------------------------------
    // Registered on the way out, so the host's decode starts from
    // flip-flops and not from the end of the core's address adder. The
    // request is taken when the core asks and held until the transfer.
    reg [PBUS_AW-1:0] pbus_addr_q;
    reg               pbus_we_q;
    reg [3:0]         pbus_be_q;
    reg [31:0]        pbus_wdata_q;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n)
            pbus_stb_q <= 1'b0;
        else if (pbus_done)
            pbus_stb_q <= 1'b0;
        else if (dmem_req & sel_pbus & ~d_rdy)
            pbus_stb_q <= 1'b1;
    end
    always @(posedge clk) begin
        if (~pbus_stb_q) begin
            pbus_addr_q  <= dmem_addr[PBUS_AW+1:2];
            pbus_we_q    <= dmem_we;
            pbus_be_q    <= dmem_be;
            pbus_wdata_q <= dmem_wdata;
        end
    end
    assign pbus_addr  = pbus_addr_q;
    assign pbus_stb   = pbus_stb_q;
    assign pbus_we    = pbus_we_q;
    assign pbus_be    = pbus_be_q;
    assign pbus_wdata = pbus_wdata_q;
endmodule
