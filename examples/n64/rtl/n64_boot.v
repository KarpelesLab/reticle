// n64_boot — what the console has at its reset vector: the boot stub,
// one word of board configuration, and a stand-in for PIF RAM.
//
// What it does
//   The range 1FC0_0000-1FC0_07FF, a word at a time:
//
//     000-7B8  the boot stub (sw/boot.s, assembled to sw/boot.hex),
//              where a console has the PIF ROM. It is this
//              repository's own code; docs/n64.md §7 says what it does
//              in place of that ROM and of a cartridge's IPL3.
//     7BC      the configuration word, read-only: the television
//              system in bits 1:0 (0 PAL, 1 NTSC, 2 MPAL) and the
//              cartridge's CIC seed in bits 15:8, from the `tv_type`
//              and `cic_seed` inputs. A console's PIF ROM is hard-wired
//              for its region and its PIF hands the seed over in PIF
//              RAM; this word is where the stub reads both.
//     7C0-7FF  sixteen words that read back what was written.
//
// What it does not do
//   Be a PIF. The sixteen words are plain memory: no command byte, no
//   joybus, no handshake. They exist so that a program which pokes PIF
//   RAM is answered rather than frozen, and `n64_si` replaces them.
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
    input  wire [7:0]  cic_seed
);
    // 512 words so that every address indexes something; the stub has
    // the first 495 and the file gives no more than that.
    reg [31:0] rom [0:511];
    reg [31:0] pif [0:15];
    reg [31:0] rom_q;
    reg [31:0] pif_q;
    reg        ack;
    reg        is_pif;
    reg        is_cfg;

    initial $readmemh(BOOT_FILE, rom);

    wire go     = req && !ack;
    wire in_pif = (addr[10:6] == 5'b11111);

    assign ready = ack;
    assign rdata = is_cfg ? {16'd0, cic_seed, 6'd0, tv_type}
                 : is_pif ? pif_q : rom_q;

    always @(posedge clk) begin
        rom_q <= rom[addr[10:2]];
        pif_q <= pif[addr[5:2]];
        if (go && we && in_pif)
            pif[addr[5:2]] <= wdata;
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ack    <= 1'b0;
            is_pif <= 1'b0;
            is_cfg <= 1'b0;
        end else begin
            ack    <= go;
            is_pif <= in_pif;
            is_cfg <= (addr == 9'h1EF);
        end
    end
endmodule
