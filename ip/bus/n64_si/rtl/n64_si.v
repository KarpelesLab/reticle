// n64_si — the Nintendo 64's Serial Interface with what is on the far
// end of it: the PIF's 64 bytes of RAM, its command byte, the joybus
// frame it executes, and one standard controller.
//
// What it does
//   Written from the n64brew wiki's "Serial Interface", "PIF-NUS" and
//   "Joybus Protocol" pages; README.md says which sentence each
//   behaviour is. On a console the SI is a serial link to another chip,
//   the PIF, which talks to controllers over one wire each. Neither
//   wire is here. What software can see of them is: the SI's registers,
//   the PIF's RAM, what the PIF does with the last byte of it, and the
//   bytes a controller answers with. That is what this is.
//
//   The registers, on the register port of docs/n64.md §3.2 at
//   0480_0000:
//
//     00  SI_DRAM_ADDR     24 bits
//     04  SI_PIF_AD_RD64B  a write copies PIF RAM to RDRAM, after the
//                          joybus frame in it has been executed
//     10  SI_PIF_AD_WR64B  a write copies 64 bytes of RDRAM to PIF RAM
//     18  SI_STATUS        read: DMA busy (0), DMA error (3), interrupt
//                          (12). Any write clears the interrupt
//
//   The interrupt, `irq`, is raised when either copy ends and when a
//   direct write of PIF RAM ends.
//
//   PIF RAM, on the `pif_*` port: the sixteen words the processor sees
//   at 1FC0_07C0, big-endian, read and written a word at a time.
//
//   The command byte, the RAM's last. After every write of the RAM,
//   by either route, its bits are acted on and cleared as the PIF does:
//
//     01  the RAM holds a joybus frame: remembered, and cleared
//     08  the boot is over: cleared, once; after that it is a flag of
//         the frame and left alone
//     10  lock the PIF ROM: `rom_lock` rises and stays; cleared
//     20  a checksum is offered: cleared, and 80 set to say it was taken
//     40  check it: cleared; there is no CIC to disagree
//
//   The joybus frame, executed each time PIF RAM is copied to RDRAM
//   once a frame has been announced: handshakes `TX RX tt.. rr..` for
//   channels 0 to 4 with the escape bytes 00 (skip a channel), FD
//   (reset it, which here is to skip it), FE (end) and FF (nothing),
//   the skip bit of TX, and the two error bits of RX, set as the PIF
//   sets them: 80 when nothing is on the channel, 40 when the device
//   sent fewer bytes than were asked for.
//
//   One controller, on channel 0 while `pad_present` is high. It
//   answers the three commands a standard controller has: 00 and FF
//   with 05 00 02 (a controller, nothing in its slot), and 01 with its
//   state, four bytes:
//
//     byte 0   A B Z Start, D-pad up down left right
//     byte 1   RST 0 L R, C up down left right
//     byte 2   the stick's X, two's complement
//     byte 3   the stick's Y, two's complement
//
//   from `pad_buttons` in that order, bit 15 being A and bit 0 C-right
//   (bits 7 and 6 are not buttons and are ignored), `pad_x` and
//   `pad_y`. L, R and Start held together read as RST with Start clear,
//   as the controller reports them.
//
// What it does not do
//   Time. A copy takes as long as RDRAM takes, a direct write is done
//   when it is answered, and SI_STATUS's I/O busy is never set.
//
//   The frame is parsed when it is executed and not when it is
//   announced, so a frame changed afterwards without a new 01 is
//   executed as changed. A frame is executed in channel order, not
//   from channel 4 down; with no wire the order cannot be seen.
//
//   Channels 1 to 4: nothing is there, EEPROM included. Controller
//   accessories (commands 02 and 03) answer only when CPAK is set. The CIC's
//   challenge (command bit 02): left set, never answered — the CIC-NUS
//   challenge/response algorithm is not on the documented source (the
//   n64brew PIF-NUS page says it does not describe it), only in reverse-
//   engineered emulator source, and there is no oracle here to check an RTL
//   copy against, so it is not built. The reset button and the boot watchdog
//   are built, behind RESET and WATCHDOG below. SI_PIF_AD_WR4B and
//   SI_PIF_AD_RD4B: writes are dropped. The address written to the two copy
//   registers: the copy is always the whole of PIF RAM.
//   The optional devices, each behind a parameter that defaults OFF so
//   that with all of them off this block is byte-for-byte the one above
//   and every existing test is unchanged:
//
//     PAD2   a second standard controller, on channel 1, answering the
//            same 00/FF/01 commands as the first from its own wires.
//     EEPROM the cartridge channel's save EEPROM, on channel 4: 1 for
//            4 Kbit (64 eight-byte blocks), 2 for 16 Kbit (256). It
//            answers 00/FF (status: 00, the type byte 80 or C0, 00), 04
//            (read a block: eight bytes), and 05 (write a block: ten
//            bytes in, one status byte 00 out). The block number is the
//            handshake's second TX byte; a write's eight data bytes are
//            the ones after it. The contents live in an inferred RAM and
//            are not battery-backed here — persistence is a board's or a
//            save-state's job, and is noted in README.md.
//     RTC    the cartridge channel's real-time clock, on channel 4 too:
//            06 (status: 00, 10, 00), 07 (read a block: eight bytes and
//            a status byte), 08 (write a block: ten bytes in, one status
//            byte). Three blocks of eight bytes, held in flip-flops. The
//            clock does NOT advance: there is no time source in a
//            sans-I/O block, so a block reads back what was last written
//            to it; README.md says what that leaves out.
//     CPAK   a Controller Pak (the 32 KiB memory accessory) in the first
//            controller's slot. The controller's identity then reports an
//            accessory present (third byte 01, not 02), and it answers 02
//            (read 32 bytes from an address, plus a data CRC) and 03
//            (write 32 bytes, answering the data CRC). The 32 KiB live in
//            an inferred RAM and are not battery-backed; README.md says
//            what that and the address CRC leave to the console.
//     RESET  the console reset button. The button is a new input; writing
//            0x08 to the command byte arms it (the same 0x08 that terminates
//            boot), and the bit stays in the RAM to read back. A press opens
//            the pre-NMI window (the INT2 output, the game's chance to save),
//            held until the button is released; the release pulses the NMI
//            output, unlocks the PIF ROM (`rom_lock` falls), and disarms the
//            button, so it "must also be set again after soft resets"
//            [W: PIF-NUS]. The pre-NMI / NMI outputs are the VR4300's two
//            lines; wiring them into the console is a follow-up — `n64_core`
//            does not carry them out yet. The real 500 ms the PIF gives the
//            CIC is not modelled: there is no CIC and no time source.
//     WATCHDOG the five-second boot watchdog. A counter runs from reset
//            while the console is still booting; if it reaches WD_CYCLES
//            before the boot code writes 0x08, the PIF times out and holds
//            the NMI output, halting the VR4300 [W: PIF-NUS]. Writing 0x08 in
//            time clears `booting` and stops the counter. WD_CYCLES is the
//            timeout in clocks — five seconds at 62.5 MHz by default, which a
//            test shortens. The reset-button and watchdog flops are NOT in
//            the save-state vector (the console builds neither with
//            SS_ENABLE).
module n64_si #(
    parameter SS_ENABLE = 0,            // 1: wire up the save-state ports
    parameter PAD2      = 0,            // 1: a second controller on channel 1
    parameter EEPROM    = 0,            // 0 none, 1: 4 Kbit, 2: 16 Kbit
    parameter RTC       = 0,            // 1: a joybus RTC on channel 4
    parameter CPAK      = 0,            // 1: a Controller Pak (32 KiB) in
                                        //    controller 0's slot
    parameter RESET     = 0,            // 1: the console reset button and the
                                        //    pre-NMI / NMI the PIF drives from it
    parameter WATCHDOG  = 0,            // 1: the five-second boot watchdog
    // The watchdog's timeout in `clk` cycles: the PIF halts the VR4300 if the
    // boot code has not written 0x08 (terminate boot) by then. The default is
    // five seconds at the RCP's 62.5 MHz (docs/n64.md §4) — a reading, not a
    // measurement; a board tunes it, and a test shortens it so the timeout is
    // reached in a few cycles. Only meaningful when WATCHDOG is set.
    parameter WD_CYCLES = 312_500_000,
    // The save-state vector's width, derived: the reply counter (`rk`) is
    // the only width-variable field in the vector, so the scalar
    // concatenation is 196 plus its width. The controller alone needs 3
    // bits; a block device (EEPROM or RTC) answers up to nine bytes and
    // needs 4; a Controller Pak read answers 33 bytes and needs 6. Not
    // meant to be overridden.
    parameter SS_W      = 196 + ((CPAK != 0) ? 6
                                 : ((EEPROM != 0) || (RTC != 0)) ? 4 : 3)
) (
    input  wire        clk,
    input  wire        rst_n,

    input  wire        reg_req,
    input  wire        reg_we,
    input  wire [19:2] reg_addr,
    input  wire [31:0] reg_wdata,
    output wire        reg_ready,
    output wire [31:0] reg_rdata,
    output wire        irq,

    // PIF RAM as the processor sees it: sixteen words.
    input  wire        pif_req,
    input  wire        pif_we,
    input  wire [5:2]  pif_addr,
    input  wire [31:0] pif_wdata,
    output wire        pif_ready,
    output wire [31:0] pif_rdata,
    // The PIF ROM is locked out: it reads zero from now on.
    output wire        rom_lock,

    // The console reset button and what the PIF makes of it. All three
    // fold to constants when `RESET` is zero (the button wire is unused,
    // the outputs tie to zero), so a console that does not build the
    // feature is byte-for-byte the one without it. The outputs are the
    // VR4300's pre-NMI (INT2) and NMI lines; a console that wires them up
    // is a follow-up — `n64_core` does not carry them out yet.
    input  wire        reset_btn,       // high while the reset button is held
    output wire        pre_nmi,         // INT2: the save-your-data window
    output wire        nmi,             // the NMI that resets the CPU

    // One port of n64_rdram: one word at a time.
    output wire        cmd_valid,
    input  wire        cmd_ready,
    output wire        cmd_we,
    output wire [21:0] cmd_addr,
    output wire [3:0]  cmd_len,
    output wire        wr_valid,
    input  wire        wr_ready,
    output wire [17:0] wr_data,
    output wire [1:0]  wr_be,
    input  wire        rd_valid,
    input  wire [17:0] rd_data,
    input  wire        rd_last,

    // One controller.
    input  wire        pad_present,
    input  wire [15:0] pad_buttons,
    input  wire [7:0]  pad_x,
    input  wire [7:0]  pad_y,

    // A second controller, on channel 1. Read only when `PAD2` is set;
    // the wires are ignored (and optimise away) otherwise.
    input  wire        pad2_present,
    input  wire [15:0] pad2_buttons,
    input  wire [7:0]  pad2_x,
    input  wire [7:0]  pad2_y,

    // Save-state. `ss_o` is every functional scalar flip-flop of the
    // block — the FSM state, the software-visible registers and flags
    // (SI_DRAM_ADDR, the interrupt and DMA-error bits, the two copy
    // requests, the boot and ROM-lock flags), the copy and direct-access
    // counters and latches, and the joybus frame's parser state —
    // concatenated in the fixed order documented at the `SS_*` block
    // below, which the restore branch repeats verbatim. The combinational
    // regs (`cb`, `ptr`, `ram_we`, `ram_d`) are not here. To restore,
    // drive `ss_i` with a value read from `ss_o` and hold `ss_we` high:
    // while it is high the block is frozen at `ss_i` (its ordinary
    // updates and its own write of PIF RAM are suppressed) so the RAM's
    // addressed save port can be streamed back under it; the last `ss_we`
    // edge leaves every scalar at `ss_i`. Everything is parameter-gated:
    // with `SS_ENABLE` zero `ss_we` does nothing and the PIF-RAM save
    // port is compile-time dead, so the RAM keeps inferring and a
    // consumer that leaves it off pays nothing.
    output wire [SS_W-1:0] ss_o,
    input  wire [SS_W-1:0] ss_i,
    input  wire            ss_we,

    // PIF RAM (64 bytes) rides an addressed save port that borrows its
    // one write port; the read is behind a literal-parameter gate so it
    // folds away at `SS_ENABLE` zero.
    input  wire [5:0]   ss_pif_addr,
    input  wire         ss_pif_we,
    input  wire [7:0]   ss_pif_wd,
    output wire [7:0]   ss_pif_rd
);
    // Save-state gate: set only when `SS_ENABLE` is nonzero and `ss_we`
    // is high, it selects the scalar restore branch and holds PIF RAM's
    // ordinary write enable clear.
    wire ss_load = (SS_ENABLE != 0) & ss_we;

    // A block device (EEPROM or RTC) answers with up to nine bytes, so
    // the reply counter and the reply-length wires need four bits where
    // the controller alone needed three. A Controller Pak read answers 33
    // bytes (32 data plus a CRC) and needs six. With every optional device
    // off the width is three and every width below is exactly the one
    // before, so the all-off block is byte-for-byte the original.
    localparam HAS_JDEV = (EEPROM != 0) || (RTC != 0);
    localparam HAS_CPAK = (CPAK != 0);
    // An "extended" reply path exists when any optional joybus device does.
    localparam HAS_EXT  = HAS_JDEV || HAS_CPAK;
    localparam RW       = HAS_CPAK ? 6 : HAS_JDEV ? 4 : 3;

    // The watchdog counter holds 0..WD_CYCLES-1, so it is exactly
    // $clog2(WD_CYCLES) bits wide when built and one bit (a pruned
    // constant) when it is not — no register wider than the values it
    // holds.
    localparam WDW      = (WATCHDOG != 0) ? $clog2(WD_CYCLES) : 1;

    // The EEPROM: 64 eight-byte blocks at 4 Kbit, 256 at 16 Kbit. The
    // block number indexes the high bits of the byte address.
    localparam EE_BYTES = (EEPROM == 2) ? 2048 : 512;
    localparam EE_AW    = (EEPROM == 2) ? 11 : 9;

    localparam [4:0] S_IDLE  = 5'd0,
                     S_PR    = 5'd1,    // direct read, a byte a cycle
                     S_PW    = 5'd2,    // direct write, likewise
                     S_PACK  = 5'd3,    // the direct access is answered
                     S_CMD   = 5'd4,    // the command byte
                     S_WC    = 5'd5,    // RDRAM -> PIF: a word's command
                     S_WD    = 5'd6,    //   its data
                     S_WB0   = 5'd7,    //   its upper byte into the RAM
                     S_WB1   = 5'd8,    //   its lower byte
                     S_JTOP  = 5'd9,    // the frame: a TX byte or an escape
                     S_JRX   = 5'd10,   //   the RX byte
                     S_JCMD  = 5'd11,   //   the command the device is sent
                     S_JFLAG = 5'd12,   //   the RX byte's error bits
                     S_JREP  = 5'd13,   //   the device's answer
                     S_RB0   = 5'd14,   // PIF -> RDRAM: a word's upper byte
                     S_RB1   = 5'd15,   //   its lower byte
                     S_RC    = 5'd16,   //   its command
                     S_RD    = 5'd17,   //   its data
                     S_DONE  = 5'd18,   // a copy has ended
                     S_EBLK  = 5'd19,   // a block device's block number, or
                                        //   a Controller Pak's two address
                                        //   bytes (the states are shared so
                                        //   the pak adds no case label)
                     S_EWD   = 5'd20;   //   a write's data bytes in: eight
                                        //   for a block device, 32 for a pak

    reg [4:0]  state;
    reg [23:0] dram;
    reg        irq_f;
    reg        dma_error;
    reg        want_rd, want_wr;   // a copy asked for
    reg        rd_dir;             // the copy in hand is PIF -> RDRAM
    reg        frame_set;          // a joybus frame was announced
    reg        booting;            // 08 has not been seen yet
    reg        rom_lock_q;

    reg [5:0]  wi;                 // the word of a copy, 0 to 32
    reg [1:0]  bk;                 // the byte of a direct access
    reg [15:0] hold;
    reg [31:0] word;
    reg        pack;

    // The frame.
    reg [6:0]  ji;                 // the byte being looked at, 0 to 64
    reg [2:0]  ch;                 // the channel, 0 to 5
    reg [5:0]  tx, rx;
    reg        skip;
    reg [5:0]  rxpos;              // where the RX byte is
    reg [7:0]  cmdb;               // the command sent
    reg [RW-1:0] rk;               // the byte of the answer
    reg [31:0] pad_q;              // the controller's state, as sent
    reg [7:0]  jblk;               // a block device's block number
    reg [2:0]  jwk;                // the byte of a block being written
    reg [15:0] paddr;              // a Controller Pak address word; the top
                                   //   11 bits address, the low 5 are a CRC
    reg [4:0]  pw;                 // the byte of a 32-byte Pak write
    reg [7:0]  crc8;               // the running Pak data CRC

    // The reset button and the boot watchdog. Every one of these is driven
    // only inside a `RESET`/`WATCHDOG` parameter guard, so with the feature
    // off each is a constant that folds away: the block is then byte-for-byte
    // the one without it, and these flops are not part of the save-state
    // vector (a mid-reset or mid-timeout instant is not a restore point, and
    // the console builds neither parameter with SS_ENABLE).
    reg        reset_en;           // the reset button has been enabled (0x08)
    reg        btn_q;              // the button last cycle, for its edges
    reg        pre_nmi_q;          // INT2 held from the press to the release
    reg        nmi_q;              // the NMI, a one-cycle pulse on release
    reg [WDW-1:0] wd_count;        // cycles since boot, while still booting
    reg        wd_fired;           // the watchdog timed out and holds the NMI

    reg [7:0]  ram [0:63];
    reg [5:0]  ptr;
    reg        ram_we;
    reg [7:0]  ram_d;
    wire [7:0] rq = ram[ptr];

    // The save port borrows the one write port: a single muxed write, the
    // save side behind the literal-parameter gate so it folds away at
    // `SS_ENABLE` zero and the RAM keeps its one clocked write. The save
    // read is behind the same gate, so the extra read port vanishes
    // unused.
    wire       ram_ss_wr = (SS_ENABLE != 0) & ss_pif_we;
    wire       ram_we_mx = ram_ss_wr | (ram_we & ~ss_load);
    wire [5:0] ram_aw_mx = ram_ss_wr ? ss_pif_addr : ptr;
    wire [7:0] ram_wd_mx = ram_ss_wr ? ss_pif_wd   : ram_d;
    always @(posedge clk) begin
        if (ram_we_mx)
            ram[ram_aw_mx] <= ram_wd_mx;
    end
    assign ss_pif_rd = (SS_ENABLE != 0) ? ram[ss_pif_addr] : 8'd0;

    // ------------------------------------------------------------------
    // The controllers
    // ------------------------------------------------------------------
    wire       rst_combo = pad_buttons[5] && pad_buttons[4] && pad_buttons[12];
    wire [31:0] pad0_now = {pad_buttons[15:13], pad_buttons[12] && !rst_combo,
                            pad_buttons[11:8],
                            rst_combo, 1'b0, pad_buttons[5:0],
                            pad_x, pad_y};
    // The second controller's wires, in the same shape. When `PAD2` is
    // zero this folds to a constant (the wires are unused) and is pruned.
    wire       rst_combo2 = pad2_buttons[5] && pad2_buttons[4] && pad2_buttons[12];
    wire [31:0] pad1_now = {pad2_buttons[15:13], pad2_buttons[12] && !rst_combo2,
                            pad2_buttons[11:8],
                            rst_combo2, 1'b0, pad2_buttons[5:0],
                            pad2_x, pad2_y};
    wire [31:0] pad_now  = ((PAD2 != 0) && (ch == 3'd1)) ? pad1_now : pad0_now;

    // ------------------------------------------------------------------
    // Which device is on the channel being handshaked, and what it
    // answers. With every optional parameter off, `dev_eep`/`dev_rtc`
    // and the second controller fold away and `present`, `rlen`, `give`
    // and the reply byte reduce to the single-controller block exactly.
    // ------------------------------------------------------------------
    wire       dev_pad = ((ch == 3'd0) && pad_present)
                       || ((PAD2 != 0) && (ch == 3'd1) && pad2_present);
    wire       dev_eep = (EEPROM != 0) && (ch == 3'd4);
    wire       dev_rtc = (RTC    != 0) && (ch == 3'd4);
    wire       present = dev_pad || dev_eep || dev_rtc;

    // A Controller Pak lives in the first controller's slot, present
    // exactly while that controller is. Folds away when `CPAK` is zero.
    wire       pak_here = HAS_CPAK && dev_pad && (ch == 3'd0);

    // The commands. A controller: 00/FF identity, 01 state. The EEPROM:
    // 00/FF status, 04 read, 05 write. The RTC: 06 status, 07 read, 08
    // write.
    wire       is_info  = (cmdb == 8'h00) || (cmdb == 8'hFF);
    wire       is_state = (cmdb == 8'h01);
    wire       ee_read  = (EEPROM != 0) && (cmdb == 8'h04);
    wire       ee_write = (EEPROM != 0) && (cmdb == 8'h05);
    wire       rtc_stat = (RTC    != 0) && (cmdb == 8'h06);
    wire       rtc_read = (RTC    != 0) && (cmdb == 8'h07);
    wire       rtc_write = (RTC   != 0) && (cmdb == 8'h08);
    // The Controller Pak: 02 reads 32 bytes from an address, 03 writes 32.
    wire       pak_read  = HAS_CPAK && (cmdb == 8'h02);
    wire       pak_write = HAS_CPAK && (cmdb == 8'h03);
    wire       pak_cmd   = pak_read || pak_write;
    // The same test on the command byte as it is latched (`cmdb` only
    // updates next cycle), for the branch out of `S_JCMD`.
    wire       rq_pak   = HAS_CPAK && pak_here
                        && ((rq == 8'h02) || (rq == 8'h03));
    // A command that carries a block number (04/05/07/08).
    wire       blk_cmd  = (dev_eep && (ee_read || ee_write))
                        || (dev_rtc && (rtc_read || rtc_write));
    // A command that writes eight data bytes before it answers (05/08).
    wire       wr_cmd   = (dev_eep && ee_write) || (dev_rtc && rtc_write);
    // The same two tests on the command byte as it is latched (`cmdb`
    // only updates next cycle), for the branch out of `S_JCMD`.
    wire       rq_blk   = (dev_eep && ((rq == 8'h04) || (rq == 8'h05)))
                        || (dev_rtc && ((rq == 8'h07) || (rq == 8'h08)));

    // How many bytes the device answers with. With no block device the
    // expression is the single controller's exactly (and three bits
    // wide), so the reply path is byte-identical.
    // A Controller Pak read (02) answers 33 bytes, a write (03) one; the
    // controller's own commands are unchanged. The pak branches fold away
    // when `CPAK` is zero.
    wire [RW-1:0] rlen = !HAS_EXT
        ? ((!present || tx == 6'd0) ? 0 : is_info ? 3 : is_state ? 4 : 0)
        : ((!present || tx == 6'd0) ? 0
           : dev_pad ? (is_info ? 3 : is_state ? 4
                        : (pak_here && pak_read)  ? 6'd33
                        : (pak_here && pak_write) ? 6'd1 : 0)
           : dev_eep ? (is_info ? 3 : ee_read ? 8 : ee_write ? 1 : 0)
           : dev_rtc ? (rtc_stat ? 3 : rtc_read ? 9 : rtc_write ? 1 : 0)
           : 0);
    wire       short = !HAS_EXT ? (present && (rx > {3'd0, rlen}))
                                : (present && (rx > rlen));
    wire [RW-1:0] give = !HAS_EXT ? ((rx > {3'd0, rlen}) ? rlen : rx[2:0])
                       : ((rx > rlen) ? rlen : rx[RW-1:0]);

    wire [7:0] info_byte = (rk == 3'd0) ? 8'h05 : (rk == 3'd1) ? 8'h00 : 8'h02;
    // The controller's identity when a Controller Pak may be in its slot:
    // the third byte reports an accessory present (0x01) instead of none
    // (0x02). Built from `info_byte` so that with `CPAK` zero the condition
    // is a constant and this aliases `info_byte` with no logic of its own.
    wire [7:0] pad_info = (HAS_CPAK && pak_here && (rk == 3'd2)) ? 8'h01
                        : info_byte;
    wire [7:0] state_byte = (rk == 3'd0) ? pad_q[31:24]
                          : (rk == 3'd1) ? pad_q[23:16]
                          : (rk == 3'd2) ? pad_q[15:8] : pad_q[7:0];

    // The EEPROM's and RTC's memories, and the byte each returns for the
    // answer position `rk` / stores at the write position `jwk`. Each is
    // behind its parameter so it folds away when the device is absent.
    wire [7:0] ee_type  = (EEPROM == 2) ? 8'hC0 : 8'h80;
    wire [EE_AW-1:0] ee_raddr = {jblk[EE_AW-4:0], rk[2:0]};
    wire [EE_AW-1:0] ee_waddr = {jblk[EE_AW-4:0], jwk};
    wire       ee_we    = (state == S_EWD) && ee_write;
    wire [7:0] ee_rdata;
    generate
        if (EEPROM != 0) begin : g_eeprom
            reg [7:0] eeprom [0:EE_BYTES-1];
            assign ee_rdata = eeprom[ee_raddr];
            always @(posedge clk)
                if (ee_we) eeprom[ee_waddr] <= rq;
        end else begin : g_no_eeprom
            assign ee_rdata = 8'h00;
        end
    endgenerate

    // The RTC holds three eight-byte blocks; the clock does not advance.
    wire [4:0] rtc_raddr = {jblk[1:0], rk[2:0]};
    wire [4:0] rtc_waddr = {jblk[1:0], jwk};
    wire       rtc_we    = (state == S_EWD) && rtc_write;
    wire [7:0] rtc_rdata;
    generate
        if (RTC != 0) begin : g_rtc
            reg [7:0] rtcmem [0:31];
            assign rtc_rdata = rtcmem[rtc_raddr];
            always @(posedge clk)
                if (rtc_we) rtcmem[rtc_waddr] <= rq;
        end else begin : g_no_rtc
            assign rtc_rdata = 8'h00;
        end
    endgenerate

    // ------------------------------------------------------------------
    // The Controller Pak: 32 KiB of inferred RAM in the controller's slot.
    // ------------------------------------------------------------------
    // The accessory is addressed with a 16-bit word whose top 11 bits are
    // the address and whose low 5 bits are a CRC the console computes; a
    // real pak uses the address bits and leaves the CRC to the console, so
    // this does the same. Each access is a 32-byte sector, so the byte
    // address is {paddr[14:5], byte-in-sector}; bit 15 (above 32 KiB, the
    // probe/Rumble region) is not addressed here and wraps.  The contents
    // live in an inferred RAM and are NOT battery-backed — persistence is a
    // board's or a save-state's job, as for the EEPROM (README.md).
    //
    // The read is registered so the 32 KiB infer as block RAM, not as
    // distributed LUT RAM. The read address therefore leads the reply by a
    // cycle: `S_JFLAG` primes sector byte 0, and each `S_JREP` cycle
    // presents the next, so `cpak_rdata` holds byte `rk` while that byte is
    // emitted. Writes ride the same port from `S_EWD`.
    localparam CPAK_BYTES = 32768;
    localparam CPAK_AW    = 15;
    wire [7:0] cpak_rdata;
    generate
        if (CPAK != 0) begin : g_cpak
            // `rk` and `pw` are the byte-in-sector; `rk` is six bits here
            // (`RW` is 6 when a pak is built). Off a pak the whole block is
            // absent and these never exist.
            reg [7:0] cpak [0:CPAK_BYTES-1];
            reg [7:0] pak_dout;
            wire [4:0] ridx = (state == S_JREP) ? (rk[4:0] + 5'd1) : 5'd0;
            wire [CPAK_AW-1:0] pak_raddr = {paddr[14:5], ridx};
            wire [CPAK_AW-1:0] pak_waddr = {paddr[14:5], pw};
            always @(posedge clk) begin
                if ((state == S_EWD) && pak_write) cpak[pak_waddr] <= rq;
                pak_dout <= cpak[pak_raddr];
            end
            assign cpak_rdata = pak_dout;
        end else begin : g_no_cpak
            assign cpak_rdata = 8'h00;
        end
    endgenerate

    // The 8-bit data CRC a pak returns: poly x^8+x^7+x^2+1 (0x85), MSB
    // first, over the 32 data bytes and then eight zero bits of flush. The
    // console checks it; it is the widely-attested Controller Pak data CRC.
    function [7:0] crc8_byte;
        input [7:0] crc_in;
        input [7:0] data;
        integer j;
        reg [7:0] c;
        reg [7:0] tap;
        begin
            c = crc_in;
            for (j = 7; j >= 0; j = j - 1) begin
                tap = c[7] ? 8'h85 : 8'h00;
                c   = {c[6:0], data[j]};
                c   = c ^ tap;
            end
            crc8_byte = c;
        end
    endfunction
    // The flush byte: the running CRC folded with one more zero byte, which
    // is what completes the 33-byte read's CRC and the write's answer.
    wire [7:0] crc_final = crc8_byte(crc8, 8'h00);

    // The byte the answer position `rk` returns, by device and command.
    // With no block device (`HAS_JDEV` false) this is the single
    // controller's byte exactly, so the reply path is byte-identical.
    reg [7:0] rep_byte;
    always @* begin
        if (!HAS_EXT) begin
            rep_byte = is_info ? info_byte : state_byte;
        end else begin
            rep_byte = 8'h00;
            if (dev_pad) begin
                if (HAS_CPAK && pak_here && pak_read)
                    // 32 data bytes, then the data CRC.
                    rep_byte = (rk == 6'd32) ? crc_final : cpak_rdata;
                else if (HAS_CPAK && pak_here && pak_write)
                    rep_byte = crc_final;    // one CRC byte
                else
                    rep_byte = is_info ? (HAS_CPAK ? pad_info : info_byte)
                                       : state_byte;
            end else if (dev_eep) begin
                if (is_info)
                    rep_byte = (rk == 3'd1) ? ee_type : 8'h00;  // 00 type 00
                else if (ee_read)
                    rep_byte = ee_rdata;
                // ee_write: one status byte, 00 (the default)
            end else if (dev_rtc) begin
                if (rtc_stat)
                    rep_byte = (rk == 3'd1) ? 8'h10 : 8'h00;    // 00 10 00
                else if (rtc_read)
                    rep_byte = (rk < 4'd8) ? rtc_rdata : 8'h00; // eight, then status
                // rtc_write: one status byte, 00 (the default)
            end
        end
    end

    // Whether the handshake whose RX byte is being read fits the RAM.
    wire [7:0] hs_end    = {1'b0, ji} + 8'd1 + {2'd0, tx} + {2'd0, rq[5:0]};
    wire       hs_fits   = (hs_end <= 8'd64);
    wire [6:0] hs_next   = {1'b0, rxpos} + 7'd1 + {1'b0, tx} + {1'b0, rx};

    // ------------------------------------------------------------------
    // The command byte
    // ------------------------------------------------------------------
    reg [7:0] cb;
    always @* begin
        cb = rq;
        if (rq[0]) cb[0] = 1'b0;
        if (booting) begin
            if (rq[4]) cb[4] = 1'b0;
            if (rq[5]) begin cb[5] = 1'b0; cb[7] = 1'b1; end
            if (rq[6]) cb[6] = 1'b0;
            if (rq[3]) cb[3] = 1'b0;
        end
    end

    // ------------------------------------------------------------------
    // The RAM's address, by state; and what is written there. They are
    // two blocks because the data may depend on what the RAM holds at
    // that address and the address may not.
    // ------------------------------------------------------------------
    always @* begin
        case (state)
            S_PR, S_PW:    ptr = {pif_addr, bk};
            S_WB0, S_RB0:  ptr = {wi[4:0], 1'b0};
            S_WB1, S_RB1:  ptr = {wi[4:0], 1'b1};
            S_JTOP, S_JRX: ptr = ji[5:0];
            S_JCMD:        ptr = rxpos + 6'd1;
            S_JFLAG:       ptr = rxpos;
            S_JREP:        ptr = rxpos + 6'd1 + tx + {{(6-RW){1'b0}}, rk};
            default:       ptr = 6'd63;
        endcase
        // The shared block-device / Controller Pak positions, gated so they
        // fold away when neither is built. A block device reads one block
        // byte at `rxpos+2` (its `jwk` is 0 there) then eight data bytes at
        // `rxpos+3+jwk`; a pak reads two address bytes at `rxpos+2+jwk`
        // (`jwk` 0,1) then 32 data bytes at `rxpos+4+pw`.
        if (HAS_EXT) begin
            if (state == S_EBLK) ptr = rxpos + 6'd2 + {3'd0, jwk};
            else if (state == S_EWD)
                ptr = (HAS_CPAK && pak_cmd) ? (rxpos + 6'd4 + {1'b0, pw})
                                            : (rxpos + 6'd3 + {3'd0, jwk});
        end
    end

    always @* begin
        ram_we = 1'b0;
        ram_d  = 8'd0;
        case (state)
            S_PW: begin
                ram_we = 1'b1;
                ram_d  = (bk == 2'd0) ? pif_wdata[31:24]
                       : (bk == 2'd1) ? pif_wdata[23:16]
                       : (bk == 2'd2) ? pif_wdata[15:8] : pif_wdata[7:0];
            end
            S_CMD: begin
                ram_we = 1'b1;
                ram_d  = cb;
            end
            S_WB0: begin
                ram_we = 1'b1;
                ram_d  = hold[15:8];
            end
            S_WB1: begin
                ram_we = 1'b1;
                ram_d  = hold[7:0];
            end
            S_JFLAG: begin
                ram_we = 1'b1;
                ram_d  = {!present, short, rx};
            end
            S_JREP: begin
                ram_we = (rk < give);
                ram_d  = HAS_EXT ? rep_byte : (is_info ? info_byte : state_byte);
            end
            default: ;
        endcase
    end

    // ------------------------------------------------------------------
    // The ports
    // ------------------------------------------------------------------
    reg        ack;
    reg [31:0] rdata;
    wire       go  = reg_req && !ack;
    wire [3:0] num = reg_addr[5:2];
    wire       dma_busy = want_rd || want_wr ||
                          (state >= S_WC && state != S_IDLE && state != S_CMD);

    assign reg_ready = ack;
    assign reg_rdata = rdata;
    assign irq       = irq_f;
    assign pif_ready = pack;
    assign pif_rdata = word;
    assign rom_lock  = rom_lock_q;

    // The pre-NMI and NMI the PIF drives. `pre_nmi` is the reset button's
    // save-your-data window; `nmi` resets the CPU, raised either by the
    // reset button's release or by the boot watchdog's timeout. Both fold
    // to zero when their parameter is off.
    assign pre_nmi   = (RESET != 0) ? pre_nmi_q : 1'b0;
    assign nmi       = ((RESET != 0) ? nmi_q : 1'b0)
                     | ((WATCHDOG != 0) ? wd_fired : 1'b0);

    assign cmd_valid = (state == S_WC) || (state == S_RC);
    assign cmd_we    = (state == S_RC);
    assign cmd_addr  = dram[22:1] + {16'd0, wi};
    assign cmd_len   = 4'd0;
    assign wr_valid  = (state == S_RD);
    assign wr_data   = {2'b00, hold};
    assign wr_be     = 2'b11;

    // ------------------------------------------------------------------
    // Save-state output. The scalar concatenation; its order is repeated
    // verbatim by the restore branch below, so the two cannot drift. PIF
    // RAM is streamed through its own addressed port and is not here.
    // ------------------------------------------------------------------
    assign ss_o = {
        state, dram, irq_f, dma_error, want_rd, want_wr, rd_dir,
        frame_set, booting, rom_lock_q, wi, bk, hold, word, pack,
        ji, ch, tx, rx, skip, rxpos, cmdb, rk, pad_q, ack, rdata
    };

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            state <= S_IDLE; dram <= 24'd0; irq_f <= 1'b0; dma_error <= 1'b0;
            want_rd <= 1'b0; want_wr <= 1'b0; rd_dir <= 1'b0;
            frame_set <= 1'b0; booting <= 1'b1; rom_lock_q <= 1'b0;
            wi <= 6'd0; bk <= 2'd0; hold <= 16'd0; word <= 32'd0; pack <= 1'b0;
            ji <= 7'd0; ch <= 3'd0; tx <= 6'd0; rx <= 6'd0; skip <= 1'b0;
            rxpos <= 6'd0; cmdb <= 8'd0; rk <= {RW{1'b0}}; pad_q <= 32'd0;
            jblk <= 8'd0; jwk <= 3'd0;
            paddr <= 16'd0; pw <= 5'd0; crc8 <= 8'd0;
            reset_en <= 1'b0; btn_q <= 1'b0; pre_nmi_q <= 1'b0; nmi_q <= 1'b0;
            wd_count <= {WDW{1'b0}}; wd_fired <= 1'b0;
            ack <= 1'b0; rdata <= 32'd0;
        end else if (ss_load) begin
            // A restore loads every scalar flop from `ss_i`, in the
            // `ss_o` order; PIF RAM is streamed through its own port.
            {state, dram, irq_f, dma_error, want_rd, want_wr, rd_dir,
             frame_set, booting, rom_lock_q, wi, bk, hold, word, pack,
             ji, ch, tx, rx, skip, rxpos, cmdb, rk, pad_q, ack, rdata} <= ss_i;
        end else begin
            ack  <= go;
            pack <= 1'b0;

            if (go && !reg_we) begin
                case (num)
                    4'd0: rdata <= {8'd0, dram};
                    4'd6: rdata <= {19'd0, irq_f, 8'd0, dma_error, 2'd0, dma_busy};
                    default: rdata <= 32'd0;
                endcase
            end
            if (go && reg_we) begin
                case (num)
                    4'd0: if (!dma_busy) dram <= reg_wdata[23:0];
                    4'd1: if (dma_busy) dma_error <= 1'b1; else want_rd <= 1'b1;
                    4'd4: if (dma_busy) dma_error <= 1'b1; else want_wr <= 1'b1;
                    4'd6: irq_f <= 1'b0;
                    default: ;
                endcase
            end

            case (state)
                S_IDLE: begin
                    bk <= 2'd0;
                    wi <= 6'd0;
                    if (pif_req && !pack) begin
                        state <= pif_we ? S_PW : S_PR;
                    end else if (want_wr) begin
                        want_wr <= 1'b0;
                        rd_dir  <= 1'b0;
                        state   <= S_WC;
                    end else if (want_rd) begin
                        want_rd <= 1'b0;
                        rd_dir  <= 1'b1;
                        ji      <= 7'd0;
                        ch      <= 3'd0;
                        state   <= frame_set ? S_JTOP : S_RB0;
                    end
                end

                // ------------------------------------------------------
                // The processor's own access
                // ------------------------------------------------------
                S_PR: begin
                    word <= {word[23:0], rq};
                    bk   <= bk + 2'd1;
                    if (bk == 2'd3) begin
                        pack  <= 1'b1;
                        state <= S_PACK;
                    end
                end
                S_PW: begin
                    bk <= bk + 2'd1;
                    if (bk == 2'd3) begin
                        pack  <= 1'b1;
                        irq_f <= 1'b1;
                        state <= S_CMD;
                    end
                end
                S_PACK: state <= S_IDLE;

                // ------------------------------------------------------
                // The command byte
                // ------------------------------------------------------
                S_CMD: begin
                    if (rq[0])
                        frame_set <= 1'b1;
                    if (booting) begin
                        if (rq[4]) rom_lock_q <= 1'b1;
                        if (rq[3]) booting <= 1'b0;
                    end
                    // "Setting this bit enables the use of the reset button"
                    // [W: PIF-NUS]: the 0x08 that terminates boot also arms
                    // the reset button, and the bit stays in the RAM for the
                    // program to read back. Gated, so with RESET off nothing
                    // here changes.
                    if ((RESET != 0) && rq[3]) reset_en <= 1'b1;
                    state <= S_IDLE;
                end

                // ------------------------------------------------------
                // RDRAM into PIF RAM
                // ------------------------------------------------------
                S_WC: if (cmd_ready) state <= S_WD;
                S_WD: begin
                    if (rd_valid) begin
                        hold  <= rd_data[15:0];
                        state <= S_WB0;
                    end
                end
                S_WB0: state <= S_WB1;
                S_WB1: begin
                    wi    <= wi + 6'd1;
                    state <= (wi == 6'd31) ? S_DONE : S_WC;
                end

                // ------------------------------------------------------
                // The joybus frame
                // ------------------------------------------------------
                S_JTOP: begin
                    if (ch == 3'd5 || ji[6]) begin
                        state <= S_RB0;
                    end else if (rq == 8'hFE) begin
                        state <= S_RB0;
                    end else if (rq == 8'hFF) begin
                        ji <= ji + 7'd1;
                    end else if (rq == 8'h00 || rq == 8'hFD) begin
                        ji <= ji + 7'd1;
                        ch <= ch + 3'd1;
                    end else begin
                        tx    <= rq[5:0];
                        skip  <= rq[7];
                        ji    <= ji + 7'd1;
                        state <= S_JRX;
                    end
                end
                S_JRX: begin
                    rx    <= rq[5:0];
                    rxpos <= ji[5:0];
                    if (ji[6] || !hs_fits)
                        state <= S_RB0;
                    else
                        state <= S_JCMD;
                end
                S_JCMD: begin
                    cmdb  <= rq;
                    pad_q <= pad_now;
                    rk    <= {RW{1'b0}};
                    if (skip) begin
                        ji    <= hs_next;
                        ch    <= ch + 3'd1;
                        state <= S_JTOP;
                    end else if (HAS_JDEV && rq_blk) begin
                        // A block device read or write: read the block
                        // number next, then (for a write) its data.
                        jwk   <= 3'd0;
                        state <= S_EBLK;
                    end else if (HAS_CPAK && rq_pak) begin
                        // A Controller Pak read or write: the two address
                        // bytes next (through the shared `S_EBLK`), then for
                        // a write its 32 data bytes. The counters and the
                        // running data CRC start clear.
                        jwk   <= 3'd0;
                        pw    <= 5'd0;
                        crc8  <= 8'd0;
                        state <= S_EBLK;
                    end else begin
                        state <= S_JFLAG;
                    end
                end
                // A block device: latch the block number, then for a
                // write walk its eight data bytes into the device's
                // memory; a read falls straight through to the answer.
                // Both arms are gated, so with no block device built the
                // two states are dead and add nothing.
                // The shared block-device / Controller Pak input states.
                // A block device latches its block number here; a pak reads
                // its two address bytes (jwk 0, 1). Then a write walks its
                // data bytes through `S_EWD` — eight for a block device, 32
                // for a pak, folding each into the data CRC — and a read
                // falls through to the reply. Gated, so off both devices
                // these bodies are dead and the states keep the labels they
                // already had.
                S_EBLK: if (HAS_EXT) begin
                    if (HAS_CPAK && pak_cmd) begin
                        if (jwk == 3'd0) begin
                            paddr[15:8] <= rq;
                            jwk         <= 3'd1;
                        end else begin
                            paddr[7:0] <= rq;
                            state      <= pak_write ? S_EWD : S_JFLAG;
                        end
                    end else begin
                        jblk  <= rq;
                        state <= wr_cmd ? S_EWD : S_JFLAG;
                    end
                end
                S_EWD: if (HAS_EXT) begin
                    if (HAS_CPAK && pak_cmd) begin
                        crc8 <= crc8_byte(crc8, rq);  // rq is the data byte
                        pw   <= pw + 5'd1;
                        if (pw == 5'd31)
                            state <= S_JFLAG;
                    end else begin
                        jwk <= jwk + 3'd1;
                        if (jwk == 3'd7)
                            state <= S_JFLAG;
                    end
                end
                S_JFLAG: state <= S_JREP;
                S_JREP: begin
                    rk <= rk + 3'd1;
                    // A pak read folds each of the 32 data bytes it returns
                    // into the CRC the 33rd byte carries.
                    if (HAS_CPAK && pak_here && pak_read && (rk < 6'd32))
                        crc8 <= crc8_byte(crc8, cpak_rdata);
                    if (rk >= give) begin
                        ji    <= hs_next;
                        ch    <= ch + 3'd1;
                        state <= S_JTOP;
                    end
                end

                // ------------------------------------------------------
                // PIF RAM into RDRAM
                // ------------------------------------------------------
                S_RB0: begin
                    hold[15:8] <= rq;
                    state      <= S_RB1;
                end
                S_RB1: begin
                    hold[7:0] <= rq;
                    state     <= S_RC;
                end
                S_RC: if (cmd_ready) state <= S_RD;
                S_RD: begin
                    if (wr_ready) begin
                        wi    <= wi + 6'd1;
                        state <= (wi == 6'd31) ? S_DONE : S_RB0;
                    end
                end

                S_DONE: begin
                    irq_f <= 1'b1;
                    if (rd_dir) begin
                        // "it points to the last word in RDRAM that was
                        // written to".
                        dram  <= dram + 24'd60;
                        state <= S_IDLE;
                    end else begin
                        state <= S_CMD;
                    end
                end
                default: state <= S_IDLE;
            endcase

            // --------------------------------------------------------------
            // The reset button. A press, while the button is enabled, opens
            // the pre-NMI window (INT2) and holds it; the PIF "waits
            // indefinitely until the button is released", then toggles the
            // NMI, which resets the CPU and unlocks the PIF ROM [W: PIF-NUS].
            // There is no CIC and no time source here, so the real 500 ms the
            // PIF gives the CIC is not modelled — the window is held by the
            // button, which is what software sees. The enable clears on the
            // reset so it "must also be set again after soft resets". All of
            // it is a dead, pruned branch when RESET is zero.
            // --------------------------------------------------------------
            if (RESET != 0) begin
                btn_q <= reset_btn;
                nmi_q <= 1'b0;                         // a one-cycle pulse
                if (reset_en && reset_btn && !btn_q)   // the press
                    pre_nmi_q <= 1'b1;
                if (pre_nmi_q && btn_q && !reset_btn) begin  // the release
                    nmi_q      <= 1'b1;
                    pre_nmi_q  <= 1'b0;
                    reset_en   <= 1'b0;
                    rom_lock_q <= 1'b0;                // IPL1 can run again
                end
            end

            // --------------------------------------------------------------
            // The five-second boot watchdog. The counter runs while the
            // console is still booting; if it reaches WD_CYCLES before the
            // boot code writes 0x08 (which clears `booting`), the PIF times
            // out and holds the NMI, halting the VR4300 [W: PIF-NUS]. Writing
            // 0x08 in time stops the counter, so the timeout never fires.
            // Dead and pruned when WATCHDOG is zero.
            // --------------------------------------------------------------
            if (WATCHDOG != 0) begin
                if (booting && !wd_fired) begin
                    if (wd_count == WD_CYCLES - 1)
                        wd_fired <= 1'b1;
                    else
                        wd_count <= wd_count + 1'b1;
                end
            end
        end
    end
endmodule
