// usb_device_regs_core — a full-speed USB device at the level of packets,
// in the transceiver's 60 MHz clock, with its registers on a strobe.
//
// What it does
//   `usb_ulpi_link` is the ULPI bus and makes the CRC16 of what is sent;
//   `usb_pkt_rx` decodes what a host sends and checks its CRC5 and CRC16.
//   Around the two, here, is everything a device must do **inside the
//   bus's turnaround** and so cannot leave to a processor: the address
//   match, the data toggles, the handshake, and five endpoints —
//
//     endpoint 0 OUT   64 bytes, and a SETUP's eight bytes kept apart
//     endpoint 0 IN    64 bytes
//     BULK_OUT_EP      64 bytes
//     BULK_IN_EP       64 bytes
//     INT_IN_EP        no buffer: an IN is answered NAK, always
//
//   — and nothing above a packet. No request is known here and no
//   descriptor is held: a processor reads the SETUP, fills and arms the
//   buffers, and is told when a packet has been taken or delivered.
//
//   What a host's packet gets, each row in the order USB 2.0 states it
//   (§8.4.6.1 for IN, §8.4.6.3 for OUT, §8.4.6.4 for SETUP):
//
//     SETUP    always taken and ACKed, whatever endpoint 0 was doing. Both
//              of endpoint 0's toggles become DATA1, both of its buffers
//              are disarmed, its stalls end, and IPEND.SETUP is set
//     OUT      STALL if the endpoint is stalled; else ACK and dropped if
//              the toggle is the last packet's again (the host did not
//              hear the ACK); else ACK and stored if the buffer was armed
//              when the token came; else NAK
//     IN       STALL if stalled; else the buffer's packet if it is armed,
//              and when the host says ACK the buffer is free and the
//              toggle moves; else NAK
//     bad CRC  nothing: no handshake, nothing stored, no toggle moved
//
//   A packet for another address, or for an endpoint that is not one of
//   the five, is not answered. An answer goes out TURNAROUND clocks of
//   idle bus after the packet it answers, and one that could not go out
//   within TURNAROUND + 48 clocks is dropped: the host has stopped
//   waiting (16 bit times, §7.1.19.1) and will send the transaction again.
//
//   A bus reset — and RUN low, and a transceiver that is not ready — puts
//   the address at 0 and the toggles at DATA0, disarms the four buffers
//   and ends every stall. The bus idle for SUSPEND_CYCLES with no packet
//   is a suspend (3 ms, §7.1.7.6), and anything else on the pair after it
//   is a resume.
//
//   HOLDING IT OFF THE BUS. `hold` high keeps the Link in reset and lets
//   go of every ULPI output — `ulpi_data_oe` and `ulpi_stp` low,
//   `ulpi_data_o` zero, `ulpi_rst_n` high — so a design in which another
//   core uses the same transceiver joins the two with an OR (and an AND
//   for the reset pin). Not one register of the transceiver is written
//   while `hold` is high. When it falls, the Link starts as it does from a
//   reset: the reset pin, then the register sequence. `active` is the
//   opposite of `hold` as this block has acted on it. The registers
//   answer throughout.
//
//   THE REGISTERS are sixty-four bits, one every eight bytes; `README.md`
//   in this package has the table. An access is `r_go` for one clock with
//   `r_idx`, `r_we`, `r_be` and `r_wdata`; the answer is `r_done` for one
//   clock, and `r_rdata` then holds until the next `r_go`. A data register
//   takes up to nine clocks, the others one. `r_go` during an access is
//   not looked at.
//
// What it does not do
//   Full speed only. No isochronous endpoint, no second bulk pair, no
//   interrupt endpoint that sends anything. No remote wake-up, and the
//   transceiver is not put into its low-power mode in a suspend: the
//   60 MHz clock is what the registers answer in. Nothing times how long
//   a host takes between a token and its data packet; a token is
//   forgotten when the next whole packet arrives, which is the same thing
//   on a bus where a host sends nothing else in between.
//
//   `hold` and `r_*` are synchronous to `clk`. `usb_device_regs` is this
//   block behind a bus port in another clock.
module usb_device_regs_core #(
    // The transceiver's reset pin, the bus reset and the pull-up's wait:
    // `usb_ulpi_link`'s parameters of the same names.
    parameter        RESET_CYCLES   = 300,
    parameter        SE0_CYCLES     = 150,
    parameter        LINE_TRIES     = 40000,
    parameter [5:0]  VENDOR_ADDR    = 6'h00,
    parameter [7:0]  VENDOR_DATA    = 8'h00,
    // Clocks of idle bus between a host's packet and the answer. ULPI 1.1
    // Table 10 gives a full-speed Link 7 to 18 from the receive command
    // that reports the pair back at J; nine here is twelve there, where
    // `usb_device_ulpi` at the same value has eleven or twelve.
    parameter [6:0]  TURNAROUND     = 7'd9,
    // Clocks of idle bus that are a suspend: 3 ms at 60 MHz.
    parameter        SUSPEND_CYCLES = 180000,
    // The endpoint numbers, 1 to 15. The bulk pair may share a number or
    // not. INT_IN_EP = 0 is no interrupt endpoint; it must differ from
    // BULK_IN_EP, which wins if it does not.
    parameter [3:0]  BULK_OUT_EP    = 4'd1,
    parameter [3:0]  BULK_IN_EP     = 4'd1,
    parameter [3:0]  INT_IN_EP      = 4'd2
) (
    input  wire        clk,
    input  wire        rst_n,

    // High: off the bus, every ULPI output released.
    input  wire        hold,
    output wire        active,

    // The ULPI bus to the transceiver.
    input  wire [7:0]  ulpi_data_i,
    output wire [7:0]  ulpi_data_o,
    output wire        ulpi_data_oe,
    input  wire        ulpi_dir,
    input  wire        ulpi_nxt,
    output wire        ulpi_stp,
    output wire        ulpi_rst_n,

    // One register access.
    input  wire        r_go,
    input  wire        r_we,
    input  wire [4:0]  r_idx,
    input  wire [7:0]  r_be,
    input  wire [63:0] r_wdata,
    output reg         r_done,
    output reg  [63:0] r_rdata,

    output wire        irq_data,
    output wire        irq_state
);
    localparam [3:0] PID_OUT   = 4'b0001;
    localparam [3:0] PID_IN    = 4'b1001;
    localparam [3:0] PID_SOF   = 4'b0101;
    localparam [3:0] PID_SETUP = 4'b1101;
    localparam [3:0] PID_DATA0 = 4'b0011;
    localparam [3:0] PID_DATA1 = 4'b1011;
    localparam [3:0] PID_ACK   = 4'b0010;
    localparam [3:0] PID_NAK   = 4'b1010;
    localparam [3:0] PID_STALL = 4'b1110;

    // The registers, by index: the byte address over eight.
    localparam [4:0] R_ID       = 5'd0;
    localparam [4:0] R_CTRL     = 5'd1;
    localparam [4:0] R_STAT     = 5'd2;
    localparam [4:0] R_IPEND    = 5'd3;
    localparam [4:0] R_IENABLE  = 5'd4;
    localparam [4:0] R_SETUP    = 5'd5;
    localparam [4:0] R_EP0O     = 5'd6;
    localparam [4:0] R_EP0O_DAT = 5'd7;
    localparam [4:0] R_EP0I     = 5'd8;
    localparam [4:0] R_EP0I_DAT = 5'd9;
    localparam [4:0] R_BLKO     = 5'd10;
    localparam [4:0] R_BLKO_DAT = 5'd11;
    localparam [4:0] R_BLKI     = 5'd12;
    localparam [4:0] R_BLKI_DAT = 5'd13;

    // "USBD", and the version of this register map.
    localparam [31:0] ID_MAGIC   = 32'h5553_4244;
    localparam [7:0]  ID_VERSION = 8'd1;

    // An answer older than this is not sent.
    localparam [7:0] ANSWER_LIMIT = {1'b0, TURNAROUND} + 8'd48;

    // -----------------------------------------------------------------
    // The Link and the decoder, held in reset while `hold` is high.
    // -----------------------------------------------------------------
    reg run_q;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) run_q <= 1'b0;
        else        run_q <= ~hold;
    end
    assign active = run_q;

    wire [7:0] l_data_o;
    wire       l_data_oe, l_stp, l_rst_n;
    assign ulpi_data_o  = run_q ? l_data_o : 8'h00;
    assign ulpi_data_oe = run_q & l_data_oe;
    assign ulpi_stp     = run_q & l_stp;
    assign ulpi_rst_n   = ~run_q | l_rst_n;

    wire [7:0] rx_data;
    wire       rx_valid, rx_eop, rx_active, line_idle, bus_reset;
    wire       tx_busy, phy_ready;
    wire [1:0] vbus_state, linestate;
    reg        tx_start;
    reg        tx_with;
    reg  [3:0] tx_pid;
    reg  [6:0] tx_len;
    wire [6:0] tx_index;
    wire [7:0] tx_byte;
    reg        ctrl_run;

    usb_ulpi_link #(
        .RESET_CYCLES (RESET_CYCLES),
        .SE0_CYCLES   (SE0_CYCLES),
        .LINE_TRIES   (LINE_TRIES),
        .VENDOR_ADDR  (VENDOR_ADDR),
        .VENDOR_DATA  (VENDOR_DATA),
        .SOFT_CONNECT (1)
    ) u_link (
        .clk          (clk),
        .rst_n        (run_q),
        .ulpi_dir     (ulpi_dir),
        .ulpi_nxt     (ulpi_nxt),
        .ulpi_data_i  (ulpi_data_i),
        .ulpi_data_o  (l_data_o),
        .ulpi_data_oe (l_data_oe),
        .ulpi_stp     (l_stp),
        .ulpi_rst_n   (l_rst_n),
        .connect      (ctrl_run),
        .vbus_state   (vbus_state),
        .linestate    (linestate),
        .rx_data      (rx_data),
        .rx_valid     (rx_valid),
        .rx_eop       (rx_eop),
        .rx_active    (rx_active),
        .line_idle    (line_idle),
        .bus_reset    (bus_reset),
        .tx_start     (tx_start),
        .tx_pid       (tx_pid),
        .tx_with_data (tx_with),
        .tx_len       (tx_len),
        .tx_index     (tx_index),
        .tx_byte      (tx_byte),
        .tx_busy      (tx_busy),
        .phy_ready    (phy_ready)
    );

    wire        pkt, pkt_is_token, pkt_is_data, tok_ok, dat_ok, pay_push;
    wire [3:0]  pkt_pid, tok_endp;
    wire [6:0]  tok_addr, dat_len;
    wire [63:0] dat;
    wire [7:0]  pay_byte;

    usb_pkt_rx u_rx (
        .clk          (clk),
        .rst_n        (run_q),
        .rx_data      (rx_data),
        .rx_valid     (rx_valid),
        .rx_eop       (rx_eop),
        .rx_active    (rx_active),
        .pkt          (pkt),
        .pkt_pid      (pkt_pid),
        .pkt_is_token (pkt_is_token),
        .pkt_is_data  (pkt_is_data),
        .tok_ok       (tok_ok),
        .tok_addr     (tok_addr),
        .tok_endp     (tok_endp),
        .dat_ok       (dat_ok),
        .dat_len      (dat_len),
        .dat          (dat),
        .pay_byte     (pay_byte),
        .pay_push     (pay_push)
    );

    // -----------------------------------------------------------------
    // The device's state. Bit 0 of each pair is endpoint 0, bit 1 the
    // bulk endpoint of that direction.
    // -----------------------------------------------------------------
    reg [6:0]  adr;
    reg [63:0] setup_q;
    reg [1:0]  o_arm, o_full, o_stall, o_tog;
    reg [1:0]  i_arm, i_stall, i_tog;
    reg [6:0]  o_len0, o_len1, i_len0, i_len1;
    // Where the processor is in each buffer; bit 6 is "past the end".
    reg [6:0]  o_rp0, o_rp1, i_wp0, i_wp1;
    reg [10:0] frame;

    reg [4:0]  pend_d, en_d;
    reg [3:0]  pend_s, en_s;
    reg        heard;

    reg        susp;
    reg [19:0] idle_cnt;
    reg        reset_q;
    reg [5:0]  stat_q;

    // The four buffers. Each is written on one side and read on the
    // other, a byte at a time, so each is a 64 x 8 RAM with one write
    // port and one read port, and is never reset.
    reg [7:0] buf_o0 [0:63];
    reg [7:0] buf_o1 [0:63];
    reg [7:0] buf_i0 [0:63];
    reg [7:0] buf_i1 [0:63];

    // Not attached, or being reset: no packet is for this device.
    wire usb_off = bus_reset | ~ctrl_run | ~phy_ready;

    wire [5:0] stat_now = {~run_q, vbus_state, susp, bus_reset, phy_ready};
    wire [63:0] stat_word = {37'd0, frame, 8'd0, linestate, vbus_state,
                             ~run_q, susp, bus_reset, phy_ready};

    // -----------------------------------------------------------------
    // What the host is in the middle of.
    // -----------------------------------------------------------------
    localparam [1:0] X_NONE  = 2'd0;
    localparam [1:0] X_SETUP = 2'd1;
    localparam [1:0] X_OUT   = 2'd2;

    reg [1:0] expect;
    reg       x_e;          // the endpoint the data packet is for
    reg       take;         // ... and its buffer was free at the token
    reg [6:0] owp;
    reg       in_await;     // a data packet went out: its ACK is awaited
    reg       in_e;

    // The answer that is waiting for the turnaround.
    reg       pending;
    reg       pend_with;
    reg [3:0] pend_pid;
    reg [6:0] pend_len;
    reg [6:0] turn;
    reg [7:0] age;

    // A token, and whose it is.
    wire tok_mine = pkt & pkt_is_token & tok_ok & (tok_addr == adr) & ~usb_off;
    wire t_ep0    = (tok_endp == 4'd0);
    wire t_bout   = (tok_endp == BULK_OUT_EP) & ~t_ep0;
    wire t_bin    = (tok_endp == BULK_IN_EP) & ~t_ep0;
    wire t_int    = (tok_endp == INT_IN_EP) & ~t_ep0 & ~t_bin;
    wire tok_setup = tok_mine & (pkt_pid == PID_SETUP) & t_ep0;
    wire tok_out   = tok_mine & (pkt_pid == PID_OUT) & (t_ep0 | t_bout);
    wire tok_in    = tok_mine & (pkt_pid == PID_IN) & (t_ep0 | t_bin);
    wire tok_int   = tok_mine & (pkt_pid == PID_IN) & t_int;
    wire t_e       = ~t_ep0;

    // A data packet that checks, and what it is the second half of.
    wire dat_good  = pkt & pkt_is_data & dat_ok & ~usb_off;
    wire got_setup = dat_good & (expect == X_SETUP) & (dat_len == 7'd8);
    wire got_out   = dat_good & (expect == X_OUT);
    wire x_seq     = (pkt_pid == (o_tog[x_e] ? PID_DATA1 : PID_DATA0));
    wire out_take  = got_out & ~o_stall[x_e] & x_seq & take;

    // The host's ACK of the data packet just sent.
    wire in_acked  = pkt & ~pkt_is_token & ~pkt_is_data & (pkt_pid == PID_ACK)
                   & in_await & ~usb_off;

    // A start of frame, for its number.
    wire sof       = pkt & (pkt_pid == PID_SOF) & tok_ok;

    assign tx_byte = in_e ? buf_i1[tx_index[5:0]] : buf_i0[tx_index[5:0]];

    // -----------------------------------------------------------------
    // The data registers: a byte a clock.
    // -----------------------------------------------------------------
    reg        b_busy;
    reg        b_we;
    reg        b_e;
    reg [3:0]  b_bytes;     // bytes still to move
    reg [3:0]  b_steps;     // clocks still to go: a read is always eight
    reg [63:0] b_sh;

    // How many bytes an access moves: its byte lanes, from lane 0. One
    // that does not begin at lane 0 moves none.
    wire [3:0] be_bytes = (&r_be)      ? 4'd8 : (&r_be[3:0]) ? 4'd4 :
                          (&r_be[1:0]) ? 4'd2 : r_be[0]      ? 4'd1 : 4'd0;

    wire       r_e      = (r_idx >= R_BLKO);
    wire       r_is_od  = (r_idx == R_EP0O_DAT) | (r_idx == R_BLKO_DAT);
    wire       r_is_id  = (r_idx == R_EP0I_DAT) | (r_idx == R_BLKI_DAT);
    wire       r_is_oc  = (r_idx == R_EP0O) | (r_idx == R_BLKO);
    wire       r_is_ic  = (r_idx == R_EP0I) | (r_idx == R_BLKI);
    wire       r_take   = r_go & ~b_busy;
    wire       r_write  = r_take & r_we;

    wire [6:0] o_rp     = b_e ? o_rp1 : o_rp0;
    wire [6:0] i_wp     = b_e ? i_wp1 : i_wp0;
    wire [7:0] o_q      = b_e ? buf_o1[o_rp1[5:0]] : buf_o0[o_rp0[5:0]];
    wire       b_move   = b_busy & (b_bytes != 4'd0);
    // An OUT buffer's length is its packet's, and nothing while it holds
    // none; a byte read past it is zero and not what an earlier packet
    // left there.
    wire [6:0] o_len_0  = o_full[0] ? o_len0 : 7'd0;
    wire [6:0] o_len_1  = o_full[1] ? o_len1 : 7'd0;
    wire       o_inside = (o_rp < (b_e ? o_len_1 : o_len_0));
    wire [7:0] b_byte   = (b_move & ~b_we & o_inside) ? o_q : 8'h00;

    wire       wr_o     = pay_push & take & ~owp[6] & (expect == X_OUT);
    wire       wr_i     = b_move & b_we & ~i_wp[6];

    always @(posedge clk) begin
        if (wr_o && !x_e) buf_o0[owp[5:0]] <= pay_byte;
        if (wr_o &&  x_e) buf_o1[owp[5:0]] <= pay_byte;
        if (wr_i && !b_e) buf_i0[i_wp0[5:0]] <= b_sh[7:0];
        if (wr_i &&  b_e) buf_i1[i_wp1[5:0]] <= b_sh[7:0];
    end

    // -----------------------------------------------------------------
    // Interrupts. Each event is one wire here and one bit of IPEND; a bit
    // being set wins over the same bit being cleared.
    // -----------------------------------------------------------------
    wire quiet     = line_idle & ~pkt;
    wire ev_susp   = quiet & ~susp & (idle_cnt == SUSPEND_CYCLES - 1);
    wire ev_resume = susp & ~line_idle;
    wire ev_reset  = bus_reset & ~reset_q;
    wire ev_stat   = (stat_now != stat_q);

    wire [4:0] set_d = {in_acked & in_e, out_take & x_e,
                        in_acked & ~in_e, out_take & ~x_e, got_setup};
    wire [3:0] set_s = {ev_stat, ev_resume, ev_susp, ev_reset};

    wire       w_ipend = r_write & (r_idx == R_IPEND);
    wire [4:0] clr_d   = (w_ipend & r_be[0]) ? r_wdata[4:0]  : 5'd0;
    wire [3:0] clr_s   = (w_ipend & r_be[1]) ? r_wdata[11:8] : 4'd0;
    wire       clr_h   = w_ipend & r_be[2] & r_wdata[16];

    reg irq_data_q, irq_state_q;
    assign irq_data  = irq_data_q;
    assign irq_state = irq_state_q;

    // While a SETUP has not been acknowledged by the processor — its bit
    // of IPEND is still set — endpoint 0 cannot be armed or stalled. What
    // the processor is writing was decided before it knew of the SETUP,
    // and would answer the new request with the old one's data.
    wire ep0_lock = pend_d[0];

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            tx_start   <= 1'b0;
            tx_with    <= 1'b0;
            tx_pid     <= 4'd0;
            tx_len     <= 7'd0;
            ctrl_run   <= 1'b0;
            adr        <= 7'd0;
            setup_q    <= 64'd0;
            o_arm      <= 2'b00;
            o_full     <= 2'b00;
            o_stall    <= 2'b00;
            o_tog      <= 2'b00;
            i_arm      <= 2'b00;
            i_stall    <= 2'b00;
            i_tog      <= 2'b00;
            o_len0     <= 7'd0;
            o_len1     <= 7'd0;
            i_len0     <= 7'd0;
            i_len1     <= 7'd0;
            o_rp0      <= 7'd0;
            o_rp1      <= 7'd0;
            i_wp0      <= 7'd0;
            i_wp1      <= 7'd0;
            frame      <= 11'd0;
            pend_d     <= 5'd0;
            en_d       <= 5'd0;
            pend_s     <= 4'd0;
            en_s       <= 4'd0;
            heard      <= 1'b0;
            susp       <= 1'b0;
            idle_cnt   <= 20'd0;
            reset_q    <= 1'b0;
            stat_q     <= 6'b100000;
            expect     <= X_NONE;
            x_e        <= 1'b0;
            take       <= 1'b0;
            owp        <= 7'd0;
            in_await   <= 1'b0;
            in_e       <= 1'b0;
            pending    <= 1'b0;
            pend_with  <= 1'b0;
            pend_pid   <= 4'd0;
            pend_len   <= 7'd0;
            turn       <= 7'd0;
            age        <= 8'd0;
            b_busy     <= 1'b0;
            b_we       <= 1'b0;
            b_e        <= 1'b0;
            b_bytes    <= 4'd0;
            b_steps    <= 4'd0;
            b_sh       <= 64'd0;
            r_done     <= 1'b0;
            r_rdata    <= 64'd0;
            irq_data_q  <= 1'b0;
            irq_state_q <= 1'b0;
        end else begin
            tx_start <= 1'b0;
            r_done   <= 1'b0;

            // ---------------------------------------------------------
            // Suspend: the bus idle, and no packet, for 3 ms.
            // ---------------------------------------------------------
            if (!quiet)
                idle_cnt <= 20'd0;
            else if (idle_cnt != SUSPEND_CYCLES)
                idle_cnt <= idle_cnt + 20'd1;
            if (ev_susp)   susp <= 1'b1;
            if (ev_resume) susp <= 1'b0;

            reset_q <= bus_reset;
            stat_q  <= stat_now;
            if (sof) frame <= dat[10:0];

            // ---------------------------------------------------------
            // The registers. The engine's own changes come after these
            // in this block, so where both write one bit in one clock the
            // bus wins over the processor.
            // ---------------------------------------------------------
            if (b_busy) begin
                // A data register: `b_steps` clocks, of which the first
                // `b_bytes` move a byte. A read shifts for eight clocks
                // whatever it moves, so its bytes end at lane 0.
                b_steps <= b_steps - 4'd1;
                if (b_move) begin
                    b_bytes <= b_bytes - 4'd1;
                    if (b_we) begin
                        if (!i_wp[6]) begin
                            if (b_e) i_wp1 <= i_wp1 + 7'd1;
                            else     i_wp0 <= i_wp0 + 7'd1;
                        end
                    end else if (!o_rp[6]) begin
                        if (b_e) o_rp1 <= o_rp1 + 7'd1;
                        else     o_rp0 <= o_rp0 + 7'd1;
                    end
                end
                b_sh <= {b_byte, b_sh[63:8]};
                if (b_steps == 4'd1) begin
                    b_busy  <= 1'b0;
                    r_done  <= 1'b1;
                    r_rdata <= b_we ? 64'd0 : {b_byte, b_sh[63:8]};
                end
            end else if (r_go) begin
                r_done  <= 1'b1;
                r_rdata <= 64'd0;
                case (r_idx)
                    R_ID: begin
                        r_rdata <= {8'd0, ID_VERSION, 4'd0, INT_IN_EP,
                                    BULK_IN_EP, BULK_OUT_EP, ID_MAGIC};
                    end
                    R_CTRL: begin
                        r_rdata <= {49'd0, adr, 7'd0, ctrl_run};
                        if (r_we) begin
                            if (r_be[0]) ctrl_run <= r_wdata[0];
                            if (r_be[1]) adr      <= r_wdata[14:8];
                            if (r_be[2] && r_wdata[16]) o_tog[1] <= 1'b0;
                            if (r_be[2] && r_wdata[17]) i_tog[1] <= 1'b0;
                        end
                    end
                    R_STAT: begin
                        r_rdata <= stat_word;
                    end
                    R_IPEND: begin
                        r_rdata <= {47'd0, heard, 4'd0, pend_s, 3'd0, pend_d};
                    end
                    R_IENABLE: begin
                        r_rdata <= {52'd0, en_s, 3'd0, en_d};
                        if (r_we) begin
                            if (r_be[0]) en_d <= r_wdata[4:0];
                            if (r_be[1]) en_s <= r_wdata[11:8];
                        end
                    end
                    R_SETUP: begin
                        r_rdata <= setup_q;
                    end
                    R_EP0O, R_BLKO: begin
                        r_rdata <= {53'd0, o_full[r_e], o_stall[r_e], o_arm[r_e],
                                    1'b0, r_e ? o_len_1 : o_len_0};
                        if (r_we && r_be[1]) begin
                            // Any write puts the bytes' pointer at 0.
                            if (r_e) o_rp1 <= 7'd0;
                            else     o_rp0 <= 7'd0;
                            if (r_wdata[12]) o_arm[r_e]   <= 1'b0;
                            if (r_wdata[13]) o_stall[r_e] <= 1'b0;
                            if (r_e || !ep0_lock) begin
                                if (r_wdata[8]) begin
                                    o_arm[r_e]  <= 1'b1;
                                    o_full[r_e] <= 1'b0;
                                end
                                if (r_wdata[9]) o_stall[r_e] <= 1'b1;
                            end
                        end
                    end
                    R_EP0I, R_BLKI: begin
                        r_rdata <= {54'd0, i_stall[r_e], i_arm[r_e],
                                    1'b0, r_e ? i_len1 : i_len0};
                        if (r_we && r_be[1]) begin
                            if (r_e) i_wp1 <= 7'd0;
                            else     i_wp0 <= 7'd0;
                            if (r_wdata[12]) i_arm[r_e]   <= 1'b0;
                            if (r_wdata[13]) i_stall[r_e] <= 1'b0;
                            if (r_e || !ep0_lock) begin
                                if (r_wdata[8]) begin
                                    i_arm[r_e] <= 1'b1;
                                    // Sixty-four at most, whatever is asked.
                                    if (r_e) i_len1 <= r_wdata[6] ? 7'd64 : r_wdata[6:0];
                                    else     i_len0 <= r_wdata[6] ? 7'd64 : r_wdata[6:0];
                                end
                                if (r_wdata[9]) i_stall[r_e] <= 1'b1;
                            end
                        end
                    end
                    default: begin
                        // A data register, or one of the free ones.
                        if ((r_is_od && !r_we) || (r_is_id && r_we)) begin
                            if (be_bytes != 4'd0) begin
                                b_busy  <= 1'b1;
                                b_we    <= r_we;
                                b_e     <= r_e;
                                b_bytes <= be_bytes;
                                b_steps <= r_we ? be_bytes : 4'd8;
                                b_sh    <= r_we ? r_wdata : 64'd0;
                                r_done  <= 1'b0;
                            end
                        end
                    end
                endcase
            end

            // ---------------------------------------------------------
            // A whole packet from the host.
            // ---------------------------------------------------------
            if (wr_o) owp <= owp + 7'd1;

            if (pkt) begin
                // Whatever it is, it ends what the last one began — an
                // answer still waiting for the bus included, since the
                // host has plainly stopped waiting for it.
                expect   <= X_NONE;
                take     <= 1'b0;
                in_await <= 1'b0;
                pending  <= 1'b0;
            end

            if (tok_setup) begin
                expect <= X_SETUP;
            end
            if (tok_out) begin
                expect <= X_OUT;
                x_e    <= t_e;
                take   <= o_arm[t_e] & ~o_full[t_e];
                owp    <= 7'd0;
            end
            if (tok_in) begin
                pending   <= 1'b1;
                age       <= 8'd0;
                pend_with <= 1'b0;
                in_e      <= t_e;
                if (i_stall[t_e]) begin
                    pend_pid <= PID_STALL;
                end else if (i_arm[t_e]) begin
                    pend_pid  <= i_tog[t_e] ? PID_DATA1 : PID_DATA0;
                    pend_with <= 1'b1;
                    pend_len  <= t_e ? i_len1 : i_len0;
                    in_await  <= 1'b1;
                end else begin
                    pend_pid <= PID_NAK;
                end
            end
            if (tok_int) begin
                pending   <= 1'b1;
                age       <= 8'd0;
                pend_with <= 1'b0;
                pend_pid  <= PID_NAK;
            end

            if (got_out) begin
                pending   <= 1'b1;
                age       <= 8'd0;
                pend_with <= 1'b0;
                if (o_stall[x_e]) begin
                    pend_pid <= PID_STALL;
                end else if (!x_seq) begin
                    // The last packet again: the host did not hear the
                    // ACK. It gets it now, and the packet is dropped.
                    pend_pid <= PID_ACK;
                end else if (take) begin
                    pend_pid    <= PID_ACK;
                    o_full[x_e] <= 1'b1;
                    o_arm[x_e]  <= 1'b0;
                    o_tog[x_e]  <= ~o_tog[x_e];
                    if (x_e) begin
                        o_len1 <= dat_len;
                        o_rp1  <= 7'd0;
                    end else begin
                        o_len0 <= dat_len;
                        o_rp0  <= 7'd0;
                    end
                end else begin
                    pend_pid <= PID_NAK;
                end
            end

            if (in_acked) begin
                i_arm[in_e] <= 1'b0;
                i_tog[in_e] <= ~i_tog[in_e];
            end

            if (got_setup) begin
                setup_q    <= dat;
                pending    <= 1'b1;
                age        <= 8'd0;
                pend_with  <= 1'b0;
                pend_pid   <= PID_ACK;
                o_arm[0]   <= 1'b0;
                o_full[0]  <= 1'b0;
                o_stall[0] <= 1'b0;
                o_tog[0]   <= 1'b1;
                i_arm[0]   <= 1'b0;
                i_stall[0] <= 1'b0;
                i_tog[0]   <= 1'b1;
                o_rp0      <= 7'd0;
                i_wp0      <= 7'd0;
            end

            // ---------------------------------------------------------
            // The answer, after the turnaround — or never, if the bus
            // was not free for it in time.
            // ---------------------------------------------------------
            // `turn` counts the bus's idle clocks whether or not an answer
            // is waiting, so the turnaround is measured from the pair and
            // not from when the answer was decided.
            if (!line_idle)              turn <= 7'd0;
            else if (turn != TURNAROUND) turn <= turn + 7'd1;

            if (pending && !pkt) begin
                age <= age + 8'd1;
                if (age == ANSWER_LIMIT) begin
                    pending  <= 1'b0;
                    in_await <= 1'b0;
                end else if (!tx_busy && line_idle && turn == TURNAROUND) begin
                    pending  <= 1'b0;
                    tx_start <= 1'b1;
                    tx_pid   <= pend_pid;
                    tx_with  <= pend_with;
                    tx_len   <= pend_with ? pend_len : 7'd0;
                end
            end

            // ---------------------------------------------------------
            // No bus: a reset, RUN low, or no transceiver.
            // ---------------------------------------------------------
            if (usb_off) begin
                adr      <= 7'd0;
                o_arm    <= 2'b00;
                o_full   <= 2'b00;
                o_stall  <= 2'b00;
                o_tog    <= 2'b00;
                i_arm    <= 2'b00;
                i_stall  <= 2'b00;
                i_tog    <= 2'b00;
                o_rp0    <= 7'd0;
                o_rp1    <= 7'd0;
                i_wp0    <= 7'd0;
                i_wp1    <= 7'd0;
                expect   <= X_NONE;
                take     <= 1'b0;
                in_await <= 1'b0;
                pending  <= 1'b0;
            end

            pend_d <= (pend_d & ~clr_d) | set_d;
            pend_s <= (pend_s & ~clr_s) | set_s;
            heard  <= (heard & ~clr_h) | pkt;

            irq_data_q  <= |(pend_d & en_d);
            irq_state_q <= |(pend_s & en_s);
        end
    end
endmodule
