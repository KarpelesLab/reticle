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
// What it does not do
//   Write a byte. A caller that wants one reads the lane, changes half of
//   it and writes the lane back.
module n64_rsp_vreg (
    input  wire         clk,
    input  wire [4:0]   ra,
    output wire [127:0] qa,
    input  wire [4:0]   rb,
    output wire [127:0] qb,
    input  wire [4:0]   wa,
    input  wire [7:0]   we,     // bit i is lane i
    input  wire [127:0] wd
);
    genvar g;
    generate
        for (g = 0; g < 8; g = g + 1) begin : g_lane
            reg [15:0] mem [0:31];
            always @(posedge clk) begin
                if (we[g]) mem[wa] <= wd[127 - 16 * g -: 16];
            end
            assign qa[127 - 16 * g -: 16] = mem[ra];
            assign qb[127 - 16 * g -: 16] = mem[rb];
        end
    endgenerate
endmodule
