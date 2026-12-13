// Load an original diagnostic cartridge through n64_console's external
// loader. Watch its IS-Viewer signature and an entire active line at the
// console pins. A board needs only two LEDs to distinguish pass and fail.
module n64_bringup #(
    parameter IMAGE = "sw/bringup.hex",
    parameter TIMEOUT = 62500000
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        sdram_ready,
    input  wire        sdram_cal_ok,
    output wire        hold,
    output reg         ld_valid,
    input  wire        ld_ready,
    output wire [23:0] ld_addr,
    output wire [15:0] ld_data,
    input  wire        text_valid,
    input  wire [7:0]  text_data,
    input  wire        vid_valid,
    input  wire [7:0]  vid_r,
    input  wire [7:0]  vid_g,
    input  wire [7:0]  vid_b,
    output reg         loaded,
    output reg         passed,
    output reg         failed
);
    // The stub copies 4 KiB to DMEM. The first KiB holds all code and
    // data. Write the remaining bytes as zero, independent of SDRAM state.
    reg [31:0] image [0:255];
    initial $readmemh(IMAGE, image);
    reg [31:0] word_q;
    reg [10:0] index;
    always @(posedge clk) word_q <= image[index[8:1]];

    assign ld_addr = {13'h0C00, index};    // SDRAM word 0x600000 + index
    assign ld_data = |index[10:9] ? 16'd0 :
                     index[0] ? word_q[15:0] : word_q[31:16];
    assign hold = !loaded;

    // The idle cycle after each transfer clocks the next word out of
    // the synchronous ROM. A stalled write keeps its data and address.
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            index    <= 11'd0;
            ld_valid <= 1'b0;
            loaded   <= 1'b0;
        end else if (ld_valid) begin
            if (ld_ready) begin
                ld_valid <= 1'b0;
                if (index == 11'd2047)
                    loaded <= 1'b1;
                else
                    index <= index + 11'd1;
            end
        end else if (!loaded && !failed && sdram_ready && sdram_cal_ok) begin
            ld_valid <= 1'b1;
        end
    end

    reg [31:0] cycles;
    reg [2:0]  letters;
    reg [9:0]  pixels;
    wire [7:0] expected_char = letters == 0 ? 8'h4E :
                               letters == 1 ? 8'h36 :
                               letters == 2 ? 8'h34 : 8'h0A;
    wire [23:0] expected_rgb = pixels < 160 ? 24'hFF0000 :
                               pixels < 320 ? 24'h00FF00 :
                               pixels < 480 ? 24'h0000FF : 24'hFFFFFF;

    // Check exactly the first 640 valid pixels. Blanking and cycles
    // between pixel enables carry no colour information.
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            cycles  <= 32'd0;
            letters <= 3'd0;
            pixels  <= 10'd0;
            passed  <= 1'b0;
            failed  <= 1'b0;
        end else if (!passed && !failed) begin
            cycles <= cycles + 32'd1;
            if (cycles == TIMEOUT - 1 || (sdram_ready && !sdram_cal_ok)) begin
                failed <= 1'b1;
            end else if (loaded) begin
                if (text_valid && (letters == 4 || text_data != expected_char)) begin
                    failed <= 1'b1;
                end else if (vid_valid && pixels < 640 &&
                             {vid_r, vid_g, vid_b} != expected_rgb) begin
                    failed <= 1'b1;
                end else begin
                    if (text_valid) letters <= letters + 3'd1;
                    if (vid_valid && pixels < 640) pixels <= pixels + 10'd1;
                    if (letters == 4 && pixels == 640) passed <= 1'b1;
                end
            end
        end
    end
endmodule
