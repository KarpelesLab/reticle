// rv64imac — a pipelined RV64IMAC_Zicsr_Zifencei_Zicntr processor core
// with machine, supervisor and user modes and Sv39 virtual memory.
//
// What it does
//   RV64I, M, A, C, Zicsr, Zifencei, Zicntr (`cycle`, `time`,
//   `instret`), and the privileged architecture of an M/S/U hart with
//   Sv39 paging, written from the ratified unprivileged and privileged
//   manuals and from nothing else. It started as a copy of `rv32imac`
//   and keeps that core's pipeline, its hazards, its bus handshake and
//   its commit-in-M discipline; `ip/cpu/rv64imac/README.md` is the long
//   account of what changed, what was checked against what, and what is
//   not done.
//
//   The pipeline is `rv32imac`'s five stages:
//
//     F  fetch     `imem_req` asks for a doubleword, translated through
//                  the instruction TLB when paging applies to the fetch
//                  (looked up a clock ahead and registered, `ft_same`);
//                  half-words land in a queue of up to eight, each with a
//                  page-fault bit.
//     D  decode    the head of the queue is expanded if compressed
//                  (`rv64imac_expand`), decoded, checked, and the
//                  register file is read. A head whose half-words carry
//                  a fault bit becomes an instruction page fault.
//     X  execute   forwarding, the ALU, the branch decision, the address,
//                  the data TLB's tag comparison and permission check on
//                  it, and the decode M needs (system instructions, CSR
//                  addresses); M-extension operations wait here
//                  (`rv64imac_muldiv`). A branch or jump that went the
//                  wrong way is not redirected from here but from M, a
//                  clock later (`x_misp`).
//     M  memory    the commit point. The data address is translated
//                  through the entry X found (or the one a walk filled),
//                  data memory is accessed, CSRs are read and written,
//                  and every trap — exception or interrupt, to M or
//                  delegated to S — is taken here. A write to `satp` or
//                  to a CSR the interrupt masks are made from refetches.
//     W  write     the register file is written; the trace is presented.
//
//   The bus. Both ports keep `rv32i`'s request/ready handshake and their
//   names, widened: addresses are 64 bits, doubleword aligned; both data
//   buses are 64 bits; `dmem_be` has eight lanes and is the access's own
//   lanes on a read as on a write (a page-table read is all eight). Data
//   comes back as the whole doubleword; the core picks its lanes. A translated address
//   has bits 63:56 zero (Sv39 physical addresses are 56 bits); an
//   untranslated one is the effective address, all 64 bits. A fetch may
//   be for nothing and must have no side effects; so may a page-table
//   read made for a fetch.
//
//   Privilege. M, S and U. `medeleg` and `mideleg` choose, in the one
//   trap unit, whether a trap from S or U is taken in S; `sstatus`,
//   `sie` and `sip` are views of `mstatus`, `mie` and `mip`; SRET beside
//   MRET; `mstatus` has SIE, MIE, SPIE, MPIE, SPP, MPP, MPRV, SUM, MXR,
//   TVM, TW and TSR, and UXL / SXL read 2 (64 bits).
//
//   Sv39. `satp` MODE is Bare (0) or Sv39 (8); a write of any other mode
//   has no effect, as the manual allows. ASIDLEN is 16 (the Sv39 maximum):
//   each TLB entry is tagged with its ASID and its leaf's global bit, an
//   ASID-specific SFENCE.VMA flushes only the named ASID and global
//   entries, and a `satp` write that changes only the ASID keeps the TLB.
//   Fetches are
//   translated when the hart is in S or U; data accesses when the
//   effective privilege (MPP under MPRV, else the current mode) is S or
//   U. A page-table walk borrows the data port. A and D are handled the
//   Svade way: a leaf with A clear, or a store to a leaf with D clear,
//   is a page fault and the walker never writes a PTE. Page faults are
//   causes 12, 13 and 15 with the virtual address in `xtval`; for an
//   instruction that straddles two pages and faults on its second half,
//   `xepc` is the instruction and `xtval` the second half's address.
//   SFENCE.VMA flushes both TLBs whatever its operands, and so does a
//   write to `satp`; each first waits for a walk in progress to end.
//   Svinval: SINVAL.VMA is SFENCE.VMA here, and SFENCE.W.INVAL and
//   SFENCE.INVAL.IR are legal no-ops.
//
//   Interrupts: `irq_external`, `irq_software` and `irq_timer` are MEIP,
//   MSIP and MTIP; `irq_s_external` is ORed into SEIP. SSIP, STIP and
//   SEIP's own bit are written by software (no Sstc). Priority is the
//   manual's: interrupts for M before those for S, and within each
//   MEI, MSI, MTI, SEI, SSI, STI.
//
//   `time` reads the `mtime` input, from M always, from S where
//   `mcounteren.TM` allows and from U where `scounteren.TM` does too.
//
//   RVFI, with RVFI = 1, is the retirement trace with 64-bit data, plus
//   the value after the instruction of `mstatus`, `mepc`, `mcause`,
//   `mtval`, `sepc`, `scause`, `stval` and `satp`; `rvfi_mode` is the
//   privilege the instruction ran in. `rvfi_mem_addr` is the virtual
//   doubleword address, `rvfi_mem_paddr` the physical one.
//
// What it does not do
//   No F or D, no debug module, no hypervisor. Sstc is built when
//   EXT_SSTC = 1 (`stimecmp` and menvcfg.STCE; hardware STIP from `time` >=
//   `stimecmp`); EXT_SSTC = 0 (the default) builds neither, as before. Zkr
//   is built when EXT_ZKR = 1 (`seed` from the `seed` port, `seed_rd` on
//   each access that retires, and `mseccfg`'s USEED / SSEED; no other
//   `mseccfg` field); EXT_ZKR = 0 (the default) builds neither CSR. PMP
//   is built when
//   PMP_REGIONS > 0 (OFF/TOR/NA4/NAPOT, R/W/X, L, lowest match wins, M
//   bypass unless locked, checked on fetch/load/store/AMO and PTE reads);
//   PMP_REGIONS = 0 (the default) builds none, as before. Access faults are
//   raised from the platform's `imem_err` / `dmem_err` bus-error inputs
//   (causes 1, 5 and 7, and an access fault on an implicit PTE read);
//   tie them low and the core is exactly as it was before. Svnapot (bit
//   63, N) and Svpbmt (bits 62:61, PBMT, gated by menvcfg.PBMTE) are
//   implemented; bits 60:54 are reserved, else a page fault. Svadu
//   (hardware A/D update, gated by menvcfg.ADUE) is built with SVADU=1:
//   a data walk sets A (and D for a store), and a fetch walk sets A.
//   ASIDs are implemented (ASIDLEN 16).
//   Misaligned loads and stores trap. `x1`..`x31` are undefined until
//   written. The interrupt inputs and `mtime` must be synchronous to
//   `clk`.
module rv64imac #(
    // The address the core fetches from after reset.
    parameter [63:0] RESET_VECTOR = 64'h0000_0000_0000_0000,
    // 1 builds MUL, MULH, MULHSU, MULHU and MULW.
    parameter        EXT_M        = 1,
    // With EXT_M, 1 builds the divisions too; 0 is Zmmul.
    parameter        DIVIDER      = 1,
    // 1 multiplies with a 65 x 65 product in three clocks, five in execute; 0
    // by shift and add, sixty-six.
    parameter        MUL_FAST     = 1,
    // 1 builds LR, SC and the AMOs, .W and .D.
    parameter        EXT_A        = 1,
    // 1 builds the compressed instructions.
    parameter        EXT_C        = 1,
    // 0 predicts nothing, 1 jumps from D and predicts backward branches
    // taken, 2 predicts branches from a table of two-bit counters.
    parameter        BRANCH_PRED  = 2,
    // log2 of the number of two-bit counters when BRANCH_PRED = 2.
    parameter        BHT_BITS     = 6,
    // log2 of the number of entries in each of the two TLBs.
    parameter        TLB_BITS     = 2,
    // 1 builds Svadu: the walker updates A (and D on a store/SC/AMO) in a
    // leaf by an atomic PTE read-modify-write when menvcfg.ADUE is set,
    // instead of a page fault; a fetch walk sets A. 0 keeps the read-only
    // Svade walker, and menvcfg.ADUE reads 0 and is read-only.
    parameter        SVADU        = 0,
    // The number of PMP entries. 0 (the default) builds no PMP at all —
    // `pmpcfg*` / `pmpaddr*` are illegal and every access is allowed, exactly
    // as before. 1..16 builds that many entries (`pmpcfg0` / `pmpcfg2` and
    // `pmpaddr0..15`): matching OFF / TOR / NA4 / NAPOT, R/W/X and the L
    // (lock) bit, the lowest-numbered match winning, M bypassing an unlocked
    // match, and an access that matches nothing allowed in M and denied
    // below M. Checked on every fetch, load, store/AMO and PTE read; a
    // denial is the access fault of the kind (1/5/7).
    parameter        PMP_REGIONS  = 0,
    // 1 builds Sstc: the `stimecmp` CSR and menvcfg.STCE (bit 63), and when
    // STCE is set hardware drives STIP from (`time` >= `stimecmp`) instead of
    // software. 0 (the default) builds neither — `stimecmp` is illegal,
    // menvcfg.STCE reads 0 — and STIP is software as before.
    parameter        EXT_SSTC     = 0,
    // The number of hardware triggers (Sdtrig). 0 (the default) builds none:
    // `tselect` / `tdata1` / `tdata2` / `tinfo` are illegal, no trigger state
    // exists, and the core is bit-identical to before. 1..N builds that many
    // type-2 `mcontrol` triggers, each an exact address match (execute, load,
    // store) or a 64-bit store-data match, firing a breakpoint exception
    // (action 0) or — only when DEBUG is built and the trigger's `dmode` is
    // set — entry to debug mode (action 1). All the trigger state and its
    // matcher are inside a generate block, so `TRIGGERS = 0` adds no area.
    parameter        TRIGGERS     = 0,
    // 1 builds the hart side of the External Debug Module (debug mode, the
    // `dcsr` / `dpc` CSRs, the abstract register access and program-buffer
    // execution the DM asks for over its hart-facing port) and instantiates
    // the DM itself, exposing the DMI side as top-level ports. 0 (the
    // default) builds none of it: the DMI ports default so an unconnected DM
    // is inert, the hart-side logic folds away, and the core is as before.
    parameter        DEBUG        = 0,
    // 1 builds Zkr: the `seed` CSR (0x015), read from the `seed` port, and
    // `mseccfg` (0x747) with USEED (bit 8) and SSEED (bit 9), which let U and
    // S reach it. `seed` is legal only with a CSR instruction that writes
    // (CSRRW, or a set or clear with a nonzero source field); the write value
    // is ignored; each access that retires pulses `seed_rd`, which is what
    // consumes the value (the source's wipe-on-read). 0 (the default) builds
    // neither CSR — both illegal, `seed_rd` 0 — and the core is as before.
    parameter        EXT_ZKR      = 0,
    // Optional caches, off by default. ICACHE / DCACHE = 0 keeps today's
    // direct bus — the netlist is then bit-identical to a core with no cache
    // logic at all — while 1 splices a write-through cache
    // (`rv64imac_icache` / `rv64imac_dcache`) between the pipeline's port and
    // the module's `imem_*` / `dmem_*`, which stay the same handshake, so a
    // memory or SoC on the far side is unchanged. The caches are transparent
    // to RVFI: a cached build traces the same records as an uncached one.
    parameter        ICACHE       = 0,
    parameter        DCACHE       = 0,
    // Each cache's geometry: sets, ways and doublewords per line, powers of
    // two (see `rv64imac_cache`). The defaults are a 2-way, 64-set, 4-word
    // line each — 4 KiB of data per cache.
    parameter        ICACHE_SETS  = 64,
    parameter        ICACHE_WAYS  = 2,
    parameter        ICACHE_LINE  = 4,
    parameter        DCACHE_SETS  = 64,
    parameter        DCACHE_WAYS  = 2,
    parameter        DCACHE_LINE  = 4,
    // The uncacheable (device / MMIO) window, used only when DCACHE = 1: a
    // data access whose physical address lies in it bypasses the D-cache,
    // forwarding its byte lanes so device read side effects decode. The
    // window is `DEV_BASE` masked by `DEV_MASK`; the default is a 4 KiB page
    // at `0x1000_0000`, the platform's MMIO base. The I-cache treats every
    // fetch as cacheable (code does not run from the device window).
    parameter [63:0] DEV_BASE     = 64'h0000_0000_1000_0000,
    parameter [63:0] DEV_MASK     = 64'hFFFF_FFFF_FFFF_F000,
    // 1 drives the `rvfi_*` ports; 0 ties them low.
    parameter        RVFI         = 0
) (
    input  wire        clk,
    input  wire        rst_n,

    // Instruction port: a doubleword at a time.
    output wire [63:0] imem_addr,
    output wire        imem_req,
    input  wire        imem_ready,
    input  wire [63:0] imem_rdata,
    // Asserted by the platform with the transfer (valid when `imem_ready`)
    // when the fetch cannot be served: an instruction access fault (cause
    // 1). Tie low for a platform that never bus-errors; the core is then
    // exactly as before. Not seen through the optional I-cache.
    input  wire        imem_err,

    // Data port. `dmem_addr` is doubleword aligned; `dmem_be` selects the
    // byte lanes of a store. Reads are always a whole doubleword.
    output wire [63:0] dmem_addr,
    output wire        dmem_req,
    output wire        dmem_we,
    output wire [7:0]  dmem_be,
    output wire [63:0] dmem_wdata,
    input  wire        dmem_ready,
    input  wire [63:0] dmem_rdata,
    // As `imem_err`, for the data port and the page-table walker: a load
    // access fault (cause 5), a store/AMO access fault (cause 7), or — on
    // an implicit PTE read — an access fault of the walk's kind. Tie low
    // for a platform that never bus-errors. Not seen through the D-cache.
    input  wire        dmem_err,

    // Interrupts, synchronous to `clk`.
    input  wire        irq_timer,
    input  wire        irq_software,
    input  wire        irq_external,
    input  wire        irq_s_external,

    // The platform's `mtime`, which the `time` CSR reads.
    input  wire [63:0] mtime,

    // Zkr's entropy source, when EXT_ZKR = 1 (ignored, and `seed_rd` 0,
    // otherwise). `seed` is the 32-bit value the `seed` CSR reads, {OPST,
    // reserved, custom, entropy}; the core registers it, so an access
    // returns the value of the clock before the one it retires in.
    // `seed_rd` is high for exactly one clock per access that retires — in
    // the clock it retires, and never for one that traps, is interrupted, is
    // deferred by debug entry or is flushed before M — and is what consumes
    // the value the access returned. A consumer must act on it as on the
    // value of the clock before (`examples/rv64_soc` shows how). Accesses
    // never retire in consecutive clocks: each refetches, so the registered
    // value is always the source's state after the previous access's pulse.
    input  wire [31:0] seed,
    output wire        seed_rd,

    output wire [63:0] dbg_pc,
    output wire        dbg_retire,
    output wire        dbg_trap,
    output wire        sleep,

    // The Debug Module Interface, driven by the platform's DTM/JTAG. Present
    // always; with DEBUG = 0 no DM is instantiated and these default inert
    // (`dmi_req_ready` 0, `dmi_resp_valid` 0), so an unconnected DM does
    // nothing and the core is as before. With DEBUG = 1 they reach the DM
    // (`rv64imac_debug`) this module instantiates. See its header for the
    // handshake.
    input  wire        dmi_req_valid,
    output wire        dmi_req_ready,
    input  wire [6:0]  dmi_req_addr,
    input  wire [1:0]  dmi_req_op,
    input  wire [31:0] dmi_req_data,
    output wire        dmi_resp_valid,
    input  wire        dmi_resp_ready,
    output wire [31:0] dmi_resp_data,
    output wire [1:0]  dmi_resp_op,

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
    output wire [63:0] rvfi_rs1_rdata,
    output wire [63:0] rvfi_rs2_rdata,
    output wire [4:0]  rvfi_rd_addr,
    output wire [63:0] rvfi_rd_wdata,
    output wire [63:0] rvfi_pc_rdata,
    output wire [63:0] rvfi_pc_wdata,
    output wire [63:0] rvfi_mem_addr,
    output wire [63:0] rvfi_mem_paddr,
    output wire [7:0]  rvfi_mem_rmask,
    output wire [7:0]  rvfi_mem_wmask,
    output wire [63:0] rvfi_mem_rdata,
    output wire [63:0] rvfi_mem_wdata,
    // The value of each CSR after the instruction.
    output wire [63:0] rvfi_csr_mstatus_wdata,
    output wire [63:0] rvfi_csr_mepc_wdata,
    output wire [63:0] rvfi_csr_mcause_wdata,
    output wire [63:0] rvfi_csr_mtval_wdata,
    output wire [63:0] rvfi_csr_sepc_wdata,
    output wire [63:0] rvfi_csr_scause_wdata,
    output wire [63:0] rvfi_csr_stval_wdata,
    output wire [63:0] rvfi_csr_satp_wdata
);
    localparam [6:0] OP_LUI    = 7'b0110111;
    localparam [6:0] OP_AUIPC  = 7'b0010111;
    localparam [6:0] OP_JAL    = 7'b1101111;
    localparam [6:0] OP_JALR   = 7'b1100111;
    localparam [6:0] OP_BRANCH = 7'b1100011;
    localparam [6:0] OP_LOAD   = 7'b0000011;
    localparam [6:0] OP_STORE  = 7'b0100011;
    localparam [6:0] OP_IMM    = 7'b0010011;
    localparam [6:0] OP_IMM32  = 7'b0011011;
    localparam [6:0] OP_REG    = 7'b0110011;
    localparam [6:0] OP_REG32  = 7'b0111011;
    localparam [6:0] OP_FENCE  = 7'b0001111;
    localparam [6:0] OP_SYSTEM = 7'b1110011;
    localparam [6:0] OP_AMO    = 7'b0101111;

    localparam [1:0] PRV_U = 2'b00;
    localparam [1:0] PRV_S = 2'b01;
    localparam [1:0] PRV_M = 2'b11;

    // Kinds of access, for the permission check.
    localparam [1:0] ACC_X = 2'd0;
    localparam [1:0] ACC_R = 2'd1;
    localparam [1:0] ACC_W = 2'd2;

    wire has_m   = (EXT_M != 0);
    wire has_div = (EXT_M != 0) && (DIVIDER != 0);
    wire has_a   = (EXT_A != 0);
    wire has_c   = (EXT_C != 0);

    // misa: MXL = 2 (64 bits), I, S, U, and the letters built.
    localparam [63:0] MISA = 64'h8000_0000_0014_0100
        | ((EXT_A != 0) ? 64'h1 : 64'd0)
        | ((EXT_C != 0) ? 64'h4 : 64'd0)
        | (((EXT_M != 0) && (DIVIDER != 0)) ? 64'h1000 : 64'd0);

    // Whether a leaf's permission bits {D, A, U, X, W, R} allow an access
    // of kind `acc` at privilege `prv` with SUM and MXR as given. S never
    // executes from a U page; S reads and writes one only with SUM.
    function pte_ok;
        input [5:0] p;
        input [1:0] acc;
        input [1:0] prv;
        input       sum;
        input       mxr;
        begin
            pte_ok = p[4]
                   & ((prv == PRV_U) ? p[3] : (~p[3] | (sum & (acc != ACC_X))))
                   & ((acc == ACC_X) ? p[2]
                    : (acc == ACC_R) ? (p[0] | (mxr & p[2]))
                    :                  (p[1] & p[5]));
        end
    endfunction

    // -----------------------------------------------------------------
    // PMP (physical memory protection). PMP_REGIONS = 0 builds nothing:
    // `pmp_ok` is the constant one, the arrays are unused and optimized
    // away, and the netlist is exactly as before. Otherwise the config
    // bytes and addresses are these arrays (each `pmpaddr` is bits 55:2 of
    // a physical address), written by `g_pmpw` below with the L-bit locking
    // rules, and `pmp_ok` is the per-access check.
    localparam PMPN1 = (PMP_REGIONS > 0) ? PMP_REGIONS : 1;
    reg  [7:0]  pmpcfg_r  [0:PMPN1-1];
    reg  [53:0] pmpaddr_r [0:PMPN1-1];
    // Each region's NAPOT mask, `pmpaddr ^ (pmpaddr + 1)` (the address bits
    // a NAPOT region leaves free), registered beside the address it is of
    // rather than added in front of every match.
    reg  [53:0] pmpmask_r [0:PMPN1-1];

    // What a matching region with config byte `cfg` decides for an access
    // of kind `acc` at privilege `prv`: M bypasses an unlocked region.
    function pmp_perm;
        input [7:0] cfg;
        input [1:0] acc;
        input [1:0] prv;
        reg         rwx;
        begin
            rwx  = (acc == ACC_X) ? cfg[2]
                 : (acc == ACC_R) ? cfg[0]
                 :                  cfg[1];
            pmp_perm = ((prv == PRV_M) & ~cfg[7]) ? 1'b1 : rwx;
        end
    endfunction

    // Whether PMP allows an access of kind `acc` (ACC_X/R/W) to physical
    // byte address `addr` at privilege `prv`. The lowest-numbered matching
    // region decides; M bypasses an unlocked match; no match is allowed in
    // M and denied below M. Checked on the access's base address — a
    // documented granularity (README): a PMP region must be at least as
    // large as, and aligned to, the access, which page-granular PMP is.
    // Written flat rather than as a loop that stops at the first match:
    // every region is matched at once, each `pmpaddr` compared with the
    // address once (region k's top, region k+1's bottom), and the lowest
    // match is picked by a mask per region, not by a chain through them.
    function pmp_ok;
        input [55:0] addr;
        input [1:0]  acc;
        input [1:0]  prv;
        integer k;
        reg [53:0] a4, ai, mask;
        reg [7:0]  cfg;
        reg [PMPN1-1:0] lt, hit, ok, lowest, below;
        reg        found, allow;
        begin
            if (PMP_REGIONS == 0) begin
                pmp_ok = 1'b1;
            end else begin
                a4     = addr[55:2];
                lt     = 0;
                hit    = 0;
                ok     = 0;
                lowest = 0;
                below  = 0;
                for (k = 0; k < PMP_REGIONS; k = k + 1)
                    lt[k] = (a4 < pmpaddr_r[k]);
                for (k = 0; k < PMP_REGIONS; k = k + 1) begin
                    cfg = pmpcfg_r[k];
                    ai  = pmpaddr_r[k];
                    if (cfg[4:3] == 2'd0) begin
                        hit[k] = 1'b0;                          // OFF
                    end else if (cfg[4:3] == 2'd1) begin        // TOR: [pmpaddr[k-1], pmpaddr[k])
                        hit[k] = ((k == 0) ? 1'b1 : ~lt[(k == 0) ? 0 : k-1]) & lt[k];
                    end else if (cfg[4:3] == 2'd2) begin        // NA4
                        hit[k] = (a4 == ai);
                    end else begin                              // NAPOT
                        mask = pmpmask_r[k];
                        hit[k] = ((a4 & ~mask) == (ai & ~mask));
                    end
                    ok[k] = pmp_perm(cfg, acc, prv);
                end
                // Region k decides when it matches and none below it does.
                for (k = 0; k < PMP_REGIONS; k = k + 1) begin
                    lowest[k] = hit[k] & ~(|(hit & below));
                    below[k]  = 1'b1;
                end
                found = |hit;
                allow = |(lowest & ok);
                if (!found) allow = (prv == PRV_M);
                pmp_ok = allow;
            end
        end
    endfunction

    // PMP for a whole 4 KiB physical page `pg` (address bits 55:12), for
    // an execute at privilege `prv`: {uniform, allowed}. `uniform` says
    // that one decision holds for every byte of the page — the
    // lowest-numbered region that touches the page covers all of it, or no
    // region touches it — and `allowed` is then that decision, exactly
    // what `pmp_ok` gives for any address in the page. When `uniform` is
    // 0 nothing is claimed and the fetch checks each doubleword with
    // `pmp_ok` instead. "Touches" may say yes for a region that does not
    // (a TOR whose top is the page's first byte, or an empty TOR): that
    // only sends the page to the per-doubleword check, never a wrong
    // answer, since it can only make the decision non-uniform; a region
    // that does touch the page is never missed. Each `pmpaddr` is compared
    // with the page once, serving as region k's top and region k+1's
    // bottom.
    function [1:0] pmp_page;
        input [43:0] pg;
        input [1:0]  prv;
        integer k;
        reg [43:0] hi;
        reg [53:0] ai, mask;
        reg [7:0]  cfg;
        reg [PMPN1:0] lt, eq;           // pmpaddr[j][53:10] < pg, == pg
        reg [PMPN1-1:0] lz;             // pmpaddr[j][9:0] == 0
        reg [PMPN1-1:0] touch, whole, perm, first, below;
        reg        uni, ok;
        begin
            if (PMP_REGIONS == 0) begin
                pmp_page = 2'b11;
            end else begin
                lt    = 0;
                eq    = 0;
                lz    = 0;
                touch = 0;
                whole = 0;
                perm  = 0;
                first = 0;
                below = 0;
                for (k = 0; k < PMP_REGIONS; k = k + 1) begin
                    hi = pmpaddr_r[k][53:10];
                    lt[k] = (hi < pg);
                    eq[k] = (hi == pg);
                    lz[k] = (pmpaddr_r[k][9:0] == 10'd0);
                end
                for (k = 0; k < PMP_REGIONS; k = k + 1) begin
                    cfg = pmpcfg_r[k];
                    ai  = pmpaddr_r[k];
                    if (cfg[4:3] == 2'd0) begin                 // OFF
                        touch[k] = 1'b0;
                        whole[k] = 1'b0;
                    end else if (cfg[4:3] == 2'd1) begin        // TOR
                        // [lower, top): lower is 0 for region 0.
                        if (k == 0) begin
                            touch[k] = ~lt[k];
                            whole[k] = ~lt[k] & ~eq[k];
                        end else begin
                            touch[k] = (lt[(k == 0) ? 0 : k-1] | eq[(k == 0) ? 0 : k-1])
                                     & ~lt[k];
                            whole[k] = (lt[(k == 0) ? 0 : k-1]
                                        | (eq[(k == 0) ? 0 : k-1] & lz[(k == 0) ? 0 : k-1]))
                                     & ~lt[k] & ~eq[k];
                        end
                    end else if (cfg[4:3] == 2'd2) begin        // NA4
                        touch[k] = eq[k];
                        whole[k] = 1'b0;
                    end else begin                              // NAPOT
                        mask = pmpmask_r[k];
                        touch[k] = (((ai[53:10] ^ pg) & ~mask[53:10]) == 44'd0);
                        whole[k] = touch[k] & (&ai[8:0]);
                    end
                    perm[k] = pmp_perm(cfg, ACC_X, prv);
                end
                // The lowest region touching the page decides, as in
                // `pmp_ok`; none touching it is the no-match decision.
                for (k = 0; k < PMP_REGIONS; k = k + 1) begin
                    first[k] = touch[k] & ~(|(touch & below));
                    below[k] = 1'b1;
                end
                uni  = ~(|touch) | (|(first & whole));
                ok   = (|touch) ? (|(first & perm)) : (prv == PRV_M);
                pmp_page = {uni, ok};
            end
        end
    endfunction

    // Whether a + b == c (mod 2^64), without the adder's carry chain: the
    // carry into each bit must be a ^ b ^ c there, and the carry out of it
    // is then a & b, or ~c where a and b differ; so the sum is c exactly
    // when each bit's needed carry is the one the bit below gives.
    function sum_eq;
        input [63:0] a, b, c;
        reg   [63:0] co;
        begin
            co     = (a & b) | ((a | b) & ~c);
            sum_eq = ((a ^ b ^ c) == {co[62:0], 1'b0});
        end
    endfunction

    // The packed `pmpcfg0` / `pmpcfg2` word (eight region bytes, 0 for any
    // region beyond PMP_REGIONS) and a `pmpaddr` value, for CSR reads.
    function [63:0] pmp_cfg_word;
        input integer base;
        integer j;
        begin
            pmp_cfg_word = 64'd0;
            for (j = 0; j < 8; j = j + 1)
                if (base + j < PMP_REGIONS)
                    pmp_cfg_word[j*8 +: 8] = pmpcfg_r[base + j];
        end
    endfunction
    function [63:0] pmp_addr_word;
        input [3:0] idx;
        begin
            pmp_addr_word = (idx < PMP_REGIONS)
                          ? {10'd0, pmpaddr_r[(idx < PMP_REGIONS) ? idx : 4'd0]} : 64'd0;
        end
    endfunction

    // Every instruction address is held without its bit 0.

    // -----------------------------------------------------------------
    // Signals that cross stages, declared before their use.
    // -----------------------------------------------------------------
    // A redirect comes from M (a trap, an xRET, a fence, or a control
    // transfer that X found mispredicted, a clock after X found it) or
    // from D (a prediction). X redirects nothing itself: see `x_misp`.
    wire        m_redirect;
    wire [62:0] m_target;
    wire [62:0] d_target;
    // A debug event (entry, resume, program-buffer start/end) also redirects
    // the fetch, with top priority. All 0 / inert when DEBUG = 0.
    wire        dbg_redirect;
    wire [62:0] dbg_target;
    wire        d_redirect_f;
    wire        redirect    = m_redirect | d_redirect_f | dbg_redirect;
    wire [62:0] redirect_pc = dbg_redirect ? dbg_target
                            : m_redirect    ? m_target
                            :                 d_target;

    // Whether D moves, twice: `d_go` for X's side (its registers and the
    // register file's read) and `d_go_f` for the fetch's (the queue's
    // shift and D's redirect). The two sides are far apart on the die,
    // and one signal between them was pulled to X's and made the fetch's
    // enables pay two crossings (the triggers build's latest path, out of
    // M's decision into `f_pc`'s enable). The fetch's copy leaves out M's
    // flush: in a clock M or the debugger flushes, `redirect` is set by
    // them and their target taken, and the queue is emptied, so nothing
    // the fetch does reads it then; in every other clock the two agree.
    // The walker's `wk_stale`, by the fetch too, reads it with
    // `~dbg_redirect`: a fetch walk never starts in a clock M redirects,
    // so where it is read that is exactly D's redirect made from `d_go`.
    // `keep`, so that the two are not merged.
    (* keep *) wire d_go;
    (* keep *) wire d_go_f;
    wire        x_go;
    wire        m_free;
    wire        m_free_nt;    // `m_free` if M does not trap
    wire        m_flush;

    // Debug control, driven by the DEBUG generate below (0 / inert when
    // DEBUG = 0, so every use folds and the core is bit-identical).
    wire        dbg_park;      // halted, not executing the program buffer: no fetch
    wire        dbg_exec;      // executing the program buffer (fetch from progbuf)
    wire        dbg_defer;     // the M instruction is suppressed (entry / progbuf end)
    wire        dbg_do_resume; // leaving debug mode this cycle
    wire [1:0]  dbg_resume_prv;
    wire [63:0] dbg_pb_rdata;  // the program-buffer doubleword the fetch gets
    wire        dbg_gpr_we;    // abstract Access Register: write a GPR
    wire [4:0]  dbg_gpr_idx;
    wire [63:0] dbg_gpr_wval;
    wire        dbg_scsr_we;   // abstract Access Register: write a shared CSR
    wire [11:0] dbg_scsr_addr;
    wire [63:0] dbg_scsr_wval;
    wire        dbg_ebreak_sel; // an EBREAK here selects debug entry (dcsr)
    wire        dbg_ebk_en;    // ... dcsr's ebreak bit for the current privilege
    wire        dbg_gpr_rd;    // abstract Access Register: read a GPR now

    // ASID width: the Sv39 maximum of 16 bits, so a `satp` write keeps the
    // whole field and every ASID a kernel might use has its own TLB tag.
    localparam  ASIDLEN = 16;

    // Privilege state the fetch needs.
    reg  [1:0]  priv;
    reg         satp_sv39;
    reg  [43:0] satp_ppn;
    reg  [ASIDLEN-1:0] satp_asid;
    reg         mstatus_sum;
    reg         mstatus_mxr;

    // The walker, as the fetch sees it.
    wire        wk_idle;
    wire        wk_ifault;     // a fetch walk ends in a page fault now
    wire        wk_ifault_nr;  // ... were there no redirect (which overrides it)
    wire        wk_iafault;    // ... or in an access fault (a PTE read bus-errored)
    wire        wk_iafault_nr; // ... were there no redirect
    // A fetch walk's fault, page or access, reaches the queue a clock after
    // the walk ends in it (`wk_fq`, and `wk_afq` for an access fault),
    // unless a redirect overrode it in that clock. Pushed in the clock it
    // was found, it put the PTE the walker reads, out of the data port
    // (the D-cache's data RAM, when it is built), through the walker's
    // checks in front of the queue. Meanwhile the fetch neither asks nor
    // walks (`f_want`), as `f_stop` would have kept it: a fetch page fault
    // costs a clock.
    reg         wk_fq, wk_afq;
    wire        wk_start_d;    // M starts a data walk now
    wire        m_req_raw;     // M wants the data port now

    // The core's own memory ports. With the caches off these are the
    // module's `imem_*` / `dmem_*` verbatim; with a cache on, the cache's
    // hart-facing side. The pipeline drives and reads only these, so the
    // splice below is the only thing that changes between the two builds.
    wire [63:0] ci_addr;
    wire        ci_req;
    wire        ci_ready;
    wire [63:0] ci_rdata;
    wire        ci_err;      // the fetch response was a bus error (access fault)
    wire [63:0] cd_addr;
    wire        cd_req;
    wire        cd_we;
    wire [7:0]  cd_be;
    wire [63:0] cd_wdata;
    wire        cd_ready;
    wire [63:0] cd_rdata;
    wire        cd_err;      // the data/PTE response was a bus error (access fault)

    // -----------------------------------------------------------------
    // F: the fetch and its queue.
    // -----------------------------------------------------------------
    reg [62:0]  f_pc;
    reg         f_stop;      // a fault was queued; fetch nothing more
    reg         bus_busy;
    reg         bus_stale;
    reg [60:0]  bus_addr;    // the physical doubleword asked for

    reg [127:0] q_data;      // up to eight half-words, the oldest lowest
    reg [7:0]   q_flt;       // ... and whether each could not be fetched
    reg [7:0]   q_af;        // ... and, of those, whether it was an access fault
    reg [3:0]   q_cnt;
    reg [62:0]  q_pc;

    // Translation of the fetch address. During program-buffer execution the
    // fetch is untranslated (the debug ROM runs as M mode) and comes from the
    // program buffer, not memory (`dbg_exec`); 0 when DEBUG = 0.
    wire        f_tr    = satp_sv39 & (priv != PRV_M) & ~dbg_exec;
    wire [26:0] f_vpn   = f_pc[37:11];
    wire        f_canon = (&f_pc[62:37]) | ~(|f_pc[62:37]);
    wire        it_hit;
    wire [43:0] it_ppn;
    wire [5:0]  it_perm;
    // The fetch TLB is looked up on `f_pc` every clock and what it says is
    // registered (`ft_ok`, `ft_ppn`); the fetch uses the registered answer,
    // and only while `ft_same` says it is still `f_pc`'s: nothing has
    // redirected the fetch, it has not crossed into another page, and
    // nothing has filled or flushed a TLB or written `satp` since. A
    // lookup in front of the request put the comparators, and everything
    // the request decides, on the core's longest path. It costs a clock
    // after every redirect and every page crossing, while the fetch is
    // translated; untranslated, `f_iok` is one as before.
    reg         ft_same;
    wire        ft_same_nx;   // what `ft_same` will be (below)
    reg         ft_ok;
    reg  [43:0] ft_ppn;
    wire        f_lk_ok = f_canon & it_hit & pte_ok(it_perm, ACC_X, priv, 1'b0, 1'b0);
    wire        f_iok   = ~f_tr | (ft_same & ft_ok);
    wire        f_imiss = f_tr & ft_same & ~ft_ok;   // the fetch must walk
    wire        f_redir_same; // a redirect that keeps the translation (below)
    wire [60:0] f_pword = f_tr ? {8'd0, ft_ppn, f_pc[10:2]} : f_pc[62:2];

    wire [60:0] f_word = bus_busy ? bus_addr : f_pword;
    // A `satp` write makes every TLB entry foreign for one clock
    // (`rv64imac_tlb`, `asid_new`), so the lookup made in the clock after
    // it is not trusted either (`satp_moved`): a fetch on it would walk for
    // a translation the buffer holds.
    reg         satp_moved;
    wire        satp_we;      // satp is written on this edge
    wire        itlb_moved;   // the fetch TLB is filled or flushed on this edge
    // No fetch while parked in debug mode; the program-buffer fetch below
    // supplies words during `dbg_exec`.
    wire        f_want = ~bus_busy & (q_cnt <= 4'd4) & ~f_stop & ~dbg_park & ~wk_fq;
    // PMP on the fetch's physical doubleword: deny execute is an instruction
    // access fault, raised in place of the bus request (nothing is fetched).
    // The check is made a clock ahead and registered, as the translation is
    // (a matcher in front of the request was the PMP build's longest path):
    // for the whole page the fetch is in (`fp_uni`, `fp_ok`, `pmp_page`),
    // kept while `fp_v` says the fetch is still in that page — the
    // conditions `ft_same` keeps the translation under, which also drop on
    // every change of privilege (a trap, an xRET or a debug event, none of
    // which keeps `ft_same`) and on a PMP CSR write, which refetches
    // (`x_csr_irq`) so that no fetch is made on a check from before it.
    // Where the page's decision is not uniform (a region boundary inside
    // it), each doubleword is checked by the shared matcher and registered
    // (`fd_ok`), valid while `fd_v` says the fetch has neither moved nor
    // left the page: the matcher takes its address a clock before it
    // answers (`fd_ps`), so two clocks per doubleword in such a page. Until
    // the registered answer is valid the fetch waits; it neither asks nor
    // faults. With PMP_REGIONS = 0 all of this folds to one.
    reg         fp_v, fp_uni, fp_ok;
    reg         fd_ps, fd_v, fd_ok;
    // A PMP CSR write, as it lands on the PMP registers a clock after it
    // commits (below, at `g_pmpw`).
    reg         pw_v;
    reg  [4:0]  pw_a;
    reg  [63:0] pw_d;
    // The matcher the walker, M and the fetch's per-doubleword check share
    // (below, at `s_ok`), and whether it serves the fetch this clock.
    wire        s_ok;
    wire        s_fetch;
    // The page check is made from a registered copy of the fetch's page
    // (`pg_r`, valid with `pg_v`), a clock after it is taken: `f_pc` and
    // `ft_ppn` are read across the core, and the matcher behind their
    // wires was the PMP build's longest path. So the fetch waits a clock
    // more after it moves to another page.
    reg  [43:0] pg_r;
    reg  [1:0]  pg_prv;
    reg         pg_v;
    wire [1:0]  f_pg_chk = pmp_page(pg_r, pg_prv);
    // The fetch stays in its page, under the same translation, across
    // this edge (as `ft_same` keeps it, and `ft_ppn` already this page's).
    wire        fp_nc;
    // The fetch stays on its doubleword, under the same translation and
    // PMP setting, across this edge: `ft_same_nx` with neither a redirect
    // nor a push, written out (the redirect is late, and this way it is
    // only an AND).
    wire        fd_hold  = ~itlb_moved & ~satp_we & ~satp_moved & (~f_tr | ft_same) & ~pw_v
                         & ~redirect & ~f_push;
    wire        f_pmp_k  = (PMP_REGIONS == 0) | (fp_v & (fp_uni | fd_v));
    wire        f_pmp_x  = (PMP_REGIONS == 0) | (fp_uni ? fp_ok : fd_ok);
    wire        f_pmp_fault = f_want & f_iok & f_pmp_k & ~f_pmp_x & ~dbg_exec;
    // The core's own instruction port. When ICACHE = 0 it is the module's
    // `imem_*` directly; when 1 the I-cache sits between the two (below). No
    // memory request is made for a program-buffer fetch (`dbg_exec`).
    assign ci_addr = {f_word, 3'b000};
    assign ci_req  = ~dbg_exec & (bus_busy | (f_want & f_iok & f_pmp_k & f_pmp_x));

    // The fetch completes from memory, or — during program-buffer execution
    // — from the program buffer, which answers instantly and never errors.
    wire        f_mem_done = ci_req & ci_ready;
    wire        f_pb_done  = dbg_exec & f_want & f_iok;
    wire        f_done = f_mem_done | f_pb_done;
    wire        f_err  = f_mem_done & ci_err;
    // A fetch aimed into a doubleword keeps the half-words from there on.
    wire [2:0]  f_n    = 3'd4 - {1'b0, f_pc[1:0]};
    wire [63:0] f_data = (dbg_exec ? dbg_pb_rdata : ci_rdata) >> {f_pc[1:0], 4'b0000};
    // What reaches the queue on this edge if nothing redirects (a redirect
    // empties the queue instead, so it is not in any of these: it comes
    // late): a fetch that was not overtaken, or a fetch fault, which marks
    // the half-words from `f_pc` on — a page fault from a fetch walk, or an
    // instruction access fault from a walk's PTE-read bus error (both
    // registered, `wk_fq`, `wk_afq`), a direct fetch bus error, or PMP.
    wire        f_faf   = wk_afq | (f_err & ~bus_stale) | f_pmp_fault;
    wire        f_fault = wk_fq | f_faf;
    wire        f_push  = (f_done & ~bus_stale) | f_fault;
    wire [63:0] f_in    = f_fault ? 64'd0 : f_data;
    wire [3:0]  f_fl    = f_fault ? (4'b1111 >> f_pc[1:0]) : 4'b0000;
    wire [3:0]  f_afl   = f_faf   ? (4'b1111 >> f_pc[1:0]) : 4'b0000;

    wire        d_c;
    wire [1:0]  d_n     = d_go_f ? (d_c ? 2'd1 : 2'd2) : 2'd0;
    // The queue's next contents for each of the three things D can take
    // (none, one half-word, two), made before it is known which: that
    // comes late, out of whether everything behind D moves, and the shift,
    // the merge of the fetched half-words at the place it leaves and the
    // count after it were on the core's longest path. D's choice selects
    // among the three at the end.
    wire [3:0]   q_left0 = q_cnt;
    wire [3:0]   q_left1 = q_cnt - 4'd1;
    wire [3:0]   q_left2 = q_cnt - 4'd2;
    wire [127:0] q_sh0   = q_data;
    wire [127:0] q_sh1   = {16'd0, q_data[127:16]};
    wire [127:0] q_sh2   = {32'd0, q_data[127:32]};
    wire [7:0]   qf_sh0  = q_flt;
    wire [7:0]   qf_sh1  = {1'd0, q_flt[7:1]};
    wire [7:0]   qf_sh2  = {2'd0, q_flt[7:2]};
    wire [127:0] q_nx0   = f_push ? (q_sh0 | ({64'd0, f_in} << {q_left0[2:0], 4'b0000})) : q_sh0;
    wire [127:0] q_nx1   = f_push ? (q_sh1 | ({64'd0, f_in} << {q_left1[2:0], 4'b0000})) : q_sh1;
    wire [127:0] q_nx2   = f_push ? (q_sh2 | ({64'd0, f_in} << {q_left2[2:0], 4'b0000})) : q_sh2;
    wire [7:0]   qf_nx0  = f_push ? (qf_sh0 | ({4'd0, f_fl} << q_left0[2:0])) : qf_sh0;
    wire [7:0]   qf_nx1  = f_push ? (qf_sh1 | ({4'd0, f_fl} << q_left1[2:0])) : qf_sh1;
    wire [7:0]   qf_nx2  = f_push ? (qf_sh2 | ({4'd0, f_fl} << q_left2[2:0])) : qf_sh2;
    wire [3:0]   q_add   = f_push ? {1'b0, f_n} : 4'd0;
    wire [3:0]   qc_nx0  = q_left0 + q_add;
    wire [3:0]   qc_nx1  = q_left1 + q_add;
    wire [3:0]   qc_nx2  = q_left2 + q_add;
    wire [7:0]   qa_sh0  = q_af;
    wire [7:0]   qa_sh1  = {1'd0, q_af[7:1]};
    wire [7:0]   qa_sh2  = {2'd0, q_af[7:2]};
    wire [7:0]   qa_nx0  = f_push ? (qa_sh0 | ({4'd0, f_afl} << q_left0[2:0])) : qa_sh0;
    wire [7:0]   qa_nx1  = f_push ? (qa_sh1 | ({4'd0, f_afl} << q_left1[2:0])) : qa_sh1;
    wire [7:0]   qa_nx2  = f_push ? (qa_sh2 | ({4'd0, f_afl} << q_left2[2:0])) : qa_sh2;

    assign ft_same_nx = (redirect ? f_redir_same : ~(f_push & (f_pc[10:2] == 9'h1FF)))
                      & ~itlb_moved & ~satp_we & ~satp_moved;
    assign fp_nc      = ft_same_nx & (~f_tr | ft_same);

    // The head's address one and two half-words on, added before it is
    // known whether D takes one, two or none: that decision comes late,
    // out of whether everything behind D moves, and an adder after it was
    // on the core's longest path.
    wire [62:0] q_pc_1 = q_pc + 63'd1;
    // (Written apart so that synthesis does not share one adder between
    // them behind a multiplexer on its operand, which it did.)
    wire [62:0] q_pc_2 = {q_pc[62:1] + 62'd1, q_pc[0]};

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            f_pc      <= RESET_VECTOR[63:1];
            f_stop    <= 1'b0;
            bus_busy  <= 1'b0;
            bus_stale <= 1'b0;
            bus_addr  <= 61'd0;
            q_data    <= 128'd0;
            q_flt     <= 8'd0;
            q_af      <= 8'd0;
            q_cnt     <= 4'd0;
            q_pc      <= RESET_VECTOR[63:1];
            ft_same   <= 1'b0;
            ft_ok     <= 1'b0;
            ft_ppn    <= 44'd0;
            fp_v      <= 1'b0;
            pg_r      <= 44'd0;
            pg_prv    <= 2'd0;
            pg_v      <= 1'b0;
            fp_uni    <= 1'b0;
            fp_ok     <= 1'b0;
            fd_ps     <= 1'b0;
            fd_v      <= 1'b0;
            fd_ok     <= 1'b0;
            wk_fq     <= 1'b0;
            wk_afq    <= 1'b0;
        end else begin
            ft_ok   <= f_lk_ok;
            ft_ppn  <= it_ppn;
            ft_same <= ft_same_nx;
            // The page taken now is checked in the next clock, and the
            // check holds in the one after it when the fetch has stayed in
            // the page across both edges. (A PMP write's refetch drops the
            // page taken in its clock; the next is checked after the write
            // has landed.)
            pg_r    <= f_pword[52:9];
            pg_prv  <= priv;
            pg_v    <= fp_nc;
            fp_v    <= pg_v & fp_nc;
            fp_uni  <= f_pg_chk[1];
            fp_ok   <= f_pg_chk[0];
            // ... and the doubleword the shared matcher takes now, when it
            // serves the fetch (`fd_ps`), is checked in the next clock and
            // is the one after's when the fetch has stayed on it across
            // both edges (`fd_hold`).
            fd_ps   <= fd_hold & s_fetch;
            fd_v    <= fd_hold & fd_ps;
            fd_ok   <= s_ok;
            wk_fq   <= (wk_ifault_nr | wk_iafault_nr) & ~redirect;
            wk_afq  <= wk_iafault_nr & ~redirect;
            if (f_done) begin
                bus_busy  <= 1'b0;
                bus_stale <= 1'b0;
            end else if (ci_req) begin
                bus_busy <= 1'b1;
                bus_addr <= f_word;
                if (redirect) bus_stale <= 1'b1;
            end

            if (redirect) begin
                q_data <= 128'd0;
                q_flt  <= 8'd0;
                q_af   <= 8'd0;
                q_cnt  <= 4'd0;
                q_pc   <= redirect_pc;
                f_pc   <= redirect_pc;
                f_stop <= 1'b0;
            end else begin
                q_data <= (d_n == 2'd2) ? q_nx2  : (d_n == 2'd1) ? q_nx1  : q_nx0;
                q_flt  <= (d_n == 2'd2) ? qf_nx2 : (d_n == 2'd1) ? qf_nx1 : qf_nx0;
                q_af   <= (d_n == 2'd2) ? qa_nx2 : (d_n == 2'd1) ? qa_nx1 : qa_nx0;
                q_cnt  <= (d_n == 2'd2) ? qc_nx2 : (d_n == 2'd1) ? qc_nx1 : qc_nx0;
                q_pc   <= (d_n == 2'd2) ? q_pc_2 : (d_n == 2'd1) ? q_pc_1 : q_pc;
                if (f_push)  f_pc   <= {f_pc[62:2] + 61'd1, 2'b00};
                if (f_fault) f_stop <= 1'b1;
            end
        end
    end

    // -----------------------------------------------------------------
    // D: expand, decode, check, read the registers, predict.
    // -----------------------------------------------------------------
    wire [31:0] c_ir;
    wire        c_illegal;
    rv64imac_expand u_expand (
        .c       (q_data[15:0]),
        .ir      (c_ir),
        .illegal (c_illegal)
    );

    assign d_c = has_c & (q_data[1:0] != 2'b11);
    wire        d_has = d_c ? (q_cnt != 4'd0) : (q_cnt >= 4'd2);
    wire [31:0] d_ir  = d_c ? c_ir : q_data[31:0];
    // The instruction's half-words, or one of them, could not be fetched.
    wire        d_fault    = q_flt[0] | (~d_c & q_flt[1]);
    wire        d_fault_hi = ~q_flt[0];
    // ... and whether that fetch fault was an access fault (cause 1) rather
    // than a page fault (cause 12).
    wire        d_afault   = q_af[0] | (~d_c & q_af[1]);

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
    wire d_is_opimm32 = (d_opc == OP_IMM32);
    wire d_is_op     = (d_opc == OP_REG);
    wire d_is_op32   = (d_opc == OP_REG32);
    wire d_is_fence  = (d_opc == OP_FENCE);
    wire d_is_system = (d_opc == OP_SYSTEM);
    wire d_is_amo    = (d_opc == OP_AMO);

    wire d_is_md     = (d_is_op | d_is_op32) & (d_f7 == 7'b0000001);
    wire d_is_csr    = d_is_system & (d_f3[1:0] != 2'b00);
    // SFENCE.VMA (funct7 0001001) and Svinval's SINVAL.VMA (0001011): the
    // same operands, and the same effect on this hart (both flush the
    // TLBs — there is no store buffer for SINVAL.VMA to be finer than).
    wire d_is_sfence = d_is_system & (d_f3 == 3'b000) & (d_ir[11:7] == 5'd0)
                     & ((d_f7 == 7'b0001001) | (d_f7 == 7'b0001011));
    // Svinval's ordering fences SFENCE.W.INVAL (rs2 0) and SFENCE.INVAL.IR
    // (rs2 1), funct7 0001100: legal no-ops here (this in-order hart
    // reorders nothing), with SFENCE.VMA's privilege rules. Svinval has no
    // misa bit; the README says how it is advertised.
    wire d_is_svfence = d_is_system & (d_f3 == 3'b000) & (d_f7 == 7'b0001100)
                      & (d_ir[11:7] == 5'd0) & (d_ir[19:15] == 5'd0)
                      & ((d_ir[24:20] == 5'd0) | (d_ir[24:20] == 5'd1));
    // ECALL, EBREAK, MRET, SRET and WFI are five whole words.
    wire d_is_priv   = (d_ir == 32'h0000_0073) | (d_ir == 32'h0010_0073)
                     | (d_ir == 32'h3020_0073) | (d_ir == 32'h1020_0073)
                     | (d_ir == 32'h1050_0073) | d_is_sfence | d_is_svfence;
    wire d_is_lr     = d_is_amo & (d_f5 == 5'b00010);
    wire d_is_fencei = d_is_fence & (d_f3 == 3'b001);

    // RV64 shifts take six bits of shamt: funct6 is 000000 or 010000.
    wire d_imm_legal = (d_f3 == 3'b001) ? (d_ir[31:26] == 6'b000000)
                     : (d_f3 == 3'b101) ? ((d_ir[31:26] == 6'b000000) | (d_ir[31:26] == 6'b010000))
                     : 1'b1;
    wire d_imm32_legal = (d_f3 == 3'b000)
                       | ((d_f3 == 3'b001) & (d_f7 == 7'b0000000))
                       | ((d_f3 == 3'b101) & ((d_f7 == 7'b0000000) | (d_f7 == 7'b0100000)));
    wire d_op_legal  = (d_f7 == 7'b0000000)
                     | ((d_f7 == 7'b0100000) & ((d_f3 == 3'b000) | (d_f3 == 3'b101)))
                     | (d_is_md & (d_f3[2] ? has_div : has_m));
    // OP-32: ADDW SLLW SRLW, SUBW SRAW, MULW and the four W divisions.
    wire d_op32_legal = ((d_f7 == 7'b0000000) & ((d_f3 == 3'b000) | (d_f3 == 3'b001) | (d_f3 == 3'b101)))
                      | ((d_f7 == 7'b0100000) & ((d_f3 == 3'b000) | (d_f3 == 3'b101)))
                      | (d_is_md & (d_f3[2] ? has_div : (has_m & (d_f3 == 3'b000))));
    wire d_amo_legal = has_a & ((d_f3 == 3'b010) | (d_f3 == 3'b011))
                     & ((d_f5[1:0] == 2'b00) | (d_f5[4:2] == 3'b000))
                     & (~d_is_lr | (d_ir[24:20] == 5'd0));

    wire d_legal = ~d_fault & ~(d_c & c_illegal) & (
          d_is_lui | d_is_auipc | d_is_jal
        | (d_is_jalr    & (d_f3 == 3'b000))
        | (d_is_branch  & (d_f3 != 3'b010) & (d_f3 != 3'b011))
        | (d_is_load    & (d_f3 != 3'b111))
        | (d_is_store   & (d_f3[2] == 1'b0))
        | (d_is_opimm   & d_imm_legal)
        | (d_is_opimm32 & d_imm32_legal)
        | (d_is_op      & d_op_legal)
        | (d_is_op32    & d_op32_legal)
        | (d_is_fence   & ((d_f3 == 3'b000) | (d_f3 == 3'b001)))
        | (d_is_amo     & d_amo_legal)
        | d_is_csr | d_is_priv);

    wire [31:0] d_imm_i = {{20{d_ir[31]}}, d_ir[31:20]};
    wire [31:0] d_imm_s = {{20{d_ir[31]}}, d_ir[31:25], d_ir[11:7]};
    wire [31:0] d_imm_b = {{19{d_ir[31]}}, d_ir[31], d_ir[7], d_ir[30:25], d_ir[11:8], 1'b0};
    wire [31:0] d_imm_u = {d_ir[31:12], 12'b0};
    wire [31:0] d_imm_j = {{11{d_ir[31]}}, d_ir[31], d_ir[19:12], d_ir[20], d_ir[30:21], 1'b0};

    // Immediates are kept as 32 bits and sign extended where used.
    reg [31:0] d_imm;
    always @(*) begin
        case (d_opc)
            OP_STORE:         d_imm = d_imm_s;
            OP_BRANCH:        d_imm = d_imm_b;
            OP_LUI, OP_AUIPC: d_imm = d_imm_u;
            OP_JAL:           d_imm = d_imm_j;
            OP_AMO:           d_imm = 32'd0;
            default:          d_imm = d_imm_i;
        endcase
    end

    wire d_uses_rs1 = d_is_jalr | d_is_branch | d_is_load | d_is_store | d_is_opimm
                    | d_is_opimm32 | d_is_op | d_is_op32 | d_is_amo | d_is_sfence
                    | (d_is_csr & ~d_f3[2]);
    wire d_uses_rs2 = d_is_branch | d_is_store | d_is_op | d_is_op32 | d_is_sfence
                    | (d_is_amo & ~d_is_lr);
    wire d_writes   = d_is_lui | d_is_auipc | d_is_jal | d_is_jalr | d_is_load
                    | d_is_opimm | d_is_opimm32 | d_is_op | d_is_op32 | d_is_amo | d_is_csr;
    wire [4:0] d_rs1 = (d_legal & d_uses_rs1) ? d_ir[19:15] : 5'd0;
    wire [4:0] d_rs2 = (d_legal & d_uses_rs2) ? d_ir[24:20] : 5'd0;
    wire [4:0] d_rd  = (d_legal & d_writes)   ? d_ir[11:7]  : 5'd0;

    // The offset of the only instructions D redirects for (JAL, a branch,
    // C.J, C.BEQZ, C.BNEZ), taken straight from the queue's bits rather
    // than out of the expander and the decode: in front of the target's
    // adder and the fetch address, they were on the core's longest path.
    // For those five it equals `d_imm`; for anything else D does not
    // redirect and it is not used.
    wire [15:0] d_h = q_data[15:0];
    wire [31:0] d_cj_imm = {{21{d_h[12]}}, d_h[8], d_h[10:9], d_h[6], d_h[7], d_h[2], d_h[11],
                            d_h[5:3], 1'b0};
    wire [31:0] d_cb_imm = {{24{d_h[12]}}, d_h[6:5], d_h[2], d_h[11:10], d_h[4:3], 1'b0};
    wire [31:0] d_w      = q_data[31:0];
    wire [31:0] d_wj_imm = {{11{d_w[31]}}, d_w[31], d_w[19:12], d_w[20], d_w[30:21], 1'b0};
    wire [31:0] d_wb_imm = {{19{d_w[31]}}, d_w[31], d_w[7], d_w[30:25], d_w[11:8], 1'b0};
    // C.J is funct3 101, C.BEQZ and C.BNEZ 110 and 111; JAL's opcode has
    // bit 2 set and BRANCH's does not.
    wire [31:0] d_pimm   = d_c ? (d_h[14] ? d_cb_imm : d_cj_imm)
                         : (d_w[2] ? d_wj_imm : d_wb_imm);
    wire [62:0] d_bt = q_pc + {{32{d_pimm[31]}}, d_pimm[31:1]};
    assign d_target  = d_bt;

    wire [1:0] bht_rd;
    wire       d_guess = (BRANCH_PRED == 2) ? bht_rd[1]
                       : (BRANCH_PRED == 1) ? d_imm[31]
                       :                      1'b0;
    // `d_legal`'s own terms for JAL and a branch, which are all of it
    // that matters here (the opcodes are exclusive): `d_legal` itself
    // feeds X's registers and the register file's read, and the placer
    // put it by them, so that the prediction crossed to X and back on its
    // way to the fetch's enables (the cached build's latest path, out of
    // `q_data` into `f_pc`'s enable).
    wire d_pred_ok = ~d_fault & ~(d_c & c_illegal)
                   & (d_is_jal | (d_is_branch & (d_f3 != 3'b010) & (d_f3 != 3'b011) & d_guess));
    wire d_pred = (BRANCH_PRED != 0) & d_pred_ok & (has_c | ~d_bt[0]);
    assign d_redirect_f = d_go_f & d_pred;

    // -----------------------------------------------------------------
    // X registers.
    // -----------------------------------------------------------------
    reg        x_valid;
    reg [62:0] x_pc;
    reg [31:0] x_ir;
    reg        x_c_r;
    reg [31:0] x_imm;
    reg [4:0]  x_rs1;
    reg [4:0]  x_rs2;
    reg [4:0]  x_rd;
    reg        x_illegal;
    reg        x_ipf;       // an instruction fetch fault ...
    reg        x_ipf_hi;    // ... on the instruction's second half
    reg        x_iaf;       // ... and it was an access fault (cause 1), not a page fault
    reg        x_pred;
    reg        x_lui;
    reg        x_auipc;
    reg        x_jal;
    reg        x_jalr;
    reg        x_branch;
    reg        x_load;
    reg        x_store;
    reg        x_alu;
    reg        x_word;      // an OP-32 or OP-IMM-32 instruction
    reg        x_md_r;
    reg        x_csr;
    reg        x_priv;
    reg        x_fencei;
    reg        x_amo_r;
    reg        x_use_imm;

    wire x_c   = has_c & x_c_r;
    wire x_md  = has_m & x_md_r;
    wire x_amo = has_a & x_amo_r;

    wire x_free = ~x_valid | x_go;
    assign d_go   = d_has & x_free & ~m_flush;
    assign d_go_f = d_has & x_free;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            x_valid   <= 1'b0;
            x_pc      <= 63'd0;
            x_ir      <= 32'd0;
            x_c_r     <= 1'b0;
            x_imm     <= 32'd0;
            x_rs1     <= 5'd0;
            x_rs2     <= 5'd0;
            x_rd      <= 5'd0;
            x_illegal <= 1'b0;
            x_ipf     <= 1'b0;
            x_ipf_hi  <= 1'b0;
            x_iaf     <= 1'b0;
            x_pred    <= 1'b0;
            x_lui     <= 1'b0;
            x_auipc   <= 1'b0;
            x_jal     <= 1'b0;
            x_jalr    <= 1'b0;
            x_branch  <= 1'b0;
            x_load    <= 1'b0;
            x_store   <= 1'b0;
            x_alu     <= 1'b0;
            x_word    <= 1'b0;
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
                x_illegal <= ~d_legal & ~d_fault;
                x_ipf     <= d_fault;
                x_ipf_hi  <= d_fault_hi;
                x_iaf     <= d_afault;
                x_pred    <= d_pred;
                x_lui     <= d_legal & d_is_lui;
                x_auipc   <= d_legal & d_is_auipc;
                x_jal     <= d_legal & d_is_jal;
                x_jalr    <= d_legal & d_is_jalr;
                x_branch  <= d_legal & d_is_branch;
                x_load    <= d_legal & d_is_load;
                x_store   <= d_legal & d_is_store;
                x_alu     <= d_legal & (d_is_opimm | d_is_opimm32 | ((d_is_op | d_is_op32) & ~d_is_md));
                x_word    <= d_is_opimm32 | d_is_op32;
                x_md_r    <= d_legal & d_is_md;
                x_csr     <= d_legal & d_is_csr;
                x_priv    <= d_legal & d_is_priv;
                x_fencei  <= d_legal & d_is_fencei;
                x_amo_r   <= d_legal & d_is_amo;
                x_use_imm <= ~(d_is_op | d_is_op32 | d_is_branch);
            end
        end
    end

    // -----------------------------------------------------------------
    // The register file, read on the edge into X, written from W.
    // -----------------------------------------------------------------
    reg  [63:0] regs [0:31];
    reg  [63:0] rf_q1;
    reg  [63:0] rf_q2;
    reg  [63:0] byp1;
    reg  [63:0] byp2;
    reg         byp1_v;
    reg         byp2_v;

    reg  [4:0]  w_rd;
    reg  [63:0] w_result;
    wire        rf_we = (w_rd != 5'd0);

    // D's side compares the instruction's register fields as they stand,
    // not `d_rs1` / `d_rs2`: those are gated by `d_legal`, which has about
    // 180 readers in X's registers and the file's read addresses, and the
    // placer put it by them, so the bypass's enable went from the queue
    // through D's decode, across to X for the legality and back (the
    // triggers build's one late endpoint). Ungated, the bypass also loads
    // for an instruction whose `d_rs1` is 0 (illegal, or one that reads no
    // rs1), but X then takes x0 for that operand: `x_z1_r` is
    // `x_rs1 == 0` on every edge and comes before the bypass in `x_o1` and
    // `x_rf1`, and `x_rs1` stays 0 until D moves again, when both the flag
    // and the bypass are loaded afresh. `byp1` is read only with `byp1_v`,
    // and the two are loaded together, so nothing read differs.
    wire byp_d1 = rf_we & (w_rd == d_ir[19:15]);
    wire byp_d2 = rf_we & (w_rd == d_ir[24:20]);
    wire byp_x1 = rf_we & (w_rd == x_rs1);
    wire byp_x2 = rf_we & (w_rd == x_rs2);

    // One write port, shared between the write-back and the debugger's
    // abstract Access Register write (reached only while halted, so they
    // never race). Keeping it a single port lets the register file infer as
    // block RAM; when DEBUG = 0 `dbg_gpr_we` is 0 and this is exactly
    // `rf_we` / `w_rd` / `w_result`, so the netlist is unchanged.
    wire        rf_we_any = rf_we | dbg_gpr_we;
    wire [4:0]  rf_waddr  = dbg_gpr_we ? dbg_gpr_idx : w_rd;
    wire [63:0] rf_wdata  = dbg_gpr_we ? dbg_gpr_wval : w_result;
    // And the debugger's abstract Access Register read takes the second
    // read port, in the clock before it answers (`dbg_gpr_rd`, only while
    // parked, when D reads nothing): an asynchronous read of its own took
    // the file out of block RAM. 0 when DEBUG = 0.
    // (One read address that a constant select folds, rather than a read of
    // its own, so that with DEBUG = 0 the file has its two ports as before.)
    wire [4:0]  rf_ra2 = dbg_gpr_rd ? dbg_gpr_idx : d_rs2;
    always @(posedge clk) begin
        if (d_go | dbg_gpr_rd) begin
            rf_q1 <= regs[d_rs1];
            rf_q2 <= regs[rf_ra2];
        end
        if (rf_we_any) regs[rf_waddr] <= rf_wdata;
    end
    // The debugger's abstract Access Register read: the selected GPR, 0 for
    // x0, read a clock before. Used only by the DEBUG generate.
    wire [63:0] dbg_gpr_rdata = (dbg_gpr_idx == 5'd0) ? 64'd0 : rf_q2;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            byp1   <= 64'd0;
            byp2   <= 64'd0;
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
    reg [62:0] m_pc;
    reg [62:0] m_npc;
    reg [31:0] m_ir;
    reg        m_c_r;
    reg [4:0]  m_rd;
    reg [63:0] m_result;   // the value, the virtual address, or the CSR operand
    reg [63:0] m_sdata;
    reg [7:0]  m_be;
    reg        m_exc;      // an exception found in D or X ...
    reg [3:0]  m_ecode;    // ... and its cause
    reg        m_load;
    reg        m_store;
    reg        m_csr;
    reg        m_priv;
    reg        m_fencei;
    reg        m_amo_r;
    reg        m_md;       // an M-extension instruction, which waited in X
    reg        m_misp;     // the fetch after it went the wrong way (`x_misp`)
    // SFENCE.VMA / SINVAL.VMA operands kept for an ASID-specific flush:
    // the ASID in rs2 and whether rs2 is x0 (all address spaces).
    reg [ASIDLEN-1:0] m_asid_val;
    reg        m_asid_all;
    // Decoded in X (see `x_sys`, `x_csr_known`).
    reg [6:0]  m_sys;
    reg        m_csr_bad;  // the CSR access is illegal (`x_csr_bad`)
    reg        m_xbad;     // an exception known in X (`x_bad`, below)
    reg        m_ebk_dbg;  // an EBREAK that enters debug mode (`x_ebk_dbg`)
    reg        m_csr_satp;
    reg        m_csr_irq;
    reg        m_csr_seed;
    reg        m_canon_r;  // the address is canonical (`x_canon`)
    reg        m_tr_r;     // the access is translated (`m_tr`)

    wire m_c   = has_c & m_c_r;
    wire m_amo = has_a & m_amo_r;

    wire m_late = m_load | m_csr | m_amo;

    // -----------------------------------------------------------------
    // X: forward, compute, decide.
    // -----------------------------------------------------------------
    // Where X's operands come from: x0, M's result, W's, the bypass or the
    // register file. Each choice is a register (`x_z1_r`, `x_fm1_r`,
    // `x_fw1_r` and the same for rs2), loaded on the edge that loads X, M
    // and W from what they are loaded with, so that the comparisons of
    // register numbers are not in front of the operands: they were two of
    // the lookup tables between the register file and X's adder, the
    // latest path of the feature builds. What each is:
    //   x_fm = m_valid & (m_rd != 0) & (m_rd == x_rs)   (m_valid ANDed at use)
    //   x_fw = rf_we & (w_rd == x_rs)      (rf_we is w_rd != 0)
    //   x_z  = (x_rs == 0)
    // and on the edge: `x_rs` takes `d_rs` when D moves (`d_go`); M takes
    // X's rd (0 for an exception) when it is free and X moves, is emptied
    // when it is free and X does not, and keeps its own otherwise; W takes
    // M's rd when M is done (and no debug event defers it), 0 otherwise.
    // M's choice is ANDed with `m_valid` where it is used, so that whether
    // X moves into M, which comes late, is not in front of the register:
    // the register says what M's rd will be if M holds an instruction.
    // (They are loaded below, where M's decision is.)
    reg  x_z1_r, x_z2_r, x_fm1_r, x_fm2_r, x_fw1_r, x_fw2_r;
    wire x_fw1_m = x_fm1_r & m_valid;
    wire x_fw2_m = x_fm2_r & m_valid;
    wire x_fw1_w = x_fw1_r;
    wire x_fw2_w = x_fw2_r;

    // The register file's read comes last. Every other source of an
    // operand is a flip-flop, and the choices between them are made from
    // flip-flops, so they are made while the block RAM's clock-to-out
    // (2.2 ns) runs: `x_o1` is the operand if it is not the file's, and
    // `x_rf1` says it is the file's. One table of three inputs then stands
    // between the RAM and each reader, where the choice written as one
    // chain was mapped as two, the RAM's bit entering the first (the
    // triggers build's paths, every one out of the RAM). `keep`, so that
    // the cover does not fold them back into one chain.
    (* keep *)
    wire [63:0] x_o1 = x_z1_r  ? 64'd0
                     : x_fw1_m ? m_result
                     : x_fw1_w ? w_result
                     :           byp1;
    (* keep *)
    wire        x_rf1 = ~x_z1_r & ~x_fw1_m & ~x_fw1_w & ~byp1_v;
    (* keep *)
    wire [63:0] x_o2 = x_z2_r  ? 64'd0
                     : x_fw2_m ? m_result
                     : x_fw2_w ? w_result
                     :           byp2;
    (* keep *)
    wire        x_rf2 = ~x_z2_r & ~x_fw2_m & ~x_fw2_w & ~byp2_v;
    wire [63:0] x_r1 = x_rf1 ? rf_q1 : x_o1;
    wire [63:0] x_r2 = x_rf2 ? rf_q2 : x_o2;
    wire x_ready = ~((x_fw1_m | x_fw2_m) & m_late);

    wire [2:0] x_f3 = x_ir[14:12];
    wire [6:0] x_f7 = x_ir[31:25];

    wire [63:0] x_imm64 = {{32{x_imm[31]}}, x_imm};
    wire [63:0] x_b     = x_use_imm ? x_imm64 : x_r2;

    wire x_slt      = x_alu & ((x_f3 == 3'b010) | (x_f3 == 3'b011));
    wire x_do_sub   = (x_alu & ~x_use_imm & x_f7[5] & (x_f3 == 3'b000)) | x_slt | x_branch;
    wire x_cmp_sign = x_branch ? ~x_f3[1] : (x_f3 == 3'b010);

    wire [64:0] x_a_ext  = {x_r1[63] & x_cmp_sign, x_r1};
    wire [64:0] x_b_ext  = {x_b[63]  & x_cmp_sign, x_b};
    wire [64:0] x_addsub = x_do_sub ? (x_a_ext - x_b_ext) : (x_a_ext + x_b_ext);
    wire [63:0] x_sum    = x_addsub[63:0];
    // The address of a load, store or AMO alone (rs1 plus the immediate,
    // zero for an AMO), for the data TLB and the canonical check: the
    // same value as `x_sum` there, without the choice of rs2 or the
    // immediate, or the subtraction, in front of the adder.
    wire [63:0] x_addr   = x_r1 + x_imm64;
    wire        x_less   = x_addsub[64];
    // Only a branch reads it, and a branch compares two registers: the
    // immediate's multiplexer in `x_b` is not put in front of it.
    wire        x_equal  = (x_r1 == x_r2);

    // Shifts: six bits of amount, five for the word forms, whose right
    // shifts work on the low word extended as the shift wants it. The
    // amount is rs2's for OP and OP-32 (opcode bit 5 set) and the
    // immediate's for OP-IMM and OP-IMM-32, chosen on its own rather than
    // taken from `x_b`: the shifter's many readers of the amount pulled
    // `x_b`'s low bits away from the adder, on the cached build's latest
    // path. (For an instruction that is not a shift nothing reads it.)
    // Each shifter has an amount of its own, chosen as the operands are
    // with the register file's read last (`x_shl_rf`: the amount is rs2's
    // and rs2 is the file's; `x_shl_o` otherwise): one amount drove the
    // selects of both shifters, 128 four-way choices, from one place, a
    // table after `x_r2`, itself one after the RAM; now each is one table
    // after the RAM and half the readers. `keep`, so that the two copies
    // are not merged.
    (* keep *)
    wire        x_shl_rf = x_ir[5] & x_rf2;
    (* keep *)
    wire [5:0]  x_shl_o  = x_ir[5] ? x_o2[5:0] : x_imm[5:0];
    (* keep *)
    wire        x_shr_rf = x_ir[5] & x_rf2;
    (* keep *)
    wire [5:0]  x_shr_o  = x_ir[5] ? x_o2[5:0] : x_imm[5:0];
    wire [5:0]  x_shl_b  = x_shl_rf ? rf_q2[5:0] : x_shl_o;
    wire [5:0]  x_shr_b  = x_shr_rf ? rf_q2[5:0] : x_shr_o;
    wire [5:0]  x_shamt_l = x_word ? {1'b0, x_shl_b[4:0]} : x_shl_b;
    wire [5:0]  x_shamt_r = x_word ? {1'b0, x_shr_b[4:0]} : x_shr_b;
    wire        x_sra      = x_f7[5] & (x_f3 == 3'b101);
    wire [63:0] x_shr_src  = ~x_word ? x_r1
                           : x_sra  ? {{32{x_r1[31]}}, x_r1[31:0]}
                           :          {32'd0, x_r1[31:0]};
    // Both shifters are three levels of four-way choices, two bits of the
    // amount each, every choice one lookup table (four data bits and two
    // of the amount). Written as `>>>` and `<<` they were mapped as six
    // levels of two-way choices, one per bit, of three inputs each: the
    // triggers build's latest path, from rs2's register out of the
    // register file through the amount into `m_result`.
    wire [63:0]  x_shr_f = {64{x_sra & x_shr_src[63]}};
    wire [127:0] x_sr0e  = {x_shr_f, x_shr_src};
    wire [63:0]  x_sr1   = (x_shamt_r[1:0] == 2'd0) ? x_shr_src
                         : (x_shamt_r[1:0] == 2'd1) ? x_sr0e[64:1]
                         : (x_shamt_r[1:0] == 2'd2) ? x_sr0e[65:2]
                         :                          x_sr0e[66:3];
    wire [127:0] x_sr1e  = {x_shr_f, x_sr1};
    wire [63:0]  x_sr2   = (x_shamt_r[3:2] == 2'd0) ? x_sr1
                         : (x_shamt_r[3:2] == 2'd1) ? x_sr1e[67:4]
                         : (x_shamt_r[3:2] == 2'd2) ? x_sr1e[71:8]
                         :                          x_sr1e[75:12];
    wire [127:0] x_sr2e  = {x_shr_f, x_sr2};
    wire [63:0]  x_shr   = (x_shamt_r[5:4] == 2'd0) ? x_sr2
                         : (x_shamt_r[5:4] == 2'd1) ? x_sr2e[79:16]
                         : (x_shamt_r[5:4] == 2'd2) ? x_sr2e[95:32]
                         :                          x_sr2e[111:48];
    wire [127:0] x_sl0e  = {x_r1, 64'd0};
    wire [63:0]  x_sl1   = (x_shamt_l[1:0] == 2'd0) ? x_r1
                         : (x_shamt_l[1:0] == 2'd1) ? x_sl0e[126:63]
                         : (x_shamt_l[1:0] == 2'd2) ? x_sl0e[125:62]
                         :                          x_sl0e[124:61];
    wire [127:0] x_sl1e  = {x_sl1, 64'd0};
    wire [63:0]  x_sl2   = (x_shamt_l[3:2] == 2'd0) ? x_sl1
                         : (x_shamt_l[3:2] == 2'd1) ? x_sl1e[123:60]
                         : (x_shamt_l[3:2] == 2'd2) ? x_sl1e[119:56]
                         :                          x_sl1e[115:52];
    wire [127:0] x_sl2e  = {x_sl2, 64'd0};
    wire [63:0]  x_shl   = (x_shamt_l[5:4] == 2'd0) ? x_sl2
                         : (x_shamt_l[5:4] == 2'd1) ? x_sl2e[111:48]
                         : (x_shamt_l[5:4] == 2'd2) ? x_sl2e[95:32]
                         :                          x_sl2e[79:16];

    reg [63:0] x_alu_raw;
    always @(*) begin
        case (x_f3)
            3'b000:  x_alu_raw = 64'd0;   // never read: `x_sel_sum` takes the sum
            3'b001:  x_alu_raw = x_shl;
            3'b010:  x_alu_raw = {63'd0, x_less};
            3'b011:  x_alu_raw = {63'd0, x_less};
            3'b100:  x_alu_raw = x_r1 ^ x_b;
            3'b101:  x_alu_raw = x_shr;
            3'b110:  x_alu_raw = x_r1 | x_b;
            default: x_alu_raw = x_r1 & x_b;
        endcase
    end
    wire [63:0] x_alu_out = x_word ? {{32{x_alu_raw[31]}}, x_alu_raw[31:0]} : x_alu_raw;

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

    wire [62:0] x_pc_imm  = x_pc + {{32{x_imm[31]}}, x_imm[31:1]};
    wire [62:0] x_pc_next = x_pc + (x_c ? 63'd1 : 63'd2);
    wire        x_taken   = x_branch & x_cond;
    // JALR's target is rs1 plus the immediate: `x_addr`, which is
    // `x_sum` for JALR (it takes the immediate and does not subtract)
    // without the choice of rs2 or the immediate, or the subtraction, in
    // front of the adder. Taken from `x_sum`, `m_npc` was the PMP build's
    // latest endpoints (37 of 40 on one placement).
    wire [62:0] x_npc     = x_jalr              ? x_addr[63:1]
                          : (x_jal | x_taken)   ? x_pc_imm
                          :                       x_pc_next;
    wire x_tgt_bad = ~has_c & (x_jal | x_jalr | x_taken) & x_npc[0];

    // Data memory: size 0 byte, 1 half, 2 word, 3 doubleword.
    wire [2:0] x_off    = x_sum[2:0];
    wire [1:0] x_size   = x_amo ? {1'b1, x_f3[0]} : x_f3[1:0];
    wire       x_is_mem = x_load | x_store | x_amo;
    wire       x_mem_bad = x_is_mem & (((x_size == 2'd1) & x_off[0])
                                     | ((x_size == 2'd2) & (x_off[1:0] != 2'b00))
                                     | ((x_size == 2'd3) & (x_off != 3'b000)));
    wire       x_amo_lr  = x_amo & (x_ir[31:27] == 5'b00010);

    reg [7:0]  x_be;
    reg [63:0] x_sdata;
    always @(*) begin
        case (x_size)
            2'd3: begin
                x_be    = 8'hFF;
                x_sdata = x_r2;
            end
            2'd2: begin
                x_be    = x_off[2] ? 8'hF0 : 8'h0F;
                x_sdata = {2{x_r2[31:0]}};
            end
            2'd1: begin
                x_be    = 8'h03 << x_off;
                x_sdata = {4{x_r2[15:0]}};
            end
            default: begin
                x_be    = 8'h01 << x_off;
                x_sdata = {8{x_r2[7:0]}};
            end
        endcase
    end

    wire        md_done;
    wire [63:0] md_result;
    wire        x_md_wait = x_md & ~md_done;
    generate
        if (EXT_M != 0) begin : g_muldiv
            rv64imac_muldiv #(
                .DIVIDER  (DIVIDER),
                .MUL_FAST (MUL_FAST)
            ) u_muldiv (
                .clk    (clk),
                .rst_n  (rst_n),
                .start  (x_valid & x_md & x_ready & ~md_done),
                .clear  (x_go | m_flush),
                .op     (x_f3),
                .word   (x_word),
                .a_in   (x_r1),
                .b_in   (x_r2),
                .done   (md_done),
                .result (md_result)
            );
        end else begin : g_no_muldiv
            assign md_done   = 1'b1;
            assign md_result = 64'd0;
        end
    endgenerate

    wire       x_exc   = x_ipf | x_illegal | x_tgt_bad | x_mem_bad;
    wire [3:0] x_ecode = x_ipf     ? (x_iaf ? 4'd1 : 4'd12)
                       : x_illegal ? 4'd2
                       : x_tgt_bad ? 4'd0
                       : (x_load | x_amo_lr) ? 4'd4
                       :                       4'd6;

    // Everything whose value is the adder's sum, decided from registers
    // alone: an address, and an ALU instruction with funct3 000 (ADD, SUB,
    // ADDI and their word forms, extended). It is chosen by one
    // multiplexer in front of `m_result`, against everything else
    // (`x_rest`, which never needs the sum), rather than at the end of a
    // chain of choices: that kept the 64-bit adder, the latest arrival in
    // X, five lookup tables from the register.
    wire        x_by_sum  = x_is_mem
                          | (~(x_lui | x_auipc | x_jal | x_jalr | x_md | x_csr) & (x_f3 == 3'b000));
    wire        x_sel_sum = x_by_sum & ~x_ipf & ~x_tgt_bad;
    wire [63:0] x_sum_out = x_word ? {{32{x_sum[31]}}, x_sum[31:0]} : x_sum;

    // The other ALU results (the shifts, the comparisons and the logic),
    // which come next latest, by the second multiplexer, likewise.
    wire        x_sel_alu = ~(x_ipf | x_tgt_bad | x_is_mem | x_lui | x_auipc | x_jal | x_jalr
                            | x_md | x_csr) & ~x_by_sum;

    reg [63:0] x_rest;
    always @(*) begin
        if      (x_ipf)           x_rest = {x_pc + {62'd0, x_ipf_hi}, 1'b0};
        else if (x_tgt_bad)       x_rest = {x_npc, 1'b0};
        else if (x_lui)           x_rest = x_imm64;
        else if (x_auipc)         x_rest = {x_pc_imm, 1'b0};
        else if (x_jal | x_jalr)  x_rest = {x_pc_next, 1'b0};
        else if (x_md)            x_rest = md_result;
        else if (x_csr)           x_rest = x_f3[2] ? {59'd0, x_ir[19:15]} : x_r1;
        else                      x_rest = 64'd0;   // never read: `x_sel_alu`
    end
    // SLT and SLTU, whose one bit is the adder's carry out, the very last
    // thing it makes, are chosen outermost.
    wire        x_sel_slt = x_sel_alu & (x_f3[2:1] == 2'b01);
    wire [63:0] x_result = x_sel_slt ? {63'd0, x_less}
                         : x_sel_sum ? x_sum_out
                         : x_sel_alu ? x_alu_out
                         :             x_rest;

    assign x_go = x_valid & x_ready & ~x_md_wait & m_free_nt & ~m_flush;

    // Whether the fetch went the wrong way after this instruction: a
    // branch predicted wrongly, a jump not predicted, and every JALR.
    // It is not acted on here but registered into M with the
    // instruction, whose next pc `x_npc` is the right way, and M
    // redirects the fetch there a clock later (`m_do_br`), discarding
    // whatever D sent into X meanwhile. Acting on it here put the
    // register file, forwarding, the 64-bit adder and the comparison in
    // front of the redirect and everything that depends on whether D
    // moves, which was the core's longest path; it costs one clock more
    // on every mispredicted transfer and every JALR.
    wire x_misp = ~x_exc
                & ((x_branch & (x_taken != x_pred)) | (x_jal & ~x_pred) | x_jalr);

    generate
        if (BRANCH_PRED == 2) begin : g_bht
            localparam BHT_N = 1 << BHT_BITS;
            reg  [2*BHT_N-1:0] bht;
            wire [BHT_BITS-1:0] bht_ri = q_pc[BHT_BITS-1:0];
            // A branch's outcome is registered as it leaves X and counted
            // a clock later: the comparison and whether X moves come late,
            // and in front of every counter's input they were among the
            // core's longest paths. Updates stay in order; only a
            // prediction made in that one clock reads the counter before.
            reg                 bu_v;
            reg [BHT_BITS-1:0]  bu_i;
            reg                 bu_t;
            wire [1:0] bht_old = bht[{bu_i, 1'b0} +: 2];
            wire [1:0] bht_new = bu_t ? ((bht_old == 2'd3) ? 2'd3 : bht_old + 2'd1)
                                      : ((bht_old == 2'd0) ? 2'd0 : bht_old - 2'd1);
            assign bht_rd = bht[{bht_ri, 1'b0} +: 2];
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    bht  <= {(2*BHT_N){1'b0}};
                    bu_v <= 1'b0;
                    bu_i <= {BHT_BITS{1'b0}};
                    bu_t <= 1'b0;
                end else begin
                    bu_v <= x_go & x_branch;
                    bu_i <= x_pc[BHT_BITS-1:0];
                    bu_t <= x_taken;
                    if (bu_v) bht[{bu_i, 1'b0} +: 2] <= bht_new;
                end
            end
        end else begin : g_no_bht
            assign bht_rd = 2'b00;
        end
    endgenerate

    // ---- what M decodes, decoded a stage early ------------------------
    // Whether an instruction in M is a system instruction, and whether
    // its CSR address names a CSR that exists, is read-only, is a counter
    // or is `satp`, depend on its bits alone, so they are decoded here and
    // registered into M with it. Decoding them in M put the comparisons of
    // `m_ir` in front of the decision that M traps, and so in front of
    // whether anything in the pipeline moves, which was the core's
    // longest path. What depends on the privilege and the CSRs of the
    // moment (`csr_prv_ok`, `csr_cnt_ok`, `csr_tvm_bad`) is decided in X
    // too, with the CSR state, and registered as one flag (`m_csr_bad`,
    // below, which says why that state cannot change in between); xRET's,
    // WFI's and SFENCE.VMA's privilege checks are still M's.
    wire x_sfence = x_priv & ((x_ir[31:25] == 7'b0001001) | (x_ir[31:25] == 7'b0001011));
    // Svinval's ordering fences (funct7 0001100): a legal no-op here,
    // privilege-checked like SFENCE.VMA but flushing nothing.
    wire x_svfence = x_priv & (x_ir[31:25] == 7'b0001100);
    wire x_ecall  = x_priv & ~x_sfence & (x_ir[31:20] == 12'h000);
    wire x_ebreak = x_priv & ~x_sfence & (x_ir[31:20] == 12'h001);
    wire x_mret   = x_priv & ~x_sfence & (x_ir[31:20] == 12'h302);
    wire x_sret   = x_priv & ~x_sfence & (x_ir[31:20] == 12'h102);
    wire x_wfi    = x_priv & ~x_sfence & (x_ir[31:20] == 12'h105);
    wire [6:0] x_sys = {x_wfi, x_sret, x_mret, x_ebreak, x_ecall, x_svfence, x_sfence};

    // The CSRs that exist: the addresses `csr_rdata` reads in M (the two
    // lists must agree), and the unimplemented counters, which read zero.
    wire [11:0] x_csra = x_ir[31:20];
    reg         x_csr_known;
    always @(*) begin
        case (x_csra)
            12'h100, 12'h104, 12'h105, 12'h106, 12'h10A, 12'h140, 12'h141,
            12'h142, 12'h143, 12'h144, 12'h180, 12'h300, 12'h301, 12'h302,
            12'h303, 12'h304, 12'h305, 12'h306, 12'h30A, 12'h320, 12'h340,
            12'h341, 12'h342, 12'h343, 12'h344, 12'hB00, 12'hC00, 12'hC01,
            12'hB02, 12'hC02, 12'hF11, 12'hF12, 12'hF13, 12'hF14, 12'hF15:
                x_csr_known = 1'b1;
            default:
                x_csr_known = (x_csra[4:0] >= 5'd3)
                            & ((x_csra[11:5] == 7'b1011_000) | (x_csra[11:5] == 7'b0011_001)
                             | (x_csra[11:5] == 7'b1100_000));
        endcase
        // The CSRs that exist only when built: PMP's `pmpcfg0` / `pmpcfg2`
        // and `pmpaddr0..15`, Sstc's `stimecmp`, the triggers' `tselect`,
        // `tdata1`, `tdata2` and `tinfo`, and debug's `dcsr` and `dpc`.
        if ((PMP_REGIONS > 0) & ((x_csra == 12'h3A0) | (x_csra == 12'h3A2)
                                 | (x_csra[11:4] == 8'h3B)))
            x_csr_known = 1'b1;
        if ((EXT_SSTC != 0) & (x_csra == 12'h14D))
            x_csr_known = 1'b1;
        if ((TRIGGERS > 0) & ((x_csra == 12'h7A0) | (x_csra == 12'h7A1)
                              | (x_csra == 12'h7A2) | (x_csra == 12'h7A4)))
            x_csr_known = 1'b1;
        if ((DEBUG != 0) & ((x_csra == 12'h7B0) | (x_csra == 12'h7B1)))
            x_csr_known = 1'b1;
        // Zkr's `seed` and `mseccfg`.
        if ((EXT_ZKR != 0) & ((x_csra == 12'h015) | (x_csra == 12'h747)))
            x_csr_known = 1'b1;
    end
    // Zkr's `seed` (0x015), when built.
    wire        x_csr_seed = (EXT_ZKR != 0) & (x_csra == 12'h015);
    // A write (CSRRW/CSRRWI, or a set or clear with a nonzero rs1 field)
    // to a read-only CSR — or an access to `seed` that does not write,
    // which Zkr makes illegal in every mode ("Attempts to access the seed
    // CSR using a read-only CSR-access instruction ... raise an
    // illegal-instruction exception"). Both are a property of the bits
    // alone, so they share the one registered flag.
    wire        x_csr_wr   = (x_f3[1:0] == 2'b01) | (x_ir[19:15] != 5'd0);
    wire        x_csr_rowr = (x_csr_wr & (x_csra[11:10] == 2'b11))
                           | (x_csr_seed & ~x_csr_wr);
    // A user counter, C00..C1F, and which of the three that exist.
    wire        x_csr_ucnt = (x_csra[11:5] == 7'b1100_000);
    wire [2:0]  x_csr_cnt  = {x_csra[4:0] == 5'd2, x_csra[4:0] == 5'd1, x_csra[4:0] == 5'd0};
    wire        x_csr_satp = (x_csra == 12'h180);
    wire        x_csr_stc  = (x_csra == 12'h14D);
    wire        x_csr_dbg  = (x_csra == 12'h7B0) | (x_csra == 12'h7B1);
    // A CSR whose write changes what is registered a clock ahead of its use
    // and so must refetch: which interrupts are taken (`irq_mask_m`: mstatus,
    // sstatus, mie, sie, mideleg), the software-pending bits (`irq_ss_r`:
    // mip, sip), Sstc's STIP (`stip_r`: menvcfg.STCE, stimecmp), and the
    // triggers matched in X (tselect, tdata1, tdata2) — and Zkr's `seed`,
    // whose value is registered from the port (`seed_r`): an access's
    // `seed_rd` changes the source at the end of its clock, `seed_r` holds
    // the source's new state a clock after that, and the refetch keeps the
    // next instruction out of M until then, so no access ever returns a
    // value an earlier one has consumed. And, with PMP built, `pmpcfg*` and
    // `pmpaddr*` (0x3A0..0x3BF): the fetch's PMP check is registered a
    // clock ahead, and the refetch makes the instruction after the write
    // the first fetched under it, as a synchronous check would.
    wire        x_csr_irq  = (x_csra == 12'h300) | (x_csra == 12'h100) | (x_csra == 12'h304)
                           | (x_csra == 12'h104) | (x_csra == 12'h303) | (x_csra == 12'h344)
                           | (x_csra == 12'h144) | (x_csra == 12'h30A) | (x_csra == 12'h14D)
                           | (x_csra == 12'h7A0) | (x_csra == 12'h7A1) | (x_csra == 12'h7A2)
                           | x_csr_seed
                           | ((PMP_REGIONS != 0) & (x_csra[11:5] == 7'b0011101));

    // -----------------------------------------------------------------
    // M: the commit point.
    // -----------------------------------------------------------------
    wire [2:0]  m_f3   = m_ir[14:12];
    wire [4:0]  m_f5   = m_ir[31:27];
    wire [11:0] m_csra = m_ir[31:20];
    wire m_lr     = m_amo & (m_f5 == 5'b00010);
    wire m_sc     = m_amo & (m_f5 == 5'b00011);
    wire m_rmw    = m_amo & ~m_lr & ~m_sc;
    wire m_amo_w  = ~m_f3[0];
    // The system instructions, decoded in X (`x_sys`) and registered.
    wire m_sfence  = m_sys[0];
    wire m_svfence = m_sys[1];
    wire m_ecall   = m_sys[2];
    wire m_ebreak  = m_sys[3];
    wire m_mret    = m_sys[4];
    wire m_sret    = m_sys[5];
    wire m_wfi     = m_sys[6];

    // ---- CSR state ----------------------------------------------------
    reg        mstatus_sie;
    reg        mstatus_mie;
    reg        mstatus_spie;
    reg        mstatus_mpie;
    reg        mstatus_spp;
    reg [1:0]  mstatus_mpp;
    reg        mstatus_mprv;
    reg        mstatus_tvm;
    reg        mstatus_tw;
    reg        mstatus_tsr;
    reg [61:0] mtvec_base;
    reg        mtvec_vec;
    reg [61:0] stvec_base;
    reg        stvec_vec;
    reg [15:0] medeleg_r;
    reg        mideleg_ss;
    reg        mideleg_st;
    reg        mideleg_se;
    reg [2:0]  mcen;           // TM is bit 1: IR, TM, CY
    reg [2:0]  scen;
    // FIOM, which only orders I/O against memory: on this in-order hart
    // every access is already ordered, so it is held and does nothing.
    reg        menvcfg_fiom;
    // menvcfg.PBMTE (bit 62) gates Svpbmt: PBMT in a leaf is honoured only
    // when it is set, else a nonzero PBMT is a reserved-bit page fault.
    reg        menvcfg_pbmte;
    // menvcfg.ADUE (bit 61) gates Svadu's hardware A/D update. Writable
    // only when SVADU is built; read-only zero otherwise.
    reg        menvcfg_adue;
    // menvcfg.STCE (bit 63) gates Sstc. Writable only when EXT_SSTC is
    // built; read-only zero otherwise.
    reg        menvcfg_stce;
    reg [63:0] stimecmp_r;
    // Zkr: mseccfg.USEED (bit 8) and SSEED (bit 9), the only fields of
    // `mseccfg` built (Smepmp's MML / MMWP / RLB, Zicfilp's MLPE and the
    // pointer masking PMM are not); and the `seed` port's value, registered
    // so that the port feeds a flip-flop and nothing else. All constant 0
    // when EXT_ZKR = 0.
    reg        mseccfg_useed;
    reg        mseccfg_sseed;
    reg [31:0] seed_r;
    reg        senvcfg_fiom;
    reg [63:0] mscratch_r;
    reg [63:0] sscratch_r;
    reg [62:0] mepc_r;
    reg [62:0] sepc_r;
    reg        mcause_int;
    reg [3:0]  mcause_code;
    reg        scause_int;
    reg [3:0]  scause_code;
    reg [63:0] mtval_r;
    reg [63:0] stval_r;
    reg        mie_ss, mie_ms, mie_st, mie_mt, mie_se, mie_me;
    reg        mip_ss, mip_st, mip_se;
    reg [63:0] mcycle_r;
    reg [63:0] minstret_r;
    reg        resv_v;
    reg [60:0] resv_addr;
    reg        m_busy;
    reg        m_pf;           // a walk for this instruction found a page fault
    reg        m_af;           // ... or this access / its walk found an access fault
    reg        amo_ph;
    reg [63:0] amo_q;

    // Which exceptions may be delegated: not 10, 11 (ECALL from M) or 14.
    localparam [15:0] MEDELEG_MASK = 16'hB3FF;

    wire [63:0] mstatus_w = {28'd0, 2'b10, 2'b10, 9'd0, mstatus_tsr, mstatus_tw, mstatus_tvm,
                             mstatus_mxr, mstatus_sum, mstatus_mprv, 4'd0, mstatus_mpp, 2'd0,
                             mstatus_spp, mstatus_mpie, 1'b0, mstatus_spie, 1'b0, mstatus_mie,
                             1'b0, mstatus_sie, 1'b0};
    // sstatus: SIE, SPIE, UBE, SPP, VS, FS, XS, SUM, MXR, UXL, SD.
    localparam [63:0] SSTATUS_MASK = 64'h8000_0003_000D_E762;
    wire [63:0] sstatus_w = mstatus_w & SSTATUS_MASK;

    wire        seip     = mip_se | irq_s_external;
    // Sstc: with STCE set, STIP is read-only and hardware-driven from
    // (`time` >= `stimecmp`); otherwise it is the software bit `mip_st`.
    wire        sstc_on  = (EXT_SSTC != 0) & menvcfg_stce;
    wire        stip     = sstc_on ? (mtime >= stimecmp_r) : mip_st;
    wire [63:0] mip_w    = {52'd0, irq_external, 1'b0, seip, 1'b0, irq_timer, 1'b0, stip,
                            1'b0, irq_software, 1'b0, mip_ss, 1'b0};
    // What CSRRS and CSRRC modify: SEIP is its software bit alone.
    wire [63:0] mip_sw   = {mip_w[63:10], mip_se, mip_w[8:0]};
    wire [63:0] mie_w    = {52'd0, mie_me, 1'b0, mie_se, 1'b0, mie_mt, 1'b0, mie_st,
                            1'b0, mie_ms, 1'b0, mie_ss, 1'b0};
    wire [63:0] mideleg_w = {54'd0, mideleg_se, 3'd0, mideleg_st, 3'd0, mideleg_ss, 1'b0};
    wire [63:0] mepc_w    = {mepc_r[62:1], mepc_r[0] & has_c, 1'b0};
    wire [63:0] sepc_w    = {sepc_r[62:1], sepc_r[0] & has_c, 1'b0};
    wire [63:0] mcause_w  = {mcause_int, 59'd0, mcause_code};
    wire [63:0] scause_w  = {scause_int, 59'd0, scause_code};
    wire [63:0] satp_w    = {satp_sv39, 3'd0, satp_asid, satp_ppn};

    // The privilege data accesses are made with.
    wire [1:0]  eff_prv   = mstatus_mprv ? mstatus_mpp : priv;

    // ---- Triggers (Sdtrig) and debug mode, both driven by generate blocks
    //      below; all read 0 / inert when TRIGGERS = 0 / DEBUG = 0 so the
    //      core is bit-identical to before.
    localparam TSELW = (TRIGGERS > 1) ? $clog2(TRIGGERS) : 1;
    wire [TSELW-1:0] trig_tsel;    // tselect
    wire [63:0]      trig_t1_rd;   // tdata1 of the selected trigger
    wire [63:0]      trig_t2_rd;   // tdata2 of the selected trigger
    wire             trig_bp;      // a trigger fires a breakpoint exception
    wire             trig_dbg;     // ... or requests entry to debug mode
    // The same two before an interrupt masks them: what the matcher
    // registered for the instruction in M (`bp_q`, `dbg_q`).
    wire             trig_bp_q;
    wire             trig_dbg_q;
    wire [63:0]      trig_tval;    // the xtval it gives
    // The hart is in debug mode (DEBUG only; 0 otherwise). Drives dcsr/dpc
    // access rules, the trigger `dmode` write-enable, and the park below.
    wire             dbg_mode;
    wire [63:0]      dcsr_rd;      // dcsr readback (DEBUG only)
    wire [62:0]      dpc_r;        // dpc[63:1] (DEBUG only)

    // ---- CSR access -----------------------------------------------------
    // The addresses read here are the ones `x_csr_known` lists as
    // existing; the unimplemented counters, there too, read zero.
    reg [63:0] csr_rdata;
    always @(*) begin
        csr_rdata = 64'd0;
        case (m_csra)
            12'h100: csr_rdata = sstatus_w;
            12'h104: csr_rdata = mie_w & mideleg_w;
            12'h105: csr_rdata = {stvec_base, 1'b0, stvec_vec};
            12'h106: csr_rdata = {61'd0, scen};
            12'h10A: csr_rdata = {63'd0, senvcfg_fiom};
            12'h140: csr_rdata = sscratch_r;
            12'h141: csr_rdata = sepc_w;
            12'h142: csr_rdata = scause_w;
            12'h143: csr_rdata = stval_r;
            12'h144: csr_rdata = mip_w & mideleg_w;
            12'h180: csr_rdata = satp_w;
            12'h300: csr_rdata = mstatus_w;
            12'h301: csr_rdata = MISA;
            12'h302: csr_rdata = {48'd0, medeleg_r};
            12'h303: csr_rdata = mideleg_w;
            12'h304: csr_rdata = mie_w;
            12'h305: csr_rdata = {mtvec_base, 1'b0, mtvec_vec};
            12'h306: csr_rdata = {61'd0, mcen};
            12'h30A: csr_rdata = {menvcfg_stce, menvcfg_pbmte, menvcfg_adue, 60'd0, menvcfg_fiom};
            12'h320: csr_rdata = 64'd0;                 // mcountinhibit
            12'h340: csr_rdata = mscratch_r;
            12'h341: csr_rdata = mepc_w;
            12'h342: csr_rdata = mcause_w;
            12'h343: csr_rdata = mtval_r;
            12'h344: csr_rdata = mip_w;
            12'hB00, 12'hC00: csr_rdata = mcycle_r;
            12'hC01: csr_rdata = mtime;
            12'hB02, 12'hC02: csr_rdata = minstret_r;
            12'hF11, 12'hF12, 12'hF13, 12'hF14, 12'hF15: csr_rdata = 64'd0;
            default: csr_rdata = 64'd0;  // an unimplemented counter, or nothing
        endcase
        // PMP CSRs exist only when built; pmpcfg0 / pmpcfg2 and pmpaddr0..15.
        if (PMP_REGIONS > 0) begin
            if (m_csra == 12'h3A0) begin
                csr_rdata = pmp_cfg_word(0);
            end else if (m_csra == 12'h3A2) begin
                csr_rdata = pmp_cfg_word(8);
            end else if ((m_csra >= 12'h3B0) && (m_csra <= 12'h3BF)) begin
                csr_rdata = pmp_addr_word(m_csra[3:0]);
            end
        end
        // stimecmp exists only when Sstc is built (else it is illegal and
        // the register optimizes away).
        if ((EXT_ZKR != 0) && (m_csra == 12'h015)) begin
            csr_rdata = {32'd0, seed_r};
        end
        if ((EXT_ZKR != 0) && (m_csra == 12'h747)) begin
            csr_rdata = {54'd0, mseccfg_sseed, mseccfg_useed, 8'd0};
        end
        if ((EXT_SSTC != 0) && (m_csra == 12'h14D)) begin
            csr_rdata = stimecmp_r;
        end
        // Trigger CSRs (Sdtrig), when built. tselect, tdata1, tdata2 of the
        // selected trigger, and tinfo (bit 2 set: type-2 mcontrol supported).
        if (TRIGGERS > 0) begin
            if (m_csra == 12'h7A0) begin
                csr_rdata = {{(64-TSELW){1'b0}}, trig_tsel};
            end else if (m_csra == 12'h7A1) begin
                csr_rdata = trig_t1_rd;
            end else if (m_csra == 12'h7A2) begin
                csr_rdata = trig_t2_rd;
            end else if (m_csra == 12'h7A4) begin
                csr_rdata = 64'h4;
            end
        end
        // dcsr / dpc exist only when DEBUG is built, and are legal only in
        // debug mode (checked by `csr_dbg_bad`); out of debug mode they read
        // as the debug registers but the access is illegal.
        if (DEBUG != 0) begin
            if (m_csra == 12'h7B0) begin
                csr_rdata = dcsr_rd;
            end else if (m_csra == 12'h7B1) begin
                csr_rdata = {dpc_r, 1'b0};
            end
        end
    end

    // Whether a CSR access is illegal, decided in X on the instruction in
    // X and registered into M with it (`m_csr_bad`): decided in M, the
    // privilege and the enables stood in front of the decision that M
    // traps, and so of whether anything moves (the cached build's latest
    // path, out of `priv` into `f_pc`'s enable). Nothing it reads changes
    // between X and M without flushing X: `priv` and `dbg_mode` change
    // only with a trap, an xRET or a debug entry, resume or program-buffer
    // start or end, each of which redirects; and each enable is written
    // only from a privilege above every one it gates (`mcounteren`,
    // `mstatus.TVM`, `menvcfg.STCE` and `mseccfg` are M's and gate S and
    // U; `scounteren` is S's and gates U), so between a write and an
    // access it affects there is an xRET, which flushes X.
    //
    // Bits 9:8 of the address are the lowest privilege that may touch it,
    // bits 11:10 = 11 make it read-only (`x_csr_rowr`). The counters at
    // C00..C1F are gated by `mcounteren` below M and by `scounteren` too
    // in U; `x_csr_cnt` says which of the three it is, and none of them
    // for the unimplemented ones, which no enable lets through below M.
    wire cnt_m = |(x_csr_cnt & mcen);
    wire cnt_s = |(x_csr_cnt & scen);
    wire csr_cnt_ok  = ~x_csr_ucnt | (priv == PRV_M) | (cnt_m & ((priv == PRV_S) | cnt_s));
    wire csr_prv_ok  = (priv >= x_csra[9:8]);
    wire csr_tvm_bad = x_csr_satp & (priv == PRV_S) & mstatus_tvm;
    // stimecmp in S needs menvcfg.STCE and mcounteren.TM (Sstc).
    wire csr_stc_bad = x_csr_stc & (priv == PRV_S) & (~menvcfg_stce | ~mcen[1]);
    // dcsr (0x7B0) and dpc (0x7B1) are accessible only in debug mode; any
    // access to them outside it is illegal (DEBUG only — they are unknown,
    // and so already illegal, when DEBUG = 0).
    wire csr_dbg_bad = (DEBUG != 0) & x_csr_dbg & ~dbg_mode;
    // `seed` below M needs mseccfg.SSEED in S and USEED in U (Zkr's access
    // control table). Debug mode runs at M's privilege whatever `priv`
    // holds (the Debug spec), so a program-buffer access is M's. The
    // read-only form is illegal in every mode, and is in `x_csr_rowr`.
    wire csr_seed_bad = x_csr_seed & ~dbg_mode
                      & (((priv == PRV_S) & ~mseccfg_sseed) | ((priv == PRV_U) & ~mseccfg_useed));
    wire x_csr_bad   = ~x_csr_known | x_csr_rowr
                     | ~csr_prv_ok | ~csr_cnt_ok | csr_tvm_bad | csr_stc_bad | csr_dbg_bad
                     | csr_seed_bad;
    // Every exception the instruction in X will raise in M but a page or
    // access fault (the access's) and a trigger's (`bp_q`): what
    // `m_exc | m_ill | m_ecall | m_ebreak_exc` make in M, decided here on
    // the same state and registered (`m_xbad`; why that state cannot
    // change in between is at `m_exc_nt`).
    wire x_ebk_dbg = x_ebreak & dbg_ebk_en;
    wire x_bad = x_exc | (x_csr & x_csr_bad)
               | (x_mret & (priv != PRV_M))
               | (x_sret & ((priv == PRV_U) | ((priv == PRV_S) & mstatus_tsr)))
               | (x_wfi & ((priv == PRV_U) | ((priv == PRV_S) & mstatus_tw)))
               | ((x_sfence | x_svfence) & ((priv == PRV_U) | ((priv == PRV_S) & mstatus_tvm)))
               | x_ecall | (x_ebreak & ~x_ebk_dbg & ~dbg_mode);
    assign dbg_ebreak_sel = m_ebk_dbg;
    wire csr_wsel    = (m_f3[1:0] == 2'b01);
    wire csr_wr      = csr_wsel | (m_ir[19:15] != 5'd0);
    wire csr_bad     = m_csr_bad;

    wire [63:0] csr_old = (m_csra == 12'h344) ? mip_sw : csr_rdata;
    reg  [63:0] csr_wdata;
    always @(*) begin
        case (m_f3[1:0])
            2'b01:   csr_wdata = m_result;
            2'b10:   csr_wdata = csr_old | m_result;
            default: csr_wdata = csr_old & ~m_result;
        endcase
    end

    // ---- interrupts -------------------------------------------------------
    wire        m_irq_en = (priv != PRV_M) | mstatus_mie;
    wire        s_irq_en = (priv == PRV_U) | ((priv == PRV_S) & mstatus_sie);
    // Which pending interrupts would be taken, and in which mode, is a
    // mask of `mie`, `mideleg`, the mode and MIE / SIE, kept a clock ahead
    // (`irq_mask_m`, `irq_mask_s`) rather than made in the clock it is
    // used: made there, it put four lookup tables in front of the decision
    // that M traps, and so of everything that moves. Only the pending bits
    // are live. Everything that changes a mask refetches, so no
    // instruction reaches M while one is a clock late: a trap, MRET and
    // SRET redirect, and a write to `mstatus`, `sstatus`, `mie`, `sie`,
    // `mideleg`, `mip` or `sip` is serialising (`m_csr_irq`, `m_serial`).
    //
    // Whether any interrupt is taken at all (`irq_any`, which is all the
    // decision that M traps needs) is split the same way: the software
    // bits SSIP, STIP and SEIP's own, which only a CSR write changes, are
    // checked against the masks a clock ahead too (`irq_ss_r`, with Sstc's STIP), and only
    // the four lines are live, against the masks' union (`irq_mask_a`). It
    // is the same as `irq_set != 0`, since the two masks never share a bit.
    //
    // Sstc's STIP, when it drives it (`sstc_on`), is `time` >= `stimecmp`:
    // a 64-bit comparison, made a clock ahead too (`stip_r`), so the timer
    // is seen a clock after `time` passes `stimecmp` — as a line raised a
    // clock later would be. A write to `stimecmp` or `menvcfg` refetches,
    // so no instruction reaches M before the comparison has seen it. The
    // CSR read of `mip` still shows the comparison as it is.
    reg  [11:0] irq_mask_m;
    reg  [11:0] irq_mask_s;
    reg  [11:0] irq_mask_a;
    reg         stip_r;
    reg         irq_ss_r;
    wire [11:0] irq_mask_m_d = mie_w[11:0] & ~mideleg_w[11:0] & {12{m_irq_en}};
    wire [11:0] irq_mask_s_d = mie_w[11:0] & mideleg_w[11:0] & {12{s_irq_en}};
    wire [11:0] irq_mask_a_d = irq_mask_m_d | irq_mask_s_d;
    wire        irq_soft_d   = (mip_se & irq_mask_a_d[9]) | (mip_st & ~sstc_on & irq_mask_a_d[5])
                             | (mip_ss & irq_mask_a_d[1]);
    wire        stip_d       = (EXT_SSTC != 0) & (mtime >= stimecmp_r);
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            irq_mask_m <= 12'd0;
            irq_mask_s <= 12'd0;
            irq_mask_a <= 12'd0;
            stip_r     <= 1'b0;
            irq_ss_r   <= 1'b0;
        end else begin
            irq_mask_m <= irq_mask_m_d;
            irq_mask_s <= irq_mask_s_d;
            irq_mask_a <= irq_mask_a_d;
            stip_r     <= stip_d;
            // The software bits against the masks, and Sstc's STIP, as
            // `irq_any` will read them in the next clock: `stip_r` and
            // `irq_mask_a` will be `stip_d` and `irq_mask_a_d`.
            irq_ss_r   <= irq_soft_d | (sstc_on & stip_d & irq_mask_a_d[5]);
        end
    end
    // `mip` as the interrupt logic sees it: STIP from `stip_r` under Sstc.
    wire [11:0] mip_i    = {mip_w[11:6], sstc_on ? stip_r : mip_st, mip_w[4:0]};
    wire [11:0] irq_to_m = mip_i & irq_mask_m;
    wire [11:0] irq_to_s = mip_i & irq_mask_s;
    wire        irq_s    = (irq_to_m == 12'd0);
    wire [11:0] irq_set  = irq_s ? irq_to_s : irq_to_m;
    // What is not a line (SSIP, STIP and SEIP's own bit, and Sstc's STIP)
    // is made a clock ahead as one bit (`irq_ss_r`), from the inputs of
    // the registers it was made from in this clock: it is
    // `irq_soft | (sstc_on & stip_r & irq_mask_a[5])`, where `irq_soft`
    // was the register `irq_ss_r` takes `irq_soft_d` into, in every clock
    // but the one after a write to `menvcfg` (`sstc_on` read a clock
    // early), which refetches, so that no instruction is in M then.
    // The four lines are read as they are: a line a program raises with a
    // store is taken on the instruction after the store (the model's
    // contract, and the corpus's), which a registered line would delay.
    wire        irq_any  = irq_ss_r
                         | (irq_external & irq_mask_a[11]) | (irq_s_external & irq_mask_a[9])
                         | (irq_timer & irq_mask_a[7])    | (irq_software & irq_mask_a[3]);
    wire [3:0]  irq_code = irq_set[11] ? 4'd11
                         : irq_set[3]  ? 4'd3
                         : irq_set[7]  ? 4'd7
                         : irq_set[9]  ? 4'd9
                         : irq_set[1]  ? 4'd1
                         :               4'd5;
    // Not on an instruction that has waited in M (a load behind a walk),
    // and not on a multiplication or division, which waited in X for up
    // to sixty-six clocks: interrupted there, it would be run again from
    // the start, and under interrupts that come faster than a division
    // takes it would never retire. It retires; the interrupt is taken on
    // the next instruction.
    // Interrupts are masked in debug mode (and during program-buffer
    // execution); `dbg_mode` is 0 when DEBUG = 0, so this is unchanged then.
    wire m_irq = m_valid & irq_any & ~m_busy & ~m_md & ~dbg_mode;

    wire m_ill = m_exc ? 1'b0
               : (m_csr & csr_bad)
               | (m_mret & (priv != PRV_M))
               | (m_sret & ((priv == PRV_U) | ((priv == PRV_S) & mstatus_tsr)))
               | (m_wfi & ((priv == PRV_U) | ((priv == PRV_S) & mstatus_tw)))
               | ((m_sfence | m_svfence) & ((priv == PRV_U) | ((priv == PRV_S) & mstatus_tvm)));
    // An access fault from a bus error (`m_af`, registered) or an immediate
    // PMP denial (`m_pmp_bad`, combinational, no bus request made).
    wire m_acc_fault = m_af | m_pmp_bad;
    // A trigger that fires a breakpoint exception (action 0). It takes
    // precedence over the instruction's own effects: it is checked in M
    // before the access is made (the data request is already suppressed by
    // `~m_trap`). `trig_bp` is 0 unless TRIGGERS is built.
    // An EBREAK is a normal breakpoint exception unless it selects debug
    // entry (dcsr), or the hart is in debug mode (where every EBREAK ends
    // program-buffer execution and returns to the park). Both terms are 0
    // when DEBUG = 0, so this is the plain `m_ebreak` then.
    wire m_ebreak_exc = m_ebreak & ~dbg_ebreak_sel & ~dbg_mode;
    // Every exception but the access's own (a page or access fault) is
    // known in X: `m_exc | m_ill | m_ecall | m_ebreak_exc` reads only the
    // instruction's decode and state that cannot change between X and M
    // without flushing X (as `m_csr_bad`, above, says of the CSR checks:
    // `priv`, `dbg_mode` and dcsr's ebreak bits change only with a
    // redirect, and `mstatus`'s TSR, TW and TVM only by a write to it,
    // which refetches). So it is decided there and registered as one flag
    // (`m_xbad`), and the decision that M traps reads flip-flops and the
    // access's faults. The terms above still make the cause.
    // `m_exc_nt` is whether M takes an exception if no interrupt is
    // taken: `trig_bp` is `trig_bp_q` there.
    wire m_exc_nt  = m_valid & (m_xbad | trig_bp_q | m_pf | m_acc_fault);
    wire m_exc_any = ~m_irq & m_exc_nt;

    // A store, SC or AMO is a store for translation and faults.
    wire m_is_st = m_store | (m_amo & ~m_lr);

    reg [3:0]  exc_code;
    reg [63:0] exc_tval;
    always @(*) begin
        if (trig_bp) begin
            // A trigger breakpoint: cause 3, with the trigger's own xtval.
            exc_code = 4'd3;
            exc_tval = trig_tval;
        end else if (m_exc) begin
            exc_code = m_ecode;
            exc_tval = (m_ecode == 4'd2) ? {32'd0, m_ir} : m_result;
        end else if (m_ill) begin
            exc_code = 4'd2;
            exc_tval = {32'd0, m_ir};
        end else if (m_acc_fault) begin
            // A load (5) or store/AMO (7) access fault: a bus error on the
            // access or its walk, or a PMP denial. Mutually exclusive with a
            // page fault: translation faults before any physical access.
            exc_code = m_is_st ? 4'd7 : 4'd5;
            exc_tval = m_result;
        end else if (m_pf) begin
            exc_code = m_is_st ? 4'd15 : 4'd13;
            exc_tval = m_result;
        end else if (m_ebreak) begin
            exc_code = 4'd3;
            exc_tval = {m_pc, 1'b0};
        end else begin
            exc_code = (priv == PRV_M) ? 4'd11 : (priv == PRV_S) ? 4'd9 : 4'd8;
            exc_tval = 64'd0;
        end
    end

    // m_irq | m_exc_any, without `m_exc_any`'s `~m_irq`, which changes nothing
    // here and put the interrupt decision in front of the exception's.
    wire        m_trap    = m_irq | m_exc_nt;
    wire [3:0]  trap_code = m_irq ? irq_code : exc_code;
    // Whether `medeleg` delegates the exception, `medeleg_r[exc_code]`,
    // looked up for each cause before it is known which cause it is (the
    // same order as `exc_code`): `m_ill` comes late, out of the CSR checks,
    // and a sixteen-way selection after it was on the core's longest path.
    wire        ecall_deleg = (priv == PRV_M) ? medeleg_r[11]
                            : (priv == PRV_S) ? medeleg_r[9] : medeleg_r[8];
    wire        exc_deleg   = m_exc    ? medeleg_r[m_ecode]
                            : m_ill    ? medeleg_r[2]
                            : m_pf     ? (m_is_st ? medeleg_r[15] : medeleg_r[13])
                            : m_ebreak ? medeleg_r[3]
                            :            ecall_deleg;
    // Taken in S: from S or U, and delegated.
    wire        trap_s    = (priv != PRV_M) & (m_irq ? irq_s : exc_deleg);
    // Both vectors are added before it is known which mode takes the trap,
    // and the choice between them is made in `m_target`, not here: the
    // decision comes late, out of the cause, and an adder after it was on
    // the core's longest path. (Written as one choice of two sums, the
    // synthesis shares the two adders behind a multiplexer on their
    // operands, which puts the adder back after the decision.)
    wire [61:0] trap_base_s = stvec_base + ((stvec_vec & m_irq) ? {58'd0, irq_code} : 62'd0);
    wire [61:0] trap_base_m = mtvec_base + ((mtvec_vec & m_irq) ? {58'd0, irq_code} : 62'd0);

    // ---- data translation ---------------------------------------------------
    wire        m_mem   = m_load | m_store | m_amo;
    wire        m_tr    = m_tr_r;   // satp_sv39 & (eff_prv != PRV_M), from X (below)
    // Whether the address is canonical is found in X, on `x_addr`, and
    // registered (`m_canon_r`): found here, on `m_result`, it stood in
    // front of the decision that M is done. It is only read for an
    // access, whose `m_result` is that address.
    wire        x_canon = (&x_addr[63:38]) | ~(|x_addr[63:38]);
    wire        m_canon = m_canon_r;
    wire [26:0] m_vpn_w = m_result[38:12];
    wire [1:0]  m_acc   = m_is_st ? ACC_W : ACC_R;
    // The data TLB is looked up in X, on the address the adder makes
    // there, and what it says is registered into M with the instruction:
    // a lookup in M put the comparators between `m_result` and the
    // decision that M is done, which was the core's longest path. Nothing
    // can change the buffer between the two: a data walk fills it only
    // while M waits (and then M takes the leaf it filled, below), and a
    // flush is M's own SFENCE.VMA or `satp` write, after which the
    // instruction in X is refetched. The permissions are still checked
    // in M, against the privilege, SUM and MXR of that moment.
    //
    // Only the tag comparison is made in X, and only which entry matched
    // is registered (`dt_sel`, one bit per entry): the physical page and
    // the permissions are selected from that entry in M, through the
    // buffer's read port. Selecting them in X as well put the comparison
    // and a four-way selection of 44 bits between the register file and
    // the register, which was the core's longest path. The entry cannot
    // change in between, for the reason above; when a walk fills the
    // buffer for M, `dt_sel` becomes the slot it wrote.
    localparam  TLB_N = 1 << TLB_BITS;
    wire [TLB_N-1:0] xt_sel;
    wire [TLB_N-1:0] dt_wslot;
    reg  [TLB_N-1:0] dt_sel;
    wire [43:0] dt_ppn;
    // The permissions are checked in X too, for every entry at once from
    // the entries' own bits, and registered (`dt_okv`); M takes the
    // selected entry's answer. Checked in M they stood in front of the
    // decision that M is done. What the check reads cannot change between
    // the two: the entry, for the reason above; the privilege, MPRV, MPP,
    // SUM and MXR only by a trap, an xRET or a write to `mstatus` or
    // `sstatus`, all of which refetch the instruction in X; and the kind
    // of access is the instruction's. When a walk fills the buffer for M
    // the check is made again on the leaf it filled. So is whether the
    // access is translated at all (`m_tr_r`). No entry selected is no
    // permission, so the check needs no separate hit.
    wire [TLB_N*6-1:0] dt_eperm;
    wire [TLB_N-1:0]   dt_ok_x;
    reg  [TLB_N-1:0]   dt_okv;
    wire [1:0]  x_acc = (x_store | (x_amo & ~x_amo_lr)) ? ACC_W : ACC_R;
    // Whether the access in X will be translated, as `m_tr_r` takes it.
    wire        x_tr  = satp_sv39 & (eff_prv != PRV_M) & ~dbg_exec;
    genvar ok_i;
    generate
        for (ok_i = 0; ok_i < TLB_N; ok_i = ok_i + 1) begin : g_dt_ok
            assign dt_ok_x[ok_i] = pte_ok(dt_eperm[ok_i*6 +: 6], x_acc, eff_prv,
                                          mstatus_sum, mstatus_mxr);
        end
    endgenerate
    wire        m_xok   = ~m_tr | (m_canon & ((dt_sel & dt_okv) != {TLB_N{1'b0}}));
    wire [63:0] m_pa    = m_tr ? {8'd0, dt_ppn, m_result[11:0]} : m_result;
    // PMP on the (translated) data access: a denial is a load (5) or
    // store/AMO (7) access fault, raised before any bus request. Checked
    // only once translation has a physical address (m_xok); a page fault
    // comes first (it leaves m_xok low and the access never reaches here).
    // Like the translation's own check it is registered, beside it: the
    // shared matcher takes the physical address in X when the access is
    // not translated, and in its first clock in M when it is (below); it
    // is checked in the next clock (`m_pmp_r`, valid with `m_pmp_v`) and
    // used from the one after. So with PMP built an access spends one clock
    // more in M untranslated and two translated (none, translated through
    // an entry that keeps its decision: below), and neither the check nor
    // the choice of what it checks is in front of the decision that M is
    // done. With PMP_REGIONS = 0 none of it is
    // built and an access is as before.
    reg         m_pmp_v;
    reg         m_pmp_r;
    reg         m_ps;      // the matcher took M's address on the last edge
    // A translated access needs none of that when its TLB entry keeps a
    // decision. Each data TLB entry keeps PMP's decision for the whole
    // physical range it maps (`dp_v`: one decision holds for every byte of
    // it; `dp_r`, `dp_w`: it allows a load, a store), found after the entry
    // is filled (`ps_busy`, below, at the scanner). Translated means below
    // M, where PMP's decision does not depend on whether it is S or U, so
    // the entry's decision is the access's. Like the permissions, each
    // entry's decision is taken in X for every entry at once and registered
    // (`dt_pmv`: the decision applies; `dt_pmd`: it denies), and M selects
    // the entry's with `dt_sel`: such an access is checked in its first
    // clock in M and waits for no matcher. An entry with no decision kept,
    // or one a region boundary crosses, goes to the matcher as above. A
    // PMP CSR write forgets every decision (`pw_v`), with or without the
    // SFENCE.VMA the Privileged spec asks software for after one.
    reg  [TLB_N-1:0] dp_v, dp_r, dp_w;
    reg  [TLB_N-1:0] dt_pmv, dt_pmd;
    wire [TLB_N-1:0] dt_pmv_x = dp_v & {TLB_N{x_tr & ~pw_v}};
    wire [TLB_N-1:0] dt_pmd_x = dt_pmv_x & ~((x_acc == ACC_W) ? dp_w : dp_r);
    wire        m_pk     = (PMP_REGIONS != 0) & ((dt_sel & dt_pmv) != {TLB_N{1'b0}});
    wire        m_pkd    = (PMP_REGIONS != 0) & ((dt_sel & dt_pmd) != {TLB_N{1'b0}});
    // One matcher serves the walker, M, X and the fetch's per-doubleword
    // check, in that order: the walker whenever it is busy, then M while
    // its access still wants a check, then X when it holds an access that
    // will not be translated, and the fetch in any other clock. The walker
    // and M never both need it (M asks for the port only when no walk is
    // under way, and waits for its check while one is), and the fetch
    // wants it only in a page a region boundary crosses. *A matcher of M's
    // own, measured 2026-12-12, made the build three matchers and the
    // route congested past converging in hours.*
    //
    // The matcher's inputs are registered (`s_a_r`, `s_acc_r`, `s_prv_r`)
    // and it answers in the next clock: the selection, M's physical address
    // out of the data TLB among it, was half of the PMP build's longest
    // path. Each client knows the matcher took its address from a register
    // of its own (`m_ps`, `wk_ps`, `fd_ps`), and waits a clock more for a
    // check than it did, but for one: an access that is not translated has
    // its physical address in X already (`x_addr`, what `m_result` will
    // be), and the matcher takes it there, so that when the access moves
    // into M on that edge its check is made in its first clock in M, as
    // before. Nothing the check reads changes between X and M: the
    // privilege, MPRV and MPP only by a trap, an xRET or a write to
    // `mstatus`, and the PMP registers only by a CSR write, all of which
    // refetch X; whether the access is translated is what `m_tr_r` is
    // loaded with on that edge.
    wire        m_psel   = m_valid & m_mem & ~m_pmp_v & ~m_ps & ~m_pk;
    wire        x_pmem   = x_valid & (x_load | x_store | x_amo)
                         & ~(satp_sv39 & (eff_prv != PRV_M) & ~dbg_exec);
    wire        x_psel   = ~wk_busy & ~m_psel & x_pmem;
    assign      s_fetch  = ~wk_busy & ~m_psel & ~x_pmem;
    wire [55:0] s_addr   = wk_busy ? {wk_a[52:0], 3'b000}
                         : m_psel  ? m_pa[55:0]
                         : x_pmem  ? x_addr[55:0] : {f_pword[52:0], 3'b000};
    wire [1:0]  s_acc    = wk_busy ? (wk_wb ? ACC_W : ACC_R)
                         : m_psel  ? m_acc : x_pmem ? x_acc : ACC_X;
    wire [1:0]  s_prv    = wk_busy ? wk_prv : (m_psel | x_pmem) ? eff_prv : priv;
    reg  [55:0] s_a_r;
    reg  [1:0]  s_acc_r, s_prv_r;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            s_a_r   <= 56'd0;
            s_acc_r <= 2'd0;
            s_prv_r <= 2'd0;
        end else begin
            s_a_r   <= s_addr;
            s_acc_r <= s_acc;
            s_prv_r <= s_prv;
        end
    end
    assign      s_ok     = pmp_ok(s_a_r, s_acc_r, s_prv_r);
    wire        m_pmp_wait = (PMP_REGIONS != 0) & m_mem & ~m_pmp_v & ~m_pk;
    wire        m_pmp_bad  = (PMP_REGIONS != 0) & m_valid & ~m_exc & m_mem & m_xok
                           & ((m_pmp_v & ~m_pmp_r) | m_pkd);

    // ---- data memory ----------------------------------------------------
    // SC compares its physical address with the reservation, and spends
    // one clock in M doing it: the comparison is registered (`sc_hit`,
    // valid with `sc_chk`) rather than put between the translation and
    // the decision that M is done. Neither input changes while SC waits.
    wire sc_ok   = resv_v & (resv_addr == m_pa[63:3]);
    reg  sc_chk;
    reg  sc_hit;
    wire m_asks  = m_load | m_store | m_lr | (m_sc & sc_chk & sc_hit) | m_rmw;
    // A deferred instruction (debug entry / progbuf end) makes no access; it
    // re-runs from `dpc`, as an interrupt's instruction does. `dbg_defer`
    // is 0 when DEBUG = 0.
    assign m_req_raw = m_valid & ~m_trap & ~dbg_defer & m_asks & m_xok & ~m_pmp_wait;
    wire m_req   = m_req_raw & wk_idle;
    wire m_write = m_store | m_sc | (m_rmw & amo_ph);
    // M's own data transfer responded with a bus error: a load (5) or
    // store/AMO (7) access fault. Latched into `m_af` and taken next clock;
    // the transfer does not count as done (`m_done`, below), so the access
    // retires nothing and M does not advance.
    wire m_acc_err = m_req & cd_ready & cd_err;

    // AMO operands: a word is taken sign extended, which orders signed
    // and unsigned 32-bit values the same as their 64-bit extensions.
    wire [63:0] amo_b    = m_amo_w ? {{32{m_sdata[31]}}, m_sdata[31:0]} : m_sdata;
    reg  [63:0] amo_new;
    wire        amo_lt_s = ($signed(amo_q) < $signed(amo_b));
    wire        amo_lt_u = (amo_q < amo_b);
    always @(*) begin
        case (m_f5[4:2])
            3'b000:  amo_new = m_f5[0] ? amo_b : (amo_q + amo_b);   // AMOSWAP, AMOADD
            3'b001:  amo_new = amo_q ^ amo_b;
            3'b011:  amo_new = amo_q & amo_b;
            3'b010:  amo_new = amo_q | amo_b;
            3'b100:  amo_new = amo_lt_s ? amo_q : amo_b;            // AMOMIN
            3'b101:  amo_new = amo_lt_s ? amo_b : amo_q;            // AMOMAX
            3'b110:  amo_new = amo_lt_u ? amo_q : amo_b;            // AMOMINU
            default: amo_new = amo_lt_u ? amo_b : amo_q;            // AMOMAXU
        endcase
    end
    wire [63:0] m_wdata = m_rmw ? (m_amo_w ? {2{amo_new[31:0]}} : amo_new) : m_sdata;

    // ---- the page-table walker --------------------------------------------
    // One walk at a time, for M's data access or for the fetch, on the
    // data port. A walk for the fetch that a redirect overtakes runs to
    // its end (a request cannot be withdrawn) and its fault is dropped.
    reg         wk_busy;
    reg         wk_src_i;
    reg         wk_stale;
    reg         wk_wb;         // the Svadu A/D writeback phase
    reg [1:0]   wk_lvl;
    reg [26:0]  wk_vpn;
    reg [1:0]   wk_acc;
    reg [52:0]  wk_a;          // the PTE's physical doubleword address
    // The updated PTE and the leaf fields, latched when a writeback begins,
    // because `dmem_rdata` holds the write's response while it is in flight.
    reg [63:0]  wk_wr;
    reg [5:0]   wk_fperm;
    reg         wk_fnapot;

    assign wk_idle = ~wk_busy;
    assign wk_start_d = wk_idle & m_valid & ~m_trap & m_mem & ~m_xok;
    // A fetch walk does not start on a redirect from M: that may be a
    // flush or a `satp` write taking effect on this edge, and a walk begun
    // under the old translation would fill after it. A redirect from D (a
    // prediction) changes no translation, so a walk may start beside one,
    // stale from its first clock (`wk_stale`); waiting for D's decision,
    // which comes out of whether anything moves, put the whole pipeline's
    // stall logic in front of the walker's registers.
    wire   wk_start_i = wk_idle & ~wk_start_d & f_want & f_imiss & ~m_req_raw & ~m_redirect;
    wire   wk_start   = wk_start_d | wk_start_i;
    wire   st_canon   = wk_start_d ? m_canon : f_canon;
    wire [26:0] st_vpn = wk_start_d ? m_vpn_w : f_vpn;

    wire [63:0] pte      = cd_rdata;
    wire [5:0]  pte_perm = {pte[7:6], pte[4:1]};
    wire        pte_leaf = pte[1] | pte[3];
    // Svnapot: bit 63 (N) names a NAPOT leaf. The only ratified encoding
    // is 64 KiB — a level-0 leaf with ppn[3:0] (pte[13:10]) = 1000. Any
    // other N (a superpage, a pointer, or a different encoding) is a
    // reserved-bit fault. Svnapot has no `menvcfg` gate; it is always on.
    wire        pte_napot = pte[63] & pte_leaf & (wk_lvl == 2'd0) & (pte[13:10] == 4'b1000);
    // Svpbmt: PBMT (bits 62:61) is honoured in a leaf only when
    // menvcfg.PBMTE is set; 00 PMA, 01 NC, 10 IO — NC and IO are accepted
    // and behave as PMA on this cacheless in-order hart — and 11 is always
    // reserved. PBMT on a non-leaf, or with PBMTE clear, is reserved.
    wire        pte_pbmt_ok = (pte[62:61] == 2'b00)
                            | (menvcfg_pbmte & pte_leaf & (pte[62:61] != 2'b11));
    // Reserved: bits 60:54 always, PBMT (62:61) unless valid, and N (63)
    // unless it is a valid NAPOT leaf.
    wire        pte_bad  = ~pte[0] | (~pte[1] & pte[2]) | (pte[60:54] != 7'd0)
                         | ~pte_pbmt_ok | (pte[63] & ~pte_napot);
    wire        pte_mis  = (wk_lvl == 2'd2) ? (pte[27:10] != 18'd0)
                         : (wk_lvl == 2'd1) ? (pte[18:10] != 9'd0)
                         :                    1'b0;
    wire [1:0]  wk_prv   = wk_src_i ? priv : eff_prv;
    wire        leaf_ok  = ~pte_mis & pte_ok(pte_perm, wk_acc, wk_prv, mstatus_sum, mstatus_mxr);

    // Svadu: on a walk with menvcfg.ADUE, a leaf whose only obstacle is A
    // clear — or, for a store/SC/AMO, D clear — is updated instead of
    // faulting. The access must otherwise be permitted, checked with A
    // (and D for a store) forced set; a misaligned superpage still faults.
    // A fetch walk sets A too: with ADUE set the hart "behaves as though
    // the Svade extension were not implemented" (`menvcfg`, Priv), and
    // "updates of the A bit may be performed as a result of speculation"
    // (Sv32, A and D), so a walk for a fetch that never retires may set
    // it. Only D must be exact, and a fetch never sets D. *Until
    // 2026-12-11 a fetch walk was left to Svade here, on the reading that
    // every A/D update must be non-speculative; Spike faulted on the other
    // page of a straddling fetch where this core faulted on the first.*
    wire        wk_store     = (wk_acc == ACC_W);
    wire        adue         = (SVADU != 0) & menvcfg_adue;
    wire [5:0]  pte_perm_ad  = pte_perm | 6'b010000 | (wk_store ? 6'b100000 : 6'd0);
    wire        leaf_perm_ok = ~pte_mis & pte_ok(pte_perm_ad, wk_acc, wk_prv, mstatus_sum, mstatus_mxr);
    wire        wk_ad_miss   = ~pte_perm[4] | (wk_store & ~pte_perm[5]);
    wire        wk_update    = adue & leaf_perm_ok & wk_ad_miss;

    // A PTE read (or the A/D write) that responded without a bus error is a
    // step; one that bus-errored ends the walk in an access fault of the
    // walk's kind (cause 1 for a fetch, 5/7 for data), not a page fault.
    // `wk_rdy`: the walker's transfer completes — `cd_ready` while it asks,
    // which with PMP built is only once its registered check allows (below).
    wire        wk_rdy;
    wire        wk_rstep    = wk_busy & ~wk_wb & wk_rdy & ~cd_err;  // a PTE read succeeded
    wire        wk_rerr     = wk_busy & ~wk_wb & wk_rdy & cd_err;   // ... or bus-errored
    wire        wk_goodleaf = ~pte_bad & pte_leaf & leaf_ok;      // a leaf usable as is
    wire        wk_towb     = wk_rstep & ~pte_bad & pte_leaf & wk_update;  // a leaf to update
    // The read stops at a bad PTE, a leaf, or level 0 reached.
    wire        wk_rend     = wk_rstep & (pte_bad | pte_leaf | (wk_lvl == 2'd0));
    // It faults when the stop is neither a usable leaf nor one to update.
    wire        wk_rfault   = wk_rend & ~wk_goodleaf & ~wk_towb;
    wire        wk_wstep    = wk_wb & wk_rdy & ~cd_err;         // the A/D write succeeded
    wire        wk_werr     = wk_wb & wk_rdy & cd_err;          // ... or bus-errored
    // A TLB fill happens on a usable leaf read, or an A/D write completing;
    // never on a bus-errored response (the PTE on the bus is then garbage).
    wire        wk_fill     = (wk_rstep & wk_goodleaf) | wk_wstep;
    // A walk ends in a page fault now: an address that is not canonical (at
    // the start, with no read), or a read that is neither a usable leaf nor a
    // leaf the walker may update — an invalid or reserved PTE, a pointer at
    // level 0, a misaligned superpage, or a leaf whose permissions (or A/D,
    // without Svadu) forbid the access.
    wire        wk_fault  = (wk_start & ~st_canon) | wk_rfault;
    // PMP on the implicit PTE read (R) or A/D writeback (W): a denial ends
    // the walk in an access fault, before that transfer is issued. The
    // check is made on `wk_a` in the walker's own state and registered
    // (`wk_pr`), and is valid (`wk_pv`) from the second clock after `wk_a`
    // or the phase last changed (the matcher takes its address a clock
    // before it answers), while the privilege it was made at is still the
    // walk's and no PMP CSR has been written since: with PMP built each PTE
    // read and each A/D write waits two clocks before it is asked for. A
    // matcher in front of the data port's request was on the PMP build's
    // longest path. Once asked for, a transfer is held until it completes
    // (`wk_asked`), whatever happens to the check meanwhile: a request is
    // never withdrawn. With PMP_REGIONS = 0 all of this folds to one.
    reg         wk_ps, wk_pv, wk_pr, wk_asked;
    reg  [1:0]  wk_pprv;
    wire        wk_pok     = (PMP_REGIONS == 0) | wk_asked | (wk_pv & (wk_pprv == wk_prv));
    wire        wk_pmp_bad = wk_busy & wk_pok & ~((PMP_REGIONS == 0) | wk_asked | wk_pr);
    wire        wk_ask     = wk_busy & wk_pok & ~wk_pmp_bad;
    // (Without PMP the walker always asks while busy, and `cd_ready` is
    // used as it always was.)
    assign      wk_rdy     = (PMP_REGIONS == 0) ? cd_ready : (wk_ask & cd_ready);
    // ... or in an access fault, when an implicit PTE read or A/D write
    // bus-errored, or PMP denies it.
    wire        wk_afault = wk_rerr | wk_werr | wk_pmp_bad;
    wire        wk_src   = wk_busy ? wk_src_i : wk_start_i;
    assign wk_ifault_nr  = wk_fault  & wk_src & ~(wk_busy & wk_stale);
    assign wk_ifault     = wk_ifault_nr & ~redirect;
    assign wk_iafault_nr = wk_afault & wk_src & ~(wk_busy & wk_stale);
    assign wk_iafault    = wk_iafault_nr & ~redirect;
    wire        wk_dfault  = wk_fault  & ~wk_src;
    wire        wk_dafault = wk_afault & ~wk_src;

    // (The leaf a walk fills is not assembled here as the 4 KiB page of
    // the address walked: M reads it back out of the entry it was filled
    // into, `dt_sel`, where the buffer's `page` does that — a NAPOT leaf
    // taking its low four PPN bits from the address, not from the PTE's
    // encoding field, pte[13:10] = 1000.)

    wire [8:0]  wk_next_idx = (wk_lvl == 2'd2) ? wk_vpn[17:9] : wk_vpn[8:0];

    // The fields a fill carries: from the PTE just read, or — when a fill
    // follows an A/D writeback — from the values latched when it began. The
    // G bit is PTE bit 5, unchanged by an A/D update.
    wire        fill_napot  = wk_wb ? wk_fnapot : pte_napot;
    wire [43:0] fill_wppn   = wk_wb ? wk_wr[53:10] : pte[53:10];
    wire [5:0]  fill_wperm  = wk_wb ? wk_fperm : pte_perm;
    wire        fill_global = wk_wb ? wk_wr[5] : pte[5];

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            wk_busy   <= 1'b0;
            wk_src_i  <= 1'b0;
            wk_stale  <= 1'b0;
            wk_wb     <= 1'b0;
            wk_lvl    <= 2'd0;
            wk_vpn    <= 27'd0;
            wk_acc    <= 2'd0;
            wk_a      <= 53'd0;
            wk_wr     <= 64'd0;
            wk_fperm  <= 6'd0;
            wk_fnapot <= 1'b0;
        end else if (wk_busy) begin
            if (redirect & wk_src_i) wk_stale <= 1'b1;
            if (wk_pmp_bad) begin
                // PMP denied the PTE read or A/D write; the walk ends now,
                // with no transfer, and the access fault travels out.
                wk_busy <= 1'b0;
                wk_wb   <= 1'b0;
            end else if (wk_wb) begin
                // The A/D write is in flight; the walk ends when it lands.
                if (wk_rdy) begin
                    wk_busy <= 1'b0;
                    wk_wb   <= 1'b0;
                end
            end else if (wk_rdy) begin
                if (cd_err) begin
                    // A bus error on the PTE read ends the walk; the access
                    // fault travels as `wk_dafault` / `wk_iafault`.
                    wk_busy <= 1'b0;
                end else if (wk_rend) begin
                    if (wk_towb) begin
                        // Set A (and D for a store) and write the PTE back.
                        wk_wb     <= 1'b1;
                        wk_wr     <= pte | 64'h40 | (wk_store ? 64'h80 : 64'd0);
                        wk_fperm  <= pte_perm | 6'b010000 | (wk_store ? 6'b100000 : 6'd0);
                        wk_fnapot <= pte_napot;
                    end else begin
                        wk_busy <= 1'b0;
                    end
                end else begin
                    wk_lvl <= wk_lvl - 2'd1;
                    wk_a   <= {pte[53:10], wk_next_idx};
                end
            end
        end else if (wk_start & st_canon) begin
            wk_busy  <= 1'b1;
            wk_src_i <= ~wk_start_d;
            wk_stale <= ~wk_start_d & d_redirect_f & ~dbg_redirect;
            wk_wb    <= 1'b0;
            wk_lvl   <= 2'd2;
            wk_vpn   <= st_vpn;
            wk_acc   <= wk_start_d ? m_acc : ACC_X;
            wk_a     <= {satp_ppn, st_vpn[26:18]};
        end
    end

    // The walker's registered PMP check (above). Every completed transfer
    // ends the walk, steps it to the next level or starts the A/D write, so
    // after one the check is made again on the new `wk_a` and phase.
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            wk_ps    <= 1'b0;
            wk_pv    <= 1'b0;
            wk_pr    <= 1'b0;
            wk_pprv  <= 2'd0;
            wk_asked <= 1'b0;
        end else begin
            wk_asked <= wk_ask & ~wk_rdy;
            // The matcher takes `wk_a` while the walker is busy (`wk_ps`),
            // and answers in the next clock: valid when `wk_a` and the
            // phase have stayed across both edges.
            wk_ps   <= wk_busy & ~wk_rdy & ~pmp_we & ~pw_v;
            wk_pv   <= wk_ps & wk_busy & ~wk_rdy & ~pmp_we & ~pw_v;
            wk_pr   <= s_ok;
            wk_pprv <= s_prv_r;
        end
    end

    wire tlb_flush;
    assign itlb_moved = (wk_fill & wk_src_i) | tlb_flush;
    wire tlb_flush_all;

    rv64imac_tlb #(.BITS(TLB_BITS), .ASIDW(ASIDLEN)) u_itlb (
        .clk       (clk),
        .rst_n     (rst_n),
        .flush     (tlb_flush),
        .flush_all (tlb_flush_all),
        .fasid     (m_asid_val),
        .vpn       (f_vpn),
        .va        (27'd0),
        .vneg      (1'b0),
        .vc        (1'b0),
        .asid      (satp_asid),
        .asid_new  (satp_we),
        .hit       (it_hit),
        .ppn       (it_ppn),
        .perm      (it_perm),
        .sel       (),
        .rsel      ({TLB_N{1'b0}}),
        .rvpn      (27'd0),
        .rppn      (),
        .rperm     (),
        .eperm     (),
        .wslot     (),
        .we        (wk_fill & wk_src_i),
        .wvpn      (wk_vpn),
        .wlvl      (wk_lvl),
        .wnapot    (fill_napot),
        .wasid     (satp_asid),
        .wglobal   (fill_global),
        .wppn      (fill_wppn),
        .wperm     (fill_wperm)
    );

    // The data TLB is looked up on rs1 and the immediate rather than on
    // their sum (`SUMVPN`): `x_addr` is rs1 plus a 12-bit immediate sign-
    // extended, for every access (an AMO's is zero), so its bits 38:12 are
    // rs1's plus all ones or all zeros plus the carry out of the low
    // twelve (`x_c12`). The adder's carry chain was in front of the
    // comparison, the latest path of the feature builds after the PMP
    // work. (For an instruction that is not an access the lookup is of
    // something else, and nothing reads it: `dt_sel` is used only for an
    // access.)
    wire [12:0] x_lo12 = {1'b0, x_r1[11:0]} + {1'b0, x_imm64[11:0]};
    rv64imac_tlb #(.BITS(TLB_BITS), .ASIDW(ASIDLEN), .SUMVPN(1)) u_dtlb (
        .clk       (clk),
        .rst_n     (rst_n),
        .flush     (tlb_flush),
        .flush_all (tlb_flush_all),
        .fasid     (m_asid_val),
        .vpn       (x_addr[38:12]),
        .va        (x_r1[38:12]),
        .vneg      (x_imm[31]),
        .vc        (x_lo12[12]),
        .asid      (satp_asid),
        .asid_new  (satp_we),
        .hit       (),
        .ppn       (),
        .perm      (),
        .sel       (xt_sel),
        .rsel      (dt_sel),
        .rvpn      (m_vpn_w),
        .rppn      (dt_ppn),
        .rperm     (),
        .eperm     (dt_eperm),
        .wslot     (dt_wslot),
        .we        (wk_fill & ~wk_src_i),
        .wvpn      (wk_vpn),
        .wlvl      (wk_lvl),
        .wnapot    (fill_napot),
        .wasid     (satp_asid),
        .wglobal   (fill_global),
        .wppn      (fill_wppn),
        .wperm     (fill_wperm)
    );

    // ---- the data port: the walker's, or M's ---------------------------------
    // The core's own data port. When DCACHE = 0 it is the module's `dmem_*`
    // directly; when 1 the D-cache sits between the two (below).
    assign cd_addr  = wk_busy ? {8'd0, wk_a, 3'b000} : {m_pa[63:3], 3'b000};
    assign cd_req   = wk_ask | m_req;
    // The walker writes the updated PTE back during its Svadu A/D phase.
    assign cd_we    = wk_wb | (m_req & m_write);
    // The access's own byte lanes on reads as well as writes: a device
    // whose reads have side effects decodes them. A PTE access is all eight.
    assign cd_be    = wk_busy ? 8'hFF : m_be;
    assign cd_wdata = wk_wb ? wk_wr : (wk_busy ? 64'd0 : m_wdata);

    wire [2:0]  m_off   = m_result[2:0];
    wire [31:0] ld_word = m_off[2] ? cd_rdata[63:32] : cd_rdata[31:0];
    wire [15:0] ld_half = m_off[1] ? ld_word[31:16] : ld_word[15:0];
    wire [7:0]  ld_byte = m_off[0] ? ld_half[15:8]  : ld_half[7:0];
    reg  [63:0] ld_data;
    always @(*) begin
        if (m_amo) begin
            ld_data = m_amo_w ? {{32{ld_word[31]}}, ld_word} : cd_rdata;
        end else begin
            case (m_f3)
                3'b000:  ld_data = {{56{ld_byte[7]}}, ld_byte};
                3'b001:  ld_data = {{48{ld_half[15]}}, ld_half};
                3'b010:  ld_data = {{32{ld_word[31]}}, ld_word};
                3'b100:  ld_data = {56'd0, ld_byte};
                3'b101:  ld_data = {48'd0, ld_half};
                3'b110:  ld_data = {32'd0, ld_word};
                default: ld_data = cd_rdata;
            endcase
        end
    end

    // ---- completion -------------------------------------------------------
    // From `mip_i`: under Sstc its STIP is `stip_r`, so WFI wakes for the
    // timer in the clock the interrupt logic takes it, and the 64-bit
    // comparison is not in front of M's decision. And registered
    // (`wfi_wake`, from `wfi_wake_d`): the pending lines and the selection
    // through `mie` stood in front of whether M is done, and so of whether
    // anything moves, on the feature builds' latest paths. WFI wakes a
    // clock after an interrupt becomes pending rather than in that clock,
    // which the Privileged spec allows (WFI may complete at any time); the
    // instruction an interrupt is taken on is decided by `m_irq`, which
    // does not read this.
    wire wfi_wake_d = ((mip_i & mie_w[11:0]) != 12'd0);
    reg  wfi_wake;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) wfi_wake <= 1'b0;
        else        wfi_wake <= wfi_wake_d;
    end
    wire m_satp_w  = m_csr & csr_wr & m_csr_satp;
    // A satp write whose MODE or PPN changes is a remap and flushes both
    // TLBs; one that changes only the ASID needs no flush, since every
    // entry is tagged by the ASID it was filled under and a lookup filters
    // by the current one. (A write of a mode other than Bare or Sv39 has
    // no effect and so is not a remap.) The value written is `csr_wdata`
    // as it is when the CSR is satp, made here from `satp_w` itself rather
    // than through the selection of every CSR's value by address, which
    // put that selection in front of the flush.
    reg  [63:0] satp_wdata;
    always @(*) begin
        case (m_f3[1:0])
            2'b01:   satp_wdata = m_result;
            2'b10:   satp_wdata = satp_w | m_result;
            default: satp_wdata = satp_w & ~m_result;
        endcase
    end
    wire [3:0] satp_new_mode = satp_wdata[63:60];
    wire       satp_valid_w  = (satp_new_mode == 4'h8) | (satp_new_mode == 4'h0);
    wire       m_satp_remap  = m_satp_w & satp_valid_w
                             & (((satp_new_mode == 4'h8) != satp_sv39)
                              | (satp_wdata[43:0] != satp_ppn));
    // SFENCE.VMA, SINVAL.VMA and a write to satp wait for a walk under way
    // to end, so that nothing it finds is filled after a flush, and refetch
    // the pipeline; the flush itself is below. A write to a CSR the
    // interrupt masks are made from refetches the same way, so that the
    // next instruction meets the new masks (`irq_mask_m`).
    wire m_serial  = m_sfence | m_satp_w | (m_csr & csr_wr & m_csr_irq);
    // Whether M would be done if it did not trap (`m_ready`, with the bus
    // request as `m_req` would make it without its `~m_trap`), so that
    // the trap, which comes late, out of the interrupts and the CSR
    // checks, is one term at the end of what decides whether anything
    // moves rather than at the start of it.
    wire m_req_nt  = m_valid & ~dbg_defer & m_asks & m_xok & ~m_pmp_wait & wk_idle;
    wire m_ready   = m_mem ? (m_xok & ~m_pmp_wait & (~m_sc | sc_chk)
                              & (~m_asks | (m_req_nt & cd_ready & ~cd_err & (~m_rmw | amo_ph))))
                   : m_wfi ? wfi_wake
                   : m_serial ? wk_idle
                   :         1'b1;
    wire m_done    = m_valid & ~m_trap & m_ready;
    // A debug entry or program-buffer end suppresses the M instruction (it
    // retires nothing, takes no normal trap, and re-runs from `dpc` after
    // resume), exactly as an interrupt defers the instruction it is taken on.
    wire m_leave   = m_done | m_trap | dbg_defer;
    assign m_free  = ~m_valid | m_leave;
    // `m_free` where M does not trap: what X moves on, since a trap
    // flushes X anyway (`x_go` has `~m_flush`).
    assign m_free_nt = ~m_valid | m_ready;

    // X's operand choices for the next clock (at `x_z1_r`, above).
    wire [4:0] x_rs1_n = d_go ? d_rs1 : x_rs1;
    wire [4:0] x_rs2_n = d_go ? d_rs2 : x_rs2;
    // Not gated by `x_exc`, though M takes rd 0 for an exception: what
    // `x_fm` then forwards is read only while M holds that instruction
    // (`m_valid` at use), and it traps in its first clock there
    // (`m_xbad`), flushing X in the same clock, so no operand taken from
    // it is used. Gated, the misaligned-address check (out of X's adder)
    // stood in front of the register: the PMP build's latest path.
    wire       x_rd_ok = x_rd != 5'd0;
    wire       m_rd_ok = m_rd != 5'd0;
    wire       w_ld    = m_done & ~dbg_defer & m_rd_ok;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            x_z1_r  <= 1'b1;
            x_z2_r  <= 1'b1;
            x_fm1_r <= 1'b0;
            x_fm2_r <= 1'b0;
            x_fw1_r <= 1'b0;
            x_fw2_r <= 1'b0;
        end else begin
            x_z1_r  <= x_rs1_n == 5'd0;
            x_z2_r  <= x_rs2_n == 5'd0;
            x_fm1_r <= m_free ? (x_rd_ok & (x_rd == x_rs1_n)) : (m_rd_ok & (m_rd == x_rs1_n));
            x_fm2_r <= m_free ? (x_rd_ok & (x_rd == x_rs2_n)) : (m_rd_ok & (m_rd == x_rs2_n));
            x_fw1_r <= w_ld & (m_rd == x_rs1_n);
            x_fw2_r <= w_ld & (m_rd == x_rs2_n);
        end
    end

    wire m_do_mret   = m_done & m_mret & ~dbg_defer;
    wire m_do_sret   = m_done & m_sret & ~dbg_defer;
    wire m_do_fence  = m_done & (m_fencei | m_serial) & ~dbg_defer;
    wire m_do_br     = m_done & m_misp & ~dbg_defer;
    // A redirect into the page the fetch is in keeps the fetch's
    // registered translation (`ft_same`): one from D (a prediction), or
    // one from M to the next pc of a transfer X found mispredicted
    // (`m_npc`), which changes neither the privilege nor the translation.
    // Without this a translated loop paid a clock on every taken branch.
    // The whole address above the page offset is compared, so the
    // registered canonical check still holds. A debug event never keeps it.
    // D's target is not compared with `f_pc` itself, which would put the
    // decode, the target's adder and a 52-bit comparison in a row: it is
    // in `q_pc`'s page when the offset's upper bits are a sign extension
    // that the carry out of its low eleven cancels, and `q_pc` is in
    // `f_pc`'s page by a comparison of registers.
    wire [11:0] d_lo_sum  = {1'b0, q_pc[10:0]} + {1'b0, d_pimm[11:1]};
    wire        d_tgt_same = d_lo_sum[11] ? (&d_pimm[31:12]) : ~(|d_pimm[31:12]);
    wire        q_f_same   = (q_pc[62:11] == f_pc[62:11]);
    assign f_redir_same = dbg_redirect ? 1'b0
                        : m_redirect   ? (m_do_br & (m_npc[62:11] == f_pc[62:11]))
                        :                (d_tgt_same & q_f_same);
    // The flush: on SFENCE.VMA / SINVAL.VMA, or a satp remap. It flushes
    // everything on a satp remap or an SFENCE naming all address spaces
    // (rs2 = x0); otherwise only the named ASID and every global entry.
    assign tlb_flush     = m_done & (m_sfence | m_satp_remap) & ~dbg_defer;
    assign tlb_flush_all = m_satp_remap | (m_sfence & m_asid_all);
    // m_trap | m_do_mret | m_do_sret | m_do_fence | m_do_br, written with
    // `m_ready` so that `m_trap` is its last term (`m_done` is `m_ready`
    // without a trap, and a trap redirects anyway).
    wire   m_redir_nt = m_valid & m_ready & (m_mret | m_sret | m_fencei | m_serial | m_misp);
    assign m_redirect = ~dbg_defer & (m_trap | m_redir_nt);
    // `m_redirect | dbg_redirect`, without `m_redirect`'s `~dbg_defer`:
    // every deferral is a debug redirect too, so the union is the same,
    // and the debug entry's decision is not in front of M's.
    assign m_flush    = m_trap | m_redir_nt | dbg_redirect;
    assign m_target   = (m_trap & trap_s) ? {trap_base_s, 1'b0}
                      : m_trap    ? {trap_base_m, 1'b0}
                      : m_do_mret ? mepc_w[63:1]
                      : m_do_sret ? sepc_w[63:1]
                      :             m_npc;

    reg [63:0] m_wb;
    always @(*) begin
        if      (m_rmw)          m_wb = amo_q;
        else if (m_sc)           m_wb = {63'd0, ~sc_hit};
        else if (m_load | m_lr)  m_wb = ld_data;
        else if (m_csr)          m_wb = csr_rdata;
        else                     m_wb = m_result;
    end

    wire csr_we = m_done & m_csr & csr_wr & ~dbg_defer;
    assign satp_we = csr_we & m_csr_satp;
    // Any write to a PMP CSR (0x3A0..0x3BF; the illegal ones never get
    // here): the walker's registered check is not trusted after it (the
    // fetch's is dropped by the refetch the write makes).
    wire   pmp_we  = csr_we & ((m_csra[11:4] == 8'h3A) | (m_csra[11:4] == 8'h3B));
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            pw_v <= 1'b0;
            pw_a <= 5'd0;
            pw_d <= 64'd0;
        end else begin
            pw_v <= pmp_we & (PMP_REGIONS != 0);
            pw_a <= m_csra[4:0];
            pw_d <= csr_wdata;
        end
    end

    // The scanner that finds a data TLB entry's PMP decision (`dp_v`,
    // `dp_r`, `dp_w`, above, at `m_pk`) once a walk has filled it: one
    // region a clock, lowest first, until the first region that touches
    // the entry's physical range, which decides for all of it when it
    // covers all of it; none touching is the no-match decision, which
    // below M denies. It is `pmp_page`'s rule, for a range of 1, 16, 512
    // or 262 144 pages (a page, a Svnapot leaf, a megapage, a gigapage),
    // and like it "touches" may say yes where a region does not, which
    // only leaves the entry with no decision, never a wrong one. A region
    // a clock and not all at once, because a walk is rare and a third set
    // of sixteen comparators is not: until the scan ends the entry has no
    // decision and its accesses go to the shared matcher. Each `pmpaddr`
    // is compared with the range once, as region k's top, and that
    // comparison is kept (`ps_lt`, `ps_eq`, `ps_lz`) as region k+1's
    // bottom (region 0's is 0). A new data fill restarts the scan on the
    // entry it fills, and a PMP CSR write abandons it: whatever it had
    // found was found on the registers before the write. Each region is
    // read out of the sixteen into registers (`ps_ai`, `ps_mk`, `ps_cfg`,
    // region `ps_kr`, valid with `ps_fv`) a clock before it is compared,
    // the next read while one is compared: the selection among the sixteen
    // in front of the comparison was the PMP build's latest path.
    reg              ps_busy;
    reg  [3:0]       ps_k;      // the region read next
    reg  [3:0]       ps_kr;     // the region read, compared now
    reg              ps_fv;
    reg  [53:0]      ps_ai, ps_mk;
    reg  [7:0]       ps_cfg;
    reg  [43:0]      ps_pg;     // the range's first page
    reg  [17:0]      ps_gm;     // the page-number bits the range leaves free
    reg  [TLB_N-1:0] ps_slot;
    reg              ps_lt, ps_eq, ps_lz;
    wire             dt_fill = wk_fill & ~wk_src_i;
    wire [17:0]      fill_gm = (wk_lvl == 2'd2) ? 18'h3FFFF
                             : (wk_lvl == 2'd1) ? 18'h001FF
                             : fill_napot       ? 18'h0000F : 18'h00000;
    wire [3:0]       ps_kx   = (ps_k < PMP_REGIONS) ? ps_k : 4'd0;
    wire [43:0]      ps_gm44 = {26'd0, ps_gm};
    wire [43:0]      ps_hi   = ps_ai[53:10] & ~ps_gm44;
    wire             ps_lt_n = (ps_hi < ps_pg);
    wire             ps_eq_n = (ps_hi == ps_pg);
    wire             ps_lz_n = (ps_ai[9:0] == 10'd0) & ((ps_ai[27:10] & ps_gm) == 18'd0);
    reg              ps_touch, ps_whole;
    always @(*) begin
        case (ps_cfg[4:3])
            2'd0: begin                                         // OFF
                ps_touch = 1'b0;
                ps_whole = 1'b0;
            end
            2'd1: begin                                         // TOR
                ps_touch = (ps_lt | ps_eq) & ~ps_lt_n;
                ps_whole = (ps_lt | (ps_eq & ps_lz)) & ~ps_lt_n & ~ps_eq_n;
            end
            2'd2: begin                                         // NA4
                ps_touch = ps_eq_n;
                ps_whole = 1'b0;
            end
            default: begin                                      // NAPOT
                ps_touch = (((ps_ai[53:10] ^ ps_pg) & ~ps_mk[53:10] & ~ps_gm44) == 44'd0);
                ps_whole = ps_touch & (&ps_mk[9:0]) & ((ps_mk[27:10] & ps_gm) == ps_gm);
            end
        endcase
    end
    wire             ps_last = (ps_kr == PMP_REGIONS - 1);
    wire             ps_done = ps_busy & ps_fv & (ps_touch | ps_last);
    wire [TLB_N-1:0] ps_wr   = ps_done ? ps_slot : {TLB_N{1'b0}};
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ps_busy <= 1'b0;
            ps_k    <= 4'd0;
            ps_kr   <= 4'd0;
            ps_fv   <= 1'b0;
            ps_ai   <= 54'd0;
            ps_mk   <= 54'd0;
            ps_cfg  <= 8'd0;
            ps_pg   <= 44'd0;
            ps_gm   <= 18'd0;
            ps_slot <= {TLB_N{1'b0}};
            ps_lt   <= 1'b0;
            ps_eq   <= 1'b0;
            ps_lz   <= 1'b0;
            dp_v    <= {TLB_N{1'b0}};
            dp_r    <= {TLB_N{1'b0}};
            dp_w    <= {TLB_N{1'b0}};
        end else if (PMP_REGIONS != 0) begin
            if (dt_fill) begin
                ps_busy <= 1'b1;
                ps_k    <= 4'd0;
                ps_fv   <= 1'b0;
                ps_pg   <= fill_wppn & ~{26'd0, fill_gm};
                ps_gm   <= fill_gm;
                ps_slot <= dt_wslot;
                ps_lt   <= 1'b1;
                ps_eq   <= 1'b0;
                ps_lz   <= 1'b1;
            end else if (pmp_we | pw_v) begin
                ps_busy <= 1'b0;
            end else if (ps_busy) begin
                ps_ai  <= pmpaddr_r[ps_kx];
                ps_mk  <= pmpmask_r[ps_kx];
                ps_cfg <= pmpcfg_r[ps_kx];
                ps_kr  <= ps_k;
                ps_k   <= ps_k + 4'd1;
                ps_fv  <= 1'b1;
                if (ps_fv) begin
                    if (ps_touch | ps_last) ps_busy <= 1'b0;
                    ps_lt <= ps_lt_n;
                    ps_eq <= ps_eq_n;
                    ps_lz <= ps_lz_n;
                end
            end
            // The decision found, for the entry scanned (on the edge a
            // fill or a PMP write ends the scan too: it was found on the
            // registers as they were until this edge); but the entry a
            // fill writes has none, and after a PMP write no entry has.
            dp_v <= ((dp_v & ~ps_wr) | (ps_wr & {TLB_N{~ps_touch | ps_whole}}))
                  & ~(dt_fill ? dt_wslot : {TLB_N{1'b0}}) & {TLB_N{~pw_v}};
            dp_r <= (dp_r & ~ps_wr) | (ps_wr & {TLB_N{ps_touch & ps_cfg[0]}});
            dp_w <= (dp_w & ~ps_wr) | (ps_wr & {TLB_N{ps_touch & ps_cfg[1]}});
        end
    end
    // Zkr: the access to `seed` that retires — and only that one — consumes
    // the value it read. `csr_we` is M's commit of a CSR write: `m_done`
    // has no trap in it (an illegal access, an interrupt taken on the
    // instruction, a trigger), and `~dbg_defer` no debug entry; an
    // instruction flushed behind a redirect never reaches M at all. A legal
    // `seed` access always writes (`csr_wr`), since the form that does not
    // is illegal.
    assign seed_rd = csr_we & m_csr_seed;

    // ---- W and the trace --------------------------------------------------
    reg        w_valid;
    reg        w_trap;
    reg        w_trapped;
    reg [62:0] w_pc;
    reg        intr_next;

    assign dbg_pc     = {w_pc, 1'b0};
    assign dbg_retire = w_valid & ~w_trap;
    assign dbg_trap   = w_trapped;
    assign sleep      = m_valid & m_wfi & m_busy;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            m_valid  <= 1'b0;
            m_pc     <= 63'd0;
            m_npc    <= 63'd0;
            m_ir     <= 32'd0;
            m_c_r    <= 1'b0;
            m_rd     <= 5'd0;
            m_result <= 64'd0;
            m_sdata  <= 64'd0;
            m_be     <= 8'd0;
            m_exc    <= 1'b0;
            m_ecode  <= 4'd0;
            m_load   <= 1'b0;
            m_store  <= 1'b0;
            m_csr    <= 1'b0;
            m_priv   <= 1'b0;
            m_fencei <= 1'b0;
            m_amo_r  <= 1'b0;
            m_md     <= 1'b0;
            m_misp   <= 1'b0;
            m_asid_val <= {ASIDLEN{1'b0}};
            m_asid_all <= 1'b0;
            m_sys       <= 7'd0;
            m_csr_bad   <= 1'b0;
            m_xbad      <= 1'b0;
            m_ebk_dbg   <= 1'b0;
            m_csr_satp  <= 1'b0;
            m_csr_irq   <= 1'b0;
            m_csr_seed  <= 1'b0;
            m_canon_r   <= 1'b0;
            sc_chk   <= 1'b0;
            m_pmp_v  <= 1'b0;
            m_ps     <= 1'b0;
            m_pmp_r  <= 1'b0;
            sc_hit   <= 1'b0;
            dt_sel   <= {TLB_N{1'b0}};
            dt_okv   <= {TLB_N{1'b0}};
            dt_pmv   <= {TLB_N{1'b0}};
            dt_pmd   <= {TLB_N{1'b0}};
            m_tr_r   <= 1'b0;
            m_busy   <= 1'b0;
            m_pf     <= 1'b0;
            m_af     <= 1'b0;
            amo_ph   <= 1'b0;
            amo_q    <= 64'd0;

            w_valid   <= 1'b0;
            w_trap    <= 1'b0;
            w_trapped <= 1'b0;
            w_pc      <= 63'd0;
            w_rd      <= 5'd0;
            w_result  <= 64'd0;
            intr_next <= 1'b0;

            priv          <= PRV_M;
            mstatus_sie   <= 1'b0;
            mstatus_mie   <= 1'b0;
            mstatus_spie  <= 1'b0;
            mstatus_mpie  <= 1'b0;
            mstatus_spp   <= 1'b0;
            mstatus_mpp   <= PRV_M;
            mstatus_mprv  <= 1'b0;
            mstatus_sum   <= 1'b0;
            mstatus_mxr   <= 1'b0;
            mstatus_tvm   <= 1'b0;
            mstatus_tw    <= 1'b0;
            mstatus_tsr   <= 1'b0;
            mtvec_base    <= 62'd0;
            mtvec_vec     <= 1'b0;
            stvec_base    <= 62'd0;
            stvec_vec     <= 1'b0;
            medeleg_r     <= 16'd0;
            mideleg_ss    <= 1'b0;
            mideleg_st    <= 1'b0;
            mideleg_se    <= 1'b0;
            mcen          <= 3'd0;
            scen          <= 3'd0;
            mscratch_r    <= 64'd0;
            menvcfg_fiom  <= 1'b0;
            menvcfg_pbmte <= 1'b0;
            menvcfg_adue  <= 1'b0;
            menvcfg_stce  <= 1'b0;
            stimecmp_r    <= 64'd0;
            mseccfg_useed <= 1'b0;
            mseccfg_sseed <= 1'b0;
            seed_r        <= 32'd0;
            senvcfg_fiom  <= 1'b0;
            sscratch_r    <= 64'd0;
            mepc_r        <= 63'd0;
            sepc_r        <= 63'd0;
            mcause_int    <= 1'b0;
            mcause_code   <= 4'd0;
            scause_int    <= 1'b0;
            scause_code   <= 4'd0;
            mtval_r       <= 64'd0;
            stval_r       <= 64'd0;
            mie_ss        <= 1'b0;
            mie_ms        <= 1'b0;
            mie_st        <= 1'b0;
            mie_mt        <= 1'b0;
            mie_se        <= 1'b0;
            mie_me        <= 1'b0;
            mip_ss        <= 1'b0;
            mip_st        <= 1'b0;
            mip_se        <= 1'b0;
            satp_sv39     <= 1'b0;
            satp_ppn      <= 44'd0;
            satp_asid     <= {ASIDLEN{1'b0}};
            mcycle_r      <= 64'd0;
            minstret_r    <= 64'd0;
            resv_v        <= 1'b0;
            resv_addr     <= 61'd0;
            satp_moved    <= 1'b0;
        end else begin
            satp_moved <= satp_we;
            // -- the M register --
            if (m_free) begin
                m_valid <= x_go;
                m_busy  <= 1'b0;
                sc_chk  <= 1'b0;
                m_pmp_v <= 1'b0;
                m_ps    <= x_go & x_psel;
                m_pf    <= 1'b0;
                m_af    <= 1'b0;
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
                    m_md     <= x_md;
                    m_misp   <= x_misp;
                    m_asid_val <= x_r2[ASIDLEN-1:0];
                    m_asid_all <= (x_rs2 == 5'd0);
                    m_sys       <= x_sys;
                    m_csr_bad   <= x_csr_bad;
                    m_xbad      <= x_bad;
                    m_ebk_dbg   <= x_ebk_dbg;
                    m_csr_satp  <= x_csr_satp;
                    m_csr_irq   <= x_csr_irq;
                    m_csr_seed  <= x_csr_seed;
                    m_canon_r   <= x_canon;
                    dt_sel   <= xt_sel;
                    dt_okv   <= dt_ok_x;
                    dt_pmv   <= dt_pmv_x;
                    dt_pmd   <= dt_pmd_x;
                    m_tr_r   <= x_tr;
                end
            end else begin
                m_busy <= 1'b1;
                sc_chk <= m_xok;
                // The check, once made, holds while the access stays in M
                // (its address, kind and privilege do not change).
                // The matcher takes M's address in a clock the walker does
                // not hold it, unless it took it in X (`m_ps`), and answers
                // in the next.
                if (~m_pmp_v) begin
                    m_ps    <= m_psel & m_xok & ~wk_busy;
                    m_pmp_v <= m_ps;
                    m_pmp_r <= s_ok;
                end
                sc_hit <= sc_ok;
                if (wk_dfault)             m_pf <= 1'b1;
                // An access fault: this access's own bus error, or its
                // page-table walk's. Taken as cause 5/7 next clock.
                if (m_acc_err | wk_dafault) m_af <= 1'b1;
                // A data walk for this instruction filled the TLB: the
                // entry it filled is the translation now. (After an A/D
                // writeback the entry holds the updated leaf, A and D set.)
                if (wk_fill & ~wk_src_i) begin
                    dt_sel <= dt_wslot;
                    dt_okv <= {TLB_N{pte_ok(fill_wperm, m_acc, eff_prv, mstatus_sum, mstatus_mxr)}};
                    // ... and it has no PMP decision kept yet.
                    dt_pmv <= {TLB_N{1'b0}};
                    dt_pmd <= {TLB_N{1'b0}};
                end
                if (m_req & cd_ready & ~cd_err & m_rmw & ~amo_ph) begin
                    amo_ph <= 1'b1;
                    amo_q  <= ld_data;
                end
            end

            // -- W -- (a deferred debug instruction retires nothing and
            // takes no record; `dbg_defer` is 0 when DEBUG = 0.)
            w_valid   <= (m_done | m_exc_any) & ~dbg_defer;
            w_trap    <= m_exc_any & ~dbg_defer;
            w_trapped <= m_trap & ~dbg_defer;
            if (m_leave) w_pc <= m_pc;
            w_rd      <= (m_done & ~dbg_defer) ? m_rd : 5'd0;
            w_result  <= m_wb;
            if (dbg_defer)                ;
            else if (m_irq)               intr_next <= 1'b1;
            else if (m_done | m_exc_any)  intr_next <= m_exc_any;

            // -- counters -- (the cycle counter runs; instret counts only a
            // real retirement, never a deferred one)
            mcycle_r <= (csr_we & (m_csra == 12'hB00)) ? csr_wdata : mcycle_r + 64'd1;
            seed_r   <= (EXT_ZKR != 0) ? seed : 32'd0;
            if (csr_we & (m_csra == 12'hB02))   minstret_r <= csr_wdata;
            else if (m_done & ~dbg_defer)       minstret_r <= minstret_r + 64'd1;

            // -- the reservation -- (unchanged by a deferred instruction)
            if (dbg_defer) begin
                resv_v <= resv_v;
            end else if (m_trap | m_do_mret | m_do_sret | (m_done & m_sc)) begin
                resv_v <= 1'b0;
            end else if (m_done & m_lr) begin
                resv_v    <= 1'b1;
                resv_addr <= m_pa[63:3];
            end

            // -- CSR writes, then what a trap or xRET does to them --
            if (csr_we) begin
                case (m_csra)
                    12'h100: begin
                        mstatus_sie  <= csr_wdata[1];
                        mstatus_spie <= csr_wdata[5];
                        mstatus_spp  <= csr_wdata[8];
                        mstatus_sum  <= csr_wdata[18];
                        mstatus_mxr  <= csr_wdata[19];
                    end
                    12'h104: begin
                        if (mideleg_ss) mie_ss <= csr_wdata[1];
                        if (mideleg_st) mie_st <= csr_wdata[5];
                        if (mideleg_se) mie_se <= csr_wdata[9];
                    end
                    12'h105: begin
                        stvec_base <= csr_wdata[63:2];
                        stvec_vec  <= csr_wdata[0];
                    end
                    12'h106: scen <= csr_wdata[2:0];
                    12'h10A: senvcfg_fiom <= csr_wdata[0];
                    12'h140: sscratch_r <= csr_wdata;
                    12'h141: sepc_r <= csr_wdata[63:1];
                    12'h142: begin
                        scause_int  <= csr_wdata[63];
                        scause_code <= csr_wdata[3:0];
                    end
                    12'h143: stval_r <= csr_wdata;
                    12'h144: begin
                        if (mideleg_ss) mip_ss <= csr_wdata[1];
                    end
                    12'h180: begin
                        // MODE is Bare or Sv39; a write of another mode
                        // has no effect at all. ASID is kept in both.
                        if (csr_wdata[63:60] == 4'h8) begin
                            satp_sv39 <= 1'b1;
                            satp_ppn  <= csr_wdata[43:0];
                            satp_asid <= csr_wdata[44 +: ASIDLEN];
                        end else if (csr_wdata[63:60] == 4'h0) begin
                            satp_sv39 <= 1'b0;
                            satp_ppn  <= csr_wdata[43:0];
                            satp_asid <= csr_wdata[44 +: ASIDLEN];
                        end
                    end
                    12'h300: begin
                        mstatus_sie  <= csr_wdata[1];
                        mstatus_mie  <= csr_wdata[3];
                        mstatus_spie <= csr_wdata[5];
                        mstatus_mpie <= csr_wdata[7];
                        mstatus_spp  <= csr_wdata[8];
                        // MPP is WARL: M, S and U; 10 leaves it.
                        if (csr_wdata[12:11] != 2'b10) mstatus_mpp <= csr_wdata[12:11];
                        mstatus_mprv <= csr_wdata[17];
                        mstatus_sum  <= csr_wdata[18];
                        mstatus_mxr  <= csr_wdata[19];
                        mstatus_tvm  <= csr_wdata[20];
                        mstatus_tw   <= csr_wdata[21];
                        mstatus_tsr  <= csr_wdata[22];
                    end
                    12'h302: medeleg_r <= csr_wdata[15:0] & MEDELEG_MASK;
                    12'h303: begin
                        mideleg_ss <= csr_wdata[1];
                        mideleg_st <= csr_wdata[5];
                        mideleg_se <= csr_wdata[9];
                    end
                    12'h304: begin
                        mie_ss <= csr_wdata[1];
                        mie_ms <= csr_wdata[3];
                        mie_st <= csr_wdata[5];
                        mie_mt <= csr_wdata[7];
                        mie_se <= csr_wdata[9];
                        mie_me <= csr_wdata[11];
                    end
                    12'h305: begin
                        mtvec_base <= csr_wdata[63:2];
                        mtvec_vec  <= csr_wdata[0];
                    end
                    12'h306: mcen <= csr_wdata[2:0];
                    12'h30A: begin
                        menvcfg_fiom  <= csr_wdata[0];
                        menvcfg_pbmte <= csr_wdata[62];
                        menvcfg_adue  <= (SVADU != 0) & csr_wdata[61];
                        menvcfg_stce  <= (EXT_SSTC != 0) & csr_wdata[63];
                    end
                    12'h14D: if (EXT_SSTC != 0) stimecmp_r <= csr_wdata;
                    12'h747: begin
                        mseccfg_useed <= (EXT_ZKR != 0) & csr_wdata[8];
                        mseccfg_sseed <= (EXT_ZKR != 0) & csr_wdata[9];
                    end
                    // 12'h015, `seed`: the write value is ignored (Zkr).
                    12'h340: mscratch_r <= csr_wdata;
                    12'h341: mepc_r <= csr_wdata[63:1];
                    12'h342: begin
                        mcause_int  <= csr_wdata[63];
                        mcause_code <= csr_wdata[3:0];
                    end
                    12'h343: mtval_r <= csr_wdata;
                    12'h344: begin
                        mip_ss <= csr_wdata[1];
                        // With Sstc driving STIP it is read-only; the write
                        // does not reach the software bit.
                        if (~sstc_on) mip_st <= csr_wdata[5];
                        mip_se <= csr_wdata[9];
                    end
                    default: mtval_r <= mtval_r;
                endcase
            end

            // An abstract Access Register write to a shared plain-register
            // CSR (DEBUG only; the debug-only CSRs are written in the DEBUG
            // generate). Reached only while halted, so it never races a
            // committing CSR instruction. 0 / dead when DEBUG = 0.
            if (dbg_scsr_we) begin
                case (dbg_scsr_addr)
                    12'h340: mscratch_r <= dbg_scsr_wval;
                    12'h140: sscratch_r <= dbg_scsr_wval;
                    12'h341: mepc_r     <= dbg_scsr_wval[63:1];
                    12'h141: sepc_r     <= dbg_scsr_wval[63:1];
                    12'h343: mtval_r    <= dbg_scsr_wval;
                    12'h143: stval_r    <= dbg_scsr_wval;
                    12'h342: begin mcause_int  <= dbg_scsr_wval[63]; mcause_code <= dbg_scsr_wval[3:0]; end
                    12'h142: begin scause_int  <= dbg_scsr_wval[63]; scause_code <= dbg_scsr_wval[3:0]; end
                    12'h305: begin mtvec_base  <= dbg_scsr_wval[63:2]; mtvec_vec <= dbg_scsr_wval[0]; end
                    12'h105: begin stvec_base  <= dbg_scsr_wval[63:2]; stvec_vec <= dbg_scsr_wval[0]; end
                    default: ;
                endcase
            end

            // A debug entry leaves the architectural CSRs and privilege
            // alone (dpc / dcsr are written in the DEBUG generate); a resume
            // (dret) restores the privilege dcsr.prv saved at entry. Both are
            // 0 when DEBUG = 0, so the trap / xRET chain below is unchanged.
            if (dbg_defer) begin
                priv <= priv;
            end else if (dbg_do_resume) begin
                priv <= dbg_resume_prv;
            end else if (m_trap) begin
                if (trap_s) begin
                    sepc_r       <= m_pc;
                    scause_int   <= m_irq;
                    scause_code  <= trap_code;
                    stval_r      <= m_irq ? 64'd0 : exc_tval;
                    mstatus_spie <= mstatus_sie;
                    mstatus_sie  <= 1'b0;
                    mstatus_spp  <= priv[0];
                    priv         <= PRV_S;
                end else begin
                    mepc_r       <= m_pc;
                    mcause_int   <= m_irq;
                    mcause_code  <= trap_code;
                    mtval_r      <= m_irq ? 64'd0 : exc_tval;
                    mstatus_mpie <= mstatus_mie;
                    mstatus_mie  <= 1'b0;
                    mstatus_mpp  <= priv;
                    priv         <= PRV_M;
                end
            end else if (m_do_mret) begin
                mstatus_mie  <= mstatus_mpie;
                mstatus_mpie <= 1'b1;
                priv         <= mstatus_mpp;
                mstatus_mpp  <= PRV_U;
                if (mstatus_mpp != PRV_M) mstatus_mprv <= 1'b0;
            end else if (m_do_sret) begin
                mstatus_sie  <= mstatus_spie;
                mstatus_spie <= 1'b1;
                priv         <= mstatus_spp ? PRV_S : PRV_U;
                mstatus_spp  <= 1'b0;
                mstatus_mprv <= 1'b0;
            end
        end
    end

    // -----------------------------------------------------------------
    // PMP registers. Each region is one flip-flop set, written from a
    // pmpcfg / pmpaddr CSR write unless locked, a clock after the write
    // commits (`pw_v`, `pw_a`, `pw_d`): the commit is late in its clock and
    // reached every one of the regions' enables. Nothing sees the lag,
    // because a PMP write refetches (`x_csr_irq`): the next instruction
    // reaches M clocks later, and the registered checks made in the two
    // clocks are dropped (`pmp_we`, `pw_v`). A locked region (L=1)
    // ignores writes to its cfg and its addr, and the entry below a locked
    // TOR region ignores addr writes too (the TOR bound is shared). cfg's
    // reserved bits 6:5 are held zero. With PMP_REGIONS = 0 this generate is
    // empty and the arrays are optimized away, so the core is unchanged.
    // -----------------------------------------------------------------
    generate
        genvar gpr;
        for (gpr = 0; gpr < PMP_REGIONS; gpr = gpr + 1) begin : g_pmpw
            // The successor's index, clamped so the last region never reads
            // past the array (its `has_succ` is then 0 regardless).
            localparam NEXT = (gpr + 1 < PMP_REGIONS) ? gpr + 1 : gpr;
            wire has_succ = (gpr + 1 < PMP_REGIONS);
            wire sel_cfg  = pw_v & ~pw_a[4] & (pw_a[3:0] == ((gpr < 8) ? 4'd0 : 4'd2));
            wire sel_addr = pw_v & pw_a[4] & (pw_a[3:0] == gpr);
            wire locked   = pmpcfg_r[gpr][7];
            wire succ_tor = has_succ & pmpcfg_r[NEXT][7]
                          & (pmpcfg_r[NEXT][4:3] == 2'd1);
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    pmpcfg_r[gpr]  <= 8'd0;
                    pmpaddr_r[gpr] <= 54'd0;
                    pmpmask_r[gpr] <= 54'd1;
                end else begin
                    if (sel_cfg & ~locked)
                        pmpcfg_r[gpr] <= pw_d[(gpr % 8) * 8 +: 8] & 8'h9F;
                    if (sel_addr & ~locked & ~succ_tor) begin
                        pmpaddr_r[gpr] <= pw_d[53:0];
                        pmpmask_r[gpr] <= pw_d[53:0] ^ (pw_d[53:0] + 54'd1);
                    end
                end
            end
        end
    endgenerate

    // -----------------------------------------------------------------
    // Triggers (Sdtrig). Each is a type-2 `mcontrol`: an exact match
    // (maskmax 0) on the execute address, the load/store virtual address,
    // or — with `select` set — a 64-bit store data value. `tdata1` reads
    // back canonical (type 2; timing, chain, hit and maskmax read 0); its
    // `dmode` is writable only from debug mode, and `action` may be 1
    // (enter debug) only when `dmode` is set, else it is forced to 0 (fire
    // a breakpoint exception). The matcher runs in M on the committing
    // instruction, before the access; a hit is taken as cause 3 (or debug
    // entry). With TRIGGERS = 0 this generate is empty and nothing is
    // driven but the inert constants, so the core is bit-identical.
    // -----------------------------------------------------------------
    generate
        if (TRIGGERS > 0) begin : g_trig
            reg [TSELW-1:0] tsel_r;
            reg [63:0]      tdata1_r [0:TRIGGERS-1];
            reg [63:0]      tdata2_r [0:TRIGGERS-1];

            assign trig_tsel = tsel_r;

            // tselect, a single register. A write of an index past the last
            // trigger is held as written (WARL); the readback mux then falls
            // back to a disabled type-2 word.
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n)
                    tsel_r <= {TSELW{1'b0}};
                else if (csr_we & (m_csra == 12'h7A0))
                    tsel_r <= csr_wdata[TSELW-1:0];
            end

            // The selected trigger's tdata1 / tdata2, by a constant-index
            // mux (the loop unrolls), so no variable unpacked-array read.
            reg [63:0] t1sel, t2sel;
            integer ri;
            always @(*) begin
                t1sel = {4'd2, 60'd0};
                t2sel = 64'd0;
                for (ri = 0; ri < TRIGGERS; ri = ri + 1)
                    if (tsel_r == ri[TSELW-1:0]) begin
                        t1sel = tdata1_r[ri];
                        t2sel = tdata2_r[ri];
                    end
            end
            assign trig_t1_rd = t1sel;
            assign trig_t2_rd = t2sel;

            // Per-trigger state and its WARL write.
            genvar gt;
            for (gt = 0; gt < TRIGGERS; gt = gt + 1) begin : g_tdata
                wire sel  = (tsel_r == gt[TSELW-1:0]);
                wire wr1  = csr_we & sel & (m_csra == 12'h7A1);
                wire wr2  = csr_we & sel & (m_csra == 12'h7A2);
                // dmode is writable only from debug mode (and only with
                // DEBUG built); action 1 (enter debug) needs dmode set.
                wire dmode_in = (DEBUG != 0) & dbg_mode & csr_wdata[59];
                wire [3:0] act_in = (dmode_in & (csr_wdata[15:12] == 4'd1)) ? 4'd1 : 4'd0;
                wire [63:0] t1_new = {4'd2,              // type (63:60)
                                      dmode_in,          // dmode (59)
                                      6'd0,              // maskmax (58:53)
                                      32'd0,             // reserved (52:21)
                                      1'b0,              // hit (20)
                                      csr_wdata[19],     // select (19)
                                      1'b0,              // timing (18)
                                      csr_wdata[17:16],  // sizelo (17:16)
                                      act_in,            // action (15:12)
                                      1'b0,              // chain (11)
                                      csr_wdata[10:7],   // match (10:7)
                                      csr_wdata[6],      // m (6)
                                      1'b0,              // reserved (5)
                                      csr_wdata[4],      // s (4)
                                      csr_wdata[3],      // u (3)
                                      csr_wdata[2],      // execute (2)
                                      csr_wdata[1],      // store (1)
                                      csr_wdata[0]};     // load (0)
                always @(posedge clk or negedge rst_n) begin
                    if (!rst_n) begin
                        tdata1_r[gt] <= {4'd2, 60'd0};
                        tdata2_r[gt] <= 64'd0;
                    end else begin
                        if (wr1) tdata1_r[gt] <= t1_new;
                        if (wr2) tdata2_r[gt] <= csr_wdata;
                    end
                end
            end

            // The matcher, over the instruction in X, registered into M with
            // it (`bp_q`, `dbg_q`, `tv_q`) and taken there: matched in M, the
            // 64-bit comparisons stood in front of the decision that M traps.
            // Nothing it reads changes between the two: the privilege and
            // MPRV / MPP only by a trap, an xRET or a write to `mstatus` /
            // `sstatus`, and `tselect` / `tdata1` / `tdata2` only by a CSR
            // write, all of which refetch X; the address is `x_addr` (what
            // `m_result` will be for an access), the pc and the store data
            // and lanes are what M will hold.
            wire trg_is_load  = x_load | x_amo_lr;
            wire trg_is_store = x_store | (x_amo & ~x_amo_lr);
            reg bp_f, dbg_f, found;
            reg [63:0] tvv;
            reg [63:0] t1;
            reg pmE, pmD, hit_e, hit_la, hit_sa, hit_sd, any_h, this_dbg;
            reg [63:0] this_tv;
            integer mi;
            always @(*) begin
                bp_f = 1'b0; dbg_f = 1'b0; found = 1'b0; tvv = 64'd0;
                for (mi = 0; mi < TRIGGERS; mi = mi + 1) begin
                    t1  = tdata1_r[mi];
                    pmE = (priv == PRV_M)    ? t1[6]
                        : (priv == PRV_S)    ? t1[4]
                        :                      t1[3];
                    pmD = (eff_prv == PRV_M) ? t1[6]
                        : (eff_prv == PRV_S) ? t1[4]
                        :                      t1[3];
                    // Only exact match (t1[10:7] == 0) is supported.
                    hit_e  = t1[2] & (t1[10:7] == 4'd0) & ~t1[19] & pmE
                           & (tdata2_r[mi] == {x_pc, 1'b0});
                    // `x_addr` is rs1 plus the immediate; its comparison
                    // is made on the two addends (`sum_eq`), without the
                    // adder's carry chain in front of it.
                    hit_la = t1[0] & trg_is_load  & (t1[10:7] == 4'd0) & ~t1[19] & pmD
                           & sum_eq(x_r1, x_imm64, tdata2_r[mi]);
                    hit_sa = t1[1] & trg_is_store & (t1[10:7] == 4'd0) & ~t1[19] & pmD
                           & sum_eq(x_r1, x_imm64, tdata2_r[mi]);
                    // Data match (select = 1): a 64-bit store only.
                    hit_sd = t1[1] & trg_is_store & (t1[10:7] == 4'd0) & t1[19] & pmD
                           & (x_be == 8'hFF) & (tdata2_r[mi] == x_sdata);
                    any_h    = hit_e | hit_la | hit_sa | hit_sd;
                    this_tv  = hit_e ? {x_pc, 1'b0} : x_addr;
                    this_dbg = (t1[15:12] == 4'd1);
                    if (any_h & ~found) begin
                        found = 1'b1;
                        tvv   = this_tv;
                        if (this_dbg) dbg_f = 1'b1; else bp_f = 1'b1;
                    end
                end
            end

            reg        bp_q, dbg_q;
            reg [63:0] tv_q;
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    bp_q  <= 1'b0;
                    dbg_q <= 1'b0;
                    tv_q  <= 64'd0;
                end else if (m_free & x_go) begin
                    bp_q  <= bp_f;
                    dbg_q <= dbg_f;
                    tv_q  <= tvv;
                end
            end

            assign trig_bp    = m_valid & ~m_irq & bp_q;
            assign trig_dbg   = (DEBUG != 0) & m_valid & ~m_irq & dbg_q;
            assign trig_bp_q  = bp_q;
            assign trig_dbg_q = (DEBUG != 0) & dbg_q;
            assign trig_tval  = tv_q;
        end else begin : g_no_trig
            assign trig_tsel  = {TSELW{1'b0}};
            assign trig_t1_rd = 64'd0;
            assign trig_t2_rd = 64'd0;
            assign trig_bp    = 1'b0;
            assign trig_dbg   = 1'b0;
            assign trig_bp_q  = 1'b0;
            assign trig_dbg_q = 1'b0;
            assign trig_tval  = 64'd0;
        end
    endgenerate

    // -----------------------------------------------------------------
    // The hart side of the External Debug Module, and the DM itself. With
    // DEBUG = 0 the generate is the else branch: the DMI ports are inert,
    // every dbg_* control is 0, and the hooks above all fold away, so the
    // core is bit-identical. With DEBUG = 1 the DM (`rv64imac_debug`) is
    // instantiated, its DMI side reaches the top ports, and its hart-facing
    // side drives debug mode, the abstract register access and program-
    // buffer execution below.
    // -----------------------------------------------------------------
    generate
        if (DEBUG != 0) begin : g_debug
            localparam [63:0] PB_BASE = 64'h0000_0000_0000_0800;

            // Debug-mode state.
            reg        dmode_r;      // in debug mode (parked or executing progbuf)
            reg        dexec_r;      // executing the program buffer
            reg [62:0] dpc_q;        // dpc[63:1]
            reg [2:0]  dcause_q;     // dcsr.cause
            reg        ebreakm_q, ebreaks_q, ebreaku_q, step_q;
            reg [1:0]  dprv_q;       // dcsr.prv (the privilege at entry)
            reg [63:0] dscr0_q, dscr1_q;   // dscratch0 / dscratch1
            reg        areg_phase;   // the ready cycle of an abstract access

            // DM hart-facing wires.
            wire        dm_halt_req, dm_resume_req, dm_haltonreset, dm_ndmreset, dm_hartreset;
            wire        dm_areg_valid, dm_areg_write;
            wire [15:0] dm_areg_regno;
            wire [2:0]  dm_areg_size;
            wire [63:0] dm_areg_wdata;
            wire        dm_exec_valid;
            wire [255:0] dm_progbuf;
            wire [63:0]  dm_data_rd;

            // dcsr (32 bits on RV64): xdebugver 4 (0.13.2), the three ebreak
            // bits, step, cause and prv; timing, chain, hit and the rest read 0.
            wire [31:0] dcsr_val = {4'd4, 12'd0, ebreakm_q, 1'b0, ebreaks_q, ebreaku_q,
                                    3'd0, dcause_q, 3'd0, step_q, dprv_q};
            assign dbg_mode = dmode_r;
            assign dcsr_rd  = {32'd0, dcsr_val};
            assign dpc_r    = dpc_q;
            assign dbg_exec = dexec_r;
            assign dbg_park = dmode_r & ~dexec_r;
            assign dbg_resume_prv = dprv_q;

            // An EBREAK selects debug entry when dcsr enables it for the
            // current privilege: decided in X (`x_ebk_dbg`, from this) and
            // registered into M (`m_ebk_dbg`), since neither changes in
            // between (dcsr is written only in debug mode, which is entered
            // and left only by a redirect; the privilege, above).
            assign dbg_ebk_en = ((priv == PRV_M) & ebreakm_q) | ((priv == PRV_S) & ebreaks_q)
                              | ((priv == PRV_U) & ebreaku_q);

            // Entry: a level halt request (or resethaltreq), a selected
            // EBREAK, or a trigger whose action is 1, taken at a clean commit
            // boundary (as an interrupt is) so the instruction re-runs from dpc.
            wire halt_now  = dm_halt_req | dm_haltonreset;
            // `trig_dbg` is `dbg_q` where no interrupt is taken, and here,
            // where M's instruction is valid and fresh and the hart is not in
            // debug mode, `m_irq` is `irq_any` (written so, so that the
            // interrupt's gating is not in front of the entry twice).
            wire enter_dbg = m_valid & ~dmode_r & ~m_busy & ~m_md
                           & (halt_now | dbg_ebreak_sel | (trig_dbg_q & ~irq_any));

            // Program-buffer execution ends on an EBREAK (success) or any
            // exception (failure); both return to the park.
            wire pb_ebreak = dexec_r & m_valid & m_ebreak & ~m_busy;
            // `m_exc_any` without its `~m_irq`: in debug mode no interrupt
            // is taken, and `dexec_r` is set only in debug mode.
            wire pb_fault  = dexec_r & m_exc_nt;
            wire pb_start  = dmode_r & ~dexec_r & dm_exec_valid;

            assign dbg_defer     = enter_dbg | pb_ebreak | pb_fault;
            assign dbg_do_resume = dmode_r & ~dexec_r & dm_resume_req;
            assign dbg_redirect  = enter_dbg | pb_ebreak | pb_fault | pb_start | dbg_do_resume;
            assign dbg_target    = dbg_do_resume ? dpc_q
                                 : pb_start      ? PB_BASE[63:1]
                                 :                 dpc_q;   // park (fetch is gated)

            // The program-buffer doubleword for the current fetch address.
            wire [63:0] pb_off = {f_word, 3'b000} - PB_BASE;
            wire [255:0] pb_sh = dm_progbuf >> (pb_off[7:0] << 3);
            assign dbg_pb_rdata = pb_sh[63:0];

            // ---- abstract Access Register servicing ----
            wire        areg_is_gpr = (dm_areg_regno >= 16'h1000) & (dm_areg_regno <= 16'h101F);
            wire        areg_is_csr = (dm_areg_regno <= 16'h0FFF);
            wire [11:0] areg_csr    = dm_areg_regno[11:0];
            wire [63:0] areg_wval   = (dm_areg_size == 3'd3) ? dm_areg_wdata
                                                             : {32'd0, dm_areg_wdata[31:0]};

            reg  [63:0] csr_read;
            reg         csr_rd_known;
            always @(*) begin
                csr_rd_known = 1'b1;
                case (areg_csr)
                    12'h7B0: csr_read = {32'd0, dcsr_val};
                    12'h7B1: csr_read = {dpc_q, 1'b0};
                    12'h7B2: csr_read = dscr0_q;
                    12'h7B3: csr_read = dscr1_q;
                    12'h340: csr_read = mscratch_r;
                    12'h140: csr_read = sscratch_r;
                    12'h341: csr_read = mepc_w;
                    12'h141: csr_read = sepc_w;
                    12'h343: csr_read = mtval_r;
                    12'h143: csr_read = stval_r;
                    12'h342: csr_read = mcause_w;
                    12'h142: csr_read = scause_w;
                    12'h305: csr_read = {mtvec_base, 1'b0, mtvec_vec};
                    12'h105: csr_read = {stvec_base, 1'b0, stvec_vec};
                    12'h300: csr_read = mstatus_w;
                    12'h301: csr_read = MISA;
                    12'hF14: csr_read = 64'd0;
                    default: begin csr_read = 64'd0; csr_rd_known = 1'b0; end
                endcase
            end
            // Which CSRs an abstract write reaches: the debug-only ones here,
            // and the shared plain-register ones through `dbg_scsr_we`. Others
            // are read-only via abstract access (a debugger writes them with
            // the program buffer), and a write to them raises an exception.
            wire csr_dbg_wr = (areg_csr == 12'h7B0) | (areg_csr == 12'h7B1)
                            | (areg_csr == 12'h7B2) | (areg_csr == 12'h7B3);
            wire csr_shr_wr = (areg_csr == 12'h340) | (areg_csr == 12'h140)
                            | (areg_csr == 12'h341) | (areg_csr == 12'h141)
                            | (areg_csr == 12'h343) | (areg_csr == 12'h143)
                            | (areg_csr == 12'h342) | (areg_csr == 12'h142)
                            | (areg_csr == 12'h305) | (areg_csr == 12'h105);
            wire areg_illegal = ~areg_is_gpr
                & (~areg_is_csr
                 | (dm_areg_write ? ~(csr_dbg_wr | csr_shr_wr) : ~csr_rd_known));

            assign dbg_gpr_idx  = areg_is_gpr ? dm_areg_regno[4:0] : 5'd0;
            // Read in the clock the request is seen, answered in the next.
            assign dbg_gpr_rd   = dmode_r & ~dexec_r & dm_areg_valid & ~areg_phase & areg_is_gpr;
            assign dbg_gpr_we   = areg_phase & areg_is_gpr & dm_areg_write;
            assign dbg_gpr_wval = areg_wval;
            assign dbg_scsr_we   = areg_phase & areg_is_csr & dm_areg_write
                                 & csr_shr_wr & ~areg_illegal;
            assign dbg_scsr_addr = areg_csr;
            assign dbg_scsr_wval = areg_wval;

            // ---- hart-facing responses to the DM ----
            wire dm_hart_halted  = dmode_r;
            wire dm_hart_running = ~dmode_r;
            wire dm_resume_ack   = dbg_do_resume;
            wire dm_areg_ready   = areg_phase;
            wire [63:0] dm_areg_rdata = areg_is_gpr ? dbg_gpr_rdata : csr_read;
            wire dm_areg_except  = areg_phase & areg_illegal;
            wire dm_exec_ready   = pb_ebreak;
            wire dm_exec_except  = pb_fault;

            rv64imac_debug #(
                .DATACOUNT   (2),
                .PROGBUFSIZE (8)
            ) u_dm (
                .clk            (clk),
                .rst_n          (rst_n),
                .dmi_req_valid  (dmi_req_valid),
                .dmi_req_ready  (dmi_req_ready),
                .dmi_req_addr   (dmi_req_addr),
                .dmi_req_op     (dmi_req_op),
                .dmi_req_data   (dmi_req_data),
                .dmi_resp_valid (dmi_resp_valid),
                .dmi_resp_ready (dmi_resp_ready),
                .dmi_resp_data  (dmi_resp_data),
                .dmi_resp_op    (dmi_resp_op),
                .halt_req       (dm_halt_req),
                .resume_req     (dm_resume_req),
                .haltonreset    (dm_haltonreset),
                .ndmreset       (dm_ndmreset),
                .hartreset      (dm_hartreset),
                .hart_halted    (dm_hart_halted),
                .hart_running   (dm_hart_running),
                .resume_ack     (dm_resume_ack),
                .hart_havereset (1'b0),
                .areg_valid     (dm_areg_valid),
                .areg_write     (dm_areg_write),
                .areg_regno     (dm_areg_regno),
                .areg_size      (dm_areg_size),
                .areg_wdata     (dm_areg_wdata),
                .areg_ready     (dm_areg_ready),
                .areg_rdata     (dm_areg_rdata),
                .areg_except    (dm_areg_except),
                .exec_valid     (dm_exec_valid),
                .exec_ready     (dm_exec_ready),
                .exec_except    (dm_exec_except),
                .progbuf_flat   (dm_progbuf),
                .data_rd_flat   (dm_data_rd),
                .data_we_hart   (2'b0),
                .data_wr_hart   (64'd0)
            );

            // ---- debug state updates ----
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    dmode_r    <= 1'b0;
                    dexec_r    <= 1'b0;
                    dpc_q      <= 63'd0;
                    dcause_q   <= 3'd0;
                    ebreakm_q  <= 1'b0;
                    ebreaks_q  <= 1'b0;
                    ebreaku_q  <= 1'b0;
                    step_q     <= 1'b0;
                    dprv_q     <= PRV_M;
                    dscr0_q    <= 64'd0;
                    dscr1_q    <= 64'd0;
                    areg_phase <= 1'b0;
                end else begin
                    // The abstract-access ready pulse: a cycle after the DM
                    // asserts areg_valid while halted.
                    if (dmode_r & dm_areg_valid & ~areg_phase)
                        areg_phase <= 1'b1;
                    else if (areg_phase)
                        areg_phase <= 1'b0;

                    // Debug-only CSR writes through the abstract interface.
                    if (areg_phase & areg_is_csr & dm_areg_write & csr_dbg_wr) begin
                        case (areg_csr)
                            12'h7B0: begin
                                ebreakm_q <= areg_wval[15];
                                ebreaks_q <= areg_wval[13];
                                ebreaku_q <= areg_wval[12];
                                step_q    <= areg_wval[2];
                                dprv_q    <= areg_wval[1:0];
                            end
                            12'h7B1: dpc_q   <= areg_wval[63:1];
                            12'h7B2: dscr0_q <= areg_wval;
                            12'h7B3: dscr1_q <= areg_wval;
                            default: ;
                        endcase
                    end

                    // Program-buffer execution start / end.
                    if (pb_start)                 dexec_r <= 1'b1;
                    else if (pb_ebreak | pb_fault) dexec_r <= 1'b0;

                    // Enter / leave debug mode. Entry saves dpc and the
                    // privilege, and the cause (trigger 2, EBREAK 1, else the
                    // halt request 3); a resume (dret) leaves it.
                    if (enter_dbg) begin
                        dmode_r  <= 1'b1;
                        dpc_q    <= m_pc;
                        dprv_q   <= priv;
                        dcause_q <= trig_dbg ? 3'd2 : dbg_ebreak_sel ? 3'd1 : 3'd3;
                    end else if (dbg_do_resume) begin
                        dmode_r <= 1'b0;
                    end
                end
            end
        end else begin : g_no_debug
            assign dbg_mode       = 1'b0;
            assign dcsr_rd        = 64'd0;
            assign dpc_r          = 63'd0;
            assign dbg_exec       = 1'b0;
            assign dbg_park       = 1'b0;
            assign dbg_defer      = 1'b0;
            assign dbg_do_resume  = 1'b0;
            assign dbg_redirect   = 1'b0;
            assign dbg_target     = 63'd0;
            assign dbg_resume_prv = 2'b00;
            assign dbg_pb_rdata   = 64'd0;
            assign dbg_gpr_we     = 1'b0;
            assign dbg_gpr_idx    = 5'd0;
            assign dbg_gpr_rd     = 1'b0;
            assign dbg_gpr_wval   = 64'd0;
            assign dbg_scsr_we    = 1'b0;
            assign dbg_scsr_addr  = 12'd0;
            assign dbg_scsr_wval  = 64'd0;
            assign dbg_ebk_en     = 1'b0;
            // The DMI ports: inert, so an unconnected DM does nothing.
            assign dmi_req_ready  = 1'b0;
            assign dmi_resp_valid = 1'b0;
            assign dmi_resp_data  = 32'd0;
            assign dmi_resp_op    = 2'd0;
        end
    endgenerate

    // -----------------------------------------------------------------
    // RVFI.
    // -----------------------------------------------------------------
    generate
        if (RVFI != 0) begin : g_rvfi
            reg [15:0] x_raw;
            reg [15:0] m_raw;
            reg [4:0]  m_rs1;
            reg [4:0]  m_rs2;
            reg [63:0] m_r1;
            reg [63:0] m_r2;
            reg [63:0] amo_raw;

            reg [63:0] order;
            reg [31:0] r_insn;
            reg        r_intr;
            reg [1:0]  r_mode;
            reg [4:0]  r_rs1;
            reg [4:0]  r_rs2;
            reg [63:0] r_r1;
            reg [63:0] r_r2;
            reg [62:0] r_npc;
            reg [60:0] r_maddr;
            reg [60:0] r_paddr;
            reg [7:0]  r_rmask;
            reg [7:0]  r_wmask;
            reg [63:0] r_rdata;
            reg [63:0] r_wdata;

            wire m_reads  = m_load | m_lr | m_rmw;
            wire m_writes = m_store | (m_sc & sc_hit) | m_rmw;

            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    x_raw   <= 16'd0;
                    m_raw   <= 16'd0;
                    m_rs1   <= 5'd0;
                    m_rs2   <= 5'd0;
                    m_r1    <= 64'd0;
                    m_r2    <= 64'd0;
                    amo_raw <= 64'd0;
                    order   <= 64'd0;
                    r_insn  <= 32'd0;
                    r_intr  <= 1'b0;
                    r_mode  <= PRV_M;
                    r_rs1   <= 5'd0;
                    r_rs2   <= 5'd0;
                    r_r1    <= 64'd0;
                    r_r2    <= 64'd0;
                    r_npc   <= 63'd0;
                    r_maddr <= 61'd0;
                    r_paddr <= 61'd0;
                    r_rmask <= 8'd0;
                    r_wmask <= 8'd0;
                    r_rdata <= 64'd0;
                    r_wdata <= 64'd0;
                end else begin
                    if (d_go) x_raw <= q_data[15:0];
                    if (m_free & x_go) begin
                        m_raw <= x_raw;
                        m_rs1 <= x_rs1;
                        m_rs2 <= x_rs2;
                        m_r1  <= x_r1;
                        m_r2  <= x_r2;
                    end
                    if (m_req & cd_ready & m_rmw & ~amo_ph) amo_raw <= cd_rdata;
                    if (w_valid) order <= order + 64'd1;
                    if (m_done | m_exc_any) begin
                        // An instruction fetch fault — page (12) or access
                        // (1) — has no instruction to show, even when its
                        // first half was fetched: 0, as the model's trace has
                        // it (its choice N12).
                        r_insn  <= (m_exc & ((m_ecode == 4'd12) | (m_ecode == 4'd1))) ? 32'd0
                                 : m_c ? {16'd0, m_raw} : m_ir;
                        r_intr  <= intr_next;
                        r_mode  <= priv;
                        r_rs1   <= m_rs1;
                        r_rs2   <= m_rs2;
                        r_r1    <= m_r1;
                        r_r2    <= m_r2;
                        r_npc   <= m_target;
                        r_maddr <= m_result[63:3];
                        r_paddr <= m_pa[63:3];
                        r_rmask <= (m_done & m_reads)  ? m_be : 8'h00;
                        r_wmask <= (m_done & m_writes) ? cd_be : 8'h00;
                        r_rdata <= m_rmw ? amo_raw : cd_rdata;
                        r_wdata <= cd_wdata;
                        if (~m_redirect) r_npc <= m_npc;
                    end
                end
            end

            wire r_mem = (r_rmask != 8'd0) | (r_wmask != 8'd0);

            assign rvfi_valid     = w_valid;
            assign rvfi_order     = order;
            assign rvfi_insn      = r_insn;
            assign rvfi_trap      = w_trap;
            assign rvfi_halt      = 1'b0;
            assign rvfi_intr      = r_intr;
            assign rvfi_mode      = r_mode;
            assign rvfi_ixl       = 2'b10;
            assign rvfi_rs1_addr  = r_rs1;
            assign rvfi_rs2_addr  = r_rs2;
            assign rvfi_rs1_rdata = r_r1;
            assign rvfi_rs2_rdata = r_r2;
            assign rvfi_rd_addr   = w_rd;
            assign rvfi_rd_wdata  = (w_rd == 5'd0) ? 64'd0 : w_result;
            assign rvfi_pc_rdata  = {w_pc, 1'b0};
            assign rvfi_pc_wdata  = {r_npc, 1'b0};
            assign rvfi_mem_addr  = r_mem ? {r_maddr, 3'b000} : 64'd0;
            assign rvfi_mem_paddr = r_mem ? {r_paddr, 3'b000} : 64'd0;
            assign rvfi_mem_rmask = r_rmask;
            assign rvfi_mem_wmask = r_wmask;
            assign rvfi_mem_rdata = (r_rmask != 8'd0) ? r_rdata : 64'd0;
            assign rvfi_mem_wdata = (r_wmask != 8'd0) ? r_wdata : 64'd0;
            assign rvfi_csr_mstatus_wdata = mstatus_w;
            assign rvfi_csr_mepc_wdata    = mepc_w;
            assign rvfi_csr_mcause_wdata  = mcause_w;
            assign rvfi_csr_mtval_wdata   = mtval_r;
            assign rvfi_csr_sepc_wdata    = sepc_w;
            assign rvfi_csr_scause_wdata  = scause_w;
            assign rvfi_csr_stval_wdata   = stval_r;
            assign rvfi_csr_satp_wdata    = satp_w;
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
            assign rvfi_rs1_rdata = 64'd0;
            assign rvfi_rs2_rdata = 64'd0;
            assign rvfi_rd_addr   = 5'd0;
            assign rvfi_rd_wdata  = 64'd0;
            assign rvfi_pc_rdata  = 64'd0;
            assign rvfi_pc_wdata  = 64'd0;
            assign rvfi_mem_addr  = 64'd0;
            assign rvfi_mem_paddr = 64'd0;
            assign rvfi_mem_rmask = 8'd0;
            assign rvfi_mem_wmask = 8'd0;
            assign rvfi_mem_rdata = 64'd0;
            assign rvfi_mem_wdata = 64'd0;
            assign rvfi_csr_mstatus_wdata = 64'd0;
            assign rvfi_csr_mepc_wdata    = 64'd0;
            assign rvfi_csr_mcause_wdata  = 64'd0;
            assign rvfi_csr_mtval_wdata   = 64'd0;
            assign rvfi_csr_sepc_wdata    = 64'd0;
            assign rvfi_csr_scause_wdata  = 64'd0;
            assign rvfi_csr_stval_wdata   = 64'd0;
            assign rvfi_csr_satp_wdata    = 64'd0;
        end
    endgenerate

    // -----------------------------------------------------------------
    // The optional caches, spliced between the pipeline's ports (ci_* / cd_*)
    // and the module's imem_* / dmem_*. With both off these are plain wire
    // aliases, so the netlist is bit-identical to a core without the caches;
    // with one on, its cache sits in the path and the far side is unchanged.
    //
    // Invalidation (each a one-cycle pulse as the instruction retires; the
    // cache latches a pulse raised while it is mid-access and applies it the
    // moment it is next idle, dropping even a line filled after the pulse):
    //   I-cache  FENCE.I (Zifencei).
    //   D-cache  SFENCE.VMA / SINVAL.VMA and any write to satp.
    // Both caches sit on the core's POST-translation (physical) ports, so
    // they are physically indexed and tagged. That fixes which flushes they
    // need, and the choice is deliberate:
    //   - FENCE.I orders instruction fetch after stores, and self-modified
    //     code is the only thing that changes the bytes at a physical fetch
    //     address while leaving its address alone (the store is write-through,
    //     so memory already holds them, but the I-cache may hold the old
    //     bytes). So FENCE.I, and nothing else, invalidates the I-cache.
    //   - SFENCE.VMA orders TRANSLATION — which physical address a virtual one
    //     maps to. The TLBs are flushed for that; a physically tagged I-cache
    //     still holds correct bytes per physical address across a remap and
    //     needs no flush, so SFENCE.VMA does not touch the I-cache. The
    //     D-cache is invalidated on SFENCE.VMA and satp writes per the
    //     integration contract. With write-through keeping cache == memory it
    //     is not strictly required on this single-hart part — a store to a
    //     PTE already updates or bypasses its cached line — but it is harmless
    //     and conservative, and it covers the walker, which reads PTEs through
    //     this port. An ASID-only satp write would not need it (physical data
    //     is unaffected); invalidating on every satp write is simplest.
    generate
        if (ICACHE != 0) begin : g_icache
            wire ic_inval = m_done & m_fencei;
            rv64imac_icache #(
                .SETS       (ICACHE_SETS),
                .WAYS       (ICACHE_WAYS),
                .LINE_WORDS (ICACHE_LINE)
            ) u_icache (
                .clk        (clk),
                .rst_n      (rst_n),
                .inval      (ic_inval),
                .imem_req   (ci_req),
                .imem_addr  (ci_addr),
                .imem_ready (ci_ready),
                .imem_rdata (ci_rdata),
                .mem_req    (imem_req),
                .mem_addr   (imem_addr),
                .mem_ready  (imem_ready),
                .mem_rdata  (imem_rdata)
            );
            // The I-cache has no bus-error path; a cached build does not
            // report instruction access faults.
            assign ci_err = 1'b0;
        end else begin : g_no_icache
            assign imem_addr = ci_addr;
            assign imem_req  = ci_req;
            assign ci_ready  = imem_ready;
            assign ci_rdata  = imem_rdata;
            assign ci_err    = imem_err;
        end

        if (DCACHE != 0) begin : g_dcache
            wire dc_inval = m_done & (m_sfence | m_satp_w);
            // The device window bypasses the D-cache; a walker PTE read is
            // always cacheable (it addresses RAM).
            wire cd_in_dev    = ((cd_addr & DEV_MASK) == (DEV_BASE & DEV_MASK));
            wire cd_cacheable = wk_busy | ~cd_in_dev;
            // The set index of M's address from a register of its own,
            // loaded with `m_result` from the low twelve bits of rs1 plus
            // the immediate (`x_lo12`, which for every access is what
            // `m_result`'s low bits will be: `x_addr`'s, the sum's), and
            // `keep` so that it is not merged into `m_result`. The cache
            // reads its tags asynchronously on the index, and `m_result`'s
            // own bits, pulled towards those 72 RAMs, put the die's width
            // between X's result and its register (the cached build's
            // latest path). A copy loaded from `x_result` was tried and
            // was pulled there the same way, late as X's result is; this
            // one has a short adder in front of it rather than all of X.
            // For anything in M but an access the index is another value,
            // and the cache is asked nothing on it.
            (* keep *) reg [8:0] cd_idx;
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n)              cd_idx <= 9'd0;
                else if (m_free & x_go)  cd_idx <= x_lo12[11:3];
            end
            wire [63:0] cd_addr_c = wk_busy ? cd_addr : {m_pa[63:12], cd_idx, 3'b000};
            rv64imac_dcache #(
                .SETS       (DCACHE_SETS),
                .WAYS       (DCACHE_WAYS),
                .LINE_WORDS (DCACHE_LINE)
            ) u_dcache (
                .clk        (clk),
                .rst_n      (rst_n),
                .inval      (dc_inval),
                .cacheable  (cd_cacheable),
                .dmem_req   (cd_req),
                .dmem_we    (cd_we),
                .dmem_be    (cd_be),
                .dmem_addr  (cd_addr_c),
                .dmem_wdata (cd_wdata),
                .dmem_ready (cd_ready),
                .dmem_rdata (cd_rdata),
                .mem_req    (dmem_req),
                .mem_we     (dmem_we),
                .mem_be     (dmem_be),
                .mem_addr   (dmem_addr),
                .mem_wdata  (dmem_wdata),
                .mem_ready  (dmem_ready),
                .mem_rdata  (dmem_rdata)
            );
            // The D-cache has no bus-error path; a cached build does not
            // report load/store or PTE-read access faults.
            assign cd_err = 1'b0;
        end else begin : g_no_dcache
            assign dmem_addr  = cd_addr;
            assign dmem_req   = cd_req;
            assign dmem_we    = cd_we;
            assign dmem_be    = cd_be;
            assign dmem_wdata = cd_wdata;
            assign cd_ready   = dmem_ready;
            assign cd_rdata   = dmem_rdata;
            assign cd_err     = dmem_err;
        end
    endgenerate
endmodule
