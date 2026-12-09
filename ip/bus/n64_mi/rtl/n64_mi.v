// n64_mi — the Nintendo 64's MIPS Interface: the interrupt flags, their
// masks, the mode register and the version.
//
// What it does
//   Four registers on the register port of docs/n64.md §3.2, at
//   0430_0000, as the n64brew wiki's MIPS Interface page gives them:
//
//     00  MI_MODE       read: RepeatCount[6:0], Repeat (7), EBus (8),
//                       Upper (9). Write: RepeatCount[6:0]; clear and
//                       set Repeat (7, 8), EBus (9, 10), Upper (12, 13);
//                       bit 11 clears the RDP's interrupt.
//     04  MI_VERSION    0202_0102, what most consoles report.
//     08  MI_INTERRUPT  SP, SI, AI, VI, PI, DP in bits 0 to 5.
//     0C  MI_MASK       read: the six masks. Write: a clear and a set
//                       bit for each, clear in the even bit.
//
//   Writing both the set and the clear bit of a pair changes nothing.
//   Only the register number is decoded: the block is mirrored every
//   sixteen bytes.
//
//   The flags are not stored here. Each block holds its own interrupt
//   as a level on `irq_in` until software clears it at that block, and
//   MI_INTERRUPT reads the six levels. `cpu_irq` is high while any flag
//   whose mask is set is high — so enabling a mask on a flag already
//   raised interrupts at once, as the wiki says it does — and goes to
//   the processor's Int0. The RDP's flag is the one cleared from here:
//   `dp_clear` pulses on a write of MI_MODE with bit 11 set.
//
//   Repeat mode (the "init mode" that makes one RDRAM write repeat) is
//   armed and counted here and done on the path between the processor
//   and RDRAM, which is `n64_rdram_cpu`: `rep` and `rep_count` go
//   there, and its pulse on `rep_used`, when a write to RDRAM
//   has been repeated, disarms the mode — "automatically cleared after
//   a single write", as the wiki has it. A write to anything that is
//   not RDRAM leaves it armed.
//
// What it does not do
//   EBus mode (the ninth bits on the processor's bus) and Upper mode
//   ("RDRAM register mode") are held and read back and change nothing:
//   both act on the path between the processor and RDRAM, and that
//   path here knows neither.
module n64_mi #(
    parameter SS_ENABLE = 0             // 1: wire up the save-state port
) (
    input  wire        clk,
    input  wire        rst_n,

    input  wire        reg_req,
    input  wire        reg_we,
    input  wire [19:2] reg_addr,
    input  wire [31:0] reg_wdata,
    output wire        reg_ready,
    output wire [31:0] reg_rdata,

    // SP, SI, AI, VI, PI, DP: each block's interrupt, a level.
    input  wire [5:0]  irq_in,
    // To the processor's Int0.
    output wire        cpu_irq,
    // One cycle: clear the RDP's interrupt.
    output wire        dp_clear,
    // Repeat mode: armed, and its count of bytes less one, for whoever
    // writes RDRAM for the processor; and that block's pulse when a
    // write has used it up.
    output wire        rep,
    output wire [6:0]  rep_count,
    input  wire        rep_used,

    // Save-state. `ss_o` is every functional flip-flop of this block —
    // the mode register's flags and count, the mask, the RDP-clear pulse,
    // and the register port's `ack`/`rdata` latches — concatenated in the
    // order documented at the `SS_*` localparams below. To restore, drive
    // `ss_i` with a value read from `ss_o` and hold `ss_we` high: while it
    // is high the block is frozen and its ordinary updates are suppressed,
    // so the state loads on the `ss_we` edge and stays at `ss_i`. There is
    // no RAM here, so the whole state rides `ss_o`. Everything is
    // parameter-gated: with `SS_ENABLE` zero `ss_we` does nothing, so a
    // consumer that leaves it off pays nothing.
    output wire [49:0] ss_o,
    input  wire [49:0] ss_i,
    input  wire        ss_we
);
    // Save-state layout: the `ss_o` concatenation, low bits first, matches
    // the restore branch in the main block below.
    localparam SS_ACK    = 0;                   // ack            (1)
    localparam SS_RDATA  = SS_ACK + 1;          // rdata          (32)
    localparam SS_RCNT   = SS_RDATA + 32;       // repeat_count   (7)
    localparam SS_RMODE  = SS_RCNT + 7;         // repeat_mode    (1)
    localparam SS_EBUS   = SS_RMODE + 1;        // ebus_mode      (1)
    localparam SS_UPPER  = SS_EBUS + 1;         // upper_mode     (1)
    localparam SS_MASK   = SS_UPPER + 1;        // mask           (6)
    localparam SS_DPC    = SS_MASK + 6;         // dp_clear_q     (1)
    localparam SS_W      = SS_DPC + 1;          // 50
    wire ss_load = (SS_ENABLE != 0) & ss_we;

    localparam [31:0] VERSION = 32'h0202_0102;

    reg        ack;
    reg [31:0] rdata;
    reg [6:0]  repeat_count;
    reg        repeat_mode;
    reg        ebus_mode;
    reg        upper_mode;
    reg [5:0]  mask;
    reg        dp_clear_q;

    wire       go  = reg_req && !ack;
    wire [1:0] num = reg_addr[3:2];

    assign reg_ready = ack;
    assign reg_rdata = rdata;
    assign cpu_irq   = |(irq_in & mask);
    assign dp_clear  = dp_clear_q;
    assign rep       = repeat_mode;
    assign rep_count = repeat_count;

    // The whole state on `ss_o`, in the order the restore branch below
    // repeats.
    assign ss_o[SS_ACK   +: 1]  = ack;
    assign ss_o[SS_RDATA +: 32] = rdata;
    assign ss_o[SS_RCNT  +: 7]  = repeat_count;
    assign ss_o[SS_RMODE +: 1]  = repeat_mode;
    assign ss_o[SS_EBUS  +: 1]  = ebus_mode;
    assign ss_o[SS_UPPER +: 1]  = upper_mode;
    assign ss_o[SS_MASK  +: 6]  = mask;
    assign ss_o[SS_DPC   +: 1]  = dp_clear_q;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ack          <= 1'b0;
            rdata        <= 32'd0;
            repeat_count <= 7'd0;
            repeat_mode  <= 1'b0;
            ebus_mode    <= 1'b0;
            upper_mode   <= 1'b0;
            mask         <= 6'd0;
            dp_clear_q   <= 1'b0;
        end else if (ss_load) begin
            // A restore loads every flop from `ss_i`, in the `ss_o` order.
            ack          <= ss_i[SS_ACK   +: 1];
            rdata        <= ss_i[SS_RDATA +: 32];
            repeat_count <= ss_i[SS_RCNT  +: 7];
            repeat_mode  <= ss_i[SS_RMODE +: 1];
            ebus_mode    <= ss_i[SS_EBUS  +: 1];
            upper_mode   <= ss_i[SS_UPPER +: 1];
            mask         <= ss_i[SS_MASK  +: 6];
            dp_clear_q   <= ss_i[SS_DPC   +: 1];
        end else begin
            ack        <= go;
            dp_clear_q <= 1'b0;
            if (rep_used) repeat_mode <= 1'b0;
            if (go && !reg_we) begin
                case (num)
                    2'd0: rdata <= {22'd0, upper_mode, ebus_mode, repeat_mode,
                                    repeat_count};
                    2'd1: rdata <= VERSION;
                    2'd2: rdata <= {26'd0, irq_in};
                    default: rdata <= {26'd0, mask};
                endcase
            end
            if (go && reg_we) begin
                if (num == 2'd0) begin
                    repeat_count <= reg_wdata[6:0];
                    if (reg_wdata[8:7] == 2'b01) repeat_mode <= 1'b0;
                    if (reg_wdata[8:7] == 2'b10) repeat_mode <= 1'b1;
                    if (reg_wdata[10:9] == 2'b01) ebus_mode <= 1'b0;
                    if (reg_wdata[10:9] == 2'b10) ebus_mode <= 1'b1;
                    if (reg_wdata[13:12] == 2'b01) upper_mode <= 1'b0;
                    if (reg_wdata[13:12] == 2'b10) upper_mode <= 1'b1;
                    dp_clear_q <= reg_wdata[11];
                end
                if (num == 2'd3) begin
                    if (reg_wdata[1:0] == 2'b01) mask[0] <= 1'b0;
                    if (reg_wdata[1:0] == 2'b10) mask[0] <= 1'b1;
                    if (reg_wdata[3:2] == 2'b01) mask[1] <= 1'b0;
                    if (reg_wdata[3:2] == 2'b10) mask[1] <= 1'b1;
                    if (reg_wdata[5:4] == 2'b01) mask[2] <= 1'b0;
                    if (reg_wdata[5:4] == 2'b10) mask[2] <= 1'b1;
                    if (reg_wdata[7:6] == 2'b01) mask[3] <= 1'b0;
                    if (reg_wdata[7:6] == 2'b10) mask[3] <= 1'b1;
                    if (reg_wdata[9:8] == 2'b01) mask[4] <= 1'b0;
                    if (reg_wdata[9:8] == 2'b10) mask[4] <= 1'b1;
                    if (reg_wdata[11:10] == 2'b01) mask[5] <= 1'b0;
                    if (reg_wdata[11:10] == 2'b10) mask[5] <= 1'b1;
                end
            end
        end
    end
endmodule
