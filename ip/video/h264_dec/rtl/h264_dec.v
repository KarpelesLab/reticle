// h264_dec — the H.264 decoder, joined: an Annex B byte stream in,
// decoded pictures in SDRAM and the order to show them in out.
//
// What it is
//   The four stages of `docs/h264-decoder.md` and the decoded picture
//   buffer manager, wired as that document's contract says:
//
//     bytes -> h264_parse -> h264_mvpred -> h264_dpb -+-> h264_recon -> port 0 (writes)
//                                                     |       ^ prediction
//                                                     +-> h264_inter <- port 1 (reads)
//
//   `h264_dpb` is last before the fork, so the reference list it holds
//   is the list of the slice whose tokens are passing. A token moves on
//   from it when both `h264_recon` and `h264_inter` take it. `h264_recon`
//   gets `out_tok_pic`, where a motion vector carries the frame slot its
//   reference index names; `h264_inter` gets the stream as it came, and
//   the same slots through `map_frames`.
//
// The memory
//   Two `sdram_burst` client ports, packed as that controller packs
//   them (port p is bits [p*W +: W]): port 0 is `h264_recon`'s, writes
//   only; port 1 is `h264_inter`'s, reads only. Both address frames
//   through `frame_addr`. A display is a third client of the controller
//   and no part of this.
//
//   Nothing here orders the two ports against each other, and the
//   controller does not either. What keeps a reference read behind the
//   write it depends on is `h264_dpb`: it takes no token of the next
//   picture until `h264_recon` has had the last beat of the current
//   picture's last burst accepted.
//
// The end of the stream
//   Pictures still waiting for output when the stream ends would wait
//   for ever. After the byte marked `in_last` has gone in, and once
//   neither `h264_parse` nor `h264_mvpred` has offered a token for
//   EOS_WAIT cycles, `h264_dpb` is told to flush. The parser holds at
//   most sixteen bytes behind its input, so it is quiet within a few
//   hundred cycles of its last byte unless it is waiting to hand over a
//   token, which stops the count; EOS_WAIT is that with room. A byte
//   after `in_last` starts a new stream and ends the flush.
//
// `status` is `h264_dpb`'s, sticky, with `h264_mvpred`'s `col_miss` in
// bit 7 and, in bit 5, a slice refused for a tool this build left out.
module h264_dec #(
    // The widest picture, in macroblocks: 80 is 1280 samples.
    parameter integer MAX_W_MBS = 80,
    // `frame_addr`'s luma tiles across and down — the picture's size in
    // 32-sample tiles, rounded up — handed to both of its users here, so
    // that what one writes the other reads: 40 x 23 is 1280 x 720, and
    // 23 x 40 is 720 x 1280. A frame is TH * ceil(TW/4) + 2 * ceil(TH/2) *
    // ceil(ceil(TW/2)/4) rows of each bank, and the part has 8192.
    parameter integer TW        = 40,
    parameter integer TH        = 23,
    // Frame slots, at most sixteen, and no more than the memory holds at
    // that size.
    parameter integer NSLOT     = 16,
    // What the VUI's max_num_reorder_frames would say; 16 is "not known".
    parameter [4:0]   REORDER   = 5'd16,
    // Quiet cycles after the last byte before what waits is output.
    parameter integer EOS_WAIT  = 4096,
    // The tools a build may leave out, each 1 (in) by default. A tool at
    // 0 is not built in any stage, and a slice that needs it is refused:
    // h264_parse sends `ERROR` 7 with the tools in its detail, and
    // `status[5]` rises (with `status[0]`, as for any `ERROR`). All six
    // at 0, with PPS_IDS 1, is the Constrained Baseline build. README.md,
    // "Builds without some tools".
    parameter integer EN_CABAC   = 1,   // CABAC (entropy_coding_mode_flag 1)
    parameter integer EN_B       = 1,   // B slices, direct prediction, implicit weights
    parameter integer EN_8X8     = 1,   // the 8x8 transform and Intra_8x8
    parameter integer EN_WP      = 1,   // explicit weighted prediction
    parameter integer EN_SCALING = 1,   // scaling matrices
    parameter integer EN_POC1    = 1,   // pic_order_cnt_type 1
    // Picture parameter set ids kept, a power of two from 1 to 256; a
    // slice naming a larger one is refused as for a tool left out.
    parameter integer PPS_IDS    = 256
) (
    input  wire        clk,
    input  wire        rst_n,

    // The Annex B byte stream.
    input  wire [7:0]  in_byte,
    input  wire        in_valid,
    input  wire        in_last,
    output wire        in_ready,

    // Two sdram_burst client ports: 0 writes, 1 reads.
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

    // Pictures in output order; see h264_dpb.
    output wire        disp_valid,
    input  wire        disp_ready,
    output wire [3:0]  disp_frame,
    output wire [31:0] disp_poc,
    input  wire        rel_valid,
    input  wire [3:0]  rel_frame,

    output wire [7:0]  status,

    // The active picture's size, as the parser last sent it: SPS_DIMS
    // (PicWidthInMbs, FrameHeightInMbs) and SPS_CROP ({left, right, top,
    // bottom}, six bits each, in crop units), both emitted when a slice
    // activates the SPS, so these are the picture being decoded's, not
    // merely the last SPS seen. Zero until the first.
    output reg  [11:0] pic_w_mbs,
    output reg  [11:0] pic_h_mbs,
    output reg  [23:0] pic_crop
);
    // -----------------------------------------------------------------
    // bytes -> tokens -> tokens with vectors
    // -----------------------------------------------------------------
    wire [31:0] p_tok, s_tok, m_tok, d_tok, d_tok_pic;
    wire        p_valid, p_ready, s_valid, s_ready, m_valid, m_ready, d_valid, d_ready;

    h264_parse #(.MAX_W_MBS(MAX_W_MBS), .EN_CABAC(EN_CABAC), .EN_B(EN_B), .EN_8X8(EN_8X8),
                 .EN_WP(EN_WP), .EN_SCALING(EN_SCALING), .EN_POC1(EN_POC1),
                 .PPS_IDS(PPS_IDS)) parse (
        .clk(clk), .rst_n(rst_n),
        .in_byte(in_byte), .in_valid(in_valid), .in_last(in_last), .in_ready(in_ready),
        .tok(p_tok), .tok_valid(p_valid), .tok_ready(p_ready)
    );

    // h264_dpb, behind h264_mvpred in the stream, tells it where direct
    // prediction's memory of each picture is: the slot of the picture
    // being decoded and of the slice's RefPicList1[0]; and for temporal
    // direct prediction the slice's lists, by slot, and its
    // DistScaleFactor on a read port of its own. h264_mvpred's
    // `col_miss` comes back into `status[7]`.
    wire [3:0]  frame_idx;
    wire        map_valid;
    wire [3:0]  col_frame;
    wire        col_short;
    wire [63:0] map_frames, map1_frames;
    wire [15:0] map_used, map1_used;
    wire [7:0]  dsf_addr;
    wire [12:0] dsf_data;
    wire        col_miss;

    // Two tokens of queue behind the parser: what it consumes each cycle
    // depends on whether its output slot is free, and that is a
    // flip-flop of this queue and not `h264_mvpred`'s state.
    always @(posedge clk) begin
        if (!rst_n) begin
            pic_w_mbs <= 12'd0;
            pic_h_mbs <= 12'd0;
            pic_crop  <= 24'd0;
        end else if (p_valid && p_ready) begin
            if (p_tok[31:24] == 8'h01) {pic_w_mbs, pic_h_mbs} <= p_tok[23:0];
            if (p_tok[31:24] == 8'h09) pic_crop <= p_tok[23:0];
        end
    end

    h264_tok_slice parse_out (
        .clk(clk), .rst_n(rst_n),
        .in_tok(p_tok), .in_valid(p_valid), .in_ready(p_ready),
        .out_tok(s_tok), .out_valid(s_valid), .out_ready(s_ready)
    );

    h264_mvpred #(.MAX_WIDTH_MBS(MAX_W_MBS), .EN_B(EN_B)) mvpred (
        .clk(clk), .rst_n(rst_n),
        .in_tok(s_tok), .in_valid(s_valid), .in_ready(s_ready),
        .out_tok(m_tok), .out_valid(m_valid), .out_ready(m_ready),
        .frame_idx(frame_idx), .map_valid(map_valid),
        .col_frame(col_frame), .col_short(col_short),
        .map_frames(map_frames), .map_used(map_used), .map1_frames(map1_frames),
        .dsf_addr(dsf_addr), .dsf_data(dsf_data), .col_miss(col_miss)
    );

    // -----------------------------------------------------------------
    // The end of the stream
    // -----------------------------------------------------------------
    localparam integer EW = $clog2(EOS_WAIT + 1);
    reg          eos;
    reg [EW-1:0] quiet;
    wire         flush = eos && (quiet == EOS_WAIT);

    always @(posedge clk) begin
        if (!rst_n) begin
            eos   <= 1'b0;
            quiet <= {EW{1'b0}};
        end else begin
            if (in_valid && in_ready) eos <= in_last;
            if (!eos || p_valid || s_valid || m_valid) quiet <= {EW{1'b0}};
            else if (quiet != EOS_WAIT)     quiet <= quiet + 1'b1;
        end
    end

    // -----------------------------------------------------------------
    // The decoded picture buffer, and the fork behind it
    // -----------------------------------------------------------------
    wire        pic_done;
    wire        map_ready;
    wire [7:0]  iw_addr;
    wire [12:0] iw_data;
    wire        r_ready, i_ready;

    h264_dpb #(.NSLOT(NSLOT), .EN_B(EN_B), .EN_POC1(EN_POC1)) dpb (
        .clk(clk), .rst_n(rst_n),
        .in_tok(m_tok), .in_valid(m_valid), .in_ready(m_ready),
        .out_tok(d_tok), .out_tok_pic(d_tok_pic), .out_valid(d_valid), .out_ready(d_ready),
        .frame_idx(frame_idx), .pic_done(pic_done),
        .map_frames(map_frames), .map_used(map_used),
        .map1_frames(map1_frames), .map1_used(map1_used), .map_valid(map_valid),
        .col_frame(col_frame), .col_short(col_short),
        .iw_addr(iw_addr), .iw_data(iw_data),
        .dsf_addr(dsf_addr), .dsf_data(dsf_data), .col_miss(col_miss),
        .reorder_max(REORDER), .flush(flush),
        .disp_valid(disp_valid), .disp_ready(disp_ready),
        .disp_frame(disp_frame), .disp_poc(disp_poc),
        .rel_valid(rel_valid), .rel_frame(rel_frame),
        .status(status)
    );

    // A token moves when both sides take it.
    assign d_ready = r_ready && i_ready;

    // -----------------------------------------------------------------
    // Reconstruction (port 0) and inter prediction (port 1)
    // -----------------------------------------------------------------
    wire [31:0] pred_data;
    wire        pred_valid, pred_ready;

    h264_recon #(.MAX_W_MBS(MAX_W_MBS), .TW(TW), .TH(TH), .EN_8X8(EN_8X8),
                 .EN_SCALING(EN_SCALING), .EN_B(EN_B), .EN_CABAC(EN_CABAC)) recon (
        .clk(clk), .rst_n(rst_n),
        .tok_valid(d_valid && i_ready), .tok_ready(r_ready), .tok(d_tok_pic),
        .pred_valid(pred_valid), .pred_ready(pred_ready), .pred_data(pred_data),
        .frame_idx(frame_idx), .pic_done(pic_done),
        .cmd_valid(cmd_valid[0]), .cmd_ready(cmd_ready[0]), .cmd_we(cmd_we[0]),
        .cmd_addr(cmd_addr[23:0]), .cmd_len(cmd_len[3:0]),
        .wr_valid(wr_valid[0]), .wr_ready(wr_ready[0]),
        .wr_data(wr_data[15:0]), .wr_be(wr_be[1:0]),
        .rd_valid(rd_valid[0]), .rd_data(rd_data[15:0]), .rd_last(rd_last[0])
    );

    h264_inter #(.TW(TW), .TH(TH), .EN_B(EN_B), .EN_WP(EN_WP)) inter (
        .clk(clk), .rst_n(rst_n),
        .tok(d_tok), .tok_valid(d_valid && r_ready), .tok_ready(i_ready),
        .map_frames(map_frames), .map1_frames(map1_frames),
        .map_valid(map_valid), .map_ready(map_ready),
        .iw_addr(iw_addr), .iw_data(iw_data),
        .cmd_valid(cmd_valid[1]), .cmd_ready(cmd_ready[1]), .cmd_we(cmd_we[1]),
        .cmd_addr(cmd_addr[47:24]), .cmd_len(cmd_len[7:4]),
        .wr_valid(wr_valid[1]), .wr_ready(wr_ready[1]),
        .wr_data(wr_data[31:16]), .wr_be(wr_be[3:2]),
        .rd_valid(rd_valid[1]), .rd_data(rd_data[31:16]), .rd_last(rd_last[1]),
        .pred_data(pred_data), .pred_valid(pred_valid), .pred_ready(pred_ready)
    );

    // `map_valid` is up from a slice's SLICE_QP on, which is where
    // h264_inter waits for it, so its `map_ready` has nothing to say here;
    // and a reference index that names no picture is the stream's error.
    wire unused = &{1'b0, map_ready, map1_used};
endmodule
