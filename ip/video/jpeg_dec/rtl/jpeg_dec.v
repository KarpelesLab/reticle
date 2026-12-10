// jpeg_dec — a baseline JPEG decoder: a byte stream of JPEG images in
// (one, or a Motion JPEG run of them), each picture in SDRAM through an
// `sdram_burst` client port, and the order to show them in.
//
// What it decodes
//   ITU-T T.81 sequential DCT with Huffman coding at eight bits a sample
//   (SOF0, and SOF1 within the same limits): one component, or three
//   with the first sampled 1x1, 2x1 or 2x2 and the other two 1x1 —
//   4:4:4, 4:2:2 and 4:2:0 — in one interleaved scan; DQT (eight-bit
//   tables 0 to 3), DHT (tables 0 and 1 of each class), DRI and the RST
//   markers, byte stuffing, fill bytes, and any APPn, COM or other
//   segment skipped by its length.
//
// What it refuses
//   Each with a sticky bit of `status`, the image skipped to the next
//   SOI and never shown, so nothing is decoded wrong:
//     [0] a frame it does not decode: progressive, lossless, hierarchical
//         or arithmetic (SOF2, 3, 5-7, 9-11, 13-15, DAC);
//     [1] a sample precision other than 8, or a sixteen-bit DQT;
//     [2] a layout it does not decode: other than 1 or 3 components,
//         another sampling, a scan that is not all the components
//         interleaved (several scans), spectral selection or successive
//         approximation fields not 0, 63, 0, Huffman table ids above 1,
//         a height of 0 (DNL), a second scan;
//     [3] a picture larger than the frame layout (`TW`, `TH`) holds;
//     [4] corrupt entropy-coded data: a code no table has, a run past
//         the 64th coefficient, an undefined table, another marker where
//         a RST was due, a DHT that overflows;
//     [5] a RST out of sequence (counted, not refused: decoding goes on).
//
// The picture
//   Written through `blk_wr` into `frame_addr`'s layout in a slot of its
//   own: the luma plane at 1x, the chroma planes at their own resolution
//   (`TW` x `TH` luma tiles, `ceil(TW/2)` x `ceil(TH/2)` chroma tiles, so
//   a 4:4:4 or 4:2:2 picture must fit the chroma planes too, which [3]
//   checks). Whole blocks, so up to the MCU boundary. A greyscale
//   picture's chroma planes are written with 128 at 4:2:0, so that a
//   display reading 4:2:0 shows grey. `disp_*` offers a picture once its
//   last row is accepted by the port; `disp_w`, `disp_h` and `disp_fmt`
//   (0 grey, 1 4:2:0, 2 4:2:2, 3 4:4:4) describe it, and `disp_poc`
//   counts the pictures offered. The display takes a slot with
//   `disp_ready` and gives it back on `rel_valid`; a slot the display
//   holds is never written. Port 1 (reads) is not used: its outputs are
//   zero, so the two ports are packed as `h264_dec` packs them.
//
// How
//   Header bytes are read one at a time from `in_byte`. After an SOS, a
//   front end removes stuffing and stops at a marker, feeding `bitwin`;
//   Huffman codes are found a length a cycle against MAXCODE (F.2.2.3),
//   the symbol read from a block RAM while the code is consumed, the
//   magnitude bits the cycle after (F.2.2.1, F.2.2.2), and each level goes
//   through `coef_iq` into `idct8`. Rows come out of `idct8`, get 128
//   added (`row_add`) and go to `blk_wr`.
//
// A fraction of the size
//   With `REDUCED` = 1, `scale` asks for the picture at 1/1, 1/2, 1/4 or
//   1/8 of its size (0 to 3). It is sampled at each image's SOI and takes
//   effect when that image's scan starts, so a Motion JPEG stream may
//   change it between images. At 1/2, 1/4 and 1/8 each block becomes 4x4,
//   2x2 or 1 sample through `idct_red` in place of `idct8`, written by
//   `row_wr` in place of `blk_wr`; each output sample is the average of
//   the block's inverse DCT over the s x s samples it stands for, from all
//   64 coefficients. Each plane is then ceil(its size / s) across and down, so
//   chroma stays at half or full luma resolution; `disp_w` and `disp_h`
//   are the scaled luma size; the picture is written at the top left of
//   its slot and [3] checks the scaled picture against `TW`, `TH`, so a
//   layout of screen size holds a photo many times larger. `REDUCED` = 0
//   builds none of it and ignores `scale`.
module jpeg_dec #(
    parameter TW      = 40,
    parameter TH      = 23,
    parameter NSLOT   = 4,
    parameter REDUCED = 0
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire [7:0]  in_byte,
    input  wire        in_valid,
    input  wire        in_last,
    output wire        in_ready,
    output wire [1:0]  cmd_valid,
    input  wire [1:0]  cmd_ready,
    output wire [1:0]  cmd_we,
    output wire [47:0] cmd_addr,
    output wire [7:0]  cmd_len,
    output wire [1:0]  wr_valid,
    input  wire [1:0]  wr_ready,
    output wire [31:0] wr_data,
    output wire [3:0]  wr_be,
    input  wire [1:0]  rd_valid,
    input  wire [31:0] rd_data,
    input  wire [1:0]  rd_last,
    output reg         disp_valid,
    input  wire        disp_ready,
    output reg  [3:0]  disp_frame,
    output reg  [31:0] disp_poc,
    output reg  [11:0] disp_w,
    output reg  [11:0] disp_h,
    output reg  [1:0]  disp_fmt,
    input  wire        rel_valid,
    input  wire [3:0]  rel_frame,
    output reg  [7:0]  status,
    // 0: 1/1, 1: 1/2, 2: 1/4, 3: 1/8 (REDUCED = 1 only).
    input  wire [1:0]  scale
);
    localparam CTW = (TW + 1) / 2;
    localparam CTH = (TH + 1) / 2;
    // A block's place, in blocks: at 1/1 a picture the layout holds is at
    // most 4 * 64 = 256 blocks across, at 1/8 eight times that.
    localparam BXW  = (REDUCED != 0) ? 11 : 8;
    localparam TAGW = 2 + 2 * BXW;

    // ------------------------------------------------------------------
    // States
    // ------------------------------------------------------------------
    localparam [4:0] H_SEEK  = 5'd0,   // looking for 0xFF
                     H_MARK  = 5'd1,   // the byte after 0xFF
                     H_DISP  = 5'd2,   // a marker the entropy front end found
                     H_LEN1  = 5'd3,
                     H_LEN2  = 5'd4,
                     H_SKIP  = 5'd5,
                     H_SOF   = 5'd6,
                     H_SOFCK = 5'd7,
                     H_DQT   = 5'd8,
                     H_DHT   = 5'd9,
                     H_DRI   = 5'd10,
                     H_SOS   = 5'd11,
                     H_SLOT  = 5'd12,
                     H_EOI   = 5'd13,
                     E_BLK   = 5'd14,
                     E_HLEN  = 5'd15,
                     E_HVAL  = 5'd16,
                     E_HMAG  = 5'd17,
                     E_BEND  = 5'd18,
                     E_RST   = 5'd19,
                     E_END   = 5'd20,
                     E_HSLOW = 5'd21;  // E_HMAG near a marker, with fewer than 16 bits left

    reg [4:0]  st;
    reg [7:0]  mk;          // the marker being handled
    reg [15:0] seglen;      // bytes left in the segment
    reg [8:0]  bi;          // byte index within a part of a segment
    reg        img_skip;    // skip to the next SOI
    reg        frame_ok;    // an accepted SOF in this image
    reg        scan_done;   // its scan decoded without error

    wire st_ent   = (st >= E_BLK);
    wire hdr_take = in_valid & in_ready & ~st_ent;
    wire [7:0] b  = in_byte;

    // ------------------------------------------------------------------
    // Frame and scan parameters
    // ------------------------------------------------------------------
    reg [15:0] fy, fx;       // Y and X as the SOF gives them
    reg [1:0]  nf;           // 1 or 3 once accepted
    reg [7:0]  cid0, cid1, cid2;
    reg [7:0]  hv0, hv1, hv2; // each component's H|V as the SOF gives it
    reg [1:0]  tq0, tq1, tq2;
    reg        tq_bad;
    reg [1:0]  fmt;          // 0 grey, 1 4:2:0, 2 4:2:2, 3 4:4:4
    reg        h2, v2;       // component 0 is 2 blocks wide, 2 high in an MCU
    reg        ch2, cv2;     // the chroma components are
    reg [BXW:0] mcux, mcuy;  // MCUs across and down, at most 2^BXW
    reg [1:0]  sc_soi;       // `scale` as the image's SOI found it
    reg [1:0]  sc;           // the scale of the scan being decoded
    // Without the reduced paths both are the constant 0, so nothing of
    // them is built.
    wire [1:0]  scr     = (REDUCED != 0) ? sc : 2'd0;
    wire [1:0]  scs     = (REDUCED != 0) ? sc_soi : 2'd0;
    wire        full_sz = (scr == 2'd0);      // idct8 and 8x8 blocks
    reg [15:0] dri;
    reg [1:0]  td0, td1, td2, ta0, ta1, ta2;   // {class, id} = {0/1, Td/Ta}
    reg [3:0]  tdef;         // Huffman tables defined: {AC1, AC0, DC1, DC0}

    // Width and height in blocks and the fit check (H_SOFCK).
    wire [12:0] bw = fx[15:3] + {12'd0, fx[2:0] != 3'd0};   // ceil(X/8)
    wire [12:0] bh = fy[15:3] + {12'd0, fy[2:0] != 3'd0};
    wire [12:0] mx = h2 ? ((bw + 13'd1) >> 1) : bw;           // MCUs across
    wire [12:0] my = v2 ? ((bh + 13'd1) >> 1) : bh;
    wire [13:0] lw = h2 ? {mx, 1'b0} : {1'b0, mx};             // luma blocks across, whole MCUs
    wire [13:0] lh = v2 ? {my, 1'b0} : {1'b0, my};
    wire [13:0] cw = ch2 ? {mx, 1'b0} : {1'b0, mx};            // chroma blocks across
    wire [13:0] chh = cv2 ? {my, 1'b0} : {1'b0, my};
    // The picture's size at its scale: ceil(X / s), ceil(Y / s).
    wire [16:0] fxs = ({1'b0, fx} + ((17'd1 << scr) - 17'd1)) >> scr;
    wire [16:0] fys = ({1'b0, fy} + ((17'd1 << scr) - 17'd1)) >> scr;
    // At 1/s a block is 8/s samples, so the layout holds s times as many.
    wire [13:0] lim_lw = (scs == 2'd0) ? 4 * TW  : (scs == 2'd1) ? 8 * TW  :
                         (scs == 2'd2) ? 16 * TW : 32 * TW;
    wire [13:0] lim_lh = (scs == 2'd0) ? 4 * TH  : (scs == 2'd1) ? 8 * TH  :
                         (scs == 2'd2) ? 16 * TH : 32 * TH;
    wire [13:0] lim_cw = (scs == 2'd0) ? 4 * CTW  : (scs == 2'd1) ? 8 * CTW  :
                         (scs == 2'd2) ? 16 * CTW : 32 * CTW;
    wire [13:0] lim_ch = (scs == 2'd0) ? 4 * CTH  : (scs == 2'd1) ? 8 * CTH  :
                         (scs == 2'd2) ? 16 * CTH : 32 * CTH;
    wire fits = (lw <= lim_lw) && (lh <= lim_lh) &&
                ((nf == 2'd1) || ((cw <= lim_cw) && (chh <= lim_ch)));

    // ------------------------------------------------------------------
    // Huffman tables. htab[{t, l-1}] = {valid, MAXCODE, VALPTR - MINCODE}
    // for t = {class, id}; hval[{t, index}] = HUFFVAL.
    // ------------------------------------------------------------------
    reg [24:0] htab [0:63];
    reg [7:0]  hval [0:1023];
    reg [1:0]  ht_t;          // table being defined
    reg [16:0] ht_code;       // the next code at this length
    reg [8:0]  ht_k;          // codes so far, at most 256
    reg [4:0]  ht_l;          // the length whose count comes next
    reg        ht_vals;       // reading HUFFVAL
    reg        ht_bad;

    wire [16:0] ht_sum  = ht_code + {9'd0, b};
    wire [16:0] ht_lim  = 17'd1 << ht_l;
    wire        ht_we   = hdr_take & (st == H_DHT) & (bi != 9'd0) & ~ht_vals;
    wire [16:0] ht_max  = ht_sum - 17'd1;
    wire [7:0]  ht_off  = ht_k[7:0] - ht_code[7:0];
    always @(posedge clk) begin
        if (ht_we) htab[{ht_t, ht_l[3:0] - 4'd1}] <= {b != 8'd0, ht_max[15:0], ht_off};
        if (hdr_take & (st == H_DHT) & ht_vals) hval[{ht_t, bi[7:0]}] <= b;
    end

    // ------------------------------------------------------------------
    // The entropy front end and the window
    // ------------------------------------------------------------------
    reg        fe_ff;         // the last byte was 0xFF
    reg        mk_seen;       // stopped at a marker
    reg [7:0]  mk_ent;
    wire       w_ready;
    wire [31:0] peek;
    wire [6:0]  wcount;
    reg  [5:0]  wskip;
    reg         wclr;
    wire fe_on   = st_ent & ~mk_seen;
    wire [7:0] mbyte = (st == H_DISP) ? mk_ent : b;
    wire fe_take = in_valid & fe_on & w_ready;
    wire fe_push = fe_take & (fe_ff ? (b == 8'h00) : (b != 8'hFF));
    wire [7:0] fe_byte = fe_ff ? 8'hFF : b;

    // No skip here is ever past the window (E_HLEN sees the code is there,
    // E_HMAG has 16 bits or E_HSLOW checks, E_RST asks at most `count`), so
    // the window need not check.
    bitwin #(.SAT(0)) u_win (
        .clk(clk), .rst_n(rst_n), .clr(wclr),
        .in_byte(fe_byte), .in_valid(fe_push), .in_ready(w_ready),
        .peek(peek), .count(wcount), .skip(wskip)
    );

    // ------------------------------------------------------------------
    // The block loop's registers
    // ------------------------------------------------------------------
    reg [BXW-1:0] mcu_x, mcu_y;
    reg [1:0]  comp;
    reg [1:0]  blk;          // block within component 0's H x V
    reg [11:0] pred0, pred1, pred2;
    reg [15:0] rst_left;
    reg [2:0]  rst_m;
    reg        ac;           // decoding an AC symbol (else DC)
    reg [6:0]  kk;           // the next scan position, 0..64
    reg [4:0]  hl;           // code length being tried
    reg [1:0]  ht;           // table in use
    reg [7:0]  hidx;
    reg [1:0]  drain;
    reg        blk_live;     // coefficients of a block are in idct8
    reg        abort;
    reg [BXW-1:0] bx, by;    // the block's place, in blocks

    // The table entry for the length being tried, and the code it would be.
    wire [24:0] he   = htab[{ht, hl[3:0] - 4'd1}];
    wire [15:0] code = peek[31:16] >> (5'd16 - hl);
    wire        hit  = he[24] & (code <= he[23:8]);
    // Held from the cycle the code is found, so that the symbol stays on
    // hval_q while E_HMAG or E_HSLOW waits, the code already consumed.
    always @(posedge clk) if (st == E_HLEN) hidx <= code[7:0] + he[7:0];
    reg [7:0] hval_q;
    always @(posedge clk) hval_q <= hval[{ht, hidx}];
    wire [7:0] rs = hval_q;

    // The magnitude: S bits after the code (F.2.2.4, EXTEND of F.2.2.1).
    // E_HVAL consumes the code, so they are at the top of the window in
    // E_HMAG; E_HVAL waits until 16 bits are left beyond the code (or the
    // front end has stopped at a marker), so E_HMAG has its S bits with no
    // comparison after the symbol's read. As first written E_HMAG consumed
    // code and magnitude together, `hl` + S checked against the window
    // in the clock the symbol arrived from block RAM: with the aligned
    // window that was the decoder's latest path, 11.3 ns of 10.
    wire [3:0]  ssss  = rs[3:0];
    wire [3:0]  rrrr  = ac ? rs[7:4] : 4'd0;
    wire [11:0] vbits = (ssss == 4'd0) ? 12'd0 : (peek[31:20] >> (5'd12 - {1'b0, ssss}));
    wire [11:0] vmax  = (12'd1 << ssss) - 12'd1;
    wire [11:0] value = (ssss == 4'd0) ? 12'd0 : (peek[31] ? vbits : vbits - vmax);
    wire        rich  = (wcount >= 7'd16);
    wire        sbad  = (ac && ssss > 4'd10) || (!ac && rs > 8'd11);
    reg         mag_ok;        // E_HSLOW: the window holds the S bits
    wire        mag_go = ((st == E_HMAG) & rich & ~sbad) | ((st == E_HSLOW) & mag_ok);
    wire        code_go = (st == E_HVAL) & ((wcount >= {1'b0, hl} + 7'd16) | mk_seen);

    wire [11:0] pred_c = (comp == 2'd0) ? pred0 : (comp == 2'd1) ? pred1 : pred2;
    wire [11:0] dc_new = pred_c + value;
    wire [1:0]  tq_c   = (comp == 2'd0) ? tq0 : (comp == 2'd1) ? tq1 : tq2;
    wire [6:0]  k_at   = kk + {3'd0, rrrr};

    // ------------------------------------------------------------------
    // coef_iq, idct8, row_add, blk_wr
    // ------------------------------------------------------------------
    reg        lv_valid, lv_first;
    reg [5:0]  lv_k;
    reg [11:0] lv_level;
    reg        m_we;
    reg [1:0]  m_sel;
    reg [5:0]  m_k;
    reg [7:0]  m_data;
    wire       iq_v;
    wire [5:0] iq_a;
    wire [11:0] iq_c;
    wire       iq_par;

    coef_iq u_iq (
        .clk(clk), .rst_n(rst_n),
        .m_we(m_we), .m_sel(m_sel), .m_k(m_k), .m_data(m_data),
        .i_valid(lv_valid), .i_first(lv_first), .i_k(lv_k), .i_alt(1'b0),
        .i_level(lv_level), .i_wsel(tq_c), .i_wovr(1'b0), .i_w(8'd0),
        .i_qs(7'd16), .i_nonintra(1'b0),
        .o_valid(iq_v), .o_addr(iq_a), .o_coef(iq_c), .o_par(iq_par)
    );

    wire        c_ready;          // of the transform in use
    reg         c_done;
    wire [TAGW-1:0] c_tag = {(comp == 2'd0) ? 2'd0 : (comp == 2'd1) ? 2'd1 : 2'd2, bx, by};

    wire        c_ready8, o_valid8, o_ready8;
    wire [2:0]  o_row8;
    wire [71:0] o_data8;
    wire [TAGW-1:0] o_tag8;

    idct8 #(.TAGW(TAGW)) u_idct (
        .clk(clk), .rst_n(rst_n),
        .c_ready(c_ready8), .c_we(iq_v & full_sz), .c_addr(iq_a), .c_data(iq_c),
        .c_done(c_done & full_sz), .c_mm(1'b0), .c_tag(c_tag),
        .o_valid(o_valid8), .o_ready(o_ready8), .o_row(o_row8), .o_data(o_data8), .o_tag(o_tag8)
    );

    // At 1/2, 1/4, 1/8: idct_red, each block averaged over s x s samples.
    wire        c_readyr, o_validr, o_readyr, o_lastr;
    wire [1:0]  o_rowr;
    wire [35:0] o_datar;
    wire [TAGW-1:0] o_tagr;
    generate
        if (REDUCED != 0) begin : g_red
            idct_red #(.TAGW(TAGW)) u_red (
                .clk(clk), .rst_n(rst_n),
                .c_ready(c_readyr), .c_we(iq_v & ~full_sz), .c_addr(iq_a), .c_data(iq_c),
                .c_done(c_done & ~full_sz), .c_sc(scr), .c_tag(c_tag),
                .o_valid(o_validr), .o_ready(o_readyr), .o_row(o_rowr), .o_last(o_lastr),
                .o_data(o_datar), .o_tag(o_tagr)
            );
        end else begin : g_full
            assign c_readyr = 1'b0;
            assign o_validr = 1'b0;
            assign o_lastr  = 1'b0;
            assign o_rowr   = 2'd0;
            assign o_datar  = 36'd0;
            assign o_tagr   = {TAGW{1'b0}};
        end
    endgenerate

    // Rows of the transform in use: eight samples, or N in the low lanes.
    assign c_ready = full_sz ? c_ready8 : c_readyr;
    wire        o_valid = full_sz ? o_valid8 : o_validr;
    wire [2:0]  o_row   = full_sz ? o_row8 : {1'b0, o_rowr};
    wire        o_last  = full_sz ? (o_row8 == 3'd7) : o_lastr;
    wire [71:0] o_data  = full_sz ? o_data8 : {36'd0, o_datar};
    wire [TAGW-1:0] o_tag = full_sz ? o_tag8 : o_tagr;
    wire        o_ready;
    assign o_ready8 = o_ready & full_sz;
    assign o_readyr = o_ready & ~full_sz;

    wire [1:0]     t_plane = o_tag[TAGW-1:TAGW-2];
    wire [BXW-1:0] t_bx    = o_tag[2*BXW-1:BXW];
    wire [BXW-1:0] t_by    = o_tag[BXW-1:0];

    wire [63:0] px;
    row_add u_add (.pred({8{8'd128}}), .res(o_data), .out(px));

    // A greyscale picture's chroma: two blocks of 128, 8 / s samples
    // square, after each luma block at an even place in both directions.
    reg        fill;
    reg [3:0]  fill_n;        // row, and the plane in bit 3
    reg [BXW-1:0] fill_bx, fill_by;
    reg [3:0]  slot;
    wire [2:0] last_row = 3'd7 >> scr;

    // A block's place in samples: 8 / s times its place in blocks.
    wire [BXW+2:0] t_x = {t_bx, 3'd0} >> scr;
    wire [BXW+2:0] t_y = {t_by, 3'd0} >> scr;
    wire [BXW+2:0] f_x = {fill_bx, 3'd0} >> scr;
    wire [BXW+2:0] f_y = {fill_by, 3'd0} >> scr;

    wire        wr_rv;
    wire        wr_rr;
    wire [1:0]  wr_plane = fill ? (fill_n[3] ? 2'd2 : 2'd1) : t_plane;
    wire [10:0] wr_x     = fill ? f_x[10:0] : t_x[10:0];
    wire [10:0] wr_y     = fill ? (f_y[10:0] | {8'd0, fill_n[2:0]}) : (t_y[10:0] | {8'd0, o_row});
    wire [63:0] wr_d     = fill ? {8{8'd128}} : px;
    wire        wr_idle;
    assign wr_rv   = fill | o_valid;
    assign o_ready = wr_rr & ~fill;

    wire        cmd_v0, cmd_we0;
    wire [23:0] cmd_a0;
    wire [3:0]  cmd_l0;
    wire        wr_v0;
    wire [15:0] wr_d0;
    wire [1:0]  wr_be0;
    generate
        if (REDUCED != 0) begin : g_rwr
            // Rows of 8 / s samples: 4, 2 or 1 words, one sample by its
            // byte enable.
            row_wr #(.TW(TW), .TH(TH)) u_wr (
                .clk(clk), .rst_n(rst_n),
                .r_valid(wr_rv), .r_ready(wr_rr), .r_slot(slot), .r_plane(wr_plane),
                .r_x(wr_x), .r_y(wr_y), .r_w(scr), .r_data(wr_d),
                .cmd_valid(cmd_v0), .cmd_ready(cmd_ready[0]), .cmd_we(cmd_we0),
                .cmd_addr(cmd_a0), .cmd_len(cmd_l0),
                .wr_valid(wr_v0), .wr_ready(wr_ready[0]), .wr_data(wr_d0), .wr_be(wr_be0),
                .idle(wr_idle)
            );
        end else begin : g_bwr
            blk_wr #(.TW(TW), .TH(TH)) u_wr (
                .clk(clk), .rst_n(rst_n),
                .r_valid(wr_rv), .r_ready(wr_rr), .r_slot(slot), .r_plane(wr_plane),
                .r_x(wr_x), .r_y(wr_y), .r_data(wr_d),
                .cmd_valid(cmd_v0), .cmd_ready(cmd_ready[0]), .cmd_we(cmd_we0),
                .cmd_addr(cmd_a0), .cmd_len(cmd_l0),
                .wr_valid(wr_v0), .wr_ready(wr_ready[0]), .wr_data(wr_d0), .wr_be(wr_be0),
                .idle(wr_idle)
            );
        end
    endgenerate
    assign cmd_valid = {1'b0, cmd_v0};
    assign cmd_we    = {1'b0, cmd_we0};
    assign cmd_addr  = {24'd0, cmd_a0};
    assign cmd_len   = {4'd0, cmd_l0};
    assign wr_valid  = {1'b0, wr_v0};
    assign wr_data   = {16'd0, wr_d0};
    assign wr_be     = {2'b00, wr_be0};

    // Blocks handed to the transform and not yet written whole: at most
    // two banks and one in pass 2.
    reg  [2:0] inflight;
    wire row_out   = o_valid & o_ready;
    wire blk_out   = row_out & o_last;
    wire blk_in    = c_done & c_ready;
    wire fill_trig = blk_out & (fmt == 2'd0) & ~t_bx[0] & ~t_by[0];

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            inflight <= 3'd0;
            fill <= 1'b0;
            fill_n <= 4'd0;
            fill_bx <= {BXW{1'b0}};
            fill_by <= {BXW{1'b0}};
        end else begin
            inflight <= inflight + {2'd0, blk_in} - {2'd0, blk_out};
            if (fill_trig) begin
                fill <= 1'b1;
                fill_n <= 4'd0;
                fill_bx <= {1'b0, t_bx[BXW-1:1]};
                fill_by <= {1'b0, t_by[BXW-1:1]};
            end else if (fill & wr_rr) begin
                if (fill_n[2:0] == last_row) begin
                    fill_n <= 4'b1000;
                    if (fill_n[3]) fill <= 1'b0;
                end else begin
                    fill_n <= fill_n + 4'd1;
                end
            end
        end
    end
    wire all_written = (inflight == 3'd0) & wr_idle & ~fill & ~o_valid;

    // ------------------------------------------------------------------
    // Slots and the display
    // ------------------------------------------------------------------
    reg [15:0] held;
    reg [31:0] npic;          // pictures offered so far
    wire [15:0] busy = held | (disp_valid ? (16'd1 << disp_frame) : 16'd0);
    reg  [4:0]  free_slot;    // 16 = none
    integer i;
    always @(*) begin
        free_slot = 5'd16;
        for (i = NSLOT - 1; i >= 0; i = i - 1)
            if (!busy[i]) free_slot = i[4:0];
    end

    // ------------------------------------------------------------------
    // The control
    // ------------------------------------------------------------------
    assign in_ready = st_ent ? fe_on & w_ready :
                      ~((st == H_DISP) | (st == H_SOFCK) | (st == H_SLOT) | (st == H_EOI));

    // The last MCU, and the last block of an MCU.
    // Blocks of this component in an MCU, less one: 0, 1 or 3.
    wire       hc   = (comp == 2'd0) ? h2 : ch2;
    wire       vc   = (comp == 2'd0) ? v2 : cv2;
    wire [1:0] nblk = {hc & vc, hc | vc};
    wire comp_done = (blk == nblk);
    wire mcu_done  = comp_done && (comp == nf - 2'd1);
    // The layouts that decode (H_SOFCK): every factor 1 or 2, Cb sampled
    // as Cr, luma at least as dense as chroma each way, and not chroma
    // halved only vertically (4:4:0).
    wire h0f2 = (hv0[7:4] == 4'd2), v0f2 = (hv0[3:0] == 4'd2);
    wire h1f2 = (hv1[7:4] == 4'd2), v1f2 = (hv1[3:0] == 4'd2);
    wire f12  = (hv0[7:4] == 4'd1 || h0f2) && (hv0[3:0] == 4'd1 || v0f2) &&
                (hv1[7:4] == 4'd1 || h1f2) && (hv1[3:0] == 4'd1 || v1f2);
    wire hv_ok = f12 && (hv1 == hv2) && (h0f2 | ~h1f2) && (v0f2 | ~v1f2) &&
                 !((hv0[7:4] == hv1[7:4]) && (hv0[3:0] != hv1[3:0]));
    wire last_mcu  = (mcu_x == mcux[BXW-1:0] - 1'b1) && (mcu_y == mcuy[BXW-1:0] - 1'b1);

    // What is consumed, in the cycle the window is read (a Mealy output,
    // so that the next state reads the bits after): a code and its
    // magnitude; and, waiting for a RST, the interval's padding, so that
    // the front end can reach the marker.
    always @(*) begin
        wskip = 6'd0;
        if (code_go)
            wskip = {1'b0, hl};
        else if (mag_go)
            wskip = {2'd0, ssss};
        else if (st == E_RST && mcu_done && !last_mcu && dri != 16'd0 &&
                 rst_left == 16'd1 && !mk_seen)
            wskip = (wcount > 7'd32) ? 6'd32 : wcount[5:0];
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            st <= H_SEEK;
            mk <= 8'd0;
            seglen <= 16'd0;
            bi <= 9'd0;
            img_skip <= 1'b0;
            frame_ok <= 1'b0;
            scan_done <= 1'b0;
            fy <= 16'd0; fx <= 16'd0;
            nf <= 2'd0;
            cid0 <= 8'd0; cid1 <= 8'd0; cid2 <= 8'd0;
            hv0 <= 8'd0; hv1 <= 8'd0; hv2 <= 8'd0;
            tq0 <= 2'd0; tq1 <= 2'd0; tq2 <= 2'd0;
            tq_bad <= 1'b0;
            fmt <= 2'd0;
            h2 <= 1'b0; v2 <= 1'b0;
            ch2 <= 1'b0; cv2 <= 1'b0;
            mcux <= {(BXW+1){1'b0}}; mcuy <= {(BXW+1){1'b0}};
            sc_soi <= 2'd0;
            sc <= 2'd0;
            dri <= 16'd0;
            td0 <= 2'd0; td1 <= 2'd0; td2 <= 2'd0;
            ta0 <= 2'd2; ta1 <= 2'd2; ta2 <= 2'd2;
            tdef <= 4'd0;
            ht_t <= 2'd0; ht_code <= 17'd0; ht_k <= 9'd0; ht_l <= 5'd1;
            ht_vals <= 1'b0; ht_bad <= 1'b0;
            fe_ff <= 1'b0;
            mk_seen <= 1'b0;
            mk_ent <= 8'd0;
            wclr <= 1'b0;
            mcu_x <= {BXW{1'b0}}; mcu_y <= {BXW{1'b0}};
            comp <= 2'd0; blk <= 2'd0;
            pred0 <= 12'd0; pred1 <= 12'd0; pred2 <= 12'd0;
            rst_left <= 16'd0;
            rst_m <= 3'd0;
            ac <= 1'b0;
            kk <= 7'd0;
            hl <= 5'd1;
            ht <= 2'd0;
            drain <= 2'd0;
            blk_live <= 1'b0;
            abort <= 1'b0;
            mag_ok <= 1'b0;
            bx <= {BXW{1'b0}}; by <= {BXW{1'b0}};
            lv_valid <= 1'b0; lv_first <= 1'b0; lv_k <= 6'd0; lv_level <= 12'd0;
            m_we <= 1'b0; m_sel <= 2'd0; m_k <= 6'd0; m_data <= 8'd0;
            c_done <= 1'b0;
            slot <= 4'd0;
            held <= 16'd0;
            npic <= 32'd0;
            disp_valid <= 1'b0;
            disp_frame <= 4'd0;
            disp_poc <= 32'd0;
            disp_w <= 12'd0;
            disp_h <= 12'd0;
            disp_fmt <= 2'd0;
            status <= 8'd0;
        end else begin
            // Defaults: one-cycle strobes.
            wclr <= 1'b0;
            lv_valid <= 1'b0;
            m_we <= 1'b0;
            c_done <= 1'b0;

            // The display.
            if (disp_valid & disp_ready) begin
                disp_valid <= 1'b0;
                held[disp_frame] <= 1'b1;
            end
            if (rel_valid) held[rel_frame] <= 1'b0;

            // The entropy front end: stuffing and markers.
            if (fe_take) begin
                if (fe_ff) begin
                    if (b == 8'h00) fe_ff <= 1'b0;
                    else if (b != 8'hFF) begin
                        fe_ff <= 1'b0;
                        mk_seen <= 1'b1;
                        mk_ent <= b;
                    end
                end else if (b == 8'hFF) begin
                    fe_ff <= 1'b1;
                end
            end

            case (st)
            // ---------------------------------------------------------- markers
            H_SEEK: if (hdr_take && b == 8'hFF) st <= H_MARK;
            H_MARK, H_DISP: if (hdr_take || st == H_DISP) begin
                // In H_DISP the marker is the one the front end stopped at.
                mk <= mbyte;
                if (mbyte == 8'hFF) begin
                    st <= H_MARK;
                end else if (mbyte == 8'hD8) begin
                    // SOI: a new image, and the scale it is wanted at.
                    sc_soi <= scale;
                    img_skip <= 1'b0;
                    frame_ok <= 1'b0;
                    scan_done <= 1'b0;
                    dri <= 16'd0;
                    st <= H_SEEK;
                end else if (img_skip) begin
                    st <= H_SEEK;
                end else if (mbyte == 8'hD9) begin
                    st <= (frame_ok & scan_done) ? H_EOI : H_SEEK;
                end else if (mbyte == 8'h00 || mbyte == 8'h01 ||
                             (mbyte >= 8'hD0 && mbyte <= 8'hD7)) begin
                    st <= H_SEEK;
                end else begin
                    st <= H_LEN1;
                end
            end
            H_LEN1: if (hdr_take) begin
                seglen[15:8] <= b;
                st <= H_LEN2;
            end
            H_LEN2: if (hdr_take) begin
                seglen <= {seglen[15:8], b} - 16'd2;
                bi <= 9'd0;
                ht_vals <= 1'b0;
                if ({seglen[15:8], b} <= 16'd2) begin
                    st <= H_SEEK;
                end else begin
                    case (mk)
                        8'hC0, 8'hC1: st <= H_SOF;
                        8'hC4: st <= H_DHT;
                        8'hDB: st <= H_DQT;
                        8'hDD: st <= H_DRI;
                        8'hDA: st <= H_SOS;
                        8'hC2, 8'hC3, 8'hC5, 8'hC6, 8'hC7, 8'hC9, 8'hCA, 8'hCB,
                        8'hCC, 8'hCD, 8'hCE, 8'hCF: begin
                            status[0] <= 1'b1;
                            img_skip <= 1'b1;
                            st <= H_SKIP;
                        end
                        default: st <= H_SKIP;
                    endcase
                end
            end
            H_SKIP: if (hdr_take) begin
                seglen <= seglen - 16'd1;
                if (seglen == 16'd1) st <= H_SEEK;
            end
            // ---------------------------------------------------------- SOF
            H_SOF: if (hdr_take) begin
                seglen <= seglen - 16'd1;
                bi <= bi + 9'd1;
                case (bi)
                    9'd0: if (b != 8'd8) begin
                        status[1] <= 1'b1;
                        img_skip <= 1'b1;
                    end
                    9'd1: fy[15:8] <= b;
                    9'd2: fy[7:0] <= b;
                    9'd3: fx[15:8] <= b;
                    9'd4: fx[7:0] <= b;
                    9'd5: nf <= (b == 8'd1) ? 2'd1 : (b == 8'd3) ? 2'd3 : 2'd0;
                    9'd6: cid0 <= b;
                    9'd7: hv0 <= b;
                    9'd8: begin
                        tq0 <= b[1:0];
                        tq_bad <= (b > 8'd3);
                    end
                    9'd9: cid1 <= b;
                    9'd10: hv1 <= b;
                    9'd11: begin
                        tq1 <= b[1:0];
                        if (b > 8'd3) tq_bad <= 1'b1;
                    end
                    9'd12: cid2 <= b;
                    9'd13: hv2 <= b;
                    9'd14: begin
                        tq2 <= b[1:0];
                        if (b > 8'd3) tq_bad <= 1'b1;
                    end
                    default: ;
                endcase
                if (seglen == 16'd1) st <= H_SOFCK;
            end
            H_SOFCK: begin
                // Which layouts decode, and whether the picture fits.
                h2 <= 1'b0;
                v2 <= 1'b0;
                ch2 <= 1'b0;
                cv2 <= 1'b0;
                fmt <= 2'd0;
                if (img_skip) begin
                    st <= H_SEEK;
                end else if (nf == 2'd0 || fy == 16'd0 || fx == 16'd0 || tq_bad ||
                             bi != ((nf == 2'd1) ? 9'd9 : 9'd15)) begin
                    status[2] <= 1'b1;
                    img_skip <= 1'b1;
                    st <= H_SEEK;
                end else if (nf == 2'd1) begin
                    // One component: blocks in raster order whatever H, V say.
                    fmt <= 2'd0;
                    frame_ok <= 1'b1;
                    st <= H_SEEK;
                end else if (!hv_ok) begin
                    status[2] <= 1'b1;
                    img_skip <= 1'b1;
                    st <= H_SEEK;
                end else begin
                    h2 <= (hv0[7:4] == 4'd2);
                    v2 <= (hv0[3:0] == 4'd2);
                    ch2 <= (hv1[7:4] == 4'd2);
                    cv2 <= (hv1[3:0] == 4'd2);
                    // 4:4:4 when chroma is sampled as luma is, 4:2:2 when
                    // halved across, 4:2:0 when halved both ways.
                    fmt <= (hv0[7:4] == hv1[7:4]) ? 2'd3 : (hv0[3:0] == hv1[3:0]) ? 2'd2 : 2'd1;
                    frame_ok <= 1'b1;
                    st <= H_SEEK;
                end
            end
            // ---------------------------------------------------------- DQT
            H_DQT: if (hdr_take) begin
                seglen <= seglen - 16'd1;
                if (bi == 9'd0) begin
                    if (b[7:4] != 4'd0) begin
                        status[1] <= 1'b1;
                        img_skip <= 1'b1;
                    end else if (b[3:0] > 4'd3) begin
                        status[2] <= 1'b1;
                        img_skip <= 1'b1;
                    end
                    m_sel <= b[1:0];
                    bi <= 9'd1;
                end else begin
                    m_we <= ~img_skip;
                    m_k <= bi[5:0] - 6'd1;
                    m_data <= b;
                    bi <= (bi == 9'd64) ? 9'd0 : bi + 9'd1;
                end
                if (seglen == 16'd1) st <= H_SEEK;
            end
            // ---------------------------------------------------------- DHT
            H_DHT: if (hdr_take) begin
                seglen <= seglen - 16'd1;
                if (ht_vals) begin
                    bi <= bi + 9'd1;
                    if (bi + 9'd1 == ht_k) begin
                        ht_vals <= 1'b0;
                        bi <= 9'd0;
                        tdef[ht_t] <= ~ht_bad;
                    end
                end else if (bi == 9'd0) begin
                    if (b[7:4] > 4'd1 || b[3:0] > 4'd1) begin
                        status[2] <= 1'b1;
                        img_skip <= 1'b1;
                    end
                    ht_t <= {b[4], b[0]};
                    ht_code <= 17'd0;
                    ht_k <= 9'd0;
                    ht_l <= 5'd1;
                    ht_bad <= 1'b0;
                    bi <= 9'd1;
                end else begin
                    // BITS for length ht_l (F.2.2.3's MAXCODE, VALPTR, MINCODE).
                    if (ht_sum > ht_lim || ht_k + {1'b0, b} > 9'd256) begin
                        ht_bad <= 1'b1;
                        status[4] <= 1'b1;
                        img_skip <= 1'b1;
                    end
                    ht_code <= {ht_sum[15:0], 1'b0};
                    ht_k <= ht_k + {1'b0, b};
                    ht_l <= ht_l + 5'd1;
                    bi <= bi + 9'd1;
                    if (ht_l == 5'd16) begin
                        bi <= 9'd0;
                        if (ht_k + {1'b0, b} == 9'd0) begin
                            tdef[ht_t] <= 1'b0;
                        end else begin
                            ht_vals <= 1'b1;
                            tdef[ht_t] <= 1'b0;
                        end
                    end
                end
                if (seglen == 16'd1) st <= H_SEEK;
            end
            // ---------------------------------------------------------- DRI
            H_DRI: if (hdr_take) begin
                seglen <= seglen - 16'd1;
                bi <= bi + 9'd1;
                if (bi == 9'd0) dri[15:8] <= b;
                else if (bi == 9'd1) dri[7:0] <= b;
                if (seglen == 16'd1) st <= H_SEEK;
            end
            // ---------------------------------------------------------- SOS
            H_SOS: if (hdr_take) begin
                seglen <= seglen - 16'd1;
                bi <= bi + 9'd1;
                case (bi)
                    9'd0: if (!frame_ok || scan_done || b != {6'd0, nf}) begin
                        status[2] <= 1'b1;
                        img_skip <= 1'b1;
                    end
                    9'd1: if (b != cid0) begin status[2] <= 1'b1; img_skip <= 1'b1; end
                    9'd2: begin
                        td0 <= {1'b0, b[4]};
                        ta0 <= {1'b1, b[0]};
                        if (b[7:4] > 4'd1 || b[3:0] > 4'd1) begin status[2] <= 1'b1; img_skip <= 1'b1; end
                    end
                    default: ;
                endcase
                if (nf == 2'd3) begin
                    case (bi)
                        9'd3: if (b != cid1) begin status[2] <= 1'b1; img_skip <= 1'b1; end
                        9'd4: begin
                            td1 <= {1'b0, b[4]};
                            ta1 <= {1'b1, b[0]};
                            if (b[7:4] > 4'd1 || b[3:0] > 4'd1) begin status[2] <= 1'b1; img_skip <= 1'b1; end
                        end
                        9'd5: if (b != cid2) begin status[2] <= 1'b1; img_skip <= 1'b1; end
                        9'd6: begin
                            td2 <= {1'b0, b[4]};
                            ta2 <= {1'b1, b[0]};
                            if (b[7:4] > 4'd1 || b[3:0] > 4'd1) begin status[2] <= 1'b1; img_skip <= 1'b1; end
                        end
                        default: ;
                    endcase
                end
                // Ss, Se, Ah|Al: the three bytes before the end.
                if ((seglen == 16'd3 && b != 8'd0) || (seglen == 16'd2 && b != 8'd63) ||
                    (seglen == 16'd1 && b != 8'd0)) begin
                    status[2] <= 1'b1;
                    img_skip <= 1'b1;
                end
                if (seglen == 16'd1) st <= H_SLOT;
            end
            H_SLOT: begin
                // The scan's header is read: check the tables, the size,
                // find a slot, and start.
                if (img_skip) begin
                    st <= H_SEEK;
                end else if (bi != ((nf == 2'd1) ? 9'd6 : 9'd10)) begin
                    status[2] <= 1'b1;
                    img_skip <= 1'b1;
                    st <= H_SEEK;
                end else if (!tdef[{td0[1], td0[0]}] || !tdef[{ta0[1], ta0[0]}] ||
                             (nf == 2'd3 && (!tdef[{td1[1], td1[0]}] || !tdef[{ta1[1], ta1[0]}] ||
                                             !tdef[{td2[1], td2[0]}] || !tdef[{ta2[1], ta2[0]}]))) begin
                    status[4] <= 1'b1;
                    img_skip <= 1'b1;
                    st <= H_SEEK;
                end else if (!fits) begin
                    status[3] <= 1'b1;
                    img_skip <= 1'b1;
                    st <= H_SEEK;
                end else if (free_slot != 5'd16 && all_written) begin
                    slot <= free_slot[3:0];
                    mcux <= mx[BXW:0];
                    mcuy <= my[BXW:0];
                    mcu_x <= {BXW{1'b0}};
                    mcu_y <= {BXW{1'b0}};
                    sc <= sc_soi;
                    comp <= 2'd0;
                    blk <= 2'd0;
                    pred0 <= 12'd0; pred1 <= 12'd0; pred2 <= 12'd0;
                    rst_left <= dri;
                    rst_m <= 3'd0;
                    fe_ff <= 1'b0;
                    mk_seen <= 1'b0;
                    wclr <= 1'b1;
                    abort <= 1'b0;
                    st <= E_BLK;
                end
            end
            // ---------------------------------------------------------- EOI
            H_EOI: if (all_written && !disp_valid) begin
                disp_valid <= 1'b1;
                disp_frame <= slot;
                disp_poc <= npic;
                npic <= npic + 32'd1;
                disp_w <= fxs[11:0];
                disp_h <= fys[11:0];
                disp_fmt <= fmt;
                frame_ok <= 1'b0;
                scan_done <= 1'b0;
                st <= H_SEEK;
            end
            // ---------------------------------------------------------- blocks
            E_BLK: if (c_ready) begin
                // The block's place, and its DC table.
                if (comp == 2'd0) begin
                    ht <= td0;
                end else begin
                    ht <= (comp == 2'd1) ? td1 : td2;
                end
                bx <= (hc ? {mcu_x[BXW-2:0], blk[0]} : mcu_x);
                by <= (vc ? {mcu_y[BXW-2:0], (hc ? blk[1] : blk[0])} : mcu_y);
                ac <= 1'b0;
                kk <= 7'd0;
                hl <= 5'd1;
                blk_live <= 1'b1;
                st <= E_HLEN;
            end
            E_HLEN: begin
                if (wcount >= {2'd0, hl}) begin
                    if (hit) begin
                        st <= E_HVAL;
                    end else if (hl == 5'd16) begin
                        status[4] <= 1'b1;
                        abort <= 1'b1;
                        st <= E_BEND;
                        drain <= 2'd3;
                    end else begin
                        hl <= hl + 5'd1;
                    end
                end else if (mk_seen) begin
                    status[4] <= 1'b1;
                    abort <= 1'b1;
                    st <= E_BEND;
                    drain <= 2'd3;
                end
            end
            // hidx was registered in the cycle the code was found; the
            // symbol is on hval_q one cycle later, in E_HMAG.
            E_HVAL: if (code_go) st <= E_HMAG;
            default: ;
            endcase

            if (st == E_HMAG || st == E_HSLOW) begin
                if (st == E_HMAG && sbad) begin
                    status[4] <= 1'b1;
                    abort <= 1'b1;
                    st <= E_BEND;
                    drain <= 2'd3;
                end else if (mag_go) begin
                    hl <= 5'd1;
                    if (!ac) begin
                        // DC: the difference added to the prediction.
                        begin
                            case (comp)
                                2'd0: pred0 <= dc_new;
                                2'd1: pred1 <= dc_new;
                                default: pred2 <= dc_new;
                            endcase
                            lv_valid <= 1'b1;
                            lv_first <= 1'b1;
                            lv_k <= 6'd0;
                            lv_level <= dc_new;
                            ac <= 1'b1;
                            kk <= 7'd1;
                            ht <= (comp == 2'd0) ? ta0 : (comp == 2'd1) ? ta1 : ta2;
                            st <= E_HLEN;
                        end
                    end else if (ssss == 4'd0) begin
                        if (rrrr == 4'd15) begin
                            // ZRL: sixteen zeros.
                            kk <= kk + 7'd16;
                            if (kk + 7'd16 > 7'd63) begin
                                status[4] <= 1'b1;
                                abort <= 1'b1;
                                st <= E_BEND;
                                drain <= 2'd3;
                            end else begin
                                st <= E_HLEN;
                            end
                        end else begin
                            // EOB.
                            st <= E_BEND;
                            drain <= 2'd3;
                        end
                    end else if (k_at > 7'd63) begin
                        status[4] <= 1'b1;
                        abort <= 1'b1;
                        st <= E_BEND;
                        drain <= 2'd3;
                    end else begin
                        lv_valid <= 1'b1;
                        lv_first <= 1'b0;
                        lv_k <= k_at[5:0];
                        lv_level <= value;
                        kk <= k_at + 7'd1;
                        if (k_at == 7'd63) begin
                            st <= E_BEND;
                            drain <= 2'd3;
                        end else begin
                            st <= E_HLEN;
                        end
                    end
                end else if (st == E_HMAG) begin
                    // Fewer than 16 bits, so the front end has stopped at a
                    // marker and no more will come: E_HSLOW goes on if the
                    // S bits are there, from a register.
                    mag_ok <= ({3'd0, ssss} <= wcount);
                    st <= E_HSLOW;
                end else begin
                    status[4] <= 1'b1;
                    abort <= 1'b1;
                    st <= E_BEND;
                    drain <= 2'd3;
                end
            end

            if (st == E_BEND) begin
                // coef_iq's three stages drain, then the block is done.
                if (drain != 2'd0) begin
                    drain <= drain - 2'd1;
                end else begin
                    c_done <= blk_live;
                    blk_live <= 1'b0;
                    if (abort) begin
                        img_skip <= 1'b1;
                        wclr <= 1'b1;
                        st <= mk_seen ? H_DISP : fe_ff ? H_MARK : H_SEEK;
                        mk_seen <= 1'b0;
                        fe_ff <= 1'b0;
                    end else begin
                        st <= E_RST;
                    end
                end
            end

            if (st == E_RST) begin
                // The next block, component, MCU; a restart; or the end.
                if (!mcu_done) begin
                    if (!comp_done) blk <= blk + 2'd1;
                    else begin
                        comp <= comp + 2'd1;
                        blk <= 2'd0;
                    end
                    st <= E_BLK;
                end else if (last_mcu) begin
                    st <= E_END;
                end else if (dri != 16'd0 && rst_left == 16'd1) begin
                    // E.2.4: the interval is over; a RST must follow. What
                    // is left in the window is padding: let it go, so the
                    // front end can reach the marker.
                    if (mk_seen) begin
                        if (mk_ent[7:3] != 5'b11010) begin
                            status[4] <= 1'b1;
                            img_skip <= 1'b1;
                            wclr <= 1'b1;
                            st <= H_DISP;
                            mk_seen <= 1'b0;
                        end else begin
                            if (mk_ent[2:0] != rst_m) status[5] <= 1'b1;
                            rst_m <= rst_m + 3'd1;
                            rst_left <= dri;
                            pred0 <= 12'd0; pred1 <= 12'd0; pred2 <= 12'd0;
                            wclr <= 1'b1;
                            mk_seen <= 1'b0;
                            fe_ff <= 1'b0;
                            comp <= 2'd0;
                            blk <= 2'd0;
                            if (mcu_x == mcux[BXW-1:0] - 1'b1) begin
                                mcu_x <= {BXW{1'b0}};
                                mcu_y <= mcu_y + 1'b1;
                            end else begin
                                mcu_x <= mcu_x + 1'b1;
                            end
                            st <= E_BLK;
                        end
                    end
                end else begin
                    if (dri != 16'd0) rst_left <= rst_left - 16'd1;
                    comp <= 2'd0;
                    blk <= 2'd0;
                    if (mcu_x == mcux[BXW-1:0] - 1'b1) begin
                        mcu_x <= {BXW{1'b0}};
                        mcu_y <= mcu_y + 1'b1;
                    end else begin
                        mcu_x <= mcu_x + 1'b1;
                    end
                    st <= E_BLK;
                end
            end

            if (st == E_END) begin
                // The scan is decoded; what follows is header bytes again.
                scan_done <= 1'b1;
                wclr <= 1'b1;
                fe_ff <= 1'b0;
                if (mk_seen) begin
                    st <= H_DISP;
                    mk_seen <= 1'b0;
                end else begin
                    st <= fe_ff ? H_MARK : H_SEEK;
                end
            end
        end
    end

    // Unused: port 1, and the end of the stream (an image ends at its EOI).
    wire unused = &{1'b0, rd_valid, rd_data, rd_last, in_last, iq_par};
endmodule
