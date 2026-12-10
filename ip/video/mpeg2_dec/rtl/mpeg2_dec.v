// mpeg2_dec — an MPEG-2 video decoder: an H.262 elementary stream in as
// bytes, each picture in SDRAM through two `sdram_burst` client ports,
// and the pictures offered to a display in display order, with the same
// memory and display ports as `h264_dec` and `jpeg_dec`.
//
// What it decodes
//   ITU-T H.262 Main Profile at Main Level as far as frame pictures go:
//   sequence header with its quantiser matrices, sequence extension,
//   GOP header, picture header, picture coding extension, quant matrix
//   extension (other extensions and user data skipped), slices and
//   macroblocks of I, P and B frame pictures, 4:2:0; intra and non-intra
//   inverse quantisation with both quantiser scale types, both scans,
//   both intra VLC tables and every intra DC precision, mismatch control;
//   frame DCT and field DCT (dct_type); skipped macroblocks; concealment
//   motion vectors read and kept in the predictors; frame-based motion
//   compensation at half-sample accuracy, forward, backward and
//   bidirectional (`mpeg2_mc`). Display order is H.262's: a B picture is
//   shown when it is decoded, an I or P picture when the next I or P
//   picture begins or the stream ends (sequence_end_code, or the byte
//   marked `in_last`).
//
// What it refuses
//   With a sticky bit of `status`; the picture is not shown:
//     [0] a stream or picture this decoder does not take: no sequence
//         extension (MPEG-1), a chroma format other than 4:2:0, a
//         scalable extension, a field picture (picture_structure other
//         than frame), a D picture or a reserved picture type;
//     [1] field-based or dual-prime prediction (frame_motion_type other
//         than frame-based) in a frame picture;
//     [2] a picture larger than the frame layout (`TW`, `TH`);
//     [3] corrupt data: a code no table has, a run past the 64th
//         coefficient, a macroblock outside the picture, a skipped
//         macroblock in an I picture, a zero quantiser_scale_code;
//     [4] a P or B picture whose reference pictures are not there (after
//         a refusal, or a B picture before its second reference).
//   A refused I or P picture takes the references with it, so the P and
//   B pictures that follow are refused too ([4]) until the next I
//   picture.
//
// The picture
//   As `jpeg_dec` writes it: `frame_addr`'s layout, a slot per picture;
//   `disp_valid` offers one only when every row of it has been accepted
//   by port 0. `disp_w` and `disp_h` are horizontal_size and
//   vertical_size; the slot holds whole macroblocks. `disp_fmt` is 1,
//   4:2:0. `disp_poc` counts the pictures offered. A slot the display
//   holds is never written; the decoder needs two reference slots, one
//   to decode into and one for the display: `NSLOT` at least 4.
module mpeg2_dec #(
    parameter TW    = 40,
    parameter TH    = 23,
    parameter NSLOT = 5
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
    output wire [1:0]  disp_fmt,
    input  wire        rel_valid,
    input  wire [3:0]  rel_frame,
    output wire [7:0]  status
);
    assign disp_fmt = 2'd1;
    // The five bits there are; the three above are 0, wires rather than
    // registers held at 0 (which the flow kept, placed apart, at the end
    // of the asynchronous reset's net: 9.85 ns in `gpu2d`'s build with
    // 9 ns asked, from its soft reset).
    reg  [4:0]  stat;
    assign status = {3'd0, stat};

    // ------------------------------------------------------------------
    // The bitstream window
    // ------------------------------------------------------------------
    wire        w_ready;
    wire [31:0] peek;
    wire [6:0]  wcount;
    reg  [5:0]  wskip;          // bits consumed this cycle: see "What each state consumes"
    reg         ended;          // the byte marked in_last has gone in
    wire        take = in_valid & w_ready;
    assign in_ready = w_ready;

    bitwin #(.SAT(0)) u_win (
        .clk(clk), .rst_n(rst_n), .clr(1'b0),
        .in_byte(in_byte), .in_valid(in_valid), .in_ready(w_ready),
        .peek(peek), .count(wcount), .skip(wskip)
    );
    wire        sc_here = (peek[31:8] == 24'h000001);
    wire        aligned = (wcount[2:0] == 3'd0);
    // Enough bits for any one step: 32, or whatever is left at the end.
    wire full32 = (wcount >= 7'd32) | ended;

    // n bits from the top of the window, and the window after k bits.
    function [31:0] top;
        input [31:0] v;
        input [5:0]  n;
        top = (n == 6'd0) ? 32'd0 : (v >> (6'd32 - n));
    endfunction

    // ------------------------------------------------------------------
    // The tables
    // ------------------------------------------------------------------
    wire [15:0] vw = peek[31:16];
    wire [3:0]  mba_len, cbp_len, mcode_len, dcl_len, dcc_len;
    wire [5:0]  mba, cbp;
    wire [2:0]  mbt_i_len, mbt_p_len, mbt_b_len;
    wire [4:0]  mbt_i, mbt_p, mbt_b, mcode;
    wire [3:0]  dcl, dcc;
    wire [4:0]  dct0_len, dct1_len;
    wire [13:0] dct0, dct1;
    wire [5:0]  dct0_skip, dct1_skip, dct0_fskip, dct1_fskip;
    wire        dct0_neg, dct1_neg;
    wire [5:0]  dct0_nlev, dct1_nlev;
    mpeg2_vlc u_vlc (
        .w(vw),
        .mba_len(mba_len), .mba(mba),
        .mbt_i_len(mbt_i_len), .mbt_i(mbt_i),
        .mbt_p_len(mbt_p_len), .mbt_p(mbt_p),
        .mbt_b_len(mbt_b_len), .mbt_b(mbt_b),
        .cbp_len(cbp_len), .cbp(cbp),
        .mcode_len(mcode_len), .mcode(mcode),
        .dcl_len(dcl_len), .dcl(dcl),
        .dcc_len(dcc_len), .dcc(dcc),
        .dct0_len(dct0_len), .dct0(dct0),
        .dct1_len(dct1_len), .dct1(dct1),
        .dct0_skip(dct0_skip), .dct1_skip(dct1_skip),
        .dct0_fskip(dct0_fskip), .dct1_fskip(dct1_fskip),
        .w_next(peek[15]),
        .dct0_neg(dct0_neg), .dct0_nlev(dct0_nlev),
        .dct1_neg(dct1_neg), .dct1_nlev(dct1_nlev)
    );

    // Table 7-6, q_scale_type 1.
    function [6:0] nonlinear;
        input [4:0] c;
        case (c)
            5'd1: nonlinear = 7'd1;   5'd2: nonlinear = 7'd2;   5'd3: nonlinear = 7'd3;
            5'd4: nonlinear = 7'd4;   5'd5: nonlinear = 7'd5;   5'd6: nonlinear = 7'd6;
            5'd7: nonlinear = 7'd7;   5'd8: nonlinear = 7'd8;   5'd9: nonlinear = 7'd10;
            5'd10: nonlinear = 7'd12; 5'd11: nonlinear = 7'd14; 5'd12: nonlinear = 7'd16;
            5'd13: nonlinear = 7'd18; 5'd14: nonlinear = 7'd20; 5'd15: nonlinear = 7'd22;
            5'd16: nonlinear = 7'd24; 5'd17: nonlinear = 7'd28; 5'd18: nonlinear = 7'd32;
            5'd19: nonlinear = 7'd36; 5'd20: nonlinear = 7'd40; 5'd21: nonlinear = 7'd44;
            5'd22: nonlinear = 7'd48; 5'd23: nonlinear = 7'd52; 5'd24: nonlinear = 7'd56;
            5'd25: nonlinear = 7'd64; 5'd26: nonlinear = 7'd72; 5'd27: nonlinear = 7'd80;
            5'd28: nonlinear = 7'd88; 5'd29: nonlinear = 7'd96; 5'd30: nonlinear = 7'd104;
            5'd31: nonlinear = 7'd112;
            default: nonlinear = 7'd0;
        endcase
    endfunction

    // 6.3.11's default intra matrix, in zig-zag order (the order it is
    // written into `coef_iq`): the figure as printed, read along the scan.
    function [7:0] dflt_intra;
        input [5:0] k;
        case (k)
            6'd0: dflt_intra = 8'd8;   6'd1: dflt_intra = 8'd16;  6'd2: dflt_intra = 8'd16;
            6'd3: dflt_intra = 8'd19;  6'd4: dflt_intra = 8'd16;  6'd5: dflt_intra = 8'd19;
            6'd6: dflt_intra = 8'd22;  6'd7: dflt_intra = 8'd22;  6'd8: dflt_intra = 8'd22;
            6'd9: dflt_intra = 8'd22;  6'd10: dflt_intra = 8'd22; 6'd11: dflt_intra = 8'd22;
            6'd12: dflt_intra = 8'd26; 6'd13: dflt_intra = 8'd24; 6'd14: dflt_intra = 8'd26;
            6'd15: dflt_intra = 8'd27; 6'd16: dflt_intra = 8'd27; 6'd17: dflt_intra = 8'd27;
            6'd18: dflt_intra = 8'd26; 6'd19: dflt_intra = 8'd26; 6'd20: dflt_intra = 8'd26;
            6'd21: dflt_intra = 8'd26; 6'd22: dflt_intra = 8'd27; 6'd23: dflt_intra = 8'd27;
            6'd24: dflt_intra = 8'd27; 6'd25: dflt_intra = 8'd29; 6'd26: dflt_intra = 8'd29;
            6'd27: dflt_intra = 8'd29; 6'd28: dflt_intra = 8'd34; 6'd29: dflt_intra = 8'd34;
            6'd30: dflt_intra = 8'd34; 6'd31: dflt_intra = 8'd29; 6'd32: dflt_intra = 8'd29;
            6'd33: dflt_intra = 8'd29; 6'd34: dflt_intra = 8'd27; 6'd35: dflt_intra = 8'd27;
            6'd36: dflt_intra = 8'd29; 6'd37: dflt_intra = 8'd29; 6'd38: dflt_intra = 8'd32;
            6'd39: dflt_intra = 8'd32; 6'd40: dflt_intra = 8'd34; 6'd41: dflt_intra = 8'd34;
            6'd42: dflt_intra = 8'd37; 6'd43: dflt_intra = 8'd38; 6'd44: dflt_intra = 8'd37;
            6'd45: dflt_intra = 8'd35; 6'd46: dflt_intra = 8'd35; 6'd47: dflt_intra = 8'd34;
            6'd48: dflt_intra = 8'd35; 6'd49: dflt_intra = 8'd38; 6'd50: dflt_intra = 8'd38;
            6'd51: dflt_intra = 8'd40; 6'd52: dflt_intra = 8'd40; 6'd53: dflt_intra = 8'd40;
            6'd54: dflt_intra = 8'd48; 6'd55: dflt_intra = 8'd48; 6'd56: dflt_intra = 8'd46;
            6'd57: dflt_intra = 8'd46; 6'd58: dflt_intra = 8'd56; 6'd59: dflt_intra = 8'd56;
            6'd60: dflt_intra = 8'd58; 6'd61: dflt_intra = 8'd69; 6'd62: dflt_intra = 8'd69;
            default: dflt_intra = 8'd83;
        endcase
    endfunction

    // ------------------------------------------------------------------
    // States
    // ------------------------------------------------------------------
    localparam [6:0] S_SYNC  = 7'd0,   // next_start_code
                     S_CODE  = 7'd1,   // a start code's value, dispatched
                     S_PEND  = 7'd2,   // a picture ends before the next code
                     S_SEQ0  = 7'd3,
                     S_SEQ1  = 7'd4,
                     S_MLOAD = 7'd5,   // a load_*_quantiser_matrix flag
                     S_MREAD = 7'd6,   // its 64 bytes
                     S_MDFLT = 7'd7,   // or the default
                     S_EXT   = 7'd8,
                     S_PIC   = 7'd9,
                     S_SLICE = 7'd10,  // first slice of a picture: set it up
                     S_SL0   = 7'd11,
                     S_SL1   = 7'd12,
                     S_MBA   = 7'd13,
                     S_SKIP  = 7'd14,
                     S_MBT   = 7'd15,
                     S_MOT   = 7'd16,
                     S_DCTT  = 7'd17,
                     S_QS    = 7'd18,
                     S_MVC   = 7'd19,
                     S_MVR   = 7'd20,
                     S_MARK  = 7'd21,
                     S_CBP   = 7'd22,
                     S_DESC  = 7'd23,
                     S_BLK   = 7'd24,
                     S_DC    = 7'd25,
                     S_DCD   = 7'd26,
                     S_AC    = 7'd64,  // alone with bit 6 set: see wskip
                     S_BEND  = 7'd28,
                     S_EOS   = 7'd29,
                     S_FLUSH = 7'd30,
                     S_ERR   = 7'd31,
                     S_SCHK  = 7'd32,
                     S_PST2  = 7'd33,
                     S_MVA   = 7'd34,  // a vector from its code and residual
                     // The two states with bits 5 and 4 set run in the
                     // cycle the state before them waits (see S_MBA).
                     S_MBB   = 7'd48,  // the increment placed: in S_MBA's waiting cycle
                     S_DCE   = 7'd49;  // the DC formed: in S_DCD's waiting cycle

    reg [6:0]  st;
    reg [7:0]  code;           // the start code being handled

    // Sequence.
    reg [13:0] hsize, vsize;
    reg        prog_seq;
    reg        seq_ok;         // a sequence header and extension accepted
    reg        seq_hdr;        // a sequence header since the last extension
    reg [10:0] mbw, mbh;       // macroblocks across and down as the stream says; at most 128 once checked
    // Picture.
    reg [1:0]  ptype;          // 1 I, 2 P, 3 B
    reg        pic_ok;         // header and coding extension, acceptable
    reg        pce;            // a coding extension for this picture
    reg [3:0]  fc00, fc01, fc10, fc11;
    reg [1:0]  dcprec;
    reg        fpfd, cmv, qst, ivlc, altsc;
    reg        pic_act;        // slices of this picture are being decoded
    reg        pic_bad;        // this picture is abandoned
    // Matrices: which one is loading, its index.
    reg [1:0]  mtgt;           // 0 intra, 1 non-intra, 2/3 chroma (dropped)
    reg [1:0]  mstep;          // which load flag comes next
    reg        mext;           // in a quant matrix extension
    reg [6:0]  mi;
    reg        m_we;
    reg [1:0]  m_sel;
    reg [5:0]  m_k;
    reg [7:0]  m_data;

    // ------------------------------------------------------------------
    // Slots and the display
    // ------------------------------------------------------------------
    reg [15:0] held;
    reg [3:0]  fwd_s, bwd_s, cur_s;
    reg        fwd_v, bwd_v;   // references present
    reg        bwd_shown;      // the newest anchor has been offered
    reg        cur_anchor;
    reg [31:0] npic;
    wire [15:0] busy_s = held | (disp_valid ? (16'd1 << disp_frame) : 16'd0) |
                         (fwd_v ? (16'd1 << fwd_s) : 16'd0) | (bwd_v ? (16'd1 << bwd_s) : 16'd0);
    reg  [4:0] free_slot;
    integer i;
    always @(*) begin
        free_slot = 5'd16;
        for (i = NSLOT - 1; i >= 0; i = i - 1)
            if (!busy_s[i]) free_slot = i[4:0];
    end

    // ------------------------------------------------------------------
    // Slice and macroblock state
    // ------------------------------------------------------------------
    reg [4:0]  qsc;
    reg [7:0]  mb_row;
    reg [7:0]  mx, my;         // the macroblock being decoded
    reg        sl_first;       // no macroblock of this slice yet
    reg [6:0]  incr;           // macroblock_address_increment, escapes added
    reg [5:0]  mba_q;          // the increment's code, from S_MBA for S_MBB
    reg [6:0]  nskip;
    reg        m_q, m_f, m_b, m_p, m_i;
    reg        last_f, last_b; // the previous macroblock's directions (B skip)
    reg        dctt;
    reg [13:0] pmv00, pmv01, pmv10, pmv11;   // PMV[0][s][t], signed
    reg        mv_s, mv_t;     // the component being decoded
    reg        mvzero, mvneg;  // motion_code is 0; is negative
    reg [3:0]  mvm1;           // Abs(motion_code) - 1, 0 to 15
    reg [7:0]  mvres;          // motion_residual, 0 when there is none
    reg [10:0] dcp0, dcp1, dcp2;             // dct_dc_pred[cc]
    reg [5:0]  pat;
    reg [2:0]  bk;             // block 0..5
    reg [6:0]  n;              // next scan position
    reg        first;
    reg [3:0]  dcsz;
    reg [1:0]  drain;
    reg        lv_valid, lv_first;
    reg [5:0]  lv_k;
    reg [11:0] lv_level;
    reg        lv_ovr;
    reg        c_done;
    reg        blk_mm;

    wire [14:0] mbw_n = {1'b0, hsize} + 15'd15;
    wire [14:0] mbh_p = {1'b0, vsize} + 15'd15;
    wire [14:0] mbh_i = {1'b0, vsize} + 15'd31;
    wire [6:0] quant_scale = qst ? nonlinear(qsc) : {qsc, 1'b0};
    wire [7:0] dc_mult = 8'd8 >> dcprec;
    wire [10:0] dc_reset = 11'd128 << dcprec;

    // ------------------------------------------------------------------
    // coef_iq and idct8
    // ------------------------------------------------------------------
    // The weight of each level is looked up here, from a copy of the two
    // matrices, and registered with the level a cycle before `coef_iq`
    // takes it, which is given it directly (`i_wovr`). In `coef_iq` the
    // scan, the matrix and W x scale are one clock from its inputs:
    // 10.09 ns of 10 from `lv_k` in `gpu2d`'s build. Here the lookup
    // and the product are in different clocks. `coef_iq` is unchanged;
    // its own copy of the matrices is written and no longer read.
    reg  [7:0]  wq [0:127];
    wire [5:0]  wq_wnat, lv_nat;
    scan8 u_wscan (.k(m_k), .alt(1'b0), .nat(wq_wnat));
    scan8 u_lscan (.k(lv_k), .alt(altsc), .nat(lv_nat));
    always @(posedge clk) begin
        if (m_we && !m_sel[1]) wq[{m_sel[0], wq_wnat}] <= m_data;
    end
    reg         p_valid, p_first, p_ni;
    reg  [5:0]  p_k;
    reg  [11:0] p_level;
    reg  [7:0]  p_w;
    reg  [6:0]  p_qs;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            p_valid <= 1'b0; p_first <= 1'b0; p_ni <= 1'b0;
            p_k <= 6'd0; p_level <= 12'd0; p_w <= 8'd0; p_qs <= 7'd0;
        end else begin
            p_valid <= lv_valid;
            p_first <= lv_first;
            p_ni <= ~m_i;
            p_k <= lv_k;
            p_level <= lv_level;
            p_w <= lv_ovr ? dc_mult : wq[{~m_i, lv_nat}];
            p_qs <= lv_ovr ? 7'd16 : quant_scale;
        end
    end
    wire        iq_v;
    wire [5:0]  iq_a;
    wire [11:0] iq_c;
    wire        iq_par;
    coef_iq u_iq (
        .clk(clk), .rst_n(rst_n),
        .m_we(m_we), .m_sel(m_sel), .m_k(m_k), .m_data(m_data),
        .i_valid(p_valid), .i_first(p_first), .i_k(p_k), .i_alt(altsc),
        .i_level(p_level), .i_wsel(2'd0), .i_wovr(1'b1), .i_w(p_w),
        .i_qs(p_qs), .i_nonintra(p_ni),
        .o_valid(iq_v), .o_addr(iq_a), .o_coef(iq_c), .o_par(iq_par)
    );
    wire        c_ready;
    wire        o_valid;
    wire        o_ready;
    wire [2:0]  o_row;
    wire [71:0] o_data;
    wire [2:0]  o_tag;
    idct8 #(.TAGW(3)) u_idct (
        .clk(clk), .rst_n(rst_n),
        .c_ready(c_ready), .c_we(iq_v), .c_addr(iq_a), .c_data(iq_c),
        .c_done(c_done), .c_mm(blk_mm), .c_tag(bk),
        .o_valid(o_valid), .o_ready(o_ready), .o_row(o_row), .o_data(o_data), .o_tag(o_tag)
    );

    // ------------------------------------------------------------------
    // The macroblock descriptor, and reconstruction
    // ------------------------------------------------------------------
    reg        d_v;            // a macroblock is being reconstructed
    reg [6:0]  d_x, d_y;
    reg        d_intra, d_f, d_b, d_dct;
    reg [5:0]  d_pat;
    reg [13:0] d_fx, d_fy, d_bx, d_by;
    reg [3:0]  d_fs, d_bs, d_cs;
    reg [1:0]  r_ph;           // 0 first prediction, 1 second, 2 rows
    reg        r_go;
    reg [2:0]  r_b;
    reg [2:0]  r_r;
    reg [3:0]  blk_inflight;

    wire mc_busy;
    reg  mc_start, mc_avg;
    reg  [13:0] mc_x, mc_y;
    reg  [3:0]  mc_slot;
    wire        mc_cv;
    wire [23:0] mc_ca;
    wire [3:0]  mc_cl;
    wire        r_lum   = (r_b < 3'd4);
    wire [3:0]  p_row   = r_lum ? (d_dct ? {r_r, r_b[1]} : {r_b[1], r_r}) : {1'b0, r_r};
    wire [1:0]  p_plane = r_lum ? 2'd0 : (r_b == 3'd4) ? 2'd1 : 2'd2;
    wire [63:0] p_data;
    mpeg2_mc #(.TW(TW), .TH(TH)) u_mc (
        .clk(clk), .rst_n(rst_n),
        .start(mc_start), .avg(mc_avg), .slot(mc_slot),
        .mbx(d_x), .mby(d_y), .mvx(mc_x), .mvy(mc_y),
        .busy(mc_busy),
        .cmd_valid(mc_cv), .cmd_ready(cmd_ready[1]), .cmd_addr(mc_ca), .cmd_len(mc_cl),
        .rd_valid(rd_valid[1]), .rd_data(rd_data[31:16]),
        .p_plane(p_plane), .p_row(p_row), .p_half(r_b[0]), .p_data(p_data)
    );

    wire        coded   = d_pat[3'd5 - r_b];
    wire [71:0] res     = coded ? o_data : 72'd0;
    wire [63:0] pred    = d_intra ? 64'd0 : p_data;
    wire [63:0] px;
    row_add u_add (.pred(pred), .res(res), .out(px));

    wire        rows_on = d_v & (r_ph == 2'd2) & r_go;
    wire        wr_rv   = rows_on & (~coded | o_valid);
    wire        wr_rr;
    assign o_ready = rows_on & coded & wr_rr;
    wire [10:0] wr_x = r_lum ? {d_x, r_b[0], 3'd0} : {1'b0, d_x, 3'd0};
    wire [10:0] wr_y = r_lum ? {d_y, p_row} : {1'b0, d_y, r_r};
    wire        wr_idle;
    wire        cmd_v0, cmd_we0;
    wire [23:0] cmd_a0;
    wire [3:0]  cmd_l0;
    wire        wr_v0;
    wire [15:0] wr_d0;
    wire [1:0]  wr_be0;
    blk_wr #(.TW(TW), .TH(TH)) u_wr (
        .clk(clk), .rst_n(rst_n),
        .r_valid(wr_rv), .r_ready(wr_rr), .r_slot(d_cs), .r_plane(p_plane),
        .r_x(wr_x), .r_y(wr_y), .r_data(px),
        .cmd_valid(cmd_v0), .cmd_ready(cmd_ready[0]), .cmd_we(cmd_we0),
        .cmd_addr(cmd_a0), .cmd_len(cmd_l0),
        .wr_valid(wr_v0), .wr_ready(wr_ready[0]), .wr_data(wr_d0), .wr_be(wr_be0),
        .idle(wr_idle)
    );
    assign cmd_valid = {mc_cv, cmd_v0};
    assign cmd_we    = {1'b0, cmd_we0};
    assign cmd_addr  = {mc_ca, cmd_a0};
    assign cmd_len   = {mc_cl, cmd_l0};
    assign wr_valid  = {1'b0, wr_v0};
    assign wr_data   = {16'd0, wr_d0};
    assign wr_be     = {2'b00, wr_be0};

    wire row_done = wr_rv & wr_rr;
    wire blk_in   = c_done & c_ready;
    wire blk_out  = o_valid & o_ready & (o_row == 3'd7);
    wire all_done = ~d_v & (blk_inflight == 4'd0) & wr_idle & ~mc_busy;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            r_ph <= 2'd0;
            r_go <= 1'b0;
            r_b <= 3'd0;
            r_r <= 3'd0;
            mc_start <= 1'b0;
            mc_avg <= 1'b0;
            mc_x <= 14'd0;
            mc_y <= 14'd0;
            mc_slot <= 4'd0;
            blk_inflight <= 4'd0;
        end else begin
            mc_start <= 1'b0;
            blk_inflight <= blk_inflight + {3'd0, blk_in} - {3'd0, blk_out};
            if (d_v) begin
                case (r_ph)
                    2'd0: if (!r_go) begin
                        // The first prediction: forward if any, else backward.
                        if (!d_intra) begin
                            mc_start <= 1'b1;
                            mc_avg <= 1'b0;
                            mc_x <= d_f ? d_fx : d_bx;
                            mc_y <= d_f ? d_fy : d_by;
                            mc_slot <= d_f ? d_fs : d_bs;
                        end
                        r_go <= 1'b1;
                    end else if (!mc_start && !mc_busy) begin
                        r_go <= 1'b0;
                        r_ph <= (d_f & d_b & ~d_intra) ? 2'd1 : 2'd2;
                        if (!(d_f & d_b & ~d_intra)) r_go <= 1'b1;
                    end
                    2'd1: if (!r_go) begin
                        mc_start <= 1'b1;
                        mc_avg <= 1'b1;
                        mc_x <= d_bx;
                        mc_y <= d_by;
                        mc_slot <= d_bs;
                        r_go <= 1'b1;
                    end else if (!mc_start && !mc_busy) begin
                        r_ph <= 2'd2;
                    end
                    default: if (row_done) begin
                        r_r <= r_r + 3'd1;
                        if (r_r == 3'd7) r_b <= r_b + 3'd1;
                    end
                endcase
            end else begin
                r_ph <= 2'd0;
                r_go <= 1'b0;
                r_b <= 3'd0;
                r_r <= 3'd0;
            end
        end
    end
    // The macroblock is done with its last row of block 5.
    wire d_end = d_v & (r_ph == 2'd2) & row_done & (r_b == 3'd5) & (r_r == 3'd7);

    // ------------------------------------------------------------------
    // Motion vectors (7.6.3.1)
    // ------------------------------------------------------------------
    // S_MVC takes motion_code, S_MVR the residual, and S_MVA forms the
    // vector from the two registered, so that no path runs from the
    // window through the arithmetic into a predictor. 7.6.3.1's
    //   delta = (Abs(motion_code) - 1) * f + motion_residual + 1, negated
    //           for a negative code (motion_code itself when f is 1 or the
    //           code is 0)
    // is formed without a second adder: the residual has r_size bits, so
    // (Abs - 1) << r_size plus the residual is their OR, t, and delta is
    // t + 1, or -(t + 1) = ~t. The wrap into [low, high] adds or subtracts
    // range, 32 f = 2^(5 + r_size), to a sum in [2 low, 2 high], so it is
    // the sum sign-extended from bit 4 + r_size: exact for the f_codes 1
    // to 9 a vector may be read with (6.3.10; others are refused).
    wire [3:0]  fcode  = mv_s ? (mv_t ? fc11 : fc10) : (mv_t ? fc01 : fc00);
    wire [3:0]  rsize  = fcode - 4'd1;
    wire        fc_bad = (fcode == 4'd0) | (fcode > 4'd9);
    wire [13:0] pmv_c  = mv_s ? (mv_t ? pmv11 : pmv10) : (mv_t ? pmv01 : pmv00);
    wire        has_res = (fcode != 4'd1) & ~mvzero;
    wire [7:0]  resid  = has_res ? top(peek, {2'd0, rsize})[7:0] : 8'd0;
    wire [12:0] mvt    = ({9'd0, mvm1} << rsize) | {5'd0, mvres};
    wire [13:0] delta  = mvzero ? 14'd0 : mvneg ? ~{1'b0, mvt} : ({1'b0, mvt} + 14'd1);
    wire [13:0] vsum   = pmv_c + delta;
    // The sign bit, 4 + r_size: 12 at most (r_size 8 at f_code 9).
    wire [3:0]  vtop   = rsize[3] ? 4'd12 : ({1'b0, rsize[2:0]} + 4'd4);
    reg  [13:0] vwrap;
    integer vb;
    always @(*) begin
        for (vb = 0; vb < 14; vb = vb + 1)
            vwrap[vb] = (vb <= vtop) ? vsum[vb] : vsum[vtop];
    end

    // ------------------------------------------------------------------
    // Coefficients
    // ------------------------------------------------------------------
    wire        use1   = m_i & ivlc;
    wire [4:0]  t_len  = use1 ? dct1_len : dct0_len;
    wire [13:0] t_val  = use1 ? dct1 : dct0;
    wire [5:0]  t_skip = use1 ? dct1_skip : dct0_skip;
    wire [5:0]  t_fskip = use1 ? dct1_fskip : dct0_fskip;   // 0: a code longer than 8 bits
    wire        t_eob  = t_val[13];
    wire        t_esc  = t_val[12];
    wire [5:0]  t_run  = t_val[11:6];
    wire [5:0]  t_lev  = t_val[5:0];
    // The sign after the code, and the level negated, from the table:
    // as first written the sign was the window shifted by the code's
    // length and the level negated after it, 10.07 ns of 10 into
    // `lv_level` in `gpu2d`'s build.
    wire        t_neg  = use1 ? dct1_neg : dct0_neg;
    wire [5:0]  t_nlev = use1 ? dct1_nlev : dct0_nlev;
    // B.14's "1 s" for the first coefficient of a non-intra block.
    wire        first1 = first & ~m_i & peek[31];
    wire [6:0]  esc_run = {1'b0, peek[25:20]};
    // Where the run lands, and whether past the 64th coefficient: each
    // way formed beside the other and chosen after, the run compared with
    // what is left (63 - n, from a register) rather than added first, so
    // that no adder waits for the table. (As first written one adder took
    // the chosen run: 9.3 to 9.9 ns from the window into `st` and `n`.)
    wire [5:0]  n_left  = 6'd63 - n[5:0];          // n is 64 after the last coefficient
    wire        run_far = n[6] | (t_run > n_left);
    wire        esc_far = n[6] | (esc_run[5:0] > n_left);
    wire [5:0]  k_run   = n[5:0] + t_run;
    wire [5:0]  k_esc   = n[5:0] + esc_run[5:0];
    wire [6:0]  n1      = n + 7'd1;
    wire [6:0]  n_run   = n1 + {1'b0, t_run};
    wire [6:0]  n_esc   = n1 + esc_run;
    wire [11:0] esc_lev = peek[19:8];
    wire [3:0]  dc_len  = (bk < 3'd4) ? dcl_len : dcc_len;
    wire [3:0]  dc_sz   = (bk < 3'd4) ? dcl : dcc;
    // dct_dc_differential (7.2.1): S_DCD registers the dcsz bits and
    // whether the first of them is 0, and S_DCE, in the cycle S_DCD waits
    // for them to be consumed, adds the difference to the predictor. A
    // difference whose first bit is 0 is bits + 1 - 2^dcsz, which is
    // (bits | ~mask) + 1 in eleven bits: the 1 is the adder's carry in.
    // (As first written the comparison with half the range, the two
    // corrections and the predictor's sum came from the window in one
    // cycle: 10.06 ns into `lv_level` in `gpu2d`'s build with 9 ns asked.)
    wire [10:0] dc_bits = top(peek, {2'd0, dcsz})[10:0];
    reg  [10:0] dcb_q;
    reg         dcn_q;
    wire [10:0] dc_pred = (bk < 3'd4) ? dcp0 : (bk == 3'd4) ? dcp1 : dcp2;
    wire [10:0] dc_add  = dcn_q ? (dcb_q | ~(11'h7FF >> (4'd11 - dcsz))) : dcb_q;
    wire [10:0] dc_val  = dc_pred + dc_add + {10'd0, dcn_q};


    // ------------------------------------------------------------------
    // The control
    // ------------------------------------------------------------------
    wire [3:0]  mt_len = (ptype == 2'd1) ? {1'b0, mbt_i_len} : (ptype == 2'd2) ? {1'b0, mbt_p_len} : {1'b0, mbt_b_len};
    wire [4:0]  mt     = (ptype == 2'd1) ? mbt_i : (ptype == 2'd2) ? mbt_p : mbt_b;
    wire [7:0]  nx     = (mx == mbw - 8'd1) ? 8'd0 : mx + 8'd1;
    wire [7:0]  ny     = (mx == mbw - 8'd1) ? my + 8'd1 : my;

    // ------------------------------------------------------------------
    // What each state consumes. S_AC, a coefficient a cycle, consumes in
    // the cycle it reads the window, a Mealy output, so that the next
    // state reads the bits after; it decides last, and its own bit of
    // `st` selects it, so the decode of B.14 / B.15 goes straight into
    // the window's shift. Every other state's consumption is registered
    // (`skq`) and made the cycle after (`hold`), when the state machine
    // waits: a cycle for each header element that consumes, and no path
    // from the other tables and the state compare into the window. (As
    // first written every state consumed as S_AC does; with the window
    // aligned that path was 10.0 to 10.5 ns of 10.)
    // ------------------------------------------------------------------
    reg  [5:0]  wslow;
    reg  [5:0]  skq;
    // A refusal's bit of `status`, set a cycle after the state that finds
    // it: as first written every state's finding went straight into
    // `status`, whose eight bits shared one enable, the OR of them all.
    reg  [4:0]  sset;
    // S_AC found a run past the 64th coefficient: the block ends the
    // cycle after, consuming nothing more (see S_AC).
    reg         ac_far;
    reg         hold;
    always @(*) begin
        if (hold) wskip = skq;
        else if (st[6] && !ac_far && wcount[6:5] != 2'd0) wskip = first1 ? 6'd2 : t_fskip;
        else wskip = 6'd0;
    end
    always @(*) begin
        wslow = 6'd0;
        if (st[6] && !ac_far) begin
            // The end of the stream, fewer than 32 bits left: S_AC too
            // goes through `skq`, clamped there to what the window holds,
            // so that its own path never asks for more and the window
            // need not check (SAT = 0).
            if (ended && wcount < 7'd32) wslow = first1 ? 6'd2 : t_skip;
            // A code longer than 8 bits (rare: the long codes are the rare
            // ones) is consumed through `skq` too, a cycle later.
            else if (wcount >= 7'd32 && !first1 && t_fskip == 6'd0) wslow = t_skip;
        end else case (st)
            S_SYNC: if (!aligned) wslow = {3'd0, wcount[2:0]};
                    else if (wcount >= 7'd32) wslow = sc_here ? 6'd32 : 6'd8;
                    else if (ended) wslow = wcount[5:0];
            S_SEQ0:  if (full32) wslow = 6'd32;
            S_SEQ1:  if (full32) wslow = 6'd30;
            S_MLOAD: if (full32) wslow = 6'd1;
            S_MREAD: if (full32) wslow = 6'd8;
            S_EXT:   if (full32 && peek[31:28] == 4'd3) wslow = 6'd4;
            S_SL0:   if (full32) wslow = peek[26] ? 6'd14 : 6'd6;
            S_SL1:   if (full32) wslow = peek[31] ? 6'd9 : 6'd1;
            S_MBA:   if (full32 && peek[31:9] != 23'd0)
                         wslow = (peek[31:21] == 11'b00000001000) ? 6'd11 : {2'd0, mba_len};
            S_MBT:   if (full32) wslow = {2'd0, mt_len};
            S_MOT:   if (full32 && (m_f || m_b) && !fpfd) wslow = 6'd2;
            S_DCTT:  if (full32 && !fpfd && (m_i || m_p)) wslow = 6'd1;
            S_QS:    if (full32 && m_q) wslow = 6'd5;
            S_MVC:   if (full32) wslow = {2'd0, mcode_len};
            S_MVR:   if (full32 && has_res) wslow = {2'd0, rsize};
            S_MARK:  if (full32 && m_i && cmv) wslow = 6'd1;
            S_CBP:   if (full32 && m_p) wslow = {2'd0, cbp_len};
            S_DC:    if (full32) wslow = {2'd0, dc_len};
            S_DCD:   if (full32) wslow = {2'd0, dcsz};
            default: ;
        endcase
        // At the end of the stream a state may ask for more than the
        // window holds: `skq` takes what is left, which is consuming it.
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            st <= S_SYNC;
            code <= 8'd0;
            ended <= 1'b0;
            hsize <= 14'd0; vsize <= 14'd0;
            prog_seq <= 1'b1;
            seq_ok <= 1'b0;
            seq_hdr <= 1'b0;
            mbw <= 8'd0; mbh <= 8'd0;
            ptype <= 2'd0;
            pic_ok <= 1'b0;
            pce <= 1'b0;
            fc00 <= 4'd0; fc01 <= 4'd0; fc10 <= 4'd0; fc11 <= 4'd0;
            dcprec <= 2'd0;
            fpfd <= 1'b1; cmv <= 1'b0; qst <= 1'b0; ivlc <= 1'b0; altsc <= 1'b0;
            pic_act <= 1'b0;
            pic_bad <= 1'b0;
            mtgt <= 2'd0; mstep <= 2'd0; mext <= 1'b0; mi <= 7'd0;
            m_we <= 1'b0; m_sel <= 2'd0; m_k <= 6'd0; m_data <= 8'd0;
            held <= 16'd0;
            fwd_s <= 4'd0; bwd_s <= 4'd0; cur_s <= 4'd0;
            fwd_v <= 1'b0; bwd_v <= 1'b0; bwd_shown <= 1'b1;
            cur_anchor <= 1'b0;
            npic <= 32'd0;
            disp_valid <= 1'b0; disp_frame <= 4'd0; disp_poc <= 32'd0;
            disp_w <= 12'd0; disp_h <= 12'd0;
            stat <= 5'd0;
            sset <= 5'd0;
            ac_far <= 1'b0;
            qsc <= 5'd0; mb_row <= 8'd0; mx <= 8'd0; my <= 8'd0;
            sl_first <= 1'b0; incr <= 7'd0; mba_q <= 6'd0; nskip <= 7'd0;
            m_q <= 1'b0; m_f <= 1'b0; m_b <= 1'b0; m_p <= 1'b0; m_i <= 1'b0;
            last_f <= 1'b0; last_b <= 1'b0; dctt <= 1'b0;
            pmv00 <= 14'd0; pmv01 <= 14'd0; pmv10 <= 14'd0; pmv11 <= 14'd0;
            mv_s <= 1'b0; mv_t <= 1'b0;
            mvzero <= 1'b1; mvneg <= 1'b0; mvm1 <= 4'd0; mvres <= 8'd0;
            dcp0 <= 11'd0; dcp1 <= 11'd0; dcp2 <= 11'd0;
            dcb_q <= 11'd0; dcn_q <= 1'b0;
            pat <= 6'd0; bk <= 3'd0; n <= 7'd0; first <= 1'b0; dcsz <= 4'd0; drain <= 2'd0;
            lv_valid <= 1'b0; lv_first <= 1'b0; lv_k <= 6'd0; lv_level <= 12'd0; lv_ovr <= 1'b0;
            c_done <= 1'b0; blk_mm <= 1'b0;
            skq <= 6'd0; hold <= 1'b0;
            d_v <= 1'b0; d_x <= 7'd0; d_y <= 7'd0; d_intra <= 1'b0; d_f <= 1'b0; d_b <= 1'b0;
            d_dct <= 1'b0; d_pat <= 6'd0;
            d_fx <= 14'd0; d_fy <= 14'd0; d_bx <= 14'd0; d_by <= 14'd0;
            d_fs <= 4'd0; d_bs <= 4'd0; d_cs <= 4'd0;
        end else begin
            m_we <= 1'b0;
            lv_valid <= 1'b0;
            sset <= 5'd0;
            stat <= stat | sset;
            c_done <= 1'b0;
            if (take & in_last) ended <= 1'b1;
            else if (take) ended <= 1'b0;
            if (disp_valid & disp_ready) begin
                disp_valid <= 1'b0;
                held[disp_frame] <= 1'b1;
            end
            if (rel_valid) held[rel_frame] <= 1'b0;
            if (d_end) d_v <= 1'b0;
            if (hold) begin
                hold <= 1'b0;
                skq <= 6'd0;
            end else begin
                hold <= (wslow != 6'd0);
                // Never more than the window holds now: a byte that comes in
                // meanwhile (a stream after one that ended short) is kept.
                skq <= ({1'b0, wslow} > wcount) ? wcount[5:0] : wslow;
            end

            // S_MBB and S_DCE run in the cycle the state before them
            // waits: see S_MBA.
            if (!hold || (st[5] && st[4])) case (st)
            // ---------------------------------------------------------- start codes
            S_SYNC: if (!aligned) begin
            end else if (wcount >= 7'd32) begin
                if (sc_here) begin
                    code <= peek[7:0];
                    st <= (pic_act && (peek[7:0] == 8'h00 || peek[7:0] > 8'hAF)) ? S_PEND : S_CODE;
                end else begin
                end
            end else if (ended) begin
                // What is left cannot hold a start code: the stream is over.
                st <= pic_act ? S_PEND : S_EOS;
                code <= 8'hB7;
            end
            S_PEND: if (all_done && !disp_valid) begin
                // The picture is whole in memory. A B picture is shown now;
                // an anchor when the next one begins or the stream ends.
                pic_act <= 1'b0;
                if (!pic_bad && !cur_anchor) begin
                    disp_valid <= 1'b1;
                    disp_frame <= cur_s;
                    disp_poc <= npic;
                    npic <= npic + 32'd1;
                end
                st <= S_CODE;
            end
            S_CODE: begin
                if (code == 8'hB3) begin
                    st <= S_SEQ0;
                end else if (code == 8'hB5) begin
                    st <= S_EXT;
                end else if (code == 8'h00) begin
                    st <= S_PIC;
                end else if (code >= 8'h01 && code <= 8'hAF) begin
                    st <= (pic_act || (pic_ok && pce && !pic_bad)) ? S_SCHK : S_SYNC;
                end else if (code == 8'hB7) begin
                    st <= S_EOS;
                end else begin
                    st <= S_SYNC;
                end
            end
            S_EOS: if (all_done && !disp_valid) begin
                // The end: the newest anchor is shown, the references go.
                if (bwd_v && !bwd_shown) begin
                    disp_valid <= 1'b1;
                    disp_frame <= bwd_s;
                    disp_poc <= npic;
                    npic <= npic + 32'd1;
                end
                bwd_shown <= 1'b1;
                fwd_v <= 1'b0;
                bwd_v <= 1'b0;
                st <= S_FLUSH;
            end
            S_FLUSH: if (!ended || take || wcount >= 7'd32) st <= S_SYNC;
            // ---------------------------------------------------------- sequence header
            S_SEQ0: if (full32) begin
                hsize[11:0] <= peek[31:20];
                vsize[11:0] <= peek[19:8];
                hsize[13:12] <= 2'd0;
                vsize[13:12] <= 2'd0;
                st <= S_SEQ1;
            end
            S_SEQ1: if (full32) begin
                // bit_rate_value, marker, vbv_buffer_size_value, constrained_parameters_flag
                seq_hdr <= 1'b1;
                seq_ok <= 1'b0;
                mext <= 1'b0;
                mstep <= 2'd0;
                st <= S_MLOAD;
            end
            S_MLOAD: if (full32) begin
                // A load flag: the sequence header has two, the quant
                // matrix extension four; without a load, the sequence
                // header resets to the default (6.3.11).
                mtgt <= mstep;
                mi <= 7'd0;
                if (peek[31]) st <= S_MREAD;
                else if (!mext) st <= S_MDFLT;
                else if (mstep == 2'd3) st <= S_SYNC;
                else mstep <= mstep + 2'd1;
            end
            S_MREAD: if (full32) begin
                m_we <= ~mtgt[1];
                m_sel <= mtgt;
                m_k <= mi[5:0];
                m_data <= peek[31:24];
                mi <= mi + 7'd1;
                if (mi == 7'd63) begin
                    if (mstep == (mext ? 2'd3 : 2'd1)) st <= S_SYNC;
                    else begin
                        mstep <= mstep + 2'd1;
                        st <= S_MLOAD;
                    end
                end
            end
            S_MDFLT: begin
                m_we <= 1'b1;
                m_sel <= mtgt;
                m_k <= mi[5:0];
                m_data <= mtgt[0] ? 8'd16 : dflt_intra(mi[5:0]);
                mi <= mi + 7'd1;
                if (mi == 7'd63) begin
                    if (mstep == 2'd1) st <= S_SYNC;
                    else begin
                        mstep <= mstep + 2'd1;
                        st <= S_MLOAD;
                    end
                end
            end
            // ---------------------------------------------------------- extensions
            S_EXT: if (full32) begin
                case (peek[31:28])
                    4'd1: begin
                        // Sequence extension.
                        hsize[13:12] <= peek[16:15];
                        vsize[13:12] <= peek[14:13];
                        prog_seq <= peek[19];
                        if (peek[18:17] != 2'd1) begin
                            sset[0] <= 1'b1;
                            seq_ok <= 1'b0;
                        end else begin
                            seq_ok <= seq_hdr;
                        end
                        seq_hdr <= 1'b0;
                        st <= S_SYNC;
                    end
                    4'd3: begin
                        // Quant matrix extension.
                        mext <= 1'b1;
                        mstep <= 2'd0;
                        st <= S_MLOAD;
                    end
                    4'd5, 4'd9, 4'd10: begin
                        // Sequence scalable, picture spatial or temporal
                        // scalable extension.
                        sset[0] <= 1'b1;
                        seq_ok <= 1'b0;
                        pic_ok <= 1'b0;
                        st <= S_SYNC;
                    end
                    4'd8: begin
                        // Picture coding extension.
                        fc00 <= peek[27:24];
                        fc01 <= peek[23:20];
                        fc10 <= peek[19:16];
                        fc11 <= peek[15:12];
                        dcprec <= peek[11:10];
                        fpfd <= peek[6];
                        cmv <= peek[5];
                        qst <= peek[4];
                        ivlc <= peek[3];
                        altsc <= peek[2];
                        pce <= 1'b1;
                        if (peek[9:8] != 2'd3) begin
                            sset[0] <= 1'b1;
                            pic_ok <= 1'b0;
                        end
                        st <= S_SYNC;
                    end
                    default: st <= S_SYNC;
                endcase
            end
            // ---------------------------------------------------------- picture header
            S_PIC: if (full32) begin
                ptype <= peek[20:19];
                pce <= 1'b0;
                pic_bad <= 1'b0;
                if (!seq_ok) begin
                    // No sequence extension since the sequence header (MPEG-1),
                    // or a sequence refused.
                    pic_ok <= 1'b0;
                    sset[0] <= 1'b1;
                end else if (peek[21:19] == 3'd1 || peek[21:19] == 3'd2 || peek[21:19] == 3'd3) begin
                    pic_ok <= 1'b1;
                end else begin
                    sset[0] <= 1'b1;
                    pic_ok <= 1'b0;
                end
                // mb_width and mb_height (6.3.3) for this picture.
                mbw <= mbw_n[14:4];
                mbh <= prog_seq ? mbh_p[14:4] : {mbh_i[14:5], 1'b0};
                st <= S_SYNC;
            end
            // ---------------------------------------------------------- the first slice
            S_SCHK: begin
                if (pic_act) begin
                    st <= pic_bad ? S_SYNC : S_SL0;
                end else if ({6'd0, mbw} > 2 * TW || {6'd0, mbh} > 2 * TH ||
                             hsize > 14'd2048 || vsize > 14'd2048) begin
                    sset[2] <= 1'b1;
                    pic_ok <= 1'b0;
                    st <= S_SYNC;
                end else if ((ptype == 2'd2 && !bwd_v) || (ptype == 2'd3 && (!fwd_v || !bwd_v))) begin
                    sset[4] <= 1'b1;
                    pic_ok <= 1'b0;
                    st <= S_SYNC;
                end else begin
                    st <= S_SLICE;
                end
            end
            S_SLICE: begin
                // An I or P picture begins: the newest anchor is shown, and
                // becomes the forward reference.
                if (ptype == 2'd3) begin
                    st <= S_PST2;
                end else if (!(bwd_v && !bwd_shown) || !disp_valid) begin
                    if (bwd_v && !bwd_shown) begin
                        disp_valid <= 1'b1;
                        disp_frame <= bwd_s;
                        disp_poc <= npic;
                        npic <= npic + 32'd1;
                    end
                    bwd_shown <= 1'b1;
                    fwd_s <= bwd_s;
                    fwd_v <= bwd_v;
                    bwd_v <= 1'b0;
                    st <= S_PST2;
                end
            end
            S_PST2: if (free_slot != 5'd16) begin
                // A slot no reference, offer or display holds.
                cur_s <= free_slot[3:0];
                cur_anchor <= (ptype != 2'd3);
                if (ptype != 2'd3) begin
                    bwd_s <= free_slot[3:0];
                    bwd_v <= 1'b1;
                    bwd_shown <= 1'b0;
                end
                disp_w <= hsize[11:0];
                disp_h <= vsize[11:0];
                pic_act <= 1'b1;
                st <= S_SL0;
            end
            // ---------------------------------------------------------- slice
            S_SL0: if (full32) begin
                mb_row <= code - 8'd1;
                qsc <= peek[31:27];
                sl_first <= 1'b1;
                incr <= 7'd0;
                pmv00 <= 14'd0; pmv01 <= 14'd0; pmv10 <= 14'd0; pmv11 <= 14'd0;
                dcp0 <= dc_reset; dcp1 <= dc_reset; dcp2 <= dc_reset;
                if (code - 8'd1 >= mbh || peek[31:27] == 5'd0) begin
                    sset[3] <= 1'b1;
                    st <= S_ERR;
                end else if (peek[26]) begin
                    // slice_extension_flag, intra_slice,
                    // slice_picture_id_enable, slice_picture_id.
                    st <= S_SL1;
                end else begin
                    st <= S_MBA;
                end
            end
            S_SL1: if (full32) begin
                // extra_bit_slice, and extra_information_slice while it is 1.
                if (!peek[31]) begin
                    st <= S_MBA;
                end
            end
            // ---------------------------------------------------------- macroblock
            S_MBA: if (full32) begin
                if (peek[31:9] == 23'd0) begin
                    // Twenty-three zeros: the next start code. The slice is over.
                    st <= S_SYNC;
                end else if (peek[31:21] == 11'b00000001000) begin
                    incr <= incr + 7'd33;
                end else if (mba_len == 4'd0 || mba == 6'd34) begin
                    sset[3] <= 1'b1;
                    st <= S_ERR;
                end else begin
                    // The increment is registered and placed in S_MBB, in
                    // the cycle this state waits for its code to be
                    // consumed: as first written the sum with `incr` and
                    // its comparison with `mbw` came straight from the
                    // table, 10.61 ns of 10 into `status`'s enable in
                    // `gpu2d`'s build. No cycle is added.
                    mba_q <= mba;
                    st <= S_MBB;
                end
            end
            S_MBB: begin
                incr <= 7'd0;
                if (sl_first) begin
                    sl_first <= 1'b0;
                    if ({1'b0, incr} + {2'd0, mba_q} > {1'b0, mbw}) begin
                        sset[3] <= 1'b1;
                        st <= S_ERR;
                    end else begin
                        mx <= {1'b0, incr} + {2'd0, mba_q} - 8'd1;
                        my <= mb_row;
                        st <= S_MBT;
                    end
                end else begin
                    nskip <= incr + {1'b0, mba_q} - 7'd1;
                    if (incr + {1'b0, mba_q} != 7'd1 && ptype == 2'd1) begin
                        sset[3] <= 1'b1;
                        st <= S_ERR;
                    end else begin
                        st <= S_SKIP;
                    end
                end
            end
            S_SKIP: begin
                if (ny >= mbh) begin
                    sset[3] <= 1'b1;
                    st <= S_ERR;
                end else if (nskip == 7'd0) begin
                    mx <= nx;
                    my <= ny;
                    st <= S_MBT;
                end else if (!d_v) begin
                    // A skipped macroblock (7.6.6): prediction only. In a P
                    // picture forward with a zero vector, the predictors
                    // reset; in a B picture as the macroblock before, from
                    // the predictors. The DC predictors reset (7.2.1).
                    mx <= nx;
                    my <= ny;
                    nskip <= nskip - 7'd1;
                    d_v <= 1'b1;
                    d_x <= nx[6:0];
                    d_y <= ny[6:0];
                    d_intra <= 1'b0;
                    d_dct <= 1'b0;
                    d_pat <= 6'd0;
                    d_f <= (ptype == 2'd2) | last_f;
                    d_b <= (ptype == 2'd3) & last_b;
                    d_fx <= (ptype == 2'd2) ? 14'd0 : pmv00;
                    d_fy <= (ptype == 2'd2) ? 14'd0 : pmv01;
                    d_bx <= pmv10;
                    d_by <= pmv11;
                    d_fs <= fwd_s;
                    d_bs <= bwd_s;
                    d_cs <= cur_s;
                    if (ptype == 2'd2) begin
                        pmv00 <= 14'd0; pmv01 <= 14'd0; pmv10 <= 14'd0; pmv11 <= 14'd0;
                    end
                    dcp0 <= dc_reset; dcp1 <= dc_reset; dcp2 <= dc_reset;
                end
            end
            S_MBT: if (full32) begin
                if (mt_len == 4'd0) begin
                    sset[3] <= 1'b1;
                    st <= S_ERR;
                end else begin
                    {m_q, m_f, m_b, m_p, m_i} <= mt;
                    st <= S_MOT;
                end
            end
            S_MOT: if (full32) begin
                // frame_motion_type: only frame-based (Table 6-17, '10').
                if ((m_f || m_b) && !fpfd) begin
                    if (peek[31:30] != 2'b10) begin
                        sset[1] <= 1'b1;
                        st <= S_ERR;
                    end else begin
                        st <= S_DCTT;
                    end
                end else begin
                    st <= S_DCTT;
                end
            end
            S_DCTT: if (full32) begin
                if (!fpfd && (m_i || m_p)) begin
                    dctt <= peek[31];
                end else begin
                    dctt <= 1'b0;
                end
                st <= S_QS;
            end
            S_QS: if (full32) begin
                if (m_q) begin
                    qsc <= peek[31:27];
                    if (peek[31:27] == 5'd0) sset[3] <= 1'b1;
                end
                mv_t <= 1'b0;
                if (m_f || (m_i && cmv)) begin
                    mv_s <= 1'b0;
                    st <= S_MVC;
                end else if (m_b) begin
                    mv_s <= 1'b1;
                    st <= S_MVC;
                end else begin
                    st <= S_MARK;
                end
            end
            S_MVC: if (full32) begin
                if (mcode_len == 4'd0 || fc_bad) begin
                    sset[3] <= 1'b1;
                    st <= S_ERR;
                end else begin
                    // `mcode` is five bits, so +16 and -16 are both
                    // 5'b10000: the sign is the code's last bit (B.10's
                    // 0000 0011 00s), peek[21].
                    mvzero <= (mcode == 5'd0);
                    mvneg <= mcode[4] & ~((mcode == 5'b10000) & ~peek[21]);
                    mvm1 <= mcode[4] ? ~mcode[3:0] : (mcode[3:0] - 4'd1);
                    st <= S_MVR;
                end
            end
            S_MVR: if (full32) begin
                // The residual.
                mvres <= resid;
                st <= S_MVA;
            end
            S_MVA: begin
                // The vector, the predictor (7.6.3.1).
                case ({mv_s, mv_t})
                    2'b00: pmv00 <= vwrap;
                    2'b01: pmv01 <= vwrap;
                    2'b10: pmv10 <= vwrap;
                    default: pmv11 <= vwrap;
                endcase
                if (!mv_t) begin
                    mv_t <= 1'b1;
                    st <= S_MVC;
                end else if (!mv_s && m_b) begin
                    mv_s <= 1'b1;
                    mv_t <= 1'b0;
                    st <= S_MVC;
                end else begin
                    st <= S_MARK;
                end
            end
            S_MARK: if (full32) begin
                                st <= S_CBP;
            end
            S_CBP: if (full32) begin
                if (m_p) begin
                    pat <= cbp;
                    if (cbp_len == 4'd0 || cbp == 6'd0) begin
                        sset[3] <= 1'b1;
                        st <= S_ERR;
                    end else begin
                        st <= S_DESC;
                    end
                end else begin
                    pat <= m_i ? 6'h3F : 6'h00;
                    st <= S_DESC;
                end
                // Predictors (7.6.3.4, Table 7-9): an intra macroblock with no
                // concealment vectors, and a P macroblock with no forward
                // vector, reset them; a non-intra macroblock resets the DC
                // predictors (7.2.1).
                if ((m_i && !cmv) || (ptype == 2'd2 && !m_i && !m_f)) begin
                    pmv00 <= 14'd0; pmv01 <= 14'd0; pmv10 <= 14'd0; pmv11 <= 14'd0;
                end
                if (!m_i) begin
                    dcp0 <= dc_reset; dcp1 <= dc_reset; dcp2 <= dc_reset;
                end
                last_f <= m_f;
                last_b <= m_b;
            end
            S_DESC: if (!d_v) begin
                d_v <= 1'b1;
                d_x <= mx[6:0];
                d_y <= my[6:0];
                d_intra <= m_i;
                d_f <= m_f | ((ptype == 2'd2) & ~m_i);
                d_b <= m_b;
                d_dct <= dctt;
                d_pat <= pat;
                d_fx <= pmv00;
                d_fy <= pmv01;
                d_bx <= pmv10;
                d_by <= pmv11;
                d_fs <= fwd_s;
                d_bs <= bwd_s;
                d_cs <= cur_s;
                bk <= 3'd0;
                st <= S_BLK;
            end
            // ---------------------------------------------------------- blocks
            S_BLK: begin
                if (bk == 3'd6) begin
                    st <= pic_bad ? S_ERR : S_MBA;
                end else if (!pat[3'd5 - bk]) begin
                    bk <= bk + 3'd1;
                end else if (c_ready && !c_done && pic_bad) begin
                    // A block of a macroblock abandoned at an earlier one
                    // (corrupt data): ended empty, read from nothing, so
                    // that the reconstruction, which waits for every coded
                    // block of the descriptor, finishes the macroblock.
                    // (As first written the parser left for S_ERR at the
                    // damaged block, and the picture never ended.)
                    c_done <= 1'b1;
                    blk_mm <= 1'b0;
                    bk <= bk + 3'd1;
                end else if (c_ready && !c_done) begin
                    // (Not in the cycle c_done is seen: the bank flips at
                    // its end, and c_ready is for the bank before.)
                    first <= 1'b1;
                    n <= m_i ? 7'd1 : 7'd0;
                    st <= m_i ? S_DC : S_AC;
                end
            end
            S_DC: if (full32) begin
                if (dc_len == 4'd0) begin
                    sset[3] <= 1'b1;
                    drain <= 2'd3;
                    pic_bad <= 1'b1;
                    st <= S_BEND;
                end else begin
                    dcsz <= dc_sz;
                    st <= S_DCD;
                end
            end
            S_DCD: if (full32) begin
                if (dcsz == 4'd0) begin
                    // No difference: the predictor, and nothing to wait for.
                    lv_valid <= 1'b1;
                    lv_first <= 1'b1;
                    lv_k <= 6'd0;
                    lv_level <= {1'b0, dc_pred};
                    lv_ovr <= 1'b1;
                    first <= 1'b0;
                    st <= S_AC;
                end else begin
                    dcb_q <= dc_bits;
                    dcn_q <= ~peek[31];
                    st <= S_DCE;
                end
            end
            S_DCE: begin
                case (bk)
                    3'd4: dcp1 <= dc_val;
                    3'd5: dcp2 <= dc_val;
                    default: dcp0 <= dc_val;
                endcase
                lv_valid <= 1'b1;
                lv_first <= 1'b1;
                lv_k <= 6'd0;
                lv_level <= {1'b0, dc_val};
                lv_ovr <= 1'b1;
                first <= 1'b0;
                st <= S_AC;
            end
            S_AC: if (ac_far) begin
                // The code before ran past the 64th coefficient. It was
                // consumed, and its level given to `coef_iq` at a place
                // wrapped round, in a picture now abandoned; nothing more
                // is consumed. (As first written the comparison of the
                // run with what is left decided this in the cycle the code
                // was read, through the state and `status`: 10.10 ns of 10
                // into `st` in `gpu2d`'s build.)
                ac_far <= 1'b0;
                sset[3] <= 1'b1;
                pic_bad <= 1'b1;
                drain <= 2'd3;
                st <= S_BEND;
            end else if (full32) begin
                lv_ovr <= 1'b0;
                if (first1) begin
                    // run 0, level 1, and the sign.
                    lv_valid <= 1'b1;
                    lv_first <= 1'b1;
                    lv_k <= n[5:0];
                    lv_level <= peek[30] ? 12'hFFF : 12'd1;
                    n <= n + 7'd1;
                    first <= 1'b0;
                end else if (t_len == 5'd0) begin
                    sset[3] <= 1'b1;
                    pic_bad <= 1'b1;
                    drain <= 2'd3;
                    st <= S_BEND;
                end else if (t_eob) begin
                    drain <= 2'd3;
                    st <= S_BEND;
                end else begin
                    ac_far <= t_esc ? esc_far : run_far;
                    lv_valid <= 1'b1;
                    lv_first <= first;
                    lv_k <= t_esc ? k_esc : k_run;
                    lv_level <= t_esc ? esc_lev :
                                t_neg ? {6'h3F, t_nlev} : {6'd0, t_lev};
                    n <= t_esc ? n_esc : n_run;
                    first <= 1'b0;
                end
            end
            S_BEND: if (drain != 2'd0) begin
                // Three cycles, the least there can be: the last level
                // reaches `idct8` and `o_par` in the third, counting the
                // weight's stage before `coef_iq` (without it two were
                // enough and three were used). Two fails the corpus.
                drain <= drain - 2'd1;
            end else begin
                // Mismatch control (7.4.4): toggle F[7][7] when the sum is even.
                c_done <= 1'b1;
                blk_mm <= ~iq_par;
                bk <= bk + 3'd1;
                st <= S_BLK;
            end
            S_ERR: begin
                // The picture is abandoned; an anchor takes the references
                // with it. Decoding resumes at the next start code.
                pic_bad <= 1'b1;
                if (pic_act && cur_anchor) begin
                    fwd_v <= 1'b0;
                    bwd_v <= 1'b0;
                end
                st <= S_SYNC;
            end
            default: st <= S_SYNC;
            endcase
        end
    end

    wire unused = &{1'b0, rd_valid[0], rd_data[15:0], rd_last, o_tag, pic_ok, code[7]};
endmodule
