// gpu2d_engine — the GPU's command processor and blitter.
//
// What it does
//   Fetches commands from a ring in memory (`cmd_base`, `cmd_size`,
//   between its own `cmd_head` and the program's `cmd_tail`), one
//   doubleword a request, and carries each out before fetching the next.
//   README.md, "Commands", is the specification of every command and
//   every bit of one; "The arithmetic" defines the scaling exactly. In
//   brief: SET_DST and SET_SRC describe surfaces {base, stride, width,
//   height}; FILL writes one colour into a rectangle; COPY copies a
//   rectangle, as if the whole source were read before anything is
//   written, optionally leaving the destination alone where the source
//   is a key colour; SCALE resamples a rectangle into another of any
//   size, nearest or bilinear; FLIP hands the display a new base, at its
//   next vertical blanking, and may wait for it; WAIT_VSYNC waits for
//   one; FENCE records a number and raises an interrupt once every write
//   before it has been answered.
//
//   One datapath does the three drawing commands. A destination line is
//   a "run" of pixels through a five-stage pipeline: a generator steps a
//   16.16 source position, two row buffers in block RAM give the four
//   neighbours of that position in one clock (each row buffer is two
//   banks, even and odd pixels, so that a pixel and its right-hand
//   neighbour are always in different banks), a horizontal and a
//   vertical weighting stage interpolate, and a packer gathers pixels
//   into doublewords with a byte lane enable for each. FILL replaces the
//   four neighbours with its colour; COPY is the nearest-neighbour
//   resampling with a step of exactly one; SCALE is either.
//
//   COPY reads a source line, or a segment of LB_PIX - 4 pixels of one,
//   into a row buffer whole before writing any of it, and goes through
//   the rectangle backwards — last line first, last segment first —
//   when the destination's first pixel is at a higher address than the
//   source's. Between them those make an overlapping copy right in all
//   directions for two rectangles of one surface (README.md, "COPY").
//
//   SCALE keeps two source rows, tagged with their row number, in the
//   two row buffers by the row's parity, so that consecutive destination
//   rows that need the same source rows read them once.
//
//   The decoders (README.md, "The decoders"): DEC_START hands a decoder
//   a chunk of bitstream, DEC_WAIT waits for its next picture (or the
//   stream's end, or a refusal) and takes it, DEC_RELEASE gives a slot
//   back. YUV_BLIT is SCALE with another row loader: a source row is
//   read from the decoder's tiled frame (`frame_addr`'s layout), a
//   doubleword of luma and, as the format needs, one of Cb and one of
//   Cr, and each pixel goes through `gpu2d_ycc` into RGB565 before it is
//   written into the row buffer. From the row buffers on, it is SCALE.
//
//   SCALE and YUV_BLIT with FX (w0[33]) take two more words: the first
//   sample's origin and the steps, 16.16, instead of the steps the
//   divider makes and an origin of 0 (README.md, "Sub-pixel scaling");
//   every sample is then clamped to the source rectangle, which without
//   FX changes nothing. DEC_START's w0[14:13] is JPEG's scale, handed to
//   the decoder with the chunk.
//
// What it does not do
//   One request at a time on its port, as the port is. A source row of
//   a SCALE must fit a row buffer: at most LB_PIX - 3 pixels (LB_PIX - 7
//   for YUV_BLIT), else the command fails. A row load and the run that
//   reads it do not overlap.
module gpu2d_engine #(
    parameter AW     = 32,
    // Pixels a row buffer holds: a power of two, 64 to 4096.
    parameter LB_PIX = 2048,
    // Each decoder's frame layout (frame_addr's TW and TH), and the
    // decoders built (bit 0 JPEG, 1 MPEG-2, 2 H.264): a layout only a
    // decoder not built has is not built either.
    parameter JPEG_TW  = 40,
    parameter JPEG_TH  = 23,
    parameter MPEG2_TW = 40,
    parameter MPEG2_TH = 23,
    parameter H264_TW  = 40,
    parameter H264_TH  = 23,
    parameter DEC_ON   = 7,
    // 0: no decoder is built, and neither is YUV_BLIT's row loader.
    parameter YUV    = 1
) (
    input  wire          clk,
    input  wire          rst_n,

    // One cycle: reset the engine, once no request of its is out.
    // `rst_done` is high in the clock whose edge makes the reset, so
    // that the ring's tail can be cleared on the same edge as its head.
    input  wire          srst,
    output reg           rst_busy,
    output wire          rst_done,

    // May fetch commands.
    input  wire          run,
    input  wire [AW-1:3] cmd_base,
    input  wire [15:3]   cmd_size,
    input  wire [15:3]   cmd_tail,
    output reg  [15:3]   cmd_head,

    output wire          busy,
    output reg           halted,
    output wire          waiting,
    output reg  [2:0]    err_code,
    output reg  [15:3]   err_at,
    output reg  [31:0]   fence,
    output reg           fence_hit,
    output reg           err_hit,

    // To and from the display.
    output reg           flip_req,
    output reg  [AW-1:1] flip_base,
    input  wire          vsync,
    input  wire          taken,

    // The arbiter's client port.
    output wire          e_req,
    output wire          e_we,
    output wire [AW-1:3] e_addr,
    output wire [63:0]   e_wdata,
    output wire [7:0]    e_be,
    input  wire          e_ready,
    input  wire [63:0]   e_rdata,

    // ---- the decoders (bit d: JPEG 0, MPEG-2 1, H.264 2) ----
    input  wire [2:0]    dec_en,       // built
    output reg  [2:0]    d_go,         // a chunk, with the three below
    output reg  [AW-1:0] d_go_addr,
    output reg  [31:0]   d_go_len,
    output reg           d_go_last,
    output reg  [1:0]    d_go_scale,   // JPEG's scale: 1/1, 1/2, 1/4, 1/8
    output reg  [2:0]    d_pop,        // take the picture offered
    output reg  [2:0]    d_rel,        // give d_rel_slot back
    output reg  [3:0]    d_rel_slot,
    input  wire [2:0]    d_fetching,
    input  wire [2:0]    d_vis,
    input  wire [2:0]    d_done,
    input  wire [2:0]    d_refused,
    input  wire [2:0]    d_rstb,
    // The decoder the command in hand names, and the slot it names: the
    // signals below are that decoder's, chosen outside.
    output wire [1:0]    q_dec,
    output wire [3:0]    q_slot,
    input  wire [7:0]    q_status,
    input  wire [AW-1:3] q_fbase,
    input  wire [3:0]    v_slot,
    input  wire [31:0]   v_poc,
    input  wire [11:0]   v_w,
    input  wire [11:0]   v_h,
    input  wire [1:0]    v_fmt,
    input  wire [6:0]    v_x0,
    input  wire [6:0]    v_y0,
    input  wire          q_held,
    input  wire [11:0]   q_w,
    input  wire [11:0]   q_h,
    input  wire [1:0]    q_fmt,
    input  wire [6:0]    q_x0,
    input  wire [6:0]    q_y0,
    input  wire          q_cur_v,
    input  wire [3:0]    q_cur_slot,
    // What the last DEC_WAIT found.
    output reg           pic_valid,
    output reg           pic_ended,
    output reg  [1:0]    pic_dec,
    output reg  [3:0]    pic_slot,
    output reg  [1:0]    pic_fmt,
    output reg  [11:0]   pic_w,
    output reg  [11:0]   pic_h,
    output reg  [6:0]    pic_x0,
    output reg  [6:0]    pic_y0,
    output reg  [31:0]   pic_poc,
    output reg           pic_hit,
    // The refusal the engine halted on.
    output reg  [7:0]    derr_status,
    output reg  [1:0]    derr_dec
);
    localparam LBA = $clog2(LB_PIX);   // a pixel's place in a row buffer
    localparam LBW = LBA - 2;          // a word's place in one bank
    localparam [17:0] SEGN  = LB_PIX - 4;
    localparam [15:0] SWMAX = LB_PIX - 3;
    localparam [15:0] YWMAX = LB_PIX - 7;

    // ---- opcodes (README.md, "Commands") ----
    localparam [7:0] OP_NOP    = 8'h00;
    localparam [7:0] OP_DST    = 8'h01;
    localparam [7:0] OP_SRC    = 8'h02;
    localparam [7:0] OP_FILL   = 8'h03;
    localparam [7:0] OP_COPY   = 8'h04;
    localparam [7:0] OP_SCALE  = 8'h05;
    localparam [7:0] OP_FLIP   = 8'h06;
    localparam [7:0] OP_VSYNC  = 8'h07;
    localparam [7:0] OP_FENCE  = 8'h08;
    localparam [7:0] OP_BLEND  = 8'h09;
    localparam [7:0] OP_SRC2   = 8'h0A;
    localparam [7:0] OP_DSTART = 8'h10;
    localparam [7:0] OP_DWAIT  = 8'h11;
    localparam [7:0] OP_YUV    = 8'h12;
    localparam [7:0] OP_DREL   = 8'h13;

    // ---- error codes ----
    localparam [2:0] E_OPCODE  = 3'd1;
    localparam [2:0] E_WIDE    = 3'd2;
    localparam [2:0] E_OUTSIDE = 3'd3;
    localparam [2:0] E_NODEC   = 3'd4;
    localparam [2:0] E_REFUSED = 3'd5;
    localparam [2:0] E_SLOT    = 3'd6;

    // ---- states ----
    localparam [5:0] S_IDLE  = 6'd0,  S_FETCH = 6'd1,  S_EXEC  = 6'd2,
                     S_ERR   = 6'd3,  S_WFLIP = 6'd4,  S_WVS   = 6'd5,
                     S_C1    = 6'd6,  S_C2    = 6'd7,  S_C3    = 6'd8,
                     S_C4    = 6'd9,  S_D1    = 6'd10, S_D2    = 6'd11,
                     S_D3    = 6'd12, S_ROW   = 6'd13, S_RA    = 6'd14,
                     S_RB    = 6'd15, S_SEG   = 6'd16, S_GO    = 6'd17,
                     S_NEXT  = 6'd18, S_LDSET = 6'd19, S_LOAD  = 6'd20,
                     S_RUN   = 6'd21, S_K1    = 6'd22, S_DIVX  = 6'd23,
                     S_DIVY  = 6'd24, S_K4    = 6'd25, S_K5    = 6'd26,
                     S_K6    = 6'd27, S_T1    = 6'd28, S_T2    = 6'd29,
                     S_T3    = 6'd30, S_T3B   = 6'd31, S_T4    = 6'd32,
                     S_T4B   = 6'd33, S_T5    = 6'd34, S_T6    = 6'd35,
                     S_TN    = 6'd36, S_W3    = 6'd37, S_W4    = 6'd38,
                     S_W5    = 6'd39, S_DS    = 6'd40, S_DW    = 6'd41,
                     S_YS    = 6'd42, S_YL    = 6'd43, S_OB0   = 6'd44,
                     S_OB1   = 6'd45, S_OB2   = 6'd46, S_T3A   = 6'd47,
                     S_T3C   = 6'd48, S_C3B   = 6'd49, S_K3    = 6'd50;

    reg  [5:0]  state;
    reg  [5:0]  ret;        // where LOAD and RUN return to

    // ---- the command ----
    reg  [63:0] w0, w1, w2;
    // SCALE's and YUV_BLIT's fourth and fifth words, with FX (README.md,
    // "Sub-pixel scaling"): the first sample's origin and the steps.
    reg  [63:0] w3, w4;
    reg  [2:0]  fk;         // words of it fetched
    reg  [15:3] cmd_at;     // where it began
    wire [7:0]  op = w0[7:0];

    // ---- surfaces ----
    reg  [AW-1:0] d_base, s_base;
    reg  [15:0]   d_stride, s_stride;
    reg  [15:0]   d_w, d_h, s_w, s_h;
    // BLEND's second source.
    reg  [AW-1:0] b_base;
    reg  [15:0]   b_stride, b_w, b_h;

    // ---- the drawing command in hand ----
    reg           m_fill;       // FILL (else COPY or SCALE)
    reg           m_copy;       // COPY
    reg           m_bil;        // bilinear
    reg           m_key;        // key enabled
    reg  [15:0]   m_colour;     // FILL's colour, or the key
    reg           m_blend;      // blend with the operand row (README.md, "Blending")
    reg           m_two;        // BLEND: the operand is the second source
    reg  [8:0]    m_alpha;      // the source's weight, 0 to 256
    reg  [8:0]    m_beta;       // the operand's, 256 - m_alpha
    reg  signed [17:0] bx, by;  // BLEND: the second source's corner
    // A rectangle, signed: the destination's and the source's corner,
    // the width and height (COPY / FILL), as they are clipped.
    reg  signed [17:0] cx, cy, cw, ch, qx, qy;
    reg  signed [17:0] lw_s, lh_s;
    reg  signed [17:0] ox, oy;  // the clip's offsets, then its limits
    reg           rev;          // COPY backwards
    reg  [15:0]   ro;           // the line of the rectangle in hand
    reg  [15:0]   rows;         // lines left
    reg  [AW-1:0] drow, srow;   // their first pixel's byte address
    reg  [17:0]   seg_s, seg_n; // the segment of the line in hand
    // SCALE.
    reg  [15:0]   sw, sh;       // the source rectangle's size
    reg  [29:0]   step_x, step_y;
    reg           m_fx;         // the origin and steps are the command's
    reg  [31:0]   vy0;          // v(0) less j * step_y: step_y / 2 + the origin,
                                // less bilinear's half a pixel
    reg  [31:0]   t_vq;         // a destination row's sample, registered
    reg  [15:0]   r_shm1;       // the source's last row
    reg  [15:0]   i0, i1, j0, j1, jj;
    reg  [31:0]   ux0;
    reg  [15:0]   ya;           // the top source row of the destination row
    reg           ysame;        // the bottom one is the same row
    reg  [7:0]    fy;
    reg  [8:0]    fy0;          // 256 - fy
    reg  [15:0]   tag0, tag1;   // the source row in each row buffer
    reg           tv0, tv1;
    // YUV_BLIT: the picture's slot, format, size and origin, the matrix,
    // and the decoder's frame base.
    reg           m_yuv;
    reg  [3:0]    m_slot;
    reg  [1:0]    m_fmt;
    reg  [1:0]    m_mat;
    reg  [11:0]   p_w, p_h;
    reg  [6:0]    p_x0, p_y0;
    reg  [AW-1:3] m_fb;

    // Byte offsets of the clipped corners and of the segment in hand.
    wire [AW-1:0] cx2   = {{(AW-17){1'b0}}, cx[15:0], 1'b0};
    wire [AW-1:0] qx2   = {{(AW-17){1'b0}}, qx[15:0], 1'b0};
    wire [AW-1:0] seg2  = {{(AW-17){1'b0}}, seg_s[15:0], 1'b0};
    wire [AW-1:0] bx2   = {{(AW-17){1'b0}}, bx[15:0], 1'b0};
    wire [15:0]   cxi   = cx[15:0] + i0;
    wire [AW-1:0] cxi2  = {{(AW-17){1'b0}}, cxi, 1'b0};

    // ---- the multiplier ----
    // Its operands are registers written by one state, and its product
    // is a register read two states later.
    reg  [15:0]   mul_a;
    reg  [29:0]   mul_b;
    reg  [45:0]   mul_p;
    always @(posedge clk)
        mul_p <= mul_a * mul_b;

    // ---- the divider: 32 clocks, restoring ----
    reg  [31:0]   dv_q;
    reg  [15:0]   dv_r;
    reg  [15:0]   dv_d;
    reg  [5:0]    dv_c;
    wire [16:0]   dv_t  = {dv_r, dv_q[31]};
    wire          dv_ge = dv_t >= {1'b0, dv_d};

    // ---- the row loader ----
    reg  [AW-1:0] ld_addr;      // the first pixel's byte address
    reg  [17:0]   ld_n;         // pixels
    reg           ld_buf;       // into row buffer 0 or 1
    reg  [AW-1:3] ld_a;
    reg  [LBW:0]  ld_k, ld_words;
    reg  [2:0]    bo0, bo1;     // each row buffer's first pixel's place
    reg           ld_ob;        // into the operand row instead

    // ---- the YUV row loader ----
    // Two halves that overlap (README.md, "How YUV_BLIT runs"): the fetch
    // reads a chunk — the luma doublewords of the row in one tile line,
    // at most four, and the chroma doublewords they need, Cb's run, Cr's
    // run, then luma's — into one of two chunk buffers, while the
    // conversion feeds the other's pixels into gpu2d_ycc a clock each.
    reg  [10:0]   yl_x, yl_y;   // the next chunk's first pixel, the row
    reg  [LBW:0]  yl_n;         // luma doublewords left to fetch
    reg  [LBW:0]  yk;           // the next row buffer word
    // 4:2:0's chroma row, kept for the second luma row that shares it:
    // the row's chroma doublewords as the fetch read them, Cb's then
    // Cr's, at their place from the row's first; the chroma row they are
    // and whether they are there (only within one command).
    reg  [10:0]   yl_x0;        // the row's first chunk's first pixel
    reg           cr_v;
    reg  [9:0]    cr_row;
    reg           cr_use;       // this row takes its chroma from there
    reg           lq_v;         // a chroma doubleword read from there
    reg  [1:0]    lq_pl;
    reg  [1:0]    lq_k;
    localparam [1:0] F_IDLE = 2'd0, F_SET = 2'd1, F_RUN = 2'd2;
    reg  [1:0]    f_st;
    reg  [1:0]    f_pl;         // the plane of the run being read
    reg  [1:0]    f_k;          // its doubleword
    reg           w_s, r_s;     // the chunk buffer filled, and converted
    reg           full0, full1; // a chunk buffer holds a whole chunk
    reg  [2:0]    ny0, ny1;     // its luma doublewords
    reg           sx0, sx1;     // its first pixel's bit 3
    reg  [1:0]    c_k;          // the conversion's luma doubleword
    reg  [2:0]    c_i;          // and pixel
    // The chunk buffers: {buffer, doubleword}.
    reg  [63:0]   yb  [0:7];
    reg  [63:0]   cbb [0:7];
    reg  [63:0]   crb [0:7];
    wire [1:0]    fa_plane;
    wire [10:0]   fa_x, fa_y;
    wire [23:0]   fa_addr;
    wire [4:0]    fa_run;
    localparam ON = (YUV != 0);
    // The layouts (README.md, "Each decoder's layout"). ONE: every built
    // decoder has the same one, and the loader is what it was with a
    // single layout. Otherwise each built decoder's frame_addr, the row
    // chosen by the command's decoder (m_dsel, one-hot, registered once a
    // command): only the row depends on the layout, never the bank or
    // the column.
    localparam integer ON_J = (DEC_ON % 2) != 0;
    localparam integer ON_M = ((DEC_ON / 2) % 2) != 0;
    localparam integer ON_H = ((DEC_ON / 4) % 2) != 0;
    localparam integer SAME_JM = !(ON_J && ON_M) || (JPEG_TW == MPEG2_TW && JPEG_TH == MPEG2_TH);
    localparam integer SAME_JH = !(ON_J && ON_H) || (JPEG_TW == H264_TW && JPEG_TH == H264_TH);
    localparam integer SAME_MH = !(ON_M && ON_H) || (MPEG2_TW == H264_TW && MPEG2_TH == H264_TH);
    localparam integer ONE  = SAME_JM && SAME_JH && SAME_MH;
    localparam integer L_TW = ON_J ? JPEG_TW : ON_M ? MPEG2_TW : H264_TW;
    localparam integer L_TH = ON_J ? JPEG_TH : ON_M ? MPEG2_TH : H264_TH;
    reg  [2:0]    m_dsel;       // the command's decoder, one-hot
    reg           f_v, y_v1, y_v2, y_v3;
    reg  [7:0]    f_y, f_cb, f_cr;
    wire [15:0]   y_rgb;
    generate
        if (ON && ONE) begin : g_yuv1
            frame_addr #(.TW(L_TW), .TH(L_TH)) u_fa (
                .frame (5'd0), .plane (fa_plane), .x (fa_x), .y (fa_y),
                .addr (fa_addr), .run (fa_run)
            );
        end else if (ON) begin : g_yuvn
            wire [23:0] a_j, a_m, a_h;
            wire [4:0]  r_j, r_m, r_h;
            if (ON_J) begin : g_j
                frame_addr #(.TW(JPEG_TW), .TH(JPEG_TH)) u_fa (
                    .frame (5'd0), .plane (fa_plane), .x (fa_x), .y (fa_y),
                    .addr (a_j), .run (r_j)
                );
            end else begin : g_nj
                assign a_j = 24'd0;
                assign r_j = 5'd0;
            end
            if (ON_M) begin : g_m
                frame_addr #(.TW(MPEG2_TW), .TH(MPEG2_TH)) u_fa (
                    .frame (5'd0), .plane (fa_plane), .x (fa_x), .y (fa_y),
                    .addr (a_m), .run (r_m)
                );
            end else begin : g_nm
                assign a_m = 24'd0;
                assign r_m = 5'd0;
            end
            if (ON_H) begin : g_h
                frame_addr #(.TW(H264_TW), .TH(H264_TH)) u_fa (
                    .frame (5'd0), .plane (fa_plane), .x (fa_x), .y (fa_y),
                    .addr (a_h), .run (r_h)
                );
            end else begin : g_nh
                assign a_h = 24'd0;
                assign r_h = 5'd0;
            end
            // The bank and column are every layout's: the first built's.
            assign fa_addr[10:0]  = ON_J ? a_j[10:0] : ON_M ? a_m[10:0] : a_h[10:0];
            assign fa_addr[23:11] = ({13{m_dsel[0]}} & a_j[23:11])
                                  | ({13{m_dsel[1]}} & a_m[23:11])
                                  | ({13{m_dsel[2]}} & a_h[23:11]);
            assign fa_run = r_j | r_m | r_h;
        end
        if (ON) begin : g_yuv
            gpu2d_ycc u_ycc (
                .clk (clk), .en (1'b1), .mat (m_mat),
                .y (f_y), .cb (f_cb), .cr (f_cr), .rgb (y_rgb)
            );
        end else begin : g_noyuv
            assign fa_addr = 24'd0;
            assign fa_run  = 5'd0;
            assign y_rgb   = 16'd0;
        end
    endgenerate
    wire unused_run = &{1'b0, fa_run};
    // frame_addr is given frame 0, and the slot's first doubleword,
    // m_fb plus slot x FRAME_ROWS rows of 512 doublewords, is added once
    // a command (m_sb): the slot's product is then off the address path.
    // The same address as frame_addr's own frame input while the row
    // stays within the part, which frame_addr's header requires anyway.
    // Each decoder's FRAME_ROWS; with several layouts, the slot's
    // product by each, chosen by m_dsel.
    localparam integer F_RJ = JPEG_TH * ((JPEG_TW + 3) / 4)
                            + 2 * ((JPEG_TH + 1) / 2) * (((JPEG_TW + 1) / 2 + 3) / 4);
    localparam integer F_RM = MPEG2_TH * ((MPEG2_TW + 3) / 4)
                            + 2 * ((MPEG2_TH + 1) / 2) * (((MPEG2_TW + 1) / 2 + 3) / 4);
    localparam integer F_RH = H264_TH * ((H264_TW + 3) / 4)
                            + 2 * ((H264_TH + 1) / 2) * (((H264_TW + 1) / 2 + 3) / 4);
    localparam integer F_ROWS = ON_J ? F_RJ : ON_M ? F_RM : F_RH;
    localparam [12:0]  F_FR   = F_ROWS;
    localparam [12:0]  F_FJ   = ON_J ? F_RJ : 0;
    localparam [12:0]  F_FM   = ON_M ? F_RM : 0;
    localparam [12:0]  F_FH   = ON_H ? F_RH : 0;
    reg  [AW-1:3] m_sb;
    wire [16:0]   sb_rows = ONE ? {13'd0, m_slot} * {4'd0, F_FR}
                          : ({17{m_dsel[0]}} & ({13'd0, m_slot} * {4'd0, F_FJ}))
                          | ({17{m_dsel[1]}} & ({13'd0, m_slot} * {4'd0, F_FM}))
                          | ({17{m_dsel[2]}} & ({13'd0, m_slot} * {4'd0, F_FH}));
    wire [31:0]   sb_off  = {6'd0, sb_rows[16:0], 9'd0};
    wire [AW-1:3] fa_dw = m_sb + {{(AW-25){1'b0}}, fa_addr[23:2]};

    // The chunk to fetch: its place in its tile line, its luma
    // doublewords (to the tile line's end or the row's), and its chroma
    // doublewords (as many at 4:4:4; at 4:2:x the ones covering half
    // its columns, in one chroma tile line; none for grey).
    wire [1:0]    f_p    = yl_x[4:3];
    wire [2:0]    f_room = 3'd4 - {1'b0, f_p};
    wire [2:0]    f_ny   = (yl_n < {{(LBW-2){1'b0}}, f_room}) ? yl_n[2:0] : f_room;
    wire [2:0]    f_e    = {1'b0, f_p} + f_ny - 3'd1;
    wire [2:0]    f_nc   = (m_fmt == 2'd0) ? 3'd0 : (m_fmt == 2'd3) ? f_ny
                         : {2'b00, f_e[1]} - {2'b00, f_p[1]} + 3'd1;
    wire [2:0]    f_cnt  = (f_pl == 2'd0) ? f_ny : f_nc;
    wire          f_last = ({1'b0, f_k} + 3'd1 == f_cnt);
    // The plane whose run starts next: Cb (or luma, for grey) at a
    // chunk's start, then Cr, then luma; frame_addr gives its first
    // doubleword.
    wire [1:0]    f_nxt  = (f_st == F_SET) ? ((m_fmt != 2'd0) ? 2'd1 : 2'd0)
                         : (f_pl == 2'd1) ? 2'd2 : 2'd0;
    assign fa_plane = f_nxt;
    assign fa_x = (f_nxt == 2'd0 || m_fmt == 2'd3) ? yl_x : {1'b0, yl_x[10:4], 3'b000};
    assign fa_y = (f_nxt != 2'd0 && m_fmt == 2'd1) ? {1'b0, yl_y[10:1]} : yl_y;
    wire          f_done = (f_st == F_RUN) && e_ready && f_last && (f_pl == 2'd0);
    // A chroma run of a row that reuses the kept chroma row reads it a
    // doubleword a clock instead of memory.
    wire          f_local = cr_use && (f_pl != 2'd0);
    wire          f_step  = (f_st == F_RUN) && (f_local || e_ready);
    wire [8:0]    cr_x   = {2'b00, yl_x[10:4]} - {2'b00, yl_x0[10:4]} + {7'd0, f_k};
    wire [LBA-4:0] cr_rel = cr_x[LBA-4:0];
    wire [LBA-3:0] cr_a   = {f_pl[1], cr_rel};
    wire [63:0]   q_cr;
    generate
        if (ON) begin : g_crow
            ram_sdp #(.WIDTH(64), .DEPTH(LB_PIX / 4)) u_crow (
                .wr_clk (clk), .wr_en (m_fmt == 2'd1 && !cr_use && f_st == F_RUN && e_ready
                                       && f_pl != 2'd0),
                .wr_addr (cr_a), .wr_data (e_rdata),
                .rd_clk (clk), .rd_en (1'b1), .rd_addr (cr_a), .rd_data (q_cr)
            );
        end else begin : g_nocrow
            assign q_cr = 64'd0;
        end
    endgenerate

    // The pixel fed: its luma, and the chroma it takes (README.md, "The
    // colour conversion": 4:2:0 and 4:2:2 repeat each chroma sample over
    // two luma columns; grey takes 128).
    wire          c_go   = r_s ? full1 : full0;
    wire [2:0]    c_ny   = r_s ? ny1 : ny0;
    wire          c_sx   = r_s ? sx1 : sx0;
    wire [2:0]    c_kx   = {2'b00, c_sx} + {1'b0, c_k};
    wire [1:0]    c_ci   = (m_fmt == 2'd3) ? c_k : c_kx[2:1];
    wire [2:0]    c_byte = (m_fmt == 2'd3) ? c_i : {c_kx[0], c_i[2:1]};
    wire          c_done = c_go && (c_i == 3'd7) && ({1'b0, c_k} + 3'd1 == c_ny);
    wire [63:0]   c_ydw  = yb[{r_s, c_k}];
    wire [63:0]   c_cbdw = cbb[{r_s, c_ci}];
    wire [63:0]   c_crdw = crb[{r_s, c_ci}];
    // One write port a buffer, so that each stays distributed RAM: a
    // chroma doubleword comes from memory or from the kept row, never
    // both in a clock (a row reads its chroma from one or the other).
    wire          m_wr   = (f_st == F_RUN) && e_ready && !f_local;
    wire [2:0]    cw_a   = lq_v ? {w_s, lq_k} : {w_s, f_k};
    wire [63:0]   cw_d   = lq_v ? q_cr : e_rdata;
    wire          cb_we  = (m_wr && f_pl == 2'd1) || (lq_v && lq_pl == 2'd1);
    wire          cr_we  = (m_wr && f_pl == 2'd2) || (lq_v && lq_pl == 2'd2);
    always @(posedge clk) begin
        if (m_wr && f_pl == 2'd0)
            yb[{w_s, f_k}] <= e_rdata;
        if (cb_we)
            cbb[cw_a] <= cw_d;
        if (cr_we)
            crb[cw_a] <= cw_d;
    end
    // Four converted pixels make a row buffer word in each bank.
    reg  [1:0]    gk;
    reg  [15:0]   gp0, gp1, gp2;
    wire          yw_we = y_v3 && (gk == 2'd3);
    wire [31:0]   yw_e  = {gp2, gp0};
    wire [31:0]   yw_o  = {y_rgb, gp1};
    wire          y_empty = !f_v && !y_v1 && !y_v2 && !y_v3;

    // Words a row load reads: its first pixel's lane, its pixels, and
    // three to round up, in fours.
    wire [LBW+2:0] ld_sum = {{(LBW+1){1'b0}}, ld_addr[2:1]} + ld_n[LBW+2:0] + 3'd3;
    // Luma doublewords a YUV row reads: its first pixel's place in its
    // doubleword, its pixels, and seven to round up, in eights.
    wire [LBW+2:0] yl_sum = {{LBW{1'b0}}, qx[2:0]} + sw[LBW+2:0] + 3'd7;

    // ---- the run ----
    reg  [15:0]   g_n;          // pixels still to generate
    reg  [31:0]   g_ux;         // the next one's source position, 16.16
    reg  [29:0]   g_step;
    reg  [AW-1:0] g_dptr;       // the next one's byte address
    reg           r_p;          // the row buffer of the top row
    reg  [15:0]   r_swm1;       // the source's last column
    reg  [LBA-1:0] g_ob;        // the next pixel's place in the operand row

    // ---- the pipeline ----
    // Stages, each a clock: 1 the generator's sample; 2 the four
    // neighbours (their differences across); 2m the products across;
    // 3 the sums across; 3v down (the vertical multiply-add); 3a the
    // pixel's products with the alpha; 4 the blended pixel, which the
    // packer takes. 2m, 3v and 3a were added for timing (README.md,
    // "Routed timing"): each was half of a stage before.
    reg           s1_v, s2_v, s2m_v, s3_v, s3v_v, s3a_v, s4_v;
    reg           s1_b0, s1_e0h, s1_o0h, s1_b1, s1_e1h, s1_o1h;
    reg           s1_xs, s1_last, s2_last, s2m_last, s3_last, s3v_last, s3a_last, s4_last;
    reg  [7:0]    s1_fx, s2_fx;
    reg  [AW-1:3] s1_da, s2_da, s2m_da, s3_da, s3v_da, s3a_da, s4_da;
    reg  [1:0]    s1_ln, s2_ln, s2m_ln, s3_ln, s3v_ln, s3a_ln, s4_ln;
    reg           s2_kh, s2m_kh, s3_kh, s3v_kh, s3a_kh, s4_kh;
    reg  [15:0]   s2_c00, s2_c01;
    reg  signed [5:0] s2_d0r, s2_d0b, s2_d1r, s2_d1b;  // c10 - c00, c11 - c01
    reg  signed [6:0] s2_d0g, s2_d1g;
    // The products across, to their sums' widths (the sums are taken
    // modulo them), and the left-hand neighbours beside them.
    reg  [12:0]   s2m_f0r, s2m_f0b, s2m_f1r, s2m_f1b;
    reg  [13:0]   s2m_f0g, s2m_f1g;
    reg  [15:0]   s2m_c00, s2m_c01;
    reg  [12:0]   s3_h0r, s3_h1r, s3_h0b, s3_h1b;
    reg  [13:0]   s3_h0g, s3_h1g;
    // The pixel, as the vertical pass makes it: each channel's whole
    // sum is the register, so the flow can take it into the
    // multiply-add's own output register (PREG).
    reg  [21:0]   s3v_vr, s3v_vb;
    reg  [22:0]   s3v_vg;
    wire [15:0]   s3v_px = {s3v_vr[20:16], s3v_vg[21:16], s3v_vb[20:16]};
    // Its channels times the alpha, and the pixel beside them.
    reg  [12:0]   s3a_pr, s3a_pb;  // at most 31 * 256
    reg  [13:0]   s3a_pg;          // at most 63 * 256
    reg  [15:0]   s3a_px;
    reg  [15:0]   s4_px;         // the pixel to pack, blended or not
    reg  [1:0]    s1_ol;
    reg  [15:0]   s2_op, s2m_op, s3_op, s3v_op;  // the operand pixel
    // and its weighted channels, made beside 3a
    reg  [13:0]   s4_opr, s4_opb;
    reg  [14:0]   s4_opg;
    // The packer, and the write it hands the port.
    reg  [63:0]   pk_d;
    reg  [7:0]    pk_be;
    reg           wb_v;
    reg  [AW-1:3] wb_a;
    reg  [63:0]   wb_d;
    reg  [7:0]    wb_be;

    wire s4_emit = s4_v && (s4_ln == 2'd3 || s4_last);

    // FILL's next write: from the next pixel's lane, as many pixels as
    // are left or the doubleword holds.
    wire [2:0]  fl_room = 3'd4 - {1'b0, g_dptr[2:1]};
    wire [2:0]  fl_n    = (g_n < {13'd0, fl_room}) ? g_n[2:0] : fl_room;
    wire [7:0]  fl_be   = ((8'd1 << {fl_n, 1'b0}) - 8'd1) << {g_dptr[2:1], 1'b0};
    wire adv     = !(s4_emit && wb_v);

    // =================================================================
    // The port
    // =================================================================
    wire in_fetch = (state == S_FETCH) && (cmd_head != cmd_tail);
    wire in_load  = (state == S_LOAD);
    wire in_yreq  = (state == S_YL) && (f_st == F_RUN) && !f_local;
    wire in_write = (state == S_RUN) && wb_v;
    assign e_req   = in_fetch || in_load || in_yreq || in_write;
    assign e_we    = (state == S_RUN);
    assign e_addr  = (state == S_FETCH) ? cmd_base + {{(AW-16){1'b0}}, cmd_head}
                   : (in_load || in_yreq) ? ld_a : wb_a;
    assign e_wdata = wb_d;
    // Reads ask for the whole doubleword; a write for the lanes it fills.
    assign e_be    = (state == S_RUN) ? wb_be : 8'hFF;

    assign busy    = (state != S_IDLE) || (cmd_head != cmd_tail);
    assign waiting = (state == S_WFLIP) || (state == S_WVS);

    // =================================================================
    // The row buffers
    // =================================================================
    wire        ld_we = in_load && e_ready;
    wire [31:0] ld_e  = {e_rdata[47:32], e_rdata[15:0]};
    wire [31:0] ld_o  = {e_rdata[63:48], e_rdata[31:16]};
    // A row buffer is written by a load or by the YUV loader.
    wire           rb_we = (ld_we && !ld_ob) || yw_we;
    wire [LBW-1:0] rb_wa = m_yuv ? yk[LBW-1:0] : ld_k[LBW-1:0];
    wire [31:0]    rb_e  = m_yuv ? yw_e : ld_e;
    wire [31:0]    rb_o  = m_yuv ? yw_o : ld_o;

    // The generator's sample: nearest is the position's floor; bilinear
    // the floor of half a pixel less (taken off g_ux when a row's run
    // starts), its fraction the weight, clamped to the row (README.md,
    // "The arithmetic").
    wire signed [31:0] g_v  = $signed(g_ux);
    wire        g_neg = g_v[31];
    wire [15:0] g_x0  = g_v[31:16];
    // Clamped to the source's columns: with FX a position may be
    // anywhere (without it, never past the last).
    wire        g_ge  = !g_neg && (g_x0 >= r_swm1);
    wire        g_xs  = !m_bil || g_neg || g_ge;
    wire [15:0] g_xc  = g_ge ? r_swm1 : g_x0;
    wire [LBA-1:0] g_a = g_neg ? {LBA{1'b0}} : g_xc[LBA-1:0];
    wire [7:0]  g_fx  = m_bil ? g_v[15:8] : 8'd0;
    // In each row buffer: the pixel, its right-hand neighbour, and which
    // of the two is the even one.
    wire [LBA-1:0] g_i0  = {{(LBA-3){1'b0}}, bo0} + g_a;
    wire [LBA-1:0] g_i0n = {{(LBA-3){1'b0}}, bo0} + g_a + 1'b1;
    wire [LBA-1:0] g_e0  = g_i0[0] ? g_i0n : g_i0;
    wire [LBA-1:0] g_o0  = g_i0[0] ? g_i0 : g_i0n;
    wire [LBA-1:0] g_i1  = {{(LBA-3){1'b0}}, bo1} + g_a;
    wire [LBA-1:0] g_i1n = {{(LBA-3){1'b0}}, bo1} + g_a + 1'b1;
    wire [LBA-1:0] g_e1  = g_i1[0] ? g_i1n : g_i1;
    wire [LBA-1:0] g_o1  = g_i1[0] ? g_i1 : g_i1n;

    wire [31:0] q_e0, q_o0, q_e1, q_o1;
    ram_sdp #(.WIDTH(32), .DEPTH(LB_PIX / 4)) u_e0 (
        .wr_clk (clk), .wr_en (rb_we && !ld_buf), .wr_addr (rb_wa), .wr_data (rb_e),
        .rd_clk (clk), .rd_en (adv), .rd_addr (g_e0[LBA-1:2]), .rd_data (q_e0)
    );
    ram_sdp #(.WIDTH(32), .DEPTH(LB_PIX / 4)) u_o0 (
        .wr_clk (clk), .wr_en (rb_we && !ld_buf), .wr_addr (rb_wa), .wr_data (rb_o),
        .rd_clk (clk), .rd_en (adv), .rd_addr (g_o0[LBA-1:2]), .rd_data (q_o0)
    );
    ram_sdp #(.WIDTH(32), .DEPTH(LB_PIX / 4)) u_e1 (
        .wr_clk (clk), .wr_en (rb_we && ld_buf), .wr_addr (rb_wa), .wr_data (rb_e),
        .rd_clk (clk), .rd_en (adv), .rd_addr (g_e1[LBA-1:2]), .rd_data (q_e1)
    );
    ram_sdp #(.WIDTH(32), .DEPTH(LB_PIX / 4)) u_o1 (
        .wr_clk (clk), .wr_en (rb_we && ld_buf), .wr_addr (rb_wa), .wr_data (rb_o),
        .rd_clk (clk), .rd_en (adv), .rd_addr (g_o1[LBA-1:2]), .rd_data (q_o1)
    );

    // The operand row: the destination's own pixels, or BLEND's second
    // source, a doubleword a word, read a pixel a clock beside the row
    // buffers.
    wire [63:0] q_ob;
    ram_sdp #(.WIDTH(64), .DEPTH(LB_PIX / 4)) u_ob (
        .wr_clk (clk), .wr_en (ld_we && ld_ob), .wr_addr (ld_k[LBW-1:0]), .wr_data (e_rdata),
        .rd_clk (clk), .rd_en (adv), .rd_addr (g_ob[LBA-1:2]), .rd_data (q_ob)
    );

    // =================================================================
    // The pipeline's arithmetic
    // =================================================================
    // Stage 1: the four neighbours out of the banks.
    wire [15:0] e0v = s1_e0h ? q_e0[31:16] : q_e0[15:0];
    wire [15:0] o0v = s1_o0h ? q_o0[31:16] : q_o0[15:0];
    wire [15:0] e1v = s1_e1h ? q_e1[31:16] : q_e1[15:0];
    wire [15:0] o1v = s1_o1h ? q_o1[31:16] : q_o1[15:0];
    wire [15:0] pa0 = s1_b0 ? o0v : e0v;
    wire [15:0] pb0 = s1_b0 ? e0v : o0v;
    wire [15:0] pa1 = s1_b1 ? o1v : e1v;
    wire [15:0] pb1 = s1_b1 ? e1v : o1v;
    wire [15:0] paP = r_p ? pa1 : pa0;
    wire [15:0] pbP = r_p ? pb1 : pb0;
    wire [15:0] paQ = r_p ? pa0 : pa1;
    wire [15:0] pbQ = r_p ? pb0 : pb1;
    wire [15:0] n00 = paP;
    wire [15:0] n10 = s1_xs ? paP : pbP;
    wire [15:0] n01 = ysame ? n00 : paQ;
    wire [15:0] n11 = ysame ? n10 : (s1_xs ? paQ : pbQ);
    wire        n_kh = m_key && !m_bil && !m_fill && (paP == m_colour);

    // Stages 2m and 3: across. Weights 256 - f and f: c0 (256 - fx) +
    // c1 fx, as c0 * 256 + (c1 - c0) fx, one product a channel and the
    // same integer (it fits its width, so the sum is taken modulo it),
    // the layers' form. The differences are made in stage 1, the
    // products in 2m, the sums in 3: as two products a channel and
    // their sum in one clock, into the vertical pass's multipliers,
    // this was a late routed path (10.10 ns), and one product and its
    // sum still were (10.75).
    wire signed [8:0]  wx1 = {1'b0, s2_fx};
    wire signed [14:0] f0r = s2_d0r * wx1;
    wire signed [15:0] f0g = s2_d0g * wx1;
    wire signed [14:0] f0b = s2_d0b * wx1;
    wire signed [14:0] f1r = s2_d1r * wx1;
    wire signed [15:0] f1g = s2_d1g * wx1;
    wire signed [14:0] f1b = s2_d1b * wx1;
    wire [12:0] h0r = {s2m_c00[15:11], 8'd0} + s2m_f0r;
    wire [13:0] h0g = {s2m_c00[10:5],  8'd0} + s2m_f0g;
    wire [12:0] h0b = {s2m_c00[4:0],   8'd0} + s2m_f0b;
    wire [12:0] h1r = {s2m_c01[15:11], 8'd0} + s2m_f1r;
    wire [13:0] h1g = {s2m_c01[10:5],  8'd0} + s2m_f1g;
    wire [12:0] h1b = {s2m_c01[4:0],   8'd0} + s2m_f1b;

    // Stage 3v: down, and the rounding.
    wire [8:0]  wy1 = {1'b0, fy};
    wire [8:0]  wy0 = fy0;
    wire [21:0] vr  = s3_h0r * wy0 + s3_h1r * wy1 + 22'd32768;
    wire [22:0] vg  = s3_h0g * wy0 + s3_h1g * wy1 + 23'd32768;
    wire [21:0] vb  = s3_h0b * wy0 + s3_h1b * wy1 + 22'd32768;

    // Stages 3a and 4: the blend, each channel at its own width
    // (README.md, "Blending"): (A * src + (256 - A) * operand + 128) >>
    // 8. The pixel's products with A are made in 3a, and the operand's
    // beside them (s4_opr, s4_opg, s4_opb), with its weight 256 - A
    // registered once a command; stage 4 sums them. The products and
    // the sums in one clock, from the vertical pass's output, and the
    // packer after them, were a late routed path (10.98 ns).
    wire [8:0]  ba  = m_alpha;
    wire [13:0] blr = s3a_pr + s4_opr + 14'd128;
    wire [14:0] blg = s3a_pg + s4_opg + 15'd128;
    wire [13:0] blb = s3a_pb + s4_opb + 14'd128;
    wire [15:0] s4_out = m_blend ? {blr[12:8], blg[13:8], blb[12:8]} : s3a_px;

    // The packer: stage 4's pixel into its lane.
    wire [63:0] pk_dn  = (pk_d & ~(64'hFFFF << {s4_ln, 4'b0}))
                         | ({48'd0, s4_px} << {s4_ln, 4'b0});
    wire [7:0]  pk_ben = pk_be | (s4_kh ? 8'd0 : (8'b11 << {s4_ln, 1'b0}));

    always @(posedge clk) begin
        if (adv) begin
            // Stage 1, written by the generator below with s1_v.
            // (FILL writes from the generator; no pixel of it is here.)
            s2_c00  <= n00;
            s2_c01  <= n01;
            s2_d0r  <= $signed({1'b0, n10[15:11]}) - $signed({1'b0, n00[15:11]});
            s2_d0g  <= $signed({1'b0, n10[10:5]})  - $signed({1'b0, n00[10:5]});
            s2_d0b  <= $signed({1'b0, n10[4:0]})   - $signed({1'b0, n00[4:0]});
            s2_d1r  <= $signed({1'b0, n11[15:11]}) - $signed({1'b0, n01[15:11]});
            s2_d1g  <= $signed({1'b0, n11[10:5]})  - $signed({1'b0, n01[10:5]});
            s2_d1b  <= $signed({1'b0, n11[4:0]})   - $signed({1'b0, n01[4:0]});
            s2_fx   <= s1_fx;
            s2_kh   <= n_kh;
            s2_da   <= s1_da;
            s2_ln   <= s1_ln;
            s2_last <= s1_last;
            s2_op   <= q_ob[{s1_ol, 4'b0000} +: 16];
            // 2m
            s2m_f0r  <= f0r[12:0];
            s2m_f0g  <= f0g[13:0];
            s2m_f0b  <= f0b[12:0];
            s2m_f1r  <= f1r[12:0];
            s2m_f1g  <= f1g[13:0];
            s2m_f1b  <= f1b[12:0];
            s2m_c00  <= s2_c00;
            s2m_c01  <= s2_c01;
            s2m_op   <= s2_op;
            s2m_kh   <= s2_kh;
            s2m_da   <= s2_da;
            s2m_ln   <= s2_ln;
            s2m_last <= s2_last;
            // 3
            s3_h0r  <= h0r;
            s3_h0g  <= h0g;
            s3_h0b  <= h0b;
            s3_h1r  <= h1r;
            s3_h1g  <= h1g;
            s3_h1b  <= h1b;
            s3_op   <= s2m_op;
            s3_kh   <= s2m_kh;
            s3_da   <= s2m_da;
            s3_ln   <= s2m_ln;
            s3_last <= s2m_last;
            // 3v
            s3v_vr   <= vr;
            s3v_vg   <= vg;
            s3v_vb   <= vb;
            s3v_op   <= s3_op;
            s3v_kh   <= s3_kh;
            s3v_da   <= s3_da;
            s3v_ln   <= s3_ln;
            s3v_last <= s3_last;
            // 3a
            s3a_pr   <= s3v_px[15:11] * ba;
            s3a_pg   <= s3v_px[10:5]  * ba;
            s3a_pb   <= s3v_px[4:0]   * ba;
            s3a_px   <= s3v_px;
            s4_opr   <= s3v_op[15:11] * m_beta;
            s4_opg   <= s3v_op[10:5]  * m_beta;
            s4_opb   <= s3v_op[4:0]   * m_beta;
            s3a_kh   <= s3v_kh;
            s3a_da   <= s3v_da;
            s3a_ln   <= s3v_ln;
            s3a_last <= s3v_last;
            // 4
            s4_px   <= s4_out;
            s4_kh   <= s3a_kh;
            s4_da   <= s3a_da;
            s4_ln   <= s3a_ln;
            s4_last <= s3a_last;
        end
    end

    // =================================================================
    // The sequencer
    // =================================================================
    wire [15:3] head_n  = (cmd_head + 1'b1 == cmd_size) ? 13'd0 : cmd_head + 1'b1;
    wire [7:0]  op_f    = (fk == 3'd0) ? e_rdata[7:0] : op;
    wire        fx_f    = ((fk == 3'd0) ? e_rdata[33] : w0[33])
                          && (op_f == OP_SCALE || op_f == OP_YUV);
    wire [2:0]  op_len  = (op_f == OP_DST || op_f == OP_SRC || op_f == OP_FILL
                           || op_f == OP_DSTART) ? 3'd1
                        : fx_f ? 3'd4
                        : (op_f == OP_COPY || op_f == OP_SCALE || op_f == OP_YUV
                           || op_f == OP_BLEND) ? 3'd2
                        : (op_f == OP_SRC2) ? 3'd1 : 3'd0;

    // The decoder a command names, whether it is built, and the slot:
    // the one given ([11] set) or the one taken last and not given back.
    wire [1:0]  w_dec   = w0[9:8];
    assign q_dec  = w_dec;
    assign q_slot = w0[11] ? w0[15:12] : q_cur_slot;
    wire [3:0]  den4    = {1'b0, dec_en};
    wire [3:0]  dfet4   = {1'b0, d_fetching};
    wire [3:0]  dvis4   = {1'b0, d_vis};
    wire [3:0]  ddone4  = {1'b0, d_done};
    wire [3:0]  dref4   = {1'b0, d_refused};
    wire [3:0]  drst4   = {1'b0, d_rstb};
    wire        d_ok    = den4[w_dec];
    wire [2:0]  d_one   = 3'b001 << w_dec;
    // A slot to act on: given and held, or the current one.
    wire        s_bad   = w0[11] && !q_held;
    wire        s_none  = !w0[11] && !q_cur_v;

    // Clipping (README.md, "Clipping").
    wire signed [17:0] ncx = -cx;
    wire signed [17:0] nqx = -qx;
    wire signed [17:0] ncy = -cy;
    wire signed [17:0] nqy = -qy;
    wire signed [17:0] nbx = -bx;
    wire signed [17:0] nby = -by;
    wire signed [17:0] mx0 = (ncx > nqx) ? ncx : nqx;
    wire signed [17:0] my0 = (ncy > nqy) ? ncy : nqy;
    wire signed [17:0] mx1 = (m_two && nbx > mx0) ? nbx : mx0;
    wire signed [17:0] my1 = (m_two && nby > my0) ? nby : my0;
    wire signed [17:0] lw_d = {2'b00, d_w};
    wire signed [17:0] lh_d = {2'b00, d_h};
    wire signed [17:0] rw_d = lw_d - cx;
    wire signed [17:0] rw_s = lw_s - qx;
    wire signed [17:0] rh_d = lh_d - cy;
    wire signed [17:0] rh_s = lh_s - qy;
    wire signed [17:0] rw_b = $signed({2'b00, b_w}) - bx;
    wire signed [17:0] rh_b = $signed({2'b00, b_h}) - by;
    wire signed [17:0] mw0 = (rw_d < rw_s) ? rw_d : rw_s;
    wire signed [17:0] mh0 = (rh_d < rh_s) ? rh_d : rh_s;
    wire signed [17:0] mw1 = (m_two && rw_b < mw0) ? rw_b : mw0;
    wire signed [17:0] mh1 = (m_two && rh_b < mh0) ? rh_b : mh0;

    // SCALE's checks and its destination clip; YUV_BLIT's source is the
    // picture, and its origin is the picture's crop origin.
    wire signed [17:0] k_sx  = {{2{w2[15]}}, w2[15:0]} + (m_yuv ? {11'd0, p_x0} : 18'sd0);
    wire signed [17:0] k_sy  = {{2{w2[31]}}, w2[31:16]} + (m_yuv ? {11'd0, p_y0} : 18'sd0);
    wire [15:0]   k_w   = m_yuv ? {4'd0, p_w} : s_w;
    wire [15:0]   k_h   = m_yuv ? {4'd0, p_h} : s_h;
    wire [16:0]   k_xe  = w2[15:0] + w2[47:32];
    wire [16:0]   k_ye  = w2[31:16] + w2[63:48];
    wire          k_out = w2[15] || w2[31] || (k_xe > {1'b0, k_w}) || (k_ye > {1'b0, k_h});
    wire          k_wide = (w2[47:32] > (m_yuv ? YWMAX : SWMAX)) || (w2[63:48] > 16'd16383)
                         || (m_blend && {2'b00, w1[47:32]} > SEGN);
    wire signed [17:0] k_i0 = (cx < 0) ? -cx : 18'sd0;
    wire signed [17:0] k_j0 = (cy < 0) ? -cy : 18'sd0;
    wire signed [17:0] k_i1 = (cw < lw_d - cx) ? cw : lw_d - cx;
    wire signed [17:0] k_j1 = (ch < lh_d - cy) ? ch : lh_d - cy;

    // A destination row's vertical sample, half a pixel less for
    // bilinear (in vy0), taken into t_vq by S_T3 and clamped by S_T3C:
    // the sum and the clamp are then two clocks, not one.
    wire [31:0]   t_uy  = vy0 + mul_p[31:0];
    wire signed [31:0] t_v = t_vq;
    wire          t_neg = t_v[31];
    wire [15:0]   t_y0  = t_v[31:16];
    // Clamped to the rectangle: with FX a position may be anywhere.
    wire          t_ge  = !t_neg && (t_y0 >= r_shm1);
    wire          t_same = !m_bil || t_neg || t_ge;
    wire [15:0]   t_ya  = t_neg ? 16'd0 : t_ge ? r_shm1 : t_y0;
    wire          t_hit0 = tv0 && (tag0 == ya);
    wire          t_hit1 = tv1 && (tag1 == ya);
    wire [15:0]   ya1   = ya + 1'b1;
    wire          t_hitq = ya[0] ? (tv0 && tag0 == ya1) : (tv1 && tag1 == ya1);

    wire          run_done = (g_n == 16'd0) && !s1_v && !s2_v && !s2m_v && !s3_v && !s3v_v
                             && !s3a_v && !s4_v && !wb_v;

    reg           rst_pend;
    wire          rst_go = rst_pend && (!e_req || e_ready);
    assign rst_done = rst_go;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            rst_pend <= 1'b0;
            rst_busy <= 1'b0;
        end else begin
            if (srst)
                rst_pend <= 1'b1;
            else if (rst_go)
                rst_pend <= 1'b0;
            rst_busy <= (srst || rst_pend) && !rst_go;
        end
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state     <= S_IDLE;
            ret       <= S_IDLE;
            cmd_head  <= 13'd0;
            halted    <= 1'b0;
            err_code  <= 2'd0;
            err_at    <= 13'd0;
            fence_hit <= 1'b0;
            err_hit   <= 1'b0;
            flip_req  <= 1'b0;
            g_n       <= 16'd0;
            s1_v      <= 1'b0;
            s2_v      <= 1'b0;
            s2m_v     <= 1'b0;
            s3_v      <= 1'b0;
            s3v_v     <= 1'b0;
            s3a_v     <= 1'b0;
            s4_v      <= 1'b0;
            wb_v      <= 1'b0;
            wb_a      <= {(AW-3){1'b0}};
            wb_d      <= 64'd0;
            wb_be     <= 8'd0;
            pk_d      <= 64'd0;
            pk_be     <= 8'd0;
            m_blend   <= 1'b0;
            m_two     <= 1'b0;
            m_alpha   <= 9'd0;
            bx        <= 18'd0;
            by        <= 18'd0;
            b_base    <= {AW{1'b0}};
            b_stride  <= 16'd0;
            b_w       <= 16'd0;
            b_h       <= 16'd0;
            ld_ob     <= 1'b0;
            g_ob      <= {LBA{1'b0}};
            s1_ol     <= 2'd0;
            tv0       <= 1'b0;
            tv1       <= 1'b0;
            fence     <= 32'd0;
            flip_base <= {(AW-1){1'b0}};
            d_base    <= {AW{1'b0}};
            s_base    <= {AW{1'b0}};
            d_stride  <= 16'd0;
            s_stride  <= 16'd0;
            d_w       <= 16'd0;
            d_h       <= 16'd0;
            s_w       <= 16'd0;
            s_h       <= 16'd0;
            s1_b0     <= 1'b0;
            s1_e0h    <= 1'b0;
            s1_o0h    <= 1'b0;
            s1_b1     <= 1'b0;
            s1_e1h    <= 1'b0;
            s1_o1h    <= 1'b0;
            s1_xs     <= 1'b0;
            s1_fx     <= 8'd0;
            s1_da     <= {(AW-1-3+1){1'b0}};
            s1_ln     <= 2'd0;
            s1_last   <= 1'b0;
            g_ux      <= 32'd0;
            g_dptr    <= {(AW-1+1){1'b0}};
            fk        <= 3'd0;
            cmd_at    <= 13'd0;
            w0        <= 64'd0;
            w1        <= 64'd0;
            w2        <= 64'd0;
            m_fill    <= 1'b0;
            m_copy    <= 1'b0;
            m_bil     <= 1'b0;
            m_key     <= 1'b0;
            m_colour  <= 16'd0;
            cx        <= 18'd0;
            cy        <= 18'd0;
            cw        <= 18'd0;
            ch        <= 18'd0;
            qx        <= 18'd0;
            qy        <= 18'd0;
            lw_s      <= 18'd0;
            lh_s      <= 18'd0;
            ox        <= 18'd0;
            oy        <= 18'd0;
            mul_a     <= 16'd0;
            mul_b     <= 30'd0;
            rev       <= 1'b0;
            ro        <= 16'd0;
            rows      <= 16'd0;
            drow      <= {(AW-1+1){1'b0}};
            srow      <= {(AW-1+1){1'b0}};
            seg_s     <= 18'd0;
            seg_n     <= 18'd0;
            ld_addr   <= {(AW-1+1){1'b0}};
            ld_n      <= 18'd0;
            ld_buf    <= 1'b0;
            g_step    <= 30'd0;
            r_p       <= 1'b0;
            ysame     <= 1'b0;
            fy        <= 8'd0;
            fy0       <= 9'd256;
            m_beta    <= 9'd256;
            m_sb      <= {(AW-3){1'b0}};
            r_swm1    <= 16'd0;
            ld_a      <= {(AW-1-3+1){1'b0}};
            ld_k      <= {(LBW+1){1'b0}};
            ld_words  <= {(LBW+1){1'b0}};
            bo1       <= 2'd0;
            bo0       <= 2'd0;
            sw        <= 16'd0;
            sh        <= 16'd0;
            dv_q      <= 32'd0;
            dv_r      <= 16'd0;
            dv_d      <= 16'd0;
            dv_c      <= 6'd0;
            step_x    <= 30'd0;
            step_y    <= 30'd0;
            i0        <= 16'd0;
            j0        <= 16'd0;
            i1        <= 16'd0;
            j1        <= 16'd0;
            ux0       <= 32'd0;
            jj        <= 16'd0;
            ya        <= 16'd0;
            tag1      <= 16'd0;
            tag0      <= 16'd0;
            m_yuv     <= 1'b0;
            m_slot    <= 4'd0;
            m_dsel    <= 3'd0;
            m_fmt     <= 2'd0;
            m_mat     <= 2'd0;
            p_w       <= 12'd0;
            p_h       <= 12'd0;
            p_x0      <= 7'd0;
            p_y0      <= 7'd0;
            m_fb      <= {(AW-3){1'b0}};
            yl_x      <= 11'd0;
            yl_y      <= 11'd0;
            yl_n      <= {(LBW+1){1'b0}};
            yk        <= {(LBW+1){1'b0}};
            f_st      <= F_IDLE;
            f_pl      <= 2'd0;
            f_k       <= 2'd0;
            w_s       <= 1'b0;
            r_s       <= 1'b0;
            full0     <= 1'b0;
            full1     <= 1'b0;
            ny0       <= 3'd0;
            ny1       <= 3'd0;
            sx0       <= 1'b0;
            sx1       <= 1'b0;
            c_k       <= 2'd0;
            c_i       <= 3'd0;
            yl_x0     <= 11'd0;
            cr_v      <= 1'b0;
            cr_row    <= 10'd0;
            cr_use    <= 1'b0;
            lq_v      <= 1'b0;
            lq_pl     <= 2'd0;
            lq_k      <= 2'd0;
            f_v       <= 1'b0;
            y_v1      <= 1'b0;
            y_v2      <= 1'b0;
            y_v3      <= 1'b0;
            f_y       <= 8'd0;
            f_cb      <= 8'd0;
            f_cr      <= 8'd0;
            gk        <= 2'd0;
            gp0       <= 16'd0;
            gp1       <= 16'd0;
            gp2       <= 16'd0;
            d_go      <= 3'd0;
            d_go_addr <= {AW{1'b0}};
            d_go_len  <= 32'd0;
            d_go_last <= 1'b0;
            d_go_scale <= 2'd0;
            w3        <= 64'd0;
            w4        <= 64'd0;
            m_fx      <= 1'b0;
            vy0       <= 32'd0;
            t_vq      <= 32'd0;
            r_shm1    <= 16'd0;
            d_pop     <= 3'd0;
            d_rel     <= 3'd0;
            d_rel_slot <= 4'd0;
            pic_valid <= 1'b0;
            pic_ended <= 1'b0;
            pic_dec   <= 2'd0;
            pic_slot  <= 4'd0;
            pic_fmt   <= 2'd0;
            pic_w     <= 12'd0;
            pic_h     <= 12'd0;
            pic_x0    <= 7'd0;
            pic_y0    <= 7'd0;
            pic_poc   <= 32'd0;
            pic_hit   <= 1'b0;
            derr_status <= 8'd0;
            derr_dec  <= 2'd0;
        end else if (rst_go) begin
            // A soft reset, once no request of the engine's is out. The
            // surfaces and the fence are kept; a program sets the
            // surfaces again after a reset anyway.
            state     <= S_IDLE;
            ret       <= S_IDLE;
            cmd_head  <= 13'd0;
            halted    <= 1'b0;
            err_code  <= 2'd0;
            err_at    <= 13'd0;
            fence_hit <= 1'b0;
            err_hit   <= 1'b0;
            flip_req  <= 1'b0;
            g_n       <= 16'd0;
            s1_v      <= 1'b0;
            s2_v      <= 1'b0;
            s2m_v     <= 1'b0;
            s3_v      <= 1'b0;
            s3v_v     <= 1'b0;
            s3a_v     <= 1'b0;
            s4_v      <= 1'b0;
            wb_v      <= 1'b0;
            pk_be     <= 8'd0;
            tv0       <= 1'b0;
            tv1       <= 1'b0;
            m_yuv     <= 1'b0;
            ld_ob     <= 1'b0;
            f_st      <= F_IDLE;
            w_s       <= 1'b0;
            r_s       <= 1'b0;
            full0     <= 1'b0;
            full1     <= 1'b0;
            c_k       <= 2'd0;
            c_i       <= 3'd0;
            yl_x0     <= 11'd0;
            cr_v      <= 1'b0;
            cr_row    <= 10'd0;
            cr_use    <= 1'b0;
            lq_v      <= 1'b0;
            lq_pl     <= 2'd0;
            lq_k      <= 2'd0;
            f_v       <= 1'b0;
            y_v1      <= 1'b0;
            y_v2      <= 1'b0;
            y_v3      <= 1'b0;
            d_go      <= 3'd0;
            d_pop     <= 3'd0;
            d_rel     <= 3'd0;
            pic_hit   <= 1'b0;
            // The decoders are reset with the engine: every slot is
            // theirs again.
            pic_valid <= 1'b0;
        end else begin
            fence_hit <= 1'b0;
            err_hit   <= 1'b0;
            flip_req  <= 1'b0;
            d_go      <= 3'd0;
            d_pop     <= 3'd0;
            d_rel     <= 3'd0;
            pic_hit   <= 1'b0;

            // ---- the YUV loader's conversion, whatever the state ----
            f_v  <= c_go;
            y_v1 <= f_v;
            y_v2 <= y_v1;
            y_v3 <= y_v2;
            f_y  <= c_ydw[{c_i, 3'b000} +: 8];
            f_cb <= (m_fmt == 2'd0) ? 8'd128 : c_cbdw[{c_byte, 3'b000} +: 8];
            f_cr <= (m_fmt == 2'd0) ? 8'd128 : c_crdw[{c_byte, 3'b000} +: 8];
            if (c_go) begin
                c_i <= c_i + 1'b1;
                if (c_i == 3'd7)
                    c_k <= c_done ? 2'd0 : c_k + 1'b1;
            end
            if (c_done)
                r_s <= !r_s;
            // A chunk buffer fills at its chunk's last doubleword and
            // empties at its last pixel: never the same one in a clock.
            full0 <= (full0 && !(c_done && !r_s)) || (f_done && !w_s);
            full1 <= (full1 && !(c_done && r_s))  || (f_done && w_s);

            // ---- the YUV loader's fetch ----
            lq_v  <= (f_st == F_RUN) && f_local;
            lq_pl <= f_pl;
            lq_k  <= f_k;
            case (f_st)
            F_SET: begin
                if (!(w_s ? full1 : full0)) begin
                    ld_a <= fa_dw;
                    f_pl <= f_nxt;
                    f_k  <= 2'd0;
                    f_st <= F_RUN;
                end
            end
            F_RUN: begin
                if (f_step) begin
                    ld_a <= ld_a + 1'b1;
                    f_k  <= f_k + 1'b1;
                    if (f_last && f_pl != 2'd0) begin
                        ld_a <= fa_dw;
                        f_pl <= f_nxt;
                        f_k  <= 2'd0;
                    end else if (f_last) begin
                        if (w_s) begin ny1 <= f_ny; sx1 <= yl_x[3]; end
                        else     begin ny0 <= f_ny; sx0 <= yl_x[3]; end
                        w_s  <= !w_s;
                        yl_x <= yl_x + {5'd0, f_ny, 3'b000};
                        yl_n <= yl_n - {{(LBW-2){1'b0}}, f_ny};
                        f_st <= (yl_n == {{(LBW-2){1'b0}}, f_ny}) ? F_IDLE : F_SET;
                    end
                end
            end
            default: ;
            endcase
            if (y_v3) begin
                gk <= gk + 1'b1;
                case (gk)
                2'd0: gp0 <= y_rgb;
                2'd1: gp1 <= y_rgb;
                2'd2: gp2 <= y_rgb;
                default: yk <= yk + 1'b1;
                endcase
            end

            // ---- the pipeline, whatever the state ----
            if (adv) begin
                s2_v  <= s1_v;
                s2m_v <= s2_v;
                s3_v  <= s2m_v;
                s3v_v <= s3_v;
                s3a_v <= s3v_v;
                s4_v  <= s3a_v;
                if (s4_v) begin
                    if (s4_emit) begin
                        pk_be <= 8'd0;
                        if (pk_ben != 8'd0) begin
                            wb_v  <= 1'b1;
                            wb_a  <= s4_da;
                            wb_d  <= pk_dn;
                            wb_be <= pk_ben;
                        end
                    end else begin
                        pk_d  <= pk_dn;
                        pk_be <= pk_ben;
                    end
                end
                if (state == S_RUN && g_n != 16'd0 && !m_fill) begin
                    s1_v    <= 1'b1;
                    s1_b0   <= g_i0[0];
                    s1_e0h  <= g_e0[1];
                    s1_o0h  <= g_o0[1];
                    s1_b1   <= g_i1[0];
                    s1_e1h  <= g_e1[1];
                    s1_o1h  <= g_o1[1];
                    s1_xs   <= g_xs;
                    s1_fx   <= g_fx;
                    s1_da   <= g_dptr[AW-1:3];
                    s1_ln   <= g_dptr[2:1];
                    s1_last <= (g_n == 16'd1);
                    s1_ol   <= g_ob[1:0];
                    g_ob    <= g_ob + 1'b1;
                    g_n     <= g_n - 1'b1;
                    g_ux    <= g_ux + {2'b00, g_step};
                    g_dptr  <= g_dptr + 2'd2;
                end else begin
                    s1_v <= 1'b0;
                end
            end
            if (in_write && e_ready)
                wb_v <= 1'b0;
            // FILL writes its colour a doubleword at a time, not through
            // the pipeline: the lanes from the next pixel's to the
            // doubleword's end or the line's, the next write ready in
            // the clock the last is answered.
            if (state == S_RUN && m_fill && g_n != 16'd0 && (!wb_v || (in_write && e_ready))) begin
                wb_v   <= 1'b1;
                wb_a   <= g_dptr[AW-1:3];
                wb_d   <= {4{m_colour}};
                wb_be  <= fl_be;
                g_n    <= g_n - {13'd0, fl_n};
                g_dptr <= g_dptr + {{(AW-4){1'b0}}, fl_n, 1'b0};
            end

            case (state)
            // ---- fetching ----
            S_IDLE: begin
                if (run && !rst_pend && cmd_head != cmd_tail) begin
                    state  <= S_FETCH;
                    fk     <= 3'd0;
                    cmd_at <= cmd_head;
                end
            end
            S_FETCH: begin
                if (in_fetch && e_ready) begin
                    cmd_head <= head_n;
                    case (fk)
                    3'd0: w0 <= e_rdata;
                    3'd1: w1 <= e_rdata;
                    3'd2: w2 <= e_rdata;
                    3'd3: w3 <= e_rdata;
                    default: w4 <= e_rdata;
                    endcase
                    if (fk == op_len)
                        state <= S_EXEC;
                    else
                        fk <= fk + 1'b1;
                end
            end
            S_EXEC: begin
                m_fill <= (op == OP_FILL);
                m_copy <= (op == OP_COPY) || (op == OP_BLEND);
                m_yuv  <= ON && (op == OP_YUV) && d_ok;
                m_bil  <= ((op == OP_SCALE) && w0[9]) || ((op == OP_YUV) && w0[10]);
                m_key  <= (op == OP_COPY || op == OP_SCALE) && w0[8];
                m_blend <= ((op == OP_COPY || op == OP_SCALE || op == OP_YUV) && w0[32])
                           || (op == OP_BLEND);
                m_two  <= (op == OP_BLEND);
                m_fx   <= (op == OP_SCALE || op == OP_YUV) && w0[33];
                m_alpha <= {1'b0, w0[47:40]} + {8'd0, w0[47]};
                m_beta <= 9'd256 - ({1'b0, w0[47:40]} + {8'd0, w0[47]});
                m_slot <= q_slot;
                m_dsel <= d_one;
                m_fmt  <= q_fmt;
                m_mat  <= w0[17:16];
                p_w    <= q_w;
                p_h    <= q_h;
                p_x0   <= q_x0;
                p_y0   <= q_y0;
                m_fb   <= q_fbase;
                m_colour <= w0[31:16];
                cx <= {{2{w1[15]}}, w1[15:0]};
                cy <= {{2{w1[31]}}, w1[31:16]};
                cw <= {2'b00, w1[47:32]};
                ch <= {2'b00, w1[63:48]};
                case (op)
                OP_NOP: state <= S_IDLE;
                OP_DST: begin
                    d_base   <= w0[32 +: AW];
                    d_stride <= w1[15:0];
                    d_w      <= w1[31:16];
                    d_h      <= w1[47:32];
                    state    <= S_IDLE;
                end
                OP_SRC: begin
                    s_base   <= w0[32 +: AW];
                    s_stride <= w1[15:0];
                    s_w      <= w1[31:16];
                    s_h      <= w1[47:32];
                    state    <= S_IDLE;
                end
                OP_FILL: begin
                    qx   <= {{2{w1[15]}}, w1[15:0]};
                    qy   <= {{2{w1[31]}}, w1[31:16]};
                    lw_s <= {2'b00, d_w};
                    lh_s <= {2'b00, d_h};
                    state <= S_C1;
                end
                OP_COPY: begin
                    qx   <= {{2{w2[15]}}, w2[15:0]};
                    qy   <= {{2{w2[31]}}, w2[31:16]};
                    lw_s <= {2'b00, s_w};
                    lh_s <= {2'b00, s_h};
                    state <= S_C1;
                end
                OP_SCALE: state <= S_K1;
                OP_SRC2: begin
                    b_base   <= w0[32 +: AW];
                    b_stride <= w1[15:0];
                    b_w      <= w1[31:16];
                    b_h      <= w1[47:32];
                    state    <= S_IDLE;
                end
                OP_BLEND: begin
                    qx   <= {{2{w2[15]}}, w2[15:0]};
                    qy   <= {{2{w2[31]}}, w2[31:16]};
                    bx   <= {{2{w2[47]}}, w2[47:32]};
                    by   <= {{2{w2[63]}}, w2[63:48]};
                    lw_s <= {2'b00, s_w};
                    lh_s <= {2'b00, s_h};
                    state <= S_C1;
                end
                OP_FLIP: begin
                    flip_req  <= 1'b1;
                    flip_base <= w0[33 +: AW-1];
                    state     <= w0[8] ? S_WFLIP : S_IDLE;
                end
                OP_VSYNC: state <= S_WVS;
                OP_FENCE: begin
                    fence     <= w0[63:32];
                    fence_hit <= 1'b1;
                    state     <= S_IDLE;
                end
                OP_DSTART, OP_DWAIT: begin
                    if (!d_ok) begin
                        err_code <= E_NODEC;
                        state    <= S_ERR;
                    end else begin
                        state    <= (op == OP_DSTART) ? S_DS : S_DW;
                    end
                end
                OP_DREL: begin
                    if (!d_ok) begin
                        err_code <= E_NODEC;
                        state    <= S_ERR;
                    end else if (s_bad) begin
                        err_code <= E_SLOT;
                        state    <= S_ERR;
                    end else begin
                        if (!s_none) begin
                            d_rel      <= d_one;
                            d_rel_slot <= q_slot;
                        end
                        state <= S_IDLE;
                    end
                end
                OP_YUV: begin
                    if (!d_ok) begin
                        err_code <= E_NODEC;
                        state    <= S_ERR;
                    end else if (s_bad) begin
                        err_code <= E_SLOT;
                        state    <= S_ERR;
                    end else begin
                        state    <= s_none ? S_IDLE : S_K1;
                    end
                end
                default: begin
                    err_code <= E_OPCODE;
                    state    <= S_ERR;
                end
                endcase
            end
            S_ERR: begin
                if (!halted) begin
                    halted  <= 1'b1;
                    err_hit <= 1'b1;
                    err_at  <= cmd_at;
                end
            end
            S_WFLIP: if (taken) state <= S_IDLE;
            S_WVS:   if (vsync) state <= S_IDLE;

            // ---- the decoders ----
            S_DS: begin
                // A chunk once the decoder has taken the one before.
                if (!dfet4[w_dec] && !drst4[w_dec]) begin
                    if (w1[31:0] != 32'd0)
                        d_go <= d_one;
                    d_go_addr <= w0[32 +: AW];
                    d_go_len  <= w1[31:0];
                    d_go_last <= w0[12];
                    d_go_scale <= w0[14:13];
                    state     <= S_IDLE;
                end
            end
            S_DW: begin
                // A picture first, then a refusal, then the end.
                if (dvis4[w_dec]) begin
                    d_pop     <= d_one;
                    pic_valid <= 1'b1;
                    pic_ended <= 1'b0;
                    pic_dec   <= w_dec;
                    pic_slot  <= v_slot;
                    pic_fmt   <= v_fmt;
                    pic_w     <= v_w;
                    pic_h     <= v_h;
                    pic_x0    <= v_x0;
                    pic_y0    <= v_y0;
                    pic_poc   <= v_poc;
                    pic_hit   <= 1'b1;
                    state     <= S_IDLE;
                end else if (dref4[w_dec]) begin
                    derr_status <= q_status;
                    derr_dec    <= w_dec;
                    err_code    <= E_REFUSED;
                    state       <= S_ERR;
                end else if (ddone4[w_dec]) begin
                    pic_valid <= 1'b0;
                    pic_ended <= 1'b1;
                    pic_dec   <= w_dec;
                    pic_hit   <= 1'b1;
                    state     <= S_IDLE;
                end
            end

            // ---- FILL and COPY: clip ----
            S_C1: begin
                ox <= (mx1 > 0) ? mx1 : 18'sd0;
                oy <= (my1 > 0) ? my1 : 18'sd0;
                state <= S_C2;
            end
            S_C2: begin
                bx <= bx + ox;
                by <= by + oy;
                cx <= cx + ox;
                qx <= qx + ox;
                cw <= cw - ox;
                cy <= cy + oy;
                qy <= qy + oy;
                ch <= ch - oy;
                state <= S_C3;
            end
            // The limits registered, then compared: as one clock the
            // differences, two minima and the comparison into cw and ch
            // were a late routed path (10.32 ns).
            S_C3: begin
                ox <= mw1;
                oy <= mh1;
                state <= S_C3B;
            end
            S_C3B: begin
                if (ox < cw) cw <= ox;
                if (oy < ch) ch <= oy;
                state <= S_C4;
            end
            S_C4: begin
                if (cw <= 0 || ch <= 0) begin
                    state <= S_IDLE;
                end else if (m_copy) begin
                    mul_a <= cy[15:0];
                    mul_b <= {14'd0, d_stride};
                    state <= S_D1;
                end else begin
                    rev   <= 1'b0;
                    ro    <= 16'd0;
                    rows  <= ch[15:0];
                    state <= S_ROW;
                end
            end
            // Which way: backwards if the destination starts higher.
            S_D1: begin
                mul_a <= qy[15:0];
                mul_b <= {14'd0, s_stride};
                state <= S_D2;
            end
            S_D2: begin
                drow  <= d_base + mul_p[AW-1:0] + cx2;
                state <= S_D3;
            end
            S_D3: begin
                srow  <= s_base + mul_p[AW-1:0] + qx2;
                state <= S_GO;
            end
            S_GO: begin
                rev   <= drow > srow;
                ro    <= (drow > srow) ? ch[15:0] - 1'b1 : 16'd0;
                rows  <= ch[15:0];
                tv0   <= 1'b0;
                state <= S_ROW;
            end
            // ---- a line of FILL or COPY ----
            S_ROW: begin
                mul_a <= cy[15:0] + ro;
                mul_b <= {14'd0, d_stride};
                state <= S_RA;
            end
            S_RA: begin
                mul_a <= qy[15:0] + ro;
                mul_b <= {14'd0, s_stride};
                state <= S_RB;
            end
            S_RB: begin
                drow  <= d_base + mul_p[AW-1:0] + cx2;
                if (!m_copy) begin
                    seg_s <= 18'd0;
                    seg_n <= cw;
                end else if (!rev) begin
                    seg_s <= 18'd0;
                    seg_n <= (cw < SEGN) ? cw : SEGN;
                end else begin
                    seg_s <= (cw > SEGN) ? cw - SEGN : 18'd0;
                    seg_n <= (cw > SEGN) ? SEGN : cw;
                end
                state <= S_SEG;
            end
            S_SEG: begin
                // mul_p is the source line's offset now.
                if (m_copy) begin
                    ld_addr <= s_base + mul_p[AW-1:0] + qx2 + seg2;
                    ld_n    <= seg_n;
                    ld_buf  <= 1'b0;
                    ld_ob   <= 1'b0;
                    ret     <= m_blend ? S_OB0 : S_RUN;
                    state   <= S_LDSET;
                end else begin
                    state <= S_RUN;
                end
                g_n    <= seg_n[15:0];
                g_ux   <= 32'd32768;
                g_step <= 30'd65536;
                g_dptr <= drow + seg2;
                r_p    <= 1'b0;
                ysame  <= 1'b1;
                fy     <= 8'd0;
                fy0    <= 9'd256;
                r_swm1 <= 16'hFFFF;
            end
            S_NEXT: begin
                if (!rev && seg_s + seg_n < cw) begin
                    seg_s <= seg_s + seg_n;
                    seg_n <= (cw - seg_s - seg_n < SEGN) ? cw - seg_s - seg_n : SEGN;
                    mul_a <= qy[15:0] + ro;
                    mul_b <= {14'd0, s_stride};
                    state <= S_SEG;
                end else if (rev && seg_s != 18'd0) begin
                    seg_s <= (seg_s > SEGN) ? seg_s - SEGN : 18'd0;
                    seg_n <= (seg_s > SEGN) ? SEGN : seg_s;
                    mul_a <= qy[15:0] + ro;
                    mul_b <= {14'd0, s_stride};
                    state <= S_SEG;
                end else if (rows == 16'd1) begin
                    state <= S_IDLE;
                end else begin
                    rows  <= rows - 1'b1;
                    ro    <= rev ? ro - 1'b1 : ro + 1'b1;
                    state <= S_ROW;
                end
            end

            // ---- loading a row buffer ----
            S_LDSET: begin
                ld_a     <= ld_addr[AW-1:3];
                ld_k     <= {(LBW+1){1'b0}};
                ld_words <= ld_sum[LBW+2:2];
                if (ld_ob)       g_ob <= {{(LBA-2){1'b0}}, ld_addr[2:1]};
                else if (ld_buf) bo1 <= {1'b0, ld_addr[2:1]};
                else             bo0 <= {1'b0, ld_addr[2:1]};
                state    <= S_LOAD;
            end

            // ---- loading a row buffer from a decoded picture ----
            S_YS: begin
                yl_x     <= {qx[10:3], 3'b000};
                yl_n     <= yl_sum[LBW+2:3];
                yk       <= {(LBW+1){1'b0}};
                gk       <= 2'd0;
                if (ld_buf) bo1 <= qx[2:0];
                else        bo0 <= qx[2:0];
                yl_x0    <= {qx[10:3], 3'b000};
                cr_use   <= (m_fmt == 2'd1) && cr_v && (cr_row == yl_y[10:1]);
                cr_v     <= (m_fmt == 2'd1);
                cr_row   <= yl_y[10:1];
                f_st     <= F_SET;
                state    <= S_YL;
            end
            S_YL: begin
                // Fetched, converted and written.
                if (f_st == F_IDLE && !full0 && !full1 && y_empty)
                    state <= ret;
            end
            S_LOAD: begin
                if (e_ready) begin
                    ld_a <= ld_a + 1'b1;
                    ld_k <= ld_k + 1'b1;
                    if (ld_k + 1'b1 == ld_words)
                        state <= ret;
                end
            end

            // ---- a run ----
            S_RUN: begin
                if (run_done)
                    state <= m_fill || m_copy ? S_NEXT : S_TN;
            end

            // ---- SCALE: checks, steps, clip ----
            S_K1: begin
                cr_v   <= 1'b0;
                m_sb   <= m_fb + sb_off[AW-4:0];
                sw <= w2[47:32];
                sh <= w2[63:48];
                qx <= k_sx;
                qy <= k_sy;
                r_swm1 <= w2[47:32] - 1'b1;
                r_shm1 <= w2[63:48] - 1'b1;
                if (w1[47:32] == 16'd0 || w1[63:48] == 16'd0 ||
                    w2[47:32] == 16'd0 || w2[63:48] == 16'd0) begin
                    state <= S_IDLE;
                end else if (k_out) begin
                    err_code <= E_OUTSIDE;
                    state    <= S_ERR;
                end else if (k_wide) begin
                    err_code <= E_WIDE;
                    state    <= S_ERR;
                end else if (m_fx) begin
                    step_x <= w4[29:0];
                    step_y <= w4[61:32];
                    state  <= S_K3;
                end else begin
                    dv_q  <= {w2[47:32], 16'd0};
                    dv_r  <= 16'd0;
                    dv_d  <= w1[47:32];
                    dv_c  <= 6'd32;
                    state <= S_DIVX;
                end
            end
            S_DIVX: begin
                if (dv_c != 6'd0) begin
                    dv_r <= dv_ge ? dv_t[15:0] - dv_d : dv_t[15:0];
                    dv_q <= {dv_q[30:0], dv_ge};
                    dv_c <= dv_c - 1'b1;
                end else begin
                    step_x <= dv_q[29:0];
                    dv_q   <= {sh, 16'd0};
                    dv_r   <= 16'd0;
                    dv_d   <= ch[15:0];
                    dv_c   <= 6'd32;
                    state  <= S_DIVY;
                end
            end
            S_DIVY: begin
                if (dv_c != 6'd0) begin
                    dv_r <= dv_ge ? dv_t[15:0] - dv_d : dv_t[15:0];
                    dv_q <= {dv_q[30:0], dv_ge};
                    dv_c <= dv_c - 1'b1;
                end else begin
                    step_y <= dv_q[29:0];
                    state  <= S_K3;
                end
            end
            // The clip's right and bottom limits registered, then
            // compared: as one clock, through the state's next value,
            // they were a late routed path (10.25 ns).
            S_K3: begin
                ox    <= k_i1;
                oy    <= k_j1;
                state <= S_K4;
            end
            S_K4: begin
                vy0 <= {2'b00, step_y[29:1]} + (m_fx ? w3[63:32] : 32'd0)
                       - (m_bil ? 32'd32768 : 32'd0);
                i0 <= k_i0[15:0];
                j0 <= k_j0[15:0];
                i1 <= ox[15:0];
                j1 <= oy[15:0];
                if (ox <= k_i0 || oy <= k_j0) begin
                    state <= S_IDLE;
                end else begin
                    mul_a <= k_i0[15:0];
                    mul_b <= step_x;
                    state <= S_K5;
                end
            end
            S_K5: state <= S_K6;
            S_K6: begin
                ux0 <= {2'b00, step_x[29:1]} + mul_p[31:0] + (m_fx ? w3[31:0] : 32'd0);
                jj  <= j0;
                tv0 <= 1'b0;
                tv1 <= 1'b0;
                state <= S_T1;
            end
            // ---- SCALE: a destination row ----
            S_T1: begin
                mul_a <= jj;
                mul_b <= step_y;
                state <= S_T2;
            end
            S_T2: state <= S_T3;
            S_T3: begin
                t_vq  <= t_uy;
                state <= S_T3C;
            end
            S_T3C: begin
                ya    <= t_ya;
                ysame <= t_same;
                fy    <= m_bil ? t_v[15:8] : 8'd0;
                fy0   <= 9'd256 - (m_bil ? {1'b0, t_v[15:8]} : 9'd0);
                r_p   <= t_ya[0];
                state <= S_T3A;
            end
            // The row's address from the register: t_ya's clamp and the
            // sum into the multiplier are then two clocks, not one.
            S_T3A: begin
                mul_a <= qy[15:0] + ya;
                mul_b <= {14'd0, s_stride};
                state <= S_W3;
            end
            S_W3: state <= S_T3B;
            S_T3B: begin
                // The top row, into the buffer of its parity, unless it
                // is there.
                if (ya[0] ? t_hit1 : t_hit0) begin
                    state <= S_T4;
                end else begin
                    if (ya[0]) begin tag1 <= ya; tv1 <= 1'b1; end
                    else       begin tag0 <= ya; tv0 <= 1'b1; end
                    ld_addr <= s_base + mul_p[AW-1:0] + qx2;
                    ld_n    <= {2'b00, sw};
                    ld_buf  <= ya[0];
                    ld_ob   <= 1'b0;
                    yl_y    <= qy[10:0] + ya[10:0];
                    ret     <= S_T4;
                    state   <= (ON && m_yuv) ? S_YS : S_LDSET;
                end
            end
            S_T4: begin
                mul_a <= qy[15:0] + ya1;
                mul_b <= {14'd0, s_stride};
                state <= S_W4;
            end
            S_W4: state <= S_T4B;
            S_T4B: begin
                // The bottom row, into the other buffer.
                if (ysame || t_hitq) begin
                    state <= S_T5;
                end else begin
                    if (ya[0]) begin tag0 <= ya1; tv0 <= 1'b1; end
                    else       begin tag1 <= ya1; tv1 <= 1'b1; end
                    ld_addr <= s_base + mul_p[AW-1:0] + qx2;
                    ld_n    <= {2'b00, sw};
                    ld_buf  <= !ya[0];
                    ld_ob   <= 1'b0;
                    yl_y    <= qy[10:0] + ya1[10:0];
                    ret     <= S_T5;
                    state   <= (ON && m_yuv) ? S_YS : S_LDSET;
                end
            end
            S_T5: begin
                mul_a <= cy[15:0] + jj;
                mul_b <= {14'd0, d_stride};
                state <= S_W5;
            end
            S_W5: state <= S_T6;
            S_T6: begin
                g_n    <= i1 - i0;
                g_ux   <= ux0 - (m_bil ? 32'd32768 : 32'd0);
                g_step <= step_x;
                g_dptr <= d_base + mul_p[AW-1:0] + cxi2;
                state  <= m_blend ? S_OB0 : S_RUN;
            end
            // ---- the operand row of a blend: the destination's pixels
            // the run will write, or BLEND's second source ----
            S_OB0: begin
                if (m_two) begin
                    mul_a <= by[15:0] + ro;
                    mul_b <= {14'd0, b_stride};
                    state <= S_OB1;
                end else begin
                    ld_addr <= g_dptr;
                    ld_n    <= {2'b00, g_n};
                    ld_ob   <= 1'b1;
                    ret     <= S_RUN;
                    state   <= S_LDSET;
                end
            end
            S_OB1: state <= S_OB2;
            S_OB2: begin
                ld_addr <= b_base + mul_p[AW-1:0] + bx2 + seg2;
                ld_n    <= {2'b00, g_n};
                ld_ob   <= 1'b1;
                ret     <= S_RUN;
                state   <= S_LDSET;
                // The source line's offset again, for the next segment.
                mul_a   <= qy[15:0] + ro;
                mul_b   <= {14'd0, s_stride};
            end
            S_TN: begin
                if (jj + 1'b1 == j1) begin
                    state <= S_IDLE;
                end else begin
                    jj    <= jj + 1'b1;
                    state <= S_T1;
                end
            end
            default: state <= S_IDLE;
            endcase
        end
    end
endmodule
