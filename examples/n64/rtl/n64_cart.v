// n64_cart — what is on the console's cartridge bus in this example: a
// ROM image that lives in the SDRAM, and an IS-Viewer text device.
//
// What it does
//   Answers `n64_pi`'s bus port, sixteen bits at a time.
//
//   The ROM. PI addresses 1000_0000 upward read the image a loader put
//   in the SDRAM at word ROM_BASE, sixteen bits to a word with the
//   byte at the lower address in bits 15:8 — the order the image has
//   in a `.z64` file. Each word is one single-word read on a client
//   port of `sdram_burst`. ROM_WORDS is how much of the SDRAM the image
//   may have; beyond it nothing answers, and a write to the ROM is
//   accepted and does nothing, as a write to a real one does.
//
//   IS-Viewer, at 13FF_0000, as far as n64-systemtest's `isviewer.rs`
//   uses it: a buffer at 13FF_0020 that reads back what was written to
//   it (that is how the ROM detects the device), and a length at
//   13FF_0014 whose write sends that many bytes of the buffer out of
//   `text_*`, a byte per `text_valid && text_ready`. The buffer is
//   ISV_BYTES long, 0x200 by default, which is the largest chunk that
//   ROM sends. The bus is not answered again until the text is out, so
//   a slow consumer slows the program and loses nothing.
//
//   Everything else on the bus is `cart_none`: the PI's open bus.
//
// What it does not do
//   Save memory (0800_0000), the 64DD, and the rest of IS-Viewer's
//   registers, which read zero. The ROM is read a word per SDRAM
//   command, which is correct and slow: a megabyte is half a million
//   commands.
module n64_cart #(
    parameter [23:0] ROM_BASE  = 24'h600000,
    // 20 MiB less the SDRAM row the controller's calibration overwrites.
    parameter [23:0] ROM_WORDS = 24'h9FFE00,
    parameter        ISV_BYTES = 512
) (
    input  wire        clk,
    input  wire        rst_n,

    input  wire        cart_req,
    input  wire        cart_we,
    input  wire [31:1] cart_addr,
    input  wire [15:0] cart_wdata,
    output wire        cart_ready,
    output wire        cart_none,
    output wire [15:0] cart_rdata,

    // One client port of sdram_burst; it only ever reads one word.
    output wire        s_cmd_valid,
    input  wire        s_cmd_ready,
    output wire [23:0] s_cmd_addr,
    input  wire        s_rd_valid,
    input  wire [15:0] s_rd_data,

    output wire        text_valid,
    output wire [7:0]  text_data,
    input  wire        text_ready,
    output wire        ss_idle
);
    localparam ISV_WORDS = ISV_BYTES / 2;
    localparam IW        = $clog2(ISV_WORDS);
    localparam LW        = $clog2(ISV_BYTES + 1);

    localparam [2:0] S_IDLE = 3'd0,
                     S_ROM  = 3'd1,   // the SDRAM command is offered
                     S_WAIT = 3'd2,   // its word is on the way
                     S_BUF  = 3'd3,   // the buffer's word is being read
                     S_LOAD = 3'd4,   // text: a word of the buffer
                     S_SEND = 3'd5;   // text: a byte of it

    reg [2:0]    state;
    reg          done;
    reg          none;
    reg [15:0]   q;
    reg [LW-1:0] len;
    reg [IW:0]   pos;          // a byte of the buffer

    reg [15:0]   isv [0:ISV_WORDS-1];
    reg [15:0]   isv_q;

    wire        go      = cart_req && !done;
    wire        in_rom  = (cart_addr[31:28] == 4'h1);
    wire        in_isv  = (cart_addr[31:16] == 16'h13FF);
    wire [26:0] rom_off = cart_addr[27:1];
    wire        rom_ok  = in_rom && !in_isv && (rom_off < {3'd0, ROM_WORDS});
    // Words of the device's page: the length is byte 0x14, whose low
    // half is word 0x0B; the buffer starts at byte 0x20, word 0x10.
    wire [14:0] isv_off = cart_addr[15:1];
    wire [14:0] buf_off = isv_off - 15'h10;
    wire        in_buf  = in_isv && (isv_off >= 15'h10) &&
                          (buf_off < ISV_WORDS);
    wire        is_len  = in_isv && (isv_off == 15'h0B);
    wire [15:0] len_cap = (cart_wdata > ISV_BYTES) ? ISV_BYTES : cart_wdata;
    wire [IW+1:0] pos_next = {1'b0, pos} + {{(IW+1){1'b0}}, 1'b1};

    wire [IW-1:0] isv_at = (state == S_IDLE) ? buf_off[IW-1:0] : pos[IW:1];

    assign ss_idle     = state == S_IDLE && !done;
    assign cart_ready  = done;
    assign cart_none   = none;
    assign cart_rdata  = q;
    assign s_cmd_valid = (state == S_ROM);
    assign s_cmd_addr  = ROM_BASE + rom_off[23:0];
    assign text_valid  = (state == S_SEND);
    assign text_data   = pos[0] ? isv_q[7:0] : isv_q[15:8];

    always @(posedge clk) begin
        isv_q <= isv[isv_at];
        if (state == S_IDLE && go && cart_we && in_buf)
            isv[buf_off[IW-1:0]] <= cart_wdata;
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state <= S_IDLE;
            done  <= 1'b0;
            none  <= 1'b0;
            q     <= 16'd0;
            len   <= {LW{1'b0}};
            pos   <= {(IW+1){1'b0}};
        end else begin
            done <= 1'b0;
            case (state)
                S_IDLE: begin
                    if (go) begin
                        none <= 1'b0;
                        q    <= 16'd0;
                        if (cart_we) begin
                            done <= 1'b1;
                            if (is_len && len_cap != 16'd0) begin
                                len   <= len_cap[LW-1:0];
                                pos   <= {(IW+1){1'b0}};
                                state <= S_LOAD;
                            end
                        end else if (rom_ok) begin
                            state <= S_ROM;
                        end else if (in_buf) begin
                            state <= S_BUF;
                        end else begin
                            none <= !in_isv;
                            done <= 1'b1;
                        end
                    end
                end
                S_ROM: begin
                    if (s_cmd_ready)
                        state <= S_WAIT;
                end
                S_WAIT: begin
                    if (s_rd_valid) begin
                        q     <= s_rd_data;
                        done  <= 1'b1;
                        state <= S_IDLE;
                    end
                end
                S_BUF: begin
                    q     <= isv_q;
                    done  <= 1'b1;
                    state <= S_IDLE;
                end
                S_LOAD: begin
                    state <= S_SEND;
                end
                S_SEND: begin
                    if (text_ready) begin
                        pos <= pos_next[IW:0];
                        if (pos_next == len)
                            state <= S_IDLE;
                        else
                            state <= S_LOAD;
                    end
                end
                default: state <= S_IDLE;
            endcase
        end
    end
endmodule
