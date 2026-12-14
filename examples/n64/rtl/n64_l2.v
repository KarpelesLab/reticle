// n64_l2 — cache the processor's RDRAM line reads. A hit occupies no
// arbiter slots. Each miss issues the original burst once. Writes and
// other reads pass through, and write data goes straight to n64_rdram.
//
// Commands address sixteen-bit words, with cmd_len counting beats after
// the first. Snoop every write granted by n64_rdram, including this
// processor's writes, in the grant cycle. See ../L2.md for ordering.
module n64_l2 #(
    parameter EXPANSION = 1
) (
    input  wire        clk,
    input  wire        rst_n,

    input  wire        cmd_valid,
    output wire        cmd_ready,
    input  wire        cmd_we,
    input  wire [21:0] cmd_addr,
    input  wire [3:0]  cmd_len,
    output wire        rd_valid,
    output wire [17:0] rd_data,
    // Hits return a full processor word {rd_data[15:0], rd_lo}.
    output wire        rd_pair,
    output wire [15:0] rd_lo,
    output wire        rd_last,

    output wire        m_cmd_valid,
    input  wire        m_cmd_ready,
    output wire        m_cmd_we,
    output wire [21:0] m_cmd_addr,
    output wire [3:0]  m_cmd_len,
    input  wire        m_rd_valid,
    input  wire [17:0] m_rd_data,
    input  wire        m_rd_last,

    input  wire        snoop_valid,
    input  wire [21:0] snoop_addr,
    input  wire [3:0]  snoop_len,

    output wire        hit,
    output wire        miss
);
    localparam [2:0] S_CLEAR   = 3'd0,
                     S_IDLE    = 3'd1,
                     S_LOOK    = 3'd2,
                     S_HIT     = 3'd3,
                     S_REQ     = 3'd4,
                     S_FILL    = 3'd5,
                     S_INSTALL = 3'd6,
                     S_PASS    = 3'd7;

    reg [2:0]  state;
    reg [9:0]  clear_set;
    reg [21:0] line;
    reg        is_i;
    reg        way;
    reg [2:0]  word;
    reg        second;
    reg        poisoned;

    wire [9:0] i_set = line[13:4];
    wire [9:0] d_set = line[12:3];
    wire [3:0] length = is_i ? 4'd15 : 4'd7;

    // A write can cover as many as three D lines. Visit one per clock,
    // visiting each I line just once, even if both halves are written.
    // The arbiter gives us at least the command and data clocks before
    // another grant. Register the snoop before driving any tag RAM.
    wire [4:0] end_pos = {2'b00, snoop_addr[2:0]} + {1'b0, snoop_len};
    reg        inv_busy, inv_first;
    reg [1:0]  inv_left;
    reg [18:0] inv_line;
    reg        check_i, check_d;
    reg [18:0] check_line;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            inv_busy   <= 1'b0;
            inv_first  <= 1'b0;
            inv_left   <= 2'd0;
            inv_line   <= 19'd0;
            check_i    <= 1'b0;
            check_d    <= 1'b0;
            check_line <= 19'd0;
        end else begin
            check_i    <= inv_busy && (inv_first || !inv_line[0]);
            check_d    <= inv_busy;
            check_line <= inv_line;
            if (snoop_valid && (state != S_CLEAR)) begin
                inv_busy  <= 1'b1;
                inv_first <= 1'b1;
                inv_left  <= end_pos[4:3];
                inv_line  <= snoop_addr[21:3];
            end else if (inv_busy) begin
                inv_busy  <= (inv_left != 2'd0);
                inv_first <= 1'b0;
                inv_left  <= inv_left - 2'd1;
                inv_line  <= inv_line + 19'd1;
            end
        end
    end

    // Only aligned full-line reads use the cache. Accept one and save
    // the whole command before the tag comparison. A simultaneous write
    // grant has priority. A later one can invalidate an accepted hit's
    // tags but cannot change the data being returned to the processor.
    wire i_read = (cmd_len == 4'd15) && (cmd_addr[3:0] == 4'd0);
    wire d_read = (cmd_len == 4'd7) && (cmd_addr[2:0] == 3'd0);
    // An access to absent RAM must reach RI even on repeated reads,
    // since software can clear RI_ERROR.Ack between them.
    wire present = (EXPANSION != 0) || !cmd_addr[21];
    wire cacheable = present && !cmd_we && (i_read || d_read);
    wire request = (state == S_IDLE) && cmd_valid;
    wire take = request && cacheable && !snoop_valid && !inv_busy;
    wire bypass = request && !cacheable;
    assign cmd_ready   = take || (bypass && m_cmd_ready);
    assign m_cmd_valid = bypass || (state == S_REQ);
    assign m_cmd_we    = (state != S_REQ) && cmd_we;
    assign m_cmd_addr  = (state == S_REQ) ? line : cmd_addr;
    assign m_cmd_len   = (state == S_REQ) ? length : cmd_len;

    // One read port per tag RAM, shared by lookup and invalidation.
    // Tag high bit is valid. On a poisoned fill the victim must still
    // be discarded because the new data has already overwritten it.
    reg [8:0] i_tag0 [0:1023];
    reg [8:0] i_tag1 [0:1023];
    reg [9:0] d_tag0 [0:1023];
    reg [9:0] d_tag1 [0:1023];
    reg [8:0] iq0, iq1;
    reg [9:0] dq0, dq1;
    wire zap_i0 = check_i && (iq0 == {1'b1, check_line[18:11]});
    wire zap_i1 = check_i && (iq1 == {1'b1, check_line[18:11]});
    wire zap_d0 = check_d && (dq0 == {1'b1, check_line[18:10]});
    wire zap_d1 = check_d && (dq1 == {1'b1, check_line[18:10]});
    wire clearing = (state == S_CLEAR);
    wire install = (state == S_INSTALL) && !inv_busy && !check_d;
    wire [9:0] i_ra = inv_busy ? inv_line[10:1] : cmd_addr[13:4];
    wire [9:0] d_ra = inv_busy ? inv_line[9:0] : cmd_addr[12:3];
    wire [9:0] i_wa = clearing ? clear_set : check_i ? check_line[10:1] : i_set;
    wire [9:0] d_wa = clearing ? clear_set : check_d ? check_line[9:0] : d_set;
    wire [8:0] i_wd = {install && !poisoned, line[21:14]};
    wire [9:0] d_wd = {install && !poisoned, line[21:13]};
    always @(posedge clk) begin
        if (clearing || zap_i0 || (install && is_i && !way))
            i_tag0[i_wa] <= i_wd;
        if (clearing || zap_i1 || (install && is_i && way))
            i_tag1[i_wa] <= i_wd;
        if (clearing || zap_d0 || (install && !is_i && !way))
            d_tag0[d_wa] <= d_wd;
        if (clearing || zap_d1 || (install && !is_i && way))
            d_tag1[d_wa] <= d_wd;
        iq0 <= i_tag0[i_ra];
        iq1 <= i_tag1[i_ra];
        dq0 <= d_tag0[d_ra];
        dq1 <= d_tag1[d_ra];
    end

    // A lookup can read a set on the very edge that clears a tag.
    // Treat the affected way as empty regardless of RAM collision mode.
    reg mask0, mask1;
    wire same_i = (cmd_addr[13:4] == check_line[10:1]);
    wire same_d = (cmd_addr[12:3] == check_line[9:0]);
    always @(posedge clk) begin
        mask0 <= i_read ? same_i && zap_i0 : same_d && zap_d0;
        mask1 <= i_read ? same_i && zap_i1 : same_d && zap_d1;
    end

    // Two ways, invalid first and otherwise least recently used. The
    // first allocation writes the LRU bit before it can be needed.
    reg i_lru [0:1023];
    reg d_lru [0:1023];
    reg i_old, d_old;
    wire valid0 = !mask0 && (is_i ? iq0[8] : dq0[9]);
    wire valid1 = !mask1 && (is_i ? iq1[8] : dq1[9]);
    wire match0 = valid0 && (is_i ? (iq0[7:0] == line[21:14]) : (dq0[8:0] == line[21:13]));
    wire match1 = valid1 && (is_i ? (iq1[7:0] == line[21:14]) : (dq1[8:0] == line[21:13]));
    wire victim = valid0 && (!valid1 || (is_i ? i_old : d_old));
    wire select_way = match1 || (!match0 && victim);
    assign hit  = (state == S_LOOK) && (match0 || match1);
    assign miss = (state == S_LOOK) && !(match0 || match1);
    always @(posedge clk) begin
        if ((state == S_LOOK) && is_i)
            i_lru[i_set] <= !select_way;
        if ((state == S_LOOK) && !is_i)
            d_lru[d_set] <= !select_way;
        i_old <= i_lru[cmd_addr[13:4]];
        d_old <= d_lru[cmd_addr[12:3]];
    end

    // The CPU reads 16 data bits per RDRAM beat. Pair them as they
    // arrive, keeping the earlier half through any gaps. Read the first
    // 32-bit word during the comparison, then one word ahead on hits.
    reg [15:0] upper;
    reg [31:0] i_data0 [0:8191];
    reg [31:0] i_data1 [0:8191];
    reg [31:0] d_data0 [0:4095];
    reg [31:0] d_data1 [0:4095];
    reg [31:0] i0, i1, d0, d1;
    wire [2:0] next_word = (state == S_HIT) ? word + 3'd1 : 3'd0;
    wire [31:0] pair = {upper, m_rd_data[15:0]};
    wire store = (state == S_FILL) && m_rd_valid && second;
    always @(posedge clk) begin
        if ((state == S_FILL) && m_rd_valid && !second)
            upper <= m_rd_data[15:0];
        if (store && is_i && !way)
            i_data0[{i_set, word}] <= pair;
        if (store && is_i && way)
            i_data1[{i_set, word}] <= pair;
        if (store && !is_i && !way)
            d_data0[{d_set, word[1:0]}] <= pair;
        if (store && !is_i && way)
            d_data1[{d_set, word[1:0]}] <= pair;
        i0 <= i_data0[{i_set, next_word}];
        i1 <= i_data1[{i_set, next_word}];
        d0 <= d_data0[{d_set, next_word[1:0]}];
        d1 <= d_data1[{d_set, next_word[1:0]}];
    end
    wire [31:0] local_data = is_i ? (way ? i1 : i0) : (way ? d1 : d0);
    wire remote = (state == S_FILL) || (state == S_PASS);
    assign rd_pair  = (state == S_HIT);
    assign rd_valid = rd_pair || (remote && m_rd_valid);
    assign rd_last  = rd_pair ? (word == length[3:1]) : (remote && m_rd_last);
    assign rd_data  = rd_pair ? {2'b00, local_data[31:16]} : m_rd_data;
    assign rd_lo    = local_data[15:0];

    wire overlap = inv_busy && (is_i ? (inv_line[18:1] == line[21:4])
                                      : (inv_line == line[21:3]));
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state     <= S_CLEAR;
            clear_set <= 10'd0;
            line      <= 22'd0;
            is_i      <= 1'b0;
            way       <= 1'b0;
            word      <= 3'd0;
            second    <= 1'b0;
            poisoned  <= 1'b0;
        end else begin
            case (state)
                S_CLEAR: begin
                    clear_set <= clear_set + 10'd1;
                    if (clear_set == 10'd1023)
                        state <= S_IDLE;
                end
                S_IDLE: begin
                    if (take) begin
                        line <= cmd_addr;
                        is_i <= i_read;
                        word <= 3'd0;
                        second <= 1'b0;
                        state <= S_LOOK;
                    end else if (bypass && m_cmd_ready && !cmd_we)
                        state <= S_PASS;
                end
                S_LOOK: begin
                    way <= select_way;
                    state <= hit ? S_HIT : S_REQ;
                end
                S_HIT: begin
                    word <= word + 3'd1;
                    if (word == length[3:1])
                        state <= S_IDLE;
                end
                S_REQ: begin
                    // Writes ordered before the memory grant will be
                    // reflected in the returned data.
                    poisoned <= 1'b0;
                    if (m_cmd_ready)
                        state <= S_FILL;
                end
                S_FILL: begin
                    if (overlap)
                        poisoned <= 1'b1;
                    if (m_rd_valid) begin
                        second <= !second;
                        if (second)
                            word <= word + 3'd1;
                        if (m_rd_last)
                            state <= S_INSTALL;
                    end
                end
                S_INSTALL: begin
                    // Drain even a snoop on the last response beat.
                    // A new grant on the install edge reads the new tag
                    // on the following clock and invalidates it normally.
                    if (overlap)
                        poisoned <= 1'b1;
                    if (install)
                        state <= S_IDLE;
                end
                S_PASS: begin
                    if (m_rd_valid && m_rd_last)
                        state <= S_IDLE;
                end
            endcase
        end
    end
endmodule
