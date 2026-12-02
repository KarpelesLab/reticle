// n64_rdram — the Nintendo 64's RDRAM as its clients see it, on SDRAM,
// and the RI's registers.
//
// What it does
//   Everything in the console that touches RDRAM is a client here, on
//   the port docs/n64.md §3.3 defines: a command (read or write, a
//   sixteen-bit word address in the console's 8 MiB, one to sixteen
//   words that never cross a 512-word row), the write data behind it
//   with its own handshake, and the read data back in order with a
//   `last` flag and no ready. Port `p` is bits `[p*W +: W]` of each
//   packed vector.
//
//   The clients are arbitrated onto ONE client port of `sdram_burst`
//   (the `m_*` side), by fixed priority: port 0 first. The console
//   gives port 0 to the VI, which has a deadline, and the last port to
//   the processor, which is the one client that can simply wait. One
//   transaction is in flight at a time: a command is granted, passed
//   down, its write beats or read words passed through, and only then
//   is the next one looked at. That is what keeps the clients' accesses
//   in one order, which `sdram_burst` promises within a port and not
//   between ports.
//
//   A grant is registered: `cmd_ready` rises for one cycle, only after
//   the port has been seen asking, and the command taken is the one on
//   the port in that cycle. A client raises `cmd_valid` and holds it; a
//   client that waits for `cmd_ready` before asking waits for ever. (A
//   port that stops asking before its grant simply loses it.)
//
//   The byte order is the console's. The machine is big-endian:
//   `wr_be[1]` and bits 15:8 of a word are the byte at the lower
//   address. A word is stored in the SDRAM as it stands, so an SDRAM
//   word's bits 15:8 are the lower address too, and an image written
//   into the SDRAM from outside (a loader, a testbench) must be laid
//   out that way.
//
//   The address is the console's: RDRAM's word `a` is the SDRAM's word
//   SDRAM_BASE + a. With EXPANSION clear the console has 4 MiB, and an
//   access above them is what the wiki's RDRAM Interface page describes
//   for memory no module answers: a read returns zeros, a write is
//   dropped, and RI_ERROR's Ack bit is set.
//
//   The RI's eight registers are on the register port of docs/n64.md
//   §3.2. They are registers and nothing else here — there is no
//   Rambus channel behind them — but they hold what software writes
//   and read back what the wiki's page says they read, so that boot
//   code which skips RDRAM initialisation when RI_SELECT is non-zero
//   finds what the boot stub left there.
//
// What it does not do
//   The ninth bit. A word on the port is 18 bits; bits 17:16 are the
//   ninth bits of its two bytes, which only the RDP and the VI's filter
//   use. NOTHING STORES THEM YET: they read as zero and a write of them
//   is dropped. The SDRAM region for them is reserved (README.md), and
//   they are to be built with the first client that needs them.
//
//   No reordering, no overlap: a second client waits for the whole of
//   the first one's transaction, including the SDRAM's latency. That is
//   correct and slow, and is the first thing to change when speed
//   matters.
//
//   RI_BANK_STATUS reads zero and RI_REFRESH's bank bit does not
//   oscillate: there are no banks to track. MI's repeat ("init") mode
//   does not reach here.
module n64_rdram #(
    // Clients. Port 0 has the highest priority.
    parameter NPORTS      = 7,
    // 1: 8 MiB, the console with an Expansion Pak. 0: 4 MiB.
    parameter EXPANSION   = 1,
    // Where RDRAM's word 0 is in the SDRAM. A multiple of 512, so that a
    // burst inside one of the console's rows is inside one SDRAM row.
    parameter [23:0] SDRAM_BASE = 24'h000000,
    // The packed ports' widths, for the manifest.
    parameter ADDR_BITS   = NPORTS * 22,
    parameter LEN_BITS    = NPORTS * 4,
    parameter DATA_BITS   = NPORTS * 18,
    parameter BE_BITS     = NPORTS * 2
) (
    input  wire                 clk,
    input  wire                 rst_n,

    // The clients, packed.
    input  wire [NPORTS-1:0]    cmd_valid,
    output wire [NPORTS-1:0]    cmd_ready,
    input  wire [NPORTS-1:0]    cmd_we,
    input  wire [ADDR_BITS-1:0] cmd_addr,
    input  wire [LEN_BITS-1:0]  cmd_len,
    input  wire [NPORTS-1:0]    wr_valid,
    output wire [NPORTS-1:0]    wr_ready,
    input  wire [DATA_BITS-1:0] wr_data,
    input  wire [BE_BITS-1:0]   wr_be,
    output wire [NPORTS-1:0]    rd_valid,
    output wire [DATA_BITS-1:0] rd_data,
    output wire [NPORTS-1:0]    rd_last,

    // One client port of sdram_burst.
    output wire                 m_cmd_valid,
    input  wire                 m_cmd_ready,
    output wire                 m_cmd_we,
    output wire [23:0]          m_cmd_addr,
    output wire [3:0]           m_cmd_len,
    output wire                 m_wr_valid,
    input  wire                 m_wr_ready,
    output wire [15:0]          m_wr_data,
    output wire [1:0]           m_wr_be,
    input  wire                 m_rd_valid,
    input  wire [15:0]          m_rd_data,
    input  wire                 m_rd_last,

    // The RI's registers, at 0470_0000.
    input  wire                 reg_req,
    input  wire                 reg_we,
    input  wire [19:2]          reg_addr,
    input  wire [31:0]          reg_wdata,
    output wire                 reg_ready,
    output wire [31:0]          reg_rdata,

    // A pulse from whoever decodes the processor's bus: an access to
    // 0080_0000-03EF_FFFF, which sets RI_ERROR's Over bit.
    input  wire                 over_range
);
    localparam PW = (NPORTS <= 2) ? 1 : $clog2(NPORTS);

    localparam [2:0] S_IDLE  = 3'd0,   // nobody granted
                     S_GRANT = 3'd1,   // cmd_ready is up for one cycle
                     S_CMD   = 3'd2,   // the command, to the SDRAM
                     S_WR    = 3'd3,   // write beats, passed down
                     S_RD    = 3'd4,   // read words, passed up
                     S_SINK  = 3'd5,   // write beats nobody stores
                     S_ZERO  = 3'd6;   // read words nobody holds

    reg  [2:0]        state;
    reg  [PW-1:0]     who;        // the granted port
    reg  [NPORTS-1:0] grant;      // the same, one-hot: cmd_ready
    reg               c_we;
    reg  [21:0]       c_addr;
    reg  [3:0]        c_len;
    reg  [3:0]        left;       // beats still to go, minus one
    reg               err_ack;    // RI_ERROR bit 0
    reg               err_over;   // RI_ERROR bit 2

    // The highest-priority port that is asking.
    reg  [PW-1:0]     pick;
    reg               any;
    integer           i;
    always @* begin
        pick = {PW{1'b0}};
        any  = 1'b0;
        for (i = NPORTS - 1; i >= 0; i = i - 1) begin
            if (cmd_valid[i]) begin
                pick = i[PW-1:0];
                any  = 1'b1;
            end
        end
    end

    // The granted port's side of each packed vector.
    wire [21:0] g_addr     = cmd_addr[who * 22 +: 22];
    wire [3:0]  g_len      = cmd_len[who * 4 +: 4];
    wire        g_we       = cmd_we[who];
    wire        g_valid    = cmd_valid[who];
    wire        g_wr_valid = wr_valid[who];
    wire [15:0] g_wr_data  = wr_data[who * 18 +: 16];
    wire [1:0]  g_wr_be    = wr_be[who * 2 +: 2];

    // Without the Expansion Pak the upper 4 MiB answer nothing.
    wire        absent     = (EXPANSION == 0) && g_addr[21];

    assign cmd_ready   = grant;

    assign m_cmd_valid = (state == S_CMD);
    assign m_cmd_we    = c_we;
    assign m_cmd_addr  = SDRAM_BASE + {2'b00, c_addr};
    assign m_cmd_len   = c_len;
    assign m_wr_valid  = (state == S_WR) && g_wr_valid;
    assign m_wr_data   = g_wr_data;
    assign m_wr_be     = g_wr_be;

    wire wr_take = (state == S_WR) ? m_wr_ready : (state == S_SINK);
    wire rd_give = (state == S_RD) ? m_rd_valid : (state == S_ZERO);
    wire rd_end  = (state == S_RD) ? m_rd_last  : (left == 4'd0);

    genvar p;
    generate
        for (p = 0; p < NPORTS; p = p + 1) begin : port
            wire mine = (who == p);
            assign wr_ready[p] = mine && wr_take;
            assign rd_valid[p] = mine && rd_give;
            assign rd_last[p]  = mine && rd_give && rd_end;
            // The ninth bits are not stored: they read as zero.
            assign rd_data[p * 18 +: 18] =
                (state == S_RD) ? {2'b00, m_rd_data} : 18'd0;
        end
    endgenerate

    reg set_ack;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state   <= S_IDLE;
            who     <= {PW{1'b0}};
            grant   <= {NPORTS{1'b0}};
            c_we    <= 1'b0;
            c_addr  <= 22'd0;
            c_len   <= 4'd0;
            left    <= 4'd0;
            set_ack <= 1'b0;
        end else begin
            set_ack <= 1'b0;
            case (state)
                S_IDLE: begin
                    if (any) begin
                        who   <= pick;
                        grant <= {{(NPORTS-1){1'b0}}, 1'b1} << pick;
                        state <= S_GRANT;
                    end
                end
                S_GRANT: begin
                    grant <= {NPORTS{1'b0}};
                    if (g_valid) begin
                        c_we   <= g_we;
                        c_addr <= g_addr;
                        c_len  <= g_len;
                        left   <= g_len;
                        if (absent) begin
                            set_ack <= 1'b1;
                            state   <= g_we ? S_SINK : S_ZERO;
                        end else begin
                            state   <= S_CMD;
                        end
                    end else begin
                        state <= S_IDLE;
                    end
                end
                S_CMD: begin
                    if (m_cmd_ready)
                        state <= c_we ? S_WR : S_RD;
                end
                S_WR: begin
                    if (g_wr_valid && m_wr_ready) begin
                        left <= left - 4'd1;
                        if (left == 4'd0)
                            state <= S_IDLE;
                    end
                end
                S_SINK: begin
                    if (g_wr_valid) begin
                        left <= left - 4'd1;
                        if (left == 4'd0)
                            state <= S_IDLE;
                    end
                end
                S_RD: begin
                    if (m_rd_valid && m_rd_last)
                        state <= S_IDLE;
                end
                S_ZERO: begin
                    left <= left - 4'd1;
                    if (left == 4'd0)
                        state <= S_IDLE;
                end
                default: state <= S_IDLE;
            endcase
        end
    end

    // ------------------------------------------------------------------
    // The RI's registers
    // ------------------------------------------------------------------
    // The block's megabyte is mirrored every 0x20 bytes (the wiki's
    // Memory map gives the mask 001F_FFE0), so only the register number
    // is decoded.
    reg         ack;
    reg  [31:0] rdata;
    reg  [3:0]  ri_mode;       // STOP_R, STOP_T, OP_MODE
    reg  [6:0]  ri_config;     // AutoCC, CC[5:0]
    reg  [7:0]  ri_select;     // TSEL, RSEL
    reg  [22:0] ri_refresh;    // MultiBank, Opt, En, Bank, the two delays
    reg  [3:0]  ri_latency;

    wire        go  = reg_req && !ack;
    wire [2:0]  num = reg_addr[4:2];

    assign reg_ready = ack;
    assign reg_rdata = rdata;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ack        <= 1'b0;
            rdata      <= 32'd0;
            ri_mode    <= 4'd0;
            ri_config  <= 7'd0;
            ri_select  <= 8'd0;
            ri_refresh <= 23'd0;
            ri_latency <= 4'hF;
            err_ack    <= 1'b0;
            err_over   <= 1'b0;
        end else begin
            ack <= go;
            if (set_ack)
                err_ack <= 1'b1;
            if (over_range)
                err_over <= 1'b1;
            if (go && !reg_we) begin
                case (num)
                    3'd0: rdata <= {28'd0, ri_mode};
                    3'd1: rdata <= {25'd0, ri_config};
                    // Meant to be write-only; what a read returns is a
                    // collection of other registers' bits.
                    3'd2: rdata <= {27'd0, ri_select[4], ri_mode[3], 2'b11, err_ack};
                    3'd3: rdata <= {24'd0, ri_select};
                    3'd4: rdata <= {9'd0, ri_refresh};
                    3'd5: rdata <= {28'd0, ri_latency};
                    3'd6: rdata <= {29'd0, err_over, 1'b0, err_ack};
                    default: rdata <= 32'd0;
                endcase
            end
            if (go && reg_we) begin
                case (num)
                    3'd0: ri_mode    <= reg_wdata[3:0];
                    3'd1: ri_config  <= reg_wdata[6:0];
                    3'd3: ri_select  <= reg_wdata[7:0];
                    3'd4: ri_refresh <= reg_wdata[22:0];
                    3'd5: ri_latency <= reg_wdata[3:0];
                    // Any write clears the errors.
                    3'd6: begin
                        err_ack  <= 1'b0;
                        err_over <= 1'b0;
                    end
                    default: ;
                endcase
            end
        end
    end
endmodule
