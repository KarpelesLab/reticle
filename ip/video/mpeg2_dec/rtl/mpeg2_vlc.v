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
    output reg  [5:0]  dct1_skip
);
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
            16'b10??????????????: begin dct0_len = 5'd2; dct0 = {2'b10, 12'd0}; end
            16'b11??????????????: begin dct0_len = 5'd2; dct0 = {2'b00, 6'd0, 6'd1}; end
            16'b011?????????????: begin dct0_len = 5'd3; dct0 = {2'b00, 6'd1, 6'd1}; end
            16'b0100????????????: begin dct0_len = 5'd4; dct0 = {2'b00, 6'd0, 6'd2}; end
            16'b0101????????????: begin dct0_len = 5'd4; dct0 = {2'b00, 6'd2, 6'd1}; end
            16'b00101???????????: begin dct0_len = 5'd5; dct0 = {2'b00, 6'd0, 6'd3}; end
            16'b00111???????????: begin dct0_len = 5'd5; dct0 = {2'b00, 6'd3, 6'd1}; end
            16'b00110???????????: begin dct0_len = 5'd5; dct0 = {2'b00, 6'd4, 6'd1}; end
            16'b000110??????????: begin dct0_len = 5'd6; dct0 = {2'b00, 6'd1, 6'd2}; end
            16'b000111??????????: begin dct0_len = 5'd6; dct0 = {2'b00, 6'd5, 6'd1}; end
            16'b000101??????????: begin dct0_len = 5'd6; dct0 = {2'b00, 6'd6, 6'd1}; end
            16'b000100??????????: begin dct0_len = 5'd6; dct0 = {2'b00, 6'd7, 6'd1}; end
            16'b0000110?????????: begin dct0_len = 5'd7; dct0 = {2'b00, 6'd0, 6'd4}; end
            16'b0000100?????????: begin dct0_len = 5'd7; dct0 = {2'b00, 6'd2, 6'd2}; end
            16'b0000111?????????: begin dct0_len = 5'd7; dct0 = {2'b00, 6'd8, 6'd1}; end
            16'b0000101?????????: begin dct0_len = 5'd7; dct0 = {2'b00, 6'd9, 6'd1}; end
            16'b000001??????????: begin dct0_len = 5'd6; dct0 = {2'b01, 12'd0}; end
            16'b00100110????????: begin dct0_len = 5'd8; dct0 = {2'b00, 6'd0, 6'd5}; end
            16'b00100001????????: begin dct0_len = 5'd8; dct0 = {2'b00, 6'd0, 6'd6}; end
            16'b00100101????????: begin dct0_len = 5'd8; dct0 = {2'b00, 6'd1, 6'd3}; end
            16'b00100100????????: begin dct0_len = 5'd8; dct0 = {2'b00, 6'd3, 6'd2}; end
            16'b00100111????????: begin dct0_len = 5'd8; dct0 = {2'b00, 6'd10, 6'd1}; end
            16'b00100011????????: begin dct0_len = 5'd8; dct0 = {2'b00, 6'd11, 6'd1}; end
            16'b00100010????????: begin dct0_len = 5'd8; dct0 = {2'b00, 6'd12, 6'd1}; end
            16'b00100000????????: begin dct0_len = 5'd8; dct0 = {2'b00, 6'd13, 6'd1}; end
            16'b0000001010??????: begin dct0_len = 5'd10; dct0 = {2'b00, 6'd0, 6'd7}; end
            16'b0000001100??????: begin dct0_len = 5'd10; dct0 = {2'b00, 6'd1, 6'd4}; end
            16'b0000001011??????: begin dct0_len = 5'd10; dct0 = {2'b00, 6'd2, 6'd3}; end
            16'b0000001111??????: begin dct0_len = 5'd10; dct0 = {2'b00, 6'd4, 6'd2}; end
            16'b0000001001??????: begin dct0_len = 5'd10; dct0 = {2'b00, 6'd5, 6'd2}; end
            16'b0000001110??????: begin dct0_len = 5'd10; dct0 = {2'b00, 6'd14, 6'd1}; end
            16'b0000001101??????: begin dct0_len = 5'd10; dct0 = {2'b00, 6'd15, 6'd1}; end
            16'b0000001000??????: begin dct0_len = 5'd10; dct0 = {2'b00, 6'd16, 6'd1}; end
            16'b000000011101????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd0, 6'd8}; end
            16'b000000011000????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd0, 6'd9}; end
            16'b000000010011????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd0, 6'd10}; end
            16'b000000010000????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd0, 6'd11}; end
            16'b000000011011????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd1, 6'd5}; end
            16'b000000010100????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd2, 6'd4}; end
            16'b000000011100????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd3, 6'd3}; end
            16'b000000010010????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd4, 6'd3}; end
            16'b000000011110????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd6, 6'd2}; end
            16'b000000010101????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd7, 6'd2}; end
            16'b000000010001????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd8, 6'd2}; end
            16'b000000011111????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd17, 6'd1}; end
            16'b000000011010????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd18, 6'd1}; end
            16'b000000011001????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd19, 6'd1}; end
            16'b000000010111????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd20, 6'd1}; end
            16'b000000010110????: begin dct0_len = 5'd12; dct0 = {2'b00, 6'd21, 6'd1}; end
            16'b0000000011010???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd0, 6'd12}; end
            16'b0000000011001???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd0, 6'd13}; end
            16'b0000000011000???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd0, 6'd14}; end
            16'b0000000010111???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd0, 6'd15}; end
            16'b0000000010110???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd1, 6'd6}; end
            16'b0000000010101???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd1, 6'd7}; end
            16'b0000000010100???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd2, 6'd5}; end
            16'b0000000010011???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd3, 6'd4}; end
            16'b0000000010010???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd5, 6'd3}; end
            16'b0000000010001???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd9, 6'd2}; end
            16'b0000000010000???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd10, 6'd2}; end
            16'b0000000011111???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd22, 6'd1}; end
            16'b0000000011110???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd23, 6'd1}; end
            16'b0000000011101???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd24, 6'd1}; end
            16'b0000000011100???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd25, 6'd1}; end
            16'b0000000011011???: begin dct0_len = 5'd13; dct0 = {2'b00, 6'd26, 6'd1}; end
            16'b00000000011111??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd16}; end
            16'b00000000011110??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd17}; end
            16'b00000000011101??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd18}; end
            16'b00000000011100??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd19}; end
            16'b00000000011011??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd20}; end
            16'b00000000011010??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd21}; end
            16'b00000000011001??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd22}; end
            16'b00000000011000??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd23}; end
            16'b00000000010111??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd24}; end
            16'b00000000010110??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd25}; end
            16'b00000000010101??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd26}; end
            16'b00000000010100??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd27}; end
            16'b00000000010011??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd28}; end
            16'b00000000010010??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd29}; end
            16'b00000000010001??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd30}; end
            16'b00000000010000??: begin dct0_len = 5'd14; dct0 = {2'b00, 6'd0, 6'd31}; end
            16'b000000000011000?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd32}; end
            16'b000000000010111?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd33}; end
            16'b000000000010110?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd34}; end
            16'b000000000010101?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd35}; end
            16'b000000000010100?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd36}; end
            16'b000000000010011?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd37}; end
            16'b000000000010010?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd38}; end
            16'b000000000010001?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd39}; end
            16'b000000000010000?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd0, 6'd40}; end
            16'b000000000011111?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd1, 6'd8}; end
            16'b000000000011110?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd1, 6'd9}; end
            16'b000000000011101?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd1, 6'd10}; end
            16'b000000000011100?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd1, 6'd11}; end
            16'b000000000011011?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd1, 6'd12}; end
            16'b000000000011010?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd1, 6'd13}; end
            16'b000000000011001?: begin dct0_len = 5'd15; dct0 = {2'b00, 6'd1, 6'd14}; end
            16'b0000000000010011: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd1, 6'd15}; end
            16'b0000000000010010: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd1, 6'd16}; end
            16'b0000000000010001: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd1, 6'd17}; end
            16'b0000000000010000: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd1, 6'd18}; end
            16'b0000000000010100: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd6, 6'd3}; end
            16'b0000000000011010: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd11, 6'd2}; end
            16'b0000000000011001: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd12, 6'd2}; end
            16'b0000000000011000: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd13, 6'd2}; end
            16'b0000000000010111: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd14, 6'd2}; end
            16'b0000000000010110: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd15, 6'd2}; end
            16'b0000000000010101: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd16, 6'd2}; end
            16'b0000000000011111: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd27, 6'd1}; end
            16'b0000000000011110: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd28, 6'd1}; end
            16'b0000000000011101: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd29, 6'd1}; end
            16'b0000000000011100: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd30, 6'd1}; end
            16'b0000000000011011: begin dct0_len = 5'd16; dct0 = {2'b00, 6'd31, 6'd1}; end
            default: begin dct0_len = 5'd0; dct0 = 14'd0; end
        endcase
    end
    always @(*) begin
        casez (w)
            16'b0110????????????: begin dct1_len = 5'd4; dct1 = {2'b10, 12'd0}; end
            16'b10??????????????: begin dct1_len = 5'd2; dct1 = {2'b00, 6'd0, 6'd1}; end
            16'b010?????????????: begin dct1_len = 5'd3; dct1 = {2'b00, 6'd1, 6'd1}; end
            16'b110?????????????: begin dct1_len = 5'd3; dct1 = {2'b00, 6'd0, 6'd2}; end
            16'b00101???????????: begin dct1_len = 5'd5; dct1 = {2'b00, 6'd2, 6'd1}; end
            16'b0111????????????: begin dct1_len = 5'd4; dct1 = {2'b00, 6'd0, 6'd3}; end
            16'b00111???????????: begin dct1_len = 5'd5; dct1 = {2'b00, 6'd3, 6'd1}; end
            16'b000110??????????: begin dct1_len = 5'd6; dct1 = {2'b00, 6'd4, 6'd1}; end
            16'b00110???????????: begin dct1_len = 5'd5; dct1 = {2'b00, 6'd1, 6'd2}; end
            16'b000111??????????: begin dct1_len = 5'd6; dct1 = {2'b00, 6'd5, 6'd1}; end
            16'b0000110?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd6, 6'd1}; end
            16'b0000100?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd7, 6'd1}; end
            16'b11100???????????: begin dct1_len = 5'd5; dct1 = {2'b00, 6'd0, 6'd4}; end
            16'b0000111?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd2, 6'd2}; end
            16'b0000101?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd8, 6'd1}; end
            16'b1111000?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd9, 6'd1}; end
            16'b000001??????????: begin dct1_len = 5'd6; dct1 = {2'b01, 12'd0}; end
            16'b11101???????????: begin dct1_len = 5'd5; dct1 = {2'b00, 6'd0, 6'd5}; end
            16'b000101??????????: begin dct1_len = 5'd6; dct1 = {2'b00, 6'd0, 6'd6}; end
            16'b1111001?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd1, 6'd3}; end
            16'b00100110????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd3, 6'd2}; end
            16'b1111010?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd10, 6'd1}; end
            16'b00100001????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd11, 6'd1}; end
            16'b00100101????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd12, 6'd1}; end
            16'b00100100????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd13, 6'd1}; end
            16'b000100??????????: begin dct1_len = 5'd6; dct1 = {2'b00, 6'd0, 6'd7}; end
            16'b00100111????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd1, 6'd4}; end
            16'b11111100????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd2, 6'd3}; end
            16'b11111101????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd4, 6'd2}; end
            16'b000000100???????: begin dct1_len = 5'd9; dct1 = {2'b00, 6'd5, 6'd2}; end
            16'b000000101???????: begin dct1_len = 5'd9; dct1 = {2'b00, 6'd14, 6'd1}; end
            16'b000000111???????: begin dct1_len = 5'd9; dct1 = {2'b00, 6'd15, 6'd1}; end
            16'b0000001101??????: begin dct1_len = 5'd10; dct1 = {2'b00, 6'd16, 6'd1}; end
            16'b1111011?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd0, 6'd8}; end
            16'b1111100?????????: begin dct1_len = 5'd7; dct1 = {2'b00, 6'd0, 6'd9}; end
            16'b00100011????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd0, 6'd10}; end
            16'b00100010????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd0, 6'd11}; end
            16'b00100000????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd1, 6'd5}; end
            16'b0000001100??????: begin dct1_len = 5'd10; dct1 = {2'b00, 6'd2, 6'd4}; end
            16'b000000011100????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd3, 6'd3}; end
            16'b000000010010????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd4, 6'd3}; end
            16'b000000011110????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd6, 6'd2}; end
            16'b000000010101????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd7, 6'd2}; end
            16'b000000010001????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd8, 6'd2}; end
            16'b000000011111????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd17, 6'd1}; end
            16'b000000011010????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd18, 6'd1}; end
            16'b000000011001????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd19, 6'd1}; end
            16'b000000010111????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd20, 6'd1}; end
            16'b000000010110????: begin dct1_len = 5'd12; dct1 = {2'b00, 6'd21, 6'd1}; end
            16'b11111010????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd0, 6'd12}; end
            16'b11111011????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd0, 6'd13}; end
            16'b11111110????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd0, 6'd14}; end
            16'b11111111????????: begin dct1_len = 5'd8; dct1 = {2'b00, 6'd0, 6'd15}; end
            16'b0000000010110???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd1, 6'd6}; end
            16'b0000000010101???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd1, 6'd7}; end
            16'b0000000010100???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd2, 6'd5}; end
            16'b0000000010011???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd3, 6'd4}; end
            16'b0000000010010???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd5, 6'd3}; end
            16'b0000000010001???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd9, 6'd2}; end
            16'b0000000010000???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd10, 6'd2}; end
            16'b0000000011111???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd22, 6'd1}; end
            16'b0000000011110???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd23, 6'd1}; end
            16'b0000000011101???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd24, 6'd1}; end
            16'b0000000011100???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd25, 6'd1}; end
            16'b0000000011011???: begin dct1_len = 5'd13; dct1 = {2'b00, 6'd26, 6'd1}; end
            16'b00000000011111??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd16}; end
            16'b00000000011110??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd17}; end
            16'b00000000011101??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd18}; end
            16'b00000000011100??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd19}; end
            16'b00000000011011??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd20}; end
            16'b00000000011010??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd21}; end
            16'b00000000011001??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd22}; end
            16'b00000000011000??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd23}; end
            16'b00000000010111??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd24}; end
            16'b00000000010110??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd25}; end
            16'b00000000010101??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd26}; end
            16'b00000000010100??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd27}; end
            16'b00000000010011??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd28}; end
            16'b00000000010010??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd29}; end
            16'b00000000010001??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd30}; end
            16'b00000000010000??: begin dct1_len = 5'd14; dct1 = {2'b00, 6'd0, 6'd31}; end
            16'b000000000011000?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd32}; end
            16'b000000000010111?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd33}; end
            16'b000000000010110?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd34}; end
            16'b000000000010101?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd35}; end
            16'b000000000010100?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd36}; end
            16'b000000000010011?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd37}; end
            16'b000000000010010?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd38}; end
            16'b000000000010001?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd39}; end
            16'b000000000010000?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd0, 6'd40}; end
            16'b000000000011111?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd1, 6'd8}; end
            16'b000000000011110?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd1, 6'd9}; end
            16'b000000000011101?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd1, 6'd10}; end
            16'b000000000011100?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd1, 6'd11}; end
            16'b000000000011011?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd1, 6'd12}; end
            16'b000000000011010?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd1, 6'd13}; end
            16'b000000000011001?: begin dct1_len = 5'd15; dct1 = {2'b00, 6'd1, 6'd14}; end
            16'b0000000000010011: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd1, 6'd15}; end
            16'b0000000000010010: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd1, 6'd16}; end
            16'b0000000000010001: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd1, 6'd17}; end
            16'b0000000000010000: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd1, 6'd18}; end
            16'b0000000000010100: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd6, 6'd3}; end
            16'b0000000000011010: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd11, 6'd2}; end
            16'b0000000000011001: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd12, 6'd2}; end
            16'b0000000000011000: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd13, 6'd2}; end
            16'b0000000000010111: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd14, 6'd2}; end
            16'b0000000000010110: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd15, 6'd2}; end
            16'b0000000000010101: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd16, 6'd2}; end
            16'b0000000000011111: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd27, 6'd1}; end
            16'b0000000000011110: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd28, 6'd1}; end
            16'b0000000000011101: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd29, 6'd1}; end
            16'b0000000000011100: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd30, 6'd1}; end
            16'b0000000000011011: begin dct1_len = 5'd16; dct1 = {2'b00, 6'd31, 6'd1}; end
            default: begin dct1_len = 5'd0; dct1 = 14'd0; end
        endcase
    end
    // dct0_skip from the leading zeros of the window, then the bits
    // after its first one: a shallower decode than the 16-bit casez
    // above, written by a script and checked equal to it on all
    // 65 536 windows.
    reg [3:0] dct0_lz;
    always @(*) begin
        casez (w)
            16'b1???????????????: dct0_lz = 4'd0;
            16'b01??????????????: dct0_lz = 4'd1;
            16'b001?????????????: dct0_lz = 4'd2;
            16'b0001????????????: dct0_lz = 4'd3;
            16'b00001???????????: dct0_lz = 4'd4;
            16'b000001??????????: dct0_lz = 4'd5;
            16'b0000001?????????: dct0_lz = 4'd6;
            16'b00000001????????: dct0_lz = 4'd7;
            16'b000000001???????: dct0_lz = 4'd8;
            16'b0000000001??????: dct0_lz = 4'd9;
            16'b00000000001?????: dct0_lz = 4'd10;
            16'b000000000001????: dct0_lz = 4'd11;
            default: dct0_lz = 4'd15;
        endcase
    end
    reg [5:0] dct0_sk0;
    always @(*) begin
        casez (w[14:14])
            1'b0: dct0_sk0 = 6'd2;
            1'b1: dct0_sk0 = 6'd3;
            default: dct0_sk0 = 6'd0;
        endcase
    end
    reg [5:0] dct0_sk1;
    always @(*) begin
        casez (w[13:12])
            2'b1?: dct0_sk1 = 6'd4;
            2'b00: dct0_sk1 = 6'd5;
            2'b01: dct0_sk1 = 6'd5;
            default: dct0_sk1 = 6'd0;
        endcase
    end
    reg [5:0] dct0_sk2;
    always @(*) begin
        casez (w[12:8])
            5'b01???: dct0_sk2 = 6'd6;
            5'b11???: dct0_sk2 = 6'd6;
            5'b10???: dct0_sk2 = 6'd6;
            5'b00110: dct0_sk2 = 6'd9;
            5'b00001: dct0_sk2 = 6'd9;
            5'b00101: dct0_sk2 = 6'd9;
            5'b00100: dct0_sk2 = 6'd9;
            5'b00111: dct0_sk2 = 6'd9;
            5'b00011: dct0_sk2 = 6'd9;
            5'b00010: dct0_sk2 = 6'd9;
            5'b00000: dct0_sk2 = 6'd9;
            default: dct0_sk2 = 6'd0;
        endcase
    end
    reg [5:0] dct0_sk3;
    always @(*) begin
        casez (w[11:10])
            2'b10: dct0_sk3 = 6'd7;
            2'b11: dct0_sk3 = 6'd7;
            2'b01: dct0_sk3 = 6'd7;
            2'b00: dct0_sk3 = 6'd7;
            default: dct0_sk3 = 6'd0;
        endcase
    end
    reg [5:0] dct0_sk4;
    always @(*) begin
        casez (w[10:9])
            2'b10: dct0_sk4 = 6'd8;
            2'b00: dct0_sk4 = 6'd8;
            2'b11: dct0_sk4 = 6'd8;
            2'b01: dct0_sk4 = 6'd8;
            default: dct0_sk4 = 6'd0;
        endcase
    end
    reg [5:0] dct0_sk6;
    always @(*) begin
        casez (w[8:6])
            3'b010: dct0_sk6 = 6'd11;
            3'b100: dct0_sk6 = 6'd11;
            3'b011: dct0_sk6 = 6'd11;
            3'b111: dct0_sk6 = 6'd11;
            3'b001: dct0_sk6 = 6'd11;
            3'b110: dct0_sk6 = 6'd11;
            3'b101: dct0_sk6 = 6'd11;
            3'b000: dct0_sk6 = 6'd11;
            default: dct0_sk6 = 6'd0;
        endcase
    end
    reg [5:0] dct0_sk7;
    always @(*) begin
        casez (w[7:4])
            4'b1101: dct0_sk7 = 6'd13;
            4'b1000: dct0_sk7 = 6'd13;
            4'b0011: dct0_sk7 = 6'd13;
            4'b0000: dct0_sk7 = 6'd13;
            4'b1011: dct0_sk7 = 6'd13;
            4'b0100: dct0_sk7 = 6'd13;
            4'b1100: dct0_sk7 = 6'd13;
            4'b0010: dct0_sk7 = 6'd13;
            4'b1110: dct0_sk7 = 6'd13;
            4'b0101: dct0_sk7 = 6'd13;
            4'b0001: dct0_sk7 = 6'd13;
            4'b1111: dct0_sk7 = 6'd13;
            4'b1010: dct0_sk7 = 6'd13;
            4'b1001: dct0_sk7 = 6'd13;
            4'b0111: dct0_sk7 = 6'd13;
            4'b0110: dct0_sk7 = 6'd13;
            default: dct0_sk7 = 6'd0;
        endcase
    end
    reg [5:0] dct0_sk8;
    always @(*) begin
        casez (w[6:3])
            4'b1010: dct0_sk8 = 6'd14;
            4'b1001: dct0_sk8 = 6'd14;
            4'b1000: dct0_sk8 = 6'd14;
            4'b0111: dct0_sk8 = 6'd14;
            4'b0110: dct0_sk8 = 6'd14;
            4'b0101: dct0_sk8 = 6'd14;
            4'b0100: dct0_sk8 = 6'd14;
            4'b0011: dct0_sk8 = 6'd14;
            4'b0010: dct0_sk8 = 6'd14;
            4'b0001: dct0_sk8 = 6'd14;
            4'b0000: dct0_sk8 = 6'd14;
            4'b1111: dct0_sk8 = 6'd14;
            4'b1110: dct0_sk8 = 6'd14;
            4'b1101: dct0_sk8 = 6'd14;
            4'b1100: dct0_sk8 = 6'd14;
            4'b1011: dct0_sk8 = 6'd14;
            default: dct0_sk8 = 6'd0;
        endcase
    end
    reg [5:0] dct0_sk9;
    always @(*) begin
        casez (w[5:2])
            4'b1111: dct0_sk9 = 6'd15;
            4'b1110: dct0_sk9 = 6'd15;
            4'b1101: dct0_sk9 = 6'd15;
            4'b1100: dct0_sk9 = 6'd15;
            4'b1011: dct0_sk9 = 6'd15;
            4'b1010: dct0_sk9 = 6'd15;
            4'b1001: dct0_sk9 = 6'd15;
            4'b1000: dct0_sk9 = 6'd15;
            4'b0111: dct0_sk9 = 6'd15;
            4'b0110: dct0_sk9 = 6'd15;
            4'b0101: dct0_sk9 = 6'd15;
            4'b0100: dct0_sk9 = 6'd15;
            4'b0011: dct0_sk9 = 6'd15;
            4'b0010: dct0_sk9 = 6'd15;
            4'b0001: dct0_sk9 = 6'd15;
            4'b0000: dct0_sk9 = 6'd15;
            default: dct0_sk9 = 6'd0;
        endcase
    end
    reg [5:0] dct0_sk10;
    always @(*) begin
        casez (w[4:1])
            4'b1000: dct0_sk10 = 6'd16;
            4'b0111: dct0_sk10 = 6'd16;
            4'b0110: dct0_sk10 = 6'd16;
            4'b0101: dct0_sk10 = 6'd16;
            4'b0100: dct0_sk10 = 6'd16;
            4'b0011: dct0_sk10 = 6'd16;
            4'b0010: dct0_sk10 = 6'd16;
            4'b0001: dct0_sk10 = 6'd16;
            4'b0000: dct0_sk10 = 6'd16;
            4'b1111: dct0_sk10 = 6'd16;
            4'b1110: dct0_sk10 = 6'd16;
            4'b1101: dct0_sk10 = 6'd16;
            4'b1100: dct0_sk10 = 6'd16;
            4'b1011: dct0_sk10 = 6'd16;
            4'b1010: dct0_sk10 = 6'd16;
            4'b1001: dct0_sk10 = 6'd16;
            default: dct0_sk10 = 6'd0;
        endcase
    end
    reg [5:0] dct0_sk11;
    always @(*) begin
        casez (w[3:0])
            4'b0011: dct0_sk11 = 6'd17;
            4'b0010: dct0_sk11 = 6'd17;
            4'b0001: dct0_sk11 = 6'd17;
            4'b0000: dct0_sk11 = 6'd17;
            4'b0100: dct0_sk11 = 6'd17;
            4'b1010: dct0_sk11 = 6'd17;
            4'b1001: dct0_sk11 = 6'd17;
            4'b1000: dct0_sk11 = 6'd17;
            4'b0111: dct0_sk11 = 6'd17;
            4'b0110: dct0_sk11 = 6'd17;
            4'b0101: dct0_sk11 = 6'd17;
            4'b1111: dct0_sk11 = 6'd17;
            4'b1110: dct0_sk11 = 6'd17;
            4'b1101: dct0_sk11 = 6'd17;
            4'b1100: dct0_sk11 = 6'd17;
            4'b1011: dct0_sk11 = 6'd17;
            default: dct0_sk11 = 6'd0;
        endcase
    end
    always @(*) begin
        case (dct0_lz)
            4'd0: dct0_skip = dct0_sk0;
            4'd1: dct0_skip = dct0_sk1;
            4'd2: dct0_skip = dct0_sk2;
            4'd3: dct0_skip = dct0_sk3;
            4'd4: dct0_skip = dct0_sk4;
            4'd5: dct0_skip = 6'd24;
            4'd6: dct0_skip = dct0_sk6;
            4'd7: dct0_skip = dct0_sk7;
            4'd8: dct0_skip = dct0_sk8;
            4'd9: dct0_skip = dct0_sk9;
            4'd10: dct0_skip = dct0_sk10;
            4'd11: dct0_skip = dct0_sk11;
            default: dct0_skip = 6'd0;
        endcase
    end
    // dct1_skip from the leading zeros of the window, then the bits
    // after its first one: a shallower decode than the 16-bit casez
    // above, written by a script and checked equal to it on all
    // 65 536 windows.
    reg [3:0] dct1_lz;
    always @(*) begin
        casez (w)
            16'b1???????????????: dct1_lz = 4'd0;
            16'b01??????????????: dct1_lz = 4'd1;
            16'b001?????????????: dct1_lz = 4'd2;
            16'b0001????????????: dct1_lz = 4'd3;
            16'b00001???????????: dct1_lz = 4'd4;
            16'b000001??????????: dct1_lz = 4'd5;
            16'b0000001?????????: dct1_lz = 4'd6;
            16'b00000001????????: dct1_lz = 4'd7;
            16'b000000001???????: dct1_lz = 4'd8;
            16'b0000000001??????: dct1_lz = 4'd9;
            16'b00000000001?????: dct1_lz = 4'd10;
            16'b000000000001????: dct1_lz = 4'd11;
            default: dct1_lz = 4'd15;
        endcase
    end
    reg [5:0] dct1_sk0;
    always @(*) begin
        casez (w[14:8])
            7'b0??????: dct1_sk0 = 6'd3;
            7'b10?????: dct1_sk0 = 6'd4;
            7'b1100???: dct1_sk0 = 6'd6;
            7'b111000?: dct1_sk0 = 6'd8;
            7'b1101???: dct1_sk0 = 6'd6;
            7'b111001?: dct1_sk0 = 6'd8;
            7'b111010?: dct1_sk0 = 6'd8;
            7'b1111100: dct1_sk0 = 6'd9;
            7'b1111101: dct1_sk0 = 6'd9;
            7'b111011?: dct1_sk0 = 6'd8;
            7'b111100?: dct1_sk0 = 6'd8;
            7'b1111010: dct1_sk0 = 6'd9;
            7'b1111011: dct1_sk0 = 6'd9;
            7'b1111110: dct1_sk0 = 6'd9;
            7'b1111111: dct1_sk0 = 6'd9;
            default: dct1_sk0 = 6'd0;
        endcase
    end
    reg [5:0] dct1_sk1;
    always @(*) begin
        casez (w[13:12])
            2'b10: dct1_sk1 = 6'd4;
            2'b0?: dct1_sk1 = 6'd4;
            2'b11: dct1_sk1 = 6'd5;
            default: dct1_sk1 = 6'd0;
        endcase
    end
    reg [5:0] dct1_sk2;
    always @(*) begin
        casez (w[12:8])
            5'b01???: dct1_sk2 = 6'd6;
            5'b11???: dct1_sk2 = 6'd6;
            5'b10???: dct1_sk2 = 6'd6;
            5'b00110: dct1_sk2 = 6'd9;
            5'b00001: dct1_sk2 = 6'd9;
            5'b00101: dct1_sk2 = 6'd9;
            5'b00100: dct1_sk2 = 6'd9;
            5'b00111: dct1_sk2 = 6'd9;
            5'b00011: dct1_sk2 = 6'd9;
            5'b00010: dct1_sk2 = 6'd9;
            5'b00000: dct1_sk2 = 6'd9;
            default: dct1_sk2 = 6'd0;
        endcase
    end
    reg [5:0] dct1_sk3;
    always @(*) begin
        casez (w[11:10])
            2'b10: dct1_sk3 = 6'd7;
            2'b11: dct1_sk3 = 6'd7;
            2'b01: dct1_sk3 = 6'd7;
            2'b00: dct1_sk3 = 6'd7;
            default: dct1_sk3 = 6'd0;
        endcase
    end
    reg [5:0] dct1_sk4;
    always @(*) begin
        casez (w[10:9])
            2'b10: dct1_sk4 = 6'd8;
            2'b00: dct1_sk4 = 6'd8;
            2'b11: dct1_sk4 = 6'd8;
            2'b01: dct1_sk4 = 6'd8;
            default: dct1_sk4 = 6'd0;
        endcase
    end
    reg [5:0] dct1_sk6;
    always @(*) begin
        casez (w[8:6])
            3'b00?: dct1_sk6 = 6'd10;
            3'b01?: dct1_sk6 = 6'd10;
            3'b11?: dct1_sk6 = 6'd10;
            3'b101: dct1_sk6 = 6'd11;
            3'b100: dct1_sk6 = 6'd11;
            default: dct1_sk6 = 6'd0;
        endcase
    end
    reg [5:0] dct1_sk7;
    always @(*) begin
        casez (w[7:4])
            4'b1100: dct1_sk7 = 6'd13;
            4'b0010: dct1_sk7 = 6'd13;
            4'b1110: dct1_sk7 = 6'd13;
            4'b0101: dct1_sk7 = 6'd13;
            4'b0001: dct1_sk7 = 6'd13;
            4'b1111: dct1_sk7 = 6'd13;
            4'b1010: dct1_sk7 = 6'd13;
            4'b1001: dct1_sk7 = 6'd13;
            4'b0111: dct1_sk7 = 6'd13;
            4'b0110: dct1_sk7 = 6'd13;
            default: dct1_sk7 = 6'd0;
        endcase
    end
    reg [5:0] dct1_sk8;
    always @(*) begin
        casez (w[6:3])
            4'b0110: dct1_sk8 = 6'd14;
            4'b0101: dct1_sk8 = 6'd14;
            4'b0100: dct1_sk8 = 6'd14;
            4'b0011: dct1_sk8 = 6'd14;
            4'b0010: dct1_sk8 = 6'd14;
            4'b0001: dct1_sk8 = 6'd14;
            4'b0000: dct1_sk8 = 6'd14;
            4'b1111: dct1_sk8 = 6'd14;
            4'b1110: dct1_sk8 = 6'd14;
            4'b1101: dct1_sk8 = 6'd14;
            4'b1100: dct1_sk8 = 6'd14;
            4'b1011: dct1_sk8 = 6'd14;
            default: dct1_sk8 = 6'd0;
        endcase
    end
    reg [5:0] dct1_sk9;
    always @(*) begin
        casez (w[5:2])
            4'b1111: dct1_sk9 = 6'd15;
            4'b1110: dct1_sk9 = 6'd15;
            4'b1101: dct1_sk9 = 6'd15;
            4'b1100: dct1_sk9 = 6'd15;
            4'b1011: dct1_sk9 = 6'd15;
            4'b1010: dct1_sk9 = 6'd15;
            4'b1001: dct1_sk9 = 6'd15;
            4'b1000: dct1_sk9 = 6'd15;
            4'b0111: dct1_sk9 = 6'd15;
            4'b0110: dct1_sk9 = 6'd15;
            4'b0101: dct1_sk9 = 6'd15;
            4'b0100: dct1_sk9 = 6'd15;
            4'b0011: dct1_sk9 = 6'd15;
            4'b0010: dct1_sk9 = 6'd15;
            4'b0001: dct1_sk9 = 6'd15;
            4'b0000: dct1_sk9 = 6'd15;
            default: dct1_sk9 = 6'd0;
        endcase
    end
    reg [5:0] dct1_sk10;
    always @(*) begin
        casez (w[4:1])
            4'b1000: dct1_sk10 = 6'd16;
            4'b0111: dct1_sk10 = 6'd16;
            4'b0110: dct1_sk10 = 6'd16;
            4'b0101: dct1_sk10 = 6'd16;
            4'b0100: dct1_sk10 = 6'd16;
            4'b0011: dct1_sk10 = 6'd16;
            4'b0010: dct1_sk10 = 6'd16;
            4'b0001: dct1_sk10 = 6'd16;
            4'b0000: dct1_sk10 = 6'd16;
            4'b1111: dct1_sk10 = 6'd16;
            4'b1110: dct1_sk10 = 6'd16;
            4'b1101: dct1_sk10 = 6'd16;
            4'b1100: dct1_sk10 = 6'd16;
            4'b1011: dct1_sk10 = 6'd16;
            4'b1010: dct1_sk10 = 6'd16;
            4'b1001: dct1_sk10 = 6'd16;
            default: dct1_sk10 = 6'd0;
        endcase
    end
    reg [5:0] dct1_sk11;
    always @(*) begin
        casez (w[3:0])
            4'b0011: dct1_sk11 = 6'd17;
            4'b0010: dct1_sk11 = 6'd17;
            4'b0001: dct1_sk11 = 6'd17;
            4'b0000: dct1_sk11 = 6'd17;
            4'b0100: dct1_sk11 = 6'd17;
            4'b1010: dct1_sk11 = 6'd17;
            4'b1001: dct1_sk11 = 6'd17;
            4'b1000: dct1_sk11 = 6'd17;
            4'b0111: dct1_sk11 = 6'd17;
            4'b0110: dct1_sk11 = 6'd17;
            4'b0101: dct1_sk11 = 6'd17;
            4'b1111: dct1_sk11 = 6'd17;
            4'b1110: dct1_sk11 = 6'd17;
            4'b1101: dct1_sk11 = 6'd17;
            4'b1100: dct1_sk11 = 6'd17;
            4'b1011: dct1_sk11 = 6'd17;
            default: dct1_sk11 = 6'd0;
        endcase
    end
    always @(*) begin
        case (dct1_lz)
            4'd0: dct1_skip = dct1_sk0;
            4'd1: dct1_skip = dct1_sk1;
            4'd2: dct1_skip = dct1_sk2;
            4'd3: dct1_skip = dct1_sk3;
            4'd4: dct1_skip = dct1_sk4;
            4'd5: dct1_skip = 6'd24;
            4'd6: dct1_skip = dct1_sk6;
            4'd7: dct1_skip = dct1_sk7;
            4'd8: dct1_skip = dct1_sk8;
            4'd9: dct1_skip = dct1_sk9;
            4'd10: dct1_skip = dct1_sk10;
            4'd11: dct1_skip = dct1_sk11;
            default: dct1_skip = 6'd0;
        endcase
    end
endmodule
