// snes_rom_sdram — the console's ROM port on one client port of
// `sdram_burst` (ip/memory/sdram_burst).
//
// The clocks. This module and the SDRAM controller run on `clk`; the
// console runs on a clock of **exactly half** `clk`'s frequency whose
// edges are edges of `clk` — 83.333 MHz beside the controller's
// 166.67 MHz, the two from one PLL. Nothing here knows which of its
// edges are the console's: `rom_rd` is high for one console clock, two
// of these, and its rise is what starts a read; `rom_data` and
// `rom_ready` change on any edge and then hold, which a clock of half
// the rate samples without trouble. A console on an unrelated clock
// (85.909 MHz from an MMCM of its own) needs a clock crossing in front
// of this module, and that is not here.
//
// The layout. The cartridge image is bytes; the memory is sixteen-bit
// words. **Byte `i` of the image is in word `BASE + i / 2`, in bits 7:0
// when `i` is even and bits 15:8 when it is odd**, where a word's
// address is the controller's 24-bit `{row, bank, column}` taken as one
// number. With BASE = 0 a 4 MiB image is rows 0 to 1023 of all four
// banks. Whatever writes the image — the board, through another port of
// the same controller, while the console's `hold` is high — writes it
// that way.
//
// One word is read for each byte asked for (`cmd_len` = 0). The
// controller keeps a row open in each bank, so a read in the row of the
// one before pays no ACTIVE; a read anywhere else does, and one that
// meets a refresh waits for it. `tests/ip_sdram_burst.rs` measures what
// that comes to against a model of the part.
module snes_rom_sdram #(
    // The word the image starts at.
    parameter [23:0] BASE = 24'd0
) (
    input  wire        clk,
    input  wire        rst_n,

    // The console's ROM port (examples/snes/rtl/snes_main.v).
    input  wire [21:0] rom_addr,
    input  wire        rom_rd,
    output reg  [7:0]  rom_data,
    output reg         rom_ready,

    // One client port of sdram_burst. It never writes: tie the port's
    // wr_valid low.
    output reg         cmd_valid,
    input  wire        cmd_ready,
    output wire        cmd_we,
    output reg  [23:0] cmd_addr,
    output wire [3:0]  cmd_len,
    input  wire        rd_valid,
    input  wire [15:0] rd_data
);
    assign cmd_we  = 1'b0;
    assign cmd_len = 4'd0;

    reg       rd_q;    // `rom_rd` a clock ago
    reg       odd;     // the byte wanted is the word's high one
    reg [1:0] owed;    // words the controller still owes
    wire      start = rom_rd & ~rd_q;
    wire      taken = cmd_valid & cmd_ready;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            rd_q      <= 1'b0;
            odd       <= 1'b0;
            owed      <= 2'd0;
            cmd_valid <= 1'b0;
            cmd_addr  <= 24'd0;
            rom_data  <= 8'h00;
            rom_ready <= 1'b0;
        end else begin
            rd_q <= rom_rd;
            if (start) begin
                // A command not yet taken is simply replaced.
                cmd_valid <= 1'b1;
                cmd_addr  <= BASE + {3'd0, rom_addr[21:1]};
                odd       <= rom_addr[0];
                rom_ready <= 1'b0;
            end else if (taken) begin
                cmd_valid <= 1'b0;
            end
            // A word that comes back while a later read is on its way,
            // or waiting to be taken, was for an address given up.
            if (rd_valid & (owed == 2'd1) & ~cmd_valid & ~start) begin
                rom_data  <= odd ? rd_data[15:8] : rd_data[7:0];
                rom_ready <= 1'b1;
            end
            case ({taken, rd_valid})
                2'b10:   owed <= owed + 2'd1;
                2'b01:   owed <= owed - 2'd1;
                default: ;
            endcase
        end
    end
endmodule
