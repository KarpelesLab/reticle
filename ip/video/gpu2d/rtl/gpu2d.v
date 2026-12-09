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
//   Inside: `gpu2d_scan` (the display), `gpu2d_engine` (command fetch and
//   the drawing datapath) and `gpu2d_arb`, which puts the two onto the
//   master port.
//
// What it does not do
//   No video decoding yet: the arbiter and the command set leave room
//   for it (README.md, "Plugging in the decoders"). No bus errors: the
//   bus has none.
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
    parameter BORDER   = 0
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
                     R_PARAMS  = 6'h15;

    localparam [3:0]  LBA_V = $clog2(LB_PIX);
    localparam [3:0]  SLW_V = $clog2(LINES);
    localparam [15:0] HA_V  = H_ACTIVE;
    localparam [15:0] VA_V  = V_ACTIVE;
    localparam [7:0]  DW_V  = DW;
    localparam [7:0]  AW_V  = AW;

    // ---- the registers ----
    reg           run;
    reg  [4:0]    pend;
    reg  [4:0]    en;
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

    // ---- the blocks' outputs ----
    wire          e_rst_busy, e_rst_done, e_busy, e_halted, e_waiting;
    wire [1:0]    e_err;
    wire [15:3]   e_errat, e_head;
    wire [31:0]   e_fence;
    wire          e_fence_hit, e_err_hit, e_flip;
    wire [AW-1:1] e_flip_base;
    wire          sc_taken, sc_vsync, sc_late, sc_en;
    wire [AW-1:1] sc_base;

    // The address registers as 32-bit words, their unkept bits zero.
    reg  [31:0]   v_cbase, v_sbase, v_swlo, v_swhi, v_scur;
    always @* begin
        v_cbase = 32'd0;
        v_sbase = 32'd0;
        v_swlo  = 32'd0;
        v_swhi  = 32'd0;
        v_scur  = 32'd0;
        v_cbase[AW-1:3] = cbase;
        v_sbase[AW-1:1] = p_base;
        v_swlo[AW-1:3]  = p_wlo;
        v_swhi[AW-1:3]  = p_whi;
        v_scur[AW-1:1]  = sc_base;
    end

    // ---- a register's value, by word offset ----
    function [31:0] rd32;
        input [9:0] w;
        begin
            rd32 = 32'd0;
            if (w[9:6] == 4'd0) begin
                case (w[5:0])
                R_ID:      rd32 = 32'h4750_3244;
                R_VERSION: rd32 = 32'h0000_0001;
                R_CTRL:    rd32 = {30'd0, e_rst_busy, run};
                R_STATUS:  rd32 = {20'd0, 2'd0, e_err, 3'd0, sc_en, p_commit,
                                   e_waiting, e_halted, e_busy};
                R_PEND:    rd32 = {27'd0, pend};
                R_EN:      rd32 = {27'd0, en};
                R_CBASE:   rd32 = v_cbase;
                R_CSIZE:   rd32 = {16'd0, csize, 3'd0};
                R_CHEAD:   rd32 = {16'd0, e_head, 3'd0};
                R_CTAIL:   rd32 = {16'd0, ctail, 3'd0};
                R_FENCE:   rd32 = e_fence;
                R_ERRAT:   rd32 = {16'd0, e_errat, 3'd0};
                R_SCTRL:   rd32 = {30'd0, p_commit, p_en};
                R_SBASE:   rd32 = v_sbase;
                R_SSTRIDE: rd32 = {16'd0, p_stride, 3'd0};
                R_SWLO:    rd32 = v_swlo;
                R_SWHI:    rd32 = v_swhi;
                R_SCUR:    rd32 = v_scur;
                R_FRAMES:  rd32 = {16'd0, frames};
                R_UNDER:   rd32 = {16'd0, unders};
                R_SIZE:    rd32 = {VA_V, HA_V};
                R_PARAMS:  rd32 = {8'd0, DW_V, SLW_V, LBA_V, AW_V};
                default:   rd32 = 32'd0;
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
            pend     <= 5'd0;
            en       <= 5'd0;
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
                            pend <= pend & ~mg[4:0];
                        end
                        R_EN: begin
                            mg = merge({27'd0, en}, wd, wb);
                            en <= mg[4:0];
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
                                p_en <= wd[0];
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
                        default: ;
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
    wire [1:0]    c_ready;
    wire [63:0]   c_rdata;
    wire [QW-1:0] mq;

    gpu2d_scan #(
        .AW (AW),
        .H_ACTIVE (H_ACTIVE), .H_FP (H_FP), .H_SYNC (H_SYNC), .H_BP (H_BP),
        .V_ACTIVE (V_ACTIVE), .V_FP (V_FP), .V_SYNC (V_SYNC), .V_BP (V_BP),
        .HS_POL (HS_POL), .VS_POL (VS_POL), .LINES (LINES), .BORDER (BORDER)
    ) u_scan (
        .clk (clk), .rst_n (rst_n),
        .p_en (p_en), .p_base (p_base), .p_stride (p_stride),
        .p_wlo (p_wlo), .p_whi (p_whi), .p_commit (p_commit),
        .taken (sc_taken), .vsync (sc_vsync), .late (sc_late),
        .a_en (sc_en), .a_base (sc_base),
        .s_req (sc_req), .s_addr (sc_addr), .s_ready (c_ready[0]), .s_rdata (c_rdata),
        .pix_clk (pix_clk), .pix_rst_n (pix_rst_n), .pix_ce (pix_ce),
        .vid_de (vid_de), .vid_hs (vid_hs), .vid_vs (vid_vs),
        .vid_sof (vid_sof), .vid_sol (vid_sol), .vid_pixel (vid_pixel)
    );

    gpu2d_engine #(.AW (AW), .LB_PIX (LB_PIX)) u_engine (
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
        .e_be (e_be), .e_ready (c_ready[1]), .e_rdata (c_rdata)
    );

    gpu2d_arb #(.NC (2), .QW (QW)) u_arb (
        .clk (clk), .rst_n (rst_n),
        .c_req   ({e_req, sc_req}),
        .c_we    ({e_we, 1'b0}),
        .c_addr  ({e_addr, sc_addr}),
        .c_wdata ({e_wdata, 64'd0}),
        .c_be    ({e_be, 8'hFF}),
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
