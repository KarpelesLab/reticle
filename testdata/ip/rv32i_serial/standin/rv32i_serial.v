// A stand-in for `ip/cpu/rv32i_serial`, for proving its test bench on a
// core already known to be right: `rv32imac` built as RV32I with machine
// mode only, behind exactly the port list `rv32i_serial` has.
//
// Used only when RETICLE_RV32I_SERIAL_STANDIN=1 is set for
// tests/ip_rv32i_serial.rs or tests/ip_rv32i_serial_sw.rs; by default
// those test the real core. CHUNK and CSR are accepted and ignored (this
// hart always has its CSRs), and RVFI is always on.
//
// Where it differs from what `rv32i_serial` promises, none of which the
// bench's programs look at: it also has the Zicntr counters, `mvendorid`,
// `marchid`, `mimpid`, `mconfigptr`, `mstatush`, `mcountinhibit`, the
// `mhpm*` registers, a vectored `mtvec`, FENCE.I and a WFI that sleeps.
module rv32i_serial #(
    parameter [31:0] RESET_VECTOR = 32'h0000_0000,
    parameter        CHUNK        = 4,
    parameter        CSR          = 1,
    parameter        RVFI         = 0
) (
    input  wire        clk,
    input  wire        rst_n,
    output wire [31:0] imem_addr,
    output wire        imem_req,
    input  wire        imem_ready,
    input  wire [31:0] imem_rdata,
    output wire [31:0] dmem_addr,
    output wire        dmem_req,
    output wire        dmem_we,
    output wire [3:0]  dmem_be,
    output wire [31:0] dmem_wdata,
    input  wire        dmem_ready,
    input  wire [31:0] dmem_rdata,
    input  wire        irq_timer,
    input  wire        irq_software,
    input  wire        irq_external,
    output wire [31:0] dbg_pc,
    output wire        dbg_retire,
    output wire        dbg_trap,
    output wire        rvfi_valid,
    output wire [63:0] rvfi_order,
    output wire [31:0] rvfi_insn,
    output wire        rvfi_trap,
    output wire        rvfi_halt,
    output wire        rvfi_intr,
    output wire [1:0]  rvfi_mode,
    output wire [1:0]  rvfi_ixl,
    output wire [4:0]  rvfi_rs1_addr,
    output wire [4:0]  rvfi_rs2_addr,
    output wire [31:0] rvfi_rs1_rdata,
    output wire [31:0] rvfi_rs2_rdata,
    output wire [4:0]  rvfi_rd_addr,
    output wire [31:0] rvfi_rd_wdata,
    output wire [31:0] rvfi_pc_rdata,
    output wire [31:0] rvfi_pc_wdata,
    output wire [31:0] rvfi_mem_addr,
    output wire [3:0]  rvfi_mem_rmask,
    output wire [3:0]  rvfi_mem_wmask,
    output wire [31:0] rvfi_mem_rdata,
    output wire [31:0] rvfi_mem_wdata,
    output wire [31:0] rvfi_csr_mstatus_wdata,
    output wire [31:0] rvfi_csr_mepc_wdata,
    output wire [31:0] rvfi_csr_mcause_wdata,
    output wire [31:0] rvfi_csr_mtval_wdata
);
    wire sleep;

    rv32imac #(
        .RESET_VECTOR (RESET_VECTOR),
        .EXT_M        (0),
        .DIVIDER      (0),
        .EXT_A        (0),
        .EXT_C        (0),
        .EXT_U        (0),
        .RVFI         (1)
    ) u_core (
        .clk                    (clk),
        .rst_n                  (rst_n),
        .imem_addr              (imem_addr),
        .imem_req               (imem_req),
        .imem_ready             (imem_ready),
        .imem_rdata             (imem_rdata),
        .dmem_addr              (dmem_addr),
        .dmem_req               (dmem_req),
        .dmem_we                (dmem_we),
        .dmem_be                (dmem_be),
        .dmem_wdata             (dmem_wdata),
        .dmem_ready             (dmem_ready),
        .dmem_rdata             (dmem_rdata),
        .irq_timer              (irq_timer),
        .irq_software           (irq_software),
        .irq_external           (irq_external),
        .dbg_pc                 (dbg_pc),
        .dbg_retire             (dbg_retire),
        .dbg_trap               (dbg_trap),
        .sleep                  (sleep),
        .rvfi_valid             (rvfi_valid),
        .rvfi_order             (rvfi_order),
        .rvfi_insn              (rvfi_insn),
        .rvfi_trap              (rvfi_trap),
        .rvfi_halt              (rvfi_halt),
        .rvfi_intr              (rvfi_intr),
        .rvfi_mode              (rvfi_mode),
        .rvfi_ixl               (rvfi_ixl),
        .rvfi_rs1_addr          (rvfi_rs1_addr),
        .rvfi_rs2_addr          (rvfi_rs2_addr),
        .rvfi_rs1_rdata         (rvfi_rs1_rdata),
        .rvfi_rs2_rdata         (rvfi_rs2_rdata),
        .rvfi_rd_addr           (rvfi_rd_addr),
        .rvfi_rd_wdata          (rvfi_rd_wdata),
        .rvfi_pc_rdata          (rvfi_pc_rdata),
        .rvfi_pc_wdata          (rvfi_pc_wdata),
        .rvfi_mem_addr          (rvfi_mem_addr),
        .rvfi_mem_rmask         (rvfi_mem_rmask),
        .rvfi_mem_wmask         (rvfi_mem_wmask),
        .rvfi_mem_rdata         (rvfi_mem_rdata),
        .rvfi_mem_wdata         (rvfi_mem_wdata),
        .rvfi_csr_mstatus_wdata (rvfi_csr_mstatus_wdata),
        .rvfi_csr_mepc_wdata    (rvfi_csr_mepc_wdata),
        .rvfi_csr_mcause_wdata  (rvfi_csr_mcause_wdata),
        .rvfi_csr_mtval_wdata   (rvfi_csr_mtval_wdata)
    );
endmodule
