// n64_boot — what the console has at its reset vector: the boot stub
// and one word of board configuration.
//
// What it does
//   The range 1FC0_0000-1FC0_07BF, a word at a time (PIF RAM, the
//   sixteen words after it, is `n64_si`'s):
//
//     000-7B8  the boot stub (sw/boot.s, assembled to sw/boot.hex),
//              where a console has the PIF ROM. It is this
//              repository's own code; docs/n64.md §7 says what it does
//              in place of that ROM and of a cartridge's IPL3.
//     7BC      the configuration word, read-only: the television
//              system in bits 1:0 (0 PAL, 1 NTSC, 2 MPAL) and the
//              cartridge's CIC seed in bits 15:8, from the `tv_type`
//              and `cic_seed` inputs, and `boot_ipl3` in bit 16. A console's PIF ROM is hard-wired
//              for its region and its PIF hands the seed over in PIF
//              RAM; this word is where the stub reads both.
//
//   `rom_lock`, from the PIF's command byte 10, makes all of it read
//   zero, as the wiki's Serial Interface page says the PIF ROM does
//   once a console has booted. Writes are answered and dropped.
//
// What it does not do
//   Hold anything of a console's own PIF ROM, which is Nintendo's.
module n64_boot #(
    parameter BOOT_FILE = "sw/boot.hex"
) (
    input  wire        clk,
    input  wire        rst_n,

    input  wire        req,
    input  wire        we,
    input  wire [10:2] addr,
    input  wire [31:0] wdata,
    output wire        ready,
    output wire [31:0] rdata,

    input  wire [1:0]  tv_type,
    input  wire [7:0]  cic_seed,
    input  wire        boot_ipl3,
    // The PIF's ROM lockout: everything here reads zero from now on.
    input  wire        rom_lock
);
    // 512 words so that every address indexes something; the stub has
    // the first 495 and the file gives no more than that.
    reg [31:0] rom [0:511];
    reg [31:0] rom_q;
    reg        ack;
    reg        is_cfg;

    initial $readmemh(BOOT_FILE, rom);

    wire go = req && !ack;

    assign ready = ack;
    assign rdata = rom_lock ? 32'd0
                 : is_cfg ? {15'd0, boot_ipl3, cic_seed, 6'd0, tv_type} : rom_q;

    always @(posedge clk) begin
        rom_q <= rom[addr[10:2]];
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ack    <= 1'b0;
            is_cfg <= 1'b0;
        end else begin
            ack    <= go;
            is_cfg <= (addr == 9'h1EF);
        end
    end
endmodule
