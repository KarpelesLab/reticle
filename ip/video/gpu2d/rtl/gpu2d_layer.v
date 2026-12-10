// gpu2d_layer — one display layer of gpu2d_lay: its constants for a
// frame, the source rows a line needs, the row buffers they are fetched
// into, and its sampler, a pixel a clock.
//
// What it does
//   README.md, "Display layers", is the specification; in brief, output
//   pixel i of line j samples the layer's source surface at
//
//     u(i) = ox + sx / 2 + i * sx        v(j) = oy + sy / 2 + j * sy
//
//   in 16.16 pixels (ox, oy signed, sx, sy 1.16 unsigned and below 2),
//   nearest (the floor) or bilinear (the floor of half a pixel less and
//   its fraction, clamped to the surface), each channel of RGB565 at its
//   own width — SCALE's arithmetic. The pixel is covered where
//   0 <= u < width and 0 <= v < height.
//
//   For a frame (`start`) it works out, once, the columns any line reads:
//   from the floor of u(0) - 1/2 to one past the floor of u(H - 1) - 1/2,
//   clamped to the surface, in whole doublewords (`xdw`, `nd`). A row is
//   always those doublewords.
//
//   The fetch's side (`f_*`): the rows the fetch's line needs, the top
//   and, for bilinear, the bottom one, and whether each is missing from
//   the row buffers. A row r lives in slot r mod 4: row buffer r mod 2
//   (so that a line's two rows, which differ by one, are read in one
//   clock) and half (r / 2) mod 2 of it. With a step below 2 the rows
//   two consecutive lines need lie within four consecutive rows, so the
//   rows of the line after the one being composed never land on a row the
//   composer is reading.
//
//   The composer's side (`c_*`): `c_set` takes the line's rows and
//   vertical weight and puts the horizontal position at u(0); each
//   `c_px` steps it, and six clocks later `c_pix` and `c_cov` are that
//   pixel.
//
// What it does not do
//   Ask for memory: gpu2d_lay's fetch does, and hands the words in.
//   Clip anything but the surface: a pixel outside it is not covered.
module gpu2d_layer #(
    parameter AW       = 32,
    parameter H_ACTIVE = 720,
    // log2 of the pixels a row buffer holds: at least 2 * H_ACTIVE + 4.
    parameter LRA      = 11
) (
    input  wire          clk,
    input  wire          rst_n,

    // The configuration, still for the frame.
    input  wire          cfg_en,
    input  wire          cfg_bil,
    input  wire [14:0]   cfg_w,
    input  wire [14:0]   cfg_h,
    input  wire [31:0]   cfg_ox,
    input  wire [31:0]   cfg_oy,
    input  wire [16:0]   cfg_sx,
    input  wire [16:0]   cfg_sy,

    // A frame starts: the constants (ready four clocks later), line 0
    // for both sides, every slot empty.
    input  wire          start,
    output reg           on,          // shows anything at all this frame
    output reg  [12:0]   xdw,         // the first doubleword of a row
    output reg  [LRA-2:0] nd,         // doublewords a row

    // ---- the fetch ----
    input  wire          f_adv,       // to the next line
    output reg           f_need0,     // its top row is missing
    output reg           f_need1,     // its bottom row is needed and missing
    output reg  [14:0]   f_row0,
    output reg  [14:0]   f_row1,
    input  wire          f_mark,      // a row's fetch begins: its slot is it
    input  wire [14:0]   f_mrow,
    input  wire          rw_en,       // a doubleword of the row in hand
    input  wire [1:0]    rw_slot,
    input  wire [LRA-3:0] rw_idx,
    input  wire [63:0]   rw_data,

    // ---- the composer ----
    input  wire          c_set,       // the line: its rows, u to u(0)
    input  wire          c_adv,       // to the next line
    input  wire          c_px,        // a pixel
    output reg  [15:0]   c_pix,       // six clocks after its c_px
    output reg           c_cov
);
    localparam integer HM1 = H_ACTIVE - 1;
    localparam [11:0]  HM1_V = HM1;

    // ---- the frame's constants ----
    reg  signed [32:0] u0;            // u(0)
    reg  signed [32:0] uh;            // u(H - 1)
    reg         [28:0] pr;            // (H - 1) * sx
    reg  [14:0]   xl, xr;             // the columns a row reads
    reg           cov_h;
    reg  signed [32:0] vf, vc;        // v of the fetch's line, the composer's
    wire [14:0]   wm1 = cfg_w - 1'b1;
    wire [14:0]   hm1 = cfg_h - 1'b1;
    wire signed [16:0] wm1s = {2'b00, wm1};
    wire signed [16:0] hm1s = {2'b00, hm1};
    wire signed [32:0] half_x = {17'd0, cfg_sx[16:1]};
    wire signed [32:0] half_y = {17'd0, cfg_sy[16:1]};
    wire signed [32:0] sx33 = {16'd0, cfg_sx};
    wire signed [32:0] sy33 = {16'd0, cfg_sy};
    wire signed [32:0] w16  = {2'b00, cfg_w, 16'd0};
    wire signed [32:0] h16  = {2'b00, cfg_h, 16'd0};
    wire signed [32:0] u0m  = u0 - 33'sd32768;
    wire signed [32:0] uhm  = uh - 33'sd32768;
    wire signed [16:0] xl_r = u0m[32:16];
    wire signed [16:0] xr_r = uhm[32:16] + 17'sd1;
    wire [14:0]   xl_c = (xl_r < 0) ? 15'd0 : (xl_r > wm1s) ? wm1 : xl_r[14:0];
    wire [14:0]   xr_c = (xr_r < 0) ? 15'd0 : (xr_r > wm1s) ? wm1 : xr_r[14:0];

    // ---- a line's rows, from its v: the fetch's and the composer's ----
    // Bilinear samples half a pixel less, nearest at v itself; the top
    // row is the floor, clamped to the surface, the bottom the next one
    // unless clamped or nearest.
    wire signed [32:0] fp   = vf - (cfg_bil ? 33'sd32768 : 33'sd0);
    wire signed [16:0] fy0  = fp[32:16];
    wire          f_neg  = fp[32];
    wire          f_ge   = !f_neg && (fy0 >= hm1s);
    wire [14:0]   f_y0   = f_neg ? 15'd0 : f_ge ? hm1 : fy0[14:0];
    wire          f_same = !cfg_bil || f_neg || f_ge;
    wire          f_covv = !vf[32] && (vf < h16);

    wire signed [32:0] cp   = vc - (cfg_bil ? 33'sd32768 : 33'sd0);
    wire signed [16:0] cy0  = cp[32:16];
    wire          c_neg  = cp[32];
    wire          c_ge   = !c_neg && (cy0 >= hm1s);
    wire [14:0]   c_y0   = c_neg ? 15'd0 : c_ge ? hm1 : cy0[14:0];
    wire          c_same = !cfg_bil || c_neg || c_ge;
    wire          c_covv = !vc[32] && (vc < h16);
    wire [14:0]   c_y1   = c_same ? c_y0 : c_y0 + 1'b1;

    // ---- the slots: the row each holds ----
    reg  [14:0]   tg0, tg1, tg2, tg3;
    reg  [3:0]    tv;
    // The fetch's line, a stage at a time: its rows, then whether each
    // is in its slot.
    reg           q_on;
    reg  [14:0]   q_r0, q_r1;
    reg           q_same;
    function hit;
        input [14:0] r;
        input [14:0] t0, t1, t2, t3;
        input [3:0]  v;
        begin
            case (r[1:0])
            2'd0:    hit = v[0] && (t0 == r);
            2'd1:    hit = v[1] && (t1 == r);
            2'd2:    hit = v[2] && (t2 == r);
            default: hit = v[3] && (t3 == r);
            endcase
        end
    endfunction

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            on      <= 1'b0;
            xdw     <= 13'd0;
            nd      <= {(LRA-1){1'b0}};
            u0      <= 33'sd0;
            uh      <= 33'sd0;
            pr      <= 29'd0;
            xl      <= 15'd0;
            xr      <= 15'd0;
            cov_h   <= 1'b0;
            vf      <= 33'sd0;
            vc      <= 33'sd0;
            tg0     <= 15'd0;
            tg1     <= 15'd0;
            tg2     <= 15'd0;
            tg3     <= 15'd0;
            tv      <= 4'd0;
            q_on    <= 1'b0;
            q_r0    <= 15'd0;
            q_r1    <= 15'd0;
            q_same  <= 1'b1;
            f_need0 <= 1'b0;
            f_need1 <= 1'b0;
            f_row0  <= 15'd0;
            f_row1  <= 15'd0;
        end else begin
            // The constants, a step a clock after `start`.
            if (start) begin
                u0 <= $signed({cfg_ox[31], cfg_ox}) + half_x;
                vf <= $signed({cfg_oy[31], cfg_oy}) + half_y;
                vc <= $signed({cfg_oy[31], cfg_oy}) + half_y;
                pr <= HM1_V * cfg_sx;
                tv <= 4'd0;
            end
            uh    <= u0 + $signed({4'd0, pr});
            xl    <= xl_c;
            xr    <= xr_c;
            cov_h <= !uh[32] && (u0 < w16);
            xdw   <= xl[14:2];
            nd    <= xr[LRA:2] - xl[LRA:2] + 1'b1;
            on    <= cfg_en && cov_h && (cfg_w != 15'd0) && (cfg_h != 15'd0);

            if (f_adv) vf <= vf + sy33;
            if (c_adv) vc <= vc + sy33;

            // The fetch's line: its rows, then what is missing.
            q_on   <= on && f_covv;
            q_r0   <= f_y0;
            q_r1   <= f_same ? f_y0 : f_y0 + 1'b1;
            q_same <= f_same;
            f_row0  <= q_r0;
            f_row1  <= q_r1;
            f_need0 <= q_on && !hit(q_r0, tg0, tg1, tg2, tg3, tv);
            f_need1 <= q_on && !q_same && !hit(q_r1, tg0, tg1, tg2, tg3, tv);

            if (f_mark && !start) begin
                case (f_mrow[1:0])
                2'd0:    begin tg0 <= f_mrow; tv[0] <= 1'b1; end
                2'd1:    begin tg1 <= f_mrow; tv[1] <= 1'b1; end
                2'd2:    begin tg2 <= f_mrow; tv[2] <= 1'b1; end
                default: begin tg3 <= f_mrow; tv[3] <= 1'b1; end
                endcase
            end
        end
    end

    // =================================================================
    // The row buffers: two, by the row's parity, each two banks (even
    // and odd pixels, a word holding pixels 4k and 4k + 2, or 4k + 1 and
    // 4k + 3) and two halves (the row's (r / 2) mod 2).
    // =================================================================
    wire [31:0] rw_e = {rw_data[47:32], rw_data[15:0]};
    wire [31:0] rw_o = {rw_data[63:48], rw_data[31:16]};
    wire [LRA-2:0] rw_a = {rw_slot[1], rw_idx};

    // ---- the composer's line: its rows and weight ----
    reg           l_on;              // covered on this line
    reg           l_top;             // the row buffer of the top row
    reg           l_sub0, l_sub1;    // the half each row buffer is read in
    reg           l_same;
    reg  [7:0]    l_fy;
    reg  [8:0]    l_fy0;             // 256 - l_fy
    reg  signed [32:0] uc;           // the next pixel's u

    // Stage A: the pixel's column, clamped, its weight and coverage.
    wire signed [32:0] gp  = uc - (cfg_bil ? 33'sd32768 : 33'sd0);
    wire signed [16:0] gx0 = gp[32:16];
    wire          g_neg = gp[32];
    wire          g_ge  = !g_neg && (gx0 >= wm1s);
    reg  [14:0]   a_x;
    reg           a_xs, a_cov;
    reg  [7:0]    a_fx;
    // Stage B: its place in the row buffers.
    wire [14:0]   xbase = {xl[14:2], 2'b00};
    wire [14:0]   p15   = a_x - xbase;
    wire [LRA-1:0] p    = p15[LRA-1:0];
    wire [LRA-1:0] pn   = p + 1'b1;
    wire [LRA-1:0] pe   = p[0] ? pn : p;
    wire [LRA-1:0] po   = p[0] ? p : pn;
    reg           b_b, b_eh, b_oh, b_xs, b_cov;
    reg  [7:0]    b_fx;
    wire [31:0]   q_e0, q_o0, q_e1, q_o1;

    ram_sdp #(.WIDTH(32), .DEPTH(1 << (LRA - 1))) u_e0 (
        .wr_clk (clk), .wr_en (rw_en && !rw_slot[0]), .wr_addr (rw_a), .wr_data (rw_e),
        .rd_clk (clk), .rd_en (1'b1), .rd_addr ({l_sub0, pe[LRA-1:2]}), .rd_data (q_e0)
    );
    ram_sdp #(.WIDTH(32), .DEPTH(1 << (LRA - 1))) u_o0 (
        .wr_clk (clk), .wr_en (rw_en && !rw_slot[0]), .wr_addr (rw_a), .wr_data (rw_o),
        .rd_clk (clk), .rd_en (1'b1), .rd_addr ({l_sub0, po[LRA-1:2]}), .rd_data (q_o0)
    );
    ram_sdp #(.WIDTH(32), .DEPTH(1 << (LRA - 1))) u_e1 (
        .wr_clk (clk), .wr_en (rw_en && rw_slot[0]), .wr_addr (rw_a), .wr_data (rw_e),
        .rd_clk (clk), .rd_en (1'b1), .rd_addr ({l_sub1, pe[LRA-1:2]}), .rd_data (q_e1)
    );
    ram_sdp #(.WIDTH(32), .DEPTH(1 << (LRA - 1))) u_o1 (
        .wr_clk (clk), .wr_en (rw_en && rw_slot[0]), .wr_addr (rw_a), .wr_data (rw_o),
        .rd_clk (clk), .rd_en (1'b1), .rd_addr ({l_sub1, po[LRA-1:2]}), .rd_data (q_o1)
    );

    // Stage C: the four neighbours, and across.
    wire [15:0] e0v = b_eh ? q_e0[31:16] : q_e0[15:0];
    wire [15:0] o0v = b_oh ? q_o0[31:16] : q_o0[15:0];
    wire [15:0] e1v = b_eh ? q_e1[31:16] : q_e1[15:0];
    wire [15:0] o1v = b_oh ? q_o1[31:16] : q_o1[15:0];
    wire [15:0] pa0 = b_b ? o0v : e0v;     // pixel p in row buffer 0
    wire [15:0] pb0 = b_b ? e0v : o0v;     // pixel p + 1
    wire [15:0] pa1 = b_b ? o1v : e1v;
    wire [15:0] pb1 = b_b ? e1v : o1v;
    wire [15:0] paT = l_top ? pa1 : pa0;
    wire [15:0] pbT = l_top ? pb1 : pb0;
    wire [15:0] paB = l_top ? pa0 : pa1;
    wire [15:0] pbB = l_top ? pb0 : pb1;
    wire [15:0] n00 = paT;
    wire [15:0] n10 = b_xs ? paT : pbT;
    wire [15:0] n01 = l_same ? n00 : paB;
    wire [15:0] n11 = l_same ? n10 : (b_xs ? paB : pbB);
    // c0 (256 - fx) + c1 fx, as c0 * 256 + (c1 - c0) fx: one product
    // a channel, the same integer (it fits its width, so the sum is
    // taken modulo it). The differences are registered (stage C), the
    // products the clock after (stage C2), the sums the clock after that
    // (C3): as one stage it was the GPU's latest routed path, 12.86 ns,
    // and the products with their sums in one clock still a late one
    // (10.22 ns).
    reg  signed [8:0]  wx1;
    reg  signed [5:0]  d0r, d0b, d1r, d1b;
    reg  signed [6:0]  d0g, d1g;
    reg         [15:0] c00, c01;
    reg                c_cv0;
    wire signed [14:0] q0r = d0r * wx1;
    wire signed [15:0] q0g = d0g * wx1;
    wire signed [14:0] q0b = d0b * wx1;
    wire signed [14:0] q1r = d1r * wx1;
    wire signed [15:0] q1g = d1g * wx1;
    wire signed [14:0] q1b = d1b * wx1;
    reg  [12:0] p0r, p1r, p0b, p1b;   // to the sums' widths
    reg  [13:0] p0g, p1g;
    reg  [15:0] c00p, c01p;
    reg         c_cvp;
    reg  [12:0] h0r, h1r, h0b, h1b;
    reg  [13:0] h0g, h1g;
    reg         c_cv;
    // Stage D: down, and the rounding.
    wire [8:0]  wy1 = {1'b0, l_fy};
    wire [8:0]  wy0 = l_fy0;
    wire [21:0] vr  = h0r * wy0 + h1r * wy1 + 22'd32768;
    wire [22:0] vg  = h0g * wy0 + h1g * wy1 + 23'd32768;
    wire [21:0] vb  = h0b * wy0 + h1b * wy1 + 22'd32768;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            l_on   <= 1'b0;
            l_top  <= 1'b0;
            l_sub0 <= 1'b0;
            l_sub1 <= 1'b0;
            l_same <= 1'b1;
            l_fy   <= 8'd0;
            l_fy0  <= 9'd256;
            uc     <= 33'sd0;
            a_x    <= 15'd0;
            a_xs   <= 1'b1;
            a_cov  <= 1'b0;
            a_fx   <= 8'd0;
            b_b    <= 1'b0;
            b_eh   <= 1'b0;
            b_oh   <= 1'b0;
            b_xs   <= 1'b1;
            b_cov  <= 1'b0;
            b_fx   <= 8'd0;
            h0r    <= 13'd0;
            h1r    <= 13'd0;
            h0g    <= 14'd0;
            h1g    <= 14'd0;
            h0b    <= 13'd0;
            h1b    <= 13'd0;
            c_cv   <= 1'b0;
            c_cv0  <= 1'b0;
            p0r    <= 13'd0;
            p1r    <= 13'd0;
            p0g    <= 14'd0;
            p1g    <= 14'd0;
            p0b    <= 13'd0;
            p1b    <= 13'd0;
            c00p   <= 16'd0;
            c01p   <= 16'd0;
            c_cvp  <= 1'b0;
            wx1    <= 9'sd0;
            d0r    <= 6'sd0;
            d0g    <= 7'sd0;
            d0b    <= 6'sd0;
            d1r    <= 6'sd0;
            d1g    <= 7'sd0;
            d1b    <= 6'sd0;
            c00    <= 16'd0;
            c01    <= 16'd0;
            c_pix  <= 16'd0;
            c_cov  <= 1'b0;
        end else begin
            if (c_set) begin
                l_on   <= on && c_covv;
                l_top  <= c_y0[0];
                // Row buffer b holds the top row if it is the top's
                // parity, else the bottom one.
                l_sub0 <= c_y0[0] ? c_y1[1] : c_y0[1];
                l_sub1 <= c_y0[0] ? c_y0[1] : c_y1[1];
                l_same <= c_same;
                l_fy   <= cfg_bil ? cp[15:8] : 8'd0;
                l_fy0  <= 9'd256 - (cfg_bil ? {1'b0, cp[15:8]} : 9'd0);
                uc     <= u0;
            end else if (c_px) begin
                uc <= uc + sx33;
            end
            // A
            a_x   <= g_neg ? 15'd0 : g_ge ? wm1 : gx0[14:0];
            a_xs  <= !cfg_bil || g_neg || g_ge;
            a_fx  <= cfg_bil ? gp[15:8] : 8'd0;
            a_cov <= l_on && !uc[32] && (uc < w16);
            // B
            b_b   <= p[0];
            b_eh  <= pe[1];
            b_oh  <= po[1];
            b_xs  <= a_xs;
            b_fx  <= a_fx;
            b_cov <= a_cov;
            // C: the neighbours' differences
            wx1   <= {1'b0, b_fx};
            d0r   <= {1'b0, n10[15:11]} - {1'b0, n00[15:11]};
            d0g   <= {1'b0, n10[10:5]}  - {1'b0, n00[10:5]};
            d0b   <= {1'b0, n10[4:0]}   - {1'b0, n00[4:0]};
            d1r   <= {1'b0, n11[15:11]} - {1'b0, n01[15:11]};
            d1g   <= {1'b0, n11[10:5]}  - {1'b0, n01[10:5]};
            d1b   <= {1'b0, n11[4:0]}   - {1'b0, n01[4:0]};
            c00   <= n00;
            c01   <= n01;
            c_cv0 <= b_cov;
            // C2: the products across
            p0r   <= q0r[12:0];
            p0g   <= q0g[13:0];
            p0b   <= q0b[12:0];
            p1r   <= q1r[12:0];
            p1g   <= q1g[13:0];
            p1b   <= q1b[12:0];
            c00p  <= c00;
            c01p  <= c01;
            c_cvp <= c_cv0;
            // C3: the sums
            h0r  <= {c00p[15:11], 8'd0} + p0r;
            h0g  <= {c00p[10:5],  8'd0} + p0g;
            h0b  <= {c00p[4:0],   8'd0} + p0b;
            h1r  <= {c01p[15:11], 8'd0} + p1r;
            h1g  <= {c01p[10:5],  8'd0} + p1g;
            h1b  <= {c01p[4:0],   8'd0} + p1b;
            c_cv <= c_cvp;
            // D
            c_pix <= {vr[20:16], vg[21:16], vb[20:16]};
            c_cov <= c_cv;
        end
    end
endmodule
