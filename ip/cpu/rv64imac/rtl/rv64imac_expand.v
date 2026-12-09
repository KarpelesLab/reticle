// rv64imac_expand — a sixteen-bit RVC instruction as the thirty-two-bit
// instruction it abbreviates, for an RV64 hart.
//
// What it does
//   The RV64C set of the ratified C extension (unprivileged manual, "C"
//   chapter, the three quadrant tables, reading the RV64 column):
//   C.ADDI4SPN, C.LW, C.LD, C.SW, C.SD, C.NOP / C.ADDI, C.ADDIW, C.LI,
//   C.ADDI16SP, C.LUI, C.SRLI, C.SRAI, C.ANDI, C.SUB, C.XOR, C.OR, C.AND,
//   C.SUBW, C.ADDW, C.J, C.BEQZ, C.BNEZ, C.SLLI, C.LWSP, C.LDSP, C.JR,
//   C.MV, C.EBREAK, C.JALR, C.ADD, C.SWSP and C.SDSP. Every one is
//   defined by the manual as an expansion to a base instruction, so that
//   is what this is: `ir` is the base instruction.
//
//   Started as a copy of `rv32imac_expand`; what RV64 changes is that
//   C.JAL's code point is C.ADDIW, C.FLW / C.FSW / C.FLWSP / C.FSWSP's are
//   C.LD / C.SD / C.LDSP / C.SDSP, the shifts take a six-bit amount
//   (c[12] is shamt[5] rather than reserved), and quadrant 1's
//   100-x-11-1 points hold C.SUBW and C.ADDW.
//
//   `illegal` is high for a code point that is not an instruction on this
//   core, and then `ir` is the sixteen bits zero extended, which is what
//   `mtval` is given: the all-zero word; the reserved points (C.ADDI4SPN,
//   C.ADDI16SP and C.LUI with a zero immediate, C.LWSP and C.LDSP with
//   rd = x0, C.ADDIW with rd = x0, C.JR with rs1 = x0, quadrant 1 funct3
//   100 with bits 12:10 = 111 and bits 6:5 = 1x, quadrant 0 funct3 100);
//   and the floating-point loads and stores (C.FLD, C.FSD, C.FLDSP,
//   C.FSDSP), which need D.
//
//   The HINT code points (C.ADDI with a zero immediate, C.LI, C.LUI,
//   C.MV, C.ADD and C.SLLI with rd = x0, a shift by zero) are legal and
//   expand to base instructions that have no effect.
//
// What it does not do
//   Zcb, Zcmp, Zcmt, Zcf and Zcd. It is combinational and has no state.
module rv64imac_expand (
    input  wire [15:0] c,
    output reg  [31:0] ir,
    output reg         illegal
);
    localparam [6:0] OP_LOAD   = 7'b0000011;
    localparam [6:0] OP_STORE  = 7'b0100011;
    localparam [6:0] OP_IMM    = 7'b0010011;
    localparam [6:0] OP_IMM32  = 7'b0011011;
    localparam [6:0] OP_REG    = 7'b0110011;
    localparam [6:0] OP_REG32  = 7'b0111011;
    localparam [6:0] OP_LUI    = 7'b0110111;
    localparam [6:0] OP_JAL    = 7'b1101111;
    localparam [6:0] OP_JALR   = 7'b1100111;
    localparam [6:0] OP_BRANCH = 7'b1100011;

    // The three-bit register fields name x8..x15.
    wire [4:0] rs2p = {2'b01, c[4:2]};
    wire [4:0] rs1p = {2'b01, c[9:7]};
    wire [4:0] rd   = c[11:7];
    wire [4:0] rs2  = c[6:2];

    // The six-bit immediate of the CI format, sign extended.
    wire [11:0] imm6 = {{7{c[12]}}, c[6:2]};

    // The CJ format's offset: c[12:2] is offset[11|4|9:8|10|6|7|3:1|5].
    wire [20:0] joff = {{10{c[12]}}, c[8], c[10:9], c[6], c[7], c[2], c[11], c[5:3], 1'b0};
    wire [31:0] jal  = {joff[20], joff[10:1], joff[11], joff[19:12], 5'd0, OP_JAL};

    // The CB format's offset: c[12:10] is offset[8|4:3] and c[6:2] is
    // offset[7:6|2:1|5].
    wire [12:0] boff = {{5{c[12]}}, c[6:5], c[2], c[11:10], c[4:3], 1'b0};

    always @(*) begin
        ir      = 32'd0;
        illegal = 1'b0;
        case ({c[1:0], c[15:13]})
            // ---- quadrant 0 -----------------------------------------
            5'b00_000: begin
                // C.ADDI4SPN: addi rd', x2, nzuimm. c[12:5] is
                // nzuimm[5:4|9:6|2|3].
                ir = {2'b00, c[10:7], c[12:11], c[5], c[6], 2'b00, 5'd2, 3'b000, rs2p, OP_IMM};
                illegal = (c[12:5] == 8'd0);
            end
            5'b00_010: begin
                // C.LW: lw rd', offset(rs1'). offset[5:3] is c[12:10],
                // offset[2|6] is c[6:5].
                ir = {5'd0, c[5], c[12:10], c[6], 2'b00, rs1p, 3'b010, rs2p, OP_LOAD};
            end
            5'b00_011: begin
                // C.LD: ld rd', offset(rs1'). offset[5:3] is c[12:10],
                // offset[7:6] is c[6:5].
                ir = {4'd0, c[6:5], c[12:10], 3'b000, rs1p, 3'b011, rs2p, OP_LOAD};
            end
            5'b00_110: begin
                // C.SW: sw rs2', offset(rs1').
                ir = {5'd0, c[5], c[12], rs2p, rs1p, 3'b010, c[11:10], c[6], 2'b00, OP_STORE};
            end
            5'b00_111: begin
                // C.SD: sd rs2', offset(rs1').
                ir = {4'd0, c[6:5], c[12], rs2p, rs1p, 3'b011, c[11:10], 3'b000, OP_STORE};
            end
            // ---- quadrant 1 -----------------------------------------
            5'b01_000: begin
                // C.NOP / C.ADDI: addi rd, rd, imm.
                ir = {imm6, rd, 3'b000, rd, OP_IMM};
            end
            5'b01_001: begin
                // C.ADDIW: addiw rd, rd, imm. rd = x0 is reserved.
                ir = {imm6, rd, 3'b000, rd, OP_IMM32};
                illegal = (rd == 5'd0);
            end
            5'b01_010: begin
                // C.LI: addi rd, x0, imm.
                ir = {imm6, 5'd0, 3'b000, rd, OP_IMM};
            end
            5'b01_011: begin
                if (rd == 5'd2) begin
                    // C.ADDI16SP: addi x2, x2, nzimm. c[6:2] is
                    // nzimm[4|6|8:7|5] and c[12] is nzimm[9].
                    ir = {{3{c[12]}}, c[4:3], c[5], c[2], c[6], 4'd0, 5'd2, 3'b000, 5'd2, OP_IMM};
                end else begin
                    // C.LUI: lui rd, nzimm.
                    ir = {{15{c[12]}}, c[6:2], rd, OP_LUI};
                end
                illegal = ({c[12], c[6:2]} == 6'd0);
            end
            5'b01_100: begin
                case (c[11:10])
                    2'b00: begin
                        // C.SRLI, shamt[5] is c[12].
                        ir = {6'b000000, c[12], c[6:2], rs1p, 3'b101, rs1p, OP_IMM};
                    end
                    2'b01: begin
                        // C.SRAI
                        ir = {6'b010000, c[12], c[6:2], rs1p, 3'b101, rs1p, OP_IMM};
                    end
                    2'b10: begin
                        // C.ANDI
                        ir = {imm6, rs1p, 3'b111, rs1p, OP_IMM};
                    end
                    default: begin
                        case ({c[12], c[6:5]})
                            3'b000:  ir = {7'b0100000, rs2p, rs1p, 3'b000, rs1p, OP_REG};   // C.SUB
                            3'b001:  ir = {7'b0000000, rs2p, rs1p, 3'b100, rs1p, OP_REG};   // C.XOR
                            3'b010:  ir = {7'b0000000, rs2p, rs1p, 3'b110, rs1p, OP_REG};   // C.OR
                            3'b011:  ir = {7'b0000000, rs2p, rs1p, 3'b111, rs1p, OP_REG};   // C.AND
                            3'b100:  ir = {7'b0100000, rs2p, rs1p, 3'b000, rs1p, OP_REG32}; // C.SUBW
                            3'b101:  ir = {7'b0000000, rs2p, rs1p, 3'b000, rs1p, OP_REG32}; // C.ADDW
                            default: illegal = 1'b1;                                         // reserved
                        endcase
                    end
                endcase
            end
            5'b01_101: begin
                // C.J: jal x0, offset.
                ir = jal;
            end
            5'b01_110: begin
                // C.BEQZ: beq rs1', x0, offset.
                ir = {boff[12], boff[10:5], 5'd0, rs1p, 3'b000, boff[4:1], boff[11], OP_BRANCH};
            end
            5'b01_111: begin
                // C.BNEZ: bne rs1', x0, offset.
                ir = {boff[12], boff[10:5], 5'd0, rs1p, 3'b001, boff[4:1], boff[11], OP_BRANCH};
            end
            // ---- quadrant 2 -----------------------------------------
            5'b10_000: begin
                // C.SLLI, shamt[5] is c[12].
                ir = {6'b000000, c[12], c[6:2], rd, 3'b001, rd, OP_IMM};
            end
            5'b10_010: begin
                // C.LWSP: lw rd, offset(x2). c[6:2] is offset[4:2|7:6].
                ir = {4'd0, c[3:2], c[12], c[6:4], 2'b00, 5'd2, 3'b010, rd, OP_LOAD};
                illegal = (rd == 5'd0);
            end
            5'b10_011: begin
                // C.LDSP: ld rd, offset(x2). c[6:2] is offset[4:3|8:6].
                ir = {3'd0, c[4:2], c[12], c[6:5], 3'b000, 5'd2, 3'b011, rd, OP_LOAD};
                illegal = (rd == 5'd0);
            end
            5'b10_100: begin
                if (!c[12]) begin
                    if (rs2 == 5'd0) begin
                        // C.JR: jalr x0, 0(rs1).
                        ir = {12'd0, rd, 3'b000, 5'd0, OP_JALR};
                        illegal = (rd == 5'd0);
                    end else begin
                        // C.MV: add rd, x0, rs2.
                        ir = {7'd0, rs2, 5'd0, 3'b000, rd, OP_REG};
                    end
                end else begin
                    if (rs2 == 5'd0) begin
                        if (rd == 5'd0) ir = 32'h0010_0073;                         // C.EBREAK
                        else            ir = {12'd0, rd, 3'b000, 5'd1, OP_JALR};    // C.JALR
                    end else begin
                        // C.ADD: add rd, rd, rs2.
                        ir = {7'd0, rs2, rd, 3'b000, rd, OP_REG};
                    end
                end
            end
            5'b10_110: begin
                // C.SWSP: sw rs2, offset(x2). c[12:7] is offset[5:2|7:6].
                ir = {4'd0, c[8:7], c[12], rs2, 5'd2, 3'b010, c[11:9], 2'b00, OP_STORE};
            end
            5'b10_111: begin
                // C.SDSP: sd rs2, offset(x2). c[12:7] is offset[5:3|8:6].
                ir = {3'd0, c[9:7], c[12], rs2, 5'd2, 3'b011, c[11:10], 3'b000, OP_STORE};
            end
            default: begin
                illegal = 1'b1;
            end
        endcase
        if (illegal) ir = {16'd0, c};
    end
endmodule
