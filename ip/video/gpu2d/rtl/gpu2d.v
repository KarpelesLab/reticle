// gpu2d — a basic 2D GPU: fill, copy and scale into RGB565 surfaces in
// system memory, a display with pan, wrap and a flip at vertical
// blanking, driven by registers and by a command ring in memory.
//
// What it does
//   A memory-mapped device of a 32- or 64-bit system. README.md is its
//   specification: the register map, the commands, the arithmetic of
//   scaling, the pixel stream and what was checked.
//
//   Three ports:
//     * a slave port in the request/ready shape of `riscv_clint` and the
//       other platform blocks, DW bits wide (32 or 64): the registers;
//     * a master port in `rv64imac`'s data-port shape (64-bit data,
//       one request at a time held until `m_ready`): every byte the GPU
//       reads or writes, through its own arbiter, the display first;
//     * the pixel stream, in the panel's clock `pix_clk`.
//   And `irq`, a level for a PLIC source.
//
//   Inside: `gpu2d_scan` (the display, with gpu2d_lay's two layers in
//   its layer mode), `gpu2d_engine` (command fetch and
//   the drawing datapath), up to three `gpu2d_dec` (a video decoder each,
//   EN_JPEG, EN_MPEG2, EN_H264) and `gpu2d_arb`, which puts them onto the
//   master port: the display first, then the decoders, the engine last.
//
// What it does not do
//   No bus errors: the bus has none.
module gpu2d #(
    // The slave port's data width: 32 or 64.
    parameter DW       = 64,
    // Physical address bits the GPU drives, 17 to 32; m_addr's bits
    // above them are zero.
    parameter AW       = 32,
    // The raster: active size, porches and sync widths, in pixels and
    // lines, and the sync polarities (1 = active high).
    parameter H_ACTIVE = 720,
    parameter H_FP     = 24,
    parameter H_SYNC   = 16,
    parameter H_BP     = 40,
    parameter V_ACTIVE = 1280,
    parameter V_FP     = 8,
    parameter V_SYNC   = 4,
    parameter V_BP     = 8,
    parameter HS_POL   = 0,
    parameter VS_POL   = 0,
    // Display lines buffered ahead: 2, 4 or 8.
    parameter LINES    = 4,
    // Pixels in each of the engine's two row buffers: a power of two,
    // 64 to 4096. The widest SCALE source is LB_PIX - 3.
    parameter LB_PIX   = 2048,
    // RGB565 shown in the active area while the display is off.
    parameter BORDER   = 0,
    // 1 builds the display's layer mode (README.md, "Display layers").
    parameter LAYERS   = 1,
    // The decoders: each 1 builds it, 0 builds nothing of it.
    parameter EN_JPEG  = 0,
    parameter EN_MPEG2 = 0,
    parameter EN_H264  = 0,
    // Their frame layout (frame_addr's luma tiles across and down; 40 x
    // 23 holds 1280 x 720) and their slots.
    parameter DEC_TW      = 40,
    parameter DEC_TH      = 23,
    // Each decoder's own layout (README.md, "Each decoder's layout"):
    // DEC_TW x DEC_TH unless set, so that a build setting only those has
    // one layout for all three, as before.
    parameter JPEG_TW     = DEC_TW,
    parameter JPEG_TH     = DEC_TH,
    parameter MPEG2_TW    = DEC_TW,
    parameter MPEG2_TH    = DEC_TH,
    parameter H264_TW     = DEC_TW,
    parameter H264_TH     = DEC_TH,
    parameter JPEG_NSLOT  = 3,
    parameter MPEG2_NSLOT = 5,
    parameter H264_NSLOT  = 6,
    // h264_dec's own, passed through: Constrained Baseline by default.
    parameter H264_MAX_W_MBS  = 80,
    parameter H264_REORDER    = 16,
    parameter H264_EOS_WAIT   = 4096,
    parameter H264_EN_CABAC   = 0,
    parameter H264_EN_B       = 0,
    parameter H264_EN_8X8     = 0,
    parameter H264_EN_WP      = 0,
    parameter H264_EN_SCALING = 0,
    parameter H264_EN_POC1    = 0,
    parameter H264_PPS_IDS    = 1
) (
    input  wire            clk,
    input  wire            rst_n,

    // ---- the registers ----
    input  wire            s_req,
    input  wire            s_we,
    input  wire [11:0]     s_addr,
    input  wire [DW-1:0]   s_wdata,
    input  wire [DW/8-1:0] s_be,
    output reg  [DW-1:0]   s_rdata,
    output reg             s_ready,

    // ---- memory ----
    output wire            m_req,
    output wire            m_we,
    output wire [63:0]     m_addr,
    output wire [63:0]     m_wdata,
    output wire [7:0]      m_be,
    input  wire [63:0]     m_rdata,
    input  wire            m_ready,

    output reg             irq,
    // The display is short of lines (gpu2d_scan's `urgent`): for a SoC
    // arbiter that gives the GPU priority only when the display needs it.
    output wire            urgent,

    // ---- the pixel stream, in the panel's clock ----
    input  wire            pix_clk,
    input  wire            pix_rst_n,
    input  wire            pix_ce,
    output wire            vid_de,
    output wire            vid_hs,
    output wire            vid_vs,
    output wire            vid_sof,
    output wire            vid_sol,
    output wire [15:0]     vid_pixel,
    output wire [7:0]      vid_r,
    output wire [7:0]      vid_g,
    output wire [7:0]      vid_b
);
    localparam QW = AW - 3;
    localparam NS = DW / 32;   // registers an access covers

    // ---- register offsets, in words (README.md, "Registers") ----
    localparam [5:0] R_ID      = 6'h00, R_VERSION = 6'h01, R_CTRL    = 6'h02,
                     R_STATUS  = 6'h03, R_PEND    = 6'h04, R_EN      = 6'h05,
                     R_CBASE   = 6'h06, R_CSIZE   = 6'h07, R_CHEAD   = 6'h08,
                     R_CTAIL   = 6'h09, R_FENCE   = 6'h0A, R_ERRAT   = 6'h0B,
                     R_SCTRL   = 6'h0C, R_SBASE   = 6'h0D, R_SSTRIDE = 6'h0E,
                     R_SWLO    = 6'h0F, R_SWHI    = 6'h10, R_SCUR    = 6'h11,
                     R_FRAMES  = 6'h12, R_UNDER   = 6'h13, R_SIZE    = 6'h14,
                     R_PARAMS  = 6'h15, R_DPARAMS = 6'h16, R_DLAYOUT = 6'h17,
                     R_FBJ     = 6'h18, R_FBM     = 6'h19, R_FBH     = 6'h1A,
                     R_DSTATUS = 6'h1B, R_PSIZE   = 6'h1C, R_PINFO   = 6'h1D,
                     R_PPOC    = 6'h1E, R_DERR    = 6'h1F, R_HELD0   = 6'h20,
                     R_HELD1   = 6'h21, R_LBG     = 6'h22, R_LAYJ    = 6'h23,
                     R_LAYM    = 6'h24, R_LAYH    = 6'h25;
    // The layers' eight registers each: layer n's k-th at word 6'h28 +
    // 8n + k (bytes 0xA0 and 0xC0 on).
    localparam [2:0] L_CTRL = 3'd0, L_BASE = 3'd1, L_STRIDE = 3'd2, L_SIZE = 3'd3,
                     L_X    = 3'd4, L_Y    = 3'd5, L_DX     = 3'd6, L_DY   = 3'd7;
    localparam       LON = (LAYERS != 0);

    // The decoders' layouts, and each one's FRAME_ROWS as frame_addr
    // derives it. DEC_LAYOUT says the largest: the most tiles across and
    // the most down of any decoder built (DEC_TW x DEC_TH if none is), a
    // layout that holds every built decoder's pictures and whose slot is
    // at least each one's, so that a program written before the
    // decoders had layouts of their own sizes every region large enough.
    localparam integer B_J  = (EN_JPEG != 0);
    localparam integer B_M  = (EN_MPEG2 != 0);
    localparam integer B_H  = (EN_H264 != 0);
    localparam integer MW_J = B_J ? JPEG_TW : 0;
    localparam integer MW_M = B_M ? MPEG2_TW : 0;
    localparam integer MW_H = B_H ? H264_TW : 0;
    localparam integer MH_J = B_J ? JPEG_TH : 0;
    localparam integer MH_M = B_M ? MPEG2_TH : 0;
    localparam integer MH_H = B_H ? H264_TH : 0;
    localparam integer MW_JM = (MW_J > MW_M) ? MW_J : MW_M;
    localparam integer MH_JM = (MH_J > MH_M) ? MH_J : MH_M;
    localparam integer MX_TW = !(B_J || B_M || B_H) ? DEC_TW : (MW_JM > MW_H) ? MW_JM : MW_H;
    localparam integer MX_TH = !(B_J || B_M || B_H) ? DEC_TH : (MH_JM > MH_H) ? MH_JM : MH_H;
    localparam integer FR_L = MX_TH * ((MX_TW + 3) / 4)
                            + 2 * ((MX_TH + 1) / 2) * (((MX_TW + 1) / 2 + 3) / 4);
    localparam integer FR_J = JPEG_TH * ((JPEG_TW + 3) / 4)
                            + 2 * ((JPEG_TH + 1) / 2) * (((JPEG_TW + 1) / 2 + 3) / 4);
    localparam integer FR_M = MPEG2_TH * ((MPEG2_TW + 3) / 4)
                            + 2 * ((MPEG2_TH + 1) / 2) * (((MPEG2_TW + 1) / 2 + 3) / 4);
    localparam integer FR_H = H264_TH * ((H264_TW + 3) / 4)
                            + 2 * ((H264_TH + 1) / 2) * (((H264_TW + 1) / 2 + 3) / 4);
    localparam [12:0] FROWS_V = FR_L;
    localparam [6:0]  TW_V    = MX_TW;
    localparam [6:0]  TH_V    = MX_TH;
    localparam [12:0] FRJ_V   = FR_J;
    localparam [12:0] FRM_V   = FR_M;
    localparam [12:0] FRH_V   = FR_H;
    localparam [6:0]  TWJ_V   = JPEG_TW;
    localparam [6:0]  THJ_V   = JPEG_TH;
    localparam [6:0]  TWM_V   = MPEG2_TW;
    localparam [6:0]  THM_V   = MPEG2_TH;
    localparam [6:0]  TWH_V   = H264_TW;
    localparam [6:0]  THH_V   = H264_TH;
    // Each decoder's own word, zero for one not built (as its NSLOT is).
    localparam [31:0] LAYJ_V  = B_J ? {3'd0, FRJ_V, 1'b0, THJ_V, 1'b0, TWJ_V} : 32'd0;
    localparam [31:0] LAYM_V  = B_M ? {3'd0, FRM_V, 1'b0, THM_V, 1'b0, TWM_V} : 32'd0;
    localparam [31:0] LAYH_V  = B_H ? {3'd0, FRH_V, 1'b0, THH_V, 1'b0, TWH_V} : 32'd0;
    localparam [2:0]  DEN     = {EN_H264 != 0, EN_MPEG2 != 0, EN_JPEG != 0};
    localparam [4:0]  NSJ_V   = (EN_JPEG != 0) ? JPEG_NSLOT : 0;
    localparam [4:0]  NSM_V   = (EN_MPEG2 != 0) ? MPEG2_NSLOT : 0;
    localparam [4:0]  NSH_V   = (EN_H264 != 0) ? H264_NSLOT : 0;

    localparam [3:0]  LBA_V = $clog2(LB_PIX);
    localparam [3:0]  SLW_V = $clog2(LINES);
    localparam [15:0] HA_V  = H_ACTIVE;
    localparam [15:0] VA_V  = V_ACTIVE;
    localparam [7:0]  DW_V  = DW;
    localparam [7:0]  AW_V  = AW;

    // ---- the registers ----
    reg           run;
    reg  [6:0]    pend;
    reg  [6:0]    en;
    reg  [AW-1:3] fb_j, fb_m, fb_h;
    reg  [AW-1:3] cbase;
    reg  [15:3]   csize;
    reg  [15:3]   ctail;
    reg           p_en;
    reg           p_commit;
    reg  [AW-1:1] p_base;
    reg  [15:3]   p_stride;
    reg  [AW-1:3] p_wlo;
    reg  [AW-1:3] p_whi;
    reg  [15:0]   frames;
    reg  [15:0]   unders;
    // The layer mode's pending configuration; each per-layer bus is
    // layer 1's above layer 0's.
    reg           p_lay;
    reg  [15:0]   p_bg;
    reg  [1:0]    p_len, p_lbil;
    reg  [15:0]   p_lalpha;
    reg  [2*QW-1:0] p_lbase;
    reg  [25:0]   p_lstride;
    reg  [29:0]   p_lw, p_lh;
    reg  [63:0]   p_lx, p_ly;
    reg  [33:0]   p_ldx, p_ldy;

    // ---- the blocks' outputs ----
    wire          e_rst_busy, e_rst_done, e_busy, e_halted, e_waiting;
    wire [2:0]    e_err;
    wire [15:3]   e_errat, e_head;
    wire [31:0]   e_fence;
    wire          e_fence_hit, e_err_hit, e_flip;
    wire [AW-1:1] e_flip_base;
    wire          sc_taken, sc_vsync, sc_late, sc_en, sc_lay;
    wire [AW-1:1] sc_base;

    // The address registers as 32-bit words, their unkept bits zero.
    reg  [31:0]   v_cbase, v_sbase, v_swlo, v_swhi, v_scur, v_fbj, v_fbm, v_fbh;
    always @* begin
        v_cbase = 32'd0;
        v_sbase = 32'd0;
        v_swlo  = 32'd0;
        v_swhi  = 32'd0;
        v_scur  = 32'd0;
        v_fbj   = 32'd0;
        v_fbm   = 32'd0;
        v_fbh   = 32'd0;
        v_cbase[AW-1:3] = cbase;
        v_sbase[AW-1:1] = p_base;
        v_swlo[AW-1:3]  = p_wlo;
        v_swhi[AW-1:3]  = p_whi;
        v_scur[AW-1:1]  = sc_base;
        v_fbj[AW-1:3]   = fb_j;
        v_fbm[AW-1:3]   = fb_m;
        v_fbh[AW-1:3]   = fb_h;
    end

    // ---- the decoders' outputs (zero where one is not built) ----
    wire [2:0]    d_go, d_pop, d_rel, d_fetching, d_vis, d_done, d_refused, d_rstb, d_err;
    wire [AW-1:0] d_go_addr;
    wire [31:0]   d_go_len;
    wire          d_go_last;
    wire [1:0]    d_go_scale;
    wire [3:0]    d_rel_slot;
    wire [1:0]    q_dec;
    wire [3:0]    q_slot;
    wire [31:0] ds_status;
    wire [15:0] ds_vslot;
    wire [127:0] ds_vpoc;
    wire [47:0] ds_vw;
    wire [47:0] ds_vh;
    wire [7:0] ds_vfmt;
    wire [27:0] ds_vx0;
    wire [27:0] ds_vy0;
    wire [3:0] ds_qheld;
    wire [47:0] ds_qw;
    wire [47:0] ds_qh;
    wire [7:0] ds_qfmt;
    wire [27:0] ds_qx0;
    wire [27:0] ds_qy0;
    wire [63:0] ds_held;
    wire [3:0] ds_curv;
    wire [15:0] ds_curs;
    wire [4*QW-1:0] ds_fb;
    assign ds_fb[(0)*QW +: QW] = fb_j;
    assign ds_fb[(1)*QW +: QW] = fb_m;
    assign ds_fb[(2)*QW +: QW] = fb_h;
    assign ds_fb[(3)*QW +: QW] = {(AW-3){1'b0}};

    // What the last DEC_WAIT found, and the refusal halted on.
    wire          pic_valid, pic_ended, pic_hit;
    wire [1:0]    pic_dec, pic_fmt;
    wire [3:0]    pic_slot;
    wire [11:0]   pic_w, pic_h;
    wire [6:0]    pic_x0, pic_y0;
    wire [31:0]   pic_poc;
    wire [7:0]    derr_status;
    wire [1:0]    derr_dec;

    // CTRL[1] reads 1 until the engine and every decoder are out of reset.
    wire          rst_busy = e_rst_busy || (|d_rstb);

    // A layer register's value: layer n, register k.
    function [31:0] lrd;
        input       n;
        input [2:0] k;
        reg   [31:0] b;
        begin
            b = 32'd0;
            b[AW-1:3] = p_lbase[n*QW +: QW];
            case (k)
            L_CTRL:   lrd = {16'd0, p_lalpha[n*8 +: 8], 6'd0, p_lbil[n], p_len[n]};
            L_BASE:   lrd = b;
            L_STRIDE: lrd = {16'd0, p_lstride[n*13 +: 13], 3'd0};
            L_SIZE:   lrd = {1'b0, p_lh[n*15 +: 15], 1'b0, p_lw[n*15 +: 15]};
            L_X:      lrd = p_lx[n*32 +: 32];
            L_Y:      lrd = p_ly[n*32 +: 32];
            L_DX:     lrd = {15'd0, p_ldx[n*17 +: 17]};
            default:  lrd = {15'd0, p_ldy[n*17 +: 17]};
            endcase
        end
    endfunction

    // ---- a register's value, by word offset ----
    function [31:0] rd32;
        input [9:0] w;
        begin
            rd32 = 32'd0;
            if (w[9:6] == 4'd0) begin
                case (w[5:0])
                R_ID:      rd32 = 32'h4750_3244;
                R_VERSION: rd32 = 32'h0000_0005;
                R_CTRL:    rd32 = {30'd0, rst_busy, run};
                R_STATUS:  rd32 = {21'd0, e_err, 2'd0, sc_lay, sc_en, p_commit,
                                   e_waiting, e_halted, e_busy};
                R_PEND:    rd32 = {25'd0, pend};
                R_EN:      rd32 = {25'd0, en};
                R_CBASE:   rd32 = v_cbase;
                R_CSIZE:   rd32 = {16'd0, csize, 3'd0};
                R_CHEAD:   rd32 = {16'd0, e_head, 3'd0};
                R_CTAIL:   rd32 = {16'd0, ctail, 3'd0};
                R_FENCE:   rd32 = e_fence;
                R_ERRAT:   rd32 = {16'd0, e_errat, 3'd0};
                R_SCTRL:   rd32 = {29'd0, p_lay, p_commit, p_en};
                R_SBASE:   rd32 = v_sbase;
                R_SSTRIDE: rd32 = {16'd0, p_stride, 3'd0};
                R_SWLO:    rd32 = v_swlo;
                R_SWHI:    rd32 = v_swhi;
                R_SCUR:    rd32 = v_scur;
                R_FRAMES:  rd32 = {16'd0, frames};
                R_UNDER:   rd32 = {16'd0, unders};
                R_SIZE:    rd32 = {VA_V, HA_V};
                R_PARAMS:  rd32 = {8'd0, DW_V, SLW_V, LBA_V, AW_V};
                R_DPARAMS: rd32 = {3'd0, NSH_V, 3'd0, NSM_V, 3'd0, NSJ_V, 5'd0, DEN};
                R_DLAYOUT: rd32 = {3'd0, FROWS_V, 1'b0, TH_V, 1'b0, TW_V};
                R_FBJ:     rd32 = v_fbj;
                R_FBM:     rd32 = v_fbm;
                R_FBH:     rd32 = v_fbh;
                R_DSTATUS: rd32 = {1'b0, d_done, 1'b0, d_fetching,
                                   ds_status[(2)*8 +: 8], ds_status[(1)*8 +: 8], ds_status[(0)*8 +: 8]};
                R_PSIZE:   rd32 = {4'd0, pic_h, 4'd0, pic_w};
                R_PINFO:   rd32 = {1'b0, pic_y0, 1'b0, pic_x0, 6'd0, pic_ended, pic_valid,
                                   pic_dec, pic_fmt, pic_slot};
                R_PPOC:    rd32 = pic_poc;
                R_DERR:    rd32 = {22'd0, derr_dec, derr_status};
                R_HELD0:   rd32 = {ds_held[(1)*16 +: 16], ds_held[(0)*16 +: 16]};
                R_HELD1:   rd32 = {16'd0, ds_held[(2)*16 +: 16]};
                R_LBG:     rd32 = {16'd0, p_bg};
                R_LAYJ:    rd32 = LAYJ_V;
                R_LAYM:    rd32 = LAYM_V;
                R_LAYH:    rd32 = LAYH_V;
                default:   rd32 = (w[5:3] == 3'd5 || w[5:3] == 3'd6) ? lrd(w[4], w[2:0]) : 32'd0;
                endcase
            end
        end
    endfunction

    // The bytes `be` selects of `d`, the rest of `old`.
    function [31:0] merge;
        input [31:0] old;
        input [31:0] d;
        input [3:0]  be;
        begin
            merge = {be[3] ? d[31:24] : old[31:24], be[2] ? d[23:16] : old[23:16],
                     be[1] ? d[15:8]  : old[15:8],  be[0] ? d[7:0]   : old[7:0]};
        end
    endfunction

    // The word offset of register slot j of this access.
    function [9:0] slot;
        input integer j;
        begin
            if (NS == 2)
                slot = {s_addr[11:3], j[0]};
            else
                slot = s_addr[11:2];
        end
    endfunction

    wire access = s_req && !s_ready;
    reg  srst;

    integer j;
    reg [9:0]  wi;
    reg [31:0] wd;
    reg [3:0]  wb;
    reg [31:0] mg;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            s_ready  <= 1'b0;
            s_rdata  <= {DW{1'b0}};
            run      <= 1'b0;
            pend     <= 7'd0;
            en       <= 7'd0;
            fb_j     <= {QW{1'b0}};
            fb_m     <= {QW{1'b0}};
            fb_h     <= {QW{1'b0}};
            cbase    <= {QW{1'b0}};
            csize    <= 13'd0;
            ctail    <= 13'd0;
            p_en     <= 1'b0;
            p_commit <= 1'b0;
            p_base   <= {(AW-1){1'b0}};
            p_stride <= 13'd0;
            p_wlo    <= {QW{1'b0}};
            p_whi    <= {QW{1'b0}};
            frames   <= 16'd0;
            unders   <= 16'd0;
            srst     <= 1'b0;
            p_lay    <= 1'b0;
            p_bg     <= 16'd0;
            p_len    <= 2'd0;
            p_lbil   <= 2'd0;
            p_lalpha <= 16'd0;
            p_lbase  <= {(2*QW){1'b0}};
            p_lstride <= 26'd0;
            p_lw     <= 30'd0;
            p_lh     <= 30'd0;
            p_lx     <= 64'd0;
            p_ly     <= 64'd0;
            p_ldx    <= 34'd0;
            p_ldy    <= 34'd0;
            irq      <= 1'b0;
        end else begin
            s_ready <= access;
            srst    <= 1'b0;
            if (access && !s_we)
                for (j = 0; j < NS; j = j + 1)
                    s_rdata[32*j +: 32] <= rd32(slot(j));

            // Events, which a write of ones clears unless they recur.
            if (sc_taken)
                p_commit <= 1'b0;
            if (sc_vsync)
                frames <= frames + 1'b1;
            if (sc_late && unders != 16'hFFFF)
                unders <= unders + 1'b1;
            if (e_rst_done)
                ctail <= 13'd0;
            if (e_flip) begin
                p_base   <= e_flip_base;
                p_commit <= 1'b1;
            end

            if (access && s_we) begin
                for (j = 0; j < NS; j = j + 1) begin
                    wi = slot(j);
                    wd = s_wdata[32*j +: 32];
                    wb = s_be[4*j +: 4];
                    if (wi[9:6] == 4'd0) begin
                        case (wi[5:0])
                        R_CTRL: begin
                            if (wb[0]) begin
                                run  <= wd[0];
                                srst <= wd[1];
                            end
                        end
                        R_PEND: begin
                            mg = merge(32'd0, wd, wb);
                            pend <= pend & ~mg[6:0];
                        end
                        R_EN: begin
                            mg = merge({25'd0, en}, wd, wb);
                            en <= mg[6:0];
                        end
                        R_FBJ: begin
                            mg = merge(v_fbj, wd, wb);
                            fb_j <= mg[AW-1:3];
                        end
                        R_FBM: begin
                            mg = merge(v_fbm, wd, wb);
                            fb_m <= mg[AW-1:3];
                        end
                        R_FBH: begin
                            mg = merge(v_fbh, wd, wb);
                            fb_h <= mg[AW-1:3];
                        end
                        R_CBASE: begin
                            mg = merge(v_cbase, wd, wb);
                            cbase <= mg[AW-1:3];
                        end
                        R_CSIZE: begin
                            mg = merge({16'd0, csize, 3'd0}, wd, wb);
                            csize <= mg[15:3];
                        end
                        R_CTAIL: begin
                            mg = merge({16'd0, ctail, 3'd0}, wd, wb);
                            ctail <= mg[15:3];
                        end
                        R_SCTRL: begin
                            if (wb[0]) begin
                                p_en  <= wd[0];
                                p_lay <= wd[2] && LON;
                                if (wd[1])
                                    p_commit <= 1'b1;
                            end
                        end
                        R_SBASE: begin
                            if (!e_flip) begin
                                mg = merge(v_sbase, wd, wb);
                                p_base <= mg[AW-1:1];
                            end
                        end
                        R_SSTRIDE: begin
                            mg = merge({16'd0, p_stride, 3'd0}, wd, wb);
                            p_stride <= mg[15:3];
                        end
                        R_SWLO: begin
                            mg = merge(v_swlo, wd, wb);
                            p_wlo <= mg[AW-1:3];
                        end
                        R_SWHI: begin
                            mg = merge(v_swhi, wd, wb);
                            p_whi <= mg[AW-1:3];
                        end
                        R_LBG: begin
                            mg = merge({16'd0, p_bg}, wd, wb);
                            if (LON) p_bg <= mg[15:0];
                        end
                        default: begin
                            if (LON && (wi[5:3] == 3'd5 || wi[5:3] == 3'd6)) begin
                                mg = merge(lrd(wi[4], wi[2:0]), wd, wb);
                                case (wi[2:0])
                                L_CTRL: begin
                                    p_len[wi[4]]  <= mg[0];
                                    p_lbil[wi[4]] <= mg[1];
                                    p_lalpha[wi[4]*8 +: 8] <= mg[15:8];
                                end
                                L_BASE:   p_lbase[wi[4]*QW +: QW]   <= mg[AW-1:3];
                                L_STRIDE: p_lstride[wi[4]*13 +: 13] <= mg[15:3];
                                L_SIZE: begin
                                    p_lw[wi[4]*15 +: 15] <= mg[14:0];
                                    p_lh[wi[4]*15 +: 15] <= mg[30:16];
                                end
                                L_X:      p_lx[wi[4]*32 +: 32]  <= mg;
                                L_Y:      p_ly[wi[4]*32 +: 32]  <= mg;
                                L_DX:     p_ldx[wi[4]*17 +: 17] <= mg[16:0];
                                default:  p_ldy[wi[4]*17 +: 17] <= mg[16:0];
                                endcase
                            end
                        end
                        endcase
                    end
                end
            end

            // Raised after the writes, so an event in the clock of a
            // write of ones stays pending.
            if (e_fence_hit) pend[0] <= 1'b1;
            if (sc_vsync)    pend[1] <= 1'b1;
            if (sc_taken)    pend[2] <= 1'b1;
            if (e_err_hit)   pend[3] <= 1'b1;
            if (sc_late)     pend[4] <= 1'b1;
            if (pic_hit)     pend[5] <= 1'b1;
            if (|d_err)      pend[6] <= 1'b1;

            irq <= |(pend & en);
        end
    end

    // =================================================================
    // The blocks
    // =================================================================
    wire          sc_req;
    wire [AW-1:3] sc_addr;
    wire          e_req, e_we;
    wire [AW-1:3] e_addr;
    wire [63:0]   e_wdata;
    wire [7:0]    e_be;
    wire [4:0]    c_ready;
    wire [63:0]   c_rdata;
    wire [QW-1:0] mq;
    // The decoders' client ports: clients 1 to 3 of the arbiter.
    wire [2:0]    dc_req, dc_we;
    wire [3*QW-1:0] dc_addr;
    wire [3*64-1:0] dc_wdata;
    wire [3*8-1:0]  dc_be;


    genvar gd;
    generate
        for (gd = 0; gd < 3; gd = gd + 1) begin : g_dec
            localparam integer ON = (gd == 0) ? EN_JPEG : (gd == 1) ? EN_MPEG2 : EN_H264;
            localparam integer NS = (gd == 0) ? JPEG_NSLOT : (gd == 1) ? MPEG2_NSLOT : H264_NSLOT;
            localparam integer LTW = (gd == 0) ? JPEG_TW : (gd == 1) ? MPEG2_TW : H264_TW;
            localparam integer LTH = (gd == 0) ? JPEG_TH : (gd == 1) ? MPEG2_TH : H264_TH;
            if (ON != 0) begin : on
                gpu2d_dec #(
                    .KIND (gd), .AW (AW), .TW (LTW), .TH (LTH), .NSLOT (NS),
                    .MAX_W_MBS (H264_MAX_W_MBS), .REORDER (H264_REORDER),
                    .EOS_WAIT (H264_EOS_WAIT), .EN_CABAC (H264_EN_CABAC),
                    .EN_B (H264_EN_B), .EN_8X8 (H264_EN_8X8), .EN_WP (H264_EN_WP),
                    .EN_SCALING (H264_EN_SCALING), .EN_POC1 (H264_EN_POC1),
                    .PPS_IDS (H264_PPS_IDS)
                ) u_dec (
                    .clk (clk), .rst_n (rst_n),
                    .srst (srst), .rst_busy (d_rstb[gd]),
                    .go (d_go[gd]), .go_addr (d_go_addr), .go_len (d_go_len),
                    .go_last (d_go_last), .go_scale (d_go_scale), .fetching (d_fetching[gd]),
                    .fbase (ds_fb[(gd)*QW +: QW]),
                    .vis (d_vis[gd]), .v_slot (ds_vslot[(gd)*4 +: 4]), .v_poc (ds_vpoc[(gd)*32 +: 32]),
                    .v_w (ds_vw[(gd)*12 +: 12]), .v_h (ds_vh[(gd)*12 +: 12]), .v_fmt (ds_vfmt[(gd)*2 +: 2]),
                    .v_x0 (ds_vx0[(gd)*7 +: 7]), .v_y0 (ds_vy0[(gd)*7 +: 7]), .pop (d_pop[gd]),
                    .rel (d_rel[gd]), .rel_slot (d_rel_slot), .q_slot (q_slot),
                    .q_held (ds_qheld[(gd)*1 +: 1]), .q_w (ds_qw[(gd)*12 +: 12]), .q_h (ds_qh[(gd)*12 +: 12]),
                    .q_fmt (ds_qfmt[(gd)*2 +: 2]), .q_x0 (ds_qx0[(gd)*7 +: 7]), .q_y0 (ds_qy0[(gd)*7 +: 7]),
                    .held (ds_held[(gd)*16 +: 16]), .cur_v (ds_curv[(gd)*1 +: 1]), .cur_slot (ds_curs[(gd)*4 +: 4]),
                    .done (d_done[gd]), .status (ds_status[(gd)*8 +: 8]),
                    .refused (d_refused[gd]), .err_rise (d_err[gd]),
                    .c_req (dc_req[gd]), .c_we (dc_we[gd]),
                    .c_addr (dc_addr[gd*QW +: QW]), .c_wdata (dc_wdata[gd*64 +: 64]),
                    .c_be (dc_be[gd*8 +: 8]), .c_ready (c_ready[gd+1]), .c_rdata (c_rdata)
                );
            end else begin : off
                assign d_rstb[gd] = 1'b0;
                assign d_fetching[gd] = 1'b0;
                assign d_vis[gd] = 1'b0;
                assign d_done[gd] = 1'b0;
                assign d_refused[gd] = 1'b0;
                assign d_err[gd] = 1'b0;
                assign ds_status[(gd)*8 +: 8] = 8'd0;
                assign ds_vslot[(gd)*4 +: 4] = 4'd0;
                assign ds_vpoc[(gd)*32 +: 32] = 32'd0;
                assign ds_vw[(gd)*12 +: 12] = 12'd0;
                assign ds_vh[(gd)*12 +: 12] = 12'd0;
                assign ds_vfmt[(gd)*2 +: 2] = 2'd0;
                assign ds_vx0[(gd)*7 +: 7] = 7'd0;
                assign ds_vy0[(gd)*7 +: 7] = 7'd0;
                assign ds_qheld[(gd)*1 +: 1] = 1'b0;
                assign ds_qw[(gd)*12 +: 12] = 12'd0;
                assign ds_qh[(gd)*12 +: 12] = 12'd0;
                assign ds_qfmt[(gd)*2 +: 2] = 2'd0;
                assign ds_qx0[(gd)*7 +: 7] = 7'd0;
                assign ds_qy0[(gd)*7 +: 7] = 7'd0;
                assign ds_held[(gd)*16 +: 16] = 16'd0;
                assign ds_curv[(gd)*1 +: 1] = 1'b0;
                assign ds_curs[(gd)*4 +: 4] = 4'd0;
                assign dc_req[gd] = 1'b0;
                assign dc_we[gd] = 1'b0;
                assign dc_addr[gd*QW +: QW] = {QW{1'b0}};
                assign dc_wdata[gd*64 +: 64] = 64'd0;
                assign dc_be[gd*8 +: 8] = 8'd0;
            end
        end
    endgenerate
    // The fourth decoder number names none.
    assign ds_status[(3)*8 +: 8] = 8'd0;
    assign ds_vslot[(3)*4 +: 4] = 4'd0;
    assign ds_vpoc[(3)*32 +: 32] = 32'd0;
    assign ds_vw[(3)*12 +: 12] = 12'd0;
    assign ds_vh[(3)*12 +: 12] = 12'd0;
    assign ds_vfmt[(3)*2 +: 2] = 2'd0;
    assign ds_vx0[(3)*7 +: 7] = 7'd0;
    assign ds_vy0[(3)*7 +: 7] = 7'd0;
    assign ds_qheld[(3)*1 +: 1] = 1'b0;
    assign ds_qw[(3)*12 +: 12] = 12'd0;
    assign ds_qh[(3)*12 +: 12] = 12'd0;
    assign ds_qfmt[(3)*2 +: 2] = 2'd0;
    assign ds_qx0[(3)*7 +: 7] = 7'd0;
    assign ds_qy0[(3)*7 +: 7] = 7'd0;
    assign ds_held[(3)*16 +: 16] = 16'd0;
    assign ds_curv[(3)*1 +: 1] = 1'b0;
    assign ds_curs[(3)*4 +: 4] = 4'd0;

    gpu2d_scan #(
        .AW (AW),
        .H_ACTIVE (H_ACTIVE), .H_FP (H_FP), .H_SYNC (H_SYNC), .H_BP (H_BP),
        .V_ACTIVE (V_ACTIVE), .V_FP (V_FP), .V_SYNC (V_SYNC), .V_BP (V_BP),
        .HS_POL (HS_POL), .VS_POL (VS_POL), .LINES (LINES), .BORDER (BORDER),
        .LAYERS (LAYERS)
    ) u_scan (
        .clk (clk), .rst_n (rst_n),
        .p_en (p_en), .p_base (p_base), .p_stride (p_stride),
        .p_wlo (p_wlo), .p_whi (p_whi), .p_commit (p_commit),
        .p_lay (p_lay), .p_bg (p_bg), .p_len (p_len), .p_lbil (p_lbil),
        .p_lalpha (p_lalpha), .p_lbase (p_lbase), .p_lstride (p_lstride),
        .p_lw (p_lw), .p_lh (p_lh), .p_lx (p_lx), .p_ly (p_ly),
        .p_ldx (p_ldx), .p_ldy (p_ldy),
        .taken (sc_taken), .vsync (sc_vsync), .late (sc_late),
        .a_en (sc_en), .a_base (sc_base), .a_lay (sc_lay), .urgent (urgent),
        .s_req (sc_req), .s_addr (sc_addr), .s_ready (c_ready[0]), .s_rdata (c_rdata),
        .pix_clk (pix_clk), .pix_rst_n (pix_rst_n), .pix_ce (pix_ce),
        .vid_de (vid_de), .vid_hs (vid_hs), .vid_vs (vid_vs),
        .vid_sof (vid_sof), .vid_sol (vid_sol), .vid_pixel (vid_pixel)
    );

    gpu2d_engine #(
        .AW (AW), .LB_PIX (LB_PIX),
        .JPEG_TW (JPEG_TW), .JPEG_TH (JPEG_TH), .MPEG2_TW (MPEG2_TW),
        .MPEG2_TH (MPEG2_TH), .H264_TW (H264_TW), .H264_TH (H264_TH),
        .DEC_ON (B_J + 2 * B_M + 4 * B_H),
        .YUV (DEN != 3'd0)
    ) u_engine (
        .clk (clk), .rst_n (rst_n),
        .srst (srst), .rst_busy (e_rst_busy), .rst_done (e_rst_done),
        .run (run), .cmd_base (cbase), .cmd_size (csize), .cmd_tail (ctail),
        .cmd_head (e_head),
        .busy (e_busy), .halted (e_halted), .waiting (e_waiting),
        .err_code (e_err), .err_at (e_errat), .fence (e_fence),
        .fence_hit (e_fence_hit), .err_hit (e_err_hit),
        .flip_req (e_flip), .flip_base (e_flip_base),
        .vsync (sc_vsync), .taken (sc_taken),
        .e_req (e_req), .e_we (e_we), .e_addr (e_addr), .e_wdata (e_wdata),
        .e_be (e_be), .e_ready (c_ready[4]), .e_rdata (c_rdata),
        .dec_en (DEN),
        .d_go (d_go), .d_go_addr (d_go_addr), .d_go_len (d_go_len), .d_go_last (d_go_last),
        .d_go_scale (d_go_scale),
        .d_pop (d_pop), .d_rel (d_rel), .d_rel_slot (d_rel_slot),
        .d_fetching (d_fetching), .d_vis (d_vis), .d_done (d_done),
        .d_refused (d_refused), .d_rstb (d_rstb),
        .q_dec (q_dec), .q_slot (q_slot),
        .q_status (ds_status[(q_dec)*8 +: 8]), .q_fbase (ds_fb[(q_dec)*QW +: QW]),
        .v_slot (ds_vslot[(q_dec)*4 +: 4]), .v_poc (ds_vpoc[(q_dec)*32 +: 32]),
        .v_w (ds_vw[(q_dec)*12 +: 12]), .v_h (ds_vh[(q_dec)*12 +: 12]), .v_fmt (ds_vfmt[(q_dec)*2 +: 2]),
        .v_x0 (ds_vx0[(q_dec)*7 +: 7]), .v_y0 (ds_vy0[(q_dec)*7 +: 7]),
        .q_held (ds_qheld[(q_dec)*1 +: 1]), .q_w (ds_qw[(q_dec)*12 +: 12]), .q_h (ds_qh[(q_dec)*12 +: 12]),
        .q_fmt (ds_qfmt[(q_dec)*2 +: 2]), .q_x0 (ds_qx0[(q_dec)*7 +: 7]), .q_y0 (ds_qy0[(q_dec)*7 +: 7]),
        .q_cur_v (ds_curv[(q_dec)*1 +: 1]), .q_cur_slot (ds_curs[(q_dec)*4 +: 4]),
        .pic_valid (pic_valid), .pic_ended (pic_ended), .pic_dec (pic_dec),
        .pic_slot (pic_slot), .pic_fmt (pic_fmt), .pic_w (pic_w), .pic_h (pic_h),
        .pic_x0 (pic_x0), .pic_y0 (pic_y0), .pic_poc (pic_poc), .pic_hit (pic_hit),
        .derr_status (derr_status), .derr_dec (derr_dec)
    );

    // Client 0 the display, 1 to 3 the decoders, 4 the engine.
    gpu2d_arb #(.NC (5), .QW (QW)) u_arb (
        .clk (clk), .rst_n (rst_n),
        .c_req   ({e_req, dc_req, sc_req}),
        .c_we    ({e_we, dc_we, 1'b0}),
        .c_addr  ({e_addr, dc_addr, sc_addr}),
        .c_wdata ({e_wdata, dc_wdata, 64'd0}),
        .c_be    ({e_be, dc_be, 8'hFF}),
        .c_ready (c_ready),
        .c_rdata (c_rdata),
        .m_req (m_req), .m_we (m_we), .m_addr (mq),
        .m_wdata (m_wdata), .m_be (m_be),
        .m_rdata (m_rdata), .m_ready (m_ready)
    );

    assign m_addr = {{(64-AW){1'b0}}, mq, 3'b000};
    assign vid_r  = {vid_pixel[15:11], vid_pixel[15:13]};
    assign vid_g  = {vid_pixel[10:5],  vid_pixel[10:9]};
    assign vid_b  = {vid_pixel[4:0],   vid_pixel[4:2]};
endmodule
