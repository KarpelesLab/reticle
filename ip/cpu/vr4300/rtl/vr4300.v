// vr4300 — the integer core and system coprocessor of a NEC VR4300.
//
// What it does
//   The whole MIPS III integer instruction set in 64 bits, big-endian,
//   with the VR4300's CP0: kernel, supervisor and user modes in their
//   32-bit and 64-bit address spaces, the 32-entry TLB, precise
//   exceptions with their vectors and the branch-delay bit, the timer
//   and five external interrupts, and NMI. README.md lists every
//   instruction and register, says which behaviours are the manual's,
//   which were measured on consoles by somebody else's test ROM, and
//   which are this core's own choice; tools/vr4300_model.py is the same
//   machine as a program, and tests/ip_vr4300.rs holds this to it.
//
//   It is a multi-cycle machine, not the part's five-stage pipeline:
//   one instruction is in flight at a time, so there are no hazards and
//   an exception is precise by construction. What software can see of
//   the pipeline is kept — a branch takes effect after the instruction
//   that follows it, and that slot's address is what a link and a
//   branch target are counted from — and what it cannot see is not.
//   Against a memory that answers in the cycle it is asked:
//
//     2 clocks   anything that is neither of the below
//     3 clocks   a load or store of a word or less
//     4 clocks   a load or store of a doubleword (two bus transfers)
//     +1         for an access through the TLB (and so +2 on a load or
//                store whose instruction is itself fetched through it)
//     +1         for the instruction after an exception is taken, an
//                ERET, a likely branch that nullifies its slot, or a
//                write to Status or Config: its segment was judged for
//                another address or in another mode, and is judged again
//     8 and 11   MULT / MULTU and DMULT / DMULTU
//     35 and 67  DIV / DIVU and DDIV / DDIVU
//
//   The states:
//
//     FETCH   an NMI or an interrupt is taken here, between
//             instructions. Otherwise the program counter is checked
//             and translated and the instruction read.
//     EXEC    decode, register read, the adder, the shifter, the
//             branch decision and CP0. With the pipelined front end,
//             signed overflow and conditional traps finish in TLB.
//     MEM     the address EXEC computed is checked and translated and
//             the first (or only) word transferred.
//     MEM2    the second word of a doubleword.
//     TLB     one cycle in which the entry the TLB matched is read
//             for the address FETCH or MEM needs, or TLBP is answered.
//             The 32 comparisons were made, and registered, in the
//             state before — the FETCH or MEM that found it needed
//             them, the EXEC that decoded TLBP — so comparing and
//             reading are two paths, and no clock more.
//             T_ALU uses the same state for a pending arithmetic
//             check without reading a translation.
//     MD      waiting for vr4300_muldiv.
//
//   The bus is one port for instructions and data, since they never
//   overlap. `bus_addr` is a physical address and always word aligned;
//   `bus_req` is held, with everything else, until a rising edge sees
//   `bus_ready`, and that edge is the transfer. A read is a whole word.
//   A write drives `bus_wdata` and `bus_be`, where bit 3 enables bits
//   31:24 — the byte at the lowest address, this being big-endian. A
//   doubleword goes as two transfers, upper word first. `bus_fetch`
//   marks an instruction fetch.
//
//   `irq` is Cause.IP6..IP2, level sensitive and synchronous to `clk`.
//   `nmi` is taken once per rising edge of the input. Both wait for the
//   instruction in flight.
//
//   Count advances on `count_tick`, which a system pulses at half the
//   part's clock rate (46.875 MHz in the console) whatever `clk` is, so
//   that time as software measures it stays real. With COUNT_ON_STEP
//   set it advances once per instruction instead, which is what the
//   model does and what the vectors are run with.
//
//   `dbg_step` is high in the cycle whose rising edge completes an
//   instruction or takes an exception; `dbg_trap` says which. `dbg_pc`
//   is that instruction's address, and `dbg_reg` / `dbg_data` the
//   general register it writes, zero for none. They are combinational,
//   exist for a testbench, and are free to be left unconnected.
//
//   With FPU set there is CP1, in vr4300_fpu. MFC1, DMFC1, CFC1 and the
//   branches on its condition end in EXEC like any other instruction;
//   LWC1, LDC1, SWC1 and SDC1 are loads and stores; everything else
//   waits in a state of its own, FP, for the unit. When the unit raises
//   a floating-point exception the core does one more thing before it
//   takes it: it reads the word after the instruction, because on the
//   part Cause.CE comes out as the coprocessor number of the *next*
//   instruction — the pipeline showing — and software has been measured
//   to see that. An exception therefore costs a fetch.
//
//   With CACHE set there are the part's two caches in front of the bus,
//   16 KiB of instructions and 8 KiB of data, and CACHE's operations on
//   them. What is in a cache costs no clock and no transfer: the table
//   above holds for it whatever the memory. What is not is its line
//   read from the bus first — eight words or four, as ordinary
//   transfers one after another with `bus_len` counting down those
//   still to come, for a memory that can do better with a run than
//   with its words one by one — and a line that was stored into is
//   written out the same way before it is replaced, and not before:
//   with the caches a store is not in memory when it retires.
//
//   `bus_size` and `bus_lo` say what `bus_addr` and `bus_be` do not,
//   for whatever is on the bus that is not a memory.
//
// What it does not do
//   Without FPU there is no floating-point unit: every CP1 instruction
//   raises Coprocessor Unusable whatever Status.CU1 says, which is how
//   a machine without one behaves, and is not how an N64 behaves.
//
//   Without CACHE there are no caches: CACHE does nothing but check
//   privilege, and nothing is ever stale. With it, the caches' memories
//   are not reset, as the part's are not; they power up as zeros, so
//   every line starts invalid. No pipeline, so the part's load-delay
//   interlock, its
//   CP0 hazards (a read one instruction after a write, where the part
//   returns the old value) and its cycle counts are absent; Count and
//   Random see instructions, not the part's cycles. No bus error, no
//   watchpoint exception (WatchLo and WatchHi are only registers), no
//   soft reset pin
//   apart from NMI, no cold-reset sequencing.
//
//   The general registers are not cleared by reset, exactly as on the
//   part, and neither are the TLB's frames; a simulation clears both.
module vr4300 #(
    // 1 advances Count once per instruction and ignores `count_tick`.
    parameter COUNT_ON_STEP = 0,
    // 1 includes CP1, the floating-point unit (vr4300_fpu). Without it
    // every CP1 instruction is Coprocessor Unusable.
    parameter FPU = 0,
    // 1 includes the two caches: 16 KiB of instructions and 8 KiB of data.
    // Without them every access goes to the bus, one word at a time.
    parameter CACHE = 0,
    // 1 arms the save-state's restore paths. The capture (`ss_o`) and the
    // clock enable (`ce`) are present whatever this is; only the *restore*
    // — every write that reloads a flip-flop or a RAM word from `ss_i` /
    // the save ports — is gated by it. At the default 0 `ss_load` is a
    // compile-time constant zero, so each restore branch is dead code and
    // the register file and the TLB entry RAM keep inferring exactly as
    // they did before the save-state existed; a consumer that ties `ce`
    // high and leaves the save ports unconnected pays nothing.
    parameter SS_ENABLE = 0,
    // How the fetch of the next instruction is overlapped with the execute
    // of this one, so the common case is one clock an instruction instead of
    // two. 0 is off; 1 and 2 are two different overlaps.
    //
    //   0  the plain multi-cycle machine, bit for bit, cached or not.
    //
    //   1  fetch during execute, the default. How the next word is obtained
    //      depends on whether the caches are in:
    //
    //      CACHE = 0 (the bus core): a simple EXEC-class instruction reads
    //      the word at `npc` onto the bus while it runs, and when it retires
    //      enters EXEC (`S_EXEC`) on that word directly, the bus having
    //      answered in the cycle it was asked.
    //
    //      CACHE = 1 (the cached core): the instruction cache already reads
    //      `npc`'s line during EXEC, but its data and tag land the edge
    //      after the address, too late to capture at the retiring edge. So
    //      the core enters the overlapped EXEC (`S_EXEC_FWD`) and decodes
    //      straight from the cache output `ic_q` that next cycle, skipping
    //      the FETCH clock the hit would have cost. A cache miss there is
    //      speculative and costs nothing architectural: the cycle is
    //      discarded and the word is fetched for real. It adds no flip-flop
    //      (the overlapped EXEC is a spare `state` encoding), so the
    //      save-state is unchanged.
    //
    //   2  the pipelined cached front end (CACHE = 1 only; on the bus core
    //      it is mode 1). A fetch/decode register fed two instructions ahead
    //      by a next-address predictor. EXEC reads the instruction from a
    //      fabric flip-flop loaded the cycle before, not from the cache
    //      block RAM, so the block RAM comes off EXEC's commit cone — the
    //      12-13 ns the escape hatch PREFETCH = 0 reaches, not mode 1's
    //      15-17 ns. The register has to be fed two instructions ahead,
    //      which a single delay slot cannot bridge, so a small branch target
    //      buffer predicts the two-ahead address; a correct prediction pays
    //      no bubble, a mispredict a short refill. A PC-match guard
    //      (`cf_squash`) lets EXEC commit a word only when its fetched
    //      address is the architectural `pc`, so every misprediction and
    //      flush is invisible. The front-end state is a hint, reconstructed
    //      cold on reset and restore, so the save-state is unchanged too.
    //      See README.md, "The console's clock" and "The pipelined front
    //      end", and the front-end block below.
    //
    // The hazards a FETCH clock stood between are kept in every mode: an
    // interrupt or NMI is checked on entry to EXEC exactly as FETCH checked
    // it, so it is taken at the same instruction boundary and preempts the
    // instruction; and the next instruction is overlapped only when its
    // fetch really is `npc` with the mode and segment unchanged — not after
    // an ERET, a nullified likely branch, a write to Status or Config, or an
    // exception — which is the same `fs_good` the fetch pre-judges, and only
    // in a direct (unmapped, so no TLB) segment. A delay slot and a branch
    // target are themselves `npc` in their turn, so a taken branch overlaps
    // too.
    parameter PREFETCH = 1,
    // The save-state vector's width, derived. The base integer core is
    // 1512 bits (the `SS_*` localparams below). The pipelined front end
    // (`PREFETCH = 2` with the caches, `DO_PIPE`) adds its fetch pointer,
    // its IF/ID register, its refill and stream flags and its 16-entry
    // branch-target buffer — 1069 bits — so that a restore resumes the
    // exact clock trace and not merely identical architectural results. In
    // every other mode the front end is a hint reconstructed cold, is not
    // in the vector, and the width stays 1512: `PREFETCH` 0 and 1, and the
    // bus core (`CACHE = 0`) at any mode, are byte-for-byte unchanged. Not
    // meant to be overridden; the body localparam `SS_W_BODY` cross-checks
    // it against the capture list.
    parameter SS_W = 1512 + (((PREFETCH >= 2) && (CACHE != 0)) ? 1069 : 0),
    // In the cached, pipelined serial format, bits 0..1676 include
    // the registered decode hints. Drop branch predictions on load.
    // The standard parallel vector retains its existing layout.
    parameter SS_SERIAL = 0
) (
    input  wire        clk,
    input  wire        rst_n,
    // Clock enable. Low holds every functional flip-flop of the core and
    // its sub-units, so the processor pauses between clocks with its whole
    // state preserved and resumes bit-identically when `ce` returns. Tie
    // it high and the core is what it was before `ce` existed — the
    // enabled writes fold back to plain ones. The async reset path is
    // never gated. A save-state restore is done with `ce` low.
    input  wire        ce,

    // The bus: physical, word aligned, big-endian.
    output wire [31:0] bus_addr,
    output wire        bus_req,
    output wire        bus_we,
    output wire        bus_fetch,
    // How many more words of the same cache line follow this one, at the
    // addresses after it: a hint, for a memory that can read or write a
    // run faster than word by word. Always zero without the caches.
    output wire [2:0]  bus_len,
    // What the access is, for what is on the bus besides memory, which
    // on the console looks at both: its size — 0 a byte, 1 a halfword,
    // 2 a word, 3 a doubleword, which is two transfers, the second at
    // an address with bit 2 set — and, of a byte or a halfword, the low
    // two bits of its address, which `bus_addr` does not carry. A fetch,
    // and a word of a cache line, is a word.
    output wire [1:0]  bus_size,
    output wire [1:0]  bus_lo,
    output wire [3:0]  bus_be,
    output wire [31:0] bus_wdata,
    input  wire        bus_ready,
    input  wire [31:0] bus_rdata,

    // Interrupts, synchronous to `clk`.
    input  wire [4:0]  irq,
    input  wire        nmi,
    // One pulse per increment of Count.
    input  wire        count_tick,

    // The step that completes on the next edge.
    output wire        dbg_step,
    output wire        dbg_trap,
    output wire [63:0] dbg_pc,
    output wire [4:0]  dbg_reg,
    output wire [63:0] dbg_data,

    // Save-state. `ss_o` is every *scalar* flip-flop of the core — the
    // whole main sequential block (pipeline, all of CP0, the cache
    // sequencer's own registers), vr4300_muldiv's HI/LO and divide state,
    // and the registered TLB lookup — concatenated in the fixed order of
    // the `SS_*` localparams below; `SS_W` (1512, or 2581 with the
    // pipelined front end — see the `SS_W` parameter) is its width. The two
    // RAM-shaped arrays are NOT in this vector, because reading all of one
    // at once would force it out of RAM into flip-flops: the 32 general
    // registers stream through `gpr_save_*` and the 32 TLB entries through
    // `tlb_save_*`, each an addressed port that borrows the array's own
    // single write port (so the array stays a one-write-port RAM) and
    // reads the addressed word back combinationally.
    //
    // To restore, with `ce` low for one clock: drive `ss_i` and raise
    // `ss_we`; and, a word at a time, drive `gpr_save_addr`/`gpr_save_din`
    // with `gpr_save_we` and `tlb_save_addr`/`tlb_save_din` with
    // `tlb_save_we`. Every such write is gated by `SS_ENABLE`, so at the
    // default 0 none of them exists and the arrays infer as before.
    //
    // The auxiliary stream carries CP1 and the cache arrays and read
    // registers. Bank 1, addresses 0..35 are vr4300_fpu's save words
    // and address 36 the cache read registers. Banks 2 and 3 use the
    // cache write ports described below. Bank 0 is idle. Only access
    // these banks with ce low for at least one clock. Write address 36
    // after the scalar state and before banks 2 and 3, and keep ce low
    // for one more clock. They leave the scalar layout unchanged.
    //
    // The pipelined front end (`PREFETCH = 2`, cached) IS carried, in its
    // own region above the 1512 base, so that a warm pipeline restores
    // clock-exact and not merely to identical architectural results. That
    // region exists only when `DO_PIPE` is built; `SS_W` is 1512 otherwise.
    output wire [SS_W-1:0] ss_o,
    input  wire [SS_W-1:0] ss_i,
    input  wire          ss_we,
    input  wire [4:0]    gpr_save_addr,
    input  wire          gpr_save_we,
    input  wire [63:0]   gpr_save_din,
    output wire [63:0]   gpr_save_dout,
    input  wire [4:0]    tlb_save_addr,
    input  wire          tlb_save_we,
    input  wire [93:0]   tlb_save_din,
    output wire [93:0]   tlb_save_dout,
    input  wire [1:0]    aux_save_bank,
    input  wire [10:0]   aux_save_addr,
    input  wire          aux_save_we,
    input  wire [127:0]  aux_save_din,
    output wire [127:0]  aux_save_dout,
    // With SS_SERIAL, a snapshot may be taken or loaded only while this
    // is high with `ce` low: no floating-point operation is in flight,
    // and the serial format carries nothing of one. An operation can
    // start on the very clock `ce` falls; if this then reads low, raise
    // `ce` again and stop later. Always high in the other formats and
    // without the FPU.
    output wire          ss_quiet
);
    localparam [2:0] S_FETCH = 3'd0;
    localparam [2:0] S_EXEC  = 3'd1;
    localparam [2:0] S_MEM   = 3'd2;
    localparam [2:0] S_MEM2  = 3'd3;
    localparam [2:0] S_TLB   = 3'd4;
    localparam [2:0] S_MD    = 3'd5;
    localparam [2:0] S_FP    = 3'd6;
    // The overlapped EXEC of the cached core: the same as S_EXEC but the
    // instruction word comes from the instruction cache's lookahead output
    // (`ic_q`) rather than `ir`, because the FETCH clock that would have
    // latched it was folded away. It reuses the spare `state` encoding, so
    // it adds no flip-flop — `state` is already in the save-state — and at
    // the default encoding every comparison against it folds to a constant
    // when the cached overlap is off.
    localparam [2:0] S_EXEC_FWD = 3'd7;

    // Who asked for the TLB.
    localparam [1:0] T_FETCH = 2'd0;
    localparam [1:0] T_MEM   = 2'd1;
    localparam [1:0] T_PROBE = 2'd2;
    localparam [1:0] T_ALU   = 2'd3;  // checked arithmetic, no translation

    // Cause.ExcCode.
    localparam [4:0] X_INT  = 5'd0;
    localparam [4:0] X_MOD  = 5'd1;
    localparam [4:0] X_TLBL = 5'd2;
    localparam [4:0] X_TLBS = 5'd3;
    localparam [4:0] X_ADEL = 5'd4;
    localparam [4:0] X_ADES = 5'd5;
    localparam [4:0] X_SYS  = 5'd8;
    localparam [4:0] X_BP   = 5'd9;
    localparam [4:0] X_RI   = 5'd10;
    localparam [4:0] X_CPU  = 5'd11;
    localparam [4:0] X_OV   = 5'd12;
    localparam [4:0] X_TR   = 5'd13;
    localparam [4:0] X_FPE  = 5'd15;

    localparam [63:0] RESET_PC = 64'hFFFF_FFFF_BFC0_0000;

    // -----------------------------------------------------------------
    // Save-state layout: the offset of each region inside ss_o / ss_i.
    // The scalar region lists every flip-flop of the main sequential
    // block, in the order of its reset block; the capture `assign` and
    // the restore branch repeat that order exactly, so a dropped or
    // misplaced bit shows at once in the round-trip test. The 32 general
    // registers and the 32 TLB entries are NOT here — they stream through
    // their own addressed ports — but the registered TLB lookup (`hit_q`,
    // `first_q`) rides this vector.
    // -----------------------------------------------------------------
    localparam SS_MAIN_W = 1241;      // the main block's scalar flip-flops
    localparam SS_MD_W   = 265;       // vr4300_muldiv
    localparam SS_TLB_W  = 6;         // the registered TLB lookup
    localparam SS_BASE_W = SS_MAIN_W + SS_MD_W + SS_TLB_W;  // 1512
    localparam SS_MAIN   = 0;
    localparam SS_MD     = SS_MAIN + SS_MAIN_W;
    localparam SS_TLB    = SS_MD   + SS_MD_W;
    // The pipelined front end's region (`SS_PIPE` .. ), added above the
    // base when `DO_PIPE`. Its offsets are defined after `DO_PIPE` below,
    // once that and `BTB_TAGW` are in scope.

    // The restore enable: high only when the save-state is armed and a
    // restore is asked for. At the default SS_ENABLE = 0 this is a
    // compile-time constant zero, so every branch guarded by it is dead
    // code and nothing it would write survives into the netlist.
    wire ss_load = (SS_ENABLE != 0) & ss_we;

    // Fetch-during-execute, two forms, both under PREFETCH.
    //
    //   DO_PF   the bus core: the next word is read onto the bus during
    //           EXEC and captured into `ir` at the retiring edge, because
    //           the bus answers in the cycle it is asked.
    //   DO_CPF  the cached core: the instruction cache's lookahead already
    //           reads `npc` during EXEC, but its data and tag land on the
    //           edge *after* the address, so the word cannot be captured at
    //           the retiring edge. Instead the core enters the overlapped
    //           EXEC (`S_EXEC_FWD`) and decodes straight from `ic_q` that
    //           next cycle, skipping the FETCH clock the hit would have
    //           cost. The two never coexist (one needs CACHE == 0, the
    //           other CACHE != 0).
    //
    // At PREFETCH = 0 both are a compile-time constant 0 and everything
    // guarded by them folds away, leaving the plain multi-cycle machine
    // (cached or not) bit for bit.
    localparam DO_PF  = (PREFETCH != 0) && (CACHE == 0);
    localparam DO_CPF = (PREFETCH == 1) && (CACHE != 0);
    //   DO_PIPE the pipelined cached core (PREFETCH = 2): a fetch/decode
    //           register and a next-address predictor. The instruction word
    //           is latched out of the cache block RAM into a fabric
    //           flip-flop (`ir`) a cycle before EXEC reads it, which
    //           takes the block RAM's clock-to-out off EXEC's commit cone
    //           (the cached core's critical path) — the 12-13 ns the escape
    //           hatch PREFETCH = 0 reaches, not the overlap's 15-17 ns. The
    //           register has to be fed two instructions ahead of EXEC (one
    //           cycle for the block RAM's registered read, one for the
    //           flip-flop), which a single delay slot cannot bridge, so a
    //           small predictor supplies the two-ahead fetch address: a
    //           correctly predicted transfer pays no bubble, a mispredict
    //           one. Speculation touches only the fetch registers
    //           and which line the cache reads; a PC-match guard
    //           (`cf_squash`, below) lets EXEC commit only the instruction
    //           whose fetched address is the architectural `pc`, so a wrong
    //           prediction is architecturally invisible — the same squash a
    //           missed overlap already takes. Needs the caches (the whole
    //           point is the block RAM); on the bus core PREFETCH = 2 is the
    //           bus overlap, as PREFETCH = 1 (the register is already there).
    localparam DO_PIPE = (PREFETCH >= 2) && (CACHE != 0);
    localparam SERIAL = SS_SERIAL != 0 && SS_ENABLE != 0 && DO_PIPE;
    // The interrupt/NMI gate on entry to EXEC is shared by all three:
    // whenever a fetch is overlapped, EXEC is the instruction boundary the
    // FETCH clock used to be.
    localparam DO_ANYPF = DO_PF || DO_CPF || DO_PIPE;

    // The branch-target buffer's shape (used both by the front end and by
    // the save-state layout below, so it is defined here).
    localparam BTB_IDX  = 4;                 // 16 entries
    localparam BTB_TAGW = 32 - 2 - BTB_IDX;  // 26: the rest of the word addr

    // The pipelined front end's save-state region (`DO_PIPE` only). The
    // scalars are the fetch pointer, the IF/ID register and the
    // refill/stream flags; then the branch-target buffer's valid bits,
    // tags and targets. `SS_PIPE_SCW` is the width of the scalar
    // concatenation in the capture/restore lists below (30+30+30+1 +
    // 32+30+1+1+1+1); its order is fixed there. `SS_PIPE` is where the
    // region begins — just above the 1512 base when the mode is built, and
    // *collapsed to zero when it is not*, so the restore's part-selects
    // (dead code at `PREFETCH` 0/1) stay inside the 1512-bit vector rather
    // than reading past its end.
    localparam SS_PIPE_SCW  = 157;
    localparam SS_PIPE_BTBVW = 16;
    localparam SS_PIPE_TAGW = 16 * BTB_TAGW;  // 416
    localparam SS_PIPE_TGTW = 16 * 30;        // 480
    localparam SS_PIPE_W    = SS_PIPE_SCW + SS_PIPE_BTBVW
                            + SS_PIPE_TAGW + SS_PIPE_TGTW;   // 1069
    localparam SS_PIPE      = DO_PIPE ? SS_BASE_W : 0;
    localparam SS_PIPE_BTBV = SS_PIPE      + SS_PIPE_SCW;
    localparam SS_PIPE_BTBT = SS_PIPE_BTBV + SS_PIPE_BTBVW;
    localparam SS_PIPE_BTBG = SS_PIPE_BTBT + SS_PIPE_TAGW;
    // Cross-check: this must equal the `SS_W` parameter in the port list.
    localparam SS_W_BODY    = SS_BASE_W + (DO_PIPE ? SS_PIPE_W : 0);

    // -----------------------------------------------------------------
    // State.
    // -----------------------------------------------------------------
    reg [2:0]  state;
    reg [1:0]  tlb_for;
    reg [63:0] pc;          // the instruction in flight
    reg [63:0] npc;         // the one after it
    reg        bd;          // pc is a delay slot
    reg [63:0] bpc;         // ... of the branch at this address
    reg [31:0] ir;
    reg [63:0] maddr;       // a load or store's virtual address
    reg [31:0] mem_hi;      // the first word of a doubleword read
    reg        fetch_busy;  // a fetch is on the bus and must finish
    reg        nmi_q;
    reg        nmi_pend;
    reg        llbit;
    // A floating-point exception is waiting for the word after its
    // instruction, which decides Cause.CE: FETCH reads it and takes the
    // exception instead of running it.
    reg        peek;

    // A translation the TLB state made for the access in progress.
    reg        xl_ok;
    reg        xl_hit;
    reg        xl_v;
    reg        xl_d;
    reg        xl_nc;       // the page is not cached
    reg [19:0] xl_pfn;      // physical bits 31:12

    // CP0. Each register is as wide as what it can hold.
    reg        index_p;
    reg [5:0]  index_i;
    reg [5:0]  random;
    reg [5:0]  wired;
    reg        wired_late;  // Wired was written by the last step
    reg [29:0] entrylo0;
    reg [29:0] entrylo1;
    reg [40:0] ctx_pte;     // Context 63:23
    reg [30:0] xctx_pte;    // XContext 63:33
    reg [1:0]  bad_r;       // the region and page pair of the last
    reg [26:0] bad_vpn2;    // address fault, for both of them
    reg [11:0] pagemask;    // PageMask 24:13
    reg [63:0] badvaddr;
    reg [31:0] count;
    reg [1:0]  ehi_r;
    reg [26:0] ehi_vpn2;
    reg [7:0]  ehi_asid;
    reg [31:0] compare;
    reg [11:0] st_hi;       // Status 31:20
    reg [18:0] st_lo;       // Status 18:0; bit 19 does not exist
    reg        cause_bd;
    reg [1:0]  cause_ce;
    reg        cause_ip7;
    reg [1:0]  cause_sw;
    reg [4:0]  cause_code;
    reg [63:0] epc;
    reg [3:0]  cfg_ep;      // Config 27:24
    reg        cfg_be;      // Config 15
    reg [3:0]  cfg_k0;      // Config 3:0
    reg [31:0] lladdr;
    reg [28:0] watchlo_hi;  // WatchLo 31:3
    reg [1:0]  watchlo_rw;  // WatchLo 1:0
    reg [3:0]  watchhi;
    reg [7:0]  perr;
    reg [21:0] taglo;       // TagLo 27:6
    reg [63:0] errorepc;
    reg [63:0] latch;       // what the unused register numbers read
    reg [63:0] cp2;         // the one register CP2 has

    wire [31:0] status = {st_hi, 1'b0, st_lo};
    wire        st_ie  = st_lo[0];
    wire        st_exl = st_lo[1];
    wire        st_erl = st_lo[2];
    wire [1:0]  st_ksu = st_lo[4:3];
    wire        st_ux  = st_lo[5];
    wire        st_sx  = st_lo[6];
    wire        st_kx  = st_lo[7];
    wire [7:0]  st_im  = st_lo[15:8];
    wire        st_bev = st_hi[2];
    wire        st_cu0 = st_hi[8];
    wire        st_cu1 = st_hi[9];
    wire        st_fr  = st_hi[6];
    wire        st_re  = st_hi[5];
    wire        st_cu2 = st_hi[10];

    wire m_kernel = (st_ksu == 2'd0) | st_exl | st_erl;
    wire m_sup    = ~m_kernel & (st_ksu == 2'd1);
    wire m_user   = ~m_kernel & st_ksu[1];
    wire m_re     = m_user & st_re;     // memory is reversed
    wire cp0_ok   = m_kernel | st_cu0;
    wire wide_ok  = m_kernel | (m_sup & st_sx) | (m_user & st_ux);

    wire [7:0]  cause_ip = {cause_ip7, irq, cause_sw};
    wire [31:0] cause = {cause_bd, 1'b0, cause_ce, 12'd0, cause_ip, 1'b0,
                         cause_code, 2'b00};
    wire        irq_now = st_ie & ~st_exl & ~st_erl & ((cause_ip & st_im) != 8'd0);

    // The instruction cache's registered outputs, declared here because the
    // decode below reads `ic_q` directly in the overlapped EXEC; the caches
    // drive them in the generate block near the bottom.
    wire [31:0] ic_q;
    wire [20:0] ic_tq;      // valid, the frame
    wire [31:0] dc_q;
    wire [21:0] dt_q;       // valid, dirty, the frame

    // -----------------------------------------------------------------
    // The pipelined front end (`DO_PIPE`, PREFETCH = 2). All of it folds
    // to constants when the mode is off. It is a correctness hint — the
    // guard commits only the architecturally-wanted instruction — but it IS
    // carried in the save-state (the `SS_PIPE*` region, so `SS_W` grows to
    // 2581 in this mode), because a cold front end after a restore would
    // refill and mispredict before it caught up, resuming to identical
    // results on a *different* clock trace. Saving it keeps the restore
    // clock-exact. See the save-state note on the ports.
    //
    // A free-running fetch stream presents an address to the instruction
    // cache every instruction the core retires, one cycle latches the word
    // out of the block RAM into a fabric flip-flop `id_word` with its
    // address `id_pc` and whether it hit, and EXEC reads a copy in `ir`.
    // The stream leads the committed program counter by two instructions
    // so the flip-flop is loaded the cycle
    // before EXEC wants it; a predictor (`btb_*`) supplies that two-ahead
    // address. `id_v`/`id_pc`/`id_ok` are the register's valid, address and
    // hit; `ff_pc` the address presented this cycle, `ff_pc_q` the one
    // presented last cycle (which produced this cycle's `ic_q`); `rp_pend`
    // and `rp_tgt` hold a predicted branch target back by one fetch so the
    // delay slot is fetched before the redirect. Word addresses, bits
    // [31:2]; the overlap is cached-direct (kseg0) only, so the frame is
    // {3'b000, a[28:12]} and the index a[13:5], as the fetch's own are.
    reg [31:2] ff_pc, ff_pc_q, rp_tgt;
    reg        rp_pend;
    reg [31:0] id_word;
    reg [31:2] id_pc;
    reg        id_ok, id_v;
    // High while the stream is being re-pointed at `pc` after a miss or a
    // misprediction, so the one-shot resync fires once, not every bubble.
    reg        pipe_refill;
    // High when the cache read port carried the stream's address last cycle,
    // so this cycle's `ic_q` pairs with `ff_pc_q`; the IF/ID register is
    // loaded as valid only then, which is why a gap (a FETCH, a load) never
    // leaves a stale word able to pass the guard.
    reg        str_q;
    // The branch target buffer (16 entries). The valid bits reset to zero
    // (a cold predictor); the tag and target are don't-care until valid, so
    // they infer as small distributed RAM, not reset, as the caches are —
    // except in a save-state restore (gated by SS_ENABLE), which reloads all
    // sixteen; the capture reads all sixteen combinationally. At SS_ENABLE = 0
    // both fold away and the arrays stay distributed RAM.
    reg [15:0]                         btb_v;
    reg [32-2-4-1:0]                   btb_tag    [0:15];
    reg [31:2]                         btb_target [0:15];
    // The restore's loop variable over the BTB (used only in `DO_PIPE`).
    integer                            ssi;

    // -----------------------------------------------------------------
    // Decode.
    // -----------------------------------------------------------------
    // Only mode 1 selects between the lookahead and the instruction
    // register in EXEC. Mode 2 makes the choice at the input of ir,
    // before the clock edge, keeping that mux off both operand reads.
    wire        cfwd   = (DO_CPF || DO_PIPE) && (state == S_EXEC_FWD);
    wire [31:0] ir_use = (DO_CPF && cfwd) ? ic_q : ir;
    // EXEC is both the plain S_EXEC and the overlapped S_EXEC_FWD; every
    // signal that keyed off S_EXEC keys off `in_exec` instead, so the one
    // extra encoding runs the same decode and commit. `cf_squash` is high
    // in an overlapped cycle whose word missed the instruction cache — the
    // speculative fetch was not there — and is assigned once `ic_vld` and
    // `ic_tq` are in scope; it suppresses the whole cycle (no commit, no
    // unit start, no exception) and sends the core to FETCH to read the
    // word for real. Constant 0 when the cached overlap is off.
    wire        in_exec = (state == S_EXEC) | cfwd;
    wire        cf_squash;

    wire [5:0]  op  = ir_use[31:26];
    wire [4:0]  rs  = ir_use[25:21];
    wire [4:0]  rt  = ir_use[20:16];
    wire [4:0]  rd  = ir_use[15:11];
    wire [4:0]  sa  = ir_use[10:6];
    wire [5:0]  fn  = ir_use[5:0];
    wire [15:0] imm = ir_use[15:0];
    wire [63:0] simm = {{48{imm[15]}}, imm};

    // What the result is.
    localparam [3:0] R_NONE  = 4'd0;
    localparam [3:0] R_ADD32 = 4'd1;
    localparam [3:0] R_ADD64 = 4'd2;
    localparam [3:0] R_AND   = 4'd3;
    localparam [3:0] R_OR    = 4'd4;
    localparam [3:0] R_XOR   = 4'd5;
    localparam [3:0] R_NOR   = 4'd6;
    localparam [3:0] R_SLT   = 4'd7;
    localparam [3:0] R_SLTU  = 4'd8;
    localparam [3:0] R_SHIFT = 4'd9;
    localparam [3:0] R_LUI   = 4'd10;
    localparam [3:0] R_LINK  = 4'd11;
    localparam [3:0] R_HI    = 4'd12;
    localparam [3:0] R_LO    = 4'd13;
    localparam [3:0] R_CP    = 4'd14;
    localparam [3:0] R_FP    = 4'd15;

    // Where it goes.
    localparam [1:0] D_NONE = 2'd0;
    localparam [1:0] D_RD   = 2'd1;
    localparam [1:0] D_RT   = 2'd2;
    localparam [1:0] D_RA   = 2'd3;

    // What a branch or a trap tests.
    localparam [3:0] C_TRUE = 4'd0;
    localparam [3:0] C_EQ   = 4'd1;
    localparam [3:0] C_NE   = 4'd2;
    localparam [3:0] C_LT   = 4'd3;
    localparam [3:0] C_GE   = 4'd4;
    localparam [3:0] C_LTU  = 4'd5;
    localparam [3:0] C_GEU  = 4'd6;
    localparam [3:0] C_LEZ  = 4'd7;
    localparam [3:0] C_GTZ  = 4'd8;
    localparam [3:0] C_LTZ  = 4'd9;
    localparam [3:0] C_GEZ  = 4'd10;
    localparam [3:0] C_FPT  = 4'd11;
    localparam [3:0] C_FPF  = 4'd12;

    reg        d_ri;        // reserved instruction
    reg [1:0]  d_ri_ce;
    reg        d_cpu;       // coprocessor unusable
    reg [1:0]  d_cpu_ce;
    reg        d_wide;      // a 64-bit instruction
    reg [3:0]  d_res;
    reg [1:0]  d_dest;
    reg        d_ovf;       // traps on 32-bit overflow
    reg        d_ovf64;     // ... on 64-bit overflow
    reg        d_branch;
    reg        d_likely;
    reg        d_jabs;
    reg        d_jreg;
    reg [3:0]  d_cond;
    reg        d_trap;
    reg        d_sys;
    reg        d_brk;
    reg        d_mem;
    reg        d_md;
    reg        d_mthi;
    reg        d_mtlo;
    reg        d_c0rd;
    reg        d_c0wr;
    reg        d_tlbr;
    reg        d_tlbwi;
    reg        d_tlbwr;
    reg        d_tlbp;
    reg        d_eret;
    reg        d_c2rd;
    reg        d_c2wr;
    reg        d_fp;        // an instruction vr4300_fpu runs

    always @(*) begin
        d_fp     = 1'b0;
        d_ri     = 1'b0;
        d_ri_ce  = 2'd0;
        d_cpu    = 1'b0;
        d_cpu_ce = 2'd0;
        d_wide   = 1'b0;
        d_res    = R_NONE;
        d_dest   = D_NONE;
        d_ovf    = 1'b0;
        d_ovf64  = 1'b0;
        d_branch = 1'b0;
        d_likely = 1'b0;
        d_jabs   = 1'b0;
        d_jreg   = 1'b0;
        d_cond   = C_TRUE;
        d_trap   = 1'b0;
        d_sys    = 1'b0;
        d_brk    = 1'b0;
        d_mem    = 1'b0;
        d_md     = 1'b0;
        d_mthi   = 1'b0;
        d_mtlo   = 1'b0;
        d_c0rd   = 1'b0;
        d_c0wr   = 1'b0;
        d_tlbr   = 1'b0;
        d_tlbwi  = 1'b0;
        d_tlbwr  = 1'b0;
        d_tlbp   = 1'b0;
        d_eret   = 1'b0;
        d_c2rd   = 1'b0;
        d_c2wr   = 1'b0;
        case (op)
            6'd0: begin
                case (fn)
                    6'd0, 6'd2, 6'd3, 6'd4, 6'd6, 6'd7: begin
                        d_res = R_SHIFT; d_dest = D_RD;
                    end
                    6'd20, 6'd22, 6'd23,
                    6'd56, 6'd58, 6'd59, 6'd60, 6'd62, 6'd63: begin
                        d_res = R_SHIFT; d_dest = D_RD; d_wide = 1'b1;
                    end
                    6'd8: begin
                        d_branch = 1'b1; d_jreg = 1'b1;
                    end
                    6'd9: begin
                        d_branch = 1'b1; d_jreg = 1'b1;
                        d_res = R_LINK; d_dest = D_RD;
                    end
                    6'd12: d_sys = 1'b1;
                    6'd13: d_brk = 1'b1;
                    6'd15: d_res = R_NONE;                 // SYNC
                    6'd16: begin d_res = R_HI; d_dest = D_RD; end
                    6'd17: d_mthi = 1'b1;
                    6'd18: begin d_res = R_LO; d_dest = D_RD; end
                    6'd19: d_mtlo = 1'b1;
                    6'd24, 6'd25, 6'd26, 6'd27: d_md = 1'b1;
                    6'd28, 6'd29, 6'd30, 6'd31: begin
                        d_md = 1'b1; d_wide = 1'b1;
                    end
                    6'd32: begin d_res = R_ADD32; d_dest = D_RD; d_ovf = 1'b1; end
                    6'd33: begin d_res = R_ADD32; d_dest = D_RD; end
                    6'd34: begin
                        d_res = R_ADD32; d_dest = D_RD; d_ovf = 1'b1;
                    end
                    6'd35: begin d_res = R_ADD32; d_dest = D_RD; end
                    6'd36: begin d_res = R_AND; d_dest = D_RD; end
                    6'd37: begin d_res = R_OR;  d_dest = D_RD; end
                    6'd38: begin d_res = R_XOR; d_dest = D_RD; end
                    6'd39: begin d_res = R_NOR; d_dest = D_RD; end
                    6'd42: begin d_res = R_SLT;  d_dest = D_RD; end
                    6'd43: begin d_res = R_SLTU; d_dest = D_RD; end
                    6'd44: begin
                        d_res = R_ADD64; d_dest = D_RD; d_ovf64 = 1'b1; d_wide = 1'b1;
                    end
                    6'd45: begin d_res = R_ADD64; d_dest = D_RD; d_wide = 1'b1; end
                    6'd46: begin
                        d_res = R_ADD64; d_dest = D_RD;
                        d_ovf64 = 1'b1; d_wide = 1'b1;
                    end
                    6'd47: begin
                        d_res = R_ADD64; d_dest = D_RD; d_wide = 1'b1;
                    end
                    6'd48: begin d_trap = 1'b1; d_cond = C_GE;  end
                    6'd49: begin d_trap = 1'b1; d_cond = C_GEU; end
                    6'd50: begin d_trap = 1'b1; d_cond = C_LT;  end
                    6'd51: begin d_trap = 1'b1; d_cond = C_LTU; end
                    6'd52: begin d_trap = 1'b1; d_cond = C_EQ; end
                    6'd54: begin d_trap = 1'b1; d_cond = C_NE; end
                    default: d_ri = 1'b1;
                endcase
            end
            6'd1: begin
                case (rt)
                    5'd0:  begin d_branch = 1'b1; d_cond = C_LTZ; end
                    5'd1:  begin d_branch = 1'b1; d_cond = C_GEZ; end
                    5'd2:  begin d_branch = 1'b1; d_cond = C_LTZ; d_likely = 1'b1; end
                    5'd3:  begin d_branch = 1'b1; d_cond = C_GEZ; d_likely = 1'b1; end
                    5'd8:  begin
                        d_trap = 1'b1; d_cond = C_GE;
                    end
                    5'd9:  begin
                        d_trap = 1'b1; d_cond = C_GEU;
                    end
                    5'd10: begin
                        d_trap = 1'b1; d_cond = C_LT;
                    end
                    5'd11: begin
                        d_trap = 1'b1; d_cond = C_LTU;
                    end
                    5'd12: begin d_trap = 1'b1; d_cond = C_EQ; end
                    5'd14: begin d_trap = 1'b1; d_cond = C_NE; end
                    5'd16: begin
                        d_branch = 1'b1; d_cond = C_LTZ;
                        d_res = R_LINK; d_dest = D_RA;
                    end
                    5'd17: begin
                        d_branch = 1'b1; d_cond = C_GEZ;
                        d_res = R_LINK; d_dest = D_RA;
                    end
                    5'd18: begin
                        d_branch = 1'b1; d_cond = C_LTZ; d_likely = 1'b1;
                        d_res = R_LINK; d_dest = D_RA;
                    end
                    5'd19: begin
                        d_branch = 1'b1; d_cond = C_GEZ; d_likely = 1'b1;
                        d_res = R_LINK; d_dest = D_RA;
                    end
                    default: d_ri = 1'b1;
                endcase
            end
            6'd2: begin d_branch = 1'b1; d_jabs = 1'b1; end
            6'd3: begin
                d_branch = 1'b1; d_jabs = 1'b1; d_res = R_LINK; d_dest = D_RA;
            end
            6'd4:  begin d_branch = 1'b1; d_cond = C_EQ;  end
            6'd5:  begin d_branch = 1'b1; d_cond = C_NE;  end
            6'd6:  begin d_branch = 1'b1; d_cond = C_LEZ; end
            6'd7:  begin d_branch = 1'b1; d_cond = C_GTZ; end
            6'd20: begin d_branch = 1'b1; d_cond = C_EQ;  d_likely = 1'b1; end
            6'd21: begin d_branch = 1'b1; d_cond = C_NE;  d_likely = 1'b1; end
            6'd22: begin d_branch = 1'b1; d_cond = C_LEZ; d_likely = 1'b1; end
            6'd23: begin d_branch = 1'b1; d_cond = C_GTZ; d_likely = 1'b1; end
            6'd8: begin
                d_res = R_ADD32; d_dest = D_RT; d_ovf = 1'b1;
            end
            6'd9:  begin d_res = R_ADD32; d_dest = D_RT; end
            6'd10: begin
                d_res = R_SLT; d_dest = D_RT;
            end
            6'd11: begin
                d_res = R_SLTU; d_dest = D_RT;
            end
            6'd12: begin
                d_res = R_AND; d_dest = D_RT;
            end
            6'd13: begin
                d_res = R_OR; d_dest = D_RT;
            end
            6'd14: begin
                d_res = R_XOR; d_dest = D_RT;
            end
            6'd15: begin d_res = R_LUI; d_dest = D_RT; end
            6'd24: begin
                d_res = R_ADD64; d_dest = D_RT;
                d_ovf64 = 1'b1; d_wide = 1'b1;
            end
            6'd25: begin
                d_res = R_ADD64; d_dest = D_RT; d_wide = 1'b1;
            end
            6'd16: begin
                if (!cp0_ok) begin
                    d_cpu = 1'b1;
                end else if (rs == 5'd0 || rs == 5'd1) begin
                    d_c0rd = 1'b1; d_res = R_CP; d_dest = D_RT; d_wide = rs[0];
                end else if (rs == 5'd4 || rs == 5'd5) begin
                    d_c0wr = 1'b1; d_wide = rs[0];
                end else if (rs[4]) begin
                    case (fn)
                        6'd1:    d_tlbr  = 1'b1;
                        6'd2:    d_tlbwi = 1'b1;
                        6'd6:    d_tlbwr = 1'b1;
                        6'd8:    d_tlbp  = 1'b1;
                        6'd24:   d_eret  = 1'b1;
                        // Any other function does nothing: n64-systemtest
                        // runs three of them with no handler installed.
                        default: ;
                    endcase
                end else begin
                    d_ri = 1'b1;
                end
            end
            // CP1. Without the unit it is never usable. With it, the
            // loads and stores are loads and stores; MFC1, DMFC1 and
            // CFC1 read a value and BC1 a condition, here; and the rest
            // is the unit's.
            6'd17, 6'd49, 6'd53, 6'd57, 6'd61: begin
                d_cpu_ce = 2'd1;
                if (FPU == 0 || !st_cu1) begin
                    d_cpu = 1'b1;
                end else if (op != 6'd17) begin
                    d_mem = 1'b1;
                end else if (rs == 5'd0 || rs == 5'd1 || rs == 5'd2) begin
                    d_res = R_FP; d_dest = D_RT;
                end else if (rs == 5'd8) begin
                    d_branch = 1'b1; d_likely = rt[1];
                    d_cond   = rt[0] ? C_FPT : C_FPF;
                end else begin
                    d_fp = 1'b1;
                end
            end
            6'd18: begin
                d_cpu_ce = 2'd2; d_ri_ce = 2'd2;
                if (!st_cu2) begin
                    d_cpu = 1'b1;
                end else if (rs == 5'd0 || rs == 5'd1 || rs == 5'd2) begin
                    d_c2rd = 1'b1; d_res = R_CP; d_dest = D_RT;
                end else if (rs == 5'd4 || rs == 5'd5 || rs == 5'd6) begin
                    d_c2wr = 1'b1;
                end else begin
                    d_ri = 1'b1;
                end
            end
            // What CP2's loads and stores do on the part is not known
            // well enough to build.
            6'd50, 6'd54, 6'd58, 6'd62: begin
                d_cpu_ce = 2'd2; d_ri_ce = 2'd2;
                if (!st_cu2) d_cpu = 1'b1;
                else         d_ri  = 1'b1;
            end
            6'd26, 6'd27, 6'd44, 6'd45, 6'd52, 6'd55, 6'd60, 6'd63: begin
                d_mem = 1'b1; d_wide = 1'b1;
            end
            6'd32, 6'd33, 6'd34, 6'd35, 6'd36, 6'd37, 6'd38, 6'd39,
            6'd40, 6'd41, 6'd42, 6'd43, 6'd46, 6'd48, 6'd56: begin
                d_mem = 1'b1;
            end
            6'd47: begin                                   // CACHE
                d_cpu = ~cp0_ok;
                if (CACHE != 0) begin d_mem = 1'b1; end
            end
            default: d_ri = 1'b1;
        endcase
    end

    // -----------------------------------------------------------------
    // The register file.
    // -----------------------------------------------------------------
    reg  [63:0] regs [0:31];
    wire        rf_we;
    wire [4:0]  rf_wa;
    wire [63:0] rf_wd;

    // The register file is a distributed RAM: one write port, read
    // combinationally by `rs` and `rt`. Its save port borrows that one
    // write port the way the SNES cartridge-SRAM and sdsp register-file
    // ports do — one muxed address, one muxed datum, one enable — so the
    // file stays a single-write-port RAM and never becomes flip-flops. On
    // a restore (`ce` low, `gpr_ld` high) the load wins over the paused
    // write. `gpr_save_dout` reads the addressed register back for the
    // save stream. All of it is gated by SS_ENABLE: at the default 0
    // `gpr_ld` is constant zero, the write mux folds to the plain enabled
    // write `if (ce & rf_we) regs[rf_wa] <= rf_wd`, and the read-back
    // folds to a constant, so the file is exactly what it was.
    wire        gpr_ld = (SS_ENABLE != 0) & gpr_save_we;
    wire        gpr_we = gpr_ld ? 1'b1          : (ce & rf_we);
    wire [4:0]  gpr_wa = gpr_ld ? gpr_save_addr : rf_wa;
    wire [63:0] gpr_wd = gpr_ld ? gpr_save_din  : rf_wd;

    always @(posedge clk) begin
        if (gpr_we) regs[gpr_wa] <= gpr_wd;
    end

    assign gpr_save_dout = (SS_ENABLE != 0) ? regs[gpr_save_addr] : 64'd0;

    // Save operand selects, subtraction and zero-register tests with
    // the instruction. Scan builds derive them from the restored word.
    function [3:0] operands;
        input [31:0] ins;
        reg special;
        begin
            special = ins[31:26] == 6'd0;
            operands[3] = special ? (ins[4] | ins[1])
                                  : (ins[31:26] == 6'd1 || ins[31:27] == 5'd5);
            operands[2] = special;
            operands[1] = ins[25:21] != 5'd0;
            operands[0] = ins[20:16] != 5'd0;
        end
    endfunction
    reg [3:0] ir_ops;
    reg [2:0] lanes;
    reg       id_match;
    wire [3:0] ops = (DO_PIPE && (SS_ENABLE == 0 || SERIAL)) ? ir_ops : operands(ir_use);
    wire [63:0] a = ops[1] ? regs[rs] : 64'd0;
    wire [63:0] b = ops[0] ? regs[rt] : 64'd0;

    // Save-state capture of the scalar regions (combinational, no
    // flip-flops of its own, so it is always driven whatever SS_ENABLE is).
    // The main-block scalars are concatenated in the order of that block's
    // reset list; the restore in the sequential block repeats this order,
    // so a dropped or misplaced bit shows at once in the round-trip test.
    // muldiv and the TLB lookup fill their own regions from their `ss_o`s.
    assign ss_o[SS_MD  +: SS_MD_W]  = md_ss_o;
    assign ss_o[SS_TLB +: SS_TLB_W] = tlb_ss_o;
    // The console can rotate the vector a byte per ss_we clock. The
    // intermediate state bits sometimes look like a legacy forwarded
    // instruction. Keep the raw word in the chain while EXEC gets the
    // corrected one. Once the host drops ss_we, expose the restored ir.
    localparam SS_IR = SS_MAIN + SS_MAIN_W - 3 - 2 - 64 - 64 - 1 - 64 - 32;
    wire [31:0] scan_ir;
    generate if (DO_PIPE && SS_ENABLE != 0 && !SERIAL) begin : g_scan_ir
        reg [31:0] raw_ir;
        reg shifting;
        always @(posedge clk or negedge rst_n) begin
            if (!rst_n) shifting <= 1'b0;
            else        shifting <= ss_load;
        end
        always @(posedge clk)
            if (ss_load) raw_ir <= ss_i[SS_IR +: 32];
        assign scan_ir = shifting && ss_load ? raw_ir : ir;
    end else begin : g_plain_ir
        assign scan_ir = ir;
    end endgenerate
    assign ss_o[SS_MAIN +: SS_MAIN_W] = {
        state, tlb_for, pc, npc, bd, bpc, scan_ir, maddr, mem_hi, xl_pfn,
        fetch_busy, nmi_q, nmi_pend, llbit, peek,
        fs_bad, fs_direct, fs_c, fs_k, fs_good,
        ms_bad, ms_direct, ms_c, ms_k,
        cs, c_i, c_idx, c_cnt, c_fill, c_tagw, c_tag, c_old, c_pa, c_cop,
        ic_ra_q, ic_vld, dc_ra_q, dc_vld,
        xl_ok, xl_hit, xl_v, xl_d, xl_nc,
        index_p, index_i, random, wired, wired_late,
        entrylo0, entrylo1, ctx_pte, xctx_pte, bad_r, bad_vpn2, pagemask,
        badvaddr, count, ehi_r, ehi_vpn2, ehi_asid, compare, st_hi, st_lo,
        cause_bd, cause_ce, cause_ip7, cause_sw, cause_code, epc,
        cfg_ep, cfg_be, cfg_k0, lladdr, watchlo_hi, watchlo_rw, watchhi,
        perr, taglo, errorepc, latch, cp2
    };

    // The pipelined front end's capture (`DO_PIPE` only): the fetch pointer,
    // the IF/ID register and the refill/stream flags as one scalar word, in
    // the order the restore list repeats; then the branch-target buffer's
    // valid bits, its sixteen tags and its sixteen targets. The two buffer
    // ARRAYS are read combinationally only when the save-state is armed
    // (`SS_ENABLE`), and read zero otherwise — because reading all sixteen
    // entries is what would force them out of distributed RAM into
    // flip-flops, and a consumer that does not use the save-state must pay
    // nothing (this is the same reason the register file and the TLB entries
    // stream through addressed ports rather than riding `ss_o`). At
    // SS_ENABLE = 0 the whole region reads zero; the output is unread there
    // anyway, so `ss_o` folds away and the buffer stays RAM. The scalar
    // flip-flops are read directly — they are flip-flops in any case.
    generate if (DO_PIPE) begin : g_pipe_ss
        assign ss_o[SS_PIPE +: SS_PIPE_SCW] = {
            ff_pc, ff_pc_q, rp_tgt, rp_pend,
            id_word, id_pc, id_ok, id_v, pipe_refill, str_q
        };
        assign ss_o[SS_PIPE_BTBV +: SS_PIPE_BTBVW] = SERIAL ? {8'd0, id_match, lanes, ir_ops} : btb_v;
        // The buffer array reads must be *structurally* absent at
        // SS_ENABLE = 0 — gating the value is not enough, because the
        // RAM-inference pass sees the sixteen reads before the gate folds —
        // so they are a generate, and the region reads zero otherwise.
        if (SS_ENABLE != 0 && !SERIAL) begin : g_btb_cap
            genvar gi;
            for (gi = 0; gi < 16; gi = gi + 1) begin : g_btb
                assign ss_o[SS_PIPE_BTBT + gi*BTB_TAGW +: BTB_TAGW] = btb_tag[gi];
                assign ss_o[SS_PIPE_BTBG + gi*30       +: 30]       = btb_target[gi];
            end
        end else begin : g_btb_zero
            assign ss_o[SS_PIPE_BTBT +: SS_PIPE_TAGW + SS_PIPE_TGTW] =
                {(SS_PIPE_TAGW + SS_PIPE_TGTW){1'b0}};
        end
    end endgenerate

    // -----------------------------------------------------------------
    // The adder, the comparisons and the shifter.
    // -----------------------------------------------------------------
    // The logic unit only sees SPECIAL or zero-extended immediates.
    // The adder only sees SPECIAL or sign-extended immediates.
    wire [63:0] opb = op == 6'd0 ? b : {48'd0, imm};
    wire [63:0] arg = ops[2] ? b : simm;
    // Of SPECIAL operations using the adder, SUB, DSUB and SLT
    // set fn[1], and ordered traps set fn[4]. For immediates only
    // REGIMM traps and SLTI/SLTIU subtract.
    wire negate = ops[3];
    wire [63:0] addb  = negate ? ~arg : arg;
    wire [64:0] sum65 = {1'b0, a} + {1'b0, addb} + {64'd0, negate};
    wire [63:0] sum   = sum65[63:0];
    wire        ltu   = ~sum65[64];
    wire        lt    = (a[63] != arg[63]) ? a[63] : sum[63];
    wire        eq    = (a == b);
    wire        ov32  = (a[31] == addb[31]) & (sum[31] != a[31]);
    wire        ov64  = (a[63] == addb[63]) & (sum[63] != a[63]);
    wire        a_zero = (a == 64'd0);

    // SPECIAL's shifts: bit 2 of the function says the amount is a
    // register, bits 1:0 the direction, and the 64-bit ones are 20 to
    // 23 and 56 to 63, the last four of which add 32 to the amount.
    wire        sh_64   = (fn[5:3] == 3'b111) | (fn[5:3] == 3'b010);
    wire        sh_var  = ~fn[5] & fn[2];
    wire        sh_p32  = fn[5] & fn[2];
    wire        sh_left = (fn[1:0] == 2'b00);
    wire        sh_arith = fn[0];
    wire [5:0]  shamt   = sh_var ? {sh_64 & a[5], a[4:0]} : {sh_p32, sa};
    wire [63:0] shl     = b << shamt;
    // A 32-bit logical shift sees a zero-extended word. A 32-bit
    // arithmetic one sees all 64 bits, which is the part's fault and
    // is kept (README.md).
    wire [64:0] shr_in  = (sh_64 | sh_arith) ? {sh_arith & b[63], b}
                                             : {33'd0, b[31:0]};
    wire [64:0] shr65   = $signed(shr_in) >>> shamt;
    wire [63:0] sh_raw  = sh_left ? shl : shr65[63:0];
    wire [63:0] sh_res  = sh_64 ? sh_raw : {{32{sh_raw[31]}}, sh_raw[31:0]};

    wire fp_cond;
    reg  cond;
    always @(*) begin
        case (d_cond)
            C_EQ:    cond = eq;
            C_NE:    cond = ~eq;
            C_LEZ:   cond = a[63] | a_zero;
            C_GTZ:   cond = ~(a[63] | a_zero);
            C_LTZ:   cond = a[63];
            C_GEZ:   cond = ~a[63];
            C_FPT:   cond = fp_cond;
            C_FPF:   cond = ~fp_cond;
            default: cond = 1'b1;
        endcase
    end

    // -----------------------------------------------------------------
    // The program counter. A link and a branch target are counted from
    // the delay slot, which is `npc` — and is not pc + 4 when this
    // instruction is itself in the slot of a taken branch.
    // -----------------------------------------------------------------
    wire [63:0] npc4     = npc + 64'd4;
    wire [63:0] npc8     = npc + 64'd8;
    wire [63:0] rel_tgt  = npc + {simm[61:0], 2'b00};
    wire [63:0] abs_tgt  = {npc[63:28], ir_use[25:0], 2'b00};
    wire [63:0] br_tgt   = d_jreg ? a : d_jabs ? abs_tgt : rel_tgt;
    wire        taken    = d_branch & cond;
    wire        nullify  = d_branch & d_likely & ~cond;
    wire [63:0] eret_tgt = st_erl ? errorepc : epc;

    // -----------------------------------------------------------------
    // Addresses: which segment, and the TLB.
    // -----------------------------------------------------------------
    wire        use_pc = (state == S_FETCH) | ((state == S_TLB) & (tlb_for == T_FETCH));
    wire [63:0] fpc    = peek ? npc : pc;
    wire [63:0] xva    = use_pc ? fpc : maddr;

    // A refill uses the XTLB vector when the current mode's own X bit
    // is set.
    wire       seg_xtlb = m_user ? st_ux : m_sup ? st_sx : st_kx;

    // Which segment an address is in is worked out a state before the
    // address is used, and kept beside it: for a load or a store out of
    // the adder in EXEC, as `maddr` is; for a fetch out of the program
    // counter the instruction in flight will leave behind — `npc` — and,
    // when that is not where it went or the mode it was judged in is not
    // the mode any more, out of the program counter itself for the one
    // clock FETCH then waits (`fs_good`). Worked out in the state that
    // uses it, it was the first third of the latest paths in the core.
    wire        k0_on = (cfg_k0[2:0] != 3'd2);
    wire        ahead = ~use_pc;
    wire [63:0] fs_va = ahead ? npc : fpc;
    wire        fs_bad_d, fs_direct_d, fs_c_d, fs_k_d;
    wire        ms_bad_d, ms_direct_d, ms_c_d, ms_k_d;
    reg         fs_bad, fs_direct, fs_c, fs_k, fs_good;
    reg         ms_bad, ms_direct, ms_c, ms_k;

    vr4300_seg u_fseg (
        .va(fs_va), .user(m_user), .sup(m_sup), .ux(st_ux), .sx(st_sx),
        .kx(st_kx), .erl(st_erl), .k0_on(k0_on),
        .bad(fs_bad_d), .direct(fs_direct_d), .cached(fs_c_d), .k(fs_k_d)
    );
    vr4300_seg u_mseg (
        .va(sum), .user(m_user), .sup(m_sup), .ux(st_ux), .sx(st_sx),
        .kx(st_kx), .erl(st_erl), .k0_on(k0_on),
        .bad(ms_bad_d), .direct(ms_direct_d), .cached(ms_c_d), .k(ms_k_d)
    );

    wire        seg_bad    = use_pc ? fs_bad    : ms_bad;
    wire        seg_direct = use_pc ? fs_direct : ms_direct;
    // An unmapped address that is cached; and one in kseg0 or kseg1,
    // whose top three bits go.
    wire        seg_c      = use_pc ? fs_c      : ms_c;
    wire        seg_k      = use_pc ? fs_k      : ms_k;
    wire [31:0] seg_pa     = seg_k ? {3'b000, xva[28:0]} : xva[31:0];
    wire seg_mapped = ~seg_bad & ~seg_direct;

    // The TLB is searched for the address in hand, or for EntryHi, in
    // the state before TLB — FETCH or MEM finding it needs a
    // translation, EXEC decoding TLBP — and answers in TLB.
    // Only TLBP consumes a lookup started in an execute state. Offer
    // EntryHi throughout execute so decode does not feed every entry.
    // Both execute states are odd. Of the other two lookup
    // owners, only MEM sets bit 1. Avoid sending a state decoder
    // across the TLB. Keep the inactive lookup word in scan mode.
    wire q_entry = SS_ENABLE != 0 && !SERIAL ? (state != S_FETCH && state != S_MEM) : state[0];
    wire [28:0] lookup = q_entry ? {ehi_r, ehi_vpn2}
                       : state[1] ? {maddr[63:62], maddr[39:13]}
                       :            {fpc[63:62], fpc[39:13]};
    wire        tlb_we;
    wire [4:0]  tlb_widx;
    wire        tlb_hit;
    wire [4:0]  tlb_hidx;
    wire [5:0]  tr_mask;
    wire [1:0]  tr_r;
    wire [26:0] tr_vpn2;
    wire [7:0]  tr_asid;
    wire        tr_g;
    wire [24:0] tr_lo0;
    wire [24:0] tr_lo1;

    // An entry keeps one bit per pair of PageMask bits: the upper.
    wire [5:0] pm_pairs = {pagemask[11], pagemask[9], pagemask[7],
                           pagemask[5],  pagemask[3], pagemask[1]};

    wire [SS_TLB_W-1:0] tlb_ss_o;

    vr4300_tlb #(.SS_ENABLE (SS_ENABLE)) u_tlb (
        .clk       (clk),
        .rst_n     (rst_n),
        .ce        (ce),
        .ss_o      (tlb_ss_o),
        .ss_i      (ss_i[SS_TLB +: SS_TLB_W]),
        .ss_we     (ss_we),
        .save_addr (tlb_save_addr),
        .save_we   (tlb_save_we),
        .save_din  (tlb_save_din),
        .save_dout (tlb_save_dout),
        .we        (tlb_we),
        .widx      (tlb_widx),
        .wmask     (pm_pairs),
        .wr        (ehi_r),
        .wvpn2     (ehi_vpn2),
        .wasid     (ehi_asid),
        .wg        (entrylo0[0] & entrylo1[0]),
        .wlo0      (entrylo0[25:1]),
        .wlo1      (entrylo1[25:1]),
        .lr        (lookup[28:27]),
        .lvpn2     (lookup[26:0]),
        .lasid     (ehi_asid),
        .hit       (tlb_hit),
        .hidx      (tlb_hidx),
        .raddr_sel (state == S_TLB),
        .ridx      (index_i[4:0]),
        .rmask     (tr_mask),
        .rr        (tr_r),
        .rvpn2     (tr_vpn2),
        .rasid     (tr_asid),
        .rg        (tr_g),
        .rlo0      (tr_lo0),
        .rlo1      (tr_lo1)
    );

    // The page is as large as the run of mask pairs set from the
    // bottom; the address bit just above it picks the frame, and the
    // bits below it pass through.
    wire [5:0] run = {&tr_mask[5:0], &tr_mask[4:0], &tr_mask[3:0],
                      &tr_mask[2:0], &tr_mask[1:0], tr_mask[0]};
    wire       odd = run[5] ? xva[24] : run[4] ? xva[22] : run[3] ? xva[20]
                   : run[2] ? xva[18] : run[1] ? xva[16] : run[0] ? xva[14]
                   :          xva[12];
    wire [24:0] t_lo  = odd ? tr_lo1 : tr_lo0;
    wire [11:0] t_off = {run[5], run[5], run[4], run[4], run[3], run[3],
                         run[2], run[2], run[1], run[1], run[0], run[0]};
    wire [19:0] t_pfn = {t_lo[24:17], (t_lo[16:5] & ~t_off) | (xva[23:12] & t_off)};

    wire [31:0] x_pa = seg_mapped ? {xl_pfn, xva[11:0]} : seg_pa;

    // -----------------------------------------------------------------
    // FETCH: what happens between instructions, and the fetch.
    // -----------------------------------------------------------------
    // Fetches and data reads share the result from the bus or cache.
    wire        fetch_ready, data_ready;
    wire [31:0] a_rdata;
    wire        c_idle;
    wire in_fetch = (state == S_FETCH);
    wire f_nmi    = in_fetch & ~fetch_busy & ~peek & c_idle & (nmi_pend | (nmi & ~nmi_q));
    wire f_int    = in_fetch & ~fetch_busy & ~peek & c_idle & ~f_nmi & irq_now;
    wire f_free   = in_fetch & ~f_nmi & ~f_int;
    wire f_adr    = (fpc[1:0] != 2'b00) | seg_bad;
    wire f_miss   = seg_mapped & xl_ok & ~xl_hit;
    wire f_inv    = seg_mapped & xl_ok & xl_hit & ~xl_v;
    wire f_bad    = f_free & fs_good & (f_adr | f_miss | f_inv);
    wire f_fault  = f_bad & ~peek;
    wire f_need   = f_free & fs_good & ~f_adr & seg_mapped & ~xl_ok;
    wire f_go     = f_free & fs_good & ~f_adr & (~seg_mapped | (xl_ok & xl_hit & xl_v));

    // The peek: a word that cannot be read counts as none, and Cause.CE
    // is the coprocessor number of a COPz instruction, else zero.
    wire        pk_take = peek & (f_bad | (f_go & fetch_ready));
    wire [31:0] pk_word = f_bad ? 32'd0 : a_rdata;
    wire [1:0]  pk_ce   = (pk_word[31:28] == 4'b0100) ? pk_word[27:26] : 2'd0;

    // -----------------------------------------------------------------
    // EXEC: the exceptions an instruction raises by itself.
    // -----------------------------------------------------------------
    wire e_ri    = d_ri | (d_wide & ~wide_ok);
    wire trap_eq = (a == (op == 6'd1 ? simm : b));
    wire e_tr    = d_trap & (((d_cond == C_LT) && lt)
                             || ((d_cond == C_GE) && !lt)
                             || ((d_cond == C_LTU) && ltu)
                             || ((d_cond == C_GEU) && !ltu)
                             || ((d_cond == C_EQ) && trap_eq)
                             || ((d_cond == C_NE) && !trap_eq));
    wire e_ov    = (d_ovf & ov32) | (d_ovf64 & ov64);
    // In mode 2, check signed overflow and conditional traps on a
    // separate edge. The long carry path then ends at one bit instead
    // of driving exception entry, the PC and every write enable.
    // While S_TLB is serving T_ALU there is no address translation.
    // Use its saved result flag xl_ok for the pending fault. As with
    // translation, the retiring or faulting step clears that flag.
    wire e_early = d_cpu | e_ri | d_sys | d_brk;
    wire checked = DO_PIPE && state == S_TLB && tlb_for == T_ALU;
    wire defer = DO_PIPE && (d_trap || d_ovf || d_ovf64);
    wire e_any   = e_early | (!DO_PIPE && (e_tr | e_ov));
    // A missed overlapped word decodes to garbage, so none of its
    // exceptions are real: `cf_squash` takes them out (constant 0 off the
    // cached overlap, where `e_fault` is its old self).
    wire e_fault = (in_exec & e_any & ~cf_squash) | (checked & xl_ok);
    wire [4:0] e_code = d_cpu ? X_CPU : e_ri ? X_RI : d_sys ? X_SYS
                      : d_brk ? X_BP  : (DO_PIPE ? d_trap : e_tr) ? X_TR : X_OV;
    wire [1:0] e_ce   = d_cpu ? d_cpu_ce : e_ri ? d_ri_ce : 2'd0;

    // -----------------------------------------------------------------
    // The interrupt and NMI gate, when a prefetched instruction enters
    // EXEC without passing through FETCH. FETCH takes an interrupt or an
    // NMI between instructions, before the one it would fetch; with the
    // fetch overlapped, EXEC is that boundary instead, so the same test is
    // made here and preempts the instruction in hand. An instruction that
    // came the ordinary way through FETCH already passed that gate, and
    // nothing an interrupt or an NMI depends on changes between a fetch and
    // the execute that follows it — `irq` is held across an instruction,
    // Count and Status move only on a step — so this fires only for one
    // that did not, which is what the corpus on a bus that makes it wait
    // holds. Dead (constant 0) when prefetch is off; armed for both the bus
    // overlap and the cached one (`DO_ANYPF`). An overlapped word that
    // missed (`cf_squash`) is not a boundary to take an interrupt at — the
    // interrupt stays pending and is taken at the refetch — so it is held
    // off there too.
    wire e_nmi = DO_ANYPF & in_exec & ~cf_squash & (nmi_pend | (nmi & ~nmi_q));
    wire e_int = DO_ANYPF & in_exec & ~cf_squash & ~e_nmi & irq_now;
    wire exec_intr = e_int | e_nmi;
    // A preempted instruction commits nothing and starts no unit, exactly
    // as one the decode faults early (`e_early`) does. Folding `exec_intr`
    // in here, rather than a separate `& ~exec_intr` on each commit enable,
    // keeps those enables to the same number of terms — `e_early` had room
    // — so the suppression adds no lookup-table level to EXEC's commit cone,
    // the core's critical path. Constant `e_early` when prefetch is off.
    wire e_early_pf = e_early | exec_intr;

    // -----------------------------------------------------------------
    // MEM: a load or store.
    // -----------------------------------------------------------------
    wire in_mem  = (state == S_MEM);
    wire in_mem2 = (state == S_MEM2);
    wire m_fpld  = (op == 6'd49) | (op == 6'd53);            // LWC1, LDC1
    wire m_fpst  = (op == 6'd57) | (op == 6'd61);            // SWC1, SDC1
    wire m_cop   = (CACHE != 0) & (op == 6'd47);              // CACHE
    wire m_store = ((op[5:3] == 3'b101) & ~m_cop) | (op == 6'd56) | (op == 6'd60)
                 | (op == 6'd63) | m_fpst;
    // The CACHE operations about a line number, and those for neither
    // cache, translate nothing and so cannot fault.
    wire m_cop_nt = m_cop & (rt[1] | (rt[4:2] < 3'd3));
    wire m_dword = (op == 6'd26) | (op == 6'd27) | (op == 6'd44) | (op == 6'd45)
                 | (op == 6'd52) | (op == 6'd55) | (op == 6'd60) | (op == 6'd63)
                 | (op == 6'd53) | (op == 6'd61);
    wire m_sc    = (op == 6'd56) | (op == 6'd60);
    wire m_ll    = (op == 6'd48) | (op == 6'd52);
    wire m_half  = (op == 6'd33) | (op == 6'd37) | (op == 6'd41);
    wire m_word  = (op == 6'd35) | (op == 6'd39) | (op == 6'd43)
                 | (op == 6'd48) | (op == 6'd56) | (op == 6'd49) | (op == 6'd57);
    wire m_full  = (op == 6'd52) | (op == 6'd55) | (op == 6'd60) | (op == 6'd63)
                 | (op == 6'd53) | (op == 6'd61);
    wire [2:0] m_align = m_full ? 3'b111 : m_word ? 3'b011 : m_half ? 3'b001 : 3'b000;

    wire m_adr   = ((maddr[2:0] & m_align) != 3'b000) | seg_bad;
    wire m_miss  = seg_mapped & xl_ok & ~xl_hit;
    wire m_inv   = seg_mapped & xl_ok & xl_hit & ~xl_v;
    wire m_mod   = seg_mapped & xl_ok & xl_hit & xl_v & m_store & ~xl_d;
    wire m_fault = in_mem & ~m_cop_nt & (m_adr | m_miss | m_inv | m_mod);
    wire m_need  = in_mem & ~m_cop_nt & ~m_adr & seg_mapped & ~xl_ok;
    wire m_ready = in_mem & ~m_adr & (~seg_mapped | (xl_ok & xl_hit & xl_v & ~m_mod));
    wire [4:0] m_code = m_adr ? (m_store ? X_ADES : X_ADEL)
                      : m_mod ? X_MOD
                      :         (m_store ? X_TLBS : X_TLBL);

    // Reverse endian: Status.RE in user mode makes memory little-endian,
    // which on this bus is the byte at address A being the one at A ^ 7,
    // the halfword the one at A ^ 6, the word the one at A ^ 4 and the
    // doubleword where it was; and the unaligned loads and stores are
    // their big-endian selves at A ^ 7 (README.md, "Reverse endian").
    // Only where in its doubleword an access lands is changed — never
    // what is checked, translated or reported, and never the line.
    wire [2:0] re_x = ~m_re ? 3'd0 : m_full ? 3'd0 : m_word ? 3'd4
                    : m_half ? 3'd6 : 3'd7;
    // Resolve lane selection alongside the effective address. The
    // instruction and Status stay put through translation and both
    // memory beats. A restored operation derives it from the saved pair.
    wire [2:0] ea = SS_ENABLE != 0 && !SERIAL ? (maddr[2:0] ^ re_x) : lanes;
    wire [1:0] bo  = ea[1:0];
    wire [2:0] bo8 = ea[2:0];

    wire [31:0] fp_st_word;
    wire [63:0] fp_st_long;

    // What a store puts on the bus.
    reg [31:0] st_w1;
    reg [3:0]  st_be1;
    reg [63:0] st_dw;
    reg [7:0]  st_be8;
    always @(*) begin
        st_w1  = b[31:0];
        st_be1 = 4'b1111;
        st_dw  = b;
        st_be8 = 8'hFF;
        case (op)
            // A byte or a halfword goes out as the register shifted into
            // its place, with what was above it gone and zeros below —
            // not the byte in every lane. A memory, which takes only the
            // lanes enabled, cannot tell; what is on the bus besides
            // memory takes the whole word, and the part's is this one
            // (README.md, "The bus").
            6'd40: begin                                   // SB
                st_w1  = b[31:0] << {~bo, 3'b000};
                st_be1 = 4'b1000 >> bo;
            end
            6'd41: begin                                   // SH
                st_w1  = bo[1] ? b[31:0] : {b[15:0], 16'd0};
                st_be1 = bo[1] ? 4'b0011 : 4'b1100;
            end
            6'd42: begin                                   // SWL
                st_w1  = b[31:0] >> {bo, 3'b000};
                st_be1 = 4'b1111 >> bo;
            end
            6'd46: begin                                   // SWR
                st_w1  = b[31:0] << {~bo, 3'b000};
                st_be1 = 4'b1111 << ~bo;
            end
            6'd44: begin                                   // SDL
                st_dw  = b >> {bo8, 3'b000};
                st_be8 = 8'hFF >> bo8;
            end
            6'd45: begin                                   // SDR
                st_dw  = b << {~bo8, 3'b000};
                st_be8 = 8'hFF << ~bo8;
            end
            6'd57: st_w1 = fp_st_word;                     // SWC1
            6'd61: st_dw = fp_st_long;                     // SDC1
            default: begin
                st_w1 = b[31:0];
            end
        endcase
    end
    wire [3:0]  be_first  = m_dword ? st_be8[7:4]  : st_be1;
    wire [31:0] wd_first  = m_dword ? st_dw[63:32] : st_w1;

    wire m_sc_fail = m_sc & ~llbit;
    // Only SDL starting in the second word and SDR ending in the
    // first can leave a beat empty. Keep the mask shifter off ready.
    wire m_skip1   = (op == 6'd44) & ea[2];
    wire m_skip2   = (op == 6'd45) & ~ea[2];
    wire m_bus1    = m_ready & ~m_cop & ~m_sc_fail & ~m_skip1;

    // What a load makes of what came back.
    wire [31:0] w  = a_rdata;
    wire [63:0] dw = {mem_hi, a_rdata};
    wire [7:0]  ld_byte = (bo == 2'd0) ? w[31:24] : (bo == 2'd1) ? w[23:16]
                        : (bo == 2'd2) ? w[15:8]  :                w[7:0];
    wire [15:0] ld_half = bo[1] ? w[15:0] : w[31:16];

    reg [31:0] lwl_w;
    reg [63:0] lwr_v;
    reg [63:0] ldl_v;
    reg [63:0] ldr_v;
    always @(*) begin
        case (bo)
            2'd0:    lwl_w = w;
            2'd1:    lwl_w = {w[23:0], b[7:0]};
            2'd2:    lwl_w = {w[15:0], b[15:0]};
            default: lwl_w = {w[7:0],  b[23:0]};
        endcase
        // Only the load that reaches bit 31 sign-extends; the others
        // leave the register's upper word as it was (README.md).
        case (bo)
            2'd0:    lwr_v = {b[63:8],  w[31:24]};
            2'd1:    lwr_v = {b[63:16], w[31:16]};
            2'd2:    lwr_v = {b[63:24], w[31:8]};
            default: lwr_v = {{32{w[31]}}, w};
        endcase
        case (bo8)
            3'd0:    ldl_v = dw;
            3'd1:    ldl_v = {dw[55:0], b[7:0]};
            3'd2:    ldl_v = {dw[47:0], b[15:0]};
            3'd3:    ldl_v = {dw[39:0], b[23:0]};
            3'd4:    ldl_v = {dw[31:0], b[31:0]};
            3'd5:    ldl_v = {dw[23:0], b[39:0]};
            3'd6:    ldl_v = {dw[15:0], b[47:0]};
            default: ldl_v = {dw[7:0],  b[55:0]};
        endcase
        case (bo8)
            3'd0:    ldr_v = {b[63:8],  dw[63:56]};
            3'd1:    ldr_v = {b[63:16], dw[63:48]};
            3'd2:    ldr_v = {b[63:24], dw[63:40]};
            3'd3:    ldr_v = {b[63:32], dw[63:32]};
            3'd4:    ldr_v = {b[63:40], dw[63:24]};
            3'd5:    ldr_v = {b[63:48], dw[63:16]};
            3'd6:    ldr_v = {b[63:56], dw[63:8]};
            default: ldr_v = dw;
        endcase
    end

    reg [63:0] ld_val;
    always @(*) begin
        case (op)
            6'd32:   ld_val = {{56{ld_byte[7]}}, ld_byte};         // LB
            6'd36:   ld_val = {56'd0, ld_byte};                    // LBU
            6'd33:   ld_val = {{48{ld_half[15]}}, ld_half};        // LH
            6'd37:   ld_val = {48'd0, ld_half};                    // LHU
            6'd39:   ld_val = {32'd0, w};                          // LWU
            6'd34:   ld_val = {{32{lwl_w[31]}}, lwl_w};            // LWL
            6'd38:   ld_val = lwr_v;                               // LWR
            6'd26:   ld_val = ldl_v;                               // LDL
            6'd27:   ld_val = ldr_v;                               // LDR
            6'd52, 6'd55: ld_val = dw;                             // LLD, LD
            6'd56, 6'd60: ld_val = {63'd0, llbit};                 // SC, SCD
            default: ld_val = {{32{w[31]}}, w};                    // LW, LL
        endcase
    end

    // -----------------------------------------------------------------
    // Multiply and divide.
    // -----------------------------------------------------------------
    wire        md_done;
    wire        md_busy;
    wire [63:0] hi;
    wire [63:0] lo;
    // `exec_intr` preempts the instruction, so it neither commits nor
    // starts a unit: the interrupt or NMI is taken in its place. It rides
    // `e_early_pf` into the enables below; `exec_ok` carries it beside
    // `~e_any` for `commit_exec` and the retire.
    // `cf_squash` rides beside `~exec_intr` and `~e_early_pf`: a missed
    // overlapped word retires nothing and starts no unit, the same as a
    // preempted one, and folds to the old signal off the cached overlap.
    wire        exec_ok = in_exec & ~e_any & ~exec_intr & ~cf_squash;
    wire        exec_go = in_exec & ~e_early_pf & ~cf_squash;

    wire [SS_MD_W-1:0] md_ss_o;

    vr4300_muldiv #(.SS_ENABLE (SS_ENABLE)) u_md (
        .clk   (clk),
        .rst_n (rst_n),
        .ce    (ce),
        .ss_o  (md_ss_o),
        .ss_i  (ss_i[SS_MD +: SS_MD_W]),
        .ss_we (ss_we),
        .start (exec_go & d_md),
        .op    (fn[2:0]),
        .a     (a),
        .b     (b),
        .busy  (md_busy),
        .done  (md_done),
        .wr_hi (exec_go & d_mthi),
        .wr_lo (exec_go & d_mtlo),
        .hi    (hi),
        .lo    (lo)
    );

    // -----------------------------------------------------------------
    // CP0 as MFC0 and DMFC0 read it.
    // -----------------------------------------------------------------
    wire [11:0] pm_spread = {tr_mask[5], tr_mask[5], tr_mask[4], tr_mask[4],
                             tr_mask[3], tr_mask[3], tr_mask[2], tr_mask[2],
                             tr_mask[1], tr_mask[1], tr_mask[0], tr_mask[0]};
    wire [31:0] config_w = {4'h7, cfg_ep, 8'h06, cfg_be, 11'h646, cfg_k0};
    wire [63:0] entryhi  = {ehi_r, 22'd0, ehi_vpn2, 5'd0, ehi_asid};

    reg [63:0] c0_64;       // a 64-bit register, whole
    reg [31:0] c0_32;       // a 32-bit register
    reg        c0_is64;
    always @(*) begin
        c0_64   = 64'd0;
        c0_32   = 32'd0;
        c0_is64 = 1'b0;
        case (rd)
            5'd0:  c0_32 = {index_p, 25'd0, index_i};
            5'd1:  c0_32 = {26'd0, random};
            5'd2:  begin c0_is64 = 1'b1; c0_64 = {34'd0, entrylo0}; end
            5'd3:  begin c0_is64 = 1'b1; c0_64 = {34'd0, entrylo1}; end
            5'd4:  begin
                c0_is64 = 1'b1; c0_64 = {ctx_pte, bad_vpn2[18:0], 4'd0};
            end
            5'd5:  c0_32 = {7'd0, pagemask, 13'd0};
            5'd6:  c0_32 = {26'd0, wired};
            5'd8:  begin c0_is64 = 1'b1; c0_64 = badvaddr; end
            5'd9:  c0_32 = count;
            5'd10: begin c0_is64 = 1'b1; c0_64 = entryhi; end
            5'd11: c0_32 = compare;
            5'd12: c0_32 = status;
            5'd13: c0_32 = cause;
            5'd14: begin c0_is64 = 1'b1; c0_64 = epc; end
            5'd15: c0_32 = 32'h0000_0B22;
            5'd16: c0_32 = config_w;
            // LLAddr is 32 bits and DMFC0 does not sign-extend it.
            5'd17: begin c0_is64 = 1'b1; c0_64 = {32'd0, lladdr}; end
            5'd18: c0_32 = {watchlo_hi, 1'b0, watchlo_rw};
            5'd19: c0_32 = {28'd0, watchhi};
            5'd20: begin
                c0_is64 = 1'b1; c0_64 = {xctx_pte, bad_r, bad_vpn2, 4'd0};
            end
            5'd26: c0_32 = {24'd0, perr};
            5'd27: c0_32 = 32'd0;
            5'd28: c0_32 = {4'd0, taglo, 6'd0};
            5'd29: c0_32 = 32'd0;
            5'd30: begin c0_is64 = 1'b1; c0_64 = errorepc; end
            default: begin c0_is64 = 1'b1; c0_64 = latch; end
        endcase
    end
    wire [63:0] c0_val = c0_is64 ? c0_64 : {{32{c0_32[31]}}, c0_32};
    // MFC0 gives the low word, sign-extended; so do MFC2 and CFC2.
    wire [63:0] cp_raw = d_c2rd ? cp2 : c0_val;
    wire [63:0] cp_val = rs[0] ? cp_raw : {{32{cp_raw[31]}}, cp_raw[31:0]};

    // -----------------------------------------------------------------
    // The result of an instruction that ends in EXEC.
    // -----------------------------------------------------------------
    // CP1.
    wire        fp_done;
    wire        fp_fault;
    wire [63:0] fp_rd_val;
    wire        in_fp = (state == S_FP);

    reg [63:0] ex_val;
    always @(*) begin
        case (d_res)
            R_AND:   ex_val = a & opb;
            R_OR:    ex_val = a | opb;
            R_XOR:   ex_val = a ^ opb;
            R_NOR:   ex_val = ~(a | opb);
            R_SLT:   ex_val = {63'd0, lt};
            R_SLTU:  ex_val = {63'd0, ltu};
            R_LUI:   ex_val = {{32{imm[15]}}, imm, 16'd0};
            R_LINK:  ex_val = npc4;
            R_HI:    ex_val = hi;
            R_LO:    ex_val = lo;
            R_CP:    ex_val = cp_val;
            R_FP:    ex_val = fp_rd_val;
            default: ex_val = 64'd0;
        endcase
    end
    wire [4:0] ex_dest = (d_dest == D_RD) ? rd : (d_dest == D_RT) ? rt
                       : (d_dest == D_RA) ? 5'd31 : 5'd0;

    // -----------------------------------------------------------------
    // Where each kind of instruction ends.
    // -----------------------------------------------------------------
    wire commit_exec  = exec_ok & ~defer & ~d_mem & ~d_md & ~d_tlbp & ~d_fp;
    // Commit for an instruction that ends in EXEC and can raise none of
    // the two exceptions the adder decides — overflow (`e_ov`) and the
    // conditional trap (`e_tr`). It gates on the early exceptions only,
    // so its write-enables do not wait for the 64-bit adder, the
    // comparison and the e_ov/e_tr/e_any cone behind it (which was the
    // core's latest path: the TLB entries' and CP0 registers' write
    // enables, EXEC's commit). Branches, ERET and writes to COP0 and
    // COP2 all clear d_ovf, d_ovf64 and d_trap. For those instructions
    // e_any == e_early and this is identical to commit_exec.
    wire commit_exec_ne = in_exec & ~e_early_pf & ~cf_squash
                        & ~d_mem & ~d_md & ~d_tlbp & ~d_fp;
    // COP0 decodes these functions only when usable. None can
    // also be a memory access, an arithmetic fault or a reserved
    // instruction. Only DMTC0 still needs the 64-bit mode check.
    // Avoid taking the general trap decoder to every TLB entry.
    wire cp0_go = in_exec & ~cf_squash & ~exec_intr;
    wire eret_go = cp0_go & d_eret;
    wire c0_we = cp0_go & d_c0wr & (~rs[0] | wide_ok);
    wire commit_fp    = in_fp & fp_done & ~fp_fault;
    wire commit_md    = (state == S_MD) & md_done;
    wire commit_probe = (state == S_TLB) & (tlb_for == T_PROBE);
    wire mem1_done    = m_bus1 & data_ready;
    wire commit_mem   = (m_ready & ~m_cop & m_sc_fail)
                      | (mem1_done & (~m_dword | m_skip2))
                      | (in_mem2 & data_ready);
    wire commit_cop;
    wire retire       = (checked & ~xl_ok) | commit_exec | commit_md | commit_probe | commit_mem
                      | commit_fp | commit_cop;

    wire take_exc = f_int | e_int | f_fault | e_fault | m_fault | pk_take;

    // The next fetch really being `npc` with the segment and mode
    // unchanged: after none of an exception, an NMI, an ERET, a nullified
    // likely branch, or a write to Status or Config. This is the condition
    // `fs_good` carries to the fetch a state later (and is bit-identical to
    // its old right-hand side when prefetch is off, where `e_int` and
    // `e_nmi` are constant 0); the prefetch reads it now, to use the word
    // it fetched only when that word is the one the next EXEC wants.
    wire fs_redirect = take_exc | f_nmi | e_nmi
                     | eret_go | (commit_exec_ne & nullify)
                     | (c0_we & ((rd == 5'd12) | (rd == 5'd16)));

    // Fetch-during-execute. While a simple EXEC-class instruction runs,
    // read the word at `npc` — its own successor, delay slot or branch
    // target in its turn — onto the bus, when that address is in a direct
    // (unmapped, so no TLB) segment, aligned, and nothing is preempting.
    // `npc` and its segment are what the fetch pre-judges a state early
    // (`ahead`, the `fs_*_d` wires). All of it is constant 0 with prefetch
    // off.
    wire        pf_class = ~d_mem & ~d_md & ~d_tlbp & ~d_fp;
    wire        pf_seg   = fs_direct_d & ~fs_bad_d & (npc[1:0] == 2'b00);
    wire        pf_issue = DO_PF & in_exec & pf_class & pf_seg & ~exec_intr;
    wire [31:0] pf_pa    = fs_k_d ? {3'b000, npc[28:0]} : npc[31:0];
    wire [31:0] pf_addr  = {pf_pa[31:3], pf_pa[2] ^ m_re, 2'b00};
    // Enter EXEC on the prefetched word, skipping FETCH, when this
    // instruction retires in EXEC, the word arrived, and the next fetch is
    // not redirected: then `npc` becomes the program counter and the word
    // is the instruction at it.
    wire        pf_use   = pf_issue & commit_exec & bus_ready & ~fs_redirect;

    // `step`, the commit enable, written so the 64-bit adder's exception
    // cone reaches it only as an OR term rather than through the inverted
    // `~e_any` that `commit_exec`/`exec_ok` carry. In S_EXEC an
    // instruction steps when it either finishes (`commit_exec`, gated by
    // `~e_any`) or faults (`e_fault = in_exec & e_any`); by absorption
    //   (in_exec & ~e_any & G) | (in_exec & e_any) == in_exec & (e_any | G)
    // with G = ~defer & ~d_mem & ~d_md & ~d_tlbp & ~d_fp. This drops the
    // inverter and a level of the serial commit_exec/retire/take_exc cone
    // on the net's worst input while staying bit-identical to
    // `retire | take_exc | f_nmi`. This enable was the console's latest
    // endpoint (`wired_late` and `random`; examples/n64/README.md).
    // `retire` and `take_exc` keep their exact values for the data paths
    // that select on them.
    wire exec_step = in_exec & ~cf_squash & (e_any | (~defer & ~d_mem & ~d_md & ~d_tlbp & ~d_fp));
    wire step = checked | exec_step
              | commit_md | commit_probe | commit_mem | commit_fp | commit_cop
              | f_int | e_int | f_fault | m_fault | pk_take | f_nmi | e_nmi;

    wire [4:0]  ex_code = pk_take ? X_FPE
                        : (f_int | e_int) ? X_INT
                        : f_fault ? (f_adr ? X_ADEL : X_TLBL)
                        : e_fault ? e_code : m_code;
    wire [1:0]  ex_ce   = pk_take ? pk_ce : e_fault ? e_ce : 2'd0;
    wire        ex_addr = f_fault | m_fault;
    wire        ex_refill = (f_fault & ~f_adr & f_miss) | (m_fault & ~m_adr & m_miss);

    // The vector: the bootstrap ones are in the ROM.
    wire [11:0] vec_off = (ex_refill & ~st_exl) ? (seg_xtlb ? 12'h080 : 12'h000)
                                                : 12'h180;
    wire [63:0] vector  = st_bev ? {52'hFFFF_FFFF_BFC00, 12'h200 + vec_off}
                                 : {52'hFFFF_FFFF_80000, vec_off};

    wire mem_writes_reg = (~m_store | m_sc) & ~m_fpld & ~m_cop;
    // Only arithmetic that can overflow needs a late write enable.
    // A conditional trap has no destination. In mode 2 the deferred
    // operation still owns ir, so its destination and result are live.
    wire gpr_commit = in_exec & ~e_early_pf & ~cf_squash
                    & ~d_mem & ~d_md & ~d_tlbp & ~d_fp
                    & (ex_dest != 5'd0);
    assign rf_we = (gpr_commit & (DO_PIPE ? ~defer : ~e_ov))
                 | (checked && !xl_ok && ex_dest != 5'd0)
                 | (commit_mem & mem_writes_reg & (rt != 5'd0));
    // The state selects the load data before the cache answers.
    // Only the enable needs the hit or the memory acknowledgement.
    assign rf_wa = (in_mem | in_mem2) ? rt : ex_dest;
    // Form the other results while the carry propagates. Sums and
    // shifts select zero in ex_val and enter only at the last gate.
    wire        from_mem = in_mem | in_mem2;
    wire        add32 = !from_mem && d_res == R_ADD32;
    wire        add64 = !from_mem && d_res == R_ADD64;
    wire [63:0] other = from_mem ? ld_val : ex_val;
    wire        shifted = !from_mem && d_res == R_SHIFT;
    assign rf_wd = other | ({64{shifted}} & sh_res)
                         | ({64{add64}} & sum)
                         | ({64{add32}} & {{32{sum[31]}}, sum[31:0]});

    // -----------------------------------------------------------------
    // The caches (README.md, "The caches", has the manual's sections).
    //
    // Both are direct mapped, indexed by the virtual address and tagged
    // with the physical frame: 512 lines of eight words of instructions,
    // found by VA(13:5), and 512 lines of four words of data, found by
    // VA(12:4). Data and tags are memories read on a clock edge. The
    // address a lookup will want is given a cycle early — the next
    // instruction's while this one completes, a load's while EXEC adds
    // it up — so that a hit costs no cycle; where that guess was not made
    // or was wrong, `ic_ok` and `dc_ok` say so and the lookup waits one.
    //
    // A miss, and everything the CACHE instruction does, is the work of a
    // sequencer beside the core's own states: write a line back, fill a
    // line, write a tag. The core's state does not move while it runs.
    // -----------------------------------------------------------------
    localparam [2:0] C_IDLE = 3'd0;
    localparam [2:0] C_WBR  = 3'd1;     // the line's first word out of its memory
    localparam [2:0] C_WBW  = 3'd2;     // a word onto the bus, the next one out
    localparam [2:0] C_FILL = 3'd3;
    localparam [2:0] C_TAG  = 3'd4;

    reg [2:0]  cs;
    reg        c_i;         // the instruction cache
    reg [8:0]  c_idx;
    reg [2:0]  c_cnt;
    reg        c_fill;
    reg        c_tagw;
    reg [21:0] c_tag;       // valid, dirty, the frame
    reg [19:0] c_old;       // the frame of the line being written back
    reg [31:4] c_pa;        // the line being filled
    reg        c_cop;       // it is a CACHE instruction's, which then ends
    reg [11:0] ic_ra_q;
    reg        ic_vld;
    reg [10:0] dc_ra_q;
    reg        dc_vld;

    // Without the caches the sequencer is said outright never to run, so
    // that nothing of it is built.
    assign c_idle = (CACHE == 0) | (cs == C_IDLE);
    wire       seq    = ~c_idle;
    wire       c_wbw  = seq & (cs == C_WBW);
    wire       c_fst  = seq & (cs == C_FILL);
    wire [2:0] c_last = c_i ? 3'd7 : 3'd3;
    wire       c_end  = (c_cnt == c_last);

    // What the core wants, and whether it is cached.
    wire acc_want = f_go | m_bus1 | in_mem2;
    wire acc_c    = (CACHE != 0) & (seg_mapped ? ~xl_nc : seg_c);
    wire acc_bus  = acc_want & ~acc_c;
    wire acc_hit  = acc_want & acc_c & c_idle;

    // The lookups.
    wire [10:0] d_need = in_mem2 ? {maddr[12:3], 1'b1}
                       : m_dword ? {maddr[12:3], 1'b0} : {maddr[12:3], ea[2]};
    // The instruction's lookup was of the address `fs_good` vouches for
    // — the two are chosen alike — so a fetch that goes ahead finds the
    // right line out whenever the memory was not the sequencer's.
    wire ic_ok  = ic_vld;
    wire ic_cok = ic_vld & (ic_ra_q[11:3] == maddr[13:5]);   // for CACHE
    wire dt_ok  = dc_vld & (dc_ra_q[10:2] == maddr[12:4]);
    wire dd_ok  = dc_vld & (dc_ra_q == d_need);
    // (Comparing a tag with each of the three frames `x_pa` can be, at
    // once, with the segment's decode only picking the answer, was tried
    // to shorten the path from a hit to the program counter. The routed
    // estimate was 15.77 ns with it and 15.77 without, so it is not here.)
    // Compare each tag with its own address. The shared x_pa mux
    // includes a TLB state check that neither cache hit needs.
    wire [19:0] i_frame = !fs_direct ? xl_pfn
                          : fs_k ? {3'b000, fpc[28:12]} : fpc[31:12];
    wire i_hit  = ic_tq[20] & (ic_tq[19:0] == i_frame);
    wire [19:0] d_frame = !ms_direct ? xl_pfn
                          : ms_k ? {3'b000, maddr[28:12]} : maddr[31:12];
    wire d_hit  = dt_q[21] & (dt_q[19:0] == d_frame);

    // -----------------------------------------------------------------
    // The cached fetch overlap (`DO_CPF`).
    //
    // The instruction cache already reads the next instruction's line
    // during this EXEC (`ahead`, `ic_ra = npc`), but its data and tag land
    // the edge after. So instead of spending a FETCH clock to latch them,
    // the core enters the overlapped EXEC (`S_EXEC_FWD`) and decodes
    // straight from `ic_q`. `cf_enter` is the decision, taken at a retiring
    // EXEC: the next fetch must be `npc`, in a direct (unmapped, so no TLB)
    // segment, aligned, and not redirected — exactly the conditions the bus
    // overlap's `pf_issue`/`pf_use` demand, so a delay slot and a branch
    // target overlap too, and an ERET, a nullified likely branch, a Status
    // or Config write, or an exception all fall back to FETCH.
    //
    // Whether that word is actually in the cache is not known until its tag
    // is out — this cycle, not the retiring one — so entry is speculative.
    // `cf_pa` is the fetched address's frame (the segment was judged a
    // state early into `fs_k`, as `pc`'s), and `cf_hit` compares the tag the
    // lookahead produced. A miss (`cf_squash`) discards the cycle and the
    // core fetches for real; the speculative cache read altered nothing.
    wire [31:0] cf_pa  = fs_k ? {3'b000, pc[28:0]} : pc[31:0];
    wire        cf_hit = ic_vld & ic_tq[20] & (ic_tq[19:0] == cf_pa[31:12]);

    // -----------------------------------------------------------------
    // The pipelined front end's guard and predictor (`DO_PIPE`).
    //
    // In `S_EXEC_FWD` the word being decoded is the fabric register
    // `ir`, loaded from the same fetch as `id_word` for `id_pc`.
    // EXEC may commit it only when it is the instruction the program
    // counter wants and it hit the cache: `pipe_ready`. When it is the
    // wanted address but missed (`pipe_miss`) the line must be filled, which
    // the ordinary FETCH does. Any other guard failure is the stream not yet
    // holding `pc` — a misprediction or the two-cycle refill after one — and
    // the core bubbles in `S_EXEC_FWD` while the stream, re-pointed at `pc`,
    // catches up; no architectural effect, the same squash a cache miss
    // takes. `id_word`/`id_pc` are always a coherent (address, word) pair —
    // `ff_pc_q` tracks the address the cache actually read — so a matching
    // `id_pc` can never pass a stale word to EXEC.
    wire        pipe_pc_ok = (id_pc == pc[31:2]);
    // Judge the word entering ID against both possible successors
    // while the cache checks its tag. A bubble keeps pc. Everything
    // that can retire into S_EXEC_FWD advances to npc, even after
    // holding this slot across a multi-cycle operation. Redirects go
    // through FETCH, which invalidates the slot. An invalid slot still
    // uses the original comparison to clear the refill flag below.
    // A scan restore can supply an arbitrary ID pair, so that build
    // keeps the comparison on the captured addresses.
    wire        guard_match = (SS_ENABLE != 0 && !SERIAL) ? pipe_pc_ok : id_match;
    wire        pipe_ready = DO_PIPE & id_v & id_ok & guard_match;
    wire        pipe_miss  = DO_PIPE & id_v & guard_match & ~id_ok;
    assign      cf_squash  = cfwd & (DO_PIPE ? ~pipe_ready : ~cf_hit);
    // The stream does not hold `pc` and this is not a cache miss: a
    // misprediction. Re-point the stream at `pc`, once (`pipe_refill` holds
    // off a second until the stream arrives), and bubble meanwhile.
    wire        pipe_resync = DO_PIPE & cfwd & cf_squash & ~pipe_miss
                            & ~pipe_refill;

    // The next-address predictor: a small direct-mapped branch target
    // buffer, keyed on the fetched word address, holding the target of a
    // branch or jump last seen taken there. A hit makes the stream fetch
    // that target one fetch after the branch — after the delay slot — which
    // is why a correctly predicted taken transfer costs no bubble. The
    // guard above catches every wrong prediction, so it is a pure hint for
    // correctness; it is carried in the save-state only to make a restore
    // clock-exact (an unsaved cold BTB would mispredict and bubble until it
    // relearnt, resuming to identical results on a different clock trace).
    // `BTB_IDX`/`BTB_TAGW` are defined with the save-state layout above.
    wire [BTB_IDX-1:0]  btb_look_ix = ff_pc[2+BTB_IDX-1 : 2];
    wire [BTB_TAGW-1:0] btb_look_tag = ff_pc[31 : 2+BTB_IDX];
    wire                btb_hit = btb_v[btb_look_ix]
                               & (btb_tag[btb_look_ix] == btb_look_tag);
    wire [31:2]         btb_tgt = btb_target[btb_look_ix];

    // The hit of the word the stream fetched last cycle (`ff_pc_q`), from
    // this cycle's tag, which is that line's: a cached-direct (kseg0) frame
    // is {3'b000, a[28:12]}. Paired with the word on the same edge into the
    // IF/ID register, so `id_ok` and `id_word` always describe one fetch.
    wire nid_ok = ic_vld & ic_tq[20] & (ic_tq[19:0] == {3'b000, ff_pc_q[28:12]});

    // `fs_c_d` as well: an uncached fetch (kseg1, the boot ROM and the
    // console's I/O) is never in the instruction cache, so overlapping it
    // would only speculate a certain miss and pay for the recovery. Those
    // take the ordinary FETCH onto the bus, as they did. Mode 2 enters the
    // same S_EXEC_FWD as mode 1 and lets the guard sort the cycle out.
    wire        cf_next = fs_direct_d & ~fs_bad_d & fs_c_d & (npc[1:0] == 2'b00);
    // Hold the word after an ordinary data access, a multiply or divide,
    // a deferred check or a floating-point instruction. These leave
    // the instruction cache intact. CACHE must return through FETCH. An FP exception needs
    // the real lookahead at npc for its peek.
    // The stream's tag check assumes the kseg0 physical frame.
    wire        pipe_hold = DO_PIPE && cf_next && fs_k_d && ((in_mem && !m_cop)
                           || in_mem2 || checked || state == S_MD || (in_fp && !fp_fault));
    wire        cf_enter = ((DO_CPF | DO_PIPE) & commit_exec & cf_next & ~fs_redirect)
                         | (pipe_hold & (commit_mem | commit_md | commit_fp | (checked & ~xl_ok)));

    wire f_hit   = acc_hit & in_fetch & ic_ok & i_hit;
    wire f_cmiss = acc_hit & in_fetch & ic_ok & ~i_hit;
    wire l_hit   = acc_hit & ~in_fetch & ~m_store & dd_ok & d_hit;
    wire s_hit   = acc_hit & ~in_fetch & m_store & dt_ok & d_hit;
    wire d_cmiss = acc_hit & ~in_fetch & dt_ok & ~d_hit;

    // The cache tags are synchronous. Keep the instruction match off
    // the data retirement path and the data match off the fetch path.
    assign fetch_ready = acc_c ? f_hit : (bus_ready & c_idle);
    assign data_ready  = acc_c ? (l_hit | s_hit) : (bus_ready & c_idle);
    assign a_rdata = ~acc_c ? bus_rdata : in_fetch ? ic_q : dc_q;

    // The CACHE instruction, once its address is translated (if it has
    // one to translate) and the line's tag is out.
    wire        cop_d    = rt[0];
    wire [2:0]  cop_op   = rt[4:2];
    wire        cop_fire = in_mem & m_cop & c_idle & (m_cop_nt | m_ready)
                         & (cop_d ? dt_ok : ic_cok);
    wire        cop_v    = cop_d ? dt_q[21] : ic_tq[20];
    wire        cop_dty  = cop_d & dt_q[20];
    wire [19:0] cop_frm  = cop_d ? dt_q[19:0] : ic_tq[19:0];
    wire        cop_hit  = cop_v & (cop_frm == x_pa[31:12]);
    reg         cop_wb;
    reg         cop_fill;
    reg         cop_tagw;
    reg  [21:0] cop_tag;
    reg         cop_load;
    always @(*) begin
        cop_wb   = 1'b0;
        cop_fill = 1'b0;
        cop_tagw = 1'b0;
        cop_tag  = {2'b00, cop_frm};
        cop_load = 1'b0;
        if (~rt[1]) begin
            case (cop_op)
                // Index_Invalidate; Index_Write_Back_Invalidate.
                3'd0: begin cop_wb = cop_v & cop_dty; cop_tagw = 1'b1; end
                3'd1: cop_load = 1'b1;                      // Index_Load_Tag
                // Index_Store_Tag: a state of 2 is valid, and for data
                // clean; of 3, for data, dirty.
                3'd2: begin
                    cop_tagw = 1'b1;
                    cop_tag  = {taglo[1], cop_d & taglo[1] & taglo[0], taglo[21:2]};
                end
                // Create_Dirty_Exclusive: the line is this address's and
                // dirty, with nothing read; what was there goes out first.
                3'd3: if (cop_d) begin
                    cop_wb   = ~cop_hit & cop_v & cop_dty;
                    cop_tagw = 1'b1;
                    cop_tag  = {2'b11, x_pa[31:12]};
                end
                3'd4: cop_tagw = cop_hit;                   // Hit_Invalidate
                // Fill; Hit_Write_Back_Invalidate.
                3'd5: if (cop_d) begin
                    cop_wb = cop_hit & cop_dty; cop_tagw = cop_hit;
                end else begin
                    cop_fill = 1'b1; cop_tagw = 1'b1;
                    cop_tag  = {2'b10, x_pa[31:12]};
                end
                // Hit_Write_Back: data if it is dirty, and then it is
                // clean; instructions always.
                3'd6: if (cop_d) begin
                    cop_wb = cop_hit & cop_dty; cop_tagw = cop_hit & cop_dty;
                    cop_tag = {2'b10, cop_frm};
                end else begin
                    cop_wb = cop_hit;
                end
                default: ;
            endcase
        end
    end
    assign commit_cop = ~c_idle & (cs == C_TAG) & c_cop;

    // The memories' addresses. A lookup of an instruction is of the one
    // being fetched while FETCH waits for it, and in every other state of
    // the one after this: a guess, made from nothing that arrives late,
    // and wrong when this instruction faults, returns or nullifies its
    // slot — which `fs_good` sees, and the fetch waits a clock. The
    // guess is not reversed for Status.RE: user mode's instructions are
    // all mapped, a mapped fetch goes by way of TLB, and from there the
    // address asked is the program counter's own, reversed. (Asking
    // only once the instruction is known to complete was written first.
    // It hung these memories' address off the latest signal in the core,
    // and the routed estimate was 17.10 ns, ending at this address; as
    // it is now, 15.77.) For data it is the address EXEC is adding up,
    // else the word wanted.
    // Written back, a line's next word is asked for as this one is taken.
    wire [2:0]  c_nx    = (c_wbw & bus_ready) ? c_cnt + 3'd1 : c_cnt;
    // Mode 2's fetch stream presents its two-ahead address `ff_pc` during
    // EXEC (where the cache read port is free), so the word is latched into
    // `id_word` the cycle before EXEC reads it. Repeat the last address
    // while holding the stream across a multi-cycle instruction.
    wire [11:0] ic_ra   = seq                 ? {c_idx, c_nx}
                        : (in_mem & m_cop)    ? {maddr[13:5], 3'd0}
                        : (DO_PIPE & in_exec) ? ff_pc[13:2]
                        : pipe_hold           ? ff_pc_q[13:2]
                        : ahead               ? npc[13:2]
                        :                       {fpc[13:3], fpc[2] ^ m_re};
    wire [10:0] dc_ra   = seq     ? {c_idx, c_nx[1:0]}
                        : in_exec ? {sum[12:3], sum[2] ^ re_x[2]} : d_need;
    wire        c_beat  = c_fst & bus_ready;
    wire        ic_we   = c_beat & c_i;
    wire        it_we   = seq & (cs == C_TAG) & c_tagw & c_i;
    wire [3:0]  s_be    = in_mem2 ? st_be8[3:0] : be_first;
    wire [3:0]  dc_we   = (c_beat & ~c_i) ? 4'b1111 : s_hit ? s_be : 4'b0000;
    wire [10:0] dc_wa   = seq ? {c_idx, c_cnt[1:0]} : d_need;
    wire [31:0] dc_wd   = seq ? bus_rdata : in_mem2 ? st_dw[31:0] : wd_first;
    wire        dt_we   = (seq & (cs == C_TAG) & c_tagw & ~c_i) | s_hit;
    wire [8:0]  dt_wa   = seq ? c_idx : maddr[12:4];
    wire [21:0] dt_wd   = seq ? c_tag : {2'b11, x_pa[31:12]};

    wire aux_active = (SS_ENABLE != 0) && !ce;
    wire aux_reg = aux_active && aux_save_bank == 2'd1;
    wire aux_fpu = aux_reg && aux_save_addr < 11'd36;
    wire aux_latch = aux_reg && aux_save_addr == 11'd36;
    wire scan = aux_active && aux_save_bank[1];
    wire [127:0] fpu_save_rd;
    wire fpu_idle;
    assign ss_quiet = !SERIAL || fpu_idle;
    wire [106:0] cache_save_rd;
    assign aux_save_dout = aux_fpu ? fpu_save_rd
                         : (aux_latch || scan) ? {21'd0, cache_save_rd} : 128'd0;

    generate
        if (CACHE != 0) begin : g_cache
            reg [31:0] ic_data [0:4095];
            reg [20:0] ic_tag  [0:511];
            reg [7:0]  dc_b3   [0:2047];    // the byte at the lowest address
            reg [7:0]  dc_b2   [0:2047];
            reg [7:0]  dc_b1   [0:2047];
            reg [7:0]  dc_b0   [0:2047];
            reg [21:0] dc_tag  [0:511];
            reg [31:0] ic_q_r;
            reg [20:0] ic_tq_r;
            reg [21:0] dt_q_r;
            reg [7:0] dq3, dq2, dq1, dq0;
            wire [106:0] raw = {dt_q_r, ic_tq_r, dq3, dq2, dq1, dq0, ic_q_r};
            assign {dt_q, ic_tq, dc_q, ic_q} = raw;

            // Each memory has a write port and the processor's read port.
            // A snapshot reads and writes the arrays through the write
            // port alone, one clock per word. Bank 2 holds the lower half
            // of the I-cache alongside the D-cache, and both tags in its
            // first 512 words. Bank 3 holds the upper half of the I-cache.
            // The read ports keep their addresses and their registered
            // outputs through a stop, so the paths from the next address
            // to the memories and from their outputs to a hit carry
            // nothing of the snapshot.
            wire [11:0] ia = {aux_save_bank[0], aux_save_addr};
            wire lower = !aux_save_bank[0];
            wire tags = lower && aux_save_addr[10:9] == 0;
            wire scan_we = scan && aux_save_we;
            // Word 36 of bank 1 is the read registers themselves. They
            // can only be loaded by a read, so its write puts the word
            // into the arrays where the stopped read ports point and
            // clocks those ports once. The address registers below follow
            // the read ports on every clock and are steady one clock after
            // the processor stops.
            wire load_q = aux_latch && aux_save_we;
            wire aside = scan || load_q;
            reg [11:0] ic_ra_h;
            reg [10:0] dc_ra_h;
            reg kick;
            wire [11:0] ia_side = load_q ? ic_ra_h : ia;
            wire [10:0] da_side = load_q ? dc_ra_h : aux_save_addr;
            wire [8:0] it_side = load_q ? ic_ra_h[11:3] : aux_save_addr[8:0];
            wire [8:0] dt_side = load_q ? dc_ra_h[10:2] : aux_save_addr[8:0];
            wire side_iw = load_q || scan_we;
            wire side_dw = load_q || (scan_we && lower);
            wire side_tw = load_q || (scan_we && tags);
            wire [11:0] iw_addr = aside ? ia_side : {c_idx, c_cnt};
            wire [10:0] dw_addr = aside ? da_side : dc_wa;
            wire [8:0] it_addr = aside ? it_side : c_idx;
            wire [8:0] dt_addr = aside ? dt_side : dt_wa;
            wire [31:0] dw_data = aside ? aux_save_din[63:32] : dc_wd;
            wire [3:0] dw_en = aside ? {4{side_dw}} : dc_we;
            wire read_en = ce || kick;

            always @(posedge clk) if (ce || aside) begin
                if (aside ? side_iw : ic_we)
                    ic_data[iw_addr] <= aside ? aux_save_din[31:0] : bus_rdata;
                if (aside ? side_tw : it_we)
                    ic_tag[it_addr] <= aside ? aux_save_din[84:64] : {c_tag[21], c_tag[19:0]};
                if (dw_en[3]) dc_b3[dw_addr] <= dw_data[31:24];
                if (dw_en[2]) dc_b2[dw_addr] <= dw_data[23:16];
                if (dw_en[1]) dc_b1[dw_addr] <= dw_data[15:8];
                if (dw_en[0]) dc_b0[dw_addr] <= dw_data[7:0];
                if (aside ? side_tw : dt_we)
                    dc_tag[dt_addr] <= aside ? aux_save_din[106:85] : dt_wd;
            end
            always @(posedge clk) if (read_en) begin
                ic_q_r <= ic_data[ic_ra];
                ic_tq_r <= ic_tag[ic_ra[11:3]];
                dq3 <= dc_b3[dc_ra];
                dq2 <= dc_b2[dc_ra];
                dq1 <= dc_b1[dc_ra];
                dq0 <= dc_b0[dc_ra];
                dt_q_r <= dc_tag[dc_ra[10:2]];
            end

            if (SS_ENABLE != 0) begin : g_side
                reg [31:0] ic_sq;
                reg [20:0] it_sq;
                reg [21:0] dt_sq;
                reg [7:0] ds3, ds2, ds1, ds0;
                // Read on every clock at the write address, so each
                // memory is one block with a read and write port and a
                // read port.
                always @(posedge clk) begin
                    ic_sq <= ic_data[iw_addr];
                    it_sq <= ic_tag[it_addr];
                    ds3 <= dc_b3[dw_addr];
                    ds2 <= dc_b2[dw_addr];
                    ds1 <= dc_b1[dw_addr];
                    ds0 <= dc_b0[dw_addr];
                    dt_sq <= dc_tag[dt_addr];
                end
                always @(posedge clk) begin
                    ic_ra_h <= ic_ra;
                    dc_ra_h <= dc_ra;
                end
                always @(posedge clk or negedge rst_n) begin
                    if (!rst_n) kick <= 1'b0;
                    else        kick <= load_q;
                end
                assign cache_save_rd = aux_latch ? raw :
                    {tags ? {dt_sq, it_sq} : 43'd0,
                     lower ? {ds3, ds2, ds1, ds0} : 32'd0, ic_sq};
            end else begin : g_no_side
                always @(*) begin
                    ic_ra_h = 12'd0;
                    dc_ra_h = 11'd0;
                    kick = 1'b0;
                end
                assign cache_save_rd = 107'd0;
            end
        end else begin : g_nocache
            assign cache_save_rd = 107'd0;
            assign ic_q  = 32'd0;
            assign ic_tq = 21'd0;
            assign dc_q  = 32'd0;
            assign dt_q  = 22'd0;
        end
    endgenerate

    // The bus: the core's own word, or a word of a line.
    wire [31:0] c_home  = c_i ? {c_old, c_idx[6:0], c_cnt, 2'b00}
                              : {c_old, c_idx[7:0], c_cnt[1:0], 2'b00};
    wire [31:0] c_from  = c_i ? {c_pa[31:5], c_cnt, 2'b00}
                              : {c_pa[31:4], c_cnt[1:0], 2'b00};
    // `pf_issue` drives a word fetch of `pf_addr` in EXEC, where no other
    // access is on the bus (and `seq` is low, the caches being off); it is
    // a read, so `bus_we` and `bus_wdata` need nothing of it.
    assign bus_req   = seq ? (c_wbw | c_fst) : (acc_bus | pf_issue);
    assign bus_fetch = in_fetch | pf_issue;
    assign bus_we    = seq ? c_wbw : ((in_mem | in_mem2) & m_store);
    assign bus_addr  = seq ? (c_wbw ? c_home : c_from)
                     : pf_issue ? pf_addr
                     : in_fetch ? {x_pa[31:3], x_pa[2] ^ m_re, 2'b00}
                     : in_mem2  ? {x_pa[31:3], 3'b100}
                     : m_dword  ? {x_pa[31:3], 3'b000}
                     :            {x_pa[31:3], ea[2], 2'b00};
    assign bus_be    = seq ? 4'b1111 : ~m_store ? 4'b1111 : in_mem2 ? st_be8[3:0] : be_first;
    assign bus_wdata = seq ? (c_i ? ic_q : dc_q) : in_mem2 ? st_dw[31:0] : wd_first;
    assign bus_len   = (c_wbw | c_fst) ? (c_last - c_cnt) : 3'd0;
    wire   m_byte    = (op == 6'd32) | (op == 6'd36) | (op == 6'd40);
    wire   a_small   = ~seq & ~in_fetch & ~pf_issue & (m_byte | m_half);
    assign bus_size  = (seq | in_fetch | pf_issue) ? 2'd2
                     : m_dword ? 2'd3 : m_half ? 2'd1 : m_byte ? 2'd0 : 2'd2;
    assign bus_lo    = a_small ? ea[1:0] : 2'd0;

    assign tlb_we   = cp0_go & (d_tlbwi | d_tlbwr);
    assign tlb_widx = d_tlbwr ? random[4:0] : index_i[4:0];

    assign dbg_step = step;
    assign dbg_trap = take_exc | f_nmi | e_nmi;
    assign dbg_pc   = pc;
    assign dbg_reg  = rf_we ? rf_wa : 5'd0;
    assign dbg_data = rf_we ? rf_wd : 64'd0;

    generate
        if (FPU != 0) begin : g_fpu
            vr4300_fpu #(.SS_ENABLE(SS_ENABLE), .SS_SERIAL(SERIAL)) u_fpu (
                .ss_addr  (aux_save_addr[5:0]),
                .ss_we    (aux_fpu && aux_save_we),
                .ss_wd    (aux_save_din),
                .ss_rd    (fpu_save_rd),
                .idle     (fpu_idle),
                .clk      (clk),
                .rst_n    (rst_n),
                .ce       (ce),
                .ir       (ir_use),
                .gpr      (b),
                .fr       (st_fr),
                .start    (exec_go & d_fp),
                .done     (fp_done),
                .fault    (fp_fault),
                .ld_we    (commit_mem & m_fpld),
                .ld_dword (op == 6'd53),
                .ld_data  (dw),
                .rd_val   (fp_rd_val),
                .st_word  (fp_st_word),
                .st_long  (fp_st_long),
                .cond     (fp_cond)
            );
        end else begin : g_nofpu
            assign fpu_save_rd = 128'd0;
            assign fpu_idle   = 1'b1;
            assign fp_done    = 1'b0;
            assign fp_fault   = 1'b0;
            assign fp_rd_val  = 64'd0;
            assign fp_st_word = 32'd0;
            assign fp_st_long = 64'd0;
            assign fp_cond    = 1'b0;
        end
    endgenerate

    // CP0 writes: MTC0 gives the low word sign-extended, DMTC0 all 64.
    wire [63:0] c0_wd = rs[0] ? b : {{32{b[31]}}, b[31:0]};
    wire        wr_count   = c0_we & (rd == 5'd9);
    wire        wr_compare = c0_we & (rd == 5'd11);
    wire        wr_wired   = c0_we & (rd == 5'd6);
    wire        tick       = (COUNT_ON_STEP != 0) ? step : count_tick;
    wire [31:0] count_next = count + 32'd1;

    // -----------------------------------------------------------------
    // The sequential core.
    // -----------------------------------------------------------------
    // Select the word by the state that owns the instruction
    // register. Late cache hits and completions control only the
    // write enable. The word and its operand selects are ready together.
    wire fetch_ir = in_fetch && !f_need && f_go && fetch_ready && !peek;
    wire next_ir = in_exec && (cf_squash || !(d_mem || d_md || d_tlbp || d_fp || defer));
    wire held_ir = pipe_hold && (commit_mem || commit_fp || commit_md || (checked && !xl_ok));
    wire [31:0] new_ir = in_fetch ? a_rdata : in_exec ? ic_q : id_word;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state      <= S_FETCH;
            tlb_for    <= T_FETCH;
            pc         <= RESET_PC;
            npc        <= RESET_PC + 64'd4;
            bd         <= 1'b0;
            bpc        <= 64'd0;
            ir         <= 32'd0;
            ir_ops     <= 4'b0100;
            maddr      <= 64'd0;
            lanes      <= 3'd0;
            mem_hi     <= 32'd0;
            xl_pfn     <= 20'd0;
            fetch_busy <= 1'b0;
            nmi_q      <= 1'b0;
            nmi_pend   <= 1'b0;
            llbit      <= 1'b0;
            peek       <= 1'b0;
            // The reset vector is in kseg1.
            fs_bad     <= 1'b0;
            fs_direct  <= 1'b1;
            fs_c       <= 1'b0;
            fs_k       <= 1'b1;
            fs_good    <= 1'b1;
            ms_bad     <= 1'b0;
            ms_direct  <= 1'b0;
            ms_c       <= 1'b0;
            ms_k       <= 1'b0;
            cs         <= C_IDLE;
            c_i        <= 1'b0;
            c_idx      <= 9'd0;
            c_cnt      <= 3'd0;
            c_fill     <= 1'b0;
            c_tagw     <= 1'b0;
            c_tag      <= 22'd0;
            c_old      <= 20'd0;
            c_pa       <= 28'd0;
            c_cop      <= 1'b0;
            ic_ra_q    <= 12'd0;
            ic_vld     <= 1'b0;
            dc_ra_q    <= 11'd0;
            dc_vld     <= 1'b0;
            // The pipelined front end starts cold (not in the save-state).
            ff_pc       <= 30'd0;
            ff_pc_q     <= 30'd0;
            rp_tgt      <= 30'd0;
            rp_pend     <= 1'b0;
            id_word     <= 32'd0;
            id_match    <= 1'b0;
            id_pc       <= 30'd0;
            id_ok       <= 1'b0;
            id_v        <= 1'b0;
            pipe_refill <= 1'b0;
            str_q       <= 1'b0;
            btb_v       <= 16'd0;
            xl_ok      <= 1'b0;
            xl_hit     <= 1'b0;
            xl_v       <= 1'b0;
            xl_d       <= 1'b0;
            xl_nc      <= 1'b0;
            index_p    <= 1'b0;
            index_i    <= 6'd0;
            random     <= 6'd31;
            wired      <= 6'd0;
            wired_late <= 1'b0;
            entrylo0   <= 30'd0;
            entrylo1   <= 30'd0;
            ctx_pte    <= 41'd0;
            xctx_pte   <= 31'd0;
            bad_r      <= 2'd0;
            bad_vpn2   <= 27'd0;
            pagemask   <= 12'd0;
            badvaddr   <= 64'd0;
            count      <= 32'd0;
            ehi_r      <= 2'd0;
            ehi_vpn2   <= 27'd0;
            ehi_asid   <= 8'd0;
            compare    <= 32'd0;
            st_hi      <= 12'h004;      // BEV
            st_lo      <= 19'h00004;    // ERL
            cause_bd   <= 1'b0;
            cause_ce   <= 2'd0;
            cause_ip7  <= 1'b0;
            cause_sw   <= 2'd0;
            cause_code <= 5'd0;
            epc        <= 64'd0;
            cfg_ep     <= 4'd0;
            cfg_be     <= 1'b1;
            cfg_k0     <= 4'd3;
            lladdr     <= 32'd0;
            watchlo_hi <= 29'd0;
            watchlo_rw <= 2'd0;
            watchhi    <= 4'd0;
            perr       <= 8'd0;
            taglo      <= 22'd0;
            errorepc   <= 64'd0;
            latch      <= 64'd0;
            cp2        <= 64'd0;
        end else if (ss_load) begin
            // Restore, the core paused (`ce` low): the load wins over the
            // update, and this list is the capture list in `ss_o`
            // reversed into an assignment — the same order, so the two
            // cannot drift. Dead code at the default SS_ENABLE = 0.
            {state, tlb_for, pc, npc, bd, bpc, ir, maddr, mem_hi, xl_pfn,
             fetch_busy, nmi_q, nmi_pend, llbit, peek,
             fs_bad, fs_direct, fs_c, fs_k, fs_good,
             ms_bad, ms_direct, ms_c, ms_k,
             cs, c_i, c_idx, c_cnt, c_fill, c_tagw, c_tag, c_old, c_pa, c_cop,
             ic_ra_q, ic_vld, dc_ra_q, dc_vld,
             xl_ok, xl_hit, xl_v, xl_d, xl_nc,
             index_p, index_i, random, wired, wired_late,
             entrylo0, entrylo1, ctx_pte, xctx_pte, bad_r, bad_vpn2, pagemask,
             badvaddr, count, ehi_r, ehi_vpn2, ehi_asid, compare, st_hi, st_lo,
             cause_bd, cause_ce, cause_ip7, cause_sw, cause_code, epc,
             cfg_ep, cfg_be, cfg_k0, lladdr, watchlo_hi, watchlo_rw, watchhi,
             perr, taglo, errorepc, latch, cp2} <= ss_i[SS_MAIN +: SS_MAIN_W];
            // The pipelined front end (`DO_PIPE`): reload the fetch pointer,
            // the IF/ID register, the refill/stream flags and the whole
            // branch-target buffer from the vector, in the exact order the
            // capture packed them, so a warm pipeline resumes clock-exact.
            // `DO_PIPE` and `SS_ENABLE` are compile-time constants, so in
            // every other mode this whole branch folds away and the front
            // end (where it exists at all) is left cold as before — a hint
            // there, with no effect on the architectural result. The
            // `SS_ENABLE` guard (not just the dead `ss_load` wire) keeps the
            // sixteen buffer writes *structurally* absent when the
            // save-state is off, so the buffer stays distributed RAM (the
            // RAM pass sees those writes before `ss_load` folds). The offsets
            // collapse to the base of the vector off `DO_PIPE`, so these dead
            // reads stay inside the 1512-bit `ss_i`.
            if (DO_PIPE && (SS_ENABLE != 0)) begin
                {ff_pc, ff_pc_q, rp_tgt, rp_pend,
                 id_word, id_pc, id_ok, id_v, pipe_refill, str_q}
                    <= ss_i[SS_PIPE +: SS_PIPE_SCW];
                if (SERIAL) begin
                    {id_match, lanes, ir_ops} <= ss_i[SS_PIPE_BTBV +: 8];
                    btb_v <= 16'd0;
                end else begin
                    // Older snapshots used id_word directly in S_EXEC_FWD
                    // and could have the previous instruction in ir. Only
                    // a valid forwarded slot needs the copy. In MEM and
                    // other later states ir is still the current word.
                    if (ss_i[SS_MAIN + SS_MAIN_W - 3 +: 3] == S_EXEC_FWD &&
                        ss_i[SS_PIPE + 2])
                        ir <= ss_i[SS_PIPE + 34 +: 32];
                    btb_v <= ss_i[SS_PIPE_BTBV +: SS_PIPE_BTBVW];
                    for (ssi = 0; ssi < 16; ssi = ssi + 1) begin
                        btb_tag[ssi]    <=
                            ss_i[SS_PIPE_BTBT + ssi*BTB_TAGW +: BTB_TAGW];
                        btb_target[ssi] <=
                            ss_i[SS_PIPE_BTBG + ssi*30       +: 30];
                    end
                end
            end else begin
                id_v        <= 1'b0;
                rp_pend     <= 1'b0;
                pipe_refill <= 1'b0;
                str_q       <= 1'b0;
            end
        end else if (ce) begin
            nmi_q <= nmi;
            if (nmi & ~nmi_q) nmi_pend <= 1'b1;

            // Count, and the timer interrupt it raises on reaching
            // Compare. A write to either wins over the count.
            if (tick & ~wr_count) begin
                count <= count_next;
                if (count_next == compare) cause_ip7 <= 1'b1;
            end

            // Random moves once a step, and a write to Wired puts 31
            // in it one step late.
            if (step) begin
                wired_late <= wr_wired;
                if (wired_late)           random <= 6'd31;
                else if (random == wired) random <= 6'd31;
                else                      random <= random - 6'd1;
            end

            if (step) xl_ok <= 1'b0;

            // ---- states ----
            case (state)
                S_FETCH: begin
                    if (f_need) begin
                        state   <= S_TLB;
                        tlb_for <= T_FETCH;
                    end else if (f_go) begin
                        fetch_busy <= ~fetch_ready;
                        if (fetch_ready & ~peek) begin
                            if (!DO_PIPE) ir <= a_rdata;
                            state <= S_EXEC;
                            xl_ok <= 1'b0;
                        end
                    end
                end
                S_EXEC, S_EXEC_FWD: begin
                    if (cf_squash) begin
                        // The overlapped word is not the one EXEC wants.
                        // Mode 1: it missed the cache — fetch `pc` for real
                        // (`fs_good` is cleared below so FETCH re-presents the
                        // address and waits for the right line). Mode 2: if
                        // the wanted line actually missed (`pipe_miss`), the
                        // ordinary FETCH fills it; otherwise the stream is
                        // only catching up to `pc` (a misprediction or its
                        // refill), so bubble here in `S_EXEC_FWD` while it
                        // does, keeping the cache read port for the stream
                        // rather than losing it to a FETCH.
                        if (DO_PIPE & ~pipe_miss) state <= S_EXEC_FWD;
                        else                      state <= S_FETCH;
                    end else if (~e_any) begin
                        if (defer) begin
                            state <= S_TLB;
                            tlb_for <= T_ALU;
                            xl_ok <= e_tr || e_ov;
                        end else if (d_mem) begin
                            maddr <= sum;
                            lanes <= sum[2:0] ^ re_x;
                            state <= S_MEM;
                        end else if (d_md) begin
                            state <= S_MD;
                        end else if (d_tlbp) begin
                            state   <= S_TLB;
                            tlb_for <= T_PROBE;
                        end else if (d_fp) begin
                            state <= S_FP;
                        end
                    end
                    // Mode 1 keeps the instruction for the later states.
                    // Mode 2 already has it in ir. Load the next word
                    // on a bubble or a single-cycle instruction. A
                    // redirect discards it through the normal PC guard
                    // or overwrites it in FETCH.
                    if (DO_CPF & cfwd & cf_hit) ir <= ic_q;
                end
                S_FP: begin
                    if (fp_done & fp_fault) begin
                        state <= S_FETCH;
                        peek  <= 1'b1;
                    end
                end
                S_MEM: begin
                    if (m_need) begin
                        state   <= S_TLB;
                        tlb_for <= T_MEM;
                    end else if (m_ready & ~m_sc_fail & m_skip1) begin
                        state <= S_MEM2;
                    end else if (mem1_done & m_dword & ~m_skip2) begin
                        mem_hi <= a_rdata;
                        state  <= S_MEM2;
                    end
                end
                S_TLB: begin
                    if (tlb_for == T_PROBE) begin
                        index_p <= ~tlb_hit;
                        index_i <= tlb_hit ? {1'b0, tlb_hidx} : 6'd0;
                    end else if (!checked) begin
                        xl_ok  <= 1'b1;
                        xl_hit <= tlb_hit;
                        xl_v   <= t_lo[0];
                        xl_d   <= t_lo[1];
                        xl_nc  <= (t_lo[4:2] == 3'd2);
                        xl_pfn <= t_pfn;
                        state  <= (tlb_for == T_FETCH) ? S_FETCH : S_MEM;
                    end
                end
                default: begin
                    // MEM2 and MD only wait for their commit.
                end
            endcase

            // ---- the segment, ahead of its address ----
            fs_bad    <= fs_bad_d;
            fs_direct <= fs_direct_d;
            fs_c      <= fs_c_d;
            fs_k      <= fs_k_d;
            // Not what the fetch will want when the program counter does
            // not go on to `npc`, or Status or Config.K0 is written. The
            // prefetch reads the same condition combinationally as
            // `fs_redirect`. A squashed overlap (`cf_squash`) is a
            // misprediction of the same kind: the lookahead the next FETCH
            // would trust was for the wrong address, so clear `fs_good` to
            // make it re-present `pc` and wait a clock.
            fs_good   <= ~fs_redirect & ~cf_squash;
            if (in_exec) begin
                ms_bad    <= ms_bad_d;
                ms_direct <= ms_direct_d;
                ms_c      <= ms_c_d;
                ms_k      <= ms_k_d;
            end

            // ---- the caches' sequencer ----
            ic_ra_q <= ic_ra;
            ic_vld  <= c_idle;
            dc_ra_q <= dc_ra;
            dc_vld  <= c_idle;
            case (cs)
                C_IDLE: begin
                    c_cnt <= 3'd0;
                    c_cop <= 1'b0;
                    if (f_cmiss) begin
                        c_i    <= 1'b1;
                        c_idx  <= fpc[13:5];
                        c_pa   <= x_pa[31:4];
                        c_fill <= 1'b1;
                        c_tagw <= 1'b1;
                        c_tag  <= {2'b10, x_pa[31:12]};
                        cs     <= C_FILL;
                    end else if (d_cmiss) begin
                        // What is there goes to memory first, if it was
                        // written to.
                        c_i    <= 1'b0;
                        c_idx  <= maddr[12:4];
                        c_pa   <= x_pa[31:4];
                        c_old  <= dt_q[19:0];
                        c_fill <= 1'b1;
                        c_tagw <= 1'b1;
                        c_tag  <= {2'b10, x_pa[31:12]};
                        cs     <= (dt_q[21] & dt_q[20]) ? C_WBR : C_FILL;
                    end else if (cop_fire) begin
                        c_i    <= ~cop_d;
                        c_idx  <= cop_d ? maddr[12:4] : maddr[13:5];
                        c_pa   <= x_pa[31:4];
                        c_old  <= cop_frm;
                        c_fill <= cop_fill;
                        c_tagw <= cop_tagw;
                        c_tag  <= cop_tag;
                        c_cop  <= 1'b1;
                        cs     <= cop_wb ? C_WBR : cop_fill ? C_FILL : C_TAG;
                        if (cop_load)
                            taglo <= {cop_frm, cop_v, cop_v & cop_d};
                    end
                end
                C_WBR: cs <= C_WBW;
                C_WBW: if (bus_ready) begin
                    c_cnt <= c_end ? 3'd0 : c_cnt + 3'd1;
                    cs    <= ~c_end ? C_WBW : c_fill ? C_FILL : C_TAG;
                end
                C_FILL: if (bus_ready) begin
                    c_cnt <= c_cnt + 3'd1;
                    if (c_end) cs <= C_TAG;
                end
                default: cs <= C_IDLE;                      // C_TAG
            endcase

            // ---- the pipelined front end's fetch stream (DO_PIPE) ----
            // `ff_pc_q` always trails `ff_pc` by one, so this cycle's `ic_q`
            // (= the word the cache read last cycle) pairs with it; the IF/ID
            // register is loaded from the two together, and marked valid only
            // when the stream held the port last cycle (`str_q`) — so a
            // matching `id_pc` never carries a word from another address.
            if (DO_PIPE) begin
                // Keep presenting the read behind id_word until EXEC
                // accepts it. A data refill borrows the port, so mark
                // its output invalid until the stream owns it again.
                if (!pipe_hold)
                    ff_pc_q <= ff_pc;
                str_q   <= (in_exec || pipe_hold) && c_idle;
                if (pipe_resync) begin
                    // A miss or misprediction: aim the stream at `pc`.
                    ff_pc       <= pc[31:2];
                    rp_pend     <= 1'b0;
                    id_v        <= 1'b0;
                    pipe_refill <= 1'b1;
                end else if (in_exec & c_idle & ~seq) begin
                    // Advance one fetch. A predicted branch target waits one
                    // fetch (`rp_pend`), so the delay slot is fetched first.
                    if (rp_pend) begin
                        ff_pc   <= rp_tgt;
                        rp_pend <= 1'b0;
                    end else begin
                        ff_pc   <= ff_pc + 30'd1;
                        rp_pend <= btb_hit;
                        rp_tgt  <= btb_tgt;
                    end
                    // Latch the word the cache produced into the register.
                    id_word <= ic_q;
                    id_pc   <= ff_pc_q;
                    id_match <= cf_squash ? (ff_pc_q == pc[31:2])
                                          : (ff_pc_q == npc[31:2]);
                    id_ok   <= nid_ok;
                    id_v    <= str_q;
                    if (pipe_pc_ok) pipe_refill <= 1'b0;
                end else if (!pipe_hold) begin
                    id_v <= 1'b0;
                end
                // Learn a branch or jump: a taken one sets its target, a
                // not-taken one clears the entry (so a stale target stops
                // mispredicting). Pure hint — the guard checks every use.
                if (commit_exec_ne & d_branch) begin
                    btb_v     [pc[2+BTB_IDX-1:2]] <= taken;
                    btb_tag   [pc[2+BTB_IDX-1:2]] <= pc[31:2+BTB_IDX];
                    btb_target[pc[2+BTB_IDX-1:2]] <= br_tgt[31:2];
                end
            end

            // Keep the prefetched word whenever one arrived, no matter how
            // this instruction ends: if it is used (`pf_use`, below) the
            // next EXEC runs on it; if not, FETCH overwrites `ir` before
            // any EXEC reads it, so the capture is free of the adder's
            // exception cone that `pf_use` carries — `ir`'s enable stays
            // off the critical path.
            if (pf_issue & bus_ready) ir <= bus_rdata;
            // On a held stream the next word is already in id_word,
            // one instruction ahead of the one still completing in ir.
            if (DO_PIPE && (fetch_ir || next_ir || held_ir))
                {ir_ops, ir} <= {operands(new_ir), new_ir};

            // Only a real delay slot needs the branch address. Keep
            // this enable independent of the other retirement paths.
            if (commit_exec_ne && d_branch && !nullify)
                bpc <= pc;
            // ---- an instruction completes ----
            if (eret_go) begin
                if (st_erl) st_lo[2] <= 1'b0;
                else        st_lo[1] <= 1'b0;
            end

            if (retire) begin
                // When the next instruction's word was prefetched during
                // this EXEC and the fetch is not redirected, enter EXEC on
                // it and skip the FETCH clock; otherwise go to FETCH. On
                // `pf_use` the `else` branch below runs (an ERET or a
                // nullify redirects and so clears `pf_use`), setting `pc`
                // to `npc` — the address the prefetched word was read from.
                // The cached overlap (`cf_enter`) goes to `S_EXEC_FWD`,
                // which checks the cache lookahead. The bus overlap
                // (`pf_use`) enters the plain `S_EXEC`, its word already
                // in `ir`. The two never both hold (one needs CACHE == 0,
                // the other CACHE != 0). The `else` branch below sets `pc`
                // to `npc` for both, the address each read from.
                state <= cf_enter ? S_EXEC_FWD : pf_use ? S_EXEC : S_FETCH;
                if (eret_go) begin
                    pc    <= eret_tgt;
                    npc   <= eret_tgt + 64'd4;
                    bd    <= 1'b0;
                    llbit <= 1'b0;
                end else if (commit_exec_ne & nullify) begin
                    pc  <= npc4;
                    npc <= npc8;
                    bd  <= 1'b0;
                end else begin
                    pc  <= npc;
                    npc <= (commit_exec_ne & taken) ? br_tgt : npc4;
                    bd  <= commit_exec_ne & d_branch;
                end
            end

            if (commit_mem & m_ll) begin
                llbit  <= 1'b1;
                lladdr <= {4'd0, x_pa[31:4]};
            end

            if (commit_exec_ne & d_c2wr) cp2 <= b;

            if (cp0_go & d_tlbr) begin
                pagemask <= pm_spread;
                ehi_r    <= tr_r;
                ehi_vpn2 <= tr_vpn2;
                ehi_asid <= tr_asid;
                entrylo0 <= {4'd0, tr_lo0, tr_g};
                entrylo1 <= {4'd0, tr_lo1, tr_g};
            end

            if (c0_we) begin
                latch <= c0_wd;
                case (rd)
                    5'd0: begin
                        index_p <= c0_wd[31];
                        index_i <= c0_wd[5:0];
                    end
                    5'd2:  entrylo0 <= c0_wd[29:0];
                    5'd3:  entrylo1 <= c0_wd[29:0];
                    5'd4:  ctx_pte  <= c0_wd[63:23];
                    5'd5:  pagemask <= c0_wd[24:13];
                    5'd6:  wired    <= c0_wd[5:0];
                    5'd9:  count    <= c0_wd[31:0];
                    5'd10: begin
                        ehi_r    <= c0_wd[63:62];
                        ehi_vpn2 <= c0_wd[39:13];
                        ehi_asid <= c0_wd[7:0];
                    end
                    5'd11: begin
                        compare   <= c0_wd[31:0];
                        cause_ip7 <= 1'b0;
                    end
                    5'd12: begin
                        st_hi <= c0_wd[31:20];
                        st_lo <= c0_wd[18:0];
                    end
                    5'd13: cause_sw <= c0_wd[9:8];
                    5'd14: epc      <= c0_wd;
                    5'd16: begin
                        cfg_ep <= c0_wd[27:24];
                        cfg_be <= c0_wd[15];
                        cfg_k0 <= c0_wd[3:0];
                    end
                    5'd17: lladdr <= c0_wd[31:0];
                    5'd18: begin
                        watchlo_hi <= c0_wd[31:3];
                        watchlo_rw <= c0_wd[1:0];
                    end
                    5'd19: watchhi  <= c0_wd[3:0];
                    5'd20: xctx_pte <= c0_wd[63:33];
                    5'd26: perr     <= c0_wd[7:0];
                    5'd28: taglo    <= c0_wd[27:6];
                    5'd30: errorepc <= c0_wd;
                    default: begin
                        // Random, BadVAddr, PRId, CacheErr, TagHi and
                        // the unused numbers take nothing but the latch.
                    end
                endcase
            end

            // ---- an exception is taken ----
            if (take_exc) begin
                peek <= 1'b0;
                if (ex_addr) begin
                    badvaddr <= xva;
                    bad_r    <= xva[63:62];
                    bad_vpn2 <= xva[39:13];
                    ehi_r    <= xva[63:62];
                    ehi_vpn2 <= xva[39:13];
                end
                cause_code <= ex_code;
                cause_ce   <= ex_ce;
                if (~st_exl) begin
                    epc      <= bd ? bpc : pc;
                    cause_bd <= bd;
                end
                st_lo[1] <= 1'b1;
                pc       <= vector;
                npc      <= {vector[63:3], 3'b100};
                bd       <= 1'b0;
                state    <= S_FETCH;
            end

            if (f_nmi | e_nmi) begin
                nmi_pend <= 1'b0;
                errorepc <= bd ? bpc : pc;
                st_lo[2] <= 1'b1;       // ERL
                st_hi[0] <= 1'b1;       // SR
                st_hi[2] <= 1'b1;       // BEV
                pc       <= RESET_PC;
                npc      <= RESET_PC + 64'd4;
                bd       <= 1'b0;
                state    <= S_FETCH;
            end
        end
    end

    // `md_busy` is the divider's own business; nothing here needs it.
    wire unused = md_busy;
endmodule
