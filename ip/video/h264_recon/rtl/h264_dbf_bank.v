// h264_dbf_bank — one of `h264_deblock`'s eight sample banks: 128
// bytes in lookup-table memory, one write port and one read port.
//
// What it does
//   Writes land on the clock edge; the read is combinational, so a byte
//   written in one cycle is read in the next. A byte not written since
//   reset reads as zero. This is the shape the flow builds out of
//   lookup tables (`RAM128X1D`, or `RAM64M`s and a multiplexer), not
//   flip-flops: the bank exists so that it is one.
module h264_dbf_bank (
    input  wire       clk,
    input  wire       we,
    input  wire [6:0] wa,
    input  wire [7:0] wd,
    input  wire [6:0] ra,
    output wire [7:0] rd
);
    reg [7:0] m [0:127];

    integer n;
    initial begin
        for (n = 0; n < 128; n = n + 1) m[n] = 8'd0;
    end

    always @(posedge clk) begin
        if (we) m[wa] <= wd;
    end

    assign rd = m[ra];
endmodule
