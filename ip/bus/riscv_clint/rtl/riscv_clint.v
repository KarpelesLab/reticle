// riscv_clint — the RISC-V core-local interruptor in the SiFive CLINT
// layout: one ACLINT MSWI device and one ACLINT MTIMER device side by
// side, which is what `riscv,clint0` in a device tree names and what
// OpenSBI and Linux drive.
//
// Specified from the RISC-V Advanced Core Local Interruptor
// Specification, 1.0-rc4 of 10 January 2022 (riscv-aclint, CC-BY-4.0).
// README.md says which statements are that document's and which are
// this block's own choices.
//
// Register map (byte offsets in a 64 KiB window)
//
//   0x0000 + 4*h   msip[h]      32 bits, bit 0 only, the rest read zero
//   0x4000 + 8*h   mtimecmp[h]  64 bits
//   0xBFF8         mtime        64 bits
//
//   for harts h = 0 .. HARTS-1. Anything else reads zero and ignores a
//   write. Every register is written a byte lane at a time under `be`,
//   so a 32-bit store to either half of a 64-bit register writes that
//   half and a 64-bit store writes the whole register in one clock.
//
// The bus
//   A slave on the request/ready handshake of `rv32imac`, widened to
//   64 bits: the master holds `req`, `we`, `addr`, `wdata` and `be`
//   until a rising edge sees `ready`, and that edge is the transfer.
//   `addr` is a byte address whose low three bits are ignored; `be`
//   selects the byte lanes of the doubleword. This block answers every
//   access after one wait state: the edge that sees `req` with `ready`
//   low performs the access and raises `ready` with `rdata`, and the
//   next edge is the transfer. Nothing in this block has a read side
//   effect, so `be` matters only to writes here.
//
// Time
//   `mtime` counts up by one on every clock in which `tick` is high, so
//   the timebase frequency a device tree states is whatever the platform
//   drives `tick` at (tie it high for the clock rate). A write to
//   `mtime` in the clock of a tick takes the written bytes and drops
//   that tick.
//
//   `mtime_o` is the counter itself, for the `time` CSR of every hart:
//   ACLINT has one MTIME per MTIMER, so every hart sees the same value.
//
// Interrupts
//   `mtip[h]` is high while mtime >= mtimecmp[h], compared unsigned, and
//   is registered: it follows a change of either register one clock
//   later. `msip[h]` is the register's bit 0, directly.
module riscv_clint #(
    // Harts served: msip and mtimecmp registers, and interrupt lines.
    parameter HARTS = 1
) (
    input  wire              clk,
    input  wire              rst_n,

    input  wire              req,
    input  wire              we,
    input  wire [15:0]       addr,
    input  wire [63:0]       wdata,
    input  wire [7:0]        be,
    output reg  [63:0]       rdata,
    output reg               ready,

    // The timebase: mtime counts the clocks in which this is high.
    input  wire              tick,

    output wire [HARTS-1:0]  msip,
    output wire [HARTS-1:0]  mtip,
    output wire [63:0]       mtime_o
);
    // Doubleword addresses of the compare registers and of mtime.
    localparam [12:0] CMP_DW   = 13'h0800;
    localparam [12:0] MTIME_DW = 13'h17FF;

    reg [63:0] mtime;

    wire [12:0] dw     = addr[15:3];
    wire        action = req && !ready;
    wire        wr     = action && we;

    // The byte lanes `be` selects, as a bit mask.
    wire [63:0] mask = {{8{be[7]}}, {8{be[6]}}, {8{be[5]}}, {8{be[4]}},
                        {8{be[3]}}, {8{be[2]}}, {8{be[1]}}, {8{be[0]}}};

    assign mtime_o = mtime;

    // A read is the OR of every register's contribution, each zero
    // unless `dw` addresses it: part[64*h +: 64] is hart h's, and rd's
    // bit b the OR of bit b of every part.
    wire [64*HARTS-1:0] part;
    wire [63:0]         rd;

    genvar h, b;
    generate
        for (h = 0; h < HARTS; h = h + 1) begin : hart
            // msip[h] is word h: doubleword h/2, the half h%2.
            localparam [12:0] SW_DW = h / 2;
            localparam        HALF  = h % 2;
            localparam [12:0] CMP   = CMP_DW + h;

            reg [63:0] cmp;
            reg        sw;
            reg        tip;

            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    cmp <= {64{1'b1}};
                    sw  <= 1'b0;
                    tip <= 1'b0;
                end else begin
                    if (wr && dw == SW_DW && be[4*HALF])
                        sw <= wdata[32*HALF];
                    if (wr && dw == CMP)
                        cmp <= (cmp & ~mask) | (wdata & mask);
                    tip <= mtime >= cmp;
                end
            end

            assign msip[h] = sw;
            assign mtip[h] = tip;
            assign part[64*h +: 64] = ((dw == CMP) ? cmp : 64'd0)
                | ((dw == SW_DW) ? ({63'd0, sw} << (32*HALF)) : 64'd0);
        end
        for (b = 0; b < 64; b = b + 1) begin : bit_or
            wire [HARTS-1:0] column;
            for (h = 0; h < HARTS; h = h + 1) begin : of
                assign column[h] = part[64*h + b];
            end
            assign rd[b] = (|column) | (dw == MTIME_DW && mtime[b]);
        end
    endgenerate

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ready <= 1'b0;
            rdata <= 64'd0;
            mtime <= 64'd0;
        end else begin
            ready <= action;
            if (action)
                rdata <= we ? 64'd0 : rd;

            if (wr && dw == MTIME_DW && be != 8'd0)
                mtime <= (mtime & ~mask) | (wdata & mask);
            else if (tick)
                mtime <= mtime + 64'd1;
        end
    end
endmodule
