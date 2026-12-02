// dsp_one_operand_register -- a multiplier with a register on one operand
// and none on the other, for the timing model of a `DSP48E1`.
//
// `reticle fpga` takes `bq` into the block as its `B` register (`BREG` 1)
// and leaves `AREG`, `MREG` and `PREG` 0: `a` comes through logic, and the
// product goes through logic before its register. In the part there are
// then two paths, and they do not join:
//
//     b      -> the block's B register                    (ends there)
//     aq, B register -> the multiplier -> y's register
//
// The flow's timing model (`src/fpga/xray/timing.rs`, `dsp_timing`) gives
// a block the registers of its operand with fewer when both operands have
// signals, so this block is timed as having none: one path from `bsrc`
// through `b`'s logic *and the multiplier* to `y`. That path does not
// exist. `h264_residual` met it on 2 December 2026 as a reported 22.24 ns
// (ip/video/h264_recon/README.md, "Resources"), and avoids it by resetting
// the register, which the flow then leaves in the fabric.
// `a_block_with_one_operand_register_is_timed_as_having_none` in that file
// pins what the model does today.
//
//     reticle fpga testdata/fpga/dsp_one_operand_register.v \
//         --device xc7a100t-fgg484 --report
module dsp_one_operand_register (
    input  wire        clk,
    input  wire [17:0] a,
    input  wire [17:0] b,
    input  wire [17:0] k,
    output reg  [35:0] y
);
    reg  [17:0] aq, bsrc, bq;
    wire [17:0] a_mixed = aq ^ {aq[8:0], aq[17:9]} ^ k;
    wire [35:0] product = a_mixed * bq;
    always @(posedge clk) begin
        aq   <= a;
        bsrc <= b;
        bq   <= bsrc + k;
        y    <= product ^ {k, k};
    end
endmodule
