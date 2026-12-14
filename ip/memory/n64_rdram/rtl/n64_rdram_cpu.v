// n64_rdram_cpu — the processor's side of RDRAM: words of `vr4300`'s
// bus as transactions on an `n64_rdram` port, one for a word on its own
// and one for a whole cache line.
//
// What it does
//   `req` is held, with `we`, `addr`, `be` and `wdata`, until an edge
//   sees `ready`, as `vr4300`'s bus holds them. A word on its own
//   (`len` 0) is a two-word burst: a read returns the word whole; a
//   write goes with the processor's byte enables, `be[3]` being the
//   byte at the lowest address and so `wr_be[1]` of the first beat.
//
//   A cache line. `len` is `vr4300`'s `bus_len`: how many more words
//   follow this one at the addresses after it, with `req` never dropped
//   between them. On the first word of such a run one transaction of
//   `2 * len + 2` sixteen-bit words is opened, and `ready` answers the
//   processor once for each pair of beats: a read's word as its second
//   beat arrives, a write's when its second beat is taken, the next
//   word's data being on the bus the cycle after. A line is 16 or 32
//   bytes beginning at a multiple of that, so the transaction is at
//   most sixteen words and inside one 512-word row. Tie `len` to zero
//   and this is the adapter it was before: a line still works, a word
//   at a time.
//
//   With BUFFER_LINES, once a line write owns the port, accept one
//   processor word per clock into a buffer. The port drains that line
//   in parallel and remains busy until the last beat. A DMA started by
//   the processor after the write therefore cannot pass it. Single
//   words and MI repeat writes still wait for the last beat.
//
//   `addr` is the word's index in the RDRAM range 0000_0000-03EF_FFFF.
//   The port reaches 8 MiB. Above that, up to the RDRAM registers, the
//   console has an address range no module answers: a read returns
//   zero, a write is dropped, and `over` pulses so that RI_ERROR can
//   say so (the wiki's RDRAM Interface page, "Accesses outside of
//   mapped RDRAM chips" and RI_ERROR). A line there is answered a word
//   at a time, each the same way.
//
//   MI's repeat mode. With `rep` up — MI_MODE's repeat bit, armed —
//   the next write that reaches the port is not one word but a run of
//   bytes: the doubleword the store is in is taken as the start of
//   `rep_count` + 1 bytes, and of those every byte from the store's own
//   first byte on is written, each with what the bus carries for its
//   place — `wdata` in both halves of every doubleword. The run wraps
//   inside its 2 KiB. It goes down as sixteen-bit words, one
//   transaction each, up to 64 of them, with a byte enable off only
//   where the run begins or ends in the middle of a word; the store's
//   own byte enables say where it begins and nothing more. `rep_used`
//   then pulses, which disarms the mode. A doubleword store is two
//   transfers: the second, which the processor marks with `dword` at an
//   address with bit 2 set, writes its word over the second half of
//   every doubleword of the same run. A write beyond the port does not
//   use the mode up. That is docs/n64.md section 10's rule, which is
//   the executor's (`Console::mi_repeat`) and n64-systemtest's five
//   tests of it.
//
// What it does not do
//   The ninth bits: it ties them off, as every client but the RDP and
//   the VI must. The non-zero words the wiki's page shows a real
//   console returning from a few unmapped addresses are not imitated.
//   It does not check that a run is what `len` promised: the addresses
//   after the first are the processor's word for it.
module n64_rdram_cpu #(
    parameter BUFFER_LINES = 0,
    parameter PAIR_READS   = 0
) (
    input  wire        clk,
    input  wire        rst_n,

    input  wire        req,
    input  wire        we,
    input  wire [25:2] addr,
    input  wire [2:0]  len,
    input  wire [3:0]  be,
    input  wire [31:0] wdata,
    output wire        ready,
    output wire [31:0] rdata,
    output wire        over,

    // MI's repeat mode: armed, and its count of bytes less one; whether
    // this transfer is one of a doubleword's two; and a pulse when a
    // write has used the mode up.
    input  wire        dword,
    input  wire        rep,
    input  wire [6:0]  rep_count,
    output wire        rep_used,

    // One port of n64_rdram.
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

    // A local cache can return both halves at once. On every beat
    // of that response rd_data holds the high half and rd_lo the low
    // half. Ordinary RDRAM ports leave PAIR_READS off.
    input  wire        rd_pair,
    input  wire [15:0] rd_lo,
    // No response, posted data or repeat between halves to preserve.
    output wire        ss_idle
);
    localparam [2:0] S_IDLE = 3'd0,   // waiting for a request
                     S_CMD  = 3'd1,   // the command is offered
                     S_DATA = 3'd2,   // the beats, either way
                     S_DONE = 3'd3,   // `ready` is up for the last word
                     S_REP  = 3'd4,   // a repeated write: a word's command
                     S_REPW = 3'd5,   // ... and its one beat
                     S_POST = 3'd6;   // drain a granted writeback

    reg [2:0]  state;
    reg        second;     // the beat in progress is a word's second
    reg        mid;        // `ready` is up for a word that is not the last
    reg [2:0]  left;       // words of the run after the one in progress
    reg [31:0] word;
    reg        over_q;

    // A repeated write. `rw` is the sixteen-bit word of the run in
    // hand, counted from the doubleword the store is in; the run is
    // bytes `rep_s` to `rep_c` from there.
    reg [5:0]  rw;
    reg [2:0]  rep_s;      // the store's first byte, in its doubleword
    reg [6:0]  rep_c;      // the run's last byte
    reg        rep_pair;   // a doubleword's first half was repeated
    reg        rep_low;    // this is its second: odd words' pairs only
    reg        used_q;

    // Where the store begins: the first lane it enables.
    wire [1:0] first    = be[3] ? 2'd0 : be[2] ? 2'd1 : be[1] ? 2'd2 : 2'd3;
    wire [2:0] start    = {addr[2], first};
    wire       second2  = we && dword && addr[2] && rep_pair;
    wire       in_rep   = (state == S_REP) || (state == S_REPW);
    // The second half of a doubleword writes only the words of each
    // doubleword's second half.
    wire       rep_skip = rep_low && !rw[1];
    wire [9:0] rep_wa   = {addr[10:3], 2'b00} + {4'd0, rw};
    wire       rep_end  = (rw == rep_c[6:1]);

    wire beyond = (addr[25:23] != 3'd0);

    // `left` stays at the line length less one here. A word is visible
    // to the drain only on the clock after it has been captured.
    reg [35:0] line [0:7];
    reg [3:0] captured;
    reg [3:0] beat;
    assign ss_idle = state == S_IDLE && !rep_pair && !used_q && !over_q;
    wire posting = (BUFFER_LINES != 0) && (state == S_POST);
    wire capture = posting && (captured <= {1'b0, left});
    wire [35:0] buffered = line[beat[3:1]];
    always @(posedge clk) begin
        if (capture && req)
            line[captured[2:0]] <= {be, wdata};
    end

    // `addr` and `len` are the first word's while the command is
    // offered: the processor holds them until that word is answered.
    assign cmd_valid = (state == S_CMD) || ((state == S_REP) && !rep_skip);
    assign cmd_we    = posting || we;
    assign cmd_addr  = in_rep ? {addr[22:11], rep_wa} : {addr[22:2], 1'b0};
    assign cmd_len   = in_rep ? 4'd0 : {len, 1'b1};
    // Not while `mid`: the processor is taking the answer and the next
    // word's data is not on the bus until the cycle after.
    assign wr_valid  = posting ? ({1'b0, beat[3:1]} < captured)
                     : (state == S_REPW) || ((state == S_DATA) && we && !mid);
    // A repeated word is the bus's half for its place in a doubleword,
    // whole but where the run begins or ends inside it.
    assign wr_data   = posting ? {2'b00, beat[0] ? buffered[15:0] : buffered[31:16]}
                     : {2'b00, (in_rep ? rw[0] : second) ? wdata[15:0] : wdata[31:16]};
    assign wr_be     = posting ? (beat[0] ? buffered[33:32] : buffered[35:34])
                     : in_rep ? {!((rw == {4'd0, rep_s[2:1]}) && rep_s[0]),
                                 !(rep_end && !rep_c[0])}
                     : second ? be[1:0] : be[3:2];
    assign ready     = (state == S_DONE) || mid || capture;
    assign rdata     = word;
    assign over      = over_q;
    assign rep_used  = used_q;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state  <= S_IDLE;
            captured <= 4'd0;
            beat     <= 4'd0;
            second <= 1'b0;
            mid    <= 1'b0;
            left   <= 3'd0;
            word   <= 32'd0;
            over_q <= 1'b0;
            rw       <= 6'd0;
            rep_s    <= 3'd0;
            rep_c    <= 7'd0;
            rep_pair <= 1'b0;
            rep_low  <= 1'b0;
            used_q   <= 1'b0;
        end else begin
            over_q <= 1'b0;
            used_q <= 1'b0;
            mid    <= 1'b0;
            case (state)
                S_IDLE: begin
                    second <= 1'b0;
                    if (req) begin
                        // Whatever comes next, it is not the second
                        // half of the doubleword before it, unless it
                        // is (below).
                        rep_pair <= 1'b0;
                        if (beyond) begin
                            word   <= 32'd0;
                            over_q <= 1'b1;
                            state  <= S_DONE;
                        end else if (we && rep) begin
                            // Armed: this write is the run, and the
                            // mode is used up. A run that ends before
                            // the store's first byte writes nothing.
                            used_q   <= 1'b1;
                            rep_s    <= start;
                            rep_c    <= rep_count;
                            rep_low  <= 1'b0;
                            rep_pair <= dword && !addr[2] && (len == 3'd0);
                            rw       <= {4'd0, start[2:1]};
                            state    <= (rep_count < {4'd0, start}) ? S_DONE : S_REP;
                        end else if (second2) begin
                            rep_low  <= 1'b1;
                            rw       <= {4'd0, rep_s[2:1]};
                            state    <= (rep_c < {4'd0, rep_s}) ? S_DONE : S_REP;
                        end else begin
                            left   <= len;
                            state  <= S_CMD;
                        end
                    end
                end
                S_REP: begin
                    if (rep_skip) begin
                        rw <= rw + 6'd1;
                        if (rep_end)
                            state <= S_DONE;
                    end else if (cmd_ready) begin
                        state <= S_REPW;
                    end
                end
                S_REPW: begin
                    if (wr_ready) begin
                        rw    <= rw + 6'd1;
                        state <= rep_end ? S_DONE : S_REP;
                    end
                end
                S_CMD: begin
                    if (cmd_ready) begin
                        captured <= 4'd0;
                        beat <= 4'd0;
                        state <= (BUFFER_LINES != 0 && we && left != 0) ? S_POST : S_DATA;
                    end
                end
                S_POST: begin
                    if (capture && req)
                        captured <= captured + 4'd1;
                    if (wr_valid && wr_ready) begin
                        beat <= beat + 4'd1;
                        if (beat == {left, 1'b1})
                            state <= S_IDLE;
                    end
                end
                S_DATA: begin
                    if (we) begin
                        if (wr_valid && wr_ready) begin
                            second <= !second;
                            if (second) begin
                                if (left == 3'd0) begin
                                    state <= S_DONE;
                                end else begin
                                    left <= left - 3'd1;
                                    mid  <= 1'b1;
                                end
                            end
                        end
                    end else if (PAIR_READS != 0 && rd_valid && rd_pair) begin
                        word <= {rd_data[15:0], rd_lo};
                        if (rd_last)
                            state <= S_DONE;
                        else
                            mid <= 1'b1;
                    end else if (rd_valid) begin
                        word   <= {word[15:0], rd_data[15:0]};
                        second <= !second;
                        if (rd_last)
                            state <= S_DONE;
                        else if (second)
                            mid <= 1'b1;
                    end
                end
                default: state <= S_IDLE;
            endcase
        end
    end
endmodule
