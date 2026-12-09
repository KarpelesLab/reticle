// spc700 — a cycle-accurate Sony SPC700 core.
//
// Where it comes from
//   What each of the 256 opcodes does, its length, its cycle count and
//   its flags are public documentation of the part: the SNESdev wiki's
//   "SPC-700 instruction set" and anomie's `spc700.txt`. **What happens in
//   each cycle is in neither.** It is read off the SingleStepTests
//   `spc700` vectors, used as a black box — a state, a result, a list of
//   bus cycles — and `tools/spc700_model.py` is that reading written down
//   in a page of Python. No emulator's source and no other core's was
//   read. Where this header says *measured*, the vectors compare it;
//   `README.md` beside this file has the numbers.
//
// What it does
//   All 256 opcodes — the part has no undefined ones — over a 16-bit
//   address and an 8-bit data bus, with A, X, Y, SP, PC and the status
//   byte NVPBHIZC. The direct page is page zero, or page one when P is
//   set; the stack is always page one.
//
//   **One cycle per enabled clock**, and the cycle counts are the part's.
//   A cycle is a read (`rd`), a write (`we`), or neither. The vectors
//   call the third kind a *wait* and record no address for it, so what
//   the part puts on its bus in such a cycle is **not measured**, and
//   here nothing is transferred: `rd` and `we` are both low. That
//   matters to one thing only — a register that changes when it is read,
//   as the sound module's timer outputs do, is not touched by a wait.
//   A read whose byte is thrown away, on the other hand, *is* a read, at
//   the address the vectors give: the second cycle of every implied
//   instruction reads the byte after the opcode, and every store reads
//   its destination the cycle before it writes it.
//
//   The cycles after the opcode fetch, all *measured*. `o` is an operand
//   byte at PC, `-` a wait, `x` a discarded read at PC, `r` and `w` a
//   read and a write of the operand, `p` a pointer byte.
//
//     operand        read        store        modify
//     d              o r         o r w        o r w
//     d+X  d+Y       o - r       o - r w      o - r w
//     !a             o o r       o o r w      o o r w
//     !a+X  !a+Y     o o - r     o o - r w
//     (X)            x r         x r w
//     [d+X]          o - p p r   o - p p r w
//     [d]+Y          o - p p r   o p p - r w
//
//     #i to A, X, Y    o               implied          x
//     d, #i            o o r w         dd, ds           o r o r w
//     (X), (Y)         x r r w         (CMP: a wait instead of the write)
//     MOV dd, ds       o r o w         MOV d, #i        o o r w
//     MOV (X)+, A      x - w           MOV A, (X)+      x r -
//     m.b to C         o o r, and a wait more for OR1 and EOR1
//     MOV1 m.b, C      o o r - w       NOT1 m.b         o o r w
//     TSET1 / TCLR1    o o r r w       SET1 / CLR1      o r w
//     INCW / DECW      o r w r w       CMPW             o r r
//     ADDW SUBW MOVW YA, d   o r - r   MOVW d, YA       o r w w
//     branch           o, and two waits when taken
//     BBS / BBC, CBNE d   o r - o (- -)      CBNE d+X   o - r - o (- -)
//     DBNZ d           o r w o (- -)         DBNZ Y     x - o (- -)
//     PUSH             x w -           POP              x - r
//     CALL             o o - w w - -   PCALL            o - w w -
//     TCALL            x - w w - r r   BRK              x w w w - r r
//     RET              x - r r         RETI             x - r r r
//     JMP !a           o o             JMP [!a+X]       o o - r r
//     EI DI NOTC DAA DAS   x -         XCN              x - - -
//     MUL              x and 7 waits   DIV              x and 10 waits
//     SLEEP / STOP     x - x - ... for ever
//
//   Wrapping, *measured*: an index added to a direct-page offset wraps
//   inside the page, and so does the second byte of a direct-page word
//   or pointer; an index added to an absolute address or to a pointer
//   carries into the high byte; JMP [!a+X] reads its second byte at the
//   sixteen-bit address plus one. A bit operand `m.b` is thirteen bits
//   of address and three of bit number.
//
//   Arithmetic, *measured*. ADC and SBC set H from bit 4 and V from the
//   signs; CMP sets N, Z and C only. ADDW and SUBW are two eight-bit
//   additions, so H and V are the high byte's, and Z is of all sixteen
//   bits. CLRV clears H as well as V. MUL is Y times A into YA with N
//   and Z from Y alone. DIV is nine steps of a shift-and-subtract
//   divider over a seventeen-bit dividend, which gives the true quotient
//   when it fits nine bits and the part's own answer when it does not;
//   H is set when X's low nibble does not exceed Y's. TSET1 and TCLR1
//   set N and Z from A minus the operand. BRK pushes PC and the status
//   byte, sets B, clears I and jumps through $FFDE; TCALL n jumps
//   through $FFDE - 2n.
//
//   `ce` is the clock enable: the sound module gives it one pulse per
//   1.024 MHz cycle. `addr`, `rd` and `we` are functions of registers
//   only, never of `din`, and are valid for the whole of a cycle.
//
// What it does not do
//   **Reset is a reading, not a measurement.** `rst_n` low clears every
//   register; releasing it reads the two bytes at $FFFE and starts
//   there. No vector contains a reset, and the part's own sequence and
//   the values it leaves in A, X, Y, SP and the status byte are not
//   known here. The Super Nintendo's boot ROM sets everything it needs.
//
//   **No interrupt.** The part has an interrupt enable flag and EI and DI
//   set and clear it, but the sound module connects no interrupt source,
//   so there is no request input and I does nothing. SLEEP and STOP
//   therefore both wait for reset, reported on `sleeping` and `stopped`.
//
//   `dout` is driven in every cycle rather than floating on a read.
module spc700 (
    input  wire        clk,
    input  wire        rst_n,

    // One cycle is taken at each rising edge where `ce` is high.
    input  wire        ce,

    output reg  [15:0] addr,
    output reg  [7:0]  dout,
    input  wire [7:0]  din,   // taken at the edge that ends a read
    output reg         rd,    // this cycle reads `addr`
    output reg         we,    // this cycle writes `dout` to `addr`
    output wire        sync,  // this cycle fetches an opcode

    output wire        sleeping,  // SLEEP has been executed
    output wire        stopped,   // STOP has been executed

    // Save-state. `ss_o` is every functional flip-flop of this core,
    // concatenated in the fixed order documented at the `SS_*` localparams
    // below. To restore, drive `ss_i` with a value previously read from
    // `ss_o` and raise `ss_we` for one clock with `ce` low (the core
    // paused); the whole state is loaded on that edge. Width is `SS_W`.
    output wire [96:0] ss_o,
    input  wire [96:0] ss_i,
    input  wire        ss_we
);
    // -----------------------------------------------------------------
    // What one cycle does to the bus and the address latch.
    // -----------------------------------------------------------------
    localparam [4:0] U_WAIT    = 5'd0;   // nothing is transferred
    localparam [4:0] U_DISC    = 5'd1;   // read PC, keep PC; ad = {P, X}
    localparam [4:0] U_IMM     = 5'd2;   // read PC, PC++
    localparam [4:0] U_OPD     = 5'd3;   // read PC, PC++; ad = {P, byte}
    localparam [4:0] U_OPLO    = 5'd4;   // read PC, PC++; ad low = byte
    localparam [4:0] U_OPHI    = 5'd5;   // read PC, PC++; ad high = byte
    localparam [4:0] U_ADDX    = 5'd6;   // wait; ad low += X
    localparam [4:0] U_ADDY    = 5'd7;   // wait; ad low += Y
    localparam [4:0] U_ADX16   = 5'd8;   // wait; ad += X
    localparam [4:0] U_ADY16   = 5'd9;   // wait; ad += Y
    localparam [4:0] U_READ    = 5'd10;  // read ad
    localparam [4:0] U_READI   = 5'd11;  // read ad; ad++
    localparam [4:0] U_READY   = 5'd12;  // read {P, Y}
    localparam [4:0] U_WRTMP   = 5'd13;  // write tmp to ad
    localparam [4:0] U_WRTMPI  = 5'd14;  // write tmp to ad; ad++
    localparam [4:0] U_WRREG   = 5'd15;  // write A, X or Y to ad
    localparam [4:0] U_WRREGI  = 5'd16;  // write A, X or Y to ad; ad++
    localparam [4:0] U_WRY     = 5'd17;  // write Y to ad
    localparam [4:0] U_PUSHPCH = 5'd18;
    localparam [4:0] U_PUSHPCL = 5'd19;
    localparam [4:0] U_PUSHPSW = 5'd20;
    localparam [4:0] U_PUSHREG = 5'd21;
    localparam [4:0] U_POP     = 5'd22;  // read the stack at SP + 1; SP++
    localparam [4:0] U_VECLO   = 5'd23;
    localparam [4:0] U_VECHI   = 5'd24;

    // -----------------------------------------------------------------
    // What one cycle does to the registers.
    // -----------------------------------------------------------------
    localparam [4:0] X_NONE = 5'd0;
    localparam [4:0] X_IMPL = 5'd1;   // an implied instruction, by opcode
    localparam [4:0] X_UNR  = 5'd2;   // shift or step a register
    localparam [4:0] X_ALU  = 5'd3;   // register op byte read
    localparam [4:0] X_LOAD = 5'd4;   // register = byte read, N and Z
    localparam [4:0] X_TMP  = 5'd5;   // tmp = byte read
    localparam [4:0] X_MALU = 5'd6;   // tmp = byte read op tmp
    localparam [4:0] X_RMW  = 5'd7;   // tmp = shift or step of byte read
    localparam [4:0] X_BITM = 5'd8;   // tmp = byte read with one bit changed
    localparam [4:0] X_TSET = 5'd9;
    localparam [4:0] X_BITC = 5'd10;  // C = C op one bit of the byte read
    localparam [4:0] X_DEC  = 5'd11;  // tmp = byte read - 1, no flags
    localparam [4:0] X_WLO  = 5'd12;  // a word instruction's low byte
    localparam [4:0] X_WHI  = 5'd13;  // and its high byte
    localparam [4:0] X_PTR  = 5'd14;  // ad = {byte read, tmp}, + Y for [d]+Y
    localparam [4:0] X_MUL0 = 5'd15;
    localparam [4:0] X_MUL  = 5'd16;
    localparam [4:0] X_DIV0 = 5'd17;
    localparam [4:0] X_DIV  = 5'd18;
    localparam [4:0] X_DIVE = 5'd19;
    localparam [4:0] X_XINC = 5'd20;
    localparam [4:0] X_YDEC = 5'd21;
    localparam [4:0] X_REL  = 5'd22;  // PC += displacement read, if taken
    localparam [4:0] X_PCAD = 5'd23;  // PC = ad
    localparam [4:0] X_PCUP = 5'd24;  // PC = {$FF, ad low}
    localparam [4:0] X_PCJ  = 5'd25;  // PC = {byte read, ad low}
    localparam [4:0] X_PCHI = 5'd26;  // PC = {byte read, tmp}
    localparam [4:0] X_PSW  = 5'd27;  // status = byte read
    localparam [4:0] X_POPR = 5'd28;  // register = byte read, no flags
    localparam [4:0] X_XLD  = 5'd29;  // A = byte read, N and Z; X is next

    // -----------------------------------------------------------------
    // The shape of an instruction: which cycles it is made of.
    // -----------------------------------------------------------------
    localparam [5:0] SH_IMPL   = 6'd0;
    localparam [5:0] SH_IMPL3  = 6'd1;
    localparam [5:0] SH_XCN    = 6'd2;
    localparam [5:0] SH_MUL    = 6'd3;
    localparam [5:0] SH_DIV    = 6'd4;
    localparam [5:0] SH_IMM    = 6'd5;
    localparam [5:0] SH_BULK   = 6'd6;   // an addressing mode, then K_*
    localparam [5:0] SH_MEMIMM = 6'd7;
    localparam [5:0] SH_MEMMEM = 6'd8;
    localparam [5:0] SH_XY     = 6'd9;
    localparam [5:0] SH_TSET   = 6'd10;
    localparam [5:0] SH_BITC   = 6'd11;
    localparam [5:0] SH_BITM   = 6'd12;
    localparam [5:0] SH_WRW    = 6'd13;  // INCW, DECW
    localparam [5:0] SH_WR     = 6'd14;  // CMPW, ADDW, SUBW, MOVW YA, d
    localparam [5:0] SH_MOVWS  = 6'd15;  // MOVW d, YA
    localparam [5:0] SH_XINCS  = 6'd16;  // MOV (X)+, A
    localparam [5:0] SH_XINCL  = 6'd17;  // MOV A, (X)+
    localparam [5:0] SH_BR     = 6'd18;
    localparam [5:0] SH_BBS    = 6'd19;  // BBS, BBC, CBNE d
    localparam [5:0] SH_CBNEX  = 6'd20;
    localparam [5:0] SH_DBNZ   = 6'd21;
    localparam [5:0] SH_DBNZY  = 6'd22;
    localparam [5:0] SH_PUSH   = 6'd23;
    localparam [5:0] SH_POP    = 6'd24;
    localparam [5:0] SH_TCALL  = 6'd25;
    localparam [5:0] SH_BRK    = 6'd26;
    localparam [5:0] SH_CALL   = 6'd27;
    localparam [5:0] SH_PCALL  = 6'd28;
    localparam [5:0] SH_JMP    = 6'd29;
    localparam [5:0] SH_JMPX   = 6'd30;
    localparam [5:0] SH_RET    = 6'd31;
    localparam [5:0] SH_RETI   = 6'd32;
    localparam [5:0] SH_HALT   = 6'd33;

    // Addressing modes of SH_BULK.
    localparam [3:0] AM_D   = 4'd0;
    localparam [3:0] AM_DX  = 4'd1;
    localparam [3:0] AM_DY  = 4'd2;
    localparam [3:0] AM_ABS = 4'd3;
    localparam [3:0] AM_ABX = 4'd4;
    localparam [3:0] AM_ABY = 4'd5;
    localparam [3:0] AM_IX  = 4'd6;   // (X)
    localparam [3:0] AM_IDX = 4'd7;   // [d+X]
    localparam [3:0] AM_IDY = 4'd8;   // [d]+Y

    // What SH_BULK does at the operand.
    localparam [1:0] K_READ  = 2'd0;
    localparam [1:0] K_STORE = 2'd1;
    localparam [1:0] K_RMW   = 2'd2;

    localparam [1:0] R_A = 2'd0;
    localparam [1:0] R_X = 2'd1;
    localparam [1:0] R_Y = 2'd2;

    // The six two-operand operations, as opcode bits 7:5 name them.
    localparam [2:0] A_OR  = 3'd0;
    localparam [2:0] A_AND = 3'd1;
    localparam [2:0] A_EOR = 3'd2;
    localparam [2:0] A_CMP = 3'd3;
    localparam [2:0] A_ADC = 3'd4;
    localparam [2:0] A_SBC = 3'd5;

    // -----------------------------------------------------------------
    // State.
    // -----------------------------------------------------------------
    reg [15:0] pc;
    reg [7:0]  a;
    reg [7:0]  x;
    reg [7:0]  y;
    reg [7:0]  sp;
    reg        f_n;
    reg        f_v;
    reg        f_p;
    reg        f_b;
    reg        f_h;
    reg        f_i;
    reg        f_z;
    reg        f_c;

    reg [7:0]  ir;     // the opcode being executed
    reg [3:0]  t;      // the cycle of it: 0 is the fetch, DIV reaches 11
    reg [1:0]  boot;   // 2 and 1: the two reads of the reset vector
    reg [15:0] ad;     // the operand's address
    reg [7:0]  tmp;    // a byte one cycle read and a later one needs
    reg        wc;     // the carry between the halves of a word
    reg        wz;     // the low half of a word was zero
    reg        dvx;    // bit 16 of DIV's dividend

    wire [7:0] psw = {f_n, f_v, f_p, f_b, f_h, f_i, f_z, f_c};

    // -----------------------------------------------------------------
    // Save-state layout — the bit offset of each field inside ss_o/ss_i.
    // SS_W = 97 bits total. Every functional flip-flop of the core is
    // here and nothing else: the decode, sequence, bus and arithmetic
    // `reg`s are all combinational (`always @*`) and rebuild from these.
    // The capture (`assign ss_o`) and the restore branch in the clock
    // concatenate the same fields in this order, so the two cannot drift
    // apart silently. `boot` is the one field whose reset value is not
    // zero (it starts at 2, the first read of the reset vector).
    // -----------------------------------------------------------------
    localparam SS_W     = 97;
    localparam SS_PC    = 0;    // architectural registers
    localparam SS_A     = 16;
    localparam SS_X     = 24;
    localparam SS_Y     = 32;
    localparam SS_SP    = 40;
    localparam SS_PSW   = 48;   // {N,V,P,B,H,I,Z,C}
    localparam SS_IR    = 56;   // the microsequencer
    localparam SS_T     = 64;
    localparam SS_BOOT  = 68;
    localparam SS_AD    = 70;   // operand latches and word scratch
    localparam SS_TMP   = 86;
    localparam SS_WC    = 94;
    localparam SS_WZ    = 95;
    localparam SS_DVX   = 96;

    assign ss_o = {dvx, wz, wc, tmp, ad, boot, t, ir, psw, sp, y, x, a, pc};

    // -----------------------------------------------------------------
    // Decode: the opcode's shape and what it operates on.
    // -----------------------------------------------------------------
    reg [5:0] shape;
    reg [3:0] am;
    reg [1:0] kind;
    reg [1:0] rs;      // the register an instruction reads or writes
    reg [4:0] dx;      // what the operand's read cycle does
    reg [2:0] aluop;
    reg [2:0] unop;

    wire       odd  = ir[4];        // the low bit of the high nibble
    wire [2:0] row  = ir[7:5];
    wire       low6 = (row != 3'd6) & (row != 3'd7);

    always @* begin
        shape = SH_IMPL;
        am    = AM_D;
        kind  = K_READ;
        rs    = R_A;
        dx    = X_IMPL;
        aluop = row;
        unop  = row;
        case (ir[3:0])
            4'h0: begin
                if (odd) shape = SH_BR;
                else if (ir == 8'hA0 || ir == 8'hC0) shape = SH_IMPL3;
            end
            4'h1: shape = SH_TCALL;
            4'h2: begin shape = SH_BULK; kind = K_RMW; dx = X_BITM; end
            4'h3: shape = SH_BBS;
            4'h4, 4'h5, 4'h6, 4'h7: begin
                shape = SH_BULK;
                case ({ir[1:0], odd})
                    3'b000: am = AM_D;
                    3'b001: am = AM_DX;
                    3'b010: am = AM_ABS;
                    3'b011: am = AM_ABX;
                    3'b100: am = AM_IX;
                    3'b101: am = AM_ABY;
                    3'b110: am = AM_IDX;
                    default: am = AM_IDY;
                endcase
                if (row == 3'd6) kind = K_STORE;
                dx = (row == 3'd7) ? X_LOAD : X_ALU;
            end
            4'h8: begin
                if (low6) begin
                    shape = odd ? SH_MEMIMM : SH_IMM;
                    dx = X_ALU;
                end else begin
                    case (ir[5:4])
                        2'd0: begin shape = SH_IMM; dx = X_ALU; rs = R_X; aluop = A_CMP; end
                        2'd1: begin shape = SH_BULK; kind = K_STORE; rs = R_X; end
                        2'd2: begin shape = SH_IMM; dx = X_LOAD; end
                        default: begin shape = SH_BULK; dx = X_LOAD; rs = R_X; end
                    endcase
                end
            end
            4'h9: begin
                if (low6) shape = odd ? SH_XY : SH_MEMMEM;
                else begin
                    shape = SH_BULK;
                    rs = R_X;
                    am = odd ? AM_DY : AM_ABS;
                    if (ir[5]) dx = X_LOAD; else kind = K_STORE;
                end
            end
            4'hA: begin
                if (odd) begin
                    case (ir[7:5])
                        3'd0, 3'd1: shape = SH_WRW;
                        3'd6: shape = SH_MOVWS;
                        3'd7: shape = SH_MEMMEM;   // MOV dd, ds
                        default: shape = SH_WR;
                    endcase
                end else if (ir == 8'hCA) shape = SH_BITM;
                else if (ir == 8'hEA) begin
                    shape = SH_BULK; am = AM_ABS; kind = K_RMW; dx = X_BITM;
                end else shape = SH_BITC;
            end
            4'hB: begin
                shape = SH_BULK;
                am = odd ? AM_DX : AM_D;
                rs = R_Y;
                if (low6) begin kind = K_RMW; dx = X_RMW; end
                else if (ir[5]) dx = X_LOAD;
                else kind = K_STORE;
            end
            4'hC: begin
                if (low6 & ~odd) begin
                    shape = SH_BULK; am = AM_ABS; kind = K_RMW; dx = X_RMW;
                end else if (low6) dx = X_UNR;             // shift A
                else if (odd) begin                        // DEC Y, INC Y
                    dx = X_UNR; rs = R_Y; unop = {2'b10, ir[5]};
                end else begin
                    shape = SH_BULK; am = AM_ABS; rs = R_Y;
                    if (ir[5]) dx = X_LOAD; else kind = K_STORE;
                end
            end
            4'hD: begin
                case (ir[7:4])
                    4'h0: shape = SH_PUSH;
                    4'h2: shape = SH_PUSH;
                    4'h4: begin shape = SH_PUSH; rs = R_X; end
                    4'h6: begin shape = SH_PUSH; rs = R_Y; end
                    4'h1, 4'h3: begin dx = X_UNR; rs = R_X; unop = {2'b10, ir[5]}; end
                    4'h8: begin shape = SH_IMM; dx = X_LOAD; rs = R_Y; end
                    4'hA: begin shape = SH_IMM; dx = X_ALU; rs = R_Y; aluop = A_CMP; end
                    4'hC: begin shape = SH_IMM; dx = X_LOAD; rs = R_X; end
                    4'hE: shape = SH_IMPL3;                // NOTC
                    default: ;                             // the transfers
                endcase
            end
            4'hE: begin
                case (ir[7:4])
                    4'h0, 4'h4: shape = SH_TSET;
                    4'h1, 4'h3, 4'h5, 4'h7: begin
                        shape = SH_BULK;
                        am = ir[5] ? AM_D : AM_ABS;
                        rs = ir[6] ? R_Y : R_X;
                        dx = X_ALU;
                        aluop = A_CMP;
                    end
                    4'h2: shape = SH_BBS;                  // CBNE d, r
                    4'h6: shape = SH_DBNZ;
                    4'h8: shape = SH_POP;
                    4'hA: shape = SH_POP;
                    4'hC: begin shape = SH_POP; rs = R_X; end
                    4'hE: begin shape = SH_POP; rs = R_Y; end
                    4'h9: shape = SH_DIV;
                    4'hB: shape = SH_IMPL3;                // DAS
                    4'hD: shape = SH_CBNEX;
                    default: shape = SH_DBNZY;
                endcase
            end
            default: begin
                case (ir[7:4])
                    4'h0: shape = SH_BRK;
                    4'h1: shape = SH_JMPX;
                    4'h2: shape = SH_BR;
                    4'h3: shape = SH_CALL;
                    4'h4: shape = SH_PCALL;
                    4'h5: shape = SH_JMP;
                    4'h6: shape = SH_RET;
                    4'h7: shape = SH_RETI;
                    4'h8: shape = SH_MEMIMM;               // MOV d, #i
                    4'h9: shape = SH_XCN;
                    4'hA: shape = SH_XINCS;
                    4'hB: shape = SH_XINCL;
                    4'hC: shape = SH_MUL;
                    4'hD: shape = SH_IMPL3;                // DAA
                    default: shape = SH_HALT;              // SLEEP, STOP
                endcase
            end
        endcase
    end

    wire is_cmp  = (row == A_CMP);
    wire is_mov  = (ir == 8'h8F) | (ir == 8'hFA);  // MOV d, #i and MOV dd, ds
    wire store   = (kind == K_STORE);
    // `m.b`: thirteen bits of address, and the bit number above them.
    wire bitabs  = (ir[4:0] == 5'b01010);
    wire [2:0] bitn = bitabs ? ad[15:13] : row;
    wire [7:0] bitmask = 8'd1 << bitn;
    wire [15:0] ea = bitabs ? {3'b000, ad[12:0]} : ad;

    wire [7:0] regv = (rs == R_X) ? x : (rs == R_Y) ? y : a;

    // Whether a branch is taken, from registers alone.
    reg take;
    always @* begin
        case (shape)
            SH_BR: begin
                case (ir[7:6])
                    2'd0: take = (f_n == ir[5]);
                    2'd1: take = (f_v == ir[5]);
                    2'd2: take = (f_c == ir[5]);
                    default: take = (f_z == ir[5]);
                endcase
                if (ir[3:0] == 4'hF) take = 1'b1;      // BRA
            end
            SH_BBS: take = (ir[3:0] == 4'h3) ? (tmp[row] != odd) : (tmp != a);
            SH_CBNEX: take = (tmp != a);
            SH_DBNZ: take = (tmp != 8'h00);
            default: take = (y != 8'h00);              // DBNZ Y
        endcase
    end

    // -----------------------------------------------------------------
    // The sequence: this cycle's two actions, and whether it is the last.
    // -----------------------------------------------------------------
    reg [4:0] a_uop;   // the addressing mode's cycle
    reg [2:0] alen;    // and how many cycles the mode takes
    always @* begin
        a_uop = U_WAIT;
        alen  = 3'd1;
        case (am)
            AM_D: a_uop = U_OPD;
            AM_DX: begin alen = 3'd2; a_uop = (t == 4'd1) ? U_OPD : U_ADDX; end
            AM_DY: begin alen = 3'd2; a_uop = (t == 4'd1) ? U_OPD : U_ADDY; end
            AM_ABS: begin alen = 3'd2; a_uop = (t == 4'd1) ? U_OPLO : U_OPHI; end
            AM_ABX: begin
                alen = 3'd3;
                a_uop = (t == 4'd1) ? U_OPLO : (t == 4'd2) ? U_OPHI : U_ADX16;
            end
            AM_ABY: begin
                alen = 3'd3;
                a_uop = (t == 4'd1) ? U_OPLO : (t == 4'd2) ? U_OPHI : U_ADY16;
            end
            AM_IX: a_uop = U_DISC;
            AM_IDX: begin
                alen = 3'd4;
                a_uop = (t == 4'd1) ? U_OPD : (t == 4'd2) ? U_ADDX
                      : (t == 4'd3) ? U_READI : U_READ;
            end
            default: begin  // [d]+Y: the wait is after the pointer in a store
                alen = 3'd4;
                if (store)
                    a_uop = (t == 4'd1) ? U_OPD : (t == 4'd2) ? U_READI
                          : (t == 4'd3) ? U_READ : U_WAIT;
                else
                    a_uop = (t == 4'd1) ? U_OPD : (t == 4'd2) ? U_WAIT
                          : (t == 4'd3) ? U_READI : U_READ;
            end
        endcase
    end

    wire [3:0] k = t - {1'b0, alen};   // the cycle after the mode's
    // The pointer cycles of the two indirect modes.
    wire ptr_mode = (am == AM_IDX) | (am == AM_IDY);
    wire [4:0] a_ex = (ptr_mode & (a_uop == U_READI)) ? X_TMP
                    : (ptr_mode & (a_uop == U_READ)) ? X_PTR : X_NONE;
    // OR1 and EOR1 take a cycle more than the other bit operations on C.
    wire bitc_wait = ~ir[6] & ~(ir[7] & ir[5]);

    reg [4:0] uop;
    reg [4:0] ex;
    reg       last;
    always @* begin
        uop  = U_WAIT;
        ex   = X_NONE;
        last = 1'b0;
        case (shape)
            SH_IMPL: begin uop = U_DISC; ex = dx; last = 1'b1; end
            SH_IMPL3: begin
                if (t == 4'd1) uop = U_DISC;
                else begin ex = X_IMPL; last = 1'b1; end
            end
            SH_XCN: begin
                if (t == 4'd1) uop = U_DISC;
                else if (t == 4'd4) begin ex = X_IMPL; last = 1'b1; end
            end
            SH_MUL: begin
                if (t == 4'd1) begin uop = U_DISC; ex = X_MUL0; end
                else begin ex = X_MUL; last = (t == 4'd8); end
            end
            SH_DIV: begin
                if (t == 4'd1) begin uop = U_DISC; ex = X_DIV0; end
                else if (t == 4'd11) begin ex = X_DIVE; last = 1'b1; end
                else ex = X_DIV;
            end
            SH_IMM: begin uop = U_IMM; ex = dx; last = 1'b1; end
            SH_BULK: begin
                if (t <= {1'b0, alen}) begin uop = a_uop; ex = a_ex; end
                else case (kind)
                    K_READ: begin uop = U_READ; ex = dx; last = 1'b1; end
                    K_STORE: begin
                        if (k == 4'd1) uop = U_READ;
                        else begin uop = U_WRREG; last = 1'b1; end
                    end
                    default: begin
                        if (k == 4'd1) begin uop = U_READ; ex = dx; end
                        else begin uop = U_WRTMP; last = 1'b1; end
                    end
                endcase
            end
            SH_MEMIMM: begin
                case (t)
                    4'd1: begin uop = U_IMM; ex = X_TMP; end
                    4'd2: uop = U_OPD;
                    4'd3: begin uop = U_READ; ex = is_mov ? X_NONE : X_MALU; end
                    default: begin uop = is_cmp ? U_WAIT : U_WRTMP; last = 1'b1; end
                endcase
            end
            SH_MEMMEM: begin
                case (t)
                    4'd1: uop = U_OPD;
                    4'd2: begin uop = U_READ; ex = X_TMP; end
                    4'd3: uop = U_OPD;
                    4'd4: begin
                        if (is_mov) begin uop = U_WRTMP; last = 1'b1; end
                        else begin uop = U_READ; ex = X_MALU; end
                    end
                    default: begin uop = is_cmp ? U_WAIT : U_WRTMP; last = 1'b1; end
                endcase
            end
            SH_XY: begin
                case (t)
                    4'd1: uop = U_DISC;
                    4'd2: begin uop = U_READY; ex = X_TMP; end
                    4'd3: begin uop = U_READ; ex = X_MALU; end
                    default: begin uop = is_cmp ? U_WAIT : U_WRTMP; last = 1'b1; end
                endcase
            end
            SH_TSET: begin
                case (t)
                    4'd1: uop = U_OPLO;
                    4'd2: uop = U_OPHI;
                    4'd3: begin uop = U_READ; ex = X_TSET; end
                    4'd4: uop = U_READ;
                    default: begin uop = U_WRTMP; last = 1'b1; end
                endcase
            end
            SH_BITC: begin
                case (t)
                    4'd1: uop = U_OPLO;
                    4'd2: uop = U_OPHI;
                    4'd3: begin uop = U_READ; ex = X_BITC; last = ~bitc_wait; end
                    default: last = 1'b1;
                endcase
            end
            SH_BITM: begin
                case (t)
                    4'd1: uop = U_OPLO;
                    4'd2: uop = U_OPHI;
                    4'd3: begin uop = U_READ; ex = X_BITM; end
                    4'd4: uop = U_WAIT;
                    default: begin uop = U_WRTMP; last = 1'b1; end
                endcase
            end
            SH_WRW: begin
                case (t)
                    4'd1: uop = U_OPD;
                    4'd2: begin uop = U_READ; ex = X_WLO; end
                    4'd3: uop = U_WRTMPI;
                    4'd4: begin uop = U_READ; ex = X_WHI; end
                    default: begin uop = U_WRTMP; last = 1'b1; end
                endcase
            end
            SH_WR: begin
                case (t)
                    4'd1: uop = U_OPD;
                    4'd2: begin uop = U_READI; ex = X_WLO; end
                    4'd3: begin
                        if (ir == 8'h5A) begin uop = U_READ; ex = X_WHI; last = 1'b1; end
                    end
                    default: begin uop = U_READ; ex = X_WHI; last = 1'b1; end
                endcase
            end
            SH_MOVWS: begin
                case (t)
                    4'd1: uop = U_OPD;
                    4'd2: uop = U_READ;
                    4'd3: uop = U_WRREGI;
                    default: begin uop = U_WRY; last = 1'b1; end
                endcase
            end
            SH_XINCS: begin
                case (t)
                    4'd1: uop = U_DISC;
                    4'd2: uop = U_WAIT;
                    default: begin uop = U_WRREG; ex = X_XINC; last = 1'b1; end
                endcase
            end
            SH_XINCL: begin
                case (t)
                    4'd1: uop = U_DISC;
                    4'd2: begin uop = U_READ; ex = X_XLD; end
                    default: begin ex = X_XINC; last = 1'b1; end
                endcase
            end
            SH_BR: begin
                if (t == 4'd1) begin uop = U_IMM; ex = X_REL; last = ~take; end
                else last = (t == 4'd3);
            end
            SH_BBS: begin
                case (t)
                    4'd1: uop = U_OPD;
                    4'd2: begin uop = U_READ; ex = X_TMP; end
                    4'd3: uop = U_WAIT;
                    4'd4: begin uop = U_IMM; ex = X_REL; last = ~take; end
                    default: last = (t == 4'd6);
                endcase
            end
            SH_CBNEX: begin
                case (t)
                    4'd1: uop = U_OPD;
                    4'd2: uop = U_ADDX;
                    4'd3: begin uop = U_READ; ex = X_TMP; end
                    4'd4: uop = U_WAIT;
                    4'd5: begin uop = U_IMM; ex = X_REL; last = ~take; end
                    default: last = (t == 4'd7);
                endcase
            end
            SH_DBNZ: begin
                case (t)
                    4'd1: uop = U_OPD;
                    4'd2: begin uop = U_READ; ex = X_DEC; end
                    4'd3: uop = U_WRTMP;
                    4'd4: begin uop = U_IMM; ex = X_REL; last = ~take; end
                    default: last = (t == 4'd6);
                endcase
            end
            SH_DBNZY: begin
                case (t)
                    4'd1: uop = U_DISC;
                    4'd2: ex = X_YDEC;
                    4'd3: begin uop = U_IMM; ex = X_REL; last = ~take; end
                    default: last = (t == 4'd5);
                endcase
            end
            SH_PUSH: begin
                case (t)
                    4'd1: uop = U_DISC;
                    4'd2: uop = (ir[7:4] == 4'h0) ? U_PUSHPSW : U_PUSHREG;
                    default: last = 1'b1;
                endcase
            end
            SH_POP: begin
                case (t)
                    4'd1: uop = U_DISC;
                    4'd2: uop = U_WAIT;
                    default: begin
                        uop = U_POP;
                        ex = (ir[7:4] == 4'h8) ? X_PSW : X_POPR;
                        last = 1'b1;
                    end
                endcase
            end
            SH_TCALL: begin
                case (t)
                    4'd1: uop = U_DISC;
                    4'd2: uop = U_WAIT;
                    4'd3: uop = U_PUSHPCH;
                    4'd4: uop = U_PUSHPCL;
                    4'd5: uop = U_WAIT;
                    4'd6: begin uop = U_VECLO; ex = X_TMP; end
                    default: begin uop = U_VECHI; ex = X_PCHI; last = 1'b1; end
                endcase
            end
            SH_BRK: begin
                case (t)
                    4'd1: uop = U_DISC;
                    4'd2: uop = U_PUSHPCH;
                    4'd3: uop = U_PUSHPCL;
                    4'd4: uop = U_PUSHPSW;
                    4'd5: uop = U_WAIT;
                    4'd6: begin uop = U_VECLO; ex = X_TMP; end
                    default: begin uop = U_VECHI; ex = X_PCHI; last = 1'b1; end
                endcase
            end
            SH_CALL: begin
                case (t)
                    4'd1: uop = U_OPLO;
                    4'd2: uop = U_OPHI;
                    4'd3: uop = U_WAIT;
                    4'd4: uop = U_PUSHPCH;
                    4'd5: uop = U_PUSHPCL;
                    4'd6: uop = U_WAIT;
                    default: begin ex = X_PCAD; last = 1'b1; end
                endcase
            end
            SH_PCALL: begin
                case (t)
                    4'd1: uop = U_OPLO;
                    4'd2: uop = U_WAIT;
                    4'd3: uop = U_PUSHPCH;
                    4'd4: uop = U_PUSHPCL;
                    default: begin ex = X_PCUP; last = 1'b1; end
                endcase
            end
            SH_JMP: begin
                if (t == 4'd1) uop = U_OPLO;
                else begin uop = U_IMM; ex = X_PCJ; last = 1'b1; end
            end
            SH_JMPX: begin
                case (t)
                    4'd1: uop = U_OPLO;
                    4'd2: uop = U_OPHI;
                    4'd3: uop = U_ADX16;
                    4'd4: begin uop = U_READI; ex = X_TMP; end
                    default: begin uop = U_READ; ex = X_PCHI; last = 1'b1; end
                endcase
            end
            SH_RET: begin
                case (t)
                    4'd1: uop = U_DISC;
                    4'd2: uop = U_WAIT;
                    4'd3: begin uop = U_POP; ex = X_TMP; end
                    default: begin uop = U_POP; ex = X_PCHI; last = 1'b1; end
                endcase
            end
            SH_RETI: begin
                case (t)
                    4'd1: uop = U_DISC;
                    4'd2: uop = U_WAIT;
                    4'd3: begin uop = U_POP; ex = X_PSW; end
                    4'd4: begin uop = U_POP; ex = X_TMP; end
                    default: begin uop = U_POP; ex = X_PCHI; last = 1'b1; end
                endcase
            end
            default: begin  // SLEEP, STOP: a discarded read and a wait, for ever
                if (t == 4'd1) uop = U_DISC;
            end
        endcase
    end

    wire fetching = (boot == 2'd0) & (t == 4'd0);
    wire halted   = (boot == 2'd0) & (t != 4'd0) & (shape == SH_HALT);
    assign sync     = fetching;
    assign sleeping = halted & ~ir[4];
    assign stopped  = halted & ir[4];

    // -----------------------------------------------------------------
    // The bus.
    // -----------------------------------------------------------------
    wire [7:0] sp_inc = sp + 8'd1;
    wire [7:0] vec_lo = {3'b110, ~ir[7:4], 1'b0};   // $DE - 2n

    always @* begin
        addr = pc;
        dout = tmp;
        rd   = 1'b0;
        we   = 1'b0;
        if (boot != 2'd0) begin
            addr = {15'h7FFF, boot[0]};
            rd   = 1'b1;
        end else if (t == 4'd0) begin
            rd = 1'b1;
        end else begin
            case (uop)
                U_DISC, U_IMM, U_OPD, U_OPLO, U_OPHI: rd = 1'b1;
                U_READ, U_READI: begin addr = ea; rd = 1'b1; end
                U_READY: begin addr = {7'b0000000, f_p, y}; rd = 1'b1; end
                U_WRTMP, U_WRTMPI: begin addr = ea; we = 1'b1; end
                U_WRREG, U_WRREGI: begin addr = ea; we = 1'b1; dout = regv; end
                U_WRY: begin addr = ea; we = 1'b1; dout = y; end
                U_PUSHPCH: begin addr = {8'h01, sp}; we = 1'b1; dout = pc[15:8]; end
                U_PUSHPCL: begin addr = {8'h01, sp}; we = 1'b1; dout = pc[7:0]; end
                U_PUSHPSW: begin addr = {8'h01, sp}; we = 1'b1; dout = psw; end
                U_PUSHREG: begin addr = {8'h01, sp}; we = 1'b1; dout = regv; end
                U_POP: begin addr = {8'h01, sp_inc}; rd = 1'b1; end
                U_VECLO: begin addr = {8'hFF, vec_lo}; rd = 1'b1; end
                U_VECHI: begin addr = {8'hFF, vec_lo[7:1], 1'b1}; rd = 1'b1; end
                default: ;
            endcase
        end
    end

    // -----------------------------------------------------------------
    // Arithmetic.
    // -----------------------------------------------------------------
    // The two-operand operations: a register and the byte read, or the
    // byte read and a source saved a cycle earlier.
    wire       malu  = (ex == X_MALU);
    wire [7:0] alu_l = malu ? din : regv;
    wire [7:0] alu_r = malu ? tmp : din;
    wire [7:0] logic_r = (aluop == A_OR) ? (alu_l | alu_r)
                       : (aluop == A_AND) ? (alu_l & alu_r) : (alu_l ^ alu_r);

    // One adder for ADC, SBC, CMP, the word instructions and TSET1.
    wire       word_inc = (shape == SH_WRW);      // INCW / DECW
    wire       word_sub = (ir != 8'h7A);          // CMPW and SUBW, not ADDW
    reg  [7:0] add_l;
    reg  [7:0] add_r;
    reg        add_sub;
    reg        add_cin;
    always @* begin
        add_l   = alu_l;
        add_r   = alu_r;
        add_sub = (aluop == A_CMP) | (aluop == A_SBC);
        add_cin = (aluop == A_CMP) ? 1'b1 : f_c;
        case (ex)
            X_TSET: begin add_l = a; add_r = din; add_sub = 1'b1; add_cin = 1'b1; end
            X_WLO: begin
                if (word_inc) begin
                    add_l = din; add_r = ir[5] ? 8'h01 : 8'hFF;
                    add_sub = 1'b0; add_cin = 1'b0;
                end else begin
                    add_l = a; add_r = din; add_sub = word_sub; add_cin = word_sub;
                end
            end
            X_WHI: begin
                if (word_inc) begin
                    add_l = din; add_r = ir[5] ? 8'h00 : 8'hFF;
                    add_sub = 1'b0; add_cin = wc;
                end else begin
                    add_l = y; add_r = din; add_sub = word_sub; add_cin = wc;
                end
            end
            default: ;
        endcase
    end
    wire [7:0] add_b = add_sub ? ~add_r : add_r;
    wire [8:0] add_s = {1'b0, add_l} + {1'b0, add_b} + {8'h00, add_cin};
    wire       add_h = add_l[4] ^ add_b[4] ^ add_s[4];
    wire       add_v = ~(add_l[7] ^ add_b[7]) & (add_l[7] ^ add_s[7]);
    wire       add_z = (add_s[7:0] == 8'h00);

    // The one-operand operations: ASL, ROL, LSR, ROR, DEC, INC.
    wire [7:0] un_in = (ex == X_RMW) ? din : regv;
    reg  [7:0] un_out;
    reg        un_c;
    always @* begin
        un_c = f_c;
        case (unop)
            3'd0: begin un_out = {un_in[6:0], 1'b0}; un_c = un_in[7]; end
            3'd1: begin un_out = {un_in[6:0], f_c}; un_c = un_in[7]; end
            3'd2: begin un_out = {1'b0, un_in[7:1]}; un_c = un_in[0]; end
            3'd3: begin un_out = {f_c, un_in[7:1]}; un_c = un_in[0]; end
            3'd4: un_out = un_in - 8'd1;
            default: un_out = un_in + 8'd1;
        endcase
    end

    // Decimal adjustment, in the two steps the part takes.
    wire       da_hi  = (a > 8'h99);
    wire       daa_s1 = f_c | da_hi;
    wire [7:0] daa_a1 = daa_s1 ? (a + 8'h60) : a;
    wire       daa_s2 = f_h | (daa_a1[3:0] > 4'd9);
    wire [7:0] daa_a2 = daa_s2 ? (daa_a1 + 8'h06) : daa_a1;
    wire       das_s1 = ~f_c | da_hi;
    wire [7:0] das_a1 = das_s1 ? (a - 8'h60) : a;
    wire       das_s2 = ~f_h | (das_a1[3:0] > 4'd9);
    wire [7:0] das_a2 = das_s2 ? (das_a1 - 8'h06) : das_a1;

    wire [7:0] xcn = {a[3:0], a[7:4]};

    // MUL: eight steps of shift and add, the multiplicand kept in tmp.
    wire [7:0] mul_m = (ex == X_MUL0) ? y : tmp;
    wire [8:0] mul_s = ((ex == X_MUL0) ? 9'd0 : {1'b0, y})
                     + (a[0] ? {1'b0, mul_m} : 9'd0);

    // DIV: one step. The dividend {dvx, y, a} rotates left; the divisor
    // is X, nine bits up.
    wire       div_ge = (y >= x);
    wire       div_b0 = dvx ^ div_ge;
    wire [7:0] div_hi = div_b0 ? (y - x) : y;

    wire [7:0] rel_ext_hi = {8{din[7]}};
    wire [15:0] pc_inc = pc + 16'd1;

    // -----------------------------------------------------------------
    // The clock.
    // -----------------------------------------------------------------
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            pc   <= 16'h0000;
            a    <= 8'h00;
            x    <= 8'h00;
            y    <= 8'h00;
            sp   <= 8'h00;
            f_n  <= 1'b0;
            f_v  <= 1'b0;
            f_p  <= 1'b0;
            f_b  <= 1'b0;
            f_h  <= 1'b0;
            f_i  <= 1'b0;
            f_z  <= 1'b0;
            f_c  <= 1'b0;
            ir   <= 8'h00;
            t    <= 4'd0;
            boot <= 2'd2;
            ad   <= 16'h0000;
            tmp  <= 8'h00;
            wc   <= 1'b0;
            wz   <= 1'b0;
            dvx  <= 1'b0;
        end else if (ss_we) begin
            // Restore beats the functional update: the whole state is
            // loaded from `ss_i`, in the order `ss_o` packs it, and `ce`
            // is expected low so no cycle is taken on the same edge.
            pc  <= ss_i[SS_PC  +: 16];
            a   <= ss_i[SS_A   +: 8];
            x   <= ss_i[SS_X   +: 8];
            y   <= ss_i[SS_Y   +: 8];
            sp  <= ss_i[SS_SP  +: 8];
            {f_n, f_v, f_p, f_b, f_h, f_i, f_z, f_c} <= ss_i[SS_PSW +: 8];
            ir  <= ss_i[SS_IR  +: 8];
            t   <= ss_i[SS_T   +: 4];
            boot <= ss_i[SS_BOOT +: 2];
            ad  <= ss_i[SS_AD  +: 16];
            tmp <= ss_i[SS_TMP +: 8];
            wc  <= ss_i[SS_WC];
            wz  <= ss_i[SS_WZ];
            dvx <= ss_i[SS_DVX];
        end else if (ce) begin
            if (boot == 2'd2) begin
                pc[7:0] <= din;
                boot    <= 2'd1;
            end else if (boot == 2'd1) begin
                pc[15:8] <= din;
                boot     <= 2'd0;
            end else if (t == 4'd0) begin
                ir <= din;
                pc <= pc_inc;
                t  <= 4'd1;
            end else begin
                if (last) t <= 4'd0;
                else if (shape == SH_HALT && t == 4'd2) t <= 4'd1;
                else t <= t + 4'd1;

                // The bus and the address latch.
                case (uop)
                    U_DISC: ad <= {7'b0000000, f_p, x};
                    U_IMM: pc <= pc_inc;
                    U_OPD: begin pc <= pc_inc; ad <= {7'b0000000, f_p, din}; end
                    U_OPLO: begin pc <= pc_inc; ad[7:0] <= din; end
                    U_OPHI: begin pc <= pc_inc; ad[15:8] <= din; end
                    U_ADDX: ad[7:0] <= ad[7:0] + x;
                    U_ADDY: ad[7:0] <= ad[7:0] + y;
                    U_ADX16: ad <= ad + {8'h00, x};
                    U_ADY16: ad <= ad + {8'h00, y};
                    U_READI, U_WRTMPI, U_WRREGI: begin
                        // A word in the direct page wraps inside it; JMP
                        // [!a+X]'s pointer does not.
                        if (shape == SH_JMPX) ad <= ad + 16'd1;
                        else ad[7:0] <= ad[7:0] + 8'd1;
                    end
                    U_PUSHPCH, U_PUSHPCL, U_PUSHPSW, U_PUSHREG: sp <= sp - 8'd1;
                    U_POP: sp <= sp_inc;
                    default: ;
                endcase

                // The registers.
                case (ex)
                    X_IMPL: begin
                        case (ir)
                            8'h20: f_p <= 1'b0;                       // CLRP
                            8'h40: f_p <= 1'b1;                       // SETP
                            8'h60: f_c <= 1'b0;                       // CLRC
                            8'h80: f_c <= 1'b1;                       // SETC
                            8'hA0: f_i <= 1'b1;                       // EI
                            8'hC0: f_i <= 1'b0;                       // DI
                            8'hE0: begin f_v <= 1'b0; f_h <= 1'b0; end // CLRV
                            8'hED: f_c <= ~f_c;                       // NOTC
                            8'h5D: begin x <= a; f_n <= a[7]; f_z <= (a == 8'h00); end
                            8'h7D: begin a <= x; f_n <= x[7]; f_z <= (x == 8'h00); end
                            8'h9D: begin x <= sp; f_n <= sp[7]; f_z <= (sp == 8'h00); end
                            8'hBD: sp <= x;
                            8'hDD: begin a <= y; f_n <= y[7]; f_z <= (y == 8'h00); end
                            8'hFD: begin y <= a; f_n <= a[7]; f_z <= (a == 8'h00); end
                            8'hDF: begin                              // DAA
                                a <= daa_a2; f_c <= daa_s1;
                                f_n <= daa_a2[7]; f_z <= (daa_a2 == 8'h00);
                            end
                            8'hBE: begin                              // DAS
                                a <= das_a2; f_c <= ~das_s1;
                                f_n <= das_a2[7]; f_z <= (das_a2 == 8'h00);
                            end
                            8'h9F: begin                              // XCN
                                a <= xcn; f_n <= xcn[7]; f_z <= (xcn == 8'h00);
                            end
                            default: ;                                // NOP
                        endcase
                    end
                    X_UNR: begin
                        case (rs)
                            R_X: x <= un_out;
                            R_Y: y <= un_out;
                            default: a <= un_out;
                        endcase
                        f_c <= un_c;
                        f_n <= un_out[7];
                        f_z <= (un_out == 8'h00);
                    end
                    X_RMW: begin
                        tmp <= un_out;
                        f_c <= un_c;
                        f_n <= un_out[7];
                        f_z <= (un_out == 8'h00);
                    end
                    X_ALU, X_MALU: begin
                        case (aluop)
                            A_OR, A_AND, A_EOR: begin
                                if (malu) tmp <= logic_r;
                                else a <= logic_r;
                                f_n <= logic_r[7];
                                f_z <= (logic_r == 8'h00);
                            end
                            A_CMP: begin
                                f_n <= add_s[7]; f_z <= add_z; f_c <= add_s[8];
                            end
                            default: begin
                                if (malu) tmp <= add_s[7:0];
                                else a <= add_s[7:0];
                                f_n <= add_s[7]; f_z <= add_z; f_c <= add_s[8];
                                f_v <= add_v; f_h <= add_h;
                            end
                        endcase
                    end
                    X_LOAD: begin
                        case (rs)
                            R_X: x <= din;
                            R_Y: y <= din;
                            default: a <= din;
                        endcase
                        f_n <= din[7];
                        f_z <= (din == 8'h00);
                    end
                    X_XLD: begin
                        a <= din; f_n <= din[7]; f_z <= (din == 8'h00);
                    end
                    X_TMP: tmp <= din;
                    X_BITM: begin
                        if (ir[3:0] == 4'h2)                          // SET1, CLR1
                            tmp <= odd ? (din & ~bitmask) : (din | bitmask);
                        else if (ir[5])                               // NOT1
                            tmp <= din ^ bitmask;
                        else                                          // MOV1 m.b, C
                            tmp <= (din & ~bitmask) | (f_c ? bitmask : 8'h00);
                    end
                    X_TSET: begin
                        tmp <= ir[6] ? (din & ~a) : (din | a);
                        f_n <= add_s[7];
                        f_z <= add_z;
                    end
                    X_BITC: begin
                        case (row)
                            3'd0: f_c <= f_c | din[bitn];
                            3'd1: f_c <= f_c | ~din[bitn];
                            3'd2: f_c <= f_c & din[bitn];
                            3'd3: f_c <= f_c & ~din[bitn];
                            3'd4: f_c <= f_c ^ din[bitn];
                            default: f_c <= din[bitn];
                        endcase
                    end
                    X_DEC: tmp <= din - 8'd1;
                    X_WLO: begin
                        wc <= add_s[8];
                        wz <= word_inc | (ir != 8'hBA) ? add_z : (din == 8'h00);
                        if (word_inc) tmp <= add_s[7:0];
                        else if (ir == 8'hBA) a <= din;               // MOVW
                        else if (ir != 8'h5A) a <= add_s[7:0];        // not CMPW
                    end
                    X_WHI: begin
                        if (word_inc) begin
                            tmp <= add_s[7:0];
                            f_n <= add_s[7]; f_z <= wz & add_z;
                        end else if (ir == 8'hBA) begin
                            y <= din;
                            f_n <= din[7]; f_z <= wz & (din == 8'h00);
                        end else begin
                            f_n <= add_s[7]; f_z <= wz & add_z; f_c <= add_s[8];
                            if (ir != 8'h5A) begin
                                y <= add_s[7:0];
                                f_v <= add_v; f_h <= add_h;
                            end
                        end
                    end
                    X_PTR: ad <= {din, tmp} + ((am == AM_IDY) ? {8'h00, y} : 16'h0000);
                    X_MUL0, X_MUL: begin
                        if (ex == X_MUL0) tmp <= y;
                        y <= mul_s[8:1];
                        a <= {mul_s[0], a[7:1]};
                        f_n <= mul_s[8];
                        f_z <= (mul_s[8:1] == 8'h00);
                    end
                    X_DIV0: begin
                        dvx <= 1'b0;
                        f_h <= (x[3:0] <= y[3:0]);
                    end
                    X_DIV: begin
                        dvx <= div_hi[7];
                        y   <= {div_hi[6:0], a[7]};
                        a   <= {a[6:0], div_b0};
                    end
                    X_DIVE: begin
                        y   <= {dvx, y[7:1]};
                        f_v <= y[0];
                        f_n <= a[7];
                        f_z <= (a == 8'h00);
                    end
                    X_XINC: x <= x + 8'd1;
                    X_YDEC: y <= y - 8'd1;
                    X_REL: if (take) pc <= pc_inc + {rel_ext_hi, din};
                    X_PCAD: pc <= ad;
                    X_PCUP: pc <= {8'hFF, ad[7:0]};
                    X_PCJ: pc <= {din, ad[7:0]};
                    X_PCHI: begin
                        pc <= {din, tmp};
                        if (shape == SH_BRK) begin f_b <= 1'b1; f_i <= 1'b0; end
                    end
                    X_PSW: begin
                        f_n <= din[7]; f_v <= din[6]; f_p <= din[5]; f_b <= din[4];
                        f_h <= din[3]; f_i <= din[2]; f_z <= din[1]; f_c <= din[0];
                    end
                    X_POPR: begin
                        case (rs)
                            R_X: x <= din;
                            R_Y: y <= din;
                            default: a <= din;
                        endcase
                    end
                    default: ;
                endcase
            end
        end
    end
endmodule
