// frame_scanout — a decoded 4:2:0 frame out of SDRAM, onto a raster, as RGB.
//
// What it does
//   Fills the pixel socket `dvi_tx` and `vga_out` hand out (`x`, `y`, `de`
//   in, a colour back) with a picture read from the tiled frame layout of
//   `ip/memory/sdram_burst`, through one of that controller's client
//   ports. Chroma is replicated to 4:4:4 and `ycbcr_rgb` converts.
//
//   Two clocks. `clk` is the SDRAM controller's: the port, the fetch
//   engine and the configuration inputs are in it. `pix_clk` is the
//   raster's: `pix_en`, `x`, `y`, `de` and the colour. Between them are
//   line buffers written by one and read by the other, one toggle through
//   a synchroniser, and a handful of registers each side reads only while
//   the other holds them still. README.md, "The two clocks", is the
//   account of every crossing.
//
//   A line at a time, one line ahead. The pixel side raises an event at
//   the first blanking pixel of every line (`x == H_ACTIVE`). On it the
//   fetch side reads, in whole tile lines of sixteen words:
//
//       the luma line to be shown two lines later, and
//       one chroma line: Cb with odd luma lines, Cr with even ones,
//
//   into the buffer of each kind that the line just shown has finished
//   with (two luma lines, two lines each of Cb and Cr). It has until the
//   next event — one whole line period — and `late` says when it did not.
//   The first three fetches of a frame (Cb line 0; luma 0 and Cr 0; luma 1
//   and Cb 1) are made on the first three events of vertical blanking.
//
//   The flip. `slot`, `enable` and the geometry (`pic_w`, `pic_h`,
//   `crop_x`, `crop_y`) are sampled once a frame, at the event that ends
//   the last active line, before anything of the next frame is read:
//   `flip` pulses, and `disp_slot` is the slot every pixel of the coming
//   frame is read from. A frame is never read from two slots.
//
//   Geometry. The picture shown is `pic_w` x `pic_h` luma samples whose
//   top left is at (`crop_x`, `crop_y`) of the stored frame. Smaller than
//   the raster, it is centred and surrounded by BORDER; larger, its top
//   left H_ACTIVE x V_ACTIVE is shown. Nothing is scaled.
//
// What it does not do
//   No scaling, no deinterlacing, no chroma interpolation: each chroma
//   sample covers its 2 x 2 luma samples. `crop_x`, `crop_y`, `pic_w` and
//   `pic_h` must be even (H.264's crop unit for 4:2:0 frames is two luma
//   samples; bit 0 of the offsets is ignored). The picture must lie
//   inside the stored frame: nothing checks it.
//
//   It never writes, and it does not wait for `init_done`: `cmd_ready`
//   stays low until the controller is up, and `late` will say so.
//
//   The raster must give it at least 24 `pix_clk` cycles of horizontal
//   blanking, two lines of vertical blanking after the event line, and
//   `clk` at least a third as fast as `pix_clk`; and H_ACTIVE and
//   V_ACTIVE must be the raster's own active size.
module frame_scanout #(
    // The raster's active size.
    parameter H_ACTIVE = 1280,
    parameter V_ACTIVE = 720,
    // The colour matrix: 1 is BT.709, 0 is BT.601.
    parameter MATRIX   = 1,
    // The colour around a picture smaller than the raster, {R, G, B}.
    parameter BORDER   = 24'h000000,
    // `frame_addr`'s: the stored frame's luma tiles, and its first row.
    parameter TW       = 40,
    parameter TH       = 23,
    parameter BASE_ROW = 0,
    // Derived; do not override. H_ACTIVE and V_ACTIVE are at most 1984
    // and 2047. Bits of a position on the raster, the
    // most tile lines a picture line can touch, and the address bits of
    // one buffered line in words.
    parameter XW       = $clog2(H_ACTIVE + 1),
    parameter YW       = $clog2(V_ACTIVE + 1),
    parameter LT_MAX   = (H_ACTIVE + 31) / 32 + 1,
    parameter CT_MAX   = (H_ACTIVE / 2 + 31) / 32 + 1,
    parameter LAW      = $clog2(LT_MAX * 16),
    parameter CAW      = $clog2(CT_MAX * 16)
) (
    // ---- the SDRAM controller's clock ----
    input  wire        clk,
    input  wire        rst_n,

    // Sampled at the flip.
    input  wire        enable,
    input  wire [4:0]  slot,
    input  wire [10:0] pic_w,
    input  wire [10:0] pic_h,
    input  wire [10:0] crop_x,
    input  wire [10:0] crop_y,

    // One cycle at each flip; what the coming frame is read from.
    output reg         flip,
    output reg  [4:0]  disp_slot,
    output reg         disp_on,
    // One cycle: a line's fetch was not finished when the next was due.
    output reg         late,

    // One client port of `sdram_burst`. Reads only.
    output reg         cmd_valid,
    input  wire        cmd_ready,
    output wire        cmd_we,
    output reg  [23:0] cmd_addr,
    output wire [3:0]  cmd_len,
    input  wire        rd_valid,
    input  wire [15:0] rd_data,
    input  wire        rd_last,

    // ---- the raster's clock ----
    input  wire        pix_clk,
    input  wire        pix_rst_n,
    input  wire        pix_en,
    input  wire        de,
    input  wire [11:0] x,
    input  wire [11:0] y,
    output wire [7:0]  r,
    output wire [7:0]  g,
    output wire [7:0]  b
);
    localparam [XW-1:0] H_ACT   = H_ACTIVE;
    localparam [YW-1:0] V_ACT   = V_ACTIVE;
    localparam [11:0]   X_EVENT = H_ACTIVE;
    localparam [11:0]   Y_FLIP  = V_ACTIVE - 1;
    localparam [11:0]   Y_V0    = V_ACTIVE;
    localparam [11:0]   Y_V1    = V_ACTIVE + 1;

    assign cmd_we  = 1'b0;
    assign cmd_len = 4'd15;

    // =================================================================
    // The frame's geometry: `clk` registers, written at the flip only.
    // The pixel side reads them at line events, which is never while
    // they change (README.md, "The two clocks").
    // =================================================================
    reg  [XW-1:0] vis_w;    // picture samples shown across
    reg  [YW-1:0] vis_h;    // and down
    reg  [XW-2:0] off_x;    // the raster position of the picture's left
    reg  [YW-2:0] off_y;    // and top
    reg  [4:0]    sub_x;    // the picture's left inside its first luma tile
    reg  [4:0]    csub_x;   // and inside its first chroma tile
    reg  [5:0]    tile0;    // the first luma tile
    reg  [4:0]    ctile0;   // the first chroma tile
    reg  [5:0]    ntile;    // luma tile lines a picture line touches
    reg  [5:0]    nctile;   // chroma tile lines
    reg  [10:0]   top;      // the picture's first luma line in the frame
    reg  [9:0]    ctop;     // and first chroma line

    // What the inputs make of them.
    wire [XW-1:0] in_vis_w = (pic_w > H_ACTIVE) ? H_ACT : pic_w[XW-1:0];
    wire [YW-1:0] in_vis_h = (pic_h > V_ACTIVE) ? V_ACT : pic_h[YW-1:0];
    wire [XW-1:0] in_gap_x = H_ACT - in_vis_w;
    wire [YW-1:0] in_gap_y = V_ACT - in_vis_h;
    // Tile lines touched: the samples wanted, from the first tile's left
    // edge, in tiles of 32, rounded up.
    wire [11:0]   in_span  = {{(12-XW){1'b0}}, in_vis_w} + {7'd0, crop_x[4:0]} + 12'd31;
    wire [11:0]   in_cspan = {{(13-XW){1'b0}}, in_vis_w[XW-1:1]} + {7'd0, crop_x[5:1]}
                             + {11'd0, in_vis_w[0]} + 12'd31;
    wire          in_on    = enable && (pic_w != 11'd0) && (pic_h != 11'd0);

    // =================================================================
    // The pixel side.
    // =================================================================
    // The line event, and the line it ended.
    wire        ev = pix_en && (x == X_EVENT);
    reg         ev_tgl;
    reg  [11:0] ev_y;

    // The next line to be shown, and where the picture is on it.
    wire [YW-1:0] next_line = (y < Y_FLIP) ? y[YW-1:0] + 1'b1 : {YW{1'b0}};
    wire [YW-1:0] next_pic  = next_line - {1'b0, off_y};
    wire          next_in   = disp_on && (next_line >= {1'b0, off_y}) && (next_pic < vis_h);

    reg           p_row;    // the next line has picture on it
    reg           p_lbuf;   // the luma buffer it is in
    reg           p_cbuf;   // the chroma buffers
    reg  [XW-1:0] p_x0;     // first and one past the last raster position
    reg  [XW-1:0] p_x1;
    reg  [4:0]    p_sub;
    reg  [4:0]    p_csub;

    // Priming: sixteen cycles for the fetch side to be seen to have
    // finished, one to load the positions, four to fill the pipeline.
    reg  [4:0]    prime;
    wire          p_load = (prime == 5'd5);
    wire          p_fill = (prime != 5'd0) && (prime < 5'd5);

    wire win  = p_row && de && (x[XW-1:0] >= p_x0) && (x[XW-1:0] < p_x1);
    wire step = p_fill || (pix_en && win);

    // Positions in the buffered lines, in samples: luma, and chroma in
    // half samples so that one counter serves both.
    reg  [LAW:0]   lpos;
    reg  [CAW+1:0] cpos;
    reg            y_hi;    // which byte of the word read
    reg            c_hi;

    wire [15:0] l_word, cb_word, cr_word;
    reg  [7:0]  s_y, s_cb, s_cr;

    always @(posedge pix_clk or negedge pix_rst_n) begin
        if (!pix_rst_n) begin
            ev_tgl <= 1'b0;
            ev_y   <= 12'd0;
            p_row  <= 1'b0;
            p_lbuf <= 1'b0;
            p_cbuf <= 1'b0;
            p_x0   <= {XW{1'b0}};
            p_x1   <= {XW{1'b0}};
            p_sub  <= 5'd0;
            p_csub <= 5'd0;
            prime  <= 5'd0;
        end else if (ev) begin
            ev_tgl <= ~ev_tgl;
            ev_y   <= y;
            p_row  <= next_in;
            p_lbuf <= next_pic[0];
            p_cbuf <= next_pic[1];
            p_x0   <= {1'b0, off_x};
            p_x1   <= {1'b0, off_x} + vis_w;
            p_sub  <= sub_x;
            p_csub <= csub_x;
            // Not on the two events whose fetches write the buffers line
            // 0 is read from; every later event of the blanking primes.
            prime  <= (y == Y_FLIP || y == Y_V0) ? 5'd0 : 5'd21;
        end else if (prime != 5'd0) begin
            prime <= prime - 5'd1;
        end
    end

    always @(posedge pix_clk) begin
        if (p_load) begin
            lpos <= {{(LAW-4){1'b0}}, p_sub};
            cpos <= {{(CAW-4){1'b0}}, p_csub, 1'b0};
        end else if (step) begin
            lpos <= lpos + 1'b1;
            cpos <= cpos + 1'b1;
        end
        if (step) begin
            y_hi <= lpos[0];
            c_hi <= cpos[1];
            s_y  <= y_hi ? l_word[15:8]  : l_word[7:0];
            s_cb <= c_hi ? cb_word[15:8] : cb_word[7:0];
            s_cr <= c_hi ? cr_word[15:8] : cr_word[7:0];
        end
    end

    wire [7:0] c_r, c_g, c_b;
    ycbcr_rgb #(.MATRIX(MATRIX)) u_rgb (
        .clk (pix_clk), .en (step),
        .y (s_y), .cb (s_cb), .cr (s_cr),
        .r (c_r), .g (c_g), .b (c_b)
    );

    localparam [23:0] BORDER_V = BORDER;
    assign {r, g, b} = win ? {c_r, c_g, c_b} : BORDER_V;

    // =================================================================
    // The line buffers: written on `clk`, read on `pix_clk`.
    // =================================================================
    reg            r_lbuf, r_cbuf, r_cr;
    reg  [LAW-1:0] r_addr;
    wire           l_we, cb_we, cr_we;

    ram_sdp #(.WIDTH(16), .DEPTH(2 << LAW)) u_luma (
        .wr_clk (clk), .wr_en (l_we),
        .wr_addr ({r_lbuf, r_addr}), .wr_data (rd_data),
        .rd_clk (pix_clk), .rd_en (step),
        .rd_addr ({p_lbuf, lpos[LAW:1]}), .rd_data (l_word)
    );
    ram_sdp #(.WIDTH(16), .DEPTH(2 << CAW)) u_cb (
        .wr_clk (clk), .wr_en (cb_we),
        .wr_addr ({r_cbuf, r_addr[CAW-1:0]}), .wr_data (rd_data),
        .rd_clk (pix_clk), .rd_en (step),
        .rd_addr ({p_cbuf, cpos[CAW+1:2]}), .rd_data (cb_word)
    );
    ram_sdp #(.WIDTH(16), .DEPTH(2 << CAW)) u_cr (
        .wr_clk (clk), .wr_en (cr_we),
        .wr_addr ({r_cbuf, r_addr[CAW-1:0]}), .wr_data (rd_data),
        .rd_clk (pix_clk), .rd_en (step),
        .rd_addr ({p_cbuf, cpos[CAW+1:2]}), .rd_data (cr_word)
    );

    // =================================================================
    // The fetch side.
    // =================================================================
    // The event, across.
    wire        ev_s;
    cdc_sync #(.WIDTH(1), .STAGES(2), .INIT(0)) u_ev (
        .clk (clk), .rst_n (rst_n), .d (ev_tgl), .q (ev_s)
    );
    reg         ev_s_q;
    reg         ev_hit;
    reg  [11:0] ev_line;

    // The line a fetch is for, counted from the picture's top: 0 and 1
    // on the two blanking events after the flip, and from the raster's
    // line on the rest.
    wire        is_flip = (ev_line == Y_FLIP);
    wire        is_v0   = (ev_line == Y_V0);
    wire        is_v1   = (ev_line == Y_V1);
    wire        in_pic  = (ev_line < Y_FLIP) && (ev_line[YW-1:0] >= {1'b0, off_y});
    wire [YW-1:0] j_act = ev_line[YW-1:0] - {1'b0, off_y} + 2'd2;
    wire [YW-1:0] j     = is_v0 ? {YW{1'b0}} :
                          is_v1 ? {{(YW-1){1'b0}}, 1'b1} : j_act;
    wire        j_ok    = disp_on && (is_v0 || is_v1 || in_pic) && (j < vis_h);
    // With an odd line, the Cb line after it; with an even one, its Cr.
    wire [YW-1:0] j_next = j + 1'b1;
    wire [YW-2:0] j_c    = j[0] ? j_next[YW-1:1] : j[YW-1:1];
    wire        j_c_ok  = j_ok && (!j[0] || (j_next < vis_h));
    wire [11:0] j_wide   = {{(12-YW){1'b0}}, j};
    wire [11:0] j_c_wide = {{(13-YW){1'b0}}, j_c};

    // The fetch waiting to start.
    reg         jb_luma, jb_chroma, jb_cr, jb_lbuf, jb_cbuf;
    reg  [10:0] jb_ly;
    reg  [9:0]  jb_cy;

    // The fetch in hand: what is left to ask for, and to receive.
    reg         busy;
    reg  [5:0]  e_luma, e_chroma;   // tile lines still to ask for
    reg  [5:0]  e_tile;
    reg  [1:0]  e_plane;
    reg  [10:0] e_y;
    reg  [9:0]  e_cy;
    reg         e_cr;
    reg  [5:0]  r_luma, r_chroma;   // bursts still to receive

    wire [23:0] fa_addr;
    wire [4:0]  fa_run;
    frame_addr #(.TW(TW), .TH(TH), .BASE_ROW(BASE_ROW)) u_addr (
        .frame (disp_slot), .plane (e_plane),
        .x ({e_tile, 5'd0}), .y (e_y),
        .addr (fa_addr), .run (fa_run)
    );
    // A tile line is read whole, from its first word: `run` is sixteen.
    wire unused_run = &{1'b0, fa_run};

    wire asking  = busy && !cmd_valid && (e_luma != 6'd0 || e_chroma != 6'd0);
    wire waiting = jb_luma || jb_chroma;
    wire got     = busy && rd_valid;

    assign l_we  = got && (r_luma != 6'd0);
    assign cb_we = got && (r_luma == 6'd0) && !r_cr;
    assign cr_we = got && (r_luma == 6'd0) && r_cr;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ev_s_q    <= 1'b0;
            ev_hit    <= 1'b0;
            ev_line   <= 12'd0;
            flip      <= 1'b0;
            late      <= 1'b0;
            disp_slot <= 5'd0;
            disp_on   <= 1'b0;
            vis_w     <= {XW{1'b0}};
            vis_h     <= {YW{1'b0}};
            off_x     <= {(XW-1){1'b0}};
            off_y     <= {(YW-1){1'b0}};
            sub_x     <= 5'd0;
            csub_x    <= 5'd0;
            tile0     <= 6'd0;
            ctile0    <= 5'd0;
            ntile     <= 6'd0;
            nctile    <= 6'd0;
            top       <= 11'd0;
            ctop      <= 10'd0;
            jb_luma   <= 1'b0;
            jb_chroma <= 1'b0;
            jb_cr     <= 1'b0;
            jb_lbuf   <= 1'b0;
            jb_cbuf   <= 1'b0;
            jb_ly     <= 11'd0;
            jb_cy     <= 10'd0;
            busy      <= 1'b0;
            e_luma    <= 6'd0;
            e_chroma  <= 6'd0;
            e_tile    <= 6'd0;
            e_plane   <= 2'd0;
            e_y       <= 11'd0;
            e_cy      <= 10'd0;
            e_cr      <= 1'b0;
            r_luma    <= 6'd0;
            r_chroma  <= 6'd0;
            r_lbuf    <= 1'b0;
            r_cbuf    <= 1'b0;
            r_cr      <= 1'b0;
            r_addr    <= {LAW{1'b0}};
            cmd_valid <= 1'b0;
            cmd_addr  <= 24'd0;
        end else begin
            // ---- the event ----
            ev_s_q <= ev_s;
            ev_hit <= ev_s ^ ev_s_q;
            if (ev_s ^ ev_s_q)
                ev_line <= ev_y;

            flip <= ev_hit && is_flip;
            late <= ev_hit && (busy || waiting);

            if (ev_hit && is_flip) begin
                // The flip: everything about the coming frame, at once.
                disp_slot <= slot;
                disp_on   <= in_on;
                vis_w     <= in_vis_w;
                vis_h     <= in_vis_h;
                off_x     <= in_gap_x[XW-1:1];
                off_y     <= in_gap_y[YW-1:1];
                sub_x     <= crop_x[4:0];
                csub_x    <= crop_x[5:1];
                tile0     <= crop_x[10:5];
                ctile0    <= crop_x[10:6];
                ntile     <= in_span[10:5];
                nctile    <= in_cspan[10:5];
                top       <= crop_y;
                ctop      <= crop_y[10:1];
                // And its first fetch: Cb line 0.
                jb_luma   <= 1'b0;
                jb_chroma <= in_on;
                jb_cr     <= 1'b0;
                jb_cbuf   <= 1'b0;
                jb_cy     <= crop_y[10:1];
            end else if (ev_hit) begin
                jb_luma   <= j_ok;
                jb_lbuf   <= j[0];
                jb_ly     <= top + j_wide[10:0];
                jb_chroma <= j_c_ok;
                jb_cr     <= !j[0];
                jb_cbuf   <= j_c[0];
                jb_cy     <= ctop + j_c_wide[9:0];
            end else if (!busy && waiting) begin
                jb_luma   <= 1'b0;
                jb_chroma <= 1'b0;
            end

            // ---- the fetch ----
            if (!busy && waiting && !ev_hit) begin
                busy     <= 1'b1;
                e_luma   <= jb_luma ? ntile : 6'd0;
                e_chroma <= jb_chroma ? nctile : 6'd0;
                e_tile   <= jb_luma ? tile0 : {1'b0, ctile0};
                e_plane  <= jb_luma ? 2'd0 : (jb_cr ? 2'd2 : 2'd1);
                e_y      <= jb_luma ? jb_ly : {1'b0, jb_cy};
                e_cy     <= jb_cy;
                e_cr     <= jb_cr;
                r_luma   <= jb_luma ? ntile : 6'd0;
                r_chroma <= jb_chroma ? nctile : 6'd0;
                r_lbuf   <= jb_lbuf;
                r_cbuf   <= jb_cbuf;
                r_cr     <= jb_cr;
                r_addr   <= {LAW{1'b0}};
            end

            // One command every other cycle at most: the address is
            // registered out of `frame_addr`.
            if (cmd_valid && cmd_ready)
                cmd_valid <= 1'b0;
            if (asking) begin
                cmd_valid <= 1'b1;
                cmd_addr  <= fa_addr;
                if (e_luma != 6'd0) begin
                    e_luma <= e_luma - 6'd1;
                    if (e_luma == 6'd1) begin
                        e_tile  <= {1'b0, ctile0};
                        e_plane <= e_cr ? 2'd2 : 2'd1;
                        e_y     <= {1'b0, e_cy};
                    end else begin
                        e_tile <= e_tile + 6'd1;
                    end
                end else begin
                    e_chroma <= e_chroma - 6'd1;
                    e_tile   <= e_tile + 6'd1;
                end
            end

            // The words, in the order they were asked for.
            if (got) begin
                r_addr <= r_addr + 1'b1;
                if (rd_last) begin
                    if (r_luma != 6'd0) begin
                        r_luma <= r_luma - 6'd1;
                        if (r_luma == 6'd1)
                            r_addr <= {LAW{1'b0}};
                    end else begin
                        r_chroma <= r_chroma - 6'd1;
                    end
                end
            end
            if (busy && r_luma == 6'd0 && r_chroma == 6'd0)
                busy <= 1'b0;
        end
    end
endmodule
