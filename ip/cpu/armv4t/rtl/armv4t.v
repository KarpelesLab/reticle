// armv4t — a multi-cycle ARMv4T-compatible processor core.
//
// An independent implementation of the ARMv4T architecture, written from
// the public ARM Architecture Reference Manual (ARM DDI 0100) and the
// ARM7TDMI data sheet. It is not an Arm product; README.md says what
// that does and does not mean, and what it was checked against.
//
// What it does
//   The whole ARMv4T instruction set, in both states.
//
//   ARM state: the sixteen data-processing operations with every form of
//   the shifter operand — an immediate rotated, a register shifted by a
//   constant, a register shifted by a register — including the three
//   encodings a zero shift amount is given (LSR #32, ASR #32 and RRX)
//   and the carry out each produces; MUL and MLA; UMULL, UMLAL, SMULL
//   and SMLAL; MRS and MSR to the CPSR and the SPSR, by field; B, BL
//   and BX; LDR, STR, LDRB and STRB with an immediate or a scaled
//   register offset, pre- or post-indexed, up or down, with writeback;
//   LDRH, STRH, LDRSB and LDRSH; LDM and STM in all four addressing
//   modes, with the S bit in both its meanings; SWP and SWPB; SWI. Every
//   other encoding takes the undefined instruction trap, and that
//   includes every coprocessor instruction (CDP, MRC, MCR, LDC, STC):
//   there is no coprocessor and no coprocessor interface.
//
//   Thumb state: all nineteen formats. Each Thumb instruction but one is
//   exactly one ARM instruction, so the half-word is rewritten as that
//   instruction as it is fetched and a single decoder executes both
//   states. The one is BL, which is two half-words that are each an
//   instruction of their own: the first leaves a partial address in LR,
//   and an interrupt may be taken between them.
//
//   Modes and registers. User, FIQ, IRQ, Supervisor, Abort, Undefined
//   and System, with r8..r14 banked for FIQ and r13, r14 banked for each
//   of IRQ, Supervisor, Abort and Undefined — thirty general registers
//   and the PC — and an SPSR in each of the five exception modes. The
//   status registers hold the eleven bits ARMv4T defines beside the mode
//   bit that is one in every mode it has: N, Z, C, V, I, F, T and
//   M[3:0]. The reserved bits read as zero and M[4] reads as one,
//   whatever was written.
//
//   The PC reads as the instruction's address plus eight in ARM state
//   and plus four in Thumb state; the two Thumb forms that take an
//   address from it (LDR PC-relative, ADD Rd, PC) clear bit 1 first, and
//   a register stored by STR or STM reads it as plus twelve. A write to
//   the PC clears bit 0 in Thumb state and bits 1:0 in ARM state. Only
//   BX, an exception entry and a return that restores the CPSR change
//   state: LDR and LDM to the PC do not, which is the ARMv4T rule and
//   not the ARMv5T one.
//
//   Exceptions. Each saves the CPSR in its mode's SPSR and an address in
//   its mode's r14, enters ARM state with IRQs masked, and goes to its
//   vector. In the table, "next" is the instruction after the one that
//   was running or about to run:
//
//     exception        mode  vector  r14               also masks
//     reset            svc   0x00    (not written)     FIQ
//     undefined        und   0x04    next
//     SWI              svc   0x08    next
//     prefetch abort   abt   0x0C    the insn + 4
//     data abort       abt   0x10    the insn + 8
//     IRQ              irq   0x18    next + 4
//     FIQ              fiq   0x1C    next + 4          FIQ
//
//   So the returns are the documented ones in either state: MOVS PC, LR
//   after an undefined instruction or a SWI, SUBS PC, LR, #4 after an
//   interrupt or a prefetch abort — which runs the aborted instruction
//   again — and SUBS PC, LR, #8 after a data abort, likewise.
//
//   `irq` and `fiq` are levels, active high, masked by I and F. They are
//   looked at once per instruction, at its last clock edge, with the
//   masks as that instruction leaves them; FIQ wins when both are up. A
//   data abort is taken in place of the rest of its instruction and
//   masks IRQ but not FIQ, so a pending FIQ is taken straight after it,
//   before the abort handler's first instruction. A prefetch abort is
//   taken only when the instruction it marks would have been executed:
//   an interrupt pending at that point is taken first.
//
//   Aborts are restartable, on the **base restored** model: an
//   instruction whose data access is refused leaves its base register
//   as it was before the instruction, whatever writeback it asked for.
//   (The ARM7TDMI implements the other documented model, base updated;
//   a handler written for one does not work on the other.) What an
//   aborted instruction has already done stays done: the registers an
//   LDM loaded before the refused word, and the words an STM stored
//   before it. An LDM does not write its base, whether by writeback or
//   because the base is in the list, until its last word has arrived.
//
//   Memory. Two ports with the handshake `rv32i` uses: the core holds a
//   request and its address stable until it sees `*_ready` high at a
//   rising clock edge, and that edge is the transfer. A memory that
//   answers in the cycle it is asked ties `*_ready` high. Both addresses
//   are word aligned. An instruction fetch always reads a whole word and
//   in Thumb state the core takes the half it wants. A data read is
//   always a whole word too, and the core extracts the byte or
//   half-word; a write presents the data in every lane it could occupy
//   and `dmem_be` says which lanes to write. Little-endian only.
//   `*_abort`, sampled on the transferring edge, refuses the access. The
//   core never requests both ports in one cycle, so one memory port can
//   serve both, as `examples/soc` does for `rv32i`.
//
//   Clocks per instruction, against memories that are always ready. The
//   core asks for the next instruction during the last cycle of the
//   current one whenever that cycle uses neither port, so most
//   instructions never spend a cycle only fetching:
//
//     condition failed                              1
//     data processing, MRS, MSR, first half of BL   2
//     B, BL, BX, data processing to the PC          3
//     LDR, STR and their byte and half-word forms   4
//     SWP                                           5
//     LDM, STM of n registers                       3 + n
//     MUL, MLA                                      10
//     UMULL, UMLAL, SMULL, SMLAL                    12
//     exception entry                               2, after the 1 a
//                                                   SWI or an undefined
//                                                   instruction took
//
//   plus a clock per wait state either memory adds. These are this
//   core's numbers and no ARM7TDMI's: see below.
//
//   TRACE = 1 builds the retirement trace. `trace_valid` is high for one
//   cycle after each event — an instruction retiring or an exception
//   being entered — with its address, the word fetched (zero for an
//   interrupt or an aborted fetch), the state it ran in, and the
//   exception entered if it was one (1 undefined, 2 SWI, 3 prefetch
//   abort, 4 data abort, 5 IRQ, 6 FIQ); an instruction whose condition
//   failed is an event like any other. `trace_cpsr` and `trace_spsr`
//   are the live registers, so in that cycle they are the values the
//   event left. `trace_reg_*` pulses once for every register write, with
//   the *physical* register — 0..14 the User registers, 16..22
//   r8_fiq..r14_fiq, then r13 and r14 of irq (24, 25), svc (26, 27), abt
//   (28, 29) and und (30, 31) — and `trace_mem_*` once for every data
//   access that was not refused. Both arrive no later than the
//   `trace_valid` of the event they belong to.
//
// What it does not do
//   **It is not cycle-exact, and it is not an ARM7TDMI.** The claim is
//   software-visible behaviour: what the registers, the flags and
//   memory hold after each instruction. There is no three-stage
//   pipeline, there are no sequential, non-sequential or internal bus
//   cycles, the fetch of the two instructions after a branch does not
//   happen, and a multiply takes the same time whatever the operands. A
//   system that depends on how many cycles an instruction takes or on
//   which addresses appear on the bus between instructions — a console,
//   say — needs those added: README.md says what that would take.
//
//   Nothing after ARMv4T. No BLX, CLZ, BKPT, saturating arithmetic or
//   LDRD/STRD (ARMv5), no Thumb-2, no ARMv6-M or ARMv7-M: their
//   encodings take the undefined instruction trap. No 26-bit modes, so
//   TEQP and its relatives do not write the PSR. No big-endian
//   operation. No coprocessor interface, and so no CP15, no MMU and no
//   cache: `dmem_abort` and `imem_abort` are where a memory protection
//   unit outside the core would connect.
//
//   Where the manual says UNPREDICTABLE this core does one definite
//   thing, always the same, and none of it should be relied on:
//
//     * the condition 1111 (NV) never executes;
//     * MUL, MLA and the long multiplies with S leave C and V alone;
//     * an S-bit instruction that would restore the CPSR in User or
//       System mode, which have no SPSR, leaves the CPSR alone, and MRS
//       from the SPSR there reads the CPSR;
//     * MSR to the CPSR never changes T, and writes M[3:0] as given —
//       a mode number that is no mode has the User registers and no
//       SPSR;
//     * a comparison (TST, TEQ, CMP, CMN) ignores its Rd field;
//     * LDRH from an odd address returns the aligned half-word rotated
//       right by eight bits, LDRSH from one returns the byte at that
//       address sign extended, and STRH to one writes the aligned
//       half-word;
//     * LDM and STM with an empty list transfer nothing and leave the
//       base alone;
//     * STM with writeback and the base in the list, but not first,
//       stores the base's new value (first, it stores the old one,
//       which is defined);
//     * LDM with writeback and the base in the list leaves the loaded
//       value in the base;
//     * r15 used where it is not allowed — as the base of an access
//       with writeback, as a multiply operand, as a shift amount — is
//       read like any other use of r15 and, as a destination, is
//       either written as a branch or dropped;
//     * BX to an address with bit 0 clear and bit 1 set branches to
//       the word that contains it.
//
//   The flags are UNPREDICTABLE after reset and are cleared here, as are
//   the SPSRs. r0..r14 of every mode are not reset at all — the
//   architecture does not ask for it, and the register file is a memory
//   — so a program must write a register before it reads it.
//
//   `irq` and `fiq` are sampled on `clk` and must already be
//   synchronous to it; put `cdc_sync` in front of one that is not. They
//   reach `imem_req` combinationally — an interrupt cancels the early
//   fetch — so a late-arriving interrupt line is a long path. There is
//   no debug interface: no EmbeddedICE, no breakpoints, no halt, only
//   the trace port. There is no hard multiplier: the product is made
//   four bits a cycle in ordinary logic, the same on every family.
module armv4t #(
    // 1 builds the retirement trace port; 0 ties every `trace_*` output
    // to zero and builds none of the registers behind it.
    parameter TRACE = 0
) (
    input  wire        clk,
    input  wire        rst_n,

    // Instruction port. `imem_addr` is word aligned; `imem_req` is held
    // until a rising edge sees `imem_ready`, and that edge takes
    // `imem_rdata` and `imem_abort`. In Thumb state the core picks the
    // half-word it wants out of the word itself.
    output wire [31:0] imem_addr,
    output wire        imem_req,
    input  wire        imem_ready,
    input  wire [31:0] imem_rdata,
    input  wire        imem_abort,

    // Data port. `dmem_addr` is word aligned; `dmem_be` selects the byte
    // lanes of a store. Reads are always a whole word. `dmem_abort`,
    // sampled with `dmem_ready`, refuses the access: a refused write
    // must not have been performed.
    output wire [31:0] dmem_addr,
    output wire        dmem_req,
    output wire        dmem_we,
    output wire [3:0]  dmem_be,
    output wire [31:0] dmem_wdata,
    input  wire        dmem_ready,
    input  wire [31:0] dmem_rdata,
    input  wire        dmem_abort,

    // Interrupt requests, active high, level sensitive and synchronous
    // to `clk`.
    input  wire        irq,
    input  wire        fiq,

    // Retirement trace (TRACE = 1). Every output is registered: it
    // describes what the previous edge did.
    output wire        trace_valid,
    output wire [31:0] trace_pc,
    output wire [31:0] trace_insn,
    output wire        trace_thumb,
    output wire [2:0]  trace_exc,
    output wire [31:0] trace_cpsr,
    output wire [31:0] trace_spsr,
    output wire        trace_reg_we,
    output wire [4:0]  trace_reg_addr,
    output wire [31:0] trace_reg_data,
    output wire        trace_mem_valid,
    output wire        trace_mem_we,
    output wire [31:0] trace_mem_addr,
    output wire [3:0]  trace_mem_be,
    output wire [31:0] trace_mem_data
);
    // -----------------------------------------------------------------
    // States.
    // -----------------------------------------------------------------
    localparam [3:0] S_FETCH  = 4'd0;   // ask for the instruction at pc
    localparam [3:0] S_DECODE = 4'd1;   // condition, traps, read Rm and Rs
    localparam [3:0] S_EXEC   = 4'd2;   // shifter and ALU; read Rn
    localparam [3:0] S_MEM    = 4'd3;   // the access of a single transfer
    localparam [3:0] S_LDWB   = 4'd4;   // a load with writeback: write Rd
    localparam [3:0] S_MEM2   = 4'd5;   // SWP: the write
    localparam [3:0] S_BLK    = 4'd6;   // LDM / STM: one register a cycle
    localparam [3:0] S_BLKWB  = 4'd7;   // LDM: write the base
    localparam [3:0] S_MUL1   = 4'd8;   // the product, four bits a cycle
    localparam [3:0] S_MUL2   = 4'd9;   // long: correct it for the signs
    localparam [3:0] S_MUL3   = 4'd10;  // accumulate and write the low word
    localparam [3:0] S_MUL4   = 4'd11;  // long: the same for the high word
    localparam [3:0] S_EXC    = 4'd12;  // exception entry

    // Exceptions, numbered as `trace_exc` reports them.
    localparam [2:0] X_NONE = 3'd0;
    localparam [2:0] X_UND  = 3'd1;
    localparam [2:0] X_SWI  = 3'd2;
    localparam [2:0] X_PABT = 3'd3;
    localparam [2:0] X_DABT = 3'd4;
    localparam [2:0] X_IRQ  = 3'd5;
    localparam [2:0] X_FIQ  = 3'd6;

    // Modes, as the low four bits of the mode field. Bit 4 is one in
    // every mode ARMv4T has, so it is not stored.
    localparam [3:0] M_USR = 4'b0000;
    localparam [3:0] M_FIQ = 4'b0001;
    localparam [3:0] M_IRQ = 4'b0010;
    localparam [3:0] M_SVC = 4'b0011;
    localparam [3:0] M_ABT = 4'b0111;
    localparam [3:0] M_UND = 4'b1011;

    // -----------------------------------------------------------------
    // Architectural state.
    // -----------------------------------------------------------------
    reg [3:0]  state;
    // state == S_DECODE, kept as a flip-flop for the register file's
    // read address.
    reg        in_decode;
    // The program counter: bit 0 does not exist, and bit 1 is zero in
    // ARM state.
    reg [31:1] pc;
    // The CPSR's twelve real bits, less the mode bit that is always one.
    reg        cpsr_n;
    reg        cpsr_z;
    reg        cpsr_c;
    reg        cpsr_v;
    reg        cpsr_i;
    reg        cpsr_f;
    reg        cpsr_t;
    reg [3:0]  cpsr_m;
    // The five SPSRs, in the same eleven bits: N Z C V I F T M[3:0].
    reg [10:0] spsr_fiq;
    reg [10:0] spsr_irq;
    reg [10:0] spsr_svc;
    reg [10:0] spsr_abt;
    reg [10:0] spsr_und;
    // r0..r14 of every mode. 0..14 are the user registers, 16..22 are
    // r8_fiq..r14_fiq, and the four pairs from 24 are r13 and r14 of
    // irq, svc, abt and und. 15 and 23 are never written.
    reg [31:0] regs [0:31];

    // -----------------------------------------------------------------
    // The instruction being executed, always in its ARM form.
    // -----------------------------------------------------------------
    reg [31:0] ir;
    // The two halves of a Thumb BL, which have no ARM form: 01 is the
    // first, 10 the second.
    reg [1:0]  ir_bl;
    // A Thumb instruction that reads the PC with bit 1 cleared.
    reg        ir_pcal;
    // The fetch of `ir` was aborted.
    reg        pabort;

    // Datapath registers.
    reg [31:0] opa;     // Rn
    reg [31:0] opb;     // the second operand, shifted
    reg        shc;     // and the shifter's carry out
    reg [31:0] rsv;     // Rs: a shift amount, or a multiplier
    reg [31:0] mar;     // the address of the data access
    reg [31:0] wbv;     // the base register's new value
    reg [31:0] mdr;     // a loaded word waiting to be written
    reg [63:0] prod;    // the product; the multiplier while it is made
    reg [2:0]  mcnt;    // which four bits of the multiplier are next
    reg        mulc;    // the carry out of the low word's accumulate
    reg [15:0] blk;     // LDM / STM: the registers still to transfer
    reg        blk_first;
    reg        blk_held;
    reg [2:0]  exc;     // the exception S_EXC enters

    // -----------------------------------------------------------------
    // Thumb. Every Thumb instruction but the two halves of BL is exactly
    // one ARM instruction, so the half-word is rewritten as that
    // instruction when it is fetched and one decoder serves both states.
    // The result is {bl, pcal, arm}.
    // -----------------------------------------------------------------
    localparam [31:0] ARM_UNDEFINED = 32'hE7F0_00F0;

    function [34:0] thumb_expand;
        input [15:0] h;
        reg [31:0] a;
        reg [1:0]  bl;
        reg        pcal;
        reg [3:0]  op4;
        begin
            a    = ARM_UNDEFINED;
            bl   = 2'b00;
            pcal = 1'b0;
            op4  = 4'd0;
            case (h[15:13])
                3'b000: begin
                    if (h[12:11] != 2'b11) begin
                        // 1: MOVS Rd, Rs, <shift> #imm5
                        a = {12'hE1B, 4'h0, 1'b0, h[2:0], h[10:6], h[12:11],
                             1'b0, 1'b0, h[5:3]};
                    end else begin
                        // 2: ADDS / SUBS Rd, Rs, Rn or #imm3
                        op4 = h[9] ? 4'b0010 : 4'b0100;
                        a = {4'hE, 2'b00, h[10], op4, 1'b1, 1'b0, h[5:3],
                             1'b0, h[2:0], 9'd0, h[8:6]};
                    end
                end
                3'b001: begin
                    // 3: MOVS / CMP / ADDS / SUBS Rd, #imm8
                    case (h[12:11])
                        2'b00:   op4 = 4'b1101;
                        2'b01:   op4 = 4'b1010;
                        2'b10:   op4 = 4'b0100;
                        default: op4 = 4'b0010;
                    endcase
                    a = {4'hE, 3'b001, op4, 1'b1, 1'b0, h[10:8], 1'b0,
                         h[10:8], 4'h0, h[7:0]};
                end
                3'b010: begin
                    if (h[12:10] == 3'b000) begin
                        // 4: the sixteen register operations
                        case (h[9:6])
                            4'h2, 4'h3, 4'h4, 4'h7:
                                // MOVS Rd, Rd, <shift> Rs
                                a = {12'hE1B, 4'h0, 1'b0, h[2:0], 1'b0,
                                     h[5:3], 1'b0,
                                     (h[9:6] == 4'h2) ? 2'b00 :
                                     (h[9:6] == 4'h3) ? 2'b01 :
                                     (h[9:6] == 4'h4) ? 2'b10 : 2'b11,
                                     1'b1, 1'b0, h[2:0]};
                            4'h9:
                                // NEG: RSBS Rd, Rs, #0
                                a = {12'hE27, 1'b0, h[5:3], 1'b0, h[2:0],
                                     12'd0};
                            4'hD:
                                // MULS Rd, Rs, Rd
                                a = {12'hE01, 1'b0, h[2:0], 4'h0, 1'b0,
                                     h[2:0], 4'b1001, 1'b0, h[5:3]};
                            default: begin
                                case (h[9:6])
                                    4'h0:    op4 = 4'b0000;
                                    4'h1:    op4 = 4'b0001;
                                    4'h5:    op4 = 4'b0101;
                                    4'h6:    op4 = 4'b0110;
                                    4'h8:    op4 = 4'b1000;
                                    4'hA:    op4 = 4'b1010;
                                    4'hB:    op4 = 4'b1011;
                                    4'hC:    op4 = 4'b1100;
                                    4'hE:    op4 = 4'b1110;
                                    default: op4 = 4'b1111;
                                endcase
                                a = {4'hE, 3'b000, op4, 1'b1, 1'b0, h[2:0],
                                     1'b0, h[2:0], 8'd0, 1'b0, h[5:3]};
                            end
                        endcase
                    end else if (h[12:10] == 3'b001) begin
                        // 5: the high registers, and BX
                        case (h[9:8])
                            2'b00:   a = {12'hE08, h[7], h[2:0], h[7],
                                          h[2:0], 8'd0, h[6:3]};
                            2'b01:   a = {12'hE15, h[7], h[2:0], 4'h0,
                                          8'd0, h[6:3]};
                            2'b10:   a = {12'hE1A, 4'h0, h[7], h[2:0],
                                          8'd0, h[6:3]};
                            default: a = {28'hE12FFF1, h[6:3]};
                        endcase
                    end else if (h[12:11] == 2'b01) begin
                        // 6: LDR Rd, [PC, #imm8 * 4]
                        a = {12'hE59, 4'hF, 1'b0, h[10:8], 2'b00, h[7:0],
                             2'b00};
                        pcal = 1'b1;
                    end else if (!h[9]) begin
                        // 7: LDR / STR / LDRB / STRB Rd, [Rb, Ro]
                        a = {4'hE, 3'b011, 2'b11, h[10], 1'b0, h[11], 1'b0,
                             h[5:3], 1'b0, h[2:0], 8'd0, 1'b0, h[8:6]};
                    end else begin
                        // 8: STRH / LDRH / LDSB / LDSH Rd, [Rb, Ro]
                        a = {4'hE, 3'b000, 4'b1100, h[11] | h[10], 1'b0,
                             h[5:3], 1'b0, h[2:0], 4'h0, 1'b1,
                             h[10] ? {1'b1, h[11]} : 2'b01, 1'b1, 1'b0,
                             h[8:6]};
                    end
                end
                3'b011: begin
                    // 9: LDR / STR / LDRB / STRB Rd, [Rb, #imm5]
                    a = {4'hE, 3'b010, 2'b11, h[12], 1'b0, h[11], 1'b0,
                         h[5:3], 1'b0, h[2:0],
                         h[12] ? {7'd0, h[10:6]} : {5'd0, h[10:6], 2'b00}};
                end
                3'b100: begin
                    if (!h[12]) begin
                        // 10: LDRH / STRH Rd, [Rb, #imm5 * 2]
                        a = {4'hE, 3'b000, 4'b1110, h[11], 1'b0, h[5:3],
                             1'b0, h[2:0], 2'b00, h[10:9], 4'b1011,
                             h[8:6], 1'b0};
                    end else begin
                        // 11: LDR / STR Rd, [SP, #imm8 * 4]
                        a = {4'hE, 3'b010, 4'b1100, h[11], 4'hD, 1'b0,
                             h[10:8], 2'b00, h[7:0], 2'b00};
                    end
                end
                3'b101: begin
                    if (!h[12]) begin
                        // 12: ADD Rd, PC or SP, #imm8 * 4
                        a = {12'hE28, h[11] ? 4'hD : 4'hF, 1'b0, h[10:8],
                             4'hF, h[7:0]};
                        pcal = ~h[11];
                    end else if (h[11:8] == 4'b0000) begin
                        // 13: ADD / SUB SP, #imm7 * 4
                        a = {4'hE, 3'b001, h[7] ? 4'b0010 : 4'b0100, 1'b0,
                             4'hD, 4'hD, 4'hF, 1'b0, h[6:0]};
                    end else if (h[10:9] == 2'b10) begin
                        // 14: PUSH {.., LR} and POP {.., PC}
                        if (h[11])
                            a = {16'hE8BD, h[8], 7'd0, h[7:0]};
                        else
                            a = {16'hE92D, 1'b0, h[8], 6'd0, h[7:0]};
                    end
                end
                3'b110: begin
                    if (!h[12]) begin
                        // 15: STMIA / LDMIA Rb!, {..}
                        a = {4'hE, 3'b100, 4'b0101, h[11], 1'b0, h[10:8],
                             8'd0, h[7:0]};
                    end else if (h[11:8] == 4'hF) begin
                        // 17: SWI
                        a = {8'hEF, 16'd0, h[7:0]};
                    end else if (h[11:8] != 4'hE) begin
                        // 16: B<cond>
                        a = {h[11:8], 4'b1010, {16{h[7]}}, h[7:0]};
                    end
                end
                default: begin
                    case (h[12:11])
                        2'b00: a = {8'hEA, {13{h[10]}}, h[10:0]};  // 18: B
                        // 19: BL, in its two halves
                        2'b10: begin a = {4'hE, 17'd0, h[10:0]}; bl = 2'b01; end
                        2'b11: begin a = {4'hE, 17'd0, h[10:0]}; bl = 2'b10; end
                        default: ;  // 11101: BLX in ARMv5T
                    endcase
                end
            endcase
            thumb_expand = {bl, pcal, a};
        end
    endfunction

    // -----------------------------------------------------------------
    // Decode. Everything here is a function of `ir`, which holds still
    // from DECODE to the end of the instruction.
    // -----------------------------------------------------------------
    wire        is_bl1 = ir_bl[0];
    wire        is_bl2 = ir_bl[1];
    wire        is_arm = ~(is_bl1 | is_bl2);

    wire [3:0]  rn = ir[19:16];
    wire [3:0]  rd = ir[15:12];
    wire [3:0]  rs = ir[11:8];
    wire [3:0]  rm = ir[3:0];

    wire        top0 = (ir[27:25] == 3'b000);
    wire        top1 = (ir[27:25] == 3'b001);
    wire        m9   = ir[7] & ir[4];
    // TST, TEQ, CMP and CMN without S: the status-register moves.
    wire        ctl  = (ir[24:23] == 2'b10) & ~ir[20];

    wire f_bx   = is_arm & (ir[27:4] == 24'h12FFF1);
    wire f_mul  = is_arm & top0 & m9 & (ir[6:5] == 2'b00) & (ir[24:22] == 3'b000);
    wire f_mull = is_arm & top0 & m9 & (ir[6:5] == 2'b00) & (ir[24:23] == 2'b01);
    wire f_swp  = is_arm & top0 & m9 & (ir[6:5] == 2'b00) & (ir[24:23] == 2'b10)
                & (ir[21:20] == 2'b00) & (ir[11:8] == 4'b0000);
    wire f_hw   = is_arm & top0 & m9 & (ir[6:5] != 2'b00)
                & (ir[20] | (ir[6:5] == 2'b01));
    wire f_mrs  = is_arm & top0 & ~m9 & ctl & ~ir[21] & (ir[7:4] == 4'b0000);
    wire f_msr  = is_arm & ((top0 & ~m9 & ctl & ir[21] & (ir[7:4] == 4'b0000))
                          | (top1 & ctl & ir[21]));
    wire f_dp   = is_arm & (top0 | top1) & ~(top0 & m9) & ~ctl;
    wire f_ldr  = is_arm & ((ir[27:25] == 3'b010) | ((ir[27:25] == 3'b011) & ~ir[4]));
    wire f_blk  = is_arm & (ir[27:25] == 3'b100);
    wire f_b    = is_arm & (ir[27:25] == 3'b101);
    wire f_swi  = is_arm & (ir[27:24] == 4'b1111);
    // Everything else takes the undefined instruction trap: the
    // unallocated encodings, and every coprocessor instruction.
    wire f_und  = is_arm & ~(f_bx | f_mul | f_mull | f_swp | f_hw | f_mrs
                           | f_msr | f_dp | f_ldr | f_blk | f_b | f_swi);

    wire dp_test = (ir[24:23] == 2'b10);
    // A data-processing instruction, or a load's register offset, whose
    // second operand is a register shifted by a constant.
    wire sh_const = (f_dp & ~ir[25] & ~ir[4]) | (f_ldr & ir[25]);
    wire sh_reg   = f_dp & ~ir[25] & ir[4];
    wire sh_rot   = (f_dp | f_msr) & ir[25];

    // A single transfer.
    wire m_load   = f_swp | ir[20];
    wire m_byte   = (f_ldr | f_swp) ? ir[22] : (ir[6:5] == 2'b10);
    wire m_half   = f_hw & ir[5];
    wire m_signed = f_hw & ir[6];
    wire m_wb     = (f_ldr | f_hw) & (~ir[24] | ir[21]) & (rn != 4'd15);

    // A block transfer.
    wire b_load   = ir[20];
    wire b_user   = ir[22] & ~(ir[20] & ir[15]);
    wire b_inlist = ir[rn];
    wire b_wb     = ir[21] & (rn != 4'd15) & ~(b_load & b_inlist);

    // -----------------------------------------------------------------
    // The condition.
    // -----------------------------------------------------------------
    reg cond_base;
    always @(*) begin
        case (ir[31:29])
            3'b000:  cond_base = cpsr_z;
            3'b001:  cond_base = cpsr_c;
            3'b010:  cond_base = cpsr_n;
            3'b011:  cond_base = cpsr_v;
            3'b100:  cond_base = cpsr_c & ~cpsr_z;
            3'b101:  cond_base = (cpsr_n == cpsr_v);
            3'b110:  cond_base = (cpsr_n == cpsr_v) & ~cpsr_z;
            default: cond_base = 1'b1;
        endcase
    end
    // 1111 is the NV condition of ARMv4: never.
    wire cond_ok = (ir[31:28] == 4'b1111) ? 1'b0 : (cond_base ^ ir[28]);

    // -----------------------------------------------------------------
    // The register file's addressing.
    // -----------------------------------------------------------------
    function [4:0] phys;
        input [3:0] mode;
        input [3:0] r;
        begin
            if (~r[3])
                phys = {1'b0, r};
            else if ((mode == M_FIQ) & (r != 4'd15))
                phys = {2'b10, r[2:0]};
            else if ((r == 4'd13) | (r == 4'd14)) begin
                case (mode)
                    M_IRQ:   phys = {4'b1100, ~r[0]};
                    M_SVC:   phys = {4'b1101, ~r[0]};
                    M_ABT:   phys = {4'b1110, ~r[0]};
                    M_UND:   phys = {4'b1111, ~r[0]};
                    default: phys = {1'b0, r};
                endcase
            end else
                phys = {1'b0, r};
        end
    endfunction

    // The next register of a block transfer: the lowest still listed.
    reg [3:0] b_idx;
    always @(*) begin
        casez (blk)
            16'b???????????????1: b_idx = 4'd0;
            16'b??????????????10: b_idx = 4'd1;
            16'b?????????????100: b_idx = 4'd2;
            16'b????????????1000: b_idx = 4'd3;
            16'b???????????10000: b_idx = 4'd4;
            16'b??????????100000: b_idx = 4'd5;
            16'b?????????1000000: b_idx = 4'd6;
            16'b????????10000000: b_idx = 4'd7;
            16'b???????100000000: b_idx = 4'd8;
            16'b??????1000000000: b_idx = 4'd9;
            16'b?????10000000000: b_idx = 4'd10;
            16'b????100000000000: b_idx = 4'd11;
            16'b???1000000000000: b_idx = 4'd12;
            16'b??10000000000000: b_idx = 4'd13;
            16'b?100000000000000: b_idx = 4'd14;
            default:              b_idx = 4'd15;
        endcase
    end
    wire [15:0] blk_rest = blk & (blk - 16'd1);
    wire        blk_last = (blk_rest == 16'd0);

    // Three read ports. In DECODE they read Rm, Rs and Rn, which is
    // every operand an instruction has, and DECODE is where the time
    // goes: the register read is in front of the shifter. So port 1
    // always reads Rm and port 3 always the first operand, with no state
    // in their addresses, and port 2 alone is shared — Rs in DECODE, on
    // a flag that is a flip-flop of its own, and afterwards whatever is
    // being stored, or the word a multiply accumulates onto.
    wire [3:0] ra1 = rm;
    reg  [3:0] ra2_late;
    always @(*) begin
        case (state)
            S_MEM2:  ra2_late = rm;
            S_BLK:   ra2_late = b_idx;
            default: ra2_late = rd;
        endcase
    end
    wire [3:0] ra2 = in_decode ? rs : ra2_late;
    // Rn, or what a branch adds its offset to.
    wire [3:0]  ra3 = is_bl2 ? 4'd14 : (is_bl1 | f_b) ? 4'd15 : rn;
    wire [3:0]  ra2_mode = ((state == S_BLK) & b_user) ? M_USR : cpsr_m;
    wire [31:0] rp1 = regs[phys(cpsr_m, ra1)];
    wire [31:0] rp2 = regs[phys(ra2_mode, ra2)];
    wire [31:0] rp3 = regs[phys(cpsr_m, ra3)];

    // The PC as an operand: the instruction's address plus eight, or plus
    // four in Thumb state. As a value to store it is plus twelve.
    wire [31:1] pc_seq  = pc + (cpsr_t ? 31'd1 : 31'd2);
    wire [31:1] pc_op   = pc + (cpsr_t ? 31'd2 : 31'd4);
    wire [31:0] pc_read = {pc_op[31:2], pc_op[1] & ~ir_pcal, 1'b0};
    wire [31:0] pc_str  = {pc + 31'd6, 1'b0};

    wire [31:0] op1 = (ra1 == 4'd15) ? pc_read : rp1;
    wire [31:0] op3 = (ra3 == 4'd15) ? pc_read : rp3;
    wire [31:0] op2 = (ra2 == 4'd15) ? pc_read : rp2;

    // -----------------------------------------------------------------
    // The second operand as DECODE latches it.
    // -----------------------------------------------------------------
    // How many registers a block transfer lists: four bits at a time,
    // then a tree.
    function [2:0] count4;
        input [3:0] v;
        begin
            count4 = {2'b00, v[0]} + {2'b00, v[1]} + {2'b00, v[2]} + {2'b00, v[3]};
        end
    endfunction
    wire [3:0] count_lo = {1'b0, count4(ir[3:0])}   + {1'b0, count4(ir[7:4])};
    wire [3:0] count_hi = {1'b0, count4(ir[11:8])}  + {1'b0, count4(ir[15:12])};
    wire [4:0] list_count = {1'b0, count_lo} + {1'b0, count_hi};

    reg [31:0] opb_next;
    always @(*) begin
        if (is_bl1)
            opb_next = {{9{ir[10]}}, ir[10:0], 12'd0};
        else if (is_bl2)
            opb_next = {20'd0, ir[10:0], 1'b0};
        else if (f_b)
            opb_next = cpsr_t ? {{7{ir[23]}}, ir[23:0], 1'b0}
                              : {{6{ir[23]}}, ir[23:0], 2'b00};
        else if (f_blk)
            opb_next = {25'd0, list_count, 2'b00};
        else if (f_swp)
            opb_next = 32'd0;
        else if (sh_rot)
            opb_next = {24'd0, ir[7:0]};
        else if (f_ldr & ~ir[25])
            opb_next = {20'd0, ir[11:0]};
        else if (f_hw & ir[22])
            opb_next = {24'd0, ir[11:8], ir[3:0]};
        else
            opb_next = op1;
    end

    // -----------------------------------------------------------------
    // The shifter, which works in DECODE: `opb` is latched already
    // shifted, with the carry out beside it, so that EXEC is the adder
    // and nothing in front of it. One set of rules, the shift-by-register ones, and the
    // constant forms are mapped onto them: LSR #0 and ASR #0 mean 32, and
    // ROR #0 is RRX.
    // -----------------------------------------------------------------
    wire [31:0] sh_src = opb_next;
    wire [1:0] sh_type = sh_rot ? 2'b11 : (sh_const | sh_reg) ? ir[6:5] : 2'b00;
    wire       sh_rrx  = sh_const & (ir[6:5] == 2'b11) & (ir[11:7] == 5'd0);
    wire [7:0] sh_amt  = sh_reg   ? op2[7:0]
                       : sh_rot   ? {3'd0, ir[11:8], 1'b0}
                       : sh_const ? {2'd0, (ir[11:7] == 5'd0) & (ir[6] ^ ir[5]), ir[11:7]}
                       : 8'd0;

    wire        sh_none = (sh_amt == 8'd0);
    wire        sh_ge32 = |sh_amt[7:5];
    wire        sh_eq32 = (sh_amt == 8'd32);

    // One rotator does all four. A right shift is a rotation with the
    // bits that came round masked off (or, for ASR, replaced by the
    // sign); a left shift is a right shift of the operand written
    // backwards, written backwards again. Either way the last bit shifted
    // out is the one the rotation leaves at the top.
    wire        sh_left = (sh_type == 2'b00);
    wire [31:0] src_rev;
    wire [31:0] sh_lsl;
    wire [31:0] sh_in   = sh_left ? src_rev : sh_src;
    wire [63:0] sh_dbl  = {sh_in, sh_in} >> sh_amt[4:0];
    wire [31:0] sh_ror  = sh_dbl[31:0];
    wire [31:0] sh_keep = 32'hFFFF_FFFF >> sh_amt[4:0];
    wire [31:0] sh_lsr  = sh_ror & sh_keep;
    wire [31:0] sh_asr  = sh_lsr | (~sh_keep & {32{sh_src[31]}});
    genvar gi;
    generate
        for (gi = 0; gi < 32; gi = gi + 1) begin : g_rev
            assign src_rev[gi] = sh_src[31 - gi];
            assign sh_lsl[gi]  = sh_lsr[31 - gi];
        end
    endgenerate

    reg [31:0] sh_val;
    reg        sh_c;
    always @(*) begin
        sh_val = sh_src;
        sh_c   = cpsr_c;
        if (sh_rrx) begin
            sh_val = {cpsr_c, sh_src[31:1]};
            sh_c   = sh_src[0];
        end else if (!sh_none) begin
            case (sh_type)
                2'b00: begin
                    sh_val = sh_ge32 ? 32'd0 : sh_lsl;
                    sh_c   = sh_ge32 ? (sh_eq32 & sh_src[0]) : sh_ror[31];
                end
                2'b01: begin
                    sh_val = sh_ge32 ? 32'd0 : sh_lsr;
                    sh_c   = sh_ge32 ? (sh_eq32 & sh_src[31]) : sh_ror[31];
                end
                2'b10: begin
                    sh_val = sh_ge32 ? {32{sh_src[31]}} : sh_asr;
                    sh_c   = sh_ge32 ? sh_src[31] : sh_ror[31];
                end
                default: begin
                    sh_val = sh_ror;
                    sh_c   = sh_ror[31];
                end
            endcase
        end
    end

    // -----------------------------------------------------------------
    // The ALU: one adder serves the eight arithmetic operations and
    // every address.
    // -----------------------------------------------------------------
    wire [3:0] alu_op = f_dp ? ir[24:21]
                      : (f_ldr | f_hw | f_blk) ? (ir[23] ? 4'b0100 : 4'b0010)
                      : 4'b0100;
    wire alu_rev = (alu_op == 4'b0011) | (alu_op == 4'b0111);            // RSB RSC
    wire alu_sub = (alu_op == 4'b0010) | (alu_op == 4'b0110) | (alu_op == 4'b1010);
    wire alu_cy  = (alu_op == 4'b0101) | (alu_op == 4'b0110) | (alu_op == 4'b0111);
    wire alu_arith = (alu_op[3:1] == 3'b001) | (alu_op[3:2] == 2'b01)
                   | (alu_op[3:1] == 3'b101);

    wire [31:0] add_x  = alu_rev ? ~opa : opa;
    wire [31:0] add_y  = alu_sub ? ~opb : opb;
    wire        add_ci = alu_cy ? cpsr_c : (alu_rev | alu_sub);
    wire [32:0] add    = {1'b0, add_x} + {1'b0, add_y} + {32'd0, add_ci};
    wire        add_v  = (add_x[31] == add_y[31]) & (add[31] != add_x[31]);

    reg [31:0] alu;
    always @(*) begin
        case (alu_op)
            4'b0000, 4'b1000: alu = opa & opb;
            4'b0001, 4'b1001: alu = opa ^ opb;
            4'b1100:          alu = opa | opb;
            4'b1101:          alu = opb;
            4'b1110:          alu = opa & ~opb;
            4'b1111:          alu = ~opb;
            default:          alu = add[31:0];
        endcase
    end

    // -----------------------------------------------------------------
    // The status registers.
    // -----------------------------------------------------------------
    wire [10:0] cpsr_now = {cpsr_n, cpsr_z, cpsr_c, cpsr_v, cpsr_i, cpsr_f,
                            cpsr_t, cpsr_m};
    wire has_spsr = (cpsr_m == M_FIQ) | (cpsr_m == M_IRQ) | (cpsr_m == M_SVC)
                  | (cpsr_m == M_ABT) | (cpsr_m == M_UND);
    // The SPSR of the current mode. User and System mode have none, and
    // read the CPSR in its place.
    reg [10:0] spsr_now;
    always @(*) begin
        case (cpsr_m)
            M_FIQ:   spsr_now = spsr_fiq;
            M_IRQ:   spsr_now = spsr_irq;
            M_SVC:   spsr_now = spsr_svc;
            M_ABT:   spsr_now = spsr_abt;
            M_UND:   spsr_now = spsr_und;
            default: spsr_now = cpsr_now;
        endcase
    end
    wire [31:0] cpsr_word = {cpsr_now[10:7], 20'd0, cpsr_now[6:4], 1'b1, cpsr_now[3:0]};
    wire [31:0] spsr_word = {spsr_now[10:7], 20'd0, spsr_now[6:4], 1'b1, spsr_now[3:0]};

    // -----------------------------------------------------------------
    // The data port.
    // -----------------------------------------------------------------
    wire in_mem  = (state == S_MEM) | (state == S_MEM2);
    wire in_blk  = (state == S_BLK);
    // STM stores the base's new value unless the base is the first
    // register of the list.
    wire b_store_new = (b_idx == rn) & ~blk_first & b_wb & ~b_user;
    wire [31:0] store_reg = (ra2 == 4'd15) ? pc_str : rp2;
    wire [31:0] store_val = (in_blk & b_store_new) ? wbv : store_reg;
    wire        st_byte = in_mem & m_byte;
    wire        st_half = in_mem & m_half;

    assign dmem_req   = in_mem | in_blk;
    assign dmem_we    = (state == S_MEM2) | ((state == S_MEM) & ~m_load)
                      | (in_blk & ~b_load);
    assign dmem_addr  = {mar[31:2], 2'b00};
    assign dmem_be    = st_byte ? (4'b0001 << mar[1:0])
                      : st_half ? (mar[1] ? 4'b1100 : 4'b0011)
                      : 4'b1111;
    assign dmem_wdata = st_byte ? {4{store_val[7:0]}}
                      : st_half ? {2{store_val[15:0]}}
                      : store_val;

    // What a load makes of the word. A word from an unaligned address is
    // rotated right by eight bits per byte of misalignment.
    wire [63:0] ld_rot  = {dmem_rdata, dmem_rdata} >> {mar[1:0], 3'b000};
    wire [15:0] ld_half = mar[1] ? dmem_rdata[31:16] : dmem_rdata[15:0];
    wire [7:0]  ld_byte = ld_rot[7:0];
    reg [31:0] ld_val;
    always @(*) begin
        if (m_byte)
            ld_val = {{24{m_signed & ld_byte[7]}}, ld_byte};
        else if (m_half) begin
            // From an odd address, which is UNPREDICTABLE: the unsigned
            // form rotates the half-word like a word, the signed form
            // reads the byte.
            if (mar[0])
                ld_val = m_signed ? {{24{ld_half[15]}}, ld_half[15:8]}
                                  : {ld_half[7:0], 16'd0, ld_half[15:8]};
            else
                ld_val = {{16{m_signed & ld_half[15]}}, ld_half};
        end else
            ld_val = ld_rot[31:0];
    end

    wire d_ok    = dmem_ready & ~dmem_abort;
    wire d_abort = dmem_ready & dmem_abort;

    // -----------------------------------------------------------------
    // The multiplier: shift and add, four bits of the multiplier a cycle
    // and so eight cycles for any product. `prod` starts as the
    // multiplier in its low half and ends as the unsigned 64-bit
    // product; a signed long multiply then takes each operand away from
    // the high word once for the other's sign. There is no hard
    // multiplier here on purpose: see the README.
    // -----------------------------------------------------------------
    wire [33:0] mul_p0 = (prod[0] ? {2'b00, opb} : 34'd0)
                       + (prod[1] ? {1'b0, opb, 1'b0} : 34'd0);
    wire [33:0] mul_p1 = (prod[2] ? {2'b00, opb} : 34'd0)
                       + (prod[3] ? {1'b0, opb, 1'b0} : 34'd0);
    wire [35:0] mul_pp = {2'b00, mul_p0} + {mul_p1, 2'b00};
    wire [35:0] mul_step = {4'd0, prod[63:32]} + mul_pp;
    // The accumulate, a word at a time through one adder: the low word
    // in MUL3 with the carry kept, the high word in MUL4. The high
    // word's old value is read beside the low one and held, so that
    // which is written first cannot matter.
    wire        mul_hi  = (state == S_MUL4);
    wire [31:0] mul_a   = mul_hi ? prod[63:32] : prod[31:0];
    wire [31:0] mul_b   = ~ir[21] ? 32'd0 : mul_hi ? mdr : op2;
    wire [32:0] mul_sum = {1'b0, mul_a} + {1'b0, mul_b} + {32'd0, mul_hi & mulc};
    wire [31:0] mul_fix = prod[63:32]
                        - ((ir[22] & opb[31]) ? rsv : 32'd0)
                        - ((ir[22] & rsv[31]) ? opb : 32'd0);

    // -----------------------------------------------------------------
    // Control: what this cycle does.
    // -----------------------------------------------------------------
    reg        fin;         // the instruction ends at this edge
    reg        pcw;         // and writes the PC
    reg [31:0] pc_tgt;
    reg        t_next;      // the T bit after this edge
    reg        i_next;
    reg        f_next;
    reg        restore;     // CPSR <- SPSR
    reg        set_nz;
    reg        set_cv;
    reg        new_n;
    reg        new_z;
    reg        new_c;
    reg        new_v;
    reg        msr_c;       // MSR writes the CPSR
    reg        msr_s;       // MSR writes the SPSR
    reg        wr_en;
    reg [4:0]  wr_idx;
    reg [31:0] wr_data;
    reg        trap;        // go to S_EXC
    reg [2:0]  trap_code;
    reg [3:0]  ns;

    // Exception entry: the mode, and the banked link register's value.
    reg [3:0] exc_mode;
    always @(*) begin
        case (exc)
            X_UND:   exc_mode = M_UND;
            X_SWI:   exc_mode = M_SVC;
            X_IRQ:   exc_mode = M_IRQ;
            X_FIQ:   exc_mode = M_FIQ;
            default: exc_mode = M_ABT;
        endcase
    end
    // UND and SWI return to the next instruction. A prefetch abort and
    // an interrupt return through `SUBS PC, LR, #4`, a data abort
    // through `SUBS PC, LR, #8`, in either state. `pc` is still the
    // instruction for a trap, and already the next one for an interrupt.
    wire [31:1] exc_lr = ((exc == X_UND) | (exc == X_SWI)) ? pc_seq
                       : (exc == X_DABT) ? pc + 31'd4
                       : pc + 31'd2;
    wire [4:0]  exc_vec = {exc[2] & (exc[1] | exc[0]) ? exc + 3'd1 : exc, 2'b00};

    wire in_exc = (state == S_EXC);
    wire priv   = (cpsr_m != M_USR);

    always @(*) begin
        fin       = 1'b0;
        pcw       = 1'b0;
        pc_tgt    = alu;
        t_next    = cpsr_t;
        i_next    = cpsr_i;
        f_next    = cpsr_f;
        restore   = 1'b0;
        set_nz    = 1'b0;
        set_cv    = 1'b0;
        new_n     = alu[31];
        new_z     = (alu == 32'd0);
        new_c     = alu_arith ? add[32] : shc;
        new_v     = alu_arith ? add_v : cpsr_v;
        msr_c     = 1'b0;
        msr_s     = 1'b0;
        wr_en     = 1'b0;
        wr_idx    = phys(cpsr_m, rd);
        wr_data   = alu;
        trap      = 1'b0;
        trap_code = X_UND;
        ns        = state;

        case (state)
            S_DECODE: begin
                if (pabort) begin
                    trap      = 1'b1;
                    trap_code = X_PABT;
                end else if (is_arm & ~cond_ok) begin
                    fin = 1'b1;
                end else if (f_und | f_swi) begin
                    trap      = 1'b1;
                    trap_code = f_swi ? X_SWI : X_UND;
                end else begin
                    ns = (f_mul | f_mull) ? S_MUL1 : S_EXEC;
                end
            end

            S_EXEC: begin
                if (is_bl1) begin
                    // LR = PC + (offset << 12)
                    fin    = 1'b1;
                    wr_en  = 1'b1;
                    wr_idx = phys(cpsr_m, 4'd14);
                end else if (is_bl2) begin
                    // PC = LR + (offset << 1); LR = the return address,
                    // with bit 0 set.
                    fin     = 1'b1;
                    pcw     = 1'b1;
                    wr_en   = 1'b1;
                    wr_idx  = phys(cpsr_m, 4'd14);
                    wr_data = {pc_seq, 1'b1};
                end else if (f_b) begin
                    fin     = 1'b1;
                    pcw     = 1'b1;
                    wr_en   = ir[24];
                    wr_idx  = phys(cpsr_m, 4'd14);
                    wr_data = {pc_seq, 1'b0};
                end else if (f_bx) begin
                    fin    = 1'b1;
                    pcw    = 1'b1;
                    pc_tgt = opb;
                    t_next = opb[0];
                end else if (f_mrs) begin
                    fin     = 1'b1;
                    wr_data = ir[22] ? spsr_word : cpsr_word;
                    pc_tgt  = wr_data;
                    if (rd == 4'd15) pcw = 1'b1;
                    else             wr_en = 1'b1;
                end else if (f_msr) begin
                    fin   = 1'b1;
                    msr_c = ~ir[22];
                    msr_s = ir[22];
                    if (~ir[22] & ir[16] & priv) begin
                        i_next = opb[7];
                        f_next = opb[6];
                    end
                end else if (f_dp) begin
                    fin = 1'b1;
                    if (~dp_test & (rd == 4'd15)) begin
                        pcw     = 1'b1;
                        restore = ir[20];
                    end else begin
                        wr_en  = ~dp_test;
                        set_nz = ir[20];
                        set_cv = ir[20];
                    end
                end else if (f_blk) begin
                    if (ir[15:0] == 16'd0) fin = 1'b1;
                    else                   ns = S_BLK;
                end else begin
                    ns = S_MEM;
                end
            end

            S_MEM: begin
                wr_idx  = phys(cpsr_m, rn);
                wr_data = wbv;
                if (d_abort) begin
                    trap      = 1'b1;
                    trap_code = X_DABT;
                end else if (d_ok) begin
                    if (~m_load) begin
                        fin   = 1'b1;
                        wr_en = m_wb;
                    end else if (f_swp) begin
                        ns = S_MEM2;
                    end else if (m_wb) begin
                        wr_en = 1'b1;
                        ns    = S_LDWB;
                    end else begin
                        fin     = 1'b1;
                        wr_idx  = phys(cpsr_m, rd);
                        wr_data = ld_val;
                        pc_tgt  = ld_val;
                        if (rd == 4'd15) pcw = 1'b1;
                        else             wr_en = 1'b1;
                    end
                end
            end

            S_LDWB: begin
                fin     = 1'b1;
                wr_data = mdr;
                pc_tgt  = mdr;
                if (rd == 4'd15) pcw = 1'b1;
                else             wr_en = 1'b1;
            end

            S_MEM2: begin
                wr_data = mdr;
                if (d_abort) begin
                    trap      = 1'b1;
                    trap_code = X_DABT;
                end else if (d_ok) begin
                    fin   = 1'b1;
                    wr_en = 1'b1;
                end
            end

            S_BLK: begin
                wr_idx  = phys(cpsr_m, rn);
                wr_data = blk_held ? mdr : wbv;
                pc_tgt  = dmem_rdata;
                if (d_abort) begin
                    trap      = 1'b1;
                    trap_code = X_DABT;
                end else if (d_ok) begin
                    if (~b_load) begin
                        if (blk_last) begin
                            fin   = 1'b1;
                            wr_en = b_wb;
                        end
                    end else if (b_idx == 4'd15) begin
                        // The PC is always the last register loaded, so
                        // the base can be written in the same cycle.
                        fin     = 1'b1;
                        pcw     = 1'b1;
                        restore = ir[22];
                        wr_en   = blk_held | b_wb;
                    end else begin
                        if ((b_idx != rn) | b_user) begin
                            wr_en   = 1'b1;
                            wr_idx  = phys(b_user ? M_USR : cpsr_m, b_idx);
                            wr_data = dmem_rdata;
                        end
                        if (blk_last) begin
                            if (blk_held | ((b_idx == rn) & ~b_user) | b_wb)
                                ns = S_BLKWB;
                            else
                                fin = 1'b1;
                        end
                    end
                end
            end

            S_BLKWB: begin
                fin     = 1'b1;
                wr_en   = 1'b1;
                wr_idx  = phys(cpsr_m, rn);
                wr_data = blk_held ? mdr : wbv;
            end

            S_MUL1: if (mcnt == 3'd7) ns = f_mull ? S_MUL2 : S_MUL3;
            S_MUL2: ns = S_MUL3;

            S_MUL3: begin
                wr_en   = 1'b1;
                wr_idx  = phys(cpsr_m, f_mull ? rd : rn);
                wr_data = mul_sum[31:0];
                new_n   = mul_sum[31];
                new_z   = (mul_sum[31:0] == 32'd0);
                if (f_mull) begin
                    ns = S_MUL4;
                end else begin
                    fin    = 1'b1;
                    set_nz = ir[20];
                end
            end

            S_MUL4: begin
                fin     = 1'b1;
                wr_en   = 1'b1;
                wr_idx  = phys(cpsr_m, rn);
                wr_data = mul_sum[31:0];
                new_n   = mul_sum[31];
                new_z   = (mul_sum[31:0] == 32'd0) & (prod[31:0] == 32'd0);
                set_nz  = ir[20];
            end

            S_EXC: begin
                wr_en   = 1'b1;
                wr_idx  = phys(exc_mode, 4'd14);
                wr_data = {exc_lr, 1'b0};
                t_next  = 1'b0;
                i_next  = 1'b1;
                f_next  = cpsr_f | (exc == X_FIQ);
            end

            default: ;
        endcase

        if (restore) begin
            t_next = spsr_now[4];
            i_next = spsr_now[6];
            f_next = spsr_now[5];
        end
    end

    // The end of an event -- an instruction or an exception entry -- is
    // where the interrupt inputs are looked at, with the masks as the
    // event leaves them. FIQ before IRQ.
    wire ev      = fin | in_exc;
    wire fiq_now = fiq & ~f_next;
    wire int_now = ev & (fiq_now | (irq & ~i_next));

    // An instruction that ends without touching the PC or the data port
    // asks for its successor in its own last cycle, so that straight-line
    // code spends no cycle in FETCH.
    wire ahead = fin & ~pcw & ~int_now
               & ((state == S_DECODE) | (state == S_EXEC) | (state == S_LDWB)
                | (state == S_BLKWB) | (state == S_MUL3) | (state == S_MUL4));

    wire [31:1] fetch_pc = ahead ? pc_seq : pc;
    assign imem_req  = (state == S_FETCH) | ahead;
    assign imem_addr = {fetch_pc[31:2], 2'b00};

    wire [15:0] fetch_half = fetch_pc[1] ? imem_rdata[31:16] : imem_rdata[15:0];
    wire [34:0] fetch_thumb = thumb_expand(fetch_half);
    wire        fetched = imem_req & imem_ready;

    wire [31:1] pc_branch = {pc_tgt[31:2], pc_tgt[1] & t_next};

    // The next state. A trap goes to exception entry; the end of an
    // event goes there too if an interrupt is due, and otherwise to
    // DECODE if the next instruction arrived in this cycle and to FETCH
    // if it did not.
    reg [3:0] state_n;
    always @(*) begin
        state_n = ns;
        if (trap)
            state_n = S_EXC;
        else if (ev)
            state_n = int_now ? S_EXC : (ahead & imem_ready) ? S_DECODE : S_FETCH;
        else if (state == S_FETCH)
            state_n = imem_ready ? S_DECODE : S_FETCH;
    end

    wire        wr_go = wr_en & (wr_idx != 5'd15);

    always @(posedge clk) begin
        if (wr_go) regs[wr_idx] <= wr_data;
    end

    // The datapath registers, which need no reset: each is written
    // before it is read.
    always @(posedge clk) begin
        case (state)
            S_DECODE: begin
                opb  <= sh_val;
                shc  <= sh_c;
                opa  <= op3;
                rsv  <= op2;
                prod <= {32'd0, op2};
                mcnt <= 3'd0;
            end
            S_EXEC: begin
                if (f_blk) begin
                    // Ascending: the base, or the word after it.
                    // Descending: the lowest address of the block.
                    mar <= (ir[23] ? opa : alu)
                         + ((ir[24] == ir[23]) ? 32'd4 : 32'd0);
                end else begin
                    mar <= ((f_swp | ir[24]) ? alu : opa);
                end
                wbv       <= alu;
                blk       <= ir[15:0];
                blk_first <= 1'b1;
                blk_held  <= 1'b0;
            end
            S_MEM: begin
                if (d_ok) mdr <= ld_val;
            end
            S_BLK: begin
                if (d_ok) begin
                    blk       <= blk_rest;
                    blk_first <= 1'b0;
                    mar       <= mar + 32'd4;
                    if (b_load & (b_idx == rn) & ~b_user) begin
                        mdr      <= dmem_rdata;
                        blk_held <= 1'b1;
                    end
                end
            end
            S_MUL1: begin
                prod <= {mul_step, prod[31:4]};
                mcnt <= mcnt + 3'd1;
            end
            S_MUL2: prod[63:32] <= mul_fix;
            S_MUL3: begin
                prod[31:0] <= mul_sum[31:0];
                mulc       <= mul_sum[32];
                mdr        <= op3;
            end
            default: ;
        endcase
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            // Reset: supervisor mode, ARM state, both interrupts masked,
            // execution from address zero. The flags, which the
            // architecture leaves UNPREDICTABLE, are cleared.
            state     <= S_FETCH;
            in_decode <= 1'b0;
            pc        <= 31'd0;
            cpsr_n    <= 1'b0;
            cpsr_z    <= 1'b0;
            cpsr_c    <= 1'b0;
            cpsr_v    <= 1'b0;
            cpsr_i    <= 1'b1;
            cpsr_f    <= 1'b1;
            cpsr_t    <= 1'b0;
            cpsr_m    <= M_SVC;
            ir        <= 32'd0;
            ir_bl     <= 2'b00;
            ir_pcal   <= 1'b0;
            pabort    <= 1'b0;
            exc       <= X_NONE;
            // The SPSRs are UNPREDICTABLE after reset too, and cleared.
            spsr_fiq  <= 11'd0;
            spsr_irq  <= 11'd0;
            spsr_svc  <= 11'd0;
            spsr_abt  <= 11'd0;
            spsr_und  <= 11'd0;
        end else begin
            // The fetch, in FETCH or a cycle ahead of it.
            if (fetched) begin
                if (cpsr_t) begin
                    ir      <= fetch_thumb[31:0];
                    ir_pcal <= fetch_thumb[32];
                    ir_bl   <= fetch_thumb[34:33];
                end else begin
                    ir      <= imem_rdata;
                    ir_pcal <= 1'b0;
                    ir_bl   <= 2'b00;
                end
                pabort <= imem_abort;
            end

            // The flags.
            if (restore) begin
                cpsr_n <= spsr_now[10];
                cpsr_z <= spsr_now[9];
                cpsr_c <= spsr_now[8];
                cpsr_v <= spsr_now[7];
                cpsr_m <= spsr_now[3:0];
            end else begin
                if (set_nz) begin
                    cpsr_n <= new_n;
                    cpsr_z <= new_z;
                end
                if (set_cv) begin
                    cpsr_c <= new_c;
                    cpsr_v <= new_v;
                end
                if (msr_c) begin
                    if (ir[19]) begin
                        cpsr_n <= opb[31];
                        cpsr_z <= opb[30];
                        cpsr_c <= opb[29];
                        cpsr_v <= opb[28];
                    end
                    // The control byte is privileged, and T is not
                    // written at all: only BX, an exception and a return
                    // from one change state.
                    if (ir[16] & priv) cpsr_m <= opb[3:0];
                end
                if (in_exc) cpsr_m <= exc_mode;
            end
            cpsr_t <= t_next;
            cpsr_i <= i_next;
            cpsr_f <= f_next;

            if (in_exc) begin
                case (exc_mode)
                    M_FIQ:   spsr_fiq <= cpsr_now;
                    M_IRQ:   spsr_irq <= cpsr_now;
                    M_SVC:   spsr_svc <= cpsr_now;
                    M_ABT:   spsr_abt <= cpsr_now;
                    default: spsr_und <= cpsr_now;
                endcase
            end else if (msr_s) begin
                case (cpsr_m)
                    M_FIQ: begin
                        if (ir[19]) spsr_fiq[10:7] <= opb[31:28];
                        if (ir[16]) spsr_fiq[6:0]  <= {opb[7:5], opb[3:0]};
                    end
                    M_IRQ: begin
                        if (ir[19]) spsr_irq[10:7] <= opb[31:28];
                        if (ir[16]) spsr_irq[6:0]  <= {opb[7:5], opb[3:0]};
                    end
                    M_SVC: begin
                        if (ir[19]) spsr_svc[10:7] <= opb[31:28];
                        if (ir[16]) spsr_svc[6:0]  <= {opb[7:5], opb[3:0]};
                    end
                    M_ABT: begin
                        if (ir[19]) spsr_abt[10:7] <= opb[31:28];
                        if (ir[16]) spsr_abt[6:0]  <= {opb[7:5], opb[3:0]};
                    end
                    M_UND: begin
                        if (ir[19]) spsr_und[10:7] <= opb[31:28];
                        if (ir[16]) spsr_und[6:0]  <= {opb[7:5], opb[3:0]};
                    end
                    default: ;
                endcase
            end

            // The sequencer.
            state     <= state_n;
            in_decode <= (state_n == S_DECODE);
            if (trap) begin
                exc <= trap_code;
            end else if (ev) begin
                pc <= in_exc ? {27'd0, exc_vec[4:1]}
                    : pcw    ? pc_branch
                    : pc_seq;
                if (int_now) exc <= fiq_now ? X_FIQ : X_IRQ;
            end
        end
    end

    // -----------------------------------------------------------------
    // The retirement trace.
    // -----------------------------------------------------------------
    generate
        if (TRACE != 0) begin : g_trace
            reg [31:0] raw;
            reg        t_valid;
            reg [31:0] t_pc;
            reg [31:0] t_insn;
            reg        t_thumb;
            reg [2:0]  t_exc;
            reg        t_reg_we;
            reg [4:0]  t_reg_addr;
            reg [31:0] t_reg_data;
            reg        t_mem_valid;
            reg        t_mem_we;
            reg [31:0] t_mem_addr;
            reg [3:0]  t_mem_be;
            reg [31:0] t_mem_data;
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    raw         <= 32'd0;
                    t_valid     <= 1'b0;
                    t_pc        <= 32'd0;
                    t_insn      <= 32'd0;
                    t_thumb     <= 1'b0;
                    t_exc       <= X_NONE;
                    t_reg_we    <= 1'b0;
                    t_reg_addr  <= 5'd0;
                    t_reg_data  <= 32'd0;
                    t_mem_valid <= 1'b0;
                    t_mem_we    <= 1'b0;
                    t_mem_addr  <= 32'd0;
                    t_mem_be    <= 4'd0;
                    t_mem_data  <= 32'd0;
                end else begin
                    if (fetched)
                        raw <= cpsr_t ? {16'd0, fetch_half} : imem_rdata;
                    t_valid <= ev;
                    if (ev) begin
                        t_pc    <= {pc, 1'b0};
                        // An interrupt is no instruction, and neither is
                        // a word whose fetch was aborted.
                        t_insn  <= (in_exc & ((exc == X_IRQ) | (exc == X_FIQ)
                                            | (exc == X_PABT))) ? 32'd0 : raw;
                        t_thumb <= cpsr_t;
                        t_exc   <= in_exc ? exc : X_NONE;
                    end
                    t_reg_we   <= wr_go;
                    t_reg_addr <= wr_idx;
                    t_reg_data <= wr_data;
                    t_mem_valid <= dmem_req & d_ok;
                    t_mem_we    <= dmem_we;
                    t_mem_addr  <= dmem_addr;
                    t_mem_be    <= dmem_be;
                    t_mem_data  <= dmem_we ? dmem_wdata : dmem_rdata;
                end
            end
            assign trace_valid     = t_valid;
            assign trace_pc        = t_pc;
            assign trace_insn      = t_insn;
            assign trace_thumb     = t_thumb;
            assign trace_exc       = t_exc;
            assign trace_cpsr      = cpsr_word;
            assign trace_spsr      = spsr_word;
            assign trace_reg_we    = t_reg_we;
            assign trace_reg_addr  = t_reg_addr;
            assign trace_reg_data  = t_reg_data;
            assign trace_mem_valid = t_mem_valid;
            assign trace_mem_we    = t_mem_we;
            assign trace_mem_addr  = t_mem_addr;
            assign trace_mem_be    = t_mem_be;
            assign trace_mem_data  = t_mem_data;
        end else begin : g_no_trace
            assign trace_valid     = 1'b0;
            assign trace_pc        = 32'd0;
            assign trace_insn      = 32'd0;
            assign trace_thumb     = 1'b0;
            assign trace_exc       = 3'd0;
            assign trace_cpsr      = 32'd0;
            assign trace_spsr      = 32'd0;
            assign trace_reg_we    = 1'b0;
            assign trace_reg_addr  = 5'd0;
            assign trace_reg_data  = 32'd0;
            assign trace_mem_valid = 1'b0;
            assign trace_mem_we    = 1'b0;
            assign trace_mem_addr  = 32'd0;
            assign trace_mem_be    = 4'd0;
            assign trace_mem_data  = 32'd0;
        end
    endgenerate
endmodule
