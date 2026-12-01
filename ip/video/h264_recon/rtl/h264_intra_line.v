// h264_intra_line — the neighbours of the Intra_4x4 or Intra_8x8 block
// being predicted, for `h264_intra`: 32 bytes written a lane at a time
// and read at three lanes at once.
//
// What it does
//   Every sample of a block is (E[lo] + 2 E[mid] + E[hi] + 2) >> 2 over
//   three of the block's neighbours (see `h264_intra`), so a word of
//   four samples reads twelve lanes in one cycle. A lookup table is a
//   32-entry memory with one read address, and a memory of this shape
//   is what the flow builds out of them; three memories with the same
//   contents give three reads, and `h264_intra` has four of this
//   module. Choosing twelve bytes out of 25 registers with multiplexers
//   instead was 770 lookup tables.
//
//   Writes land on the clock edge; reads are combinational. A lane that
//   has not been written since reset reads as zero.
module h264_intra_line (
    input  wire       clk,
    input  wire       we,
    input  wire [4:0] wa,
    input  wire [7:0] wd,
    input  wire [4:0] ra_lo,
    input  wire [4:0] ra_mid,
    input  wire [4:0] ra_hi,
    output wire [7:0] rd_lo,
    output wire [7:0] rd_mid,
    output wire [7:0] rd_hi
);
    reg [7:0] m_lo  [0:31];
    reg [7:0] m_mid [0:31];
    reg [7:0] m_hi  [0:31];

    integer n;
    initial begin
        for (n = 0; n < 32; n = n + 1) begin
            m_lo[n]  = 8'd0;
            m_mid[n] = 8'd0;
            m_hi[n]  = 8'd0;
        end
    end

    always @(posedge clk) begin
        if (we) begin
            m_lo[wa]  <= wd;
            m_mid[wa] <= wd;
            m_hi[wa]  <= wd;
        end
    end

    assign rd_lo  = m_lo[ra_lo];
    assign rd_mid = m_mid[ra_mid];
    assign rd_hi  = m_hi[ra_hi];
endmodule
