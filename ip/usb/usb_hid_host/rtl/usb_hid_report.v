// usb_hid_report — a HID report descriptor, read as it arrives, for the
// four things a game controller's report has in it that a console wants:
// where the buttons are, where X and Y are, and where the hat switch is.
//
// What it does
//   A report descriptor is a run of **items** (HID 1.11 §6.2.2). Each
//   short item is a prefix byte — two bits of size, two of type, four of
//   tag — and 0, 1, 2 or 4 bytes of data (§6.2.2.2). Main items declare
//   fields; global items set state that stays until it is changed; local
//   items set state that the next main item uses up (§6.2.2.7, §6.2.2.8).
//   A report is the Input fields in the order they were declared, packed
//   with no gaps, least significant bit first (§8.2, §8.4, §5.8), so the
//   position of a field is the sum of the sizes of the fields before it,
//   and finding one is counting.
//
//   This module counts. It keeps the handful of globals that say what a
//   field is and how wide — Usage Page, Report Size, Report Count, Report
//   ID, and as much of Logical Minimum and Maximum as tells a signed axis
//   from an unsigned one and a four-way hat from an eight-way one — and at
//   every **Input** item it works out where each field of that item is and
//   keeps the first of each kind:
//
//     buttons   Input fields of one bit on the Button page (HID Usage
//               Tables §12). `btn_off` is the bit the first is at and
//               `btn_cnt` how many, up to sixteen. A second run of them
//               that starts where the first ended extends it, which is how
//               the specification's own joystick example declares four
//               buttons (HID 1.11 Appendix D.1).
//     X, Y      Usage `30h` and `31h` of the Generic Desktop page (HUT
//               §4.2). What is kept is `x_hi`, the position of the field's
//               **top** bit, and whether Logical Minimum was negative —
//               because the decoder wants a direction, not a number, and
//               the top two bits of an axis are which quarter of its range
//               it is in.
//     hat       Usage `39h` (HUT §4.3). `hat_off` is its low bit;
//               `hat_one` says Logical Minimum is 1 rather than 0,
//               `hat_four` says Logical Maximum is 3, four directions and
//               not eight (Appendix D.1 again), and `hat_wide` that the
//               field has a fourth bit to read.
//
//   **A usage belongs to the field it was declared for by order**: the
//   n-th Usage before an Input item names the n-th field of it (§6.2.2.8).
//   So `Usage (X), Usage (Y), Usage (Z), Usage (Rz), Report Size (8),
//   Report Count (4), Input` puts X in the first eight bits of that item
//   and Y in the next, and the multiplication that says where — a field
//   index by a field size — is one multiplier used four times over five
//   cycles, the last for the item's whole width. The product is
//   registered before it is added to anything: a six-by-eight multiply, a
//   fifteen-bit add and a compare in one cycle was the longest routed
//   path in the block — 12.35 ns on an XC7A100T at grade 2 by this flow's
//   estimate, against 7.77 ns with the register — for a sum nothing is
//   waiting for.
//
//   **Report IDs.** A Report ID item starts a new report whose first byte
//   is the ID (§5.6, §6.2.2.7), so the count starts again at bit 8. The
//   first field kept decides which report the map is of: `map_has_id` and
//   `map_id` say, and fields of any other report are not kept.
//
//   **Push and Pop**, one level deep, because Appendix D.1 uses them and a
//   parser that could not read the specification's own example would be a
//   poor reading of the specification.
//
// What it does not do
//   This is not a HID parser, and the list of what it leaves out is the
//   honest size of the gap: usages given as a **range** on the Generic
//   Desktop page (Usage Minimum and Maximum for axes); the four D-pad
//   usages `90h` to `93h` (HUT §4.7); buttons wider than a bit, or
//   declared one Usage at a time out of order; array fields; a second
//   level of Push; a report that returns to an earlier Report ID; physical
//   units; anything on any other usage page — sticks beyond the first,
//   triggers, a second hat. Output and Feature items are stepped over,
//   which is right: they are not in an Input report.
//
//   A field that does not lie wholly inside the first `REPORT_BYTES` bytes
//   of the report is not kept, since the decoder has no more of the report
//   than that.
//
//   **Bytes must be at least eight clocks apart.** The six cycles after
//   an Input item are spent placing it, and nothing is queued. That is no
//   constraint on a descriptor read off a full-speed bus through a 60 MHz
//   transceiver, where a byte is forty clocks, and it is why this module
//   has no `ready`.
module usb_hid_report #(
    // How much of a report the decoder keeps, in bytes: 8, 16 or 32. A
    // power of two, so that `pos` below — which counts to the number of
    // bits and not one short of it — has no bit that nothing can set.
    parameter integer REPORT_BYTES = 8
) (
    input  wire       clk,
    input  wire       rst_n,

    // `start` forgets everything, for a new read of the descriptor. Then
    // one byte a `valid`, in order from the first.
    input  wire       start,
    input  wire       valid,
    input  wire [7:0] data,

    // Something was kept, and which report it is in.
    output wire       mapped,
    output wire       map_has_id,
    output wire [7:0] map_id,

    output wire                                btn_valid,
    output wire [$clog2(REPORT_BYTES*8)-1:0]   btn_off,
    output wire [4:0]                          btn_cnt,
    output wire                                x_valid,
    output wire [$clog2(REPORT_BYTES*8)-1:0]   x_hi,
    output wire                                x_signed,
    output wire                                y_valid,
    output wire [$clog2(REPORT_BYTES*8)-1:0]   y_hi,
    output wire                                y_signed,
    output wire                                hat_valid,
    output wire [$clog2(REPORT_BYTES*8)-1:0]   hat_off,
    output wire                                hat_one,
    output wire                                hat_four,
    output wire                                hat_wide
);
    localparam integer NBITS = REPORT_BYTES * 8;
    localparam integer PW    = $clog2(NBITS);

    // Item types and the tags this reads (HID 1.11 §6.2.2.4, §6.2.2.7,
    // §6.2.2.8): the prefix byte is tag, type, size from the top.
    localparam [1:0] T_MAIN   = 2'd0;
    localparam [1:0] T_GLOBAL = 2'd1;
    localparam [1:0] T_LOCAL  = 2'd2;

    localparam [3:0] M_INPUT      = 4'h8;
    localparam [3:0] G_USAGE_PAGE = 4'h0;
    localparam [3:0] G_LOG_MIN    = 4'h1;
    localparam [3:0] G_LOG_MAX    = 4'h2;
    localparam [3:0] G_SIZE       = 4'h7;
    localparam [3:0] G_REPORT_ID  = 4'h8;
    localparam [3:0] G_COUNT      = 4'h9;
    localparam [3:0] G_PUSH       = 4'hA;
    localparam [3:0] G_POP        = 4'hB;
    localparam [3:0] L_USAGE      = 4'h0;

    // Where the reader is in an item.
    localparam [1:0] ST_PREFIX = 2'd0;
    localparam [1:0] ST_DATA   = 2'd1;
    localparam [1:0] ST_LSIZE  = 2'd2;   // a long item's size byte
    localparam [1:0] ST_SKIP   = 2'd3;   // and the bytes it is skipped by

    reg [1:0] st;
    reg [2:0] need;
    reg [8:0] skip;
    reg [3:0] tag;
    reg [1:0] typ;
    // The item's data, as much of it as anything here needs: its first
    // byte, whether any later byte was non-zero, and its top bit, which is
    // the sign of a value the item sized for itself (§6.2.2.2).
    reg [7:0] v0;
    reg       hi_nz;
    reg       msb;
    reg       first;
    // The item is whole and is acted on in the next cycle.
    reg       exec;

    // Globals.
    reg       pg_gd, pg_btn;
    reg [5:0] rsize;
    reg [7:0] rcount;
    reg       lmin_neg, lmin_one, lmax_three;
    reg       has_rid;
    reg [7:0] rid;
    // And the one copy of them Push keeps.
    reg       sv_gd, sv_btn;
    reg [5:0] sv_rsize;
    reg [7:0] sv_rcount;
    reg       sv_neg, sv_one, sv_three;
    reg       sv_has_rid;
    reg [7:0] sv_rid;

    // Locals: how many Usage items this main item has had, and which of
    // them were X, Y and the hat. An index past 7 is not kept.
    reg [3:0] un;
    reg       x_seen, y_seen, hat_seen;
    reg [2:0] x_idx, y_idx, hat_idx;

    // The bit the next Input field starts at. One bit wider than a
    // position, and `NBITS` means "past what is kept".
    reg [PW:0] pos;

    // An Input item being placed: a product a cycle, and the kind of
    // field it is for the cycle after. `ph` counts 0 to 4.
    reg        ph_run;
    reg [2:0]  ph;
    reg [13:0] m_q;
    reg        in_const;

    reg          mapped_q, map_has_id_q;
    reg [7:0]    map_id_q;
    reg          btn_valid_q;
    reg [PW-1:0] btn_off_q;
    reg [4:0]    btn_cnt_q;
    reg          x_valid_q, x_signed_q;
    reg [PW-1:0] x_hi_q;
    reg          y_valid_q, y_signed_q;
    reg [PW-1:0] y_hi_q;
    reg          hat_valid_q, hat_one_q, hat_four_q, hat_wide_q;
    reg [PW-1:0] hat_off_q;

    assign mapped     = mapped_q;
    assign map_has_id = map_has_id_q;
    assign map_id     = map_id_q;
    assign btn_valid  = btn_valid_q;
    assign btn_off    = btn_off_q;
    assign btn_cnt    = btn_cnt_q;
    assign x_valid    = x_valid_q;
    assign x_hi       = x_hi_q;
    assign x_signed   = x_signed_q;
    assign y_valid    = y_valid_q;
    assign y_hi       = y_hi_q;
    assign y_signed   = y_signed_q;
    assign hat_valid  = hat_valid_q;
    assign hat_off    = hat_off_q;
    assign hat_one    = hat_one_q;
    assign hat_four   = hat_four_q;
    assign hat_wide   = hat_wide_q;

    // The one multiplier: a field size by a field index, or by the count
    // for the whole item.
    wire [7:0]  m_b = (ph == 3'd0) ? {5'd0, x_idx}
                    : (ph == 3'd1) ? {5'd0, y_idx}
                    : (ph == 3'd2) ? {5'd0, hat_idx}
                                   : rcount;
    wire [13:0] m   = rsize * m_b;
    // Where the field the multiplier was asked about a cycle ago starts,
    // and where an axis there would have its top bit and a hat its.
    wire [14:0] fld     = {{(14-PW){1'b0}}, pos} + {1'b0, m_q};
    wire [14:0] fld_hi  = fld + {9'd0, rsize} - 15'd1;
    wire [14:0] fld_hat = fld + ((rsize >= 6'd4) ? 15'd3 : 15'd2);

    // A field of the report the map is of — or of any, while there is no
    // map yet.
    wire same_id = (has_rid == map_has_id_q) & (!has_rid | (rid == map_id_q));
    wire keep    = !in_const & (!mapped_q | same_id);

    // How many one-bit fields at `pos` are inside what is kept, up to the
    // sixteen there are wires for.
    wire [PW:0] room    = NBITS[PW:0] - pos;
    wire [4:0]  cnt_a   = (rcount > 8'd16) ? 5'd16 : rcount[4:0];
    wire [4:0]  cnt_new = (room < {{(PW-4){1'b0}}, cnt_a}) ? room[4:0] : cnt_a;
    wire [5:0]  cnt_sum = {1'b0, btn_cnt_q} + {1'b0, cnt_new};

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            st <= ST_PREFIX; need <= 3'd0; skip <= 9'd0;
            tag <= 4'd0; typ <= 2'd0;
            v0 <= 8'd0; hi_nz <= 1'b0; msb <= 1'b0; first <= 1'b0;
            exec <= 1'b0;
            pg_gd <= 1'b0; pg_btn <= 1'b0;
            rsize <= 6'd0; rcount <= 8'd0;
            lmin_neg <= 1'b0; lmin_one <= 1'b0; lmax_three <= 1'b0;
            has_rid <= 1'b0; rid <= 8'd0;
            sv_gd <= 1'b0; sv_btn <= 1'b0;
            sv_rsize <= 6'd0; sv_rcount <= 8'd0;
            sv_neg <= 1'b0; sv_one <= 1'b0; sv_three <= 1'b0;
            sv_has_rid <= 1'b0; sv_rid <= 8'd0;
            un <= 4'd0;
            x_seen <= 1'b0; y_seen <= 1'b0; hat_seen <= 1'b0;
            x_idx <= 3'd0; y_idx <= 3'd0; hat_idx <= 3'd0;
            pos <= 0;
            ph_run <= 1'b0; ph <= 3'd0; m_q <= 14'd0; in_const <= 1'b0;
            mapped_q <= 1'b0; map_has_id_q <= 1'b0; map_id_q <= 8'd0;
            btn_valid_q <= 1'b0; btn_off_q <= 0; btn_cnt_q <= 5'd0;
            x_valid_q <= 1'b0; x_signed_q <= 1'b0; x_hi_q <= 0;
            y_valid_q <= 1'b0; y_signed_q <= 1'b0; y_hi_q <= 0;
            hat_valid_q <= 1'b0; hat_one_q <= 1'b0; hat_four_q <= 1'b0;
            hat_wide_q <= 1'b0; hat_off_q <= 0;
        end else if (start) begin
            st <= ST_PREFIX; exec <= 1'b0; ph_run <= 1'b0;
            pg_gd <= 1'b0; pg_btn <= 1'b0;
            rsize <= 6'd0; rcount <= 8'd0;
            lmin_neg <= 1'b0; lmin_one <= 1'b0; lmax_three <= 1'b0;
            has_rid <= 1'b0; rid <= 8'd0;
            un <= 4'd0;
            x_seen <= 1'b0; y_seen <= 1'b0; hat_seen <= 1'b0;
            pos <= 0;
            mapped_q <= 1'b0; map_has_id_q <= 1'b0; map_id_q <= 8'd0;
            btn_valid_q <= 1'b0; btn_cnt_q <= 5'd0;
            x_valid_q <= 1'b0; y_valid_q <= 1'b0; hat_valid_q <= 1'b0;
        end else begin
            // ----------------------------------------------------------
            // Bytes into items.
            // ----------------------------------------------------------
            if (valid) begin
                case (st)
                    ST_PREFIX: begin
                        if (data == 8'hFE) begin
                            // A long item (§6.2.2.3). None is defined;
                            // one that turned up is stepped over whole.
                            st <= ST_LSIZE;
                        end else begin
                            tag   <= data[7:4];
                            typ   <= data[3:2];
                            v0    <= 8'd0;
                            hi_nz <= 1'b0;
                            msb   <= 1'b0;
                            first <= 1'b1;
                            if (data[1:0] == 2'd0) begin
                                exec <= 1'b1;
                            end else begin
                                // A size of 3 is four bytes (§6.2.2.2).
                                need <= (data[1:0] == 2'd3) ? 3'd4
                                                            : {1'b0, data[1:0]};
                                st   <= ST_DATA;
                            end
                        end
                    end
                    ST_DATA: begin
                        if (first) v0 <= data;
                        else if (data != 8'd0) hi_nz <= 1'b1;
                        msb   <= data[7];
                        first <= 1'b0;
                        if (need == 3'd1) begin
                            exec <= 1'b1;
                            st   <= ST_PREFIX;
                        end else begin
                            need <= need - 3'd1;
                        end
                    end
                    ST_LSIZE: begin
                        // The size byte, then the long item's tag, then
                        // that many bytes.
                        skip <= {1'b0, data} + 9'd1;
                        st   <= ST_SKIP;
                    end
                    default: begin
                        if (skip == 9'd1) st <= ST_PREFIX;
                        skip <= skip - 9'd1;
                    end
                endcase
            end

            // ----------------------------------------------------------
            // An item, acted on.
            // ----------------------------------------------------------
            if (exec) begin
                exec <= 1'b0;
                case (typ)
                    T_GLOBAL: begin
                        case (tag)
                            G_USAGE_PAGE: begin
                                pg_gd  <= (v0 == 8'h01) & ~hi_nz;
                                pg_btn <= (v0 == 8'h09) & ~hi_nz;
                            end
                            G_LOG_MIN: begin
                                lmin_neg <= msb;
                                lmin_one <= (v0 == 8'h01) & ~hi_nz;
                            end
                            G_LOG_MAX: begin
                                lmax_three <= (v0 == 8'h03) & ~hi_nz;
                            end
                            G_SIZE: begin
                                rsize <= (hi_nz || v0[7:6] != 2'd0) ? 6'd63
                                                                    : v0[5:0];
                            end
                            G_REPORT_ID: begin
                                // A new report, and its first byte is
                                // this number.
                                has_rid <= 1'b1;
                                rid     <= v0;
                                pos     <= 8;
                            end
                            G_COUNT: begin
                                rcount <= hi_nz ? 8'd255 : v0;
                            end
                            G_PUSH: begin
                                sv_gd <= pg_gd; sv_btn <= pg_btn;
                                sv_rsize <= rsize; sv_rcount <= rcount;
                                sv_neg <= lmin_neg; sv_one <= lmin_one;
                                sv_three <= lmax_three;
                                sv_has_rid <= has_rid; sv_rid <= rid;
                            end
                            G_POP: begin
                                pg_gd <= sv_gd; pg_btn <= sv_btn;
                                rsize <= sv_rsize; rcount <= sv_rcount;
                                lmin_neg <= sv_neg; lmin_one <= sv_one;
                                lmax_three <= sv_three;
                                has_rid <= sv_has_rid; rid <= sv_rid;
                            end
                            default: begin
                                // Physical extent, unit, exponent: not
                                // what a direction is read from.
                            end
                        endcase
                    end
                    T_LOCAL: begin
                        if (tag == L_USAGE) begin
                            if (!hi_nz && !un[3]) begin
                                if (v0 == 8'h30 && !x_seen) begin
                                    x_seen <= 1'b1;
                                    x_idx  <= un[2:0];
                                end
                                if (v0 == 8'h31 && !y_seen) begin
                                    y_seen <= 1'b1;
                                    y_idx  <= un[2:0];
                                end
                                if (v0 == 8'h39 && !hat_seen) begin
                                    hat_seen <= 1'b1;
                                    hat_idx  <= un[2:0];
                                end
                            end
                            if (!un[3]) un <= un + 4'd1;
                        end
                    end
                    T_MAIN: begin
                        if (tag == M_INPUT) begin
                            // Bit 0 of an Input item's data is Constant
                            // (§6.2.2.5): padding, whatever page it is on.
                            in_const <= v0[0];
                            ph       <= 3'd0;
                            ph_run   <= 1'b1;
                        end else begin
                            // Output, Feature, Collection, End
                            // Collection: the locals are used up and no
                            // Input field was declared.
                            un       <= 4'd0;
                            x_seen   <= 1'b0;
                            y_seen   <= 1'b0;
                            hat_seen <= 1'b0;
                        end
                    end
                    default: begin
                        // The reserved type.
                    end
                endcase
            end

            // ----------------------------------------------------------
            // An Input item, placed: X, Y, the hat, then the buttons and
            // the item's own width.
            // ----------------------------------------------------------
            if (ph_run) begin
                ph  <= ph + 3'd1;
                m_q <= m;
                case (ph)
                    3'd0: begin
                        // The first product is on its way.
                    end
                    3'd1: begin
                        if (keep && pg_gd && x_seen && !x_valid_q
                                && rsize >= 6'd2 && {5'd0, x_idx} < rcount
                                && fld_hi < NBITS) begin
                            x_valid_q    <= 1'b1;
                            x_hi_q       <= fld_hi[PW-1:0];
                            x_signed_q   <= lmin_neg;
                            mapped_q     <= 1'b1;
                            map_has_id_q <= has_rid;
                            map_id_q     <= rid;
                        end
                    end
                    3'd2: begin
                        if (keep && pg_gd && y_seen && !y_valid_q
                                && rsize >= 6'd2 && {5'd0, y_idx} < rcount
                                && fld_hi < NBITS) begin
                            y_valid_q    <= 1'b1;
                            y_hi_q       <= fld_hi[PW-1:0];
                            y_signed_q   <= lmin_neg;
                            mapped_q     <= 1'b1;
                            map_has_id_q <= has_rid;
                            map_id_q     <= rid;
                        end
                    end
                    3'd3: begin
                        if (keep && pg_gd && hat_seen && !hat_valid_q
                                && rsize >= 6'd3 && {5'd0, hat_idx} < rcount
                                && fld_hat < NBITS) begin
                            hat_valid_q  <= 1'b1;
                            hat_off_q    <= fld[PW-1:0];
                            hat_one_q    <= lmin_one;
                            hat_four_q   <= lmax_three;
                            hat_wide_q   <= (rsize >= 6'd4);
                            mapped_q     <= 1'b1;
                            map_has_id_q <= has_rid;
                            map_id_q     <= rid;
                        end
                    end
                    default: begin
                        if (keep && pg_btn && rsize == 6'd1
                                && cnt_new != 5'd0) begin
                            if (!btn_valid_q) begin
                                btn_valid_q  <= 1'b1;
                                btn_off_q    <= pos[PW-1:0];
                                btn_cnt_q    <= cnt_new;
                                mapped_q     <= 1'b1;
                                map_has_id_q <= has_rid;
                                map_id_q     <= rid;
                            end else if (pos == {1'b0, btn_off_q}
                                                + {{(PW-4){1'b0}}, btn_cnt_q}) begin
                                btn_cnt_q <= cnt_sum[5] ? 5'd16
                                           : (cnt_sum[4:0] > 5'd16) ? 5'd16
                                                                    : cnt_sum[4:0];
                            end
                        end
                        // The whole item, whatever it was, is this many
                        // bits of the report.
                        pos      <= (fld >= NBITS) ? NBITS[PW:0] : fld[PW:0];
                        un       <= 4'd0;
                        x_seen   <= 1'b0;
                        y_seen   <= 1'b0;
                        hat_seen <= 1'b0;
                        ph_run   <= 1'b0;
                    end
                endcase
            end
        end
    end
endmodule
