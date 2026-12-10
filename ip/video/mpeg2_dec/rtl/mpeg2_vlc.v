// mpeg2_vlc — the variable length codes of ITU-T H.262 Annex B, decoded
// from a 16-bit window onto the bitstream (`w[15]` the next bit).
//
// What it does
//   Every table the decoder reads is decoded at once, combinationally,
//   from the same window; the caller uses the one its syntax element
//   needs and consumes that table's length. A length of 0 means the
//   window starts with no code of that table.
//
//     mba    Table B.1, macroblock_address_increment: 1..33, 34 for
//            macroblock_escape
//     mbt_i, mbt_p, mbt_b
//            Tables B.2, B.3, B.4, macroblock_type, as {quant,
//            motion_forward, motion_backward, pattern, intra}
//     cbp    Table B.9, coded_block_pattern_420 (cbp)
//     mcode  Table B.10, motion_code, -16..16, two's complement
//     dcl, dcc
//            Tables B.12, B.13, dct_dc_size for luminance, chrominance
//     dct0, dct1
//            Tables B.14 and B.15, DCT coefficients, as {eob, esc,
//            run[5:0], level[5:0]}; the length excludes the sign bit
//            that follows a run/level code. B.14's "1 s" for the first
//            coefficient of a non-intra block (its Note 3) is not here:
//            the caller handles that one code. dct0_skip and dct1_skip
//            are what the code consumes, sign or escape fields included.
//            dct0_neg and dct0_nlev (and dct1's) are the sign bit after
//            the code and the level negated, so that the caller's signed
//            level waits for no shift by the length; their columns were
//            added to the transcription by a second script, from each
//            row's length and level.
//
//   The tables were transcribed by a script from the text of the
//   02/2000 edition, not typed: it checked that each table is
//   prefix-free, has the number of codes Annex B lists, and that B.14
//   and B.15 hold the same set of (run, level) pairs. The same
//   transcription is in tests/mpeg2_vlc/mod.rs for the test's model, so
//   a transcription error would be shared: the comparison with ffmpeg's
//   decodes is what stands outside it.
module mpeg2_vlc (
    input  wire [15:0] w,
    output reg  [3:0]  mba_len,
    output reg  [5:0]  mba,
    output reg  [2:0]  mbt_i_len,
    output reg  [4:0]  mbt_i,
    output reg  [2:0]  mbt_p_len,
    output reg  [4:0]  mbt_p,
    output reg  [2:0]  mbt_b_len,
    output reg  [4:0]  mbt_b,
    output reg  [3:0]  cbp_len,
    output reg  [5:0]  cbp,
    output reg  [3:0]  mcode_len,
    output reg  [4:0]  mcode,
    output reg  [3:0]  dcl_len,
    output reg  [3:0]  dcl,
    output reg  [3:0]  dcc_len,
    output reg  [3:0]  dcc,
    output reg  [4:0]  dct0_len,
    output reg  [13:0] dct0,
    output reg  [4:0]  dct1_len,
    output reg  [13:0] dct1,
    // What a B.14 / B.15 code consumes: its length and the sign bit
    // after it, the length alone for end of block, 24 for an escape
    // (6 + 6 + 12), 0 for none. In the table so that no adder follows
    // the decode on the way back into the window.
    output reg  [5:0]  dct0_skip,
    output reg  [5:0]  dct1_skip,
    // The same for a code of at most 8 bits, from w[15:8] alone: 0 for
    // a longer code, or none. A table of eight inputs is two lookup
    // tables deep where the whole one is several more.
    output reg  [5:0]  dct0_fskip,
    output reg  [5:0]  dct1_fskip,
    // The bit after the window, and for a B.14 / B.15 run/level code its
    // sign (the bit after the code: `w_next` after a 16-bit one) and the
    // level negated, six bits (the level is 1 to 40). So the signed
    // level is a choice between two table outputs, not a shift of the
    // window by the code's length and a negation after it.
    input  wire        w_next,
    output reg         dct0_neg,
    output reg  [5:0]  dct0_nlev,
    output reg         dct1_neg,
    output reg  [5:0]  dct1_nlev
);
    wire [16:0] wx = {w, w_next};
    always @(*) begin
        casez (w)
            16'b1???????????????: begin mba_len = 4'd1; mba = 6'd1; end
            16'b0000010101??????: begin mba_len = 4'd10; mba = 6'd18; end
            16'b011?????????????: begin mba_len = 4'd3; mba = 6'd2; end
            16'b0000010100??????: begin mba_len = 4'd10; mba = 6'd19; end
            16'b010?????????????: begin mba_len = 4'd3; mba = 6'd3; end
            16'b0000010011??????: begin mba_len = 4'd10; mba = 6'd20; end
            16'b0011????????????: begin mba_len = 4'd4; mba = 6'd4; end
            16'b0000010010??????: begin mba_len = 4'd10; mba = 6'd21; end
            16'b0010????????????: begin mba_len = 4'd4; mba = 6'd5; end
            16'b00000100011?????: begin mba_len = 4'd11; mba = 6'd22; end
            16'b00011???????????: begin mba_len = 4'd5; mba = 6'd6; end
            16'b00000100010?????: begin mba_len = 4'd11; mba = 6'd23; end
            16'b00010???????????: begin mba_len = 4'd5; mba = 6'd7; end
            16'b00000100001?????: begin mba_len = 4'd11; mba = 6'd24; end
            16'b0000111?????????: begin mba_len = 4'd7; mba = 6'd8; end
            16'b00000100000?????: begin mba_len = 4'd11; mba = 6'd25; end
            16'b0000110?????????: begin mba_len = 4'd7; mba = 6'd9; end
            16'b00000011111?????: begin mba_len = 4'd11; mba = 6'd26; end
            16'b00001011????????: begin mba_len = 4'd8; mba = 6'd10; end
            16'b00000011110?????: begin mba_len = 4'd11; mba = 6'd27; end
            16'b00001010????????: begin mba_len = 4'd8; mba = 6'd11; end
            16'b00000011101?????: begin mba_len = 4'd11; mba = 6'd28; end
            16'b00001001????????: begin mba_len = 4'd8; mba = 6'd12; end
            16'b00000011100?????: begin mba_len = 4'd11; mba = 6'd29; end
            16'b00001000????????: begin mba_len = 4'd8; mba = 6'd13; end
            16'b00000011011?????: begin mba_len = 4'd11; mba = 6'd30; end
            16'b00000111????????: begin mba_len = 4'd8; mba = 6'd14; end
            16'b00000011010?????: begin mba_len = 4'd11; mba = 6'd31; end
            16'b00000110????????: begin mba_len = 4'd8; mba = 6'd15; end
            16'b00000011001?????: begin mba_len = 4'd11; mba = 6'd32; end
            16'b0000010111??????: begin mba_len = 4'd10; mba = 6'd16; end
            16'b00000011000?????: begin mba_len = 4'd11; mba = 6'd33; end
            16'b0000010110??????: begin mba_len = 4'd10; mba = 6'd17; end
            16'b00000001000?????: begin mba_len = 4'd11; mba = 6'd34; end
            default: begin mba_len = 4'd0; mba = 6'd0; end
        endcase
    end
    always @(*) begin
        casez (w)
            16'b1???????????????: begin mbt_i_len = 3'd1; mbt_i = 5'b00001; end
            16'b01??????????????: begin mbt_i_len = 3'd2; mbt_i = 5'b10001; end
            default: begin mbt_i_len = 3'd0; mbt_i = 5'd0; end
        endcase
    end
    always @(*) begin
        casez (w)
            16'b1???????????????: begin mbt_p_len = 3'd1; mbt_p = 5'b01010; end
            16'b01??????????????: begin mbt_p_len = 3'd2; mbt_p = 5'b00010; end
            16'b001?????????????: begin mbt_p_len = 3'd3; mbt_p = 5'b01000; end
            16'b00011???????????: begin mbt_p_len = 3'd5; mbt_p = 5'b00001; end
            16'b00010???????????: begin mbt_p_len = 3'd5; mbt_p = 5'b11010; end
            16'b00001???????????: begin mbt_p_len = 3'd5; mbt_p = 5'b10010; end
            16'b000001??????????: begin mbt_p_len = 3'd6; mbt_p = 5'b10001; end
            default: begin mbt_p_len = 3'd0; mbt_p = 5'd0; end
        endcase
    end
    always @(*) begin
        casez (w)
            16'b10??????????????: begin mbt_b_len = 3'd2; mbt_b = 5'b01100; end
            16'b11??????????????: begin mbt_b_len = 3'd2; mbt_b = 5'b01110; end
            16'b010?????????????: begin mbt_b_len = 3'd3; mbt_b = 5'b00100; end
            16'b011?????????????: begin mbt_b_len = 3'd3; mbt_b = 5'b00110; end
            16'b0010????????????: begin mbt_b_len = 3'd4; mbt_b = 5'b01000; end
            16'b0011????????????: begin mbt_b_len = 3'd4; mbt_b = 5'b01010; end
            16'b00011???????????: begin mbt_b_len = 3'd5; mbt_b = 5'b00001; end
            16'b00010???????????: begin mbt_b_len = 3'd5; mbt_b = 5'b11110; end
            16'b000011??????????: begin mbt_b_len = 3'd6; mbt_b = 5'b11010; end
            16'b000010??????????: begin mbt_b_len = 3'd6; mbt_b = 5'b10110; end
            16'b000001??????????: begin mbt_b_len = 3'd6; mbt_b = 5'b10001; end
            default: begin mbt_b_len = 3'd0; mbt_b = 5'd0; end
        endcase
    end
    always @(*) begin
        casez (w)
            16'b111?????????????: begin cbp_len = 4'd3; cbp = 6'd60; end
            16'b00011100????????: begin cbp_len = 4'd8; cbp = 6'd35; end
            16'b1101????????????: begin cbp_len = 4'd4; cbp = 6'd4; end
            16'b00011011????????: begin cbp_len = 4'd8; cbp = 6'd13; end
            16'b1100????????????: begin cbp_len = 4'd4; cbp = 6'd8; end
            16'b00011010????????: begin cbp_len = 4'd8; cbp = 6'd49; end
            16'b1011????????????: begin cbp_len = 4'd4; cbp = 6'd16; end
            16'b00011001????????: begin cbp_len = 4'd8; cbp = 6'd21; end
            16'b1010????????????: begin cbp_len = 4'd4; cbp = 6'd32; end
            16'b00011000????????: begin cbp_len = 4'd8; cbp = 6'd41; end
            16'b10011???????????: begin cbp_len = 4'd5; cbp = 6'd12; end
            16'b00010111????????: begin cbp_len = 4'd8; cbp = 6'd14; end
            16'b10010???????????: begin cbp_len = 4'd5; cbp = 6'd48; end
            16'b00010110????????: begin cbp_len = 4'd8; cbp = 6'd50; end
            16'b10001???????????: begin cbp_len = 4'd5; cbp = 6'd20; end
            16'b00010101????????: begin cbp_len = 4'd8; cbp = 6'd22; end
            16'b10000???????????: begin cbp_len = 4'd5; cbp = 6'd40; end
            16'b00010100????????: begin cbp_len = 4'd8; cbp = 6'd42; end
            16'b01111???????????: begin cbp_len = 4'd5; cbp = 6'd28; end
            16'b00010011????????: begin cbp_len = 4'd8; cbp = 6'd15; end
            16'b01110???????????: begin cbp_len = 4'd5; cbp = 6'd44; end
            16'b00010010????????: begin cbp_len = 4'd8; cbp = 6'd51; end
            16'b01101???????????: begin cbp_len = 4'd5; cbp = 6'd52; end
            16'b00010001????????: begin cbp_len = 4'd8; cbp = 6'd23; end
            16'b01100???????????: begin cbp_len = 4'd5; cbp = 6'd56; end
            16'b00010000????????: begin cbp_len = 4'd8; cbp = 6'd43; end
            16'b01011???????????: begin cbp_len = 4'd5; cbp = 6'd1; end
            16'b00001111????????: begin cbp_len = 4'd8; cbp = 6'd25; end
            16'b01010???????????: begin cbp_len = 4'd5; cbp = 6'd61; end
            16'b00001110????????: begin cbp_len = 4'd8; cbp = 6'd37; end
            16'b01001???????????: begin cbp_len = 4'd5; cbp = 6'd2; end
            16'b00001101????????: begin cbp_len = 4'd8; cbp = 6'd26; end
            16'b01000???????????: begin cbp_len = 4'd5; cbp = 6'd62; end
            16'b00001100????????: begin cbp_len = 4'd8; cbp = 6'd38; end
            16'b001111??????????: begin cbp_len = 4'd6; cbp = 6'd24; end
            16'b00001011????????: begin cbp_len = 4'd8; cbp = 6'd29; end
            16'b001110??????????: begin cbp_len = 4'd6; cbp = 6'd36; end
            16'b00001010????????: begin cbp_len = 4'd8; cbp = 6'd45; end
            16'b001101??????????: begin cbp_len = 4'd6; cbp = 6'd3; end
            16'b00001001????????: begin cbp_len = 4'd8; cbp = 6'd53; end
            16'b001100??????????: begin cbp_len = 4'd6; cbp = 6'd63; end
            16'b00001000????????: begin cbp_len = 4'd8; cbp = 6'd57; end
            16'b0010111?????????: begin cbp_len = 4'd7; cbp = 6'd5; end
            16'b00000111????????: begin cbp_len = 4'd8; cbp = 6'd30; end
            16'b0010110?????????: begin cbp_len = 4'd7; cbp = 6'd9; end
            16'b00000110????????: begin cbp_len = 4'd8; cbp = 6'd46; end
            16'b0010101?????????: begin cbp_len = 4'd7; cbp = 6'd17; end
            16'b00000101????????: begin cbp_len = 4'd8; cbp = 6'd54; end
            16'b0010100?????????: begin cbp_len = 4'd7; cbp = 6'd33; end
            16'b00000100????????: begin cbp_len = 4'd8; cbp = 6'd58; end
            16'b0010011?????????: begin cbp_len = 4'd7; cbp = 6'd6; end
            16'b000000111???????: begin cbp_len = 4'd9; cbp = 6'd31; end
            16'b0010010?????????: begin cbp_len = 4'd7; cbp = 6'd10; end
            16'b000000110???????: begin cbp_len = 4'd9; cbp = 6'd47; end
            16'b0010001?????????: begin cbp_len = 4'd7; cbp = 6'd18; end
            16'b000000101???????: begin cbp_len = 4'd9; cbp = 6'd55; end
            16'b0010000?????????: begin cbp_len = 4'd7; cbp = 6'd34; end
            16'b000000100???????: begin cbp_len = 4'd9; cbp = 6'd59; end
            16'b00011111????????: begin cbp_len = 4'd8; cbp = 6'd7; end
            16'b000000011???????: begin cbp_len = 4'd9; cbp = 6'd27; end
            16'b00011110????????: begin cbp_len = 4'd8; cbp = 6'd11; end
            16'b000000010???????: begin cbp_len = 4'd9; cbp = 6'd39; end
            16'b00011101????????: begin cbp_len = 4'd8; cbp = 6'd19; end
            16'b000000001???????: begin cbp_len = 4'd9; cbp = 6'd0; end
            default: begin cbp_len = 4'd0; cbp = 6'd0; end
        endcase
    end
    always @(*) begin
        casez (w)
            16'b00000011001?????: begin mcode_len = 4'd11; mcode = -5'sd16; end
            16'b00000011011?????: begin mcode_len = 4'd11; mcode = -5'sd15; end
            16'b00000011101?????: begin mcode_len = 4'd11; mcode = -5'sd14; end
            16'b00000011111?????: begin mcode_len = 4'd11; mcode = -5'sd13; end
            16'b00000100001?????: begin mcode_len = 4'd11; mcode = -5'sd12; end
            16'b00000100011?????: begin mcode_len = 4'd11; mcode = -5'sd11; end
            16'b0000010011??????: begin mcode_len = 4'd10; mcode = -5'sd10; end
            16'b0000010101??????: begin mcode_len = 4'd10; mcode = -5'sd9; end
            16'b0000010111??????: begin mcode_len = 4'd10; mcode = -5'sd8; end
            16'b00000111????????: begin mcode_len = 4'd8; mcode = -5'sd7; end
            16'b00001001????????: begin mcode_len = 4'd8; mcode = -5'sd6; end
            16'b00001011????????: begin mcode_len = 4'd8; mcode = -5'sd5; end
            16'b0000111?????????: begin mcode_len = 4'd7; mcode = -5'sd4; end
            16'b00011???????????: begin mcode_len = 4'd5; mcode = -5'sd3; end
            16'b0011????????????: begin mcode_len = 4'd4; mcode = -5'sd2; end
            16'b011?????????????: begin mcode_len = 4'd3; mcode = -5'sd1; end
            16'b1???????????????: begin mcode_len = 4'd1; mcode = 5'd0; end
            16'b010?????????????: begin mcode_len = 4'd3; mcode = 5'd1; end
            16'b0010????????????: begin mcode_len = 4'd4; mcode = 5'd2; end
            16'b00010???????????: begin mcode_len = 4'd5; mcode = 5'd3; end
            16'b0000110?????????: begin mcode_len = 4'd7; mcode = 5'd4; end
            16'b00001010????????: begin mcode_len = 4'd8; mcode = 5'd5; end
            16'b00001000????????: begin mcode_len = 4'd8; mcode = 5'd6; end
            16'b00000110????????: begin mcode_len = 4'd8; mcode = 5'd7; end
            16'b0000010110??????: begin mcode_len = 4'd10; mcode = 5'd8; end
            16'b0000010100??????: begin mcode_len = 4'd10; mcode = 5'd9; end
            16'b0000010010??????: begin mcode_len = 4'd10; mcode = 5'd10; end
            16'b00000100010?????: begin mcode_len = 4'd11; mcode = 5'd11; end
            16'b00000100000?????: begin mcode_len = 4'd11; mcode = 5'd12; end
            16'b00000011110?????: begin mcode_len = 4'd11; mcode = 5'd13; end
            16'b00000011100?????: begin mcode_len = 4'd11; mcode = 5'd14; end
            16'b00000011010?????: begin mcode_len = 4'd11; mcode = 5'd15; end
            16'b00000011000?????: begin mcode_len = 4'd11; mcode = 5'd16; end
            default: begin mcode_len = 4'd0; mcode = 5'd0; end
        endcase
    end
    always @(*) begin
        casez (w)
            16'b100?????????????: begin dcl_len = 4'd3; dcl = 4'd0; end
            16'b00??????????????: begin dcl_len = 4'd2; dcl = 4'd1; end
            16'b01??????????????: begin dcl_len = 4'd2; dcl = 4'd2; end
            16'b101?????????????: begin dcl_len = 4'd3; dcl = 4'd3; end
            16'b110?????????????: begin dcl_len = 4'd3; dcl = 4'd4; end
            16'b1110????????????: begin dcl_len = 4'd4; dcl = 4'd5; end
            16'b11110???????????: begin dcl_len = 4'd5; dcl = 4'd6; end
            16'b111110??????????: begin dcl_len = 4'd6; dcl = 4'd7; end
            16'b1111110?????????: begin dcl_len = 4'd7; dcl = 4'd8; end
            16'b11111110????????: begin dcl_len = 4'd8; dcl = 4'd9; end
            16'b111111110???????: begin dcl_len = 4'd9; dcl = 4'd10; end
            16'b111111111???????: begin dcl_len = 4'd9; dcl = 4'd11; end
            default: begin dcl_len = 4'd0; dcl = 4'd0; end
        endcase
    end
    always @(*) begin
        casez (w)
            16'b00??????????????: begin dcc_len = 4'd2; dcc = 4'd0; end
            16'b01??????????????: begin dcc_len = 4'd2; dcc = 4'd1; end
            16'b10??????????????: begin dcc_len = 4'd2; dcc = 4'd2; end
            16'b110?????????????: begin dcc_len = 4'd3; dcc = 4'd3; end
            16'b1110????????????: begin dcc_len = 4'd4; dcc = 4'd4; end
            16'b11110???????????: begin dcc_len = 4'd5; dcc = 4'd5; end
            16'b111110??????????: begin dcc_len = 4'd6; dcc = 4'd6; end
            16'b1111110?????????: begin dcc_len = 4'd7; dcc = 4'd7; end
            16'b11111110????????: begin dcc_len = 4'd8; dcc = 4'd8; end
            16'b111111110???????: begin dcc_len = 4'd9; dcc = 4'd9; end
            16'b1111111110??????: begin dcc_len = 4'd10; dcc = 4'd10; end
            16'b1111111111??????: begin dcc_len = 4'd10; dcc = 4'd11; end
            default: begin dcc_len = 4'd0; dcc = 4'd0; end
        endcase
    end
    always @(*) begin
        casez (w)
            16'b10??????????????: begin dct0_len = 5'd2; dct0 = {2'b10, 12'd0}; dct0_skip = 6'd2; dct0_neg = 1'b0; dct0_nlev = 6'd0; end
            16'b11??????????????: begin dct0_len = 5'd2; dct0 = {2'b00, 6'd0, 6'd1}; dct0_skip = 6'd3; dct0_neg = wx[14]; dct0_nlev = 6'd63; end
            16'b011?????????????: begin dct0_len = 5'd3; dct0 = {2'b00, 6'd1, 6'd1}; dct0_skip = 6'd4; dct0_neg = wx[13]; dct0_nlev = 6'd63; end
            16'b0100????????????: begin dct0_len = 5'd4; dct0 = {2'b00, 6'd0, 6'd2}; dct0_skip = 6'd5; dct0_neg = wx[12]; dct0_nlev = 6'd62; end
            16'b0101????????????: begin dct0_len = 5'd4; dct0 = {2'b00, 6'd2, 6'd1}; dct0_skip = 6'd5; dct0_neg = wx[12]; dct0_nlev = 6'd63; end
            16'b00101???????????: begin dct0_len = 5'd5; dct0 = {2'b00, 6'd0, 6'd3}; dct0_skip = 6'd6; dct0_neg = wx[11]; dct0_nlev = 6'd61; end
            16'b00111???????????: begin dct0_len = 5'd5; dct0 = {2'b00, 6'd3, 6'd1}; dct0_skip = 6'd6; dct0_neg = wx[11]; dct0_nlev = 6'd63; end
            16'b00110???????????: begin dct0_len = 5'd5; dct0 = {2'b00, 6'd4, 6'd1}; dct0_skip = 6'd6; dct0_neg = wx[11]; dct0_nlev = 6'd63; end
            16'b000110??????????: begin dct0_len = 5'd6; dct0 = {2'b00, 6'd1, 6'd2}; dct0_skip = 6'd7; dct0_neg = wx[10]; dct0_nlev = 6'd62; end
            16'b000111??????????: begin dct0_len = 5'd6; dct0 = {2'b00, 6'd5, 6'd1}; dct0_skip = 6'd7; dct0_neg = wx[10]; dct0_nlev = 6'd63; end
            16'b000101??????????: begin dct0_len = 5'd6; dct0 = {2'b00, 6'd6, 6'd1}; dct0_skip = 6'd7; dct0_neg = wx[10]; dct0_nlev = 6'd63; end
            16'b000100??????????: begin dct0_len = 5'd6; dct0 = {2'b00, 6'd7, 6'd1}; dct0_skip = 6'd7; dct0_neg = wx[10]; dct0_nlev = 6'd63; end
            16'b0000110?????????: begin dct0_len = 5'd7; dct0 = {2'b00, 6'd0, 6'd4}; dct0_skip = 6'd8; dct0_neg = wx[9]; dct0_nlev = 6'd60; end
            16'b0000100?????????: begin dct0_len = 5'd7; dct0 = {2'b00, 6'd2, 6'd2}; dct0_skip = 6'd8; dct0_neg = wx[9]; dct0_nlev = 6'd62; end
            16'b0000111?????????: begin dct0_len = 5'd7; dct0 = {2'b00, 6'd8, 6'd1}; dct0_skip = 6'd8; dct0_neg = wx[9]; dct0_nlev = 6'd63; end
            16'b0000101?????????: begin dct0_len = 5'd7; dct0 = {2'b00, 6'd9, 6'd1}; dct0_skip = 6'd8; dct0_neg = wx[9]; dct0_nlev = 6'd63; end
            16'b000001??????????: begin dct0_len = 5'd6; dct0 = {2'b01, 12'd0}; dct0_skip = 6'd24; dct0_neg = 1'b0; dct0_nlev = 6'd0; end
            16'b00100110????????: begin dct0_len = 5'd8; dct0 = {2'b00, 6'd0, 6'd5}; dct0_skip = 6'd9; dct0_neg = wx[8]; dct0_nlev = 6'd59; end
            16'b00100001????????: begin dct0_len = 5'd8; dct0 = {2'b00, 6'd0, 6'd6}; dct0_skip = 6'd9; dct0_neg = wx[8]; dct0_nlev = 6'd58; end
            16'b00100101????????: begin dct0_len = 5'd8; dct0 = {2'b00, 6'd1, 6'd3}; dct0_skip = 6'd9; dct0_neg = wx[8]; dct0_nlev = 6'd61; end
            16'b00100100????????: begin dct0_len = 5'd8; dct0 = {2'b00, 6'd3, 6'd2}; dct0_skip = 6'd9; dct0_neg = wx[8]; dct0_nlev = 6'd62; end
            16'b00100111????????: begin dct0_len = 5'd8; dct0 = {2'b00, 6'd10, 6'd1}; dct0_skip = 6'd9; dct0_neg = wx[8]; dct0_nlev = 6'd63; end
            16'b00100011????????: begin dct0_len = 5'd8; dct0 = {2'b00, 6'd11, 6'd1}; dct0_skip = 6'd9; dct0_neg = wx[8]; dct0_nlev = 6'd63; end
            16'b00100010????????: begin dct0_len = 5'd8; dct0 = {2'b00, 6'd12, 6'd1}; dct0_skip = 6'd9; dct0_neg = wx[8]; dct0_nlev = 6'd63; end
            16'b00100000????????: begin dct0_len = 5'd8; dct0 = {2'b00, 6'd13, 6'd1}; dct0_skip = 6'd9; dct0_neg = wx[8]; dct0_nlev = 6'd63; end
            16'b0000001010??????: begin dct0_len = 5'd10; dct0 = {2'b00, 6'd0, 6'd7}; dct0_skip = 6'd11; dct0_neg = wx[6]; dct0_nlev = 6'd57; end
            16'b0000001100??????: begin dct0_len = 5'd10; dct0 = {2'b00, 6'd1, 6'd4}; dct0_skip = 6'd11; dct0_neg = wx[6]; dct0_nlev = 6'd60; end
            16'b0000001011??????: begin dct0_len = 5'd10; dct0 = {2'b00, 6'd2, 6'd3}; dct0_skip = 6'd11; dct0_neg = wx[6]; dct0_nlev = 6'd61; end
            16'b0000001111??????: begin dct0_len = 5'd10; dct0 = {2'b00, 6'd4, 6'd2}; dct0_skip = 6'd11; dct0_neg = wx[6]; dct0_nlev = 6'd62; end
            16'b0000001001??????: begin dct0_len = 5'd10; dct0 = {2'b00, 6'd5, 6'd2}; dct0_skip = 6'd11; dct0_neg = wx[6]; dct0_nlev = 6'd62; end
            16'b0000001110??????: begin dct0_len = 5'd10; dct0 = {2'b00, 6'd14, 6'd1}; dct0_skip = 6'd11; dct0_neg = wx[6]; dct0_nlev = 6'd63; end
            16'b0000001101??????: begin dct0_len = 5'd10; dct0 = {2'b00, 6'd15, 6'd1}; dct0_skip = 6'd11; dct0_neg = wx[6]; dct0_nlev = 6'd63; end
            16'b0000001000??????: begin dct0_len = 5'd10; dct0 = {2'b00, 6'd16, 6'd1}; dct0_skip = 6'd11; dct0_neg = wx[6]; dct0_nlev = 6'd63; end
            16'b000000011101????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd0, 6'd8}; dct0_skip = 6'd13; dct0_neg = wx[4]; dct0_nlev = 6'd56; end
            16'b000000011000????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd0, 6'd9}; dct0_skip = 6'd13; dct0_neg = wx[4]; dct0_nlev = 6'd55; end
            16'b000000010011????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd0, 6'd10}; dct0_skip = 6'd13; dct0_neg = wx[4]; dct0_nlev = 6'd54; end
            16'b000000010000????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd0, 6'd11}; dct0_skip = 6'd13; dct0_neg = wx[4]; dct0_nlev = 6'd53; end
            16'b000000011011????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd1, 6'd5}; dct0_skip = 6'd13; dct0_neg = wx[4]; dct0_nlev = 6'd59; end
            16'b000000010100????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd2, 6'd4}; dct0_skip = 6'd13; dct0_neg = wx[4]; dct0_nlev = 6'd60; end
            16'b000000011100????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd3, 6'd3}; dct0_skip = 6'd13; dct0_neg = wx[4]; dct0_nlev = 6'd61; end
            16'b000000010010????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd4, 6'd3}; dct0_skip = 6'd13; dct0_neg = wx[4]; dct0_nlev = 6'd61; end
            16'b000000011110????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd6, 6'd2}; dct0_skip = 6'd13; dct0_neg = wx[4]; dct0_nlev = 6'd62; end
            16'b000000010101????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd7, 6'd2}; dct0_skip = 6'd13; dct0_neg = wx[4]; dct0_nlev = 6'd62; end
            16'b000000010001????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd8, 6'd2}; dct0_skip = 6'd13; dct0_neg = wx[4]; dct0_nlev = 6'd62; end
            16'b000000011111????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd17, 6'd1}; dct0_skip = 6'd13; dct0_neg = wx[4]; dct0_nlev = 6'd63; end
            16'b000000011010????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd18, 6'd1}; dct0_skip = 6'd13; dct0_neg = wx[4]; dct0_nlev = 6'd63; end
            16'b000000011001????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd19, 6'd1}; dct0_skip = 6'd13; dct0_neg = wx[4]; dct0_nlev = 6'd63; end
            16'b000000010111????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd20, 6'd1}; dct0_skip = 6'd13; dct0_neg = wx[4]; dct0_nlev = 6'd63; end
            16'b000000010110????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd21, 6'd1}; dct0_skip = 6'd13; dct0_neg = wx[4]; dct0_nlev = 6'd63; end
            16'b0000000011010???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd0, 6'd12}; dct0_skip = 6'd14; dct0_neg = wx[3]; dct0_nlev = 6'd52; end
            16'b0000000011001???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd0, 6'd13}; dct0_skip = 6'd14; dct0_neg = wx[3]; dct0_nlev = 6'd51; end
            16'b0000000011000???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd0, 6'd14}; dct0_skip = 6'd14; dct0_neg = wx[3]; dct0_nlev = 6'd50; end
            16'b0000000010111???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd0, 6'd15}; dct0_skip = 6'd14; dct0_neg = wx[3]; dct0_nlev = 6'd49; end
            16'b0000000010110???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd1, 6'd6}; dct0_skip = 6'd14; dct0_neg = wx[3]; dct0_nlev = 6'd58; end
            16'b0000000010101???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd1, 6'd7}; dct0_skip = 6'd14; dct0_neg = wx[3]; dct0_nlev = 6'd57; end
            16'b0000000010100???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd2, 6'd5}; dct0_skip = 6'd14; dct0_neg = wx[3]; dct0_nlev = 6'd59; end
            16'b0000000010011???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd3, 6'd4}; dct0_skip = 6'd14; dct0_neg = wx[3]; dct0_nlev = 6'd60; end
            16'b0000000010010???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd5, 6'd3}; dct0_skip = 6'd14; dct0_neg = wx[3]; dct0_nlev = 6'd61; end
            16'b0000000010001???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd9, 6'd2}; dct0_skip = 6'd14; dct0_neg = wx[3]; dct0_nlev = 6'd62; end
            16'b0000000010000???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd10, 6'd2}; dct0_skip = 6'd14; dct0_neg = wx[3]; dct0_nlev = 6'd62; end
            16'b0000000011111???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd22, 6'd1}; dct0_skip = 6'd14; dct0_neg = wx[3]; dct0_nlev = 6'd63; end
            16'b0000000011110???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd23, 6'd1}; dct0_skip = 6'd14; dct0_neg = wx[3]; dct0_nlev = 6'd63; end
            16'b0000000011101???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd24, 6'd1}; dct0_skip = 6'd14; dct0_neg = wx[3]; dct0_nlev = 6'd63; end
            16'b0000000011100???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd25, 6'd1}; dct0_skip = 6'd14; dct0_neg = wx[3]; dct0_nlev = 6'd63; end
            16'b0000000011011???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd26, 6'd1}; dct0_skip = 6'd14; dct0_neg = wx[3]; dct0_nlev = 6'd63; end
            16'b00000000011111??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd16}; dct0_skip = 6'd15; dct0_neg = wx[2]; dct0_nlev = 6'd48; end
            16'b00000000011110??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd17}; dct0_skip = 6'd15; dct0_neg = wx[2]; dct0_nlev = 6'd47; end
            16'b00000000011101??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd18}; dct0_skip = 6'd15; dct0_neg = wx[2]; dct0_nlev = 6'd46; end
            16'b00000000011100??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd19}; dct0_skip = 6'd15; dct0_neg = wx[2]; dct0_nlev = 6'd45; end
            16'b00000000011011??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd20}; dct0_skip = 6'd15; dct0_neg = wx[2]; dct0_nlev = 6'd44; end
            16'b00000000011010??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd21}; dct0_skip = 6'd15; dct0_neg = wx[2]; dct0_nlev = 6'd43; end
            16'b00000000011001??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd22}; dct0_skip = 6'd15; dct0_neg = wx[2]; dct0_nlev = 6'd42; end
            16'b00000000011000??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd23}; dct0_skip = 6'd15; dct0_neg = wx[2]; dct0_nlev = 6'd41; end
            16'b00000000010111??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd24}; dct0_skip = 6'd15; dct0_neg = wx[2]; dct0_nlev = 6'd40; end
            16'b00000000010110??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd25}; dct0_skip = 6'd15; dct0_neg = wx[2]; dct0_nlev = 6'd39; end
            16'b00000000010101??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd26}; dct0_skip = 6'd15; dct0_neg = wx[2]; dct0_nlev = 6'd38; end
            16'b00000000010100??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd27}; dct0_skip = 6'd15; dct0_neg = wx[2]; dct0_nlev = 6'd37; end
            16'b00000000010011??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd28}; dct0_skip = 6'd15; dct0_neg = wx[2]; dct0_nlev = 6'd36; end
            16'b00000000010010??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd29}; dct0_skip = 6'd15; dct0_neg = wx[2]; dct0_nlev = 6'd35; end
            16'b00000000010001??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd30}; dct0_skip = 6'd15; dct0_neg = wx[2]; dct0_nlev = 6'd34; end
            16'b00000000010000??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd31}; dct0_skip = 6'd15; dct0_neg = wx[2]; dct0_nlev = 6'd33; end
            16'b000000000011000?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd32}; dct0_skip = 6'd16; dct0_neg = wx[1]; dct0_nlev = 6'd32; end
            16'b000000000010111?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd33}; dct0_skip = 6'd16; dct0_neg = wx[1]; dct0_nlev = 6'd31; end
            16'b000000000010110?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd34}; dct0_skip = 6'd16; dct0_neg = wx[1]; dct0_nlev = 6'd30; end
            16'b000000000010101?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd35}; dct0_skip = 6'd16; dct0_neg = wx[1]; dct0_nlev = 6'd29; end
            16'b000000000010100?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd36}; dct0_skip = 6'd16; dct0_neg = wx[1]; dct0_nlev = 6'd28; end
            16'b000000000010011?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd37}; dct0_skip = 6'd16; dct0_neg = wx[1]; dct0_nlev = 6'd27; end
            16'b000000000010010?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd38}; dct0_skip = 6'd16; dct0_neg = wx[1]; dct0_nlev = 6'd26; end
            16'b000000000010001?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd39}; dct0_skip = 6'd16; dct0_neg = wx[1]; dct0_nlev = 6'd25; end
            16'b000000000010000?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd40}; dct0_skip = 6'd16; dct0_neg = wx[1]; dct0_nlev = 6'd24; end
            16'b000000000011111?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd1, 6'd8}; dct0_skip = 6'd16; dct0_neg = wx[1]; dct0_nlev = 6'd56; end
            16'b000000000011110?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd1, 6'd9}; dct0_skip = 6'd16; dct0_neg = wx[1]; dct0_nlev = 6'd55; end
            16'b000000000011101?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd1, 6'd10}; dct0_skip = 6'd16; dct0_neg = wx[1]; dct0_nlev = 6'd54; end
            16'b000000000011100?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd1, 6'd11}; dct0_skip = 6'd16; dct0_neg = wx[1]; dct0_nlev = 6'd53; end
            16'b000000000011011?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd1, 6'd12}; dct0_skip = 6'd16; dct0_neg = wx[1]; dct0_nlev = 6'd52; end
            16'b000000000011010?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd1, 6'd13}; dct0_skip = 6'd16; dct0_neg = wx[1]; dct0_nlev = 6'd51; end
            16'b000000000011001?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd1, 6'd14}; dct0_skip = 6'd16; dct0_neg = wx[1]; dct0_nlev = 6'd50; end
            16'b0000000000010011: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd1, 6'd15}; dct0_skip = 6'd17; dct0_neg = wx[0]; dct0_nlev = 6'd49; end
            16'b0000000000010010: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd1, 6'd16}; dct0_skip = 6'd17; dct0_neg = wx[0]; dct0_nlev = 6'd48; end
            16'b0000000000010001: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd1, 6'd17}; dct0_skip = 6'd17; dct0_neg = wx[0]; dct0_nlev = 6'd47; end
            16'b0000000000010000: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd1, 6'd18}; dct0_skip = 6'd17; dct0_neg = wx[0]; dct0_nlev = 6'd46; end
            16'b0000000000010100: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd6, 6'd3}; dct0_skip = 6'd17; dct0_neg = wx[0]; dct0_nlev = 6'd61; end
            16'b0000000000011010: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd11, 6'd2}; dct0_skip = 6'd17; dct0_neg = wx[0]; dct0_nlev = 6'd62; end
            16'b0000000000011001: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd12, 6'd2}; dct0_skip = 6'd17; dct0_neg = wx[0]; dct0_nlev = 6'd62; end
            16'b0000000000011000: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd13, 6'd2}; dct0_skip = 6'd17; dct0_neg = wx[0]; dct0_nlev = 6'd62; end
            16'b0000000000010111: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd14, 6'd2}; dct0_skip = 6'd17; dct0_neg = wx[0]; dct0_nlev = 6'd62; end
            16'b0000000000010110: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd15, 6'd2}; dct0_skip = 6'd17; dct0_neg = wx[0]; dct0_nlev = 6'd62; end
            16'b0000000000010101: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd16, 6'd2}; dct0_skip = 6'd17; dct0_neg = wx[0]; dct0_nlev = 6'd62; end
            16'b0000000000011111: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd27, 6'd1}; dct0_skip = 6'd17; dct0_neg = wx[0]; dct0_nlev = 6'd63; end
            16'b0000000000011110: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd28, 6'd1}; dct0_skip = 6'd17; dct0_neg = wx[0]; dct0_nlev = 6'd63; end
            16'b0000000000011101: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd29, 6'd1}; dct0_skip = 6'd17; dct0_neg = wx[0]; dct0_nlev = 6'd63; end
            16'b0000000000011100: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd30, 6'd1}; dct0_skip = 6'd17; dct0_neg = wx[0]; dct0_nlev = 6'd63; end
            16'b0000000000011011: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd31, 6'd1}; dct0_skip = 6'd17; dct0_neg = wx[0]; dct0_nlev = 6'd63; end
            default: begin dct0_len = 5'd0; dct0 = 14'd0; dct0_skip = 6'd0; dct0_neg = 1'b0; dct0_nlev = 6'd0; end
        endcase
    end
    always @(*) begin
        casez (w)
            16'b0110????????????: begin dct1_len = 5'd4; dct1 = {2'b10, 12'd0}; dct1_skip = 6'd4; dct1_neg = 1'b0; dct1_nlev = 6'd0; end
            16'b10??????????????: begin dct1_len = 5'd2; dct1 = {2'b00, 6'd0, 6'd1}; dct1_skip = 6'd3; dct1_neg = wx[14]; dct1_nlev = 6'd63; end
            16'b010?????????????: begin dct1_len = 5'd3; dct1 = {2'b00, 6'd1, 6'd1}; dct1_skip = 6'd4; dct1_neg = wx[13]; dct1_nlev = 6'd63; end
            16'b110?????????????: begin dct1_len = 5'd3; dct1 = {2'b00, 6'd0, 6'd2}; dct1_skip = 6'd4; dct1_neg = wx[13]; dct1_nlev = 6'd62; end
            16'b00101???????????: begin dct1_len = 5'd5; dct1 = {2'b00, 6'd2, 6'd1}; dct1_skip = 6'd6; dct1_neg = wx[11]; dct1_nlev = 6'd63; end
            16'b0111????????????: begin dct1_len = 5'd4; dct1 = {2'b00, 6'd0, 6'd3}; dct1_skip = 6'd5; dct1_neg = wx[12]; dct1_nlev = 6'd61; end
            16'b00111???????????: begin dct1_len = 5'd5; dct1 = {2'b00, 6'd3, 6'd1}; dct1_skip = 6'd6; dct1_neg = wx[11]; dct1_nlev = 6'd63; end
            16'b000110??????????: begin dct1_len = 5'd6; dct1 = {2'b00, 6'd4, 6'd1}; dct1_skip = 6'd7; dct1_neg = wx[10]; dct1_nlev = 6'd63; end
            16'b00110???????????: begin dct1_len = 5'd5; dct1 = {2'b00, 6'd1, 6'd2}; dct1_skip = 6'd6; dct1_neg = wx[11]; dct1_nlev = 6'd62; end
            16'b000111??????????: begin dct1_len = 5'd6; dct1 = {2'b00, 6'd5, 6'd1}; dct1_skip = 6'd7; dct1_neg = wx[10]; dct1_nlev = 6'd63; end
            16'b0000110?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd6, 6'd1}; dct1_skip = 6'd8; dct1_neg = wx[9]; dct1_nlev = 6'd63; end
            16'b0000100?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd7, 6'd1}; dct1_skip = 6'd8; dct1_neg = wx[9]; dct1_nlev = 6'd63; end
            16'b11100???????????: begin dct1_len = 5'd5; dct1 = {2'b00, 6'd0, 6'd4}; dct1_skip = 6'd6; dct1_neg = wx[11]; dct1_nlev = 6'd60; end
            16'b0000111?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd2, 6'd2}; dct1_skip = 6'd8; dct1_neg = wx[9]; dct1_nlev = 6'd62; end
            16'b0000101?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd8, 6'd1}; dct1_skip = 6'd8; dct1_neg = wx[9]; dct1_nlev = 6'd63; end
            16'b1111000?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd9, 6'd1}; dct1_skip = 6'd8; dct1_neg = wx[9]; dct1_nlev = 6'd63; end
            16'b000001??????????: begin dct1_len = 5'd6; dct1 = {2'b01, 12'd0}; dct1_skip = 6'd24; dct1_neg = 1'b0; dct1_nlev = 6'd0; end
            16'b11101???????????: begin dct1_len = 5'd5; dct1 = {2'b00, 6'd0, 6'd5}; dct1_skip = 6'd6; dct1_neg = wx[11]; dct1_nlev = 6'd59; end
            16'b000101??????????: begin dct1_len = 5'd6; dct1 = {2'b00, 6'd0, 6'd6}; dct1_skip = 6'd7; dct1_neg = wx[10]; dct1_nlev = 6'd58; end
            16'b1111001?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd1, 6'd3}; dct1_skip = 6'd8; dct1_neg = wx[9]; dct1_nlev = 6'd61; end
            16'b00100110????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd3, 6'd2}; dct1_skip = 6'd9; dct1_neg = wx[8]; dct1_nlev = 6'd62; end
            16'b1111010?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd10, 6'd1}; dct1_skip = 6'd8; dct1_neg = wx[9]; dct1_nlev = 6'd63; end
            16'b00100001????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd11, 6'd1}; dct1_skip = 6'd9; dct1_neg = wx[8]; dct1_nlev = 6'd63; end
            16'b00100101????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd12, 6'd1}; dct1_skip = 6'd9; dct1_neg = wx[8]; dct1_nlev = 6'd63; end
            16'b00100100????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd13, 6'd1}; dct1_skip = 6'd9; dct1_neg = wx[8]; dct1_nlev = 6'd63; end
            16'b000100??????????: begin dct1_len = 5'd6; dct1 = {2'b00, 6'd0, 6'd7}; dct1_skip = 6'd7; dct1_neg = wx[10]; dct1_nlev = 6'd57; end
            16'b00100111????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd1, 6'd4}; dct1_skip = 6'd9; dct1_neg = wx[8]; dct1_nlev = 6'd60; end
            16'b11111100????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd2, 6'd3}; dct1_skip = 6'd9; dct1_neg = wx[8]; dct1_nlev = 6'd61; end
            16'b11111101????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd4, 6'd2}; dct1_skip = 6'd9; dct1_neg = wx[8]; dct1_nlev = 6'd62; end
            16'b000000100???????: begin dct1_len = 5'd9; dct1 = {2'b00, 6'd5, 6'd2}; dct1_skip = 6'd10; dct1_neg = wx[7]; dct1_nlev = 6'd62; end
            16'b000000101???????: begin dct1_len = 5'd9; dct1 = {2'b00, 6'd14, 6'd1}; dct1_skip = 6'd10; dct1_neg = wx[7]; dct1_nlev = 6'd63; end
            16'b000000111???????: begin dct1_len = 5'd9; dct1 = {2'b00, 6'd15, 6'd1}; dct1_skip = 6'd10; dct1_neg = wx[7]; dct1_nlev = 6'd63; end
            16'b0000001101??????: begin dct1_len = 5'd10; dct1 = {2'b00, 6'd16, 6'd1}; dct1_skip = 6'd11; dct1_neg = wx[6]; dct1_nlev = 6'd63; end
            16'b1111011?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd0, 6'd8}; dct1_skip = 6'd8; dct1_neg = wx[9]; dct1_nlev = 6'd56; end
            16'b1111100?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd0, 6'd9}; dct1_skip = 6'd8; dct1_neg = wx[9]; dct1_nlev = 6'd55; end
            16'b00100011????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd0, 6'd10}; dct1_skip = 6'd9; dct1_neg = wx[8]; dct1_nlev = 6'd54; end
            16'b00100010????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd0, 6'd11}; dct1_skip = 6'd9; dct1_neg = wx[8]; dct1_nlev = 6'd53; end
            16'b00100000????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd1, 6'd5}; dct1_skip = 6'd9; dct1_neg = wx[8]; dct1_nlev = 6'd59; end
            16'b0000001100??????: begin dct1_len = 5'd10; dct1 = {2'b00, 6'd2, 6'd4}; dct1_skip = 6'd11; dct1_neg = wx[6]; dct1_nlev = 6'd60; end
            16'b000000011100????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd3, 6'd3}; dct1_skip = 6'd13; dct1_neg = wx[4]; dct1_nlev = 6'd61; end
            16'b000000010010????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd4, 6'd3}; dct1_skip = 6'd13; dct1_neg = wx[4]; dct1_nlev = 6'd61; end
            16'b000000011110????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd6, 6'd2}; dct1_skip = 6'd13; dct1_neg = wx[4]; dct1_nlev = 6'd62; end
            16'b000000010101????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd7, 6'd2}; dct1_skip = 6'd13; dct1_neg = wx[4]; dct1_nlev = 6'd62; end
            16'b000000010001????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd8, 6'd2}; dct1_skip = 6'd13; dct1_neg = wx[4]; dct1_nlev = 6'd62; end
            16'b000000011111????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd17, 6'd1}; dct1_skip = 6'd13; dct1_neg = wx[4]; dct1_nlev = 6'd63; end
            16'b000000011010????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd18, 6'd1}; dct1_skip = 6'd13; dct1_neg = wx[4]; dct1_nlev = 6'd63; end
            16'b000000011001????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd19, 6'd1}; dct1_skip = 6'd13; dct1_neg = wx[4]; dct1_nlev = 6'd63; end
            16'b000000010111????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd20, 6'd1}; dct1_skip = 6'd13; dct1_neg = wx[4]; dct1_nlev = 6'd63; end
            16'b000000010110????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd21, 6'd1}; dct1_skip = 6'd13; dct1_neg = wx[4]; dct1_nlev = 6'd63; end
            16'b11111010????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd0, 6'd12}; dct1_skip = 6'd9; dct1_neg = wx[8]; dct1_nlev = 6'd52; end
            16'b11111011????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd0, 6'd13}; dct1_skip = 6'd9; dct1_neg = wx[8]; dct1_nlev = 6'd51; end
            16'b11111110????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd0, 6'd14}; dct1_skip = 6'd9; dct1_neg = wx[8]; dct1_nlev = 6'd50; end
            16'b11111111????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd0, 6'd15}; dct1_skip = 6'd9; dct1_neg = wx[8]; dct1_nlev = 6'd49; end
            16'b0000000010110???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd1, 6'd6}; dct1_skip = 6'd14; dct1_neg = wx[3]; dct1_nlev = 6'd58; end
            16'b0000000010101???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd1, 6'd7}; dct1_skip = 6'd14; dct1_neg = wx[3]; dct1_nlev = 6'd57; end
            16'b0000000010100???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd2, 6'd5}; dct1_skip = 6'd14; dct1_neg = wx[3]; dct1_nlev = 6'd59; end
            16'b0000000010011???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd3, 6'd4}; dct1_skip = 6'd14; dct1_neg = wx[3]; dct1_nlev = 6'd60; end
            16'b0000000010010???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd5, 6'd3}; dct1_skip = 6'd14; dct1_neg = wx[3]; dct1_nlev = 6'd61; end
            16'b0000000010001???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd9, 6'd2}; dct1_skip = 6'd14; dct1_neg = wx[3]; dct1_nlev = 6'd62; end
            16'b0000000010000???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd10, 6'd2}; dct1_skip = 6'd14; dct1_neg = wx[3]; dct1_nlev = 6'd62; end
            16'b0000000011111???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd22, 6'd1}; dct1_skip = 6'd14; dct1_neg = wx[3]; dct1_nlev = 6'd63; end
            16'b0000000011110???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd23, 6'd1}; dct1_skip = 6'd14; dct1_neg = wx[3]; dct1_nlev = 6'd63; end
            16'b0000000011101???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd24, 6'd1}; dct1_skip = 6'd14; dct1_neg = wx[3]; dct1_nlev = 6'd63; end
            16'b0000000011100???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd25, 6'd1}; dct1_skip = 6'd14; dct1_neg = wx[3]; dct1_nlev = 6'd63; end
            16'b0000000011011???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd26, 6'd1}; dct1_skip = 6'd14; dct1_neg = wx[3]; dct1_nlev = 6'd63; end
            16'b00000000011111??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd16}; dct1_skip = 6'd15; dct1_neg = wx[2]; dct1_nlev = 6'd48; end
            16'b00000000011110??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd17}; dct1_skip = 6'd15; dct1_neg = wx[2]; dct1_nlev = 6'd47; end
            16'b00000000011101??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd18}; dct1_skip = 6'd15; dct1_neg = wx[2]; dct1_nlev = 6'd46; end
            16'b00000000011100??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd19}; dct1_skip = 6'd15; dct1_neg = wx[2]; dct1_nlev = 6'd45; end
            16'b00000000011011??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd20}; dct1_skip = 6'd15; dct1_neg = wx[2]; dct1_nlev = 6'd44; end
            16'b00000000011010??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd21}; dct1_skip = 6'd15; dct1_neg = wx[2]; dct1_nlev = 6'd43; end
            16'b00000000011001??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd22}; dct1_skip = 6'd15; dct1_neg = wx[2]; dct1_nlev = 6'd42; end
            16'b00000000011000??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd23}; dct1_skip = 6'd15; dct1_neg = wx[2]; dct1_nlev = 6'd41; end
            16'b00000000010111??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd24}; dct1_skip = 6'd15; dct1_neg = wx[2]; dct1_nlev = 6'd40; end
            16'b00000000010110??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd25}; dct1_skip = 6'd15; dct1_neg = wx[2]; dct1_nlev = 6'd39; end
            16'b00000000010101??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd26}; dct1_skip = 6'd15; dct1_neg = wx[2]; dct1_nlev = 6'd38; end
            16'b00000000010100??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd27}; dct1_skip = 6'd15; dct1_neg = wx[2]; dct1_nlev = 6'd37; end
            16'b00000000010011??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd28}; dct1_skip = 6'd15; dct1_neg = wx[2]; dct1_nlev = 6'd36; end
            16'b00000000010010??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd29}; dct1_skip = 6'd15; dct1_neg = wx[2]; dct1_nlev = 6'd35; end
            16'b00000000010001??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd30}; dct1_skip = 6'd15; dct1_neg = wx[2]; dct1_nlev = 6'd34; end
            16'b00000000010000??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd31}; dct1_skip = 6'd15; dct1_neg = wx[2]; dct1_nlev = 6'd33; end
            16'b000000000011000?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd32}; dct1_skip = 6'd16; dct1_neg = wx[1]; dct1_nlev = 6'd32; end
            16'b000000000010111?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd33}; dct1_skip = 6'd16; dct1_neg = wx[1]; dct1_nlev = 6'd31; end
            16'b000000000010110?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd34}; dct1_skip = 6'd16; dct1_neg = wx[1]; dct1_nlev = 6'd30; end
            16'b000000000010101?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd35}; dct1_skip = 6'd16; dct1_neg = wx[1]; dct1_nlev = 6'd29; end
            16'b000000000010100?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd36}; dct1_skip = 6'd16; dct1_neg = wx[1]; dct1_nlev = 6'd28; end
            16'b000000000010011?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd37}; dct1_skip = 6'd16; dct1_neg = wx[1]; dct1_nlev = 6'd27; end
            16'b000000000010010?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd38}; dct1_skip = 6'd16; dct1_neg = wx[1]; dct1_nlev = 6'd26; end
            16'b000000000010001?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd39}; dct1_skip = 6'd16; dct1_neg = wx[1]; dct1_nlev = 6'd25; end
            16'b000000000010000?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd40}; dct1_skip = 6'd16; dct1_neg = wx[1]; dct1_nlev = 6'd24; end
            16'b000000000011111?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd1, 6'd8}; dct1_skip = 6'd16; dct1_neg = wx[1]; dct1_nlev = 6'd56; end
            16'b000000000011110?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd1, 6'd9}; dct1_skip = 6'd16; dct1_neg = wx[1]; dct1_nlev = 6'd55; end
            16'b000000000011101?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd1, 6'd10}; dct1_skip = 6'd16; dct1_neg = wx[1]; dct1_nlev = 6'd54; end
            16'b000000000011100?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd1, 6'd11}; dct1_skip = 6'd16; dct1_neg = wx[1]; dct1_nlev = 6'd53; end
            16'b000000000011011?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd1, 6'd12}; dct1_skip = 6'd16; dct1_neg = wx[1]; dct1_nlev = 6'd52; end
            16'b000000000011010?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd1, 6'd13}; dct1_skip = 6'd16; dct1_neg = wx[1]; dct1_nlev = 6'd51; end
            16'b000000000011001?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd1, 6'd14}; dct1_skip = 6'd16; dct1_neg = wx[1]; dct1_nlev = 6'd50; end
            16'b0000000000010011: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd1, 6'd15}; dct1_skip = 6'd17; dct1_neg = wx[0]; dct1_nlev = 6'd49; end
            16'b0000000000010010: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd1, 6'd16}; dct1_skip = 6'd17; dct1_neg = wx[0]; dct1_nlev = 6'd48; end
            16'b0000000000010001: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd1, 6'd17}; dct1_skip = 6'd17; dct1_neg = wx[0]; dct1_nlev = 6'd47; end
            16'b0000000000010000: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd1, 6'd18}; dct1_skip = 6'd17; dct1_neg = wx[0]; dct1_nlev = 6'd46; end
            16'b0000000000010100: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd6, 6'd3}; dct1_skip = 6'd17; dct1_neg = wx[0]; dct1_nlev = 6'd61; end
            16'b0000000000011010: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd11, 6'd2}; dct1_skip = 6'd17; dct1_neg = wx[0]; dct1_nlev = 6'd62; end
            16'b0000000000011001: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd12, 6'd2}; dct1_skip = 6'd17; dct1_neg = wx[0]; dct1_nlev = 6'd62; end
            16'b0000000000011000: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd13, 6'd2}; dct1_skip = 6'd17; dct1_neg = wx[0]; dct1_nlev = 6'd62; end
            16'b0000000000010111: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd14, 6'd2}; dct1_skip = 6'd17; dct1_neg = wx[0]; dct1_nlev = 6'd62; end
            16'b0000000000010110: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd15, 6'd2}; dct1_skip = 6'd17; dct1_neg = wx[0]; dct1_nlev = 6'd62; end
            16'b0000000000010101: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd16, 6'd2}; dct1_skip = 6'd17; dct1_neg = wx[0]; dct1_nlev = 6'd62; end
            16'b0000000000011111: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd27, 6'd1}; dct1_skip = 6'd17; dct1_neg = wx[0]; dct1_nlev = 6'd63; end
            16'b0000000000011110: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd28, 6'd1}; dct1_skip = 6'd17; dct1_neg = wx[0]; dct1_nlev = 6'd63; end
            16'b0000000000011101: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd29, 6'd1}; dct1_skip = 6'd17; dct1_neg = wx[0]; dct1_nlev = 6'd63; end
            16'b0000000000011100: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd30, 6'd1}; dct1_skip = 6'd17; dct1_neg = wx[0]; dct1_nlev = 6'd63; end
            16'b0000000000011011: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd31, 6'd1}; dct1_skip = 6'd17; dct1_neg = wx[0]; dct1_nlev = 6'd63; end
            default: begin dct1_len = 5'd0; dct1 = 14'd0; dct1_skip = 6'd0; dct1_neg = 1'b0; dct1_nlev = 6'd0; end
        endcase
    end
    always @(*) begin
        casez (w[15:8])
            8'b10??????: dct0_fskip = 6'd2;
            8'b11??????: dct0_fskip = 6'd3;
            8'b011?????: dct0_fskip = 6'd4;
            8'b0100????: dct0_fskip = 6'd5;
            8'b0101????: dct0_fskip = 6'd5;
            8'b00101???: dct0_fskip = 6'd6;
            8'b00111???: dct0_fskip = 6'd6;
            8'b00110???: dct0_fskip = 6'd6;
            8'b000110??: dct0_fskip = 6'd7;
            8'b000111??: dct0_fskip = 6'd7;
            8'b000101??: dct0_fskip = 6'd7;
            8'b000100??: dct0_fskip = 6'd7;
            8'b0000110?: dct0_fskip = 6'd8;
            8'b0000100?: dct0_fskip = 6'd8;
            8'b0000111?: dct0_fskip = 6'd8;
            8'b0000101?: dct0_fskip = 6'd8;
            8'b000001??: dct0_fskip = 6'd24;
            8'b00100110: dct0_fskip = 6'd9;
            8'b00100001: dct0_fskip = 6'd9;
            8'b00100101: dct0_fskip = 6'd9;
            8'b00100100: dct0_fskip = 6'd9;
            8'b00100111: dct0_fskip = 6'd9;
            8'b00100011: dct0_fskip = 6'd9;
            8'b00100010: dct0_fskip = 6'd9;
            8'b00100000: dct0_fskip = 6'd9;
            default: dct0_fskip = 6'd0;
        endcase
    end
    always @(*) begin
        casez (w[15:8])
            8'b0110????: dct1_fskip = 6'd4;
            8'b10??????: dct1_fskip = 6'd3;
            8'b010?????: dct1_fskip = 6'd4;
            8'b110?????: dct1_fskip = 6'd4;
            8'b00101???: dct1_fskip = 6'd6;
            8'b0111????: dct1_fskip = 6'd5;
            8'b00111???: dct1_fskip = 6'd6;
            8'b000110??: dct1_fskip = 6'd7;
            8'b00110???: dct1_fskip = 6'd6;
            8'b000111??: dct1_fskip = 6'd7;
            8'b0000110?: dct1_fskip = 6'd8;
            8'b0000100?: dct1_fskip = 6'd8;
            8'b11100???: dct1_fskip = 6'd6;
            8'b0000111?: dct1_fskip = 6'd8;
            8'b0000101?: dct1_fskip = 6'd8;
            8'b1111000?: dct1_fskip = 6'd8;
            8'b000001??: dct1_fskip = 6'd24;
            8'b11101???: dct1_fskip = 6'd6;
            8'b000101??: dct1_fskip = 6'd7;
            8'b1111001?: dct1_fskip = 6'd8;
            8'b00100110: dct1_fskip = 6'd9;
            8'b1111010?: dct1_fskip = 6'd8;
            8'b00100001: dct1_fskip = 6'd9;
            8'b00100101: dct1_fskip = 6'd9;
            8'b00100100: dct1_fskip = 6'd9;
            8'b000100??: dct1_fskip = 6'd7;
            8'b00100111: dct1_fskip = 6'd9;
            8'b11111100: dct1_fskip = 6'd9;
            8'b11111101: dct1_fskip = 6'd9;
            8'b1111011?: dct1_fskip = 6'd8;
            8'b1111100?: dct1_fskip = 6'd8;
            8'b00100011: dct1_fskip = 6'd9;
            8'b00100010: dct1_fskip = 6'd9;
            8'b00100000: dct1_fskip = 6'd9;
            8'b11111010: dct1_fskip = 6'd9;
            8'b11111011: dct1_fskip = 6'd9;
            8'b11111110: dct1_fskip = 6'd9;
            8'b11111111: dct1_fskip = 6'd9;
            default: dct1_fskip = 6'd0;
        endcase
    end
endmodule
