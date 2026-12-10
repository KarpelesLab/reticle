// mpeg2_mc — frame motion compensation for one macroblock: a reference
// picture read through an `sdram_burst` client port, half-sample
// interpolated, into a prediction buffer that a second call can average
// into.
//
// What it does
//   H.262 7.6.4 for frame-based prediction in a frame picture (Table
//   7-14's "Frame" rows), 4:2:0. Given the macroblock's place, the
//   luminance vector (`mvx`, `mvy`, half samples) and the slot of the
//   reference, it predicts the 16x16 luminance block and the two 8x8
//   chrominance blocks:
//     luminance  int_vec = vector DIV 2 (an arithmetic shift),
//                half_flag = vector's lowest bit;
//     chrominance  vector / 2 (7.6.3.7: truncated toward zero), then the
//                same split;
//   and each sample is the reference sample, or the "//" average of two
//   or four (7.6.4: half-integers rounded up, which is +1 >> 1 and
//   +2 >> 2 for these non-negative sums). With `avg` the result is
//   averaged with what the buffer holds, (a + b) // 2, which is 7.6.7.1's
//   combination of a forward and a backward prediction.
//
// How
//   A plane's prediction needs N + half_flag[1] rows (N = 16 or 8) of
//   N + half_flag[0] samples. Each row is the words from x0/2 to
//   (x0 + N - 1 + half_flag[0])/2, at most 9, fetched as one burst or
//   two where they cross a tile (`frame_addr`'s `run`). An issuer sends
//   every burst of all three planes back to back, each command from a
//   register (so a port's consumer sees no logic of this module's on
//   its inputs); a receiver, walking the same rows, collects each row's
//   words and registers the row when its last word arrives; the next
//   cycle forms it (with the row before, for a vertical half sample), and
//   the cycle after averages it (with `avg`) and writes it into the
//   buffer. Read data is not
//   flow-controlled, and needs none: nothing here ever waits on it.
//
//   Timing (XC7A100T, 10 December 2026): as first written the command
//   was formed combinationally from the issuer's state through
//   `frame_addr`, and the issuer's next word from the command's length
//   (four carry chains in one clock, 12.2 ns); the row was interpolated,
//   averaged and written in the clock its last word arrived (12.4 ns).
//   Now the command is registered, a row's last word is known without
//   its length (the next word after a burst that does not end the row is
//   the next tile's first), and the write is a clock after the row: the
//   same commands in the same order, each a clock later.
//
//   The buffer is read by the reconstruction a half row (eight samples)
//   at a time: `p_plane`, `p_row` and, for luminance, `p_half` (the
//   right eight). Combinational.
//
// What it does not do
//   Field prediction, 16x8 and dual prime, which `mpeg2_dec` refuses
//   before it gets here; any check that the vector stays inside the
//   reference, which H.262 7.6.3.8 makes the bitstream's obligation.
module mpeg2_mc #(
    parameter TW = 40,
    parameter TH = 23
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        start,
    input  wire        avg,
    input  wire [3:0]  slot,
    input  wire [6:0]  mbx,
    input  wire [6:0]  mby,
    input  wire [13:0] mvx,       // signed, half samples
    input  wire [13:0] mvy,
    output wire        busy,
    output wire        cmd_valid,
    input  wire        cmd_ready,
    output wire [23:0] cmd_addr,
    output wire [3:0]  cmd_len,
    input  wire        rd_valid,
    input  wire [15:0] rd_data,
    input  wire [1:0]  p_plane,
    input  wire [3:0]  p_row,
    input  wire        p_half,
    output wire [63:0] p_data
);
    // ------------------------------------------------------------------
    // The request, held for the whole macroblock
    // ------------------------------------------------------------------
    reg        q_avg;
    reg [3:0]  q_slot;
    reg [10:0] lx, ly;       // luminance top-left in the reference
    reg        lhx, lhy;
    reg [10:0] cx, cy;       // chrominance
    reg        chx, chy;

    wire signed [13:0] svx = mvx;
    wire signed [13:0] svy = mvy;
    // Chrominance: / 2 toward zero.
    wire signed [13:0] cvx = (svx + {13'd0, svx[13]}) >>> 1;
    wire signed [13:0] cvy = (svy + {13'd0, svy[13]}) >>> 1;
    wire signed [13:0] lix = svx >>> 1;
    wire signed [13:0] liy = svy >>> 1;
    wire signed [13:0] cix = cvx >>> 1;
    wire signed [13:0] ciy = cvy >>> 1;

    // ------------------------------------------------------------------
    // Per plane: where rows start, how many words, how many rows
    // ------------------------------------------------------------------
    // A row of N + hx samples from x0 is the words x0/2 to
    // (x0 + N - 1 + hx)/2: N/2 of them, one more when x0 is odd or hx is
    // set, since (x0 mod 2 + N - 1 + hx)/2 is N/2 - 1 or N/2.

    // The issuer.
    reg        i_act;
    reg [1:0]  i_p;
    reg [4:0]  i_r;
    reg [9:0]  i_w;          // next word to ask for
    reg [3:0]  i_left;       // words of this row not yet asked for, 1 to 9
    wire       i_lum  = (i_p == 2'd0);
    wire [10:0] i_y0  = i_lum ? ly : cy;
    wire       i_hy   = i_lum ? lhy : chy;
    wire [4:0] i_n    = i_lum ? 5'd16 : 5'd8;
    wire [4:0] i_rows = i_n + {4'd0, i_hy};
    wire [10:0] i_y   = i_y0 + {6'd0, i_r};
    wire [3:0] l_nw   = 4'd8 + {3'd0, lx[0] | lhx};
    wire [3:0] c_nw   = 4'd4 + {3'd0, cx[0] | chx};

    wire [23:0] fa_addr;
    wire [4:0]  fa_run_unused;
    frame_addr #(.TW(TW), .TH(TH)) u_fa (
        .frame({1'b0, q_slot}), .plane(i_p), .x({i_w, 1'b0}), .y(i_y),
        .addr(fa_addr), .run(fa_run_unused)
    );
    // Words to the end of the tile, as `frame_addr`'s `run`; the row ends
    // in this burst when no more than that are left. A burst that does
    // not end it ends at the tile's last word, at most eight words in.
    wire [4:0] i_run  = 5'd16 - {1'b0, i_w[3:0]};
    wire       i_end  = ({1'b0, i_left} <= i_run);
    wire [3:0] i_len  = i_end ? i_left : i_run[3:0];

    reg        cv_q;
    reg [23:0] ca_q;
    reg [3:0]  cl_q;
    wire       i_fire = i_act & (~cv_q | cmd_ready);
    assign cmd_valid = cv_q;
    assign cmd_addr  = ca_q;
    assign cmd_len   = cl_q;

    // The receiver.
    reg        r_act;
    reg [1:0]  r_p;
    reg [4:0]  r_r;
    reg [3:0]  r_k;          // words of this row so far
    reg [127:0] r_asm;       // words 0..7 of the row; the ninth is the one arriving
    wire       r_lum  = (r_p == 2'd0);
    wire [10:0] r_x0  = r_lum ? lx : cx;
    wire       r_hx   = r_lum ? lhx : chx;
    wire       r_hy   = r_lum ? lhy : chy;
    wire [4:0] r_n    = r_lum ? 5'd16 : 5'd8;
    wire [3:0] r_nw   = r_lum ? l_nw : c_nw;
    wire [4:0] r_rows = r_n + {4'd0, r_hy};
    wire       r_last = rd_valid & r_act & (r_k == r_nw - 4'd1);

    // A row received, formed the clock after, written the clock after that.
    reg         x_v;
    reg [135:0] x_row;       // its 17 samples, from x0
    reg         x_hx, x_hy, x_en;
    reg [1:0]   x_p;
    reg [3:0]   x_orow;
    reg         w_v;
    reg [1:0]   w_p;
    reg [3:0]   w_row;
    reg [127:0] outrow;

    assign busy = i_act | cv_q | r_act | x_v | w_v;

    // The completed row: the arriving word in place, then shifted so that
    // sample 0 is x0 (dropping the even sample before an odd x0).
    genvar j;
    wire [143:0] row_w;
    generate
        for (j = 0; j < 9; j = j + 1) begin : word
            if (j < 8) begin : held
                assign row_w[16*j +: 16] = (r_k == j) ? rd_data : r_asm[16*j +: 16];
            end else begin : last
                assign row_w[16*j +: 16] = rd_data;
            end
        end
    endgenerate
    wire [135:0] s = r_x0[0] ? row_w[143:8] : row_w[135:0];   // 17 samples

    // The row is registered as it is (`x_row`) and interpolated the clock
    // after, from registers alone. (As first written it was interpolated
    // in the clock its last word arrived, from the port's data through
    // the shift by x0's parity and three adders: 9.79 ns in `gpu2d`'s
    // build with 9 ns asked, and 10.20 ns once from the bridge's lane
    // select with 10.)
    reg  [135:0] prev;       // the row before, 17 samples
    wire [127:0] frow;       // 16 samples (8 for chrominance)
    generate
        for (j = 0; j < 16; j = j + 1) begin : lane
            wire [9:0] a0 = {2'd0, x_row[8*j +: 8]};
            wire [9:0] a1 = {2'd0, x_row[8*j+8 +: 8]};
            wire [9:0] b0 = {2'd0, prev[8*j +: 8]};
            wire [9:0] b1 = {2'd0, prev[8*j+8 +: 8]};
            wire [9:0] t  = (!x_hx && !x_hy) ? a0 :
                            ( x_hx && !x_hy) ? ((a0 + a1 + 10'd1) >> 1) :
                            (!x_hx &&  x_hy) ? ((b0 + a0 + 10'd1) >> 1) :
                                               ((b0 + b1 + a0 + a1 + 10'd2) >> 2);
            assign frow[8*j +: 8] = t[7:0];
        end
    endgenerate

    // ------------------------------------------------------------------
    // The prediction buffer
    // ------------------------------------------------------------------
    reg [127:0] pl  [0:15];
    reg [63:0]  pcb [0:7];
    reg [63:0]  pcr [0:7];

    // The row to write, and with `avg` the average with what is there.
    wire [3:0]   o_row  = r_hy ? (r_r[3:0] - 4'd1) : r_r[3:0];
    wire         o_en   = r_last & (~r_hy | (r_r != 5'd0));
    wire [127:0] o_old  = (w_p == 2'd0) ? pl[w_row] :
                          (w_p == 2'd1) ? {64'd0, pcb[w_row[2:0]]} : {64'd0, pcr[w_row[2:0]]};
    wire [127:0] o_new;
    generate
        for (j = 0; j < 16; j = j + 1) begin : avg_lane
            wire [8:0] u = ({1'b0, o_old[8*j +: 8]} + {1'b0, outrow[8*j +: 8]} + 9'd1) >> 1;
            assign o_new[8*j +: 8] = q_avg ? u[7:0] : outrow[8*j +: 8];
        end
    endgenerate
    always @(posedge clk) begin
        if (x_v & x_en) outrow <= frow;
        if (r_last) x_row <= s;
        if (w_v) begin
            if (w_p == 2'd0) pl[w_row] <= o_new;
            else if (w_p == 2'd1) pcb[w_row[2:0]] <= o_new[63:0];
            else pcr[w_row[2:0]] <= o_new[63:0];
        end
    end

    wire [127:0] lrow = pl[p_row];
    assign p_data = (p_plane == 2'd0) ? (p_half ? lrow[127:64] : lrow[63:0]) :
                    (p_plane == 2'd1) ? pcb[p_row[2:0]] : pcr[p_row[2:0]];

    // ------------------------------------------------------------------
    // Control
    // ------------------------------------------------------------------
    wire [10:0] lw0 = {mbx, 4'd0} + lix[10:0];
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            q_avg <= 1'b0;
            q_slot <= 4'd0;
            lx <= 11'd0; ly <= 11'd0; lhx <= 1'b0; lhy <= 1'b0;
            cx <= 11'd0; cy <= 11'd0; chx <= 1'b0; chy <= 1'b0;
            i_act <= 1'b0; i_p <= 2'd0; i_r <= 5'd0; i_w <= 10'd0; i_left <= 4'd0;
            cv_q <= 1'b0; ca_q <= 24'd0; cl_q <= 4'd0;
            r_act <= 1'b0; r_p <= 2'd0; r_r <= 5'd0; r_k <= 4'd0;
            r_asm <= 128'd0;
            prev <= 136'd0;
            x_v <= 1'b0; x_hx <= 1'b0; x_hy <= 1'b0; x_en <= 1'b0;
            x_p <= 2'd0; x_orow <= 4'd0;
            w_v <= 1'b0; w_p <= 2'd0; w_row <= 4'd0;
        end else begin
            if (start & ~busy) begin
                q_avg <= avg;
                // (lw0 is the first word of the luminance rows; its bit
                // 0, lx's, is lix's, the vector's bit 1.)
                q_slot <= slot;
                lx <= {mbx, 4'd0} + lix[10:0];
                ly <= {mby, 4'd0} + liy[10:0];
                lhx <= svx[0];
                lhy <= svy[0];
                cx <= {1'b0, mbx, 3'd0} + cix[10:0];
                cy <= {1'b0, mby, 3'd0} + ciy[10:0];
                chx <= cvx[0];
                chy <= cvy[0];
                i_act <= 1'b1;
                i_p <= 2'd0;
                i_r <= 5'd0;
                i_w <= lw0[10:1];
                i_left <= 4'd8 + {3'd0, svx[1] | svx[0]};
                r_act <= 1'b1;
                r_p <= 2'd0;
                r_r <= 5'd0;
                r_k <= 4'd0;
            end
            // The command register.
            if (cv_q & cmd_ready) cv_q <= 1'b0;
            // The issuer: a burst per command, rows in order, planes in order.
            if (i_fire) begin
                cv_q <= 1'b1;
                ca_q <= fa_addr;
                cl_q <= i_len - 4'd1;
                if (i_end) begin
                    if (i_r == i_rows - 5'd1) begin
                        i_r <= 5'd0;
                        if (i_p == 2'd2) begin
                            i_act <= 1'b0;
                        end else begin
                            i_p <= i_p + 2'd1;
                            i_w <= cx[10:1];
                            i_left <= c_nw;
                        end
                    end else begin
                        i_r <= i_r + 5'd1;
                        i_w <= i_lum ? lx[10:1] : cx[10:1];
                        i_left <= i_lum ? l_nw : c_nw;
                    end
                end else begin
                    i_w <= {i_w[9:4] + 6'd1, 4'd0};
                    i_left <= i_left - i_run[3:0];
                end
            end
            // The receiver.
            x_v <= r_last;
            if (r_last) begin
                x_hx <= r_hx;
                x_hy <= r_hy;
                x_en <= o_en;
                x_p <= r_p;
                x_orow <= o_row;
            end
            if (x_v) prev <= x_row;
            w_v <= x_v & x_en;
            if (x_v & x_en) begin
                w_p <= x_p;
                w_row <= x_orow;
            end
            if (rd_valid & r_act) begin
                if (r_last) begin
                    r_k <= 4'd0;
                    if (r_r == r_rows - 5'd1) begin
                        r_r <= 5'd0;
                        if (r_p == 2'd2) r_act <= 1'b0;
                        else r_p <= r_p + 2'd1;
                    end else begin
                        r_r <= r_r + 5'd1;
                    end
                end else begin
                    r_asm <= row_w[127:0];
                    r_k <= r_k + 4'd1;
                end
            end
        end
    end

    wire unused = &{1'b0, fa_run_unused};
endmodule
