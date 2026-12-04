// h264_cabac -- the CABAC entropy decoder of ITU-T H.264 9.3 for I, P and
// B slices of frame pictures: the arithmetic decoding engine, the context
// memory and its initialisation, the binarisation of every syntax element
// of the macroblock layer, the neighbour-dependent context increments, and
// residual_block_cabac() into `COEF_BLK` and `COEF` tokens.
//
// How the parser uses it
//   `h264_parse` keeps its own macroblock states, and in a CABAC slice each
//   state that would read a syntax element off the bit window asks for it
//   here instead: it holds `req` with an `op`, and the cycle `done` is high
//   `val` is the element, in the form the CAVLC path would have decoded it
//   to (mb_type as Table 7-11 or 7-13 numbers it, coded_block_pattern
//   already the pattern). A residual block is one request: its tokens come
//   out on `tok` as they are decoded, each on a cycle the output slot is
//   free (`ofree`). `mb_begin` is given before a macroblock's first request
//   and `mb_end` after its last, and between them the parser's macroblock
//   registers (`kind`, `part`, `cbp`, ...) say where the request stands.
//
// The engine: two cycles a bin
//   A bin is asked for on one cycle and decoded on the next. On the first
//   (`F`: `dq_q` low) the machine acts on the bin before, `bin_q`, decides
//   what the next bin is and puts its ctxIdx on the context memory's read
//   address; on the second (`D`) the context's state is there and the
//   engine does 9.3.3.2.1: rangeTabLPS, the comparison, the new range and
//   the write-back of the context. So the decision about what to decode
//   and the arithmetic of decoding it are never in one cycle, and neither
//   path runs through the other. Bypass and terminate bins take the same
//   two cycles.
//
//   RenormD's shift of codIOffset and of the bit buffer is not done in the
//   `D` cycle but in the `F` cycle after it, from registers (`psh_q`): the
//   machine needs only the bin there, and the next `D` cycle finds both
//   shifted. With the shift behind the comparison the `D` cycle ran from
//   the block RAM's output through the table, two subtractions and a
//   shifter into the buffer, 11.2 ns routed; README.md *Timing*.
//
// The bits
//   codIOffset is 9 bits, as 9.3.1.2 has it, so the stream position is
//   always exactly the Recommendation's: nothing is read ahead inside the
//   engine's registers, and I_PCM and the end of a slice find the bit
//   reader where the syntax says. The bits come from a 24-bit buffer of
//   whole bytes taken from `h264_bits` (`take`) whenever it holds 16 bits
//   or fewer, which is a comparison of one register: a renormalisation
//   shifts the buffer, and never reaches the bit reader's window in the
//   same cycle. A byte a cycle is more than the six bits a bin can use, so
//   once a slice is running a bin never waits for bits.
//
// The contexts
//   ctxIdx 0..511 in a block RAM of {pStateIdx, valMPS}. A slice starts by
//   computing 9.3.1.1 for the 314 contexts a frame picture's I, P and B
//   slices use (0..276 and 399..435; the rest are field and 4:4:4
//   contexts), one a cycle through a four-stage pipeline: m and n from the
//   generated ROM, m * SliceQPY by shifts and adds, the clip, the write.
//   318 cycles, then the 9 bits of 9.3.1.2.
//
// Neighbours
//   What a ctxIdxInc needs of the macroblock to the left is in registers,
//   and of the one above in a second line buffer, one 71-bit word per
//   macroblock column: mb_skip_flag, whether it counts for mb_type's first
//   bin (not I_NxN in an I slice, not B_Skip or B_Direct_16x16 in a B
//   one), whether its intra_chroma_pred_mode is nonzero, its
//   coded_block_pattern, its transform_size_8x8_flag, per 8x8 and per list
//   whether ref_idx > 0, per 4x4 and per list the two absolute mvd
//   components (saturated at 63: the sum is only compared with 3 and 32),
//   and the coded_block_flags of its edge blocks: 121 bits. Each is stored
//   already in the form 9.3.3.1.1 wants for a neighbour that is skipped,
//   I_PCM, inter or direct, so availability is the only thing decided at
//   use.
//
// B slices (4 December 2026; until then `h264_parse` refused them): the
// mb_type of Table 9-37 (b) and the sub_mb_type of Table 9-38, at ctxIdx
// 27..39 and the intra suffix at 32..35; ref_idx and mvd of each list
// with their own neighbour state, which a partition that does not use the
// list, or a direct one, leaves at zero -- so the mvd state is cleared at
// each macroblock; and the contexts from the slice's cabac_init_idc.
module h264_cabac #(
    parameter MAX_W_MBS = 128
) (
    input  wire        clk,
    input  wire        rst_n,

    // The next byte of the NAL unit (`h264_bits`'s window, top byte), valid
    // when `byte_ok`. `nomore`: the NAL unit's last byte has been taken.
    input  wire [7:0]  byte_in,
    input  wire        byte_ok,
    input  wire        nomore,
    output wire        take,

    input  wire        req,
    input  wire [3:0]  op,
    // Back to idle, whatever it was doing.
    input  wire        abort,
    input  wire        mb_begin,
    input  wire        mb_end,

    input  wire        is_p,
    input  wire        is_b,
    input  wire [5:0]  slice_qp,
    input  wire [1:0]  init_idc,

    input  wire [6:0]  mbx,
    input  wire        avail_a,
    input  wire        avail_b,
    input  wire [4:0]  kind,
    input  wire [1:0]  part,
    input  wire [1:0]  subp,
    input  wire        comp,
    // The list of a ref_idx or mvd asked for.
    input  wire        lst,
    // sub_mb_type of each 8x8, four bits each, 8x8 0 in bits 3:0: Table
    // 7-17's 0..3 in a P macroblock, Table 7-18's 0..12 in a B one.
    input  wire [15:0] sub4,
    input  wire        t8,
    input  wire [5:0]  cbp,
    input  wire [1:0]  cpm,
    // The residual block asked for: its token category and block index.
    input  wire [3:0]  rcat,
    input  wire [3:0]  rblk,

    input  wire        ofree,
    output wire        done,
    output reg  [23:0] val,
    // A stream 9.3 does not allow: a unary code or an escape past what its
    // syntax element can hold.
    output wire        err,
    // The NAL unit ended before the slice data did.
    output wire        short,
    output wire        tok_we,
    output reg  [31:0] tok
);
    // What the machine says on an F cycle; on a D cycle it says nothing.
    reg done_c, err_c, tok_we_c;
    // Requests.
    localparam [3:0] OP_INIT = 4'd0,  OP_SKIP = 4'd1,  OP_MBT = 4'd2,
                     OP_SUB  = 4'd3,  OP_T8   = 4'd4,  OP_IPRED = 4'd5,
                     OP_CPM  = 4'd6,  OP_REF  = 4'd7,  OP_MVD = 4'd8,
                     OP_CBP  = 4'd9,  OP_QPD  = 4'd10, OP_EOS = 4'd11,
                     OP_RES  = 4'd12, OP_PCMA = 4'd13, OP_PCM = 4'd14,
                     OP_ENG  = 4'd15;

    // MB_TYPE kinds, as h264_parse has them.
    localparam [4:0] K_INXN = 5'd0, K_I16 = 5'd1, K_PCM = 5'd2,
                     K_P16  = 5'd4, K_P168 = 5'd5, K_P816 = 5'd6,
                     K_P8   = 5'd7, K_P8R0 = 5'd8, K_PSKIP = 5'd9,
                     K_BDIR = 5'd10, K_B16 = 5'd11, K_B168 = 5'd12,
                     K_B816 = 5'd13, K_B8 = 5'd14, K_BSKIP = 5'd15;

    // ctxIdxOffset of each syntax element, Table 9-34.
    localparam [8:0] X_MBT_I   = 9'd3,    // mb_type, I slices
                     X_SKIP_P  = 9'd11,   // mb_skip_flag, P slices
                     X_MBT_P   = 9'd14,   // mb_type prefix, P slices
                     X_MBT_PI  = 9'd17,   // mb_type suffix, P slices
                     X_SUB_P   = 9'd21,   // sub_mb_type, P slices
                     X_SKIP_B  = 9'd24,   // mb_skip_flag, B slices
                     X_MBT_B   = 9'd27,   // mb_type prefix, B slices
                     X_MBT_BI  = 9'd32,   // mb_type suffix, B slices
                     X_SUB_B   = 9'd36,   // sub_mb_type, B slices
                     X_MVDX    = 9'd40,
                     X_MVDY    = 9'd47,
                     X_REF     = 9'd54,
                     X_QPD     = 9'd60,
                     X_CPM     = 9'd64,
                     X_PREV    = 9'd68,   // prev_intra4x4/8x8_pred_mode_flag
                     X_REM     = 9'd69,   // rem_intra4x4/8x8_pred_mode
                     X_CBPL    = 9'd73,
                     X_CBPC    = 9'd77,
                     X_T8      = 9'd399;

    localparam [5:0]
        C_IDLE  = 6'd0,  C_INIT  = 6'd1,  C_ENG   = 6'd2,  C_FLAG  = 6'd3,
        C_SKIP  = 6'd4,  C_T8    = 6'd5,  C_EOS   = 6'd6,  C_EOS2  = 6'd7,
        C_MBT   = 6'd8,  C_MBT_P0 = 6'd9, C_MBT_P1 = 6'd10, C_MBT_P2 = 6'd11,
        C_MBT_I0 = 6'd12, C_MBT_T = 6'd13, C_MBT_L = 6'd14, C_MBT_C0 = 6'd15,
        C_MBT_C1 = 6'd16, C_MBT_M0 = 6'd17, C_MBT_M1 = 6'd18,
        C_SUB   = 6'd19, C_SUB0  = 6'd20, C_SUB1  = 6'd21, C_SUB2  = 6'd22,
        C_IP    = 6'd23, C_IP0   = 6'd24, C_IP1   = 6'd25,
        C_CPM   = 6'd26, C_CPM0  = 6'd27, C_CPM1  = 6'd28, C_CPM2  = 6'd29,
        C_REF   = 6'd30, C_REF1  = 6'd31,
        C_MVD   = 6'd32, C_MV0   = 6'd34,
        C_CBP   = 6'd35, C_CBPL  = 6'd36, C_CBPC0 = 6'd37, C_CBPC1 = 6'd38,
        C_QPD   = 6'd39, C_QPD1  = 6'd40,
        C_RES   = 6'd41, C_CBF   = 6'd43, C_SIG   = 6'd44,
        C_LAST  = 6'd45, C_BLK   = 6'd46, C_LV0   = 6'd47,
        C_UPFX  = 6'd48, C_ESC   = 6'd49, C_SUF   = 6'd50, C_SIGN  = 6'd51,
        C_PCMA  = 6'd52, C_PCM   = 6'd53,
        // B slices' mb_type and sub_mb_type (Table 9-37 (b)); C_ONE is
        // "1 + the bin", which both have.
        C_MBT_B0 = 6'd54, C_MBT_B1 = 6'd55, C_MBT_BN = 6'd56, C_MBT_B6 = 6'd57,
        C_ONE   = 6'd58, C_SUBB0 = 6'd59, C_SUBB1 = 6'd60, C_SUBB2 = 6'd61,
        C_SUBB3 = 6'd62, C_SUBB4 = 6'd63, C_SUBB5 = 6'd33;

    reg [5:0]  st_q, st_n;
    reg [3:0]  op_q, op_n;

    // ======================================================================
    // The engine's registers
    // ======================================================================
    reg        dq_q;             // a bin is being decoded this cycle
    reg [1:0]  dmode_q;          // 0 decision, 1 bypass, 2 terminate
    reg [8:0]  ctx_q;            // its ctxIdx
    reg        bin_q;
    reg [8:0]  rng_q;            // codIRange
    reg [8:0]  off_q;            // codIOffset
    reg [23:0] buf_q;            // the next bits, most significant first
    reg [4:0]  cnt_q;            // how many of them are the stream's: 0..24
    reg        short_q;
    reg        run_q;            // between a slice's initialisation and its end
    // The renormalisation the bin just decoded still owes: how many bits
    // the buffer gives up, and whether codIOffset takes them (a bypass
    // bin's offset has its bit already).
    reg        pend_q;
    reg [2:0]  psh_q;
    reg        pof_q;
    assign short = short_q;
    assign done   = done_c && !dq_q;
    assign err    = err_c && !dq_q;
    assign tok_we = tok_we_c && !dq_q;

    // What the machine asks of the engine on an F cycle.
    reg        d_req;
    reg [1:0]  d_mode;
    reg [8:0]  d_ctx;
    reg [3:0]  f_shift;          // bits to drop from the buffer: alignment, a byte, the 9 of 9.3.1.2
    reg        f_load;           // codIOffset from the buffer, codIRange 510
    reg        f_flush;          // empty the buffer
    reg        f_short;
    reg        run_n;

    // ======================================================================
    // The context memory and its initialisation
    // ======================================================================
    reg  [6:0] ctx_mem [0:511];
    reg  [6:0] ctx_rd_q;
    wire       ctx_we;
    wire [8:0] ctx_wa;
    wire [6:0] ctx_wd;
    always @(posedge clk) begin
        if (ctx_we)
            ctx_mem[ctx_wa] <= ctx_wd;
        if (!dq_q)
            ctx_rd_q <= ctx_mem[d_ctx];
    end

    reg  [8:0] ii_q, ii_n;       // the context being initialised
    reg        iv1_q, iv2_q, iv3_q, iv4_q;
    reg  [8:0] ia1_q, ia2_q, ia3_q, ia4_q;
    reg  [6:0] is4_q;           // the context's first state, a register
    reg  [7:0] im_q, in2_q, in3_q;
    reg  [13:0] ip_q;
    wire [7:0] rom_m, rom_n;
    h264_cabac_init_rom u_rom (
        .clk(clk), .addr({(is_p || is_b) ? init_idc : 2'd3, ii_q}), .m(rom_m), .n(rom_n)
    );
    // m * SliceQPY by shifts and adds: m is -128..127 and SliceQPY 0..51,
    // so the product is two's complement in 14 bits.
    wire [13:0] imx = {{6{im_q[7]}}, im_q};
    wire [13:0] iprod = (slice_qp[0] ? imx : 14'd0) +
                        (slice_qp[1] ? {imx[12:0], 1'b0} : 14'd0) +
                        (slice_qp[2] ? {imx[11:0], 2'b0} : 14'd0) +
                        (slice_qp[3] ? {imx[10:0], 3'b0} : 14'd0) +
                        (slice_qp[4] ? {imx[9:0], 4'b0} : 14'd0) +
                        (slice_qp[5] ? {imx[8:0], 5'b0} : 14'd0);
    // preCtxState = Clip3(1, 126, ((m * SliceQPY) >> 4) + n), 9.3.1.1: the
    // sum is within -536..535, 11 bits.
    wire [10:0] ipre = {ip_q[13], ip_q[13:4]} + {{3{in3_q[7]}}, in3_q};
    wire [6:0]  iclip = ipre[10] ? 7'd1 : (ipre[9:0] == 10'd0) ? 7'd1 :
                        (ipre[9:0] > 10'd126) ? 7'd126 : ipre[6:0];
    wire [6:0]  istate = iclip[6] ? {iclip[5:0], 1'b1} : {6'd63 - iclip[5:0], 1'b0};
    wire        init_busy = iv1_q || iv2_q || iv3_q || iv4_q;

    // ======================================================================
    // 9.3.3.2: one bin
    // ======================================================================
    wire [5:0] ps = ctx_rd_q[6:1];
    wire       pm = ctx_rd_q[0];
    wire [7:0] rlps;
    wire [2:0] lsh;
    wire [5:0] nx_lps, nx_mps;
    h264_cabac_lps u_lps (
        .state(ps), .q(rng_q[7:6]), .rlps(rlps), .shift(lsh),
        .next_lps(nx_lps), .next_mps(nx_mps)
    );
    // DecodeDecision. Both outcomes are worked out beside the comparison
    // that chooses between them; codIOffset is left unshifted.
    wire [8:0]  rmps   = rng_q - {1'b0, rlps};
    wire [9:0]  dif    = {1'b0, off_q} - {1'b0, rmps};
    wire        is_lps = !dif[9];
    wire [14:0] rng_ls = {7'd0, rlps} << lsh;
    wire        msh    = !rmps[8];
    wire [8:0]  rng_m  = msh ? {rmps[7:0], 1'b0} : rmps;
    // DecodeBypass.
    wire [9:0]  o2     = {off_q, buf_q[23]};
    wire [10:0] bd     = {1'b0, o2} - {2'b0, rng_q};
    wire        b_bin  = !bd[10];
    // DecodeTerminate.
    wire [8:0]  r2     = rng_q - 9'd2;
    wire        t_bin  = (off_q >= r2);
    wire        tsh    = !r2[8];

    reg        a_bin;
    reg [8:0]  a_rng, a_off;
    reg [2:0]  a_sh;
    always @* begin
        case (dmode_q)
        2'd0: begin
            a_bin = is_lps ? !pm : pm;
            a_rng = is_lps ? rng_ls[8:0] : rng_m;
            a_off = is_lps ? dif[8:0] : off_q;
            a_sh  = is_lps ? lsh : {2'd0, msh};
        end
        2'd1: begin
            a_bin = b_bin;
            a_rng = rng_q;
            a_off = b_bin ? bd[8:0] : o2[8:0];
            a_sh  = 3'd1;
        end
        default: begin
            a_bin = t_bin;
            a_rng = (!t_bin && tsh) ? {r2[7:0], 1'b0} : r2;
            a_off = off_q;
            a_sh  = (!t_bin && tsh) ? 3'd1 : 3'd0;
        end
        endcase
    end
    // The owed shift, applied: codIOffset with the buffer's next bits.
    wire [14:0] off_cat = {off_q, buf_q[23:18]};
    wire [14:0] off_sh  = off_cat << psh_q;

    // A bin needs up to six bits of the buffer; with fewer it waits for a
    // byte, unless there are no more, when it reads the zeros after the end
    // as 7.2 has it and the shortfall is reported.
    wire d_ready = (cnt_q >= 5'd6) || nomore;
    wire d_exec  = dq_q && d_ready;
    assign take  = run_q && byte_ok && (cnt_q <= 5'd16);

    wire [3:0]  sh   = pend_q ? {1'b0, psh_q} : dq_q ? 4'd0 : f_shift;
    wire        over = ({1'b0, sh} > cnt_q);
    wire [4:0]  c1   = over ? 5'd0 : (cnt_q - {1'b0, sh});
    wire [23:0] b1   = buf_q << sh;
    wire [23:0] bin8 = {byte_in, 16'd0};
    wire [23:0] b2   = take ? (b1 | (bin8 >> c1)) : b1;

    // The initialisation's value comes from a register of its own: as a
    // sum and a clip in front of this choice it drew the choice's lookup
    // table away from the memory, at the end of the bin's own path.
    assign ctx_we = iv4_q || (d_exec && dmode_q == 2'd0);
    assign ctx_wa = iv4_q ? ia4_q : ctx_q;
    assign ctx_wd = iv4_q ? is4_q :
                    is_lps ? {nx_lps, (ps == 6'd0) ? !pm : pm} : {nx_mps, pm};

    // ======================================================================
    // The macroblock's context, and the neighbours'
    // ======================================================================
    // mbAddrA and mbAddrB available, as the parser had them when the
    // macroblock began: they do not change inside it, and as the
    // parser's comparisons of its position they stood in front of every
    // context increment that asks a neighbour.
    reg        ava_q, avb_q;
    reg [15:0] cbfy_q, cbfy_n;       // coded_block_flag per luma 4x4, raster
    reg [3:0]  cbfcb_q, cbfcb_n;     // per chroma AC block
    reg [3:0]  cbfcr_q, cbfcr_n;
    reg        cbfdc_q, cbfdc_n;     // Intra16x16DCLevel
    reg [1:0]  cbfcdc_q, cbfcdc_n;   // chroma DC: Cb, Cr
    reg [3:0]  refgt_q, refgt_n;     // ref_idx_l0 > 0 per 8x8
    reg [3:0]  refgt1_q, refgt1_n;   // ref_idx_l1 > 0 per 8x8
    reg [95:0] mvdx_q, mvdx_n;       // |mvd_l0| per 4x4, raster, saturated
    reg [95:0] mvdy_q, mvdy_n;
    reg [95:0] mvdx1_q, mvdx1_n;     // |mvd_l1|
    reg [95:0] mvdy1_q, mvdy1_n;
    reg        prev_nz_q, cur_nz_q, cur_nz_n;   // mb_qp_delta != 0: the macroblock before, and this one

    // The macroblock to the left.
    reg        l_skip_q, l_nn_q, l_cpm_q, l_t8_q, l_dc_q;
    reg [5:0]  l_cbp_q;
    reg [1:0]  l_cbfcb_q, l_cbfcr_q, l_cdc_q;
    reg [3:0]  l_ref_q;              // {list 1's, list 0's}, each its 8x8s 1 and 3
    reg [3:0]  l_cbfy_q;
    reg [23:0] l_mvdx_q, l_mvdy_q, l_mvdx1_q, l_mvdy1_q;

    // The line buffer: the macroblock above, its bottom row.
    localparam LBW = 121;
    reg  [LBW-1:0] lb_mem [0:MAX_W_MBS-1];
    reg  [LBW-1:0] lb_q;
    wire           m_inter = ((kind >= K_P16) && (kind <= K_P8R0)) ||
                             ((kind >= K_BDIR) && (kind <= K_B8));
    wire           m_skip  = (kind == K_PSKIP) || (kind == K_BSKIP);
    wire           m_pcm   = (kind == K_PCM);
    wire           m_intra = (kind == K_INXN) || (kind == K_I16);
    // What this macroblock is to a later one, 9.3.3.1.1: an I_PCM
    // macroblock counts as every block coded, a skipped one as none.
    wire [5:0]     m_cbp   = m_pcm ? 6'b101111 : m_skip ? 6'd0 : cbp;
    wire [15:0]    m_cbfy  = m_pcm ? 16'hFFFF : cbfy_q;
    wire [3:0]     m_cbfcb = m_pcm ? 4'hF : cbfcb_q;
    wire [3:0]     m_cbfcr = m_pcm ? 4'hF : cbfcr_q;
    wire           m_dc    = m_pcm || cbfdc_q;
    wire [1:0]     m_cdc   = m_pcm ? 2'd3 : cbfcdc_q;
    wire [3:0]     m_ref   = m_inter ? refgt_q : 4'd0;
    wire [3:0]     m_ref1  = m_inter ? refgt1_q : 4'd0;
    wire [95:0]    m_mvdx  = m_inter ? mvdx_q : 96'd0;
    wire [95:0]    m_mvdy  = m_inter ? mvdy_q : 96'd0;
    wire [95:0]    m_mvdx1 = m_inter ? mvdx1_q : 96'd0;
    wire [95:0]    m_mvdy1 = m_inter ? mvdy1_q : 96'd0;
    wire           m_cpm   = m_intra && (cpm != 2'd0);
    // mb_type's first bin looks at whether a neighbour is I_NxN in an I
    // slice, and whether it is B_Skip or B_Direct_16x16 in a B slice
    // (9.3.3.1.1.3); a neighbour is only ever one of its own slice's.
    wire           m_nn    = is_b ? !((kind == K_BSKIP) || (kind == K_BDIR)) : (kind != K_INXN);
    wire [LBW-1:0] lb_wd = {m_ref1[3:2], m_mvdy1[95:72], m_mvdx1[95:72],
                            m_skip, m_nn, m_cpm, t8, m_dc, m_cbp, m_cdc,
                            m_ref[3:2], m_cbfcr[3:2], m_cbfcb[3:2], m_cbfy[15:12],
                            m_mvdy[95:72], m_mvdx[95:72]};
    always @(posedge clk) begin
        if (mb_end)
            lb_mem[mbx] <= lb_wd;
        if (mb_begin)
            lb_q <= lb_mem[mbx];
    end
    wire [23:0] t_mvdx  = lb_q[23:0];
    wire [23:0] t_mvdy  = lb_q[47:24];
    wire [3:0]  t_cbfy  = lb_q[51:48];
    wire [1:0]  t_cbfcb = lb_q[53:52];
    wire [1:0]  t_cbfcr = lb_q[55:54];
    wire [1:0]  t_ref   = lb_q[57:56];
    wire [1:0]  t_cdc   = lb_q[59:58];
    wire [5:0]  t_cbp   = lb_q[65:60];
    wire        t_dc    = lb_q[66];
    wire        t_t8    = lb_q[67];
    wire        t_cpm   = lb_q[68];
    wire        t_nn    = lb_q[69];
    wire        t_skip  = lb_q[70];
    wire [23:0] t_mvdx1 = lb_q[94:71];
    wire [23:0] t_mvdy1 = lb_q[118:95];
    wire [1:0]  t_ref1  = lb_q[120:119];

    function [5:0] pick6x16;
        input [95:0] v;
        input [3:0]  i;
        begin
            case (i)
            4'd0: pick6x16 = v[5:0];
            4'd1: pick6x16 = v[11:6];
            4'd2: pick6x16 = v[17:12];
            4'd3: pick6x16 = v[23:18];
            4'd4: pick6x16 = v[29:24];
            4'd5: pick6x16 = v[35:30];
            4'd6: pick6x16 = v[41:36];
            4'd7: pick6x16 = v[47:42];
            4'd8: pick6x16 = v[53:48];
            4'd9: pick6x16 = v[59:54];
            4'd10: pick6x16 = v[65:60];
            4'd11: pick6x16 = v[71:66];
            4'd12: pick6x16 = v[77:72];
            4'd13: pick6x16 = v[83:78];
            4'd14: pick6x16 = v[89:84];
            default: pick6x16 = v[95:90];
            endcase
        end
    endfunction
    function [5:0] pick6x4;
        input [23:0] v;
        input [1:0]  i;
        begin
            case (i)
            2'd0: pick6x4 = v[5:0];
            2'd1: pick6x4 = v[11:6];
            2'd2: pick6x4 = v[17:12];
            default: pick6x4 = v[23:18];
            endcase
        end
    endfunction

    // One absolute mvd component into every 4x4 block of `mask`.
    function [95:0] put6x16;
        input [95:0] v;
        input [15:0] mask;
        input [5:0]  x;
        begin
            put6x16 = v;
            if (mask[0]) put6x16[5:0] = x;
            if (mask[1]) put6x16[11:6] = x;
            if (mask[2]) put6x16[17:12] = x;
            if (mask[3]) put6x16[23:18] = x;
            if (mask[4]) put6x16[29:24] = x;
            if (mask[5]) put6x16[35:30] = x;
            if (mask[6]) put6x16[41:36] = x;
            if (mask[7]) put6x16[47:42] = x;
            if (mask[8]) put6x16[53:48] = x;
            if (mask[9]) put6x16[59:54] = x;
            if (mask[10]) put6x16[65:60] = x;
            if (mask[11]) put6x16[71:66] = x;
            if (mask[12]) put6x16[77:72] = x;
            if (mask[13]) put6x16[83:78] = x;
            if (mask[14]) put6x16[89:84] = x;
            if (mask[15]) put6x16[95:90] = x;
        end
    endfunction
    // ctxIdxInc of the flags that look at the two neighbours whole.
    wire [1:0] skip_inc = {1'b0, ava_q && !l_skip_q} + {1'b0, avb_q && !t_skip};
    wire [1:0] mbt_inc  = {1'b0, ava_q && l_nn_q} + {1'b0, avb_q && t_nn};
    wire [1:0] t8_inc   = {1'b0, ava_q && l_t8_q} + {1'b0, avb_q && t_t8};
    wire [1:0] cpm_inc  = {1'b0, ava_q && l_cpm_q} + {1'b0, avb_q && t_cpm};

    // ref_idx, 9.3.3.1.1.6: the 8x8 the partition starts in, and whether
    // the partitions to its left and above have ref_idx > 0.
    // A B macroblock's partitions are a P one's, and each list has its
    // own flags. A partition that does not use the list, or is direct,
    // never sets its flag, and so counts as refIdx 0 to the later ones.
    wire       k168    = (kind == K_P168) || (kind == K_B168);
    wire       k816    = (kind == K_P816) || (kind == K_B816);
    wire       is_p8   = (kind == K_P8) || (kind == K_P8R0) || (kind == K_B8);
    wire [1:0] rq      = k168 ? {part[0], 1'b0} :
                         k816 ? {1'b0, part[0]} :
                         is_p8 ? part : 2'd0;
    wire [3:0] refgt_l = lst ? refgt1_q : refgt_q;
    wire [1:0] l_ref_l = lst ? l_ref_q[3:2] : l_ref_q[1:0];
    wire [1:0] t_ref_l = lst ? t_ref1 : t_ref;
    wire       ref_a   = rq[0] ? refgt_l[{rq[1], 1'b0}] : (ava_q && l_ref_l[rq[1]]);
    wire       ref_b   = rq[1] ? refgt_l[{1'b0, rq[0]}] : (avb_q && t_ref_l[rq[0]]);
    wire [3:0] ref_mask = k168 ? (part[0] ? 4'b1100 : 4'b0011) :
                          k816 ? (part[0] ? 4'b1010 : 4'b0101) :
                          is_p8 ? (4'b0001 << part) : 4'b1111;

    // mvd, 9.3.3.1.1.7: the partition's rectangle in 4x4 blocks, and the
    // sum of the absolute mvd components to its left and above.
    // The sub-macroblock's shape: 0 8x8, 1 8x4, 2 4x8, 3 4x4. Table 7-17
    // numbers a P one's so; Table 7-18 has a B one's 8x8s first, then
    // 8x4 and 4x8 alternating, then the 4x4s.
    wire [3:0] sub_t   = sub4[4 * part +: 4];
    reg  [1:0] sub_cur;
    always @* begin
        if (kind != K_B8)
            sub_cur = sub_t[1:0];
        else case (sub_t)
            4'd4, 4'd6, 4'd8:    sub_cur = 2'd1;
            4'd5, 4'd7, 4'd9:    sub_cur = 2'd2;
            4'd10, 4'd11, 4'd12: sub_cur = 2'd3;
            default:             sub_cur = 2'd0;
        endcase
    end
    reg  [1:0] bx, by;
    reg  [2:0] bw, bh;
    always @* begin
        bx = 2'd0; by = 2'd0; bw = 3'd4; bh = 3'd4;
        if (k168) begin
            by = {part[0], 1'b0}; bh = 3'd2;
        end else if (k816) begin
            bx = {part[0], 1'b0}; bw = 3'd2;
        end else if (is_p8) begin
            bx = {part[0], 1'b0}; by = {part[1], 1'b0}; bw = 3'd2; bh = 3'd2;
            case (sub_cur)
            2'd1: begin by = {part[1], subp[0]}; bh = 3'd1; end
            2'd2: begin bx = {part[0], subp[0]}; bw = 3'd1; end
            2'd3: begin bx = {part[0], subp[0]}; by = {part[1], subp[1]}; bw = 3'd1; bh = 3'd1; end
            default: ;
            endcase
        end
    end
    wire [3:0] mv_ia  = {by, bx - 2'd1};
    wire [3:0] mv_ib  = {by - 2'd1, bx};
    // The list's: a block that does not use it, or is direct, has 0.
    wire [95:0] cmx   = lst ? mvdx1_q : mvdx_q;
    wire [95:0] cmy   = lst ? mvdy1_q : mvdy_q;
    wire [23:0] lmx   = lst ? l_mvdx1_q : l_mvdx_q;
    wire [23:0] lmy   = lst ? l_mvdy1_q : l_mvdy_q;
    wire [23:0] tmx   = lst ? t_mvdx1 : t_mvdx;
    wire [23:0] tmy   = lst ? t_mvdy1 : t_mvdy;
    wire [5:0] mva_x  = (bx != 2'd0) ? pick6x16(cmx, mv_ia) : ava_q ? pick6x4(lmx, by) : 6'd0;
    wire [5:0] mva_y  = (bx != 2'd0) ? pick6x16(cmy, mv_ia) : ava_q ? pick6x4(lmy, by) : 6'd0;
    wire [5:0] mvb_x  = (by != 2'd0) ? pick6x16(cmx, mv_ib) : avb_q ? pick6x4(tmx, bx) : 6'd0;
    wire [5:0] mvb_y  = (by != 2'd0) ? pick6x16(cmy, mv_ib) : avb_q ? pick6x4(tmy, bx) : 6'd0;
    wire [6:0] mv_sum = comp ? ({1'b0, mva_y} + {1'b0, mvb_y}) : ({1'b0, mva_x} + {1'b0, mvb_x});
    reg  [6:0] sum_q, sum_n;
    wire [1:0] mv_inc = (sum_q < 7'd3) ? 2'd0 : (sum_q <= 7'd32) ? 2'd1 : 2'd2;
    wire [8:0] mv_base = comp ? X_MVDY : X_MVDX;
    reg  [15:0] mv_mask;
    integer mi;
    always @* begin
        for (mi = 0; mi < 16; mi = mi + 1)
            mv_mask[mi] = (mi[1:0] >= bx) && ({1'b0, mi[1:0]} < {1'b0, bx} + bw) &&
                          (mi[3:2] >= by) && ({1'b0, mi[3:2]} < {1'b0, by} + bh);
    end

    // coded_block_pattern, 9.3.3.1.1.4: the prefix bin of 8x8 block `n`,
    // given the bins before it.
    function [1:0] cbpl_inc;
        input [1:0] n;
        input [3:0] acc;
        input       aa;
        input       ab;
        input [5:0] lc;
        input [5:0] tc;
        reg         ba, bb;
        begin
            ba = n[0] ? (n[1] ? acc[2] : acc[0]) : (aa ? (n[1] ? lc[3] : lc[1]) : 1'b1);
            bb = n[1] ? (n[0] ? acc[1] : acc[0]) : (ab ? (n[0] ? tc[3] : tc[2]) : 1'b1);
            cbpl_inc = {!bb, !ba};
        end
    endfunction
    wire [1:0] cbpc0_inc = {avb_q && (t_cbp[5:4] != 2'd0), ava_q && (l_cbp_q[5:4] != 2'd0)};
    wire [1:0] cbpc1_inc = {avb_q && t_cbp[5], ava_q && l_cbp_q[5]};

    // coded_block_flag, 9.3.3.1.1.9, for the block `rcat`, `rblk` names. An
    // unavailable neighbour counts as coded for an intra macroblock.
    wire [1:0] kx = {rblk[2], rblk[0]};
    wire [1:0] ky = {rblk[3], rblk[1]};
    wire [3:0] kr = {ky, kx};
    reg        cbf_a, cbf_b;
    always @* begin
        case (rcat)
        4'd0: begin
            cbf_a = ava_q ? l_dc_q : 1'b1;
            cbf_b = avb_q ? t_dc : 1'b1;
        end
        4'd1, 4'd2: begin
            cbf_a = (kx != 2'd0) ? cbfy_q[kr - 4'd1] : ava_q ? l_cbfy_q[ky] : m_intra;
            cbf_b = (ky != 2'd0) ? cbfy_q[kr - 4'd4] : avb_q ? t_cbfy[kx] : m_intra;
        end
        4'd3: begin
            cbf_a = ava_q ? l_cdc_q[0] : m_intra;
            cbf_b = avb_q ? t_cdc[0] : m_intra;
        end
        4'd4: begin
            cbf_a = ava_q ? l_cdc_q[1] : m_intra;
            cbf_b = avb_q ? t_cdc[1] : m_intra;
        end
        4'd5: begin
            cbf_a = rblk[0] ? cbfcb_q[{rblk[1], 1'b0}] : ava_q ? l_cbfcb_q[rblk[1]] : m_intra;
            cbf_b = rblk[1] ? cbfcb_q[{1'b0, rblk[0]}] : avb_q ? t_cbfcb[rblk[0]] : m_intra;
        end
        default: begin
            cbf_a = rblk[0] ? cbfcr_q[{rblk[1], 1'b0}] : ava_q ? l_cbfcr_q[rblk[1]] : m_intra;
            cbf_b = rblk[1] ? cbfcr_q[{1'b0, rblk[0]}] : avb_q ? t_cbfcr[rblk[0]] : m_intra;
        end
        endcase
    end

    // ======================================================================
    // The residual block's contexts
    // ======================================================================
    // ctxBlockCat (Table 9-42) of the token category.
    wire [2:0] ccat = (rcat == 4'd0) ? 3'd0 : (rcat == 4'd1) ? 3'd1 : (rcat == 4'd2) ? 3'd2 :
                      (rcat == 4'd3 || rcat == 4'd4) ? 3'd3 : (rcat == 4'd7) ? 3'd5 : 3'd4;
    // The last coefficient index: maxNumCoeff - 1.
    wire [5:0] maxm1 = (ccat == 3'd5) ? 6'd63 : (ccat == 3'd3) ? 6'd3 :
                       (ccat == 3'd1 || ccat == 3'd4) ? 6'd14 : 6'd15;
    // An AC block's coefficient i is scan position i + 1.
    wire       ac_blk = (ccat == 3'd1) || (ccat == 3'd4);

    reg  [5:0]  i_q, i_n;
    reg  [63:0] sig_q, sig_n;
    reg  [6:0]  tc_q, tc_n;          // nonzero coefficients: found, then left to decode
    reg  [1:0]  eq1_q, eq1_n;        // numDecodAbsLevelEq1, saturated at 3
    reg  [2:0]  gt1_q, gt1_n;        // numDecodAbsLevelGt1, saturated at 4
    reg  [5:0]  top_q;               // the highest coefficient still to decode
    wire [8:0]  x_cbf, x_sig0, x_sign, x_last, x_abs;
    h264_cabac_resctx u_resctx (
        .cat(ccat), .i(i_q), .cbf(x_cbf), .sig_first(x_sig0), .sig_next(x_sign),
        .last(x_last), .abs(x_abs)
    );

    // The highest set bit of the significance map, as a tree.
    function [5:0] msb64;
        input [63:0] w;
        reg   [31:0] a;
        reg   [15:0] b;
        reg   [7:0]  c;
        reg   [3:0]  d;
        reg   [1:0]  e;
        reg          h5, h4, h3, h2, h1;
        begin
            h5 = |w[63:32];
            a  = h5 ? w[63:32] : w[31:0];
            h4 = |a[31:16];
            b  = h4 ? a[31:16] : a[15:0];
            h3 = |b[15:8];
            c  = h3 ? b[15:8] : b[7:0];
            h2 = |c[7:4];
            d  = h2 ? c[7:4] : c[3:0];
            h1 = |d[3:2];
            e  = h1 ? d[3:2] : d[1:0];
            msb64 = {h5, h4, h3, h2, h1, e[1]};
        end
    endfunction

    // coeff_abs_level_minus1, 9.3.3.1.3: bin 0's ctxIdxInc from the counts
    // so far, and the later bins'.
    function [2:0] lv0_inc;
        input [1:0] eq1;
        input [2:0] gt1;
        begin
            lv0_inc = (gt1 != 3'd0) ? 3'd0 : ({1'b0, eq1} + 3'd1);
        end
    endfunction
    wire [2:0] lvn_inc = (ccat == 3'd3 && gt1_q == 3'd4) ? 3'd3 : gt1_q;

    // ======================================================================
    // The machine's own registers
    // ======================================================================
    reg [2:0]  n_q, n_n;             // bins or bytes so far
    reg [15:0] v_q, v_n;             // a unary count, a magnitude, PCM bytes
    reg [3:0]  k_q, k_n;             // the Exp-Golomb order of an escape
    reg        f0_q, f0_n;
    reg [1:0]  c2_q, c2_n;
    reg [5:0]  ms_q, ms_n;           // an Intra_16x16 mb_type, all but its last bin
    reg [3:0]  a4_q, a4_n;           // coded_block_pattern's luma bins
    reg [1:0]  inc_q, inc_n;

    // An intra mb_type's suffix in a P or B slice starts at ctxIdx 17 or
    // 32 with no increment; in an I slice it is the whole mb_type.
    wire [8:0] mbt_sfx  = is_b ? X_MBT_BI : X_MBT_PI;
    wire [8:0] mbt_pre  = (is_p || is_b) ? mbt_sfx : (X_MBT_I + {7'd0, mbt_inc});
    // The mb_type bins after the first, Table 9-39: I slices use ctxIdx
    // 3 + 3..7, the suffix of a P slice 17 + 1..3 and of a B slice 32 + 1..3.
    wire       mbt_s    = is_p || is_b;
    wire [8:0] mbt_luma = mbt_s ? (mbt_sfx + 9'd1) : (X_MBT_I + 9'd3);
    wire [8:0] mbt_ch0  = mbt_s ? (mbt_sfx + 9'd2) : (X_MBT_I + 9'd4);
    wire [8:0] mbt_ch1  = mbt_s ? (mbt_sfx + 9'd2) : (X_MBT_I + 9'd5);
    wire [8:0] mbt_m0   = mbt_s ? (mbt_sfx + 9'd3) : (X_MBT_I + 9'd6);
    wire [8:0] mbt_m1   = mbt_s ? (mbt_sfx + 9'd3) : (X_MBT_I + 9'd7);
    // Table 7-13 numbers the intra types from 5 in a P slice, Table 7-14
    // from 23 in a B slice.
    wire [5:0] mbt_off  = is_b ? 6'd23 : is_p ? 6'd5 : 6'd0;

    wire [16:0] lvl     = {1'b0, v_q} + 17'd1;
    wire [5:0]  pos     = ac_blk ? (top_q + 6'd1) : top_q;
    wire [5:0]  sat6    = (v_q > 16'd63) ? 6'd63 : v_q[5:0];
    wire [16:0] v_neg   = 17'd0 - {1'b0, v_q};
    // mb_qp_delta's mapped value, Table 9-3: k odd is (k + 1) / 2, k even -(k / 2).
    wire [6:0]  qp_half = {1'b0, v_q[6:1]} + {6'd0, v_q[0]};
    wire [6:0]  qp_val  = v_q[0] ? qp_half : (7'd0 - qp_half);

    wire [5:0]  mv_abs  = (st_q == C_MV0) ? 6'd0 : sat6;
    wire [95:0] mvd_w   = put6x16(comp ? cmy : cmx, mv_mask, mv_abs);

    // coded_block_pattern's bins with the one just decoded, and the
    // ctxIdxInc of the first and of the next.
    wire [3:0]  a4_w    = a4_q | ({3'd0, bin_q} << n_q[1:0]);
    wire [1:0]  cbpl_0  = cbpl_inc(2'd0, 4'd0, ava_q, avb_q, l_cbp_q, t_cbp);
    wire [1:0]  cbpl_nx = cbpl_inc(n_q[1:0] + 2'd1, a4_w, ava_q, avb_q, l_cbp_q, t_cbp);
    // The level counts after the level just decoded, and the next level's
    // first ctxIdxInc.
    wire [1:0]  eq1_w   = (v_q == 16'd0 && eq1_q != 2'd3) ? (eq1_q + 2'd1) : eq1_q;
    wire [2:0]  gt1_w   = (v_q != 16'd0 && gt1_q != 3'd4) ? (gt1_q + 3'd1) : gt1_q;
    wire [2:0]  lv0_w   = lv0_inc(eq1_w, gt1_w);

    always @* begin
        st_n    = st_q;
        op_n    = op_q;
        d_req   = 1'b0;
        d_mode  = 2'd0;
        d_ctx   = ctx_q;
        f_shift = 4'd0;
        f_load  = 1'b0;
        f_flush = 1'b0;
        f_short = 1'b0;
        run_n   = run_q;
        done_c    = 1'b0;
        val     = 24'd0;
        err_c     = 1'b0;
        tok_we_c  = 1'b0;
        tok     = 32'd0;
        ii_n    = ii_q;
        n_n     = n_q;
        v_n     = v_q;
        k_n     = k_q;
        f0_n    = f0_q;
        c2_n    = c2_q;
        ms_n    = ms_q;
        a4_n    = a4_q;
        inc_n   = inc_q;
        sum_n   = sum_q;
        i_n     = i_q;
        sig_n   = sig_q;
        tc_n    = tc_q;
        eq1_n   = eq1_q;
        gt1_n   = gt1_q;
        cbfy_n  = cbfy_q;
        cbfcb_n = cbfcb_q;
        cbfcr_n = cbfcr_q;
        cbfdc_n = cbfdc_q;
        cbfcdc_n = cbfcdc_q;
        refgt_n = refgt_q;
        refgt1_n = refgt1_q;
        mvdx_n  = mvdx_q;
        mvdy_n  = mvdy_q;
        mvdx1_n = mvdx1_q;
        mvdy1_n = mvdy1_q;
        cur_nz_n = cur_nz_q;
        case (st_q)
        C_IDLE: begin
            if (req) begin
                op_n = op;
                n_n  = 3'd0;
                v_n  = 16'd0;
                // What an mvd and a residual block need of the neighbours
                // is looked up here, whatever is asked: the parser's
                // registers are settled before it asks, and the element's
                // first bin is then one cycle away.
                sum_n = mv_sum;
                inc_n = {cbf_b, cbf_a};
                i_n   = 6'd0;
                sig_n = 64'd0;
                tc_n  = 7'd0;
                eq1_n = 2'd0;
                gt1_n = 3'd0;
                case (op)
                OP_INIT: begin
                    run_n   = 1'b1;
                    f_flush = 1'b1;
                    ii_n    = 9'd0;
                    st_n    = C_INIT;
                end
                OP_SKIP:  st_n = C_SKIP;
                OP_MBT:   st_n = C_MBT;
                OP_SUB:   st_n = C_SUB;
                OP_T8:    st_n = C_T8;
                OP_IPRED: st_n = C_IP;
                OP_CPM:   st_n = C_CPM;
                OP_REF:   st_n = C_REF;
                OP_MVD:   st_n = C_MVD;
                OP_CBP:   st_n = C_CBP;
                OP_QPD:   st_n = C_QPD;
                OP_EOS:   st_n = C_EOS;
                OP_RES:   st_n = C_RES;
                OP_PCMA:  st_n = C_PCMA;
                OP_PCM:   st_n = C_PCM;
                default:  st_n = C_ENG;
                endcase
            end
        end

        // -----------------------------------------------------------------
        // 9.3.1: the contexts, then the engine
        C_INIT: begin
            // Contexts 0..276 and 399..435: what frame macroblocks use.
            if (ii_q == 9'd435)
                st_n = C_ENG;
            else
                ii_n = (ii_q == 9'd276) ? 9'd399 : (ii_q + 9'd1);
        end
        C_ENG: begin
            if (!init_busy) begin
                if (cnt_q >= 5'd9) begin
                    f_shift = 4'd9;
                    f_load  = 1'b1;
                    done_c    = 1'b1;
                    st_n    = C_IDLE;
                end else if (nomore)
                    f_short = 1'b1;
            end
        end

        // -----------------------------------------------------------------
        // One-bin elements
        C_SKIP: begin
            d_req = 1'b1; d_ctx = (is_b ? X_SKIP_B : X_SKIP_P) + {7'd0, skip_inc}; st_n = C_FLAG;
        end
        C_T8: begin
            d_req = 1'b1; d_ctx = X_T8 + {7'd0, t8_inc}; st_n = C_FLAG;
        end
        C_FLAG: begin
            done_c = 1'b1; val = {23'd0, bin_q}; st_n = C_IDLE;
        end
        C_EOS: begin
            d_req = 1'b1; d_mode = 2'd2; st_n = C_EOS2;
        end
        C_EOS2: begin
            if (bin_q)
                run_n = 1'b0;
            done_c = 1'b1; val = {23'd0, bin_q}; st_n = C_IDLE;
        end

        // -----------------------------------------------------------------
        // mb_type, 9.3.2.5. `val` is mb_type as Table 7-11 (I slices),
        // 7-13 (P slices, intra types from 5) or 7-14 (B slices, intra
        // types from 23) numbers it.
        C_MBT: begin
            d_req = 1'b1;
            if (is_p) begin
                d_ctx = X_MBT_P; st_n = C_MBT_P0;
            end else if (is_b) begin
                d_ctx = X_MBT_B + {7'd0, mbt_inc}; st_n = C_MBT_B0;
            end else begin
                d_ctx = mbt_pre; st_n = C_MBT_I0;
            end
        end
        // A B slice's prefix, Table 9-37 (b): 0 is B_Direct_16x16; 1 0 b
        // is 1 + b; 1 1 and four more bins b2..b5 are 3..10 when b2 is 0,
        // 11, 22 or the intra prefix for 1 1 1 0, 1 1 1 1 and 1 1 0 1,
        // and otherwise one more bin b6 makes 12..19 or 20..21. ctxIdx
        // 27 + 3 for the second bin; for the third 27 + 5 after a 0 and
        // 27 + 4 after a 1; 27 + 5 for every bin after.
        C_MBT_B0: begin
            if (!bin_q) begin
                done_c = 1'b1; val = 24'd0; st_n = C_IDLE;
            end else begin
                d_req = 1'b1; d_ctx = X_MBT_B + 9'd3; st_n = C_MBT_B1;
            end
        end
        C_MBT_B1: begin
            d_req = 1'b1;
            n_n   = 3'd0;
            v_n   = 16'd0;
            if (!bin_q) begin
                d_ctx = X_MBT_B + 9'd5; st_n = C_ONE;
            end else begin
                d_ctx = X_MBT_B + 9'd4; st_n = C_MBT_BN;
            end
        end
        C_MBT_BN: begin
            // b2 .. b5 into v, b2 the most significant.
            v_n = {12'd0, v_q[2:0], bin_q};
            n_n = n_q + 3'd1;
            if (n_q != 3'd3) begin
                d_req = 1'b1; d_ctx = X_MBT_B + 9'd5;
            end else if (!v_q[2]) begin
                done_c = 1'b1; val = {21'd0, v_q[1:0], bin_q} + 24'd3; st_n = C_IDLE;
            end else if (v_q[1:0] == 2'b10 && bin_q) begin
                // 1 1 0 1: the intra prefix; the suffix is an I mb_type.
                d_req = 1'b1; d_ctx = mbt_pre; st_n = C_MBT_I0;
            end else if (v_q[1:0] == 2'b11) begin
                done_c = 1'b1; val = bin_q ? 24'd22 : 24'd11; st_n = C_IDLE;
            end else begin
                d_req = 1'b1; d_ctx = X_MBT_B + 9'd5; st_n = C_MBT_B6;
            end
        end
        C_MBT_B6: begin
            // v is b2..b5: 1 0 b4 b5 is 12 + {b4, b5, b6}, 1 1 0 0 is 20 + b6.
            done_c = 1'b1;
            val    = v_q[2] ? (24'd20 + {23'd0, bin_q}) : (24'd12 + {21'd0, v_q[1:0], bin_q});
            st_n   = C_IDLE;
        end
        C_ONE: begin
            done_c = 1'b1; val = 24'd1 + {23'd0, bin_q}; st_n = C_IDLE;
        end
        C_MBT_P0: begin
            d_req = 1'b1;
            if (bin_q) begin
                d_ctx = mbt_pre; st_n = C_MBT_I0;
            end else begin
                d_ctx = X_MBT_P + 9'd1; st_n = C_MBT_P1;
            end
        end
        C_MBT_P1: begin
            f0_n  = bin_q;
            d_req = 1'b1;
            d_ctx = bin_q ? (X_MBT_P + 9'd3) : (X_MBT_P + 9'd2);
            st_n  = C_MBT_P2;
        end
        C_MBT_P2: begin
            // 0 0 0 P_L0_16x16, 0 0 1 P_8x8, 0 1 0 P_L0_L0_8x16, 0 1 1 P_L0_L0_16x8.
            done_c = 1'b1;
            val  = f0_q ? (bin_q ? 24'd1 : 24'd2) : (bin_q ? 24'd3 : 24'd0);
            st_n = C_IDLE;
        end
        C_MBT_I0: begin
            if (!bin_q) begin
                done_c = 1'b1; val = {18'd0, mbt_off}; st_n = C_IDLE;
            end else begin
                d_req = 1'b1; d_mode = 2'd2; st_n = C_MBT_T;
            end
        end
        C_MBT_T: begin
            if (bin_q) begin
                done_c = 1'b1; val = {18'd0, mbt_off + 6'd25}; st_n = C_IDLE;
            end else begin
                d_req = 1'b1; d_ctx = mbt_luma; st_n = C_MBT_L;
            end
        end
        C_MBT_L: begin
            f0_n = bin_q;
            d_req = 1'b1; d_ctx = mbt_ch0; st_n = C_MBT_C0;
        end
        C_MBT_C0: begin
            c2_n  = 2'd0;
            d_req = 1'b1;
            if (bin_q) begin
                d_ctx = mbt_ch1; st_n = C_MBT_C1;
            end else begin
                d_ctx = mbt_m0; st_n = C_MBT_M0;
            end
        end
        C_MBT_C1: begin
            c2_n  = bin_q ? 2'd2 : 2'd1;
            d_req = 1'b1; d_ctx = mbt_m0; st_n = C_MBT_M0;
        end
        C_MBT_M0: begin
            n_n   = {2'd0, bin_q};
            // 1 + Intra16x16PredMode + 4 * chroma + 12 * luma, less the
            // mode's low bit, which is the bin still to come: summed
            // here, a state before it is wanted, where it was four
            // additions between the slice type and the parser's
            // register of the value.
            ms_n  = mbt_off + 6'd1 + {4'd0, bin_q, 1'b0} + {2'b0, c2_q, 2'b00} +
                    (f0_q ? 6'd12 : 6'd0);
            d_req = 1'b1; d_ctx = mbt_m1; st_n = C_MBT_M1;
        end
        C_MBT_M1: begin
            done_c = 1'b1;
            val  = {18'd0, ms_q + {5'd0, bin_q}};
            st_n = C_IDLE;
        end

        // -----------------------------------------------------------------
        // sub_mb_type, Table 9-38: P slices at ctxIdx 21..23, B at 36..39.
        C_SUB: begin
            d_req = 1'b1;
            if (is_b) begin
                d_ctx = X_SUB_B; st_n = C_SUBB0;
            end else begin
                d_ctx = X_SUB_P; st_n = C_SUB0;
            end
        end
        // B: 0 is direct; 1 0 b is 1 + b (ctxIdx 37, then 39); 1 1 0 b3 b4
        // is 3 + {b3, b4}; 1 1 1 1 b4 is 11 + b4; 1 1 1 0 b4 b5 is 7 +
        // {b4, b5} -- the third bin at 38, every later one at 39.
        C_SUBB0: begin
            if (!bin_q) begin
                done_c = 1'b1; val = 24'd0; st_n = C_IDLE;
            end else begin
                d_req = 1'b1; d_ctx = X_SUB_B + 9'd1; st_n = C_SUBB1;
            end
        end
        C_SUBB1: begin
            d_req = 1'b1;
            if (!bin_q) begin
                d_ctx = X_SUB_B + 9'd3; st_n = C_ONE;
            end else begin
                d_ctx = X_SUB_B + 9'd2; st_n = C_SUBB2;
            end
        end
        C_SUBB2: begin
            f0_n  = bin_q;
            d_req = 1'b1; d_ctx = X_SUB_B + 9'd3; st_n = C_SUBB3;
        end
        C_SUBB3: begin
            c2_n  = {1'b0, bin_q};
            d_req = 1'b1; d_ctx = X_SUB_B + 9'd3; st_n = C_SUBB4;
        end
        C_SUBB4: begin
            if (!f0_q) begin
                done_c = 1'b1; val = 24'd3 + {22'd0, c2_q[0], bin_q}; st_n = C_IDLE;
            end else if (c2_q[0]) begin
                done_c = 1'b1; val = 24'd11 + {23'd0, bin_q}; st_n = C_IDLE;
            end else begin
                c2_n  = {bin_q, 1'b0};
                d_req = 1'b1; d_ctx = X_SUB_B + 9'd3; st_n = C_SUBB5;
            end
        end
        C_SUBB5: begin
            done_c = 1'b1; val = 24'd7 + {22'd0, c2_q[1], bin_q}; st_n = C_IDLE;
        end
        C_SUB0: begin
            if (bin_q) begin
                done_c = 1'b1; val = 24'd0; st_n = C_IDLE;
            end else begin
                d_req = 1'b1; d_ctx = X_SUB_P + 9'd1; st_n = C_SUB1;
            end
        end
        C_SUB1: begin
            if (!bin_q) begin
                done_c = 1'b1; val = 24'd1; st_n = C_IDLE;
            end else begin
                d_req = 1'b1; d_ctx = X_SUB_P + 9'd2; st_n = C_SUB2;
            end
        end
        C_SUB2: begin
            done_c = 1'b1; val = bin_q ? 24'd2 : 24'd3; st_n = C_IDLE;
        end

        // -----------------------------------------------------------------
        // prev_intra_pred_mode_flag and rem_intra_pred_mode: val[3] is the
        // flag, val[2:0] the remainder, its bins least significant first.
        C_IP: begin
            d_req = 1'b1; d_ctx = X_PREV; st_n = C_IP0;
        end
        C_IP0: begin
            if (bin_q) begin
                done_c = 1'b1; val = 24'd8; st_n = C_IDLE;
            end else begin
                d_req = 1'b1; d_ctx = X_REM; st_n = C_IP1;
            end
        end
        C_IP1: begin
            n_n = n_q + 3'd1;
            v_n = {13'd0, bin_q, v_q[2:1]};
            if (n_q == 3'd2) begin
                done_c = 1'b1; val = {21'd0, bin_q, v_q[2:1]}; st_n = C_IDLE;
            end else begin
                d_req = 1'b1; d_ctx = X_REM;
            end
        end

        // -----------------------------------------------------------------
        // intra_chroma_pred_mode: truncated unary, cMax 3.
        C_CPM: begin
            d_req = 1'b1; d_ctx = X_CPM + {7'd0, cpm_inc}; st_n = C_CPM0;
        end
        C_CPM0: begin
            if (!bin_q) begin
                done_c = 1'b1; val = 24'd0; st_n = C_IDLE;
            end else begin
                d_req = 1'b1; d_ctx = X_CPM + 9'd3; st_n = C_CPM1;
            end
        end
        C_CPM1: begin
            if (!bin_q) begin
                done_c = 1'b1; val = 24'd1; st_n = C_IDLE;
            end else begin
                d_req = 1'b1; d_ctx = X_CPM + 9'd3; st_n = C_CPM2;
            end
        end
        C_CPM2: begin
            done_c = 1'b1; val = bin_q ? 24'd3 : 24'd2; st_n = C_IDLE;
        end

        // -----------------------------------------------------------------
        // ref_idx_l0 and ref_idx_l1: unary.
        C_REF: begin
            d_req = 1'b1; d_ctx = X_REF + {7'd0, ref_b, ref_a}; st_n = C_REF1;
        end
        C_REF1: begin
            if (bin_q) begin
                v_n = v_q + 16'd1;
                if (v_q == 16'd31)
                    err_c = 1'b1;
                d_req = 1'b1;
                d_ctx = (v_q == 16'd0) ? (X_REF + 9'd4) : (X_REF + 9'd5);
            end else begin
                if (lst)
                    refgt1_n = (refgt1_q & ~ref_mask) | ((v_q != 16'd0) ? ref_mask : 4'd0);
                else
                    refgt_n = (refgt_q & ~ref_mask) | ((v_q != 16'd0) ? ref_mask : 4'd0);
                done_c = 1'b1; val = {8'd0, v_q}; st_n = C_IDLE;
            end
        end

        // -----------------------------------------------------------------
        // mvd_l0 and mvd_l1: UEG3, signedValFlag 1, uCoff 9. The prefix
        // and the escape are the states coeff_abs_level_minus1 uses.
        C_MVD: begin
            d_req = 1'b1; d_ctx = mv_base + {7'd0, mv_inc}; st_n = C_MV0;
        end
        C_MV0: begin
            if (!bin_q) begin
                // The component just decoded into its list's blocks.
                case ({lst, comp})
                2'b00:   mvdx_n  = mvd_w;
                2'b01:   mvdy_n  = mvd_w;
                2'b10:   mvdx1_n = mvd_w;
                default: mvdy1_n = mvd_w;
                endcase
                done_c = 1'b1; val = 24'd0; st_n = C_IDLE;
            end else begin
                v_n   = 16'd1;
                d_req = 1'b1; d_ctx = mv_base + 9'd3; st_n = C_UPFX;
            end
        end

        // -----------------------------------------------------------------
        // coded_block_pattern: four luma bins, then up to two chroma bins.
        C_CBP: begin
            a4_n  = 4'd0;
            d_req = 1'b1;
            d_ctx = X_CBPL + {7'd0, cbpl_0};
            st_n  = C_CBPL;
        end
        C_CBPL: begin
            a4_n  = a4_w;
            n_n   = n_q + 3'd1;
            d_req = 1'b1;
            if (n_q == 3'd3) begin
                d_ctx = X_CBPC + {7'd0, cbpc0_inc}; st_n = C_CBPC0;
            end else
                d_ctx = X_CBPL + {7'd0, cbpl_nx};
        end
        C_CBPC0: begin
            if (!bin_q) begin
                done_c = 1'b1; val = {20'd0, a4_q}; st_n = C_IDLE;
            end else begin
                d_req = 1'b1; d_ctx = X_CBPC + 9'd4 + {7'd0, cbpc1_inc}; st_n = C_CBPC1;
            end
        end
        C_CBPC1: begin
            done_c = 1'b1; val = {18'd0, bin_q ? 2'd2 : 2'd1, a4_q}; st_n = C_IDLE;
        end

        // -----------------------------------------------------------------
        // mb_qp_delta: unary, mapped as se(v).
        C_QPD: begin
            d_req = 1'b1; d_ctx = X_QPD + {8'd0, prev_nz_q}; st_n = C_QPD1;
        end
        C_QPD1: begin
            if (bin_q) begin
                v_n = v_q + 16'd1;
                if (v_q == 16'd62)
                    err_c = 1'b1;
                d_req = 1'b1;
                d_ctx = (v_q == 16'd0) ? (X_QPD + 9'd2) : (X_QPD + 9'd3);
            end else begin
                cur_nz_n = (v_q != 16'd0);
                done_c = 1'b1; val = {{17{qp_val[6]}}, qp_val}; st_n = C_IDLE;
            end
        end

        // -----------------------------------------------------------------
        // residual_block_cabac(), 7.3.5.3.3
        C_RES: begin
            // An 8x8 block of a 4:2:0 picture has no coded_block_flag.
            d_req = 1'b1;
            if (ccat == 3'd5) begin
                d_ctx = x_sig0; st_n = C_SIG;
            end else begin
                d_ctx = x_cbf + {7'd0, inc_q}; st_n = C_CBF;
            end
        end
        C_CBF: begin
            if (bin_q) begin
                d_req = 1'b1; d_ctx = x_sig0; st_n = C_SIG;
            end else if (ofree) begin
                tok_we_c = 1'b1;
                tok    = {8'h20, rcat, rblk, 16'd0};
                done_c   = 1'b1; st_n = C_IDLE;
            end
        end
        C_SIG, C_LAST: begin
            if (st_q == C_SIG && bin_q) begin
                sig_n[i_q] = 1'b1;
                tc_n  = tc_q + 7'd1;
                d_req = 1'b1; d_ctx = x_last; st_n = C_LAST;
            end else if (st_q == C_LAST && bin_q) begin
                st_n = C_BLK;
            end else if (i_q + 6'd1 == maxm1) begin
                // numCoeff - 1 is reached: that coefficient is inferred.
                sig_n[maxm1] = 1'b1;
                tc_n = tc_q + 7'd1;
                st_n = C_BLK;
            end else begin
                i_n   = i_q + 6'd1;
                d_req = 1'b1; d_ctx = x_sign; st_n = C_SIG;
            end
        end
        C_BLK: begin
            if (ofree) begin
                tok_we_c = 1'b1;
                tok    = {8'h20, rcat, rblk, 11'd0, (tc_q > 7'd31) ? 5'd31 : tc_q[4:0]};
                case (rcat)
                4'd0: cbfdc_n = 1'b1;
                4'd1, 4'd2: cbfy_n[kr] = 1'b1;
                4'd3: cbfcdc_n[0] = 1'b1;
                4'd4: cbfcdc_n[1] = 1'b1;
                4'd5: cbfcb_n[rblk[1:0]] = 1'b1;
                4'd6: cbfcr_n[rblk[1:0]] = 1'b1;
                default: begin
                    // The 8x8 block rblk[1:0]: its four 4x4 blocks count
                    // as coded (7.4.5.3.3 infers the flag to be 1).
                    cbfy_n[{rblk[1], 1'b0, rblk[0], 1'b0}] = 1'b1;
                    cbfy_n[{rblk[1], 1'b0, rblk[0], 1'b1}] = 1'b1;
                    cbfy_n[{rblk[1], 1'b1, rblk[0], 1'b0}] = 1'b1;
                    cbfy_n[{rblk[1], 1'b1, rblk[0], 1'b1}] = 1'b1;
                end
                endcase
                d_req = 1'b1; d_ctx = x_abs + 9'd1; st_n = C_LV0;
            end
        end
        C_LV0: begin
            // coeff_abs_level_minus1: prefix TU with cMax 14, suffix EG0.
            d_req = 1'b1;
            if (!bin_q) begin
                v_n = 16'd0;
                d_mode = 2'd1; st_n = C_SIGN;
            end else begin
                v_n = 16'd1;
                d_ctx = x_abs + 9'd5 + {6'd0, lvn_inc}; st_n = C_UPFX;
            end
        end

        // -----------------------------------------------------------------
        // The rest of a UEGk prefix, its escape, and the sign: mvd (k = 3,
        // uCoff 9) and coeff_abs_level_minus1 (k = 0, uCoff 14).
        C_UPFX: begin
            d_req = 1'b1;
            if (bin_q) begin
                v_n = v_q + 16'd1;
                if (op_q == OP_MVD) begin
                    if (v_q == 16'd8) begin
                        k_n = 4'd3; d_mode = 2'd1; st_n = C_ESC;
                    end else
                        // Bins 1, 2, 3, then 4 and on: ctxIdxInc 3, 4, 5, 6.
                        d_ctx = mv_base + ((v_q >= 16'd3) ? 9'd6 : (9'd3 + {7'd0, v_q[1:0]}));
                end else begin
                    if (v_q == 16'd13) begin
                        k_n = 4'd0; d_mode = 2'd1; st_n = C_ESC;
                    end else
                        d_ctx = x_abs + 9'd5 + {6'd0, lvn_inc};
                end
            end else begin
                d_mode = 2'd1; st_n = C_SIGN;
            end
        end
        C_ESC: begin
            d_req = 1'b1; d_mode = 2'd1;
            if (bin_q) begin
                v_n = v_q + (16'd1 << k_q);
                k_n = k_q + 4'd1;
                if (k_q == 4'd14)
                    err_c = 1'b1;
            end else
                st_n = (k_q == 4'd0) ? C_SIGN : C_SUF;
        end
        C_SUF: begin
            k_n = k_q - 4'd1;
            if (bin_q)
                v_n = v_q + (16'd1 << k_n);
            d_req = 1'b1; d_mode = 2'd1;
            st_n  = (k_q == 4'd1) ? C_SIGN : C_SUF;
        end
        C_SIGN: begin
            if (op_q == OP_MVD) begin
                // The component just decoded into its list's blocks.
                case ({lst, comp})
                2'b00:   mvdx_n  = mvd_w;
                2'b01:   mvdy_n  = mvd_w;
                2'b10:   mvdx1_n = mvd_w;
                default: mvdy1_n = mvd_w;
                endcase
                done_c = 1'b1;
                val  = bin_q ? {{7{v_neg[16]}}, v_neg} : {8'd0, v_q};
                st_n = C_IDLE;
            end else if (ofree) begin
                // The level, at the highest position still to decode.
                if (lvl > 17'd32767)
                    err_c = 1'b1;
                tok_we_c = 1'b1;
                tok    = {8'h21, pos, 2'd0, bin_q ? (16'd0 - lvl[15:0]) : lvl[15:0]};
                sig_n[top_q] = 1'b0;
                tc_n = tc_q - 7'd1;
                eq1_n = eq1_w;
                gt1_n = gt1_w;
                if (tc_q == 7'd1) begin
                    done_c = 1'b1; st_n = C_IDLE;
                end else begin
                    d_req = 1'b1; d_ctx = x_abs + {6'd0, lv0_w}; st_n = C_LV0;
                end
            end
        end

        // -----------------------------------------------------------------
        // I_PCM, 7.3.5: pcm_alignment_zero_bit, then bytes, three a request.
        C_PCMA: begin
            f_shift = {1'b0, cnt_q[2:0]};
            done_c    = 1'b1; st_n = C_IDLE;
        end
        C_PCM: begin
            if (cnt_q >= 5'd8) begin
                f_shift = 4'd8;
                n_n = n_q + 3'd1;
                v_n = {v_q[7:0], buf_q[23:16]};
                if (n_q == 3'd2) begin
                    done_c = 1'b1; val = {v_q, buf_q[23:16]}; st_n = C_IDLE;
                end
            end else if (nomore)
                f_short = 1'b1;
        end
        default:
            st_n = C_IDLE;
        endcase
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            st_q <= C_IDLE; op_q <= 4'd0;
            dq_q <= 1'b0; dmode_q <= 2'd0; ctx_q <= 9'd0; bin_q <= 1'b0;
            pend_q <= 1'b0; psh_q <= 3'd0; pof_q <= 1'b0;
            rng_q <= 9'd510; off_q <= 9'd0; buf_q <= 24'd0; cnt_q <= 5'd0;
            short_q <= 1'b0; run_q <= 1'b0;
            ii_q <= 9'd0; iv1_q <= 1'b0; iv2_q <= 1'b0; iv3_q <= 1'b0; iv4_q <= 1'b0;
            ia1_q <= 9'd0; ia2_q <= 9'd0; ia3_q <= 9'd0; ia4_q <= 9'd0; is4_q <= 7'd0;
            im_q <= 8'd0; in2_q <= 8'd0; in3_q <= 8'd0; ip_q <= 14'd0;
            n_q <= 3'd0; v_q <= 16'd0; k_q <= 4'd0; f0_q <= 1'b0; c2_q <= 2'd0; ms_q <= 6'd0;
            a4_q <= 4'd0; inc_q <= 2'd0; sum_q <= 7'd0;
            i_q <= 6'd0; sig_q <= 64'd0; tc_q <= 7'd0; eq1_q <= 2'd0; gt1_q <= 3'd0;
            top_q <= 6'd0;
            cbfy_q <= 16'd0; cbfcb_q <= 4'd0; cbfcr_q <= 4'd0; cbfdc_q <= 1'b0;
            cbfcdc_q <= 2'd0; refgt_q <= 4'd0; mvdx_q <= 96'd0; mvdy_q <= 96'd0;
            refgt1_q <= 4'd0; mvdx1_q <= 96'd0; mvdy1_q <= 96'd0;
            prev_nz_q <= 1'b0; cur_nz_q <= 1'b0;
            l_skip_q <= 1'b0; l_nn_q <= 1'b0; l_cpm_q <= 1'b0; l_t8_q <= 1'b0;
            ava_q <= 1'b0; avb_q <= 1'b0;
            l_dc_q <= 1'b0; l_cbp_q <= 6'd0; l_ref_q <= 4'd0; l_cbfcb_q <= 2'd0;
            l_cbfcr_q <= 2'd0; l_cdc_q <= 2'd0; l_cbfy_q <= 4'd0;
            l_mvdx_q <= 24'd0; l_mvdy_q <= 24'd0; l_mvdx1_q <= 24'd0; l_mvdy1_q <= 24'd0;
        end else begin
            // The initialisation pipeline: the ROM's read, m and n, the
            // product, the state, and the write (`ctx_we`).
            iv1_q <= (st_q == C_INIT) && !abort;
            ia1_q <= ii_q;
            iv2_q <= iv1_q && !abort;
            ia2_q <= ia1_q;
            im_q  <= rom_m;
            in2_q <= rom_n;
            iv3_q <= iv2_q && !abort;
            ia3_q <= ia2_q;
            ip_q  <= iprod;
            in3_q <= in2_q;
            iv4_q <= iv3_q && !abort;
            ia4_q <= ia3_q;
            is4_q <= istate;

            top_q <= msb64(sig_q);

            // The bit buffer.
            buf_q <= f_flush ? 24'd0 : b2;
            cnt_q <= f_flush ? 5'd0 : (c1 + (take ? 5'd8 : 5'd0));
            if ((pend_q && over) || (!dq_q && f_short))
                short_q <= 1'b1;

            pend_q <= d_exec;
            if (dq_q) begin
                if (d_ready) begin
                    dq_q  <= 1'b0;
                    bin_q <= a_bin;
                    rng_q <= a_rng;
                    off_q <= a_off;
                    psh_q <= a_sh;
                    pof_q <= (dmode_q != 2'd1);
                end
            end else begin
                // The cycle after a bin: nothing here reads codIOffset.
                if (pend_q && pof_q)
                    off_q <= off_sh[14:6];
                st_q    <= st_n;
                op_q    <= op_n;
                dq_q    <= d_req;
                dmode_q <= d_mode;
                ctx_q   <= d_ctx;
                run_q   <= run_n;
                ii_q    <= ii_n;
                n_q     <= n_n;
                v_q     <= v_n;
                k_q     <= k_n;
                f0_q    <= f0_n;
                c2_q    <= c2_n;
                ms_q    <= ms_n;
                a4_q    <= a4_n;
                inc_q   <= inc_n;
                sum_q   <= sum_n;
                i_q     <= i_n;
                sig_q   <= sig_n;
                tc_q    <= tc_n;
                eq1_q   <= eq1_n;
                gt1_q   <= gt1_n;
                cbfy_q  <= cbfy_n;
                cbfcb_q <= cbfcb_n;
                cbfcr_q <= cbfcr_n;
                cbfdc_q <= cbfdc_n;
                cbfcdc_q <= cbfcdc_n;
                refgt_q <= refgt_n;
                refgt1_q <= refgt1_n;
                mvdx_q  <= mvdx_n;
                mvdy_q  <= mvdy_n;
                mvdx1_q <= mvdx1_n;
                mvdy1_q <= mvdy1_n;
                cur_nz_q <= cur_nz_n;
                if (f_load) begin
                    off_q <= buf_q[23:15];
                    rng_q <= 9'd510;
                end
                if (st_q == C_IDLE && req && op == OP_INIT) begin
                    short_q   <= 1'b0;
                    prev_nz_q <= 1'b0;
                    cur_nz_q  <= 1'b0;
                end
            end

            if (mb_begin) begin
                ava_q    <= avail_a;
                avb_q    <= avail_b;
                cbfy_q   <= 16'd0;
                cbfcb_q  <= 4'd0;
                cbfcr_q  <= 4'd0;
                cbfdc_q  <= 1'b0;
                cbfcdc_q <= 2'd0;
                refgt_q  <= 4'd0;
                refgt1_q <= 4'd0;
                // A B macroblock's partition that does not use a list,
                // and a direct one, write no mvd of it.
                mvdx_q   <= 96'd0;
                mvdy_q   <= 96'd0;
                mvdx1_q  <= 96'd0;
                mvdy1_q  <= 96'd0;
            end
            if (mb_end) begin
                l_skip_q  <= m_skip;
                l_nn_q    <= m_nn;
                l_cpm_q   <= m_cpm;
                l_t8_q    <= t8;
                l_dc_q    <= m_dc;
                l_cbp_q   <= m_cbp;
                l_cdc_q   <= m_cdc;
                l_ref_q   <= {m_ref1[3], m_ref1[1], m_ref[3], m_ref[1]};
                l_cbfcb_q <= {m_cbfcb[3], m_cbfcb[1]};
                l_cbfcr_q <= {m_cbfcr[3], m_cbfcr[1]};
                l_cbfy_q  <= {m_cbfy[15], m_cbfy[11], m_cbfy[7], m_cbfy[3]};
                l_mvdx_q  <= {m_mvdx[90 +: 6], m_mvdx[66 +: 6], m_mvdx[42 +: 6], m_mvdx[18 +: 6]};
                l_mvdy_q  <= {m_mvdy[90 +: 6], m_mvdy[66 +: 6], m_mvdy[42 +: 6], m_mvdy[18 +: 6]};
                l_mvdx1_q <= {m_mvdx1[90 +: 6], m_mvdx1[66 +: 6], m_mvdx1[42 +: 6], m_mvdx1[18 +: 6]};
                l_mvdy1_q <= {m_mvdy1[90 +: 6], m_mvdy1[66 +: 6], m_mvdy1[42 +: 6], m_mvdy1[18 +: 6]};
                prev_nz_q <= cur_nz_q;
                cur_nz_q  <= 1'b0;
            end
            if (abort) begin
                st_q    <= C_IDLE;
                dq_q    <= 1'b0;
                run_q   <= 1'b0;
                short_q <= 1'b0;
            end
        end
    end
endmodule
