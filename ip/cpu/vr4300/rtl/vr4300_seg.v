// vr4300_seg — which segment of the VR4300's address space an address
// is in, in the mode given.
//
// What it does
//   Combinational. For a 64-bit virtual address and the processor's
//   mode — user, supervisor or neither (kernel), each with its 64-bit
//   addressing bit, and ERL — it says whether the address is outside
//   every segment that mode has (`bad`, an address error), or in one
//   that is not mapped (`direct`), and of those whether it is cached
//   (`cached`: kseg0 unless Config.K0 says not, the 64-bit unmapped
//   segment by bits 61:59) and whether it is in kseg0 or kseg1, whose
//   physical address drops the top three bits (`k`). Neither `bad` nor
//   `direct` is an address the TLB maps. The manual's figures 5-4 to
//   5-7 are the map; ip/cpu/vr4300/README.md says what of it is
//   measured.
//
// What it does not do
//   It holds nothing. `vr4300` has two, each a state ahead of where its
//   answer is used, and registers what they say.
module vr4300_seg (
    input  wire [63:0] va,
    input  wire        user,
    input  wire        sup,
    input  wire        ux,
    input  wire        sx,
    input  wire        kx,
    input  wire        erl,
    input  wire        k0_on,
    output reg         bad,
    output reg         direct,
    output reg         cached,
    output reg         k
);
    wire [1:0] top    = va[63:62];
    wire       low40  = (va[61:40] == 22'd0);
    wire       low31  = (va[63:31] == 33'd0);
    wire       sext   = (va[63:32] == {32{va[31]}});
    wire       compat = (va[63:31] == {33{1'b1}});
    wire       csseg  = compat & (va[30:29] == 2'b10);

    always @(*) begin
        bad    = 1'b0;
        direct = 1'b0;
        cached = 1'b0;
        k      = 1'b0;
        if (user) begin
            bad = ux ? ~((top == 2'd0) & low40) : ~low31;
        end else if (sup) begin
            if (sx)
                bad = ~((~top[1] & low40) | csseg);
            else
                bad = ~(low31 | csseg);
        end else if (kx & ~compat) begin
            case (top)
                2'd0: begin
                    if (~low40)            bad    = 1'b1;
                    else if (erl & low31)  direct = 1'b1;
                end
                2'd1: bad = ~low40;
                2'd2: begin
                    if (va[58:32] != 27'd0) bad = 1'b1;
                    else begin
                        direct = 1'b1;
                        cached = (va[61:59] != 3'd2);
                    end
                end
                default: bad = ~(low40 & (va[39:31] != 9'h1FF));
            endcase
        end else if (~sext) begin
            bad = 1'b1;
        end else if (~va[31]) begin
            direct = erl;
        end else if (~va[30]) begin
            direct = 1'b1;
            cached = ~va[29] & k0_on;           // kseg0, not kseg1
            k      = 1'b1;
        end
    end
endmodule
