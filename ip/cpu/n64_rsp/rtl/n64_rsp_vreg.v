// n64_rsp_vreg — the RSP's 32 vector registers.
//
// What it does
//   Thirty-two registers of eight 16-bit lanes, kept as eight memories of
//   32 words, one a lane, so that each lane can be written by itself: a
//   vector load changes one byte at a time, MTC2 two bytes, a
//   single-lane instruction one lane, and LTV a lane each of eight
//   different registers. Two registers are read at once, whole, with no
//   clock: `qa` is register `ra` and `qb` is register `rb`. Lane 0 is the
//   top sixteen bits of a 128-bit value, as the part numbers them.
//
//   A write names one register, `wa`, and the lanes of it to take from
//   `wd`.
//
//   With `spread`, which is for LTV and STV, port B and the write port
//   stop meaning one register: lane i's memory is addressed with the
//   register whose low three bits are i + `turn`, in the eight that `rb`
//   or `wa` is one of. That is one lane from each of eight registers, a
//   diagonal, which is what those two instructions move.
//
// What it does not do
//   Write a byte. A caller that wants one reads the lane, changes half of
//   it and writes the lane back.
//
// Save-state
//   The eight lane memories are the one place the 32 vector registers
//   live, so they carry their own addressed save port rather than riding
//   a wide state vector: `ss_dout` is register `ss_addr` read whole, with
//   no clock, and raising `ss_we` writes `ss_din` to all eight lanes of
//   `ss_addr`. The port is parameter-gated — compile-time dead unless the
//   parent sets `SS_ENABLE` — so with it off the memories keep inferring
//   as RAM and a consumer pays nothing. The parent holds the ordinary
//   write port clear while it streams a restore.
module n64_rsp_vreg #(
    parameter SS_ENABLE = 0
) (
    input  wire         clk,
    input  wire [4:0]   ra,
    output wire [127:0] qa,
    input  wire [4:0]   rb,
    output wire [127:0] qb,
    input  wire         spread,
    input  wire [2:0]   turn,
    input  wire [4:0]   wa,
    input  wire [7:0]   we,     // bit i is lane i
    input  wire [127:0] wd,

    input  wire [4:0]   ss_addr,
    input  wire         ss_we,
    input  wire [127:0] ss_din,
    output wire [127:0] ss_dout
);
    genvar g;
    generate
        for (g = 0; g < 8; g = g + 1) begin : g_lane
            reg [15:0] mem [0:31];
            wire [2:0] diag = g + turn;
            wire [4:0] wa_g = spread ? {wa[4:3], diag} : wa;
            wire [4:0] rb_g = spread ? {rb[4:3], diag} : rb;
            // One muxed write, the save side behind the literal-parameter
            // gate so it folds away at SS_ENABLE zero and the lane keeps
            // the single write and the `ra`/`rb` reads it had before.
            wire       ss_wr = (SS_ENABLE != 0) & ss_we;
            wire       we_mx = ss_wr | we[g];
            wire [4:0] wa_mx = ss_wr ? ss_addr : wa_g;
            wire [15:0] wd_mx = ss_wr ? ss_din[127 - 16 * g -: 16]
                                      : wd[127 - 16 * g -: 16];
            always @(posedge clk) begin
                if (we_mx) mem[wa_mx] <= wd_mx;
            end
            assign qa[127 - 16 * g -: 16] = mem[ra];
            assign qb[127 - 16 * g -: 16] = mem[rb_g];
            // The third read is behind the same gate: at SS_ENABLE zero it
            // is removed, leaving just the `ra`/`rb` reads.
            assign ss_dout[127 - 16 * g -: 16] =
                (SS_ENABLE != 0) ? mem[ss_addr] : 16'd0;
        end
    endgenerate
endmodule
