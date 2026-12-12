// sdram_dw_bridge — a 64-bit request/ready master port onto one
// `sdram_burst` client port, reading ahead.
//
// What it does
//   Takes the platform blocks' master-port handshake (`m_req` held with
//   its address, write data and byte lanes until `m_ready`, one request
//   at a time: the shape of `rv64imac`'s ports, `gpu2d`'s and
//   `h264_accel`'s) on a doubleword address into the part, and serves
//   it from one client port of `sdram_burst`: four sixteen-bit words a
//   doubleword, the first in bits 15:0.
//
//   Writes are posted. A write is one four-word burst under its byte
//   lanes, answered the clock after the bridge has it; its words go to
//   the controller after its command.
//
//   Reads go through NS groups held in the bridge. A group is the
//   doublewords from one address to the end of its aligned four (at most
//   sixteen words, never across a 512-word SDRAM row), read with one
//   burst. A read that no group holds asks for its group; one that a
//   group holds, or will hold once its burst is in, is answered from it
//   as soon as its four words are.
//
//   Reading ahead. Sixteen words on from a group, at the same offset, is
//   **the next line of a tile** in `frame_addr`'s layout: where a block's
//   next row is, and the next sixteen words of anything read in order. A
//   read no group held asks for its group and the AHEAD lines below it;
//   the master's first use of a group read ahead asks for the line AHEAD
//   below that. So while the master uses one line, the controller has
//   the next lines' bursts queued behind it instead of starting each
//   from idle: a burst there pays the controller's latency, some fourteen
//   clocks from its command to its first word on the core's own PHY
//   latency, which the bridge cannot shorten, only overlap. A line read
//   ahead is as long as the master used of the line above it, when the
//   bridge still holds that line, and to the group's end when not; none
//   is asked for past the end of the SDRAM row. Groups are replaced
//   oldest first.
//
//   Order. The controller keeps one port's commands in the order given,
//   and the bridge gives them in the order it decides them, one at a
//   time. A write marks every group holding its doubleword stale, so a
//   read after it asks for the group again, behind the write; a stale
//   group whose burst is still coming takes its words and is never
//   answered from.
//
// What it does not do
//   Know of any other writer: **every write to the part must go through
//   this port** (or the master must not read what another writer
//   changed), since a group read ahead keeps the part's contents of a
//   moment ago. Know where a block ends: the AHEAD lines below a block's
//   last are read for nothing, and a group's words past what the master
//   uses of it too. No more than one request out on the master port:
//   that is the port's shape. No address check: the master's address is
//   taken modulo the part's 32 MiB.
module sdram_dw_bridge #(
    // Groups held, a power of two from 2 to 16.
    parameter NS    = 8,
    // Lines read ahead of the one the master uses, 1 to 3.
    parameter AHEAD = 2
) (
    input  wire        clk,
    input  wire        rst_n,

    // The master: a doubleword's byte address (bits 2:0 are not there).
    input  wire        m_req,
    input  wire        m_we,
    input  wire [24:3] m_addr,
    input  wire [63:0] m_wdata,
    input  wire [7:0]  m_be,
    output reg         m_ready,
    output reg  [63:0] m_rdata,

    // One client port of `sdram_burst` (its README, "The port").
    output reg         cmd_valid,
    input  wire        cmd_ready,
    output reg         cmd_we,
    output reg  [23:0] cmd_addr,
    output reg  [3:0]  cmd_len,
    output wire        wr_valid,
    input  wire        wr_ready,
    output wire [15:0] wr_data,
    output wire [1:0]  wr_be,
    input  wire        rd_valid,
    input  wire [15:0] rd_data
);
    localparam SW = (NS <= 2) ? 1 : $clog2(NS);

    integer i, j, k;

    wire [21:0] dw = m_addr[24:3];

    // ------------------------------------------------------------------
    // The groups
    // ------------------------------------------------------------------
    reg  [NS-1:0] e_v;          // allocated
    reg  [NS-1:0] e_st;         // stale: never answered from
    reg  [NS-1:0] e_in;         // every word in
    reg  [NS-1:0] e_pf;         // its next line asked for already
    reg  [21:0]   e_base [0:NS-1];
    reg  [2:0]    e_n    [0:NS-1];  // doublewords, 1 to 4
    // Which doublewords of its aligned four it holds: a group never
    // crosses one, so it holds a doubleword when the address above bit 2
    // is its base's and this bit is set. An equality and a bit, where a
    // subtraction and a comparison were.
    reg  [3:0]    e_m    [0:NS-1];
    // How far the master used it, as the doubleword of the aligned four
    // after the last it read (0: none read).
    reg  [2:0]    e_u    [0:NS-1];

    // The words, a lane each: entry e's doubleword at bits 1:0 of its
    // address k is address {e, k}, wherever in the four the group starts.
    reg  [15:0]   ln0 [0:NS*4-1];
    reg  [15:0]   ln1 [0:NS*4-1];
    reg  [15:0]   ln2 [0:NS*4-1];
    reg  [15:0]   ln3 [0:NS*4-1];

    reg  [SW-1:0] wp;           // the next entry to allocate: the oldest
    reg  [SW-1:0] rp;           // the entry whose burst is coming
    reg  [3:0]    r_cnt;        // its words in
    reg  [3:0]    r_got;        // its doublewords all in, as e_m has them
    reg  [SW:0]   out_n;        // entries whose burst is not all in

    // The line waiting to be asked for, and how many after it.
    reg           pf_v;
    reg  [21:0]   pf_dw;
    reg  [1:0]    pf_k;
    reg  [2:0]    pf_n;         // its end, as e_u has it; 0 for the group's

    // Which entries hold the master's doubleword, and the next line's.
    // The master's address in two: its aligned four (bits 21:2), and its
    // place in the four.
    wire [19:0]   dw_q  = dw[21:2];
    wire [1:0]    dw_k  = dw[1:0];
    reg  [NS-1:0] has, live, pf_has, first, up_hit, up_sel;
    // An entry's four is the one above the master's when its base's four
    // plus one is the master's: x + y == z, tested with no carry chain.
    // Were the sum z, the carry into each bit would be that bit of
    // x ^ y ^ z, and the carry out of it (x & y) | ((x | y) & ~z); so the
    // sum is z exactly when x ^ y ^ z equals those carries moved up a bit.
    // With y = 1 that is x_0 | ~z_0 into bit 1 and x_i & ~z_i into bit
    // i + 1. Found as the master's address less one, then compared with
    // every entry, this was the longest path.
    reg  [19:0]   up_x, up_c;
    reg           seen;
    reg           any;
    reg  [SW-1:0] h;
    reg  [1:0]    h_lo;
    reg           h_got;        // its doubleword in, all four words
    reg           h_pf;         // its next line asked for
    // How far the master used the line above the group it uses, for each
    // offset in the four that the group might start at: the end of the
    // lines to read ahead below it. That group starts where the one the
    // master uses does, which is known only once that one is found; the
    // four candidates are found beside it, not after it.
    reg  [11:0]   up_k;         // three bits an offset
    reg  [2:0]    up_u;
    always @(*) begin
        // Every vector whole before a bit of it is read: a bit read back
        // in a condition before the rest is written sends this flow's
        // process lowering into a recursion without end (README, *Size
        // and timing*).
        any    = 1'b0;
        has    = {NS{1'b0}};
        live   = {NS{1'b0}};
        pf_has = {NS{1'b0}};
        first  = {NS{1'b0}};
        h     = {SW{1'b0}};
        h_lo  = 2'd0;
        up_k   = 12'd0;
        up_hit = {NS{1'b0}};
        up_sel = {NS{1'b0}};
        seen   = 1'b0;
        for (j = 0; j < NS; j = j + 1) begin
            has[j]    = e_v[j] && e_base[j][21:2] == dw_q && e_m[j][dw_k];
            live[j]   = has[j] && !e_st[j];
            pf_has[j] = e_v[j] && !e_st[j] && e_base[j][21:2] == pf_dw[21:2]
                        && e_m[j][pf_dw[1:0]];
            first[j]  = live[j] && !any;
            if (live[j]) any = 1'b1;
            up_x      = e_base[j][21:2] ^ 20'd1 ^ dw_q;
            up_c      = {e_base[j][20:3] & ~dw_q[18:1],
                         e_base[j][2] | ~dw_q[0], 1'b0};
            up_hit[j] = e_v[j] && up_x == up_c;
        end
        // The last entry above the master's four, at each offset: the
        // one a search from the first would have kept.
        for (k = 0; k < 4; k = k + 1) begin
            seen   = 1'b0;
            up_sel = {NS{1'b0}};
            for (j = NS - 1; j >= 0; j = j - 1) begin
                up_sel[j] = up_hit[j] && e_base[j][1:0] == k[1:0] && !seen;
                if (up_sel[j]) seen = 1'b1;
            end
            for (j = 0; j < NS; j = j + 1)
                if (up_sel[j]) up_k[3*k +: 3] = up_k[3*k +: 3] | e_u[j];
        end
        // One-hot to binary: an OR of the entries, not a chain. Whether
        // the entry has the master's doubleword in is found the same way,
        // beside the comparison rather than through the binary index.
        h_got = 1'b0;
        h_pf  = 1'b0;
        for (j = 0; j < NS; j = j + 1)
            if (first[j]) begin
                h     = h | j[SW-1:0];
                h_lo  = h_lo | e_base[j][1:0];
                h_got = h_got | e_in[j] | (rp == j[SW-1:0] && r_got[dw_k]);
                h_pf  = h_pf | e_pf[j];
            end
        up_u = up_k[3*h_lo +: 3];
    end

    // Whether the master's read can be answered at this edge.
    wire        rd_req = m_req && !m_we && !m_ready;
    wire        wr_req = m_req && m_we && !m_ready;
    wire [SW+1:0] h_addr = {h, dw_k};
    wire [63:0] h_data = {ln3[h_addr], ln2[h_addr], ln1[h_addr], ln0[h_addr]};

    // The line AHEAD lines on from a group, in the same row: a line is
    // sixteen words, and a row 32 lines. The group holds the master's
    // doubleword, so above bit 2 its base is the master's address.
    localparam [19:0] AQ = AHEAD;
    wire [19:0] nx_q   = dw_q + AQ;
    wire [21:0] nx_dw  = {nx_q, h_lo};
    wire [5:0]  nx_ln  = {1'b0, dw[6:2]} + AQ[5:0];
    wire        nx_ok  = !nx_ln[5];
    wire        own_nx = dw[6:2] != 5'd31;
    wire        pf_nx  = pf_k != 2'd0 && pf_dw[6:2] != 5'd31;

    // ------------------------------------------------------------------
    // The write
    // ------------------------------------------------------------------
    reg  [63:0] w_d;
    reg  [7:0]  w_b;
    reg  [2:0]  w_left;
    reg  [1:0]  w_i;
    // Its words go once its command is taken; a write's command is in
    // the register only while its words wait.
    assign wr_valid = w_left != 3'd0 && !(cmd_valid && cmd_we);
    assign wr_data  = w_d[{w_i, 4'b0000} +: 16];
    assign wr_be    = w_b[{w_i, 1'b0} +: 2];

    wire        room   = !out_n[SW];  // fewer than NS bursts coming
    // What is decided this clock: a write taken, or a read's burst asked
    // for, the master's or the next line's.
    wire        do_wr   = !cmd_valid && wr_req && w_left == 3'd0;
    wire        do_miss = !cmd_valid && rd_req && !any && room;
    wire        do_pf   = !cmd_valid && !wr_req && !(rd_req && !any) && pf_v
                        && pf_has == {NS{1'b0}} && room;
    wire        r_end  = rd_valid && r_cnt == {e_n[rp][1:0] - 2'd1, 2'b11};
    // A burst's doublewords: to the end of the group, or for a line read
    // ahead as far as the master used the line above, if it is known.
    // That line's group starts at the same offset, so the end is never
    // past the group's.
    wire [1:0]  a_lo    = do_miss ? dw_k : pf_dw[1:0];
    wire [2:0]  a_end   = (do_miss || pf_n == 3'd0) ? 3'd4 : pf_n;
    wire [2:0]  pf_len  = a_end - {1'b0, a_lo};
    wire [3:0]  a_m     = {a_end > 3'd3,
                           a_end > 3'd2 && a_lo <= 2'd2,
                           a_end > 3'd1 && a_lo <= 2'd1,
                           a_lo == 2'd0};
    // The waiting line dealt with: asked for, or found held already.
    wire        pf_go   = !cmd_valid && !wr_req && !(rd_req && !any) && pf_v
                        && (pf_has != {NS{1'b0}} || room);
    // The master's first use of a group: the line AHEAD on is wanted.
    wire        trig    = rd_req && any && !h_pf;

    // The lanes are written apart from the rest, with no reset: a word
    // is written before it is ever read.
    wire [1:0]    r_k    = r_cnt[3:2] + e_base[rp][1:0];
    wire [SW+1:0] r_addr = {rp, r_k};
    always @(posedge clk) begin
        if (rd_valid) begin
            case (r_cnt[1:0])
                2'd0:    ln0[r_addr] <= rd_data;
                2'd1:    ln1[r_addr] <= rd_data;
                2'd2:    ln2[r_addr] <= rd_data;
                default: ln3[r_addr] <= rd_data;
            endcase
        end
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            m_ready   <= 1'b0;
            m_rdata   <= 64'd0;
            cmd_valid <= 1'b0;
            cmd_we    <= 1'b0;
            cmd_addr  <= 24'd0;
            cmd_len   <= 4'd0;
            e_v       <= {NS{1'b0}};
            e_st      <= {NS{1'b0}};
            e_in      <= {NS{1'b0}};
            e_pf      <= {NS{1'b0}};
            for (i = 0; i < NS; i = i + 1) begin
                e_base[i] <= 22'd0;
                e_n[i]    <= 3'd0;
                e_m[i]    <= 4'd0;
                e_u[i]    <= 3'd0;
            end
            wp        <= {SW{1'b0}};
            rp        <= {SW{1'b0}};
            r_cnt     <= 4'd0;
            r_got     <= 4'd0;
            out_n     <= {(SW+1){1'b0}};
            pf_v      <= 1'b0;
            pf_dw     <= 22'd0;
            pf_k      <= 2'd0;
            pf_n      <= 3'd0;
            w_d       <= 64'd0;
            w_b       <= 8'd0;
            w_left    <= 3'd0;
            w_i       <= 2'd0;
        end else begin
            m_ready <= 1'b0;
            if (cmd_valid && cmd_ready) cmd_valid <= 1'b0;
            if (wr_valid && wr_ready) begin
                w_left <= w_left - 3'd1;
                w_i    <= w_i + 2'd1;
            end

            // A burst's words, into the entry whose burst it is.
            if (rd_valid) begin
                r_cnt <= r_end ? 4'd0 : r_cnt + 4'd1;
                if (r_end) r_got <= 4'd0;
                else if (r_cnt[1:0] == 2'd3) r_got[r_k] <= 1'b1;
                if (r_end) begin
                    e_in[rp] <= 1'b1;
                    rp       <= rp + 1'b1;
                end
            end

            // A read answered from its group.
            if (rd_req && any && h_got) begin
                m_rdata <= h_data;
                m_ready <= 1'b1;
            end
            // Its group's use and its next line, written where `first`
            // says, not through the binary index and back.
            for (i = 0; i < NS; i = i + 1) begin
                if (rd_req && h_got && first[i] && {1'b0, dw_k} >= e_u[i])
                    e_u[i] <= {1'b0, dw_k} + 3'd1;
                if (rd_req && first[i]) e_pf[i] <= 1'b1;
            end

            // One command a clock at most, when the register is free: a
            // write; a read no group holds; the next line waiting, unless
            // a group holds it already.
            if (do_wr) begin
                cmd_valid <= 1'b1;
                cmd_we    <= 1'b1;
                cmd_addr  <= {dw, 2'b00};
                cmd_len   <= 4'd3;
                w_d       <= m_wdata;
                w_b       <= m_be;
                w_left    <= 3'd4;
                w_i       <= 2'd0;
                m_ready   <= 1'b1;
                e_st      <= e_st | has;
            end
            if (do_miss || do_pf) begin
                cmd_valid  <= 1'b1;
                cmd_we     <= 1'b0;
                cmd_addr   <= {do_miss ? dw : pf_dw, 2'b00};
                cmd_len    <= {pf_len[1:0] - 2'd1, 2'b11};
                e_v[wp]    <= 1'b1;
                e_st[wp]   <= 1'b0;
                e_in[wp]   <= 1'b0;
                e_pf[wp]   <= do_miss;
                e_base[wp] <= do_miss ? dw : pf_dw;
                e_n[wp]    <= pf_len;
                e_m[wp]    <= a_m;
                e_u[wp]    <= 3'd0;
                wp         <= wp + 1'b1;
            end
            // What to read ahead: after a read no group held, the AHEAD
            // lines after it; after the first use of a group read ahead,
            // the line AHEAD on from it; else the lines still to ask for.
            if (do_miss) begin
                pf_v  <= own_nx;
                pf_dw <= dw + 22'd4;
                pf_k  <= AHEAD - 1;
                pf_n  <= 3'd0;
            end else if (trig && nx_ok) begin
                pf_v  <= 1'b1;
                pf_dw <= nx_dw;
                pf_k  <= 2'd0;
                pf_n  <= up_u;
            end else if (pf_go) begin
                pf_v  <= pf_nx;
                pf_dw <= pf_dw + 22'd4;
                pf_k  <= pf_k - 2'd1;
            end

            // Bursts coming: one more for a read asked for, one fewer for
            // a burst all in.
            out_n <= out_n + {{SW{1'b0}}, do_miss || do_pf} - {{SW{1'b0}}, r_end};
        end
    end
endmodule
