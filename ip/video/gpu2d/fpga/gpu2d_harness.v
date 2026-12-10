// gpu2d_harness — `gpu2d` behind seven pins, for measuring it through
// `reticle fpga`; not part of the package's sources.
//
// The GPU has 405 signal pins and the FGG484 285 user I/O, and as IO
// cells with pad delays they would say nothing about it anyway. Here each
// clock domain's inputs come out of a shift register fed from a pin of
// that domain, and its outputs go into a register whose bits are XORed
// down to another pin — the shape of `frame_scanout`'s timing harness
// (`testdata/ip/frame_scanout_timing.v`) and of the platform blocks'
// (`ip/bus/riscv_clint/fpga/`) — so the build keeps all of the GPU and
// its timing is its own register-to-register paths in each clock.
//
// The build is the one meant to sit beside the RV64 core on the
// XC7A100T: JPEG and MPEG-2 (README.md, "Resources and timing"), each
// at the layout examples/rv64_soc gives it (JPEG 24 x 40, MPEG-2 23 x
// 18: two layouts, so the row loader's choice between them is built),
// the defaults otherwise. Before 0.3.2 it was the one default layout,
// 40 x 23.
//
// What the harness adds: 150 flip-flops of input shift register in `clk`
// and 1 in `pix_clk`, 170 of output register in `clk` (the 32 of
// `m_addr` above `AW` are constant zero and go) and 45 in `pix_clk`, one
// for each of `dout` and `pix_dout`, and the two XOR trees.
module gpu2d_harness #(
    parameter EN_JPEG  = 1,
    parameter EN_MPEG2 = 1,
    parameter EN_H264  = 0,
    parameter JPEG_TW  = 24,
    parameter JPEG_TH  = 40,
    parameter MPEG2_TW = 23,
    parameter MPEG2_TH = 18
) (
    input  wire clk,
    input  wire pix_clk,
    input  wire rst_n,
    input  wire din,
    input  wire pix_din,
    output reg  dout,
    output reg  pix_dout
);
    localparam NI = 1 + 1 + 12 + 64 + 8 + 64 + 1;
    localparam NO = 64 + 1 + 1 + 1 + 32 + 64 + 8 + 1;
    localparam NP = 1 + 1 + 1 + 1 + 1 + 16 + 24;

    reg [NI-1:0] in_q;
    reg [NO-1:0] out_q;
    reg          pce_q;
    reg [NP-1:0] pout_q;

    wire [63:0] s_rdata, m_addr, m_wdata;
    wire [7:0]  m_be;
    wire        s_ready, m_req, m_we, irq;
    wire        de, hs, vs, sof, sol;
    wire [15:0] pixel;
    wire [7:0]  r, g, b;

    gpu2d #(
        .EN_JPEG (EN_JPEG), .EN_MPEG2 (EN_MPEG2), .EN_H264 (EN_H264),
        .JPEG_TW (JPEG_TW), .JPEG_TH (JPEG_TH),
        .MPEG2_TW (MPEG2_TW), .MPEG2_TH (MPEG2_TH)
    ) u_gpu (
        .clk       (clk),
        .rst_n     (rst_n),
        .s_req     (in_q[0]),
        .s_we      (in_q[1]),
        .s_addr    (in_q[13:2]),
        .s_wdata   (in_q[77:14]),
        .s_be      (in_q[85:78]),
        .s_rdata   (s_rdata),
        .s_ready   (s_ready),
        .m_req     (m_req),
        .m_we      (m_we),
        .m_addr    (m_addr),
        .m_wdata   (m_wdata),
        .m_be      (m_be),
        .m_rdata   (in_q[149:86]),
        .m_ready   (in_q[150]),
        .irq       (irq),
        .pix_clk   (pix_clk),
        .pix_rst_n (rst_n),
        .pix_ce    (pce_q),
        .vid_de    (de),
        .vid_hs    (hs),
        .vid_vs    (vs),
        .vid_sof   (sof),
        .vid_sol   (sol),
        .vid_pixel (pixel),
        .vid_r     (r),
        .vid_g     (g),
        .vid_b     (b)
    );

    wire unused_addr = &{1'b0, m_addr[63:32]};

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            in_q  <= {NI{1'b0}};
            out_q <= {NO{1'b0}};
            dout  <= 1'b0;
        end else begin
            in_q  <= {in_q[NI-2:0], din};
            out_q <= {irq, m_be, m_wdata, m_addr[31:0], m_we, m_req, s_ready, s_rdata};
            dout  <= ^out_q;
        end
    end

    always @(posedge pix_clk or negedge rst_n) begin
        if (!rst_n) begin
            pce_q    <= 1'b0;
            pout_q   <= {NP{1'b0}};
            pix_dout <= 1'b0;
        end else begin
            pce_q    <= pix_din;
            pout_q   <= {r, g, b, pixel, sol, sof, vs, hs, de};
            pix_dout <= ^pout_q;
        end
    end
endmodule
