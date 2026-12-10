// rv64imac_debug — a RISC-V External Debug Module (DM) for the rv64imac
// hart. It is a STANDALONE block: it is NOT yet wired into `rv64imac.v`
// (the hart-side debug mode, dcsr/dpc and triggers are a later, deliberate
// step), and this header is the integration contract that step follows.
//
// It is written from the ratified RISC-V Debug Specification (External
// Debug Support, the 0.13.2 / 1.0 line, CC-BY-4.0) and from this core's own
// style, and from nothing else. `dmstatus.version` reads 2 (0.13.2).
//
// ============================================================ What it is
//   A single-hart Debug Module. A Debug Transport Module (a JTAG DTM, say)
//   reaches it through the Debug Module Interface (DMI); the hart reaches
//   it through the hart-facing interface below. The DM holds the run
//   control (halt / resume / reset), the abstract-command engine (Access
//   Register of a halted hart, with an optional Program Buffer execution),
//   and the data and program-buffer registers.
//
// ========================================================= The DMI side
//   A simple request/response the DTM drives. One request is outstanding
//   at a time.
//     dmi_req_valid / dmi_req_ready   request handshake (accepted on a
//                                     rising edge where both are high)
//     dmi_req_addr [6:0]              DM register address (abits = 7)
//     dmi_req_op   [1:0]              0 nop, 1 read, 2 write
//     dmi_req_data [31:0]             write data
//     dmi_resp_valid / dmi_resp_ready response handshake
//     dmi_resp_data [31:0]            read data
//     dmi_resp_op   [1:0]             0 success (always, for a well-formed
//                                     access; the abstract-command "busy"
//                                     is a SEPARATE thing, polled through
//                                     abstractcs.busy, not the DMI op)
//
// ===================================================== The DM registers
//   Every register is 32 bits, at the spec's addresses. Counts here:
//   DATACOUNT data registers (default 2, enough for one 64-bit GPR/CSR —
//   data0 low, data1 high) and PROGBUFSIZE program-buffer words (default
//   8). DATACOUNT must be >= 2 so a 64-bit transfer has somewhere to land.
//
//     0x04 .. 0x04+DATACOUNT-1  data0..          abstract data
//     0x10  dmcontrol    dmactive(0), ndmreset(1), clrresethaltreq(2),
//                        setresethaltreq(3), hartreset(29), ackhavereset(28,
//                        W1), resumereq(30, W1), haltreq(31, W1, reads 0).
//                        hartsel/hasel are ignored: one hart.
//     0x11  dmstatus     version=2(3:0), authenticated(7)=1,
//                        hasresethaltreq(5)=1, any/allhalted(9:8),
//                        any/allrunning(11:10), any/allresumeack(17:16),
//                        any/allhavereset(19:18). Read-only.
//     0x12  hartinfo     dataaddr(11:0)=0x380, datasize(15:12)=DATACOUNT,
//                        dataaccess(16)=1, nscratch(23:20)=0. Read-only.
//                        The program buffer reaches the data registers at
//                        the memory-mapped `dataaddr` (see the hart side).
//     0x16  abstractcs   datacount(3:0), cmderr(10:8, W1C), busy(12),
//                        progbufsize(28:24). Read-only but for cmderr.
//     0x17  command      write-only; a write triggers an abstract command.
//     0x18  abstractauto autoexecdata(DATACOUNT-1:0),
//                        autoexecprogbuf(16+:PROGBUFSIZE). R/W.
//     0x20 .. 0x20+PROGBUFSIZE-1  progbuf0..   program buffer
//     0x40  haltsum0     bit0 = this hart halted. Read-only.
//
//   Abstract command (command, cmdtype in bits 31:24):
//     cmdtype 0  Access Register:
//       regno(15:0): 0x1000..0x101f a GPR, 0x0000..0x0fff a CSR (others are
//                    passed to the hart, which may raise an exception);
//       write(16), transfer(17), postexec(18), aarpostincrement(19),
//       aarsize(22:20): 2 = 32-bit (data0), 3 = 64-bit (data1:data0).
//       aarsize 4 (128-bit) and 0/1 are reported unsupported.
//     cmdtype 1 (Quick Access) and 2 (Access Memory) are reported
//       unsupported (cmderr = 2). System Bus Access is not implemented.
//
//   cmderr, set sticky on the first failure and cleared by writing 1s to
//   abstractcs.cmderr (W1C):
//       1 busy        — data/progbuf/command touched while busy
//       2 not supported — an unsupported cmdtype or aarsize
//       3 exception   — the hart raised an exception on the access or on
//                       program-buffer execution
//       4 halt/resume — a command issued while the hart was not halted
//   A command written while cmderr is already non-zero is ignored (the
//   debugger must clear cmderr first), as the spec requires.
//
// ======================================= The hart-facing interface
//                                         (THE INTEGRATION CONTRACT)
//   This is what the later round wires to rv64imac. The DM is the master.
//   The model is the spec's abstract-command engine: while the hart is
//   halted, the DM reads and writes its GPRs/CSRs through a register-access
//   port, and can ask it to execute the program buffer.
//
//   Run control (DM drives the outputs, the hart drives the inputs):
//     halt_req      out  request the hart to enter debug mode (level, held
//                        while dmcontrol.haltreq is set)
//     resume_req    out  request the hart to leave debug mode (level, held
//                        until the hart acknowledges)
//     haltonreset   out  dmcontrol resethaltreq: halt out of reset (level)
//     ndmreset      out  system reset request (level)
//     hartreset     out  this hart's reset request (level)
//     hart_halted   in   the hart is halted (in debug mode)
//     hart_running  in   the hart is running
//     resume_ack    in   the hart has resumed since resume_req (a pulse or
//                        a level; latched into dmstatus.allresumeack)
//     hart_havereset in  the hart has been reset (latched into
//                        dmstatus.allhavereset; cleared by ackhavereset)
//
//   Abstract register access (one transfer per handshake; the DM asserts
//   areg_valid only while the hart is halted):
//     areg_valid    out  a register access is requested
//     areg_write    out  1 write the register, 0 read it
//     areg_regno    out  [15:0] the spec regno (GPR/CSR as above)
//     areg_size     out  [2:0]  aarsize (2 or 3)
//     areg_wdata    out  [63:0] data to write ({data1,data0}); on a 32-bit
//                        write the hart takes the low 32 bits
//     areg_ready    in   the hart completed the access this cycle
//     areg_rdata    in   [63:0] the value read (captured into the data regs)
//     areg_except   in   the access raised an exception -> cmderr = 3
//
//   Program-buffer execution (postexec):
//     exec_valid    out  execute the program buffer
//     exec_ready    in   the hart finished executing it
//     exec_except   in   execution raised an exception -> cmderr = 3
//
//   The program buffer and data registers the hart sees while it executes
//   (the memory-mapped region hartinfo.dataaddr points at, and the
//   program-buffer fetch):
//     progbuf_flat  out  [PROGBUFSIZE*32-1:0] all program-buffer words
//     data_rd_flat  out  [DATACOUNT*32-1:0]   all data words (hart reads)
//     data_we_hart  in   [DATACOUNT-1:0]      per-word write enable
//     data_wr_hart  in   [DATACOUNT*32-1:0]   per-word write data
//   While an abstract command is in progress (abstractcs.busy = 1) the DMI
//   side refuses writes to the data and program-buffer registers, so the
//   hart has them to itself during execution — no arbitration is needed.
//
// ===================================================== What it does NOT do
//   No hart-side debug mode, dcsr/dpc, debug ROM, or triggers (the later
//   round). No System Bus Access, no Access Memory abstract command, no
//   Quick Access, no authentication, no multi-hart selection, no halt
//   groups. These are either reported unsupported through the registers or
//   left for integration, as noted above.

module rv64imac_debug #(
    // Number of abstract data registers. >= 2 so a 64-bit transfer fits.
    parameter DATACOUNT   = 2,
    // Number of program-buffer words.
    parameter PROGBUFSIZE = 8
) (
    input  wire                      clk,
    input  wire                      rst_n,

    // DMI — the DTM/JTAG side.
    input  wire                      dmi_req_valid,
    output wire                      dmi_req_ready,
    input  wire [6:0]                dmi_req_addr,
    input  wire [1:0]                dmi_req_op,
    input  wire [31:0]               dmi_req_data,
    output reg                       dmi_resp_valid,
    input  wire                      dmi_resp_ready,
    output reg  [31:0]               dmi_resp_data,
    output reg  [1:0]                dmi_resp_op,

    // Hart-facing — run control.
    output wire                      halt_req,
    output wire                      resume_req,
    output wire                      haltonreset,
    output wire                      ndmreset,
    output wire                      hartreset,
    input  wire                      hart_halted,
    input  wire                      hart_running,
    input  wire                      resume_ack,
    input  wire                      hart_havereset,

    // Hart-facing — abstract register access.
    output wire                      areg_valid,
    output wire                      areg_write,
    output wire [15:0]               areg_regno,
    output wire [2:0]                areg_size,
    output wire [63:0]               areg_wdata,
    input  wire                      areg_ready,
    input  wire [63:0]               areg_rdata,
    input  wire                      areg_except,

    // Hart-facing — program-buffer execution.
    output wire                      exec_valid,
    input  wire                      exec_ready,
    input  wire                      exec_except,

    // Hart-facing — the program buffer and data registers the hart sees.
    output wire [PROGBUFSIZE*32-1:0] progbuf_flat,
    output wire [DATACOUNT*32-1:0]   data_rd_flat,
    input  wire [DATACOUNT-1:0]      data_we_hart,
    input  wire [DATACOUNT*32-1:0]   data_wr_hart
);
    // DMI op and response codes.
    localparam [1:0] OP_READ  = 2'd1;
    localparam [1:0] OP_WRITE = 2'd2;
    localparam [1:0] RESP_OK  = 2'd0;

    // cmderr codes.
    localparam [2:0] ERR_NONE       = 3'd0;
    localparam [2:0] ERR_BUSY       = 3'd1;
    localparam [2:0] ERR_NOTSUP     = 3'd2;
    localparam [2:0] ERR_EXCEPT     = 3'd3;
    localparam [2:0] ERR_HALTRESUME = 3'd4;

    // Abstract-command engine states.
    localparam [1:0] ST_IDLE  = 2'd0;
    localparam [1:0] ST_START = 2'd1;
    localparam [1:0] ST_REG   = 2'd2;
    localparam [1:0] ST_EXEC  = 2'd3;

    // DM register addresses.
    localparam [6:0] ADDR_DATA0        = 7'h04;
    localparam [6:0] ADDR_DMCONTROL    = 7'h10;
    localparam [6:0] ADDR_DMSTATUS     = 7'h11;
    localparam [6:0] ADDR_HARTINFO     = 7'h12;
    localparam [6:0] ADDR_ABSTRACTCS   = 7'h16;
    localparam [6:0] ADDR_COMMAND      = 7'h17;
    localparam [6:0] ADDR_ABSTRACTAUTO = 7'h18;
    localparam [6:0] ADDR_PROGBUF0     = 7'h20;
    localparam [6:0] ADDR_HALTSUM0     = 7'h40;

    // The address the program buffer uses to reach the data registers.
    localparam [11:0] DATAADDR = 12'h380;

    // ---- State ----------------------------------------------------------
    reg        resp_pending;
    reg [31:0] data_r    [0:DATACOUNT-1];
    reg [31:0] progbuf_r [0:PROGBUFSIZE-1];

    reg        dmactive_r;
    reg        ndmreset_r;
    reg        hartreset_r;
    reg        resethaltreq_r;
    reg        haltreq_r;
    reg        resumereq_pending_r;
    reg        resumeack_r;
    reg        havereset_r;
    reg [31:0] abstractauto_r;

    reg [2:0]  cmderr_r;
    reg        busy_r;
    reg [1:0]  astate;

    // Latched command fields.
    reg [7:0]  cmd_type;
    reg [15:0] cmd_regno;
    reg [2:0]  cmd_aarsize;
    reg        cmd_write;
    reg        cmd_transfer;
    reg        cmd_postexec;
    reg        cmd_postinc;

    // ---- Run-control outputs -------------------------------------------
    assign halt_req    = dmactive_r & haltreq_r;
    assign resume_req  = dmactive_r & resumereq_pending_r;
    assign haltonreset = dmactive_r & resethaltreq_r;
    assign ndmreset    = dmactive_r & ndmreset_r;
    assign hartreset   = dmactive_r & hartreset_r;

    // ---- Abstract-command outputs --------------------------------------
    assign areg_valid = (astate == ST_REG);
    assign areg_write = cmd_write;
    assign areg_regno = cmd_regno;
    assign areg_size  = cmd_aarsize;
    assign areg_wdata = (cmd_aarsize == 3'd3) ? {data_r[1], data_r[0]}
                                              : {32'd0,     data_r[0]};
    assign exec_valid = (astate == ST_EXEC);

    // A read result is captured into the data registers on the cycle the
    // register-access handshake completes without an exception.
    wire cap_en = (astate == ST_REG) & areg_ready & ~cmd_write & ~areg_except;

    // ---- The program buffer and data registers the hart sees -----------
    genvar gi;
    generate
        for (gi = 0; gi < PROGBUFSIZE; gi = gi + 1) begin : g_pb_out
            assign progbuf_flat[gi*32 +: 32] = progbuf_r[gi];
        end
        for (gi = 0; gi < DATACOUNT; gi = gi + 1) begin : g_data_out
            assign data_rd_flat[gi*32 +: 32] = data_r[gi];
        end
    endgenerate

    // ---- DMI address decode --------------------------------------------
    wire [DATACOUNT-1:0]   dmi_data_hit;
    wire [PROGBUFSIZE-1:0] dmi_pb_hit;
    generate
        for (gi = 0; gi < DATACOUNT; gi = gi + 1) begin : g_data_hit
            assign dmi_data_hit[gi] = (dmi_req_addr == ADDR_DATA0 + gi);
        end
        for (gi = 0; gi < PROGBUFSIZE; gi = gi + 1) begin : g_pb_hit
            assign dmi_pb_hit[gi] = (dmi_req_addr == ADDR_PROGBUF0 + gi);
        end
    endgenerate
    wire is_data = |dmi_data_hit;
    wire is_pb   = |dmi_pb_hit;

    // The addressed data / program-buffer word, picked out of the flat
    // vector by a variable shift (the word index times 32). Used only when
    // the address is in range (is_data / is_pb), so an out-of-range shift
    // producing zero is harmless. A shift avoids both an unpacked array and
    // a variable part-select, neither of which the compiled simulator takes.
    wire [31:0] data_shamt = (dmi_req_addr - ADDR_DATA0)    << 5;
    wire [31:0] pb_shamt   = (dmi_req_addr - ADDR_PROGBUF0) << 5;
    wire [DATACOUNT*32-1:0]   data_sh = data_rd_flat >> data_shamt;
    wire [PROGBUFSIZE*32-1:0] pb_sh   = progbuf_flat >> pb_shamt;
    wire [31:0] data_rdsel = data_sh[31:0];
    wire [31:0] pb_rdsel   = pb_sh[31:0];

    // ---- Register readbacks (combinational) ----------------------------
    wire [31:0] dmcontrol_rb =
          (dmactive_r  ? 32'h1        : 32'h0)
        | (ndmreset_r  ? (32'h1 << 1) : 32'h0)
        | (hartreset_r ? (32'h1 << 29): 32'h0);

    wire [31:0] dmstatus_rb =
          32'd2                                                   // version 0.13.2
        | (32'h1 << 5)                                            // hasresethaltreq
        | (32'h1 << 7)                                            // authenticated
        | (hart_halted  ? ((32'h1 << 8)  | (32'h1 << 9))  : 32'h0)
        | (hart_running ? ((32'h1 << 10) | (32'h1 << 11)) : 32'h0)
        | (resumeack_r  ? ((32'h1 << 16) | (32'h1 << 17)) : 32'h0)
        | (havereset_r  ? ((32'h1 << 18) | (32'h1 << 19)) : 32'h0);

    wire [31:0] hartinfo_rb =
          {20'd0, DATAADDR}                                       // dataaddr
        | (DATACOUNT << 12)                                       // datasize
        | (32'h1 << 16);                                          // dataaccess

    wire [31:0] abstractcs_rb =
          DATACOUNT                                               // datacount (bits 3:0)
        | ({29'd0, cmderr_r} << 8)                                // cmderr
        | (busy_r ? (32'h1 << 12) : 32'h0)                        // busy
        | (PROGBUFSIZE << 24);                                    // progbufsize

    wire [31:0] haltsum0_rb = {31'd0, hart_halted};

    reg [31:0] rd_data;
    always @(*) begin
        if (dmi_req_addr == ADDR_DMCONTROL)         rd_data = dmcontrol_rb;
        else if (dmi_req_addr == ADDR_DMSTATUS)     rd_data = dmstatus_rb;
        else if (dmi_req_addr == ADDR_HARTINFO)     rd_data = hartinfo_rb;
        else if (dmi_req_addr == ADDR_ABSTRACTCS)   rd_data = abstractcs_rb;
        else if (dmi_req_addr == ADDR_ABSTRACTAUTO) rd_data = abstractauto_r;
        else if (dmi_req_addr == ADDR_HALTSUM0)     rd_data = haltsum0_rb;
        else if (is_data)                           rd_data = data_rdsel;
        else if (is_pb)                             rd_data = pb_rdsel;
        else                                        rd_data = 32'd0;
    end

    // ---- DMI handshake and autoexec detection --------------------------
    assign dmi_req_ready = (~resp_pending) | (resp_pending & dmi_resp_ready);
    wire dmi_acc = dmi_req_valid & dmi_req_ready;
    wire is_rw   = (dmi_req_op == OP_READ) | (dmi_req_op == OP_WRITE);

    wire [DATACOUNT-1:0]   data_auto = abstractauto_r[DATACOUNT-1:0] & dmi_data_hit;
    wire [PROGBUFSIZE-1:0] pb_auto   = abstractauto_r[16 +: PROGBUFSIZE] & dmi_pb_hit;
    wire auto_trigger = dmi_acc & is_rw & (|data_auto | |pb_auto);

    // ---- Data registers (one driver per word) --------------------------
    // Priority: reset / DM reset, then the read-result capture, then the
    // hart's write during program-buffer execution, then a DMI write while
    // not busy. These are mutually exclusive by the engine state, so the
    // priority is only a safety net.
    generate
        for (gi = 0; gi < DATACOUNT; gi = gi + 1) begin : g_data_reg
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n)
                    data_r[gi] <= 32'd0;
                else if (!dmactive_r)
                    data_r[gi] <= 32'd0;
                else if (cap_en && gi == 0)
                    data_r[gi] <= areg_rdata[31:0];
                else if (cap_en && gi == 1 && cmd_aarsize == 3'd3)
                    data_r[gi] <= areg_rdata[63:32];
                else if (busy_r && data_we_hart[gi])
                    data_r[gi] <= data_wr_hart[gi*32 +: 32];
                else if (!busy_r && dmi_acc && (dmi_req_op == OP_WRITE) && dmi_data_hit[gi])
                    data_r[gi] <= dmi_req_data;
            end
        end
        for (gi = 0; gi < PROGBUFSIZE; gi = gi + 1) begin : g_pb_reg
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n)
                    progbuf_r[gi] <= 32'd0;
                else if (!dmactive_r)
                    progbuf_r[gi] <= 32'd0;
                else if (!busy_r && dmi_acc && (dmi_req_op == OP_WRITE) && dmi_pb_hit[gi])
                    progbuf_r[gi] <= dmi_req_data;
            end
        end
    endgenerate

    // ---- The control block: DMI response, register writes, the abstract
    //      command engine, and the sticky run-control bits ----------------
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            resp_pending        <= 1'b0;
            dmi_resp_data       <= 32'd0;
            dmi_resp_op         <= RESP_OK;
            dmactive_r          <= 1'b0;
            ndmreset_r          <= 1'b0;
            hartreset_r         <= 1'b0;
            resethaltreq_r      <= 1'b0;
            haltreq_r           <= 1'b0;
            resumereq_pending_r <= 1'b0;
            resumeack_r         <= 1'b0;
            havereset_r         <= 1'b0;
            abstractauto_r      <= 32'd0;
            cmderr_r            <= ERR_NONE;
            busy_r              <= 1'b0;
            astate              <= ST_IDLE;
            cmd_type            <= 8'd0;
            cmd_regno           <= 16'd0;
            cmd_aarsize         <= 3'd0;
            cmd_write           <= 1'b0;
            cmd_transfer        <= 1'b0;
            cmd_postexec        <= 1'b0;
            cmd_postinc         <= 1'b0;
        end else begin
            // DMI response: consume first, then possibly accept a new one.
            if (resp_pending & dmi_resp_ready)
                resp_pending <= 1'b0;

            // The abstract-command engine. It runs only while the DM is
            // active; its completion writes cmderr and clears busy.
            if (dmactive_r) begin
                case (astate)
                    ST_START: begin
                        if (!hart_halted) begin
                            if (cmderr_r == ERR_NONE) cmderr_r <= ERR_HALTRESUME;
                            busy_r <= 1'b0;
                            astate <= ST_IDLE;
                        end else if (cmd_type != 8'd0) begin
                            // Only Access Register (cmdtype 0) is supported.
                            if (cmderr_r == ERR_NONE) cmderr_r <= ERR_NOTSUP;
                            busy_r <= 1'b0;
                            astate <= ST_IDLE;
                        end else if (cmd_aarsize < 3'd2 || cmd_aarsize > 3'd3) begin
                            // Only 32- and 64-bit register transfers.
                            if (cmderr_r == ERR_NONE) cmderr_r <= ERR_NOTSUP;
                            busy_r <= 1'b0;
                            astate <= ST_IDLE;
                        end else if (cmd_transfer) begin
                            astate <= ST_REG;
                        end else if (cmd_postexec) begin
                            astate <= ST_EXEC;
                        end else begin
                            busy_r <= 1'b0;
                            astate <= ST_IDLE;
                        end
                    end
                    ST_REG: begin
                        if (areg_ready) begin
                            if (areg_except) begin
                                if (cmderr_r == ERR_NONE) cmderr_r <= ERR_EXCEPT;
                                busy_r <= 1'b0;
                                astate <= ST_IDLE;
                            end else begin
                                // The read result is captured by the data
                                // register block via cap_en.
                                if (cmd_postinc) cmd_regno <= cmd_regno + 16'd1;
                                if (cmd_postexec) begin
                                    astate <= ST_EXEC;
                                end else begin
                                    busy_r <= 1'b0;
                                    astate <= ST_IDLE;
                                end
                            end
                        end
                    end
                    ST_EXEC: begin
                        if (exec_ready) begin
                            if (exec_except && cmderr_r == ERR_NONE)
                                cmderr_r <= ERR_EXCEPT;
                            busy_r <= 1'b0;
                            astate <= ST_IDLE;
                        end
                    end
                    default: astate <= ST_IDLE;
                endcase
            end

            // Accept a DMI request.
            if (dmi_acc) begin
                resp_pending  <= 1'b1;
                dmi_resp_op   <= RESP_OK;
                dmi_resp_data <= rd_data;

                // A data / program-buffer access while busy is an error;
                // the write itself is dropped by the per-word blocks.
                if (dmactive_r & busy_r & (is_data | is_pb) & is_rw) begin
                    if (cmderr_r == ERR_NONE) cmderr_r <= ERR_BUSY;
                end

                if (dmi_req_op == OP_WRITE) begin
                    if (dmi_req_addr == ADDR_DMCONTROL) begin
                        dmactive_r <= dmi_req_data[0];
                        if (dmactive_r | dmi_req_data[0]) begin
                            ndmreset_r  <= dmi_req_data[1];
                            hartreset_r <= dmi_req_data[29];
                            haltreq_r   <= dmi_req_data[31];
                            if (dmi_req_data[2]) resethaltreq_r <= 1'b0; // clr
                            if (dmi_req_data[3]) resethaltreq_r <= 1'b1; // set
                            if (dmi_req_data[30]) begin                  // resumereq
                                resumereq_pending_r <= 1'b1;
                                resumeack_r         <= 1'b0;
                            end
                            if (dmi_req_data[28]) havereset_r <= 1'b0;   // ackhavereset
                        end
                        if (!dmi_req_data[0]) begin
                            // dmactive -> 0 resets the DM (dmactive itself is
                            // cleared above). data and progbuf clear in their
                            // own blocks while dmactive is low.
                            ndmreset_r          <= 1'b0;
                            hartreset_r         <= 1'b0;
                            resethaltreq_r      <= 1'b0;
                            haltreq_r           <= 1'b0;
                            resumereq_pending_r <= 1'b0;
                            resumeack_r         <= 1'b0;
                            havereset_r         <= 1'b0;
                            abstractauto_r      <= 32'd0;
                            cmderr_r            <= ERR_NONE;
                            busy_r              <= 1'b0;
                            astate              <= ST_IDLE;
                        end
                    end else if (dmactive_r) begin
                        if (dmi_req_addr == ADDR_ABSTRACTCS) begin
                            // cmderr is W1C; everything else is read-only.
                            if (!busy_r)
                                cmderr_r <= cmderr_r & ~dmi_req_data[10:8];
                        end else if (dmi_req_addr == ADDR_ABSTRACTAUTO) begin
                            if (!busy_r) abstractauto_r <= dmi_req_data;
                        end else if (dmi_req_addr == ADDR_COMMAND) begin
                            if (busy_r) begin
                                if (cmderr_r == ERR_NONE) cmderr_r <= ERR_BUSY;
                            end else if (cmderr_r == ERR_NONE) begin
                                // Latch and launch.
                                cmd_type     <= dmi_req_data[31:24];
                                cmd_write    <= dmi_req_data[16];
                                cmd_transfer <= dmi_req_data[17];
                                cmd_postexec <= dmi_req_data[18];
                                cmd_postinc  <= dmi_req_data[19];
                                cmd_aarsize  <= dmi_req_data[22:20];
                                cmd_regno    <= dmi_req_data[15:0];
                                busy_r       <= 1'b1;
                                astate       <= ST_START;
                            end
                            // cmderr != 0: the command is ignored.
                        end
                    end
                end

                // abstractauto: a data / program-buffer access with its
                // autoexec bit set re-runs the latched command.
                if (auto_trigger & dmactive_r & ~busy_r & (cmderr_r == ERR_NONE)) begin
                    busy_r <= 1'b1;
                    astate <= ST_START;
                end
            end

            // Sticky run-control bits from the hart.
            if (dmactive_r) begin
                if (resume_ack) begin
                    resumeack_r         <= 1'b1;
                    resumereq_pending_r <= 1'b0;
                end
                if (hart_havereset)
                    havereset_r <= 1'b1;
            end
        end
    end

    // dmi_resp_valid tracks resp_pending.
    always @(*) dmi_resp_valid = resp_pending;

endmodule
