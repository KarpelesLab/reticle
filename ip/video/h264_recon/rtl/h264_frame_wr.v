// h264_frame_wr — the decoded picture's way into SDRAM: row records
// from `h264_deblock` in, bursts on an `sdram_burst` client port out.
//
// What it does
//   Holds up to 64 records from the deblocker in a queue and turns each
//   header and the words after it into one write burst: a luma row
//   segment of 16 samples is 8 SDRAM words (cmd_len 7), a chroma one of
//   8 samples is 4 (cmd_len 3). Two samples a word, the even one in bits
//   7:0, which is the tiled layout's packing; each 32-bit record word is
//   two beats, its low half first.
//
//   A segment never leaves its tile: it starts at a multiple of 16
//   (luma) or 8 (chroma) samples, and a tile row is 32 samples, so a
//   burst stays inside one 512-word SDRAM row as the port requires.
//
//   `pic_done` pulses once the end-of-picture record has been reached,
//   which is after every burst of the picture has had its last beat
//   accepted.
//
// Where a sample goes
//   `frame_addr` of `ip/memory/sdram_burst` maps (frame, plane, x, y) to
//   the word address, as every client of the frame layout does. It is
//   asked on the way into the queue, between two registers, and a
//   header waits in the queue as its address: asked at the queue's head
//   it stood between the queue's lookup-table memory and `cmd_addr`,
//   10.7 ns of 10 by the flow's estimate (3 December 2026).
module h264_frame_wr #(
    // `frame_addr`'s luma tiles across and down: 40 x 23 is 1280 x 720.
    parameter integer TW = 40,
    parameter integer TH = 23
) (
    input  wire        clk,
    input  wire        rst_n,

    input  wire        op_valid,
    input  wire [33:0] op_data,
    output wire        op_room,

    output reg         cmd_valid,
    input  wire        cmd_ready,
    output wire        cmd_we,
    output reg  [23:0] cmd_addr,
    output reg  [3:0]  cmd_len,
    output reg         wr_valid,
    input  wire        wr_ready,
    output reg  [15:0] wr_data,
    output wire [1:0]  wr_be,

    output reg         pic_done
);
    assign cmd_we = 1'b1;
    assign wr_be  = 2'b11;

    // -----------------------------------------------------------------
    // The queue
    // -----------------------------------------------------------------
    reg [33:0] q [0:63];
    reg [5:0]  wp, rp;
    reg [6:0]  count;

    wire       q_empty = (count == 7'd0);
    wire [33:0] q_head = q[rp];
    reg        pop;

    // Eight free entries: a whole luma record of five, and the three
    // pushes that may be on their way when the deblocker looks — its
    // own registered one and the record waiting here for its address.
    assign op_room = (count <= 7'd56);

    // A record on its way in. A header leaves for the queue as
    // {01, 0, address[23:0], words - 1}.
    reg         in_v;
    reg  [33:0] in_d;
    wire [23:0] in_addr;
    wire [4:0]  in_run;
    frame_addr #(.TW(TW), .TH(TH)) where (
        .frame({1'b0, in_d[31:28]}),
        .plane(in_d[27:26]),
        .x(in_d[14:4]),
        .y(in_d[25:15]),
        .addr(in_addr),
        .run(in_run)
    );
    // A row segment starts at a multiple of 16 (luma) or 8 (chroma)
    // samples, so `run` is always at least the 8 or 4 words of a burst.
    wire unused_run = &{1'b0, in_run};
    wire [33:0] q_in = (in_d[33:32] == 2'b01) ? {2'b01, 5'd0, in_addr, in_d[2:0]} : in_d;

    always @(posedge clk) begin
        in_d <= op_data;
        if (in_v) q[wp] <= q_in;
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            wp <= 6'd0;
            rp <= 6'd0;
            count <= 7'd0;
            in_v <= 1'b0;
        end else begin
            in_v <= op_valid;
            if (in_v) wp <= wp + 6'd1;
            if (pop) rp <= rp + 6'd1;
            count <= count + {6'd0, in_v} - {6'd0, pop};
        end
    end

    // -----------------------------------------------------------------
    // Bursts
    // -----------------------------------------------------------------
    localparam [2:0] W_HEAD = 3'd0;   // a header, or the end of the picture
    localparam [2:0] W_CMD  = 3'd1;   // the command waits for the port
    localparam [2:0] W_POP  = 3'd2;   // the next word, once it is queued
    localparam [2:0] W_LO   = 3'd3;   // its low half on the port
    localparam [2:0] W_HI   = 3'd4;   // its high half on the port

    reg [2:0]  ws;
    reg [2:0]  words;          // record words not yet taken from the queue
    reg [15:0] word_hi;

    // The high beat accepted with another word waiting: take it at once.
    wire next_now = (ws == W_HI) && wr_ready && (words != 3'd0) && !q_empty;

    always @* begin
        case (ws)
            W_HEAD:  pop = !q_empty;
            W_POP:   pop = !q_empty;
            W_HI:    pop = next_now;
            default: pop = 1'b0;
        endcase
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ws <= W_HEAD; words <= 3'd0; word_hi <= 16'd0;
            cmd_valid <= 1'b0; cmd_addr <= 24'd0; cmd_len <= 4'd0;
            wr_valid <= 1'b0; wr_data <= 16'd0;
            pic_done <= 1'b0;
        end else begin
            pic_done <= 1'b0;
            case (ws)
                W_HEAD: if (!q_empty) begin
                    if (q_head[33:32] == 2'b10) begin
                        pic_done <= 1'b1;
                    end else if (q_head[33:32] == 2'b01) begin
                        cmd_valid <= 1'b1;
                        cmd_addr  <= q_head[26:3];
                        cmd_len   <= {q_head[2:0], 1'b1};
                        words     <= q_head[2:0] + 3'd1;
                        ws        <= W_CMD;
                    end
                end
                W_CMD: if (cmd_ready) begin
                    cmd_valid <= 1'b0;
                    ws        <= W_POP;
                end
                W_POP: if (!q_empty) begin
                    wr_valid <= 1'b1;
                    wr_data  <= q_head[15:0];
                    word_hi  <= q_head[31:16];
                    words    <= words - 3'd1;
                    ws       <= W_LO;
                end
                W_LO: if (wr_ready) begin
                    wr_data <= word_hi;
                    ws      <= W_HI;
                end
                W_HI: if (wr_ready) begin
                    if (next_now) begin
                        wr_data <= q_head[15:0];
                        word_hi <= q_head[31:16];
                        words   <= words - 3'd1;
                        ws      <= W_LO;
                    end else begin
                        wr_valid <= 1'b0;
                        ws <= (words == 3'd0) ? W_HEAD : W_POP;
                    end
                end
                default: ws <= W_HEAD;
            endcase
        end
    end
endmodule
