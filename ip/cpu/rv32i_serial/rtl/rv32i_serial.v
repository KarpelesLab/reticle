// rv32i_serial — a chunk-serial RV32I machine-mode processor core.
//
// What it does
//   The whole RV32I base integer instruction set, machine mode only, in a
//   datapath CHUNK bits wide: a 32-bit add, compare or shift takes
//   32 / CHUNK clocks, one chunk a clock from the bottom up, through a
//   CHUNK-bit adder with a carry flip-flop. It is built to be the
//   cheapest RV32I that runs real programs, a few hundred lookup tables
//   to drop beside an existing design, and the clocks per instruction
//   come second. `ip/cpu/rv32i_serial/README.md` is the long account:
//   what was measured and what was checked against what.
//
//   The register store. The registers live in one RAM read a chunk at a
//   time, (64 rows x 32 / CHUNK) words of CHUNK bits: one block RAM on
//   every family measured, copied once for its second read port. Rows
//   0..31 are x0..x31; with CSR = 1, rows 32..35 are the four CSRs that
//   hold whole words, mscratch, mepc, mtvec and mtval; the other rows are
//   never written. Everything else the hart has is in flip-flops.
//
//   Nothing relies on what the RAM holds before it is written, so it
//   needs no initial contents and a flow that cannot give a RAM any
//   (an ASIC's) builds the same core. x0 is zero in logic: a write to it
//   lands in row 0 like any other, and a read of row 0 is forced to zero
//   after the RAM, on both ports. A CSR immediate instruction's operand
//   is its rs1 field, taken from the instruction register like any other
//   immediate. Bits 1:0 of mtvec and mepc are forced to zero when they
//   are read, so they read zero even before anything has written them.
//   Every reset value the privileged manual specifies (M mode, mstatus.MIE
//   and MPRV = 0, misa, mcause = 0, the pc = RESET_VECTOR) is a
//   flip-flop with a reset or a constant.
//
//   Passes. Every instruction is a fetch and one or more passes over the
//   chunks. A pass is a prime clock, which only presents the first read
//   address (the RAM is read on a clock edge, a step ahead of its use),
//   then N = 32 / CHUNK steps, each of which reads, computes and writes a
//   chunk. A shift's pass has two prime clocks, because its first output
//   chunk needs two input chunks. The states:
//
//     FETCH   `imem_req` is high with `imem_addr` = pc until `imem_ready`.
//     EXEC    the main pass: an ALU result into rd, an address into the
//             address register, a comparison into two flags, or a CSR's
//             new value into its row and its old one into the data
//             register; the pc advances alongside where it can.
//     EXEC2   a second pass: a branch's pc, taken or not; JALR's link and
//             target; a register shift's result, its amount having been
//             read in EXEC. A taken branch to a misaligned target traps
//             at this pass's prime instead, and that clock becomes the
//             trap pass's prime.
//     MEM     `dmem_req` until `dmem_ready`; a load's word is captured.
//     LOAD    a load's (or a CSR's old) value into rd, a chunk a step,
//             placed and extended; the pc advances.
//     TRAP1   mtval is written.
//     TRAP2   mepc is written with the pc while the pc is replaced by
//             mtvec, chunk for chunk.
//
//   The pc, the address and data registers and the immediate are shift
//   registers; the immediate is taken whole at each pass's prime. The
//   pc moves a chunk a step through its own adder (+ 4, + a branch
//   offset, or + 0 to rotate it unchanged) or takes the ALU's result, so
//   `imem_addr` is the register itself and is stable for all of FETCH. A
//   store's data is read into the data register with the read index
//   masked, so a byte or half-word arrives already repeated across the
//   word and `dmem_wdata` is the register. A load's word is taken into it
//   whole and written to rd from the bottom, the write index offset by
//   the byte offset, with the sign captured from the bus at the transfer.
//
//   Shifts by whole chunks are a matter of which chunk is read; the
//   remainder is a funnel over two chunks. A right shift walks up the
//   register and a left shift walks down, so that a register shifted into
//   itself is never read after it has been written. A left shift is a
//   right shift of the bit-reversed word, so one funnel serves both.
//
//   The decode is of `imem_rdata`, taken into flip-flops on the fetch
//   edge beside the instruction register, so the control of every step
//   comes from flip-flops.
//
//   Against memories that answer in the cycle they are asked, with
//   N = 32 / CHUNK, an instruction takes N + 2 clocks for an ALU
//   operation, LUI, AUIPC, JAL, FENCE or MRET; N + 3 for a shift by an
//   immediate; 2N + 3 for a branch, taken or not, for JALR and for a CSR
//   instruction; 2N + 4 for a load, a store and a
//   shift by a register: 10, 11, 19 and 20 at CHUNK = 4. Each wait state
//   either memory adds is a clock more.
//
//   Both memory ports use `rv32i`'s handshake unchanged: the core holds
//   the request and its address stable until it sees `*_ready` high at a
//   rising clock edge, and that edge is the transfer. `imem_addr` and
//   `dmem_addr` are always word aligned and `dmem_be` says which byte
//   lanes a store writes; a read is always a whole word. Like `rv32i` it
//   never asks on both ports in the same cycle, so one memory can serve
//   both.
//
//   Machine mode, with CSR = 1. `mstatus` has MIE and MPIE, and MPP reads
//   3; `mie` and `mip` have their M-mode software, timer and external
//   bits, `mip`'s being the three inputs; `mtvec` is direct mode only
//   (bits 1:0 read zero); `mepc` keeps bits 1:0 zero; `mcause` holds bit
//   31 and bits 3:0; `mscratch` and `mtval` are whole words; `misa` reads
//   0x40000100 and ignores writes; `mstatush`, `mvendorid`, `marchid`,
//   `mimpid`, `mhartid` and `mconfigptr` read zero. Any other CSR, and a
//   write to a CSR whose address says it is read only, is an illegal
//   instruction. There are no counters: `cycle`, `instret`, `mcycle` and
//   the rest are not here, and touching one traps.
//
//   Exceptions, with `mcause` and what `mtval` is given:
//
//     0   instruction address misaligned   the target (a taken branch,
//                                          JAL or JALR, which neither
//                                          links nor goes)
//     2   illegal instruction              the instruction's bits
//     3   breakpoint (EBREAK)              the instruction's address
//     4   load address misaligned          the address
//     6   store address misaligned         the address
//     11  environment call (ECALL)         0
//
//   Interrupts are `irq_external`, `irq_software` and `irq_timer`, `mip`
//   bits 11, 3 and 7, causes 0x8000000B, 0x80000003 and 0x80000007, in
//   that order of priority. One is taken at the end of an instruction
//   when `mstatus.MIE` and its `mie` bit are set, before the next is
//   fetched: `mepc` is the instruction that has not run. WFI waits, with
//   nothing on either bus, until an interrupt is pending in `mip & mie`
//   whether or not MIE is set, and then retires. MRET restores MIE from
//   MPIE and sets MPIE. FENCE and FENCE.I are no-ops: nothing is cached.
//
//   With CSR = 0 there are no CSRs, no interrupts (the inputs are
//   ignored) and no SYSTEM instructions, but every case above still
//   traps, to the fixed address TRAP_VECTOR: an illegal word, which here
//   includes every SYSTEM-opcode word (ECALL, EBREAK, MRET, WFI and the
//   six CSR instructions); a misaligned load or store; a JAL, JALR or
//   taken branch to an address that is not a multiple of four. The
//   instruction changes nothing — no register, no memory access, no link
//   — and the next fetch is from TRAP_VECTOR. Nothing records where it
//   came from (there is no mepc); `dbg_trap` and `dbg_pc` say so outside.
//
//   `dbg_trap` pulses for one clock for every trap, exception or
//   interrupt, with or without CSRs: in the first clock of the fetch of
//   the handler's first instruction, with `dbg_pc` the trap's mepc (the
//   address of the instruction that trapped, or for an interrupt of the
//   one it was taken before). `dbg_retire` pulses in the clock after an
//   instruction retires, so for an interrupt the order is the retirement
//   of the instruction before it, then the trap.
//
//   Register-store collisions. A block RAM read and written at one
//   address in one clock, on different ports, may return anything, so no
//   address is ever read on either port in a clock that writes it —
//   whether or not the data read is wanted. The argument:
//
//     - A port whose data the next clock will not use reads row 63, which
//       nothing writes (writes go to rows 0..35). The reads that are used
//       are, on port a, rs1 or a CSR row in EXEC (an ALU operand, an
//       address, a comparison, a CSR's old value, MRET's mepc), rs1 in
//       EXEC2 for JALR and a register shift, rs1 in TRAP1 for a load's,
//       store's or JALR's mtval, and mtvec in TRAP2; on port b, rs2 (or
//       a CSR instruction's rs1) in EXEC for OP, a branch, a store and a
//       register-form CSR instruction. FETCH, MEM, LOAD, an interrupt's or
//       an illegal word's TRAP1, and a shift's chunks past the end of the
//       word read row 63 on both.
//     - A used read is in the same pass as any write of its clock, and a
//       pass reads chunk k + 1 at step k while it writes chunk k: the
//       read index is a count N wide, so at the last step it is chunk 0,
//       and N >= 4. ALU results, JAL's and JALR's links, a CSR's new
//       value (written to its own row as it is read) are such passes. A
//       right shift writes chunk k and reads chunk k + 2 + q (q whole
//       chunks of the amount), a left shift writes N-1-k and reads
//       N-1-(k+2+q): never the same chunk, and row 63 once k + 2 + q
//       passes the end. TRAP1 writes mtval's row and reads a register's;
//       TRAP2 writes mepc's and reads mtvec's.
//     - The writes outside such a pass are a load's or a CSR's old value
//       in LOAD, and an SLT's bit 0 in the clock after its pass (the next
//       FETCH, or an interrupt's first TRAP1 clock): both ports read row
//       63 then.
//
//   Before this was arranged, three collisions were possible, all on
//   reads whose data was thrown away: an SLT into one of its own sources
//   (the deferred bit-0 write against the fetch's idle reads), a byte
//   load from offset 3 into its own base at CHUNK = 8 (the load's write
//   index level with the idle read index), and a shift into its own
//   source by an amount that runs whole chunks off the end.
//
//   RVFI = 1 drives the RISC-V Formal Interface on the `rvfi_*` ports as
//   `rv32imac` does: a record per retired or trapped instruction, M mode,
//   the registers read and written, the memory access as the bus saw it,
//   and `mstatus`, `mepc`, `mcause` and `mtval` after it; `rvfi_intr`
//   marks the first instruction of a handler. With CSR = 0 the four CSR
//   ports are zero on every record, since there are no CSRs: a trap's
//   record is rvfi_trap, pc_rdata the instruction, pc_wdata TRAP_VECTOR,
//   nothing written. The record comes a clock
//   after the instruction ends. It reads whole registers out of the
//   store, which no block RAM can do, so it is a simulation and formal
//   feature: an FPGA flow can only put the store in lookup-table RAM.
//
// What it does not do
//   No M, A, C or other extension; no user or supervisor mode, no PMP,
//   no counters, no vectored `mtvec`, no debug module. No bus error
//   input, so no access faults: a memory that cannot answer must not
//   raise `*_ready`. Misaligned loads and stores trap and are not
//   emulated. There is no `sleep` output: a system that wants to gate a
//   clock during WFI has only the two quiet buses to go by.
//
//   A reset does not clear the register store: `x1`..`x31` are undefined
//   after reset, as the ISA allows, and so are `mscratch`, `mepc` (bits
//   31:2), `mtvec` (bits 31:2) and `mtval`, as the privileged manual
//   allows. Software must write `mtvec` before anything traps. RESET_VECTOR
//   and TRAP_VECTOR have their bits 1:0 ignored, so the pc is always a
//   multiple of four and `imem_addr` is always the pc.
//
//   The three interrupt inputs must already be synchronous to `clk`.
module rv32i_serial #(
    // The address the core fetches from after reset.
    parameter [31:0] RESET_VECTOR = 32'h0000_0000,
    // Bits the datapath handles per clock: 1, 2, 4 or 8. A 32-bit
    // operation takes 32 / CHUNK clocks.
    parameter        CHUNK        = 4,
    // 1 builds machine-mode Zicsr, the traps and the interrupts; 0 builds
    // none of it.
    parameter        CSR          = 1,
    // 1 drives the `rvfi_*` ports; 0 ties them low and builds nothing.
    parameter        RVFI         = 0,
    // With CSR = 0, where an exception goes (bits 1:0 are ignored). With
    // CSR = 1 it is unused: `mtvec` says where.
    parameter [31:0] TRAP_VECTOR  = 32'h0000_0000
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

    // Machine interrupts, synchronous to `clk`; ignored with CSR = 0.
    input  wire        irq_timer,
    input  wire        irq_software,
    input  wire        irq_external,

    // Retirement trace, as on `rv32i`: `dbg_pc` is the address of the
    // instruction that retired or trapped on the previous edge (for an
    // interrupt, of the instruction it was taken before).
    output wire [31:0] dbg_pc,
    output wire        dbg_retire,
    output wire        dbg_trap,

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
    // -----------------------------------------------------------------
    // Geometry. A register is N chunks of C bits.
    // -----------------------------------------------------------------
    localparam integer C  = CHUNK;
    localparam integer N  = 32 / CHUNK;
    localparam integer NB = (CHUNK == 1) ? 5 : (CHUNK == 2) ? 4 : (CHUNK == 4) ? 3 : 2;
    localparam integer LC = (CHUNK == 1) ? 0 : (CHUNK == 2) ? 1 : (CHUNK == 4) ? 2 : 3;
    // Rows of the register store, 64 of them: x0..x31, then with CSR the
    // four CSR rows; the rest are never written, and row 63 is where a
    // port reads when what it reads is not wanted.
    localparam integer RB = 6;
    localparam integer RA = RB + NB;
    localparam [0:0]   HAS_CSR = (CSR != 0) ? 1'b1 : 1'b0;
    localparam [RB-1:0] ROW_IDLE = {RB{1'b1}};

    // Any other width is refused at elaboration, naming itself.
    generate
        if ((CHUNK != 1) && (CHUNK != 2) && (CHUNK != 4) && (CHUNK != 8)) begin : g_bad_chunk
            rv32i_serial_CHUNK_must_be_1_2_4_or_8 refused ();
        end
    endgenerate

    // The step that holds bit 2 of a word, for the +4 of the pc, and the
    // bit within it.
    localparam integer FOUR_K = 2 / CHUNK;
    localparam [7:0]   FOUR_B = 8'd1 << (2 % CHUNK);
    // Chunks in a byte and a half-word, less one: the read mask that
    // repeats a store's data across the word.
    localparam [NB-1:0] BM_BYTE = (8 / CHUNK) - 1;
    localparam [NB-1:0] BM_HALF = (16 / CHUNK) - 1;
    localparam [NB-1:0] LASTK   = N - 1;

    // The four CSRs kept in the register store, by slot.
    localparam [1:0] SL_MSCRATCH = 2'd0;
    localparam [1:0] SL_MEPC     = 2'd1;
    localparam [1:0] SL_MTVEC    = 2'd2;
    localparam [1:0] SL_MTVAL    = 2'd3;

    localparam [2:0] S_FETCH = 3'd0;
    localparam [2:0] S_EXEC  = 3'd1;
    localparam [2:0] S_EXEC2 = 3'd2;
    localparam [2:0] S_MEM   = 3'd3;
    localparam [2:0] S_LOAD  = 3'd4;
    localparam [2:0] S_TRAP1 = 3'd5;
    localparam [2:0] S_TRAP2 = 3'd6;
    // Where an exception or interrupt goes first: with no `mtval` to
    // write, a CSR = 0 core goes straight to the pass that loads the pc.
    localparam [2:0] S_TRAP  = (CSR != 0) ? S_TRAP1 : S_TRAP2;

    reg  [2:0]    state;
    reg           run;          // the N steps of a pass, after its prime
    reg           p2;           // a shift's second prime cycle is done
    reg  [NB-1:0] cnt;          // the step, 0..N-1

    reg  [31:0]   pc;           // shifted a chunk a step while it changes
    reg  [31:0]   ir;
    reg  [31:0]   pc_q;         // the address of the instruction in ir
    reg  [31:0]   addr_q;       // a load or store's address, shifted in
    reg  [31:0]   sr;           // store data, load data, a CSR's old value
    reg           cy_a;         // the ALU's carry between steps
    reg           cy_p;         // the pc adder's
    reg           eq_q;
    reg           lt_q;
    reg  [1:0]    lo2;          // the two low bits of an address or target
    reg           sign_q;       // a narrow load's sign
    reg           slt_pend;     // write bit 0 of an SLT's result now

    reg           mie_b;        // mstatus.MIE
    reg           mpie_b;       // mstatus.MPIE
    reg           msie;
    reg           mtie;
    reg           meie;
    reg           mc_int;       // mcause[31]
    reg  [3:0]    mc_code;      // mcause[3:0]
    reg           irq_t;        // the trap being entered is an interrupt

    wire st_fetch = (state == S_FETCH);
    wire st_exec  = (state == S_EXEC);
    wire st_exec2 = (state == S_EXEC2);
    wire st_mem   = (state == S_MEM);
    wire st_load  = (state == S_LOAD);
    wire st_trap1 = (state == S_TRAP1);
    wire st_trap2 = (state == S_TRAP2);

    wire last  = run & (cnt == LASTK);
    wire first = (cnt == {NB{1'b0}});

    // -----------------------------------------------------------------
    // Decode.
    // -----------------------------------------------------------------
    wire [4:0]  opc  = ir[6:2];
    wire [2:0]  f3   = ir[14:12];
    wire [4:0]  rd   = ir[11:7];
    wire [4:0]  rs1  = ir[19:15];
    wire [4:0]  rs2  = ir[24:20];
    wire [11:0] csra = ir[31:20];

    // The decode, of the word the fetch is taking, held beside ir: the
    // control comes out of flip-flops for the whole instruction.
    wire [31:0] dw = imem_rdata;
    wire [4:0] d_opc = dw[6:2];
    wire [2:0] d_f3 = dw[14:12];
    wire [4:0] d_rs1 = dw[19:15];
    wire [11:0] d_csra = dw[31:20];
    wire d_is_lui   = (d_opc == 5'b01101);
    wire d_is_auipc = (d_opc == 5'b00101);
    wire d_is_jal   = (d_opc == 5'b11011);
    wire d_is_jalr  = (d_opc == 5'b11001);
    wire d_is_br    = (d_opc == 5'b11000);
    wire d_is_ld    = (d_opc == 5'b00000);
    wire d_is_st    = (d_opc == 5'b01000);
    wire d_is_opi   = (d_opc == 5'b00100);
    wire d_is_op    = (d_opc == 5'b01100);
    wire d_is_fence = (d_opc == 5'b00011);
    wire d_is_sys   = (d_opc == 5'b11100);
    wire d_is_alu   = d_is_op | d_is_opi;
    wire d_is_shift = d_is_alu & (d_f3[1:0] == 2'b01);
    wire d_is_rsh   = d_is_op & (d_f3[1:0] == 2'b01);
    wire d_is_slt   = d_is_alu & (d_f3[2:1] == 2'b01);

    wire d_sys_priv  = d_is_sys & (d_f3 == 3'b000) & (dw[19:7] == 13'd0);
    wire d_is_ecall  = HAS_CSR & d_sys_priv & (d_csra == 12'h000);
    wire d_is_ebreak = HAS_CSR & d_sys_priv & (d_csra == 12'h001);
    wire d_is_mret   = HAS_CSR & d_sys_priv & (d_csra == 12'h302);
    wire d_is_wfi    = HAS_CSR & d_sys_priv & (d_csra == 12'h105);
    wire d_is_csr    = HAS_CSR & d_is_sys & (d_f3[1:0] != 2'b00);

    wire d_c_mstatus  = (d_csra == 12'h300);
    wire d_c_misa     = (d_csra == 12'h301);
    wire d_c_mie      = (d_csra == 12'h304);
    wire d_c_mtvec    = (d_csra == 12'h305);
    wire d_c_mstatush = (d_csra == 12'h310);
    wire d_c_mscratch = (d_csra == 12'h340);
    wire d_c_mepc     = (d_csra == 12'h341);
    wire d_c_mcause   = (d_csra == 12'h342);
    wire d_c_mtval    = (d_csra == 12'h343);
    wire d_c_mip      = (d_csra == 12'h344);
    wire d_c_id       = (d_csra[11:3] == 9'b1111_0001_0) & (d_csra[2:0] != 3'd0)
                    & (d_csra[2:0] != 3'd6) & (d_csra[2:0] != 3'd7);
    wire d_csr_ram    = d_c_mtvec | d_c_mscratch | d_c_mepc | d_c_mtval;
    wire d_csr_known  = d_csr_ram | d_c_mstatus | d_c_misa | d_c_mie | d_c_mstatush | d_c_mcause
                    | d_c_mip | d_c_id;
    wire d_csr_wr     = (d_f3[1:0] == 2'b01) | (d_rs1 != 5'd0);
    wire d_csr_bad    = ~d_csr_known | (d_csr_wr & (d_csra[11:10] == 2'b11));
    wire [1:0] d_csr_slot = {~d_csra[6] | d_csra[1], d_csra[6] & d_csra[0]};

    wire d_f7_zero = (dw[31:25] == 7'd0);
    wire d_f7_alt  = (dw[31:25] == 7'b0100000);
    wire d_opi_ok  = (d_f3 == 3'b001) ? d_f7_zero
                 : (d_f3 == 3'b101) ? (d_f7_zero | d_f7_alt)
                 : 1'b1;
    wire d_op_ok   = d_f7_zero | (d_f7_alt & ((d_f3 == 3'b000) | (d_f3 == 3'b101)));
    wire d_enc_ok  = (dw[1:0] == 2'b11) & (
          d_is_lui | d_is_auipc | d_is_jal
        | (d_is_jalr & (d_f3 == 3'b000))
        | (d_is_br & (d_f3[2:1] != 2'b01))
        | (d_is_ld & (d_f3 != 3'b011) & (d_f3[2:1] != 2'b11))
        | (d_is_st & ~d_f3[2] & (d_f3[1:0] != 2'b11))
        | (d_is_opi & d_opi_ok)
        | (d_is_op & d_op_ok)
        | (d_is_fence & (d_f3[2:1] == 2'b00))
        | d_is_ecall | d_is_ebreak | d_is_mret | d_is_wfi | d_is_csr);
    wire d_illegal = ~(d_enc_ok & ~(d_is_csr & d_csr_bad));

    // What the instruction takes after its first pass.
    wire d_two_pass = d_is_br | d_is_jalr | d_is_rsh;
    wire d_one_pass = ~(d_is_ld | d_is_st | d_is_csr | d_two_pass);
    wire d_wr_exec  = (d_is_alu & ~d_is_rsh) | d_is_lui | d_is_auipc | d_is_jal;
    reg         is_lui;
    reg         is_auipc;
    reg         is_jal;
    reg         is_jalr;
    reg         is_br;
    reg         is_ld;
    reg         is_st;
    reg         is_opi;
    reg         is_op;
    reg         is_alu;
    reg         is_shift;
    reg         is_rsh;
    reg         is_slt;
    reg         is_ecall;
    reg         is_ebreak;
    reg         is_mret;
    reg         is_wfi;
    reg         is_csr;
    reg         c_mstatus;
    reg         c_misa;
    reg         c_mie;
    reg         c_mcause;
    reg         c_mip;
    reg         csr_ram;
    reg         csr_wr;
    reg  [1:0]  csr_slot;
    reg         illegal;
    reg         enc_ok;
    reg         two_pass;
    reg         one_pass;
    reg         wr_exec;
    always @(posedge clk) begin
        if (st_fetch & imem_ready) begin
            is_lui     <= d_is_lui;
            is_auipc   <= d_is_auipc;
            is_jal     <= d_is_jal;
            is_jalr    <= d_is_jalr;
            is_br      <= d_is_br;
            is_ld      <= d_is_ld;
            is_st      <= d_is_st;
            is_opi     <= d_is_opi;
            is_op      <= d_is_op;
            is_alu     <= d_is_alu;
            is_shift   <= d_is_shift;
            is_rsh     <= d_is_rsh;
            is_slt     <= d_is_slt;
            is_ecall   <= d_is_ecall;
            is_ebreak  <= d_is_ebreak;
            is_mret    <= d_is_mret;
            is_wfi     <= d_is_wfi;
            is_csr     <= d_is_csr;
            c_mstatus  <= d_c_mstatus;
            c_misa     <= d_c_misa;
            c_mie      <= d_c_mie;
            c_mcause   <= d_c_mcause;
            c_mip      <= d_c_mip;
            csr_ram    <= d_csr_ram;
            csr_wr     <= d_csr_wr;
            csr_slot   <= d_csr_slot;
            illegal    <= d_illegal;
            enc_ok     <= d_enc_ok;
            two_pass   <= d_two_pass;
            one_pass   <= d_one_pass;
            wr_exec    <= d_wr_exec;
        end
    end

    // -----------------------------------------------------------------
    // The register store: 64 rows of N chunks, read a chunk a clock on
    // two ports and written a chunk a clock on one. Nothing in it is
    // relied on before it has been written: it has no initial contents.
    // x0's row is written like any other and never read as such, since
    // a read of row 0 is made zero after the RAM (ra_z, rb_z); bits 1:0
    // of mtvec and mepc are made zero the same way (ra_lo).
    //
    // For a bench, the ports are these nets, and no address is ever read
    // on either port in a clock that writes it (the argument is in the
    // header): rf_ra and rf_rb, the read addresses; rf_wa, rf_we and
    // rf_wd, the write; ra_q and rb_q, the data read, a clock later.
    // -----------------------------------------------------------------
    reg  [C-1:0]  rf [0:(64 * N) - 1];

    reg  [C-1:0]  ra_q;
    reg  [C-1:0]  rb_q;
    wire [RA-1:0] rf_ra;
    wire [RA-1:0] rf_rb;
    wire [RA-1:0] rf_wa;
    wire          rf_we;
    wire [C-1:0]  rf_wd;

    always @(posedge clk) begin
        if (rf_we) rf[rf_wa] <= rf_wd;
        ra_q <= rf[rf_ra];
        rb_q <= rf[rf_rb];
    end

    // What was read, with x0 and the low bits of mtvec and mepc made zero.
    reg           ra_z;         // port a read row 0
    reg           rb_z;         // port b read row 0
    reg           ra_lo;        // port a read bits 1:0 of mtvec or mepc
    // mtvec and mepc keep bits 1:0 zero, which at CHUNK = 1 is two chunks.
    localparam [C-1:0]  LOW2 = (C == 1) ? 1 : 3;
    localparam [NB-1:0] LOWK = (C == 1) ? 2 : 1;
    // For the shifter and the store data; the ALU operands fold the same
    // masks into their selects (op_a, op_b).
    wire [C-1:0]  ra_d = ra_q & ~{C{ra_z}};
    wire [C-1:0]  rb_d = rb_q & ~{C{rb_z}};

    // The chunk a read asks for is the one the next step uses: the read
    // is a clock ahead of the step, and a pass starts with a prime clock
    // that only reads. A shift's pass has two.
    reg  [NB:0] rix;            // the number of reads this pass has issued


    // -----------------------------------------------------------------
    // Shifts. The amount is a whole number of chunks, done by which
    // chunk is read, plus a remainder, done by a funnel over two chunks.
    // A right shift walks up the register and a left shift walks down,
    // so that a register shifted into itself is never read where it has
    // already been written.
    // -----------------------------------------------------------------
    wire          shift_pass = is_shift & ((st_exec & is_opi) | (st_exec2 & is_op));
    wire          sh_right   = f3[2];
    wire          sh_arith   = ir[30];
    wire [4:0]    shamt      = is_op ? sr[4:0] : rs2;
    wire [NB-1:0] sh_q       = shamt[4:LC];
    wire [2:0]    rmask      = C - 1;
    wire [2:0]    sh_r       = shamt[2:0] & rmask;
    wire [NB+1:0] sh_src     = {1'b0, rix} + {2'b00, sh_q};
    wire          sh_oor     = sh_src[NB+1] | sh_src[NB];
    wire [NB-1:0] sh_idx     = sh_src[NB-1:0] ^ {NB{~sh_right}};

    reg  [C-1:0]  prev;
    reg           oor_q;
    // A left shift is a right shift of the bit-reversed word: its chunks
    // are taken in reversed and its result reversed back, so that one
    // funnel, by the remainder, serves both directions.
    wire [C-1:0]  ra_rev;
    wire [C-1:0]  fun_rev;
    wire [C-1:0]  sh_fun;
    genvar gr;
    generate
        for (gr = 0; gr < C; gr = gr + 1) begin : g_rev
            assign ra_rev[gr]  = ra_d[C - 1 - gr];
            assign fun_rev[gr] = sh_fun[C - 1 - gr];
        end
    endgenerate
    wire [C-1:0]  sh_fill = {C{sh_right & sh_arith & prev[C-1]}};
    wire [C-1:0]  sh_cur  = oor_q ? sh_fill : sh_right ? ra_d : ra_rev;
    always @(posedge clk) begin
        prev  <= sh_cur;
        oor_q <= sh_oor;
    end
    wire [2*C-1:0] sh_wsh = {sh_cur, prev} >> sh_r;
    assign sh_fun = sh_wsh[C-1:0];
    wire [C-1:0]   sh_out = sh_right ? sh_fun : fun_rev;

    // -----------------------------------------------------------------
    // The immediate, a chunk at a time: bit i of it is one of a handful
    // of instruction bits, which the format and i choose.
    // -----------------------------------------------------------------
    wire f_raw = st_trap1 & illegal;
    wire f_u   = is_lui | is_auipc;
    wire f_j   = is_jal;
    wire f_b   = is_br;
    wire f_s   = is_st;
    wire [31:0] imm32;
    genvar gi;
    generate
        for (gi = 0; gi < 32; gi = gi + 1) begin : g_imm
            if (gi == 0) begin : g0
                assign imm32[gi] = f_raw ? ir[0] : f_s ? ir[7]
                                 : (f_u | f_j | f_b) ? 1'b0 : ir[20];
            end else if (gi < 5) begin : g1
                assign imm32[gi] = f_raw ? ir[gi] : (f_s | f_b) ? ir[7 + gi]
                                 : f_u ? 1'b0 : ir[20 + gi];
            end else if (gi < 11) begin : g5
                assign imm32[gi] = f_raw ? ir[gi] : f_u ? 1'b0 : ir[20 + gi];
            end else if (gi == 11) begin : g11
                assign imm32[gi] = f_raw ? ir[gi] : f_u ? 1'b0 : f_b ? ir[7]
                                 : f_j ? ir[20] : ir[31];
            end else if (gi < 20) begin : g12
                assign imm32[gi] = (f_raw | f_u | f_j) ? ir[gi] : ir[31];
            end else begin : g20
                assign imm32[gi] = (f_raw | f_u) ? ir[gi] : ir[31];
            end
        end
    endgenerate
    // A CSR immediate instruction's operand: its rs1 field, zero-extended.
    wire [31:0] zim32 = {27'd0, rs1};
    // The immediate is taken whole into a shift register on every pass's
    // prime clock and moved a chunk a step, so the ALU's operand is a
    // flip-flop rather than the format selection and a multiplexer by
    // cnt (the state the format depends on, TRAP1's for an illegal word's
    // bits, is the pass's own at its prime).
    reg  [31:0]  imm_q;
    wire [C-1:0] imm_nib = imm_q[C-1:0];
    // Chunk cnt of the constant CSR bits and of the CSR immediate: bit b
    // of each is a selection, by cnt, from the bits b, C + b, 2C + b, ...
    wire [C-1:0] cst_nib;
    wire [C-1:0] zim_nib;
    wire [31:0]  cst32;
    // The step, one-hot: most of the constant bits are zero, and an AND
    // with a zero costs nothing where a multiplexer input does.
    wire [N-1:0] hot = {{(N - 1){1'b0}}, 1'b1} << cnt;
    genvar gk;
    genvar gc;
    generate
        for (gc = 0; gc < C; gc = gc + 1) begin : g_pick
            wire [N-1:0] cv;
            wire [N-1:0] zv;
            for (gk = 0; gk < N; gk = gk + 1) begin : g_k
                assign cv[gk] = cst32[gk * C + gc];
                assign zv[gk] = zim32[gk * C + gc];
            end
            assign cst_nib[gc] = |(cv & hot);
            assign zim_nib[gc] = |(zv & hot);
        end
    endgenerate

    // -----------------------------------------------------------------
    // CSRs that are not in the store, as a chunk at a time; with CSR = 0,
    // the trap vector, which TRAP2 puts in the pc.
    // -----------------------------------------------------------------
    wire [31:0] mstatus_w = {19'd0, 2'b11, 3'd0, mpie_b, 3'd0, mie_b, 3'd0};
    wire [31:0] mcause_w  = {mc_int, 27'd0, mc_code};
    assign cst32 = (CSR == 0) ? {TRAP_VECTOR[31:2], 2'b00}
                      : ({32{c_mstatus}} & mstatus_w)
                      | ({32{c_misa}}    & 32'h4000_0100)
                      | ({32{c_mie}}     & {20'd0, meie, 3'd0, mtie, 3'd0, msie, 3'd0})
                      | ({32{c_mip}}     & {20'd0, irq_external, 3'd0, irq_timer, 3'd0,
                                            irq_software, 3'd0})
                      | ({32{c_mcause}}  & mcause_w);

    // -----------------------------------------------------------------
    // The ALU, a chunk a step.
    // -----------------------------------------------------------------
    // What `mtval` is given, in TRAP1.
    wire t_raw = ~irq_t & illegal;
    wire t_pc  = ~irq_t & ~illegal & (is_ebreak | is_jal | is_br);
    wire t_rs1 = ~irq_t & ~illegal & (is_ld | is_st | is_jalr);
    wire t_imm = ~irq_t & ~illegal & (is_jal | is_br | is_ld | is_st | is_jalr);

    wire pa_ram = (st_exec & (is_alu | is_ld | is_st | is_br | is_jalr | is_mret
                              | (is_csr & csr_ram)))
                | (st_exec2 & is_jalr) | (st_trap1 & t_rs1) | (st_trap2 & HAS_CSR);
    wire pa_pc  = (st_exec & (is_auipc | is_jal)) | (st_trap1 & t_pc);
    wire pa_cst = (st_exec & is_csr & ~csr_ram) | (st_trap2 & ~HAS_CSR);
    wire pb_reg = st_exec & (is_op | is_br | (is_csr & ~f3[2]));
    wire pb_zim = st_exec & is_csr & f3[2];
    wire pb_imm = (st_exec & (is_opi | is_lui | is_auipc | is_ld | is_st | is_jalr | is_jal))
                | (st_exec2 & is_jalr) | (st_trap1 & (t_raw | t_imm));
    wire sub_op = is_op & ir[30] & (f3 == 3'b000);
    wire inv_b  = st_exec & (sub_op | is_slt | is_br | (is_csr & (f3[1:0] == 2'b11)));

    wire [C-1:0] op_a = (ra_q & ~(LOW2 & {C{ra_lo}}) & {C{pa_ram & ~ra_z}}) | (pc[C-1:0] & {C{pa_pc}})
                      | (cst_nib & {C{pa_cst}});
    wire [C-1:0] op_b = ((rb_q & {C{pb_reg & ~rb_z}}) | (imm_nib & {C{pb_imm}})
                      | (zim_nib & {C{pb_zim}})) ^ {C{inv_b}};
    // One adder with the carry in below its lowest bit.
    wire [C+1:0] sum_w  = {1'b0, op_a, 1'b1} + {1'b0, op_b, cy_a};
    wire [C-1:0] sum    = sum_w[C:1];
    wire         cout_a = sum_w[C+1];

    reg  [C-1:0] lg;
    always @(*) begin
        case (f3[1:0])
            2'b00:   lg = op_a ^ op_b;
            2'b01:   lg = op_b;
            2'b10:   lg = op_a | op_b;
            default: lg = op_a & op_b;
        endcase
    end

    wire use_f3 = is_alu & (st_exec | st_exec2 | slt_pend);
    wire use_lg = (use_f3 & f3[2] & (f3[1:0] != 2'b01)) | (st_exec & is_csr);
    wire [C-1:0] slt_nib = lt_q & first;
    wire [C-1:0] res = shift_pass         ? sh_out
                     : (use_f3 & is_slt)  ? slt_nib
                     : use_lg             ? lg
                     :                      sum;
    // JALR's target has bit 0 cleared.
    wire [C-1:0] clr0    = is_jalr & first & ~illegal;
    wire [C-1:0] res_out = res & ~clr0;

    wire signed_cmp = is_br ? ~f3[1] : ~f3[0];
    wire lt_now  = ~cout_a ^ (signed_cmp & (op_a[C-1] ^ ~op_b[C-1]));
    wire eq_now  = (sum == {C{1'b0}});
    wire taken_q = f3[2] ? (f3[0] ^ lt_q) : (f3[0] ^ eq_q);

    // -----------------------------------------------------------------
    // The pc adder: pc + 4, pc + a branch offset, or pc unchanged.
    // -----------------------------------------------------------------
    wire p_imm  = st_exec2 & is_br & taken_q;
    wire p_four = ~(st_trap1 | st_trap2) & ~p_imm;
    wire [C-1:0] four = (p_four & (cnt == FOUR_K)) ? FOUR_B[C-1:0] : {C{1'b0}};
    wire [C-1:0] p_b  = p_imm ? imm_nib : four;
    wire [C+1:0] psum_w = {1'b0, pc[C-1:0], 1'b1} + {1'b0, p_b, cy_p};
    wire [C-1:0] psum   = psum_w[C:1];
    wire         cout_p = psum_w[C+1];

    wire pc_from_a = (st_exec & (is_jal | is_mret)) | (st_exec2 & is_jalr) | st_trap2;
    wire [C-1:0] pc_in = pc_from_a ? res_out : psum;
    wire pc_shift = run & ((st_exec & one_pass) | st_exec2 | st_load | st_trap1 | st_trap2);

    // -----------------------------------------------------------------
    // Loads and stores.
    // -----------------------------------------------------------------
    wire [1:0] ld_off = is_ld ? lo2 : 2'b00;
    wire [NB-1:0] ld_offn = ld_off * (8 / C);
    wire [NB-1:0] ld_widx = cnt - ld_offn;
    wire [1:0]    ld_sz   = is_ld ? f3[1:0] : 2'b10;
    wire          ld_in   = ld_sz[1] | (ld_sz[0] ? (ld_widx < (16 / C)) : (ld_widx < (8 / C)));
    wire [C-1:0]  ld_nib  = ld_in ? sr[C-1:0] : {C{sign_q & ~f3[2] & is_ld}};

    wire mis_ls = ((f3[1:0] == 2'b01) & lo2[0]) | ((f3[1:0] == 2'b10) & (lo2 != 2'b00));

    reg [3:0] st_be;
    always @(*) begin
        case (f3[1:0])
            2'b00:   st_be = 4'b0001 << lo2;
            2'b01:   st_be = lo2[1] ? 4'b1100 : 4'b0011;
            default: st_be = 4'b1111;
        endcase
    end
    wire byte_sign = lo2[1] ? (lo2[0] ? dmem_rdata[31] : dmem_rdata[23])
                            : (lo2[0] ? dmem_rdata[15] : dmem_rdata[7]);
    wire half_sign = lo2[1] ? dmem_rdata[31] : dmem_rdata[15];

    // -----------------------------------------------------------------
    // Register store ports.
    // -----------------------------------------------------------------
    // Port a reads rs1, or a CSR row (32 + slot); port b reads rs2, or a
    // CSR register-form instruction's rs1. A port whose data the next
    // clock will not use reads row 63 instead, which nothing writes: that
    // is what keeps a read off the address being written (the header).
    wire       a_slot = HAS_CSR & (st_trap2 | (st_exec & (is_mret | (is_csr & csr_ram))));
    wire [1:0] slot_a = st_trap2 ? SL_MTVEC : is_mret ? SL_MEPC : csr_slot;
    wire [NB-1:0] a_idx = shift_pass ? sh_idx : rix[NB-1:0];
    // A shift's chunk past either end of the word is fill, not a read.
    wire       a_use  = shift_pass ? ~sh_oor : pa_ram;
    wire [RB-1:0] a_row = ~a_use ? ROW_IDLE : a_slot ? {4'b1000, slot_a} : {1'b0, rs1};
    assign rf_ra = {a_row, a_idx};

    wire [NB-1:0] bmask = (st_exec & is_st & ~f3[1]) ? (f3[0] ? BM_HALF : BM_BYTE)
                                                     : {NB{1'b1}};
    wire       b_use  = st_exec & (is_op | is_br | is_st | (is_csr & ~f3[2]));
    wire [RB-1:0] b_row = b_use ? {1'b0, is_csr ? rs1 : rs2} : ROW_IDLE;
    assign rf_rb = {b_row, rix[NB-1:0] & bmask};

    always @(posedge clk) begin
        ra_z  <= (a_row == {RB{1'b0}});
        rb_z  <= (b_row == {RB{1'b0}});
        ra_lo <= a_slot & ((slot_a == SL_MTVEC) | (slot_a == SL_MEPC)) & (a_idx < LOWK);
    end

    wire       w_slot = HAS_CSR & ~slt_pend & (st_trap1 | st_trap2 | (st_exec & is_csr));
    wire [1:0] slot_w = st_trap1 ? SL_MTVAL : st_trap2 ? SL_MEPC : csr_slot;
    wire [NB-1:0] w_idx = st_load ? ld_widx : (shift_pass & ~sh_right) ? ~cnt : cnt;
    wire [RB-1:0] w_row = w_slot ? {4'b1000, slot_w} : {1'b0, rd};
    assign rf_wa = {w_row, w_idx};

    wire sel_p = (st_exec & is_jal) | (st_exec2 & is_jalr) | st_trap2;
    assign rf_wd = sel_p ? psum : st_load ? ld_nib : res_out;
    // A write to x0 lands in row 0, which is never read as such.
    assign rf_we = slt_pend | (run & (
          (st_exec  & (wr_exec | (is_csr & csr_ram & csr_wr)))
        | (st_exec2 & (is_rsh | is_jalr))
        | (st_load  & (is_ld | is_csr))
        | (HAS_CSR & (st_trap1 | st_trap2))));

    // -----------------------------------------------------------------
    // Traps and interrupts.
    // -----------------------------------------------------------------
    wire irq_e    = meie & irq_external;
    wire irq_s    = msie & irq_software;
    wire irq_m    = mtie & irq_timer;
    wire irq_pend = irq_e | irq_s | irq_m;
    wire irq_now  = HAS_CSR & mie_b & irq_pend;
    wire [3:0] irq_code = irq_e ? 4'd11 : irq_s ? 4'd3 : 4'd7;

    wire jal_mis   = is_jal & ir[21];
    wire dec_trap  = illegal | is_ecall | is_ebreak | jal_mis;
    wire wfi_hold  = is_wfi & ~irq_pend;
    wire dec_now   = st_exec & ~run & dec_trap;
    wire late_trap = last & st_exec & (((is_ld | is_st) & mis_ls) | (is_jalr & lo2[1]));
    // A taken branch to a target that is not a multiple of four traps at
    // EXEC2's prime clock, from the comparison EXEC registered, and that
    // clock serves as the trap pass's prime: the next is its first step.
    // A branch always has an EXEC2 and nothing has moved by its prime
    // (the pc advances only in EXEC2's steps); that prime reads row 63 on
    // both ports, as the trap pass's own would (a branch's TRAP1 takes
    // mtval from the pc and the immediate, and with CSR = 0 TRAP2 reads
    // nothing), and loads the same immediate. So the trap takes the very
    // clocks it took when it was decided at EXEC's last step, from the
    // adder's comparison, which put the adder in front of `state`.
    wire br_trap   = st_exec2 & ~run & is_br & taken_q & ir[8];
    wire end_insn  = last & ((st_exec & one_pass) | st_exec2 | st_load | st_trap2);
    wire irq_take  = end_insn & irq_now;
    wire exc_take  = dec_now | late_trap | br_trap;
    wire enter     = exc_take | irq_take;
    // The clock pc_q takes an interrupt's mepc, for dbg_pc: TRAP1's prime.
    wire irq_report = st_trap1 & ~run & irq_t;

    reg [3:0] exc_code;
    always @(*) begin
        if (dec_now)
            exc_code = illegal ? 4'd2 : is_ecall ? 4'd11 : is_ebreak ? 4'd3 : 4'd0;
        else
            exc_code = is_ld ? 4'd4 : is_st ? 4'd6 : 4'd0;
    end

    // -----------------------------------------------------------------
    // Sequencing.
    // -----------------------------------------------------------------
    wire pass_st  = st_exec | st_exec2 | st_load | st_trap1 | st_trap2;
    wire prime_go = pass_st & ~run & ~(st_exec & (dec_trap | wfi_hold))
                  & (~shift_pass | p2);

    wire p2_set = pass_st & ~run & shift_pass & ~p2 & ~dec_now;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state    <= S_FETCH;
            rix      <= {(NB + 1){1'b0}};
            run      <= 1'b0;
            p2       <= 1'b0;
            cnt      <= {NB{1'b0}};
            pc       <= {RESET_VECTOR[31:2], 2'b00};
            slt_pend <= 1'b0;
            irq_t    <= 1'b0;
        end else begin
            cnt      <= run ? cnt + 1'b1 : {NB{1'b0}};
            rix      <= (run ? ~last : (prime_go | p2_set)) ? rix + 1'b1 : {(NB + 1){1'b0}};
            run      <= run ? ~last : prime_go;
            if (p2_set) p2 <= 1'b1;
            else if (last) p2 <= 1'b0;
            slt_pend <= st_exec & last & is_slt;
            if (pc_shift) pc <= {pc_in, pc[31:C]};
            if (enter) irq_t <= irq_take;

            case (state)
                S_FETCH: if (imem_ready) state <= S_EXEC;
                S_EXEC: begin
                    if (dec_now) state <= S_TRAP;
                    else if (last) begin
                        if (late_trap)          state <= S_TRAP;
                        else if (is_ld | is_st) state <= S_MEM;
                        else if (two_pass)      state <= S_EXEC2;
                        else if (is_csr)        state <= S_LOAD;
                    end
                end
                S_EXEC2: if (br_trap) state <= S_TRAP;
                S_MEM:   if (dmem_ready) state <= S_LOAD;
                S_TRAP1: if (last) state <= S_TRAP2;
                default: ;
            endcase
            if (end_insn) state <= irq_now ? S_TRAP1 : S_FETCH;
        end
    end

    // The datapath registers.
    always @(posedge clk) begin
        if (pass_st & ~run) imm_q <= imm32;
        else if (run)       imm_q <= {{C{1'b0}}, imm_q[31:C]};
        if (st_fetch & imem_ready) ir <= imem_rdata;
        // The instruction's address, and an interrupt's: the address of the
        // instruction it was taken before, once the trap is under way.
        if ((st_fetch & imem_ready) | irq_report) pc_q <= pc;
        if (run) begin
            cy_a <= cout_a;
            cy_p <= cout_p;
        end else begin
            cy_a <= inv_b;
            cy_p <= 1'b0;
        end
        if (run & st_exec) begin
            lt_q <= lt_now;
            eq_q <= (first | eq_q) & eq_now;
        end
        // A load's or store's address; a CSR instruction's new value.
        if (run & st_exec & (is_ld | is_st | is_csr)) addr_q <= {res_out, addr_q[31:C]};
        if (st_mem & dmem_ready & is_ld) begin
            sr     <= dmem_rdata;
            sign_q <= f3[0] ? half_sign : byte_sign;
        end else if (run & st_load) begin
            sr <= {sr[C-1:0], sr[31:C]};
        end else if (run & st_exec & (is_st | is_rsh | is_csr)) begin
            sr <= {is_csr ? op_a : rb_d, sr[31:C]};
        end
    end

    generate
        if (C == 1) begin : g_lo2_1
            always @(posedge clk) begin
                if (run & st_exec & (cnt == 0)) lo2[0] <= res_out[0];
                if (run & st_exec & (cnt == 1)) lo2[1] <= res_out[0];
            end
        end else begin : g_lo2_n
            always @(posedge clk) begin
                if (run & st_exec & first) lo2 <= res_out[1:0];
            end
        end
    endgenerate

    // Machine-mode state outside the store. A CSR instruction's new
    // value was shifted into addr_q by EXEC and is taken at LOAD's prime.
    wire csr_upd = HAS_CSR & st_load & ~run & is_csr & csr_wr;
    wire mret_go = st_exec & ~run & is_mret;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            msie <= 1'b0;
            mtie <= 1'b0;
            meie <= 1'b0;
        end else if (csr_upd & c_mie) begin
            msie <= addr_q[3];
            mtie <= addr_q[7];
            meie <= addr_q[11];
        end
    end
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            mie_b  <= 1'b0;
            mpie_b <= 1'b0;
        end else if (HAS_CSR & enter) begin
            mpie_b <= mie_b;
            mie_b  <= 1'b0;
        end else if (mret_go) begin
            mie_b  <= mpie_b;
            mpie_b <= 1'b1;
        end else if (csr_upd & c_mstatus) begin
            mie_b  <= addr_q[3];
            mpie_b <= addr_q[7];
        end
    end
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            mc_int  <= 1'b0;
            mc_code <= 4'd0;
        end else if (HAS_CSR & enter) begin
            mc_int  <= irq_take;
            mc_code <= irq_take ? irq_code : exc_code;
        end else if (csr_upd & c_mcause) begin
            mc_int  <= addr_q[31];
            mc_code <= addr_q[3:0];
        end
    end

    // -----------------------------------------------------------------
    // Buses.
    // -----------------------------------------------------------------
    assign imem_req   = st_fetch;
    // The pc is always a multiple of four (see the header), and the bus
    // is the register itself: a bench checking alignment checks the pc.
    assign imem_addr  = pc;
    assign dmem_req   = st_mem;
    assign dmem_we    = st_mem & is_st;
    assign dmem_addr  = {addr_q[31:2], 2'b00};
    assign dmem_be    = is_st ? st_be : 4'b1111;
    assign dmem_wdata = sr;

    // -----------------------------------------------------------------
    // Retirement trace.
    // -----------------------------------------------------------------
    wire retire_now = end_insn & ~st_trap2;
    reg         dbg_retire_q;
    reg         dbg_trap_q;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            dbg_retire_q <= 1'b0;
            dbg_trap_q   <= 1'b0;
        end else begin
            dbg_retire_q <= retire_now;
            // Every trap, exception or interrupt, is reported when it is
            // complete: in the first clock of the handler's first fetch.
            dbg_trap_q   <= st_trap2 & last;
        end
    end
    // pc_q still holds the address on the clock after either pulse: the
    // next fetch cannot have completed by then. For an interrupt it was
    // set to the address of the instruction not yet run, at TRAP1's prime.
    assign dbg_pc     = pc_q;
    assign dbg_retire = dbg_retire_q;
    assign dbg_trap   = dbg_trap_q;

    generate
        if (RVFI != 0) begin : g_rvfi
            // Whole registers, read straight out of the store: x0..x31 by
            // number, and the two CSRs the trace reports.
            wire [31:0] v_rs1;
            wire [31:0] v_rs2;
            wire [31:0] v_rd;
            wire [31:0] v_mepc;
            wire [31:0] v_mtval;
            reg  [4:0]  r_rd;
            genvar gj;
            for (gj = 0; gj < N; gj = gj + 1) begin : g_word
                assign v_rs1[gj * C +: C]   = rf[{1'b0, rs1} * N + gj];
                assign v_rs2[gj * C +: C]   = rf[{1'b0, rs2} * N + gj];
                assign v_rd[gj * C +: C]    = rf[{1'b0, r_rd} * N + gj];
                // With CSR = 0 the store has no CSR slots to read.
                if (CSR != 0) begin : g_csr
                    assign v_mepc[gj * C +: C]  = rf[(32 + SL_MEPC) * N + gj];
                    assign v_mtval[gj * C +: C] = rf[(32 + SL_MTVAL) * N + gj];
                end else begin : g_nocsr
                    assign v_mepc[gj * C +: C]  = {C{1'b0}};
                    assign v_mtval[gj * C +: C] = {C{1'b0}};
                end
            end

            wire uses_rs1 = is_jalr | is_br | is_ld | is_st | is_alu | (is_csr & ~f3[2]);
            wire uses_rs2 = is_br | is_st | is_op;
            wire writes   = is_lui | is_auipc | is_jal | is_jalr | is_ld | is_alu | is_csr;
            wire rec_now  = retire_now | (st_trap2 & last & ~irq_t);

            reg         r_valid;
            reg  [63:0] r_order;
            reg  [63:0] n_order;
            reg  [31:0] r_insn;
            reg         r_trap;
            reg         r_intr;
            reg         intr_next;
            reg  [4:0]  r_rs1;
            reg  [4:0]  r_rs2;
            reg  [31:0] c_rs1v;
            reg  [31:0] c_rs2v;
            reg  [31:0] r_rs1v;
            reg  [31:0] r_rs2v;
            reg         r_slt;
            reg  [31:0] r_pc;
            reg  [31:0] r_maddr;
            reg  [3:0]  r_rmask;
            reg  [3:0]  r_wmask;
            reg  [31:0] c_rdata;
            reg  [31:0] c_wdata;
            reg  [3:0]  c_be;
            reg  [31:0] r_rdata;
            reg  [31:0] r_wdata;
            reg  [31:0] r_mstatus;
            reg  [31:0] r_mcause;

            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    r_valid   <= 1'b0;
                    r_order   <= 64'd0;
                    n_order   <= 64'd0;
                    r_insn    <= 32'd0;
                    r_trap    <= 1'b0;
                    r_intr    <= 1'b0;
                    intr_next <= 1'b0;
                    r_rs1     <= 5'd0;
                    r_rs2     <= 5'd0;
                    c_rs1v    <= 32'd0;
                    c_rs2v    <= 32'd0;
                    r_rs1v    <= 32'd0;
                    r_rs2v    <= 32'd0;
                    r_rd      <= 5'd0;
                    r_slt     <= 1'b0;
                    r_pc      <= 32'd0;
                    r_maddr   <= 32'd0;
                    r_rmask   <= 4'd0;
                    r_wmask   <= 4'd0;
                    c_rdata   <= 32'd0;
                    c_wdata   <= 32'd0;
                    c_be      <= 4'd0;
                    r_rdata   <= 32'd0;
                    r_wdata   <= 32'd0;
                    r_mstatus <= 32'd0;
                    r_mcause  <= 32'd0;
                end else begin
                    r_valid <= rec_now;
                    // Read before the instruction writes anything.
                    // x0's row may hold anything: x0 reads as zero.
                    if (st_exec & ~run) begin
                        c_rs1v <= (rs1 == 5'd0) ? 32'd0 : v_rs1;
                        c_rs2v <= (rs2 == 5'd0) ? 32'd0 : v_rs2;
                    end
                    if (st_mem & dmem_ready) begin
                        c_rdata <= dmem_rdata;
                        c_wdata <= dmem_wdata;
                        c_be    <= dmem_be;
                    end
                    if (rec_now) begin
                        r_order   <= n_order;
                        n_order   <= n_order + 64'd1;
                        r_insn    <= ir;
                        r_trap    <= st_trap2;
                        r_intr    <= intr_next;
                        intr_next <= st_trap2;
                        r_rs1     <= (enc_ok & uses_rs1) ? rs1 : 5'd0;
                        r_rs2     <= (enc_ok & uses_rs2) ? rs2 : 5'd0;
                        r_rs1v    <= (enc_ok & uses_rs1) ? c_rs1v : 32'd0;
                        r_rs2v    <= (enc_ok & uses_rs2) ? c_rs2v : 32'd0;
                        r_rd      <= (~st_trap2 & writes) ? rd : 5'd0;
                        r_slt     <= is_slt;
                        r_pc      <= pc_q;
                        r_maddr   <= (~st_trap2 & (is_ld | is_st)) ? {addr_q[31:2], 2'b00} : 32'd0;
                        r_rmask   <= (~st_trap2 & is_ld) ? 4'b1111 : 4'b0000;
                        r_wmask   <= (~st_trap2 & is_st) ? c_be : 4'b0000;
                        r_rdata   <= (~st_trap2 & is_ld) ? c_rdata : 32'd0;
                        r_wdata   <= (~st_trap2 & is_st) ? c_wdata : 32'd0;
                        r_mstatus <= mstatus_w;
                        r_mcause  <= mcause_w;
                    end
                    if (irq_take) intr_next <= 1'b1;
                end
            end

            assign rvfi_valid     = r_valid;
            assign rvfi_order     = r_order;
            assign rvfi_insn      = r_insn;
            assign rvfi_trap      = r_trap;
            assign rvfi_halt      = 1'b0;
            assign rvfi_intr      = r_intr;
            assign rvfi_mode      = 2'b11;
            assign rvfi_ixl       = 2'b01;
            assign rvfi_rs1_addr  = r_rs1;
            assign rvfi_rs2_addr  = r_rs2;
            assign rvfi_rs1_rdata = r_rs1v;
            assign rvfi_rs2_rdata = r_rs2v;
            assign rvfi_rd_addr   = r_rd;
            assign rvfi_rd_wdata  = (r_rd == 5'd0) ? 32'd0 : r_slt ? {31'd0, lt_q} : v_rd;
            assign rvfi_pc_rdata  = r_pc;
            assign rvfi_pc_wdata  = pc;
            assign rvfi_mem_addr  = r_maddr;
            assign rvfi_mem_rmask = r_rmask;
            assign rvfi_mem_wmask = r_wmask;
            assign rvfi_mem_rdata = r_rdata;
            assign rvfi_mem_wdata = r_wdata;
            // With CSR = 0 there are no CSRs to report, and every record
            // gives all four as zero, a trap's included: the trap is the
            // record's rvfi_trap, pc_rdata and pc_wdata (TRAP_VECTOR).
            // mstatus would otherwise read 0x1800, MPP's constant, beside
            // an mepc of zero that dbg_pc contradicts.
            assign rvfi_csr_mstatus_wdata = {32{HAS_CSR}} & r_mstatus;
            assign rvfi_csr_mepc_wdata    = {32{HAS_CSR}} & {v_mepc[31:2], 2'b00};
            assign rvfi_csr_mcause_wdata  = {32{HAS_CSR}} & r_mcause;
            assign rvfi_csr_mtval_wdata   = {32{HAS_CSR}} & v_mtval;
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
