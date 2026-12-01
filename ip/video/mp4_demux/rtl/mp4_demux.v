// mp4_demux -- an MP4 file in through a read port, its H.264 and AAC
// samples out: video as an Annex B byte stream, audio as raw access
// units, each sample with its decode time, composition offset and sync
// flag. ISO/IEC 14496-12 (the boxes and sample tables), 14496-14 (`esds`)
// and 14496-15 (`avcC`, length-prefixed NAL units). README.md has the
// design and its reasons; this header has what the code needs.
//
// A program, not a state machine
//   Walking the boxes and the six sample tables is forty or so small
//   decisions over thirty-two-bit quantities, two tracks of them, none
//   of it in a hurry. So it is a program: 492 instructions in a block
//   RAM (`mp4_demux_rom`, generated from `tools/mp4_demux_model.py`,
//   where every instruction is explained) run by an accumulator machine
//   with one adder. Its registers:
//
//     A     the accumulator
//     W     the last word the read port delivered, big-endian
//     C     carry of the last ADD, borrow of the last SUB
//     V     a read of five to eight bytes had a non-zero byte before its
//           last four: the value does not fit 32 bits
//     ctx   128 words in a block RAM: 32 for each of the two tracks kept
//           (page 0 and 1), 32 for a track being read that may turn out
//           to be neither (page 2), 32 globals (page 3)
//
//   An instruction takes three cycles: the ROM is read (ST_F), the word
//   of `ctx` it names is read (ST_D), it executes (ST_X). No table of the
//   file is held anywhere: `ctx` has a cursor into each, and the program
//   reads an entry through the read port when it needs one.
//
// The read port
//   `rd_req` with `rd_addr` and `rd_len` until `rd_ack`; then exactly
//   `rd_len` bytes on `rd_data`/`rd_valid`/`rd_ready`. One request at a
//   time. A request that would run past `cfg_size` is never made: it is
//   error 5. `rd_len` is 1 to 8 for a field or a table entry and a whole
//   sample's size for a sample.
//
// Four engines take the bytes of a read
//   M_WORD  into W, for the program.
//   M_AUD   to the output, as they are: an audio sample.
//   M_VID   a video sample: each NAL unit's length is taken off, a start
//           code put in its place, and the parameter sets given out in
//           front of the sample's first IDR slice unless a parameter set
//           has already gone by in that sample. A start code is four
//           bytes for the first thing given out for a sample and for a
//           parameter set, three otherwise -- which is what ffmpeg's
//           h264_mp4toannexb writes, measured.
//   M_AVCC  the `avcC`: the NAL length size into `lsz`, the parameter
//           sets into `pram` with their start codes, ready to be given
//           out. 2048 bytes; more is error 13.
//   M_ESDS  the `esds`: down the descriptors to the AudioSpecificConfig,
//           whose first two bytes give `a_sfi` and `a_chan`.
//
// The output
//   One sample is in flight at a time, so there is one data bus and one
//   set of sample fields, and two valid/ready pairs that say whose it
//   is. `s_dts`, `s_cto`, `s_sync` hold from a sample's first byte to its
//   last. `v_hold`/`a_hold` keep a track's next sample from starting;
//   they are looked at between samples only.
//
// Errors
//   `err` with `err_code`, and the machine stops; the bytes of a read in
//   progress are taken and dropped first (ST_DRAIN), so the reader is
//   left idle. The codes are in README.md and in the model.
module mp4_demux (
    input  wire        clk,
    input  wire        rst_n,

    // `start` begins a file; `cfg_size` is its length in bytes and holds
    // while `busy`.
    input  wire        start,
    input  wire [31:0] cfg_size,
    output wire        busy,
    output reg         done,
    output reg         err,
    output reg  [4:0]  err_code,

    // The file.
    output reg         rd_req,
    output wire [31:0] rd_addr,
    output wire [31:0] rd_len,
    input  wire        rd_ack,
    input  wire [7:0]  rd_data,
    input  wire        rd_valid,
    output wire        rd_ready,
    input  wire        rd_err,

    // What the `moov` said, valid from `info_valid`.
    output wire        info_valid,
    output wire        has_video,
    output wire        has_audio,
    output reg  [31:0] v_timescale,
    output reg  [31:0] v_edit,
    output reg  [31:0] a_timescale,
    output reg  [31:0] a_edit,
    output reg  [3:0]  a_sfi,
    output reg  [1:0]  a_chan,

    // The samples.
    output reg  [7:0]  s_data,
    output reg         s_first,
    output reg         s_last,
    output reg         s_end,
    output wire        s_sync,
    output reg  [31:0] s_dts,
    output reg  [31:0] s_cto,
    output wire        v_valid,
    input  wire        v_ready,
    input  wire        v_hold,
    output wire        a_valid,
    input  wire        a_ready,
    input  wire        a_hold
);
    // ======================================================================
    // The instruction set: tools/mp4_demux_model.py, OPS, CONDS, FLAGS
    // ======================================================================
    localparam [4:0] OP_LD = 5'd1, OP_ST = 5'd2, OP_STW = 5'd3, OP_ADD = 5'd4,
                     OP_SUB = 5'd5, OP_LDI = 5'd6, OP_ADDI = 5'd7, OP_LDW = 5'd8,
                     OP_AW = 5'd9, OP_LDFS = 5'd10, OP_JMP = 5'd11, OP_BR = 5'd12,
                     OP_BRN = 5'd13, OP_JSR = 5'd14, OP_RET = 5'd15, OP_JT = 5'd16,
                     OP_CLS = 5'd17, OP_BCLS = 5'd18, OP_RD = 5'd19, OP_EMIT = 5'd20,
                     OP_RDX = 5'd21, OP_SETF = 5'd22, OP_CLRF = 5'd23, OP_SETP = 5'd24,
                     OP_INCN = 5'd25, OP_MARKV = 5'd26, OP_OUT = 5'd27, OP_ERR = 5'd28,
                     OP_HALT = 5'd29;

    localparam [4:0] ERR_TRUNC = 5'd5, ERR_READ = 5'd6, ERR_AVCC = 5'd13,
                     ERR_ESDS = 5'd14, ERR_ASC = 5'd15, ERR_NAL = 5'd20;

    localparam [3:0] ST_IDLE = 4'd0, ST_F = 4'd1, ST_D = 4'd2, ST_X = 4'd3,
                     ST_Q0 = 4'd4, ST_Q1 = 4'd5, ST_Q2 = 4'd6, ST_RUN = 4'd7,
                     ST_DRAIN = 4'd8;

    localparam [2:0] M_WORD = 3'd0, M_AUD = 3'd1, M_VID = 3'd2, M_AVCC = 3'd3,
                     M_ESDS = 3'd4;

    // The engines' states, in `es`. M_ESDS counts its steps there.
    localparam [3:0] V_LEN = 4'd0, V_CHK = 4'd1, V_HDR = 4'd2, V_DEC = 4'd3,
                     V_PAR0 = 4'd4, V_PAR1 = 4'd5, V_SC = 4'd6, V_HOLD = 4'd7,
                     V_BODY = 4'd8, V_END = 4'd9;
    localparam [3:0] C_HEAD = 4'd0, C_NEXT = 4'd1, C_NPPS = 4'd2, C_L1 = 4'd3,
                     C_L2 = 4'd4, C_SC = 4'd5, C_COPY = 4'd6, C_TAIL = 4'd7;
    localparam [3:0] G_HEAD = 4'd0, G_TAG3 = 4'd1, G_LEN3 = 4'd2, G_ESID = 4'd3,
                     G_FLAGS = 4'd4, G_SKIP = 4'd5, G_TAG4 = 4'd6, G_LEN4 = 4'd7,
                     G_OTI = 4'd8, G_DCD = 4'd9, G_TAG5 = 4'd10, G_LEN5 = 4'd11,
                     G_ASC0 = 4'd12, G_ASC1 = 4'd13, G_TAIL = 4'd14;

    // ======================================================================
    // The machine
    // ======================================================================
    reg  [3:0]  st;
    reg  [8:0]  pc;
    reg  [8:0]  ra;
    reg  [19:0] ir;
    reg  [31:0] acc;
    reg  [31:0] w;
    reg         cf;
    reg         vf;
    reg  [4:0]  cls;
    // The page of `ctx` in use, and how many tracks have been kept.
    reg  [1:0]  page;
    reg  [1:0]  ntrk;
    // Which of pages 0 and 1 is the video track; which have no sample left.
    reg  [1:0]  pv;
    reg  [1:0]  fin;
    reg         f_inmoov, f_intrak, f_havev, f_havea, f_sync, f_end, f_info;

    wire [19:0] rom_q;
    mp4_demux_rom u_rom (.clk(clk), .addr(pc), .q(rom_q));

    wire [4:0]  cls_w;
    mp4_demux_cls u_cls (.w(w), .cls(cls_w));

    wire [4:0]  op    = ir[19:15];
    wire [5:0]  arg   = ir[14:9];
    wire [8:0]  dest  = ir[8:0];
    wire [31:0] imm   = {{17{ir[14]}}, ir[14:0]};

    // The register file. The word an instruction names is read while the
    // instruction is latched (ST_D) and written, if it stores, as it
    // executes (ST_X); `rom_q` holds through both.
    reg  [31:0] ctx [0:127];
    reg  [31:0] ctx_q;
    wire [6:0]  ctx_a  = {rom_q[14] ? 2'd3 : page, rom_q[13:9]};
    wire        ctx_we = (st == ST_X) && (op == OP_ST || op == OP_STW);
    always @(posedge clk) begin
        if (ctx_we)
            ctx[ctx_a] <= (op == OP_STW) ? w : acc;
        ctx_q <= ctx[ctx_a];
    end

    // The one adder: ADD, SUB and ADDI.
    wire [31:0] add_b  = (op == OP_ADDI) ? imm : ctx_q;
    wire [32:0] add_s  = (op == OP_SUB) ? ({1'b0, acc} - {1'b0, add_b})
                                        : ({1'b0, acc} + {1'b0, add_b});

    wire cur_v = pv[page[0]];
    reg  cond;
    always @(*) begin
        case (arg[3:0])
            4'd0:    cond = (acc == 32'd0);
            4'd1:    cond = cf;
            4'd2:    cond = vf;
            4'd3:    cond = f_inmoov;
            4'd4:    cond = f_intrak;
            4'd5:    cond = f_havev;
            4'd6:    cond = f_havea;
            4'd7:    cond = fin[0];
            4'd8:    cond = fin[1];
            4'd9:    cond = pv[0] ? v_hold : a_hold;
            4'd10:   cond = pv[1] ? v_hold : a_hold;
            4'd11:   cond = (ntrk == 2'd0);
            4'd12:   cond = (ntrk == 2'd2);
            4'd13:   cond = (page == 2'd0);
            4'd14:   cond = fin[page[0]];
            default: cond = 1'b0;
        endcase
    end

    // ======================================================================
    // The read port and the engines
    // ======================================================================
    reg  [2:0]  mode;
    reg  [3:0]  es;
    reg  [32:0] rq_end;
    reg  [31:0] rd_left;
    reg         rd_more;            // rd_left is not zero
    wire        rd_one = (rd_left == 32'd1);

    assign rd_addr = acc;
    assign rd_len  = (mode == M_WORD) ? {28'd0, arg[3:0]} : w;

    // The output slot.
    reg         o_valid;
    wire        o_ready   = cur_v ? v_ready : a_ready;
    wire        slot_free = !o_valid || o_ready;
    assign v_valid = o_valid && cur_v;
    assign a_valid = o_valid && !cur_v;
    assign s_sync  = f_sync;

    // The video engine.
    reg  [1:0]  lsz;                // lengthSizeMinusOne
    reg  [1:0]  lcnt;
    reg  [31:0] nlen;               // bytes of the NAL unit still to come
    reg         partial;            // inside a length field
    reg  [7:0]  hold;               // the NAL unit's header byte
    reg         need;               // the parameter sets may still go out
    reg         first;              // nothing has gone out for this sample
    reg  [2:0]  sc;                 // start code bytes still to give
    wire        is_set = (hold[4:0] == 5'd7) || (hold[4:0] == 5'd8);

    // The parameter sets, start codes included.
    reg  [7:0]  pram [0:2047];
    reg  [7:0]  pram_q;
    reg  [11:0] plen;               // 0 to 2048
    reg  [11:0] widx;
    reg  [10:0] pidx;
    reg  [2:0]  hc;
    reg  [7:0]  cnt;                // parameter sets still to come
    reg         pps;
    reg  [15:0] slen;
    wire        pram_full = widx[11];
    wire        take;
    wire        pram_we = (st == ST_RUN) && (mode == M_AVCC) && !pram_full
                          && ((es == C_SC && slen != 16'd0) || (es == C_COPY && take));
    wire [10:0] pram_a  = (mode == M_AVCC) ? widx[10:0] : pidx;
    always @(posedge clk) begin
        if (pram_we)
            pram[pram_a] <= (es == C_SC) ? {7'd0, sc == 3'd1} : rd_data;
        pram_q <= pram[pram_a];
    end

    // The esds engine.
    reg  [3:0]  ek;                 // bytes to step over
    reg  [1:0]  el;                 // length bytes seen
    reg  [2:0]  sfi_hi;
    wire [3:0]  asc_sfi  = {sfi_hi, rd_data[7]};
    wire [3:0]  asc_chan = rd_data[6:3];

    reg want;
    always @(*) begin
        case (mode)
            M_WORD:  want = 1'b1;
            M_AUD:   want = slot_free;
            M_VID:   want = (es == V_LEN) || (es == V_HDR) || (es == V_BODY && slot_free);
            M_AVCC:  want = (es == C_HEAD) || (es == C_NPPS) || (es == C_L1)
                            || (es == C_L2) || (es == C_COPY) || (es == C_TAIL);
            M_ESDS:  want = 1'b1;
            default: want = 1'b0;
        endcase
    end
    assign rd_ready = rd_more && ((st == ST_RUN && want) || st == ST_DRAIN);
    assign take     = rd_valid && rd_ready;

    assign busy       = (st != ST_IDLE);
    assign info_valid = f_info;
    assign has_video  = f_havev;
    assign has_audio  = f_havea;

    // A byte into the output slot.
    task push;
        input [7:0] data;
        input       last;
        begin
            o_valid <= 1'b1;
            s_data  <= data;
            s_first <= first;
            s_last  <= last;
            s_end   <= last && f_end;
            first   <= 1'b0;
        end
    endtask

    // The read is over and the program goes on.
    task finish;
        begin
            st <= ST_F;
            pc <= pc + 9'd1;
        end
    endtask

    // An engine refuses what it is reading: drop the rest of it.
    task fail;
        input [4:0] code;
        begin
            err_code <= code;
            st       <= ST_DRAIN;
        end
    endtask

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            st <= ST_IDLE;
            pc <= 9'd0;
            ra <= 9'd0;
            ir <= 20'd0;
            acc <= 32'd0;
            w <= 32'd0;
            cf <= 1'b0;
            vf <= 1'b0;
            cls <= 5'd0;
            page <= 2'd0;
            ntrk <= 2'd0;
            pv <= 2'd0;
            fin <= 2'b11;
            f_inmoov <= 1'b0;
            f_intrak <= 1'b0;
            f_havev <= 1'b0;
            f_havea <= 1'b0;
            f_sync <= 1'b0;
            f_end <= 1'b0;
            f_info <= 1'b0;
            done <= 1'b0;
            err <= 1'b0;
            err_code <= 5'd0;
            rd_req <= 1'b0;
            mode <= M_WORD;
            es <= 4'd0;
            rq_end <= 33'd0;
            rd_left <= 32'd0;
            rd_more <= 1'b0;
            o_valid <= 1'b0;
            s_data <= 8'd0;
            s_first <= 1'b0;
            s_last <= 1'b0;
            s_end <= 1'b0;
            s_dts <= 32'd0;
            s_cto <= 32'd0;
            v_timescale <= 32'd0;
            v_edit <= 32'd0;
            a_timescale <= 32'd0;
            a_edit <= 32'd0;
            a_sfi <= 4'd0;
            a_chan <= 2'd0;
            lsz <= 2'd3;
            lcnt <= 2'd0;
            nlen <= 32'd0;
            partial <= 1'b0;
            hold <= 8'd0;
            need <= 1'b0;
            first <= 1'b0;
            sc <= 3'd0;
            plen <= 12'd0;
            widx <= 12'd0;
            pidx <= 11'd0;
            hc <= 3'd0;
            cnt <= 8'd0;
            pps <= 1'b0;
            slen <= 16'd0;
            ek <= 4'd0;
            el <= 2'd0;
            sfi_hi <= 3'd0;
        end else begin
            if (o_valid && o_ready)
                o_valid <= 1'b0;

            case (st)
                ST_IDLE: begin
                    if (start) begin
                        st <= ST_F;
                        pc <= 9'd0;
                        page <= 2'd0;
                        ntrk <= 2'd0;
                        pv <= 2'd0;
                        fin <= 2'b11;
                        f_inmoov <= 1'b0;
                        f_intrak <= 1'b0;
                        f_havev <= 1'b0;
                        f_havea <= 1'b0;
                        f_sync <= 1'b0;
                        f_end <= 1'b0;
                        f_info <= 1'b0;
                        done <= 1'b0;
                        err <= 1'b0;
                        err_code <= 5'd0;
                        o_valid <= 1'b0;
                        plen <= 12'd0;
                        lsz <= 2'd3;
                    end
                end

                ST_F: st <= ST_D;

                ST_D: begin
                    ir <= rom_q;
                    st <= ST_X;
                end

                ST_X: begin
                    st <= ST_F;
                    pc <= pc + 9'd1;
                    case (op)
                        OP_LD:   acc <= ctx_q;
                        OP_ADD, OP_SUB: begin
                            acc <= add_s[31:0];
                            cf  <= add_s[32];
                        end
                        OP_LDI:  acc <= imm;
                        OP_ADDI: acc <= add_s[31:0];
                        OP_LDW:  acc <= w;
                        OP_AW:   w <= acc;
                        OP_LDFS: acc <= cfg_size;
                        OP_JMP:  pc <= dest;
                        OP_BR:   if (cond) pc <= dest;
                        OP_BRN:  if (!cond) pc <= dest;
                        OP_JSR: begin
                            ra <= pc + 9'd1;
                            pc <= dest;
                        end
                        OP_RET:  pc <= ra;
                        OP_JT:   pc <= dest + {4'd0, cls};
                        OP_CLS:  cls <= cls_w;
                        OP_BCLS: if (cls == arg[4:0]) pc <= dest;
                        OP_RD: begin
                            mode <= M_WORD;
                            vf   <= 1'b0;
                            pc   <= pc;
                            st   <= ST_Q0;
                        end
                        OP_EMIT: begin
                            mode <= cur_v ? M_VID : M_AUD;
                            pc   <= pc;
                            st   <= ST_Q0;
                        end
                        OP_RDX: begin
                            mode <= arg[0] ? M_ESDS : M_AVCC;
                            pc   <= pc;
                            st   <= ST_Q0;
                        end
                        OP_SETF, OP_CLRF: begin
                            case (arg[2:0])
                                3'd0: f_inmoov <= (op == OP_SETF);
                                3'd1: f_intrak <= (op == OP_SETF);
                                3'd2: f_havev  <= (op == OP_SETF);
                                3'd3: f_havea  <= (op == OP_SETF);
                                3'd4: f_sync   <= (op == OP_SETF);
                                3'd5: f_end    <= (op == OP_SETF);
                                3'd6: f_info   <= (op == OP_SETF);
                                default: fin[page[0]] <= (op == OP_SETF);
                            endcase
                        end
                        OP_SETP: page <= (arg[1:0] == 2'd3) ? ntrk : arg[1:0];
                        OP_INCN: ntrk <= ntrk + 2'd1;
                        OP_MARKV: pv[page[0]] <= 1'b1;
                        OP_OUT: begin
                            case (arg[1:0])
                                2'd0: s_dts <= acc;
                                2'd1: s_cto <= acc;
                                2'd2: if (cur_v) v_timescale <= acc; else a_timescale <= acc;
                                default: if (cur_v) v_edit <= acc; else a_edit <= acc;
                            endcase
                        end
                        OP_ERR: begin
                            err_code <= arg[4:0];
                            err <= 1'b1;
                            st  <= ST_IDLE;
                        end
                        OP_HALT: begin
                            done <= 1'b1;
                            st   <= ST_IDLE;
                        end
                        default: ;
                    endcase
                end

                // ---- a read: is it inside the file; ask; wait --------------
                ST_Q0: begin
                    rq_end <= {1'b0, acc} + {1'b0, rd_len};
                    st <= ST_Q1;
                end

                ST_Q1: begin
                    if (rq_end > {1'b0, cfg_size}) begin
                        err_code <= ERR_TRUNC;
                        err <= 1'b1;
                        st  <= ST_IDLE;
                    end else if (rd_len == 32'd0) begin
                        // Nothing to read: the engine finds nothing and
                        // says so (only an empty avcC or esds comes here).
                        rd_left <= 32'd0;
                        rd_more <= 1'b0;
                        st <= ST_RUN;
                    end else begin
                        rd_req <= 1'b1;
                        st <= ST_Q2;
                    end
                    es <= 4'd0;
                    hc <= 3'd0;
                    ek <= 4'd4;
                    widx <= 12'd0;
                    lcnt <= lsz;
                    nlen <= 32'd0;
                    partial <= 1'b0;
                    need <= 1'b1;
                    first <= 1'b1;
                end

                ST_Q2: begin
                    if (rd_err) begin
                        rd_req <= 1'b0;
                        err_code <= ERR_READ;
                        err <= 1'b1;
                        st  <= ST_IDLE;
                    end else if (rd_ack) begin
                        rd_req  <= 1'b0;
                        rd_left <= rd_len;
                        rd_more <= 1'b1;
                        if (mode == M_WORD)
                            w <= 32'd0;
                        st <= ST_RUN;
                    end
                end

                ST_RUN: begin
                    if (take) begin
                        rd_left <= rd_left - 32'd1;
                        rd_more <= !rd_one;
                    end
                    case (mode)
                        // ---- a field or a table entry -----------------------
                        M_WORD: begin
                            if (take) begin
                                w  <= {w[23:0], rd_data};
                                vf <= vf || (w[31:24] != 8'd0);
                                if (rd_one) begin
                                    acc <= rq_end[31:0];
                                    finish;
                                end
                            end
                        end

                        // ---- an audio sample --------------------------------
                        M_AUD: begin
                            if (take)
                                push(rd_data, rd_one);
                            else if (!rd_more && !o_valid)
                                finish;
                        end

                        // ---- a video sample ---------------------------------
                        M_VID: begin
                            case (es)
                                V_LEN: begin
                                    if (!rd_more) begin
                                        if (partial)
                                            fail(ERR_NAL);
                                        else
                                            es <= V_END;
                                    end else if (take) begin
                                        nlen    <= {nlen[23:0], rd_data};
                                        partial <= 1'b1;
                                        lcnt    <= lcnt - 2'd1;
                                        if (lcnt == 2'd0)
                                            es <= V_CHK;
                                    end
                                end
                                V_CHK: begin
                                    if (nlen == 32'd0 || nlen > rd_left)
                                        fail(ERR_NAL);
                                    else
                                        es <= V_HDR;
                                end
                                V_HDR: begin
                                    if (take) begin
                                        hold <= rd_data;
                                        nlen <= nlen - 32'd1;
                                        es   <= V_DEC;
                                    end
                                end
                                V_DEC: begin
                                    sc <= (first || is_set) ? 3'd4 : 3'd3;
                                    es <= V_SC;
                                    if (is_set)
                                        need <= 1'b0;
                                    if (hold[4:0] == 5'd5 && need) begin
                                        need <= 1'b0;
                                        if (plen != 12'd0) begin
                                            pidx <= 11'd0;
                                            es   <= V_PAR0;
                                        end
                                    end
                                end
                                V_PAR0: es <= V_PAR1;
                                V_PAR1: begin
                                    if (slot_free) begin
                                        push(pram_q, 1'b0);
                                        pidx <= pidx + 11'd1;
                                        if ({1'b0, pidx} + 12'd1 == plen) begin
                                            sc <= 3'd3;
                                            es <= V_SC;
                                        end else begin
                                            es <= V_PAR0;
                                        end
                                    end
                                end
                                V_SC: begin
                                    if (slot_free) begin
                                        push({7'd0, sc == 3'd1}, 1'b0);
                                        sc <= sc - 3'd1;
                                        if (sc == 3'd1)
                                            es <= V_HOLD;
                                    end
                                end
                                V_HOLD: begin
                                    if (slot_free) begin
                                        push(hold, !rd_more);
                                        partial <= 1'b0;
                                        lcnt    <= lsz;
                                        es      <= (nlen == 32'd0) ? V_LEN : V_BODY;
                                    end
                                end
                                V_BODY: begin
                                    if (take) begin
                                        push(rd_data, rd_one);
                                        nlen <= nlen - 32'd1;
                                        if (nlen == 32'd1)
                                            es <= V_LEN;
                                    end
                                end
                                default: begin // V_END
                                    if (!o_valid)
                                        finish;
                                end
                            endcase
                        end

                        // ---- the avcC ---------------------------------------
                        M_AVCC: begin
                            case (es)
                                C_HEAD: begin
                                    if (take) begin
                                        hc <= hc + 3'd1;
                                        if (hc == 3'd0 && rd_data != 8'd1)
                                            fail(ERR_AVCC);
                                        if (hc == 3'd4)
                                            lsz <= rd_data[1:0];
                                        if (hc == 3'd5) begin
                                            cnt <= {3'd0, rd_data[4:0]};
                                            pps <= 1'b0;
                                            es  <= C_NEXT;
                                        end
                                    end
                                end
                                C_NEXT: begin
                                    if (cnt != 8'd0) begin
                                        es <= C_L1;
                                    end else if (!pps) begin
                                        es <= C_NPPS;
                                    end else begin
                                        plen <= widx;
                                        es   <= C_TAIL;
                                    end
                                end
                                C_NPPS: begin
                                    if (take) begin
                                        cnt <= rd_data;
                                        pps <= 1'b1;
                                        es  <= C_NEXT;
                                    end
                                end
                                C_L1: begin
                                    if (take) begin
                                        slen[15:8] <= rd_data;
                                        es <= C_L2;
                                    end
                                end
                                C_L2: begin
                                    if (take) begin
                                        slen[7:0] <= rd_data;
                                        sc <= 3'd4;
                                        es <= C_SC;
                                    end
                                end
                                C_SC: begin
                                    if (slen == 16'd0 || pram_full) begin
                                        fail(ERR_AVCC);
                                    end else begin
                                        widx <= widx + 12'd1;
                                        sc   <= sc - 3'd1;
                                        if (sc == 3'd1)
                                            es <= C_COPY;
                                    end
                                end
                                C_COPY: begin
                                    if (take) begin
                                        if (pram_full) begin
                                            fail(ERR_AVCC);
                                        end else begin
                                            widx <= widx + 12'd1;
                                            slen <= slen - 16'd1;
                                            if (slen == 16'd1) begin
                                                cnt <= cnt - 8'd1;
                                                es  <= C_NEXT;
                                            end
                                        end
                                    end
                                end
                                default: ; // C_TAIL: whatever follows the sets
                            endcase
                            // The box ended: complete only if the sets did.
                            if (!rd_more) begin
                                if (es == C_TAIL)
                                    finish;
                                else if (es != C_NEXT && es != C_SC)
                                    fail(ERR_AVCC);
                            end
                        end

                        // ---- the esds ---------------------------------------
                        M_ESDS: begin
                            if (take) begin
                                case (es)
                                    G_HEAD, G_ESID, G_SKIP, G_DCD: begin
                                        ek <= ek - 4'd1;
                                        if (ek == 4'd1) begin
                                            es <= es + 4'd1;
                                            el <= 2'd0;
                                        end
                                    end
                                    G_TAG3: begin
                                        if (rd_data != 8'h03) fail(ERR_ESDS);
                                        es <= G_LEN3;
                                    end
                                    G_TAG4: begin
                                        if (rd_data != 8'h04) fail(ERR_ESDS);
                                        es <= G_LEN4;
                                    end
                                    G_TAG5: begin
                                        if (rd_data != 8'h05) fail(ERR_ESDS);
                                        es <= G_LEN5;
                                    end
                                    G_LEN3, G_LEN4, G_LEN5: begin
                                        el <= el + 2'd1;
                                        if (!rd_data[7]) begin
                                            es <= es + 4'd1;
                                            ek <= 4'd2;
                                        end else if (el == 2'd3) begin
                                            fail(ERR_ESDS);
                                        end
                                    end
                                    G_FLAGS: begin
                                        // streamDependenceFlag and OCRstreamFlag
                                        // each add two bytes; a URL is refused.
                                        ek <= (rd_data[7] && rd_data[5]) ? 4'd4 : 4'd2;
                                        es <= (rd_data[7] || rd_data[5]) ? G_SKIP : G_TAG4;
                                        el <= 2'd0;
                                        if (rd_data[6])
                                            fail(ERR_ESDS);
                                    end
                                    G_OTI: begin
                                        if (rd_data != 8'h40) fail(ERR_ESDS);
                                        ek <= 4'd12;
                                        es <= G_DCD;
                                    end
                                    G_ASC0: begin
                                        if (rd_data[7:3] != 5'd2) fail(ERR_ASC);
                                        sfi_hi <= rd_data[2:0];
                                        es <= G_ASC1;
                                    end
                                    G_ASC1: begin
                                        if (asc_sfi == 4'd15 || rd_data[2]
                                            || !(asc_chan == 4'd1 || asc_chan == 4'd2)) begin
                                            fail(ERR_ASC);
                                        end else begin
                                            a_sfi  <= asc_sfi;
                                            a_chan <= asc_chan[1:0];
                                        end
                                        es <= G_TAIL;
                                    end
                                    default: ; // G_TAIL
                                endcase
                            end else if (!rd_more) begin
                                if (es == G_TAIL)
                                    finish;
                                else
                                    fail(ERR_ESDS);
                            end
                        end

                        default: ;
                    endcase
                    if (rd_err) begin
                        err_code <= ERR_READ;
                        err <= 1'b1;
                        st  <= ST_IDLE;
                    end
                end

                // ---- the rest of a read nobody wants ----------------------
                ST_DRAIN: begin
                    if (take) begin
                        rd_left <= rd_left - 32'd1;
                        rd_more <= !rd_one;
                    end
                    if (!rd_more || rd_err) begin
                        err <= 1'b1;
                        st  <= ST_IDLE;
                    end
                end

                default: st <= ST_IDLE;
            endcase
        end
    end
endmodule
