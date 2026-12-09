// h264_accel_harness — `h264_accel` behind four pins, for measuring it
// through `reticle fpga`; not part of the package's sources.
//
// The device has some 350 bus and interrupt pins, which as IO cells with
// pad delays would say nothing about it. Here every input comes out of a
// shift register fed from `din` and every output goes into a register
// whose bits are XORed down to `dout`, the shape of the platform blocks'
// harnesses (`ip/bus/riscv_clint/fpga/`), so the build keeps all of the
// device — the decoder with it — and its timing is its own
// register-to-register paths.
//
// What the harness adds: 151 flip-flops of input shift register, 204 of
// output register (the 32 of `m_addr` above `AW` are constant zero and
// go), one for `dout`, and the XOR tree.
module h264_accel_harness (
    input  wire clk,
    input  wire rst_n,
    input  wire din,
    output reg  dout
);
    localparam NI = 1 + 1 + 12 + 64 + 8 + 64 + 1;
    localparam NO = 64 + 1 + 1 + 1 + 64 + 64 + 8 + 1;

    reg [NI-1:0] in_q;
    reg [NO-1:0] out_q;

    wire [63:0] s_rdata, m_addr, m_wdata;
    wire [7:0]  m_be;
    wire        s_ready, m_req, m_we, irq;

    h264_accel u_accel (
        .clk     (clk),
        .rst_n   (rst_n),
        .s_req   (in_q[0]),
        .s_we    (in_q[1]),
        .s_addr  (in_q[13:2]),
        .s_wdata (in_q[77:14]),
        .s_be    (in_q[85:78]),
        .s_rdata (s_rdata),
        .s_ready (s_ready),
        .m_req   (m_req),
        .m_we    (m_we),
        .m_addr  (m_addr),
        .m_wdata (m_wdata),
        .m_be    (m_be),
        .m_rdata (in_q[149:86]),
        .m_ready (in_q[150]),
        .irq     (irq)
    );

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            in_q  <= {NI{1'b0}};
            out_q <= {NO{1'b0}};
            dout  <= 1'b0;
        end else begin
            in_q  <= {in_q[NI-2:0], din};
            out_q <= {irq, m_be, m_wdata, m_addr, m_we, m_req, s_ready, s_rdata};
            dout  <= ^out_q;
        end
    end
endmodule
