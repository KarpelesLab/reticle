// dsp_one_operand_register_fpga -- `dsp_one_operand_register` behind the
// four pins of testdata/ip/h264_dec_fpga.xdc, so that it can be placed,
// routed and timed: its inputs shifted in from one pin, its product folded
// onto another. What is timed is the multiplier and not a pad.
//
// The block is mapped with `BREG` 1 and `AREG`, `MREG`, `PREG` 0. Until
// 2026-12-03 the routed estimate's latest path ran from `bsrc` through the
// adder in front of the `B` register *and on through the multiplier* to
// `y`, a path the part does not have. See `xray::timing`'s
// `dsp_operand_registers`.
//
//     reticle fpga testdata/fpga/dsp_one_operand_register_fpga.v \
//         testdata/fpga/dsp_one_operand_register.v \
//         --top dsp_one_operand_register_fpga --device xc7a100t-fgg484 \
//         --speed-grade 2 --timing-driven \
//         --constraints testdata/ip/h264_dec_fpga.xdc --bitstream /tmp/dsp.bit
module dsp_one_operand_register_fpga (
    input  wire clk,
    input  wire rst_n,
    input  wire sin,
    output reg  sout
);
    reg  [53:0] in_r;
    wire [35:0] y;

    dsp_one_operand_register dut (
        .clk(clk), .a(in_r[17:0]), .b(in_r[35:18]), .k(in_r[53:36]), .y(y)
    );

    always @(posedge clk) begin
        if (rst_n) in_r <= {in_r[52:0], sin};
        sout <= ^y;
    end
endmodule
