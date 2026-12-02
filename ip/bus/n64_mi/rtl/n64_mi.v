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
module n64_mi (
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
    input  wire        rep_used
);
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
