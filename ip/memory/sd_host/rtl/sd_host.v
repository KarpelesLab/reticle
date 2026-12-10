// sd_host -- an SD memory card host on the four-bit SD bus: the card
// brought from power-up to the transfer state, then blocks read out as a
// byte stream and (with WRITE) written in from one, a start block and a
// count at a time. README.md has the design, the specification sections
// each step comes from, and what was and was not checked; this header has
// what the code needs.
//
// What it does
//   After reset (or `restart`) it runs the identification sequence of
//   the SD Physical Layer Simplified Specification section 4.2 at
//   INIT_HZ or below: at least 74 clocks, CMD0, CMD8, ACMD41 with HCS
//   until the card leaves busy, CMD2, CMD3; then at DS_HZ or below CMD7,
//   ACMD6 (four data lines), CMD16 for a standard-capacity card, and
//   with HIGH_SPEED a CMD6 switch to high speed and HS_HZ. `ready` rises
//   when it is done; `failed` with `err_code` if it could not be.
//
//   A request is `cmd_lba` and `cmd_count` (blocks of 512 bytes, at
//   least one) with `cmd_valid` until `cmd_ready`, and `cmd_write` says
//   its direction. A read gives the bytes on `rd_data` / `rd_valid` /
//   `rd_ready`, the last of the request with `rd_last`; a write takes
//   them on `wr_data` / `wr_valid` / `wr_ready`. Then `done` is high for
//   one cycle with `err_code` saying how it went. One block is CMD17 (a
//   write, CMD24); more is CMD18 (CMD25) closed by CMD12. The address is
//   the block number for a high-capacity card and the byte offset for a
//   standard-capacity one; the client always gives a block number.
//
//   Writing is present only when WRITE is 1; at WRITE 0 the write ports
//   are ignored, the DAT lines are driven never (sd_dat_oe stays 0), and
//   the module is the read-only host it has always been, state for state.
//
// Everything is checked and nothing waits for ever
//   CRC7 on every response that has one, the index a response echoes,
//   its end bit, the error bits of the card status, CRC16 on each of the
//   four data lines of every block, the end bit of a block. Every wait
//   has a count: 127 clocks for a response, READ_MS for the start of a
//   block, BUSY_MS for a card holding DAT0 low, ACMD41_MS for the card
//   to power up. A request that fails is followed by CMD12 and CMD13 to
//   find the card in the transfer state again; if it is not, `failed`.
//   The bytes of a block are given out as they arrive, so a block whose
//   CRC16 is wrong has been delivered by the time it is known: `done`
//   with `err_code` 9 is how the client learns, and it must not trust
//   the bytes of a request until `done` says zero.
//
// The clock
//   `sd_clk` is a register toggled by a divider of `clk`, so its period
//   is 2 * ceil(CLK_HZ / (2 * f)) cycles: never faster than asked, and
//   never faster than `clk` / 2. It is stopped low between requests, and
//   **held low while a byte waits for `rd_ready`**: that is the
//   back-pressure, and section 4.4 allows it. `sd_cmd_o` changes on the
//   cycle `sd_clk` falls. The inputs are registered every cycle and
//   taken SAMPLE_DS (SAMPLE_HS in high speed) cycles after the cycle
//   that raises `sd_clk`; README.md, "The sample point", has the
//   arithmetic and its limits.
//
// What it does not do
//   No erase, no SPI mode, no UHS (1.8 V) modes, no SDUC, no one-bit
//   data mode, no CID or CSD given out, no retry of a failed request, no
//   file system. With WRITE 0 it drives CLK and CMD only and the data
//   lines are inputs; with WRITE 1 it also drives DAT during a write
//   (through `sd_dat_o` / `sd_dat_oe`, a three-state buffer the design
//   supplies) and reads the card's CRC-status token and busy back on
//   `sd_dat_i`. **DAT3 must be pulled up**, since a card that sees it low
//   at CMD0 enters SPI mode.
module sd_host #(
    // The system clock, in hertz.
    parameter CLK_HZ     = 50000000,
    // Upper bounds on the card clock: identification, default speed and
    // high speed (sections 4.2.1 and 6.6).
    parameter INIT_HZ    = 400000,
    parameter DS_HZ      = 25000000,
    parameter HS_HZ      = 50000000,
    // 1 asks the card for high speed with CMD6 and uses HS_HZ if it
    // agrees; a card that does not stays at default speed.
    parameter HIGH_SPEED = 0,
    // 1 builds the write path (CMD24/CMD25). At 0 the write ports and the
    // DAT drivers do nothing and the read FSM is untouched.
    parameter WRITE      = 0,
    // The cycle an input is taken, counted from the cycle that raises
    // `sd_clk`; limited to one card clock period less one.
    parameter SAMPLE_DS  = 1,
    parameter SAMPLE_HS  = 0,
    // Clocks before CMD0, as a time; never fewer than 74 (section 6.4.1).
    parameter PWRUP_US   = 1000,
    // The limits: ACMD41 until ready (section 4.2.3), the start of a read
    // block (section 4.6.2.1), busy on DAT0.
    parameter ACMD41_MS  = 1000,
    parameter READ_MS    = 100,
    parameter BUSY_MS    = 500,
    // Bits of `cmd_count`.
    parameter CNT_W      = 16
) (
    input  wire             clk,
    input  wire             rst_n,

    // `restart` begins the identification again; looked at while `ready`
    // or `failed` only.
    input  wire             restart,
    output wire             ready,
    output wire             failed,
    // The card is high capacity (block addressed); high speed is in use.
    output reg              card_hc,
    output reg              card_hs,

    // A request. `cmd_write` is its direction, looked at only with WRITE:
    // 0 reads the blocks out, 1 writes them in.
    input  wire             cmd_valid,
    output wire             cmd_ready,
    input  wire [31:0]      cmd_lba,
    input  wire [CNT_W-1:0] cmd_count,
    input  wire             cmd_write,

    // The bytes of a read.
    output reg  [7:0]       rd_data,
    output reg              rd_valid,
    output reg              rd_last,
    input  wire             rd_ready,

    // The bytes of a write (WRITE only): 512 * cmd_count of them, taken
    // when `wr_valid` and `wr_ready` are both high. A byte held back
    // stops the card clock, as a read client's back-pressure does.
    input  wire [7:0]       wr_data,
    input  wire             wr_valid,
    output wire             wr_ready,

    // Its end, and the diagnostics: the code, the index of the command
    // it was raised on, and the 32 bits of the last response received
    // when it was (for code 7, the card status with the error in it).
    output reg              done,
    output reg  [3:0]       err_code,
    output reg  [5:0]       err_cmd,
    output reg  [31:0]      err_resp,

    // The card.
    output wire             sd_clk,
    output reg              sd_cmd_o,
    output reg              sd_cmd_oe,
    input  wire             sd_cmd_i,
    input  wire [3:0]       sd_dat_i,
    // DAT driven out for a write (WRITE only); `sd_dat_oe` is 0 otherwise
    // and the four lines stay inputs.
    output reg  [3:0]       sd_dat_o,
    output reg              sd_dat_oe
);
    // ---- the numbers ---------------------------------------------------
    function integer half_of;
        input integer hz;
        begin
            half_of = (CLK_HZ + 2 * hz - 1) / (2 * hz);
        end
    endfunction
    function integer least;
        input integer a;
        input integer b;
        begin
            least = (a < b) ? a : b;
        end
    endfunction
    function integer most;
        input integer a;
        input integer b;
        begin
            most = (a > b) ? a : b;
        end
    endfunction

    // Cycles of `clk` in half a card clock.
    localparam HALF_I = half_of(INIT_HZ);
    localparam HALF_D = half_of(DS_HZ);
    localparam HALF_H = (HIGH_SPEED != 0) ? half_of(HS_HZ) : HALF_D;
    localparam DW     = (HALF_I <= 2) ? 1 : $clog2(HALF_I);

    // The card clock each gives, in kilohertz, for the limits below.
    localparam KHZ_I = CLK_HZ / (2 * HALF_I) / 1000;
    localparam KHZ_D = CLK_HZ / (2 * HALF_D) / 1000;
    localparam KHZ_H = CLK_HZ / (2 * HALF_H) / 1000;

    // The limits, in card clocks.
    localparam L_PWR  = most(74, PWRUP_US * KHZ_I / 1000 + 1);
    localparam L_A41  = most(1, ACMD41_MS * KHZ_I);
    localparam L_RD_D = most(1, READ_MS * KHZ_D);
    localparam L_RD_H = most(1, READ_MS * KHZ_H);
    localparam L_BS_D = most(1, BUSY_MS * KHZ_D);
    localparam L_BS_H = most(1, BUSY_MS * KHZ_H);
    localparam L_MAX  = most(most(L_PWR, L_A41), most(most(L_RD_D, L_RD_H), most(L_BS_D, L_BS_H)));
    localparam TW     = $clog2(L_MAX + 1);

    // The sample points, and the delay line that reaches the later one.
    localparam SMP_D = least(SAMPLE_DS, 2 * HALF_D - 1);
    localparam SMP_H = least(SAMPLE_HS, 2 * HALF_H - 1);
    localparam SMPN  = most(SMP_D, SMP_H) + 1;

    // Clocks to wait for a response: N_CR is at most 64 (section 4.12.4).
    localparam [7:0] NCR_MAX = 8'd127;

    // Error codes; README.md has them in words.
    localparam [3:0] E_NONE   = 4'd0,
                     E_NORESP = 4'd1,
                     E_RCRC   = 4'd2,
                     E_RFMT   = 4'd3,
                     E_IFCOND = 4'd4,
                     E_A41    = 4'd5,
                     E_VOLT   = 4'd6,
                     E_STATUS = 4'd7,
                     E_DTMO   = 4'd8,
                     E_DCRC   = 4'd9,
                     E_DEND   = 4'd10,
                     E_BUSY   = 4'd11,
                     E_REQ    = 4'd12,
                     E_STATE  = 4'd13,
                     E_WSTAT  = 4'd14,   // a write's CRC-status token was not "010"
                     E_WTMO   = 4'd15;   // no CRC-status token within BUSY_MS

    // The card status bits that are errors (section 4.10.1): 31 to 19
    // and 16. Bit 25, a locked card, is among them on purpose.
    localparam [31:0] R1_ERRORS = 32'hFFF9_0000;

    // The sequencer.
    localparam [4:0] S_PWR   = 5'd0,
                     S_CMD0  = 5'd1,
                     S_CMD8  = 5'd2,
                     S_A55   = 5'd3,
                     S_A41   = 5'd4,
                     S_CMD2  = 5'd5,
                     S_CMD3  = 5'd6,
                     S_CMD7  = 5'd7,
                     S_B55   = 5'd8,
                     S_ACMD6 = 5'd9,
                     S_CMD16 = 5'd10,
                     S_CMD6  = 5'd11,
                     S_CMD13 = 5'd12,
                     S_READY = 5'd13,
                     S_RD    = 5'd14,
                     S_DATA  = 5'd15,
                     S_TAIL  = 5'd16,
                     S_STOP  = 5'd17,
                     S_FAIL  = 5'd18,
                     S_WR    = 5'd19,   // issue CMD24/CMD25
                     S_WDATA = 5'd20;   // send the block(s), then its end

    // The write transmit engine (WRITE only): the start bit, the nibbles,
    // the CRC16 of each line, the end bit, the card's CRC-status token and
    // the busy that follows.
    localparam [2:0] W_IDLE  = 3'd0,
                     W_START = 3'd1,
                     W_DATA  = 3'd2,
                     W_CRC   = 3'd3,
                     W_END   = 3'd4,
                     W_ENDE  = 3'd5,
                     W_STAT  = 3'd6,
                     W_BUSY  = 3'd7;

    // What a command is answered with.
    localparam [1:0] RT_NONE = 2'd0,   // nothing (CMD0)
                     RT_48   = 2'd1,   // 48 bits with index and CRC7
                     RT_R3   = 2'd2,   // 48 bits, neither (the OCR)
                     RT_R2   = 2'd3;   // 136 bits (the CID)

    // The command engine and the data engine.
    localparam [2:0] C_IDLE = 3'd0,
                     C_TX   = 3'd1,
                     C_TXE  = 3'd2,
                     C_WAIT = 3'd3,
                     C_RX   = 3'd4,
                     C_GAP  = 3'd5,
                     C_BUSY = 3'd6;
    localparam [2:0] D_IDLE = 3'd0,
                     D_WAIT = 3'd1,
                     D_DATA = 3'd2,
                     D_CRC  = 3'd3,
                     D_END  = 3'd4;

    // x^7 + x^3 + 1 and x^16 + x^12 + x^5 + 1, one bit (section 4.5).
    function [6:0] crc7_next;
        input [6:0] c;
        input       b;
        begin
            crc7_next = {c[5:0], 1'b0} ^ ((c[6] ^ b) ? 7'h09 : 7'h00);
        end
    endfunction
    function [15:0] crc16_next;
        input [15:0] c;
        input        b;
        begin
            crc16_next = {c[14:0], 1'b0} ^ ((c[15] ^ b) ? 16'h1021 : 16'h0000);
        end
    endfunction

    // ---- state ---------------------------------------------------------
    reg  [4:0]       st;
    reg              c_act;      // the state's command has been started
    reg              rdop;       // a read request is being served
    reg              wrop;       // ... or a write one
    reg              recov;      // ... and has failed: finding the card again
    reg              flush;      // CMD13 only to clear what CMD6 left
    reg              v2;         // the card answered CMD8
    reg              fast;       // past identification
    reg              fn_ok;      // the switch status said high speed
    reg  [15:0]      rca;
    reg  [31:0]      lba;
    reg  [CNT_W-1:0] left;       // blocks still to come
    reg              multi;

    reg  [2:0]       cs;
    reg  [39:0]      sh;
    reg  [6:0]       crc7;
    reg  [7:0]       bcnt;
    reg              c_done;
    reg  [3:0]       c_err;

    reg  [2:0]       ds;
    reg  [9:0]       nib;
    reg              lo;         // the next nibble is a byte's low one
    reg  [3:0]       nib_hi;
    reg  [15:0]      crc_a, crc_b, crc_c, crc_d;
    reg  [3:0]       d_err;

    // The write transmit engine's state (WRITE only).
    reg  [2:0]       ws;
    reg  [9:0]       wnib;       // nibbles left in the current phase
    reg              whalf;      // the next nibble is a byte's low one
    reg  [7:0]       wbyte;      // the byte being sent
    reg  [15:0]      wc_a, wc_b, wc_c, wc_d;   // the CRC16 of each line
    reg  [2:0]       wstat;      // the card's status token, three bits
    reg  [2:0]       wsc;        // where in the token we are
    reg  [3:0]       w_err;

    reg  [TW-1:0]    tmo;

    reg              sd_clk_q;
    reg  [DW-1:0]    div;
    reg  [SMPN-1:0]  rise_d;
    reg              cmd_q;
    reg  [3:0]       dat_q;

    assign sd_clk    = sd_clk_q;
    assign ready     = (st == S_READY);
    assign failed    = (st == S_FAIL);
    assign cmd_ready = (st == S_READY) && !restart;

    // A write stalls the card clock when it owes a byte it has not been
    // given, the mirror of a read client holding `rd_ready` low. It is
    // dead at WRITE 0, so the read clock is unchanged.
    wire          wfreeze = (WRITE != 0) && (ws == W_DATA) && !whalf && !wr_valid;
    // A byte is taken on the falling edge that launches its high nibble.
    assign        wr_ready = (WRITE != 0) && (ws == W_DATA) && !whalf && fall;

    // ---- the card clock --------------------------------------------------
    wire          run   = (st != S_READY) && (st != S_FAIL);
    wire          stall = (rd_valid && !rd_ready) || wfreeze;
    wire          tick  = (div == {DW{1'b0}});
    wire          fall  = tick && sd_clk_q && !wfreeze;
    wire          rise  = tick && !sd_clk_q && run && !stall;
    wire [31:0]   half  = card_hs ? HALF_H - 1 : fast ? HALF_D - 1 : HALF_I - 1;
    // The cycle the inputs registered at the sample point are in `cmd_q`
    // and `dat_q`.
    wire          smp   = card_hs ? rise_d[SMP_H] : rise_d[SMP_D];

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            sd_clk_q <= 1'b0;
            div      <= {DW{1'b0}};
            rise_d   <= {SMPN{1'b0}};
            cmd_q    <= 1'b1;
            dat_q    <= 4'hF;
        end else begin
            cmd_q <= sd_cmd_i;
            dat_q <= sd_dat_i;
            if (SMPN == 1)
                rise_d <= rise;
            else
                rise_d <= (rise_d << 1) | {{(SMPN-1){1'b0}}, rise};
            if (!tick)
                div <= div - 1'b1;
            else if (fall || rise) begin
                sd_clk_q <= rise;
                div      <= half[DW-1:0];
            end
        end
    end

    // ---- the command a state sends ---------------------------------------
    reg  [5:0]  c_idx;
    reg  [31:0] c_arg;
    reg  [1:0]  c_rt;
    reg         c_bsy;     // busy on DAT0 may follow (R1b)
    reg         c_dat;     // a data block follows
    reg         c_cmd;     // the state sends a command at all
    always @* begin
        c_idx = 6'd0;
        c_arg = 32'd0;
        c_rt  = RT_48;
        c_bsy = 1'b0;
        c_dat = 1'b0;
        c_cmd = 1'b1;
        case (st)
            S_CMD0:  c_rt = RT_NONE;
            // 2.7 to 3.6 V, and a pattern to have back.
            S_CMD8:  begin c_idx = 6'd8;  c_arg = 32'h0000_01AA; end
            S_A55,
            S_B55:   begin c_idx = 6'd55; c_arg = {rca, 16'd0}; end
            // HCS if the card knows of it, and 3.2 to 3.4 V.
            S_A41:   begin c_idx = 6'd41; c_arg = {1'b0, v2, 30'h0030_0000}; c_rt = RT_R3; end
            S_CMD2:  begin c_idx = 6'd2;  c_rt = RT_R2; end
            S_CMD3:  c_idx = 6'd3;
            S_CMD7:  begin c_idx = 6'd7;  c_arg = {rca, 16'd0}; c_bsy = 1'b1; end
            S_ACMD6: begin c_idx = 6'd6;  c_arg = 32'd2; end
            S_CMD16: begin c_idx = 6'd16; c_arg = 32'd512; end
            // Set, group 1 to function 1, every other group as it is.
            S_CMD6:  begin c_idx = 6'd6;  c_arg = 32'h80FF_FFF1; c_dat = 1'b1; end
            S_CMD13: begin c_idx = 6'd13; c_arg = {rca, 16'd0}; end
            S_RD:    begin
                c_idx = multi ? 6'd18 : 6'd17;
                c_arg = card_hc ? lba : {lba[22:0], 9'd0};
                c_dat = 1'b1;
            end
            // A write command: the data follows on DAT, host to card, so
            // the receive engine is not armed (c_dat stays 0).
            S_WR:    begin
                c_idx = multi ? 6'd25 : 6'd24;
                c_arg = card_hc ? lba : {lba[22:0], 9'd0};
            end
            S_STOP:  begin c_idx = 6'd12; c_bsy = 1'b1; end
            S_TAIL:  c_rt = RT_NONE;
            // No command of its own: the index is for `err_cmd`.
            S_DATA:  begin c_idx = !rdop ? 6'd6 : multi ? 6'd18 : 6'd17; c_cmd = 1'b0; end
            S_WDATA: begin c_idx = multi ? 6'd25 : 6'd24; c_cmd = 1'b0; end
            default: c_cmd = 1'b0;
        endcase
    end

    wire         r1_bad = |(sh[31:0] & R1_ERRORS);
    wire [TW-1:0] l_rd  = card_hs ? L_RD_H : L_RD_D;
    wire [TW-1:0] l_bs  = card_hs ? L_BS_H : L_BS_D;
    wire         d_busy = (ds != D_IDLE);
    wire         crc_ok = (crc_a == 16'd0) && (crc_b == 16'd0)
                          && (crc_c == 16'd0) && (crc_d == 16'd0);

    // An identification that cannot go on.
    task fail;
        input [3:0] code;
        begin
            err_code <= code;
            err_cmd  <= c_idx;
            err_resp <= sh[31:0];
            st       <= S_FAIL;
        end
    endtask
    // A request that cannot: stop the card, then see what state it is in.
    task recover;
        input [3:0] code;
        begin
            err_code <= code;
            err_cmd  <= c_idx;
            err_resp <= sh[31:0];
            recov    <= 1'b1;
            ds       <= D_IDLE;
            st       <= S_STOP;
        end
    endtask

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            st        <= S_PWR;
            c_act     <= 1'b0;
            rdop      <= 1'b0;
            wrop      <= 1'b0;
            recov     <= 1'b0;
            flush     <= 1'b0;
            v2        <= 1'b0;
            fast      <= 1'b0;
            fn_ok     <= 1'b0;
            rca       <= 16'd0;
            lba       <= 32'd0;
            left      <= {CNT_W{1'b0}};
            multi     <= 1'b0;
            card_hc   <= 1'b0;
            card_hs   <= 1'b0;
            cs        <= C_IDLE;
            sh        <= 40'd0;
            crc7      <= 7'd0;
            bcnt      <= 8'd0;
            c_done    <= 1'b0;
            c_err     <= E_NONE;
            ds        <= D_IDLE;
            nib       <= 10'd0;
            lo        <= 1'b0;
            nib_hi    <= 4'd0;
            crc_a     <= 16'd0;
            crc_b     <= 16'd0;
            crc_c     <= 16'd0;
            crc_d     <= 16'd0;
            d_err     <= E_NONE;
            ws        <= W_IDLE;
            wnib      <= 10'd0;
            whalf     <= 1'b0;
            wbyte     <= 8'd0;
            wc_a      <= 16'd0;
            wc_b      <= 16'd0;
            wc_c      <= 16'd0;
            wc_d      <= 16'd0;
            wstat     <= 3'd0;
            wsc       <= 3'd0;
            w_err     <= E_NONE;
            sd_dat_o  <= 4'hF;
            sd_dat_oe <= 1'b0;
            tmo       <= L_PWR;
            rd_data   <= 8'd0;
            rd_valid  <= 1'b0;
            rd_last   <= 1'b0;
            done      <= 1'b0;
            err_code  <= E_NONE;
            err_cmd   <= 6'd0;
            err_resp  <= 32'd0;
            sd_cmd_o  <= 1'b1;
            sd_cmd_oe <= 1'b0;
        end else begin
            done   <= 1'b0;
            c_done <= 1'b0;
            if (rd_valid && rd_ready)
                rd_valid <= 1'b0;
            if (smp && tmo != {TW{1'b0}})
                tmo <= tmo - 1'b1;

            // ---- the command engine ----------------------------------
            case (cs)
                // 40 bits of `sh`, the CRC7 of them, the end bit.
                C_TX: if (fall) begin
                    sd_cmd_oe <= 1'b1;
                    if (bcnt >= 8'd8) begin
                        sd_cmd_o <= sh[39];
                        sh       <= {sh[38:0], 1'b0};
                        crc7     <= crc7_next(crc7, sh[39]);
                    end else if (bcnt != 8'd0) begin
                        sd_cmd_o <= crc7[6];
                        crc7     <= {crc7[5:0], 1'b0};
                    end else begin
                        sd_cmd_o <= 1'b1;
                        cs       <= C_TXE;
                    end
                    bcnt <= bcnt - 8'd1;
                end

                // The end bit has had its clock: let go of the line. A
                // data block may start from here on, while the response
                // is still coming, so its engine starts now.
                C_TXE: if (fall) begin
                    sd_cmd_oe <= 1'b0;
                    bcnt      <= (c_rt == RT_NONE) ? 8'd7 : NCR_MAX;
                    cs        <= (c_rt == RT_NONE) ? C_GAP : C_WAIT;
                    if (c_dat) begin
                        ds    <= D_WAIT;
                        d_err <= E_NONE;
                        tmo   <= l_rd;
                    end
                end

                // The start bit of the response.
                C_WAIT: if (smp) begin
                    if (!cmd_q) begin
                        bcnt <= (c_rt == RT_R2) ? 8'd134 : 8'd46;
                        crc7 <= 7'd0;
                        sh   <= {sh[38:0], 1'b0};
                        cs   <= C_RX;
                    end else if (bcnt == 8'd0) begin
                        c_err <= E_NORESP;
                        bcnt  <= 8'd7;
                        cs    <= C_GAP;
                    end else begin
                        bcnt <= bcnt - 8'd1;
                    end
                end

                // The rest of it. `sh` stops at the fortieth bit, so it
                // ends holding the start bit, the direction bit, the
                // index and the 32 bits. The CRC7 register takes the
                // seven CRC bits too and must come out zero; the CRC of
                // the long response covers its 120 bits of content and
                // not its first eight (section 4.9.3).
                C_RX: if (smp) begin
                    if (bcnt >= 8'd8)
                        sh <= {sh[38:0], cmd_q};
                    if (c_rt == RT_R2 && bcnt == 8'd128)
                        crc7 <= 7'd0;
                    else if (bcnt != 8'd0)
                        crc7 <= crc7_next(crc7, cmd_q);
                    if (bcnt == 8'd0) begin
                        if (c_rt != RT_R3 && crc7 != 7'd0)
                            c_err <= E_RCRC;
                        else if (!cmd_q || (c_rt != RT_R2 && sh[38])
                                 || (c_rt == RT_48 && sh[37:32] != c_idx))
                            c_err <= E_RFMT;
                        bcnt <= 8'd7;
                        cs   <= C_GAP;
                    end else begin
                        bcnt <= bcnt - 8'd1;
                    end
                end

                // Eight clocks before anything else (N_RC, N_CC).
                C_GAP: if (fall) begin
                    if (bcnt != 8'd0) begin
                        bcnt <= bcnt - 8'd1;
                    end else if (c_bsy && c_err == E_NONE) begin
                        tmo <= l_bs;
                        cs  <= C_BUSY;
                    end else begin
                        c_done <= 1'b1;
                        cs     <= C_IDLE;
                    end
                end

                // The card holds DAT0 low while it is busy.
                C_BUSY: if (smp) begin
                    if (dat_q[0] || tmo == {TW{1'b0}}) begin
                        if (!dat_q[0])
                            c_err <= E_BUSY;
                        c_done <= 1'b1;
                        cs     <= C_IDLE;
                    end
                end

                default: ;
            endcase

            // ---- the data engine -------------------------------------
            case (ds)
                // The start bit, on all four lines; DAT0 is looked at.
                D_WAIT: if (smp) begin
                    if (!dat_q[0]) begin
                        nib   <= rdop ? 10'd1023 : 10'd127;
                        lo    <= 1'b0;
                        crc_a <= 16'd0;
                        crc_b <= 16'd0;
                        crc_c <= 16'd0;
                        crc_d <= 16'd0;
                        ds    <= D_DATA;
                    end else if (tmo == {TW{1'b0}}) begin
                        d_err <= E_DTMO;
                        ds    <= D_IDLE;
                    end
                end

                // 1024 nibbles, high one first, DAT3 the high bit; or the
                // 128 of the switch status, of which the one that holds
                // bits 379 to 376 says what group 1 became.
                D_DATA, D_CRC: if (smp) begin
                    crc_a <= crc16_next(crc_a, dat_q[0]);
                    crc_b <= crc16_next(crc_b, dat_q[1]);
                    crc_c <= crc16_next(crc_c, dat_q[2]);
                    crc_d <= crc16_next(crc_d, dat_q[3]);
                    if (ds == D_DATA) begin
                        lo <= !lo;
                        if (!lo)
                            nib_hi <= dat_q;
                        else if (rdop) begin
                            rd_data  <= {nib_hi, dat_q};
                            rd_valid <= 1'b1;
                            rd_last  <= (nib == 10'd0) && (left == {{(CNT_W-1){1'b0}}, 1'b1});
                        end
                        if (!rdop && nib == 10'd94)
                            fn_ok <= (dat_q == 4'h1);
                    end
                    if (nib != 10'd0) begin
                        nib <= nib - 10'd1;
                    end else if (ds == D_DATA) begin
                        nib <= 10'd15;
                        ds  <= D_CRC;
                    end else begin
                        ds <= D_END;
                    end
                end

                // Sixteen CRC bits a line have gone through the registers
                // after the data, so each must be zero; then the end bit.
                D_END: if (smp) begin
                    if (!crc_ok) begin
                        d_err <= E_DCRC;
                        ds    <= D_IDLE;
                    end else if (dat_q != 4'hF) begin
                        d_err <= E_DEND;
                        ds    <= D_IDLE;
                    end else if (!rdop || left == {{(CNT_W-1){1'b0}}, 1'b1}) begin
                        ds <= D_IDLE;
                    end else begin
                        left <= left - 1'b1;
                        tmo  <= l_rd;
                        ds   <= D_WAIT;
                    end
                end

                default: ;
            endcase

            // ---- the write transmit engine (WRITE only) --------------
            // Mirrors the command engine's timing: a nibble is launched on
            // the falling edge and the card samples it on the next rising
            // one. The CRC16 of each line is built from the nibbles as they
            // go, then sent after them, so it is the same generator the
            // read path checks with (section 4.5).
            if (WRITE != 0) begin
                case (ws)
                    // The start bit: all four lines low for one clock.
                    W_START: if (fall) begin
                        sd_dat_o  <= 4'h0;
                        sd_dat_oe <= 1'b1;
                        wc_a <= 16'd0;
                        wc_b <= 16'd0;
                        wc_c <= 16'd0;
                        wc_d <= 16'd0;
                        wnib <= 10'd1023;
                        whalf <= 1'b0;
                        ws   <= W_DATA;
                    end

                    // 1024 nibbles, a byte's high one first, DAT3 the high
                    // bit. A fresh byte is taken on each high nibble.
                    W_DATA: if (fall) begin
                        if (!whalf) begin
                            sd_dat_o <= wr_data[7:4];
                            wbyte    <= wr_data;
                            wc_a <= crc16_next(wc_a, wr_data[4]);
                            wc_b <= crc16_next(wc_b, wr_data[5]);
                            wc_c <= crc16_next(wc_c, wr_data[6]);
                            wc_d <= crc16_next(wc_d, wr_data[7]);
                            whalf <= 1'b1;
                        end else begin
                            sd_dat_o <= wbyte[3:0];
                            wc_a <= crc16_next(wc_a, wbyte[0]);
                            wc_b <= crc16_next(wc_b, wbyte[1]);
                            wc_c <= crc16_next(wc_c, wbyte[2]);
                            wc_d <= crc16_next(wc_d, wbyte[3]);
                            whalf <= 1'b0;
                        end
                        if (wnib != 10'd0)
                            wnib <= wnib - 10'd1;
                        else begin
                            wnib <= 10'd15;
                            ws   <= W_CRC;
                        end
                    end

                    // Sixteen CRC bits a line, most significant first.
                    W_CRC: if (fall) begin
                        sd_dat_o <= {wc_d[15], wc_c[15], wc_b[15], wc_a[15]};
                        wc_a <= {wc_a[14:0], 1'b0};
                        wc_b <= {wc_b[14:0], 1'b0};
                        wc_c <= {wc_c[14:0], 1'b0};
                        wc_d <= {wc_d[14:0], 1'b0};
                        if (wnib != 10'd0)
                            wnib <= wnib - 10'd1;
                        else
                            ws <= W_END;
                    end

                    // The end bit, then let go of the lines so the card can
                    // drive the CRC-status token (section 4.6.2.2).
                    W_END: if (fall) begin
                        sd_dat_o <= 4'hF;
                        ws       <= W_ENDE;
                    end
                    W_ENDE: if (fall) begin
                        sd_dat_oe <= 1'b0;
                        tmo       <= l_bs;
                        wsc       <= 3'd0;
                        ws        <= W_STAT;
                    end

                    // The token on DAT0: a start bit, three status bits
                    // ("010" is accepted), an end bit.
                    W_STAT: if (smp) begin
                        if (wsc == 3'd0) begin
                            if (!dat_q[0]) begin
                                wsc   <= 3'd1;
                                wstat <= 3'd0;
                            end else if (tmo == {TW{1'b0}}) begin
                                w_err <= E_WTMO;
                                ws    <= W_IDLE;
                            end
                        end else if (wsc != 3'd4) begin
                            wstat <= {wstat[1:0], dat_q[0]};
                            wsc   <= wsc + 3'd1;
                        end else if (wstat != 3'b010) begin
                            w_err <= E_WSTAT;
                            ws    <= W_IDLE;
                        end else begin
                            tmo <= l_bs;
                            ws  <= W_BUSY;
                        end
                    end

                    // The card holds DAT0 low while it programs the block.
                    W_BUSY: if (smp) begin
                        if (dat_q[0]) begin
                            if (left == {{(CNT_W-1){1'b0}}, 1'b1})
                                ws <= W_IDLE;
                            else begin
                                left      <= left - 1'b1;
                                sd_dat_oe <= 1'b1;
                                ws        <= W_START;
                            end
                        end else if (tmo == {TW{1'b0}}) begin
                            w_err <= E_BUSY;
                            ws    <= W_IDLE;
                        end
                    end

                    default: ;
                endcase
            end

            // ---- the sequencer ---------------------------------------
            if (c_cmd && !c_act) begin
                // Start this state's command; S_TAIL's is only the gap.
                c_act <= 1'b1;
                c_err <= E_NONE;
                sh    <= {2'b01, c_idx, c_arg};
                crc7  <= 7'd0;
                bcnt  <= (st == S_TAIL) ? 8'd7 : 8'd47;
                cs    <= (st == S_TAIL) ? C_GAP : C_TX;
            end else if (c_cmd && c_done) begin
                c_act <= 1'b0;
                case (st)
                    S_CMD0: st <= S_CMD8;

                    // No answer is a card from before version 2.00.
                    S_CMD8: begin
                        tmo <= L_A41;
                        st  <= S_A55;
                        if (c_err == E_NORESP)
                            v2 <= 1'b0;
                        else if (c_err != E_NONE)
                            fail(c_err);
                        else if (sh[11:0] != 12'h1AA)
                            fail(E_IFCOND);
                        else
                            v2 <= 1'b1;
                    end

                    // Its status is not looked at: after a CMD8 the card
                    // did not know, it says ILLEGAL_COMMAND here.
                    S_A55: begin
                        if (c_err != E_NONE)
                            fail(c_err);
                        else
                            st <= S_A41;
                    end

                    S_A41: begin
                        if (c_err != E_NONE)
                            fail(c_err);
                        else if (sh[31]) begin
                            card_hc <= sh[30] && v2;
                            if (sh[21:20] == 2'b00)
                                fail(E_VOLT);
                            else
                                st <= S_CMD2;
                        end else if (tmo == {TW{1'b0}})
                            fail(E_A41);
                        else
                            st <= S_A55;
                    end

                    S_CMD2: begin
                        if (c_err != E_NONE)
                            fail(c_err);
                        else
                            st <= S_CMD3;
                    end

                    // R6: the address, and bits 23, 22 and 19 of the
                    // status in 15 to 13.
                    S_CMD3: begin
                        if (c_err != E_NONE)
                            fail(c_err);
                        else if (sh[15:13] != 3'd0)
                            fail(E_STATUS);
                        else begin
                            rca  <= sh[31:16];
                            fast <= 1'b1;
                            st   <= S_CMD7;
                        end
                    end

                    S_CMD7, S_B55, S_ACMD6, S_CMD16: begin
                        if (c_err != E_NONE)
                            fail(c_err);
                        else if (r1_bad)
                            fail(E_STATUS);
                        else if (st == S_CMD7)
                            st <= S_B55;
                        else if (st == S_B55)
                            st <= S_ACMD6;
                        else if (st == S_ACMD6 && !card_hc)
                            st <= S_CMD16;
                        else
                            st <= (HIGH_SPEED != 0) ? S_CMD6 : S_READY;
                    end

                    // A card from before version 1.10 does not know CMD6
                    // and does not answer: default speed, and a CMD13 to
                    // take the ILLEGAL_COMMAND it left.
                    S_CMD6: begin
                        if (c_err == E_NORESP) begin
                            ds    <= D_IDLE;
                            flush <= 1'b1;
                            st    <= S_CMD13;
                        end else if (c_err != E_NONE) begin
                            ds <= D_IDLE;
                            fail(c_err);
                        end else if (r1_bad) begin
                            ds <= D_IDLE;
                            fail(E_STATUS);
                        end else
                            st <= S_DATA;
                    end

                    S_RD: begin
                        if (c_err != E_NONE)
                            recover(c_err);
                        else if (r1_bad)
                            recover(E_STATUS);
                        else
                            st <= S_DATA;
                    end

                    // CMD24/CMD25 answered: start sending the block(s).
                    S_WR: begin
                        if (c_err != E_NONE)
                            recover(c_err);
                        else if (r1_bad)
                            recover(E_STATUS);
                        else begin
                            ws        <= W_START;
                            w_err     <= E_NONE;
                            wsc       <= 3'd0;
                            sd_dat_oe <= 1'b1;
                            st        <= S_WDATA;
                        end
                    end

                    // Eight clocks after a block: the request is done, or
                    // the card has changed speed (section 4.3.10).
                    S_TAIL: begin
                        if (rdop) begin
                            rdop <= 1'b0;
                            done <= 1'b1;
                            st   <= S_READY;
                        end else begin
                            card_hs <= fn_ok;
                            st      <= S_CMD13;
                        end
                    end

                    // OUT_OF_RANGE here is not an error: a read that ends
                    // on the card's last block may raise it
                    // (section 4.3.3). A CMD12 that failed is sent once
                    // more, since a card that did not hear it is still
                    // sending.
                    S_STOP: begin
                        if (recov)
                            st <= S_CMD13;
                        else if (c_err != E_NONE)
                            recover(c_err);
                        else if (|(sh[30:0] & R1_ERRORS[30:0]))
                            recover(E_STATUS);
                        else begin
                            rdop <= 1'b0;
                            wrop <= 1'b0;
                            done <= 1'b1;
                            st   <= S_READY;
                        end
                    end

                    // Three uses. After a failed request: is the card
                    // there and in the transfer state (4)? After a CMD6
                    // nobody answered: nothing is looked at but that it
                    // answers. After a switch: the first command at the
                    // new timing.
                    S_CMD13: begin
                        flush <= 1'b0;
                        if (recov) begin
                            recov <= 1'b0;
                            rdop  <= 1'b0;
                            wrop  <= 1'b0;
                            done  <= 1'b1;
                            st    <= (c_err == E_NONE && sh[12:9] == 4'd4) ? S_READY : S_FAIL;
                        end else if (c_err != E_NONE)
                            fail(c_err);
                        else if (!flush && r1_bad)
                            fail(E_STATUS);
                        else if (sh[12:9] != 4'd4)
                            fail(E_STATE);
                        else
                            st <= S_READY;
                    end

                    default: ;
                endcase
            end

            case (st)
                // Clocks with CMD high before the first command.
                S_PWR: if (tmo == {TW{1'b0}})
                    st <= S_CMD0;

                // A block count of zero, or a block a standard-capacity
                // card's byte address cannot reach, is refused here.
                S_READY: begin
                    if (restart) begin
                        st       <= S_PWR;
                        tmo      <= L_PWR;
                        err_code <= E_NONE;
                    end else if (cmd_valid) begin
                        lba      <= cmd_lba;
                        left     <= cmd_count;
                        multi    <= (cmd_count != {{(CNT_W-1){1'b0}}, 1'b1});
                        err_cmd  <= 6'd0;
                        if (cmd_count == {CNT_W{1'b0}} || (!card_hc && cmd_lba[31:23] != 9'd0)) begin
                            err_code <= E_REQ;
                            done     <= 1'b1;
                        end else if ((WRITE != 0) && cmd_write) begin
                            err_code <= E_NONE;
                            wrop     <= 1'b1;
                            st       <= S_WR;
                        end else begin
                            err_code <= E_NONE;
                            rdop     <= 1'b1;
                            st       <= S_RD;
                        end
                    end
                end

                // The block, or the blocks, or the switch status.
                S_DATA: if (!d_busy) begin
                    if (d_err != E_NONE) begin
                        if (rdop)
                            recover(d_err);
                        else
                            fail(d_err);
                    end else
                        st <= (rdop && multi) ? S_STOP : S_TAIL;
                end

                // The written block(s) are on their way out; when the
                // transmit engine is idle the request is over. A multiple
                // block write is closed with CMD12, a single one is done.
                S_WDATA: if (ws == W_IDLE) begin
                    if (w_err != E_NONE)
                        recover(w_err);
                    else if (multi)
                        st <= S_STOP;
                    else begin
                        wrop <= 1'b0;
                        done <= 1'b1;
                        st   <= S_READY;
                    end
                end

                S_FAIL: if (restart) begin
                    st       <= S_PWR;
                    tmo      <= L_PWR;
                    err_code <= E_NONE;
                end

                default: ;
            endcase

            // A new identification starts from nothing.
            if (restart && (st == S_READY || st == S_FAIL)) begin
                rca     <= 16'd0;
                fast    <= 1'b0;
                card_hc <= 1'b0;
                card_hs <= 1'b0;
            end
        end
    end
endmodule
