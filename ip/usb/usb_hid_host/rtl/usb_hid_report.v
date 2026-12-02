// usb_hid_report — a HID report descriptor, read as it arrives, for the
// things a game controller's report has in it that a console wants: where
// the buttons are, where the sticks are, and where the directions are.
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
//   ID, the sign of Logical Minimum and the number of bits Logical Maximum
//   needs — and at every **Input** item it works out where each field of
//   that item is and keeps the first of each kind:
//
//     buttons   Input fields of one bit on the Button page (HID Usage
//               Tables §12). `btn_off` is the bit the first is at and
//               `btn_cnt` how many, up to sixteen. A second run of them
//               that starts where the first ended extends it, which is how
//               the specification's own joystick example declares four
//               buttons (HID 1.11 Appendix D.1).
//     axes      Usages `30h` to `35h` of the Generic Desktop page: X, Y,
//               Z, Rx, Ry and Rz (HUT §4.2), a slot each, in that order.
//               For each, `ax_hi` is the position of the top bit **of the
//               range**, `ax_nb` how many bits below it are worth reading,
//               up to eight, and `ax_sgn` whether Logical Minimum was
//               negative. "THE RANGE OF AN AXIS" below is what that means.
//     hat       Usage `39h` (HUT §4.3). `hat_off` is its low bit;
//               `hat_one` says Logical Minimum is 1 rather than 0,
//               `hat_four` says Logical Maximum is 3, four directions and
//               not eight (Appendix D.1 again), and `hat_wide` that the
//               field has a fourth bit to read.
//     D-pad     Usages `90h` to `93h`: up, down, right, left (HUT §4.7),
//               each a field of one bit, and `dp_pos` is where each is.
//
//   **A usage belongs to the field it was declared for by order**: the
//   n-th usage before an Input item names the n-th field of it (§6.2.2.8).
//   A usage arrives one of two ways and both are read. `Usage (X), Usage
//   (Y)` names one each. `Usage Minimum (X), Usage Maximum (Rz)` names
//   six, one for every code from the first to the last, and takes six
//   places in the order.
//
//   So `Usage (X), Usage (Y), Usage (Z), Usage (Rz), Report Size (8),
//   Report Count (4), Input` puts X in the first eight bits of that item
//   and Y in the next, and the multiplication that says where — a field
//   index by a field size — is one multiplier used eight times over nine
//   cycles, the last for the item's whole width. The product is
//   registered before it is added to anything: a six-by-eight multiply, a
//   fifteen-bit add and a compare in one cycle was the longest routed
//   path in the block when it was not. The multiply and the choice of
//   index in front of it are the longest now: 10.15 ns of the 16.667 on an
//   XC7A100T at grade 2, by this flow's estimate.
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
// THE RANGE OF AN AXIS
//   A stick's value is to come out as eight signed bits whatever the
//   descriptor made it, and the exact way is a division: the value less
//   Logical Minimum, over Logical Maximum less Logical Minimum. This does
//   not divide. It takes **the top eight bits of the range**, where the
//   range is as many bits as Logical Maximum needs — one more if Logical
//   Minimum is negative, for the sign — and never more than the field has.
//
//   That is exact for every range that is a whole number of bits, which is
//   what pads declare: 0 to 255, -127 to 127, 0 to 1023 in a ten-bit field
//   or in a sixteen-bit one, 0 to 65535, -32768 to 32767. For a range that
//   is not — 0 to 100, say — the value comes out scaled as if the range
//   ran to 127, so it never reaches the top. **Nothing here has seen a pad
//   that does that**, and nothing here has seen a pad.
//
//   The number of bits is counted off the item's bytes as they are, with
//   no sign extension, and that is deliberate: `25 FF`, a one-byte Logical
//   Maximum of 255, is by the letter of §6.2.2.7 the signed value -1, and
//   a descriptor that says it beside a Logical Minimum of 0 means 255.
//   Counted as bits it is eight either way.
//
// What it does not do
//   This is not a HID parser, and the list of what it leaves out is the
//   honest size of the gap: buttons wider than a bit, or declared one
//   Usage at a time out of order; array fields; a usage written in four
//   bytes with its page inside it; a field index past seven within one
//   Input item; a D-pad whose four fields are wider than a bit; a second
//   level of Push; a report that returns to an earlier Report ID; physical
//   units; anything on any other usage page — the simulation controls'
//   triggers, a second hat. Output and Feature items are stepped over,
//   which is right: they are not in an Input report.
//
//   A field that does not lie wholly inside the first `REPORT_BYTES` bytes
//   of the report is not kept, since the decoder has no more of the report
//   than that.
//
//   **Bytes must be at least sixteen clocks apart.** The ten cycles after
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
    // The six axes, X in slot 0 to Rz in slot 5.
    output wire [5:0]                          ax_valid,
    output wire [6*$clog2(REPORT_BYTES*8)-1:0] ax_hi,
    output wire [23:0]                         ax_nb,
    output wire [5:0]                          ax_sgn,
    // The four D-pad usages: up, down, right, left.
    output wire [3:0]                          dp_valid,
    output wire [4*$clog2(REPORT_BYTES*8)-1:0] dp_pos,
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
    localparam [3:0] L_USAGE_MIN  = 4'h1;
    localparam [3:0] L_USAGE_MAX  = 4'h2;

    // The eleven usages looked for, a slot each: the six axes, the hat
    // and the four D-pad usages (HUT §4.2, §4.3, §4.7).
    localparam integer NSLOT = 11;
    localparam [87:0] UCODES = {8'h93, 8'h92, 8'h91, 8'h90, 8'h39,
                                8'h35, 8'h34, 8'h33, 8'h32, 8'h31, 8'h30};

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
    // Which data byte is arriving, and how many bits the value needs,
    // counted off the bytes as they are.
    reg [1:0] bi;
    reg [5:0] vbits;
    // The item is whole and is acted on in the next cycle.
    reg       exec;

    // Globals.
    reg       pg_gd, pg_btn;
    reg [5:0] rsize;
    reg [7:0] rcount;
    reg       lmin_neg, lmin_one, lmax_three;
    reg [5:0] lbits;
    reg       has_rid;
    reg [7:0] rid;
    // And the one copy of them Push keeps.
    reg       sv_gd, sv_btn;
    reg [5:0] sv_rsize;
    reg [7:0] sv_rcount;
    reg       sv_neg, sv_one, sv_three;
    reg [5:0] sv_lbits;
    reg       sv_has_rid;
    reg [7:0] sv_rid;

    // Locals: how many usages this main item has been given, which of the
    // eleven were among them and the place of each. A place past 7 is not
    // kept. `umin` is a Usage Minimum waiting for its Maximum.
    reg [3:0]         un;
    reg [NSLOT-1:0]   u_seen;
    reg [NSLOT*3-1:0] u_idx;
    reg [7:0]         umin;
    reg               umin_ok;

    // The bit the next Input field starts at. One bit wider than a
    // position, and `NBITS` means "past what is kept".
    reg [PW:0] pos;

    // An Input item being placed: a product a cycle, and the slot it is
    // for the cycle after. `ph` counts 0 to 9.
    reg        ph_run;
    reg [3:0]  ph;
    reg [13:0] m_q;
    reg        in_const;

    reg          mapped_q, map_has_id_q;
    reg [7:0]    map_id_q;
    reg          btn_valid_q;
    reg [PW-1:0] btn_off_q;
    reg [4:0]    btn_cnt_q;
    reg          hat_valid_q, hat_one_q, hat_four_q, hat_wide_q;
    reg [PW-1:0] hat_off_q;

    assign mapped     = mapped_q;
    assign map_has_id = map_has_id_q;
    assign map_id     = map_id_q;
    assign btn_valid  = btn_valid_q;
    assign btn_off    = btn_off_q;
    assign btn_cnt    = btn_cnt_q;
    assign hat_valid  = hat_valid_q;
    assign hat_off    = hat_off_q;
    assign hat_one    = hat_one_q;
    assign hat_four   = hat_four_q;
    assign hat_wide   = hat_wide_q;

    // The one multiplier: a field size by a field index, or by the count
    // for the whole item.
    // Slots 0 to 6 — the axes and the hat — each get the multiplier for
    // a cycle, slot `ph` at phase `ph`, and are placed the cycle after.
    wire [3:0]  sl       = ph - 4'd1;
    wire [5:0]  ph3      = {2'b00, ph} + {1'b0, ph, 1'b0};
    wire [5:0]  sl3      = {2'b00, sl} + {1'b0, sl, 1'b0};
    wire [47:0] idx_pad  = {{(48-NSLOT*3){1'b0}}, u_idx};
    wire [15:0] seen_pad = {{(16-NSLOT){1'b0}}, u_seen};
    wire [47:0] idx_ph   = idx_pad >> ph3;
    wire [47:0] idx_sl   = idx_pad >> sl3;
    wire [2:0]  cur_idx  = idx_sl[2:0];
    wire        cur_seen = seen_pad[sl];
    wire [7:0]  m_b = (ph <= 4'd6) ? {5'd0, idx_ph[2:0]} : rcount;
    wire [13:0] m   = rsize * m_b;
    // Where the field the multiplier was asked about a cycle ago starts,
    // and where a hat there would have its top bit.
    wire [14:0] fld     = {{(14-PW){1'b0}}, pos} + {1'b0, m_q};
    wire [14:0] fld_hat = fld + ((rsize >= 6'd4) ? 15'd3 : 15'd2);

    // The range of an axis, in bits: what Logical Maximum needs, one more
    // for a sign, and no more than the field has.
    wire [6:0]  kbits   = {1'b0, lbits} + {6'd0, lmin_neg};
    wire [5:0]  keff    = (kbits == 7'd0 || kbits > {1'b0, rsize}) ? rsize
                                                                   : kbits[5:0];
    wire [3:0]  ax_nb_w = (keff > 6'd8) ? 4'd8 : keff[3:0];
    wire [14:0] ax_hi_w = fld + {9'd0, keff} - 15'd1;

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

    // ------------------------------------------------------------------
    // Usages into slots. `one_*` is what a single Usage item does and
    // `rng_*` what a Usage Maximum does to the range its Minimum opened.
    // ------------------------------------------------------------------
    wire               one_ok = ~hi_nz & ~un[3];
    wire               rng_ok = umin_ok & ~hi_nz & (v0 >= umin);
    wire [NSLOT-1:0]   one_new, rng_new;
    wire [NSLOT*3-1:0] idx_one, idx_rng;
    // How many places the range takes, and where the count goes to.
    wire [8:0] rng_len = {1'b0, v0} - {1'b0, umin} + 9'd1;
    wire [9:0] un_rng  = {6'd0, un} + {1'b0, rng_len};

    genvar g;
    generate
        for (g = 0; g < NSLOT; g = g + 1) begin : g_slot
            wire [7:0] code = UCODES[g*8 +: 8];
            // The place the range gives this code: the count so far, and
            // how far the code is from the range's first.
            wire [8:0] place = {5'd0, un} + {1'b0, code} - {1'b0, umin};
            assign one_new[g] = one_ok & (v0 == code) & ~u_seen[g];
            assign rng_new[g] = rng_ok & (code >= umin) & (code <= v0)
                              & ~u_seen[g] & (place < 9'd8);
            assign idx_one[g*3 +: 3] = one_new[g] ? un[2:0]
                                                  : u_idx[g*3 +: 3];
            assign idx_rng[g*3 +: 3] = rng_new[g] ? place[2:0]
                                                  : u_idx[g*3 +: 3];
        end
    endgenerate

    // ------------------------------------------------------------------
    // The axes and the D-pad usages, a set of registers a slot.
    // ------------------------------------------------------------------
    wire [15:0] axv_pad = {10'd0, ax_valid};
    // An axis is placed at phases 1 to 6, slot `sl`.
    wire ax_take = ph_run & (ph >= 4'd1) & (ph <= 4'd6)
                 & keep & pg_gd & cur_seen & ~axv_pad[sl]
                 & (rsize >= 6'd2) & ({5'd0, cur_idx} < rcount)
                 & (ax_hi_w < NBITS);
    wire [3:0] dp_take;

    generate
        for (g = 0; g < 6; g = g + 1) begin : g_axis
            reg          valid_q, sgn_q;
            reg [PW-1:0] hi_q;
            reg [3:0]    nb_q;
            assign ax_valid[g]       = valid_q;
            assign ax_hi[g*PW +: PW] = hi_q;
            assign ax_nb[g*4 +: 4]   = nb_q;
            assign ax_sgn[g]         = sgn_q;
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    valid_q <= 1'b0;
                    sgn_q   <= 1'b0;
                    hi_q    <= 0;
                    nb_q    <= 4'd0;
                end else if (start) begin
                    valid_q <= 1'b0;
                end else if (ax_take && sl == g) begin
                    valid_q <= 1'b1;
                    sgn_q   <= lmin_neg;
                    hi_q    <= ax_hi_w[PW-1:0];
                    nb_q    <= ax_nb_w;
                end
            end
        end
        for (g = 0; g < 4; g = g + 1) begin : g_dpad
            reg          valid_q;
            reg [PW-1:0] pos_q;
            // One-bit fields, so the place in the item is the offset.
            wire [PW+1:0] at = {1'b0, pos}
                             + {{(PW-1){1'b0}}, u_idx[(7+g)*3 +: 3]};
            assign dp_valid[g]        = valid_q;
            assign dp_pos[g*PW +: PW] = pos_q;
            assign dp_take[g] = ph_run & (ph == 4'd8) & keep & pg_gd
                              & u_seen[7+g] & ~valid_q & (rsize == 6'd1)
                              & ({5'd0, u_idx[(7+g)*3 +: 3]} < rcount)
                              & (at < NBITS);
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    valid_q <= 1'b0;
                    pos_q   <= 0;
                end else if (start) begin
                    valid_q <= 1'b0;
                end else if (dp_take[g]) begin
                    valid_q <= 1'b1;
                    pos_q   <= at[PW-1:0];
                end
            end
        end
    endgenerate

    // How many bits a byte needs: the place of its top one, from 1.
    function [3:0] top_bit;
        input [7:0] d;
        begin
            top_bit = d[7] ? 4'd8 : d[6] ? 4'd7 : d[5] ? 4'd6 : d[4] ? 4'd5
                    : d[3] ? 4'd4 : d[2] ? 4'd3 : d[1] ? 4'd2 : 4'd1;
        end
    endfunction

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            st <= ST_PREFIX; need <= 3'd0; skip <= 9'd0;
            tag <= 4'd0; typ <= 2'd0;
            v0 <= 8'd0; hi_nz <= 1'b0; msb <= 1'b0; first <= 1'b0;
            bi <= 2'd0; vbits <= 6'd0;
            exec <= 1'b0;
            pg_gd <= 1'b0; pg_btn <= 1'b0;
            rsize <= 6'd0; rcount <= 8'd0;
            lmin_neg <= 1'b0; lmin_one <= 1'b0; lmax_three <= 1'b0;
            lbits <= 6'd0;
            has_rid <= 1'b0; rid <= 8'd0;
            sv_gd <= 1'b0; sv_btn <= 1'b0;
            sv_rsize <= 6'd0; sv_rcount <= 8'd0;
            sv_neg <= 1'b0; sv_one <= 1'b0; sv_three <= 1'b0;
            sv_lbits <= 6'd0;
            sv_has_rid <= 1'b0; sv_rid <= 8'd0;
            un <= 4'd0;
            u_seen <= 0; u_idx <= 0;
            umin <= 8'd0; umin_ok <= 1'b0;
            pos <= 0;
            ph_run <= 1'b0; ph <= 4'd0; m_q <= 14'd0; in_const <= 1'b0;
            mapped_q <= 1'b0; map_has_id_q <= 1'b0; map_id_q <= 8'd0;
            btn_valid_q <= 1'b0; btn_off_q <= 0; btn_cnt_q <= 5'd0;
            hat_valid_q <= 1'b0; hat_one_q <= 1'b0; hat_four_q <= 1'b0;
            hat_wide_q <= 1'b0; hat_off_q <= 0;
        end else if (start) begin
            st <= ST_PREFIX; exec <= 1'b0; ph_run <= 1'b0;
            pg_gd <= 1'b0; pg_btn <= 1'b0;
            rsize <= 6'd0; rcount <= 8'd0;
            lmin_neg <= 1'b0; lmin_one <= 1'b0; lmax_three <= 1'b0;
            lbits <= 6'd0;
            has_rid <= 1'b0; rid <= 8'd0;
            un <= 4'd0;
            u_seen <= 0;
            umin_ok <= 1'b0;
            pos <= 0;
            mapped_q <= 1'b0; map_has_id_q <= 1'b0; map_id_q <= 8'd0;
            btn_valid_q <= 1'b0; btn_cnt_q <= 5'd0;
            hat_valid_q <= 1'b0;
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
                            bi    <= 2'd0;
                            vbits <= 6'd0;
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
                        bi    <= bi + 2'd1;
                        if (data != 8'd0)
                            vbits <= {1'b0, bi, 3'b000} + {2'd0, top_bit(data)};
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
                                lbits      <= vbits;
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
                                sv_lbits <= lbits;
                                sv_has_rid <= has_rid; sv_rid <= rid;
                            end
                            G_POP: begin
                                pg_gd <= sv_gd; pg_btn <= sv_btn;
                                rsize <= sv_rsize; rcount <= sv_rcount;
                                lmin_neg <= sv_neg; lmin_one <= sv_one;
                                lmax_three <= sv_three;
                                lbits <= sv_lbits;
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
                            u_seen <= u_seen | one_new;
                            u_idx  <= idx_one;
                            if (!un[3]) un <= un + 4'd1;
                        end else if (tag == L_USAGE_MIN) begin
                            umin    <= v0;
                            umin_ok <= ~hi_nz;
                        end else if (tag == L_USAGE_MAX) begin
                            // One usage for every code of the range, in
                            // order, and as many places taken.
                            u_seen  <= u_seen | rng_new;
                            u_idx   <= idx_rng;
                            umin_ok <= 1'b0;
                            if (rng_ok)
                                un <= (un_rng > 10'd8) ? 4'd8 : un_rng[3:0];
                        end
                    end
                    T_MAIN: begin
                        if (tag == M_INPUT) begin
                            // Bit 0 of an Input item's data is Constant
                            // (§6.2.2.5): padding, whatever page it is on.
                            in_const <= v0[0];
                            ph       <= 4'd0;
                            ph_run   <= 1'b1;
                        end else begin
                            // Output, Feature, Collection, End
                            // Collection: the locals are used up and no
                            // Input field was declared.
                            un      <= 4'd0;
                            u_seen  <= 0;
                            umin_ok <= 1'b0;
                        end
                    end
                    default: begin
                        // The reserved type.
                    end
                endcase
            end

            // ----------------------------------------------------------
            // An Input item, placed: the six axes and the hat a phase
            // each, then the buttons, the D-pad and the item's own width.
            // The axes' and the D-pad's own registers are above.
            // ----------------------------------------------------------
            if (ph_run) begin
                ph  <= ph + 4'd1;
                m_q <= m;
                if (ax_take || dp_take != 4'd0) begin
                    mapped_q     <= 1'b1;
                    map_has_id_q <= has_rid;
                    map_id_q     <= rid;
                end
                if (ph == 4'd7) begin
                    if (keep && pg_gd && cur_seen && !hat_valid_q
                            && rsize >= 6'd3 && {5'd0, cur_idx} < rcount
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
                if (ph == 4'd8) begin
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
                    // The whole item, whatever it was, is this many bits
                    // of the report.
                    pos     <= (fld >= NBITS) ? NBITS[PW:0] : fld[PW:0];
                    un      <= 4'd0;
                    u_seen  <= 0;
                    umin_ok <= 1'b0;
                    ph_run  <= 1'b0;
                end
            end
        end
    end
endmodule
