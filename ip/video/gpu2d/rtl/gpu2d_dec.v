// gpu2d_dec — one video decoder of the GPU, with its bitstream DMA and
// the bridge from its two `sdram_burst` client ports to one client of the
// GPU's arbiter.
//
// What it does
//   KIND picks the decoder: 0 `jpeg_dec`, 1 `mpeg2_dec`, 2 `h264_dec`.
//   All three have one shape (their READMEs): a byte stream in, two
//   16-bit `sdram_burst` client ports packed as the controller packs them
//   (port 0 writes, port 1 reads), the `disp`/`rel` handshake and a
//   status byte. Around it, as `h264_accel` does for `h264_dec` (its
//   README, "The master port" and "Ordering"; this is a rewrite of that
//   bridge, not an instance of it):
//
//     * a DMA reading `go_len` bytes from `go_addr` into `in_byte`, a
//       doubleword a request, `in_last` with the final byte when
//       `go_last` was given;
//     * port 0's write bursts gathered by doubleword into a queue of
//       WQ_DEPTH, each written by a request under the lanes it covers: a
//       burst's beats are taken while the queue has room, whatever is
//       being written, and the queue is written as runs (README.md,
//       "Writes, posted");
//     * port 1's read bursts read a doubleword a request and handed to
//       the decoder a word a clock, from a buffer of two doublewords: the
//       next doubleword is asked for as the one before is answered, so a
//       burst reaches the memory as a run, and the next burst, taken
//       while one is out, is asked for as the last doubleword of the one
//       before is answered (README.md, "MPEG-2 through the bridge");
//     * one sequencer serving one of those at a time, start to finish. A
//       read command is taken only when the queue is empty, so every
//       write that joined before a read has been answered before the
//       read's first request: the decoders' only ordering need.
//
//   The decoder's word address w (`frame_addr`'s) is the byte
//   `fbase * 8 + 2 * w`.
//
//   The engine sees: a picture offered (`vis`) only once every write
//   accepted before the decoder offered it has been answered; its slot,
//   order count, size, format and (H.264) crop origin; `pop` takes it.
//   A table keeps each taken slot's picture description until `rel`
//   gives the slot back, and `cur` is the slot taken last and not yet
//   given back. `done` is the stream over: the byte marked last has gone
//   in and nothing has happened for DONE_WAIT clocks — no request, no
//   burst, no command from the decoder, no picture offered.
//   `refused` is a status bit that means a refused picture or stream.
//
//   `srst` resets the decoder and all of this but `fbase`, once the
//   request and the burst under way are over, holding the decoder in
//   reset for 16 clocks; `rst_busy` is high until then.
//
// What it does not do
//   More than one request at a time: the master port has one out, and a
//   write burst, a read burst and the stream's fetch take turns. No
//   check that the region or the bitstream is in RAM.
module gpu2d_dec #(
    parameter KIND      = 0,
    parameter AW        = 32,
    // frame_addr's layout, and the decoder's slots.
    parameter TW        = 40,
    parameter TH        = 23,
    parameter NSLOT     = 4,
    // Doublewords of port 0's writes queued: a power of two.
    parameter WQ_DEPTH  = 32,
    // h264_dec's own, passed through.
    parameter MAX_W_MBS  = 80,
    parameter REORDER    = 16,
    parameter EOS_WAIT   = 4096,
    parameter EN_CABAC   = 0,
    parameter EN_B       = 0,
    parameter EN_8X8     = 0,
    parameter EN_WP      = 0,
    parameter EN_SCALING = 0,
    parameter EN_POC1    = 0,
    parameter PPS_IDS    = 1
) (
    input  wire          clk,
    input  wire          rst_n,

    input  wire          srst,
    output wire          rst_busy,

    // A chunk of bitstream: given only while `fetching` and `rst_busy`
    // are low.
    input  wire          go,
    input  wire [AW-1:0] go_addr,
    input  wire [31:0]   go_len,
    input  wire          go_last,
    // JPEG's scale (1/1, 1/2, 1/4, 1/8), taken with the chunk and held
    // until the next: the decoder samples it at each image's SOI. The
    // other decoders ignore it.
    input  wire [1:0]    go_scale,
    output reg           fetching,

    input  wire [AW-1:3] fbase,

    // The picture offered.
    output wire          vis,
    output wire [3:0]    v_slot,
    output wire [31:0]   v_poc,
    output wire [11:0]   v_w,
    output wire [11:0]   v_h,
    output wire [1:0]    v_fmt,
    output wire [6:0]    v_x0,
    output wire [6:0]    v_y0,
    input  wire          pop,

    // Slots given back, and the table of those held.
    input  wire          rel,
    input  wire [3:0]    rel_slot,
    input  wire [3:0]    q_slot,
    output wire          q_held,
    output wire [11:0]   q_w,
    output wire [11:0]   q_h,
    output wire [1:0]    q_fmt,
    output wire [6:0]    q_x0,
    output wire [6:0]    q_y0,
    output reg  [15:0]   held,
    output reg           cur_v,
    output reg  [3:0]    cur_slot,

    output reg           done,
    output wire [7:0]    status,
    output wire          refused,
    output reg           err_rise,

    // The arbiter's client port.
    output reg           c_req,
    output reg           c_we,
    output reg  [AW-1:3] c_addr,
    output reg  [63:0]   c_wdata,
    output reg  [7:0]    c_be,
    input  wire          c_ready,
    input  wire [63:0]   c_rdata
);
    // A refused picture or stream (each decoder's README, "What it
    // refuses"; h264_dec's status[0]).
    localparam [7:0] REFUSE   = (KIND == 2) ? 8'h01 : 8'h1F;
    localparam integer DONE_WAIT = (KIND == 2) ? EOS_WAIT + 4096 : 8192;
    localparam integer QW     = $clog2(DONE_WAIT + 1);
    localparam integer WQB    = $clog2(WQ_DEPTH);

    // -----------------------------------------------------------------
    // The decoder
    // -----------------------------------------------------------------
    reg         dec_run;           // low while a soft reset holds it
    wire        dec_rst_n = rst_n & dec_run;

    wire [7:0]  in_byte;
    wire        in_valid, in_last, in_ready;
    wire [1:0]  cmd_valid, cmd_we;
    wire [1:0]  cmd_ready;
    wire [47:0] cmd_addr;
    wire [7:0]  cmd_len;
    wire [1:0]  wr_valid;
    wire [1:0]  wr_ready;
    wire [31:0] wr_data;
    wire [3:0]  wr_be;
    wire [1:0]  rd_valid, rd_last;
    wire [31:0] rd_data;
    wire        disp_valid;
    wire [3:0]  disp_frame;
    wire [31:0] disp_poc;
    wire [11:0] disp_w, disp_h;
    wire [1:0]  disp_fmt;
    wire [6:0]  disp_x0, disp_y0;
    reg         pop_q;             // disp_ready
    reg         rel_q;             // rel_valid
    reg  [3:0]  rel_s;
    wire [7:0]  dstatus;

    generate
        if (KIND == 0) begin : g_jpeg
            reg [1:0] scale_q;
            always @(posedge clk or negedge rst_n)
                if (!rst_n)  scale_q <= 2'd0;
                else if (go) scale_q <= go_scale;
            jpeg_dec #(.TW(TW), .TH(TH), .NSLOT(NSLOT), .REDUCED(1)) dec (
                .clk(clk), .rst_n(dec_rst_n),
                .in_byte(in_byte), .in_valid(in_valid), .in_last(in_last), .in_ready(in_ready),
                .cmd_valid(cmd_valid), .cmd_ready(cmd_ready), .cmd_we(cmd_we),
                .cmd_addr(cmd_addr), .cmd_len(cmd_len),
                .wr_valid(wr_valid), .wr_ready(wr_ready), .wr_data(wr_data), .wr_be(wr_be),
                .rd_valid(rd_valid), .rd_data(rd_data), .rd_last(rd_last),
                .disp_valid(disp_valid), .disp_ready(pop_q),
                .disp_frame(disp_frame), .disp_poc(disp_poc),
                .disp_w(disp_w), .disp_h(disp_h), .disp_fmt(disp_fmt),
                .rel_valid(rel_q), .rel_frame(rel_s),
                .status(dstatus), .scale(scale_q)
            );
            assign disp_x0 = 7'd0;
            assign disp_y0 = 7'd0;
        end else if (KIND == 1) begin : g_mpeg2
            wire unused_scale = &{1'b0, go_scale};
            mpeg2_dec #(.TW(TW), .TH(TH), .NSLOT(NSLOT)) dec (
                .clk(clk), .rst_n(dec_rst_n),
                .in_byte(in_byte), .in_valid(in_valid), .in_last(in_last), .in_ready(in_ready),
                .cmd_valid(cmd_valid), .cmd_ready(cmd_ready), .cmd_we(cmd_we),
                .cmd_addr(cmd_addr), .cmd_len(cmd_len),
                .wr_valid(wr_valid), .wr_ready(wr_ready), .wr_data(wr_data), .wr_be(wr_be),
                .rd_valid(rd_valid), .rd_data(rd_data), .rd_last(rd_last),
                .disp_valid(disp_valid), .disp_ready(pop_q),
                .disp_frame(disp_frame), .disp_poc(disp_poc),
                .disp_w(disp_w), .disp_h(disp_h), .disp_fmt(disp_fmt),
                .rel_valid(rel_q), .rel_frame(rel_s),
                .status(dstatus)
            );
            assign disp_x0 = 7'd0;
            assign disp_y0 = 7'd0;
        end else begin : g_h264
            wire unused_scale = &{1'b0, go_scale};
            wire [11:0] w_mbs, h_mbs;
            wire [23:0] crop;
            h264_dec #(
                .MAX_W_MBS(MAX_W_MBS), .TW(TW), .TH(TH), .NSLOT(NSLOT),
                .REORDER(REORDER), .EOS_WAIT(EOS_WAIT),
                .EN_CABAC(EN_CABAC), .EN_B(EN_B), .EN_8X8(EN_8X8),
                .EN_WP(EN_WP), .EN_SCALING(EN_SCALING),
                .EN_POC1(EN_POC1), .PPS_IDS(PPS_IDS)
            ) dec (
                .clk(clk), .rst_n(dec_rst_n),
                .in_byte(in_byte), .in_valid(in_valid), .in_last(in_last), .in_ready(in_ready),
                .cmd_valid(cmd_valid), .cmd_ready(cmd_ready), .cmd_we(cmd_we),
                .cmd_addr(cmd_addr), .cmd_len(cmd_len),
                .wr_valid(wr_valid), .wr_ready(wr_ready), .wr_data(wr_data), .wr_be(wr_be),
                .rd_valid(rd_valid), .rd_data(rd_data), .rd_last(rd_last),
                .disp_valid(disp_valid), .disp_ready(pop_q),
                .disp_frame(disp_frame), .disp_poc(disp_poc),
                .rel_valid(rel_q), .rel_frame(rel_s),
                .status(dstatus),
                .pic_w_mbs(w_mbs), .pic_h_mbs(h_mbs), .pic_crop(crop)
            );
            // The SPS's cropping in samples: frames only (field coding is
            // refused), 4:2:0, so a crop unit is two samples each way.
            // The crop offsets are six bits, so only w_mbs[7:0] and
            // h_mbs[7:0] can matter to a 12-bit size.
            wire [12:0] cw = {crop[23:18], 1'b0} + {crop[17:12], 1'b0};
            wire [12:0] chh = {crop[11:6], 1'b0} + {crop[5:0], 1'b0};
            wire [12:0] fw = {w_mbs[8:0], 4'd0} - cw;
            wire [12:0] fh = {h_mbs[8:0], 4'd0} - chh;
            assign disp_w   = fw[11:0];
            assign disp_h   = fh[11:0];
            assign disp_fmt = 2'd1;
            assign disp_x0  = {crop[23:18], 1'b0};
            assign disp_y0  = {crop[11:6], 1'b0};
        end
    endgenerate

    assign status  = dstatus;
    assign refused = (dstatus & REFUSE) != 8'd0;

    // Port 0 only writes and port 1 only reads, by construction of each
    // decoder; the other halves are not looked at.
    wire unused_ports = &{1'b0, cmd_we, wr_valid[1], wr_data[31:16], wr_be[3:2]};

    // -----------------------------------------------------------------
    // State
    // -----------------------------------------------------------------
    localparam [2:0] Q_IDLE  = 3'd0;
    localparam [2:0] Q_WR    = 3'd1;
    localparam [2:0] Q_RD    = 3'd2;
    localparam [2:0] Q_FETCH = 3'd3;
    localparam [2:0] Q_RST   = 3'd4;
    reg  [2:0]  q;

    localparam [1:0] C_FREE = 2'd0;   // no burst
    localparam [1:0] C_FILL = 2'd1;   // its beats are coming
    reg  [1:0]  cst;

    reg            rst_req;
    reg  [AW-1:0]  f_addr;           // the next byte
    reg  [31:0]    f_left;           // bytes left in the chunk
    reg            f_lastchunk;
    assign rst_busy = rst_req;

    // A picture the engine may see: offered, not being taken, and every
    // write accepted before the offer has been answered.
    reg         disp_valid_q;
    reg         disp_wait;
    // In the clock the offer rises, disp_wait is not yet set: the
    // collector itself says whether a write is still to go. (As first
    // written, without this term, that clock showed the offer, and the
    // engine, waiting in DEC_WAIT, took it at once: the JPEG test's
    // 4:4:4 image was blitted before its last Cr row was in memory.)
    wire        d_rise = disp_valid && !disp_valid_q;
    // A write taken and not yet answered: a burst's beats coming, or a
    // doubleword in the queue (the one being written stays in it until
    // it is answered).
    wire        w_pend;
    assign vis    = disp_valid && !pop_q && !pop && !disp_wait
                    && !(d_rise && w_pend) && dec_run && !rst_req;
    assign v_slot = disp_frame;
    assign v_poc  = disp_poc;
    assign v_w    = disp_w;
    assign v_h    = disp_h;
    assign v_fmt  = disp_fmt;
    assign v_x0   = disp_x0;
    assign v_y0   = disp_y0;

    // The table of slots taken: {fmt, w, h, x0, y0}.
    reg  [39:0] tinfo [0:15];
    always @(posedge clk)
        if (pop) tinfo[disp_frame] <= {disp_fmt, disp_w, disp_h, disp_x0, disp_y0};
    wire [39:0] qi = tinfo[q_slot];
    assign q_held = held[q_slot];
    assign q_fmt  = qi[39:38];
    assign q_w    = qi[37:26];
    assign q_h    = qi[25:14];
    assign q_x0   = qi[13:7];
    assign q_y0   = qi[6:0];

    reg         ended;     // the byte marked in_last has gone in

    // -----------------------------------------------------------------
    // The bitstream: one doubleword at a time
    // -----------------------------------------------------------------
    reg  [63:0] fbuf;
    reg  [2:0]  fb_ptr;
    reg  [3:0]  fb_n;          // bytes of fbuf still to go in
    reg  [2:0]  fp_ptr;        // where the requested doubleword's bytes start
    reg  [3:0]  fp_n;          // and how many
    wire        f_want = fetching && f_left != 32'd0 && fb_n == 4'd0;
    wire [3:0]  f_room = 4'd8 - {1'b0, f_addr[2:0]};
    wire [3:0]  f_take = (f_left < {28'd0, f_room}) ? f_left[3:0] : f_room;

    assign in_valid = fb_n != 4'd0 && dec_run;
    assign in_byte  = fbuf[{fb_ptr, 3'b000} +: 8];
    wire   chunk_end = fb_n == 4'd1 && f_left == 32'd0;
    assign in_last  = f_lastchunk && chunk_end;
    wire   took     = in_valid && in_ready;

    // -----------------------------------------------------------------
    // Port 0: a write burst gathered by doubleword into the queue
    // -----------------------------------------------------------------
    // A burst's beats fill one doubleword's lanes (c_d, c_b); the beat
    // that ends a doubleword, at its last lane or as the burst's last,
    // puts it in the queue with its lanes, and the sequencer writes the
    // queue from its head. The beats wait while the queue is full; the
    // next burst's command is taken once the burst before has all been
    // taken.
    reg  [21:0] c_wa;          // the doubleword being filled
    reg  [1:0]  c_lane;        // the next beat's lane
    reg  [3:0]  c_left;        // beats after this one
    reg  [63:0] c_d;
    reg  [7:0]  c_b;
    wire        c_take = cmd_valid[0] && cmd_ready[0];

    reg  [21:0] wq_a [0:WQ_DEPTH-1];
    reg  [7:0]  wq_b [0:WQ_DEPTH-1];
    reg  [63:0] wq_d [0:WQ_DEPTH-1];
    reg  [WQB-1:0] wq_wp, wq_rp;
    reg  [WQB:0]   wq_n;       // doublewords in the queue
    localparam [WQB:0] WQ_FULL = WQ_DEPTH;
    wire        wq_room = wq_n != WQ_FULL;

    assign cmd_ready[0] = cst == C_FREE && dec_run && !rst_req;
    assign wr_ready[0]  = cst == C_FILL && wq_room;
    assign wr_ready[1]  = 1'b0;
    wire        c_beat = wr_valid[0] && wr_ready[0];
    wire        c_push = c_beat && (c_lane == 2'd3 || c_left == 4'd0);
    assign w_pend = cst != C_FREE || wq_n != {(WQB+1){1'b0}};

    // The doubleword as this beat leaves it.
    reg  [63:0] c_dn;
    reg  [7:0]  c_bn;
    always @(*) begin
        c_dn = c_d;
        c_bn = c_b;
        case (c_lane)
            2'd0:    begin c_dn[15:0]  = wr_data[15:0]; c_bn[1:0] = wr_be[1:0]; end
            2'd1:    begin c_dn[31:16] = wr_data[15:0]; c_bn[3:2] = wr_be[1:0]; end
            2'd2:    begin c_dn[47:32] = wr_data[15:0]; c_bn[5:4] = wr_be[1:0]; end
            default: begin c_dn[63:48] = wr_data[15:0]; c_bn[7:6] = wr_be[1:0]; end
        endcase
    end

    always @(posedge clk)
        if (c_push) begin
            wq_a[wq_wp] <= c_wa;
            wq_b[wq_wp] <= c_bn;
            wq_d[wq_wp] <= c_dn;
        end
    // The head, and the doubleword after it: a run goes on with it, in
    // the clock the head is answered, when it is in the queue already.
    wire [WQB-1:0] wq_rp1 = wq_rp + 1'b1;
    wire [21:0] h_a    = wq_a[wq_rp];
    wire [21:0] h1_a   = wq_a[wq_rp1];
    wire        wq_two = wq_n > {{(WQB-1){1'b0}}, 2'd1};

    // -----------------------------------------------------------------
    // Port 1: read bursts, a doubleword a request, the next asked for as
    // the one before is answered
    // -----------------------------------------------------------------
    // Two sides. The asking side walks a burst's doublewords from r_next
    // to r_end; the hand-over side gives the words to the decoder a clock
    // each from rbuf, with a second doubleword waiting in wbuf. A request
    // is made whenever the doubleword it brings will find wbuf free, so a
    // burst's doublewords are asked for back to back (the memory sees a
    // run), and the next burst's first is asked for as the last of the
    // one before is answered.
    reg  [23:0] r_next;        // the next word to request
    reg  [23:0] r_end;         // the burst's last word
    reg         r_act;         // r_next .. r_end still to be asked for
    // What the request out brings: its first lane, its words, whether it
    // ends its burst.
    reg  [1:0]  rp_lane;
    reg  [2:0]  rp_n;
    reg         rp_last;
    // The doubleword being handed over.
    reg  [63:0] rbuf;
    reg  [1:0]  r_lane;        // the next word's lane
    reg  [2:0]  rb_n;          // words of rbuf still to hand over
    reg         rb_last;       // its last word ends a burst
    // The doubleword waiting.
    reg  [63:0] wbuf;
    reg  [1:0]  wb_lane;
    reg  [2:0]  wb_n;
    reg         wb_last;
    reg         wb_full;

    wire        rd_go = rb_n != 3'd0 && dec_run;
    assign rd_valid = {rd_go, 1'b0};
    assign rd_last  = {rd_go && rb_last && rb_n == 3'd1, 1'b0};
    assign rd_data  = {rbuf[{r_lane, 4'b0000} +: 16], 16'd0};

    wire        r_same = r_end[23:2] == r_next[23:2];
    wire [1:0]  r_hi   = r_same ? r_end[1:0] : 2'd3;
    wire [2:0]  r_cnt  = {1'b0, r_hi} - {1'b0, r_next[1:0]} + 3'd1;

    // A doubleword answered at this edge, whether rbuf is free for one
    // after it, and whether wbuf will be: a request may go out at this
    // edge only if wbuf will be free when its answer comes, which is at
    // least one edge later, and nothing else fills wbuf meanwhile.
    wire        r_arrive = q == Q_RD && c_req && c_ready;
    wire        r_hfree  = rb_n <= 3'd1;
    wire        wb_next  = r_hfree ? (wb_full & r_arrive) : (wb_full | r_arrive);
    wire        r_ask    = r_act && !wb_next && (!c_req || c_ready);

    // The fetch goes first after a memory burst when it has nothing.
    reg         f_prio;
    // A read command is taken into a register first and served from it
    // the clock after, ahead of a write collected since: the burst's end
    // (r_end) is then summed from a register, not from the decoder's
    // command outputs (README.md, "Routed timing"), and the order is the
    // one taking it at once gave.
    reg         k_v;
    reg  [23:0] k_addr;
    reg  [3:0]  k_len;
    // Taken while idle, or while a read burst is out, so that the next
    // is ready when the one before has all been asked for.
    assign cmd_ready[1] = (q == Q_IDLE || q == Q_RD) && !k_v && !rst_req && dec_run
                          && wq_n == {(WQB+1){1'b0}} && !(f_want && f_prio);
    wire        r_take = cmd_valid[1] && cmd_ready[1];

    reg  [3:0]  rst_cnt;
    wire        wq_pop = q == Q_WR && c_ready;
    // A run of writes goes on with the next doubleword when it is the
    // next address, or when the stream's fetch has nothing to wait for.
    wire        w_more = wq_two && !rst_req && (h1_a == h_a + 22'd1 || !f_want);

    wire [AW-1:3] fb_ext = fbase;
    wire [AW-1:3] dw_h   = fb_ext + {{(AW-25){1'b0}}, h_a};
    wire [AW-1:3] dw_h1  = fb_ext + {{(AW-25){1'b0}}, h1_a};
    wire [AW-1:3] dw_r   = fb_ext + {{(AW-25){1'b0}}, r_next[23:2]};

    reg  [QW-1:0] quiet;
    reg           done_given;
    reg  [7:0]    status_q;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            pop_q <= 1'b0;     rel_q <= 1'b0;   rel_s <= 4'd0;
            held <= 16'd0;     cur_v <= 1'b0;   cur_slot <= 4'd0;
            rst_req <= 1'b0;   dec_run <= 1'b1; rst_cnt <= 4'd0;
            f_addr <= {AW{1'b0}}; f_left <= 32'd0;
            fetching <= 1'b0;  f_lastchunk <= 1'b0;
            disp_valid_q <= 1'b0; disp_wait <= 1'b0;
            ended <= 1'b0;     done <= 1'b0;    done_given <= 1'b0;
            quiet <= {QW{1'b0}};
            status_q <= 8'd0;  err_rise <= 1'b0;
            fbuf <= 64'd0;     fb_ptr <= 3'd0;  fb_n <= 4'd0;
            fp_ptr <= 3'd0;    fp_n <= 4'd0;
            cst <= C_FREE;     c_wa <= 22'd0;   c_lane <= 2'd0;
            c_left <= 4'd0;    c_d <= 64'd0;    c_b <= 8'd0;
            wq_wp <= {WQB{1'b0}}; wq_rp <= {WQB{1'b0}}; wq_n <= {(WQB+1){1'b0}};
            r_next <= 24'd0;   r_end <= 24'd0;  r_act <= 1'b0;
            rp_lane <= 2'd0;   rp_n <= 3'd0;    rp_last <= 1'b0;
            rbuf <= 64'd0;     r_lane <= 2'd0;  rb_n <= 3'd0;   rb_last <= 1'b0;
            wbuf <= 64'd0;     wb_lane <= 2'd0; wb_n <= 3'd0;   wb_last <= 1'b0;
            wb_full <= 1'b0;
            f_prio <= 1'b0;
            k_v <= 1'b0;       k_addr <= 24'd0; k_len <= 4'd0;
            q <= Q_IDLE;
            c_req <= 1'b0;     c_we <= 1'b0;    c_addr <= {(AW-3){1'b0}};
            c_wdata <= 64'd0;  c_be <= 8'd0;
        end else begin
            // ---------------- the engine's handshakes ----------------
            pop_q <= pop;
            if (pop) begin
                held[disp_frame] <= 1'b1;
                cur_v            <= 1'b1;
                cur_slot         <= disp_frame;
            end
            rel_q <= rel && dec_run && !rst_req;
            if (rel) begin
                rel_s          <= rel_slot;
                held[rel_slot] <= 1'b0;
                if (cur_slot == rel_slot) cur_v <= 1'b0;
            end
            if (srst) rst_req <= 1'b1;
            if (go) begin
                fetching    <= 1'b1;
                f_addr      <= go_addr;
                f_left      <= go_len;
                f_lastchunk <= go_last;
                ended       <= 1'b0;
                done        <= 1'b0;
                done_given  <= 1'b0;
            end

            // ---------------- the offer ----------------
            disp_valid_q <= disp_valid;
            if (d_rise && w_pend) disp_wait <= 1'b1;
            else if (!w_pend)     disp_wait <= 1'b0;

            // ---------------- the status ----------------
            status_q <= dstatus;
            err_rise <= ((dstatus & ~status_q & REFUSE) != 8'd0) && dec_run;

            // ---------------- the bitstream into the decoder ----------------
            if (took) begin
                fb_ptr <= fb_ptr + 3'd1;
                fb_n   <= fb_n - 4'd1;
                if (chunk_end) begin
                    fetching <= 1'b0;
                    if (f_lastchunk) ended <= 1'b1;
                end
            end

            // ---------------- the stream's end ----------------
            if (!ended || go || q != Q_IDLE || k_v || w_pend
                || rb_n != 3'd0 || wb_full || cmd_valid != 2'b00 || disp_valid)
                quiet <= {QW{1'b0}};
            else if (quiet != DONE_WAIT[QW-1:0])
                quiet <= quiet + 1'b1;
            if (ended && quiet == DONE_WAIT[QW-1:0] && !done_given) begin
                done_given <= 1'b1;
                done       <= 1'b1;
            end

            // ---------------- port 0's gathering ----------------
            if (c_take) begin
                cst    <= C_FILL;
                c_wa   <= cmd_addr[23:2];
                c_lane <= cmd_addr[1:0];
                c_left <= cmd_len[3:0];
                c_b    <= 8'd0;
            end
            if (c_beat) begin
                c_lane <= c_lane + 2'd1;
                c_left <= c_left - 4'd1;
                if (c_left == 4'd0) cst <= C_FREE;
                if (c_push) begin
                    c_wa <= c_wa + 22'd1;
                    c_b  <= 8'd0;
                end else begin
                    c_d  <= c_dn;
                    c_b  <= c_bn;
                end
            end
            if (c_push) wq_wp <= wq_wp + 1'b1;
            if (wq_pop) wq_rp <= wq_rp1;
            wq_n <= wq_n + {{WQB{1'b0}}, c_push} - {{WQB{1'b0}}, wq_pop};

            // ---------------- port 1's hand-over ----------------
            // rbuf takes the doubleword waiting first, else the one
            // arriving, once its last word goes; wbuf what arrives while
            // rbuf is busy or already has a successor.
            if (r_hfree && wb_full) begin
                rbuf    <= wbuf;
                r_lane  <= wb_lane;
                rb_n    <= wb_n;
                rb_last <= wb_last;
            end else if (r_hfree && r_arrive) begin
                rbuf    <= c_rdata;
                r_lane  <= rp_lane;
                rb_n    <= rp_n;
                rb_last <= rp_last;
            end else if (rd_go) begin
                r_lane  <= r_lane + 2'd1;
                rb_n    <= rb_n - 3'd1;
            end
            if (r_arrive && !(r_hfree && !wb_full)) begin
                wbuf    <= c_rdata;
                wb_lane <= rp_lane;
                wb_n    <= rp_n;
                wb_last <= rp_last;
            end
            wb_full <= wb_next;

            // ---------------- the sequencer ----------------
            if (r_take) begin
                k_v    <= 1'b1;
                k_addr <= cmd_addr[47:24];
                k_len  <= cmd_len[7:4];
            end
            case (q)
                Q_IDLE: begin
                    if (rst_req) begin
                        q       <= Q_RST;
                        dec_run <= 1'b0;
                        rst_cnt <= 4'd0;
                    end else if (k_v) begin
                        q       <= Q_RD;
                        k_v     <= 1'b0;
                        r_next  <= k_addr;
                        r_end   <= k_addr + {20'd0, k_len};
                        r_act   <= 1'b1;
                    end else if (wq_n != {(WQB+1){1'b0}} && !(f_want && f_prio)) begin
                        q       <= Q_WR;
                        c_req   <= 1'b1;
                        c_we    <= 1'b1;
                        c_addr  <= dw_h;
                        c_be    <= wq_b[wq_rp];
                        c_wdata <= wq_d[wq_rp];
                    end else if (f_want && !r_take) begin
                        q       <= Q_FETCH;
                        c_req   <= 1'b1;
                        c_we    <= 1'b0;
                        c_addr  <= f_addr[AW-1:3];
                        c_be    <= 8'hFF;
                        fp_ptr  <= f_addr[2:0];
                        fp_n    <= f_take;
                        f_addr  <= f_addr + {{(AW-4){1'b0}}, f_take};
                        f_left  <= f_left - {28'd0, f_take};
                    end
                end
                Q_WR: if (c_ready) begin
                    if (w_more) begin
                        c_addr  <= dw_h1;
                        c_be    <= wq_b[wq_rp1];
                        c_wdata <= wq_d[wq_rp1];
                    end else begin
                        c_req  <= 1'b0;
                        c_we   <= 1'b0;
                        q      <= Q_IDLE;
                        f_prio <= 1'b1;
                    end
                end
                Q_RD: begin
                    if (r_ask) begin
                        c_req   <= 1'b1;
                        c_we    <= 1'b0;
                        c_addr  <= dw_r;
                        c_be    <= 8'hFF;
                        rp_lane <= r_next[1:0];
                        rp_n    <= r_cnt;
                        rp_last <= r_same;
                        r_next  <= {r_next[23:2] + 22'd1, 2'b00};
                        r_act   <= !r_same;
                        // The stream's fetch goes first after a burst.
                        if (r_same) f_prio <= 1'b1;
                    end else if (c_req) begin
                        if (c_ready) c_req <= 1'b0;
                    end else if (!r_act && !k_v) begin
                        q <= Q_IDLE;
                    end
                    // The next burst, taken while this one was out, once
                    // this one has all been asked for: its first
                    // doubleword is asked for as the last is answered.
                    if (!r_act && k_v) begin
                        k_v     <= 1'b0;
                        r_next  <= k_addr;
                        r_end   <= k_addr + {20'd0, k_len};
                        r_act   <= 1'b1;
                    end
                end
                Q_FETCH: if (c_ready) begin
                    c_req  <= 1'b0;
                    fbuf   <= c_rdata;
                    fb_ptr <= fp_ptr;
                    fb_n   <= fp_n;
                    q      <= Q_IDLE;
                    f_prio <= 1'b0;
                end
                Q_RST: begin
                    rst_cnt <= rst_cnt + 4'd1;
                    if (rst_cnt == 4'd15) begin
                        dec_run <= 1'b1;
                        rst_req <= 1'b0;
                        q       <= Q_IDLE;
                    end
                    cst <= C_FREE;
                    wq_wp <= {WQB{1'b0}}; wq_rp <= {WQB{1'b0}}; wq_n <= {(WQB+1){1'b0}};
                    k_v <= 1'b0;
                    fetching <= 1'b0; f_left <= 32'd0;
                    fb_n <= 4'd0; rb_n <= 3'd0; wb_full <= 1'b0; r_act <= 1'b0;
                    ended <= 1'b0; done <= 1'b0; done_given <= 1'b0;
                    disp_wait <= 1'b0;
                    f_prio <= 1'b0;
                    held <= 16'd0;
                    cur_v <= 1'b0;
                end
                default: q <= Q_IDLE;
            endcase
        end
    end
endmodule
