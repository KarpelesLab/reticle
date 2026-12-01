// rv32imac — a pipelined RV32IMAC_Zicsr_Zifencei processor core with
// machine and user modes.
//
// What it does
//   RV32I, M, A, C, Zicsr, Zifencei, Zicntr's two counters, and the
//   machine-level privileged architecture for a hart with M and U modes,
//   written from the ratified unprivileged and privileged manuals and
//   from nothing else. `ip/cpu/rv32imac/README.md` is the long account:
//   what was checked against what, the measured instructions per clock,
//   the footprint, and what a Linux-capable successor would need.
//
//   The pipeline is five stages, in order:
//
//     F  fetch     `imem_req` asks for a word; words land in a queue of
//                  up to four half-words, which is what lets a 32-bit
//                  instruction straddle two words and two 16-bit ones
//                  share one.
//     D  decode    the head of the queue is expanded if it is compressed
//                  (`rv32imac_expand`), decoded, checked for legality,
//                  and the register file is read. Jumps and predicted
//                  branches redirect the fetch from here.
//     X  execute   operands are forwarded, the ALU, the branch decision
//                  and the address are computed, mispredictions and JALR
//                  redirect the fetch, and M-extension operations wait
//                  here for `rv32imac_muldiv`.
//     M  memory    the commit point. Data memory is accessed, CSRs are
//                  read and written, and every trap — exception or
//                  interrupt — is taken here and only here, so a trap is
//                  precise by construction: nothing younger than M has
//                  changed anything, and everything older has left.
//     W  write     the register file is written and the retirement
//                  trace is presented.
//
//   A result computed in X is forwarded from M and from W. A result that
//   only exists at the end of M — a load, a CSR read, LR, SC, an AMO —
//   costs its first consumer one stalled cycle (the load-use stall). A
//   taken jump predicted in D costs one cycle, anything redirected from X
//   costs two, and a trap, MRET or FENCE.I costs three.
//
//   Both memory ports use `rv32i`'s handshake unchanged: the core holds
//   the request and its address stable until it sees `*_ready` high at a
//   rising clock edge, and that edge is the transfer. `imem_addr` and
//   `dmem_addr` are always word aligned and `dmem_be` says which byte
//   lanes a store writes; a read is always a whole word. A memory that
//   answers in the cycle it is asked ties `*_ready` high. Unlike `rv32i`
//   this core asks on both ports in the same cycle, and it may ask for an
//   instruction word it then does not use (a fetch down a path a branch
//   leaves): a fetch must have no side effects. A request that is under
//   way when the pipeline is redirected is held until it is answered and
//   the answer is dropped.
//
//   Privilege. M and U modes. `mstatus` has MIE, MPIE, MPP (M and U, a
//   write of another value leaves it alone), MPRV and TW; `mtvec` is
//   direct or vectored; `mcounteren` gates `cycle` and `instret` in U
//   mode; `mscratch`, `mepc`, `mcause`, `mtval`, `mie`, `mip`, 64-bit
//   `mcycle` and `minstret`, both writable; `misa`, `mvendorid`,
//   `marchid`, `mimpid`, `mhartid`, `mconfigptr`, `mstatush`,
//   `mcountinhibit` and the `mhpmcounter` / `mhpmevent` registers read as
//   constants. There is no S mode, so `medeleg` and `mideleg` do not
//   exist and reading them is an illegal instruction.
//
//   Exceptions, with `mcause` and what `mtval` is given:
//
//     0   instruction address misaligned   the target (only without C)
//     2   illegal instruction              the instruction's bits
//     3   breakpoint (EBREAK, C.EBREAK)    the instruction's address
//     4   load address misaligned          the address (LR.W too)
//     6   store/AMO address misaligned     the address (SC.W and AMOs too)
//     8   environment call from U mode     0
//     11  environment call from M mode     0
//
//   Interrupts are `irq_external`, `irq_software` and `irq_timer`, which
//   are `mip` bits 11, 3 and 7 with causes 0x8000000B, 0x80000003 and
//   0x80000007, and that is their order of priority, as the privileged
//   manual has it: external, then software, then timer. One is taken when
//   `mie` enables it and either the hart is in U mode or `mstatus.MIE` is
//   set, on the first instruction to arrive in M after that: `mepc` is
//   that instruction, which has not run.
//
//   WFI stops in M until an interrupt is pending in `mip & mie`, whether
//   or not it is enabled globally, and then retires. LR.W takes a
//   reservation on a word; SC.W succeeds if it is still held for that
//   word, and gives it up either way, as do a trap and MRET.
//
//   RVFI, with RVFI = 1, is the RISC-V Formal Interface retirement trace
//   on the `rvfi_*` ports, one instruction per cycle at most, plus the
//   post-instruction value of `mstatus`, `mepc`, `mcause` and `mtval`.
//   `rvfi_intr` marks the first instruction retired after any trap.
//   Memory is reported as the bus saw it: the word-aligned address, the
//   byte lanes as masks, the whole words.
//
// What it does not do
//   No S mode, no virtual memory, no PMP (zero regions; the `pmpcfg` and
//   `pmpaddr` registers do not exist), no debug module, no trigger
//   module, no F, D, B or V, no Zcb. `time` is not a CSR here: reading it
//   is an illegal instruction for a trap handler to emulate from the
//   platform's `mtime`. There is no bus error input, so there are no
//   access faults; a memory that cannot answer must not raise `*_ready`.
//   Misaligned loads and stores trap and are not emulated.
//
//   The handshake is `rv32i`'s, and that costs this core something it did
//   not cost that one: an answer is combinational in the cycle of the
//   request or it is a wait state. Against a memory that needs a clock to
//   read, the fetch is one word every two clocks whatever the pipeline
//   could do.
//
//   `x1`..`x31` are undefined until written, as the ISA says. The three
//   interrupt inputs must already be synchronous to `clk`. The branch
//   history is not saved or restored by anything, and nothing clears it
//   but reset.
module rv32imac #(
    // The address the core fetches from after reset.
    parameter [31:0] RESET_VECTOR = 32'h0000_0000,
    // 1 builds MUL, MULH, MULHSU and MULHU.
    parameter        EXT_M        = 1,
    // With EXT_M, 1 builds DIV, DIVU, REM and REMU as well. EXT_M = 1
    // with DIVIDER = 0 is Zmmul, and `misa` then does not claim M.
    parameter        DIVIDER      = 1,
    // 1 multiplies with one 33 x 33 product (DSP blocks), three clocks in
    // execute; 0 by shift and add, thirty-four.
    parameter        MUL_FAST     = 1,
    // 1 builds LR.W, SC.W and the nine AMOs.
    parameter        EXT_A        = 1,
    // 1 builds the compressed instructions.
    parameter        EXT_C        = 1,
    // 1 builds user mode; 0 is a machine-mode-only hart.
    parameter        EXT_U        = 1,
    // 0 predicts nothing (every taken jump and branch redirects from X),
    // 1 jumps from D and predicts backward branches taken, 2 jumps from D
    // and predicts branches from a table of two-bit counters.
    parameter        BRANCH_PRED  = 2,
    // log2 of the number of two-bit counters when BRANCH_PRED = 2.
    parameter        BHT_BITS     = 6,
    // 1 drives the `rvfi_*` ports; 0 ties them low.
    parameter        RVFI         = 0
) (
    input  wire        clk,
    input  wire        rst_n,

    // Instruction port. `imem_req` is held until a rising edge sees
    // `imem_ready`; that edge takes `imem_rdata`.
    output wire [31:0] imem_addr,
    output wire        imem_req,
    input  wire        imem_ready,
    input  wire [31:0] imem_rdata,

    // Data port. `dmem_addr` is word aligned; `dmem_be` selects the byte
    // lanes of a store. Reads are always a whole word.
    output wire [31:0] dmem_addr,
    output wire        dmem_req,
    output wire        dmem_we,
    output wire [3:0]  dmem_be,
    output wire [31:0] dmem_wdata,
    input  wire        dmem_ready,
    input  wire [31:0] dmem_rdata,

    // Machine interrupts, synchronous to `clk`.
    input  wire        irq_timer,
    input  wire        irq_software,
    input  wire        irq_external,

    // Retirement trace, as on `rv32i`: `dbg_pc` is the address of the
    // instruction that retired or trapped on the previous edge.
    output wire [31:0] dbg_pc,
    output wire        dbg_retire,
    output wire        dbg_trap,

    // High while a WFI waits in M for an interrupt to become pending:
    // the hart is doing nothing and will do nothing until `mip & mie`
    // is non-zero. For a system to gate what it can; free to leave open.
    output wire        sleep,

    // RISC-V Formal Interface, when RVFI = 1.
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
    // The value of each CSR after the instruction.
    output wire [31:0] rvfi_csr_mstatus_wdata,
    output wire [31:0] rvfi_csr_mepc_wdata,
    output wire [31:0] rvfi_csr_mcause_wdata,
    output wire [31:0] rvfi_csr_mtval_wdata
);
    localparam [6:0] OP_LUI    = 7'b0110111;
    localparam [6:0] OP_AUIPC  = 7'b0010111;
    localparam [6:0] OP_JAL    = 7'b1101111;
    localparam [6:0] OP_JALR   = 7'b1100111;
    localparam [6:0] OP_BRANCH = 7'b1100011;
    localparam [6:0] OP_LOAD   = 7'b0000011;
    localparam [6:0] OP_STORE  = 7'b0100011;
    localparam [6:0] OP_IMM    = 7'b0010011;
    localparam [6:0] OP_REG    = 7'b0110011;
    localparam [6:0] OP_FENCE  = 7'b0001111;
    localparam [6:0] OP_SYSTEM = 7'b1110011;
    localparam [6:0] OP_AMO    = 7'b0101111;

    wire has_m   = (EXT_M != 0);
    wire has_div = (EXT_M != 0) && (DIVIDER != 0);
    wire has_a   = (EXT_A != 0);
    wire has_c   = (EXT_C != 0);
    wire has_u   = (EXT_U != 0);

    // misa: MXL = 1 (32 bits) and one bit a letter.
    localparam [31:0] MISA = 32'h4000_0100
        | ((EXT_A != 0) ? 32'h0000_0001 : 32'd0)
        | ((EXT_C != 0) ? 32'h0000_0004 : 32'd0)
        | (((EXT_M != 0) && (DIVIDER != 0)) ? 32'h0000_1000 : 32'd0)
        | ((EXT_U != 0) ? 32'h0010_0000 : 32'd0);

    // Every address of an instruction is held without its bit 0, which
    // is always zero: `*_pc` below is bits 31:1.

    // -----------------------------------------------------------------
    // Signals that cross stages, declared before their use.
    // -----------------------------------------------------------------
    // Redirections of the fetch, oldest instruction first.
    wire        m_redirect;
    wire [30:0] m_target;
    wire        x_redirect;
    wire [30:0] x_target;
    wire        d_redirect;
    wire [30:0] d_target;
    wire        redirect    = m_redirect | x_redirect | d_redirect;
    wire [30:0] redirect_pc = m_redirect ? m_target
                            : x_redirect ? x_target
                            :              d_target;

    wire        d_go;      // the instruction in D moves to X on this edge
    wire        x_go;      // the instruction in X moves to M on this edge
    wire        m_free;    // M takes whatever X has on this edge
    wire        m_flush;   // M throws away everything younger than itself

    // -----------------------------------------------------------------
    // F: the fetch and its queue.
    //
    // `f_pc` is the next half-word wanted. A request is made whenever
    // the queue has room for a whole word, which is decided from the
    // queue's registered count alone, so `imem_req` does not depend on
    // anything the memories answer in the same cycle.
    // -----------------------------------------------------------------
    reg [30:0] f_pc;
    reg        bus_busy;    // a request is outstanding from an earlier cycle
    reg        bus_stale;   // ... and its answer is to be dropped
    reg [29:0] bus_addr;    // ... at this word, held for the handshake

    reg [63:0] q_data;      // up to four half-words, the oldest lowest
    reg [2:0]  q_cnt;       // how many of them are there, 0 to 4
    reg [30:0] q_pc;        // the address of the oldest

    wire [29:0] f_word = bus_busy ? bus_addr : f_pc[30:1];
    assign imem_addr = {f_word, 2'b00};
    assign imem_req  = bus_busy | (q_cnt <= 3'd2);

    wire f_done = imem_req & imem_ready;
    wire f_take = f_done & ~bus_stale & ~redirect;
    // A fetch aimed at the upper half of a word keeps only that half.
    wire [1:0]  f_n  = f_pc[0] ? 2'd1 : 2'd2;
    wire [31:0] f_in = f_pc[0] ? {16'd0, imem_rdata[31:16]} : imem_rdata;

    wire        d_c;        // the instruction in D is sixteen bits
    wire [1:0]  d_n     = d_go ? (d_c ? 2'd1 : 2'd2) : 2'd0;
    wire [2:0]  q_left  = q_cnt - {1'b0, d_n};
    wire [63:0] q_shift = (d_n == 2'd2) ? {32'd0, q_data[63:32]}
                        : (d_n == 2'd1) ? {16'd0, q_data[63:16]}
                        :                 q_data;
    wire [63:0] q_merge = q_shift | ({32'd0, f_in} << {q_left[1:0], 4'b0000});

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            f_pc      <= RESET_VECTOR[31:1];
            bus_busy  <= 1'b0;
            bus_stale <= 1'b0;
            bus_addr  <= 30'd0;
            q_data    <= 64'd0;
            q_cnt     <= 3'd0;
            q_pc      <= RESET_VECTOR[31:1];
        end else begin
            if (f_done) begin
                bus_busy  <= 1'b0;
                bus_stale <= 1'b0;
            end else if (imem_req) begin
                bus_busy <= 1'b1;
                bus_addr <= f_word;
                if (redirect) bus_stale <= 1'b1;
            end

            if (redirect) begin
                q_data <= 64'd0;
                q_cnt  <= 3'd0;
                q_pc   <= redirect_pc;
                f_pc   <= redirect_pc;
            end else begin
                q_data <= f_take ? q_merge : q_shift;
                q_cnt  <= q_left + (f_take ? {1'b0, f_n} : 3'd0);
                q_pc   <= q_pc + {29'd0, d_n};
                if (f_take) f_pc <= {f_pc[30:1] + 30'd1, 1'b0};
            end
        end
    end

    // -----------------------------------------------------------------
    // D: expand, decode, check, read the registers, predict.
    // -----------------------------------------------------------------
    wire [31:0] c_ir;
    wire        c_illegal;
    rv32imac_expand u_expand (
        .c       (q_data[15:0]),
        .ir      (c_ir),
        .illegal (c_illegal)
    );

    assign d_c = has_c & (q_data[1:0] != 2'b11);
    wire        d_has = d_c ? (q_cnt != 3'd0) : (q_cnt >= 3'd2);
    wire [31:0] d_ir  = d_c ? c_ir : q_data[31:0];

    wire [6:0] d_opc = d_ir[6:0];
    wire [2:0] d_f3  = d_ir[14:12];
    wire [6:0] d_f7  = d_ir[31:25];
    wire [4:0] d_f5  = d_ir[31:27];

    wire d_is_lui    = (d_opc == OP_LUI);
    wire d_is_auipc  = (d_opc == OP_AUIPC);
    wire d_is_jal    = (d_opc == OP_JAL);
    wire d_is_jalr   = (d_opc == OP_JALR);
    wire d_is_branch = (d_opc == OP_BRANCH);
    wire d_is_load   = (d_opc == OP_LOAD);
    wire d_is_store  = (d_opc == OP_STORE);
    wire d_is_opimm  = (d_opc == OP_IMM);
    wire d_is_op     = (d_opc == OP_REG);
    wire d_is_fence  = (d_opc == OP_FENCE);
    wire d_is_system = (d_opc == OP_SYSTEM);
    wire d_is_amo    = (d_opc == OP_AMO);

    wire d_is_md     = d_is_op & (d_f7 == 7'b0000001);
    wire d_is_csr    = d_is_system & (d_f3[1:0] != 2'b00);
    // ECALL, EBREAK, MRET and WFI are four whole words.
    wire d_is_priv   = (d_ir == 32'h0000_0073) | (d_ir == 32'h0010_0073)
                     | (d_ir == 32'h3020_0073) | (d_ir == 32'h1050_0073);
    wire d_is_lr     = d_is_amo & (d_f5 == 5'b00010);
    wire d_is_fencei = d_is_fence & (d_f3 == 3'b001);

    wire d_imm_legal = (d_f3 == 3'b001) ? (d_f7 == 7'b0000000)
                     : (d_f3 == 3'b101) ? ((d_f7 == 7'b0000000) | (d_f7 == 7'b0100000))
                     : 1'b1;
    wire d_op_legal  = (d_f7 == 7'b0000000)
                     | ((d_f7 == 7'b0100000) & ((d_f3 == 3'b000) | (d_f3 == 3'b101)))
                     | (d_is_md & (d_f3[2] ? has_div : has_m));
    // LR, SC and AMOSWAP are funct5 00010, 00011 and 00001; the other
    // eight AMOs are every funct5 that ends in 00. LR has no rs2.
    wire d_amo_legal = has_a & (d_f3 == 3'b010)
                     & ((d_f5[1:0] == 2'b00) | (d_f5[4:2] == 3'b000))
                     & (~d_is_lr | (d_ir[24:20] == 5'd0));

    wire d_legal = ~(d_c & c_illegal) & (
          d_is_lui | d_is_auipc | d_is_jal
        | (d_is_jalr   & (d_f3 == 3'b000))
        | (d_is_branch & (d_f3 != 3'b010) & (d_f3 != 3'b011))
        | (d_is_load   & (d_f3 != 3'b011) & (d_f3 != 3'b110) & (d_f3 != 3'b111))
        | (d_is_store  & (d_f3[2] == 1'b0) & (d_f3 != 3'b011))
        | (d_is_opimm  & d_imm_legal)
        | (d_is_op     & d_op_legal)
        | (d_is_fence  & ((d_f3 == 3'b000) | (d_f3 == 3'b001)))
        | (d_is_amo    & d_amo_legal)
        | d_is_csr | d_is_priv);

    wire [31:0] d_imm_i = {{20{d_ir[31]}}, d_ir[31:20]};
    wire [31:0] d_imm_s = {{20{d_ir[31]}}, d_ir[31:25], d_ir[11:7]};
    wire [31:0] d_imm_b = {{19{d_ir[31]}}, d_ir[31], d_ir[7], d_ir[30:25], d_ir[11:8], 1'b0};
    wire [31:0] d_imm_u = {d_ir[31:12], 12'b0};
    wire [31:0] d_imm_j = {{11{d_ir[31]}}, d_ir[31], d_ir[19:12], d_ir[20], d_ir[30:21], 1'b0};

    reg [31:0] d_imm;
    always @(*) begin
        case (d_opc)
            OP_STORE:         d_imm = d_imm_s;
            OP_BRANCH:        d_imm = d_imm_b;
            OP_LUI, OP_AUIPC: d_imm = d_imm_u;
            OP_JAL:           d_imm = d_imm_j;
            // The address of LR, SC and the AMOs is rs1 itself.
            OP_AMO:           d_imm = 32'd0;
            default:          d_imm = d_imm_i;
        endcase
    end

    // A register field that is not a register in this instruction is
    // read as x0, so that it never forwards, never stalls, and is
    // reported as x0.
    wire d_uses_rs1 = d_is_jalr | d_is_branch | d_is_load | d_is_store | d_is_opimm
                    | d_is_op | d_is_amo | (d_is_csr & ~d_f3[2]);
    wire d_uses_rs2 = d_is_branch | d_is_store | d_is_op | (d_is_amo & ~d_is_lr);
    wire d_writes   = d_is_lui | d_is_auipc | d_is_jal | d_is_jalr | d_is_load
                    | d_is_opimm | d_is_op | d_is_amo | d_is_csr;
    wire [4:0] d_rs1 = (d_legal & d_uses_rs1) ? d_ir[19:15] : 5'd0;
    wire [4:0] d_rs2 = (d_legal & d_uses_rs2) ? d_ir[24:20] : 5'd0;
    wire [4:0] d_rd  = (d_legal & d_writes)   ? d_ir[11:7]  : 5'd0;

    // The prediction. JAL always goes where it says; a branch goes there
    // if the predictor says so. Without C a target that is not a multiple
    // of four is left for X to turn into the exception.
    wire [30:0] d_bt = q_pc + d_imm[31:1];
    assign d_target  = d_bt;

    wire [1:0] bht_rd;
    wire       d_guess = (BRANCH_PRED == 2) ? bht_rd[1]
                       : (BRANCH_PRED == 1) ? d_imm[31]
                       :                      1'b0;
    wire d_pred = (BRANCH_PRED != 0) & d_legal & (has_c | ~d_bt[0])
                & (d_is_jal | (d_is_branch & d_guess));
    assign d_redirect = d_go & d_pred;

    // -----------------------------------------------------------------
    // X registers.
    // -----------------------------------------------------------------
    reg        x_valid;
    reg [30:0] x_pc;
    reg [31:0] x_ir;
    reg        x_c_r;
    reg [31:0] x_imm;
    reg [4:0]  x_rs1;
    reg [4:0]  x_rs2;
    reg [4:0]  x_rd;
    reg        x_illegal;
    reg        x_pred;
    reg        x_lui;
    reg        x_auipc;
    reg        x_jal;
    reg        x_jalr;
    reg        x_branch;
    reg        x_load;
    reg        x_store;
    reg        x_alu;
    reg        x_md_r;
    reg        x_csr;
    reg        x_priv;
    reg        x_fencei;
    reg        x_amo_r;
    reg        x_use_imm;

    // A class of instruction this build does not have is never decoded as
    // legal, so these bits are never set without their extension. Saying
    // so here lets synthesis drop the datapath behind each one.
    wire x_c   = has_c & x_c_r;
    wire x_md  = has_m & x_md_r;
    wire x_amo = has_a & x_amo_r;

    wire x_free = ~x_valid | x_go;
    assign d_go = d_has & x_free & ~x_redirect & ~m_flush;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            x_valid   <= 1'b0;
            x_pc      <= 31'd0;
            x_ir      <= 32'd0;
            x_c_r     <= 1'b0;
            x_imm     <= 32'd0;
            x_rs1     <= 5'd0;
            x_rs2     <= 5'd0;
            x_rd      <= 5'd0;
            x_illegal <= 1'b0;
            x_pred    <= 1'b0;
            x_lui     <= 1'b0;
            x_auipc   <= 1'b0;
            x_jal     <= 1'b0;
            x_jalr    <= 1'b0;
            x_branch  <= 1'b0;
            x_load    <= 1'b0;
            x_store   <= 1'b0;
            x_alu     <= 1'b0;
            x_md_r    <= 1'b0;
            x_csr     <= 1'b0;
            x_priv    <= 1'b0;
            x_fencei  <= 1'b0;
            x_amo_r   <= 1'b0;
            x_use_imm <= 1'b0;
        end else if (m_flush) begin
            x_valid <= 1'b0;
        end else if (x_free) begin
            x_valid <= d_go;
            if (d_go) begin
                x_pc      <= q_pc;
                x_ir      <= d_ir;
                x_c_r     <= d_c;
                x_imm     <= d_imm;
                x_rs1     <= d_rs1;
                x_rs2     <= d_rs2;
                x_rd      <= d_rd;
                x_illegal <= ~d_legal;
                x_pred    <= d_pred;
                x_lui     <= d_legal & d_is_lui;
                x_auipc   <= d_legal & d_is_auipc;
                x_jal     <= d_legal & d_is_jal;
                x_jalr    <= d_legal & d_is_jalr;
                x_branch  <= d_legal & d_is_branch;
                x_load    <= d_legal & d_is_load;
                x_store   <= d_legal & d_is_store;
                x_alu     <= d_legal & (d_is_opimm | (d_is_op & ~d_is_md));
                x_md_r    <= d_legal & d_is_md;
                x_csr     <= d_legal & d_is_csr;
                x_priv    <= d_legal & d_is_priv;
                x_fencei  <= d_legal & d_is_fencei;
                x_amo_r   <= d_legal & d_is_amo;
                x_use_imm <= ~(d_is_op | d_is_branch);
            end
        end
    end

    // -----------------------------------------------------------------
    // The register file. It is read on the edge that moves an
    // instruction from D to X, which is the shape a block RAM has, and
    // written from W. A write that lands on the same edge as the read, or
    // while the instruction waits in X, is caught in `byp*`.
    // -----------------------------------------------------------------
    reg  [31:0] regs [0:31];
    reg  [31:0] rf_q1;
    reg  [31:0] rf_q2;
    reg  [31:0] byp1;
    reg  [31:0] byp2;
    reg         byp1_v;
    reg         byp2_v;

    reg  [4:0]  w_rd;
    reg  [31:0] w_result;
    wire        rf_we = (w_rd != 5'd0);

    // Whether this edge's write is to a register the instruction in D
    // reads, or the one waiting in X. All four are compared every cycle,
    // so that `d_go`, which arrives last of anything in the core, only
    // chooses between two answers that are already there.
    wire byp_d1 = rf_we & (w_rd == d_rs1);
    wire byp_d2 = rf_we & (w_rd == d_rs2);
    wire byp_x1 = rf_we & (w_rd == x_rs1);
    wire byp_x2 = rf_we & (w_rd == x_rs2);

    always @(posedge clk) begin
        if (d_go) begin
            rf_q1 <= regs[d_rs1];
            rf_q2 <= regs[d_rs2];
        end
        if (rf_we) regs[w_rd] <= w_result;
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            byp1   <= 32'd0;
            byp2   <= 32'd0;
            byp1_v <= 1'b0;
            byp2_v <= 1'b0;
        end else begin
            if (d_go) begin
                byp1_v <= byp_d1;
                if (byp_d1) byp1 <= w_result;
            end else if (byp_x1) begin
                byp1_v <= 1'b1;
                byp1   <= w_result;
            end
            if (d_go) begin
                byp2_v <= byp_d2;
                if (byp_d2) byp2 <= w_result;
            end else if (byp_x2) begin
                byp2_v <= 1'b1;
                byp2   <= w_result;
            end
        end
    end

    // -----------------------------------------------------------------
    // M registers, declared here because X forwards from them.
    // -----------------------------------------------------------------
    reg        m_valid;
    reg [30:0] m_pc;
    reg [30:0] m_npc;
    reg [31:0] m_ir;
    reg        m_c_r;
    reg [4:0]  m_rd;
    reg [31:0] m_result;   // the value, the address, or the CSR operand
    reg [31:0] m_sdata;    // what a store writes, in its byte lanes
    reg [3:0]  m_be;
    reg        m_exc;      // an exception found in D or X ...
    reg [1:0]  m_ecode;    // ... whose cause is twice this
    reg        m_load;
    reg        m_store;
    reg        m_csr;
    reg        m_priv;
    reg        m_fencei;
    reg        m_amo_r;

    wire m_c   = has_c & m_c_r;
    wire m_amo = has_a & m_amo_r;

    // A result that does not exist until the end of M.
    wire m_late = m_load | m_csr | m_amo;

    // -----------------------------------------------------------------
    // X: forward, compute, decide.
    // -----------------------------------------------------------------
    wire x_fw1_m = m_valid & (m_rd != 5'd0) & (m_rd == x_rs1);
    wire x_fw2_m = m_valid & (m_rd != 5'd0) & (m_rd == x_rs2);
    wire x_fw1_w = rf_we & (w_rd == x_rs1);
    wire x_fw2_w = rf_we & (w_rd == x_rs2);

    wire [31:0] x_r1 = (x_rs1 == 5'd0) ? 32'd0
                     : x_fw1_m ? m_result
                     : x_fw1_w ? w_result
                     : byp1_v  ? byp1
                     :           rf_q1;
    wire [31:0] x_r2 = (x_rs2 == 5'd0) ? 32'd0
                     : x_fw2_m ? m_result
                     : x_fw2_w ? w_result
                     : byp2_v  ? byp2
                     :           rf_q2;
    // The load-use stall: the value wanted is still on its way through M.
    wire x_ready = ~((x_fw1_m | x_fw2_m) & m_late);

    wire [2:0] x_f3 = x_ir[14:12];
    wire [6:0] x_f7 = x_ir[31:25];

    wire [31:0] x_b = x_use_imm ? x_imm : x_r2;

    wire x_slt      = x_alu & ((x_f3 == 3'b010) | (x_f3 == 3'b011));
    wire x_do_sub   = (x_alu & ~x_use_imm & x_f7[5] & (x_f3 == 3'b000)) | x_slt | x_branch;
    wire x_cmp_sign = x_branch ? ~x_f3[1] : (x_f3 == 3'b010);

    wire [32:0] x_a_ext  = {x_r1[31] & x_cmp_sign, x_r1};
    wire [32:0] x_b_ext  = {x_b[31]  & x_cmp_sign, x_b};
    wire [32:0] x_addsub = x_do_sub ? (x_a_ext - x_b_ext) : (x_a_ext + x_b_ext);
    wire [31:0] x_sum    = x_addsub[31:0];
    wire        x_less   = x_addsub[32];
    wire        x_equal  = (x_r1 == x_b);

    wire [4:0]  x_shamt    = x_b[4:0];
    wire        x_sra      = x_f7[5] & (x_f3 == 3'b101);
    wire [32:0] x_shr_in   = {x_sra & x_r1[31], x_r1};
    wire [32:0] x_shr_full = $signed(x_shr_in) >>> x_shamt;
    wire [31:0] x_shl      = x_r1 << x_shamt;

    reg [31:0] x_alu_out;
    always @(*) begin
        case (x_f3)
            3'b000:  x_alu_out = x_sum;
            3'b001:  x_alu_out = x_shl;
            3'b010:  x_alu_out = {31'd0, x_less};
            3'b011:  x_alu_out = {31'd0, x_less};
            3'b100:  x_alu_out = x_r1 ^ x_b;
            3'b101:  x_alu_out = x_shr_full[31:0];
            3'b110:  x_alu_out = x_r1 | x_b;
            default: x_alu_out = x_r1 & x_b;
        endcase
    end

    reg x_cond;
    always @(*) begin
        case (x_f3)
            3'b000:  x_cond = x_equal;
            3'b001:  x_cond = ~x_equal;
            3'b100:  x_cond = x_less;
            3'b101:  x_cond = ~x_less;
            3'b110:  x_cond = x_less;
            default: x_cond = ~x_less;
        endcase
    end

    // Where the instruction goes next.
    wire [30:0] x_pc_imm  = x_pc + x_imm[31:1];
    wire [30:0] x_pc_next = x_pc + (x_c ? 31'd1 : 31'd2);
    wire        x_taken   = x_branch & x_cond;
    wire [30:0] x_npc     = x_jalr              ? x_sum[31:1]
                          : (x_jal | x_taken)   ? x_pc_imm
                          :                       x_pc_next;
    // Without C an instruction can only start on a multiple of four.
    wire x_tgt_bad = ~has_c & (x_jal | x_jalr | x_taken) & x_npc[0];

    // Data memory: which lanes, and whether the address suits the width.
    wire [1:0] x_off    = x_sum[1:0];
    wire       x_size_h = ~x_amo & (x_f3[1:0] == 2'b01);
    wire       x_size_w = x_amo | (x_f3[1:0] == 2'b10);
    wire       x_is_mem = x_load | x_store | x_amo;
    wire       x_mem_bad = x_is_mem & ((x_size_h & x_off[0]) | (x_size_w & (x_off != 2'b00)));
    wire       x_amo_lr  = x_amo & (x_ir[31:27] == 5'b00010);

    reg [3:0]  x_be;
    reg [31:0] x_sdata;
    always @(*) begin
        if (x_size_w) begin
            x_be    = 4'b1111;
            x_sdata = x_r2;
        end else if (x_size_h) begin
            x_be    = x_off[1] ? 4'b1100 : 4'b0011;
            x_sdata = {2{x_r2[15:0]}};
        end else begin
            x_be    = 4'b0001 << x_off;
            x_sdata = {4{x_r2[7:0]}};
        end
    end

    // The M extension.
    wire        md_done;
    wire [31:0] md_result;
    wire        x_md_wait = x_md & ~md_done;
    generate
        if (EXT_M != 0) begin : g_muldiv
            rv32imac_muldiv #(
                .DIVIDER  (DIVIDER),
                .MUL_FAST (MUL_FAST)
            ) u_muldiv (
                .clk    (clk),
                .rst_n  (rst_n),
                .start  (x_valid & x_md & x_ready & ~md_done),
                .clear  (x_go | m_flush),
                .op     (x_f3),
                .a      (x_r1),
                .b      (x_r2),
                .done   (md_done),
                .result (md_result)
            );
        end else begin : g_no_muldiv
            assign md_done   = 1'b1;
            assign md_result = 32'd0;
        end
    endgenerate

    wire       x_exc   = x_illegal | x_tgt_bad | x_mem_bad;
    wire [1:0] x_ecode = x_illegal ? 2'd1
                       : x_tgt_bad ? 2'd0
                       : (x_load | x_amo_lr) ? 2'd2
                       :                       2'd3;

    reg [31:0] x_result;
    always @(*) begin
        if      (x_tgt_bad)       x_result = {x_npc, 1'b0};
        else if (x_is_mem)        x_result = x_sum;
        else if (x_lui)           x_result = x_imm;
        else if (x_auipc)         x_result = {x_pc_imm, 1'b0};
        else if (x_jal | x_jalr)  x_result = {x_pc_next, 1'b0};
        else if (x_md)            x_result = md_result;
        else if (x_csr)           x_result = x_f3[2] ? {27'd0, x_ir[19:15]} : x_r1;
        else                      x_result = x_alu_out;
    end

    assign x_go = x_valid & x_ready & ~x_md_wait & m_free & ~m_flush;

    assign x_redirect = x_go & ~x_exc
                      & ((x_branch & (x_taken != x_pred)) | (x_jal & ~x_pred) | x_jalr);
    // Where a redirect from X goes. A branch is redirected only when the
    // prediction was wrong, so its target is whichever way was not
    // predicted, and that does not wait for the comparison.
    assign x_target   = x_jalr              ? x_sum[31:1]
                      : (x_branch & x_pred) ? x_pc_next
                      :                       x_pc_imm;

    // The branch history: two-bit counters, flip-flops so that reset
    // clears them and a simulation never sees one unknown.
    generate
        if (BRANCH_PRED == 2) begin : g_bht
            localparam BHT_N = 1 << BHT_BITS;
            reg  [2*BHT_N-1:0] bht;
            wire [BHT_BITS-1:0] bht_ri = q_pc[BHT_BITS-1:0];
            wire [BHT_BITS-1:0] bht_wi = x_pc[BHT_BITS-1:0];
            wire [1:0] bht_old = bht[{bht_wi, 1'b0} +: 2];
            wire [1:0] bht_new = x_taken ? ((bht_old == 2'd3) ? 2'd3 : bht_old + 2'd1)
                                         : ((bht_old == 2'd0) ? 2'd0 : bht_old - 2'd1);
            assign bht_rd = bht[{bht_ri, 1'b0} +: 2];
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    bht <= {(2*BHT_N){1'b0}};
                end else if (x_go & x_branch) begin
                    bht[{bht_wi, 1'b0} +: 2] <= bht_new;
                end
            end
        end else begin : g_no_bht
            assign bht_rd = 2'b00;
        end
    endgenerate

    // -----------------------------------------------------------------
    // M: the commit point.
    // -----------------------------------------------------------------
    wire [2:0]  m_f3   = m_ir[14:12];
    wire [4:0]  m_f5   = m_ir[31:27];
    wire [11:0] m_csra = m_ir[31:20];
    wire m_lr  = m_amo & (m_f5 == 5'b00010);
    wire m_sc  = m_amo & (m_f5 == 5'b00011);
    wire m_rmw = m_amo & ~m_lr & ~m_sc;
    wire m_ecall  = m_priv & (m_ir[31:20] == 12'h000);
    wire m_ebreak = m_priv & (m_ir[31:20] == 12'h001);
    wire m_mret   = m_priv & (m_ir[31:20] == 12'h302);
    wire m_wfi    = m_priv & (m_ir[31:20] == 12'h105);

    // ---- CSR state ----------------------------------------------------
    reg        priv_m_r;       // the hart is in M mode
    reg        mstatus_mie;
    reg        mstatus_mpie;
    reg        mstatus_mpp_r;  // MPP is M (11) rather than U (00)
    reg        mstatus_mprv;
    reg        mstatus_tw;
    reg [29:0] mtvec_base;
    reg        mtvec_vec;
    reg        mcen_cy;
    reg        mcen_ir;
    reg [31:0] mscratch_r;
    reg [30:0] mepc_r;
    reg        mcause_int;
    reg [3:0]  mcause_code;
    reg [31:0] mtval_r;
    reg        mie_e;
    reg        mie_t;
    reg        mie_s;
    reg [63:0] mcycle_r;
    reg [63:0] minstret_r;
    reg        resv_v;
    reg [29:0] resv_addr;
    reg        m_busy;         // the instruction in M has been there a cycle
    reg        amo_ph;         // an AMO has read and is now writing
    reg [31:0] amo_q;          // what it read

    wire priv_m      = has_u ? priv_m_r      : 1'b1;
    wire mstatus_mpp = has_u ? mstatus_mpp_r : 1'b1;

    wire [31:0] mstatus_w = {10'd0, mstatus_tw, 3'd0, mstatus_mprv, 4'd0,
                             {2{mstatus_mpp}}, 3'd0, mstatus_mpie, 3'd0, mstatus_mie, 3'd0};
    wire [31:0] mip_w     = {20'd0, irq_external, 3'd0, irq_timer, 3'd0, irq_software, 3'd0};
    wire [31:0] mie_w     = {20'd0, mie_e, 3'd0, mie_t, 3'd0, mie_s, 3'd0};
    wire [31:0] mepc_w    = {mepc_r, 1'b0};
    wire [31:0] mcause_w  = {mcause_int, 27'd0, mcause_code};

    // ---- CSR access -----------------------------------------------------
    // The hardware performance counters and their event selectors exist
    // and are zero: mhpmcounter3..31, their high halves, mhpmevent3..31,
    // and hpmcounter3..31 with their high halves.
    wire csr_lo5_hpm = (m_csra[4:0] >= 5'd3);
    wire csr_is_hpm  = csr_lo5_hpm
                     & ((m_csra[11:5] == 7'b1011_000) | (m_csra[11:5] == 7'b1011_100)
                      | (m_csra[11:5] == 7'b0011_001)
                      | (m_csra[11:5] == 7'b1100_000) | (m_csra[11:5] == 7'b1100_100));

    reg [31:0] csr_rdata;
    reg        csr_known;
    always @(*) begin
        csr_rdata = 32'd0;
        csr_known = 1'b1;
        case (m_csra)
            12'h300: csr_rdata = mstatus_w;
            12'h301: csr_rdata = MISA;
            12'h304: csr_rdata = mie_w;
            12'h305: csr_rdata = {mtvec_base, 1'b0, mtvec_vec};
            12'h306: begin
                csr_rdata = {29'd0, mcen_ir, 1'b0, mcen_cy};
                csr_known = has_u;
            end
            12'h310: csr_rdata = 32'd0;                 // mstatush
            12'h320: csr_rdata = 32'd0;                 // mcountinhibit
            12'h340: csr_rdata = mscratch_r;
            12'h341: csr_rdata = mepc_w;
            12'h342: csr_rdata = mcause_w;
            12'h343: csr_rdata = mtval_r;
            12'h344: csr_rdata = mip_w;
            12'hB00, 12'hC00: csr_rdata = mcycle_r[31:0];
            12'hB02, 12'hC02: csr_rdata = minstret_r[31:0];
            12'hB80, 12'hC80: csr_rdata = mcycle_r[63:32];
            12'hB82, 12'hC82: csr_rdata = minstret_r[63:32];
            12'hF11, 12'hF12, 12'hF13, 12'hF14, 12'hF15: csr_rdata = 32'd0;
            default: csr_known = csr_is_hpm;
        endcase
    end

    // The address says who may touch it (bits 9:8) and whether it can be
    // written at all (bits 11:10). In U mode the only registers there are
    // are the counters, and `mcounteren` decides each.
    wire csr_user_ok = (m_csra[11:8] == 4'hC)
                     & (((m_csra[4:0] == 5'd0) & mcen_cy) | ((m_csra[4:0] == 5'd2) & mcen_ir));
    wire csr_wsel    = (m_f3[1:0] == 2'b01);
    wire csr_wr      = csr_wsel | (m_ir[19:15] != 5'd0);
    wire csr_bad     = ~csr_known | (csr_wr & (m_csra[11:10] == 2'b11))
                     | (~priv_m & ~csr_user_ok);

    reg [31:0] csr_wdata;
    always @(*) begin
        case (m_f3[1:0])
            2'b01:   csr_wdata = m_result;
            2'b10:   csr_wdata = csr_rdata | m_result;
            default: csr_wdata = csr_rdata & ~m_result;
        endcase
    end

    // ---- traps ----------------------------------------------------------
    wire [31:0] irq_active = mip_w & mie_w;
    wire        irq_any    = irq_active[11] | irq_active[7] | irq_active[3];
    wire        irq_open   = ~priv_m | mstatus_mie;
    wire [3:0]  irq_code   = irq_active[11] ? 4'd11
                           : irq_active[3]  ? 4'd3
                           :                  4'd7;
    // An interrupt is taken on an instruction that has only just arrived:
    // one that has started a memory access, or a WFI that has gone to
    // sleep, finishes first.
    wire m_irq = m_valid & irq_any & irq_open & ~m_busy;

    wire m_ill = m_exc ? 1'b0
               : (m_csr & csr_bad) | (m_mret & ~priv_m) | (m_wfi & ~priv_m & mstatus_tw);
    wire m_exc_any = m_valid & ~m_irq & (m_exc | m_ill | m_ecall | m_ebreak);

    reg [3:0]  exc_code;
    reg [31:0] exc_tval;
    always @(*) begin
        if (m_exc) begin
            exc_code = {1'b0, m_ecode, 1'b0};
            exc_tval = (m_ecode == 2'd1) ? m_ir : m_result;
        end else if (m_ill) begin
            exc_code = 4'd2;
            exc_tval = m_ir;
        end else if (m_ebreak) begin
            exc_code = 4'd3;
            exc_tval = {m_pc, 1'b0};
        end else begin
            exc_code = priv_m ? 4'd11 : 4'd8;
            exc_tval = 32'd0;
        end
    end

    wire        m_trap    = m_irq | m_exc_any;
    wire [29:0] trap_base = mtvec_base + ((mtvec_vec & m_irq) ? {26'd0, irq_code} : 30'd0);

    // ---- data memory ----------------------------------------------------
    wire sc_ok   = resv_v & (resv_addr == m_result[31:2]);
    wire m_asks  = m_load | m_store | m_lr | (m_sc & sc_ok) | m_rmw;
    wire m_req   = m_valid & ~m_trap & m_asks;
    wire m_write = m_store | m_sc | (m_rmw & amo_ph);

    reg [31:0] amo_new;
    wire       amo_lt_s = ($signed(amo_q) < $signed(m_sdata));
    wire       amo_lt_u = (amo_q < m_sdata);
    always @(*) begin
        case (m_f5[4:2])
            3'b000:  amo_new = m_f5[0] ? m_sdata : (amo_q + m_sdata);   // AMOSWAP, AMOADD
            3'b001:  amo_new = amo_q ^ m_sdata;
            3'b011:  amo_new = amo_q & m_sdata;
            3'b010:  amo_new = amo_q | m_sdata;
            3'b100:  amo_new = amo_lt_s ? amo_q : m_sdata;              // AMOMIN
            3'b101:  amo_new = amo_lt_s ? m_sdata : amo_q;              // AMOMAX
            3'b110:  amo_new = amo_lt_u ? amo_q : m_sdata;              // AMOMINU
            default: amo_new = amo_lt_u ? m_sdata : amo_q;              // AMOMAXU
        endcase
    end

    assign dmem_addr  = {m_result[31:2], 2'b00};
    assign dmem_req   = m_req;
    assign dmem_we    = m_req & m_write;
    assign dmem_be    = m_write ? m_be : 4'b1111;
    assign dmem_wdata = m_rmw ? amo_new : m_sdata;

    wire [1:0]  m_off   = m_result[1:0];
    wire [7:0]  ld_byte = m_off[1] ? (m_off[0] ? dmem_rdata[31:24] : dmem_rdata[23:16])
                                   : (m_off[0] ? dmem_rdata[15:8]  : dmem_rdata[7:0]);
    wire [15:0] ld_half = m_off[1] ? dmem_rdata[31:16] : dmem_rdata[15:0];
    reg  [31:0] ld_data;
    always @(*) begin
        if (m_amo) begin
            ld_data = dmem_rdata;
        end else begin
            case (m_f3)
                3'b000:  ld_data = {{24{ld_byte[7]}}, ld_byte};
                3'b001:  ld_data = {{16{ld_half[15]}}, ld_half};
                3'b100:  ld_data = {24'd0, ld_byte};
                3'b101:  ld_data = {16'd0, ld_half};
                default: ld_data = dmem_rdata;
            endcase
        end
    end

    // ---- completion -------------------------------------------------------
    wire wfi_wake  = irq_any;
    wire m_done    = m_valid & ~m_trap
                   & (m_asks ? (dmem_ready & (~m_rmw | amo_ph))
                      : m_wfi ? wfi_wake
                      :         1'b1);
    wire m_leave   = m_done | m_trap;
    assign m_free  = ~m_valid | m_leave;

    wire m_do_mret   = m_done & m_mret;
    wire m_do_fencei = m_done & m_fencei;
    assign m_redirect = m_trap | m_do_mret | m_do_fencei;
    assign m_flush    = m_redirect;
    assign m_target   = m_trap    ? {trap_base, 1'b0}
                      : m_do_mret ? {mepc_r[30:1], mepc_r[0] & has_c}
                      :             m_npc;

    reg [31:0] m_wb;
    always @(*) begin
        if      (m_rmw)          m_wb = amo_q;
        else if (m_sc)           m_wb = {31'd0, ~sc_ok};
        else if (m_load | m_lr)  m_wb = ld_data;
        else if (m_csr)          m_wb = csr_rdata;
        else                     m_wb = m_result;
    end

    wire csr_we = m_done & m_csr & csr_wr;
    wire [63:0] mcycle_inc   = mcycle_r + 64'd1;
    wire [63:0] minstret_inc = minstret_r + 64'd1;
    wire csr_w_instret = csr_we & ((m_csra == 12'hB02) | (m_csra == 12'hB82));

    // ---- W and the trace --------------------------------------------------
    reg        w_valid;      // an instruction retired or trapped
    reg        w_trap;       // ... and it was a trap
    reg        w_trapped;    // a trap was entered (exception or interrupt)
    reg [30:0] w_pc;
    reg        intr_next;    // the next instruction is the first of a handler

    assign dbg_pc     = {w_pc, 1'b0};
    assign dbg_retire = w_valid & ~w_trap;
    assign dbg_trap   = w_trapped;
    assign sleep      = m_valid & m_wfi & m_busy;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            m_valid  <= 1'b0;
            m_pc     <= 31'd0;
            m_npc    <= 31'd0;
            m_ir     <= 32'd0;
            m_c_r    <= 1'b0;
            m_rd     <= 5'd0;
            m_result <= 32'd0;
            m_sdata  <= 32'd0;
            m_be     <= 4'd0;
            m_exc    <= 1'b0;
            m_ecode  <= 2'd0;
            m_load   <= 1'b0;
            m_store  <= 1'b0;
            m_csr    <= 1'b0;
            m_priv   <= 1'b0;
            m_fencei <= 1'b0;
            m_amo_r  <= 1'b0;
            m_busy   <= 1'b0;
            amo_ph   <= 1'b0;
            amo_q    <= 32'd0;

            w_valid   <= 1'b0;
            w_trap    <= 1'b0;
            w_trapped <= 1'b0;
            w_pc      <= 31'd0;
            w_rd      <= 5'd0;
            w_result  <= 32'd0;
            intr_next <= 1'b0;

            priv_m_r      <= 1'b1;
            mstatus_mie   <= 1'b0;
            mstatus_mpie  <= 1'b0;
            mstatus_mpp_r <= 1'b1;
            mstatus_mprv  <= 1'b0;
            mstatus_tw    <= 1'b0;
            mtvec_base    <= 30'd0;
            mtvec_vec     <= 1'b0;
            mcen_cy       <= 1'b0;
            mcen_ir       <= 1'b0;
            mscratch_r    <= 32'd0;
            mepc_r        <= 31'd0;
            mcause_int    <= 1'b0;
            mcause_code   <= 4'd0;
            mtval_r       <= 32'd0;
            mie_e         <= 1'b0;
            mie_t         <= 1'b0;
            mie_s         <= 1'b0;
            mcycle_r      <= 64'd0;
            minstret_r    <= 64'd0;
            resv_v        <= 1'b0;
            resv_addr     <= 30'd0;
        end else begin
            // -- the M register --
            if (m_free) begin
                m_valid <= x_go;
                m_busy  <= 1'b0;
                amo_ph  <= 1'b0;
                if (x_go) begin
                    m_pc     <= x_pc;
                    m_npc    <= x_npc;
                    m_ir     <= x_ir;
                    m_c_r    <= x_c;
                    m_rd     <= x_exc ? 5'd0 : x_rd;
                    m_result <= x_result;
                    m_sdata  <= x_sdata;
                    m_be     <= x_be;
                    m_exc    <= x_exc;
                    m_ecode  <= x_ecode;
                    m_load   <= x_load;
                    m_store  <= x_store;
                    m_csr    <= x_csr;
                    m_priv   <= x_priv;
                    m_fencei <= x_fencei;
                    m_amo_r  <= x_amo;
                end
            end else begin
                m_busy <= 1'b1;
                if (m_req & dmem_ready & m_rmw & ~amo_ph) begin
                    amo_ph <= 1'b1;
                    amo_q  <= dmem_rdata;
                end
            end

            // -- W --
            w_valid   <= m_done | m_exc_any;
            w_trap    <= m_exc_any;
            w_trapped <= m_trap;
            if (m_leave) w_pc <= m_pc;
            w_rd      <= m_done ? m_rd : 5'd0;
            w_result  <= m_wb;
            if (m_irq)                    intr_next <= 1'b1;
            else if (m_done | m_exc_any)  intr_next <= m_exc_any;

            // -- counters --
            // A write to half of one is the value that half holds
            // afterwards, and the instruction that writes `minstret` is
            // not counted on top.
            mcycle_r[31:0]  <= (csr_we & (m_csra == 12'hB00)) ? csr_wdata : mcycle_inc[31:0];
            mcycle_r[63:32] <= (csr_we & (m_csra == 12'hB80)) ? csr_wdata : mcycle_inc[63:32];
            if (csr_w_instret) begin
                if (m_csra == 12'hB02) minstret_r[31:0]  <= csr_wdata;
                else                   minstret_r[63:32] <= csr_wdata;
            end else if (m_done) begin
                minstret_r <= minstret_inc;
            end

            // -- the reservation --
            if (m_trap | m_do_mret | (m_done & m_sc)) begin
                resv_v <= 1'b0;
            end else if (m_done & m_lr) begin
                resv_v    <= 1'b1;
                resv_addr <= m_result[31:2];
            end

            // -- CSR writes, then what a trap or MRET does to them --
            if (csr_we) begin
                case (m_csra)
                    12'h300: begin
                        mstatus_mie  <= csr_wdata[3];
                        mstatus_mpie <= csr_wdata[7];
                        if (has_u) begin
                            // MPP is WARL: M and U are the legal values.
                            if (csr_wdata[12:11] == 2'b11) mstatus_mpp_r <= 1'b1;
                            if (csr_wdata[12:11] == 2'b00) mstatus_mpp_r <= 1'b0;
                            mstatus_mprv <= csr_wdata[17];
                            mstatus_tw   <= csr_wdata[21];
                        end
                    end
                    12'h304: begin
                        mie_e <= csr_wdata[11];
                        mie_t <= csr_wdata[7];
                        mie_s <= csr_wdata[3];
                    end
                    12'h305: begin
                        mtvec_base <= csr_wdata[31:2];
                        mtvec_vec  <= csr_wdata[0];
                    end
                    12'h306: begin
                        mcen_cy <= csr_wdata[0];
                        mcen_ir <= csr_wdata[2];
                    end
                    12'h340: mscratch_r <= csr_wdata;
                    12'h341: mepc_r <= {csr_wdata[31:2], csr_wdata[1] & has_c};
                    12'h342: begin
                        mcause_int  <= csr_wdata[31];
                        mcause_code <= csr_wdata[3:0];
                    end
                    12'h343: mtval_r <= csr_wdata;
                    default: mtval_r <= mtval_r;
                endcase
            end

            if (m_trap) begin
                mepc_r        <= m_pc;
                mcause_int    <= m_irq;
                mcause_code   <= m_irq ? irq_code : exc_code;
                mtval_r       <= m_irq ? 32'd0 : exc_tval;
                mstatus_mpie  <= mstatus_mie;
                mstatus_mie   <= 1'b0;
                mstatus_mpp_r <= priv_m;
                priv_m_r      <= 1'b1;
            end else if (m_do_mret) begin
                mstatus_mie   <= mstatus_mpie;
                mstatus_mpie  <= 1'b1;
                priv_m_r      <= mstatus_mpp;
                mstatus_mpp_r <= ~has_u;
                if (~mstatus_mpp) mstatus_mprv <= 1'b0;
            end
        end
    end

    // -----------------------------------------------------------------
    // RVFI.
    // -----------------------------------------------------------------
    generate
        if (RVFI != 0) begin : g_rvfi
            // What the instruction read, carried beside it from X.
            reg [15:0] x_raw;
            reg [15:0] m_raw;
            reg [4:0]  m_rs1;
            reg [4:0]  m_rs2;
            reg [31:0] m_r1;
            reg [31:0] m_r2;

            reg [63:0] order;
            reg [31:0] r_insn;
            reg        r_intr;
            reg        r_mode;
            reg [4:0]  r_rs1;
            reg [4:0]  r_rs2;
            reg [31:0] r_r1;
            reg [31:0] r_r2;
            reg [30:0] r_npc;
            reg [29:0] r_maddr;
            reg [3:0]  r_rmask;
            reg [3:0]  r_wmask;
            reg [31:0] r_rdata;
            reg [31:0] r_wdata;

            wire m_reads  = m_load | m_lr | m_rmw;
            wire m_writes = m_store | (m_sc & sc_ok) | m_rmw;

            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    x_raw   <= 16'd0;
                    m_raw   <= 16'd0;
                    m_rs1   <= 5'd0;
                    m_rs2   <= 5'd0;
                    m_r1    <= 32'd0;
                    m_r2    <= 32'd0;
                    order   <= 64'd0;
                    r_insn  <= 32'd0;
                    r_intr  <= 1'b0;
                    r_mode  <= 1'b1;
                    r_rs1   <= 5'd0;
                    r_rs2   <= 5'd0;
                    r_r1    <= 32'd0;
                    r_r2    <= 32'd0;
                    r_npc   <= 31'd0;
                    r_maddr <= 30'd0;
                    r_rmask <= 4'd0;
                    r_wmask <= 4'd0;
                    r_rdata <= 32'd0;
                    r_wdata <= 32'd0;
                end else begin
                    if (d_go) x_raw <= q_data[15:0];
                    if (m_free & x_go) begin
                        m_raw <= x_raw;
                        m_rs1 <= x_rs1;
                        m_rs2 <= x_rs2;
                        m_r1  <= x_r1;
                        m_r2  <= x_r2;
                    end
                    if (w_valid) order <= order + 64'd1;
                    if (m_done | m_exc_any) begin
                        r_insn  <= m_c ? {16'd0, m_raw} : m_ir;
                        r_intr  <= intr_next;
                        r_mode  <= priv_m;
                        r_rs1   <= m_rs1;
                        r_rs2   <= m_rs2;
                        r_r1    <= m_r1;
                        r_r2    <= m_r2;
                        r_npc   <= m_target;
                        r_maddr <= m_result[31:2];
                        r_rmask <= (m_done & m_reads)  ? 4'b1111 : 4'b0000;
                        r_wmask <= (m_done & m_writes) ? dmem_be : 4'b0000;
                        r_rdata <= m_rmw ? amo_q : dmem_rdata;
                        r_wdata <= dmem_wdata;
                        if (~m_redirect) r_npc <= m_npc;
                    end
                end
            end

            wire r_mem = (r_rmask != 4'd0) | (r_wmask != 4'd0);

            assign rvfi_valid     = w_valid;
            assign rvfi_order     = order;
            assign rvfi_insn      = r_insn;
            assign rvfi_trap      = w_trap;
            assign rvfi_halt      = 1'b0;
            assign rvfi_intr      = r_intr;
            assign rvfi_mode      = {2{r_mode}};
            assign rvfi_ixl       = 2'b01;
            assign rvfi_rs1_addr  = r_rs1;
            assign rvfi_rs2_addr  = r_rs2;
            assign rvfi_rs1_rdata = r_r1;
            assign rvfi_rs2_rdata = r_r2;
            assign rvfi_rd_addr   = w_rd;
            assign rvfi_rd_wdata  = (w_rd == 5'd0) ? 32'd0 : w_result;
            assign rvfi_pc_rdata  = {w_pc, 1'b0};
            assign rvfi_pc_wdata  = {r_npc, 1'b0};
            assign rvfi_mem_addr  = r_mem ? {r_maddr, 2'b00} : 32'd0;
            assign rvfi_mem_rmask = r_rmask;
            assign rvfi_mem_wmask = r_wmask;
            assign rvfi_mem_rdata = (r_rmask != 4'd0) ? r_rdata : 32'd0;
            assign rvfi_mem_wdata = (r_wmask != 4'd0) ? r_wdata : 32'd0;
            assign rvfi_csr_mstatus_wdata = mstatus_w;
            assign rvfi_csr_mepc_wdata    = mepc_w;
            assign rvfi_csr_mcause_wdata  = mcause_w;
            assign rvfi_csr_mtval_wdata   = mtval_r;
        end else begin : g_no_rvfi
            assign rvfi_valid     = 1'b0;
            assign rvfi_order     = 64'd0;
            assign rvfi_insn      = 32'd0;
            assign rvfi_trap      = 1'b0;
            assign rvfi_halt      = 1'b0;
            assign rvfi_intr      = 1'b0;
            assign rvfi_mode      = 2'b00;
            assign rvfi_ixl       = 2'b00;
            assign rvfi_rs1_addr  = 5'd0;
            assign rvfi_rs2_addr  = 5'd0;
            assign rvfi_rs1_rdata = 32'd0;
            assign rvfi_rs2_rdata = 32'd0;
            assign rvfi_rd_addr   = 5'd0;
            assign rvfi_rd_wdata  = 32'd0;
            assign rvfi_pc_rdata  = 32'd0;
            assign rvfi_pc_wdata  = 32'd0;
            assign rvfi_mem_addr  = 32'd0;
            assign rvfi_mem_rmask = 4'd0;
            assign rvfi_mem_wmask = 4'd0;
            assign rvfi_mem_rdata = 32'd0;
            assign rvfi_mem_wdata = 32'd0;
            assign rvfi_csr_mstatus_wdata = 32'd0;
            assign rvfi_csr_mepc_wdata    = 32'd0;
            assign rvfi_csr_mcause_wdata  = 32'd0;
            assign rvfi_csr_mtval_wdata   = 32'd0;
        end
    endgenerate
endmodule
