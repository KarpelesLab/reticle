// nes_console — an NES-compatible console: processor, picture unit,
// memory map and cartridge.
//
// This is the machine, without anything to do with a monitor. It takes
// a clock and a dot enable and it produces a picture on `vid_*`, one
// pixel per enabled clock. `nes_top` is what puts a frame buffer and a
// DVI transmitter behind that port; `tb/nes_tb.v` is what runs it on
// its own.
//
// The two library blocks it is built from are `mos6502` and `ppu2c02`.
// Everything else on this page is the console board: 2 KiB of work RAM,
// the decode that mirrors it and the eight picture registers across the
// whole address space, the sprite DMA engine at $4014, the nametable
// memory with its mirroring, and an NROM cartridge.
//
// **The processor is `mos6502` with `DECIMAL_MODE = 0`.** That is not
// an optimisation, it is the part: the 2A03 in an NES is a 6502 with
// decimal mode disabled in silicon — D is still a flag, SED and CLD and
// PHP still see it, and ADC and SBC ignore it. So the parameter that
// exists in the library block to save two adders happens to be exactly
// the difference between a 6502 and the processor in this console, and
// setting it to zero is what makes the core correct here rather than
// merely smaller.
//
// Clocking. On a real console one master oscillator is divided by four
// for the picture unit and by twelve for the processor, so the picture
// unit runs three times as fast. Here `en` is one dot and the processor
// gets every third one:
//
//     en      . . . . . . . . . . . .   one dot each
//     cpu_ph  0 1 2 0 1 2 0 1 2 0 1 2
//     ready         ^       ^       ^   one processor cycle each
//
// `mos6502` performs exactly one bus access per bus cycle and holds it
// until it sees `ready` high at a rising edge, so holding `ready` low
// for two dots out of three is all it takes to run it at a third of the
// dot rate — and holding it low for a few hundred cycles is all it
// takes to stop it for a sprite DMA. Memory is read on an `en` edge,
// which is what lets it become block RAM, and the address has been
// stable since the previous processor cycle, so the byte is there by
// the time `ready` goes high.
//
// The map. One bus, as on any 6502:
//
//   $0000-$07FF  RAM, 2 KiB. Zero page, the stack in page one, and the
//                rest. Mirrored three more times up to $1FFF, because
//                the console decodes eleven address bits and not
//                thirteen — a program really can find its stack at
//                $1100, and some do.
//   $2000-$2007  the picture unit's eight registers, mirrored every
//                eight bytes up to $3FFF for the same reason.
//   $4014        sprite DMA: writing $XX copies $XX00-$XXFF into OAM
//                and stops the processor for 513 cycles.
//   $4000-$4017  otherwise the sound and controller registers, which
//                this console does not have: writes are dropped and
//                reads give zero.
//   $8000-$FFFF  the cartridge's program ROM. This is an NROM board
//                with 16 KiB, so $8000 and $C000 are the same memory
//                and the vectors at $FFFA-$FFFF are the top of it.
//
// The cartridge also carries 8 KiB of pattern memory on the picture
// unit's own bus, and wires the two nametables either side by side or
// one above the other. MIRROR picks which: vertical mirroring puts them
// side by side, which is what a program scrolling sideways wants.
module nes_console #(
    // The program, as a hex image of the 16 KiB program ROM.
    parameter PRG_FILE  = "sw/demo.hex",
    // The pattern memory: 8 KiB, two tables of 256 tiles.
    parameter CHR_FILE  = "sw/chr.hex",
    parameter PRG_BYTES = 16384,
    // 1 is vertical mirroring (nametables side by side), 0 horizontal.
    parameter MIRROR    = 1,
    // Build the whole-console save-state port (below). At the default 0 it
    // is compiled out: the cores' `ss_we` is held low, the picture unit's
    // OAM save port is off, and the work and nametable RAMs keep their
    // plain single write port, so the console is byte-for-byte the one
    // without it and `ram`/`nt`/`oam` all stay block RAM. `nes_top` and
    // `nes_basys3` take the default; `tests/nes_savestate.rs` sets it to 1.
    parameter SS_ENABLE = 0
) (
    input  wire        clk,
    input  wire        rst_n,
    // One dot of the picture unit; the processor gets every third.
    input  wire        en,

    // Two standard controllers, as the eight buttons of each: bit 0 is
    // A, then B, Select, Start, Up, Down, Left and Right, which is the
    // order the pad's shift register hands them over in. High is
    // pressed.
    input  wire [7:0]  pad1,
    input  wire [7:0]  pad2,

    // The picture, one pixel per `en` while `vid_de` is high.
    output wire        vid_de,
    output wire [7:0]  vid_x,
    output wire [7:0]  vid_y,
    output wire [5:0]  vid_color,
    output wire        vid_frame,

    // The sound, unsigned, one sample per processor cycle. Nothing in
    // this example listens to it.
    output wire [15:0] audio,

    // For a testbench.
    output wire [8:0]  dbg_dot,
    output wire [8:0]  dbg_line,
    output wire [15:0] dbg_pc,
    output wire        dbg_retire,
    output wire        dbg_dma,

    // -----------------------------------------------------------------
    // Whole-console save-state
    //
    // A host stops the console with `en` low, reads the machine out, and
    // later writes it back and runs on from exactly there. The port is
    // live only while `en` is low; while `en` is high it does nothing and
    // the console is the running machine's. `nes_top` and `nes_basys3`
    // leave all of it unconnected, which is how a build that does not
    // save keeps the cost of this to nothing.
    //
    // Two halves, because the state has two shapes. The wire vector
    // `ss_o`/`ss_i` carries every console flip-flop that is not in a block
    // RAM: the three cores' own `ss_o` vectors, packed one after another,
    // then this board's glue (the processor-phase counter, the sprite-DMA
    // engine, the sample-DMA step, the open bus, the two controller shift
    // registers and their latches, and the previous picture-bus address).
    // Reading `ss_o` is combinational, so a host samples the whole vector
    // in the paused instant; to restore, it drives `ss_i` with a value
    // previously read and raises `ss_we` for one clock with `en` low —
    // every core and every glue flop loads on that one edge, the load
    // always winning over the frozen functional update.
    //
    // The writable memories cannot ride a wire, so they have a
    // byte-addressed stream modelled on the picture unit's OAM port and
    // the SNES cartridge-SRAM `save_*` port. A block RAM on this device
    // (DP16KD) has only two ports and each is read-only or write-only, so
    // there is no spare port for a private save latch: the stream borrows
    // the one read port and the one write port the running machine uses.
    // Raising `ss_mem_re` for a byte reads it — `ss_mem_rdata` is the byte
    // at `ss_mem_addr` one clock behind the address — and raising
    // `ss_mem_we` writes `ss_mem_wdata`. The address space is
    //
    //     $0000-$07FF  work RAM          (2 KiB)
    //     $0800-$0FFF  nametable RAM     (2 KiB)
    //     $1000-$10FF  picture-unit OAM  (256 bytes, inside ppu2c02)
    //
    // The immutable program and pattern ROMs are reloaded from the image
    // the console was built with, so they are not in either half.
    //
    // The read-data flops of the four block RAMs (`ram_q`, `prg_q`,
    // `nt_q`, `chr_q`) are those block RAMs' own output registers, which
    // cannot be loaded from a wire without pulling the read out of the RAM
    // as a generic combinational read. They are rebuilt instead: a restore
    // ends by raising `ss_prime` for one clock, on which each block RAM
    // re-reads the address its flop last read, refilling the flop. The
    // processor-side flops re-read the live bus address (stable across a
    // processor cycle, so the value they would hold between cycles never
    // reaches an output); the picture-side flops re-read `ppu_addr_q`, the
    // previous picture-bus address, which `ss_o` carries because the
    // picture fetch advances every dot and feeds the video directly.
    // Streaming a RAM out through the shared read port also disturbs these
    // flops, so `ss_prime` is equally how a save leaves the console able
    // to run on. `ss_mem_re` is the one signal that lets the shared read
    // port serve the stream, so a bare `en`-low pause (every dot gap in
    // `nes_top`) leaves the flops alone.
    //
    // Width is `SS_W` = 1487, spelled out here because a port cannot use a
    // body localparam; the `SS_*` offsets below do the slicing.
    output wire [1486:0] ss_o,
    input  wire [1486:0] ss_i,
    input  wire          ss_we,
    input  wire          ss_prime,
    input  wire [12:0]   ss_mem_addr,
    input  wire          ss_mem_re,
    input  wire          ss_mem_we,
    input  wire [7:0]    ss_mem_wdata,
    output wire [7:0]    ss_mem_rdata
);
    localparam PRG_BITS = $clog2(PRG_BYTES);

    // -----------------------------------------------------------------
    // Save-state layout — the width of each core's vector, the glue flops
    // that follow them, and the bit offset of every field inside
    // `ss_o`/`ss_i`. The glue offsets each name one flip-flop (or one
    // small group) and its restore lives in that flop's own always block.
    // -----------------------------------------------------------------
    localparam SS_CPU_W  = 143;  // mos6502.ss_o
    localparam SS_PPU_W  = 919;  // ppu2c02.ss_o (OAM streams separately)
    localparam SS_APU_W  = 352;  // apu2a03.ss_o
    localparam SS_GLUE_W = 73;   // this board's own flip-flops
    localparam SS_W      = SS_CPU_W + SS_PPU_W + SS_APU_W + SS_GLUE_W;

    localparam SS_CPU  = 0;
    localparam SS_PPU  = SS_CPU + SS_CPU_W;
    localparam SS_APU  = SS_PPU + SS_PPU_W;
    localparam SS_GLUE = SS_APU + SS_APU_W;

    // The read-data flops of the block RAMs (`ram_q`/`prg_q`/`nt_q`/
    // `chr_q`/`nt_sel_q`) are not here: they are rebuilt by `ss_prime`.
    // Only `ppu_addr_q`, the address the picture-side flops must re-read,
    // has to be carried.
    localparam SS_CPUPH    = SS_GLUE + 0;   // cpu_ph         [1:0]
    localparam SS_OUTPEND  = SS_GLUE + 2;   // out_pend
    localparam SS_STROBE   = SS_GLUE + 3;   // pad_strobe
    localparam SS_PAD1SR   = SS_GLUE + 4;   // pad1_sr        [7:0]
    localparam SS_PAD2SR   = SS_GLUE + 12;  // pad2_sr        [7:0]
    localparam SS_PAD1RDQ  = SS_GLUE + 20;  // pad1_rd_q
    localparam SS_PAD2RDQ  = SS_GLUE + 21;  // pad2_rd_q
    localparam SS_OAMREQ   = SS_GLUE + 22;  // oam_req
    localparam SS_OAMRUN   = SS_GLUE + 23;  // oam_run
    localparam SS_OAMHAVE  = SS_GLUE + 24;  // oam_have
    localparam SS_OAMPAGE  = SS_GLUE + 25;  // oam_page       [7:0]
    localparam SS_OAMINDEX = SS_GLUE + 33;  // oam_index      [7:0]
    localparam SS_OAMBYTE  = SS_GLUE + 41;  // oam_byte       [7:0]
    localparam SS_DMCSTEP  = SS_GLUE + 49;  // dmc_step       [1:0]
    localparam SS_DB       = SS_GLUE + 51;  // db             [7:0]
    localparam SS_PPUADDRQ = SS_GLUE + 59;  // ppu_addr_q     [13:0]

    // The three cores' own vectors, brought up to the console port, and
    // the picture unit's OAM read-back.
    wire [SS_CPU_W-1:0] cpu_ss_o;
    wire [SS_PPU_W-1:0] ppu_ss_o;
    wire [SS_APU_W-1:0] apu_ss_o;
    wire [7:0]          ppu_ss_oam_rdata;

    wire ss_sel_ram = (ss_mem_addr[12:11] == 2'b00);
    wire ss_sel_nt  = (ss_mem_addr[12:11] == 2'b01);
    wire ss_sel_oam = (ss_mem_addr[12:11] == 2'b10);

    // Every save-state control the board acts on passes through the gate
    // first, so at `SS_ENABLE = 0` each is the constant zero and the paths
    // below fold away to the plain console: the cores see no `ss_we`, the
    // RAMs no stream, the priming read never fires.
    wire ss_we_g     = (SS_ENABLE != 0) & ss_we;
    wire ss_prime_g  = (SS_ENABLE != 0) & ss_prime;
    wire ss_re_g     = (SS_ENABLE != 0) & ss_mem_re;
    wire ss_we_mem_g = (SS_ENABLE != 0) & ss_mem_we;

    // The restore data, forced to a constant at `SS_ENABLE = 0` so the
    // console never reads the `ss_i` input there — otherwise a flop the
    // save vector feeds but the machine does not (`ppu_addr_q`) can keep a
    // restore mux alive, reading an input the plain top leaves undriven.
    wire [1486:0] ss_i_g = (SS_ENABLE != 0) ? ss_i : {1487{1'b0}};

    assign ss_o[SS_CPU +: SS_CPU_W] = cpu_ss_o;
    assign ss_o[SS_PPU +: SS_PPU_W] = ppu_ss_o;
    assign ss_o[SS_APU +: SS_APU_W] = apu_ss_o;

    // -----------------------------------------------------------------
    // The processor's cycle out of three dots
    // -----------------------------------------------------------------
    reg [1:0] cpu_ph;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n)       cpu_ph <= 2'd0;
        else if (ss_we_g) cpu_ph <= ss_i_g[SS_CPUPH +: 2];
        else if (en)      cpu_ph <= (cpu_ph == 2'd2) ? 2'd0 : cpu_ph + 2'd1;
    end
    assign ss_o[SS_CPUPH +: 2] = cpu_ph;

    wire cpu_tick  = en & (cpu_ph == 2'd2);

    // -----------------------------------------------------------------
    // The processor
    // -----------------------------------------------------------------
    wire [15:0] cpu_addr;
    wire [7:0]  cpu_dout;
    wire [7:0]  cpu_din;
    wire        cpu_we;
    wire        ppu_nmi;
    wire        apu_irq;
    wire        cpu_halt;

    mos6502 #(
        // An NES processor is a 6502 with decimal mode disabled. See
        // the note at the top of this file: this is the part, not a
        // saving.
        .DECIMAL_MODE (0),
        // And it is an NMOS 6502, whose undocumented opcodes do what
        // the silicon does with them. Programs use them.
        .UNOFFICIAL   (1)
    ) u_cpu (
        .clk        (clk),
        .rst_n      (rst_n),
        .addr       (cpu_addr),
        .dout       (cpu_dout),
        .din        (cpu_din),
        .we         (cpu_we),
        .ready      (cpu_tick),
        .halt       (cpu_halt),
        .sync       (),
        // The sound unit's two interrupts: the frame counter's and the
        // sample channel's. An NROM cartridge has none of its own.
        .irq        (apu_irq),
        .nmi        (ppu_nmi),
        .dbg_pc     (dbg_pc),
        .dbg_retire (dbg_retire),
        .dbg_trap   (),
        // Save-state, brought out to the console port. The load on `ss_we`
        // wins over `go`/`ready`, so pausing with `en` low is enough.
        .ss_o       (cpu_ss_o),
        .ss_i       (ss_i_g[SS_CPU +: SS_CPU_W]),
        .ss_we      (ss_we_g)
    );

    // -----------------------------------------------------------------
    // DMA: who has the bus this cycle
    //
    // Two units take the bus away from the processor, and both do it
    // the same way: they hold `halt`, the processor stops at its next
    // *read* cycle — a write goes through, so a halt can be put off by
    // up to three cycles — and from then on it repeats that read every
    // cycle it is not given something else to do.
    //
    // Sprite DMA. A write to $4014 copies page $XX into the picture
    // unit's OAM through $2004. It needs one cycle to stop the
    // processor, reads on get cycles and writes on put cycles, so it is
    // 513 cycles when the write to $4014 was on a get cycle and 514
    // when it was on a put cycle and a cycle goes on lining up.
    //
    // Sample DMA. When the sound unit wants a byte it raises `dmc_req`.
    // That costs a cycle to stop the processor, a dummy cycle, and then
    // the read on the next get cycle: three cycles or four.
    //
    // The two overlap. The sample read takes a get cycle that sprite
    // DMA wanted, which then waits for the next one; everything else of
    // the sample DMA happens underneath the sprite DMA's own cycles.
    //
    // **The repeated read is real and has side effects.** In every
    // cycle the processor is stopped and neither unit is using, the bus
    // carries the processor's own read again: a program stopped in the
    // middle of reading $2002, $2007 or a controller has read it two,
    // three or four times.
    // -----------------------------------------------------------------
    wire        apu_put;
    wire        dmc_req;
    wire [15:0] dmc_addr;

    reg        oam_req;      // $4014 was written, the processor not yet stopped
    reg        oam_run;      // it is stopped and the copy is under way
    reg        oam_have;     // a byte has been read and not yet written
    reg [7:0]  oam_page;
    reg [7:0]  oam_index;
    reg [7:0]  oam_byte;
    reg [1:0]  dmc_step;     // 0 to stop the processor, 1 dummy, 2 read

    assign cpu_halt = oam_req | oam_run | dmc_req;
    assign dbg_dma  = oam_req | oam_run;

    // The processor is stopped in this cycle.
    wire stopped = cpu_halt & ~cpu_we;
    wire dmc_get = stopped & dmc_req & (dmc_step == 2'd2) & ~apu_put;
    wire oam_get = stopped & oam_run & ~oam_have & ~apu_put & ~dmc_get;
    wire oam_put = stopped & oam_run & oam_have & apu_put;

    // -----------------------------------------------------------------
    // The bus
    //
    // One address, one direction and one byte a cycle. `db` is what was
    // on the data lines in the cycle before: nothing drives them when
    // the processor reads an address nobody decodes, so that is what it
    // reads back. The part calls it open bus and programs can see it.
    // -----------------------------------------------------------------
    wire [15:0] bus_addr  = dmc_get ? dmc_addr
                          : oam_get ? {oam_page, oam_index}
                          : oam_put ? 16'h2004
                                    : cpu_addr;
    wire        bus_we    = oam_put | (cpu_we & ~stopped);
    wire [7:0]  bus_wdata = oam_put ? oam_byte : cpu_dout;
    wire        bus_write = bus_we & cpu_tick;
    wire        bus_read  = ~bus_we & cpu_tick;

    reg  [7:0]  db;
    reg  [7:0]  bus_q;        // what a read sees, worked out below

    // -----------------------------------------------------------------
    // Memory
    // -----------------------------------------------------------------
    reg [7:0] ram [0:2047];
    reg [7:0] prg [0:PRG_BYTES-1];
    reg [7:0] ram_q;
    reg [7:0] prg_q;

    initial $readmemh(PRG_FILE, prg);

    wire sel_ram = (bus_addr[15:13] == 3'b000);
    wire sel_ppu = (bus_addr[15:13] == 3'b001);
    wire sel_prg = bus_addr[15];

    // One address for the read and the write, as the original had, so the
    // memory stays a single-port block RAM: the stream's address while it
    // writes or reads a byte of work RAM, otherwise the processor's — which
    // the priming read also uses, the value being stable across a cycle.
    // The read fires on `en` (the running machine), on the stream reading a
    // byte out, or on `ss_prime` (a restore rebuilding `ram_q`). `ram_q`
    // stays the block RAM's own output register — never loaded from a wire
    // — so the read never spills out as a generic `$memrd`. The program ROM
    // is immutable and its flop `prg_q` rebuilds the same way. At
    // `SS_ENABLE = 0` every `ss_*_g` is zero and this is the plain console:
    // `ram_a = bus_addr`, `ram_re = en`, `ram_we = en & bus_write & sel_ram`.
    wire        ram_wr  = ss_we_mem_g & ss_sel_ram;   // a restore byte
    wire        ram_srd = ss_re_g & ss_sel_ram;        // a save read byte
    wire [10:0] ram_a   = (ram_wr | ram_srd) ? ss_mem_addr[10:0] : bus_addr[10:0];
    wire        ram_we  = (en & bus_write & sel_ram) | ram_wr;
    wire [7:0]  ram_wd  = ram_wr ? ss_mem_wdata : bus_wdata;
    wire        ram_re  = en | ss_prime_g | ram_srd;

    always @(posedge clk) begin
        if (ram_we) ram[ram_a] <= ram_wd;
        if (ram_re) ram_q <= ram[ram_a];
        if (en | ss_prime_g) prg_q <= prg[bus_addr[PRG_BITS-1:0]];
    end

    // -----------------------------------------------------------------
    // The picture unit
    // -----------------------------------------------------------------
    wire [7:0]  ppu_dout;
    wire [13:0] ppu_addr;
    wire [7:0]  ppu_wdata;
    wire        ppu_we;
    reg  [7:0]  ppu_rdata;

    ppu2c02 #(
        // Build the picture unit's OAM save port only when the console's
        // save-state is built; at the default its OAM stays block RAM.
        .SS_ENABLE (SS_ENABLE)
    ) u_ppu (
        .clk       (clk),
        .rst_n     (rst_n),
        .en        (en),
        .reg_addr  (bus_addr[2:0]),
        .reg_din   (bus_wdata),
        .reg_dout  (ppu_dout),
        .reg_we    (bus_write & sel_ppu),
        .reg_re    (bus_read & sel_ppu),
        .nmi       (ppu_nmi),
        .vram_addr (ppu_addr),
        .vram_dout (ppu_wdata),
        .vram_we   (ppu_we),
        .vram_din  (ppu_rdata),
        .vid_de    (vid_de),
        .vid_x     (vid_x),
        .vid_y     (vid_y),
        .vid_color (vid_color),
        .vid_frame (vid_frame),
        .dbg_dot   (dbg_dot),
        .dbg_line  (dbg_line),
        // Save-state: the register vector on the console port, and the OAM
        // block RAM on the console's byte stream at $1000-$10FF.
        .ss_o       (ppu_ss_o),
        .ss_i       (ss_i_g[SS_PPU +: SS_PPU_W]),
        .ss_we      (ss_we_g),
        .ss_oam_addr  (ss_mem_addr[7:0]),
        .ss_oam_we    (ss_we_mem_g & ss_sel_oam),
        .ss_oam_wdata (ss_mem_wdata),
        .ss_oam_rdata (ppu_ss_oam_rdata)
    );

    // -----------------------------------------------------------------
    // The sound unit, and how the 2A03 decodes its own registers
    //
    // The registers at $4000-$401F are selected by the *processor's*
    // address bits 15-5 and the *bus's* bits 4-0. Those are the same
    // thing until a DMA unit has the bus — and then a sample fetched
    // from $C015 while the stopped processor was reading $4016 reads
    // $4015. That is the part's behaviour and it is kept.
    // -----------------------------------------------------------------
    wire        io_sel   = (cpu_addr[15:5] == 11'b0100_0000_000);
    wire [4:0]  io_reg   = bus_addr[4:0];
    wire        sel_stat = io_sel & (io_reg == 5'h15);
    wire        sel_pad1 = io_sel & (io_reg == 5'h16);
    wire        sel_pad2 = io_sel & (io_reg == 5'h17);
    wire [7:0]  apu_dout;

    apu2a03 u_apu (
        .clk      (clk),
        .rst_n    (rst_n),
        .ce       (cpu_tick),
        .addr     (io_reg),
        .din      (bus_wdata),
        .we       (io_sel & bus_we & ~oam_put),
        .re       (sel_stat & ~bus_we),
        .dout     (apu_dout),
        .irq      (apu_irq),
        .put      (apu_put),
        .dmc_req  (dmc_req),
        .dmc_addr (dmc_addr),
        .dmc_ack  (dmc_get & cpu_tick),
        .dmc_din  (bus_q),
        .pcm      (audio),
        // Save-state, on the console port. The load on `ss_we` wins over
        // `ce`, so pausing with `en` low (which holds `ce` low) is enough.
        .ss_o     (apu_ss_o),
        .ss_i     (ss_i_g[SS_APU +: SS_APU_W]),
        .ss_we    (ss_we_g)
    );

    // -----------------------------------------------------------------
    // The controllers
    //
    // A standard pad is an eight-bit parallel-in shift register. Bit 0
    // of a write to $4016 is its strobe: while it is high the register
    // keeps reloading from the buttons, so a read gives A over and
    // over; once it is low each read of $4016 (or $4017, for the second
    // pad) hands over one button and shifts, with ones coming in behind
    // — which is why a ninth read gives a one.
    //
    // Two details are the console's and not the pad's. The strobe is
    // latched from the write at the end of a get cycle, so one written
    // on a put cycle arrives a cycle late. And the pad's clock is the
    // read enable itself, which stays down across consecutive cycles
    // reading the same port: two reads in a row — a stopped processor
    // repeating itself — shift once, when the run of them ends.
    // -----------------------------------------------------------------
    reg        out_pend;
    reg        pad_strobe;
    reg [7:0]  pad1_sr;
    reg [7:0]  pad2_sr;
    reg        pad1_rd_q;
    reg        pad2_rd_q;

    wire pad1_rd   = sel_pad1 & ~bus_we;
    wire pad2_rd   = sel_pad2 & ~bus_we;
    wire out_write = io_sel & (io_reg == 5'h16) & bus_we & ~oam_put;
    wire out_now   = out_write ? bus_wdata[0] : out_pend;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            out_pend   <= 1'b0;
            pad_strobe <= 1'b0;
            pad1_sr    <= 8'd0;
            pad2_sr    <= 8'd0;
            pad1_rd_q  <= 1'b0;
            pad2_rd_q  <= 1'b0;
        end else if (ss_we_g) begin
            out_pend   <= ss_i_g[SS_OUTPEND];
            pad_strobe <= ss_i_g[SS_STROBE];
            pad1_sr    <= ss_i_g[SS_PAD1SR +: 8];
            pad2_sr    <= ss_i_g[SS_PAD2SR +: 8];
            pad1_rd_q  <= ss_i_g[SS_PAD1RDQ];
            pad2_rd_q  <= ss_i_g[SS_PAD2RDQ];
        end else if (cpu_tick) begin
            out_pend  <= out_now;
            if (!apu_put) pad_strobe <= out_now;
            pad1_rd_q <= pad1_rd;
            pad2_rd_q <= pad2_rd;
            if (pad_strobe) begin
                pad1_sr <= pad1;
                pad2_sr <= pad2;
            end else begin
                if (pad1_rd_q & ~pad1_rd) pad1_sr <= {1'b1, pad1_sr[7:1]};
                if (pad2_rd_q & ~pad2_rd) pad2_sr <= {1'b1, pad2_sr[7:1]};
            end
        end
    end
    assign ss_o[SS_OUTPEND]      = out_pend;
    assign ss_o[SS_STROBE]       = pad_strobe;
    assign ss_o[SS_PAD1SR +: 8]  = pad1_sr;
    assign ss_o[SS_PAD2SR +: 8]  = pad2_sr;
    assign ss_o[SS_PAD1RDQ]      = pad1_rd_q;
    assign ss_o[SS_PAD2RDQ]      = pad2_rd_q;

    // -----------------------------------------------------------------
    // What a read sees
    //
    // First whatever the address decodes to outside the 2A03 — memory,
    // the picture unit, or nothing at all, which is `db` — and then the
    // 2A03's own registers over it. A controller port drives five bits
    // and leaves the top three as they were; the status register is
    // read inside the chip and never reaches the data lines at all, so
    // it is the one read that does not change `db`, and its bit 5 comes
    // from there.
    // -----------------------------------------------------------------
    reg [7:0] under;
    always @* begin
        if (sel_prg)      under = prg_q;
        else if (sel_ram) under = ram_q;
        else if (sel_ppu) under = ppu_dout;
        else              under = db;
    end

    always @* begin
        if (sel_pad1)      bus_q = {under[7:5], 4'b0000, pad1_sr[0]};
        else if (sel_pad2) bus_q = {under[7:5], 4'b0000, pad2_sr[0]};
        else               bus_q = under;
    end

    assign cpu_din = sel_stat ? {apu_dout[7:6], db[5], apu_dout[4:0]} : bus_q;

    // -----------------------------------------------------------------
    // The cartridge's side of the picture bus
    //
    // $0000-$1FFF is the cartridge's pattern memory, read only on an
    // NROM board. $2000-$3EFF is the console's two nametables, which
    // the cartridge wires into four: MIRROR = 1 makes address bit 10
    // the one that chooses, so the two sit side by side and a program
    // can scroll sideways through them; MIRROR = 0 makes it bit 11, so
    // they sit one above the other. Bit 12 is not decoded, which is
    // what makes $3000-$3EFF the mirror of $2000-$2EFF that it is.
    // -----------------------------------------------------------------
    reg [7:0] chr [0:8191];
    reg [7:0] nt  [0:2047];
    reg [7:0] chr_q;
    reg [7:0] nt_q;
    reg       nt_sel_q;

    initial $readmemh(CHR_FILE, chr);

    wire        nt_sel   = ppu_addr[13];
    wire [10:0] nt_index = {MIRROR ? ppu_addr[10] : ppu_addr[11], ppu_addr[9:0]};

    // `ppu_addr_q` is the picture-bus address of the previous dot — the one
    // `nt_q`/`chr_q`/`nt_sel_q` were read with. It is carried in `ss_o` so
    // that `ss_prime` can re-read exactly those bytes; the picture fetch
    // advances every dot, so unlike the processor's address this one cannot
    // be taken from the live bus.
    reg [13:0] ppu_addr_q;
    always @(posedge clk) begin
        if (en)           ppu_addr_q <= ppu_addr;
        else if (ss_we_g) ppu_addr_q <= ss_i_g[SS_PPUADDRQ +: 14];
    end
    assign ss_o[SS_PPUADDRQ +: 14] = ppu_addr_q;

    wire [10:0] nt_index_q = {MIRROR ? ppu_addr_q[10] : ppu_addr_q[11], ppu_addr_q[9:0]};

    // The nametable RAM shares its read and write ports with the stream the
    // same way the work RAM does; on `ss_prime` it re-reads the saved
    // picture index. The pattern ROM is immutable and keeps the picture bus
    // to itself, with one read address — the live one while running, the
    // saved one while priming — so it stays a single read port feeding
    // `chr_q` and does not spill out as a `$memrd`. At `SS_ENABLE = 0` the
    // gated strobes are zero and this folds to the plain console.
    wire        nt_wr  = ss_we_mem_g & ss_sel_nt;
    wire        nt_srd = ss_re_g & ss_sel_nt;
    wire [10:0] nt_a   = ss_prime_g         ? nt_index_q
                       : (nt_wr | nt_srd)   ? ss_mem_addr[10:0]
                       :                      nt_index;
    wire        nt_we  = (en & ppu_we & nt_sel) | nt_wr;
    wire [7:0]  nt_wd  = nt_wr ? ss_mem_wdata : ppu_wdata;
    wire        nt_re  = en | ss_prime_g | nt_srd;
    wire [12:0] chr_a  = ss_prime_g ? ppu_addr_q[12:0] : ppu_addr[12:0];

    always @(posedge clk) begin
        if (nt_we) nt[nt_a] <= nt_wd;
        if (nt_re) nt_q <= nt[nt_a];

        if (en | ss_prime_g)  chr_q    <= chr[chr_a];
        if (en)               nt_sel_q <= nt_sel;
        else if (ss_prime_g)  nt_sel_q <= ppu_addr_q[13];
    end

    always @* begin
        if (nt_sel_q) ppu_rdata = nt_q;
        else          ppu_rdata = chr_q;
    end

    // The byte-stream read-back: the memory the last address named, one
    // clock behind it. OAM comes from inside the picture unit; the two
    // 2 KiB RAMs reuse their read-data flops. The range is registered so
    // that it lines up with the data a clock later.
    reg ss_sel_oam_q;
    reg ss_sel_nt_q;
    always @(posedge clk) begin
        if (ss_re_g) begin
            ss_sel_oam_q <= ss_sel_oam;
            ss_sel_nt_q  <= ss_sel_nt;
        end
    end
    assign ss_mem_rdata = ss_sel_oam_q ? ppu_ss_oam_rdata
                        : ss_sel_nt_q  ? nt_q
                        :                ram_q;

    // -----------------------------------------------------------------
    // The DMA units' own state, and the data lines
    // -----------------------------------------------------------------
    wire oam_write = io_sel & (io_reg == 5'h14) & bus_we & ~oam_put;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            oam_req   <= 1'b0;
            oam_run   <= 1'b0;
            oam_have  <= 1'b0;
            oam_page  <= 8'd0;
            oam_index <= 8'd0;
            oam_byte  <= 8'd0;
            dmc_step  <= 2'd0;
            db        <= 8'd0;
        end else if (ss_we_g) begin
            oam_req   <= ss_i_g[SS_OAMREQ];
            oam_run   <= ss_i_g[SS_OAMRUN];
            oam_have  <= ss_i_g[SS_OAMHAVE];
            oam_page  <= ss_i_g[SS_OAMPAGE  +: 8];
            oam_index <= ss_i_g[SS_OAMINDEX +: 8];
            oam_byte  <= ss_i_g[SS_OAMBYTE  +: 8];
            dmc_step  <= ss_i_g[SS_DMCSTEP  +: 2];
            db        <= ss_i_g[SS_DB       +: 8];
        end else if (cpu_tick) begin
            // The data lines keep what was last on them. The status
            // register is read inside the chip and puts nothing there:
            // what is on the lines during such a read is whatever else
            // was driving them — nothing, when the processor reads
            // $4015, and the cartridge, when a sample fetch from $xx15
            // lands on it.
            if (bus_we)        db <= bus_wdata;
            else if (sel_stat) db <= under;
            else               db <= bus_q;

            if (stopped) begin
                // The first stopped cycle is the one that stops it.
                if (oam_req) begin
                    oam_req   <= 1'b0;
                    oam_run   <= 1'b1;
                    oam_have  <= 1'b0;
                    oam_index <= 8'd0;
                end
                if (oam_get) begin
                    oam_byte <= bus_q;
                    oam_have <= 1'b1;
                end
                if (oam_put) begin
                    oam_have  <= 1'b0;
                    oam_index <= oam_index + 8'd1;
                    if (oam_index == 8'd255) oam_run <= 1'b0;
                end
                if (dmc_req) begin
                    if (dmc_get)                dmc_step <= 2'd0;
                    else if (dmc_step != 2'd2)  dmc_step <= dmc_step + 2'd1;
                end
            end
            if (!dmc_req) dmc_step <= 2'd0;

            // The page is the last one written: INC $4014 writes twice
            // before the processor can be stopped, and the second wins.
            if (oam_write) begin
                oam_req  <= 1'b1;
                oam_page <= bus_wdata;
            end
        end
    end
    assign ss_o[SS_OAMREQ]        = oam_req;
    assign ss_o[SS_OAMRUN]        = oam_run;
    assign ss_o[SS_OAMHAVE]       = oam_have;
    assign ss_o[SS_OAMPAGE  +: 8] = oam_page;
    assign ss_o[SS_OAMINDEX +: 8] = oam_index;
    assign ss_o[SS_OAMBYTE  +: 8] = oam_byte;
    assign ss_o[SS_DMCSTEP  +: 2] = dmc_step;
    assign ss_o[SS_DB       +: 8] = db;
endmodule
