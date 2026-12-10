// sd_block -- a generic 512-byte block port on top of `sd_host`, read and
// write. It is the piece a board drops between a client that speaks the
// plain block protocol -- a request, then a byte stream each way -- and an
// SD card on the four-bit bus. `n64_blkdev`'s `blk_*` port is exactly that
// client; this backs it with a real card, reads and writes alike.
//
// The block protocol (the slave side here)
//   A request is `blk_req` with `blk_lba`, `blk_count` (512-byte blocks)
//   and `blk_write`, held until `blk_ack`. Then the data streams a byte at
//   a time, 512 * `blk_count` of them in LBA order: a read on
//   `blk_rdata` / `blk_rvalid` / `blk_rready`, a write on
//   `blk_wdata` / `blk_wvalid` / `blk_wready`. `blk_done` pulses one cycle
//   at the end with `blk_err`, which is set if the card could not do it.
//
// How it maps
//   `sd_host` does the identification by itself after reset and raises its
//   own `ready`; a request waits for that. A `blk_req` becomes one
//   `cmd_valid` with the same LBA, count and direction; `blk_ack` is the
//   cycle the host takes it. The two byte streams wire straight through to
//   the host's read and write streams, so the host's clock-stopping
//   back-pressure reaches the client unchanged -- a card as slow as it
//   likes drops nothing. `blk_err` is the host's `err_code` being non-zero,
//   or the host having `failed`.
//
//   It does not retry, parse a file system or place a block: the LBA is the
//   host's, which is the card's. The card pins pass straight out for the
//   board's three-state buffers; DAT3 must be pulled up (`sd_host`).
module sd_block #(
    parameter CLK_HZ     = 50000000,
    parameter INIT_HZ    = 400000,
    parameter DS_HZ      = 25000000,
    parameter HS_HZ      = 50000000,
    parameter HIGH_SPEED = 0,
    parameter SAMPLE_DS  = 1,
    parameter SAMPLE_HS  = 0,
    parameter PWRUP_US   = 1000,
    parameter ACMD41_MS  = 1000,
    parameter READ_MS    = 100,
    parameter BUSY_MS    = 500
) (
    input  wire        clk,
    input  wire        rst_n,

    // The card is up and no request is in progress; a request fails if the
    // card could not be identified.
    output wire        ready,
    output wire        failed,

    // The block port.
    input  wire        blk_req,
    input  wire [31:0] blk_lba,
    input  wire [7:0]  blk_count,
    input  wire        blk_write,
    output reg         blk_ack,
    input  wire [7:0]  blk_wdata,
    input  wire        blk_wvalid,
    output wire        blk_wready,
    output wire [7:0]  blk_rdata,
    output wire        blk_rvalid,
    input  wire        blk_rready,
    output reg         blk_done,
    output reg         blk_err,

    // The card, for the board's pads.
    output wire        sd_clk,
    output wire        sd_cmd_o,
    output wire        sd_cmd_oe,
    input  wire        sd_cmd_i,
    input  wire [3:0]  sd_dat_i,
    output wire [3:0]  sd_dat_o,
    output wire        sd_dat_oe
);
    // The host's block-count width: `blk_count` is eight bits.
    localparam CNT_W = 8;

    localparam [1:0] B_IDLE = 2'd0,   // waiting for a request
                     B_REQ  = 2'd1,   // the command is offered to the host
                     B_RUN  = 2'd2;   // the transfer is in progress

    reg [1:0] bstate;

    wire        h_cmd_ready, h_rd_valid, h_rd_last, h_wr_ready, h_done, h_failed;
    wire [7:0]  h_rd_data;
    wire [3:0]  h_err_code;

    // The command: offered while B_REQ, taken when the host is ready.
    wire h_cmd_valid = (bstate == B_REQ);

    assign ready      = !h_failed && (bstate == B_IDLE);
    assign failed     = h_failed;
    // The byte streams, straight through.
    assign blk_rdata  = h_rd_data;
    assign blk_rvalid = h_rd_valid;
    assign blk_wready = h_wr_ready;

    sd_host #(
        .CLK_HZ(CLK_HZ), .INIT_HZ(INIT_HZ), .DS_HZ(DS_HZ), .HS_HZ(HS_HZ),
        .HIGH_SPEED(HIGH_SPEED), .WRITE(1), .SAMPLE_DS(SAMPLE_DS),
        .SAMPLE_HS(SAMPLE_HS), .PWRUP_US(PWRUP_US), .ACMD41_MS(ACMD41_MS),
        .READ_MS(READ_MS), .BUSY_MS(BUSY_MS), .CNT_W(CNT_W)
    ) host (
        .clk(clk), .rst_n(rst_n), .restart(1'b0), .ready(), .failed(h_failed),
        .card_hc(), .card_hs(),
        .cmd_valid(h_cmd_valid), .cmd_ready(h_cmd_ready),
        .cmd_lba(blk_lba), .cmd_count(blk_count), .cmd_write(blk_write),
        .rd_data(h_rd_data), .rd_valid(h_rd_valid), .rd_last(h_rd_last),
        .rd_ready(blk_rready),
        .wr_data(blk_wdata), .wr_valid(blk_wvalid), .wr_ready(h_wr_ready),
        .done(h_done), .err_code(h_err_code), .err_cmd(), .err_resp(),
        .sd_clk(sd_clk), .sd_cmd_o(sd_cmd_o), .sd_cmd_oe(sd_cmd_oe),
        .sd_cmd_i(sd_cmd_i), .sd_dat_i(sd_dat_i),
        .sd_dat_o(sd_dat_o), .sd_dat_oe(sd_dat_oe)
    );

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            bstate   <= B_IDLE;
            blk_ack  <= 1'b0;
            blk_done <= 1'b0;
            blk_err  <= 1'b0;
        end else begin
            blk_ack  <= 1'b0;
            blk_done <= 1'b0;
            case (bstate)
                B_IDLE: if (blk_req)
                    bstate <= B_REQ;
                // Offer the command; the cycle the host takes it is the
                // acknowledgement, and the transfer begins.
                B_REQ: begin
                    if (h_failed) begin
                        blk_done <= 1'b1;
                        blk_err  <= 1'b1;
                        bstate   <= B_IDLE;
                    end else if (h_cmd_ready) begin
                        blk_ack <= 1'b1;
                        bstate  <= B_RUN;
                    end
                end
                // The host streams; its `done` ends the request.
                B_RUN: if (h_done) begin
                    blk_done <= 1'b1;
                    blk_err  <= (h_err_code != 4'd0);
                    bstate   <= B_IDLE;
                end
                default: bstate <= B_IDLE;
            endcase
        end
    end
endmodule
