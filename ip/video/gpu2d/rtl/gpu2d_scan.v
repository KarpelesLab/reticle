// gpu2d_scan — the GPU's display: an RGB565 framebuffer out of memory,
// a few lines ahead of its own raster, as a pixel stream with timing.
//
// What it does
//   Two clocks. `clk` is the memory's: the fetch engine, the client port
//   to the arbiter and the configuration are in it. `pix_clk` is the
//   panel's: the timing generator, the reading of the line buffers and
//   the video outputs, all advancing on `pix_ce`. README.md, "The two
//   clocks", lists every crossing.
//
//   The raster. A timing generator counts `H_ACTIVE + H_FP + H_SYNC +
//   H_BP` pixels a line and `V_ACTIVE + V_FP + V_SYNC + V_BP` lines a
//   frame and drives `vid_de`, `vid_hs`, `vid_vs`, `vid_sof` (the first
//   active pixel of a frame), `vid_sol` (the first active pixel of a
//   line) and `vid_pixel`, all registered, all changing only on a `pix_ce`
//   edge, all for the same pixel.
//
//   The fetch. LINES lines of the framebuffer are held in block RAM.
//   The pixel side raises an event at the first blanking pixel of every
//   line. An event that ends active line e frees the slot that line was
//   in, and the fetch side fills it with line e + LINES; the event that
//   ends the last active line is the frame event (below), and line n is
//   due — must be wholly in its slot — at the event before it begins:
//   the one ending line n - 1, or for line 0 the one ending the last
//   line of the frame. A line not there when due raises `late` and is
//   shown from whatever its slot holds.
//
//   The frame event: vsync. On it the pending configuration (`p_*`) is
//   taken if `p_commit` is high — `taken` pulses — and the fetch starts
//   over from line 0 of the frame to come, LINES lines ahead, during the
//   vertical blanking. A frame is therefore always read with one base,
//   stride and wrap: a flip, a pan or a change of wrap shows from the
//   next whole frame.
//
//   Pan and wrap. Line 0 starts at the byte address `base` (any even
//   address: a pixel's worth of horizontal pan), line n + 1 at line n's
//   address plus `stride`, and if that reaches `whi` while `whi > wlo` it
//   goes back by `whi - wlo`: the lines of the framebuffer are a ring
//   between `wlo` and `whi`, and moving `base` along it scrolls with no
//   copying.
//
//   Layer mode (`p_lay`, taken with the rest; README.md, "Display
//   layers"). The fetch above stands still, and gpu2d_lay composes each
//   line from two layers into the same line buffers instead — on the same
//   client port, against the same deadline (a line counts as there once
//   composed), the pixel side unchanged but for the pan phase, which is
//   0. LAYERS = 0 builds none of it.
//
// What it does not do
//   No scaling and no colour conversion in the scanout: the framebuffer
//   is the raster's size in RGB565, and `vid_pixel` is one framebuffer
//   pixel (the layer mode scales). No
//   horizontal wrap: a line's bytes must not cross `whi`. `stride`,
//   `wlo` and `whi` are multiples of eight bytes (their low bits are not
//   kept); `base` is even.
//
//   The raster must have at least one line of vertical blanking, at
//   least 8 `pix_clk` cycles of horizontal blanking, and a line period
//   longer than the longest the memory takes to answer one request.
module gpu2d_scan #(
    parameter AW       = 32,
    parameter H_ACTIVE = 720,
    parameter H_FP     = 24,
    parameter H_SYNC   = 16,
    parameter H_BP     = 40,
    parameter V_ACTIVE = 1280,
    parameter V_FP     = 8,
    parameter V_SYNC   = 4,
    parameter V_BP     = 8,
    // The active level of the syncs: 1 high, 0 low.
    parameter HS_POL   = 0,
    parameter VS_POL   = 0,
    // Lines buffered: 2, 4 or 8.
    parameter LINES    = 4,
    // RGB565 shown in the active area while the display is off.
    parameter BORDER   = 0,
    // 1 builds the layer mode (gpu2d_lay); 0 builds none of it.
    parameter LAYERS   = 1
) (
    // ---- the memory's clock ----
    input  wire          clk,
    input  wire          rst_n,

    // The pending configuration, taken at a frame event while p_commit.
    input  wire          p_en,
    input  wire [AW-1:1] p_base,
    input  wire [15:3]   p_stride,
    input  wire [AW-1:3] p_wlo,
    input  wire [AW-1:3] p_whi,
    input  wire          p_commit,
    // The layer mode's pending configuration (README.md, "Display
    // layers"), taken with the rest; each per-layer bus is layer 1's
    // above layer 0's.
    input  wire          p_lay,
    input  wire [15:0]   p_bg,
    input  wire [1:0]    p_len,
    input  wire [1:0]    p_lbil,
    input  wire [15:0]   p_lalpha,
    input  wire [2*(AW-3)-1:0] p_lbase,
    input  wire [25:0]   p_lstride,
    input  wire [29:0]   p_lw,
    input  wire [29:0]   p_lh,
    input  wire [63:0]   p_lx,
    input  wire [63:0]   p_ly,
    input  wire [33:0]   p_ldx,
    input  wire [33:0]   p_ldy,
    // One cycle each.
    output reg           taken,
    output reg           vsync,
    output reg           late,
    // What the frame being shown was taken with.
    output reg           a_en,
    output reg  [AW-1:1] a_base,
    output reg           a_lay,
    // The display is short of lines: fewer than LINES / 2 wholly in their
    // buffers beyond the one due (README.md, "Integration": a SoC may
    // raise the GPU's priority only while this is high). Registered.
    output reg           urgent,

    // The arbiter's client port: reads only.
    output wire          s_req,
    output wire [AW-1:3] s_addr,
    input  wire          s_ready,
    input  wire [63:0]   s_rdata,

    // ---- the panel's clock ----
    input  wire          pix_clk,
    input  wire          pix_rst_n,
    input  wire          pix_ce,
    output reg           vid_de,
    output reg           vid_hs,
    output reg           vid_vs,
    output reg           vid_sof,
    output reg           vid_sol,
    output reg  [15:0]   vid_pixel
);
    localparam H_TOTAL = H_ACTIVE + H_FP + H_SYNC + H_BP;
    localparam V_TOTAL = V_ACTIVE + V_FP + V_SYNC + V_BP;
    localparam HW      = $clog2(H_TOTAL);
    localparam VW      = $clog2(V_TOTAL);
    // Bits of a line count that may run LINES past the last line
    // (V_TOTAL is at least LINES).
    localparam LMW     = VW + 1;
    // Words of a line: the active pixels and up to three of pan, in
    // doublewords of four pixels, at most (H_ACTIVE + 6) / 4; the bits
    // of a word's place in a slot, and of a count of words.
    localparam LBW     = $clog2((H_ACTIVE + 6) / 4);
    localparam SLW     = $clog2(LINES);

    localparam [HW-1:0] H_LAST  = H_TOTAL - 1;
    localparam [HW-1:0] H_ACT   = H_ACTIVE;
    localparam [HW-1:0] HS_ON   = H_ACTIVE + H_FP;
    localparam [HW-1:0] HS_OFF  = H_ACTIVE + H_FP + H_SYNC;
    localparam [VW-1:0] V_LAST  = V_TOTAL - 1;
    localparam [VW-1:0] V_ACT   = V_ACTIVE;
    localparam [VW-1:0] V_ALAST = V_ACTIVE - 1;
    localparam [VW-1:0] VS_ON   = V_ACTIVE + V_FP;
    localparam [VW-1:0] VS_OFF  = V_ACTIVE + V_FP + V_SYNC;
    localparam [15:0]   BORDER_V = BORDER;

    // =================================================================
    // The pixel side
    // =================================================================
    reg  [HW-1:0] hc;
    reg  [VW-1:0] vc;
    // The line event: a toggle, and the line it ended.
    reg           ev_tgl;
    reg  [VW-1:0] ev_y;
    // This frame's display on and pan in pixels, sampled from the fetch
    // side's registers at the event before line 0.
    reg           pon;
    reg  [1:0]    poff;
    wire          c_on_w;
    wire [1:0]    c_off_w;

    wire          de0  = (hc < H_ACT) && (vc < V_ACT);
    wire          hs0  = (hc >= HS_ON) && (hc < HS_OFF);
    wire          vs0  = (vc >= VS_ON) && (vc < VS_OFF);
    wire [HW:0]   pidx = {1'b0, hc} + {{(HW-1){1'b0}}, poff};
    wire          ev   = pix_ce && (hc == H_ACT);

    reg           de1, hs1, vs1, sof1, sol1, show1;
    reg  [1:0]    lane1;
    wire [63:0]   lb_q;

    always @(posedge pix_clk or negedge pix_rst_n) begin
        if (!pix_rst_n) begin
            hc        <= {HW{1'b0}};
            vc        <= {VW{1'b0}};
            ev_tgl    <= 1'b0;
            ev_y      <= {VW{1'b0}};
            pon       <= 1'b0;
            poff      <= 2'd0;
            de1       <= 1'b0;
            hs1       <= 1'b0;
            vs1       <= 1'b0;
            sof1      <= 1'b0;
            sol1      <= 1'b0;
            show1     <= 1'b0;
            lane1     <= 2'd0;
            vid_de    <= 1'b0;
            vid_hs    <= (HS_POL == 0);
            vid_vs    <= (VS_POL == 0);
            vid_sof   <= 1'b0;
            vid_sol   <= 1'b0;
            vid_pixel <= 16'd0;
        end else if (pix_ce) begin
            hc <= (hc == H_LAST) ? {HW{1'b0}} : hc + 1'b1;
            if (hc == H_LAST)
                vc <= (vc == V_LAST) ? {VW{1'b0}} : vc + 1'b1;
            if (ev) begin
                ev_tgl <= ~ev_tgl;
                ev_y   <= vc;
                if (vc == V_LAST) begin
                    pon  <= c_on_w;
                    poff <= c_off_w;
                end
            end
            // Stage 1: the line buffer's word is being read.
            de1   <= de0;
            hs1   <= hs0;
            vs1   <= vs0;
            sof1  <= (hc == {HW{1'b0}}) && (vc == {VW{1'b0}});
            sol1  <= (hc == {HW{1'b0}}) && (vc < V_ACT);
            show1 <= de0 && pon;
            lane1 <= pidx[1:0];
            // Stage 2: the outputs.
            vid_de    <= de1;
            vid_hs    <= (HS_POL != 0) ? hs1 : ~hs1;
            vid_vs    <= (VS_POL != 0) ? vs1 : ~vs1;
            vid_sof   <= sof1;
            vid_sol   <= sol1;
            vid_pixel <= show1 ? lb_q[{lane1, 4'b0} +: 16] : (de1 ? BORDER_V : 16'd0);
        end
    end

    // =================================================================
    // The line buffers: written on `clk`, read on `pix_clk`.
    // =================================================================
    wire           lb_we;
    wire [SLW-1:0] lb_wslot;
    reg  [LBW-1:0] widx;

    // Layer mode writes the lines its composer makes instead.
    wire                 ly_we;
    wire [SLW+LBW-1:0]   ly_waddr;
    wire [63:0]          ly_wdata;
    ram_sdp #(.WIDTH(64), .DEPTH(LINES << LBW)) u_lines (
        .wr_clk  (clk),
        .wr_en   (a_lay ? ly_we : lb_we),
        .wr_addr (a_lay ? ly_waddr : {lb_wslot, widx}),
        .wr_data (a_lay ? ly_wdata : s_rdata),
        .rd_clk  (pix_clk),
        .rd_en   (pix_ce),
        .rd_addr ({vc[SLW-1:0], pidx[LBW+1:2]}),
        .rd_data (lb_q)
    );

    // =================================================================
    // The fetch side
    // =================================================================
    wire ev_s;
    cdc_sync #(.WIDTH(1), .STAGES(2), .INIT(0)) u_ev (
        .clk (clk), .rst_n (rst_n), .d (ev_tgl), .q (ev_s)
    );
    reg           ev_s_q;
    reg           ev_hit;
    reg  [VW-1:0] ev_line;

    // The active configuration.
    reg  [15:3]   a_stride;
    reg  [AW-1:3] a_whi;
    reg  [AW-1:3] a_wsz;
    reg           a_wrap;
    // Read by the pixel side at the event before line 0.
    reg           c_on;
    reg  [1:0]    c_off;
    assign c_on_w  = c_on;
    assign c_off_w = c_off;

    // The fetch: the next line to fetch, which is also the number of
    // lines of this frame wholly fetched; the line it may not reach; the
    // byte address of the next line; and the line in hand.
    reg  [VW-1:0]  fl;
    reg  [LMW-1:0] lim;
    reg  [AW-1:1]  la;
    reg            busy;
    reg  [AW-1:3]  wa;
    reg  [LBW:0]   nwords;
    reg            go;     // the frame event's restart, not yet made

    // The layer mode's active configuration, and gpu2d_lay's side.
    reg  [15:0]   a_bg;
    reg  [1:0]    a_len, a_lbil;
    reg  [15:0]   a_lalpha;
    reg  [2*(AW-3)-1:0] a_lbase;
    reg  [25:0]   a_lstride;
    reg  [29:0]   a_lw, a_lh;
    reg  [63:0]   a_lx, a_ly;
    reg  [33:0]   a_ldx, a_ldy;
    wire          ly_start;
    wire          ly_req;
    wire [AW-1:3] ly_addr;
    wire [VW-1:0] ly_cl;
    wire [VW-1:0] ly_fl;       // lines whose rows are fetched
    wire          ly_fbusy;    // the layers' fetch is at work on a line
    // Lines wholly in their buffers: fetched, or in layer mode composed.
    wire [VW-1:0] fdone = a_lay ? ly_cl : fl;
    wire          got_any = (busy || ly_req) && s_ready;
    // The restart, once no request is out (gpu2d_lay starts over on the
    // same edge).
    assign        ly_start = go && (!(busy || ly_req) || got_any);

    localparam [LMW-1:0] LIM0 = LINES;

    wire          want   = a_en && !a_lay && !busy && !go && (fl < V_ACT)
                           && ({{(LMW-VW){1'b0}}, fl} < lim);
    wire          got    = busy && s_ready;
    wire          last_w = ({1'b0, widx} == nwords - 1'b1);
    // The line after `la`, around the ring.
    wire [AW-1:1] nxt    = la + {{(AW-16){1'b0}}, a_stride, 2'b00};
    wire          over   = a_wrap && (nxt[AW-1:3] >= a_whi);
    wire [AW-1:1] nxt_w  = over ? nxt - {a_wsz, 2'b00} : nxt;
    // The words of a line at the pan the frame is taken with.
    wire [LBW+2:0] nw_sum = {{(LBW+1){1'b0}}, a_base[2:1]} + H_ACTIVE + 3;
    // Line ev_line + 1, as wide as a line count.
    wire [VW:0]   e_next = {1'b0, ev_line} + 1'b1;

    assign s_req    = busy || ly_req;
    assign s_addr   = busy ? wa : ly_addr;
    assign lb_we    = got;
    assign lb_wslot = fl[SLW-1:0];

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ev_s_q   <= 1'b0;
            ev_hit   <= 1'b0;
            ev_line  <= {VW{1'b0}};
            taken    <= 1'b0;
            vsync    <= 1'b0;
            late     <= 1'b0;
            a_en     <= 1'b0;
            a_base   <= {(AW-1){1'b0}};
            a_stride <= 13'd0;
            a_whi    <= {(AW-3){1'b0}};
            a_wsz    <= {(AW-3){1'b0}};
            a_wrap   <= 1'b0;
            c_on     <= 1'b0;
            c_off    <= 2'd0;
            fl       <= {VW{1'b0}};
            lim      <= {LMW{1'b0}};
            la       <= {(AW-1){1'b0}};
            busy     <= 1'b0;
            wa       <= {(AW-3){1'b0}};
            widx     <= {LBW{1'b0}};
            nwords   <= {(LBW+1){1'b0}};
            go       <= 1'b0;
            a_lay    <= 1'b0;
            a_bg     <= 16'd0;
            a_len    <= 2'd0;
            a_lbil   <= 2'd0;
            a_lalpha <= 16'd0;
            a_lbase  <= {(2*(AW-3)){1'b0}};
            a_lstride <= 26'd0;
            a_lw     <= 30'd0;
            a_lh     <= 30'd0;
            a_lx     <= 64'd0;
            a_ly     <= 64'd0;
            a_ldx    <= 34'd0;
            a_ldy    <= 34'd0;
            urgent   <= 1'b0;
        end else begin
            urgent <= a_en && (fdone < V_ACT)
                      && ({{(LMW-VW){1'b0}}, fdone} + LINES / 2 < lim);
            ev_s_q <= ev_s;
            ev_hit <= ev_s ^ ev_s_q;
            if (ev_s ^ ev_s_q)
                ev_line <= ev_y;

            taken <= 1'b0;
            vsync <= 1'b0;
            late  <= 1'b0;

            if (ev_hit) begin
                if (ev_line == V_ALAST) begin
                    vsync <= 1'b1;
                    go    <= 1'b1;
                    if (p_commit) begin
                        taken    <= 1'b1;
                        a_en     <= p_en;
                        a_base   <= p_base;
                        a_stride <= p_stride;
                        a_whi    <= p_whi;
                        a_wsz    <= p_whi - p_wlo;
                        a_wrap   <= p_whi > p_wlo;
                        a_lay    <= p_lay && (LAYERS != 0);
                        a_bg     <= p_bg;
                        a_len    <= p_len;
                        a_lbil   <= p_lbil;
                        a_lalpha <= p_lalpha;
                        a_lbase  <= p_lbase;
                        a_lstride <= p_lstride;
                        a_lw     <= p_lw;
                        a_lh     <= p_lh;
                        a_lx     <= p_lx;
                        a_ly     <= p_ly;
                        a_ldx    <= p_ldx;
                        a_ldy    <= p_ldy;
                    end
                end else if (ev_line < V_ALAST) begin
                    lim  <= e_next + LIM0;
                    late <= a_en && ({1'b0, fdone} <= e_next);
                end else if (ev_line == V_LAST) begin
                    late <= a_en && (fdone == {VW{1'b0}});
                end
            end

            // The fetch of a line, a doubleword a request.
            if (want) begin
                busy <= 1'b1;
                wa   <= la[AW-1:3];
                widx <= {LBW{1'b0}};
            end
            if (got) begin
                wa   <= wa + 1'b1;
                widx <= widx + 1'b1;
                if (last_w) begin
                    busy <= 1'b0;
                    fl   <= fl + 1'b1;
                    la   <= nxt_w;
                end
            end

            // The restart, once no request is out.
            if (ly_start) begin
                go     <= 1'b0;
                busy   <= 1'b0;
                fl     <= {VW{1'b0}};
                lim    <= LIM0;
                la     <= a_base;
                c_on   <= a_en;
                c_off  <= a_lay ? 2'd0 : a_base[2:1];
                nwords <= nw_sum[LBW+2:2];
            end
        end
    end

    // =================================================================
    // The layer mode
    // =================================================================
    generate
        if (LAYERS != 0) begin : g_lay
            gpu2d_lay #(
                .AW (AW), .H_ACTIVE (H_ACTIVE), .V_ACTIVE (V_ACTIVE),
                .VW (VW), .LMW (LMW), .SLW (SLW), .LBW (LBW)
            ) u_lay (
                .clk (clk), .rst_n (rst_n),
                .bg (a_bg), .en (a_len & {2{a_en}}), .bil (a_lbil), .alpha (a_lalpha),
                .base (a_lbase), .stride (a_lstride), .width (a_lw), .height (a_lh),
                .ox (a_lx), .oy (a_ly), .sx (a_ldx), .sy (a_ldy),
                .start (ly_start), .run (a_lay && a_en), .lim (lim),
                .cl (ly_cl), .fl (ly_fl), .fbusy (ly_fbusy),
                .s_req (ly_req), .s_addr (ly_addr), .s_ready (s_ready), .s_rdata (s_rdata),
                .ob_we (ly_we), .ob_addr (ly_waddr), .ob_data (ly_wdata)
            );
        end else begin : g_nolay
            assign ly_cl    = {VW{1'b0}};
            assign ly_fl    = {VW{1'b0}};
            assign ly_fbusy = 1'b0;
            assign ly_req   = 1'b0;
            assign ly_addr  = {(AW-3){1'b0}};
            assign ly_we    = 1'b0;
            assign ly_waddr = {(SLW+LBW){1'b0}};
            assign ly_wdata = 64'd0;
        end
    endgenerate
endmodule
