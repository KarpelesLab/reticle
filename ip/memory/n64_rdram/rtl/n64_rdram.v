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
//   (the `m_*` side). Lower numbered ports have priority. CPU_BYPASS
//   lets the last port pass a stream of graphics requests after a
//   bounded number of grants. Ports 0 and 1 (VI and AI) keep priority.
//   Reads return independently of grants. Three tags track the
//   outstanding bursts in order. A read of ninth bits and data uses
//   two tags, one for each burst. All commands use one SDRAM port
//   so that `sdram_burst` keeps their order. It offers no such guarantee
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
//   The ninth bits. A word on the port is 18 bits; bits 17:16 are the
//   ninth bits of its two bytes, bit 17 the byte at the lower address,
//   which only the RDP and the VI may see. They are stored in the SDRAM
//   too, in a region of their own that begins at NINTH_BASE: one byte
//   of SDRAM for each word of RDRAM, so that the SDRAM's byte enables
//   address one word's two bits and nothing is read before it is
//   written. RDRAM's word `a` has its two in SDRAM word NINTH_BASE +
//   (a >> 1), in the byte at bits 15:8 when `a` is even and at bits 7:0
//   when it is odd, and in bits 1:0 of that byte.
//
//   Two parameters say whose they are, a bit a port. A port in
//   NINTH_WR writes them: its beats' two bits and enables are kept
//   beside the data as it goes down, and a second write, to the ninth
//   region, follows the first inside the same transaction. A port in
//   NINTH_RD reads them: the ninth region is read first, then the data,
//   and each word goes up with its two bits. Either costs the port a
//   second SDRAM command for every one of its own, so such a port says
//   with each command whether it wants them, on `cmd_nine`: low, and
//   that transaction is an ordinary one — a write leaves the ninth
//   bits, a read returns zeros for them. A port in neither
//   reads zeros there and its writes leave the stored bits as they
//   were — which is a choice: what a console does to a word's ninth
//   bits when the processor writes the word was not read anywhere.
//
//   A write that enables one byte of a word writes both of the word's
//   ninth bits, the enabled byte's as given and the other's as zero:
//   the unit the SDRAM can address is the pair.
//
// What it does not do
//   RI_BANK_STATUS reads zero and RI_REFRESH's bank bit does not
//   oscillate: there are no banks to track. MI's repeat ("init") mode
//   does not reach here: it is done in `n64_rdram_cpu`, as so many
//   ordinary commands on that client's port.
module n64_rdram #(
    // Clients. Port 0 has the highest priority.
    parameter NPORTS      = 7,
    // 1: 8 MiB, the console with an Expansion Pak. 0: 4 MiB.
    parameter EXPANSION   = 1,
    // Where RDRAM's word 0 is in the SDRAM. A multiple of 512, so that a
    // burst inside one of the console's rows is inside one SDRAM row.
    parameter [23:0] SDRAM_BASE = 24'h000000,
    // Which ports write the ninth bits and which read them: bit `p` is
    // port `p`. And where the ninth bits' region begins in the SDRAM, a
    // multiple of 512 as well; it is half of RDRAM's size in words.
    parameter NINTH_WR    = 0,
    parameter NINTH_RD    = 0,
    parameter [23:0] NINTH_BASE = 24'h400000,
    // The packed ports' widths, for the manifest.
    parameter ADDR_BITS   = NPORTS * 22,
    parameter LEN_BITS    = NPORTS * 4,
    parameter DATA_BITS   = NPORTS * 18,
    parameter BE_BITS     = NPORTS * 2,
    parameter SS_ENABLE   = 0,          // 1: wire up the save-state port
    // 0: fixed priority. 1 to 3: allow this many non-deadline grants
    // ahead of a waiting last port, and overlap arbitration with the
    // end of a transfer. The last port is the CPU in the console.
    parameter CPU_BYPASS  = 0
) (
    input  wire                 clk,
    input  wire                 rst_n,

    // The clients, packed.
    input  wire [NPORTS-1:0]    cmd_valid,
    output wire [NPORTS-1:0]    cmd_ready,
    input  wire [NPORTS-1:0]    cmd_we,
    input  wire [ADDR_BITS-1:0] cmd_addr,
    input  wire [LEN_BITS-1:0]  cmd_len,
    // With the command, for a port NINTH_WR or NINTH_RD names: this
    // transaction has the ninth bits. A port that always wants them
    // ties its bit high; for any other port it is not looked at.
    input  wire [NPORTS-1:0]    cmd_nine,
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
    input  wire                 over_range,

    // Save-state. `ss_o` is every functional flip-flop of this block —
    // the arbiter's FSM state, granted port and one-hot grant, the
    // command in flight (direction, address, length, beats left), the
    // Ack pulse, the ninth-bit buffer of the transaction in flight
    // (`c_nw`, `c_nr`, `n_hi`, `n_lo`, `n_en`, `n_wp`, `n_rp`), and the
    // RI's register port (`ack`/`rdata`), its five registers and the two
    // error bits — concatenated in the order documented at the `SS_*`
    // localparams below, which the two restore branches repeat verbatim.
    // There is no RAM here (the console's memory is the external SDRAM),
    // so the whole state rides `ss_o`. To restore, drive `ss_i` with a
    // value read from `ss_o` and hold `ss_we` high: while it is high the
    // block is frozen and its ordinary updates are suppressed, so the
    // state loads on the `ss_we` edge and stays at `ss_i`. Everything is
    // parameter-gated: with `SS_ENABLE` zero `ss_we` does nothing, so a
    // consumer that leaves it off pays nothing. Width is `NPORTS + 247`
    // plus two age bits when CPU_BYPASS is enabled (up to eight ports).
    output wire [NPORTS+246+((CPU_BYPASS != 0) ? 2 : 0):0] ss_o,
    input  wire [NPORTS+246+((CPU_BYPASS != 0) ? 2 : 0):0] ss_i,
    input  wire                 ss_we
);
    localparam PW = (NPORTS <= 2) ? 1 : $clog2(NPORTS);

    // Save-state layout, low field first. The variable-width fields (the
    // one-hot `grant`, `NPORTS` wide, and the granted port `who`, carried
    // in a fixed three-bit slot) are at the bottom. The optional count
    // of bypassed requests occupies the two high bits.
    localparam SS_GRANT   = 0;                  // grant        (NPORTS)
    localparam SS_WHO     = SS_GRANT + NPORTS;  // who, padded  (3)
    localparam SS_STATE   = SS_WHO + 3;         // state        (4)
    localparam SS_CWE     = SS_STATE + 4;       // c_we         (1)
    localparam SS_CADDR   = SS_CWE + 1;         // c_addr       (22)
    localparam SS_CLEN    = SS_CADDR + 22;      // c_len        (4)
    localparam SS_LEFT    = SS_CLEN + 4;        // left         (4)
    localparam SS_SETACK  = SS_LEFT + 4;        // set_ack      (1)
    localparam SS_CNW     = SS_SETACK + 1;      // c_nw         (1)
    localparam SS_CNR     = SS_CNW + 1;         // c_nr         (1)
    localparam SS_NHI     = SS_CNR + 1;         // n_hi         (18)
    localparam SS_NLO     = SS_NHI + 18;        // n_lo         (18)
    localparam SS_NEN     = SS_NLO + 18;        // n_en         (18)
    localparam SS_NWP     = SS_NEN + 18;        // n_wp         (5)
    localparam SS_NRP     = SS_NWP + 5;         // n_rp         (5)
    localparam SS_ACK     = SS_NRP + 5;         // ack          (1)
    localparam SS_RDATA   = SS_ACK + 1;         // rdata        (32)
    localparam SS_RIMODE  = SS_RDATA + 32;      // ri_mode      (4)
    localparam SS_RICFG   = SS_RIMODE + 4;      // ri_config    (7)
    localparam SS_RISEL   = SS_RICFG + 7;       // ri_select    (8)
    localparam SS_RIREF   = SS_RISEL + 8;       // ri_refresh   (23)
    localparam SS_RILAT   = SS_RIREF + 23;      // ri_latency   (4)
    localparam SS_ERRACK  = SS_RILAT + 4;       // err_ack      (1)
    localparam SS_ERROVER = SS_ERRACK + 1;      // err_over     (1)
    localparam SS_READS   = SS_ERROVER + 1;     // tags, occupancy, coverage, position
    localparam SS_AGE     = SS_READS + 61;      // NPORTS + 247
    localparam SS_W       = SS_AGE + ((CPU_BYPASS != 0) ? 2 : 0);
    wire ss_load = (SS_ENABLE != 0) & ss_we;

    localparam [3:0] S_IDLE  = 4'd0,   // nobody granted
                     S_GRANT = 4'd1,   // cmd_ready is up for one cycle
                     S_CMD   = 4'd2,   // the command, to the SDRAM
                     S_WR    = 4'd3,   // write beats, passed down
                     S_RD    = 4'd4,   // read words, passed up
                     S_SINK  = 4'd5,   // write beats nobody stores
                     S_ZERO  = 4'd6,   // read words nobody holds
                     S_NCMD  = 4'd7,   // the ninth region's command
                     S_NWR   = 4'd8,   // the ninth bits, written
                     S_ABS   = 4'd9;   // wait for reads ahead of a zero fill

    reg  [3:0]        state;
    reg  [PW-1:0]     who;        // the granted port
    reg  [NPORTS-1:0] grant;      // the same, one-hot: cmd_ready
    reg               c_we;
    reg  [21:0]       c_addr;
    reg  [3:0]        c_len;
    reg  [3:0]        left;       // beats still to go, minus one
    reg               err_ack;    // RI_ERROR bit 0
    reg               err_over;   // RI_ERROR bit 2

    // The ninth bits of a write, a pair for each of
    // its words, by the word's place in the ninth region's burst: entry
    // 0 is the even word of that burst's first SDRAM word. A burst of
    // sixteen that begins at an odd word spans nine SDRAM words there,
    // which is eighteen entries.
    wire [NPORTS-1:0] ninth_wr = NINTH_WR;
    wire [NPORTS-1:0] ninth_rd = NINTH_RD;
    reg               c_nw;       // this write stores ninth bits
    reg               c_nr;       // this read fetches them
    reg  [17:0]       n_hi;       // the byte at the lower address
    reg  [17:0]       n_lo;
    reg  [17:0]       n_en;       // a write: the word is written at all
    reg  [4:0]        n_wp;       // the next entry filled
    reg  [4:0]        n_rp;       // the next entry used
    wire [17:0]       u_hi   = n_hi >> n_rp;
    wire [17:0]       u_lo   = n_lo >> n_rp;
    wire [17:0]       u_en   = n_en >> n_rp;
    wire [4:0]        n_span = {1'b0, c_len} + {4'd0, c_addr[0]};
    wire [3:0]        n_len  = n_span[4:1];

    // Count competing client commands accepted while the last port
    // waits. A coverage burst belongs to its data command. Stalls,
    // abandoned grants and service of the two deadline ports do not
    // consume this allowance. Dropping a request forgets its age.
    wire promote;
    generate
        if (CPU_BYPASS != 0) begin : g_age
            reg [1:0] skipped;
            assign ss_o[SS_AGE +: 2] = skipped;
            assign promote = cmd_valid[NPORTS-1] && skipped == CPU_BYPASS;
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n)
                    skipped <= 2'd0;
                else if (ss_load)
                    skipped <= ss_i[SS_AGE +: 2];
                else if (!cmd_valid[NPORTS-1] || grant[NPORTS-1])
                    skipped <= 2'd0;
                else if (state == S_GRANT && cmd_valid[who] && who >= 2 && !promote)
                    skipped <= skipped + 2'd1;
            end
        end else begin : g_fixed
            assign promote = 1'b0;
        end
    endgenerate

    // The highest-priority eligible port.
    reg  [PW-1:0]     pick;
    reg               any;
    integer           i;
    always @* begin
        pick = {PW{1'b0}};
        any  = 1'b0;
        for (i = NPORTS - 1; i >= 0; i = i - 1) begin
            if (cmd_valid[i] && (i < 2 || i == NPORTS - 1 || !promote)) begin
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
    wire [1:0]  g_wr_nine  = wr_data[who * 18 + 16 +: 2];

    // Without the Expansion Pak the upper 4 MiB answer nothing.
    wire        absent     = (EXPANSION == 0) && g_addr[21];

    assign cmd_ready   = grant;

    // SDRAM preserves command order. Tag each outstanding read with
    // its destination. The flags distinguish a coverage burst, the
    // data burst paired with it, and a first word at an odd address.
    // Keep this coverage separate from the write-side buffer so that
    // a return and a write can both use the port in the same clock.
    reg [1:0] pending;
    localparam OW = (PW <= 3) ? 3 : PW;
    reg [OW+2:0] first, second, third;
    reg [17:0] cov_hi, cov_lo;
    reg [4:0] slot;
    wire ninth = state == S_NCMD || state == S_NWR;
    wire [OW-1:0] owner = who;
    wire [OW+2:0] entry = {ninth, c_nr, c_addr[0], owner};
    wire push = m_cmd_valid && m_cmd_ready && !m_cmd_we;
    wire pop = m_rd_valid && m_rd_last;
    wire [4:0] idx = slot + {4'd0, first[OW]};
    wire [1:0] coverage = first[OW+1] ? {cov_hi[idx], cov_lo[idx]} : 2'd0;
    assign m_cmd_valid = (state == S_CMD || state == S_NCMD) && (c_we || pending != 2'd3);
    assign m_cmd_we    = c_we;
    assign m_cmd_addr  = ninth ? NINTH_BASE + {3'b000, c_addr[21:1]}
                               : SDRAM_BASE + {2'b00, c_addr};
    assign m_cmd_len   = ninth ? n_len : c_len;
    assign m_wr_valid  = (state == S_NWR) || ((state == S_WR) && g_wr_valid);
    assign m_wr_data   = ninth ? {6'd0, u_hi[0], u_lo[0], 6'd0, u_hi[1], u_lo[1]}
                               : g_wr_data;
    assign m_wr_be     = ninth ? {u_en[0], u_en[1]}
                               : g_wr_be;

    wire wr_take = (state == S_WR) ? m_wr_ready : (state == S_SINK);
    // Select a new owner while the old one finishes. The registered
    // grant is visible only after acceptance of a read command or the
    // final write beat, including any second burst for the ninth bits.
    wire finish_read = state == S_CMD && m_cmd_valid && m_cmd_ready && !c_we;
    wire finish_write = m_wr_ready && left == 4'd0
                     && (state == S_NWR || (state == S_WR && !c_nw && g_wr_valid));
    wire arbitrate = state == S_IDLE || state == S_RD
                  || (CPU_BYPASS != 0 && (finish_read || finish_write));
    wire rd_give = state == S_ZERO || (m_rd_valid && !first[OW+2]);
    wire rd_end = state == S_ZERO ? left == 4'd0 : m_rd_last;
    wire [PW-1:0] reader = state == S_ZERO ? who : first[PW-1:0];

    genvar p;
    generate
        for (p = 0; p < NPORTS; p = p + 1) begin : port
            wire mine = (who == p);
            assign wr_ready[p] = mine && wr_take;
            assign rd_valid[p] = (reader == p) && rd_give;
            assign rd_last[p]  = (reader == p) && rd_give && rd_end;
            // The ninth bits go up with the word to a port that reads
            // them, and are zero to every other.
            assign rd_data[p * 18 +: 18] =
                state == S_ZERO ? 18'd0 : {coverage, m_rd_data};
        end
    endgenerate

    reg     set_ack;
    integer k;

    // Save-state output. The granted port is carried zero-extended to a
    // fixed three-bit slot; the rest ride at their named offsets. The two
    // restore branches below repeat these assignments verbatim.
    wire [2:0] ss_who = who;
    assign ss_o[SS_GRANT   +: NPORTS] = grant;
    assign ss_o[SS_WHO     +: 3]      = ss_who;
    assign ss_o[SS_STATE   +: 4]      = state;
    assign ss_o[SS_CWE     +: 1]      = c_we;
    assign ss_o[SS_CADDR   +: 22]     = c_addr;
    assign ss_o[SS_CLEN    +: 4]      = c_len;
    assign ss_o[SS_LEFT    +: 4]      = left;
    assign ss_o[SS_SETACK  +: 1]      = set_ack;
    assign ss_o[SS_CNW     +: 1]      = c_nw;
    assign ss_o[SS_CNR     +: 1]      = c_nr;
    assign ss_o[SS_NHI     +: 18]     = n_hi;
    assign ss_o[SS_NLO     +: 18]     = n_lo;
    assign ss_o[SS_NEN     +: 18]     = n_en;
    assign ss_o[SS_NWP     +: 5]      = n_wp;
    assign ss_o[SS_NRP     +: 5]      = n_rp;
    assign ss_o[SS_ACK     +: 1]      = ack;
    assign ss_o[SS_RDATA   +: 32]     = rdata;
    assign ss_o[SS_RIMODE  +: 4]      = ri_mode;
    assign ss_o[SS_RICFG   +: 7]      = ri_config;
    assign ss_o[SS_RISEL   +: 8]      = ri_select;
    assign ss_o[SS_RIREF   +: 23]     = ri_refresh;
    assign ss_o[SS_RILAT   +: 4]      = ri_latency;
    assign ss_o[SS_ERRACK  +: 1]      = err_ack;
    assign ss_o[SS_ERROVER +: 1]      = err_over;

    // A last beat and a new command can coincide. Shift the older
    // tags first and append at the resulting depth. When all three
    // slots are occupied the next read waits, including on a pop.
    assign ss_o[SS_READS +: 61] = {pending, first, second, third, cov_hi, cov_lo, slot};
    integer q;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            {pending, first, second, third, cov_hi, cov_lo, slot} <= 61'd0;
        end else if (ss_load) begin
            {pending, first, second, third, cov_hi, cov_lo, slot} <= ss_i[SS_READS +: 61];
        end else begin
            if (push != pop) pending <= push ? pending + 2'd1 : pending - 2'd1;
            if (pop) begin
                first <= second;
                second <= third;
            end
            if (push) begin
                case (pending - {1'b0, pop})
                    2'd0: first <= entry;
                    2'd1: second <= entry;
                    default: third <= entry;
                endcase
            end
            if (m_rd_valid) begin
                slot <= m_rd_last ? 5'd0 : slot + (first[OW+2] ? 5'd2 : 5'd1);
                if (first[OW+2]) begin
                    for (q = 0; q < 18; q = q + 2) begin
                        if (slot == q) begin
                            cov_hi[q] <= m_rd_data[9];
                            cov_lo[q] <= m_rd_data[8];
                            cov_hi[q+1] <= m_rd_data[1];
                            cov_lo[q+1] <= m_rd_data[0];
                        end
                    end
                end
            end
        end
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            c_nw    <= 1'b0;
            c_nr    <= 1'b0;
            n_hi    <= 18'd0;
            n_lo    <= 18'd0;
            n_en    <= 18'd0;
            n_wp    <= 5'd0;
            n_rp    <= 5'd0;
            state   <= S_IDLE;
            who     <= {PW{1'b0}};
            grant   <= {NPORTS{1'b0}};
            c_we    <= 1'b0;
            c_addr  <= 22'd0;
            c_len   <= 4'd0;
            left    <= 4'd0;
            set_ack <= 1'b0;
        end else if (ss_load) begin
            // A restore loads this block's flops from `ss_i`, in the
            // `ss_o` order.
            grant   <= ss_i[SS_GRANT  +: NPORTS];
            who     <= ss_i[SS_WHO    +: PW];
            state   <= ss_i[SS_STATE  +: 4];
            c_we    <= ss_i[SS_CWE    +: 1];
            c_addr  <= ss_i[SS_CADDR  +: 22];
            c_len   <= ss_i[SS_CLEN   +: 4];
            left    <= ss_i[SS_LEFT   +: 4];
            set_ack <= ss_i[SS_SETACK +: 1];
            c_nw    <= ss_i[SS_CNW    +: 1];
            c_nr    <= ss_i[SS_CNR    +: 1];
            n_hi    <= ss_i[SS_NHI    +: 18];
            n_lo    <= ss_i[SS_NLO    +: 18];
            n_en    <= ss_i[SS_NEN    +: 18];
            n_wp    <= ss_i[SS_NWP    +: 5];
            n_rp    <= ss_i[SS_NRP    +: 5];
        end else begin
            set_ack <= 1'b0;
            case (state)
                S_IDLE, S_RD: begin end
                S_GRANT: begin
                    grant <= {NPORTS{1'b0}};
                    if (g_valid) begin
                        c_we   <= g_we;
                        c_addr <= g_addr;
                        c_len  <= g_len;
                        left   <= g_len;
                        // An odd first word leaves the high byte of
                        // the first coverage word masked off.
                        c_nw   <= 1'b0;
                        c_nr   <= 1'b0;
                        n_en   <= 18'd0;
                        n_wp   <= g_we ? {4'd0, g_addr[0]} : 5'd0;
                        n_rp   <= 5'd0;
                        if (absent) begin
                            set_ack <= 1'b1;
                            state   <= g_we ? S_SINK : pending != 0 ? S_ABS : S_ZERO;
                        end else begin
                            c_nw    <= g_we && ninth_wr[who] && cmd_nine[who];
                            c_nr    <= !g_we && ninth_rd[who] && cmd_nine[who];
                            state   <= (!g_we && ninth_rd[who] && cmd_nine[who]) ? S_NCMD : S_CMD;
                        end
                    end else
                        state <= S_IDLE;
                end
                S_ABS: if (pending == 0) state <= S_ZERO;
                S_CMD: if (m_cmd_valid && m_cmd_ready) state <= c_we ? S_WR : S_RD;
                S_WR: begin
                    if (g_wr_valid && m_wr_ready) begin
                        left <= left - 4'd1;
                        if (left == 4'd0)
                            state <= c_nw ? S_NCMD : S_IDLE;
                        for (k = 0; k < 18; k = k + 1) begin
                            if (n_wp == k) begin
                                n_en[k] <= g_wr_be[1] | g_wr_be[0];
                                n_hi[k] <= g_wr_nine[1] & g_wr_be[1];
                                n_lo[k] <= g_wr_nine[0] & g_wr_be[0];
                            end
                        end
                        n_wp <= n_wp + 5'd1;
                    end
                end
                S_NCMD: begin
                    left <= n_len;
                    if (m_cmd_valid && m_cmd_ready)
                        state <= c_we ? S_NWR : S_CMD;
                end
                S_NWR: begin
                    if (m_wr_ready) begin
                        left <= left - 4'd1;
                        n_rp <= n_rp + 5'd2;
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
                S_ZERO: begin
                    left <= left - 4'd1;
                    if (left == 4'd0)
                        state <= S_IDLE;
                end
                default: state <= S_IDLE;
            endcase
            if (arbitrate && any) begin
                who   <= pick;
                grant <= {{(NPORTS-1){1'b0}}, 1'b1} << pick;
                state <= S_GRANT;
            end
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
        end else if (ss_load) begin
            // A restore loads the RI block's flops from `ss_i`.
            ack        <= ss_i[SS_ACK     +: 1];
            rdata      <= ss_i[SS_RDATA   +: 32];
            ri_mode    <= ss_i[SS_RIMODE  +: 4];
            ri_config  <= ss_i[SS_RICFG   +: 7];
            ri_select  <= ss_i[SS_RISEL   +: 8];
            ri_refresh <= ss_i[SS_RIREF   +: 23];
            ri_latency <= ss_i[SS_RILAT   +: 4];
            err_ack    <= ss_i[SS_ERRACK  +: 1];
            err_over   <= ss_i[SS_ERROVER +: 1];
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
