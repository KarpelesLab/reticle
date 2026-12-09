// rv64_soc — a Linux-shaped RISC-V system from four library blocks.
//
// The processor is `rv64imac` (RV64IMAC, M/S/U, Sv39) and the platform
// devices are `riscv_clint`, `riscv_plic` and `uart16550`, all from the
// Reticle IP library through `reticle.proj`. What this file adds is the
// glue a platform needs around them and nothing more:
//
//   * a boot ROM in block RAM, loaded from a hex file with `$readmemh`:
//     a five-instruction reset stub and the device tree blob after it
//     (sw/bootrom.S, sw/rv64_soc.dts, sw/bootrom.hex);
//   * an address decoder for the data port and one for the fetch port;
//   * the interrupt wiring: the CLINT's software and timer lines, the
//     PLIC's two contexts, the UART on a PLIC source;
//   * two ports out to main memory, one for fetches and one for data.
//
// Main memory is NOT in this file. It is the two `ram_*` ports, which a
// testbench answers (tests/rv64_soc.rs keeps 64 MiB in a Rust vector) and
// which on a board would go to a memory controller. A dual-ported memory
// needs no arbiter, and that is the reason it is two ports: both of the
// core's buses are in use in the same clock, and an arbiter in front of a
// single-ported memory would cost a clock on every collision. A board
// whose memory has one port needs that arbiter in front of it, and it is
// not here.
//
// Memory map (byte addresses). The map is QEMU `virt`'s where that cost
// nothing, so that a reader who knows that machine knows this one:
//
//   0x0000_1000  boot ROM   4 KiB, ROM_FILE. Fetch and loads; writes are
//                           dropped. QEMU virt's MROM is here too.
//   0x0200_0000  CLINT      64 KiB window: msip, mtimecmp, mtime
//   0x0C00_0000  PLIC       64 MiB window: 31 sources, 2 contexts
//   0x1000_0000  UART       256-byte window, registers a byte apart
//                           (REG_SHIFT 0, as on QEMU virt), the eight
//                           registers repeating in it
//   0x8000_0000  RAM        2^RAM_ABITS bytes, through the ram_* ports
//   anything else           answers at once: reads zero, writes dropped
//
// The decode compares every address bit above the window: an untranslated
// address on this core is the full 64-bit effective address, and an
// address with a stray high bit must not alias a device.
//
// The fetch port reaches the ROM and RAM; a fetch from anywhere else is
// answered at once with zeros, which decode as an illegal instruction if
// one is ever executed. (A fetch may be for nothing -- the core fetches
// ahead -- so it must be answered, not left waiting.)
//
// Interrupts:
//
//   irq_software    CLINT msip[0]
//   irq_timer       CLINT mtip[0]
//   irq_external    PLIC context 0  (hart 0, M mode)
//   irq_s_external  PLIC context 1  (hart 0, S mode)
//   PLIC source 10  the UART's irq  (QEMU virt's UART0 line is 10 too)
//
// `mtime` counts the clocks in which the CLINT's `tick` is high; `tick`
// is high one clock in TICK_DIV. The core's `time` CSR reads the same
// counter.
//
// Timing. The ROM and every device answer with one wait state (their
// read is clocked); the RAM ports answer whenever the testbench or the
// controller behind them says so, zero wait states included.
module rv64_soc #(
    // The boot ROM image: 512 doublewords, one per line, for $readmemh.
    // The path is relative to wherever the tool that reads it runs; the
    // commands in README.md run from examples/rv64_soc.
    parameter ROM_FILE  = "sw/bootrom.hex",
    // log2 of main memory's size in bytes: 26 is 64 MiB.
    parameter RAM_ABITS = 26,
    // The timebase: mtime counts one clock in TICK_DIV.
    parameter TICK_DIV  = 1
) (
    input  wire                 clk,
    input  wire                 rst_n,

    // The serial port, 8N1 or whatever the driver sets.
    output wire                 uart_tx,
    input  wire                 uart_rx,

    // Main memory, fetch side: the core's handshake, read only. The
    // address is the byte offset into RAM, doubleword aligned.
    output wire                 ram_i_req,
    output wire [RAM_ABITS-1:0] ram_i_addr,
    input  wire                 ram_i_ready,
    input  wire [63:0]          ram_i_rdata,

    // Main memory, data side. `ram_d_be` qualifies reads as well as
    // writes; plain memory may ignore it on a read.
    output wire                 ram_d_req,
    output wire                 ram_d_we,
    output wire [RAM_ABITS-1:0] ram_d_addr,
    output wire [7:0]           ram_d_be,
    output wire [63:0]          ram_d_wdata,
    input  wire                 ram_d_ready,
    input  wire [63:0]          ram_d_rdata
);
    // -----------------------------------------------------------------
    // The core
    // -----------------------------------------------------------------
    wire [63:0] imem_addr;
    wire        imem_req;
    wire        imem_ready;
    wire [63:0] imem_rdata;

    wire [63:0] dmem_addr;
    wire        dmem_req;
    wire        dmem_we;
    wire [7:0]  dmem_be;
    wire [63:0] dmem_wdata;
    wire        dmem_ready;
    wire [63:0] dmem_rdata;

    wire        msip;
    wire        mtip;
    wire [1:0]  eip;
    wire [63:0] mtime;

    rv64imac #(
        .RESET_VECTOR (64'h0000_0000_0000_1000)
    ) cpu (
        .clk            (clk),
        .rst_n          (rst_n),
        .imem_addr      (imem_addr),
        .imem_req       (imem_req),
        .imem_ready     (imem_ready),
        .imem_rdata     (imem_rdata),
        .dmem_addr      (dmem_addr),
        .dmem_req       (dmem_req),
        .dmem_we        (dmem_we),
        .dmem_be        (dmem_be),
        .dmem_wdata     (dmem_wdata),
        .dmem_ready     (dmem_ready),
        .dmem_rdata     (dmem_rdata),
        .irq_timer      (mtip),
        .irq_software   (msip),
        .irq_external   (eip[0]),
        .irq_s_external (eip[1]),
        .mtime          (mtime),
        .dbg_pc         (),
        .dbg_retire     (),
        .dbg_trap       (),
        .sleep          (),
        .rvfi_valid     (),
        .rvfi_order     (),
        .rvfi_insn      (),
        .rvfi_trap      (),
        .rvfi_halt      (),
        .rvfi_intr      (),
        .rvfi_mode      (),
        .rvfi_ixl       (),
        .rvfi_rs1_addr  (),
        .rvfi_rs2_addr  (),
        .rvfi_rs1_rdata (),
        .rvfi_rs2_rdata (),
        .rvfi_rd_addr   (),
        .rvfi_rd_wdata  (),
        .rvfi_pc_rdata  (),
        .rvfi_pc_wdata  (),
        .rvfi_mem_addr  (),
        .rvfi_mem_paddr (),
        .rvfi_mem_rmask (),
        .rvfi_mem_wmask (),
        .rvfi_mem_rdata (),
        .rvfi_mem_wdata (),
        .rvfi_csr_mstatus_wdata (),
        .rvfi_csr_mepc_wdata    (),
        .rvfi_csr_mcause_wdata  (),
        .rvfi_csr_mtval_wdata   (),
        .rvfi_csr_sepc_wdata    (),
        .rvfi_csr_scause_wdata  (),
        .rvfi_csr_stval_wdata   (),
        .rvfi_csr_satp_wdata    ()
    );

    // -----------------------------------------------------------------
    // Decoders. Each select depends on the address alone, which the core
    // holds for as long as its request waits, so a select never changes
    // under a request.
    // -----------------------------------------------------------------
    localparam [63:0] RAM_BASE = 64'h0000_0000_8000_0000;

    wire i_rom = imem_addr[63:12] == 52'h1;
    wire i_ram = imem_addr[63:RAM_ABITS] == RAM_BASE[63:RAM_ABITS];

    wire d_rom   = dmem_addr[63:12] == 52'h1;
    wire d_clint = dmem_addr[63:16] == 48'h0200;
    wire d_plic  = dmem_addr[63:26] == 38'h3;
    wire d_uart  = dmem_addr[63:8]  == 56'h10_0000;
    wire d_ram   = dmem_addr[63:RAM_ABITS] == RAM_BASE[63:RAM_ABITS];

    // -----------------------------------------------------------------
    // Boot ROM: 512 doublewords, one copy, two read ports (fetch and
    // data), each clocked, so it is a true dual-port block RAM. Each
    // port's `ready` rises the clock after its request and falls with the
    // transfer, the one-wait-state handshake of the devices below.
    // -----------------------------------------------------------------
    reg [63:0] rom [0:511];
    initial $readmemh(ROM_FILE, rom);

    reg [63:0] rom_iq;
    reg [63:0] rom_dq;
    always @(posedge clk) begin
        rom_iq <= rom[imem_addr[11:3]];
        rom_dq <= rom[dmem_addr[11:3]];
    end

    reg rom_i_ready;
    reg rom_d_ready;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            rom_i_ready <= 1'b0;
            rom_d_ready <= 1'b0;
        end else begin
            rom_i_ready <= imem_req & i_rom & ~rom_i_ready;
            rom_d_ready <= dmem_req & d_rom & ~rom_d_ready;
        end
    end

    // -----------------------------------------------------------------
    // Main memory
    // -----------------------------------------------------------------
    assign ram_i_req   = imem_req & i_ram;
    assign ram_i_addr  = imem_addr[RAM_ABITS-1:0];

    assign ram_d_req   = dmem_req & d_ram;
    assign ram_d_we    = dmem_we;
    assign ram_d_addr  = dmem_addr[RAM_ABITS-1:0];
    assign ram_d_be    = dmem_be;
    assign ram_d_wdata = dmem_wdata;

    // -----------------------------------------------------------------
    // CLINT, PLIC and UART, each on its own request line of the data
    // port.
    // -----------------------------------------------------------------
    reg [31:0] tick_count;
    wire       tick = TICK_DIV <= 1 ? 1'b1 : tick_count == 32'd0;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n)
            tick_count <= 32'd0;
        else if (TICK_DIV > 1)
            tick_count <= tick_count == TICK_DIV - 1 ? 32'd0 : tick_count + 32'd1;
    end

    wire [63:0] clint_rdata;
    wire        clint_ready;
    riscv_clint #(
        .HARTS (1)
    ) clint (
        .clk     (clk),
        .rst_n   (rst_n),
        .req     (dmem_req & d_clint),
        .we      (dmem_we),
        .addr    (dmem_addr[15:0]),
        .wdata   (dmem_wdata),
        .be      (dmem_be),
        .rdata   (clint_rdata),
        .ready   (clint_ready),
        .tick    (tick),
        .msip    (msip),
        .mtip    (mtip),
        .mtime_o (mtime)
    );

    wire        uart_irq;
    wire [31:1] sources = {20'd0, uart_irq, 9'd0};

    wire [63:0] plic_rdata;
    wire        plic_ready;
    riscv_plic #(
        .SOURCES   (31),
        .PRIO_BITS (3),
        .CONTEXTS  (2)
    ) plic (
        .clk   (clk),
        .rst_n (rst_n),
        .req   (dmem_req & d_plic),
        .we    (dmem_we),
        .addr  (dmem_addr[25:0]),
        .wdata (dmem_wdata),
        .be    (dmem_be),
        .rdata (plic_rdata),
        .ready (plic_ready),
        .src   (sources),
        .eip   (eip)
    );

    wire [63:0] uart_rdata;
    wire        uart_ready;
    uart16550 #(
        .REG_SHIFT (0),
        .DIV_RESET (1)
    ) uart (
        .clk    (clk),
        .rst_n  (rst_n),
        .req    (dmem_req & d_uart),
        .we     (dmem_we),
        .addr   (dmem_addr[4:0]),
        .wdata  (dmem_wdata),
        .be     (dmem_be),
        .rdata  (uart_rdata),
        .ready  (uart_ready),
        .sin    (uart_rx),
        .sout   (uart_tx),
        .cts_n  (1'b0),
        .dsr_n  (1'b0),
        .ri_n   (1'b1),
        .dcd_n  (1'b0),
        .rts_n  (),
        .dtr_n  (),
        .out1_n (),
        .out2_n (),
        .irq    (uart_irq)
    );

    // -----------------------------------------------------------------
    // Answers
    // -----------------------------------------------------------------
    assign imem_ready = i_ram ? ram_i_ready :
                        i_rom ? rom_i_ready : 1'b1;
    assign imem_rdata = i_ram ? ram_i_rdata :
                        i_rom ? rom_iq      : 64'd0;

    assign dmem_ready = d_ram   ? ram_d_ready :
                        d_rom   ? rom_d_ready :
                        d_clint ? clint_ready :
                        d_plic  ? plic_ready  :
                        d_uart  ? uart_ready  : 1'b1;
    assign dmem_rdata = d_ram   ? ram_d_rdata :
                        d_rom   ? rom_dq      :
                        d_clint ? clint_rdata :
                        d_plic  ? plic_rdata  :
                        d_uart  ? uart_rdata  : 64'd0;
endmodule
