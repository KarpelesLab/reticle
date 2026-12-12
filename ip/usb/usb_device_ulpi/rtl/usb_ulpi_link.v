// usb_ulpi_link — the Link half of a ULPI bus: bytes to and from a USB
// transceiver that does the line work itself.
//
// What it does
//   ULPI (UTMI+ Low Pin Interface, revision 1.1) puts a USB 2.0
//   transceiver behind twelve pins: a 60 MHz clock, eight bidirectional
//   data lines and the three control signals `dir`, `nxt` and `stp`.
//   This module is the Link end of that bus. It replaces `usb_fs_rx` and
//   `usb_fs_tx` — NRZI, bit stuffing, SYNC, the EOP and the serialiser
//   are the transceiver's, in silicon — and presents `usb_ctrl_ep` the
//   same byte-level interface, so the device above it is the same
//   device. `ip/usb/usb_device_ulpi/README.md` states the protocol this was
//   written from, fact by fact, with the confidence of each and the
//   section of the specification it came from.
//
//   Bus ownership. `dir` is the transceiver's. While it is low the Link
//   drives the data bus — 8'h00, the idle NOOP command, when it has
//   nothing to say — and while it is high the transceiver drives it.
//   Every change of `dir` costs a turnaround cycle in which neither end
//   drives and whose content is undefined and must be ignored (§2.3.1),
//   so `ulpi_data_oe` is low both while `dir` is high and in the first
//   cycle after it falls, and a byte from the transceiver is believed
//   only when `dir` was already high in the cycle before it.
//
//   Starting up. The transceiver's reset pin is held (`ulpi_rst_n` low)
//   for RESET_CYCLES and released, and then four register transactions
//   go by:
//
//     Function Control ← 0x65   the reset §3.5 asks the Link to perform,
//                               and with it XcvrSelect = 01 (full
//                               speed), TermSelect = 1 (the 1.5 kOhm
//                               pull-up on D+ that tells the host a
//                               full-speed device is attached) and
//                               SuspendM = 1 (powered)
//     VENDOR_ADDR      ← ...    one register of the transceiver's own, if
//                               the board needs one, and read back. Off by
//                               default; the parameter says what it is for
//     OTG Control      ← 0x00   the 15 kOhm pull-downs off: they are a
//                               host's, and this is a peripheral
//     Function Control ← 0x45   the same settings with the reset bit
//                               clear, in case the reset took the
//                               register with it
//     Function Control read     which must read back 0x45
//     Debug read                LineState, so the Link knows where the
//                               bus is before anything changes on it —
//                               read again while it still says SE0,
//                               because the pull-up the write above just
//                               connected takes milliseconds to charge
//                               the pair and the first answer is the line
//                               on its way up
//
//   `phy_ready` waits for all of that; a readback that is not what was
//   written starts again from the OTG Control write. A transceiver that asserts
//   `dir` in the middle of a transaction aborts it, and the Link retries
//   that transaction when the bus is idle, which is what §3.8.3.1 asks
//   for.
//
//   Receiving. A receive command — `dir` high, `nxt` low — carries
//   LineState, VbusState, RxActive, RxError and ID. `dir` and `nxt`
//   asserted together out of an idle bus is the start of a packet, and
//   from then on every cycle with `nxt` high is a byte of it: the PID
//   first, then the payload and the CRC16, which `usb_ctrl_ep` checks.
//   The packet is over when a receive command says RxActive is 0 or
//   `dir` falls, whichever comes first (§3.8.2.4). A packet in which
//   RxError was ever set never reaches `rx_eop`, so the device ignores
//   it and the host retries.
//
//   Transmitting. The Link drives a transmit command — 8'b0100_pppp, the
//   command code and the PID — and holds it until `nxt`. Then the
//   payload, a byte per `nxt`, then the CRC16 low byte and high byte,
//   then `stp` for one cycle with 8'h00 on the bus. A packet with no
//   payload at all — an ACK, a NAK, a STALL — is the transmit command
//   and `stp`. The transceiver prepends the SYNC field, works the PID's
//   check nibble out of the four bits it was given, and appends the EOP.
//   If `dir` rises in the middle of a transmit the packet is abandoned
//   where it stands, because the bus is no longer the Link's: the host
//   sees no answer and asks again.
//
//   Bus reset. LineState comes from receive commands, and the
//   transceiver sends one whenever it changes. SE0 held for SE0_CYCLES —
//   2.5 us at 60 MHz — is a bus reset, **once the pair has been seen
//   somewhere other than SE0**: a device that has only ever read SE0 has
//   not been reset by anybody, it has a pull-up that is still charging or
//   an empty socket, and since a transceiver reports LineState only when
//   it changes there would be nothing to end a reset called from that.
//   `line_idle` is the bus at J with no packet in progress, which is what
//   `usb_ctrl_ep` times its answer from.
//
//   Attaching. With `SOFT_CONNECT` set, `connect` is whether the 1.5 kOhm
//   pull-up is on, and it may change at any time. High, Function Control holds 0x45 as above. Low, it
//   holds 0x49 — the same speed with OpMode = 01, "non-driving", and
//   TermSelect = 0 — which takes the pull-up off and lets go of the pair,
//   so a host sees nothing in the socket while the transceiver stays
//   configured and goes on sending receive commands: `vbus_state` and
//   `linestate` are still news. The start-up writes whichever `connect`
//   asks for when the reset pin is released (0x69 and 0x49 instead of 0x65
//   and 0x45, and one LineState read instead of a wait for the pull-up),
//   and a change after `phy_ready` is one more register write, made from an
//   idle bus and made again if the transceiver takes the bus in the middle
//   of it. `SOFT_CONNECT = 0`, the default, is a device that is always
//   attached: `connect` is not looked at and none of this is built. While the pull-up is off SE0
//   is not a bus reset: nobody is there to be reset.
//
//   `vbus_state` and `linestate` are the two fields of the last receive
//   command (ULPI 1.1 Table 7): VbusState is 00 below SessEnd, 01 between
//   SessEnd and SessValid, 10 at SessValid and 11 at VbusValid; LineState
//   has D+ in bit 0. `vbus_state` is 00 until the receive command a
//   transceiver sends after its reset, and `linestate` moves with every
//   packet, the Link's own included.
//
// What it does not do
//   Full speed only. High speed needs the chirp handshake (§3.8.5.1) and
//   a device that answers inside 1 to 14 interface clocks instead of 7 to
//   18 (Table 10); low speed needs the transceiver told about preambles.
//   Neither is here.
//
//   No suspend and no low power mode, so SuspendM is left set and the
//   60 MHz clock runs always. That is the arrangement a board wants when
//   the Link is the clock source: in ULPI's input clock mode (§3.7.1.2)
//   the transceiver drives its internal PLL from the Link's clock, and
//   nothing here ever stops it.
//
//   Sixty-four bytes of payload at most, which is the largest a
//   full-speed endpoint of any type may declare and is what the seven-bit
//   `tx_len` holds; `usb_fs_tx`'s header states why seven and not six or
//   ten. No ID handling and no session: a receive command's ID bit is read
//   and dropped, and VbusState is reported and nothing here acts on it, so
//   whether a device attaches without VBUS is whatever drives `connect`.
//   No extended register set, no interrupt enable
//   registers, and no transmit error injection (§3.8.2.3). Nothing asserts
//   `stp` to abort the transceiver (§3.8.4.2); there is no babbling port to
//   shut down when every packet this device sends is a length the endpoint
//   above it decided before the first byte went out.
//
//   Nothing waits for the receive command that reports the end of the
//   Link's *own* packet on the wire before accepting another `tx_start`,
//   which §3.8.2.2 asks a Link to do. `tx_busy` falls with the `stp` that
//   ends a packet, not with the transceiver's report of its end of
//   packet, so a device with something to say the instant after one
//   answer could start a second packet while the first is still going
//   out. `usb_ctrl_ep` cannot: it answers one host packet at a time and
//   has nothing more to send until the host has heard the last answer.
//   Anything with an endpoint that streams would have to add the wait.
//
//   The data bus is split into `ulpi_data_i`, `ulpi_data_o` and
//   `ulpi_data_oe`, as every bidirectional pin in this library is; the
//   three-state buffers belong to the top of the design.
module usb_ulpi_link #(
    // Cycles the transceiver's reset pin is held, and then the cycles of
    // an idle bus waited out before the first transaction. 5 us at
    // 60 MHz.
    parameter RESET_CYCLES = 300,
    // Cycles of SE0 that make a bus reset. 2.5 us at 60 MHz.
    parameter SE0_CYCLES   = 150,
    // How many times the start-up re-reads the Debug register while it
    // still says SE0 before giving up and going on anyway.
    //
    // This is not a guess. The 1.5 kOhm pull-up that `TermSelect` connects
    // has to charge the pair against a host's two 15 kOhm pull-downs and
    // the capacitance of a cable, and until it has, a transceiver's
    // LineState is **SE0** and not J. Measured on a Great Scott Gadgets
    // Cynthion r1.4 against a Microchip transceiver: five microseconds
    // after the write that sets `TermSelect`, the Debug register reads
    // `00h`; a few milliseconds later it reads `01h`. A single read is
    // therefore not a reading of anything, which is what this block used
    // to do and what `docs/fpga-trellis.md` records finding out.
    //
    // Each attempt is a whole register read, about a dozen clocks, so
    // 40 000 of them is roughly eight milliseconds at 60 MHz.
    parameter LINE_TRIES   = 40000,
    // One transceiver register outside ULPI, written before anything a
    // host can see and read back before the sequence goes on. `6'h00`
    // disables it, which is the default: address 00h is Vendor ID Low,
    // read-only in every ULPI transceiver, so it can never be a write
    // this was asked for.
    //
    // ULPI 1.1 §4.1 reserves the immediate addresses 30h to 3Fh for the
    // transceiver's own registers and says nothing whatever about what is
    // in them. What is in them can nevertheless decide whether a device
    // works at all: a board may **exchange DP and DM between the
    // transceiver and its connector** to keep the pair from crossing over
    // in the layout, and then a bit in one of those registers is what
    // tells the transceiver about it. A Link with that bit unwritten
    // presents its pull-up on the wire the host calls D- and is detected
    // as a low-speed device it is not; every packet after that is
    // inverted. No value of Function Control can undo it, which is why
    // this is here and not a mode.
    //
    // It goes **after** the transceiver's own reset and **before** the
    // writes a host can see, so the 1.5 kOhm pull-up is never connected to
    // the wrong pin even for a moment.
    parameter [5:0] VENDOR_ADDR = 6'h00,
    parameter [7:0] VENDOR_DATA = 8'h00,
    // 1: the pull-up follows `connect`. 0: the device is attached from the
    // start-up on and `connect` is ignored, which is every device whose
    // pull-up nothing above it needs to control.
    parameter       SOFT_CONNECT = 0
) (
    input  wire       clk,
    input  wire       rst_n,

    // The ULPI bus.
    input  wire       ulpi_dir,
    input  wire       ulpi_nxt,
    input  wire [7:0] ulpi_data_i,
    output wire [7:0] ulpi_data_o,
    output wire       ulpi_data_oe,
    output wire       ulpi_stp,
    output wire       ulpi_rst_n,

    // The pull-up on D+ when `SOFT_CONNECT` is set: high attaches, low
    // detaches. Ignored otherwise; tie it high.
    input  wire       connect,
    // The last receive command's VbusState and LineState.
    output wire [1:0] vbus_state,
    output wire [1:0] linestate,

    // The bytes of a received packet.
    output wire [7:0] rx_data,
    output wire       rx_valid,
    output wire       rx_eop,
    output wire       rx_active,
    output wire       line_idle,
    output wire       bus_reset,

    // One packet out.
    input  wire       tx_start,
    input  wire [3:0] tx_pid,
    input  wire       tx_with_data,
    input  wire [6:0] tx_len,
    output wire [6:0] tx_index,
    input  wire [7:0] tx_byte,
    output wire       tx_busy,

    // The register sequence is done and the transceiver agreed with it.
    output wire       phy_ready
);
    // Transmit command codes: the top two bits of the byte.
    localparam [1:0] CMD_TX   = 2'b01;
    localparam [1:0] CMD_REGW = 2'b10;
    localparam [1:0] CMD_REGR = 2'b11;

    // The registers this block touches, and what a full-speed peripheral
    // wants in them.
    localparam [5:0] REG_FUNC_CTRL   = 6'h04;
    localparam [5:0] REG_OTG_CTRL    = 6'h0A;
    localparam [5:0] REG_DEBUG       = 6'h15;
    localparam [7:0] FUNC_CTRL_FS    = 8'h45;
    // Detached: OpMode = 01 (non-driving) and TermSelect = 0, at the same
    // speed. ULPI 1.1 Table 41 has every termination and the pull-up off
    // in non-driving mode whatever the other two fields say.
    localparam [7:0] FUNC_CTRL_OFF   = 8'h49;
    // Function Control's Reset bit (§3.5), set in the first write.
    localparam [7:0] FUNC_CTRL_RST   = 8'h20;
    localparam [7:0] OTG_CTRL_DEV    = 8'h00;

    // Line states as LineState(1:0) of a receive command: bit 0 is D+.
    localparam [1:0] LINE_SE0 = 2'b00;
    localparam [1:0] LINE_J   = 2'b01;

    // Receive events: bits 5:4 of a receive command.
    localparam [1:0] RX_IDLE  = 2'b00;
    localparam [1:0] RX_ON    = 2'b01;
    localparam [1:0] RX_ERROR = 2'b11;

    // The bus states of the Link.
    localparam [3:0] S_RESET    = 4'd0;   // the reset pin held low
    localparam [3:0] S_SETTLE   = 4'd1;   // out of reset, bus idle
    localparam [3:0] S_NEXT     = 4'd2;   // one idle cycle between steps
    localparam [3:0] S_WR_CMD   = 4'd3;   // a register write: the command
    localparam [3:0] S_WR_DATA  = 4'd4;   // the byte
    localparam [3:0] S_WR_STP   = 4'd5;   // the stop that ends it
    localparam [3:0] S_WAIT_RST = 4'd6;   // the reset the transceiver runs
    localparam [3:0] S_RD_CMD   = 4'd7;   // a register read: the command
    localparam [3:0] S_RD_TURN  = 4'd8;   // the turnaround cycle
    localparam [3:0] S_RD_DATA  = 4'd9;   // the byte the transceiver drives
    localparam [3:0] S_READY    = 4'd10;  // idle, waiting for a packet
    localparam [3:0] S_TX_CMD   = 4'd11;  // the transmit command
    localparam [3:0] S_TX_DATA  = 4'd12;  // the payload
    localparam [3:0] S_TX_CRC0  = 4'd13;  // the CRC16, low byte
    localparam [3:0] S_TX_CRC1  = 4'd14;  // the CRC16, high byte

    // The steps of the start-up sequence. The two vendor steps are skipped
    // outright when `VENDOR_ADDR` is zero, which is the default: a Link
    // that has no board-specific register to write has none of this.
    localparam [3:0] I_RESET = 4'd0;      // Function Control <- 0x65
    localparam [3:0] I_WAIT  = 4'd1;      // wait out the reset
    localparam [3:0] I_VEND  = 4'd2;      // VENDOR_ADDR <- VENDOR_DATA
    localparam [3:0] I_VCHK  = 4'd3;      // read that back
    localparam [3:0] I_OTG   = 4'd4;      // OTG Control <- 0x00
    localparam [3:0] I_FUNC  = 4'd5;      // Function Control <- 0x45
    localparam [3:0] I_CHECK = 4'd6;      // read it back
    localparam [3:0] I_LINE  = 4'd7;      // read Debug for LineState
    localparam [3:0] I_DONE  = 4'd8;
    // Not a step of the start-up: Function Control written again because
    // `connect` changed after it.
    localparam [3:0] I_CONN  = 4'd9;

    // Whether there is a vendor register to write at all.
    localparam VENDOR_EN = (VENDOR_ADDR != 6'h00);

    reg [3:0]  state;
    reg [3:0]  step;
    reg [7:0]  data_out;
    reg        stp_q;
    reg        rst_q;
    reg [15:0] wait_cnt;
    reg        seen_dir;

    // The previous cycle's `dir`, which is what says whether this cycle
    // is a turnaround.
    reg        dir_q;

    reg [7:0]  rx_data_q;
    reg        rx_valid_q;
    reg        rx_eop_q;
    reg        rx_active_q;
    reg        rx_error_q;
    // A byte of this packet has been delivered. A packet is bytes: the PID
    // is always the first of them, so a receive that produced none was never
    // a packet and must not produce the end of one.
    reg        rx_any;
    reg [1:0]  line_state;
    reg [7:0]  se0_cnt;
    reg        ready_q;
    // The pair has been seen somewhere other than SE0, so there is a bus
    // for a host to reset. Before that, SE0 is a pair nobody is driving.
    reg        seen_line;
    // What Function Control was last written for, attached or not, and the
    // value a write in progress is carrying.
    reg        conn_q;
    reg        conn_w;
    reg [1:0]  vbus_q;
    // Attempts at the start-up's Debug register read, while it says SE0.
    reg [15:0] line_tries;

    reg [6:0]  idx;
    reg [6:0]  len_q;
    reg        with_data_q;
    reg [15:0] crc;

    // This cycle's bus content is the transceiver's, and not a
    // turnaround, only if `dir` was high in the cycle before it too.
    wire phy_drives = ulpi_dir & dir_q;
    wire dir_rose   = ulpi_dir & ~dir_q;
    wire dir_fell   = ~ulpi_dir & dir_q;
    wire bus_ours   = ~ulpi_dir & ~dir_q;

    // The three states in which `dir` high is expected rather than an
    // abort: the transceiver's own reset, and a register read.
    wire expect_dir = (state == S_WAIT_RST) | (state == S_RD_TURN)
                    | (state == S_RD_DATA);

    assign ulpi_data_o  = data_out;
    // **The Link drives the bus whenever `dir` is low, including the cycle
    // `dir` falls in.** ULPI 1.1 §2.3.1 wants `dir` "wired straight to the
    // output buffers" of both ends, which is this and not a cycle later,
    // and the transceiver's own datasheet says why the extra cycle is not
    // conservatism but a fault:
    //
    //   "When the USB334x sends a RXCMD the Link is required to drive the
    //    data bus back to idle at the end of the turn around cycle. If the
    //    Link does not drive the databus to idle the USB334x may take the
    //    information on the data bus as a TXCMD and transmit data on DP and
    //    DM until the Link asserts stop." ... "The pull downs are not strong
    //    enough to pull the data bus low after a ULPI RXCMD, the Link must
    //    drive the data bus to idle after DIR is de-asserted."
    //    — USB334x DS00002646A §6.5.4.1
    //
    // A receive command whose ID bit or `alt_int` bit is set is a byte with
    // bit 7 or bit 6 high, which is exactly a REGW, a REGR or a transmit
    // command; left floating on the bus for one cycle it is read back as
    // one. The receive side is unchanged and still believes a byte only
    // when `dir` was already high in the cycle before it, which is the half
    // of §2.3.1 that is about data and not about drivers.
    assign ulpi_data_oe = ~ulpi_dir;
    // `stp` is gated on `dir` for the same reason `ulpi_data_oe` is: while
    // the transceiver owns the bus, `stp` means "give it back" (ULPI 1.1
    // §3.8.4.2) and this Link never asks. It matters now that the `stp`
    // which ends a transmit is *held* rather than pulsed: a receive
    // starting in the middle of that wait would otherwise see one cycle of
    // it.
    assign ulpi_stp     = stp_q & ~ulpi_dir;
    assign ulpi_rst_n   = rst_q;

    assign rx_data   = rx_data_q;
    assign rx_valid  = rx_valid_q;
    assign rx_eop    = rx_eop_q;
    // **A packet is bytes.** `rx_active` is reported to the endpoint only
    // once a byte of the packet has actually been delivered, and not when a
    // receive command merely says RxActive.
    //
    // ULPI's RxActive is a statement about the *line*: "a packet is being
    // received". What an endpoint needs is a statement about the *bus*:
    // bytes are arriving, and this is the first of them. On a transceiver
    // whose full-speed receiver is not squelched while it transmits the two
    // come apart, because it reports RxActive for the Link's own packet —
    // measured on a Microchip USB3343: `rx_active` high for more than 1024
    // clocks, twenty times the longest packet a host sends here, and `dir`
    // held high across the join, so the host's ACK arrived inside a receive
    // that was already in progress. Its PID byte was then byte *k* of a
    // phantom packet instead of byte 0 of a handshake, `usb_ctrl_ep` filed
    // it as payload, and the data stage never advanced: the same packet went
    // out again with the same toggle for ever and the host's transfer died
    // of a five second timeout.
    //
    // ULPI 1.1 does not forbid any of that. §3.8.1.3 says only that a
    // receive command "contains the status that is current at the time the
    // RX CMD is sent", and §3.8.2.2 that the changes during a transmit are
    // "replaced with a single RX CMD update that is sent at the end of the
    // USB transmit" — nothing says what its RxEvent field must be. So a
    // Link must not take RxActive alone for a packet, and this one no longer
    // does.
    assign rx_active = rx_active_q & rx_any;
    assign line_idle = ready_q & ~(rx_active_q & rx_any)
                     & (line_state == LINE_J);
    assign bus_reset = (se0_cnt == SE0_CYCLES[7:0]);

    assign vbus_state = vbus_q;
    assign linestate  = line_state;

    // Function Control as the start-up wants it, and as a later change of
    // `connect` does.
    wire       attached   = (SOFT_CONNECT == 0) | conn_q;
    wire [7:0] func_start = attached ? FUNC_CTRL_FS : FUNC_CTRL_OFF;
    wire [7:0] func_conn  = conn_w ? FUNC_CTRL_FS : FUNC_CTRL_OFF;

    assign tx_index  = idx;
    assign tx_busy   = (state != S_READY) | ~bus_ours;
    assign phy_ready = ready_q;

    // What the current step of the start-up sequence asks for.
    reg       st_write;
    reg [5:0] st_addr;
    reg [7:0] st_data;

    always @(*) begin
        case (step)
            I_RESET: begin st_write = 1'b1; st_addr = REG_FUNC_CTRL; st_data = func_start | FUNC_CTRL_RST; end
            I_VEND:  begin st_write = 1'b1; st_addr = VENDOR_ADDR;   st_data = VENDOR_DATA;    end
            I_VCHK:  begin st_write = 1'b0; st_addr = VENDOR_ADDR;   st_data = 8'h00;          end
            I_OTG:   begin st_write = 1'b1; st_addr = REG_OTG_CTRL;  st_data = OTG_CTRL_DEV;   end
            I_FUNC:  begin st_write = 1'b1; st_addr = REG_FUNC_CTRL; st_data = func_start;     end
            I_CHECK: begin st_write = 1'b0; st_addr = REG_FUNC_CTRL; st_data = 8'h00;          end
            I_LINE:  begin st_write = 1'b0; st_addr = REG_DEBUG;     st_data = 8'h00;          end
            default: begin st_write = 1'b0; st_addr = 6'h00;         st_data = 8'h00;          end
        endcase
        // Outside the case, so that without `SOFT_CONNECT` nothing at all
        // is built for a step that is never taken.
        if (SOFT_CONNECT != 0 && step == I_CONN) begin
            st_write = 1'b1;
            st_addr  = REG_FUNC_CTRL;
            st_data  = func_conn;
        end
    end

    wire [7:0] st_cmd = st_write ? {CMD_REGW, st_addr} : {CMD_REGR, st_addr};

    // The CRC16 of a data packet is the Link's work: ULPI gives the
    // transceiver the SYNC field and the EOP and nothing else.
    function [15:0] crc16_byte;
        input [15:0] c;
        input [7:0]  d;
        integer      i;
        reg   [15:0] r;
        begin
            r = c;
            for (i = 0; i < 8; i = i + 1)
                r = (r[0] ^ d[i]) ? ((r >> 1) ^ 16'hA001) : (r >> 1);
            crc16_byte = r;
        end
    endfunction

    wire [15:0] crc_next  = crc16_byte(crc, data_out);
    wire        last_byte = (idx == len_q);

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state       <= S_RESET;
            step        <= I_RESET;
            data_out    <= 8'h00;
            stp_q       <= 1'b0;
            rst_q       <= 1'b0;
            wait_cnt    <= 16'd0;
            seen_dir    <= 1'b0;
            dir_q       <= 1'b0;
            rx_data_q   <= 8'h00;
            rx_valid_q  <= 1'b0;
            rx_eop_q    <= 1'b0;
            rx_active_q <= 1'b0;
            rx_error_q  <= 1'b0;
            rx_any      <= 1'b0;
            line_state  <= LINE_SE0;
            se0_cnt     <= 8'd0;
            seen_line   <= 1'b0;
            conn_q      <= 1'b0;
            conn_w      <= 1'b0;
            vbus_q      <= 2'b00;
            line_tries  <= 16'd0;
            ready_q     <= 1'b0;
            idx         <= 7'd0;
            len_q       <= 7'd0;
            with_data_q <= 1'b0;
            crc         <= 16'hFFFF;
        end else begin
            dir_q      <= ulpi_dir;
            rx_valid_q <= 1'b0;
            rx_eop_q   <= 1'b0;
            stp_q      <= 1'b0;

            // -------------------------------------------------------------
            // What the transceiver said. Nothing on the bus is believed
            // until the start-up sequence is over, since a transceiver
            // being reset drives it with whatever it likes (§3.5).
            // -------------------------------------------------------------
            if (ready_q) begin
                if (dir_rose && ulpi_nxt) begin
                    // `dir` and `nxt` together out of an idle bus: a
                    // packet is starting. This cycle is the turnaround
                    // and carries nothing.
                    rx_active_q <= 1'b1;
                    rx_error_q  <= 1'b0;
                    rx_any      <= 1'b0;
                end else if (phy_drives) begin
                    if (ulpi_nxt) begin
                        rx_data_q  <= ulpi_data_i;
                        rx_valid_q <= 1'b1;
                        rx_any     <= 1'b1;
                    end else begin
                        // A receive command.
                        line_state <= ulpi_data_i[1:0];
                        case (ulpi_data_i[5:4])
                            RX_ON: begin
                                // A packet announced by a receive command
                                // rather than by `dir` and `nxt` together
                                // starts just as clean: RxError belongs to
                                // the packet it was reported in (ULPI 1.1
                                // §3.8.2.5) and must not be carried into
                                // the next one, which is what this used to
                                // do.
                                if (!rx_active_q) begin
                                    rx_error_q <= 1'b0;
                                    rx_any     <= 1'b0;
                                end
                                rx_active_q <= 1'b1;
                            end
                            RX_ERROR: begin
                                rx_active_q <= 1'b1;
                                rx_error_q  <= 1'b1;
                            end
                            RX_IDLE: begin
                                if (rx_active_q && rx_any && !rx_error_q)
                                    rx_eop_q <= 1'b1;
                                rx_active_q <= 1'b0;
                                rx_error_q  <= 1'b0;
                                rx_any      <= 1'b0;
                            end
                            default: begin
                                // 2'b10 is host disconnect, which a
                                // peripheral must ignore (Table 7).
                            end
                        endcase
                    end
                end
                if (dir_fell) begin
                    // **The other way a packet ends, and it ends whatever
                    // the Link thought was going on**: "The Link considers a
                    // packet to be completed when the RX CMD byte shows
                    // RxActive is set to 0b, or `dir` is de-asserted,
                    // whichever occurs first" (ULPI 1.1 §3.8.2.4). The
                    // transceiver has given the bus back, so whatever it was
                    // delivering is over.
                    //
                    // This used to be `dir_fell && rx_active_q`, and the two
                    // words cost a device that could be heard and could not
                    // listen. A receive command that reports RxActive **out
                    // of an idle bus** — and a transceiver whose full-speed
                    // receiver is not squelched while it transmits reports
                    // the Link's own packet that way — sets `rx_active_q` on
                    // the very edge `dir` falls on. The old condition read
                    // the register's *old* value, still zero, so it cleared
                    // nothing; and nothing could afterwards, because `dir`
                    // had already fallen and there was no packet left to
                    // close. `rx_active` then sat high with no packet on the
                    // pair: `line_idle` false, so `usb_ctrl_ep` could never
                    // answer another token, and its byte counter never
                    // restarted, so the host's ACK was filed as payload
                    // instead of read as a handshake. Measured on a
                    // Microchip USB3343 on a Cynthion: `rx_active` high for
                    // over 1024 clocks — twenty times the longest packet a
                    // host sends here — with `D2h`, an ACK's PID, arriving
                    // on the bus and going nowhere. The data stage never
                    // advanced, the same packet went out again with the same
                    // toggle for ever, and the host's transfer died of a
                    // five second timeout: `device descriptor read/64,
                    // error -110`.
                    if (rx_active_q && rx_any && !rx_error_q) rx_eop_q <= 1'b1;
                    rx_active_q <= 1'b0;
                    rx_error_q  <= 1'b0;
                    rx_any      <= 1'b0;
                end
            end

            // VbusState, from every receive command — and from the start-up's
            // too, from the transceiver's own reset on. Nothing else of a
            // receive command is believed that early, but this has to be: a
            // transceiver reports VBUS when it *changes*, the one command
            // that says where it stands is the one "sent immediately" after
            // the reset (ULPI 1.1 §3.5), and a Link that dropped it would
            // report no VBUS on a powered socket until the cable was pulled.
            // What the bus carries *during* that reset is anything at all,
            // and is taken too: the command after it is the last byte before
            // `dir` falls, so it is what is left standing. A byte with `nxt`
            // low is a receive command unless a register read is being
            // answered.
            if (phy_drives && !ulpi_nxt
                    && state != S_RD_TURN && state != S_RD_DATA
                    && (ready_q || (state != S_RESET && step != I_RESET)))
                vbus_q <= ulpi_data_i[3:2];

            // SE0 held long enough is the host resetting the bus — but
            // only once there has been a bus. A device that has just
            // connected its own pull-up reads SE0 because the pair has not
            // charged yet, and one with nothing in the socket reads SE0 for
            // ever; neither is a host holding a reset down, and calling them
            // one leaves `bus_reset` asserted with nothing able to end it,
            // since a transceiver sends a receive command only when
            // LineState *changes*.
            //
            // And only while this end's pull-up is on: with it off the pair
            // is the host's pull-downs and nothing else, and what was seen
            // before the detach says nothing about the next attach.
            if (!attached)                   seen_line <= 1'b0;
            else if (line_state != LINE_SE0) seen_line <= 1'b1;
            if (line_state != LINE_SE0 || !ready_q || !seen_line) se0_cnt <= 8'd0;
            else if (se0_cnt != SE0_CYCLES[7:0]) se0_cnt <= se0_cnt + 8'd1;

            // -------------------------------------------------------------
            // What the Link drives.
            // -------------------------------------------------------------
            if (state == S_RESET) begin
                // The reset pin is timed on its own; the bus does not
                // come into it.
                if (wait_cnt == RESET_CYCLES[15:0]) begin
                    rst_q    <= 1'b1;
                    wait_cnt <= 16'd0;
                    state    <= S_SETTLE;
                    // What the start-up writes is what `connect` asks for
                    // now; a change after this is `I_CONN`'s.
                    conn_q   <= connect;
                end else begin
                    wait_cnt <= wait_cnt + 16'd1;
                end
            end else if (ulpi_dir && !expect_dir) begin
                // The bus is the transceiver's. Whatever was in flight is
                // aborted where it stands, and `stp` stays low, since the
                // transceiver would read it as an order to give up the
                // bus (§3.8.4.2).
                data_out <= 8'h00;
                case (state)
                    S_SETTLE, S_NEXT, S_READY: begin
                        // Nothing was in flight.
                    end
                    default: begin
                        // A transmit is dropped and the host asks again;
                        // a register transaction is retried, since `step`
                        // has not moved on.
                        state <= ready_q ? S_READY : S_NEXT;
                    end
                endcase
            end else begin
                case (state)
                    S_SETTLE: begin
                        // Out of reset with the bus ours for long enough.
                        if (wait_cnt == RESET_CYCLES[15:0]) begin
                            wait_cnt <= 16'd0;
                            state    <= S_NEXT;
                        end else begin
                            wait_cnt <= wait_cnt + 16'd1;
                        end
                    end
                    S_NEXT: begin
                        // One idle cycle, then whatever the step wants.
                        wait_cnt <= 16'd0;
                        seen_dir <= 1'b0;
                        if (step == I_WAIT) begin
                            state <= S_WAIT_RST;
                        end else if (step == I_DONE) begin
                            ready_q <= 1'b1;
                            state   <= S_READY;
                        end else if (!VENDOR_EN && (step == I_VEND
                                                 || step == I_VCHK)) begin
                            // No board-specific register: the two steps
                            // for one are not there at all.
                            step <= step + 4'd1;
                        end else begin
                            data_out <= st_cmd;
                            state    <= st_write ? S_WR_CMD : S_RD_CMD;
                        end
                    end
                    S_WR_CMD: begin
                        if (ulpi_nxt) begin
                            data_out <= st_data;
                            state    <= S_WR_DATA;
                        end
                    end
                    S_WR_DATA: begin
                        if (ulpi_nxt) begin
                            data_out <= 8'h00;
                            stp_q    <= 1'b1;
                            state    <= S_WR_STP;
                        end
                    end
                    S_WR_STP: begin
                        if (SOFT_CONNECT != 0 && step == I_CONN) begin
                            // The write `connect` asked for after the
                            // start-up, and nothing follows it.
                            conn_q <= conn_w;
                            step   <= I_DONE;
                        end else begin
                            step   <= step + 4'd1;
                        end
                        state <= S_NEXT;
                    end
                    S_WAIT_RST: begin
                        // §3.5: the transceiver asserts `dir` while it
                        // resets its core and lets go when it is done.
                        if (ulpi_dir) seen_dir <= 1'b1;
                        if (seen_dir && !ulpi_dir) begin
                            step  <= step + 4'd1;
                            state <= S_NEXT;
                        end else if (wait_cnt == RESET_CYCLES[15:0]) begin
                            // It never took the bus. Carry on anyway: the
                            // readback at the end is what decides.
                            step  <= step + 4'd1;
                            state <= S_NEXT;
                        end else begin
                            wait_cnt <= wait_cnt + 16'd1;
                        end
                    end
                    S_RD_CMD: begin
                        if (ulpi_nxt) begin
                            data_out <= 8'h00;
                            state    <= S_RD_TURN;
                        end
                    end
                    S_RD_TURN: begin
                        if (dir_rose && ulpi_nxt) begin
                            // A USB receive took the bus instead, which
                            // it may do in any cycle (§3.8.3.2): retry.
                            state <= S_NEXT;
                        end else if (dir_rose) begin
                            state <= S_RD_DATA;
                        end else if (wait_cnt == 16'd3) begin
                            // No answer at all.
                            state <= S_NEXT;
                        end else begin
                            wait_cnt <= wait_cnt + 16'd1;
                        end
                    end
                    S_RD_DATA: begin
                        if (phy_drives && ulpi_nxt) begin
                            state <= S_NEXT;
                        end else if (phy_drives) begin
                            if (step == I_LINE) begin
                                // LineState, and it is read again while it
                                // says SE0: the pull-up this block has just
                                // connected takes milliseconds to charge the
                                // pair, so the first answer is the line on
                                // its way up and not where it ends. The
                                // retries are bounded, because a socket with
                                // no cable in it stays at SE0 for ever and
                                // `phy_ready` still has to come up — the
                                // guard on `se0_cnt` is what keeps that from
                                // being read as a bus reset.
                                line_state <= ulpi_data_i[1:0];
                                //
                                // With the pull-up off there is nothing to
                                // wait for: one read and on.
                                if (ulpi_data_i[1:0] != LINE_SE0 || !attached
                                        || line_tries == LINE_TRIES[15:0]) begin
                                    step <= I_DONE;
                                end else begin
                                    line_tries <= line_tries + 16'd1;
                                end
                                state      <= S_NEXT;
                            end else if (step == I_VCHK) begin
                                // The vendor register, read back. This is
                                // the one step of the sequence ULPI does
                                // not describe — the address and the byte
                                // come from a particular transceiver's
                                // datasheet — so it is believed only when
                                // it answers with what was written, and a
                                // part that has no such register goes round
                                // this loop for ever rather than attaching
                                // as something the board is not wired for.
                                if (ulpi_data_i == VENDOR_DATA) step <= I_OTG;
                                else                            step <= I_VEND;
                                state <= S_NEXT;
                            end else if (ulpi_data_i == func_start) begin
                                step  <= I_LINE;
                                state <= S_NEXT;
                            end else begin
                                // The transceiver did not take the
                                // settings: write them again.
                                step  <= I_OTG;
                                state <= S_NEXT;
                            end
                        end else if (!ulpi_dir) begin
                            state <= S_NEXT;
                        end
                    end
                    S_READY: begin
                        if (tx_start) begin
                            data_out    <= {CMD_TX, 2'b00, tx_pid};
                            len_q       <= tx_len;
                            with_data_q <= tx_with_data;
                            idx         <= 7'd0;
                            crc         <= 16'hFFFF;
                            state       <= S_TX_CMD;
                        end else if (SOFT_CONNECT != 0 && conn_q != connect) begin
                            // `connect` changed: Function Control again,
                            // from an idle bus. A packet to send comes
                            // first, and a transceiver that takes the bus
                            // in the middle of the write sends this state
                            // back here with `conn_q` as it was, so the
                            // write is made again.
                            conn_w   <= connect;
                            step     <= I_CONN;
                            data_out <= {CMD_REGW, REG_FUNC_CTRL};
                            state    <= S_WR_CMD;
                        end
                    end
                    S_TX_CMD: begin
                        if (ulpi_nxt) begin
                            if (!with_data_q) begin
                                // A handshake is the command and nothing
                                // else.
                                data_out <= 8'h00;
                                stp_q    <= 1'b1;
                                state    <= S_READY;
                            end else if (len_q == 7'd0) begin
                                // A zero-length data packet still carries
                                // the CRC16 of nothing, which is 0x0000.
                                data_out <= ~crc[7:0];
                                state    <= S_TX_CRC0;
                            end else begin
                                data_out <= tx_byte;
                                idx      <= 7'd1;
                                state    <= S_TX_DATA;
                            end
                        end
                    end
                    S_TX_DATA: begin
                        if (ulpi_nxt) begin
                            crc <= crc_next;
                            if (last_byte) begin
                                data_out <= ~crc_next[7:0];
                                state    <= S_TX_CRC0;
                            end else begin
                                data_out <= tx_byte;
                                idx      <= idx + 7'd1;
                            end
                        end
                    end
                    S_TX_CRC0: begin
                        if (ulpi_nxt) begin
                            data_out <= ~crc[15:8];
                            state    <= S_TX_CRC1;
                        end
                    end
                    default: begin
                        // S_TX_CRC1, the last byte of the packet: `stp` for
                        // one cycle with 8'h00 on the bus ends it.
                        if (ulpi_nxt) begin
                            data_out <= 8'h00;
                            stp_q    <= 1'b1;
                            state    <= S_READY;
                        end
                    end
                endcase
            end
        end
    end
endmodule
