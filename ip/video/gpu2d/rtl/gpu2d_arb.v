// gpu2d_arb — the GPU's memory arbiter: NC clients onto one master port.
//
// What it does
//   Each client holds a request (`c_req` with its `c_we`, `c_addr`,
//   `c_wdata`, `c_be`) until it sees its bit of `c_ready`, as on the
//   master port itself. When the master port is free the arbiter takes
//   the lowest-numbered client asking, copies its request into the
//   master port's registers and holds them there until an edge sees
//   `m_ready`; that edge is the client's transfer too (`c_ready` is
//   `m_ready` steered to the client granted, and `c_rdata` is `m_rdata`).
//
//   Client 0 is the scanout, which must never wait behind anything; the
//   engine (command fetch and blitter) is client 1. A decoder plugged in
//   later is another client: NC grows and the decoder takes the number
//   that says how urgent it is (README.md, "Plugging in the decoders").
//
//   A request is copied into registers, so nothing is combinational from
//   a client to the master port, and the port is never withdrawn or
//   changed before its `m_ready`, whatever the client does meanwhile.
//   The cost is a clock: the edge after a transfer is spent choosing, so
//   a transfer takes at least two clocks (the memory's own wait states
//   are on top).
//
// What it does not do
//   No fairness among clients: a client asking continuously holds every
//   higher-numbered one off. Client 0 asks only while a line buffer is
//   free, so in the GPU that is bounded by the display's own rate.
module gpu2d_arb #(
    // Clients.
    parameter NC = 2,
    // Bits of a doubleword address (the byte address without its low
    // three bits).
    parameter QW = 29
) (
    input  wire               clk,
    input  wire               rst_n,

    input  wire [NC-1:0]      c_req,
    input  wire [NC-1:0]      c_we,
    input  wire [NC*QW-1:0]   c_addr,
    input  wire [NC*64-1:0]   c_wdata,
    input  wire [NC*8-1:0]    c_be,
    output wire [NC-1:0]      c_ready,
    output wire [63:0]        c_rdata,

    output reg                m_req,
    output reg                m_we,
    output reg  [QW-1:0]      m_addr,
    output reg  [63:0]        m_wdata,
    output reg  [7:0]         m_be,
    input  wire [63:0]        m_rdata,
    input  wire               m_ready
);
    // The client granted: one-hot, meaningful while m_req is high.
    reg  [NC-1:0] grant;

    // The lowest-numbered client asking, one-hot.
    reg  [NC-1:0] pick;
    integer i;
    always @* begin
        pick = {NC{1'b0}};
        for (i = NC - 1; i >= 0; i = i - 1)
            if (c_req[i])
                pick = {{(NC-1){1'b0}}, 1'b1} << i;
    end

    // Its request, by AND-OR over the clients.
    reg           p_we;
    reg  [QW-1:0] p_addr;
    reg  [63:0]   p_wdata;
    reg  [7:0]    p_be;
    integer k;
    always @* begin
        p_we    = 1'b0;
        p_addr  = {QW{1'b0}};
        p_wdata = 64'd0;
        p_be    = 8'd0;
        for (k = 0; k < NC; k = k + 1) begin
            p_we    = p_we    | (pick[k] & c_we[k]);
            p_addr  = p_addr  | ({QW{pick[k]}} & c_addr[k*QW +: QW]);
            p_wdata = p_wdata | ({64{pick[k]}} & c_wdata[k*64 +: 64]);
            p_be    = p_be    | ({8{pick[k]}} & c_be[k*8 +: 8]);
        end
    end

    assign c_ready = grant & {NC{m_req & m_ready}};
    assign c_rdata = m_rdata;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            m_req   <= 1'b0;
            m_we    <= 1'b0;
            m_addr  <= {QW{1'b0}};
            m_wdata <= 64'd0;
            m_be    <= 8'd0;
            grant   <= {NC{1'b0}};
        end else if (m_req) begin
            if (m_ready)
                m_req <= 1'b0;
        end else if (|c_req) begin
            m_req   <= 1'b1;
            m_we    <= p_we;
            m_addr  <= p_addr;
            m_wdata <= p_wdata;
            m_be    <= p_be;
            grant   <= pick;
        end
    end
endmodule
