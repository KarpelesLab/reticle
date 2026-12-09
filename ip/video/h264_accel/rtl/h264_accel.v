// h264_accel — `h264_dec` as a memory-mapped device of a 64-bit
// request/ready system: registers on a slave port, the bitstream and
// the decoded frames in system RAM through one master port, and an
// interrupt line.
//
// What it is
//   A register file on the slave port of `riscv_clint`, `riscv_plic`
//   and `uart16550` (req, we, addr, wdata[64], be[8], rdata[64],
//   ready; one wait state, always), and one master port in the shape of
//   `rv64imac`'s data port (req held with its address until an edge
//   sees ready, which is the transfer; 64-bit doubleword-aligned
//   addresses, eight byte lanes, `be` meaningful on reads), carrying
//   three kinds of traffic for the decoder:
//
//     * the bitstream: a DMA reading BS_LEN bytes from BS_ADDR into
//       `in_byte` / `in_valid` / `in_last`, a doubleword at a time;
//     * port 0 of `h264_dec` (`h264_recon`'s, writes only): each burst
//       of 16-bit words is collected whole, then written out as one
//       doubleword access per doubleword it touches;
//     * port 1 (`h264_inter`'s, reads only): each burst read a
//       doubleword at a time and handed over a word a cycle.
//
//   The decoder's word address `w` (`frame_addr`'s {row, bank, column})
//   is the byte FRAME_BASE + 2 * w of system RAM. FRAME_BASE is
//   doubleword aligned, so the word's lane in its doubleword is w[1:0].
//
// Ordering
//   The decoder needs one thing of its memory: a reference read by
//   port 1 for picture n + 1 sees every word port 0 wrote for picture
//   n. `h264_dpb` lets no token of picture n + 1 through until
//   `h264_recon`'s `pic_done`, which follows the acceptance of the last
//   beat of n's last burst. Here a write burst *joins the queue* in the
//   cycle its last beat is accepted (the collector is then full), and a
//   read burst joins it in the cycle its command is taken, which is the
//   cycle the sequencer starts on it. The sequencer serves one burst at
//   a time, start to finish, and takes a read command only when the
//   collector is not full. So every write that joined before a read
//   command was taken is on the bus, with its `ready` seen, before that
//   read's first access is requested.
//
//   The display is the CPU, reading frames through its own port. A
//   picture is offered (`disp_valid`) some cycles after `pic_done`, and
//   its last burst may still be in the collector then. DISP shows a
//   picture only once every write accepted before `disp_valid` rose is
//   on the bus: if the collector was not empty in that cycle, the offer
//   is hidden until it next is.
//
// What it does not do
//   No bus errors (the bus has none), no cache maintenance (the core
//   has no caches), no check that FRAME_BASE's region or the bitstream
//   lies in RAM. One burst at a time: the 16-bit decoder ports, not the
//   bus, are the bound. README.md has the register map.
module h264_accel #(
    // h264_dec's parameters, passed through and readable in PARAMS.
    parameter integer MAX_W_MBS = 80,
    parameter integer TW        = 40,
    parameter integer TH        = 23,
    parameter integer NSLOT     = 16,
    parameter integer REORDER   = 16,
    parameter integer EOS_WAIT  = 4096,
    // Physical address bits the master port drives; the rest are zero.
    parameter integer AW        = 32
) (
    input  wire        clk,
    input  wire        rst_n,

    // The register port.
    input  wire        s_req,
    input  wire        s_we,
    input  wire [11:0] s_addr,
    input  wire [63:0] s_wdata,
    input  wire [7:0]  s_be,
    output reg  [63:0] s_rdata,
    output reg         s_ready,

    // The memory port.
    output reg         m_req,
    output reg         m_we,
    output wire [63:0] m_addr,
    output reg  [63:0] m_wdata,
    output reg  [7:0]  m_be,
    input  wire [63:0] m_rdata,
    input  wire        m_ready,

    output reg         irq
);
    // -----------------------------------------------------------------
    // The layout, as frame_addr derives it
    // -----------------------------------------------------------------
    localparam integer TWQ         = (TW + 3) / 4;
    localparam integer CTW         = (TW + 1) / 2;
    localparam integer CTH         = (TH + 1) / 2;
    localparam integer CTWQ        = (CTW + 3) / 4;
    localparam integer LUMA_ROWS   = TH * TWQ;
    localparam integer CHROMA_ROWS = CTH * CTWQ;
    localparam integer FRAME_ROWS  = LUMA_ROWS + 2 * CHROMA_ROWS;
    // Bytes from FRAME_BASE to the end of the last slot: NSLOT frames of
    // FRAME_ROWS rows in each of four banks, 512 words a row.
    localparam integer REGION      = NSLOT * FRAME_ROWS * 4096;
    // Quiet cycles after the last byte before the stream is called done:
    // the decoder's own end-of-stream wait, and h264_inter's 3 072-cycle
    // cache flush, with room.
    localparam integer DONE_WAIT   = EOS_WAIT + 4096;
    localparam integer QW          = $clog2(DONE_WAIT + 1);

    localparam [31:0] MAGIC   = 32'h4832_3634;   // "H264"
    localparam [15:0] VERSION = 16'h0001;        // interface 0.1

    // Register doubleword indices.
    localparam [8:0] R_ID      = 9'd0;
    localparam [8:0] R_CTRL    = 9'd1;
    localparam [8:0] R_STATUS  = 9'd2;
    localparam [8:0] R_PEND    = 9'd3;
    localparam [8:0] R_EN      = 9'd4;
    localparam [8:0] R_BSADDR  = 9'd5;
    localparam [8:0] R_BSLEN   = 9'd6;
    localparam [8:0] R_FBASE   = 9'd7;
    localparam [8:0] R_DISP    = 9'd8;
    localparam [8:0] R_DPOC    = 9'd9;
    localparam [8:0] R_REL     = 9'd10;
    localparam [8:0] R_PARAMS  = 9'd11;
    localparam [8:0] R_LAYOUT  = 9'd12;
    localparam [8:0] R_REGION  = 9'd13;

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
    reg         pop_q;             // disp_ready
    reg         rel_q;             // rel_valid
    reg  [3:0]  rel_slot;
    wire [7:0]  dstatus;

    h264_dec #(
        .MAX_W_MBS(MAX_W_MBS), .TW(TW), .TH(TH), .NSLOT(NSLOT),
        .REORDER(REORDER), .EOS_WAIT(EOS_WAIT)
    ) dec (
        .clk(clk), .rst_n(dec_rst_n),
        .in_byte(in_byte), .in_valid(in_valid), .in_last(in_last), .in_ready(in_ready),
        .cmd_valid(cmd_valid), .cmd_ready(cmd_ready), .cmd_we(cmd_we),
        .cmd_addr(cmd_addr), .cmd_len(cmd_len),
        .wr_valid(wr_valid), .wr_ready(wr_ready), .wr_data(wr_data), .wr_be(wr_be),
        .rd_valid(rd_valid), .rd_data(rd_data), .rd_last(rd_last),
        .disp_valid(disp_valid), .disp_ready(pop_q),
        .disp_frame(disp_frame), .disp_poc(disp_poc),
        .rel_valid(rel_q), .rel_frame(rel_slot),
        .status(dstatus)
    );

    // Port 0 only writes and port 1 only reads, by construction of the
    // two stages; the other halves are not looked at.
    wire unused_ports = &{1'b0, cmd_we, wr_valid[1], wr_data[31:16], wr_be[3:2]};

    // -----------------------------------------------------------------
    // State shared by the register file and the sequencer
    // -----------------------------------------------------------------
    localparam [2:0] Q_IDLE  = 3'd0;
    localparam [2:0] Q_WR    = 3'd1;
    localparam [2:0] Q_RD    = 3'd2;
    localparam [2:0] Q_FETCH = 3'd3;
    localparam [2:0] Q_RST   = 3'd4;
    reg  [2:0]  q;

    localparam [1:0] C_FREE = 2'd0;   // no burst
    localparam [1:0] C_FILL = 2'd1;   // its beats are coming
    localparam [1:0] C_FULL = 2'd2;   // collected: in the queue
    reg  [1:0]  cst;

    reg            rst_req;          // CTRL.RESET written, not yet done
    reg  [AW-1:0]  f_addr;           // BS_ADDR, advancing
    reg  [AW-1:0]  f_left;           // BS_LEN, counting down
    reg            f_go;             // a chunk is being fetched
    reg            f_lastchunk;      // it ends the stream
    reg  [AW-4:0]  fbase;            // FRAME_BASE >> 3
    reg  [3:0]     irq_en;
    reg            pend_fetched, pend_done, pend_dstat;
    reg  [31:0]    last_poc;

    // -----------------------------------------------------------------
    // The register port
    // -----------------------------------------------------------------
    wire [8:0]  sdw  = s_addr[11:3];
    wire        sact = s_req && !s_ready;
    wire        swr  = sact && s_we;
    wire        srd  = sact && !s_we;
    wire [63:0] smask = {{8{s_be[7]}}, {8{s_be[6]}}, {8{s_be[5]}}, {8{s_be[4]}},
                         {8{s_be[3]}}, {8{s_be[2]}}, {8{s_be[1]}}, {8{s_be[0]}}};
    wire [AW-1:0] smask_a = smask[AW-1:0];
    wire [AW-1:0] swd_a   = s_wdata[AW-1:0];

    // A picture the CPU may see: offered, not being taken, and every
    // write accepted before the offer is on the bus.
    // `disp_wait` is set at the edge after the offer rises, so in the
    // clock it rises the collector is looked at directly: a read of DISP
    // in that clock must not see a picture whose last burst is still in it.
    reg         disp_valid_q;
    reg         disp_wait;
    wire        disp_rise_busy = disp_valid && !disp_valid_q && cst != C_FREE;
    wire        vis = disp_valid && !pop_q && !disp_wait && !disp_rise_busy && dec_run;

    reg         ended;     // the byte marked in_last has gone in
    reg         done_st;   // and the decoder has been quiet since
    wire [3:0]  pend = {pend_dstat, pend_done, pend_fetched, vis};

    reg  [63:0] rd_mux;
    always @* begin
        case (sdw)
            R_ID:     rd_mux = {16'd0, VERSION, MAGIC};
            R_CTRL:   rd_mux = {61'd0, f_lastchunk, rst_req, f_go};
            R_STATUS: rd_mux = {52'd0, done_st, ended, rst_req, f_go, dstatus};
            R_PEND:   rd_mux = {60'd0, pend};
            R_EN:     rd_mux = {60'd0, irq_en};
            R_BSADDR: rd_mux = {{(64 - AW){1'b0}}, f_addr};
            R_BSLEN:  rd_mux = {{(64 - AW){1'b0}}, f_left};
            R_FBASE:  rd_mux = {{(64 - AW){1'b0}}, fbase, 3'b000};
            R_DISP:   rd_mux = vis ? {disp_poc, 27'd0, 1'b1, disp_frame} : 64'd0;
            R_DPOC:   rd_mux = {32'd0, last_poc};
            R_PARAMS: rd_mux = {EOS_WAIT[15:0], 1'b0, AW[6:0], 3'd0, REORDER[4:0],
                                3'd0, NSLOT[4:0], 1'b0, TH[6:0], 1'b0, TW[6:0], MAX_W_MBS[7:0]};
            R_LAYOUT: rd_mux = {4'd0, CTWQ[3:0], 3'd0, TWQ[4:0],
                                3'd0, FRAME_ROWS[12:0], 3'd0, CHROMA_ROWS[12:0],
                                3'd0, LUMA_ROWS[12:0]};
            R_REGION: rd_mux = {38'd0, REGION[25:0]};
            default:  rd_mux = 64'd0;
        endcase
    end

    wire pop_now   = srd && sdw == R_DISP && s_be[0] && vis;
    wire start_now = swr && sdw == R_CTRL && s_be[0] && s_wdata[0]
                     && !f_go && !rst_req && f_left != {AW{1'b0}};
    wire idle_regs = !f_go && !rst_req;

    // -----------------------------------------------------------------
    // The bitstream: one doubleword at a time
    // -----------------------------------------------------------------
    reg  [63:0] fbuf;
    reg  [2:0]  fb_ptr;
    reg  [3:0]  fb_n;          // bytes of fbuf still to go in
    reg  [2:0]  fp_ptr;        // where the requested doubleword's bytes start
    reg  [3:0]  fp_n;          // and how many
    wire        f_want = f_go && f_left != {AW{1'b0}} && fb_n == 4'd0;
    wire [3:0]  f_room = 4'd8 - {1'b0, f_addr[2:0]};
    wire [3:0]  f_take = (f_left < {{(AW - 4){1'b0}}, f_room}) ? f_left[3:0] : f_room;
    // The byte lanes f_take bytes from f_addr[2:0] cover.
    wire [15:0] f_lanes = ({8'd0, 8'hFF} >> (4'd8 - f_take)) << f_addr[2:0];

    assign in_valid = fb_n != 4'd0 && dec_run;
    assign in_byte  = fbuf[{fb_ptr, 3'b000} +: 8];
    wire   chunk_end = fb_n == 4'd1 && f_left == {AW{1'b0}};
    assign in_last  = f_lastchunk && chunk_end;
    wire   took     = in_valid && in_ready;

    // -----------------------------------------------------------------
    // Port 0: a write burst collected whole, by doubleword and lane
    // -----------------------------------------------------------------
    reg  [21:0] c_dw0;         // the burst's first doubleword
    reg  [1:0]  c_lane;        // the next beat's lane
    reg  [2:0]  c_dw;          // and doubleword, counted from c_dw0
    reg  [3:0]  c_left;        // beats after this one
    reg  [2:0]  c_last;        // the last doubleword's index
    wire        c_take = cmd_valid[0] && cmd_ready[0];
    wire        c_beat = wr_valid[0] && wr_ready[0];

    assign cmd_ready[0] = cst == C_FREE && dec_run && !rst_req;
    assign wr_ready[0]  = cst == C_FILL;
    assign wr_ready[1]  = 1'b0;

    wire [319:0] c_data;
    wire [39:0]  c_be;
    genvar gi, gl;
    generate
        for (gi = 0; gi < 5; gi = gi + 1) begin : cdw
            for (gl = 0; gl < 4; gl = gl + 1) begin : lane
                reg [15:0] d;
                reg [1:0]  b;
                always @(posedge clk) begin
                    if (c_beat && c_dw == gi && c_lane == gl) d <= wr_data[15:0];
                end
                always @(posedge clk or negedge rst_n) begin
                    if (!rst_n)                                        b <= 2'b00;
                    else if (c_take)                                   b <= 2'b00;
                    else if (c_beat && c_dw == gi && c_lane == gl)     b <= wr_be[1:0];
                end
                assign c_data[64*gi + 16*gl +: 16] = d;
                assign c_be[8*gi + 2*gl +: 2]      = b;
            end
        end
    endgenerate

    // -----------------------------------------------------------------
    // Port 1: a read burst, a doubleword at a time
    // -----------------------------------------------------------------
    reg  [23:0] r_next;        // the next word to request
    reg  [23:0] r_end;         // the burst's last word
    reg         r_asked;       // every doubleword has been requested
    reg  [4:0]  r_left;        // words still to hand over
    reg  [1:0]  r_lane;        // the next word's lane
    reg  [63:0] rbuf;
    reg  [2:0]  rb_n;          // words of rbuf still to hand over
    reg  [2:0]  rp_n;          // words the requested doubleword holds

    wire        rd_go = q == Q_RD && rb_n != 3'd0;
    assign rd_valid = {rd_go, 1'b0};
    assign rd_last  = {rd_go && r_left == 5'd1, 1'b0};
    assign rd_data  = {rbuf[{r_lane, 4'b0000} +: 16], 16'd0};

    // The next request of a read burst: from r_next to the end of its
    // doubleword or of the burst.
    wire        r_same = r_end[23:2] == r_next[23:2];
    wire [1:0]  r_hi   = r_same ? r_end[1:0] : 2'd3;
    wire [2:0]  r_cnt  = {1'b0, r_hi} - {1'b0, r_next[1:0]} + 3'd1;
    wire [7:0]  r_bel  = ({4'd0, 4'hF} >> (3'd4 - r_cnt)) << r_next[1:0];
    wire [7:0]  r_be   = {r_bel[3], r_bel[3], r_bel[2], r_bel[2],
                          r_bel[1], r_bel[1], r_bel[0], r_bel[0]};

    // The fetch goes first after a memory burst when it has nothing.
    reg         f_prio;
    assign cmd_ready[1] = q == Q_IDLE && !rst_req && dec_run && cst != C_FULL
                          && !(f_want && f_prio);
    wire        r_take = cmd_valid[1] && cmd_ready[1];

    reg  [AW-4:0] m_adw;
    wire [63:0]   m_ext = {{(64 - AW + 3){1'b0}}, m_adw};
    assign m_addr = m_ext << 3;

    reg  [2:0]  w_i;           // the doubleword of the burst being written
    reg  [3:0]  rst_cnt;

    function [71:0] cpick;     // {be, data} of collected doubleword i
        input [2:0] i;
        input [319:0] d;
        input [39:0] b;
        begin
            case (i)
                3'd0:    cpick = {b[7:0],   d[63:0]};
                3'd1:    cpick = {b[15:8],  d[127:64]};
                3'd2:    cpick = {b[23:16], d[191:128]};
                3'd3:    cpick = {b[31:24], d[255:192]};
                default: cpick = {b[39:32], d[319:256]};
            endcase
        end
    endfunction
    wire [71:0] w_first = cpick(3'd0, c_data, c_be);
    wire [71:0] w_nextd = cpick(w_i + 3'd1, c_data, c_be);

    // -----------------------------------------------------------------
    // The stream's end, for DONE
    // -----------------------------------------------------------------
    reg  [QW-1:0] quiet;
    reg           done_given;
    reg  [7:0]    dstatus_q;
    // The slots the CPU has popped and not given back, a bit a slot (16,
    // because RELEASE takes any four-bit slot). One is the frame on
    // screen, which NSLOT >= max_num_ref_frames + 2 leaves it without
    // ever stopping the decoder: with one held, the decoder can always
    // decode or offer a picture. With two or more held it may be waiting
    // for one of them, quiet, with pictures still to come, so the count
    // to DONE does not run then.
    reg  [15:0]   held;
    wire          held_many = (held & (held - 16'd1)) != 16'd0;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            s_rdata <= 64'd0;  s_ready <= 1'b0;
            irq <= 1'b0;       irq_en <= 4'd0;
            pop_q <= 1'b0;     rel_q <= 1'b0;   rel_slot <= 4'd0;
            last_poc <= 32'd0;
            rst_req <= 1'b0;   dec_run <= 1'b1; rst_cnt <= 4'd0;
            f_addr <= {AW{1'b0}}; f_left <= {AW{1'b0}};
            f_go <= 1'b0;      f_lastchunk <= 1'b0;
            fbase <= {(AW - 3){1'b0}};
            pend_fetched <= 1'b0; pend_done <= 1'b0; pend_dstat <= 1'b0;
            disp_valid_q <= 1'b0; disp_wait <= 1'b0;
            ended <= 1'b0;     done_st <= 1'b0; done_given <= 1'b0;
            quiet <= {QW{1'b0}};
            held <= 16'd0;
            dstatus_q <= 8'd0;
            fbuf <= 64'd0;     fb_ptr <= 3'd0;  fb_n <= 4'd0;
            fp_ptr <= 3'd0;    fp_n <= 4'd0;
            cst <= C_FREE;     c_dw0 <= 22'd0;  c_lane <= 2'd0; c_dw <= 3'd0;
            c_left <= 4'd0;    c_last <= 3'd0;
            r_next <= 24'd0;   r_end <= 24'd0;  r_asked <= 1'b0;
            r_left <= 5'd0;    r_lane <= 2'd0;  rbuf <= 64'd0;
            rb_n <= 3'd0;      rp_n <= 3'd0;
            f_prio <= 1'b0;
            q <= Q_IDLE;       w_i <= 3'd0;
            m_req <= 1'b0;     m_we <= 1'b0;    m_adw <= {(AW - 3){1'b0}};
            m_wdata <= 64'd0;  m_be <= 8'd0;
        end else begin
            // ---------------- the register port ----------------
            s_ready <= sact;
            if (sact) s_rdata <= s_we ? 64'd0 : rd_mux;
            pop_q <= pop_now;
            if (pop_now) last_poc <= disp_poc;
            // (A pop is a read and a release a write: never in one clock.)
            if (swr && sdw == R_REL && s_be[0]) held[s_wdata[3:0]] <= 1'b0;
            if (pop_now) held[disp_frame] <= 1'b1;
            rel_q <= swr && sdw == R_REL && s_be[0] && dec_run;
            if (swr && sdw == R_REL && s_be[0]) rel_slot <= s_wdata[3:0];
            if (swr && sdw == R_EN && s_be[0]) irq_en <= s_wdata[3:0];
            if (swr && sdw == R_CTRL && s_be[0]) begin
                if (s_wdata[1]) rst_req <= 1'b1;
                if (start_now) begin
                    f_go        <= 1'b1;
                    f_lastchunk <= s_wdata[2];
                    ended       <= 1'b0;
                    done_st     <= 1'b0;
                    done_given  <= 1'b0;
                end
            end
            if (swr && sdw == R_BSADDR && idle_regs)
                f_addr <= (f_addr & ~smask_a) | (swd_a & smask_a);
            if (swr && sdw == R_BSLEN && idle_regs)
                f_left <= (f_left & ~smask_a) | (swd_a & smask_a);
            if (swr && sdw == R_FBASE)
                fbase <= (fbase & ~smask_a[AW-1:3]) | (swd_a[AW-1:3] & smask_a[AW-1:3]);
            if (swr && sdw == R_PEND) begin
                if (s_be[0] && s_wdata[1]) pend_fetched <= 1'b0;
                if (s_be[0] && s_wdata[2]) pend_done    <= 1'b0;
                if (s_be[0] && s_wdata[3]) pend_dstat   <= 1'b0;
            end
            irq <= |(pend & irq_en);

            // ---------------- the display's offer ----------------
            disp_valid_q <= disp_valid;
            if (disp_valid && !disp_valid_q && cst != C_FREE) disp_wait <= 1'b1;
            else if (cst == C_FREE)                           disp_wait <= 1'b0;

            // ---------------- the decoder's status ----------------
            dstatus_q <= dstatus;
            if ((dstatus & ~dstatus_q) != 8'd0) pend_dstat <= 1'b1;

            // ---------------- the bitstream into the decoder ----------------
            if (took) begin
                fb_ptr <= fb_ptr + 3'd1;
                fb_n   <= fb_n - 4'd1;
                if (chunk_end) begin
                    f_go         <= 1'b0;
                    pend_fetched <= 1'b1;
                    if (f_lastchunk) ended <= 1'b1;
                end
            end

            // ---------------- DONE ----------------
            // The count starts again at a START: a count left full by the
            // stream before would otherwise call the new one done at once.
            if (!ended || start_now || q != Q_IDLE || cst != C_FREE
                || cmd_valid != 2'b00 || disp_valid || held_many)
                quiet <= {QW{1'b0}};
            else if (quiet != DONE_WAIT[QW-1:0])
                quiet <= quiet + 1'b1;
            if (ended && quiet == DONE_WAIT[QW-1:0] && !done_given) begin
                done_given <= 1'b1;
                done_st    <= 1'b1;
                pend_done  <= 1'b1;
            end

            // ---------------- port 0's collector ----------------
            if (c_take) begin
                cst    <= C_FILL;
                c_dw0  <= cmd_addr[23:2];
                c_lane <= cmd_addr[1:0];
                c_dw   <= 3'd0;
                c_left <= cmd_len[3:0];
            end
            if (c_beat) begin
                c_lane <= c_lane + 2'd1;
                if (c_lane == 2'd3) c_dw <= c_dw + 3'd1;
                c_left <= c_left - 4'd1;
                if (c_left == 4'd0) begin
                    cst    <= C_FULL;
                    c_last <= c_dw;
                end
            end

            // ---------------- port 1's hand-over ----------------
            if (rd_go) begin
                r_lane <= r_lane + 2'd1;
                r_left <= r_left - 5'd1;
                rb_n   <= rb_n - 3'd1;
            end

            // ---------------- the sequencer ----------------
            case (q)
                Q_IDLE: begin
                    if (rst_req) begin
                        q       <= Q_RST;
                        dec_run <= 1'b0;
                        rst_cnt <= 4'd0;
                    end else if (cst == C_FULL) begin
                        q       <= Q_WR;
                        w_i     <= 3'd0;
                        m_req   <= 1'b1;
                        m_we    <= 1'b1;
                        m_adw   <= fbase + {{(AW - 25){1'b0}}, c_dw0};
                        m_be    <= w_first[71:64];
                        m_wdata <= w_first[63:0];
                    end else if (r_take) begin
                        q       <= Q_RD;
                        r_next  <= cmd_addr[47:24];
                        r_end   <= cmd_addr[47:24] + {20'd0, cmd_len[7:4]};
                        r_asked <= 1'b0;
                        r_left  <= {1'b0, cmd_len[7:4]} + 5'd1;
                        r_lane  <= cmd_addr[25:24];
                        rb_n    <= 3'd0;
                    end else if (f_want) begin
                        q       <= Q_FETCH;
                        m_req   <= 1'b1;
                        m_we    <= 1'b0;
                        m_adw   <= f_addr[AW-1:3];
                        m_be    <= f_lanes[7:0];
                        fp_ptr  <= f_addr[2:0];
                        fp_n    <= f_take;
                        f_addr  <= f_addr + {{(AW - 4){1'b0}}, f_take};
                        f_left  <= f_left - {{(AW - 4){1'b0}}, f_take};
                    end
                end
                Q_WR: if (m_ready) begin
                    if (w_i == c_last) begin
                        m_req  <= 1'b0;
                        m_we   <= 1'b0;
                        cst    <= C_FREE;
                        q      <= Q_IDLE;
                        f_prio <= 1'b1;
                    end else begin
                        w_i     <= w_i + 3'd1;
                        m_adw   <= m_adw + 1'b1;
                        m_be    <= w_nextd[71:64];
                        m_wdata <= w_nextd[63:0];
                    end
                end
                Q_RD: begin
                    if (m_req) begin
                        if (m_ready) begin
                            m_req <= 1'b0;
                            rbuf  <= m_rdata;
                            rb_n  <= rp_n;
                        end
                    end else if (!r_asked && rb_n <= 3'd1) begin
                        m_req   <= 1'b1;
                        m_we    <= 1'b0;
                        m_adw   <= fbase + {{(AW - 25){1'b0}}, r_next[23:2]};
                        m_be    <= r_be;
                        rp_n    <= r_cnt;
                        r_next  <= {r_next[23:2] + 22'd1, 2'b00};
                        r_asked <= r_same;
                    end else if (r_asked && rb_n == 3'd0) begin
                        // Every word has been handed over (r_left is 0).
                        q      <= Q_IDLE;
                        f_prio <= 1'b1;
                    end
                end
                Q_FETCH: if (m_ready) begin
                    m_req  <= 1'b0;
                    fbuf   <= m_rdata;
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
                    f_go <= 1'b0; f_left <= {AW{1'b0}};
                    fb_n <= 4'd0; rb_n <= 3'd0;
                    pend_fetched <= 1'b0; pend_done <= 1'b0; pend_dstat <= 1'b0;
                    ended <= 1'b0; done_st <= 1'b0; done_given <= 1'b0;
                    disp_wait <= 1'b0;
                    f_prio <= 1'b0;
                    held <= 16'd0;
                end
                default: q <= Q_IDLE;
            endcase
        end
    end
endmodule
