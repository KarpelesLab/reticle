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
//   One instruction retires at a time. While the current instruction
//   runs the one after it is IMEM's output, and as it ends the one after
//   that is asked for, so that an instruction which ends in its first
//   cycle takes one clock:
//
//     IDLE    halted, waiting for a DMA, serving the processor, or the
//             cycle in which IMEM is asked for the first instruction
//             after any of those.
//     FETCH   that instruction arrives and the next is asked for: the one
//             clock more that every start from IDLE costs.
//     EXEC    decode. Everything scalar that is not a load or store ends
//             here, and so do the moves, BREAK and the COP0 moves to and
//             from the SP's registers and all stores except STV.
//     MEM     STV, or a second read when a load needs a window
//             across two lines. EXEC already read one aligned line.
//     MEMW    the load's bytes arrive and pass through a sixteen-byte
//             rotator, with a pattern of which bytes count.
//     VEC     the eight lanes together, from the operands and products
//             registered in EXEC. A following vector instruction may
//             read its own operands at the same time.
//     RCP0-2  a reciprocal or a reciprocal square root: the magnitude,
//             the normalising shift and the table, the result.
//     DP      waiting for the RDP's register port.
//
//   Most stores take 1 clock, STV takes 2, loads take 2 or 3, vector
//   operations take 1 or 2 and reciprocals take 4. tests/ip_n64_rsp.rs
//   counts them. The cases without DMA average 1.51 clocks, starts and
//   all. The part does each in one.
//
//   The register port is the console's (docs/n64.md 3.2), for the whole
//   megabyte at 0400_0000: DMEM and IMEM, repeating up to 0403_FFFF; the
//   eight SP registers at 0404_0000; SP_PC at 0408_0000. `reg_req` is
//   held until `reg_ready`. The port is registered both ways, so nothing
//   here is in a path with what drives it or what it drives. The
//   processor is served between instructions: its request stops the
//   core after the instruction in flight, the access is made in that
//   idle cycle and answered two cycles on, and the core goes on: three
//   clocks at the least from request to answer. Nothing is lost when
//   both reach for the same thing; which of them goes first is then a
//   matter of clocks and is not the part's.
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
//   of `cmd_ready`), eight to 32 bytes a command. An address past 8 MiB reads
//   as zeros and a write there goes nowhere, which the RSP sees to
//   itself since the port cannot name such an address. While one runs
//   the processor is still answered: SP_STATUS and the other registers
//   at once, with DMA_BUSY set; the two addresses it writes are kept for
//   afterwards; and a length it writes queues a second transfer and
//   sets DMA_FULL, as on the part.
//
//   `xbus_*` is DMEM for the RDP, eight bytes at a time, read in any
//   cycle in which neither the core, a DMA nor the processor has the
//   memory, and answered two cycles later out of a register. The core
//   runs on beside it.
//
// What it does not do
//   **Run while a DMA is in progress.** On the part the RSP goes on
//   executing beside its DMA and software watches DMA_BUSY. Here the
//   core stops between instructions until the transfer is done, so that
//   what a program sees does not depend on how long RDRAM takes — which
//   is what the executor it is held to does, where a DMA is instant.
//   DMA_BUSY is real, for the processor to wait on. A third transfer
//   asked for while one runs and one waits is not refused or lost: the
//   write waits. The two memories do not wait for a transfer to end:
//   the processor has them in any clock the transfer is not itself
//   reading or writing one, and sees them as they then are.
//
//   Any of the part's timing: the pipeline, the three-cycle latency a
//   test ROM notes between a multiply and the accumulator, the one
//   instruction a cycle. Single step is the documented intent — one
//   instruction each time HALT is cleared — without the faults the part
//   is said to have there. Nothing arbitrates the memories as the part
//   does (it does not: the processor wins and the RSP's access is lost);
//   here the processor waits.
module n64_rsp #(
    parameter SS_ENABLE = 0,
    // Use clocked snapshot reads for the large on-chip RAMs.
    parameter SS_SYNC = 0
) (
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

    // DMEM, eight bytes at a time, for the RDP when its command list is
    // there (DPC_STATUS's XBUS). `xbus_req` is held, with `xbus_addr`,
    // until the cycle `xbus_ready` is up, in which `xbus_data` is the
    // eight bytes at that address, the first of them highest.
    input  wire        xbus_req,
    input  wire [11:3] xbus_addr,
    output wire        xbus_ready,
    output wire [63:0] xbus_data,

    // The instruction completing on the next edge.
    output wire        dbg_step,
    output wire [11:0] dbg_pc,
    output wire [4:0]  dbg_reg,
    output wire [31:0] dbg_data,

    // Save-state. `ss_o` is every functional scalar flip-flop of the core
    // — the program counter, the SP registers, the DMA engine, the vector
    // unit's accumulator, flags and operand latches, the reciprocal
    // pipeline, the processor-port and XBUS latches, and the eight
    // registered products and memory read latches. The `SS_*` localparams
    // below give the order. To restore, drive `ss_i` with a value
    // read from `ss_o` and hold `ss_we` high: while it is high the core is
    // frozen at `ss_i` (its normal updates and its own writes of the four
    // memories are suppressed) so the four addressed memory ports can be
    // streamed back under it; the last `ss_we` edge leaves every scalar at
    // `ss_i`. Width is `SS_W` (1733). Everything here is parameter-gated:
    // with `SS_ENABLE` zero `ss_we` does nothing and the memory save
    // ports are compile-time dead, so the block RAMs keep inferring and a
    // consumer that leaves it off pays nothing.
    output wire [1732:0] ss_o,
    input  wire [1732:0] ss_i,
    input  wire          ss_we,

    // The four memories are block RAM and cannot ride `ss_o`; each has an
    // addressed save port that borrows its write port. IMEM and DMEM are
    // word-addressed exactly as the processor's register port sees them
    // (DMEM's sixteen byte lanes gathered into the 32-bit word index its
    // low two bits choose); the two register files by register number.
    // With SS_SYNC, IMEM and DMEM reads use one pause clock. Otherwise
    // every `ss_*_rd`/`ss_*_dout` is combinational, so a save is
    // one settle and no clock; every write lands on an `ss_*_we` edge.
    input  wire [9:0]    ss_imem_addr,
    input  wire          ss_imem_we,
    input  wire [31:0]   ss_imem_wd,
    output wire [31:0]   ss_imem_rd,
    input  wire [9:0]    ss_dmem_addr,
    input  wire          ss_dmem_we,
    input  wire [31:0]   ss_dmem_wd,
    output wire [31:0]   ss_dmem_rd,
    input  wire [4:0]    ss_regs_addr,
    input  wire          ss_regs_we,
    input  wire [31:0]   ss_regs_din,
    output wire [31:0]   ss_regs_dout,
    input  wire [4:0]    ss_vreg_addr,
    input  wire          ss_vreg_we,
    input  wire [127:0]  ss_vreg_din,
    output wire [127:0]  ss_vreg_dout
);
    // -----------------------------------------------------------------
    // Save-state. `ss_load` is the one gate: set only when SS_ENABLE is
    // nonzero and `ss_we` is high, it both selects the scalar restore
    // branch of the main process and holds every memory's ordinary write
    // enable clear so a streamed restore stands alone. The scalar vector
    // holds the scalar registers, products and memory read latches. The order
    // inside SS_SCALAR matches the `ss_o` concatenation and the restore
    // branch, assigned side by side so they cannot drift.
    // -----------------------------------------------------------------
    localparam SS_SCALAR   = 0;
    localparam SS_SCALAR_W = 1260;
    localparam SS_P        = SS_SCALAR_W;       // 1260: eight 34-bit products
    localparam SS_P_W      = 272;               // 8 * 34
    localparam SS_IM       = SS_P + SS_P_W;     // IMEM read latch
    localparam SS_DM       = SS_IM + 32;        // sixteen DMEM read latches
    localparam SS_ROM      = SS_DM + 128;       // reciprocal table read address
    localparam SS_REQ      = SS_ROM + 10;      // next DMA address and units to issue
    localparam SS_W        = SS_REQ + 31;       // 1733
    wire ss_load = (SS_ENABLE != 0) & ss_we;
    localparam [3:0] S_IDLE = 4'd0;
    localparam [3:0] S_EXEC = 4'd1;
    localparam [3:0] S_MEM  = 4'd2;
    localparam [3:0] S_MEMW = 4'd3;
    localparam [3:0] S_VEC  = 4'd4;
    localparam [3:0] S_RCP0 = 4'd5;
    localparam [3:0] S_RCP1 = 4'd6;
    localparam [3:0] S_RCP2 = 4'd7;
    localparam [3:0] S_DP   = 4'd8;
    localparam [3:0] S_FETCH = 4'd10;

    // -----------------------------------------------------------------
    // State.
    // -----------------------------------------------------------------
    reg [3:0]  state;
    reg [11:2] pc;          // the instruction in flight
    reg [11:2] npc;         // the one after it
    reg [31:0] ir_r;
    reg [11:0] m_a;         // a load or store's address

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
    // What the processor wrote to the DMA registers while a transfer was
    // running: the addresses, and a second transfer waiting for the first.
    reg [12:3] p_mem;
    reg [23:3] p_ram;
    reg        p_mem_v;
    reg        p_ram_v;
    reg        q_full;      // SP_STATUS's DMA_FULL
    reg        q_out;
    reg [8:0]  q_row;
    reg [7:0]  q_cnt;
    reg [8:0]  q_skip;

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
    // The memories. IMEM is words. DMEM is sixteen memories of bytes, one
    // for each address modulo sixteen, each with an address of its own: a
    // vector is sixteen bytes that begin anywhere, so sixteen bytes that
    // lie in two neighbouring lines are read or written in one cycle, the
    // lanes below the first byte's taking the next line.
    // -----------------------------------------------------------------
    reg  [31:0] imem [0:1023];
    // During a pause the read ports can scan memory while a separate
    // register holds the prefetched instruction and vector of data.
    // The first edge after resume consumes those saved outputs.
    reg         load_q;
    reg [159:0] port_q;
    always @(posedge clk) begin
        load_q <= ss_load;
        if (ss_load) port_q <= {ss_i[SS_IM +: 32], ss_i[SS_DM +: 128]};
    end
    wire replay_q = (SS_ENABLE != 0) && load_q;
    wire scan = (SS_SYNC != 0) && ss_load;
    reg  [31:0] im_raw;
    wire [31:0] im_q = replay_q ? port_q[159:128] : im_raw;
    wire [9:0]  im_addr;
    wire        im_we;
    wire [31:0] im_wd;
    // The save port borrows the one write port, the way the SNES/ppu OAM
    // save port does: a single muxed write, never a second one, so the
    // block RAM shape is unchanged. The save side of every mux is behind a
    // literal-parameter gate, so with SS_ENABLE zero it folds away and the
    // save inputs leave no trace — the memory keeps its one clocked write
    // and one clocked read and infers as block RAM.
    wire        im_ss_wr = (SS_ENABLE != 0) & ss_imem_we;
    wire        im_we_mx = im_ss_wr | (im_we & ~ss_load);
    wire [9:0]  im_aw_mx = im_ss_wr ? ss_imem_addr : im_addr;
    wire [31:0] im_wd_mx = im_ss_wr ? ss_imem_wd   : im_wd;
    always @(posedge clk) begin
        if (im_we_mx) imem[im_aw_mx] <= im_wd_mx;
        im_raw <= imem[scan ? ss_imem_addr : im_addr];
    end
    assign ss_imem_rd = (SS_ENABLE == 0) ? 32'd0
                      : (SS_SYNC != 0) ? im_raw : imem[ss_imem_addr];

    wire [127:0] dl_addr;           // eight bits a lane, lane 0 at the top
    wire [15:0]  dl_we;             // bit i is lane i
    wire [127:0] dl_wd;
    wire [127:0] dl_q;
    genvar g;
    // The save port borrows these sixteen write ports. Lane g holds byte
    // `g % 4` (byte 0 the highest) of word-group `g / 4`, which is the
    // group the word index's low two bits choose; its line is the word
    // index's high eight bits. `ss_dmem_q` is every lane's byte at that
    // line, gathered below into the one 32-bit word the port reads.
    assign ss_o[SS_IM +: 32]  = im_q;
    assign ss_o[SS_DM +: 128] = dl_q;
    wire [127:0] ss_dmem_q;
    generate
        for (g = 0; g < 16; g = g + 1) begin : g_dm
            reg  [7:0] mem [0:255];
            reg  [7:0] q;
            wire [7:0] ad = dl_addr[127 - 8 * g -: 8];
            // One muxed write, the save side behind the literal-parameter
            // gate so it folds away at SS_ENABLE zero and the lane keeps
            // its single clocked write and read.
            wire       dm_ss_wr = (SS_ENABLE != 0) & ss_dmem_we & (ss_dmem_addr[1:0] == g / 4);
            wire       dm_we_mx = dm_ss_wr | (dl_we[g] & ~ss_load);
            wire [7:0] dm_aw_mx = dm_ss_wr ? ss_dmem_addr[9:2] : ad;
            wire [7:0] dm_wd_mx = dm_ss_wr ? ss_dmem_wd[31 - 8 * (g % 4) -: 8]
                                           : dl_wd[127 - 8 * g -: 8];
            always @(posedge clk) begin
                if (dm_we_mx) mem[dm_aw_mx] <= dm_wd_mx;
                q <= mem[scan ? ss_dmem_addr[9:2] : ad];
            end
            assign dl_q[127 - 8 * g -: 8] = replay_q ? port_q[127 - 8 * g -: 8] : q;
            assign ss_dmem_q[127 - 8 * g -: 8] =
                (SS_ENABLE == 0) ? 8'd0 : (SS_SYNC != 0) ? q : mem[ss_dmem_addr[9:2]];
        end
    endgenerate
    assign ss_dmem_rd = (ss_dmem_addr[1:0] == 2'd0) ? ss_dmem_q[127:96]
                      : (ss_dmem_addr[1:0] == 2'd1) ? ss_dmem_q[95:64]
                      : (ss_dmem_addr[1:0] == 2'd2) ? ss_dmem_q[63:32]
                      :                               ss_dmem_q[31:0];

    // Sixteen bytes rotated: byte i of the result is byte i + n of the
    // argument. Two stages of four ways each.
    function [127:0] rot16;
        input [127:0] v;
        input [3:0]   n;
        reg   [127:0] t;
        begin
            case (n[3:2])
                2'd0:    t = v;
                2'd1:    t = {v[95:0],  v[127:96]};
                2'd2:    t = {v[63:0],  v[127:64]};
                default: t = {v[31:0],  v[127:32]};
            endcase
            case (n[1:0])
                2'd0:    rot16 = t;
                2'd1:    rot16 = {t[119:0], t[127:120]};
                2'd2:    rot16 = {t[111:0], t[127:112]};
                default: rot16 = {t[103:0], t[127:104]};
            endcase
        end
    endfunction

    // -----------------------------------------------------------------
    // Decode.
    // -----------------------------------------------------------------
    wire        in_exec = (state == S_EXEC);
    // The instruction in flight is always in a register. (It used to be
    // IMEM's own output during EXEC, and every late path in the design
    // began there: a block RAM's output is two nanoseconds after the
    // clock, and there was a multiplexer behind it.)
    wire [31:0] ir   = ir_r;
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
    // One muxed write, the save side behind the literal-parameter gate so
    // it folds away at SS_ENABLE zero and `regs` is left exactly as it was.
    wire        rf_ss_wr = (SS_ENABLE != 0) & ss_regs_we;
    wire        rf_we_mx = rf_ss_wr | (rf_we & ~ss_load);
    wire [4:0]  rf_wa_mx = rf_ss_wr ? ss_regs_addr : rf_wa;
    wire [31:0] rf_wd_mx = rf_ss_wr ? ss_regs_din  : rf_wd;
    always @(posedge clk) begin
        if (rf_we_mx) regs[rf_wa_mx] <= rf_wd_mx;
    end
    assign ss_regs_dout = (SS_ENABLE != 0) ? regs[ss_regs_addr] : 32'd0;
    wire [31:0] a = (rs == 5'd0) ? 32'd0 : regs[rs];
    wire [31:0] b = (rt == 5'd0) ? 32'd0 : regs[rt];

    // The vector registers. Port A reads the register bits 15:11
    // name, port B the one bits 20:16 name. For the two transposed
    // instructions each lane's memory is given a register of its own.
    // Once the lanes own their registered operands the register
    // ports can serve the following vector instruction.
    wire overlap = state == S_VEC;
    wire [31:0] candidate = overlap ? im_q : ir;
    wire [5:0] issue_fn = candidate[5:0];
    wire [127:0] qa;
    wire [127:0] qb;
    wire         v_spread;
    wire [4:0]   vw_addr;
    wire [7:0]   vw_we;
    wire [127:0] vw_data;
    n64_rsp_vreg #(.SS_ENABLE (SS_ENABLE)) u_vreg (
        .clk     (clk),
        .ra      (candidate[15:11]),
        .qa      (qa),
        .rb      (candidate[20:16]),
        .qb      (qb),
        .spread  (v_spread),
        .turn    (ir[10:8]),
        .wa      (vw_addr),
        // Held clear while a restore streams, so the save port stands alone.
        .we      (vw_we & {8{~ss_load}}),
        .wd      (vw_data),
        .ss_addr (ss_vreg_addr),
        .ss_we   (ss_vreg_we),
        .ss_din  (ss_vreg_din),
        .ss_dout (ss_vreg_dout)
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
    // Loads and stores.
    //
    // Every kind is sixteen bytes of memory, a window, against sixteen
    // bytes of register, turned against each other by some number of
    // bytes. Three numbers place it: the line `w_l` and the lane `w_s`
    // the window begins at — lanes from `w_s` up are in that line, those
    // below it in the next — and the turn `w_r`: memory lane k stands
    // against register byte k - w_r.
    // -----------------------------------------------------------------
    wire        m_vec   = (op == 6'd50) | (op == 6'd58);
    wire        m_store = (op == 6'd40) | (op == 6'd41) | (op == 6'd43) | (op == 6'd58);
    wire [4:0]  mk      = ir[15:11];
    // STV needs the spread read that EXEC arms. Every other store
    // already has its operands and may use the DMEM port in EXEC.
    wire store_now = in_exec && x_mem && m_store && !(m_vec && mk == 5'd11);
    wire [11:0] addr = store_now ? m_a_n : m_a;
    wire [3:0]  a15     = addr[3:0];
    wire [11:0] ae      = addr - {8'd0, me};     // the address less the element
    wire        in_mem  = (state == S_MEM);
    wire        in_memw = (state == S_MEMW);

    // Read one aligned line during EXEC. The rotator will only use
    // bytes enabled by the load. LQV stops at the next boundary and
    // LRV takes the prefix of this line. Packed and transposed loads
    // can use the whole window starting on an eight-byte boundary.
    // If that window or a scalar/short vector crosses the line, read
    // again in MEM with the two addresses selected per byte below.
    wire        look = in_exec && x_mem && !m_store;
    wire [3:0]  offset = m_a_n[3:0];
    wire        fits = m_vec ? (!offset[3] || mk == 5'd4 || mk == 5'd5
                              || mk == 5'd0 || (mk == 5'd1 && offset != 4'd15)
                              || (mk == 5'd2 && offset <= 4'd12)
                              || (mk == 5'd3 && offset == 4'd8))
                             : (op[1:0] == 2'd0 || offset <= 4'd12
                              || (op[1:0] == 2'd1 && offset != 4'd15));

    reg  [7:0]  w_l;
    reg  [3:0]  w_s;
    reg  [3:0]  w_r;
    always @(*) begin
        w_l = addr[11:4];
        w_s = a15;
        w_r = a15;
        if (m_vec & ~m_store) begin
            case (mk)
                // Register byte j is the byte at the address less the
                // element, plus j.
                5'd0, 5'd1, 5'd2, 5'd3, 5'd4: begin
                    w_l = ae[11:4]; w_s = ae[3:0]; w_r = ae[3:0];
                end
                5'd5: begin                                     // LRV: a line down
                    w_l = ae[11:4] - 8'd1; w_s = ae[3:0]; w_r = ae[3:0];
                end
                // The packed loads read a window that begins at the
                // address rounded down to eight.
                5'd6, 5'd7, 5'd8, 5'd9: begin
                    w_s = {addr[3], 3'b000}; w_r = ae[3:0];
                end
                5'd11: begin                                    // LTV
                    w_s = {addr[3], 3'b000}; w_r = me;
                end
                default: ;
            endcase
        end else if (m_vec) begin
            case (mk)
                5'd0, 5'd1, 5'd2, 5'd3, 5'd4, 5'd6, 5'd7: w_r = ae[3:0];
                5'd5: begin w_s = 4'd0; w_r = ae[3:0]; end       // SRV
                5'd8, 5'd10: begin                              // SHV, SWV
                    w_s = {addr[3], 3'b000}; w_r = ae[3:0];
                end
                5'd9, 5'd11: w_s = {addr[3], 3'b000};            // SFV, STV
                default: ;
            endcase
        end
    end

    // What a store puts against the window, before it is turned.
    wire [127:0] st_pack;       // SPV, SUV: a lane to a byte
    wire [127:0] st_half;       // SHV: seven bits and one of the next byte
    generate
        for (g = 0; g < 16; g = g + 1) begin : g_st
            wire [15:0] ln = qb[127 - 16 * (g % 8) -: 16];
            assign st_pack[127 - 8 * g -: 8] =
                ((g < 8) == (mk == 5'd6)) ? ln[15:8] : ln[14:7];
            wire [7:0] b0 = qb[127 - 8 * g -: 8];
            wire [7:0] b1 = qb[127 - 8 * ((g + 1) % 16) -: 8];
            assign st_half[127 - 8 * g -: 8] = {b0[6:0], b1[7]};
        end
    endgenerate
    // SFV: four lanes that depend on the element, and for most elements
    // nothing.
    reg  [11:0] sf_sel;         // three bits a lane
    reg         sf_ok;
    always @(*) begin
        sf_ok = 1'b1;
        case (me)
            4'd0, 4'd15: sf_sel = {3'd0, 3'd1, 3'd2, 3'd3};
            4'd1:        sf_sel = {3'd6, 3'd7, 3'd4, 3'd5};
            4'd4:        sf_sel = {3'd1, 3'd2, 3'd3, 3'd0};
            4'd5:        sf_sel = {3'd7, 3'd4, 3'd5, 3'd6};
            4'd8:        sf_sel = {3'd4, 3'd5, 3'd6, 3'd7};
            4'd11:       sf_sel = {3'd3, 3'd0, 3'd1, 3'd2};
            4'd12:       sf_sel = {3'd5, 3'd6, 3'd7, 3'd4};
            default: begin sf_sel = 12'd0; sf_ok = 1'b0; end
        endcase
    end
    wire [15:0] sf_l0 = vlane(qb, sf_sel[11:9]);
    wire [15:0] sf_l1 = vlane(qb, sf_sel[8:6]);
    wire [15:0] sf_l2 = vlane(qb, sf_sel[5:3]);
    wire [15:0] sf_l3 = vlane(qb, sf_sel[2:0]);
    wire [127:0] st_four = sf_ok ? {sf_l0[14:7], 24'd0, sf_l1[14:7], 24'd0,
                                    sf_l2[14:7], 24'd0, sf_l3[14:7], 24'd0} : 128'd0;
    wire [127:0] st_gpr  = (op == 6'd40) ? {b[7:0], 120'd0}
                         : (op == 6'd41) ? {b[15:0], 112'd0} : {b, 96'd0};
    wire [127:0] st_in   = ~m_vec       ? st_gpr
                         : (mk == 5'd6 || mk == 5'd7) ? st_pack
                         : (mk == 5'd8) ? st_half
                         : (mk == 5'd9) ? st_four
                         :                qb;
    // One rotator serves both of the core's ways. For a store, memory lane
    // k takes byte k - w_r of that; for a load, in the cycle the window
    // arrives, byte i is the byte that stands against register byte i. A
    // word for the processor or a DMA used to pass through it unturned, so
    // the processor's `reg_wdata` reached `rot_out` and, through `ld_rot`
    // and `ld_merge`, the vector registers' write data — a path the timer
    // saw (the console's worst, 15.99 ns on xc7a100t grade 2) though no
    // instruction sends that word to a vector register: `vw_data` takes
    // `ld_merge` only in `in_memw`, where the rotator's input is `dl_q`,
    // not the processor's word. The word is kept off the rotator's vector
    // side now and selected straight into `dl_wd` below.
    wire [127:0] wd_wide;
    wire         dm_rsp  = in_mem | look | store_now;
    wire [127:0] rot_in  = in_memw ? dl_q : st_in;
    wire [3:0]   rot_n   = in_memw ? w_r  : (4'd0 - w_r);
    wire [127:0] rot_out = rot16(rot_in, rot_n);

    // Which lanes a store writes: by how far each is past the address.
    wire [15:0] st_en;
    wire [4:0]  q_room = 5'd16 - {1'b0, a15};
    generate
        for (g = 0; g < 16; g = g + 1) begin : g_en
            wire [3:0] k = g;
            wire [3:0] d = k - a15;
            reg        en;
            always @(*) begin
                if (~m_vec) begin
                    case (op)
                        6'd40:   en = (d == 4'd0);
                        6'd41:   en = (d[3:1] == 3'd0);
                        default: en = (d[3:2] == 2'd0);
                    endcase
                end else begin
                    case (mk)
                        5'd0:    en = (d == 4'd0);
                        5'd1:    en = (d[3:1] == 3'd0);
                        5'd2:    en = (d[3:2] == 2'd0);
                        5'd3, 5'd6, 5'd7: en = ~d[3];
                        5'd4:    en = ({1'b0, d} < q_room);
                        5'd5:    en = (k < a15);
                        5'd8:    en = ~d[0];
                        5'd9:    en = (d[1:0] == 2'd0);
                        5'd10, 5'd11: en = 1'b1;
                        default: en = 1'b0;
                    endcase
                end
            end
            assign st_en[g] = en;
        end
    endgenerate

    // A load: the window as it came, turned so that byte i is the byte
    // that stands against register byte i.
    wire [127:0] ld_rot = rot_out;
    wire [31:0]  ld_w   = ld_rot[127:96];
    wire [31:0]  ld_val = (op == 6'd32) ? {{24{ld_w[31]}}, ld_w[31:24]}
                        : (op == 6'd36) ? {24'd0, ld_w[31:24]}
                        : (op == 6'd33) ? {{16{ld_w[31]}}, ld_w[31:16]}
                        : (op == 6'd37) ? {16'd0, ld_w[31:16]}
                        :                 ld_w;

    // What each register byte becomes, and whether it is written.
    wire [127:0] ld_new;
    wire [15:0]  ld_mask;
    wire [4:0]   r_from = 5'd16 - {1'b0, a15} + {1'b0, me};  // LRV's first byte
    wire [3:0]   m_len  = (mk == 5'd0) ? 4'd1 : (mk == 5'd1) ? 4'd2
                        : (mk == 5'd2) ? 4'd4 : 4'd8;
    generate
        for (g = 0; g < 8; g = g + 1) begin : g_ld
            // The byte a packed load gives lane g: LPV and LUV the g-th,
            // LHV every other one, LFV every fourth and then from eight on.
            wire [3:0] fv = (g < 4) ? 4 * g : (4 * g + 8) % 16;
            wire [3:0] px = (mk == 5'd8) ? 2 * g : (mk == 5'd9) ? fv : g;
            wire [7:0] pb = vbyte(ld_rot, px);
            wire [15:0] pl = (mk == 5'd6) ? {pb, 8'd0} : {1'b0, pb, 7'd0};
            wire        is_pk = (mk == 5'd6) | (mk == 5'd7) | (mk == 5'd8) | (mk == 5'd9);
            assign ld_new[127 - 16 * g -: 16] =
                is_pk ? pl : ld_rot[127 - 16 * g -: 16];
        end
        for (g = 0; g < 16; g = g + 1) begin : g_lm
            wire [3:0] j  = g;
            wire [3:0] de = j - me;
            wire       past = (j >= me);
            reg        mk_b;
            always @(*) begin
                case (mk)
                    5'd0, 5'd1, 5'd2, 5'd3: mk_b = past & (de < m_len);
                    5'd4:    mk_b = past & ({1'b0, de} < q_room);
                    5'd5:    mk_b = ({1'b0, j} >= r_from);
                    5'd6, 5'd7, 5'd8, 5'd11: mk_b = 1'b1;
                    5'd9:    mk_b = past & ~de[3];
                    default: mk_b = 1'b0;
                endcase
            end
            assign ld_mask[g] = mk_b;
        end
    endgenerate
    wire [127:0] ld_merge;
    wire [7:0]   ld_lanes;
    generate
        for (g = 0; g < 8; g = g + 1) begin : g_mg
            assign ld_merge[127 - 16 * g -: 8] =
                ld_mask[2 * g] ? ld_new[127 - 16 * g -: 8] : qb[127 - 16 * g -: 8];
            assign ld_merge[119 - 16 * g -: 8] =
                ld_mask[2 * g + 1] ? ld_new[119 - 16 * g -: 8] : qb[119 - 16 * g -: 8];
            assign ld_lanes[g] = ld_mask[2 * g] | ld_mask[2 * g + 1];
        end
    endgenerate

    wire m_wr   = (in_mem & m_store) | store_now;
    wire m_done = m_wr | in_memw;
    // LTV and STV give each lane's memory a register of its own, and say
    // so from a register: decoded from the state, this was the first two
    // nanoseconds of every read of a vector register.
    reg  spread_r;
    assign v_spread = spread_r;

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
    // Each lane now owns its accumulator, flags and vector write
    // enable. A reciprocal uses the same lanes on its final cycle.
    wire in_rcp1 = (state == S_RCP1);
    wire in_rcp2 = (state == S_RCP2);
    reg  vec_fin;
    wire [5:0] vfn = ir_r[5:0];
    wire [3:0] vee = ir_r[24:21];
    wire [2:0] vde = ir_r[13:11];
    // What sign the multiply gives each operand.
    wire mul_sa = (issue_fn[2:0] != 3'd4) & (issue_fn[2:0] != 3'd6);
    wire mul_sb = (issue_fn[2:0] != 3'd4) & (issue_fn[2:0] != 3'd5);

    // What kind of instruction it is, for the lanes: decoded once here
    // and not eight times there. n64_rsp_lane says what the fields are.
    localparam [3:0] R_BIG = 4'd0, R_SAT = 4'd1, R_SUM = 4'd2, R_ZERO = 4'd3,
                     R_LOG = 4'd4, R_SAR = 4'd5, R_CMP = 4'd6, R_CL = 4'd7,
                     R_CH = 4'd8, R_CR = 4'd9, R_MRG = 4'd10, R_ABS = 4'd11,
                     R_ONE = 4'd12, R_NONE = 4'd13;
    localparam [2:0] N_ADD = 3'd0, N_ADC = 3'd1, N_SBB = 3'd2, N_SUB = 3'd3,
                     N_CL = 3'd4, N_CH = 3'd5;
    localparam [1:0] K_MID = 2'd0, K_LOW = 2'd1, K_UNS = 2'd2, K_Q = 2'd3;
    localparam [1:0] B_ACC = 2'd0, B_ZERO = 2'd1, B_HALF = 2'd2, B_Q = 2'd3;
    localparam [1:0] T_P = 2'd0, T_RND = 2'd1, T_AQ = 2'd2, T_NONE = 2'd3;
    // A multiply that begins the accumulator again, or adds to it.
    wire [1:0] b_mul = issue_fn[3] ? B_ACC : B_ZERO;
    wire [1:0] b_mlf = issue_fn[3] ? B_ACC : B_HALF;
    reg  [14:0] v_ctl;
    always @(*) begin
        v_ctl = {R_NONE, N_ADD, K_MID, B_ACC, T_NONE, 2'd0};
        case (issue_fn)
            6'd0, 6'd8:   v_ctl = {R_BIG, N_ADD, K_MID, b_mlf, T_P, 2'd0};  // VMULF, VMACF
            6'd1, 6'd9:   v_ctl = {R_BIG, N_ADD, K_UNS, b_mlf, T_P, 2'd0};  // VMULU, VMACU
            6'd4, 6'd12:  v_ctl = {R_BIG, N_ADD, K_LOW, b_mul, T_P, 2'd1};  // VMUDL, VMADL
            6'd5, 6'd13:  v_ctl = {R_BIG, N_ADD, K_MID, b_mul, T_P, 2'd2};  // VMUDM, VMADM
            6'd6, 6'd14:  v_ctl = {R_BIG, N_ADD, K_LOW, b_mul, T_P, 2'd2};  // VMUDN, VMADN
            6'd7, 6'd15:  v_ctl = {R_BIG, N_ADD, K_MID, b_mul, T_P, 2'd3};  // VMUDH, VMADH
            6'd2, 6'd10:  v_ctl = {R_BIG, N_ADD, K_MID, B_ACC, T_RND, 2'd0}; // VRNDP, VRNDN
            6'd3:         v_ctl = {R_BIG, N_ADD, K_Q, B_Q, T_P, 2'd3};      // VMULQ
            6'd11:        v_ctl = {R_BIG, N_ADD, K_Q, B_ACC, T_AQ, 2'd0};   // VMACQ
            6'd16:        v_ctl = {R_SAT, N_ADC, K_MID, B_ACC, T_NONE, 2'd0};
            6'd17:        v_ctl = {R_SAT, N_SBB, K_MID, B_ACC, T_NONE, 2'd0};
            6'd19:        v_ctl = {R_ABS, N_ADD, K_MID, B_ACC, T_NONE, 2'd0};
            6'd20:        v_ctl = {R_SUM, N_ADD, K_MID, B_ACC, T_NONE, 2'd0};
            6'd21:        v_ctl = {R_SUM, N_SUB, K_MID, B_ACC, T_NONE, 2'd0};
            // Numbers that are no instruction: the sum to the accumulator
            // and zero to the register.
            6'd18, 6'd22, 6'd23, 6'd24, 6'd25, 6'd26, 6'd27, 6'd28,
            6'd30, 6'd31, 6'd46, 6'd47,
            6'd56, 6'd57, 6'd58, 6'd59, 6'd60, 6'd61, 6'd62:
                          v_ctl = {R_ZERO, N_ADD, K_MID, B_ACC, T_NONE, 2'd0};
            6'd29:        v_ctl = {R_SAR, N_ADD, K_MID, B_ACC, T_NONE, 2'd0};
            6'd32, 6'd33, 6'd34, 6'd35:
                          v_ctl = {R_CMP, N_SUB, K_MID, B_ACC, T_NONE, 2'd0};
            6'd36:        v_ctl = {R_CL, N_CL, K_MID, B_ACC, T_NONE, 2'd0};
            6'd37:        v_ctl = {R_CH, N_CH, K_MID, B_ACC, T_NONE, 2'd0};
            6'd38:        v_ctl = {R_CR, N_CH, K_MID, B_ACC, T_NONE, 2'd0};
            6'd39:        v_ctl = {R_MRG, N_ADD, K_MID, B_ACC, T_NONE, 2'd0};
            6'd40, 6'd41, 6'd42, 6'd43, 6'd44, 6'd45:
                          v_ctl = {R_LOG, N_ADD, K_MID, B_ACC, T_NONE, 2'd0};
            6'd48, 6'd49, 6'd50, 6'd51, 6'd52, 6'd53, 6'd54:
                          v_ctl = {R_ONE, N_ADD, K_MID, B_ACC, T_NONE, 2'd0};
            default: ;                                      // VNOP, VNULL
        endcase
    end

    // Kept from EXEC, so that the lanes' adders do not wait for it.
    reg  [14:0]  v_ctl_r;
    wire [127:0] bc_vt;
    wire [127:0] u_res;
    wire [7:0]   u_res_we;
    wire [7:0]   u_c, u_ne, u_cl, u_ch, u_ce;
    wire [383:0] u_acc;
    wire [271:0] p_all;         // the eight products, as registered

    generate
        for (g = 0; g < 8; g = g + 1) begin : g_v
            wire [15:0] x_vs = qa[127 - 16 * g -: 16];
            wire [15:0] x_vt = vlane(qb, bc_lane(candidate[24:21], g));
            assign bc_vt[127 - 16 * g -: 16] = x_vt;
            wire signed [16:0] ma = {mul_sa & x_vs[15], x_vs};
            wire signed [16:0] mb = {mul_sb & x_vt[15], x_vt};
            wire signed [33:0] pp = ma * mb;
            reg  [33:0] p_r;
            always @(posedge clk) begin
                if (ss_load)      p_r <= ss_i[SS_P + 34 * g +: 34];
                else if (in_exec || overlap) p_r <= pp;
            end
            assign p_all[34 * g +: 34] = p_r;
            assign ss_o[SS_P + 34 * g +: 34] = p_r;
        end
        for (g = 0; g < 8; g = g + 1) begin : g_u
            n64_rsp_lane u_lane (
                .func   (vfn),
                .ctl    (v_ctl_r),
                .e      (vee),
                .vs_odd (ir_r[11]),
                .vs     (vs_r[127 - 16 * g -: 16]),
                .vt     (vt_r[127 - 16 * g -: 16]),
                .p      (p_all[34 * g +: 34]),
                .acc    (acc[48 * g +: 48]),
                .c      (vco[g]),
                .ne     (vco[8 + g]),
                .cl     (vcc[g]),
                .ch     (vcc[8 + g]),
                .ce     (vce[g]),
                .res    (u_res[127 - 16 * g -: 16]),
                .res_we (u_res_we[g]),
                .acc_n  (u_acc[48 * g +: 48]),
                .c_n    (u_c[g]),
                .ne_n   (u_ne[g]),
                .cl_n   (u_cl[g]),
                .ch_n   (u_ch[g]),
                .ce_n   (u_ce[g])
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
    // The table is immutable. Re-reading the saved address restores
    // its output latch on the restore edge, including a one-clock load.
    wire [9:0] rom_read = ss_load ? ss_i[SS_ROM +: 10] : rom_addr;
    reg [9:0] rom_last;
    always @(posedge clk)
        rom_last <= rom_read;
    assign ss_o[SS_ROM +: 10] = (SS_ENABLE != 0) ? rom_last : 10'd0;
    n64_rsp_rom u_rom (.clk(clk), .addr(rom_read), .q(rom_q));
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
    assign vw_addr = ld_vec ? rt : mtc2 ? rd : ir_r[10:6];
    assign vw_we   = ld_vec   ? ld_lanes
                   : mtc2     ? (mt_we0 | mt_we1)
                   : v_single ? (vec_fin ? (8'h01 << vde) : 8'h00)
                   : vec_fin  ? u_res_we
                   :            8'h00;
    assign vw_data = ld_vec   ? ld_merge
                   : mtc2     ? (({8{mt_new0}} & mt_mask) | ({8{mt_new1}} & ~mt_mask))
                   : v_single ? {8{sl_res}}
                   :            u_res;

    // -----------------------------------------------------------------
    // The SP's registers, as the RSP and the processor both reach them.
    // -----------------------------------------------------------------
    wire [31:0] status = {17'd0, sig, intbreak, sstep, 1'b0, q_full, dma_busy, broke, halted};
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
                3'd5:    sp_read = {31'd0, st[3]};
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
    localparam [3:0] D_MORE  = 4'd9;   // put one unit while the next arrives

    // It runs only while the core is between instructions, and the core
    // does not leave that while it is asked for.
    wire dma_act  = dma_busy & (state == S_IDLE);
    wire dma_far  = dma_ram[23];            // past 8 MiB
    wire dma_put  = dma_act & ((dma_st == D_PUT) | (dma_st == D_MORE));
    // A write fetches its first unit before the command. For another
    // unit in the same burst, ask for its high word during beat one
    // and the low word on beats two and three (counting from zero).
    // The processor can still take the memory on beat zero.
    wire dma_last = (dma_left == 10'd1);
    wire more_out = dma_act && dma_st == D_WDATA && !dma_last && !(&dma_ram[4:3]);
    wire dma_mem_use = (more_out && dma_beat != 2'd0) | dma_put | (dma_act & ((dma_st == D_GET0) | (dma_st == D_GET1)));
    wire [9:0]  dma_word = {dma_mem[11:3], more_out ? dma_beat[1] : dma_half};
    wire [31:0] dm_q_w;
    wire [31:0] dma_q    = dma_mem[12] ? im_q : dm_q_w;
    // On the second put of a continuing read, a new beat may have
    // shifted the word up by sixteen bits. A stalled port leaves it put.
    wire [31:0] dma_pd   = !dma_half ? dma_buf[63:32]
                          : dma_beat[0] ? dma_buf[47:16] : dma_buf[31:0];


    // All reads within one DMA row can be in flight. The memory port
    // grants only as many as it can return in order. The address and
    // length visible to software still advance as data reaches SP RAM.
    reg [23:3] next_ram;
    reg [9:0] to_issue;
    wire more_in = (dma_st == D_RDATA || dma_st == D_MORE)
                 && !next_ram[23] && to_issue != 10'd0;
    assign cmd_valid = dma_act && (dma_st == D_CMD || more_in);
    assign cmd_we    = dma_out;
    assign cmd_addr  = {more_in ? next_ram[22:3] : dma_ram[22:3], 2'b00};
    // Transfer up to four eight-byte units in one RDRAM burst. Stop
    // at a 32-byte boundary (so also at a 512-word row), or at the
    // DMA row's end, before the skip is applied. The address tells
    // the write side when to close the burst without another counter.
    wire [2:0] room = 3'd4 - {1'b0, dma_ram[4:3]};
    wire [2:0] burst = dma_left < {7'd0, room} ? dma_left[2:0] : room;
    // Every subsequent burst starts on a 32-byte boundary.
    wire [2:0] following = to_issue < 10'd4 ? to_issue[2:0] : 3'd4;
    wire [2:0] units = more_in ? following : burst;
    assign cmd_len   = {units[1:0] - 2'd1, 2'b11};

    assign ss_o[SS_REQ +: 31] = {next_ram, to_issue};
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            next_ram <= 21'd0;
            to_issue <= 10'd0;
        end else if (ss_load) begin
            {next_ram, to_issue} <= ss_i[SS_REQ +: 31];
        end else if (cmd_valid && cmd_ready && !dma_out) begin
            if (more_in) begin
                next_ram <= next_ram + {18'd0, following};
                to_issue <= to_issue - {7'd0, following};
            end else begin
                next_ram <= dma_ram + {18'd0, burst};
                to_issue <= dma_left - {7'd0, burst};
            end
        end
    end

    assign wr_valid  = dma_act & (dma_st == D_WDATA);
    assign wr_data   = {2'b00, dma_buf[63:48]};
    assign wr_be     = 2'b11;

    // The processor's side. It is served between instructions: a request
    // makes the core stop after the instruction in flight, the access is
    // made in that idle cycle and answered in the next, and the core
    // fetches again.
    // The port is registered both ways: what the processor asks is taken
    // into registers before anything here looks at it, and what it is
    // answered comes out of one. In a console the request arrives late in
    // the cycle, behind the processor's own address decode, and the
    // answer goes on into the processor; unregistered, each was a path
    // through this design that a stand-alone timing run never saw. It is
    // two clocks on an access by the processor and none on an instruction.
    reg        rq;
    reg        rq_we;
    reg [19:2] rq_addr;
    reg [31:0] rq_wdata;
    reg        rp_done;
    reg [31:0] rp_out;
    reg        rp_busy;
    reg        rp_mem;
    reg        rp_imem;
    reg [1:0]  wq_sel;
    reg [31:0] rp_data;
    wire [3:0] rp_page  = rq_addr[19:16];
    wire       rp_ismem = (rp_page[3:2] == 2'b00);
    wire       rp_isim  = rq_addr[12];
    wire       rp_isreg = (rp_page == 4'd4);
    wire       rp_ispc  = (rp_page == 4'd8);
    wire       in_idle  = (state == S_IDLE);
    wire       rp_ask   = rq & ~rp_busy;
    wire       go       = ~halted & ~dma_busy & ~rp_ask;
    wire       rp_dmareg = rp_isreg & rq_we & ~rq_addr[4];
    // While a transfer runs the processor is answered: a register at
    // once, and a memory in the first clock in which the transfer is not
    // itself reading or writing one, so within three. It sees the memory
    // as it is in that clock. On the part nothing arbitrates at all and
    // software runs from DMEM while a transfer out of IMEM goes on
    // (libdragon's boot code does); README.md, "The processor during a
    // transfer", has the sources. Only a write of a DMA register waits,
    // once a second transfer is already waiting (or in the one cycle in
    // which the first ends).
    wire       dma_fin  = dma_act & (dma_st == D_ADV) & dma_last & (dma_cnt == 8'd0);
    wire       rp_grant = rp_ask & in_idle
                        & ~(rp_ismem & dma_mem_use)
                        & ~(dma_busy & rp_dmareg & (q_full | dma_fin));
    wire       rp_sp_rd = rp_grant & rp_isreg & ~rq_we;
    wire       rp_sp_wr = rp_grant & rp_isreg & rq_we;
    // A word of DMEM, for the processor and for DMA: four of the lanes.
    wire [31:0] dm_q = (wq_sel == 2'd0) ? dl_q[127:96] : (wq_sel == 2'd1) ? dl_q[95:64]
                     : (wq_sel == 2'd2) ? dl_q[63:32]  :                    dl_q[31:0];
    assign dm_q_w    = dm_q;
    assign reg_ready = rp_done;
    assign reg_rdata = rp_out;
    assign irq       = intr;

    // IMEM: while an instruction runs the one after it is IMEM's output,
    // and as it ends the one after that is asked for — which is where
    // this one branches to, if it does.
    wire [11:2] npc_n = (x_done & x_taken) ? x_target : npc4;
    assign im_addr = dma_mem_use ? dma_word
                   : ~in_idle    ? (commit ? npc_n : npc)
                   : rp_ask      ? rq_addr[11:2] : pc;
    assign im_we   = (dma_put & dma_mem[12]) | (rp_grant & rp_ismem & rp_isim & rq_we);
    assign im_wd   = dma_put ? dma_pd : rq_wdata;

    // The RDP's reads of DMEM. The memory's address is the RDP's in every
    // cycle in which nobody else wants it — the core in EXEC and MEM, a
    // DMA, the processor — and such a cycle with `xbus_req` up is the
    // read; the eight bytes are registered a cycle later and offered the
    // cycle after that. The core is not stopped for it and does not see
    // it: a load or store never waits for the RDP, the RDP for the two
    // cycles of one.
    reg         xb_busy;
    reg         xb_done;
    reg         xb_half;
    reg  [63:0] xb_data;
    wire        xb_free  = ~dm_rsp & ~dma_mem_use & ~(in_idle & rp_ask);
    wire        xb_grant = xbus_req & ~xb_busy & ~xb_done & xb_free;
    assign xbus_ready = xb_done;
    assign xbus_data  = xb_data;

    // DMEM: the core's window, or one word.
    wire [9:0]  wd_addr = dma_mem_use ? dma_word : rq_addr[11:2];
    wire        wd_we   = (dma_put & ~dma_mem[12]) | (rp_grant & rp_ismem & ~rp_isim & rq_we);
    wire [31:0] wd_data = dma_put ? dma_pd : rq_wdata;
    assign wd_wide = {4{wd_data}};
    wire [7:0]  w_l1    = w_l + 8'd1;
    generate
        for (g = 0; g < 16; g = g + 1) begin : g_da
            wire [3:0] k = g;
            assign dl_addr[127 - 8 * g -: 8] =
                look    ? m_a_n[11:4]
              : (in_mem || store_now) ? ((k < w_s) ? w_l1 : w_l)
              : xb_free ? xbus_addr[11:4] : wd_addr[9:2];
            assign dl_we[g] = dm_rsp ? (m_wr & st_en[g])
                                     : (wd_we & (wd_addr[1:0] == k[3:2]));
            // The core's store turns its data through the rotator; the
            // processor's or a DMA's word went through it unturned and is
            // taken straight from `wd_wide` here, which is what `rot_out`
            // was in that case (`rot_n` was zero), so this is bit-for-bit
            // the old write data with `reg_wdata` off the rotator.
            assign dl_wd[127 - 8 * g -: 8] =
                dm_rsp ? rot_out[127 - 8 * g -: 8] : wd_wide[127 - 8 * g -: 8];
        end
    endgenerate

    // One write of a register a cycle: the RSP's MTC0, or the processor's.
    wire        c0_wr  = x_done & x_c0wr;
    wire        sw_en  = c0_wr | rp_sp_wr;
    wire [2:0]  sw_reg = c0_wr ? rd[2:0] : rq_addr[4:2];
    wire [31:0] sw_v   = c0_wr ? b : rq_wdata;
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
    // Whether the next instruction follows at once: not if this one
    // halted the core or began a DMA, and not if the processor is asking.
    wire c0_halt  = c0_wr & (rd[2:0] == 3'd4) & b[1] & ~b[0];
    wire c0_dma   = c0_wr & (rd[2:1] == 2'b01);
    wire run_on   = ~(x_done & x_break) & ~sstep_n & ~c0_halt & ~c0_dma & ~rp_ask;
    // Only ordinary vector operations can start beside an older
    // one. A source collision waits for writeback. The accumulator
    // and flags are consumed one cycle later, after this result.
    wire chain_vec = overlap && run_on && im_q[31:25] == 7'b0100101
                   && im_q[5:4] != 2'b11
                   && im_q[15:11] != sa && im_q[20:16] != sa;

    wire sema_rd = (x_done & x_c0rd & (rd[2:0] == 3'd7))
                 | (rp_sp_rd & (rq_addr[4:2] == 3'd7));

    // Every scalar flip-flop, in the order the restore branch below loads
    // them. This assign and that branch are the only two places the order
    // appears; keep them identical.
    assign ss_o[SS_SCALAR +: SS_SCALAR_W] =
        {state, pc, npc, ir_r, m_a,
         halted, broke, sstep, intbreak, sig, intr, sema,
         dma_mem, dma_ram, dma_busy, dma_seen, dma_out, dma_st, dma_half, dma_beat,
         dma_row, dma_left, dma_cnt, dma_skip, dma_buf,
         p_mem, p_ram, p_mem_v, p_ram_v, q_full, q_out, q_row, q_cnt, q_skip,
         vco, vcc, vce, vs_r, vt_r, rc_lane, div_in, div_out, div_dp, rc_data,
         rc_mask, rc_min, rc_zero, rc_amt,
         rp_busy, rq, rq_we, rq_addr, rq_wdata, rp_done, xb_busy, xb_done, xb_half,
         xb_data, rp_out, spread_r, vec_fin, v_ctl_r, rp_mem, rp_imem, wq_sel, rp_data,
         acc};

    integer k;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state    <= S_IDLE;
            pc       <= 10'd0;
            npc      <= 10'd1;
            ir_r     <= 32'd0;
            m_a      <= 12'd0;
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
            p_mem    <= 10'd0;
            p_ram    <= 21'd0;
            p_mem_v  <= 1'b0;
            p_ram_v  <= 1'b0;
            q_full   <= 1'b0;
            q_out    <= 1'b0;
            q_row    <= 9'd0;
            q_cnt    <= 8'd0;
            q_skip   <= 9'd0;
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
            rq       <= 1'b0;
            rq_we    <= 1'b0;
            rq_addr  <= 18'd0;
            rq_wdata <= 32'd0;
            rp_done  <= 1'b0;
            xb_busy  <= 1'b0;
            xb_done  <= 1'b0;
            xb_half  <= 1'b0;
            xb_data  <= 64'd0;
            rp_out   <= 32'd0;
            spread_r <= 1'b0;
            vec_fin  <= 1'b0;
            v_ctl_r  <= 15'd0;
            rp_mem   <= 1'b0;
            rp_imem  <= 1'b0;
            wq_sel   <= 2'd0;
            rp_data  <= 32'd0;
            acc      <= 384'd0;
        end else if (ss_load) begin
            // ---- a save-state restore ----
            // Load every scalar flip-flop from `ss_i`, the whole vector on
            // the edge, in the order `ss_o` above concatenates them. While
            // `ss_we` is held the core takes this branch every clock, so it
            // stands frozen at `ss_i` and its memory writes stay off while
            // the four addressed ports are streamed back under it.
            {state, pc, npc, ir_r, m_a,
             halted, broke, sstep, intbreak, sig, intr, sema,
             dma_mem, dma_ram, dma_busy, dma_seen, dma_out, dma_st, dma_half, dma_beat,
             dma_row, dma_left, dma_cnt, dma_skip, dma_buf,
             p_mem, p_ram, p_mem_v, p_ram_v, q_full, q_out, q_row, q_cnt, q_skip,
             vco, vcc, vce, vs_r, vt_r, rc_lane, div_in, div_out, div_dp, rc_data,
             rc_mask, rc_min, rc_zero, rc_amt,
             rp_busy, rq, rq_we, rq_addr, rq_wdata, rp_done, xb_busy, xb_done, xb_half,
             xb_data, rp_out, spread_r, vec_fin, v_ctl_r, rp_mem, rp_imem, wq_sel, rp_data,
             acc} <= ss_i[SS_SCALAR +: SS_SCALAR_W];
        end else begin
            // ---- the processor's port ----
            // A request is seen once: not again in the cycle it is being
            // answered, nor in the one after, when the processor has not
            // yet taken it away.
            vec_fin <= (in_exec & x_vec) | in_rcp1 | chain_vec;
            if (overlap) begin
                v_ctl_r <= v_ctl;
                vs_r <= qa;
                vt_r <= bc_vt;
            end
            xb_busy  <= xb_grant;
            xb_done  <= xb_busy;
            if (xb_grant) xb_half <= xbus_addr[3];
            if (xb_busy)  xb_data <= xb_half ? dl_q[63:0] : dl_q[127:64];
            rq       <= reg_req & ~rp_busy & ~rp_done;
            rq_we    <= reg_we;
            rq_addr  <= reg_addr;
            rq_wdata <= reg_wdata;
            rp_busy  <= rp_grant;
            rp_done  <= rp_busy;
            rp_out   <= rp_mem ? (rp_imem ? im_q : dm_q) : rp_data;
            wq_sel  <= wd_addr[1:0];
            if (rp_grant) begin
                rp_mem  <= rp_ismem;
                rp_imem <= rp_isim;
                rp_data <= rp_isreg ? sp_read(rq_addr[4:2], status, dma_mem, dma_ram, sema, dma_seen)
                         : rp_ispc  ? {20'd0, pc, 2'b00}
                         :            32'd0;
                if (rp_ispc & rq_we) begin
                    pc  <= rq_wdata[11:2];
                    npc <= rq_wdata[11:2] + 10'd1;
                end
            end

            // ---- the SP's registers ----
            if (sema_rd) sema <= 1'b1;
            if (sw_en) begin
                case (sw_reg)
                    3'd0: begin
                        if (dma_busy) begin p_mem <= sw_v[12:3]; p_mem_v <= 1'b1; end
                        else dma_mem <= sw_v[12:3];
                    end
                    3'd1: begin
                        if (dma_busy) begin p_ram <= sw_v[23:3]; p_ram_v <= 1'b1; end
                        else dma_ram <= sw_v[23:3];
                    end
                    3'd2, 3'd3: if (dma_busy) begin
                        q_full <= 1'b1;
                        q_out  <= sw_reg[0];
                        q_row  <= sw_v[11:3];
                        q_cnt  <= sw_v[19:12];
                        q_skip <= sw_v[31:23];
                    end else begin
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
                S_IDLE: if (go) state <= S_FETCH;
                S_FETCH: begin
                    ir_r  <= im_q;
                    state <= S_EXEC;
                end
                S_EXEC: begin
                    spread_r <= x_mem & m_vec & (mk == 5'd11);
                    v_ctl_r  <= v_ctl;
                    m_a  <= m_a_n;
                    vs_r <= qa;
                    vt_r <= bc_vt;
                    rc_lane <= rc_pick;
                    if (x_mem)      state <= (!m_store && fits) ? S_MEMW : S_MEM;
                    else if (x_rcp) state <= S_RCP0;
                    else if (x_vec) state <= S_VEC;
                    else if (x_dp)  state <= S_DP;
                end
                // A store is written here; a load's window arrives in the
                // next cycle.
                S_MEM: if (~m_store) state <= S_MEMW;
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
                        // A burst boundary can also be a continuous stream.
                        // Stop for the row skip or the edge of installed RAM.
                        if (dma_beat == 2'd3)
                            dma_st <= rd_last && (dma_last || &dma_ram[22:3]) ? D_PUT : D_MORE;
                    end
                    // The port has no backpressure on reads. Store both
                    // words of this unit in the next two clocks while
                    // accepting zero, one or two beats of the next one.
                    D_MORE: begin
                        if (rd_valid) begin
                            dma_buf  <= {dma_buf[47:0], rd_data[15:0]};
                            dma_beat <= dma_beat + 2'd1;
                        end
                        dma_half <= ~dma_half;
                        if (dma_half) begin
                            dma_mem[11:3] <= dma_mem[11:3] + 9'd1;
                            dma_ram  <= dma_ram + 21'd1;
                            dma_left <= dma_left - 10'd1;
                            dma_st   <= D_RDATA;
                        end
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
                        dma_half <= 1'b0;
                        dma_beat <= 2'd0;
                    end
                    D_WDATA: begin
                        // The next unit replaces the words just sent.
                        // If beat two stalls, save the returned high
                        // word once in the free half and mark it with
                        // dma_half. The low word stays on the RAM port.
                        if (wr_ready) begin
                            dma_beat <= dma_beat + 2'd1;
                            if (more_out && dma_beat == 2'd2)
                                dma_buf <= {dma_buf[47:32], dma_half ? dma_buf[31:0] : dma_q, 16'd0};
                            else if (more_out && dma_beat == 2'd3)
                                dma_buf <= {dma_buf[47:16], dma_q};
                            else
                                dma_buf <= {dma_buf[47:0], 16'd0};
                            if (dma_beat == 2'd3) begin
                                dma_half <= 1'b0;
                                if (!more_out)
                                    dma_st <= D_ADV;
                                else begin
                                    dma_ram  <= dma_ram + 21'd1;
                                    dma_mem[11:3] <= dma_mem[11:3] + 9'd1;
                                    dma_left <= dma_left - 10'd1;
                                end
                            end
                        end else if (more_out && dma_beat == 2'd2 && !dma_half) begin
                            dma_buf[31:0] <= dma_q;
                            dma_half <= 1'b1;
                        end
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
                                // The addresses written meanwhile are the
                                // registers now, and the transfer that
                                // was waiting begins.
                                dma_seen <= 1'b1;
                                p_mem_v  <= 1'b0;
                                p_ram_v  <= 1'b0;
                                if (p_mem_v) dma_mem <= p_mem;
                                if (p_ram_v) dma_ram <= p_ram;
                                q_full   <= 1'b0;
                                if (q_full) begin
                                    dma_out  <= q_out;
                                    dma_row  <= {1'b0, q_row} + 10'd1;
                                    dma_left <= {1'b0, q_row} + 10'd1;
                                    dma_cnt  <= q_cnt;
                                    dma_skip <= q_skip;
                                end else begin
                                    dma_busy <= 1'b0;
                                end
                            end
                        end
                    end
                endcase
            end

            // ---- the vector unit's results ----
            if (vec_fin) begin
                acc <= u_acc;
                vco <= {u_ne, u_c};
                vcc <= {u_ch, u_cl};
                vce <= u_ce;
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
                state <= chain_vec ? S_VEC : run_on ? S_EXEC : S_IDLE;
                spread_r <= 1'b0;
                ir_r  <= im_q;
                pc    <= npc;
                npc   <= npc_n;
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
