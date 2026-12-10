// trng_measure — `trng` on a Digilent Basys 3 (XC7A35T, 100 MHz), with a
// 2 Mbaud serial port to read its raw samples, its conditioned output and
// its registers out to a host, for the SP 800-90B entropy estimate
// (ip/crypto/trng/README.md, "Measuring a part"; the host's side is
// ip/crypto/trng/tools/trng_capture.py). Not part of the package's
// sources.
//
// SAFETY. This board's ball N2 (JXADC4) switches somebody's device's
// 3.3 V supply through a relay (docs/card-bench.md). This design drives
// `vcc_en` on N2 LOW from configuration onward and has nothing that can
// raise it; the card's other three balls (J3, L3, M2) are not used and not
// constrained. trng_measure.rcf has the pins.
//
// The protocol, host to board, 8N1 at 2 000 000 baud (50 clocks a bit):
//
//   'D' lo hi             DIV = {hi, lo}                       -> 'k'
//   'W' b0 b1 b2 b3       CTRL = b0..b3 (little-endian)        -> 'k'
//   'S'                   -> 'S', then the fourteen registers 0x00..0x34
//                            as little-endian words; DATA and RAW (0x1C,
//                            0x20) are sent as zero, not read, because a
//                            read consumes them
//   'R' n0 n1 n2 n3       stream n raw samples (n a multiple of 8) from
//                         the `raw`/`raw_valid` port: -> 'R', n/8 bytes,
//                         each the next eight samples with the earliest
//                         in bit 0, then one status byte: 0, or 1 if a
//                         byte was dropped because the buffer was full (the
//                         samples are then not consecutive). The port runs
//                         whatever the TRNG's mode; at 2 Mbaud the link
//                         carries 1.6 Mbit/s, so DIV >= 63 keeps up, and a
//                         64 KiB buffer absorbs the rest for a while
//   'B'                   a burst: 262 144 consecutive samples into the
//                         buffer at whatever DIV is, nothing sent until it
//                         is full: -> 'B', 32 768 bytes as for 'R'
//   'X' n0..n3 s0 s1      a restart (SP 800-90B §3.1.4): CTRL = 0, 4096
//                         clocks, CTRL = EN, then s samples passed over and n
//                         captured: -> 'X', n/8 bytes and a status byte, as
//                         'R'. Everything after the first CTRL write is
//                         locked to the clock, so every restart samples the
//                         rings at the same clocks after they start; only
//                         their jitter can make two restarts differ
//   'C' n0 n1             n conditioned words from DATA: each 'w' and four
//                         bytes, little-endian, after STATUS.READY; an 'e'
//                         ends it early if STATUS.ERROR is set
//
// LED 0 blinks while the design runs; LED 1 is lit while a capture runs.
module trng_measure #(
    // 1 only in its testbench: the simulation stand-in. NOT ENTROPY.
    parameter STANDIN_NOT_ENTROPY = 0
) (
    input  wire       clk,
    input  wire       uart_rx_pin,
    output wire       uart_tx_pin,
    // N2: the relay of somebody's device. Always low.
    output wire       vcc_en,
    output wire [1:0] led
);
    assign vcc_en = 1'b0;

    reg [3:0] por = 4'd0;
    always @(posedge clk) if (por != 4'hF) por <= por + 4'd1;
    wire rst_n = por == 4'hF;

    // -----------------------------------------------------------------
    // The TRNG and its bus
    // -----------------------------------------------------------------
    reg         req, we;
    reg  [11:0] addr;
    reg  [63:0] wdata;
    reg  [7:0]  be;
    wire [63:0] rdata;
    wire        ready;
    wire        raw, raw_valid;

    trng #(
        .SAMPLE_DIV          (64),
        .STANDIN_NOT_ENTROPY (STANDIN_NOT_ENTROPY)
    ) u_trng (
        .clk       (clk),
        .rst_n     (rst_n),
        .req       (req),
        .we        (we),
        .addr      (addr),
        .wdata     (wdata),
        .be        (be),
        .rdata     (rdata),
        .ready     (ready),
        .irq       (),
        .seed      (),
        .seed_rd   (1'b0),
        .raw       (raw),
        .raw_valid (raw_valid)
    );

    // -----------------------------------------------------------------
    // The serial port
    // -----------------------------------------------------------------
    reg  [7:0] tx_data;
    reg        tx_valid;
    wire       tx_ready;
    wire [7:0] rx_data;
    wire       rx_valid;

    uart_tx #(.CLK_DIV (50)) u_tx (
        .clk      (clk),
        .rst_n    (rst_n),
        .div      (16'd0),
        .tx_data  (tx_data),
        .tx_valid (tx_valid),
        .tx_ready (tx_ready),
        .tx       (uart_tx_pin)
    );

    uart_rx #(.CLK_DIV (50)) u_rx (
        .clk      (clk),
        .rst_n    (rst_n),
        .div      (16'd0),
        .rx       (uart_rx_pin),
        .rx_data  (rx_data),
        .rx_valid (rx_valid),
        .rx_error ()
    );

    // -----------------------------------------------------------------
    // The buffer: 64 KiB, a FIFO of bytes to send
    // -----------------------------------------------------------------
    reg [7:0]  mem [0:65535];
    reg [15:0] wr_at, rd_at;
    reg [16:0] count;
    reg        hold;            // a burst fills before anything drains

    reg        push;
    reg [7:0]  push_byte;
    reg        lost;

    // The drain: read, then offer to the transmitter.
    reg [7:0]  rd_q;
    reg [1:0]  dr;              // 0 idle, 1 read issued, 2 offering
    wire       pop = dr == 2'd0 && !hold && count != 17'd0;
    always @(posedge clk) begin
        if (push && count != 17'd65536)
            mem[wr_at] <= push_byte;
        if (pop)
            rd_q <= mem[rd_at];
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            wr_at    <= 16'd0;
            rd_at    <= 16'd0;
            count    <= 17'd0;
            dr       <= 2'd0;
            tx_valid <= 1'b0;
            tx_data  <= 8'd0;
        end else begin
            if (push && count != 17'd65536)
                wr_at <= wr_at + 16'd1;
            count <= count + {16'd0, push && count != 17'd65536} - {16'd0, pop};
            case (dr)
                2'd0: if (pop) begin
                    rd_at <= rd_at + 16'd1;
                    dr    <= 2'd1;
                end
                2'd1: dr <= 2'd2;
                default: begin
                    if (!tx_valid) begin
                        tx_data  <= rd_q;
                        tx_valid <= 1'b1;
                    end else if (tx_ready) begin
                        tx_valid <= 1'b0;
                        dr       <= 2'd0;
                    end
                end
            endcase
        end
    end

    // -----------------------------------------------------------------
    // The command machine
    // -----------------------------------------------------------------
    localparam [3:0] IDLE = 4'd0, ARGS = 4'd1, BUS = 4'd2, BUS_WAIT = 4'd3,
                     SEND = 4'd4, CAPTURE = 4'd5, STATUS = 4'd6, NEXT = 4'd7,
                     WAITC = 4'd8;

    reg [3:0]  st, after_bus;
    reg [7:0]  cmd;
    reg [2:0]  nargs, got;
    reg [47:0] args;
    reg [15:0] skip;            // 'X': samples to pass over first
    reg [15:0] waitc;           // 'X': clocks with EN low
    reg [31:0] word;            // to send, little-endian
    reg [2:0]  nsend;           // bytes of `word` left to send
    reg [3:0]  after_send;
    reg [3:0]  reg_i;           // 'S': the register being read
    reg [31:0] samples;         // samples still to capture
    reg [7:0]  sr;
    reg [2:0]  nbit;
    reg [15:0] words;           // 'C': words still to send
    reg        cphase;          // 'C': 0 STATUS, 1 DATA
    reg [25:0] beat;

    assign led = {st == CAPTURE, beat[25]};

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            st        <= IDLE;
            after_bus <= IDLE;
            after_send <= IDLE;
            cmd       <= 8'd0;
            nargs     <= 3'd0;
            got       <= 3'd0;
            args      <= 48'd0;
            skip      <= 16'd0;
            waitc     <= 16'd0;
            word      <= 32'd0;
            nsend     <= 3'd0;
            reg_i     <= 4'd0;
            samples   <= 32'd0;
            sr        <= 8'd0;
            nbit      <= 3'd0;
            words     <= 16'd0;
            cphase    <= 1'b0;
            req       <= 1'b0;
            we        <= 1'b0;
            addr      <= 12'd0;
            wdata     <= 64'd0;
            be        <= 8'd0;
            push      <= 1'b0;
            push_byte <= 8'd0;
            lost      <= 1'b0;
            hold      <= 1'b0;
            beat      <= 26'd0;
        end else begin
            beat <= beat + 26'd1;
            push <= 1'b0;
            case (st)
                IDLE: if (rx_valid) begin
                    cmd  <= rx_data;
                    got  <= 3'd0;
                    args <= 48'd0;
                    case (rx_data)
                        8'h44: begin nargs <= 3'd2; st <= ARGS; end // D
                        8'h57: begin nargs <= 3'd4; st <= ARGS; end // W
                        8'h52: begin nargs <= 3'd4; st <= ARGS; end // R
                        8'h43: begin nargs <= 3'd2; st <= ARGS; end // C
                        8'h58: begin nargs <= 3'd6; st <= ARGS; end // X
                        8'h53, 8'h42: begin nargs <= 3'd0; st <= NEXT; end // S, B
                        default: st <= IDLE;
                    endcase
                end
                ARGS: if (got == nargs) begin
                    st <= NEXT;
                end else if (rx_valid) begin
                    args <= args | ({40'd0, rx_data} << (8 * got));
                    got  <= got + 3'd1;
                end
                NEXT: begin
                    // Everything a command does, one step at a time.
                    case (cmd)
                        8'h44: begin // D: write DIV, then 'k'
                            addr <= 12'h018; we <= 1'b1; be <= 8'h03;
                            wdata <= {48'd0, args[15:0]};
                            after_bus <= STATUS; st <= BUS;
                            cmd <= 8'h6B;
                        end
                        8'h57: begin // W: write CTRL, then 'k'
                            addr <= 12'h010; we <= 1'b1; be <= 8'h0F;
                            wdata <= {32'd0, args[31:0]};
                            after_bus <= STATUS; st <= BUS;
                            cmd <= 8'h6B;
                        end
                        8'h53: begin // S: 'S', then the registers
                            word <= 32'h53; nsend <= 3'd1;
                            reg_i <= 4'd0; cmd <= 8'h73;
                            after_send <= NEXT; st <= SEND;
                        end
                        8'h73: begin // the next register of 'S'
                            if (reg_i == 4'd14) begin
                                st <= IDLE;
                            end else if (reg_i == 4'd7 || reg_i == 4'd8) begin
                                word <= 32'd0; nsend <= 3'd4;
                                reg_i <= reg_i + 4'd1;
                                after_send <= NEXT; st <= SEND;
                            end else begin
                                addr <= {6'd0, reg_i[3:1], 3'd0}; we <= 1'b0;
                                be <= reg_i[0] ? 8'hF0 : 8'h0F;
                                after_bus <= STATUS; st <= BUS;
                                cmd <= 8'h74;
                            end
                        end
                        8'h52: begin // R: 'R', then stream
                            samples <= {args[31:3], 3'd0};
                            nbit <= 3'd0; lost <= 1'b0; hold <= 1'b0;
                            word <= 32'h52; nsend <= 3'd1;
                            cmd <= 8'h72;
                            after_send <= CAPTURE; st <= SEND;
                        end
                        8'h42: begin // B: 'B', then a held burst
                            samples <= 32'd262144;
                            nbit <= 3'd0; lost <= 1'b0;
                            word <= 32'h42; nsend <= 3'd1;
                            cmd <= 8'h62;
                            after_send <= CAPTURE; st <= SEND;
                        end
                        8'h58: begin // X: 'X', then EN low
                            word <= 32'h58; nsend <= 3'd1;
                            cmd <= 8'h5A;
                            after_send <= NEXT; st <= SEND;
                        end
                        8'h5A: begin
                            addr <= 12'h010; we <= 1'b1; be <= 8'h0F;
                            wdata <= 64'd0;
                            after_bus <= STATUS; st <= BUS;
                            cmd <= 8'h5B;
                        end
                        8'h5C: begin // EN high again: the restart
                            addr <= 12'h010; we <= 1'b1; be <= 8'h0F;
                            wdata <= 64'd1;
                            after_bus <= STATUS; st <= BUS;
                            cmd <= 8'h5D;
                        end
                        8'h72: begin // after an 'R' capture: the status byte
                            word <= {31'd0, lost}; nsend <= 3'd1;
                            after_send <= IDLE; st <= SEND;
                        end
                        8'h62: begin // after a 'B' capture: let it drain
                            hold <= 1'b0;
                            st <= IDLE;
                        end
                        8'h43: begin // C: 'C', then words
                            words <= args[15:0]; cphase <= 1'b0;
                            word <= 32'h43; nsend <= 3'd1;
                            cmd <= 8'h63;
                            after_send <= NEXT; st <= SEND;
                        end
                        8'h63: begin // the next step of 'C'
                            if (words == 16'd0) begin
                                st <= IDLE;
                            end else begin
                                // STATUS and DATA are the high halves of
                                // doublewords 2 and 3.
                                addr <= cphase ? 12'h018 : 12'h010;
                                we <= 1'b0; be <= 8'hF0;
                                after_bus <= STATUS; st <= BUS;
                                cmd <= 8'h64;
                            end
                        end
                        default: st <= IDLE;
                    endcase
                end
                BUS: begin
                    req <= 1'b1;
                    st  <= BUS_WAIT;
                end
                BUS_WAIT: if (ready) begin
                    req  <= 1'b0;
                    word <= be[4] ? rdata[63:32] : rdata[31:0];
                    st   <= after_bus;
                end
                STATUS: begin
                    // What a finished bus access leads to.
                    case (cmd)
                        8'h6B: begin // D, W: 'k'
                            word <= 32'h6B; nsend <= 3'd1;
                            after_send <= IDLE; st <= SEND;
                        end
                        8'h74: begin // S: the register's four bytes
                            nsend <= 3'd4; reg_i <= reg_i + 4'd1;
                            cmd <= 8'h73;
                            after_send <= NEXT; st <= SEND;
                        end
                        8'h5B: begin // EN is low: 4096 clocks of it
                            waitc <= 16'd4096;
                            st <= WAITC;
                        end
                        8'h5D: begin // EN is high: capture, clock-locked
                            samples <= {args[31:3], 3'd0};
                            skip <= args[47:32];
                            nbit <= 3'd0; lost <= 1'b0; hold <= 1'b0;
                            cmd <= 8'h72;
                            st <= CAPTURE;
                        end
                        8'h64: begin // C
                            cmd <= 8'h63;
                            if (!cphase) begin
                                if (word[1]) begin
                                    // ERROR: 'e', and stop.
                                    words <= 16'd0;
                                    word <= 32'h65; nsend <= 3'd1;
                                    after_send <= NEXT; st <= SEND;
                                end else begin
                                    cphase <= word[0];
                                    st <= NEXT;
                                end
                            end else begin
                                cphase <= 1'b0;
                                words <= words - 16'd1;
                                word <= word; nsend <= 3'd5;
                                after_send <= NEXT; st <= SEND;
                            end
                        end
                        default: st <= IDLE;
                    endcase
                end
                SEND: begin
                    // `nsend` bytes of `word` into the buffer, low first;
                    // five means a 'w' first.
                    if (nsend == 3'd0) begin
                        st <= after_send;
                    end else begin
                        push <= 1'b1;
                        if (nsend == 3'd5) begin
                            push_byte <= 8'h77;
                        end else begin
                            push_byte <= word[7:0];
                            word <= {8'd0, word[31:8]};
                        end
                        nsend <= nsend - 3'd1;
                    end
                end
                WAITC: begin
                    if (waitc == 16'd0) begin
                        cmd <= 8'h5C;
                        st  <= NEXT;
                    end else begin
                        waitc <= waitc - 16'd1;
                    end
                end
                CAPTURE: begin
                    if (cmd == 8'h62)
                        hold <= 1'b1;
                    if (samples == 32'd0) begin
                        st <= NEXT;
                    end else if (raw_valid && skip != 16'd0) begin
                        skip <= skip - 16'd1;
                    end else if (raw_valid) begin
                        sr <= {raw, sr[7:1]};
                        nbit <= nbit + 3'd1;
                        samples <= samples - 32'd1;
                        if (nbit == 3'd7) begin
                            push <= 1'b1;
                            push_byte <= {raw, sr[7:1]};
                            if (count == 17'd65536)
                                lost <= 1'b1;
                        end
                    end
                end
                default: st <= IDLE;
            endcase
        end
    end
endmodule
