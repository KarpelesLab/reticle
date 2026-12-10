// trng_cond — the conditioning component: raw samples in, 256-bit
// blocks out.
//
// COND = 1: SHA-256, a vetted conditioning component (NIST SP 800-90B
//   §3.1.5.1.1: "Any approved hash function specified in FIPS 180").
//   A block is SHA-256 of a message of n_in = 512 * MSG_BLOCKS raw
//   samples, consecutive, the first sample the message's first bit (the
//   most significant bit of its first byte, FIPS 180-4's bit order). It
//   is the hash function, padding and all: the message's MSG_BLOCKS
//   blocks go through `sha256_core` and then the one padding block a
//   message of exactly 512 * MSG_BLOCKS bits has (0x80, zeros, the
//   64-bit length), from constants here. The block is the digest, its
//   first byte at the top.
//
// COND = 0: XOR folding, a non-vetted component (§3.1.5.2). Output bit k
//   of a block is the XOR of raw samples FOLD*k .. FOLD*k + FOLD - 1 of
//   the 256 * FOLD consecutive samples the block was made from; bit 0 of
//   the stream (the first) is the block's bit 255.
//
// README.md, "Conditioning", has what each assumes and what it is
// credited with.
//
// A message starts only when `go` is high, at the first sample after
// that, and then takes every sample until it is complete, so a block is
// always made from consecutive samples; `go` is trng.v's word that the
// block will have somewhere to go. `clear` abandons whatever is in
// progress. A block is offered on `blk` with `blk_valid` high until the
// clock `blk_take` is high, and the next message cannot start before
// then.
module trng_cond #(
    parameter COND       = 1,
    parameter MSG_BLOCKS = 1,
    parameter FOLD       = 4
) (
    input  wire         clk,
    input  wire         rst_n,
    input  wire         clear,
    input  wire         go,
    input  wire         valid,
    input  wire         sample,
    output wire         blk_valid,
    output wire [255:0] blk,
    input  wire         blk_take,
    // A message is being collected or hashed.
    output wire         busy
);
    generate
        if (COND) begin : sha
            // Message bytes collected and not yet absorbed: a sample a
            // clock at most is a byte every eight, and a block's
            // compression holds the core for 65 clocks, so at most nine
            // wait; sixteen is room to spare.
            localparam integer MSG_BYTES = 64 * MSG_BLOCKS;
            localparam [63:0]  MSG_BITS  = 512 * MSG_BLOCKS;

            reg        collecting;  // samples go into the message
            reg [2:0]  nbit;        // bits of the current byte, 0..7
            reg [7:0]  byte_sr;
            reg [15:0] bytes_in;    // message bytes collected
            reg [15:0] bytes_fed;   // bytes absorbed, message and padding
            reg [7:0]  fifo [0:15];
            reg [3:0]  wr, rd;
            reg [4:0]  count;
            reg [3:0]  blocks_done;
            reg        have;
            reg [255:0] held;

            wire        core_ready;
            wire        core_done;
            wire [255:0] core_state;

            // The padding block, byte by byte: 0x80, 55 zeros, the
            // length in bits as 64 bits big-endian.
            wire [5:0] pad_at = bytes_fed[5:0];
            wire [7:0] pad_byte = pad_at == 6'd0 ? 8'h80 :
                                  pad_at >= 6'd56 ? MSG_BITS[8*(63-pad_at) +: 8] : 8'h00;
            wire in_pad   = bytes_fed >= MSG_BYTES && bytes_fed < MSG_BYTES + 64;
            wire from_q   = count != 5'd0;
            wire feed     = core_ready && (from_q || in_pad);
            wire [7:0] in_byte = from_q ? fifo[rd] : pad_byte;
            wire take_bit = collecting && valid;
            wire push     = take_bit && nbit == 3'd7;
            wire begin_msg = !collecting && !have && go && bytes_fed == 16'd0;

            sha256_core u_core (
                .clk         (clk),
                .rst_n       (rst_n),
                .start       (clear || (have && blk_take)),
                .in_byte     (in_byte),
                .in_valid    (from_q || in_pad),
                .in_ready    (core_ready),
                .block_valid (core_done),
                .state       (core_state)
            );

            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    collecting  <= 1'b0;
                    nbit        <= 3'd0;
                    byte_sr     <= 8'd0;
                    bytes_in    <= 16'd0;
                    bytes_fed   <= 16'd0;
                    wr          <= 4'd0;
                    rd          <= 4'd0;
                    count       <= 5'd0;
                    blocks_done <= 4'd0;
                    have        <= 1'b0;
                    held        <= 256'd0;
                end else if (clear) begin
                    collecting  <= 1'b0;
                    nbit        <= 3'd0;
                    byte_sr     <= 8'd0;
                    bytes_in    <= 16'd0;
                    bytes_fed   <= 16'd0;
                    wr          <= 4'd0;
                    rd          <= 4'd0;
                    count       <= 5'd0;
                    blocks_done <= 4'd0;
                    have        <= 1'b0;
                    held        <= 256'd0;
                end else begin
                    if (begin_msg)
                        collecting <= 1'b1;
                    if (take_bit) begin
                        byte_sr <= {byte_sr[6:0], sample};
                        nbit    <= nbit + 3'd1;
                        if (push) begin
                            fifo[wr] <= {byte_sr[6:0], sample};
                            wr       <= wr + 4'd1;
                            bytes_in <= bytes_in + 16'd1;
                            if (bytes_in + 16'd1 == MSG_BYTES)
                                collecting <= 1'b0;
                        end
                    end
                    if (feed) begin
                        bytes_fed <= bytes_fed + 16'd1;
                        if (from_q)
                            rd <= rd + 4'd1;
                    end
                    count <= count + {4'd0, push} - {4'd0, feed && from_q};
                    if (core_done) begin
                        if (blocks_done == MSG_BLOCKS) begin
                            // The padding block: the digest.
                            have        <= 1'b1;
                            held        <= core_state;
                            blocks_done <= 4'd0;
                        end else begin
                            blocks_done <= blocks_done + 4'd1;
                        end
                    end
                    if (have && blk_take) begin
                        // Wiped as it goes; the core restarts (above).
                        have      <= 1'b0;
                        held      <= 256'd0;
                        bytes_in  <= 16'd0;
                        bytes_fed <= 16'd0;
                    end
                end
            end

            assign blk_valid = have;
            assign blk       = held;
            assign busy      = collecting || bytes_fed != 16'd0;
        end else begin : fold
            reg         collecting;
            reg [255:0] sr;
            reg [8:0]   nout;   // output bits done, 0..256
            reg [7:0]   nin;    // samples into the current bit
            reg         acc;
            reg         have;

            wire take_bit = collecting && valid;
            wire bit_done = take_bit && nin == FOLD - 1;

            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    collecting <= 1'b0;
                    sr         <= 256'd0;
                    nout       <= 9'd0;
                    nin        <= 8'd0;
                    acc        <= 1'b0;
                    have       <= 1'b0;
                end else if (clear) begin
                    collecting <= 1'b0;
                    sr         <= 256'd0;
                    nout       <= 9'd0;
                    nin        <= 8'd0;
                    acc        <= 1'b0;
                    have       <= 1'b0;
                end else begin
                    if (!collecting && !have && go && nout == 9'd0)
                        collecting <= 1'b1;
                    if (take_bit) begin
                        if (bit_done) begin
                            sr   <= {sr[254:0], acc ^ sample};
                            acc  <= 1'b0;
                            nin  <= 8'd0;
                            nout <= nout + 9'd1;
                            if (nout == 9'd255) begin
                                collecting <= 1'b0;
                                have       <= 1'b1;
                            end
                        end else begin
                            acc <= acc ^ sample;
                            nin <= nin + 8'd1;
                        end
                    end
                    if (have && blk_take) begin
                        have <= 1'b0;
                        sr   <= 256'd0;
                        nout <= 9'd0;
                    end
                end
            end

            assign blk_valid = have;
            assign blk       = sr;
            assign busy      = collecting;
        end
    endgenerate
endmodule
