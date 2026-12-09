// w65c816 — a bus-cycle-accurate WDC 65C816 core.
//
// Where it comes from
//   Written from WDC's W65C816S datasheet (the register model, the
//   opcode matrix, and table 5-7, "Instruction Operation", which draws
//   every addressing mode cycle by cycle) and from public documentation
//   of the part's observable behaviour. No emulator's source and no
//   other core's was read. What decides whether it is right is data: the
//   SingleStepTests 65816 vectors, used as a black box. Where this
//   header says *measured*, a vector compares it; where it says
//   *quoted*, it is a reading of the datasheet that nothing here has
//   measured. `README.md` beside this file has the numbers. **One rule
//   goes against the vectors**: the pointer of (d,x) in emulation mode
//   with DL != 0, below. For that rule alone two emulators' handling
//   was read, as a description of behaviour, to learn what they had
//   been told by a console; no code was taken from them.
//
// What it does
//   All 256 opcodes, in emulation mode (E = 1) and native mode, with
//   eight- and sixteen-bit accumulator (M) and index registers (X), over
//   a 24-bit address: sixteen bits and a bank byte, which the original
//   multiplexes onto its data pins and this core simply brings out as
//   `addr[23:16]`.
//
//   Like the original, the core performs **exactly one bus cycle per
//   enabled clock**, so a cycle is an access — or an *internal* cycle,
//   where the address is driven and nothing is transferred — and the
//   count for each instruction is the datasheet's. The addresses are the
//   real ones too, internal cycles included, because the wrapper a
//   Super Nintendo puts round this part chooses the length of every
//   cycle from the address and from `vda` and `vpa`:
//
//     vda vpa
//      1   1   opcode fetch
//      0   1   operand fetch: the rest of the instruction
//      1   0   data: an operand, a pointer, the stack, a vector
//      0   0   internal
//
//   The cycles, counting the opcode fetch as the first. `+m` is one more
//   when the operand is sixteen bits wide (M clear, or X clear for the
//   index instructions); `+d` one more when the low byte of D is not
//   zero; `+i` one more when the index is sixteen bits wide, when adding
//   it carried out of the low byte, or when the instruction writes. All
//   *measured*.
//
//     implied / accumulator    2            immediate            2 +m
//     d                        3 +d +m      d,x  d,y             4 +d +m
//     (d)                      5 +d +m      (d,x)                6 +d +m
//     (d),y                    5 +d +i +m   [d]  [d],y           6 +d +m
//     a                        4 +m         a,x  a,y             4 +i +m
//     al  al,x                 5 +m         d,s                  4 +m
//     (d,s),y                  7 +m
//     read-modify-write        the read's count and two more, three
//                              when sixteen bits wide: the operand is
//                              read low then high, there is one modify
//                              cycle, and it is written **high then
//                              low**
//     branches                 2, +1 taken, +1 more taken across a page
//                              in emulation mode only; BRL 4
//     JMP a 3   JMP al 4   JMP (a) 5   JMP [a] 6   JMP (a,x) 6
//     JSR a 6   JSL 8      JSR (a,x) 8 RTS 6       RTL 6
//     RTI 6 in emulation mode, 7 in native
//     pushes 3 +m   pulls 4 +m   PEA 5   PEI 6 +d   PER 6
//     BRK / COP 7 in emulation mode, 8 in native
//     REP / SEP 3   XBA 3   WDM 2   WAI / STP 3 and then stopped
//     MVN / MVP 7 for each byte moved
//
//   What an internal cycle puts on the address bus is, with three
//   exceptions, **the address of the cycle before** — the part leaves
//   its address latches alone — and `ab` is those latches. The
//   exceptions: an implied instruction's second cycle and a stack
//   instruction's are at PBR:PC, one past the opcode; and the `+i`
//   cycle is at the *uncorrected* indexed address — DBR, the operand's
//   high byte, and the low byte plus the index's low byte with the
//   carry dropped.
//
//   Wrapping, all *measured* except where marked:
//
//     * a direct-page operand or pointer is in bank zero and wraps at
//       $FFFF there; a stack access too.
//     * an absolute or long operand's second byte, and an index added
//       to an absolute or long address, **carry into the bank**.
//     * in emulation mode with DL = 0, d,x and d,y wrap inside the
//       direct page, as on a 6502, and so does the pointer of (d,x) —
//       its high byte comes from the start of the page when the low
//       one was the last byte of it. The pointer of **(d) and (d),y is
//       given the same wrap, and that is quoted**: none of the suite's
//       cases has DL = 0 with an operand of $FF in those two modes.
//       [d], [d],y and PEI do **not** wrap there (measured: seven
//       cases).
//     * in emulation mode with DL != 0, d,x, d,y and the pointers of
//       (d) and (d),y do not wrap in a page — but **the pointer of
//       (d,x) still does**: its low byte is read from D + d + X with
//       no wrap, and its high byte from the address one past that
//       *within the same page*. So D = $011A, X = $EE and ($F7,x)
//       read $02FF and then $0200, not $0300. This is **against the
//       vectors**, which read $0300 in 264 cases and were made by an
//       emulator, and with gilyon/snes-tests' `cputest-full`, whose
//       author records it as found on a console. Nothing here has
//       measured it. `README.md` has the evidence and the 264 cases'
//       names are the test's exception list. *Until 9 December 2026
//       this line read "with DL != 0 nothing wraps in a page", which
//       was the vectors' reading.*
//     * in emulation mode the stack is page one for every instruction
//       the 6502 had. The ones the 65C816 added — PEA, PEI, PER, PHD,
//       PLD, PLB, JSL, RTL, JSR (a,x) — use all sixteen bits of S while
//       they run, so a pull at S = $01FF reads $0200 and a push at
//       $0100 goes on to $00FF, and S is put back in page one when
//       they finish.
//     * JMP (a) and JMP [a] read their pointer in bank zero; JMP (a,x)
//       and JSR (a,x) read theirs in the program bank, the index
//       wrapping inside it.
//
//   Decimal mode, in both widths, with the flags the CMOS parts give:
//   N and Z are the decimal result's, C is the decimal carry, and V is
//   the signed overflow of the last digit's sum **before** it is
//   corrected. Digits that are not decimal go through the same adder
//   and come out as the part's do. Measured, by every ADC and SBC case
//   with D set.
//
//   Read-modify-write. `ml` (the original's MLB, inverted) is high from
//   the first read to the last write. In native mode the modify cycle
//   is internal; **in emulation mode it writes back what was read**, as
//   a 6502 does, with `we` high and `vda` low — a wrapper that wants
//   the 6502's double write to reach a register must honour `we` in
//   that cycle. Measured.
//
//   MVN and MVP move one byte in seven cycles and then **fetch
//   themselves again**: opcode, the two bank bytes, the read, the
//   write, two internal cycles, with PC put back until C has gone from
//   zero to $FFFF. So an interrupt is taken between bytes and returns
//   into the move. DBR is left as the destination bank. Measured.
//
//   The status register. N, V, M, X, D, I, Z and C are flip-flops, and
//   so is E. With E set, M and X are held at one and bit 4 of a pushed
//   status byte is B: set by BRK, COP and PHP, clear when an interrupt
//   pushes. Setting X, by SEP, PLP, RTI or XCE, clears the high bytes of
//   X and Y. `mf` and `xf` change with the flags, which is at the end of
//   an instruction — RTI's too, which holds the status byte it pulled
//   until its last cycle. Measured.
//
//   Interrupts, in the priority RES > NMI > IRQ. **None of this is
//   measured**: no vector contains one. It is the datasheet's drawing,
//   and `tests/w65c816.rs` holds it to that drawing with a program.
//
//     RES  `rst_n` low resets the registers; releasing it runs seven
//          cycles in emulation mode that read where an interrupt would
//          push, and jumps through $00FFFC. E, M, X and I are set, D,
//          the direct register, both bank registers and the high bytes
//          of X and Y are cleared, and S ends at $01FD.
//     NMI  edge triggered: a low-to-high transition of `nmi`, sampled
//          on every clock whether enabled or not, sets a latch that
//          only taking the interrupt clears. Not masked. Vectors
//          through $00FFEA, or $00FFFA in emulation mode.
//     IRQ  level triggered and masked by I. $00FFEE, or $00FFFE.
//     BRK  $00FFE6, or $00FFFE — the IRQ's — in emulation mode.
//     COP  $00FFE4, or $00FFF4.
//
//     An interrupt sequence is a discarded opcode fetch at PBR:PC, an
//     internal cycle, then PBR (native mode only), PCH, PCL and P
//     pushed, then the vector's two bytes with `vp` high. It sets I,
//     clears D and clears PBR. BRK and COP skip the first two cycles
//     and fetch their signature byte instead, and push the address
//     after it.
//
//   An interrupt is decided in an instruction's last cycle, with the
//   flags as they were before it, which gives CLI, SEI and PLP the one
//   instruction of delay a 6502's have. `irq` and `nmi` are active
//   high here and must be synchronous to `clk`.
//
//   WAI stops after three cycles with `waiting` high until either line
//   is raised: an NMI or an unmasked IRQ is then taken, and a masked
//   IRQ simply lets the next instruction run. STP stops with `stopped`
//   high until reset.
//
//   `ce` and `rdy`. A bus cycle ends at a rising edge with both high.
//   `ce` is the clock enable: a system on one fast clock gives it one
//   pulse per processor cycle, and a wrapper that stretches a cycle
//   delays the pulse. `rdy` low holds the cycle in the same way and is
//   kept as a separate input for whatever stops the processor from
//   outside — DMA on a Super Nintendo. The address, `we`, `vda` and
//   `vpa` are combinational from registers and valid for the whole of a
//   cycle, however long it is made.
//
// What it does not do
//   **The cycle count and the cycle's contents are the original's; its
//   shape is not.** This is a synchronous core on one clock edge: no
//   PHI2, no bank byte on the data pins in the first half of a cycle,
//   no setup and hold. The original's RDY is a bidirectional pin that
//   WAI pulls low; here `rdy` is an input only, and WAI is reported on
//   `waiting`.
//
//   No ABORT. The pin's promise — that the instruction under way
//   finishes without changing a register, so it can be run again — is a
//   shadow of every register or a second way through every instruction,
//   and a Super Nintendo ties the pin high. The vector at $00FFE8 is
//   never taken.
//
//   No interrupt is sampled mid-instruction: one decision, in the last
//   cycle. The original samples its lines a cycle before an instruction
//   ends, so an edge arriving in the very last cycle is taken here one
//   instruction sooner than the part would take it. A wrapper that
//   needs that exact needs to delay the line by a cycle; nothing here
//   measures which is right.
//
//   RES leaves A, the low bytes of X and Y, and N, V, Z and C undefined
//   on the part; here they are cleared, because a register has to start
//   somewhere.
//
//   WDM, the reserved opcode, is two bytes and two cycles and changes
//   nothing, which is what the vectors record of it.
//
//   `dout` is driven in every cycle rather than floating on a read, and
//   there is no BE, no SO-style pin and no RDY output: this is a pair
//   of unidirectional buses, not the original's pins.
module w65c816 #(
    // Save-state. 0 (the default) leaves the restore path compile-time
    // dead, so a consumer that never saves pays nothing for it.
    parameter SS_ENABLE = 0
) (
    input  wire        clk,
    input  wire        rst_n,

    // One bus cycle is taken at each rising edge where `ce` and `rdy`
    // are both high. `ce` is the clock enable a wrapper uses to stretch
    // a cycle; `rdy` low holds the access, read or write, as it stands.
    input  wire        ce,
    input  wire        rdy,

    // The bus. `addr[23:16]` is the bank byte, which the original
    // multiplexes onto its data pins.
    output reg  [23:0] addr,
    output reg  [7:0]  dout,
    input  wire [7:0]  din,
    output reg         we,
    // What kind of cycle this is. Both low is an internal cycle: the
    // address is driven but nothing is transferred.
    output reg         vda,       // valid data address
    output reg         vpa,       // valid program address
    output wire        vp,        // vector pull (the original's VPB, inverted)
    output wire        ml,        // memory lock (the original's MLB, inverted)
    output wire        emu,       // the E flag
    output wire        mf,        // the M flag
    output wire        xf,        // the X flag

    // Interrupt requests, active high and synchronous to `clk`.
    input  wire        irq,
    input  wire        nmi,

    // High while WAI is waiting for an interrupt, and after STP.
    output wire        waiting,
    output wire        stopped,

    // Save-state. `ss_o` is every scalar functional flip-flop of the
    // core, concatenated in the fixed order the `assign ss_o` below
    // lists (and the restore branch mirrors, so the two cannot drift).
    // To restore, drive `ss_i` with a value previously read from `ss_o`
    // and raise `ss_we` for one clock with `ce` low (the core paused);
    // the whole state loads on that edge, ahead of any functional
    // update. Width is SS_W. Dead unless SS_ENABLE is non-zero.
    output wire [214:0] ss_o,
    input  wire [214:0] ss_i,
    input  wire         ss_we
);
    // Save-state width: a_r,x_r,y_r,s_r,d_r,pc (16 each) = 96; pbr,dbr
    // (8 each) = 16; the nine flags p_n..p_e = 9; ir = 8; op = 6; am = 5;
    // ab,aa (24 each) = 48; md = 16; st = 6; int_kind = 3; nmi_q,nmi_pend
    // = 2. Total 215.
    localparam SS_W = 215;
    wire ss_load = (SS_ENABLE != 0) & ss_we;
    // -----------------------------------------------------------------
    // Addressing modes.
    // -----------------------------------------------------------------
    localparam [4:0] AM_IMP   = 5'd0;   // implied, or one of the special shapes
    localparam [4:0] AM_ACC   = 5'd1;   // accumulator
    localparam [4:0] AM_IMM   = 5'd2;   // #
    localparam [4:0] AM_DP    = 5'd3;   // d
    localparam [4:0] AM_DPX   = 5'd4;   // d,x
    localparam [4:0] AM_DPY   = 5'd5;   // d,y
    localparam [4:0] AM_IND   = 5'd6;   // (d)
    localparam [4:0] AM_INDX  = 5'd7;   // (d,x)
    localparam [4:0] AM_INDY  = 5'd8;   // (d),y
    localparam [4:0] AM_INDL  = 5'd9;   // [d]
    localparam [4:0] AM_INDLY = 5'd10;  // [d],y
    localparam [4:0] AM_ABS   = 5'd11;  // a
    localparam [4:0] AM_ABX   = 5'd12;  // a,x
    localparam [4:0] AM_ABY   = 5'd13;  // a,y
    localparam [4:0] AM_ABL   = 5'd14;  // al
    localparam [4:0] AM_ALX   = 5'd15;  // al,x
    localparam [4:0] AM_SR    = 5'd16;  // d,s
    localparam [4:0] AM_SRIY  = 5'd17;  // (d,s),y

    // -----------------------------------------------------------------
    // Operations.
    // -----------------------------------------------------------------
    // The eight of group one, in the order opcode bits 7:5 name them.
    localparam [5:0] OP_ORA  = 6'd0;
    localparam [5:0] OP_AND  = 6'd1;
    localparam [5:0] OP_EOR  = 6'd2;
    localparam [5:0] OP_ADC  = 6'd3;
    localparam [5:0] OP_STA  = 6'd4;
    localparam [5:0] OP_LDA  = 6'd5;
    localparam [5:0] OP_CMP  = 6'd6;
    localparam [5:0] OP_SBC  = 6'd7;
    localparam [5:0] OP_CPX  = 6'd8;
    localparam [5:0] OP_CPY  = 6'd9;
    localparam [5:0] OP_BIT  = 6'd10;
    localparam [5:0] OP_LDX  = 6'd11;
    localparam [5:0] OP_LDY  = 6'd12;
    localparam [5:0] OP_STX  = 6'd13;
    localparam [5:0] OP_STY  = 6'd14;
    localparam [5:0] OP_STZ  = 6'd15;
    localparam [5:0] OP_ASL  = 6'd16;
    localparam [5:0] OP_LSR  = 6'd17;
    localparam [5:0] OP_ROL  = 6'd18;
    localparam [5:0] OP_ROR  = 6'd19;
    localparam [5:0] OP_INC  = 6'd20;
    localparam [5:0] OP_DEC  = 6'd21;
    localparam [5:0] OP_TSB  = 6'd22;
    localparam [5:0] OP_TRB  = 6'd23;
    localparam [5:0] OP_IMP  = 6'd24;  // every two-cycle implied instruction
    localparam [5:0] OP_XBA  = 6'd25;
    localparam [5:0] OP_WAI  = 6'd26;
    localparam [5:0] OP_STP  = 6'd27;
    localparam [5:0] OP_WDM  = 6'd28;
    localparam [5:0] OP_REP  = 6'd29;
    localparam [5:0] OP_SEP  = 6'd30;
    localparam [5:0] OP_BRA  = 6'd31;  // the eight conditional branches and BRA
    localparam [5:0] OP_BRL  = 6'd32;
    localparam [5:0] OP_JMP  = 6'd33;  // JMP a
    localparam [5:0] OP_JML  = 6'd34;  // JMP al
    localparam [5:0] OP_JMI  = 6'd35;  // JMP (a)
    localparam [5:0] OP_JMLI = 6'd36;  // JMP [a]
    localparam [5:0] OP_JMX  = 6'd37;  // JMP (a,x)
    localparam [5:0] OP_JSR  = 6'd38;  // JSR a
    localparam [5:0] OP_JSL  = 6'd39;  // JSL al
    localparam [5:0] OP_JSX  = 6'd40;  // JSR (a,x)
    localparam [5:0] OP_RTS  = 6'd41;
    localparam [5:0] OP_RTL  = 6'd42;
    localparam [5:0] OP_RTI  = 6'd43;
    localparam [5:0] OP_PSH  = 6'd44;  // PHA PHX PHY PHP PHB PHK PHD
    localparam [5:0] OP_PUL  = 6'd45;  // PLA PLX PLY PLP PLB PLD
    localparam [5:0] OP_PEA  = 6'd46;
    localparam [5:0] OP_PEI  = 6'd47;
    localparam [5:0] OP_PER  = 6'd48;
    localparam [5:0] OP_BRK  = 6'd49;  // BRK and COP
    localparam [5:0] OP_MOV  = 6'd50;  // MVN and MVP

    // What the instruction does with the operand at its effective
    // address.
    localparam [1:0] K_NONE  = 2'd0;
    localparam [1:0] K_READ  = 2'd1;
    localparam [1:0] K_WRITE = 2'd2;
    localparam [1:0] K_RMW   = 2'd3;

    // Which sequence put the core into the interrupt states.
    localparam [2:0] K_BRK = 3'd0;
    localparam [2:0] K_COP = 3'd1;
    localparam [2:0] K_IRQ = 3'd2;
    localparam [2:0] K_NMI = 3'd3;
    localparam [2:0] K_RES = 3'd4;

    // -----------------------------------------------------------------
    // States. One state is one bus cycle.
    // -----------------------------------------------------------------
    localparam [5:0] S_FETCH = 6'd0;   // opcode at PBR:PC, PC++
    localparam [5:0] S_OP1   = 6'd1;   // first operand byte at PBR:PC
    localparam [5:0] S_OP2   = 6'd2;   // second
    localparam [5:0] S_OP3   = 6'd3;   // third
    localparam [5:0] S_DLIO  = 6'd4;   // internal: the cycle DL != 0 costs
    localparam [5:0] S_IDXIO = 6'd5;   // internal: adding the index / S
    localparam [5:0] S_PTR0  = 6'd6;   // pointer low, bank 0
    localparam [5:0] S_PTR1  = 6'd7;   // pointer high
    localparam [5:0] S_PTR2  = 6'd8;   // pointer bank
    localparam [5:0] S_FIX   = 6'd9;   // internal: the indexed-address cycle
    localparam [5:0] S_SRIO  = 6'd10;  // internal: (d,s),y
    localparam [5:0] S_RD0   = 6'd11;  // operand low
    localparam [5:0] S_RD1   = 6'd12;  // operand high
    localparam [5:0] S_WR0   = 6'd13;  // store low
    localparam [5:0] S_WR1   = 6'd14;  // store high
    localparam [5:0] S_RMIO  = 6'd15;  // read-modify-write: the modify cycle
    localparam [5:0] S_RW1   = 6'd16;  // read-modify-write: write high
    localparam [5:0] S_RW0   = 6'd17;  // read-modify-write: write low
    localparam [5:0] S_IMPL  = 6'd18;  // internal at PBR:PC; implied execute
    localparam [5:0] S_IMPL2 = 6'd19;  // internal: XBA, WAI, STP
    localparam [5:0] S_WAIT  = 6'd20;  // WAI, until an interrupt line
    localparam [5:0] S_STOP  = 6'd21;  // STP, until reset
    localparam [5:0] S_BR1   = 6'd22;  // internal: branch taken
    localparam [5:0] S_BR2   = 6'd23;  // internal: taken across a page, E = 1
    localparam [5:0] S_BRL   = 6'd24;  // internal: BRL
    localparam [5:0] S_REPIO = 6'd25;  // internal: REP / SEP
    localparam [5:0] S_PERIO = 6'd26;  // internal: PER
    localparam [5:0] S_SIO1  = 6'd27;  // internal at PBR:PC, stack instruction
    localparam [5:0] S_SIO2  = 6'd28;  // internal: a pull's second
    localparam [5:0] S_PSH1  = 6'd29;  // push high
    localparam [5:0] S_PSH0  = 6'd30;  // push low
    localparam [5:0] S_PL0   = 6'd31;  // pull low
    localparam [5:0] S_PL1   = 6'd32;  // pull high
    localparam [5:0] S_RTIP  = 6'd33;  // RTI: pull P
    localparam [5:0] S_RT0   = 6'd34;  // pull PCL
    localparam [5:0] S_RT1   = 6'd35;  // pull PCH
    localparam [5:0] S_RT2   = 6'd36;  // pull PBR
    localparam [5:0] S_RTSIO = 6'd37;  // internal: RTS
    localparam [5:0] S_JSRIO = 6'd38;  // internal: JSR a
    localparam [5:0] S_JSLPB = 6'd39;  // JSL: push PBR
    localparam [5:0] S_JSLIO = 6'd40;  // internal: JSL
    localparam [5:0] S_JXPH  = 6'd41;  // JSR (a,x): push PCH
    localparam [5:0] S_JXPL  = 6'd42;  // JSR (a,x): push PCL
    localparam [5:0] S_JXIO  = 6'd43;  // internal: (a,x)
    localparam [5:0] S_JX0   = 6'd44;  // (a,x): target low at PBR:AA+X
    localparam [5:0] S_JX1   = 6'd45;  // (a,x): target high
    localparam [5:0] S_JI0   = 6'd46;  // (a) / [a]: target low at 00:AA
    localparam [5:0] S_JI1   = 6'd47;  // target high
    localparam [5:0] S_JI2   = 6'd48;  // [a]: target bank
    localparam [5:0] S_INT1  = 6'd49;  // interrupt: discarded fetch at PBR:PC
    localparam [5:0] S_INT2  = 6'd50;  // interrupt: internal at PBR:PC
    localparam [5:0] S_INTPB = 6'd51;  // push PBR (native only)
    localparam [5:0] S_INTPH = 6'd52;  // push PCH (a read during reset)
    localparam [5:0] S_INTPL = 6'd53;  // push PCL (a read during reset)
    localparam [5:0] S_INTP  = 6'd54;  // push P   (a read during reset)
    localparam [5:0] S_VECL  = 6'd55;  // vector low
    localparam [5:0] S_VECH  = 6'd56;  // vector high
    localparam [5:0] S_MVRD  = 6'd57;  // block move: read source
    localparam [5:0] S_MVWR  = 6'd58;  // block move: write destination
    localparam [5:0] S_MVIO1 = 6'd59;  // internal
    localparam [5:0] S_MVIO2 = 6'd60;  // internal; count

    // -----------------------------------------------------------------
    // Architectural and internal state.
    // -----------------------------------------------------------------
    reg [15:0] a_r;       // C: B in the high byte, A in the low
    reg [15:0] x_r;
    reg [15:0] y_r;
    reg [15:0] s_r;
    reg [15:0] d_r;
    reg [15:0] pc;
    reg [7:0]  pbr;
    reg [7:0]  dbr;
    reg        p_n;
    reg        p_v;
    reg        p_m;
    reg        p_x;
    reg        p_d;
    reg        p_i;
    reg        p_z;
    reg        p_c;
    reg        p_e;

    reg [7:0]  ir;        // the opcode being executed
    reg [23:0] ab;        // the address of the previous cycle
    reg [23:0] aa;        // operand bytes, then the pointer they led to
    reg [15:0] md;        // data a cycle read and a later one needs
    reg [5:0]  st;
    reg [2:0]  int_kind;
    reg        nmi_q;     // `nmi` one clock ago, for the edge
    reg        nmi_pend;  // an edge seen and not yet serviced

    wire adv = ce & rdy;

    // -----------------------------------------------------------------
    // Decode. The byte on the bus during a fetch is decoded there and
    // then: `op_f` and `am_f` choose the fetch's next state and are
    // registered as `op` and `am`, which is what every later cycle of
    // the instruction reads. So the decoder is in front of a register
    // and not in front of the arithmetic.
    // -----------------------------------------------------------------
    wire [7:0] opc = din;
    reg  [5:0] op;
    reg  [4:0] am;

    // Columns 1, 3, 5, 7, 9, D and F of the opcode matrix, and column 2
    // of its odd rows, are the eight group-one operations in fifteen
    // addressing modes. $89 is the one hole: BIT #, where STA # would be.
    wire g1 = (opc[0] & (opc[3:0] != 4'hB)) | (opc[4:0] == 5'h12);

    reg [4:0] g1_am;
    always @(*) begin
        case (opc[4:0])
            5'h01:   g1_am = AM_INDX;
            5'h03:   g1_am = AM_SR;
            5'h05:   g1_am = AM_DP;
            5'h07:   g1_am = AM_INDL;
            5'h09:   g1_am = AM_IMM;
            5'h0D:   g1_am = AM_ABS;
            5'h0F:   g1_am = AM_ABL;
            5'h11:   g1_am = AM_INDY;
            5'h12:   g1_am = AM_IND;
            5'h13:   g1_am = AM_SRIY;
            5'h15:   g1_am = AM_DPX;
            5'h17:   g1_am = AM_INDLY;
            5'h19:   g1_am = AM_ABY;
            5'h1D:   g1_am = AM_ABX;
            default: g1_am = AM_ALX;
        endcase
    end

    reg [4:0] am_f;
    reg [5:0] op_f;
    always @(*) begin
        am_f = AM_IMP;
        op_f = OP_IMP;
        case (opc)
            8'h89: begin op_f = OP_BIT; am_f = AM_IMM; end
            8'h24: begin op_f = OP_BIT; am_f = AM_DP;  end
            8'h2C: begin op_f = OP_BIT; am_f = AM_ABS; end
            8'h34: begin op_f = OP_BIT; am_f = AM_DPX; end
            8'h3C: begin op_f = OP_BIT; am_f = AM_ABX; end
            // TSB / TRB
            8'h04: begin op_f = OP_TSB; am_f = AM_DP;  end
            8'h0C: begin op_f = OP_TSB; am_f = AM_ABS; end
            8'h14: begin op_f = OP_TRB; am_f = AM_DP;  end
            8'h1C: begin op_f = OP_TRB; am_f = AM_ABS; end
            // the shifts and rotates
            8'h06: begin op_f = OP_ASL; am_f = AM_DP;  end
            8'h0A: begin op_f = OP_ASL; am_f = AM_ACC; end
            8'h0E: begin op_f = OP_ASL; am_f = AM_ABS; end
            8'h16: begin op_f = OP_ASL; am_f = AM_DPX; end
            8'h1E: begin op_f = OP_ASL; am_f = AM_ABX; end
            8'h26: begin op_f = OP_ROL; am_f = AM_DP;  end
            8'h2A: begin op_f = OP_ROL; am_f = AM_ACC; end
            8'h2E: begin op_f = OP_ROL; am_f = AM_ABS; end
            8'h36: begin op_f = OP_ROL; am_f = AM_DPX; end
            8'h3E: begin op_f = OP_ROL; am_f = AM_ABX; end
            8'h46: begin op_f = OP_LSR; am_f = AM_DP;  end
            8'h4A: begin op_f = OP_LSR; am_f = AM_ACC; end
            8'h4E: begin op_f = OP_LSR; am_f = AM_ABS; end
            8'h56: begin op_f = OP_LSR; am_f = AM_DPX; end
            8'h5E: begin op_f = OP_LSR; am_f = AM_ABX; end
            8'h66: begin op_f = OP_ROR; am_f = AM_DP;  end
            8'h6A: begin op_f = OP_ROR; am_f = AM_ACC; end
            8'h6E: begin op_f = OP_ROR; am_f = AM_ABS; end
            8'h76: begin op_f = OP_ROR; am_f = AM_DPX; end
            8'h7E: begin op_f = OP_ROR; am_f = AM_ABX; end
            // INC / DEC
            8'hE6: begin op_f = OP_INC; am_f = AM_DP;  end
            8'h1A: begin op_f = OP_INC; am_f = AM_ACC; end
            8'hEE: begin op_f = OP_INC; am_f = AM_ABS; end
            8'hF6: begin op_f = OP_INC; am_f = AM_DPX; end
            8'hFE: begin op_f = OP_INC; am_f = AM_ABX; end
            8'hC6: begin op_f = OP_DEC; am_f = AM_DP;  end
            8'h3A: begin op_f = OP_DEC; am_f = AM_ACC; end
            8'hCE: begin op_f = OP_DEC; am_f = AM_ABS; end
            8'hD6: begin op_f = OP_DEC; am_f = AM_DPX; end
            8'hDE: begin op_f = OP_DEC; am_f = AM_ABX; end
            // STZ / STY / STX
            8'h64: begin op_f = OP_STZ; am_f = AM_DP;  end
            8'h74: begin op_f = OP_STZ; am_f = AM_DPX; end
            8'h9C: begin op_f = OP_STZ; am_f = AM_ABS; end
            8'h9E: begin op_f = OP_STZ; am_f = AM_ABX; end
            8'h84: begin op_f = OP_STY; am_f = AM_DP;  end
            8'h8C: begin op_f = OP_STY; am_f = AM_ABS; end
            8'h94: begin op_f = OP_STY; am_f = AM_DPX; end
            8'h86: begin op_f = OP_STX; am_f = AM_DP;  end
            8'h8E: begin op_f = OP_STX; am_f = AM_ABS; end
            8'h96: begin op_f = OP_STX; am_f = AM_DPY; end
            // LDY / LDX
            8'hA0: begin op_f = OP_LDY; am_f = AM_IMM; end
            8'hA4: begin op_f = OP_LDY; am_f = AM_DP;  end
            8'hAC: begin op_f = OP_LDY; am_f = AM_ABS; end
            8'hB4: begin op_f = OP_LDY; am_f = AM_DPX; end
            8'hBC: begin op_f = OP_LDY; am_f = AM_ABX; end
            8'hA2: begin op_f = OP_LDX; am_f = AM_IMM; end
            8'hA6: begin op_f = OP_LDX; am_f = AM_DP;  end
            8'hAE: begin op_f = OP_LDX; am_f = AM_ABS; end
            8'hB6: begin op_f = OP_LDX; am_f = AM_DPY; end
            8'hBE: begin op_f = OP_LDX; am_f = AM_ABY; end
            // CPY / CPX
            8'hC0: begin op_f = OP_CPY; am_f = AM_IMM; end
            8'hC4: begin op_f = OP_CPY; am_f = AM_DP;  end
            8'hCC: begin op_f = OP_CPY; am_f = AM_ABS; end
            8'hE0: begin op_f = OP_CPX; am_f = AM_IMM; end
            8'hE4: begin op_f = OP_CPX; am_f = AM_DP;  end
            8'hEC: begin op_f = OP_CPX; am_f = AM_ABS; end
            // branches
            8'h10, 8'h30, 8'h50, 8'h70,
            8'h90, 8'hB0, 8'hD0, 8'hF0,
            8'h80: op_f = OP_BRA;
            8'h82: op_f = OP_BRL;
            // jumps and calls
            8'h4C: op_f = OP_JMP;
            8'h5C: op_f = OP_JML;
            8'h6C: op_f = OP_JMI;
            8'hDC: op_f = OP_JMLI;
            8'h7C: op_f = OP_JMX;
            8'h20: op_f = OP_JSR;
            8'h22: op_f = OP_JSL;
            8'hFC: op_f = OP_JSX;
            8'h60: op_f = OP_RTS;
            8'h6B: op_f = OP_RTL;
            8'h40: op_f = OP_RTI;
            // the stack
            8'h08, 8'h48, 8'h5A, 8'hDA,
            8'h8B, 8'h4B, 8'h0B: op_f = OP_PSH;
            8'h28, 8'h68, 8'h7A, 8'hFA,
            8'hAB, 8'h2B: op_f = OP_PUL;
            8'hF4: op_f = OP_PEA;
            8'hD4: begin op_f = OP_PEI; am_f = AM_IND; end
            8'h62: op_f = OP_PER;
            // the rest with a shape of their own
            8'h00, 8'h02: op_f = OP_BRK;
            8'h44, 8'h54: op_f = OP_MOV;
            8'hC2: op_f = OP_REP;
            8'hE2: op_f = OP_SEP;
            8'hEB: op_f = OP_XBA;
            8'hCB: op_f = OP_WAI;
            8'hDB: op_f = OP_STP;
            8'h42: op_f = OP_WDM;
            default: begin
                if (g1) begin
                    op_f = {3'b000, opc[7:5]};
                    am_f = g1_am;
                end
            end
        endcase
    end

    reg [1:0] kind;
    always @(*) begin
        case (op)
            OP_ORA, OP_AND, OP_EOR, OP_ADC, OP_LDA, OP_CMP, OP_SBC,
            OP_CPX, OP_CPY, OP_BIT, OP_LDX, OP_LDY: kind = K_READ;
            OP_STA, OP_STX, OP_STY, OP_STZ:         kind = K_WRITE;
            OP_ASL, OP_LSR, OP_ROL, OP_ROR, OP_INC, OP_DEC, OP_TSB, OP_TRB:
                kind = (am == AM_ACC) ? K_NONE : K_RMW;
            default:                                kind = K_NONE;
        endcase
    end

    // The width of the operand: the index instructions follow X, every
    // other one follows M. Both flags are one in emulation mode.
    wire idx_op = (op == OP_CPX) | (op == OP_CPY) | (op == OP_LDX)
                | (op == OP_LDY) | (op == OP_STX) | (op == OP_STY);
    wire w16 = idx_op ? ~p_x : ~p_m;

    // The width a push or a pull moves.
    reg stk16;
    always @(*) begin
        case (ir)
            8'h48, 8'h68:               stk16 = ~p_m;   // PHA PLA
            8'hDA, 8'hFA, 8'h5A, 8'h7A: stk16 = ~p_x;   // PHX PLX PHY PLY
            8'h0B, 8'h2B:               stk16 = 1'b1;   // PHD PLD
            default:                    stk16 = 1'b0;   // PHP PLP PHB PLB PHK
        endcase
    end

    // The instructions the 65C816 added address the stack with all
    // sixteen bits of S even in emulation mode, and S is put back in
    // page one only when they finish.
    wire stk_new = (ir == 8'hF4) | (ir == 8'hD4) | (ir == 8'h62)
                 | (ir == 8'h0B) | (ir == 8'h2B) | (ir == 8'hAB)
                 | (ir == 8'h22) | (ir == 8'h6B) | (ir == 8'hFC);
    wire int_st = (st == S_INTPB) | (st == S_INTPH) | (st == S_INTPL)
                | (st == S_INTP);
    wire stk_page = p_e & (int_st | ~stk_new);

    // -----------------------------------------------------------------
    // Addresses.
    // -----------------------------------------------------------------
    wire dl_nz = (d_r[7:0] != 8'h00);

    // Direct page: D + offset + index, in bank zero. With E = 1 and
    // DL = 0 the sum wraps inside the page, as it does on a 6502.
    wire [15:0] idx_d = ((am == AM_DPX) | (am == AM_INDX)) ? x_r
                      : (am == AM_DPY)                     ? y_r
                                                           : 16'h0000;
    wire [15:0] d_sum  = d_r + {8'h00, aa[7:0]} + idx_d;
    wire [7:0]  d_wrap = aa[7:0] + idx_d[7:0];
    wire [15:0] d_addr = (p_e & ~dl_nz) ? {d_r[15:8], d_wrap} : d_sum;
    wire [15:0] sr_addr = s_r + {8'h00, aa[7:0]};
    wire        sr_mode = (am == AM_SR) | (am == AM_SRIY);
    wire [15:0] zp_first = sr_mode ? sr_addr : d_addr;

    // Everything else: a bank and sixteen bits, plus an index that
    // carries into the bank.
    wire [15:0] idx_m = ((am == AM_ABX) | (am == AM_ALX)) ? x_r
                      : ((am == AM_ABY) | (am == AM_INDY) | (am == AM_INDLY)
                         | (am == AM_SRIY))               ? y_r
                                                          : 16'h0000;
    wire        long_am = (am == AM_ABL) | (am == AM_ALX) | (am == AM_INDL)
                        | (am == AM_INDLY);
    wire [23:0] mem_first = {long_am ? aa[23:16] : dbr, aa[15:0]}
                          + {8'h00, idx_m};
    wire        zp_data = (am == AM_DP) | (am == AM_DPX) | (am == AM_DPY)
                        | (am == AM_SR);
    wire [23:0] data_first = zp_data ? {8'h00, zp_first} : mem_first;

    // The cycle an indexed address costs when the index is sixteen bits
    // wide, when adding it carried out of the low byte, or when the
    // instruction writes.
    wire [8:0]  fix_sum  = {1'b0, aa[7:0]} + {1'b0, idx_m[7:0]};
    wire        need_fix = (kind != K_READ) | ~p_x | fix_sum[8];

    // One past, or one before, the previous cycle's address. A pointer
    // or an operand in bank zero wraps there; in emulation mode with
    // DL = 0 the pointer of (d) and (d),y wraps inside its page, as it
    // does on a 6502. The pointers the 65C816 added — [d], [d],y and
    // PEI's — do not. The pointer of (d,x) wraps inside its page in
    // emulation mode **whatever DL is**: with DL != 0 its low byte's
    // address was not wrapped, but the step to the high byte is
    // (see the header; the vectors disagree).
    wire ptr_st = (st == S_PTR1) | (st == S_PTR2);
    wire old_ptr = ((am == AM_IND) & (op != OP_PEI)) | (am == AM_INDY);
    wire indx_ptr = (am == AM_INDX);
    wire wrap8  = ptr_st & p_e & ((~dl_nz & old_ptr) | indx_ptr);
    wire wrap16 = ptr_st | (st == S_JI1) | (st == S_JI2) | (st == S_JX1)
                | zp_data;
    wire        step_dn = (st == S_RW0);
    wire [23:0] ab_step = ab + {{23{step_dn}}, 1'b1};
    wire [23:0] ab_next = wrap8  ? {ab[23:8], ab_step[7:0]}
                        : wrap16 ? {ab[23:16], ab_step[15:0]}
                                 : ab_step;

    // The stack.
    wire [15:0] s_inc = s_r + 16'd1;
    wire [15:0] s_dec = s_r - 16'd1;
    wire [23:0] push_addr = {8'h00, stk_page ? 8'h01 : s_r[15:8], s_r[7:0]};
    wire [23:0] pull_addr = {8'h00, stk_page ? 8'h01 : s_inc[15:8], s_inc[7:0]};

    // Interrupt vectors, in bank zero.
    reg [3:0] vec_lo;
    always @(*) begin
        case (int_kind)
            K_COP:   vec_lo = 4'h4;
            K_BRK:   vec_lo = p_e ? 4'hE : 4'h6;
            K_NMI:   vec_lo = 4'hA;
            K_RES:   vec_lo = 4'hC;
            default: vec_lo = 4'hE;
        endcase
    end
    wire [15:0] vec = {8'hFF, 3'b111, p_e, vec_lo};

    wire [15:0] pc_inc = pc + 16'd1;
    wire [15:0] jx_addr = aa[15:0] + x_r;

    // -----------------------------------------------------------------
    // Arithmetic and logic.
    // -----------------------------------------------------------------
    // The operand of a read: the byte on the bus, under the one before
    // it when the operand is sixteen bits.
    wire [15:0] mval = w16 ? {din, md[7:0]} : {8'h00, din};

    reg [15:0] rsel;
    always @(*) begin
        case (op)
            OP_CPX:  rsel = x_r;
            OP_CPY:  rsel = y_r;
            default: rsel = a_r;
        endcase
    end
    wire [15:0] ra = w16 ? rsel : {8'h00, rsel[7:0]};

    wire        is_sub = (op == OP_SBC) | (op == OP_CMP) | (op == OP_CPX)
                       | (op == OP_CPY);
    wire        is_adc = (op == OP_ADC) | (op == OP_SBC);
    wire [15:0] mb  = is_sub ? (w16 ? ~mval : {8'h00, ~mval[7:0]}) : mval;
    wire        cin = is_adc ? p_c : 1'b1;
    wire [16:0] bsum = {1'b0, ra} + {1'b0, mb} + {16'd0, cin};
    wire        b_c  = w16 ? bsum[16] : bsum[8];
    wire        b_n  = w16 ? bsum[15] : bsum[7];
    wire        b_z  = w16 ? (bsum[15:0] == 16'h0000) : (bsum[7:0] == 8'h00);
    wire        b_v  = w16 ? ((~(ra[15] ^ mb[15])) & (ra[15] ^ bsum[15]))
                           : ((~(ra[7]  ^ mb[7]))  & (ra[7]  ^ bsum[7]));

    // One decimal digit. Adding: correct by six when the digit passes
    // nine, and the carry is the corrected digit's. Subtracting (adding
    // the complement): the carry is the uncorrected sum's, and six comes
    // off when there is none. Bit 5 of the result is bit 3 of the sum
    // before the correction, which is where V looks.
    function [5:0] bcd_digit;
        input [3:0] da;
        input [3:0] db;
        input       dc;
        input       dsub;
        reg   [5:0] t;
        reg   [5:0] u;
        begin
            t = {2'b00, da} + {2'b00, db} + {5'd0, dc};
            if (dsub) begin
                u = t[4] ? t : (t - 6'd6);
                bcd_digit = {t[3], t[4], u[3:0]};
            end else begin
                u = (t > 6'd9) ? (t + 6'd6) : t;
                bcd_digit = {t[3], (u > 6'd15), u[3:0]};
            end
        end
    endfunction

    // Each digit is worked out for both carries in and the carry then
    // only has to choose, so the four digits are one digit deep and not
    // four.
    wire [5:0] dg0_0 = bcd_digit(ra[3:0],   mb[3:0],   1'b0, is_sub);
    wire [5:0] dg0_1 = bcd_digit(ra[3:0],   mb[3:0],   1'b1, is_sub);
    wire [5:0] dg1_0 = bcd_digit(ra[7:4],   mb[7:4],   1'b0, is_sub);
    wire [5:0] dg1_1 = bcd_digit(ra[7:4],   mb[7:4],   1'b1, is_sub);
    wire [5:0] dg2_0 = bcd_digit(ra[11:8],  mb[11:8],  1'b0, is_sub);
    wire [5:0] dg2_1 = bcd_digit(ra[11:8],  mb[11:8],  1'b1, is_sub);
    wire [5:0] dg3_0 = bcd_digit(ra[15:12], mb[15:12], 1'b0, is_sub);
    wire [5:0] dg3_1 = bcd_digit(ra[15:12], mb[15:12], 1'b1, is_sub);
    wire [5:0] dg0 = p_c    ? dg0_1 : dg0_0;
    wire [5:0] dg1 = dg0[4] ? dg1_1 : dg1_0;
    wire [5:0] dg2 = dg1[4] ? dg2_1 : dg2_0;
    wire [5:0] dg3 = dg2[4] ? dg3_1 : dg3_0;
    wire [15:0] dsum = {w16 ? {dg3[3:0], dg2[3:0]} : 8'h00, dg1[3:0], dg0[3:0]};
    wire        d_c  = w16 ? dg3[4] : dg1[4];
    wire        d_v  = w16 ? ((~(ra[15] ^ mb[15])) & (ra[15] ^ dg3[5]))
                           : ((~(ra[7]  ^ mb[7]))  & (ra[7]  ^ dg1[5]));

    wire [15:0] add_res = p_d ? dsum : bsum[15:0];
    wire        add_c   = p_d ? d_c  : b_c;
    wire        add_v   = p_d ? d_v  : b_v;

    // What a read leaves in its register.
    reg [15:0] rd_res;
    always @(*) begin
        case (op)
            OP_ORA:         rd_res = a_r | mval;
            OP_AND:         rd_res = a_r & mval;
            OP_EOR:         rd_res = a_r ^ mval;
            OP_ADC, OP_SBC: rd_res = add_res;
            default:        rd_res = mval;
        endcase
    end
    wire rd_n = w16 ? rd_res[15] : rd_res[7];
    wire rd_z = w16 ? (rd_res == 16'h0000) : (rd_res[7:0] == 8'h00);

    wire [15:0] bit_and = a_r & mval;
    wire        bit_z   = w16 ? (bit_and == 16'h0000) : (bit_and[7:0] == 8'h00);

    // The shifts, rotates, counters and the two bit instructions, over
    // the accumulator or over what a read-modify-write latched.
    wire [15:0] sh_src = (am == AM_ACC) ? a_r : md;
    wire        sh_top = w16 ? sh_src[15] : sh_src[7];
    reg  [15:0] sh_res;
    reg         sh_c;
    always @(*) begin
        sh_c = p_c;
        case (op)
            OP_ASL: begin sh_res = {sh_src[14:0], 1'b0}; sh_c = sh_top; end
            OP_ROL: begin sh_res = {sh_src[14:0], p_c};  sh_c = sh_top; end
            OP_LSR: begin
                sh_res = {1'b0, w16 ? sh_src[15:8] : 8'h00, sh_src[7:1]};
                sh_c   = sh_src[0];
            end
            OP_ROR: begin
                sh_res = w16 ? {p_c, sh_src[15:1]} : {8'h00, p_c, sh_src[7:1]};
                sh_c   = sh_src[0];
            end
            OP_INC:  sh_res = sh_src + 16'd1;
            OP_TSB:  sh_res = sh_src | a_r;
            OP_TRB:  sh_res = sh_src & ~a_r;
            default: sh_res = sh_src - 16'd1;
        endcase
    end
    wire sh_n = w16 ? sh_res[15] : sh_res[7];
    wire sh_z = w16 ? (sh_res == 16'h0000) : (sh_res[7:0] == 8'h00);
    wire [15:0] tb_and = sh_src & a_r;
    wire        tb_z   = w16 ? (tb_and == 16'h0000) : (tb_and[7:0] == 8'h00);
    wire        is_tb  = (op == OP_TSB) | (op == OP_TRB);
    wire        is_shift = (op == OP_ASL) | (op == OP_ROL) | (op == OP_LSR)
                         | (op == OP_ROR);

    // -----------------------------------------------------------------
    // Branches.
    // -----------------------------------------------------------------
    // A conditional branch is ffv10000: bits 7:6 name the flag, bit 5
    // the value it must have. $80, with bit 4 clear, always branches.
    reg branch_flag;
    always @(*) begin
        case (ir[7:6])
            2'b00:   branch_flag = p_n;
            2'b01:   branch_flag = p_v;
            2'b10:   branch_flag = p_c;
            default: branch_flag = p_z;
        endcase
    end
    wire branch_taken = ~ir[4] | (branch_flag == ir[5]);

    wire [15:0] rel = (st == S_BR1) ? {{8{md[7]}}, md[7:0]} : aa[15:0];
    wire [15:0] pc_rel = pc + rel;
    wire        br_cross = (pc_rel[15:8] != pc[15:8]);

    // -----------------------------------------------------------------
    // The status byte, and what the stack and a store are given.
    // -----------------------------------------------------------------
    wire [7:0] p_byte = {p_n, p_v, p_m, p_x, p_d, p_i, p_z, p_c};
    // In emulation mode bit 4 is B: set when BRK or COP pushes, clear
    // when an interrupt does.
    wire       soft   = (int_kind == K_BRK) | (int_kind == K_COP);
    wire [7:0] p_int  = {p_n, p_v, p_m, p_e ? soft : p_x, p_d, p_i, p_z, p_c};

    reg [15:0] push_val;
    always @(*) begin
        case (ir)
            8'h48:   push_val = a_r;
            8'hDA:   push_val = x_r;
            8'h5A:   push_val = y_r;
            8'h08:   push_val = {8'h00, p_byte};
            8'h8B:   push_val = {8'h00, dbr};
            8'h4B:   push_val = {8'h00, pbr};
            8'h0B:   push_val = d_r;
            8'h20, 8'h22: push_val = pc;
            default: push_val = aa[15:0];   // PEA, PEI, PER
        endcase
    end

    reg [15:0] store_val;
    always @(*) begin
        case (op)
            OP_STX:  store_val = x_r;
            OP_STY:  store_val = y_r;
            OP_STZ:  store_val = 16'h0000;
            default: store_val = a_r;
        endcase
    end

    // -----------------------------------------------------------------
    // The next state. An interrupt is decided in an instruction's last
    // cycle, with the flags as they were before it.
    // -----------------------------------------------------------------
    wire       take_int  = nmi_pend | (irq & ~p_i);
    wire [5:0] nxt_fetch = take_int ? S_INT1 : S_FETCH;

    wire [5:0] data_st = (kind == K_WRITE) ? S_WR0 : S_RD0;

    // Where a direct-page mode goes once the DL cycle, if any, is spent.
    reg [5:0] after_dl;
    always @(*) begin
        case (am)
            AM_DP:                    after_dl = data_st;
            AM_DPX, AM_DPY, AM_INDX:  after_dl = S_IDXIO;
            default:                  after_dl = S_PTR0;
        endcase
    end

    reg [5:0] nxt;
    reg       last_cycle;
    always @(*) begin
        nxt        = S_FETCH;
        last_cycle = 1'b0;
        case (st)
            S_FETCH: begin
                case (op_f)
                    OP_IMP, OP_XBA, OP_WAI, OP_STP, OP_WDM: nxt = S_IMPL;
                    OP_PSH, OP_PUL, OP_RTS, OP_RTL, OP_RTI: nxt = S_SIO1;
                    default: nxt = (am_f == AM_ACC) ? S_IMPL : S_OP1;
                endcase
            end
            S_OP1: begin
                case (op)
                    OP_BRK: nxt = p_e ? S_INTPH : S_INTPB;
                    OP_BRA:
                        if (branch_taken) nxt = S_BR1;
                        else begin nxt = nxt_fetch; last_cycle = 1'b1; end
                    OP_BRL, OP_PEA, OP_PER, OP_JMP, OP_JML, OP_JMI, OP_JMLI,
                    OP_JMX, OP_JSR, OP_JSL, OP_MOV: nxt = S_OP2;
                    OP_JSX: nxt = S_JXPH;
                    OP_REP, OP_SEP: nxt = S_REPIO;
                    default: begin
                        case (am)
                            AM_IMM:
                                if (w16) nxt = S_OP2;
                                else begin nxt = nxt_fetch; last_cycle = 1'b1; end
                            AM_SR, AM_SRIY: nxt = S_IDXIO;
                            AM_ABS, AM_ABX, AM_ABY, AM_ABL, AM_ALX: nxt = S_OP2;
                            default: nxt = dl_nz ? S_DLIO : after_dl;
                        endcase
                    end
                endcase
            end
            S_DLIO: nxt = after_dl;
            S_IDXIO: begin
                case (am)
                    AM_INDX, AM_SRIY: nxt = S_PTR0;
                    default:          nxt = data_st;
                endcase
            end
            S_PTR0: nxt = S_PTR1;
            S_PTR1: begin
                if (op == OP_PEI) nxt = S_PSH1;
                else begin
                    case (am)
                        AM_INDL, AM_INDLY: nxt = S_PTR2;
                        AM_SRIY:           nxt = S_SRIO;
                        AM_INDY:           nxt = need_fix ? S_FIX : data_st;
                        default:           nxt = data_st;
                    endcase
                end
            end
            S_PTR2: nxt = data_st;
            S_SRIO: nxt = data_st;
            S_OP2: begin
                case (op)
                    OP_BRL:           nxt = S_BRL;
                    OP_PER:           nxt = S_PERIO;
                    OP_PEA:           nxt = S_PSH1;
                    OP_JMP:           begin nxt = nxt_fetch; last_cycle = 1'b1; end
                    OP_JML:           nxt = S_OP3;
                    OP_JMI, OP_JMLI:  nxt = S_JI0;
                    OP_JMX, OP_JSX:   nxt = S_JXIO;
                    OP_JSR:           nxt = S_JSRIO;
                    OP_JSL:           nxt = S_JSLPB;
                    OP_MOV:           nxt = S_MVRD;
                    default: begin
                        case (am)
                            AM_IMM: begin nxt = nxt_fetch; last_cycle = 1'b1; end
                            AM_ABX, AM_ABY: nxt = need_fix ? S_FIX : data_st;
                            AM_ABL, AM_ALX: nxt = S_OP3;
                            default:        nxt = data_st;
                        endcase
                    end
                endcase
            end
            S_OP3: begin
                case (op)
                    OP_JML:  begin nxt = nxt_fetch; last_cycle = 1'b1; end
                    OP_JSL:  nxt = S_PSH1;
                    default: nxt = data_st;
                endcase
            end
            S_FIX: nxt = data_st;
            S_RD0: begin
                if (w16) nxt = S_RD1;
                else if (kind == K_RMW) nxt = S_RMIO;
                else begin nxt = nxt_fetch; last_cycle = 1'b1; end
            end
            S_RD1: begin
                if (kind == K_RMW) nxt = S_RMIO;
                else begin nxt = nxt_fetch; last_cycle = 1'b1; end
            end
            S_RMIO: nxt = w16 ? S_RW1 : S_RW0;
            S_RW1:  nxt = S_RW0;
            S_RW0:  begin nxt = nxt_fetch; last_cycle = 1'b1; end
            S_WR0: begin
                if (w16) nxt = S_WR1;
                else begin nxt = nxt_fetch; last_cycle = 1'b1; end
            end
            S_WR1:  begin nxt = nxt_fetch; last_cycle = 1'b1; end
            S_IMPL: begin
                if ((op == OP_XBA) | (op == OP_WAI) | (op == OP_STP)) nxt = S_IMPL2;
                else begin nxt = nxt_fetch; last_cycle = 1'b1; end
            end
            S_IMPL2: begin
                if (op == OP_WAI)      nxt = S_WAIT;
                else if (op == OP_STP) nxt = S_STOP;
                else begin nxt = nxt_fetch; last_cycle = 1'b1; end
            end
            // WAI ends on either line, masked or not; a masked IRQ just
            // carries on with the next instruction.
            S_WAIT: begin
                if (nmi_pend | irq) begin nxt = nxt_fetch; last_cycle = 1'b1; end
                else nxt = S_WAIT;
            end
            S_STOP: nxt = S_STOP;
            S_BR1: begin
                if (p_e & br_cross) nxt = S_BR2;
                else begin nxt = nxt_fetch; last_cycle = 1'b1; end
            end
            S_BR2:   begin nxt = nxt_fetch; last_cycle = 1'b1; end
            S_BRL:   begin nxt = nxt_fetch; last_cycle = 1'b1; end
            S_REPIO: begin nxt = nxt_fetch; last_cycle = 1'b1; end
            S_PERIO: nxt = S_PSH1;
            S_SIO1: begin
                if (op == OP_PSH) nxt = stk16 ? S_PSH1 : S_PSH0;
                else              nxt = S_SIO2;
            end
            S_SIO2: begin
                case (op)
                    OP_PUL:  nxt = S_PL0;
                    OP_RTI:  nxt = S_RTIP;
                    default: nxt = S_RT0;
                endcase
            end
            S_PSH1: nxt = S_PSH0;
            S_PSH0: begin nxt = nxt_fetch; last_cycle = 1'b1; end
            S_PL0: begin
                if (stk16) nxt = S_PL1;
                else begin nxt = nxt_fetch; last_cycle = 1'b1; end
            end
            S_PL1:  begin nxt = nxt_fetch; last_cycle = 1'b1; end
            S_RTIP: nxt = S_RT0;
            S_RT0:  nxt = S_RT1;
            S_RT1: begin
                case (op)
                    OP_RTS:  nxt = S_RTSIO;
                    OP_RTL:  nxt = S_RT2;
                    default:
                        if (p_e) begin nxt = nxt_fetch; last_cycle = 1'b1; end
                        else nxt = S_RT2;
                endcase
            end
            S_RT2:   begin nxt = nxt_fetch; last_cycle = 1'b1; end
            S_RTSIO: begin nxt = nxt_fetch; last_cycle = 1'b1; end
            S_JSRIO: nxt = S_PSH1;
            S_JSLPB: nxt = S_JSLIO;
            S_JSLIO: nxt = S_OP3;
            S_JXPH:  nxt = S_JXPL;
            S_JXPL:  nxt = S_OP2;
            S_JXIO:  nxt = S_JX0;
            S_JX0:   nxt = S_JX1;
            S_JX1:   begin nxt = nxt_fetch; last_cycle = 1'b1; end
            S_JI0:   nxt = S_JI1;
            S_JI1: begin
                if (op == OP_JMLI) nxt = S_JI2;
                else begin nxt = nxt_fetch; last_cycle = 1'b1; end
            end
            S_JI2:   begin nxt = nxt_fetch; last_cycle = 1'b1; end
            S_INT1:  nxt = S_INT2;
            S_INT2:  nxt = p_e ? S_INTPH : S_INTPB;
            S_INTPB: nxt = S_INTPH;
            S_INTPH: nxt = S_INTPL;
            S_INTPL: nxt = S_INTP;
            S_INTP:  nxt = S_VECL;
            S_VECL:  nxt = S_VECH;
            // The handler's first instruction always runs.
            S_VECH:  nxt = S_FETCH;
            S_MVRD:  nxt = S_MVWR;
            S_MVWR:  nxt = S_MVIO1;
            S_MVIO1: nxt = S_MVIO2;
            S_MVIO2: begin nxt = nxt_fetch; last_cycle = 1'b1; end
            default: nxt = S_FETCH;
        endcase
    end

    // -----------------------------------------------------------------
    // The bus.
    // -----------------------------------------------------------------
    wire is_res = (int_kind == K_RES);
    wire rmw    = (kind == K_RMW);

    always @(*) begin
        addr = ab;
        dout = md[7:0];
        we   = 1'b0;
        vda  = 1'b0;
        vpa  = 1'b0;
        case (st)
            S_FETCH: begin addr = {pbr, pc}; vda = 1'b1; vpa = 1'b1; end
            S_OP1, S_OP2, S_OP3: begin addr = {pbr, pc}; vpa = 1'b1; end
            S_IMPL, S_SIO1, S_INT2: addr = {pbr, pc};
            S_INT1: begin addr = {pbr, pc}; vda = 1'b1; vpa = 1'b1; end
            S_PTR0: begin addr = {8'h00, zp_first}; vda = 1'b1; end
            S_PTR1, S_PTR2, S_RD1, S_JI1, S_JI2, S_JX1: begin
                addr = ab_next; vda = 1'b1;
            end
            S_FIX: addr = {dbr, aa[15:8], fix_sum[7:0]};
            S_RD0: begin addr = data_first; vda = 1'b1; end
            S_WR0: begin
                addr = data_first; vda = 1'b1; we = 1'b1;
                dout = store_val[7:0];
            end
            S_WR1: begin
                addr = ab_next; vda = 1'b1; we = 1'b1;
                dout = store_val[15:8];
            end
            // In emulation mode the modify cycle writes back what was
            // read, as a 6502 does; in native mode it is internal.
            S_RMIO: we = p_e;
            S_RW1:  begin vda = 1'b1; we = 1'b1; dout = md[15:8]; end
            S_RW0:  begin
                addr = w16 ? ab_next : ab; vda = 1'b1; we = 1'b1;
            end
            S_PSH1: begin
                addr = push_addr; vda = 1'b1; we = 1'b1;
                dout = push_val[15:8];
            end
            S_PSH0: begin
                addr = push_addr; vda = 1'b1; we = 1'b1;
                dout = push_val[7:0];
            end
            S_JSLPB, S_INTPB: begin
                addr = push_addr; vda = 1'b1; we = 1'b1; dout = pbr;
            end
            S_JXPH: begin
                addr = push_addr; vda = 1'b1; we = 1'b1; dout = pc[15:8];
            end
            S_JXPL: begin
                addr = push_addr; vda = 1'b1; we = 1'b1; dout = pc[7:0];
            end
            S_INTPH: begin
                addr = push_addr; vda = 1'b1; we = ~is_res; dout = pc[15:8];
            end
            S_INTPL: begin
                addr = push_addr; vda = 1'b1; we = ~is_res; dout = pc[7:0];
            end
            S_INTP: begin
                addr = push_addr; vda = 1'b1; we = ~is_res; dout = p_int;
            end
            S_PL0, S_PL1, S_RTIP, S_RT0, S_RT1, S_RT2: begin
                addr = pull_addr; vda = 1'b1;
            end
            S_JI0:  begin addr = {8'h00, aa[15:0]}; vda = 1'b1; end
            S_JX0:  begin addr = {pbr, jx_addr};    vda = 1'b1; end
            S_VECL: begin addr = {8'h00, vec};      vda = 1'b1; end
            S_VECH: begin addr = {8'h00, vec[15:1], 1'b1}; vda = 1'b1; end
            S_MVRD: begin addr = {aa[15:8], x_r};   vda = 1'b1; end
            S_MVWR: begin addr = {aa[7:0], y_r};    vda = 1'b1; we = 1'b1; end
            default: addr = ab;
        endcase
    end

    assign vp  = (st == S_VECL) | (st == S_VECH);
    assign ml  = (rmw & ((st == S_RD0) | (st == S_RD1))) | (st == S_RMIO)
               | (st == S_RW1) | (st == S_RW0);
    assign emu = p_e;
    assign mf  = p_m;
    assign xf  = p_x;
    assign waiting = (st == S_WAIT);
    assign stopped = (st == S_STOP);

    // Save-state: every scalar functional flip-flop, in the fixed order
    // the restore branch below reloads them. Combinational `reg`s
    // (`op_f`, `am_f`, `kind`, `nxt`, the bus drivers, the arithmetic)
    // are left out: they are not state.
    assign ss_o = {a_r, x_r, y_r, s_r, d_r, pc, pbr, dbr,
                   p_n, p_v, p_m, p_x, p_d, p_i, p_z, p_c, p_e,
                   ir, op, am, ab, aa, md, st, int_kind, nmi_q, nmi_pend};

    // -----------------------------------------------------------------
    // Execution.
    // -----------------------------------------------------------------
    // The cycle in which a read has its whole operand on hand.
    wire exec_rd = (kind == K_READ)
                 & (  ((st == S_OP1) & (am == AM_IMM) & ~w16)
                    | ((st == S_OP2) & (am == AM_IMM))
                    | ((st == S_RD0) & ~w16)
                    |  (st == S_RD1));

    // What a pull has on hand in its last cycle.
    wire [15:0] pl_val = stk16 ? {din, md[7:0]} : {8'h00, din};
    wire        pl_n   = din[7];
    wire        pl_z   = stk16 ? (pl_val == 16'h0000) : (din == 8'h00);
    wire        pl_done = ((st == S_PL0) & ~stk16) | (st == S_PL1);

    // The flags REP and SEP leave.
    wire [7:0] rs_p = (op == OP_REP) ? (p_byte & ~md[7:0]) : (p_byte | md[7:0]);

    // The index registers and the accumulator, one up and one down.
    wire [15:0] x_up = x_r + 16'd1;
    wire [15:0] x_dn = x_r - 16'd1;
    wire [15:0] y_up = y_r + 16'd1;
    wire [15:0] y_dn = y_r - 16'd1;
    wire [15:0] a_dn = a_r - 16'd1;

    // An index register takes sixteen bits or, with X set, eight under
    // a zero high byte.
    function [15:0] xw;
        input        narrow;
        input [15:0] v;
        begin
            xw = narrow ? {8'h00, v[7:0]} : v;
        end
    endfunction
    function nf;
        input        wide;
        input [15:0] v;
        begin
            nf = wide ? v[15] : v[7];
        end
    endfunction
    function zf;
        input        wide;
        input [15:0] v;
        begin
            zf = wide ? (v == 16'h0000) : (v[7:0] == 8'h00);
        end
    endfunction

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            a_r      <= 16'h0000;
            x_r      <= 16'h0000;
            y_r      <= 16'h0000;
            s_r      <= 16'h0100;
            d_r      <= 16'h0000;
            pc       <= 16'h0000;
            pbr      <= 8'h00;
            dbr      <= 8'h00;
            p_n      <= 1'b0;
            p_v      <= 1'b0;
            p_m      <= 1'b1;
            p_x      <= 1'b1;
            p_d      <= 1'b0;
            p_i      <= 1'b1;
            p_z      <= 1'b0;
            p_c      <= 1'b0;
            p_e      <= 1'b1;
            ir       <= 8'h00;
            op       <= OP_IMP;
            am       <= AM_IMP;
            ab       <= 24'h000000;
            aa       <= 24'h000000;
            md       <= 16'h0000;
            st       <= S_INT1;
            int_kind <= K_RES;
            nmi_q    <= 1'b0;
            nmi_pend <= 1'b0;
        end else if (ss_load) begin
            // Restore beats both the functional update and the NMI-edge
            // latch below; it loads the whole state in one clock.
            {a_r, x_r, y_r, s_r, d_r, pc, pbr, dbr,
             p_n, p_v, p_m, p_x, p_d, p_i, p_z, p_c, p_e,
             ir, op, am, ab, aa, md, st, int_kind, nmi_q, nmi_pend} <= ss_i;
        end else begin
            nmi_q <= nmi;

            if (adv) begin
                st <= nxt;
                ab <= addr;

                if (last_cycle & take_int) begin
                    int_kind <= nmi_pend ? K_NMI : K_IRQ;
                    nmi_pend <= 1'b0;
                end

                case (st)
                    S_FETCH: begin
                        ir <= din;
                        op <= op_f;
                        am <= am_f;
                        pc <= pc_inc;
                    end
                    S_OP1: begin
                        aa[7:0] <= din;
                        md[7:0] <= din;
                        pc      <= pc_inc;
                        if (op == OP_BRK) int_kind <= ir[1] ? K_COP : K_BRK;
                    end
                    S_OP2: begin
                        aa[15:8] <= din;
                        if (op == OP_JMP)      pc <= {din, aa[7:0]};
                        else if (op != OP_JSR) pc <= pc_inc;
                    end
                    S_OP3: begin
                        aa[23:16] <= din;
                        if (op == OP_JML) begin
                            pc  <= aa[15:0];
                            pbr <= din;
                        end else if (op != OP_JSL) pc <= pc_inc;
                    end
                    S_PTR0: aa[7:0]   <= din;
                    S_PTR1: aa[15:8]  <= din;
                    S_PTR2: aa[23:16] <= din;
                    S_RD0:  md[7:0]   <= din;
                    S_RD1:  md[15:8]  <= din;
                    S_RMIO: begin
                        md <= sh_res;
                        if (is_tb) p_z <= tb_z;
                        else begin
                            p_n <= sh_n;
                            p_z <= sh_z;
                            if (is_shift) p_c <= sh_c;
                        end
                    end
                    S_IMPL: begin
                        // WDM's second byte is stepped over, not fetched.
                        if (op == OP_WDM) pc <= pc_inc;
                        if (am == AM_ACC) begin
                            if (w16) a_r <= sh_res;
                            else     a_r[7:0] <= sh_res[7:0];
                            p_n <= sh_n;
                            p_z <= sh_z;
                            if (is_shift) p_c <= sh_c;
                        end else begin
                            case (ir)
                                8'h18: p_c <= 1'b0;
                                8'h38: p_c <= 1'b1;
                                8'h58: p_i <= 1'b0;
                                8'h78: p_i <= 1'b1;
                                8'hB8: p_v <= 1'b0;
                                8'hD8: p_d <= 1'b0;
                                8'hF8: p_d <= 1'b1;
                                8'hE8: begin  // INX
                                    x_r <= xw(p_x, x_up);
                                    p_n <= nf(~p_x, x_up);
                                    p_z <= zf(~p_x, x_up);
                                end
                                8'hCA: begin  // DEX
                                    x_r <= xw(p_x, x_dn);
                                    p_n <= nf(~p_x, x_dn);
                                    p_z <= zf(~p_x, x_dn);
                                end
                                8'hC8: begin  // INY
                                    y_r <= xw(p_x, y_up);
                                    p_n <= nf(~p_x, y_up);
                                    p_z <= zf(~p_x, y_up);
                                end
                                8'h88: begin  // DEY
                                    y_r <= xw(p_x, y_dn);
                                    p_n <= nf(~p_x, y_dn);
                                    p_z <= zf(~p_x, y_dn);
                                end
                                8'hAA: begin  // TAX
                                    x_r <= xw(p_x, a_r);
                                    p_n <= nf(~p_x, a_r);
                                    p_z <= zf(~p_x, a_r);
                                end
                                8'hA8: begin  // TAY
                                    y_r <= xw(p_x, a_r);
                                    p_n <= nf(~p_x, a_r);
                                    p_z <= zf(~p_x, a_r);
                                end
                                8'h8A: begin  // TXA
                                    if (p_m) a_r[7:0] <= x_r[7:0];
                                    else     a_r <= x_r;
                                    p_n <= nf(~p_m, x_r);
                                    p_z <= zf(~p_m, x_r);
                                end
                                8'h98: begin  // TYA
                                    if (p_m) a_r[7:0] <= y_r[7:0];
                                    else     a_r <= y_r;
                                    p_n <= nf(~p_m, y_r);
                                    p_z <= zf(~p_m, y_r);
                                end
                                8'h9B: begin  // TXY
                                    y_r <= x_r;
                                    p_n <= nf(~p_x, x_r);
                                    p_z <= zf(~p_x, x_r);
                                end
                                8'hBB: begin  // TYX
                                    x_r <= y_r;
                                    p_n <= nf(~p_x, y_r);
                                    p_z <= zf(~p_x, y_r);
                                end
                                8'hBA: begin  // TSX
                                    x_r <= xw(p_x, s_r);
                                    p_n <= nf(~p_x, s_r);
                                    p_z <= zf(~p_x, s_r);
                                end
                                8'h9A: s_r <= x_r;   // TXS
                                8'h1B: s_r <= a_r;   // TCS
                                8'h3B: begin  // TSC
                                    a_r <= s_r;
                                    p_n <= s_r[15];
                                    p_z <= (s_r == 16'h0000);
                                end
                                8'h5B: begin  // TCD
                                    d_r <= a_r;
                                    p_n <= a_r[15];
                                    p_z <= (a_r == 16'h0000);
                                end
                                8'h7B: begin  // TDC
                                    a_r <= d_r;
                                    p_n <= d_r[15];
                                    p_z <= (d_r == 16'h0000);
                                end
                                8'hFB: begin  // XCE
                                    p_c <= p_e;
                                    p_e <= p_c;
                                    if (p_c) begin
                                        p_m <= 1'b1;
                                        p_x <= 1'b1;
                                        x_r[15:8] <= 8'h00;
                                        y_r[15:8] <= 8'h00;
                                    end
                                end
                                default: ;  // NOP
                            endcase
                        end
                    end
                    S_IMPL2: begin
                        if (op == OP_XBA) begin
                            a_r <= {a_r[7:0], a_r[15:8]};
                            p_n <= a_r[15];
                            p_z <= (a_r[15:8] == 8'h00);
                        end
                    end
                    S_BR1, S_BRL: pc <= pc_rel;
                    S_PERIO: aa[15:0] <= pc_rel;
                    S_REPIO: begin
                        p_n <= rs_p[7];
                        p_v <= rs_p[6];
                        p_d <= rs_p[3];
                        p_i <= rs_p[2];
                        p_z <= rs_p[1];
                        p_c <= rs_p[0];
                        if (~p_e) begin
                            p_m <= rs_p[5];
                            p_x <= rs_p[4];
                            if (rs_p[4]) begin
                                x_r[15:8] <= 8'h00;
                                y_r[15:8] <= 8'h00;
                            end
                        end
                    end
                    S_PSH1, S_JSLPB, S_JXPH, S_JXPL, S_INTPB, S_INTPH,
                    S_INTPL: s_r <= s_dec;
                    S_PSH0: begin
                        s_r <= s_dec;
                        if ((op == OP_JSR) | (op == OP_JSL)) pc <= aa[15:0];
                        if (op == OP_JSL) pbr <= aa[23:16];
                    end
                    S_INTP: begin
                        s_r <= s_dec;
                        p_i <= 1'b1;
                        p_d <= 1'b0;
                    end
                    S_PL0, S_PL1: begin
                        s_r <= s_inc;
                        md[7:0] <= din;
                        if (pl_done) begin
                            case (ir)
                                8'h68: begin  // PLA
                                    if (stk16) a_r <= pl_val;
                                    else       a_r[7:0] <= din;
                                    p_n <= pl_n;
                                    p_z <= pl_z;
                                end
                                8'hFA: begin  // PLX
                                    x_r <= pl_val;
                                    p_n <= pl_n;
                                    p_z <= pl_z;
                                end
                                8'h7A: begin  // PLY
                                    y_r <= pl_val;
                                    p_n <= pl_n;
                                    p_z <= pl_z;
                                end
                                8'hAB: begin  // PLB
                                    dbr <= din;
                                    p_n <= pl_n;
                                    p_z <= pl_z;
                                end
                                8'h2B: begin  // PLD
                                    d_r <= pl_val;
                                    p_n <= pl_n;
                                    p_z <= pl_z;
                                end
                                default: begin  // PLP
                                    p_n <= din[7];
                                    p_v <= din[6];
                                    p_d <= din[3];
                                    p_i <= din[2];
                                    p_z <= din[1];
                                    p_c <= din[0];
                                    if (~p_e) begin
                                        p_m <= din[5];
                                        p_x <= din[4];
                                        if (din[4]) begin
                                            x_r[15:8] <= 8'h00;
                                            y_r[15:8] <= 8'h00;
                                        end
                                    end
                                end
                            endcase
                        end
                    end
                    // RTI's status byte waits in `md` until the
                    // instruction's last cycle: M and X, which are
                    // pins, do not change while it is still running.
                    S_RTIP: begin
                        s_r <= s_inc;
                        md[15:8] <= din;
                    end
                    S_RT0: begin
                        s_r <= s_inc;
                        md[7:0] <= din;
                    end
                    S_RT1: begin
                        s_r <= s_inc;
                        pc  <= {din, md[7:0]};
                    end
                    S_RT2: begin
                        s_r <= s_inc;
                        pbr <= din;
                        if (op == OP_RTL) pc <= pc_inc;
                    end
                    S_RTSIO: pc <= pc_inc;
                    S_JX0, S_JI0: md[7:0] <= din;
                    S_JX1: pc <= {din, md[7:0]};
                    S_JI1: begin
                        md[15:8] <= din;
                        if (op == OP_JMI) pc <= {din, md[7:0]};
                    end
                    S_JI2: begin
                        pc  <= md;
                        pbr <= din;
                    end
                    S_VECL: md[7:0] <= din;
                    S_VECH: begin
                        pc  <= {din, md[7:0]};
                        pbr <= 8'h00;
                    end
                    S_MVRD: md[7:0] <= din;
                    S_MVIO2: begin
                        a_r <= a_dn;
                        dbr <= aa[7:0];
                        if (ir[4]) begin  // MVN counts up
                            x_r <= xw(p_x, x_up);
                            y_r <= xw(p_x, y_up);
                        end else begin    // MVP counts down
                            x_r <= xw(p_x, x_dn);
                            y_r <= xw(p_x, y_dn);
                        end
                        // Not finished: the instruction is fetched again.
                        if (a_r != 16'h0000) pc <= pc - 16'd3;
                    end
                    default: ;
                endcase

                if (exec_rd) begin
                    case (op)
                        OP_ORA, OP_AND, OP_EOR, OP_LDA, OP_ADC, OP_SBC: begin
                            if (w16) a_r <= rd_res;
                            else     a_r[7:0] <= rd_res[7:0];
                            p_n <= rd_n;
                            p_z <= rd_z;
                            if (is_adc) begin
                                p_c <= add_c;
                                p_v <= add_v;
                            end
                        end
                        OP_LDX: begin
                            x_r <= rd_res;
                            p_n <= rd_n;
                            p_z <= rd_z;
                        end
                        OP_LDY: begin
                            y_r <= rd_res;
                            p_n <= rd_n;
                            p_z <= rd_z;
                        end
                        OP_BIT: begin
                            p_z <= bit_z;
                            if (am != AM_IMM) begin
                                p_n <= w16 ? mval[15] : mval[7];
                                p_v <= w16 ? mval[14] : mval[6];
                            end
                        end
                        default: begin  // CMP, CPX, CPY
                            p_n <= b_n;
                            p_z <= b_z;
                            p_c <= b_c;
                        end
                    endcase
                end

                if ((op == OP_RTI) & last_cycle
                    & ((st == S_RT1) | (st == S_RT2))) begin
                    p_n <= md[15];
                    p_v <= md[14];
                    p_d <= md[11];
                    p_i <= md[10];
                    p_z <= md[9];
                    p_c <= md[8];
                    if (~p_e) begin
                        p_m <= md[13];
                        p_x <= md[12];
                        if (md[12]) begin
                            x_r[15:8] <= 8'h00;
                            y_r[15:8] <= 8'h00;
                        end
                    end
                end

                // S lives in page one for as long as E is set: whatever
                // an instruction did with all sixteen bits, it ends
                // there. XCE into emulation mode is the same rule.
                if ((last_cycle | (st == S_VECH))
                    & (p_e | ((st == S_IMPL) & (ir == 8'hFB) & p_c))) begin
                    s_r[15:8] <= 8'h01;
                end
            end

            // After the clear above, so an edge in the very cycle the
            // last one is taken is not lost.
            if (nmi & ~nmi_q) nmi_pend <= 1'b1;
        end
    end
endmodule
