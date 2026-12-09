// scan8 — the inverse scans of an 8x8 block: where the n-th coefficient
// of the scan goes.
//
// What it does
//   Gives the natural address v*8 + u of scan position `k`. With `alt`
//   low that is the zig-zag of ITU-T T.81 Figure A.6, which is also
//   H.262's scan[0] (Figure 7-2); with `alt` high it is H.262's
//   scan[1] (Figure 7-3), the alternate scan. Both figures are printed
//   as "the scan position of each (v, u)"; these tables are their
//   inverses, and `tests/ip_dct8_common.rs` holds them to the figures
//   as printed. Combinational.
module scan8 (
    input  wire [5:0] k,
    input  wire       alt,
    output wire [5:0] nat
);
    function [5:0] zig;
        input [5:0] k;
        reg [5:0] n;
        begin
            case (k)
                6'd0: n = 6'd0; 6'd1: n = 6'd1; 6'd2: n = 6'd8; 6'd3: n = 6'd16; 6'd4: n = 6'd9; 6'd5: n = 6'd2; 6'd6: n = 6'd3; 6'd7: n = 6'd10;
                6'd8: n = 6'd17; 6'd9: n = 6'd24; 6'd10: n = 6'd32; 6'd11: n = 6'd25; 6'd12: n = 6'd18; 6'd13: n = 6'd11; 6'd14: n = 6'd4; 6'd15: n = 6'd5;
                6'd16: n = 6'd12; 6'd17: n = 6'd19; 6'd18: n = 6'd26; 6'd19: n = 6'd33; 6'd20: n = 6'd40; 6'd21: n = 6'd48; 6'd22: n = 6'd41; 6'd23: n = 6'd34;
                6'd24: n = 6'd27; 6'd25: n = 6'd20; 6'd26: n = 6'd13; 6'd27: n = 6'd6; 6'd28: n = 6'd7; 6'd29: n = 6'd14; 6'd30: n = 6'd21; 6'd31: n = 6'd28;
                6'd32: n = 6'd35; 6'd33: n = 6'd42; 6'd34: n = 6'd49; 6'd35: n = 6'd56; 6'd36: n = 6'd57; 6'd37: n = 6'd50; 6'd38: n = 6'd43; 6'd39: n = 6'd36;
                6'd40: n = 6'd29; 6'd41: n = 6'd22; 6'd42: n = 6'd15; 6'd43: n = 6'd23; 6'd44: n = 6'd30; 6'd45: n = 6'd37; 6'd46: n = 6'd44; 6'd47: n = 6'd51;
                6'd48: n = 6'd58; 6'd49: n = 6'd59; 6'd50: n = 6'd52; 6'd51: n = 6'd45; 6'd52: n = 6'd38; 6'd53: n = 6'd31; 6'd54: n = 6'd39; 6'd55: n = 6'd46;
                6'd56: n = 6'd53; 6'd57: n = 6'd60; 6'd58: n = 6'd61; 6'd59: n = 6'd54; 6'd60: n = 6'd47; 6'd61: n = 6'd55; 6'd62: n = 6'd62; default: n = 6'd63;
            endcase
            zig = n;
        end
    endfunction

    function [5:0] alternate;
        input [5:0] k;
        reg [5:0] n;
        begin
            case (k)
                6'd0: n = 6'd0; 6'd1: n = 6'd8; 6'd2: n = 6'd16; 6'd3: n = 6'd24; 6'd4: n = 6'd1; 6'd5: n = 6'd9; 6'd6: n = 6'd2; 6'd7: n = 6'd10;
                6'd8: n = 6'd17; 6'd9: n = 6'd25; 6'd10: n = 6'd32; 6'd11: n = 6'd40; 6'd12: n = 6'd48; 6'd13: n = 6'd56; 6'd14: n = 6'd57; 6'd15: n = 6'd49;
                6'd16: n = 6'd41; 6'd17: n = 6'd33; 6'd18: n = 6'd26; 6'd19: n = 6'd18; 6'd20: n = 6'd3; 6'd21: n = 6'd11; 6'd22: n = 6'd4; 6'd23: n = 6'd12;
                6'd24: n = 6'd19; 6'd25: n = 6'd27; 6'd26: n = 6'd34; 6'd27: n = 6'd42; 6'd28: n = 6'd50; 6'd29: n = 6'd58; 6'd30: n = 6'd35; 6'd31: n = 6'd43;
                6'd32: n = 6'd51; 6'd33: n = 6'd59; 6'd34: n = 6'd20; 6'd35: n = 6'd28; 6'd36: n = 6'd5; 6'd37: n = 6'd13; 6'd38: n = 6'd6; 6'd39: n = 6'd14;
                6'd40: n = 6'd21; 6'd41: n = 6'd29; 6'd42: n = 6'd36; 6'd43: n = 6'd44; 6'd44: n = 6'd52; 6'd45: n = 6'd60; 6'd46: n = 6'd37; 6'd47: n = 6'd45;
                6'd48: n = 6'd53; 6'd49: n = 6'd61; 6'd50: n = 6'd22; 6'd51: n = 6'd30; 6'd52: n = 6'd7; 6'd53: n = 6'd15; 6'd54: n = 6'd23; 6'd55: n = 6'd31;
                6'd56: n = 6'd38; 6'd57: n = 6'd46; 6'd58: n = 6'd54; 6'd59: n = 6'd62; 6'd60: n = 6'd39; 6'd61: n = 6'd47; 6'd62: n = 6'd55; default: n = 6'd63;
            endcase
            alternate = n;
        end
    endfunction

    assign nat = alt ? alternate(k) : zig(k);
endmodule
