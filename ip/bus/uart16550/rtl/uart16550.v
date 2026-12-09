// uart16550 — a UART with the register interface of the NS16550A, which is
// what a device tree's `ns16550a` names and what the 8250 driver of Linux
// and OpenSBI's uart8250 drive.
//
// Written from this author's knowledge of the PC16550D data sheet's
// register descriptions (National Semiconductor, now Texas Instruments),
// not re-read against it: README.md says why, and which
// statements are the data sheet's and which are this block's own.
//
// Registers (index r at byte offset r << REG_SHIFT)
//
//   r  DLAB=0 read  DLAB=0 write  DLAB=1      reset
//   0  RBR          THR           DLL         DLL: DIV_RESET[7:0]
//   1  IER          IER           DLM         IER 0x00, DLM: DIV_RESET[15:8]
//   2  IIR          FCR           (IIR/FCR)   IIR 0x01
//   3  LCR                                    0x00
//   4  MCR                                    0x00
//   5  LSR          (ignored)                 0x60
//   6  MSR          (ignored)                 0x00 with the modem pins inactive
//   7  SCR                                    0x00
//
// The bus
//   The 64-bit request/ready slave of `riscv_clint`: the master holds
//   `req`, `we`, `addr`, `wdata` and `be` until an edge sees `ready`,
//   which comes after one wait state. `addr` is a byte address with its
//   low three bits ignored, and **`be` qualifies reads as well as
//   writes**: four registers have read side effects (RBR pops the
//   receive FIFO, IIR clears a THRE interrupt, LSR clears the error
//   bits, MSR clears the deltas), and a register's side effect happens
//   only when its byte lane is selected. A register is byte-wide and
//   sits in the lowest byte of its slot: with REG_SHIFT 0 all eight are
//   in one doubleword, lane r; with REG_SHIFT 2 each has a 32-bit slot,
//   so a doubleword holds two (lanes 0 and 4) and a 32-bit load or store
//   of a slot reaches its register.
//
// Timing
//   The baud generator divides `clk` by the 16-bit divisor (0 counts as
//   65536) into a 16x tick: a bit is 16 ticks, so the rate is
//   clk / (16 * divisor), as on the part. The receiver looks for a start
//   bit on every tick and samples each bit at its middle.
//
// Pins
//   `sin` and the four modem inputs are synchronised through two flops.
//   The modem pins are active low as on the part; `irq` is active high
//   and is not gated by OUT2 (a PC board gates it outside the chip; a
//   device tree platform does not).
module uart16550 #(
    // Registers every 1 << REG_SHIFT bytes: 0, 1 or 2.
    parameter REG_SHIFT = 0,
    // The divisor latch out of reset.
    parameter DIV_RESET = 1
) (
    input  wire        clk,
    input  wire        rst_n,

    input  wire        req,
    input  wire        we,
    input  wire [4:0]  addr,
    input  wire [63:0] wdata,
    input  wire [7:0]  be,
    output reg  [63:0] rdata,
    output reg         ready,

    input  wire        sin,
    output wire        sout,
    input  wire        cts_n,
    input  wire        dsr_n,
    input  wire        ri_n,
    input  wire        dcd_n,
    output wire        rts_n,
    output wire        dtr_n,
    output wire        out1_n,
    output wire        out2_n,

    output wire        irq
);
    // ---------------------------------------------------------------
    // Registers
    // ---------------------------------------------------------------
    reg [7:0] dll, dlm;
    reg [3:0] ier;
    reg [7:0] lcr;
    reg [4:0] mcr;
    reg [7:0] scr;
    reg       fifo_en;
    reg [1:0] rx_trig;
    // LSR's sticky error bits.
    reg       oe, pe, fe, bi;
    // MSR's deltas.
    reg       dcts, ddsr, teri, ddcd;
    // The THRE interrupt's own flag.
    reg       thre_int;

    localparam [15:0] DIV0 = DIV_RESET;

    wire dlab = lcr[7];
    wire loop = mcr[4];

    // ---------------------------------------------------------------
    // The bus: which registers this access selects.
    // ---------------------------------------------------------------
    wire action = req && !ready;

    // sel[r]: the access's doubleword holds register r, and its byte
    // lane is selected.
    wire [7:0] sel;
    // wb[8*r +: 8]: the byte a write gives register r.
    wire [63:0] wb;
    // here[r]: the access's doubleword holds register r. Register r is
    // at byte r << REG_SHIFT: doubleword (r << REG_SHIFT) / 8, lane
    // (r << REG_SHIFT) % 8. With REG_SHIFT 0 the window is one
    // doubleword and `addr` is not looked at.
    wire [7:0]  here;
    // vv[8*r +: 8]: what a read of register r returns (below).
    wire [63:0] vv;
    // part[64*r +: 64]: register r's value in its lane, if addressed.
    wire [511:0] part;
    genvar r;
    generate
        for (r = 0; r < 8; r = r + 1) begin : slot
            localparam BYTE = r << REG_SHIFT;
            localparam LANE = BYTE % 8;
            localparam [1:0] DW = BYTE / 8;
            assign here[r] = (REG_SHIFT == 0) ? 1'b1 :
                             (REG_SHIFT == 1) ? (addr[3] == DW[0]) :
                                                (addr[4:3] == DW);
            assign sel[r]  = here[r] && be[LANE];
            assign wb[8*r +: 8] = wdata[8*LANE +: 8];
            assign part[64*r +: 64] = here[r] ? ({56'd0, vv[8*r +: 8]} << (8*LANE)) : 64'd0;
        end
    endgenerate

    wire [7:0] rs = {8{action && !we}} & sel;
    wire [7:0] ws = {8{action &&  we}} & sel;

    wire rd_rbr = rs[0] && !dlab;
    wire wr_thr = ws[0] && !dlab;
    wire wr_dll = ws[0] &&  dlab;
    wire wr_ier = ws[1] && !dlab;
    wire wr_dlm = ws[1] &&  dlab;
    wire rd_iir = rs[2];
    wire wr_fcr = ws[2];
    wire wr_lcr = ws[3];
    wire wr_mcr = ws[4];
    wire rd_lsr = rs[5];
    wire rd_msr = rs[6];
    wire wr_scr = ws[7];

    // ---------------------------------------------------------------
    // Baud generator: one tick every `divisor` clocks.
    // ---------------------------------------------------------------
    wire [15:0] divisor = {dlm, dll};
    reg  [15:0] bcnt;
    wire        tick = bcnt == 16'd0;

    // ---------------------------------------------------------------
    // Line format
    // ---------------------------------------------------------------
    wire [1:0] wls = lcr[1:0];         // word length - 5
    wire       stb = lcr[2];
    wire       pen = lcr[3];
    wire       eps = lcr[4];
    wire       stick = lcr[5];
    wire       brk = lcr[6];
    wire [7:0] wmask = (wls == 2'd0) ? 8'h1F : (wls == 2'd1) ? 8'h3F :
                       (wls == 2'd2) ? 8'h7F : 8'hFF;
    // The parity bit for `d`: even parity makes the ones even; stick
    // parity sends the complement of EPS.
    function par_bit;
        input [7:0] d;
        input [7:0] m;
        input       e;
        input       s;
        begin
            par_bit = s ? !e : (e ? ^(d & m) : !(^(d & m)));
        end
    endfunction

    // ---------------------------------------------------------------
    // Transmit FIFO and transmitter
    // ---------------------------------------------------------------
    reg [7:0] tx_mem [0:15];
    reg [3:0] tx_wp, tx_rp;
    reg [4:0] tx_cnt;
    wire [4:0] cap = fifo_en ? 5'd16 : 5'd1;

    localparam [2:0] T_IDLE = 3'd0, T_START = 3'd1, T_DATA = 3'd2,
                     T_PAR = 3'd3, T_STOP = 3'd4;
    reg [2:0] tx_st;
    reg [3:0] tx_tc;
    reg [2:0] tx_bit;
    reg [4:0] tx_stc;
    reg [7:0] tx_sh;
    reg       tx_par;
    reg       tx_line;

    wire tx_push = wr_thr && tx_cnt < cap;
    // Stop bits in ticks, less one: 1, 1.5 (five-bit words) or 2.
    wire [4:0] stop_last = !stb ? 5'd15 : (wls == 2'd0) ? 5'd23 : 5'd31;
    wire tx_load = tick && tx_cnt != 5'd0 &&
                   (tx_st == T_IDLE || (tx_st == T_STOP && tx_stc == stop_last));
    // The internal serial line: break forces it low.
    wire tx_out = tx_line && !brk;

    // ---------------------------------------------------------------
    // Receiver
    // ---------------------------------------------------------------
    reg [1:0] sin_s;
    wire rxd = loop ? tx_out : sin_s[1];

    localparam [2:0] R_IDLE = 3'd0, R_START = 3'd1, R_DATA = 3'd2,
                     R_PAR = 3'd3, R_STOP = 3'd4, R_MARK = 3'd5;
    reg [2:0] rx_st;
    reg [3:0] rx_tc;
    reg [2:0] rx_bit;
    reg [7:0] rx_sh;
    reg       rx_pb;

    // The character as received, right aligned.
    wire [7:0] rx_data = (wls == 2'd0) ? {3'd0, rx_sh[7:3]} :
                         (wls == 2'd1) ? {2'd0, rx_sh[7:2]} :
                         (wls == 2'd2) ? {1'd0, rx_sh[7:1]} : rx_sh;
    wire rx_done = tick && rx_st == R_STOP && rx_tc == 4'd15;
    wire new_fe  = !rxd;
    wire new_pe  = pen && rx_pb != par_bit(rx_data, wmask, eps, stick);
    wire new_bi  = rx_data == 8'd0 && !rxd && (!pen || !rx_pb);

    // Receive FIFO: data and the three per-character error bits.
    reg [10:0] rx_mem [0:15];
    reg [3:0]  rx_wp, rx_rp;
    reg [4:0]  rx_cnt;
    reg [4:0]  err_cnt;
    reg        top_seen;
    wire [10:0] top = rx_mem[rx_rp];
    wire        top_err = top[10] || top[9] || top[8];

    wire rx_pop       = rd_rbr && rx_cnt != 5'd0;
    // Not in FIFO mode with a character held: the new one replaces it.
    wire rx_overwrite = rx_done && !fifo_en && rx_cnt == 5'd1 && !rx_pop;
    wire rx_overrun   = rx_done && rx_cnt == cap && !rx_pop;
    wire rx_push      = rx_done && !rx_overrun;
    wire [10:0] rx_new = {new_bi, new_fe, new_pe, rx_data};

    // Character timeout: four characters' time without a character in
    // or out, in ticks: 4 * 16 * (start + data + parity + stop).
    reg  [9:0] to_cnt;
    wire [3:0] char_bits = 4'd1 + {2'd0, wls} + 4'd5 + {3'd0, pen} + (stb ? 4'd2 : 4'd1);
    wire [9:0] to_limit  = {char_bits, 6'd0};
    wire       timeout   = fifo_en && rx_cnt != 5'd0 && to_cnt >= to_limit;

    // ---------------------------------------------------------------
    // Modem status
    // ---------------------------------------------------------------
    reg [1:0] cts_s, dsr_s, ri_s, dcd_s;
    wire cts = loop ? mcr[1] : !cts_s[1];
    wire dsr = loop ? mcr[0] : !dsr_s[1];
    wire ri  = loop ? mcr[2] : !ri_s[1];
    wire dcd = loop ? mcr[3] : !dcd_s[1];
    reg  cts_q, dsr_q, ri_q, dcd_q;

    assign dtr_n  = loop || !mcr[0];
    assign rts_n  = loop || !mcr[1];
    assign out1_n = loop || !mcr[2];
    assign out2_n = loop || !mcr[3];
    assign sout   = loop || tx_out;

    // ---------------------------------------------------------------
    // Interrupts, in the data sheet's priority order.
    // ---------------------------------------------------------------
    wire rx_level = fifo_en ? (rx_cnt >= ((rx_trig == 2'd0) ? 5'd1 :
                                          (rx_trig == 2'd1) ? 5'd4 :
                                          (rx_trig == 2'd2) ? 5'd8 : 5'd14))
                            : rx_cnt != 5'd0;
    wire i_rls  = ier[2] && (oe || pe || fe || bi);
    wire i_rda  = ier[0] && rx_level;
    wire i_cti  = ier[0] && timeout;
    wire i_thre = ier[1] && thre_int;
    wire i_ms   = ier[3] && (dcts || ddsr || teri || ddcd);
    wire [3:0] iid = i_rls  ? 4'h6 :
                     i_rda  ? 4'h4 :
                     i_cti  ? 4'hC :
                     i_thre ? 4'h2 :
                     i_ms   ? 4'h0 : 4'h1;
    assign irq = !iid[0];

    wire       thr_empty = tx_cnt == 5'd0;
    wire       temt      = thr_empty && tx_st == T_IDLE;
    wire [7:0] lsr = {fifo_en && err_cnt != 5'd0, temt, thr_empty,
                      bi, fe, pe, oe, rx_cnt != 5'd0};
    wire [7:0] msr = {dcd, ri, dsr, cts, ddcd, teri, ddsr, dcts};
    wire [7:0] iir = {fifo_en, fifo_en, 2'b00, iid};

    // ---------------------------------------------------------------
    // Read data
    // ---------------------------------------------------------------
    assign vv = {scr, msr, lsr, 3'd0, mcr, lcr, iir,
                 dlab ? dlm : {4'd0, ier},
                 dlab ? dll : top[7:0]};
    wire [63:0] rd_val = part[63:0]    | part[127:64]  | part[191:128] | part[255:192]
                       | part[319:256] | part[383:320] | part[447:384] | part[511:448];

    // ---------------------------------------------------------------
    // FIFO control
    // ---------------------------------------------------------------
    wire [7:0] fcr_w = wb[23:16];
    wire fifo_flip = wr_fcr && fcr_w[0] != fifo_en;
    wire rx_reset  = fifo_flip || (wr_fcr && fcr_w[0] && fcr_w[1]);
    wire tx_reset  = fifo_flip || (wr_fcr && fcr_w[0] && fcr_w[2]);
    wire tx_pop    = tx_load;

    wire [4:0] tx_cnt_next = tx_reset ? 5'd0
                           : tx_cnt + {4'd0, tx_push} - {4'd0, tx_pop};

    always @(posedge clk) begin
        if (tx_push && !tx_reset)
            tx_mem[tx_wp] <= wb[7:0];
        if ((rx_push || rx_overwrite) && !rx_reset)
            rx_mem[rx_overwrite ? rx_rp : rx_wp] <= rx_new;
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ready    <= 1'b0;
            rdata    <= 64'd0;
            dll      <= DIV0[7:0];
            dlm      <= DIV0[15:8];
            ier      <= 4'd0;
            lcr      <= 8'd0;
            mcr      <= 5'd0;
            scr      <= 8'd0;
            fifo_en  <= 1'b0;
            rx_trig  <= 2'd0;
            oe       <= 1'b0;
            pe       <= 1'b0;
            fe       <= 1'b0;
            bi       <= 1'b0;
            dcts     <= 1'b0;
            ddsr     <= 1'b0;
            teri     <= 1'b0;
            ddcd     <= 1'b0;
            thre_int <= 1'b1;
            bcnt     <= 16'd0;
            tx_wp    <= 4'd0;
            tx_rp    <= 4'd0;
            tx_cnt   <= 5'd0;
            tx_st    <= T_IDLE;
            tx_tc    <= 4'd0;
            tx_bit   <= 3'd0;
            tx_stc   <= 5'd0;
            tx_sh    <= 8'd0;
            tx_par   <= 1'b0;
            tx_line  <= 1'b1;
            sin_s    <= 2'b11;
            rx_st    <= R_IDLE;
            rx_tc    <= 4'd0;
            rx_bit   <= 3'd0;
            rx_sh    <= 8'd0;
            rx_pb    <= 1'b0;
            rx_wp    <= 4'd0;
            rx_rp    <= 4'd0;
            rx_cnt   <= 5'd0;
            err_cnt  <= 5'd0;
            top_seen <= 1'b0;
            to_cnt   <= 10'd0;
            cts_s    <= 2'b11;
            dsr_s    <= 2'b11;
            ri_s     <= 2'b11;
            dcd_s    <= 2'b11;
            cts_q    <= 1'b0;
            dsr_q    <= 1'b0;
            ri_q     <= 1'b0;
            dcd_q    <= 1'b0;
        end else begin
            ready <= action;
            if (action)
                rdata <= we ? 64'd0 : rd_val;

            // ---- plain registers ----
            if (wr_dll) dll <= wb[7:0];
            if (wr_dlm) dlm <= wb[15:8];
            if (wr_ier) ier <= wb[11:8];
            if (wr_lcr) lcr <= wb[31:24];
            if (wr_mcr) mcr <= wb[36:32];
            if (wr_scr) scr <= wb[63:56];
            if (wr_fcr) begin
                fifo_en <= fcr_w[0];
                if (fcr_w[0])
                    rx_trig <= fcr_w[7:6];
            end

            // ---- baud generator ----
            bcnt <= tick ? divisor - 16'd1 : bcnt - 16'd1;

            // ---- transmit FIFO ----
            if (tx_reset) begin
                tx_wp <= 4'd0;
                tx_rp <= 4'd0;
            end else begin
                if (tx_push) tx_wp <= tx_wp + 4'd1;
                if (tx_pop)  tx_rp <= tx_rp + 4'd1;
            end
            tx_cnt <= tx_cnt_next;

            // THRE: set when the holding register empties, or when the
            // interrupt is enabled with it empty; cleared by a THR write
            // or by reading IIR while it is the interrupt shown.
            if (wr_thr)
                thre_int <= 1'b0;
            else if ((tx_cnt != 5'd0 && tx_cnt_next == 5'd0)
                     || (wr_ier && wb[9] && !ier[1] && thr_empty))
                thre_int <= 1'b1;
            else if (rd_iir && iid == 4'h2)
                thre_int <= 1'b0;

            // ---- transmitter ----
            case (tx_st)
                T_IDLE:
                    tx_line <= 1'b1;
                T_START: if (tick) begin
                    tx_tc <= tx_tc + 4'd1;
                    if (tx_tc == 4'd15) begin
                        tx_st   <= T_DATA;
                        tx_bit  <= 3'd0;
                        tx_line <= tx_sh[0];
                    end
                end
                T_DATA: if (tick) begin
                    tx_tc <= tx_tc + 4'd1;
                    if (tx_tc == 4'd15) begin
                        if (tx_bit == {1'b0, wls} + 3'd4) begin
                            tx_st   <= pen ? T_PAR : T_STOP;
                            tx_line <= pen ? tx_par : 1'b1;
                            tx_stc  <= 5'd0;
                        end else begin
                            tx_bit  <= tx_bit + 3'd1;
                            tx_sh   <= {1'b0, tx_sh[7:1]};
                            tx_line <= tx_sh[1];
                        end
                    end
                end
                T_PAR: if (tick) begin
                    tx_tc <= tx_tc + 4'd1;
                    if (tx_tc == 4'd15) begin
                        tx_st   <= T_STOP;
                        tx_line <= 1'b1;
                        tx_stc  <= 5'd0;
                    end
                end
                default: if (tick) begin   // T_STOP
                    tx_stc <= tx_stc + 5'd1;
                    if (tx_stc == stop_last)
                        tx_st <= T_IDLE;
                end
            endcase
            // A character starts on a tick, from idle or straight out of
            // the last tick of a stop bit, so that every bit, the start
            // bit included, is sixteen ticks and frames are back to back.
            if (tx_load) begin
                tx_sh   <= tx_mem[tx_rp];
                tx_par  <= par_bit(tx_mem[tx_rp], wmask, eps, stick);
                tx_st   <= T_START;
                tx_tc   <= 4'd0;
                tx_line <= 1'b0;
            end

            // ---- receiver ----
            sin_s <= {sin_s[0], sin};
            if (tick) begin
                case (rx_st)
                    R_IDLE: if (!rxd) begin
                        rx_st <= R_START;
                        rx_tc <= 4'd0;
                    end
                    R_START: begin
                        rx_tc <= rx_tc + 4'd1;
                        if (rx_tc == 4'd7) begin
                            // The middle of the start bit: still low, or
                            // it was a glitch.
                            rx_st  <= rxd ? R_IDLE : R_DATA;
                            rx_tc  <= 4'd0;
                            rx_bit <= 3'd0;
                        end
                    end
                    R_DATA: begin
                        rx_tc <= rx_tc + 4'd1;
                        if (rx_tc == 4'd15) begin
                            rx_sh  <= {rxd, rx_sh[7:1]};
                            rx_bit <= rx_bit + 3'd1;
                            if (rx_bit == {1'b0, wls} + 3'd4)
                                rx_st <= pen ? R_PAR : R_STOP;
                        end
                    end
                    R_PAR: begin
                        rx_tc <= rx_tc + 4'd1;
                        if (rx_tc == 4'd15) begin
                            rx_pb <= rxd;
                            rx_st <= R_STOP;
                        end
                    end
                    R_STOP: begin
                        rx_tc <= rx_tc + 4'd1;
                        // Only the first stop bit is checked. After a
                        // break, wait for the line to mark.
                        if (rx_tc == 4'd15)
                            rx_st <= new_bi ? R_MARK : R_IDLE;
                    end
                    default: if (rxd) rx_st <= R_IDLE;   // R_MARK
                endcase
            end

            // ---- receive FIFO ----
            if (rx_reset) begin
                rx_wp    <= 4'd0;
                rx_rp    <= 4'd0;
                rx_cnt   <= 5'd0;
                err_cnt  <= 5'd0;
                top_seen <= 1'b0;
            end else begin
                if (rx_push) rx_wp <= rx_wp + 4'd1;
                if (rx_pop)  rx_rp <= rx_rp + 4'd1;
                rx_cnt  <= rx_cnt + {4'd0, rx_push} - {4'd0, rx_pop};
                err_cnt <= err_cnt
                         + {4'd0, (rx_push || rx_overwrite) && (new_bi || new_fe || new_pe)}
                         - {4'd0, (rx_pop || rx_overwrite) && top_err};
                // A character's errors are revealed in LSR when it
                // reaches the top of the FIFO, once.
                if (rx_pop || rx_overwrite)
                    top_seen <= 1'b0;
                else if (rx_cnt != 5'd0)
                    top_seen <= 1'b1;
            end

            // ---- LSR's sticky bits: a read clears, an event sets ----
            if (rd_lsr) begin
                oe <= 1'b0;
                pe <= 1'b0;
                fe <= 1'b0;
                bi <= 1'b0;
            end
            if (rx_overrun)
                oe <= 1'b1;
            if (!rx_reset && rx_cnt != 5'd0 && !top_seen && !rx_pop) begin
                if (top[8])  pe <= 1'b1;
                if (top[9])  fe <= 1'b1;
                if (top[10]) bi <= 1'b1;
            end

            // ---- character timeout ----
            if (rx_cnt == 5'd0 || rx_push || rx_pop || rx_reset)
                to_cnt <= 10'd0;
            else if (tick && to_cnt != 10'h3FF)
                to_cnt <= to_cnt + 10'd1;

            // ---- modem status ----
            cts_s <= {cts_s[0], cts_n};
            dsr_s <= {dsr_s[0], dsr_n};
            ri_s  <= {ri_s[0],  ri_n};
            dcd_s <= {dcd_s[0], dcd_n};
            cts_q <= cts;
            dsr_q <= dsr;
            ri_q  <= ri;
            dcd_q <= dcd;
            if (rd_msr) begin
                dcts <= 1'b0;
                ddsr <= 1'b0;
                teri <= 1'b0;
                ddcd <= 1'b0;
            end
            if (cts != cts_q) dcts <= 1'b1;
            if (dsr != dsr_q) ddsr <= 1'b1;
            if (ri_q && !ri)  teri <= 1'b1;
            if (dcd != dcd_q) ddcd <= 1'b1;
        end
    end
endmodule
