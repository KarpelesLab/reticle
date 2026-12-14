// Bridge the VR4300's blocking port to a slower console clock. There
// is one outstanding transaction. A cache line crosses as one read
// request and up to eight replies. Each write beat carries its own
// byte enables. The CPU sees completion of the final beat only after
// the console has accepted it, including for single-word I/O.
//
// Assert both resets together. Deassert each on its own clock.
module n64_cpu_link (
    input  wire        cpu_clk,
    input  wire        cpu_rst_n,
    input  wire        cpu_req,
    input  wire        cpu_we,
    input  wire        cpu_fetch,
    input  wire [31:0] cpu_addr,
    input  wire [31:0] cpu_wdata,
    input  wire [3:0]  cpu_be,
    input  wire [2:0]  cpu_len,
    input  wire [1:0]  cpu_size,
    input  wire [1:0]  cpu_lo,
    output wire        cpu_ready,
    output wire [31:0] cpu_rdata,

    input  wire        clk,
    input  wire        rst_n,
    output wire        bus_req,
    output wire        bus_we,
    output wire        bus_fetch,
    output wire [31:0] bus_addr,
    output wire [31:0] bus_wdata,
    output wire [3:0]  bus_be,
    output wire [2:0]  bus_len,
    output wire [1:0]  bus_size,
    output wire [1:0]  bus_lo,
    input  wire        bus_ready,
    input  wire [31:0] bus_rdata
);
    wire request_full, request_empty, response_full, response_empty;

    // A read stays on the CPU port until its last answer. Enqueue
    // its first address only. For a writeback let the CPU present
    // the next beat as soon as there is space for this one.
    reg waiting;
    wire [76:0] req_data;
    wire [31:0] rsp_data;
    reg req_valid, rsp_valid;
    reg [76:0] req_q;
    reg [31:0] rsp_q;
    wire send = cpu_req && !waiting && !request_full;
    wire posted = cpu_we && cpu_len != 3'd0;
    wire receive = cpu_req && waiting && rsp_valid;
    assign cpu_ready = (send && posted) || receive;
    always @(posedge cpu_clk or negedge cpu_rst_n) begin
        if (!cpu_rst_n)
            waiting <= 1'b0;
        else if (send)
            waiting <= !posted;
        else if (receive && cpu_len == 3'd0)
            waiting <= 1'b0;
    end

    // The cache sequencer always starts at word zero of a line.
    // Single words retain all address bits and their size and offset.
    wire [31:0] first;
    wire [2:0]  length;
    reg  [2:0]  index;
    assign bus_addr = {first[31:5], first[4:2] + index, first[1:0]};
    assign bus_len  = length - index;
    assign bus_req  = req_valid && !response_full;
    wire accepted = bus_req && bus_ready;
    wire last = bus_len == 3'd0;
    wire pop = accepted && (bus_we || last);
    wire reply = accepted && (!bus_we || last);
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n)
            index <= 3'd0;
        else if (accepted)
            index <= (bus_we || last) ? 3'd0 : index + 3'd1;
    end

    // Register the head in its receiving domain. Keep the address
    // and data stable through a stall. Taking a word can load its
    // successor on the same edge, including during line transfers.
    wire req_take = !request_empty && (!req_valid || pop);
    wire rsp_take = !response_empty && (!rsp_valid || receive);
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n)
            req_valid <= 1'b0;
        else if (!req_valid || pop)
            req_valid <= !request_empty;
    end
    always @(posedge clk) begin
        if (req_take)
            req_q <= req_data;
    end
    always @(posedge cpu_clk or negedge cpu_rst_n) begin
        if (!cpu_rst_n)
            rsp_valid <= 1'b0;
        else if (!rsp_valid || receive)
            rsp_valid <= !response_empty;
    end
    always @(posedge cpu_clk) begin
        if (rsp_take)
            rsp_q <= rsp_data;
    end
    assign {bus_we, bus_fetch, first, bus_wdata, bus_be, length, bus_size, bus_lo} = req_q;
    assign cpu_rdata = rsp_q;

    // More than a whole line fits in each direction. The console
    // can deliver an uninterrupted line even if the CPU clock stops.
    fifo_async #(.WIDTH(77), .DEPTH(16)) requests (
        .wr_clk(cpu_clk), .wr_rst_n(cpu_rst_n), .wr_en(send), .wr_full(request_full),
        .wr_data({cpu_we, cpu_fetch, cpu_addr, cpu_wdata, cpu_be, cpu_len, cpu_size, cpu_lo}),
        .rd_clk(clk), .rd_rst_n(rst_n), .rd_en(req_take), .rd_empty(request_empty),
        .rd_data(req_data)
    );
    fifo_async #(.WIDTH(32), .DEPTH(16)) responses (
        .wr_clk(clk), .wr_rst_n(rst_n), .wr_en(reply), .wr_full(response_full),
        .wr_data(bus_rdata),
        .rd_clk(cpu_clk), .rd_rst_n(cpu_rst_n), .rd_en(rsp_take), .rd_empty(response_empty),
        .rd_data(rsp_data)
    );
endmodule
