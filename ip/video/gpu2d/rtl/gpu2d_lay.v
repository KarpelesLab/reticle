// gpu2d_lay — the display's layer mode: two layers, each a window onto
// an RGB565 surface at any position and zoom, composed a line at a time
// into gpu2d_scan's line buffers.
//
// What it does
//   README.md, "Display layers", is the specification. Two halves, both
//   in `clk`, both started over by `start` at every frame's restart:
//
//   * the fetch reads, for its line f, the source rows each layer needs
//     and does not hold (gpu2d_layer says which), a row at a time, each
//     the same doublewords of its surface, a doubleword a request on the
//     scanout's client port. It may run one line ahead of the composer,
//     never more: that is what keeps a row it fetches off the rows the
//     composer is reading;
//
//   * the composer makes line n once its rows are fetched (f > n) and
//     its line buffer is free (n < lim, gpu2d_scan's): both layers
//     sampled a pixel a clock side by side, layer 0 blended over the
//     background with its alpha where it covers the pixel, layer 1 over
//     that with its own, four pixels a doubleword into line buffer n mod
//     LINES. `cl` counts the lines made: gpu2d_scan's deadline is on it.
//
//   The blend is the blitter's (README.md, "Blending"): A = a + (a >> 7),
//   (A * top + (256 - A) * under + 128) >> 8 for each channel at its own
//   width.
//
// What it does not do
//   Withdraw a request: `start` is given only when none is out, or in
//   the clock its answer comes (which is then dropped). Wait: a line
//   takes H_ACTIVE + 16 clocks to compose whatever memory does, so `clk`
//   must make that within a line period.
module gpu2d_lay #(
    parameter AW       = 32,
    parameter H_ACTIVE = 720,
    parameter V_ACTIVE = 1280,
    parameter VW       = 11,      // bits of gpu2d_scan's line counts
    parameter LMW      = 12,      // and of its limit
    parameter SLW      = 2,       // log2 LINES
    parameter LBW      = 8        // bits of a word's place in a line buffer
) (
    input  wire          clk,
    input  wire          rst_n,

    // The active configuration, still for the frame.
    input  wire [15:0]   bg,
    input  wire [1:0]    en,
    input  wire [1:0]    bil,
    input  wire [15:0]   alpha,        // layer 1's [15:8], layer 0's [7:0]
    input  wire [2*(AW-3)-1:0] base,   // [AW-1:3] each
    input  wire [25:0]   stride,       // [15:3] each
    input  wire [29:0]   width,
    input  wire [29:0]   height,
    input  wire [63:0]   ox,
    input  wire [63:0]   oy,
    input  wire [33:0]   sx,
    input  wire [33:0]   sy,

    // The frame's restart: with `run`, line 0 again; without, idle.
    input  wire          start,
    input  wire          run,
    input  wire [LMW-1:0] lim,
    output reg  [VW-1:0] cl,           // lines composed
    output reg  [VW-1:0] fl,           // lines whose rows are fetched
    output wire          fbusy,        // the fetch is at work on line fl

    // The scanout's client port: reads.
    output wire          s_req,
    output wire [AW-1:3] s_addr,
    input  wire          s_ready,
    input  wire [63:0]   s_rdata,

    // A composed doubleword into the line buffers.
    output reg           ob_we,
    output reg  [SLW+LBW-1:0] ob_addr,
    output reg  [63:0]   ob_data
);
    localparam integer LRA = $clog2(2 * H_ACTIVE + 4);
    localparam [VW-1:0] V_ACT = V_ACTIVE;
    localparam [15:0]   H_ACT = H_ACTIVE;

    // ---- the two layers ----
    wire [1:0]       on;
    wire [25:0]      xdw;
    wire [2*LRA-3:0] nd;
    wire [1:0]       need0, need1;
    wire [29:0]      row0, row1;
    wire [31:0]      pix;
    wire [1:0]       cov;
    reg  [1:0]       f_mark, c_adv;
    wire [1:0]       f_adv, rw_en;
    reg  [14:0]      f_mrow;
    reg              c_set, c_px;
    reg  [LRA-3:0]   widx;
    reg  [1:0]       rw_slot;

    genvar gl;
    generate
        for (gl = 0; gl < 2; gl = gl + 1) begin : g_l
            gpu2d_layer #(.AW (AW), .H_ACTIVE (H_ACTIVE), .LRA (LRA)) u_l (
                .clk (clk), .rst_n (rst_n),
                .cfg_en (en[gl]), .cfg_bil (bil[gl]),
                .cfg_w (width[gl*15 +: 15]), .cfg_h (height[gl*15 +: 15]),
                .cfg_ox (ox[gl*32 +: 32]), .cfg_oy (oy[gl*32 +: 32]),
                .cfg_sx (sx[gl*17 +: 17]), .cfg_sy (sy[gl*17 +: 17]),
                .start (start), .on (on[gl]), .xdw (xdw[gl*13 +: 13]),
                .nd (nd[gl*(LRA-1) +: LRA-1]),
                .f_adv (f_adv[gl]), .f_need0 (need0[gl]), .f_need1 (need1[gl]),
                .f_row0 (row0[gl*15 +: 15]), .f_row1 (row1[gl*15 +: 15]),
                .f_mark (f_mark[gl]), .f_mrow (f_mrow),
                .rw_en (rw_en[gl]), .rw_slot (rw_slot), .rw_idx (widx), .rw_data (s_rdata),
                .c_set (c_set), .c_adv (c_adv[gl]), .c_px (c_px),
                .c_pix (pix[gl*16 +: 16]), .c_cov (cov[gl])
            );
        end
    endgenerate

    // ---- the frame's constants: four clocks after start ----
    reg  [2:0]   setup;            // clocks left; 0: ready
    reg          live;             // this frame is in layer mode

    // =================================================================
    // The fetch
    // =================================================================
    localparam [2:0] F_LINE = 3'd0, F_W1 = 3'd1, F_W2 = 3'd2, F_JOB = 3'd3,
                     F_MUL  = 3'd4, F_ADR = 3'd5, F_REQ = 3'd6, F_ADV = 3'd7;
    reg  [2:0]   fs;
    reg  [1:0]   jk;               // the job: {layer, bottom}
    reg  [3:0]   jn;               // the line's four jobs needed
    reg  [59:0]  jr;               // and their rows
    reg  [AW-1:3] wa;
    reg  [LRA-2:0] nw;
    reg  [14:0]  mul_a;
    reg  [12:0]  mul_b;
    reg  [27:0]  mul_p;
    always @(posedge clk)
        mul_p <= mul_a * mul_b;

    wire          jl     = jk[1];
    wire [14:0]   j_row  = jr[jk*15 +: 15];
    wire          busy   = (fs == F_REQ);
    wire          got    = busy && s_ready;
    wire          last_w = ({1'b0, widx} + 1'b1 == nw);
    wire [VW:0]   cl1    = {1'b0, cl} + 1'b1;
    wire          f_go   = live && (setup == 3'd0) && (fl < V_ACT) && ({1'b0, fl} <= cl1);

    // The layers move to the next line in F_ADV, so that their needs for
    // it are ready by F_W2; the word answered goes into its layer's row
    // buffer in the clock it comes.
    assign f_adv  = {2{(fs == F_ADV) && !start}};
    assign rw_en  = {got && jl && !start, got && !jl && !start};
    wire [31:0]   wsum = {{(35-AW){1'b0}}, base[jl*(AW-3) +: AW-3]} + {4'd0, mul_p}
                       + {19'd0, xdw[jl*13 +: 13]};
    assign s_req  = busy;
    assign s_addr = wa;
    assign fbusy  = live && (fs != F_LINE);

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            setup   <= 3'd0;
            live    <= 1'b0;
            fs      <= F_LINE;
            fl      <= {VW{1'b0}};
            jk      <= 2'd0;
            jn      <= 4'd0;
            jr      <= 60'd0;
            wa      <= {(AW-3){1'b0}};
            nw      <= {(LRA-1){1'b0}};
            widx    <= {(LRA-2){1'b0}};
            mul_a   <= 15'd0;
            mul_b   <= 13'd0;
            f_mark  <= 2'd0;
            f_mrow  <= 15'd0;
            rw_slot <= 2'd0;
        end else begin
            f_mark <= 2'd0;
            if (setup != 3'd0)
                setup <= setup - 1'b1;
            if (start) begin
                live  <= run;
                setup <= 3'd4;
                fs    <= F_LINE;
                fl    <= {VW{1'b0}};
            end else begin
                case (fs)
                F_LINE: if (f_go) fs <= F_W1;
                // The layers' needs follow their line two clocks behind.
                F_W1: fs <= F_W2;
                F_W2: begin
                    jn <= {need1[1], need0[1], need1[0], need0[0]};
                    jr <= {row1[29:15], row0[29:15], row1[14:0], row0[14:0]};
                    jk <= 2'd0;
                    fs <= F_JOB;
                end
                F_JOB: begin
                    if (jn[jk]) begin
                        f_mark[jl] <= 1'b1;
                        f_mrow     <= j_row;
                        mul_a      <= j_row;
                        mul_b      <= stride[jl*13 +: 13];
                        fs         <= F_MUL;
                    end else if (jk == 2'd3) begin
                        fs <= F_ADV;
                    end else begin
                        jk <= jk + 1'b1;
                    end
                end
                F_MUL: fs <= F_ADR;
                F_ADR: begin
                    wa      <= wsum[AW-4:0];
                    nw      <= nd[jl*(LRA-1) +: LRA-1];
                    widx    <= {(LRA-2){1'b0}};
                    rw_slot <= j_row[1:0];
                    fs      <= F_REQ;
                end
                F_REQ: begin
                    if (s_ready) begin
                        wa   <= wa + 1'b1;
                        widx <= widx + 1'b1;
                        if (last_w) begin
                            if (jk == 2'd3) fs <= F_ADV;
                            else begin jk <= jk + 1'b1; fs <= F_JOB; end
                        end
                    end
                end
                default: begin   // F_ADV, the layers' f_adv
                    fl <= fl + 1'b1;
                    fs <= F_LINE;
                end
                endcase
            end
        end
    end

    // =================================================================
    // The composer
    // =================================================================
    localparam [1:0] C_IDLE = 2'd0, C_SET = 2'd1, C_RUN = 2'd2, C_DRAIN = 2'd3;
    reg  [1:0]   cs;
    reg  [15:0]  cn;               // pixels left to start
    reg  [12:1]  dv;               // a pixel in each stage after the generator
    reg  [12:1]  dl;               // and it is the line's last
    reg  [1:0]   lane;             // the next pixel's lane of its doubleword
    reg  [LBW-1:0] ow;             // the next doubleword of the line
    reg  [63:0]  pk;
    wire         c_go = live && (setup == 3'd0) && (cl < V_ACT) && (fl > cl)
                        && ({1'b0, cl} < lim);

    // The weights, a frame's constants: A = a + (a >> 7).
    wire [8:0]   a0  = {1'b0, alpha[7:0]}  + {8'd0, alpha[7]};
    wire [8:0]   a1  = {1'b0, alpha[15:8]} + {8'd0, alpha[15]};
    reg  [8:0]   k_a0, k_a1;

    // A * top + (256 - A) * under + 128, as under * 256 + A (top - under)
    // + 128: one product a channel, the same integer (it fits its width,
    // so the sum is taken modulo it). Each blend is three stages: the
    // difference, the product, the sum. As one stage each, the second
    // with the packer's merge, they were the layers' late routed paths
    // (10.94 ns into the packer, 10.28 into t_bot), and as two (the
    // product and the sum in one clock) still late (10.24, 10.19).
    // The layers' pixels are stage 6's (gpu2d_layer's c_pix).
    wire signed [9:0]  sa0 = {1'b0, k_a0};
    wire signed [9:0]  sa1 = {1'b0, k_a1};
    // Stage 7: layer 0 less the background.
    reg  signed [5:0]  d0r, d0b;
    reg  signed [6:0]  d0g;
    reg  [15:0]  u_bg, u_top;
    reg  [1:0]   u_cov;
    // Stage 8: times its alpha, to the sum's widths.
    wire signed [15:0] f0r = d0r * sa0;
    wire signed [16:0] f0g = d0g * sa0;
    wire signed [15:0] f0b = d0b * sa0;
    reg  [13:0]  p0r, p0b;
    reg  [14:0]  p0g;
    reg  [15:0]  w_bg, w_top;
    reg  [1:0]   w_cov;
    // Stage 9: layer 0 over the background.
    wire [13:0]  m0r = {1'b0, w_bg[15:11], 8'd0} + p0r + 14'd128;
    wire [14:0]  m0g = {1'b0, w_bg[10:5],  8'd0} + p0g + 15'd128;
    wire [13:0]  m0b = {1'b0, w_bg[4:0],   8'd0} + p0b + 14'd128;
    reg  [15:0]  t_bot, t_top;
    reg          t_cov;
    // Stage 10: layer 1 less that.
    reg  signed [5:0]  d1r, d1b;
    reg  signed [6:0]  d1g;
    reg  [15:0]  v_bot;
    reg          v_cov;
    // Stage 11: times its alpha.
    wire signed [15:0] f1r = d1r * sa1;
    wire signed [16:0] f1g = d1g * sa1;
    wire signed [15:0] f1b = d1b * sa1;
    reg  [13:0]  p1r, p1b;
    reg  [14:0]  p1g;
    reg  [15:0]  x_bot;
    reg          x_cov;
    // Stage 12: layer 1 over it.
    wire [13:0]  m1r = {1'b0, x_bot[15:11], 8'd0} + p1r + 14'd128;
    wire [14:0]  m1g = {1'b0, x_bot[10:5],  8'd0} + p1g + 15'd128;
    wire [13:0]  m1b = {1'b0, x_bot[4:0],   8'd0} + p1b + 14'd128;
    wire [15:0]  t_out = x_cov ? {m1r[12:8], m1g[13:8], m1b[12:8]} : x_bot;
    // Stage 13 packs what stage 12 made.
    reg  [15:0]  t_px;
    wire [63:0]  pk_n  = (pk & ~(64'hFFFF << {lane, 4'b0})) | ({48'd0, t_px} << {lane, 4'b0});

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            cs      <= C_IDLE;
            cl      <= {VW{1'b0}};
            cn      <= 16'd0;
            dv      <= 12'd0;
            dl      <= 12'd0;
            lane    <= 2'd0;
            ow      <= {LBW{1'b0}};
            pk      <= 64'd0;
            c_set   <= 1'b0;
            c_px    <= 1'b0;
            c_adv   <= 2'd0;
            ob_we   <= 1'b0;
            ob_addr <= {(SLW+LBW){1'b0}};
            ob_data <= 64'd0;
            d0r     <= 6'sd0;
            d0g     <= 7'sd0;
            d0b     <= 6'sd0;
            u_bg    <= 16'd0;
            u_top   <= 16'd0;
            u_cov   <= 2'd0;
            p0r     <= 14'd0;
            p0g     <= 15'd0;
            p0b     <= 14'd0;
            w_bg    <= 16'd0;
            w_top   <= 16'd0;
            w_cov   <= 2'd0;
            t_bot   <= 16'd0;
            t_top   <= 16'd0;
            t_cov   <= 1'b0;
            d1r     <= 6'sd0;
            d1g     <= 7'sd0;
            d1b     <= 6'sd0;
            v_bot   <= 16'd0;
            v_cov   <= 1'b0;
            p1r     <= 14'd0;
            p1g     <= 15'd0;
            p1b     <= 14'd0;
            x_bot   <= 16'd0;
            x_cov   <= 1'b0;
            t_px    <= 16'd0;
            k_a0    <= 9'd0;
            k_a1    <= 9'd0;
        end else begin
            k_a0  <= a0;
            k_a1  <= a1;
            c_set <= 1'b0;
            c_adv <= 2'd0;
            ob_we <= 1'b0;
            dv    <= {dv[11:1], c_px};
            dl    <= {dl[11:1], c_px && (cn == 16'd1)};
            if (c_px)
                cn <= cn - 1'b1;
            // Stage 7 takes the layers' pixels of stage 6.
            d0r   <= $signed({1'b0, pix[15:11]}) - $signed({1'b0, bg[15:11]});
            d0g   <= $signed({1'b0, pix[10:5]})  - $signed({1'b0, bg[10:5]});
            d0b   <= $signed({1'b0, pix[4:0]})   - $signed({1'b0, bg[4:0]});
            u_bg  <= bg;
            u_top <= pix[31:16];
            u_cov <= cov;
            // Stage 8
            p0r   <= f0r[13:0];
            p0g   <= f0g[14:0];
            p0b   <= f0b[13:0];
            w_bg  <= u_bg;
            w_top <= u_top;
            w_cov <= u_cov;
            // Stage 9: layer 0 over the background.
            t_bot <= w_cov[0] ? {m0r[12:8], m0g[13:8], m0b[12:8]} : w_bg;
            t_top <= w_top;
            t_cov <= w_cov[1];
            // Stage 10: layer 1 less that.
            d1r   <= $signed({1'b0, t_top[15:11]}) - $signed({1'b0, t_bot[15:11]});
            d1g   <= $signed({1'b0, t_top[10:5]})  - $signed({1'b0, t_bot[10:5]});
            d1b   <= $signed({1'b0, t_top[4:0]})   - $signed({1'b0, t_bot[4:0]});
            v_bot <= t_bot;
            v_cov <= t_cov;
            // Stage 11
            p1r   <= f1r[13:0];
            p1g   <= f1g[14:0];
            p1b   <= f1b[13:0];
            x_bot <= v_bot;
            x_cov <= v_cov;
            // Stage 12: layer 1 over it.
            t_px  <= t_out;
            // Stage 13 packs it.
            if (dv[12]) begin
                pk   <= pk_n;
                lane <= lane + 1'b1;
                if (lane == 2'd3 || dl[12]) begin
                    ob_we   <= 1'b1;
                    ob_addr <= {cl[SLW-1:0], ow};
                    ob_data <= pk_n;
                    ow      <= ow + 1'b1;
                end
            end
            if (start) begin
                cs   <= C_IDLE;
                cl   <= {VW{1'b0}};
                c_px <= 1'b0;
                dv   <= 12'd0;
            end else begin
                case (cs)
                C_IDLE: begin
                    if (c_go) begin
                        c_set <= 1'b1;
                        cs    <= C_SET;
                    end
                end
                C_SET: begin
                    cn   <= H_ACT;
                    lane <= 2'd0;
                    ow   <= {LBW{1'b0}};
                    c_px <= 1'b1;
                    cs   <= C_RUN;
                end
                C_RUN: begin
                    if (cn == 16'd1) begin
                        c_px <= 1'b0;
                        cs   <= C_DRAIN;
                    end
                end
                default: begin   // C_DRAIN: the line's last write made
                    if (dv == 12'd0 && !c_px && !ob_we) begin
                        cl    <= cl + 1'b1;
                        c_adv <= 2'b11;
                        cs    <= C_IDLE;
                    end
                end
                endcase
            end
        end
    end
endmodule
