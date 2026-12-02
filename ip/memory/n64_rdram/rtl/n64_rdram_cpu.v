// n64_rdram_cpu — the processor's side of RDRAM: one 32-bit word of
// `vr4300`'s bus as one two-word transaction on an `n64_rdram` port.
//
// What it does
//   `req` is held, with `we`, `addr`, `be` and `wdata`, until an edge
//   sees `ready`, as `vr4300`'s bus holds them. A read is a two-word
//   read burst and returns the word whole; a write is a two-word write
//   burst with the processor's byte enables, `be[3]` being the byte at
//   the lowest address and so `wr_be[1]` of the first beat.
//
//   `addr` is the word's index in the RDRAM range 0000_0000-03EF_FFFF.
//   The port reaches 8 MiB. Above that, up to the RDRAM registers, the
//   console has an address range no module answers: a read returns
//   zero, a write is dropped, and `over` pulses so that RI_ERROR can
//   say so (the wiki's RDRAM Interface page, "Accesses outside of
//   mapped RDRAM chips" and RI_ERROR).
//
// What it does not do
//   The ninth bits: it ties them off, as every client but the RDP and
//   the VI must. The non-zero words the wiki's page shows a real
//   console returning from a few unmapped addresses are not imitated.
module n64_rdram_cpu (
    input  wire        clk,
    input  wire        rst_n,

    input  wire        req,
    input  wire        we,
    input  wire [25:2] addr,
    input  wire [3:0]  be,
    input  wire [31:0] wdata,
    output wire        ready,
    output wire [31:0] rdata,
    output wire        over,

    // One port of n64_rdram.
    output wire        cmd_valid,
    input  wire        cmd_ready,
    output wire        cmd_we,
    output wire [21:0] cmd_addr,
    output wire [3:0]  cmd_len,
    output wire        wr_valid,
    input  wire        wr_ready,
    output wire [17:0] wr_data,
    output wire [1:0]  wr_be,
    input  wire        rd_valid,
    input  wire [17:0] rd_data,
    input  wire        rd_last
);
    localparam [1:0] S_IDLE = 2'd0,   // waiting for a request
                     S_CMD  = 2'd1,   // the command is offered
                     S_DATA = 2'd2,   // two beats, either way
                     S_DONE = 2'd3;   // `ready` is up for one cycle

    reg [1:0]  state;
    reg        second;     // the beat in progress is the second
    reg [31:0] word;
    reg        over_q;

    wire beyond = (addr[25:23] != 3'd0);

    assign cmd_valid = (state == S_CMD);
    assign cmd_we    = we;
    assign cmd_addr  = {addr[22:2], 1'b0};
    assign cmd_len   = 4'd1;
    assign wr_valid  = (state == S_DATA) && we;
    assign wr_data   = {2'b00, second ? wdata[15:0] : wdata[31:16]};
    assign wr_be     = second ? be[1:0] : be[3:2];
    assign ready     = (state == S_DONE);
    assign rdata     = word;
    assign over      = over_q;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state  <= S_IDLE;
            second <= 1'b0;
            word   <= 32'd0;
            over_q <= 1'b0;
        end else begin
            over_q <= 1'b0;
            case (state)
                S_IDLE: begin
                    second <= 1'b0;
                    if (req) begin
                        if (beyond) begin
                            word   <= 32'd0;
                            over_q <= 1'b1;
                            state  <= S_DONE;
                        end else begin
                            state  <= S_CMD;
                        end
                    end
                end
                S_CMD: begin
                    if (cmd_ready)
                        state <= S_DATA;
                end
                S_DATA: begin
                    if (we) begin
                        if (wr_ready) begin
                            second <= 1'b1;
                            if (second)
                                state <= S_DONE;
                        end
                    end else if (rd_valid) begin
                        word <= {word[15:0], rd_data[15:0]};
                        if (rd_last)
                            state <= S_DONE;
                    end
                end
                default: state <= S_IDLE;
            endcase
        end
    end
endmodule
