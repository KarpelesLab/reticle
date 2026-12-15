// cpu5a22 — the rest of the Ricoh 5A22 around a `w65c816`.
//
// Where it comes from
//   Written from public documentation of the Super Nintendo's processor
//   chip: Martin Korth's Fullsnes [FS], the SNESdev wiki [SDW] and
//   anomie's timing notes as the Super Famicom Development Wiki carries
//   them [ANO]. All three were re-read for this file on 2 December 2026.
//   No emulator's source and no other core's was read. **Nothing here
//   has been compared with a part or with a test ROM**: every rule below
//   is a reading of those documents, and `README.md` beside this file
//   says which of them a test here holds the RTL to.
//
// What it does
//   The 5A22 is a 65C816 with a clock generator that gives each bus
//   cycle one of three lengths, an 8 x 8 multiplier and a 16 / 8 divider,
//   a vertical-blank NMI, an H/V timer interrupt, a controller port that
//   can read itself, and eight DMA channels that copy between the 24-bit
//   bus A and the 8-bit bus B at $2100-$21FF. This is that, on one clock.
//
//   **Clocking.** One system clock; `mclk_en` marks the system clocks
//   that are master clocks (21.477 MHz on an NTSC machine). Everything
//   here counts master clocks. `docs/snes.md` plans a system clock of
//   four times the master clock; a simulation may tie `mclk_en` high and
//   nothing changes but the ratio.
//
//   **The length of a cycle** [FS "CPU Clock Cycles", SDW "Timing"], in
//   master clocks, from the address the core drives and from `vda` /
//   `vpa`:
//
//     internal cycle (vda = vpa = 0)                        6
//     $00-$3F, $80-$BF : $0000-$1FFF   work RAM             8
//                        $2000-$3FFF   bus B, unused        6
//                        $4000-$41FF   the serial joypad    12
//                        $4200-$5FFF   the chip's registers 6
//                        $6000-$7FFF   expansion            8
//     $00-$3F : $8000-$FFFF, $40-$7F                        8
//     $80-$BF : $8000-$FFFF, $C0-$FF                        8, or 6 when
//                                                           $420D bit 0
//                                                           is set
//
//   **The refresh pause** [ANO, FS]. The part stops its processor clock
//   for 40 master clocks in the middle of every scanline, to refresh the
//   work RAM. Here that is master clocks 536 to 575 of a line, counted
//   from the clock in which `h` is first seen at zero; the cycle under
//   way simply lasts 40 clocks longer, and so does a DMA. [ANO] has the
//   pause begin at 538 on the first line after reset and then drift by
//   multiples of eight to stay near 536; that drift is not modelled.
//   Whether a DMA is paused too is not stated by any of the three
//   documents and is an assumption here. REFRESH = 0 removes the pause.
//   FASTROM = 0 makes $420D do nothing, which is not the part's
//   behaviour: see the parameter.
//
//   **How a cycle is shaped on the buses.** The access is strobed —
//   `a_rd` or `a_wr`, and `b_rd` or `b_wr` when the address is on bus B
//   — in the system clock of the cycle's last master clock, and the byte
//   read is taken at the edge that ends that clock. The core is advanced
//   one system clock *later*, from a register holding that byte, so the
//   path from a memory to the core's arithmetic starts at a flip-flop.
//   What a board sees of this: `a_addr` changes three system clocks
//   after each strobe rather than with it (the core is advanced two
//   clocks after the strobe, and its address is registered on its way
//   out), and every cycle is still exactly
//   its length from strobe to strobe.
//
//   **Bus B** is $2100-$21FF of banks $00-$3F and $80-$BF. A processor
//   access there strobes both buses; `b_valid` is high for the whole of
//   such a cycle and for a DMA's byte, so a board can steer a memory
//   port before the strobe arrives.
//
//   **The registers** [FS "I/O Map", SDW "MMIO registers"], in the same
//   banks. Reads of a write-only or absent register, and the bits a
//   register does not have, return the last byte that was on the data
//   bus.
//
//     $4016 w  bit 0 is the controllers' latch line
//     $4016 r  bits 1:0 = joy1_d; clocks port 1
//     $4017 r  bits 4:2 = 111, bits 1:0 = joy2_d; clocks port 2
//     $4200 w  NMITIMEN: bit 7 NMI enable, bits 5:4 timer mode, bit 0
//              auto-joypad enable
//     $4201 w  WRIO -> io_out, $FF after reset
//     $4202 w  WRMPYA          $4203 w  WRMPYB, and start multiplying
//     $4204/5 w WRDIV          $4206 w  WRDIVB, and start dividing
//     $4207/8 w HTIME (9 bits) $4209/A w VTIME (9 bits)
//     $420B w  MDMAEN: start a DMA on the channels set
//     $420C w  HDMAEN: the channels that run as HDMA
//     $420D w  MEMSEL: bit 0 selects the 6-clock cycle for $80-$FF
//     $4210 r  RDNMI: bit 7 the vertical-blank flag, cleared by the
//              read; bits 3:0 the chip version, 2
//     $4211 r  TIMEUP: bit 7 the timer flag, cleared by the read
//     $4212 r  HVBJOY: bit 7 vblank, bit 6 hblank, bit 0 auto-joypad busy
//     $4213 r  RDIO <- io_in
//     $4214/5 r RDDIV          $4216/7 r RDMPY
//     $4218-$421F r  JOY1..JOY4, low byte first
//     $43n0-$43nA rw the DMA channel n: DMAP, BBAD, A1T (16), A1B, DAS
//              (16), DASB, A2A (16), NTRL; $43nB and its mirror $43nF
//              are a byte of storage
//
//   **Multiply and divide** [SDW "Multiplication", "Division"]. A write
//   to $4203 loads RDMPY with zero and RDDIV with the byte written, and
//   the product is then built in eight steps, one at the end of each of
//   the next eight processor cycles, whatever their length: bit k of
//   WRMPYA adds WRMPYB << k. That order is what the documented rule "if
//   the top n bits of WRMPYA are zero the result is ready n cycles
//   sooner" implies, and it is all that is known here about the partial
//   results. A write to $4206 loads RDMPY with the dividend and takes
//   sixteen steps of restoring division, most significant quotient bit
//   first; dividing by zero gives a quotient of $FFFF and the dividend
//   as remainder without being a special case. Starting either while
//   one is running corrupts the result on the part in a way the
//   documents do not describe; here it simply starts again.
//
//   **NMI** [FS "PPU Interrupts", ANO]. The flag in $4210 goes up two
//   master clocks after `vblank` rises (H = 0.5) and down when `vblank`
//   falls or the register is read. The processor's NMI is the rising
//   edge of *flag AND enable*, so enabling it while the flag is up
//   raises another.
//
//   **The H/V timer** [ANO]. With mode bits 01 the flag in $4211 goes up
//   on every line, with 10 once a frame on line VTIME, with 11 on line
//   VTIME at HTIME. The point in the line is 14 + 4 x HTIME master
//   clocks after the line begins, or 10 clocks after for HTIME = 0 (and
//   for mode 10, which ignores HTIME). Here the comparison is made when
//   the line's own count of master clocks reaches 4 x HTIME, and the
//   flag follows 14 or 10 clocks later; `v` is compared when the
//   comparison is made. HTIME above 339 never matches. The flag is
//   cleared by reading $4211 and by writing mode 00. The IRQ the core
//   sees is the flag, or `irq_ext`.
//
//   **When the core sees an interrupt** [ANO]: "the actual check occurs
//   just before the final CPU cycle of the instruction". The core makes
//   its decision *in* the last cycle, so both lines reach it one
//   processor cycle late: the value it sees during a cycle is the one
//   sampled when the cycle before ended. An NMI edge is remembered while
//   a DMA holds the processor and is taken after it.
//
//   **Auto-joypad read** [ANO, FS]. On the first line of vertical blank,
//   at the first multiple of 256 master clocks (of a counter that runs
//   from reset) that falls 130 clocks or more into the line, and only if
//   $4200 bit 0 is set at that moment: `joy_latch` high for 128 clocks,
//   then sixteen bits clocked in from each of the four data lines, one
//   every 256 clocks, 4224 clocks in all with $4212 bit 0 set
//   throughout. The first bit read ends in bit 15. The four words are
//   shifted in place, so a read while it runs sees a partial value, as
//   the documents warn.
//
//   The controller lines here are **logical**: `joy_latch` high loads
//   the pad's shift register, a rising edge of `joyN_clk` asks for the
//   next bit, and `joyN_d` is 1 for a pressed button. A board with real
//   controller ports inverts the data pins.
//
//   **DMA** [ANO, SDW "DMA registers"]. A write of a non-zero byte to
//   $420B lets the processor finish one more cycle and then stops it.
//   The transfer waits for the count of master clocks since reset to
//   reach a multiple of eight (one to eight clocks), spends eight clocks
//   of overhead, then for each channel set, lowest first, eight more and
//   eight per byte. Then it waits for a whole number of processor
//   cycles — of the length of the cycle the processor is about to run —
//   to have passed since it stopped (again never zero clocks), and the
//   processor resumes. Each byte: the source bus is strobed in the
//   seventh master clock of its eight and the destination in the
//   eighth. DMAP bit 7 chooses bus B to bus A; bits 4:3 step the A
//   address up, not at all, or down, inside its bank; bits 2:0 choose
//   the B address pattern
//
//     0: +0          1: +0 +1       2, 6: +0 +0     3, 7: +0 +0 +1 +1
//     4: +0 +1 +2 +3                5: +0 +1 +0 +1
//
//   DAS counts bytes and ends at zero, so zero means 65536; the channel's
//   bit in $420B clears when it is done. On the A side a DMA cannot
//   reach the chip's own registers or bus B ($2100-$21FF, $4000-$43FF of
//   the system banks): no strobe is given and the byte "read" is $FF,
//   which is what [FS "Open Bus for DMA"] reports of the part. That
//   section also says $4210-$421F *can* be read by a transfer; here they
//   cannot.
//
//   **HDMA** [ANO "HDMA", SDW "DMA registers"]. The channels set in
//   $420C run from a table, one entry a line, in the horizontal blank.
//
//   At master clock 24 of line 0 (H = 6), for every channel set: the
//   table address A2A becomes A1T; the line counter NTRL is read from
//   the table; with DMAP bit 6 (indirect) the two bytes after it are
//   read into DAS; and the channel's "do transfer" is set. A channel
//   whose NTRL comes out zero is finished for the frame.
//
//   At master clock 1112 (H = 278) of every line outside the vertical
//   blank, for every channel set and not finished, lowest first: if "do
//   transfer" is set, one unit of the pattern in DMAP bits 2:0 — one,
//   two or four bytes — goes from the table at A1B:A2A, or with the
//   indirect bit from DASB:DAS, to the B addresses the pattern names (or
//   the other way with DMAP bit 7), the address stepping up. Then NTRL
//   loses one; "do transfer" becomes its bit 7, the repeat flag; and if
//   its low seven bits are zero the next entry is read: NTRL, and for
//   an indirect channel DAS, with "do transfer" set again and a zero
//   NTRL finishing the channel.
//
//   Time. The processor finishes its bus cycle, or a DMA its byte, and
//   then stops for 18 master clocks and eight more for each byte moved
//   and each table byte read; a channel's line step is eight whether or
//   not it reads. That is [ANO]'s "~18, 8 a channel, 16 for an indirect
//   address, 8 a byte". The processor resumes with a whole bus cycle;
//   [ANO] presumes HDMA re-synchronises as a DMA does, and that is not
//   built. The first master clock of the pause is whenever the cycle
//   under way ends, so "H = 278" is the earliest it can be.
//
//   Not as the part: [ANO] reports that the last channel of a line,
//   reading a zero NTRL for an indirect entry, reads one byte of the
//   address and not two. Here it reads two. A channel enabled in the
//   middle of a frame starts with "do transfer" clear, which is one of
//   the two things [ANO] says may happen. The CPU-revision fault where a
//   DMA ends as an HDMA begins is not reproduced.
//
// What it does not do
//   **The work RAM's own DMA fault** (a transfer between work RAM and
//   $2180) is the board's business: the port at $2180 is on the board.
//   **Open bus** beyond the one latch, which `open_bus` brings out: what
//   a board returns for an address nothing answers is the board's choice.
//   **The drift of the refresh pause and of the auto-joypad start
//   between frames, the long and short scanlines' effect on the timer,
//   and the exact master clock of anything** — the documents give dots
//   and half dots, and no test ROM has yet been run against this.
module cpu5a22 #(
    // 1: stop the processor clock for 40 master clocks in every line.
    parameter REFRESH = 1,
    // 0: $420D is ignored and every ROM cycle is eight master clocks.
    // Not the part's behaviour: for a board whose ROM cannot answer in
    // six, where a slower console is better than a wrong byte.
    parameter FASTROM = 1,
    // The chip version $4210 reports.
    parameter [3:0] VERSION = 4'd2,
    // Save-state. 0 (the default) leaves the restore paths and the
    // channel save port compile-time dead: the channel register file
    // keeps its single write port and infers as RAM, and a consumer that
    // never saves pays nothing. Passed down to the `w65c816` core.
    parameter SS_ENABLE = 0
) (
    input  wire        clk,
    input  wire        rst_n,
    // One pulse per master clock.
    input  wire        mclk_en,

    // Bus A. The strobes are high for one system clock, the last master
    // clock of an access; `a_din` is taken at the edge that ends it.
    output wire [23:0] a_addr,
    output wire [7:0]  a_dout,
    input  wire [7:0]  a_din,
    output wire        a_rd,
    output wire        a_wr,
    output wire        a_valid,

    // Bus B: $2100-$21FF.
    output wire [7:0]  b_addr,
    output wire [7:0]  b_dout,
    input  wire [7:0]  b_din,
    output wire        b_rd,
    output wire        b_wr,
    output wire        b_valid,

    // The raster, from the picture unit.
    input  wire        hblank,
    input  wire        vblank,
    input  wire [8:0]  h,
    input  wire [8:0]  v,

    // The two controller ports. Logical levels: see the header.
    output wire        joy_latch,
    output wire        joy1_clk,
    output wire        joy2_clk,
    input  wire [1:0]  joy1_d,
    input  wire [1:0]  joy2_d,

    // The programmable I/O port, $4201 and $4213.
    output wire [7:0]  io_out,
    input  wire [7:0]  io_in,

    // The cartridge's interrupt line, active high.
    input  wire        irq_ext,

    // The last byte that was on the data bus, for a board that wants an
    // address nothing answers to read as the part's does.
    output wire [7:0]  open_bus,

    // One clock, in the first master clock of a bus cycle and of a DMA's
    // steps: `a_addr` is what it will be for at least five master clocks
    // more. For a memory that has housekeeping to fit between accesses.
    output wire        quiet,

    // For a testbench or a debugger; nothing in a console needs these.
    output wire        dbg_cycle,    // a processor cycle ends in this clock
    output wire        dbg_sync,     // ... and it was an opcode fetch
    output wire        dbg_hdma,     // HDMA has the buses
    output wire        dbg_dma,      // a DMA has stopped the processor
    output wire        dbg_refresh,  // the refresh pause
    output wire        dbg_waiting,  // WAI is waiting
    output wire        dbg_stopped,  // STP has stopped the processor

    // Save-state. `ss_o` carries every scalar functional flip-flop of
    // the chip, the wrapped `w65c816` core's among them (region SS_CORE).
    // To restore, drive `ss_i` with a value previously read from `ss_o`
    // and raise `ss_we` for one clock; it loads ahead of any functional
    // update, so `mclk_en` may stand either way. Width is SS_W. Dead
    // unless SS_ENABLE is non-zero.
    output wire [604:0] ss_o,
    input  wire [604:0] ss_i,
    input  wire         ss_we,

    // The eight DMA channel register files are RAM-shaped, so they ride
    // their own byte-addressed save port rather than `ss_o`. With the
    // chip paused, `ss_ch_rdata` is the twelve bytes of the channel at
    // `ss_ch_addr` (dmap in the low byte, up to spare in the high), and
    // raising `ss_ch_we` writes `ss_ch_wdata` to that channel through the
    // file's existing write port. Dead unless SS_ENABLE is non-zero.
    input  wire [2:0]   ss_ch_addr,
    input  wire         ss_ch_we,
    input  wire [95:0]  ss_ch_wdata,
    output wire [95:0]  ss_ch_rdata
);
    // -----------------------------------------------------------------
    // Save-state layout — the bit offset of each block inside ss_o/ss_i.
    // SS_W = 605 bits. A region's order matches that block's
    // concatenation in its `assign ss_o[...]` and its restore branch, so
    // the two cannot drift apart silently. The channel register files are
    // not here; they stream through the `ss_ch_*` port.
    // -----------------------------------------------------------------
    localparam SS_W      = 605;
    localparam SS_CORE   = 0;    localparam SS_CORE_W  = 215; // the w65c816
    localparam SS_CBUS   = 215;  localparam SS_CBUS_W  = 35;  // registered core bus
    localparam SS_CLAST  = 250;  localparam SS_CLAST_W = 4;   // c_last
    localparam SS_LINE   = 254;  localparam SS_LINE_W  = 21;  // h_q, lx, refresh
    localparam SS_JCLK   = 275;  localparam SS_JCLK_W  = 3;   // joypad clocks
    localparam SS_MAIN   = 278;  localparam SS_MAIN_W  = 277; // the big block
    localparam SS_HDMA   = 555;  localparam SS_HDMA_W  = 50;  // HDMA

    wire ss_load    = (SS_ENABLE != 0) & ss_we;
    wire ss_ch_load = (SS_ENABLE != 0) & ss_ch_we;

    // The wrapped core's save-state, which is region SS_CORE of ours.
    wire [SS_CORE_W-1:0] core_ss_o;
    assign ss_o[SS_CORE +: SS_CORE_W] = core_ss_o;
    // -----------------------------------------------------------------
    // The processor
    // -----------------------------------------------------------------
    // The core's bus. Its address, its data and its three strobes are
    // functions of its state — the address through an adder — and what
    // they feed here and on a board is long: the length of the cycle, a
    // decoder, a memory's address pins. So they are taken through a
    // register, loaded every clock. A bus cycle is six master clocks at
    // the least, the core changes in the first, and nothing is done with
    // any of these before the last, so the clock this costs is one a
    // cycle already had: `a_addr` is new two system clocks after a
    // strobe and not one.
    wire [23:0] core_addr;
    wire [7:0]  core_dout;
    wire        core_we, core_vda, core_vpa;
    reg  [23:0] c_addr;
    reg  [7:0]  c_dout;
    reg         c_we, c_vda, c_vpa;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            c_addr <= 24'h000000;
            c_dout <= 8'h00;
            c_we   <= 1'b0;
            c_vda  <= 1'b0;
            c_vpa  <= 1'b0;
        end else if (ss_load) begin
            {c_addr, c_dout, c_we, c_vda, c_vpa} <= ss_i[SS_CBUS +: SS_CBUS_W];
        end else begin
            c_addr <= core_addr;
            c_dout <= core_dout;
            c_we   <= core_we;
            c_vda  <= core_vda;
            c_vpa  <= core_vpa;
        end
    end
    reg  [7:0]  din_q;
    reg         ce_q, ce_core;
    reg         nmi_core, irq_core;
    wire        c_waiting, c_stopped;

    w65c816 #(.SS_ENABLE(SS_ENABLE)) u_core (
        .clk     (clk),
        .rst_n   (rst_n),
        .ce      (ce_core),
        .rdy     (1'b1),
        .addr    (core_addr),
        .dout    (core_dout),
        .din     (din_q),
        .we      (core_we),
        .vda     (core_vda),
        .vpa     (core_vpa),
        .vp      (),
        .ml      (),
        .emu     (),
        .mf      (),
        .xf      (),
        .irq     (irq_core),
        .nmi     (nmi_core),
        .waiting (c_waiting),
        .stopped (c_stopped),
        // The core's save-state is region SS_CORE of ours; it gates its
        // own restore on the SS_ENABLE passed down, so `ss_we` is safe.
        .ss_o    (core_ss_o),
        .ss_i    (ss_i[SS_CORE +: SS_CORE_W]),
        .ss_we   (ss_we)
    );

    wire        c_access = c_vda | c_vpa;
    wire [7:0]  c_bank   = c_addr[23:16];
    wire [15:0] c_lo     = c_addr[15:0];
    // Banks $00-$3F and $80-$BF, whose lower half is the system area.
    wire        c_sys    = ~c_bank[6] & ~c_lo[15];

    // -----------------------------------------------------------------
    // The length of the cycle the core is asking for
    // -----------------------------------------------------------------
    reg memsel;

    reg [3:0] c_len;
    always @(*) begin
        if (!c_access)                     c_len = 4'd6;
        else if (c_bank[6]) begin
            // $40-$7F and $C0-$FF.
            c_len = (c_bank[7] & memsel) ? 4'd6 : 4'd8;
        end else if (c_lo[15]) begin
            c_len = (c_bank[7] & memsel) ? 4'd6 : 4'd8;
        end else begin
            case (c_lo[14:13])
                2'd0:    c_len = 4'd8;                       // $0000-$1FFF
                2'd1:    c_len = 4'd6;                       // $2000-$3FFF
                2'd2:    c_len = (c_lo[12:9] == 4'd0) ? 4'd12 : 4'd6;
                default: c_len = 4'd8;                       // $6000-$7FFF
            endcase
        end
    end

    // -----------------------------------------------------------------
    // The line: master clocks since `h` was first seen at zero
    // -----------------------------------------------------------------
    reg  [8:0]  h_q;
    reg  [10:0] lx;
    reg         refresh;
    wire        line_start = (h == 9'd0) & (h_q != 9'd0);
    wire [10:0] lx_now     = line_start ? 11'd0 : lx;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            h_q     <= 9'h1FF;
            lx      <= 11'd0;
            refresh <= 1'b0;
        end else if (ss_load) begin
            {h_q, lx, refresh} <= ss_i[SS_LINE +: SS_LINE_W];
        end else if (mclk_en) begin
            h_q <= h;
            if (lx_now != 11'h7FF) lx <= lx_now + 11'd1;
            if (lx_now == 11'd535)      refresh <= (REFRESH != 0);
            else if (lx_now == 11'd575) refresh <= 1'b0;
            else if (line_start)        refresh <= 1'b0;
        end
    end

    // A master clock the processor's side of the chip counts.
    // ... and one that is not HDMA's: the processor's cycle and a DMA
    // both stand still while HDMA has the buses.
    wire htick = mclk_en & ~refresh;
    wire hrun;
    wire tick  = htick & ~hrun;

    // -----------------------------------------------------------------
    // The cycle, and the DMA that takes its place
    // -----------------------------------------------------------------
    localparam [2:0] D_IDLE  = 3'd0;
    localparam [2:0] D_ALIGN = 3'd1;  // to a multiple of eight since reset
    localparam [2:0] D_INIT  = 3'd2;  // eight clocks for the whole transfer
    localparam [2:0] D_CHAN  = 3'd3;  // eight clocks for a channel
    localparam [2:0] D_BYTE  = 3'd4;  // eight clocks for a byte
    localparam [2:0] D_SYNC  = 3'd5;  // back to a whole processor cycle

    reg [2:0] dst;
    reg [3:0] cc;        // master clocks of this processor cycle so far
    reg [2:0] g8;        // master clocks since reset, modulo eight
    reg [2:0] slot;      // master clock within a DMA step
    reg [3:0] pc_cnt;    // processor clocks since the pause, modulo c_len
    reg [7:0] mdmaen;
    reg       dma_go;    // $420B was written; stop after the next cycle
    reg [2:0] dch;       // the channel being transferred
    reg [1:0] dstep;     // the byte's place in the B address pattern
    reg [7:0] dma_data;
    reg [7:0] mdr;       // the last byte on the data bus

    wire dma_run = (dst != D_IDLE);
    // The count a cycle ends at, through a register: the length is
    // worked out from the address, which is new in a cycle's fourth
    // clock at the latest, and is not looked at before its sixth master
    // clock. From here the end of a cycle goes to every memory's write
    // enable, and that is far enough without a decoder in front of it.
    reg [3:0] c_last;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n)       c_last <= 4'd5;
        else if (ss_load) c_last <= ss_i[SS_CLAST +: SS_CLAST_W];
        else              c_last <= c_len - 4'd1;
    end
    wire acc_end = tick & ~dma_run & (cc == c_last);
    wire c_rd    = acc_end & c_access & ~c_we;
    wire c_wr    = acc_end & c_access &  c_we;

    // The lowest channel still set.
    reg [2:0] next_ch;
    always @(*) begin
        casez (mdmaen)
            8'b???????1: next_ch = 3'd0;
            8'b??????10: next_ch = 3'd1;
            8'b?????100: next_ch = 3'd2;
            8'b????1000: next_ch = 3'd3;
            8'b???10000: next_ch = 3'd4;
            8'b??100000: next_ch = 3'd5;
            8'b?1000000: next_ch = 3'd6;
            default:     next_ch = 3'd7;
        endcase
    end

    // The lowest channel set once the current one is cleared.
    wire [7:0] mdmaen_rest = mdmaen & ~(8'd1 << dch);
    reg  [2:0] next_after;
    always @(*) begin
        casez (mdmaen_rest)
            8'b???????1: next_after = 3'd0;
            8'b??????10: next_after = 3'd1;
            8'b?????100: next_after = 3'd2;
            8'b????1000: next_after = 3'd3;
            8'b???10000: next_after = 3'd4;
            8'b??100000: next_after = 3'd5;
            8'b?1000000: next_after = 3'd6;
            default:     next_after = 3'd7;
        endcase
    end

    // The channel registers. One index reaches them: the processor's
    // when it has the bus, the transfer's when it does not.
    // They are eleven small memories of a byte each, written at one
    // address a clock, and they hold $FF from power-on — not from reset,
    // which leaves them alone [SDW].
    reg [7:0] dmap  [0:7];
    reg [7:0] bbad  [0:7];
    reg [7:0] a1tl  [0:7];
    reg [7:0] a1th  [0:7];
    reg [7:0] a1b   [0:7];
    reg [7:0] dasl  [0:7];
    reg [7:0] dash  [0:7];
    reg [7:0] dasb  [0:7];
    reg [7:0] a2al  [0:7];
    reg [7:0] a2ah  [0:7];
    reg [7:0] ntrl  [0:7];
    reg [7:0] spare [0:7];

    integer i;
    initial begin
        for (i = 0; i < 8; i = i + 1) begin
            dmap[i]  = 8'hFF;
            bbad[i]  = 8'hFF;
            a1tl[i]  = 8'hFF;
            a1th[i]  = 8'hFF;
            a1b[i]   = 8'hFF;
            dasl[i]  = 8'hFF;
            dash[i]  = 8'hFF;
            dasb[i]  = 8'hFF;
            a2al[i]  = 8'hFF;
            a2ah[i]  = 8'hFF;
            ntrl[i]  = 8'hFF;
            spare[i] = 8'hFF;
        end
    end

    // -----------------------------------------------------------------
    // HDMA's state. Its steps are eight master clocks each, a table byte
    // or a byte moved: the source is strobed in the seventh and the
    // register it changes is written in the eighth.
    // -----------------------------------------------------------------
    localparam [2:0] H_IDLE = 3'd0;
    localparam [2:0] H_OVER = 3'd1;  // eighteen master clocks, once
    localparam [2:0] H_PICK = 3'd2;  // the next channel, or the end
    localparam [2:0] H_INIT = 3'd3;  // line 0: NTRL from the table's start
    localparam [2:0] H_XFER = 3'd4;  // a byte of the unit
    localparam [2:0] H_LINE = 3'd5;  // NTRL counts, or is read again
    localparam [2:0] H_IND0 = 3'd6;  // the indirect address, low
    localparam [2:0] H_IND1 = 3'd7;  // ... and high

    reg [2:0] hst;
    reg [4:0] hcnt;      // master clocks of the eighteen
    reg [2:0] hslot;     // master clock within a step
    reg [2:0] hch;       // the channel
    reg [1:0] hbyte;     // the byte of the unit
    reg [7:0] h_left;    // channels still to serve this time
    reg [7:0] h_do;      // "do transfer"
    reg [7:0] h_term;    // finished for the frame
    reg [7:0] hdmaen;
    reg       h_req;     // asked for; waiting for the bus cycle to end
    reg       h_kind;    // 0: line 0's set-up. 1: a line's transfers

    assign hrun = (hst != H_IDLE);
    wire h_step = (hst == H_INIT) | (hst == H_XFER) | (hst == H_LINE) |
                  (hst == H_IND0) | (hst == H_IND1);
    wire h_s6   = h_step & htick & (hslot == 3'd6);
    wire h_s7   = h_step & htick & (hslot == 3'd7);

    wire [2:0]  ch      = hrun ? hch : dma_run ? dch : c_lo[6:4];
    wire [7:0]  ch_dmap = dmap[ch];
    wire [7:0]  ch_bbad = bbad[ch];
    wire [15:0] ch_a1t  = {a1th[ch], a1tl[ch]};
    wire [7:0]  ch_a1b  = a1b[ch];
    wire [15:0] ch_das  = {dash[ch], dasl[ch]};

    // The B address is used only while a DMA engine owns the bus.
    // Give these two register reads their own channel selector so
    // the processor address need not feed the B adder or WRAM decode.
    wire [2:0] b_ch = hrun ? hch : dch;
    wire [7:0] b_mode = dmap[b_ch];
    wire [7:0] b_base = bbad[b_ch];
    wire [1:0] bstep = hrun ? hbyte : dstep;
    reg  [1:0] b_off;
    always @(*) begin
        case (b_mode[2:0])
            3'd0:       b_off = 2'd0;
            3'd1:       b_off = {1'b0, bstep[0]};
            3'd2, 3'd6: b_off = 2'd0;
            3'd3, 3'd7: b_off = {1'b0, bstep[1]};
            3'd4:       b_off = bstep;
            default:    b_off = {1'b0, bstep[0]};
        endcase
    end
    // The last byte of an HDMA unit: one, two or four to a line.
    reg [1:0] h_last;
    always @(*) begin
        case (ch_dmap[2:0])
            3'd0:             h_last = 2'd0;
            3'd1, 3'd2, 3'd6: h_last = 2'd1;
            default:          h_last = 2'd3;
        endcase
    end
    wire [7:0]  d_b_addr = b_base + {6'd0, b_off};
    wire [23:0] d_a_addr = {ch_a1b, ch_a1t};
    wire        d_to_a   = ch_dmap[7];
    // What a transfer cannot reach on the A side.
    wire        d_a_own  = ~ch_a1b[6] & ((ch_a1t[15:8] == 8'h21) |
                                         (ch_a1t[15:10] == 6'b0100_00));

    // HDMA's addresses and what it does to the channel's registers.
    wire [15:0] ch_a2a   = {a2ah[ch], a2al[ch]};
    wire [7:0]  ch_ntrl  = ntrl[ch];
    wire        h_ind    = ch_dmap[6];
    wire [7:0]  ntrl_dec = ch_ntrl - 8'd1;
    // Test the old count in parallel with the decrement. HDMA ignores
    // the repeat bit, so both 01 and 81 fetch the next line descriptor.
    wire        h_reload = (ch_ntrl[6:0] == 7'd1);
    wire        h_x_ind  = (hst == H_XFER) & h_ind;
    wire [23:0] h_a_addr = h_x_ind ? {dasb[ch], ch_das}
                         : {ch_a1b, (hst == H_INIT) ? ch_a1t : ch_a2a};
    wire        h_a_own  = ~h_a_addr[22] & ((h_a_addr[15:8] == 8'h21) |
                                           (h_a_addr[15:10] == 6'b0100_00));
    wire        h_xfer   = (hst == H_XFER);
    // A step that reads the table.
    wire        h_table  = (hst == H_INIT) | (hst == H_IND0) | (hst == H_IND1) |
                           ((hst == H_LINE) & h_reload);
    wire        h_to_a   = h_xfer & d_to_a;
    wire [15:0] a2a_inc  = ch_a2a + 16'd1;
    wire [15:0] das_inc  = ch_das + 16'd1;
    wire        h_a2a_we = h_s7 & (h_table | (h_xfer & ~h_ind));
    wire [15:0] h_a2a_d  = (hst == H_INIT) ? ch_a1t + 16'd1 : a2a_inc;
    wire        h_dasl_we = h_s7 & ((hst == H_IND0) | h_x_ind);
    wire        h_dash_we = h_s7 & ((hst == H_IND1) | h_x_ind);
    wire        h_ntrl_we = h_s7 & ((hst == H_INIT) | (hst == H_LINE));
    wire        h_load    = (hst == H_INIT) | h_reload;

    wire d_byte   = (dst == D_BYTE);
    wire d_src    = d_byte & tick & (slot == 3'd6);
    wire d_dst    = d_byte & tick & (slot == 3'd7);
    wire [15:0] das_next = ch_das - 16'd1;
    wire        d_last   = (ch_das == 16'd1);

    // -----------------------------------------------------------------
    // The buses
    // -----------------------------------------------------------------
    wire c_b_sel = c_access & c_sys & (c_lo[15:8] == 8'h21);

    wire stopped = hrun | dma_run;
    assign a_addr  = hrun ? h_a_addr : dma_run ? d_a_addr : c_addr;
    assign a_dout  = stopped ? dma_data : c_dout;
    assign a_valid = hrun ? ((h_table | h_xfer) & ~h_a_own)
                   : dma_run ? (d_byte & ~d_a_own) : c_access;
    assign a_rd    = hrun ? (h_s6 & (h_table | (h_xfer & ~h_to_a)) & ~h_a_own)
                   : dma_run ? (d_src & ~d_to_a & ~d_a_own) : c_rd;
    assign a_wr    = hrun ? (h_s7 & h_to_a & ~h_a_own)
                   : dma_run ? (d_dst &  d_to_a & ~d_a_own) : c_wr;

    assign b_addr  = stopped ? d_b_addr : c_lo[7:0];
    assign b_dout  = stopped ? dma_data : c_dout;
    assign b_valid = hrun ? h_xfer : dma_run ? d_byte : c_b_sel;
    assign b_rd    = hrun ? (h_s6 & h_to_a)
                   : dma_run ? (d_src &  d_to_a) : (c_rd & c_b_sel);
    assign b_wr    = hrun ? (h_s7 & h_xfer & ~h_to_a)
                   : dma_run ? (d_dst & ~d_to_a) : (c_wr & c_b_sel);

    // -----------------------------------------------------------------
    // Register decode, for the processor only
    // -----------------------------------------------------------------
    wire reg_joy = c_access & c_sys & (c_lo[15:1] == 15'h200B);   // $4016/7
    wire reg_cpu = c_access & c_sys & (c_lo[15:5] == 11'h210);    // $4200-1F
    wire reg_dma = c_access & c_sys & (c_lo[15:7] == 9'h086);     // $4300-7F
    wire [4:0] rn = c_lo[4:0];

    wire wr_cpu = c_wr & reg_cpu;
    wire rd_cpu = c_rd & reg_cpu;

    // -----------------------------------------------------------------
    // Interrupt and timer state
    // -----------------------------------------------------------------
    reg        nmi_en, joy_en;
    reg [1:0]  hv_mode;
    reg [8:0]  htime, vtime;
    reg [7:0]  wrio;
    reg        rdnmi, timeup;
    reg        vblank_q;
    reg        nmi_due;        // the flag goes up at the next master clock
    reg        nmi_line_q, nmi_edge;
    reg [3:0]  irq_dly;        // master clocks until the timer flag
    reg        irq_armed;

    wire nmi_line = rdnmi & nmi_en;

    wire h_match = (lx_now[1:0] == 2'd0) &
                   (lx_now[10:2] == (hv_mode == 2'd2 ? 9'd0 : htime)) &
                   (lx_now[10:2] <= 9'd339);
    wire v_match = (v == vtime);
    wire hv_hit  = h_match & (hv_mode != 2'd0) & (v_match | (hv_mode == 2'd1));
    wire h_zero  = (hv_mode == 2'd2) | (htime == 9'd0);

    // -----------------------------------------------------------------
    // Multiply and divide
    // -----------------------------------------------------------------
    reg [7:0]  wrmpya;
    reg [15:0] wrdiv;
    reg [15:0] rddiv, rdmpy;
    reg [22:0] shifter;
    reg [7:0]  mul_a;
    reg [4:0]  math_n;         // steps left
    reg        math_div;

    wire div_fits = ({7'd0, rdmpy} >= shifter);

    // -----------------------------------------------------------------
    // The controllers
    // -----------------------------------------------------------------
    reg        out0;
    reg [7:0]  jtick;          // master clocks since reset, modulo 256
    reg        aj_armed, aj_busy, aj_latch, aj_clk_low;
    reg [5:0]  aj_step;        // half periods of 128 master clocks
    reg [15:0] joy1, joy2, joy3, joy4;

    wire rd_4016 = reg_joy & ~c_we & ~c_lo[0];
    wire rd_4017 = reg_joy & ~c_we &  c_lo[0];

    // Low for a cycle that reads the port and high again once the byte
    // has been taken, so the rising edge is what asks for the next bit.
    // Registered: these go to pins.
    // The address is the cycle before's for two clocks after a cycle
    // ends: the clock that ended it and the one after are left out.
    reg joy1_clk_q, joy2_clk_q, ce_qq;
    wire joy_live = ~dma_run & ~ce_q & ~ce_core & ~ce_qq;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            joy1_clk_q <= 1'b1;
            joy2_clk_q <= 1'b1;
            ce_qq      <= 1'b0;
        end else if (ss_load) begin
            {joy1_clk_q, joy2_clk_q, ce_qq} <= ss_i[SS_JCLK +: SS_JCLK_W];
        end else begin
            ce_qq      <= ce_core;
            joy1_clk_q <= ~(aj_clk_low | (rd_4016 & joy_live));
            joy2_clk_q <= ~(aj_clk_low | (rd_4017 & joy_live));
        end
    end
    assign joy_latch = out0 | aj_latch;
    assign joy1_clk  = joy1_clk_q;
    assign joy2_clk  = joy2_clk_q;
    assign io_out    = wrio;

    // -----------------------------------------------------------------
    // What the processor reads
    // -----------------------------------------------------------------
    reg [7:0] reg_rdata;
    reg       reg_hit;
    always @(*) begin
        reg_rdata = mdr;
        reg_hit   = 1'b0;
        if (reg_joy) begin
            reg_hit   = 1'b1;
            reg_rdata = c_lo[0] ? {mdr[7:5], 3'b111, joy2_d}
                                : {mdr[7:2], joy1_d};
        end else if (reg_cpu) begin
            reg_hit = 1'b1;
            case (rn)
                5'h10: reg_rdata = {rdnmi, mdr[6:4], VERSION};
                5'h11: reg_rdata = {timeup, mdr[6:0]};
                5'h12: reg_rdata = {vblank, hblank, mdr[5:1], aj_busy};
                5'h13: reg_rdata = io_in;
                5'h14: reg_rdata = rddiv[7:0];
                5'h15: reg_rdata = rddiv[15:8];
                5'h16: reg_rdata = rdmpy[7:0];
                5'h17: reg_rdata = rdmpy[15:8];
                5'h18: reg_rdata = joy1[7:0];
                5'h19: reg_rdata = joy1[15:8];
                5'h1A: reg_rdata = joy2[7:0];
                5'h1B: reg_rdata = joy2[15:8];
                5'h1C: reg_rdata = joy3[7:0];
                5'h1D: reg_rdata = joy3[15:8];
                5'h1E: reg_rdata = joy4[7:0];
                5'h1F: reg_rdata = joy4[15:8];
                default: reg_rdata = mdr;
            endcase
        end else if (reg_dma) begin
            reg_hit = 1'b1;
            case (c_lo[3:0])
                4'h0: reg_rdata = ch_dmap;
                4'h1: reg_rdata = ch_bbad;
                4'h2: reg_rdata = ch_a1t[7:0];
                4'h3: reg_rdata = ch_a1t[15:8];
                4'h4: reg_rdata = ch_a1b;
                4'h5: reg_rdata = ch_das[7:0];
                4'h6: reg_rdata = ch_das[15:8];
                4'h7: reg_rdata = dasb[ch];
                4'h8: reg_rdata = a2al[ch];
                4'h9: reg_rdata = a2ah[ch];
                4'hA: reg_rdata = ntrl[ch];
                4'hB, 4'hF: reg_rdata = spare[ch];
                default: reg_rdata = mdr;
            endcase
        end
    end

    wire [7:0] c_din = reg_hit ? reg_rdata : c_b_sel ? b_din : a_din;
    // What a transfer's source puts on the bus.
    wire [7:0] d_din = d_to_a ? b_din : d_a_own ? 8'hFF : a_din;
    wire [7:0] h_din = h_to_a ? b_din : h_a_own ? 8'hFF : a_din;

    // -----------------------------------------------------------------
    // The channel registers: the processor writes one, a transfer steps
    // the address and the count of its own channel
    // -----------------------------------------------------------------
    wire        wr_dma = c_wr & reg_dma;
    wire [3:0]  dn     = c_lo[3:0];
    reg  [15:0] a1t_next;
    always @(*) begin
        case (ch_dmap[4:3])
            2'd0:    a1t_next = ch_a1t + 16'd1;
            2'd2:    a1t_next = ch_a1t - 16'd1;
            default: a1t_next = ch_a1t;
        endcase
    end

    // The save port borrows the file's one write port while the chip is
    // paused (`ss_ch_load`): each file's write address, enable and data
    // are muxed between the functional path and the save path, exactly as
    // `ppu2c02`'s OAM port does. At SS_ENABLE = 0, `ss_ch_load` is a
    // compile-time zero, so every mux below folds to the functional path
    // and each file keeps its original single write port — it still maps
    // as block RAM or logic. The save read is likewise dead there.
    wire [2:0] ch_wr = ss_ch_load ? ss_ch_addr : ch;

    wire       dmap_we  = ss_ch_load | (wr_dma & (dn == 4'h0));
    wire [7:0] dmap_d   = ss_ch_load ? ss_ch_wdata[7:0]   : c_dout;
    wire       bbad_we  = ss_ch_load | (wr_dma & (dn == 4'h1));
    wire [7:0] bbad_d   = ss_ch_load ? ss_ch_wdata[15:8]  : c_dout;
    // One write a memory: the processor and a transfer never write in the
    // same clock, so the transfer's byte is chosen in front.
    wire       a1tl_we  = ss_ch_load | (wr_dma & (dn == 4'h2)) | d_dst;
    wire [7:0] a1tl_d   = ss_ch_load ? ss_ch_wdata[23:16]
                        : d_dst ? a1t_next[7:0] : c_dout;
    wire       a1th_we  = ss_ch_load | (wr_dma & (dn == 4'h3)) | d_dst;
    wire [7:0] a1th_d   = ss_ch_load ? ss_ch_wdata[31:24]
                        : d_dst ? a1t_next[15:8] : c_dout;
    wire       a1b_we   = ss_ch_load | (wr_dma & (dn == 4'h4));
    wire [7:0] a1b_d    = ss_ch_load ? ss_ch_wdata[39:32] : c_dout;
    wire       dasl_we  = ss_ch_load | (wr_dma & (dn == 4'h5)) | d_dst | h_dasl_we;
    wire [7:0] dasl_d   = ss_ch_load ? ss_ch_wdata[47:40]
                        : h_dasl_we ? (h_xfer ? das_inc[7:0] : dma_data)
                        : d_dst ? das_next[7:0] : c_dout;
    wire       dash_we  = ss_ch_load | (wr_dma & (dn == 4'h6)) | d_dst | h_dash_we;
    wire [7:0] dash_d   = ss_ch_load ? ss_ch_wdata[55:48]
                        : h_dash_we ? (h_xfer ? das_inc[15:8] : dma_data)
                        : d_dst ? das_next[15:8] : c_dout;
    wire       dasb_we  = ss_ch_load | (wr_dma & (dn == 4'h7));
    wire [7:0] dasb_d   = ss_ch_load ? ss_ch_wdata[63:56] : c_dout;
    wire       a2al_we  = ss_ch_load | (wr_dma & (dn == 4'h8)) | h_a2a_we;
    wire [7:0] a2al_d   = ss_ch_load ? ss_ch_wdata[71:64]
                        : h_a2a_we ? h_a2a_d[7:0] : c_dout;
    wire       a2ah_we  = ss_ch_load | (wr_dma & (dn == 4'h9)) | h_a2a_we;
    wire [7:0] a2ah_d   = ss_ch_load ? ss_ch_wdata[79:72]
                        : h_a2a_we ? h_a2a_d[15:8] : c_dout;
    wire       ntrl_we  = ss_ch_load | (wr_dma & (dn == 4'hA)) | h_ntrl_we;
    wire [7:0] ntrl_d   = ss_ch_load ? ss_ch_wdata[87:80]
                        : h_ntrl_we ? (h_load ? dma_data : ntrl_dec) : c_dout;
    wire       spare_we = ss_ch_load | (wr_dma & ((dn == 4'hB) | (dn == 4'hF)));
    wire [7:0] spare_d  = ss_ch_load ? ss_ch_wdata[95:88] : c_dout;

    always @(posedge clk) begin
        if (dmap_we)  dmap[ch_wr]  <= dmap_d;
        if (bbad_we)  bbad[ch_wr]  <= bbad_d;
        if (a1tl_we)  a1tl[ch_wr]  <= a1tl_d;
        if (a1th_we)  a1th[ch_wr]  <= a1th_d;
        if (a1b_we)   a1b[ch_wr]   <= a1b_d;
        if (dasl_we)  dasl[ch_wr]  <= dasl_d;
        if (dash_we)  dash[ch_wr]  <= dash_d;
        if (dasb_we)  dasb[ch_wr]  <= dasb_d;
        if (a2al_we)  a2al[ch_wr]  <= a2al_d;
        if (a2ah_we)  a2ah[ch_wr]  <= a2ah_d;
        if (ntrl_we)  ntrl[ch_wr]  <= ntrl_d;
        if (spare_we) spare[ch_wr] <= spare_d;
    end

    // The save read: the twelve bytes of channel `ss_ch_addr`, dmap in
    // the low byte through spare in the high. Asynchronous, like the
    // file's functional reads, and in a branch guarded by SS_ENABLE so it
    // and its extra read index vanish entirely at the default.
    generate
        if (SS_ENABLE != 0) begin : g_ss_ch_read
            assign ss_ch_rdata =
                {spare[ss_ch_addr], ntrl[ss_ch_addr], a2ah[ss_ch_addr], a2al[ss_ch_addr],
                 dasb[ss_ch_addr], dash[ss_ch_addr], dasl[ss_ch_addr], a1b[ss_ch_addr],
                 a1th[ss_ch_addr], a1tl[ss_ch_addr], bbad[ss_ch_addr], dmap[ss_ch_addr]};
        end else begin : g_no_ss_ch_read
            assign ss_ch_rdata = 96'd0;
        end
    endgenerate

    // -----------------------------------------------------------------
    // Everything else
    // -----------------------------------------------------------------
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            din_q      <= 8'h00;
            ce_q       <= 1'b0;
            ce_core    <= 1'b0;
            nmi_core   <= 1'b0;
            irq_core   <= 1'b0;
            memsel     <= 1'b0;
            dst        <= D_IDLE;
            cc         <= 4'd0;
            g8         <= 3'd0;
            slot       <= 3'd0;
            pc_cnt     <= 4'd0;
            mdmaen     <= 8'h00;
            dma_go     <= 1'b0;
            dch        <= 3'd0;
            dstep      <= 2'd0;
            dma_data   <= 8'h00;
            mdr        <= 8'h00;
            nmi_en     <= 1'b0;
            joy_en     <= 1'b0;
            hv_mode    <= 2'd0;
            htime      <= 9'h1FF;
            vtime      <= 9'h1FF;
            wrio       <= 8'hFF;
            rdnmi      <= 1'b0;
            timeup     <= 1'b0;
            vblank_q   <= 1'b0;
            nmi_due    <= 1'b0;
            nmi_line_q <= 1'b0;
            nmi_edge   <= 1'b0;
            irq_dly    <= 4'd0;
            irq_armed  <= 1'b0;
            wrmpya     <= 8'hFF;
            wrdiv      <= 16'hFFFF;
            rddiv      <= 16'h0000;
            rdmpy      <= 16'h0000;
            shifter    <= 23'd0;
            mul_a      <= 8'h00;
            math_n     <= 5'd0;
            math_div   <= 1'b0;
            out0       <= 1'b0;
            jtick      <= 8'd2;
            aj_armed   <= 1'b0;
            aj_busy    <= 1'b0;
            aj_latch   <= 1'b0;
            aj_clk_low <= 1'b0;
            aj_step    <= 6'd0;
            joy1       <= 16'h0000;
            joy2       <= 16'h0000;
            joy3       <= 16'h0000;
            joy4       <= 16'h0000;
        end else if (ss_load) begin
            {din_q, ce_q, ce_core, nmi_core, irq_core, memsel,
             dst, cc, g8, slot, pc_cnt, mdmaen, dma_go, dch, dstep, dma_data, mdr,
             nmi_en, joy_en, hv_mode, htime, vtime, wrio, rdnmi, timeup, vblank_q,
             nmi_due, nmi_line_q, nmi_edge, irq_dly, irq_armed,
             wrmpya, wrdiv, rddiv, rdmpy, shifter, mul_a, math_n, math_div,
             out0, jtick, aj_armed, aj_busy, aj_latch, aj_clk_low, aj_step,
             joy1, joy2, joy3, joy4} <= ss_i[SS_MAIN +: SS_MAIN_W];
        end else begin
            // ---------------------------------------------------------
            // The processor's cycle
            // ---------------------------------------------------------
            ce_q <= acc_end;
            // The core takes the byte a clock after it was put in
            // `din_q`, and not in the next clock: every path into a
            // register of the core then has two clocks, which is what
            // lets a board give the core a multicycle exception of two
            // (README.md). The core's own registers change only here,
            // twenty-four clocks apart at the least.
            ce_core <= ce_q;
            if (acc_end) begin
                din_q <= c_din;
                cc    <= 4'd0;
                if (c_rd)      mdr <= c_din;
                else if (c_wr) mdr <= c_dout;
            end else if (tick & ~dma_run) begin
                cc <= cc + 4'd1;
            end

            // The lines the core sees are the ones that stood when the
            // cycle before ended; an NMI edge is one cycle wide.
            nmi_line_q <= nmi_line;
            if (nmi_line & ~nmi_line_q) nmi_edge <= 1'b1;
            if (ce_core) begin
                irq_core <= timeup | irq_ext;
                nmi_core <= nmi_edge;
                if (nmi_edge & ~(nmi_line & ~nmi_line_q)) nmi_edge <= 1'b0;
            end

            // ---------------------------------------------------------
            // Registers the processor writes
            // ---------------------------------------------------------
            if (c_wr & reg_joy & ~c_lo[0]) out0 <= c_dout[0];
            if (wr_cpu) begin
                case (rn)
                    5'h00: begin
                        nmi_en   <= c_dout[7];
                        hv_mode  <= c_dout[5:4];
                        joy_en   <= c_dout[0];
                    end
                    5'h01: wrio        <= c_dout;
                    5'h02: wrmpya      <= c_dout;
                    5'h04: wrdiv[7:0]  <= c_dout;
                    5'h05: wrdiv[15:8] <= c_dout;
                    5'h07: htime[7:0]  <= c_dout;
                    5'h08: htime[8]    <= c_dout[0];
                    5'h09: vtime[7:0]  <= c_dout;
                    5'h0A: vtime[8]    <= c_dout[0];
                    5'h0D: memsel      <= c_dout[0] & (FASTROM != 0);
                    default: ;
                endcase
            end

            // ---------------------------------------------------------
            // Multiply and divide: a step at the end of each cycle
            // ---------------------------------------------------------
            if (wr_cpu & (rn == 5'h03)) begin
                rdmpy    <= 16'h0000;
                rddiv    <= {8'h00, c_dout};
                shifter  <= {15'd0, c_dout};
                mul_a    <= wrmpya;
                math_n   <= 5'd8;
                math_div <= 1'b0;
            end else if (wr_cpu & (rn == 5'h06)) begin
                rdmpy    <= wrdiv;
                rddiv    <= 16'h0000;
                shifter  <= {c_dout, 15'd0};
                math_n   <= 5'd16;
                math_div <= 1'b1;
            end else if (acc_end & (math_n != 5'd0)) begin
                math_n <= math_n - 5'd1;
                if (math_div) begin
                    shifter <= {1'b0, shifter[22:1]};
                    rddiv   <= {rddiv[14:0], div_fits};
                    if (div_fits) rdmpy <= rdmpy - shifter[15:0];
                end else begin
                    shifter <= {shifter[21:0], 1'b0};
                    mul_a   <= {1'b0, mul_a[7:1]};
                    if (mul_a[0]) rdmpy <= rdmpy + shifter[15:0];
                end
            end

            // ---------------------------------------------------------
            // DMA
            // ---------------------------------------------------------
            if (mclk_en) g8 <= g8 + 3'd1;

            if (wr_cpu & (rn == 5'h0B)) begin
                mdmaen <= c_dout;
                dma_go <= (c_dout != 8'h00);
            end

            case (dst)
                D_IDLE: begin
                    // The cycle after the write has just ended.
                    if (acc_end & dma_go) begin
                        dma_go <= 1'b0;
                        dst    <= D_ALIGN;
                        pc_cnt <= 4'd0;
                    end
                end
                D_ALIGN: if (tick & (g8 == 3'd7)) begin
                    dst  <= D_INIT;
                    slot <= 3'd0;
                end
                D_INIT: if (tick) begin
                    slot <= slot + 3'd1;
                    if (slot == 3'd7) begin
                        dst <= D_CHAN;
                        dch <= next_ch;
                    end
                end
                D_CHAN: if (tick) begin
                    slot <= slot + 3'd1;
                    if (slot == 3'd7) begin
                        dst   <= D_BYTE;
                        dstep <= 2'd0;
                    end
                end
                D_BYTE: if (tick) begin
                    slot <= slot + 3'd1;
                    if (d_src) begin
                        dma_data <= d_din;
                        mdr      <= d_din;
                    end
                    if (d_dst) begin
                        dstep <= dstep + 2'd1;
                        if (d_last) begin
                            mdmaen[dch] <= 1'b0;
                            dch         <= next_after;
                            // Is another channel waiting behind this one?
                            if (mdmaen_rest != 8'h00) dst <= D_CHAN;
                            else                      dst <= D_SYNC;
                        end
                    end
                end
                D_SYNC: if (tick & (pc_cnt == c_len - 4'd1)) begin
                    dst <= D_IDLE;
                    cc  <= 4'd0;
                end
                default: dst <= D_IDLE;
            endcase
            if (dma_run & tick)
                pc_cnt <= (pc_cnt == c_len - 4'd1) ? 4'd0 : pc_cnt + 4'd1;

            // What an HDMA step reads, for the step's last clock.
            if (h_s6) begin
                dma_data <= h_din;
                mdr      <= h_din;
            end

            // ---------------------------------------------------------
            // The vertical-blank flag and the NMI
            // ---------------------------------------------------------
            if (rd_cpu & (rn == 5'h10)) rdnmi <= 1'b0;
            if (mclk_en) begin
                vblank_q <= vblank;
                nmi_due  <= vblank & ~vblank_q;
                // Going up wins over a read in the same clock.
                if (nmi_due) rdnmi <= 1'b1;
                if (~vblank) rdnmi <= 1'b0;
            end

            // ---------------------------------------------------------
            // The H/V timer
            // ---------------------------------------------------------
            if (rd_cpu & (rn == 5'h11)) timeup <= 1'b0;
            if (wr_cpu & (rn == 5'h00) & (c_dout[5:4] == 2'd0)) timeup <= 1'b0;
            if (mclk_en) begin
                if (hv_hit) begin
                    // The flag is set at the end of the master clock in
                    // which this reaches one, and is seen in the next:
                    // 14 after the match, or 10.
                    irq_armed <= 1'b1;
                    irq_dly   <= h_zero ? 4'd9 : 4'd13;
                end else if (irq_armed) begin
                    irq_dly <= irq_dly - 4'd1;
                    if (irq_dly == 4'd1) begin
                        irq_armed <= 1'b0;
                        if (hv_mode != 2'd0) timeup <= 1'b1;
                    end
                end
            end

            // ---------------------------------------------------------
            // Auto-joypad read
            // ---------------------------------------------------------
            if (mclk_en) begin
                jtick <= jtick + 8'd1;
                if (vblank & ~vblank_q) aj_armed <= 1'b1;
                if (~vblank)            aj_armed <= 1'b0;

                if (aj_armed & (jtick == 8'd0) & (lx_now >= 11'd130)) begin
                    aj_armed <= 1'b0;
                    if (joy_en) begin
                        aj_busy  <= 1'b1;
                        aj_latch <= 1'b1;
                        aj_step  <= 6'd0;
                    end
                end else if (aj_busy & (jtick[6:0] == 7'd0)) begin
                    aj_step <= aj_step + 6'd1;
                    if (aj_step == 6'd0) begin
                        aj_latch <= 1'b0;
                    end else if (aj_step[0]) begin
                        // An odd half period: the clock goes low.
                        aj_clk_low <= 1'b1;
                    end else begin
                        // An even one: take the bit and let the clock rise.
                        aj_clk_low <= 1'b0;
                        joy1 <= {joy1[14:0], joy1_d[0]};
                        joy3 <= {joy3[14:0], joy1_d[1]};
                        joy2 <= {joy2[14:0], joy2_d[0]};
                        joy4 <= {joy4[14:0], joy2_d[1]};
                        if (aj_step == 6'd32) aj_busy <= 1'b0;
                    end
                end
            end
        end
    end

    // -----------------------------------------------------------------
    // HDMA
    // -----------------------------------------------------------------
    // Where the bus can be taken: the last master clock of a bus cycle,
    // of a DMA's step, or any of a DMA's waits.
    wire h_bound = tick & (dma_run ? ((dst == D_ALIGN) | (dst == D_SYNC) |
                                      (slot == 3'd7))
                                   : (cc == c_last));
    wire [7:0] h_live = hdmaen & ~h_term;
    // Another channel waits behind the one being served.
    wire       h_more = ((h_left & ~(8'd1 << hch)) != 8'h00);
    reg  [2:0] h_low;
    always @(*) begin
        casez (h_left)
            8'b???????1: h_low = 3'd0;
            8'b??????10: h_low = 3'd1;
            8'b?????100: h_low = 3'd2;
            8'b????1000: h_low = 3'd3;
            8'b???10000: h_low = 3'd4;
            8'b??100000: h_low = 3'd5;
            8'b?1000000: h_low = 3'd6;
            default:     h_low = 3'd7;
        endcase
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            hst    <= H_IDLE;
            hcnt   <= 5'd0;
            hslot  <= 3'd0;
            hch    <= 3'd0;
            hbyte  <= 2'd0;
            h_left <= 8'h00;
            h_do   <= 8'h00;
            h_term <= 8'h00;
            hdmaen <= 8'h00;
            h_req  <= 1'b0;
            h_kind <= 1'b0;
        end else if (ss_load) begin
            {hst, hcnt, hslot, hch, hbyte, h_left, h_do, h_term, hdmaen,
             h_req, h_kind} <= ss_i[SS_HDMA +: SS_HDMA_W];
        end else begin
            if (wr_cpu & (rn == 5'h0C)) hdmaen <= c_dout;

            // The two moments of a line.
            if (mclk_en) begin
                if ((v == 9'd0) & (lx_now == 11'd24)) begin
                    h_term <= 8'h00;
                    h_do   <= 8'h00;
                    if (hdmaen != 8'h00) begin
                        h_req  <= 1'b1;
                        h_kind <= 1'b0;
                    end
                end else if (~vblank & (lx_now == 11'd1112) & (h_live != 8'h00)) begin
                    h_req  <= 1'b1;
                    h_kind <= 1'b1;
                end
            end

            case (hst)
                H_IDLE: if (h_req & h_bound) begin
                    h_req  <= 1'b0;
                    hst    <= H_OVER;
                    hcnt   <= 5'd0;
                    h_left <= h_kind ? h_live : hdmaen;
                end
                H_OVER: if (htick) begin
                    hcnt <= hcnt + 5'd1;
                    if (hcnt == 5'd17) hst <= H_PICK;
                end
                H_PICK: begin
                    // No master clock is spent choosing: one that falls
                    // in this clock is the step's first.
                    hslot <= htick ? 3'd1 : 3'd0;
                    hbyte <= 2'd0;
                    hch   <= h_low;
                    if (h_left == 8'h00) hst <= H_IDLE;
                    else if (!h_kind)    hst <= H_INIT;
                    else if (h_do[h_low]) hst <= H_XFER;
                    else                  hst <= H_LINE;
                end
                default: if (htick) begin
                    hslot <= hslot + 3'd1;
                    if (hslot == 3'd7) begin
                        case (hst)
                            H_XFER: begin
                                hbyte <= hbyte + 2'd1;
                                if (hbyte == h_last) hst <= H_LINE;
                            end
                            H_INIT, H_LINE: begin
                                if (h_load) begin
                                    // `dma_data` is the NTRL just read.
                                    h_do[hch]   <= 1'b1;
                                    h_term[hch] <= (dma_data == 8'h00);
                                end else begin
                                    h_do[hch]   <= ntrl_dec[7];
                                end
                                if (h_load & h_ind) hst <= H_IND0;
                                else begin
                                    h_left[hch] <= 1'b0;
                                    hst         <= h_more ? H_PICK : H_IDLE;
                                end
                            end
                            H_IND0: hst <= H_IND1;
                            default: begin
                                h_left[hch] <= 1'b0;
                                hst         <= h_more ? H_PICK : H_IDLE;
                            end
                        endcase
                    end
                end
            endcase
        end
    end

    // Save-state capture. Each region's order matches its restore branch
    // above; SS_CORE is driven from the core instance. Combinational
    // `reg`s (c_len, next_ch, next_after, b_off, h_last, reg_rdata,
    // a1t_next, h_low) are not state and are left out.
    assign ss_o[SS_CBUS  +: SS_CBUS_W]  = {c_addr, c_dout, c_we, c_vda, c_vpa};
    assign ss_o[SS_CLAST +: SS_CLAST_W] = c_last;
    assign ss_o[SS_LINE  +: SS_LINE_W]  = {h_q, lx, refresh};
    assign ss_o[SS_JCLK  +: SS_JCLK_W]  = {joy1_clk_q, joy2_clk_q, ce_qq};
    assign ss_o[SS_MAIN  +: SS_MAIN_W]  =
        {din_q, ce_q, ce_core, nmi_core, irq_core, memsel,
         dst, cc, g8, slot, pc_cnt, mdmaen, dma_go, dch, dstep, dma_data, mdr,
         nmi_en, joy_en, hv_mode, htime, vtime, wrio, rdnmi, timeup, vblank_q,
         nmi_due, nmi_line_q, nmi_edge, irq_dly, irq_armed,
         wrmpya, wrdiv, rddiv, rdmpy, shifter, mul_a, math_n, math_div,
         out0, jtick, aj_armed, aj_busy, aj_latch, aj_clk_low, aj_step,
         joy1, joy2, joy3, joy4};
    assign ss_o[SS_HDMA  +: SS_HDMA_W]  =
        {hst, hcnt, hslot, hch, hbyte, h_left, h_do, h_term, hdmaen,
         h_req, h_kind};

    assign open_bus    = mdr;
    assign quiet       = hrun ? (htick & (h_step ? (hslot == 3'd0) : (hst == H_PICK)))
                       : tick & (dma_run ? ((slot == 3'd0) & ((dst == D_INIT) |
                                             (dst == D_CHAN) | (dst == D_BYTE)))
                                         : (cc == 4'd0));
    assign dbg_cycle   = acc_end;
    assign dbg_sync    = acc_end & c_vda & c_vpa;
    assign dbg_dma     = dma_run;
    assign dbg_hdma    = hrun;
    assign dbg_refresh = refresh;
    assign dbg_waiting = c_waiting;
    assign dbg_stopped = c_stopped;
endmodule
