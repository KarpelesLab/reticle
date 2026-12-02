// n64_rsp — the Nintendo 64's signal processor: the scalar core, the
// vector unit, DMEM and IMEM, and the SP registers.
//
// What it does
//   Runs the RSP's instruction set out of its own two memories. The
//   scalar half is a 32-bit MIPS without multiply, divide, exceptions or
//   likely branches, with a 12-bit program counter that wraps inside
//   IMEM and data accesses that may be unaligned and wrap inside DMEM.
//   The vector half is COP2: 32 registers of eight 16-bit lanes
//   (n64_rsp_vreg), a 48-bit accumulator a lane, the flag registers VCO,
//   VCC and VCE, the computational and select instructions
//   (n64_rsp_lane, one a lane), the reciprocals with their tables
//   (n64_rsp_rom), the moves, and the twelve kinds of vector load and
//   store. COP0 is the SP's eight registers, and the RDP's eight through
//   a port of their own.
//
//   tests/n64/rsp.rs is the same machine as a program and is the
//   specification; tests/ip_n64_rsp.rs holds this to it on
//   testdata/ip/n64_rsp_corpus.txt. README.md says what that program was
//   held to, and how much of the vector unit rests on recollection.
//
//   One instruction is in flight at a time:
//
//     IDLE    halted, or the cycle in which IMEM is read.
//     EXEC    decode. Everything scalar that is not a load or store ends
//             here, and so do the moves, BREAK and the COP0 moves to and
//             from the SP's registers.
//     MEM     a load or store, a byte a cycle for a store and two cycles
//     MEMW    a byte for a load. Every access is made of bytes: nothing
//             here is aligned, and the vector ones follow twelve
//             different patterns through memory and through a register.
//     VEC     the cycle after EXEC in which the eight lanes are computed
//             from operands and products EXEC registered.
//     RCP0-2  a reciprocal or a reciprocal square root: the magnitude,
//             the normalising shift and the table, the result.
//     DP      waiting for the RDP's register port.
//
//   So an instruction takes 2 clocks; 3 for a vector computation; 6 for
//   a reciprocal; and a load or store 3 plus one clock a byte stored or
//   two a byte loaded, which is 35 for a 16-byte LQV. The part does each
//   in one. tests/ip_n64_rsp.rs counts them.
//
//   The register port is the console's (docs/n64.md 3.2), for the whole
//   megabyte at 0400_0000: DMEM and IMEM, repeating up to 0403_FFFF; the
//   eight SP registers at 0404_0000; SP_PC at 0408_0000. `reg_req` is
//   held until `reg_ready`. An access to a memory waits for a cycle in
//   which the RSP is not using that memory, and one to a register for a
//   cycle in which it is not decoding, so nothing is lost when both
//   reach for the same thing; which of them goes first is then a matter
//   of clocks and is not the part's.
//
//   `irq` is the SP's interrupt as MI sees it: set by BREAK when
//   SP_STATUS asks for that, set and cleared through SP_STATUS.
//
//   `dbg_step` is high in the cycle whose edge completes an instruction;
//   `dbg_pc` is its address and `dbg_reg`, `dbg_data` the scalar register
//   it writes, zero for none. For a testbench.
//
//   SP DMA is here: a write of SP_DMA_RDLEN copies from RDRAM into DMEM
//   or IMEM and one of SP_DMA_WRLEN the other way, in rows of a length,
//   with a count of rows and a skip between them in RDRAM, the SP
//   address wrapping inside whichever memory it began in. RDRAM is
//   reached through the console's RDRAM port (docs/n64.md 3.3, as
//   n64_rdram builds it: `cmd_valid` raised and held until the one cycle
//   of `cmd_ready`), eight bytes a command. An address past 8 MiB reads
//   as zeros and a write there goes nowhere, which the RSP sees to
//   itself since the port cannot name such an address.
//
// What it does not do
//   **Run while a DMA is in progress.** On the part the RSP goes on
//   executing beside its DMA and software watches DMA_BUSY. Here the
//   core stops between instructions until the transfer is done, so that
//   what a program sees does not depend on how long RDRAM takes — which
//   is what the executor it is held to does, where a DMA is instant.
//   DMA_BUSY is real, for the processor to wait on. There is no second,
//   queued transfer: DMA_FULL never rises, and a write of a DMA register
//   by the processor while one is running waits for it to end.
//
//   Any of the part's timing: the pipeline, the three-cycle latency a
//   test ROM notes between a multiply and the accumulator, the one
//   instruction a cycle. Single step is the documented intent — one
//   instruction each time HALT is cleared — without the faults the part
//   is said to have there. Nothing arbitrates the memories as the part
//   does (it does not: the processor wins and the RSP's access is lost);
//   here the processor waits.
module n64_rsp (
    input  wire        clk,
    input  wire        rst_n,

    // The register port: 0400_0000 to 040F_FFFF.
    input  wire        reg_req,
    input  wire        reg_we,
    input  wire [19:2] reg_addr,
    input  wire [31:0] reg_wdata,
    output wire        reg_ready,
    output wire [31:0] reg_rdata,
    output wire        irq,

    // The RDP's command registers, COP0 8 to 15.
    output wire        dp_req,
    output wire        dp_we,
    output wire [2:0]  dp_addr,
    output wire [31:0] dp_wdata,
    input  wire        dp_ready,
    input  wire [31:0] dp_rdata,

    // RDRAM, for SP DMA: the console's RDRAM port.
    output wire        cmd_valid,
    input  wire        cmd_ready,
    output wire        cmd_we,
    output wire [21:0] cmd_addr,
    output wire [3:0]  cmd_len,
    output wire        wr_valid,
    input  wire        wr_ready,
    output wire [17:0] wr_data,
    output wire [1:0]  wr_be,
    input  wire        rd_valid,
    input  wire [17:0] rd_data,
    input  wire        rd_last,

    // The instruction completing on the next edge.
    output wire        dbg_step,
    output wire [11:0] dbg_pc,
    output wire [4:0]  dbg_reg,
    output wire [31:0] dbg_data
);
    localparam [3:0] S_IDLE = 4'd0;
    localparam [3:0] S_EXEC = 4'd1;
    localparam [3:0] S_MEM  = 4'd2;
    localparam [3:0] S_MEMW = 4'd3;
    localparam [3:0] S_VEC  = 4'd4;
    localparam [3:0] S_RCP0 = 4'd5;
    localparam [3:0] S_RCP1 = 4'd6;
    localparam [3:0] S_RCP2 = 4'd7;
    localparam [3:0] S_DP   = 4'd8;

    // -----------------------------------------------------------------
    // State.
    // -----------------------------------------------------------------
    reg [3:0]  state;
    reg [11:2] pc;          // the instruction in flight
    reg [11:2] npc;         // the one after it
    reg [31:0] ir_r;
    reg [11:0] m_a;         // a load or store's address
    reg [4:0]  m_i;         // the byte it has reached
    reg [31:0] ld_acc;      // a scalar load, a byte at a time

    // The SP's registers.
    reg        halted;
    reg        broke;
    reg        sstep;
    reg        intbreak;
    reg [7:0]  sig;
    reg        intr;
    reg        sema;
    reg [12:3] dma_mem;     // SP_DMA_SPADDR 12:3
    reg [23:3] dma_ram;     // SP_DMA_RAMADDR 23:3
    reg        dma_busy;    // a transfer is asked for or under way
    reg        dma_seen;    // one has finished: the lengths read FF8
    reg        dma_out;     // it is towards RDRAM
    reg [3:0]  dma_st;
    reg        dma_half;    // which word of the eight bytes
    reg [1:0]  dma_beat;
    reg [9:0]  dma_row;     // eight-byte units in a row
    reg [9:0]  dma_left;    // ... left in this one
    reg [7:0]  dma_cnt;     // rows after this one
    reg [8:0]  dma_skip;    // units between rows
    reg [63:0] dma_buf;

    // The vector unit.
    reg [383:0] acc;        // 48 bits a lane, lane 0 lowest
    reg [15:0]  vco;
    reg [15:0]  vcc;
    reg [7:0]   vce;
    reg [127:0] vs_r;
    reg [127:0] vt_r;       // after the broadcast
    reg [15:0]  rc_lane;    // a reciprocal's own source lane
    reg [15:0]  div_in;
    reg [15:0]  div_out;
    reg         div_dp;
    reg [31:0]  rc_data;
    reg         rc_mask;
    reg         rc_min;
    reg         rc_zero;
    reg [4:0]   rc_amt;

    // -----------------------------------------------------------------
    // The memories. IMEM is words; DMEM is four memories of bytes, since
    // the RSP reaches it a byte at a time and the processor a word.
    // -----------------------------------------------------------------
    reg  [31:0] imem [0:1023];
    reg  [7:0]  dmem0 [0:1023];     // the byte at the lowest address
    reg  [7:0]  dmem1 [0:1023];
    reg  [7:0]  dmem2 [0:1023];
    reg  [7:0]  dmem3 [0:1023];
    reg  [31:0] im_q;
    reg  [31:0] dm_q;
    wire [9:0]  im_addr;
    wire        im_we;
    wire [31:0] im_wd;
    wire [9:0]  dm_addr;
    wire [3:0]  dm_we;              // bit 3 is the lowest address
    wire [31:0] dm_wd;

    always @(posedge clk) begin
        if (im_we) imem[im_addr] <= im_wd;
        im_q <= imem[im_addr];
    end
    always @(posedge clk) begin
        if (dm_we[3]) dmem0[dm_addr] <= dm_wd[31:24];
        if (dm_we[2]) dmem1[dm_addr] <= dm_wd[23:16];
        if (dm_we[1]) dmem2[dm_addr] <= dm_wd[15:8];
        if (dm_we[0]) dmem3[dm_addr] <= dm_wd[7:0];
        dm_q <= {dmem0[dm_addr], dmem1[dm_addr], dmem2[dm_addr], dmem3[dm_addr]};
    end

    // -----------------------------------------------------------------
    // Decode.
    // -----------------------------------------------------------------
    wire        in_exec = (state == S_EXEC);
    wire [31:0] ir   = in_exec ? im_q : ir_r;
    wire [5:0]  op   = ir[31:26];
    wire [4:0]  rs   = ir[25:21];
    wire [4:0]  rt   = ir[20:16];
    wire [4:0]  rd   = ir[15:11];
    wire [4:0]  sa   = ir[10:6];
    wire [5:0]  fn   = ir[5:0];
    wire [15:0] imm  = ir[15:0];
    wire [31:0] simm = {{16{imm[15]}}, imm};
    wire [3:0]  ve   = ir[24:21];       // a vector instruction's element
    wire [3:0]  me   = ir[10:7];        // a move's or a load's

    reg  [31:0] regs [0:31];
    wire        rf_we;
    wire [4:0]  rf_wa;
    wire [31:0] rf_wd;
    always @(posedge clk) begin
        if (rf_we) regs[rf_wa] <= rf_wd;
    end
    wire [31:0] a = (rs == 5'd0) ? 32'd0 : regs[rs];
    wire [31:0] b = (rt == 5'd0) ? 32'd0 : regs[rt];

    // The vector registers: port A is always the register bits 15:11
    // name, port B the one bits 20:16 name or the one a load or store has
    // reached.
    wire [127:0] qa;
    wire [127:0] qb;
    wire [4:0]   sq_reg;
    wire [4:0]   vw_addr;
    wire [7:0]   vw_we;
    wire [127:0] vw_data;
    n64_rsp_vreg u_vreg (
        .clk (clk),
        .ra  (rd),
        .qa  (qa),
        .rb  (in_exec ? rt : sq_reg),
        .qb  (qb),
        .wa  (vw_addr),
        .we  (vw_we),
        .wd  (vw_data)
    );

    // Byte `j` of a register, byte 0 the highest: a multiplexer, sixteen
    // ways. (Written as a shift it was a 128-bit shifter each time, and
    // the dozen of them were a quarter of this design.)
    function [7:0] vbyte;
        input [127:0] v;
        input [3:0]   j;
        begin
            case (j)
                4'd0:    vbyte = v[127:120];
                4'd1:    vbyte = v[119:112];
                4'd2:    vbyte = v[111:104];
                4'd3:    vbyte = v[103:96];
                4'd4:    vbyte = v[95:88];
                4'd5:    vbyte = v[87:80];
                4'd6:    vbyte = v[79:72];
                4'd7:    vbyte = v[71:64];
                4'd8:    vbyte = v[63:56];
                4'd9:    vbyte = v[55:48];
                4'd10:   vbyte = v[47:40];
                4'd11:   vbyte = v[39:32];
                4'd12:   vbyte = v[31:24];
                4'd13:   vbyte = v[23:16];
                4'd14:   vbyte = v[15:8];
                default: vbyte = v[7:0];
            endcase
        end
    endfunction
    // Lane `j`.
    function [15:0] vlane;
        input [127:0] v;
        input [2:0]   j;
        begin
            case (j)
                3'd0:    vlane = v[127:112];
                3'd1:    vlane = v[111:96];
                3'd2:    vlane = v[95:80];
                3'd3:    vlane = v[79:64];
                3'd4:    vlane = v[63:48];
                3'd5:    vlane = v[47:32];
                3'd6:    vlane = v[31:16];
                default: vlane = v[15:0];
            endcase
        end
    endfunction

    // -----------------------------------------------------------------
    // The scalar core.
    // -----------------------------------------------------------------
    wire [31:0] sum   = a + (op == 6'd0 ? b : simm);
    wire [31:0] dif   = a - b;
    wire        lt_r  = (a[31] != b[31]) ? a[31] : (a < b);
    wire        lt_i  = (a[31] != simm[31]) ? a[31] : (a < simm);
    wire [4:0]  shamt = fn[2] ? a[4:0] : sa;
    wire [32:0] shr_in = {fn[0] & b[31], b};
    wire [32:0] shr   = $signed(shr_in) >>> shamt;
    wire        a_zero = (a == 32'd0);

    reg  [2:0]  v_scale;
    always @(*) begin
        case (ir[15:11])
            5'd0:             v_scale = 3'd0;
            5'd1:             v_scale = 3'd1;
            5'd2:             v_scale = 3'd2;
            5'd3, 5'd6, 5'd7: v_scale = 3'd3;
            default:          v_scale = 3'd4;
        endcase
    end
    wire [11:0] v_off  = {{5{ir[6]}}, ir[6:0]} << v_scale;
    wire [11:0] m_a_n  = (op == 6'd50 || op == 6'd58) ? (a[11:0] + v_off) : sum[11:0];

    wire [11:2] npc4  = npc + 10'd1;
    wire [11:2] rel   = npc + imm[9:0];
    wire [31:0] link  = {20'd0, npc4, 2'b00};

    // What an instruction that ends in EXEC writes and where it goes.
    reg [4:0]  x_dest;
    reg [31:0] x_val;
    reg        x_taken;
    reg [11:2] x_target;
    reg        x_mem;       // a load or store
    reg        x_vec;       // a vector computation
    reg        x_rcp;       // ... a reciprocal
    reg        x_dp;        // a move to or from the RDP's registers
    reg        x_break;
    reg        x_c0rd;      // MFC0 of an SP register
    reg        x_c0wr;      // MTC0 of one
    reg        x_mtc2;
    reg        x_ctc2;

    wire [31:0] sp_rd;
    wire [15:0] mfc2_v = {vbyte(qa, me), vbyte(qa, me + 4'd1)};

    always @(*) begin
        x_dest   = 5'd0;
        x_val    = 32'd0;
        x_taken  = 1'b0;
        x_target = rel;
        x_mem    = 1'b0;
        x_vec    = 1'b0;
        x_rcp    = 1'b0;
        x_dp     = 1'b0;
        x_break  = 1'b0;
        x_c0rd   = 1'b0;
        x_c0wr   = 1'b0;
        x_mtc2   = 1'b0;
        x_ctc2   = 1'b0;
        case (op)
            6'd0: begin
                case (fn)
                    6'd0, 6'd4: begin x_dest = rd; x_val = b << shamt; end
                    6'd2, 6'd3, 6'd6, 6'd7: begin x_dest = rd; x_val = shr[31:0]; end
                    6'd8: begin x_taken = 1'b1; x_target = a[11:2]; end
                    6'd9: begin
                        x_taken = 1'b1; x_target = a[11:2];
                        x_dest = rd; x_val = link;
                    end
                    6'd13: x_break = 1'b1;
                    6'd32, 6'd33: begin x_dest = rd; x_val = sum; end
                    6'd34, 6'd35: begin x_dest = rd; x_val = dif; end
                    6'd36: begin x_dest = rd; x_val = a & b; end
                    6'd37: begin x_dest = rd; x_val = a | b; end
                    6'd38: begin x_dest = rd; x_val = a ^ b; end
                    6'd39: begin x_dest = rd; x_val = ~(a | b); end
                    6'd42: begin x_dest = rd; x_val = {31'd0, lt_r}; end
                    6'd43: begin x_dest = rd; x_val = {31'd0, a < b}; end
                    default: ;
                endcase
            end
            6'd1: begin
                x_taken = rt[0] ? ~a[31] : a[31];
                if (rt[4:1] == 4'b1000) begin x_dest = 5'd31; x_val = link; end
            end
            6'd2: begin x_taken = 1'b1; x_target = ir[9:0]; end
            6'd3: begin
                x_taken = 1'b1; x_target = ir[9:0];
                x_dest = 5'd31; x_val = link;
            end
            6'd4: x_taken = (a == b);
            6'd5: x_taken = (a != b);
            6'd6: x_taken = a[31] | a_zero;
            6'd7: x_taken = ~(a[31] | a_zero);
            6'd8, 6'd9: begin x_dest = rt; x_val = sum; end
            6'd10: begin x_dest = rt; x_val = {31'd0, lt_i}; end
            6'd11: begin x_dest = rt; x_val = {31'd0, a < simm}; end
            6'd12: begin x_dest = rt; x_val = a & {16'd0, imm}; end
            6'd13: begin x_dest = rt; x_val = a | {16'd0, imm}; end
            6'd14: begin x_dest = rt; x_val = a ^ {16'd0, imm}; end
            6'd15: begin x_dest = rt; x_val = {imm, 16'd0}; end
            6'd16: begin
                if (rs == 5'd0) begin
                    if (rd[3]) x_dp = 1'b1;
                    else begin x_c0rd = 1'b1; x_dest = rt; x_val = sp_rd; end
                end else if (rs == 5'd4) begin
                    if (rd[3]) x_dp = 1'b1;
                    else       x_c0wr = 1'b1;
                end
            end
            6'd18: begin
                if (rs[4]) begin
                    if (fn == 6'd48 || fn == 6'd49 || fn == 6'd52 || fn == 6'd53)
                        x_rcp = 1'b1;
                    else if (fn != 6'd55 && fn != 6'd63)
                        x_vec = 1'b1;
                end else begin
                    case (rs)
                        5'd0: begin
                            x_dest = rt; x_val = {{16{mfc2_v[15]}}, mfc2_v};
                        end
                        5'd2: begin
                            x_dest = rt;
                            case (rd[1:0])
                                2'd0:    x_val = {{16{vco[15]}}, vco};
                                2'd1:    x_val = {{16{vcc[15]}}, vcc};
                                default: x_val = {24'd0, vce};
                            endcase
                        end
                        5'd4: x_mtc2 = 1'b1;
                        5'd6: x_ctc2 = 1'b1;
                        default: ;
                    endcase
                end
            end
            6'd32, 6'd33, 6'd35, 6'd36, 6'd37, 6'd39,
            6'd40, 6'd41, 6'd43, 6'd50, 6'd58: x_mem = 1'b1;
            default: ;
        endcase
    end

    // -----------------------------------------------------------------
    // Loads and stores: which byte of memory and which byte of which
    // register step `m_i` is, for each of the kinds.
    // -----------------------------------------------------------------
    wire        m_vec   = (op == 6'd50) | (op == 6'd58);
    wire        m_store = (op == 6'd40) | (op == 6'd41) | (op == 6'd43) | (op == 6'd58);
    wire [4:0]  mk      = ir[15:11];
    wire [3:0]  mi      = m_i[3:0];
    wire [3:0]  a15     = m_a[3:0];
    wire [3:0]  a7      = {1'b0, m_a[2:0]};
    wire [11:0] base8   = {m_a[11:3], 3'b000};
    wire [11:0] base16  = {m_a[11:4], 4'b0000};
    wire [4:0]  room    = 5'd16 - {1'b0, me};        // bytes left in the register

    reg  [4:0]  m_n;
    always @(*) begin
        m_n = 5'd0;
        if (~m_vec) begin
            case (op)
                6'd32, 6'd36, 6'd40: m_n = 5'd1;
                6'd33, 6'd37, 6'd41: m_n = 5'd2;
                default:             m_n = 5'd4;
            endcase
        end else if (~m_store) begin
            case (mk)
                5'd0: m_n = 5'd1;
                5'd1: m_n = (room < 5'd2) ? room : 5'd2;
                5'd2: m_n = (room < 5'd4) ? room : 5'd4;
                5'd3: m_n = (room < 5'd8) ? room : 5'd8;
                5'd4: m_n = (5'd16 - {1'b0, a15} < room) ? 5'd16 - {1'b0, a15} : room;
                5'd5: m_n = (a15 > me) ? {1'b0, a15 - me} : 5'd0;
                5'd6, 5'd7, 5'd8: m_n = 5'd8;
                5'd9: m_n = (room < 5'd8) ? room : 5'd8;
                5'd11: m_n = 5'd16;
                default: m_n = 5'd0;
            endcase
        end else begin
            case (mk)
                5'd0: m_n = 5'd1;
                5'd1: m_n = 5'd2;
                5'd2: m_n = 5'd4;
                5'd3: m_n = 5'd8;
                5'd4: m_n = 5'd16 - {1'b0, a15};
                5'd5: m_n = {1'b0, a15};
                5'd6, 5'd7, 5'd8: m_n = 5'd8;
                5'd9: m_n = 5'd4;
                5'd10, 5'd11: m_n = 5'd16;
                default: m_n = 5'd0;
            endcase
        end
    end

    // LFV's lane for byte `me + mi`, and SFV's four lanes by element.
    wire [3:0] fv_b  = me + mi;
    wire [3:0] fv_o  = {fv_b[2:1], 2'b00} + {fv_b[3], 3'b000};
    reg  [2:0] sf_lane;
    reg        sf_ok;
    always @(*) begin
        sf_ok = 1'b1;
        case (me)
            4'd0, 4'd15: sf_lane = {1'b0, mi[1:0]};
            4'd1:  sf_lane = {1'b1, ~mi[1], mi[0]};                 // 6 7 4 5
            4'd4:  sf_lane = {1'b0, mi[1:0] + 2'd1};                // 1 2 3 0
            4'd5:  sf_lane = {1'b1, mi[1:0] + 2'd3};                // 7 4 5 6
            4'd8:  sf_lane = {1'b1, mi[1:0]};                       // 4 5 6 7
            4'd11: sf_lane = {1'b0, mi[1:0] + 2'd3};                // 3 0 1 2
            4'd12: sf_lane = {1'b1, mi[1:0] + 2'd1};                // 5 6 7 4
            default: begin sf_lane = 3'd0; sf_ok = 1'b0; end
        endcase
    end

    localparam [1:0] W_BYTE = 2'd0;     // one byte of a lane
    localparam [1:0] W_HI8  = 2'd1;     // the lane is the byte, shifted by 8
    localparam [1:0] W_HI7  = 2'd2;     // ... by 7
    localparam [1:0] W_FV   = 2'd3;     // a byte of the byte shifted by 7

    // Where the step is: this half does not look at any register's
    // contents, since it chooses which register is read.
    reg [11:0] sq_addr;
    reg [4:0]  sq_reg_r;
    reg [3:0]  sq_rb;       // the register byte
    reg [2:0]  sq_lane;
    reg [1:0]  sq_mode;
    wire [3:0] e_even  = {me[3:1], 1'b0};
    always @(*) begin
        sq_addr  = m_a + {7'd0, m_i};
        sq_reg_r = rt;
        sq_rb    = me + mi;
        sq_mode  = W_BYTE;
        if (m_vec & ~m_store) begin
            case (mk)
                5'd5: begin                                     // LRV
                    sq_addr = base16 + {8'd0, mi};
                    sq_rb   = me + mi - a15;
                end
                5'd6, 5'd7: begin                               // LPV, LUV
                    sq_addr = base8 + {8'd0, a7 - me + mi};
                    sq_mode = (mk == 5'd6) ? W_HI8 : W_HI7;
                end
                5'd8: begin                                     // LHV
                    sq_addr = base8 + {8'd0, a7 - me + {mi[2:0], 1'b0}};
                    sq_mode = W_HI7;
                end
                5'd9: begin                                     // LFV
                    sq_addr = base8 + {8'd0, a7 - me + fv_o};
                    sq_mode = W_FV;
                end
                5'd11: begin                                    // LTV
                    sq_addr  = base8 + {8'd0, me + {m_a[3], 3'b000} + mi};
                    sq_reg_r = {rt[4:3], me[3:1] + mi[3:1]};
                    sq_rb    = mi;
                end
                default: ;
            endcase
        end else if (m_vec) begin
            case (mk)
                5'd5: begin                                     // SRV
                    sq_addr = base16 + {8'd0, mi};
                    sq_rb   = me + mi - a15;
                end
                5'd8:  sq_addr = base8 + {8'd0, a7 + {mi[2:0], 1'b0}};      // SHV
                5'd9:  sq_addr = base8 + {8'd0, a7 + {mi[1:0], 2'b00}};     // SFV
                5'd10: sq_addr = base8 + {8'd0, a7 + mi};                   // SWV
                5'd11: begin                                    // STV
                    sq_addr  = base8 + {8'd0, a7 - e_even + mi};
                    sq_reg_r = {rt[4:3], mi[3:1]};
                    sq_rb    = mi - e_even;
                end
                default: ;
            endcase
        end
        // A packed load writes whole lanes, one a step.
        sq_lane = (sq_mode == W_HI8 || sq_mode == W_HI7) ? mi[2:0] : sq_rb[3:1];
    end

    // What a store writes at this step, out of the register just chosen.
    reg  [7:0]  sq_sval;
    wire [3:0]  spu_i  = me + mi;
    wire [15:0] spu_l  = vlane(qb, spu_i[2:0]);
    wire [3:0]  shv_b  = me + {mi[2:0], 1'b0};
    wire [7:0]  shv_b0 = vbyte(qb, shv_b);
    wire [7:0]  shv_b1 = vbyte(qb, shv_b + 4'd1);
    wire [15:0] sf_l   = vlane(qb, sf_lane);
    wire [7:0]  st_b   = vbyte(qb, sq_rb);
    always @(*) begin
        if (~m_vec) begin
            case (op)
                6'd40:   sq_sval = b[7:0];
                6'd41:   sq_sval = mi[0] ? b[7:0] : b[15:8];
                default: sq_sval = (mi[1:0] == 2'd0) ? b[31:24] : (mi[1:0] == 2'd1) ? b[23:16]
                                 : (mi[1:0] == 2'd2) ? b[15:8]  : b[7:0];
            endcase
        end else begin
            case (mk)
                // SPV, SUV: by 8 bits in one half of the register and by
                // 7 in the other.
                5'd6, 5'd7: sq_sval = (spu_i[3] == (mk == 5'd7)) ? spu_l[15:8] : spu_l[14:7];
                5'd8:    sq_sval = {shv_b0[6:0], shv_b1[7]};                // SHV
                5'd9:    sq_sval = sf_ok ? sf_l[14:7] : 8'd0;               // SFV
                default: sq_sval = st_b;
            endcase
        end
    end
    assign sq_reg = sq_reg_r;

    // The byte a load read, and the lane it makes of the lane that was.
    reg  [1:0]  m_lo;
    wire [7:0]  ld_b = (m_lo == 2'd0) ? dm_q[31:24] : (m_lo == 2'd1) ? dm_q[23:16]
                     : (m_lo == 2'd2) ? dm_q[15:8]  : dm_q[7:0];
    wire [15:0] ld_old = vlane(qb, sq_lane);
    reg  [15:0] ld_new;
    always @(*) begin
        case (sq_mode)
            W_HI8:   ld_new = {ld_b, 8'd0};
            W_HI7:   ld_new = {1'b0, ld_b, 7'd0};
            W_FV:    ld_new = sq_rb[0] ? {ld_old[15:8], ld_b[0], 7'd0}
                                       : {1'b0, ld_b[7:1], ld_old[7:0]};
            default: ld_new = sq_rb[0] ? {ld_old[15:8], ld_b} : {ld_b, ld_old[7:0]};
        endcase
    end

    wire in_mem   = (state == S_MEM);
    wire in_memw  = (state == S_MEMW);
    wire m_done   = in_mem & (m_i == m_n);
    wire m_rd     = in_mem & ~m_done & ~m_store;
    wire m_wr     = in_mem & ~m_done & m_store;

    // A scalar load's value, once all of it is in.
    wire [31:0] ld_val = (op == 6'd32) ? {{24{ld_acc[7]}}, ld_acc[7:0]}
                       : (op == 6'd36) ? {24'd0, ld_acc[7:0]}
                       : (op == 6'd33) ? {{16{ld_acc[15]}}, ld_acc[15:0]}
                       : (op == 6'd37) ? {16'd0, ld_acc[15:0]}
                       :                 ld_acc;

    // -----------------------------------------------------------------
    // The vector unit.
    // -----------------------------------------------------------------
    // The broadcast: which lane of `vt` each lane reads.
    function [2:0] bc_lane;
        input [3:0] e;
        input [2:0] i;
        begin
            if (e[3])            bc_lane = e[2:0];
            else if (e[2])       bc_lane = {i[2], e[1:0]};
            else if (e[1])       bc_lane = {i[2:1], e[0]};
            else                 bc_lane = i;
        end
    endfunction

    wire [15:0] rc_pick = vlane(qb, ve[2:0]);
    wire in_vec  = (state == S_VEC);
    wire in_rcp2 = (state == S_RCP2);
    wire vec_fin = in_vec | in_rcp2;
    wire [5:0] vfn = ir_r[5:0];
    wire [3:0] vee = ir_r[24:21];
    wire [2:0] vde = ir_r[13:11];
    // What sign the multiply gives each operand.
    wire mul_sa = (fn[2:0] != 3'd4) & (fn[2:0] != 3'd6);
    wire mul_sb = (fn[2:0] != 3'd4) & (fn[2:0] != 3'd5);

    wire [127:0] bc_vt;
    wire [127:0] v_res;
    wire [7:0]   v_res_we;
    wire [7:0]   v_c, v_ne, v_cl, v_ch, v_ce;
    wire [383:0] v_acc;

    genvar g;
    generate
        for (g = 0; g < 8; g = g + 1) begin : g_v
            wire [15:0] x_vs = qa[127 - 16 * g -: 16];
            wire [15:0] x_vt = vlane(qb, bc_lane(ve, g));
            assign bc_vt[127 - 16 * g -: 16] = x_vt;
            wire signed [16:0] ma = {mul_sa & x_vs[15], x_vs};
            wire signed [16:0] mb = {mul_sb & x_vt[15], x_vt};
            wire signed [33:0] pp = ma * mb;
            reg  [33:0] p_r;
            always @(posedge clk) begin
                if (in_exec) p_r <= pp;
            end
            n64_rsp_lane u_lane (
                .func   (vfn),
                .e      (vee),
                .vs_odd (ir_r[11]),
                .vs     (vs_r[127 - 16 * g -: 16]),
                .vt     (vt_r[127 - 16 * g -: 16]),
                .p      (p_r),
                .acc    (acc[48 * g +: 48]),
                .c      (vco[g]),
                .ne     (vco[8 + g]),
                .cl     (vcc[g]),
                .ch     (vcc[8 + g]),
                .ce     (vce[g]),
                .res    (v_res[127 - 16 * g -: 16]),
                .res_we (v_res_we[g]),
                .acc_n  (v_acc[48 * g +: 48]),
                .c_n    (v_c[g]),
                .ne_n   (v_ne[g]),
                .cl_n   (v_cl[g]),
                .ch_n   (v_ch[g]),
                .ce_n   (v_ce[g])
            );
        end
    endgenerate

    // The reciprocals. RCP0: the magnitude of the input, 16 bits or, after
    // a VRCPH, 32.
    wire        rc_long = vfn[0] & div_dp;
    wire [31:0] rc_in   = rc_long ? {div_in, rc_lane} : {{16{rc_lane[15]}}, rc_lane};
    wire        rc_gt   = ~rc_in[31] | ((&rc_in[30:15]) & (|rc_in[14:0]));
    wire [31:0] rc_abs  = rc_gt ? (rc_in[31] ? (~rc_in + 32'd1) : rc_in) : ~rc_in;
    // RCP1: the leading one to bit 31, and nine bits under it to the
    // table; the square root's table is also split by the shift's parity.
    wire [31:0] n4 = (rc_data[31:16] == 16'd0) ? {rc_data[15:0], 16'd0} : rc_data;
    wire [31:0] n3 = (n4[31:24] == 8'd0) ? {n4[23:0], 8'd0} : n4;
    wire [31:0] n2 = (n3[31:28] == 4'd0) ? {n3[27:0], 4'd0} : n3;
    wire [31:0] n1 = (n2[31:30] == 2'd0) ? {n2[29:0], 2'd0} : n2;
    wire [31:0] n0 = (n1[31] == 1'b0)    ? {n1[30:0], 1'b0} : n1;
    wire [4:0]  rc_sh = {(rc_data[31:16] == 16'd0), (n4[31:24] == 8'd0),
                         (n3[31:28] == 4'd0), (n2[31:30] == 2'd0), (n1[31] == 1'b0)};
    wire        rc_sqrt = vfn[2];
    wire [9:0]  rom_addr = rc_sqrt ? {1'b1, n0[30:23], rc_sh[0]} : {1'b0, n0[30:22]};
    wire [4:0]  rc_left  = 5'd31 - rc_sh;
    wire [15:0] rom_q;
    n64_rsp_rom u_rom (.clk(clk), .addr(rom_addr), .q(rom_q));
    // RCP2: the entry with its leading one, shifted into place.
    wire [30:0] rc_val = {1'b1, rom_q, 14'd0} >> rc_amt;
    wire [31:0] rc_res = rc_zero ? 32'h7FFF_FFFF
                       : rc_min  ? 32'hFFFF_0000
                       :           {1'b0, rc_val} ^ {32{rc_mask}};

    // The single-lane instructions' one result.
    wire        v_single = (vfn[5:3] == 3'b110) & (vfn[2:0] != 3'd7);
    wire        v_high   = (vfn == 6'd50) | (vfn == 6'd54);
    wire [15:0] sl_res   = (vfn == 6'd51) ? vlane(vt_r, vde)
                         : v_high         ? div_out
                         :                  rc_res[15:0];

    // MTC2: two bytes at `me`, the second not past the register's end.
    wire [15:0] mt_lane0 = vlane(qa, me[3:1]);
    wire [15:0] mt_lane1 = vlane(qa, me[3:1] + 3'd1);
    wire [15:0] mt_new0  = me[0] ? {mt_lane0[15:8], b[15:8]} : b[15:0];
    wire [15:0] mt_new1  = {b[7:0], mt_lane1[7:0]};
    wire [7:0]  mt_we0   = 8'h01 << me[3:1];
    wire [7:0]  mt_we1   = (me[0] & (me != 4'd15)) ? (8'h02 << me[3:1]) : 8'h00;

    // -----------------------------------------------------------------
    // Where each kind of instruction ends.
    // -----------------------------------------------------------------
    wire x_done   = in_exec & ~x_mem & ~x_vec & ~x_rcp & ~x_dp;
    wire dp_done  = (state == S_DP) & dp_ready;
    wire commit   = x_done | m_done | vec_fin | dp_done;

    wire ld_gpr   = m_done & ~m_vec & ~m_store;
    wire dp_gpr   = dp_done & (ir_r[25:21] == 5'd0);
    wire [4:0]  c_dest = x_done ? x_dest : (ld_gpr | dp_gpr) ? rt : 5'd0;
    wire [31:0] c_val  = x_done ? x_val : ld_gpr ? ld_val : dp_rdata;
    assign rf_we = commit & (c_dest != 5'd0);
    assign rf_wa = c_dest;
    assign rf_wd = c_val;

    assign dbg_step = commit;
    assign dbg_pc   = {pc, 2'b00};
    assign dbg_reg  = rf_we ? rf_wa : 5'd0;
    assign dbg_data = rf_we ? rf_wd : 32'd0;

    assign dp_req   = (state == S_DP);
    assign dp_we    = (ir_r[25:21] == 5'd4);
    assign dp_addr  = ir_r[13:11];
    assign dp_wdata = b;

    // Sixteen bits of ones for each lane MTC2's first byte is in.
    wire [127:0] mt_mask = {{16{mt_we0[0]}}, {16{mt_we0[1]}}, {16{mt_we0[2]}}, {16{mt_we0[3]}},
                            {16{mt_we0[4]}}, {16{mt_we0[5]}}, {16{mt_we0[6]}}, {16{mt_we0[7]}}};

    // The vector registers' one write port.
    wire ld_vec  = in_memw & m_vec;
    wire mtc2    = x_done & x_mtc2;
    assign vw_addr = ld_vec ? sq_reg : mtc2 ? rd : ir_r[10:6];
    assign vw_we   = ld_vec   ? (8'h01 << sq_lane)
                   : mtc2     ? (mt_we0 | mt_we1)
                   : ~vec_fin ? 8'h00
                   : v_single ? (8'h01 << vde)
                   :            v_res_we;
    assign vw_data = ld_vec   ? {8{ld_new}}
                   : mtc2     ? (({8{mt_new0}} & mt_mask) | ({8{mt_new1}} & ~mt_mask))
                   : v_single ? {8{sl_res}}
                   :            v_res;

    // -----------------------------------------------------------------
    // The SP's registers, as the RSP and the processor both reach them.
    // -----------------------------------------------------------------
    wire [31:0] status = {17'd0, sig, intbreak, sstep, 2'b00, dma_busy, broke, halted};
    function [31:0] sp_read;
        input [2:0]  r;
        input [31:0] st;
        input [12:3] m;
        input [23:3] d;
        input        s;
        input        seen;
        begin
            case (r)
                3'd0:    sp_read = {19'd0, m, 3'b000};
                3'd1:    sp_read = {8'd0, d, 3'b000};
                // What the lengths read once a transfer has run.
                3'd2, 3'd3: sp_read = seen ? 32'h0000_0FF8 : 32'd0;
                3'd4:    sp_read = st;
                3'd6:    sp_read = {31'd0, st[2]};
                3'd7:    sp_read = {31'd0, s};
                default: sp_read = 32'd0;
            endcase
        end
    endfunction
    assign sp_rd = sp_read(rd[2:0], status, dma_mem, dma_ram, sema, dma_seen);

    // -----------------------------------------------------------------
    // SP DMA. Eight bytes at a time: fetched from RDRAM and put in the
    // memory as two words, or got from the memory and sent.
    // -----------------------------------------------------------------
    localparam [3:0] D_NEXT  = 4'd0;
    localparam [3:0] D_CMD   = 4'd1;
    localparam [3:0] D_RDATA = 4'd2;
    localparam [3:0] D_PUT   = 4'd3;
    localparam [3:0] D_GET0  = 4'd4;
    localparam [3:0] D_GET1  = 4'd5;
    localparam [3:0] D_GET2  = 4'd6;
    localparam [3:0] D_WDATA = 4'd7;
    localparam [3:0] D_ADV   = 4'd8;

    // It runs only while the core is between instructions, and the core
    // does not leave that while it is asked for.
    wire dma_act  = dma_busy & (state == S_IDLE);
    wire dma_far  = dma_ram[23];            // past 8 MiB
    wire dma_put  = dma_act & (dma_st == D_PUT);
    wire dma_mem_use = dma_act;
    wire [9:0]  dma_word = {dma_mem[11:3], dma_half};
    wire [31:0] dma_q    = dma_mem[12] ? im_q : dm_q;
    wire [31:0] dma_pd   = dma_half ? dma_buf[31:0] : dma_buf[63:32];
    wire        dma_last = (dma_left == 10'd1);

    assign cmd_valid = dma_act & (dma_st == D_CMD);
    assign cmd_we    = dma_out;
    assign cmd_addr  = {dma_ram[22:3], 2'b00};
    assign cmd_len   = 4'd3;
    assign wr_valid  = dma_act & (dma_st == D_WDATA);
    assign wr_data   = {2'b00, dma_buf[63:48]};
    assign wr_be     = 2'b11;

    // The processor's side. A memory is granted in a cycle the RSP leaves
    // it alone, a register in one in which the RSP is not decoding, and
    // the answer is the cycle after.
    reg        rp_busy;
    reg        rp_mem;
    reg        rp_imem;
    reg [31:0] rp_data;
    wire [3:0] rp_page  = reg_addr[19:16];
    wire       rp_ismem = (rp_page[3:2] == 2'b00);
    wire       rp_isim  = reg_addr[12];
    wire       rp_isreg = (rp_page == 4'd4);
    wire       rp_ispc  = (rp_page == 4'd8);
    wire       go       = ~halted & ~dma_busy;
    wire       im_rsp   = (state == S_IDLE) & go;
    wire       dm_rsp   = in_mem | in_memw;
    wire       rp_ask   = reg_req & ~rp_busy;
    wire       rp_dmareg = rp_isreg & reg_we & ~reg_addr[4];
    wire       rp_grant = rp_ask & (rp_ismem ? (~dma_busy & (rp_isim ? ~im_rsp : ~dm_rsp))
                                             : (~in_exec & ~(dma_busy & rp_dmareg)));
    wire       rp_sp_rd = rp_grant & rp_isreg & ~reg_we;
    wire       rp_sp_wr = rp_grant & rp_isreg & reg_we;
    assign reg_ready = rp_busy;
    assign reg_rdata = rp_mem ? (rp_imem ? im_q : dm_q) : rp_data;
    assign irq       = intr;

    assign im_addr = dma_mem_use ? dma_word : im_rsp ? pc : reg_addr[11:2];
    assign im_we   = (dma_put & dma_mem[12]) | (rp_grant & rp_ismem & rp_isim & reg_we);
    assign im_wd   = dma_put ? dma_pd : reg_wdata;
    assign dm_addr = dma_mem_use ? dma_word : dm_rsp ? sq_addr[11:2] : reg_addr[11:2];
    assign dm_we   = m_wr ? (4'b1000 >> sq_addr[1:0])
                   : ((dma_put & ~dma_mem[12])
                      | (rp_grant & rp_ismem & ~rp_isim & reg_we)) ? 4'b1111 : 4'b0000;
    assign dm_wd   = m_wr ? {4{sq_sval}} : dma_put ? dma_pd : reg_wdata;

    // One write of a register a cycle: the RSP's MTC0, or the processor's.
    wire        c0_wr  = x_done & x_c0wr;
    wire        sw_en  = c0_wr | rp_sp_wr;
    wire [2:0]  sw_reg = c0_wr ? rd[2:0] : reg_addr[4:2];
    wire [31:0] sw_v   = c0_wr ? b : reg_wdata;
    wire        st_wr  = sw_en & (sw_reg == 3'd4);
    // A pair of bits that are both set changes nothing.
    function pair;
        input cur;
        input clr;
        input set;
        begin
            pair = (clr & ~set) ? 1'b0 : (set & ~clr) ? 1'b1 : cur;
        end
    endfunction
    wire sstep_n = st_wr ? pair(sstep, sw_v[5], sw_v[6]) : sstep;

    wire sema_rd = (x_done & x_c0rd & (rd[2:0] == 3'd7))
                 | (rp_sp_rd & (reg_addr[4:2] == 3'd7));

    integer k;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state    <= S_IDLE;
            pc       <= 10'd0;
            npc      <= 10'd1;
            ir_r     <= 32'd0;
            m_a      <= 12'd0;
            m_i      <= 5'd0;
            m_lo     <= 2'd0;
            ld_acc   <= 32'd0;
            halted   <= 1'b1;
            broke    <= 1'b0;
            sstep    <= 1'b0;
            intbreak <= 1'b0;
            sig      <= 8'd0;
            intr     <= 1'b0;
            sema     <= 1'b0;
            dma_mem  <= 10'd0;
            dma_ram  <= 21'd0;
            dma_busy <= 1'b0;
            dma_seen <= 1'b0;
            dma_out  <= 1'b0;
            dma_st   <= D_NEXT;
            dma_half <= 1'b0;
            dma_beat <= 2'd0;
            dma_row  <= 10'd0;
            dma_left <= 10'd0;
            dma_cnt  <= 8'd0;
            dma_skip <= 9'd0;
            dma_buf  <= 64'd0;
            vco      <= 16'd0;
            vcc      <= 16'd0;
            vce      <= 8'd0;
            vs_r     <= 128'd0;
            vt_r     <= 128'd0;
            rc_lane  <= 16'd0;
            div_in   <= 16'd0;
            div_out  <= 16'd0;
            div_dp   <= 1'b0;
            rc_data  <= 32'd0;
            rc_mask  <= 1'b0;
            rc_min   <= 1'b0;
            rc_zero  <= 1'b0;
            rc_amt   <= 5'd0;
            rp_busy  <= 1'b0;
            rp_mem   <= 1'b0;
            rp_imem  <= 1'b0;
            rp_data  <= 32'd0;
            acc      <= 384'd0;
        end else begin
            // ---- the processor's port ----
            rp_busy <= rp_grant;
            if (rp_grant) begin
                rp_mem  <= rp_ismem;
                rp_imem <= rp_isim;
                rp_data <= rp_isreg ? sp_read(reg_addr[4:2], status, dma_mem, dma_ram, sema, dma_seen)
                         : rp_ispc  ? {20'd0, pc, 2'b00}
                         :            32'd0;
                if (rp_ispc & reg_we) begin
                    pc  <= reg_wdata[11:2];
                    npc <= reg_wdata[11:2] + 10'd1;
                end
            end

            // ---- the SP's registers ----
            if (sema_rd) sema <= 1'b1;
            if (sw_en) begin
                case (sw_reg)
                    3'd0: dma_mem <= sw_v[12:3];
                    3'd1: dma_ram <= sw_v[23:3];
                    3'd2, 3'd3: begin
                        dma_busy <= 1'b1;
                        dma_out  <= sw_reg[0];
                        dma_st   <= D_NEXT;
                        dma_half <= 1'b0;
                        dma_row  <= {1'b0, sw_v[11:3]} + 10'd1;
                        dma_left <= {1'b0, sw_v[11:3]} + 10'd1;
                        dma_cnt  <= sw_v[19:12];
                        dma_skip <= sw_v[31:23];
                    end
                    3'd4: begin
                        halted   <= pair(halted, sw_v[0], sw_v[1]);
                        if (sw_v[2]) broke <= 1'b0;
                        intr     <= pair(intr, sw_v[3], sw_v[4]);
                        sstep    <= sstep_n;
                        intbreak <= pair(intbreak, sw_v[7], sw_v[8]);
                        for (k = 0; k < 8; k = k + 1)
                            sig[k] <= pair(sig[k], sw_v[9 + 2 * k], sw_v[10 + 2 * k]);
                    end
                    3'd7: sema <= 1'b0;
                    default: ;
                endcase
            end

            // ---- the states ----
            case (state)
                S_IDLE: if (go) state <= S_EXEC;
                S_EXEC: begin
                    ir_r <= im_q;
                    m_a  <= m_a_n;
                    m_i  <= 5'd0;
                    vs_r <= qa;
                    vt_r <= bc_vt;
                    rc_lane <= rc_pick;
                    if (x_mem)      state <= S_MEM;
                    else if (x_rcp) state <= S_RCP0;
                    else if (x_vec) state <= S_VEC;
                    else if (x_dp)  state <= S_DP;
                end
                S_MEM: begin
                    if (m_rd) begin
                        m_lo  <= sq_addr[1:0];
                        state <= S_MEMW;
                    end else if (m_wr) begin
                        m_i <= m_i + 5'd1;
                    end
                end
                S_MEMW: begin
                    ld_acc <= {ld_acc[23:0], ld_b};
                    m_i    <= m_i + 5'd1;
                    state  <= S_MEM;
                end
                S_RCP0: begin
                    rc_data <= rc_abs;
                    rc_mask <= rc_in[31];
                    rc_min  <= (rc_in == 32'hFFFF_8000);
                    state   <= S_RCP1;
                end
                S_RCP1: begin
                    rc_zero <= (rc_data == 32'd0);
                    rc_amt  <= rc_sqrt ? {1'b0, rc_left[4:1]} : rc_left;
                    state   <= S_RCP2;
                end
                default: ;
            endcase

            // ---- SP DMA ----
            if (dma_act) begin
                case (dma_st)
                    D_NEXT: begin
                        dma_half <= 1'b0;
                        dma_beat <= 2'd0;
                        if (dma_out)       dma_st <= D_GET0;
                        else if (dma_far) begin
                            dma_buf <= 64'd0;
                            dma_st  <= D_PUT;
                        end else           dma_st <= D_CMD;
                    end
                    D_CMD: if (cmd_ready) dma_st <= dma_out ? D_WDATA : D_RDATA;
                    D_RDATA: if (rd_valid) begin
                        dma_buf  <= {dma_buf[47:0], rd_data[15:0]};
                        dma_beat <= dma_beat + 2'd1;
                        if (dma_beat == 2'd3) dma_st <= D_PUT;
                    end
                    // Two words into the memory, the address wrapping
                    // inside it.
                    D_PUT: begin
                        dma_half <= 1'b1;
                        if (dma_half) begin
                            dma_mem[11:3] <= dma_mem[11:3] + 9'd1;
                            dma_st <= D_ADV;
                        end
                    end
                    // Two words out of it: asked for, and each kept the
                    // cycle after.
                    D_GET0: begin
                        dma_half <= 1'b1;
                        dma_st   <= D_GET1;
                    end
                    D_GET1: begin
                        dma_buf[63:32] <= dma_q;
                        dma_st <= D_GET2;
                    end
                    D_GET2: begin
                        dma_buf[31:0] <= dma_q;
                        dma_mem[11:3] <= dma_mem[11:3] + 9'd1;
                        dma_st <= dma_far ? D_ADV : D_CMD;
                    end
                    D_WDATA: if (wr_ready) begin
                        dma_buf  <= {dma_buf[47:0], 16'd0};
                        dma_beat <= dma_beat + 2'd1;
                        if (dma_beat == 2'd3) dma_st <= D_ADV;
                    end
                    default: begin                          // D_ADV
                        dma_st <= D_NEXT;
                        if (~dma_last) begin
                            dma_ram  <= dma_ram + 21'd1;
                            dma_left <= dma_left - 10'd1;
                        end else begin
                            dma_ram  <= dma_ram + 21'd1 + {12'd0, dma_skip};
                            dma_left <= dma_row;
                            dma_cnt  <= dma_cnt - 8'd1;
                            if (dma_cnt == 8'd0) begin
                                dma_busy <= 1'b0;
                                dma_seen <= 1'b1;
                            end
                        end
                    end
                endcase
            end

            // ---- the vector unit's results ----
            if (vec_fin) begin
                acc <= v_acc;
                vco <= {v_ne, v_c};
                vcc <= {v_ch, v_cl};
                vce <= v_ce;
                if (v_single & v_high) begin
                    div_in <= rc_lane;
                    div_dp <= 1'b1;
                end else if (in_rcp2) begin
                    div_out <= rc_res[31:16];
                    div_dp  <= 1'b0;
                end
            end
            if (x_done & x_ctc2) begin
                case (rd[1:0])
                    2'd0:    vco <= b[15:0];
                    2'd1:    vcc <= b[15:0];
                    default: vce <= b[7:0];
                endcase
            end

            // ---- an instruction completes ----
            if (commit) begin
                state <= S_IDLE;
                pc    <= npc;
                npc   <= (x_done & x_taken) ? x_target : npc4;
                if (x_done & x_break) begin
                    halted <= 1'b1;
                    broke  <= 1'b1;
                    if (intbreak) intr <= 1'b1;
                end
                // Single step: halted again after one.
                if (sstep_n) halted <= 1'b1;
            end
        end
    end
endmodule
