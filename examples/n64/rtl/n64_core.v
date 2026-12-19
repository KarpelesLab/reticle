// n64_core — a Nintendo 64 compatible console, as far as it is built,
// without its SDRAM controller: the processor with its FPU and caches,
// the RSP, the first stage of the RDP, RDRAM's arbiter, the MI, PI, RI, VI, AI and SI, a cartridge
// whose ROM image lives in the SDRAM, and a boot stub.
//
// What it does
//   `n64_console` is this and `sdram_burst`, wired; a board whose SDRAM
//   controller comes with its pins (`sdram_burst_xc7`) instantiates
//   this and that instead. It has no vendor primitive.
//   README.md has the map, the clocks and what a board has to supply;
//   docs/n64.md is the plan.
//
//   By default everything runs on `clk`, 62.5 MHz, the rate of
//   the console's RCP, which is also a rate the multi-cycle `vr4300`
//   closes on the part this is for, and one `sdram_burst` runs the
//   SDRAM at with CAS latency 2. The processor's Count is kept honest
//   at either processor rate. `count_tick` pulses COUNT_NUM times in
//   COUNT_DEN processor cycles. Use 3 in 4 at 62.5 MHz or 1 in 2 at
//   93.75 MHz. With CPU_ASYNC and CACHE, supply the
//   processor clock on cpu_clk. The RCP, video enable and memory
//   controller stay on clk.
//
//   The map, decoded from the processor's bus (docs/n64.md §1):
//
//     0000_0000-03EF_FFFF  RDRAM, through `n64_rdram_cpu`
//     03F0_0000-03FF_FFFF  RDRAM's own registers: answered, read zero
//     0400_0000            `n64_rsp`: its two memories and its registers
//     0410_0000            `n64_rdp`: the DP registers
//     0420_0000            the RDP's span registers: a stub
//     0430_0000            `n64_mi`
//     0440_0000            `n64_vi`
//     0450_0000            `n64_ai`
//     0460_0000            `n64_pi`
//     0470_0000            the RI registers, in `n64_rdram`
//     0480_0000            `n64_si`
//     0500_0000-1FBF_FFFF  the cartridge bus, through `n64_pi`
//     1FC0_0000-1FC0_07BF  `n64_boot`: the stub and its configuration
//     1FC0_07C0-1FC0_07FF  PIF RAM, in `n64_si`
//     1FD0_0000-7FFF_FFFF  the cartridge bus again
//
//   Anything else is never answered and the processor waits for ever,
//   which is what the console does with an address its RCP does not
//   decode.
//
//   What the processor's bus says beside an address, and who listens.
//   `bus_len`, the words of a cache line still to come, goes to
//   `n64_rdram_cpu`, which makes a line one burst. `bus_lo[1]` goes to
//   the PI: the cartridge is read from the address as the access gave
//   it. `bus_size` is looked at here, twice: SP memory takes only the
//   first half of a doubleword store, and `n64_rdram_cpu` is told which
//   transfers are a doubleword's, for the second half of a write that
//   MI's repeat mode repeated. Nothing else looks at either.
//
//   The SDRAM side is three client ports of `sdram_burst`, packed as
//   that controller packs them: port 0 is RDRAM (`n64_rdram`, which
//   arbitrates the console's own clients first), port 1 the
//   cartridge's ROM, and port 2 the loader `ld_*`, through which a
//   board writes a ROM image a word at a time while `hold` is high.
//   `hold` high holds the processor and the RCP in reset and leaves
//   the loader working. A warm reset finishes pending RDRAM transfers
//   and SDRAM cartridge reads before restarting the console. RDRAM
//   writes keep the beats accepted through the edge that sampled hold
//   high, with any missing beats masked.
//
//   Text. A program writes to the IS-Viewer device on the cartridge
//   bus and the bytes come out of `text_*`; a board puts a UART behind
//   it, a testbench reads it.
//
//   RDRAM's ninth bits are stored, in the SDRAM's 4 MiB after RDRAM:
//   the RDP's port writes and reads them and the VI's reads them, and
//   every other client's writes leave them as they were (`n64_rdram`'s
//   two parameters).
//
// What it does not do
//   README.md, "What is not built".
module n64_core #(
    parameter BOOT_FILE        = "sw/boot.hex",
    // 1: 8 MiB of RDRAM. 0: 4 MiB.
    parameter EXPANSION        = 1,
    // Count advances COUNT_NUM times in COUNT_DEN processor clocks.
    parameter COUNT_NUM        = 3,
    parameter COUNT_DEN        = 4,
    // The video clock is VCLK_NUM / VCLK_DEN of `clk`: NTSC's
    // 48.681812 MHz of 62.5 MHz by default.
    parameter VCLK_NUM         = 12170453,
    parameter VCLK_DEN         = 15625000,
    // 1: the RSP is `n64_rsp`. 0: it is left out.
    parameter RSP              = 1,
    // 1: the RDP is `n64_rdp`, as far as that is built. 0: it is left
    // out.
    parameter RDP              = 1,
    // 1: the RDP's span registers, and the RSP's and the RDP's
    // addresses when either is left out, are answered by a stub that
    // reads as a halted RSP. 0: nothing answers them.
    parameter RSP_STUB         = 1,
    // 1: the processor has its floating-point unit, as the console's
    // does. 0: every CP1 instruction is Coprocessor Unusable.
    parameter FPU              = 1,
    // 1: the processor has its two caches, as the console's does, and
    // a line of one is one burst of RDRAM. 0: it has neither, every
    // access is a transfer on the bus, and CACHE does nothing.
    parameter CACHE            = 1,
    // 1: build the whole-console save-state port (below). At the default
    // 0 it is compiled out: every core is instantiated with its own
    // `SS_ENABLE` zero, the processor's `ce` is the constant one it used
    // to be tied to, no core sees `ss_we` or a memory-save strobe, and
    // the glue flip-flops keep their plain update — so the core is
    // byte-for-byte the one without it, every memory still infers as RAM,
    // and `n64_console` and a board pay nothing. `tests/n64_savestate.rs`
    // sets it to 1.
    parameter SS_ENABLE        = 0,
    // 1: build the VI's coverage filter — the de-dither, anti-alias and
    // divot that read RDRAM's ninth bits, then the bilinear resample and
    // gamma (`n64_vi`'s `FILTER`). At the default 0 the VI scans the
    // framebuffer out unfiltered, byte-for-byte the nearest pixel, so the
    // console frame is exactly the bytes in RDRAM: that is what the
    // `tests/n64` executor models (it hashes the raw framebuffer, no
    // filter), so every framebuffer test that compares against it holds
    // only with the filter off. The raw path is left the default for that
    // reason — a filtered frame is not the executor's frame — and a board
    // wanting the console's picture sets this to 1. The filter's pipeline
    // and its extra line-buffer read fold away at 0, so the default core
    // is byte-for-byte the one without it and `n64_vi.ss_o` keeps its
    // width either way (SS_VI_W below is unchanged). The standalone
    // `tests/ip_n64_vi.rs` proves the filter block; `tests/n64_console.rs`
    // proves it wired here. See `n64_vi`'s header for the filter itself.
    parameter VI_FILTER        = 0,
    // The optional joybus/PIF devices `n64_si` holds behind its own
    // parameters, exposed here so a board can build them. Each defaults
    // OFF, and with all off the SI — and so the console — is byte-for-byte
    // the one without them (`n64_si`'s header proves every bit folds away),
    // so every test here that builds the defaults is unchanged and the save
    // vector keeps its width (SS_SI_W below tracks these and is 199 when
    // they are all off).
    //   PAD2   a second standard controller on channel 1, answering the
    //          same 00/FF/01 commands as the first from the `pad2_*` ports.
    //   EEPROM the cartridge channel's save EEPROM on channel 4: 0 none,
    //          1 for 4 Kbit (64 blocks), 2 for 16 Kbit (256). The contents
    //          live in an inferred RAM and are not battery-backed — a board
    //          or a save-state persists them.
    //   RTC    a joybus real-time clock on channel 4. The clock does not
    //          advance (no time source in a sans-I/O block): a block reads
    //          back what was last written to it.
    //   CPAK   a Controller Pak (32 KiB) in controller 0's slot. The
    //          controller's identity then reports an accessory present and
    //          it answers the pak's read/write commands. Not battery-backed.
    parameter PAD2             = 0,
    parameter EEPROM           = 0,
    parameter RTC              = 0,
    parameter CPAK             = 0,
    // The PIF's reset button and boot watchdog, held behind `n64_si`'s own
    // `RESET`/`WATCHDOG` parameters and exposed here so a board can build
    // them. Both default OFF, and with both off `n64_si`'s `pre_nmi`/`nmi`
    // outputs fold to zero (`n64_si`'s header proves it), so the processor's
    // `.nmi` is exactly `1'b0` and its INT2 line exactly zero — the console
    // is byte-for-byte the one without them. Neither adds a flip-flop to the
    // save vector (the reset/watchdog flops are not in `n64_si`'s `ss_o`), so
    // SS_SI_W is unchanged.
    //   SI_RESET    the console reset button: a `reset_btn` input, and the
    //               PIF's pre-NMI (INT2, the save-your-data window) and NMI
    //               (the CPU reset line) driven from it.
    //   SI_WATCHDOG the five-second boot watchdog: if the boot code does not
    //               write 0x08 (terminate boot) within WD_CYCLES of reset,
    //               the PIF holds the NMI and resets the VR4300.
    //   WD_CYCLES   the watchdog's timeout in `clk` cycles (only meaningful
    //               with SI_WATCHDOG); a board tunes it, a test shortens it.
    parameter SI_RESET         = 0,
    parameter SI_WATCHDOG      = 0,
    parameter WD_CYCLES        = 312_500_000,
    // The cartridge ROM's source: 0 the ROM image in the SDRAM
    // (`n64_cart`, the default and what every test here builds), 1 an SD
    // card (`n64_cart_sd`), which holds a ROM bigger than the SDRAM can
    // keep beside RDRAM. docs/n64.md, "ROM on an SD card", has the mode.
    // 2 is the SD card again with every block read off it kept in the
    // SDRAM the console does not use (`n64_sd_cache` behind
    // `n64_cart_sd`, on the SDRAM's ROM client port): the card is asked
    // for a block once. README.md, "ROM on an SD card".
    parameter ROM_SOURCE       = 0,
    // SD-ROM only (ROM_SOURCE = 1 or 2). SD_ROM_BYTES is where "nothing
    // answers" begins, a byte offset from 1000_0000 (32 MiB by default);
    // SD_CACHE_BITS the extent reader's block cache; SD_CNT_W the host's
    // block-count width; SD_CLK_HZ and SD_HIGH_SPEED the `sd_host` card
    // clock. They do nothing at ROM_SOURCE = 0 — the SD half is not built
    // — so the default core is unchanged.
    parameter [31:0] SD_ROM_BYTES = 32'h0200_0000,
    // Also bound reads by the file's block count supplied at reset.
    parameter SD_LIMIT_BLOCKS  = 0,
    parameter SD_CACHE_BITS    = 4,
    parameter SD_CNT_W         = 24,
    parameter SD_CLK_HZ        = 62500000,
    parameter SD_HIGH_SPEED    = 0,
    // The cached SD-ROM only (ROM_SOURCE = 2). SDRAM_END is the first
    // SDRAM word the console may not use: the size of the part in
    // sixteen-bit words, less the 512-word row `sdram_burst`'s
    // calibration writes its pattern in (the last one). Everything from
    // the end of RDRAM's ninth bits up to it is the cache. SD_RUN is the
    // blocks in one card read, SD_PREFETCH whether the cache reads ahead
    // in the background (`n64_sd_cache`).
    parameter [23:0] SDRAM_END = 24'hFFFE00,
    parameter SD_RUN           = 8,
    parameter SD_PREFETCH      = 1,
    // 1: build the block-device port (`n64_blkdev`) on the cartridge bus,
    // a device N64 software reads and writes 512-byte blocks through to an
    // external block device the board supplies (below). At the default 0 it
    // is compiled out — the cartridge bus reaches the ROM cart unchanged and
    // the `blk_*` port ties off — so the default core is byte-for-byte the
    // one without it, exactly as ROM_SOURCE gates the SD-ROM path.
    // `tests/n64_blkdev.rs` sets it to 1. BLK_BLOCKS is the device's buffer
    // in 512-byte blocks and the most a single transfer moves.
    parameter BLKDEV           = 0,
    parameter BLK_BLOCKS       = 2,
    // The cartridge save chip in cartridge domain 2, at physical
    // 0x0800_0000: the battery-backed store a game's data persists in. A
    // domain-2 cartridge carries at most one such chip, so this is a single
    // selector across two size parameters, not two independent switches:
    //   SAVE_KIB  the common save SRAM (`n64_cartsave`), flat memory, in
    //             kibibytes; `tests/n64_cartsave.rs` sets it to 32.
    //   FLASH_KIB the save FlashRAM (`n64_cartflash`), the 128 KiB
    //             command-driven Macronix part, in kibibytes;
    //             `tests/n64_cartflash.rs` sets it to 128.
    // Each is 0 when that chip is absent. At the default — both 0 — no chip
    // is fitted and domain 2 is the PI's open bus, so the cartridge bus
    // reaches the ROM cart unchanged and the core is byte-for-byte the one
    // without a save chip, exactly as BLKDEV gates the block device. When
    // one is nonzero, that chip claims its window from 0x0800_0000 and
    // everything else falls through to the ROM cart; both nonzero is a
    // cartridge that cannot exist and is an elaboration error (below). Either
    // store infers as block RAM, not flip-flops, and neither is on the save
    // vector, so SS_W is unchanged.
    parameter SAVE_KIB         = 0,
    parameter FLASH_KIB        = 0,
    // Limit non-urgent grants ahead of the CPU (1..3), or use fixed priority.
    parameter CPU_BYPASS       = 0,
    // A second level for cache refills and a line writeback buffer.
    // Both are omitted with CACHE off.
    parameter L2               = 0,
    parameter BUFFER_LINES     = 0,
    // Enable two outstanding reads for the VI.
    parameter VI_READ_AHEAD    = 0,
    // Use clocked snapshot reads for the large on-chip RAMs.
    parameter SS_SYNC = 0,
    // Permit a registered pause one clock after the idle sample.
    parameter SS_PREPARE = 0,
    // Use the separate processor clock with caches. Snapshots also
    // need SS_PREPARE and SS_CPU_STREAM for this clock.
    parameter CPU_ASYNC = 0,
    // Replicate TMEM to sample a filtered texture every cycle.
    parameter PARALLEL_TAPS = 0,
    // With CPU_ASYNC, SS_ENABLE and SS_PREPARE, stop at a completed
    // transaction and transfer the processor through the memory port.
    parameter SS_CPU_STREAM = 0
) (
    input  wire        clk,
    input  wire        cpu_clk,
    input  wire        rst_n,
    // High: the processor and the RCP are held in reset, and the SDRAM
    // and the loader go on working. A board holds it while it loads a
    // ROM image.
    input  wire        hold,
    // Save-state pause. High (with SS_ENABLE): the processor and the RCP
    // freeze on a cycle boundary — the processor through its `ce`, every
    // other core by having its own `ss_we` held so it reloads its state
    // into itself, and the console's own timing and handshake flip-flops
    // by holding their update — with no reset, so lowering it resumes
    // bit-identically. At SS_ENABLE = 0 it does nothing.
    input  wire        pause,

    // What a console's PIF knows: 0 PAL, 1 NTSC, 2 MPAL; and the seed
    // of the cartridge's CIC (3F for a 6102).
    input  wire [1:0]  tv_type,
    input  wire [7:0]  cic_seed,
    // How the stub boots. 0: the historical way, the megabyte copied to
    // the header's entry point and entered. 1: the cartridge's own boot
    // code, its first 4 KiB put in DMEM and entered at A400_0040, which
    // is how a libdragon ROM starts.
    input  wire        boot_ipl3,

    // Three client ports of sdram_burst: RDRAM, the ROM, the loader.
    output wire [2:0]  s_cmd_valid,
    input  wire [2:0]  s_cmd_ready,
    output wire [2:0]  s_cmd_we,
    output wire [71:0] s_cmd_addr,
    output wire [11:0] s_cmd_len,
    output wire [2:0]  s_wr_valid,
    input  wire [2:0]  s_wr_ready,
    output wire [47:0] s_wr_data,
    output wire [5:0]  s_wr_be,
    input  wire [2:0]  s_rd_valid,
    input  wire [47:0] s_rd_data,
    input  wire [2:0]  s_rd_last,

    // The loader: one SDRAM word per handshake, `ld_valid` held until
    // `ld_ready`. The address is the SDRAM's own.
    input  wire        ld_valid,
    output wire        ld_ready,
    input  wire [23:0] ld_addr,
    input  wire [15:0] ld_data,

    // IS-Viewer's text.
    output wire        text_valid,
    output wire [7:0]  text_data,
    input  wire        text_ready,

    // The picture, in the console's own raster: a strobe and a colour
    // for each active pixel, the two syncs as levels, a pulse at the
    // start of every field and which field it is. `n64_vi`'s header
    // has the timing.
    output wire        vid_valid,
    output wire [7:0]  vid_r,
    output wire [7:0]  vid_g,
    output wire [7:0]  vid_b,
    output wire        vid_hsync,
    output wire        vid_vsync,
    output wire        vid_frame,
    output wire        vid_field,

    // The sound: a strobe with each 16-bit stereo sample.
    output wire        aud_valid,
    output wire [15:0] aud_l,
    output wire [15:0] aud_r,

    // One controller, in port 1. `pad_buttons` is a wire a button, in
    // the order the controller sends them: 15 A, 14 B, 13 Z, 12 Start,
    // 11 to 8 the D-pad's up, down, left, right, 5 L, 4 R, 3 to 0 the C
    // buttons' up, down, left, right; 7 and 6 are not buttons. The
    // stick is two's complement, X positive to the right and Y positive
    // when pushed away, up.
    input  wire        pad_present,
    input  wire [15:0] pad_buttons,
    input  wire [7:0]  pad_x,
    input  wire [7:0]  pad_y,

    // A second controller, in port 2, read only when `PAD2` is set; the
    // wires are the same shape as the first controller's and are ignored
    // (and optimise away) at the default `PAD2 = 0`, so the console is then
    // byte-for-byte the one without them.
    input  wire        pad2_present,
    input  wire [15:0] pad2_buttons,
    input  wire [7:0]  pad2_x,
    input  wire [7:0]  pad2_y,

    // The console reset button, read only when `SI_RESET` is set (a board
    // ties it low otherwise). High while the button is held; `n64_si` opens
    // the pre-NMI (INT2) window on the press and pulses the NMI on the
    // release. At the default `SI_RESET = 0` the wire is unused and prunes,
    // so the console is byte-for-byte the one without it.
    input  wire        reset_btn,

    // The SD card the ROM is streamed from, when ROM_SOURCE = 1 or 2; held in
    // reset and tied off otherwise, so the default build never drives it.
    // `rom_base_lba` is the ROM file's first 512-byte block on the card,
    // which the board works out and drives in (no file system is parsed
    // here). A board turns `sd_cmd_o`/`sd_cmd_oe` into the bidirectional
    // CMD pad and `sd_dat_i` from the four DAT pads; DAT3 must be pulled
    // up, or a card enters SPI mode (`sd_host`).
    input  wire [31:0] rom_base_lba,
    // SD_LIMIT_BLOCKS only: number of 512-byte blocks, rounded up.
    // Set alongside rom_base_lba while held and keep stable until reset.
    input  wire [19:0] rom_blocks,
    output wire        sd_clk,
    output wire        sd_cmd_o,
    output wire        sd_cmd_oe,
    input  wire        sd_cmd_i,
    input  wire [3:0]  sd_dat_i,

    // The external block device, when BLKDEV = 1 (tied off otherwise). A
    // generic 512-byte-block port the board connects storage to: a request
    // (`blk_req`/`blk_lba`/`blk_count`/`blk_write` held until `blk_ack`), a
    // write-data byte stream, a read-data byte stream, and `blk_done` one
    // cycle at the end with `blk_err`. Reads can be served by `sd_host`,
    // writes by a writable backing; the console stays storage-agnostic. See
    // `n64_blkdev`.
    output wire        blk_req,
    output wire [31:0] blk_lba,
    output wire [7:0]  blk_count,
    output wire        blk_write,
    input  wire        blk_ack,
    output wire [7:0]  blk_wdata,
    output wire        blk_wvalid,
    input  wire        blk_wready,
    input  wire [7:0]  blk_rdata,
    input  wire        blk_rvalid,
    output wire        blk_rready,
    input  wire        blk_done,
    input  wire        blk_err,

    // -----------------------------------------------------------------
    // Whole-console save-state (built only when SS_ENABLE = 1)
    //
    // Two halves, as the SNES and NES consoles have. The wire vector
    // `ss_o`/`ss_i` carries each core's own `ss_o`, in the fixed order of
    // the `SS_*` localparams below, then this file's timing and handshake
    // flops for a console with the SDRAM interface idle.
    // Reading `ss_o` is combinational, so a host paused with `pause` high
    // samples the whole vector in one instant. To restore, drive `ss_i`
    // with a value previously read and raise `ss_we` (with `pause` high):
    // each saved flop loads from `ss_i` on every rising clock edge while
    // it is held, so the last edge leaves the whole console at `ss_i`.
    //
    // The writable on-chip memories cannot ride a wire, so they share one
    // addressed stream: `ss_mem_sel` picks the memory, `ss_mem_addr` the
    // word, and the stream borrows the one read/write port each array
    // already has. Read timing is given below. Selecting a word
    // and raising `ss_mem_we` (with `ss_we`/`pause` high, so the owning
    // core is frozen) writes `ss_mem_wd` into it. One region a memory:
    //
    //   0  vr4300 general registers   (32 x 64)
    //   1  vr4300 TLB entries         (32 x 94)
    //   2  RSP IMEM                    (1024 x 32)
    //   3  RSP DMEM                    (1024 x 32)
    //   4  RSP scalar registers        (32 x 32)
    //   5  RSP vector registers        (32 x 128)
    //   6  RDP TMEM                     (1024 x 48)
    //   7  RDP tile descriptors         (8 x 95)
    //   8  RDP per-piece buffers        (16 x 117)
    //   9  VI line buffer               (2048 x 24)
    //   10 PI DMA buffer                (64 x 16)
    //   11 SI PIF RAM                   (64 x 8)
    //   12 RDP texture results          (64 x 34)
    //   13 CP1 registers and work       (32 x 64, 4 x 128), then
    //      cache read registers         (1 x 107, address 36)
    //   14 I-cache low half + D-cache   (2048 x 64, tags in [106:64]
    //                                    on the first 512 words)
    //   15 I-cache high half            (2048 x 32)
    // Regions 14 and 15 use synchronous reads, as do regions 2, 3, 6
    // and 9 with SS_SYNC enabled. With pause high, hold
    // the selector and address through one rising edge before sampling.
    //
    // The immutable boot ROM and cartridge image are not here, and the
    // external RDRAM is streamed over the SDRAM bus by the board, not
    // through this port. The outstanding transfer counters below belong
    // to the SDRAM interface and are zero at a save or restore boundary.
    // Width is the body localparam `SS_W` (10103 without the caches,
    // 11172 with them — the processor's pipelined front end
    // adds 1069 to its region, see `SS_CPU_W`); a port cannot see a body
    // localparam, so it is spelled out here as the same expression over the
    // parameters it depends on. Besides `CACHE`, the SI's save vector
    // grows with its optional joybus devices (`SS_SI_W` below): one bit
    // for a block device (EEPROM or RTC), three for a Controller Pak, and
    // none for the all-off default, so this adds the same term. At the
    // defaults every term is zero and the width is the one it always was.
    // Bounded priority adds two bits for the arbiter's bypass counter.
    input  wire          ss_we,
    input  wire [10102 + ((CACHE != 0) ? 1069 : 0) + ((CPU_BYPASS != 0) ? 2 : 0)
                      + ((CPAK != 0) ? 3 : ((EEPROM != 0) || (RTC != 0)) ? 1 : 0):0] ss_i,
    output wire [10102 + ((CACHE != 0) ? 1069 : 0) + ((CPU_BYPASS != 0) ? 2 : 0)
                      + ((CPAK != 0) ? 3 : ((EEPROM != 0) || (RTC != 0)) ? 1 : 0):0] ss_o,
    input  wire [3:0]    ss_mem_sel,
    input  wire [10:0]   ss_mem_addr,
    input  wire          ss_mem_we,
    input  wire [127:0]  ss_mem_wd,
    output wire [127:0]  ss_mem_rd,
    // A row missed its display deadline.
    output wire          vi_late,
    // Sample ss_idle before freezing. While paused the snapshot port
    // borrows SDRAM client 2. Hold request, address, direction and data
    // through ss_ram_ready. Addresses count 16-bit words, RDRAM first,
    // then the packed ninth bits. Addresses outside that range fail.
    // With SS_PREPARE set, assert ss_prepare before sampling ss_idle
    // and hold through the first paused edge. This prevents the card
    // from starting another prefetch while pause is being registered.
    input  wire          ss_prepare,
    output wire          ss_idle,
    input  wire          ss_ram_req,
    input  wire          ss_ram_we,
    input  wire [22:0]   ss_ram_addr,
    input  wire [15:0]   ss_ram_wd,
    output wire          ss_ram_ready,
    output wire          ss_ram_error,
    output wire [15:0]   ss_ram_rd,
    // SS_CPU_STREAM only. In banks 0, 1 and 13..15 hold the address,
    // direction, data and request through ready, then drop request
    // until ready falls. Bank 0 words 32..242 each shift one byte,
    // low byte first. Transfer all 211 in order, once per image. The
    // scalar CPU and Count phase slots in ss_o/ss_i are unused.
    input  wire          ss_mem_req,
    output wire          ss_mem_ready
);
    // -----------------------------------------------------------------
    // The SDRAM's layout
    // -----------------------------------------------------------------
    // RDRAM is at word 0: 40_0000h words with the Expansion Pak, 20_0000h
    // without. Its ninth bits take half as many again and begin at
    // 40_0000h, so with the Expansion Pak the console ends at 60_0000h,
    // where a ROM image (ROM_SOURCE = 0) or the SD-ROM's cache
    // (ROM_SOURCE = 2) begins. Without it the cached console alone moves
    // the ninth bits down to 20_0000h, against RDRAM, so that what is
    // free is one piece from 30_0000h and all of it is cache; every
    // other console keeps them at 40_0000h, where they have always been.
    localparam [23:0] NINTH_AT = (ROM_SOURCE == 2 && EXPANSION == 0)
                                 ? 24'h200000 : 24'h400000;
    localparam [23:0] CACHE_AT = (EXPANSION != 0) ? 24'h600000 : 24'h300000;

    // -----------------------------------------------------------------
    // Save-state layout and gates
    // -----------------------------------------------------------------
    // vr4300.ss_o. The console builds the processor at PREFETCH = 2 (the
    // pipelined front end), whose fetch pointer, IF/ID register and 16-entry
    // branch-target buffer ride the save vector so a restore is clock-exact
    // — but only when the caches are in, because the pipeline exists only
    // then (PREFETCH = 2 on the bus core is the plain bus overlap, which
    // carries no extra flip-flop). So the width tracks CACHE, matching
    // vr4300's own `SS_W`: 2581 with the caches, 1512 without. The
    // save-state test (`tests/n64_savestate.rs`) builds CACHE = 0, so it
    // sees 1512 and the console's total `SS_W` stays 10103 there.
    localparam SS_CPU_W   = (CACHE != 0) ? 2581 : 1512;
    localparam SS_RSP_W   = 1733;  // n64_rsp.ss_o
    localparam SS_RDP_W   = 5212;  // n64_rdp.ss_o
    localparam SS_RDRAM_W = 254 + ((CPU_BYPASS != 0) ? 2 : 0); // n64_rdram.ss_o (NPORTS = 7)
    localparam SS_MI_W    = 50;    // n64_mi.ss_o
    localparam SS_PI_W    = 357;   // n64_pi.ss_o
    localparam SS_VI_W    = 540;   // n64_vi.ss_o
    localparam SS_AI_W    = 200;   // n64_ai.ss_o
    // n64_si.ss_o. Its width is `n64_si`'s own `SS_W`: 196 plus the
    // reply-counter field, which is 3 bits with every optional joybus
    // device off, 4 with a block device (EEPROM or RTC) and 6 with a
    // Controller Pak. So the default (all off) is 199 and the save-state
    // test, which builds the defaults, sees the same width it always did;
    // a console that turns one on grows the SI region by that field.
    localparam SS_SI_W    = 196 + ((CPAK != 0) ? 6
                                   : ((EEPROM != 0) || (RTC != 0)) ? 4 : 3);
    localparam SS_GLUE_W  = 46;    // this file's own flip-flops

    localparam SS_CPU   = 0;
    localparam SS_RSP   = SS_CPU   + SS_CPU_W;
    localparam SS_RDP   = SS_RSP   + SS_RSP_W;
    localparam SS_RDRAM = SS_RDP   + SS_RDP_W;
    localparam SS_MI    = SS_RDRAM + SS_RDRAM_W;
    localparam SS_PI    = SS_MI    + SS_MI_W;
    localparam SS_VI    = SS_PI    + SS_PI_W;
    localparam SS_AI    = SS_VI    + SS_VI_W;
    localparam SS_SI    = SS_AI    + SS_AI_W;
    localparam SS_GLUE  = SS_SI    + SS_SI_W;
    localparam SS_W     = SS_GLUE  + SS_GLUE_W;

    // The glue flops inside the glue region.
    localparam SS_CACC = SS_GLUE + 0;   // count_acc   (padded to 8)
    localparam SS_VACC = SS_GLUE + 8;   // vclk_acc    (padded to 32)
    localparam SS_CRST = SS_GLUE + 40;  // core_rst_n
    localparam SS_SACK = SS_GLUE + 41;  // stub_ack
    localparam SS_SHLT = SS_GLUE + 42;  // stub_halted
    localparam SS_RACK = SS_GLUE + 43;  // rreg_ack
    localparam SS_LDST = SS_GLUE + 44;  // ld_state    [1:0]

    // Every control the console acts on passes the gate first, so at
    // SS_ENABLE = 0 each is the constant zero and the paths below fold
    // away: no core sees `ss_we`, no memory a stream, the pause never
    // freezes anything. `ss_frozen` is the clock-enable pause — high
    // whenever the console is paused; `ss_restore` is a restore in
    // progress, which selects `ss_i` over the freeze-in-place loopback
    // and loads the glue flops.
    wire ss_on      = (SS_ENABLE != 0);
    wire ss_frozen  = ss_on & pause;
    wire ss_restore = ss_on & ss_we;
    // Forced to a constant at SS_ENABLE = 0 so the console never reads the
    // `ss_i` input there (as the NES console's `ss_i_g` is).
    wire [SS_W-1:0] ss_i_g = ss_on ? ss_i : {SS_W{1'b0}};
    wire [127:0]    ss_wd_g = ss_on ? ss_mem_wd : 128'd0;

    // The processor pauses through its own clock enable; every other core
    // freezes by having `ss_we` held so it reloads its state into itself.
    localparam STREAM = CPU_ASYNC != 0 && CACHE != 0 && SS_ENABLE != 0 &&
                        SS_PREPARE != 0 && SS_CPU_STREAM != 0;
    wire cpu_stopped, cpu_quiet, cpu_ss_quiet;
    wire cpu_ce = STREAM ? !cpu_stopped : !(ss_on && pause);
    wire [3:0] proc_bank;
    wire [10:0] proc_addr_ss;
    wire [127:0] proc_wd, proc_rd;
    wire proc_write, proc_shift;
    wire [SS_CPU_W-1:0] proc_vector;
    wire core_we = ss_frozen;

    // The addressed memory stream, decoded to one write-enable a region.
    wire mem_we = ss_on & ss_mem_we;
    wire ss_we_gpr   = proc_write & (proc_bank == 4'd0);
    wire ss_we_tlb   = proc_write & (proc_bank == 4'd1);
    wire ss_we_imem  = mem_we & (ss_mem_sel == 4'd2);
    wire ss_we_dmem  = mem_we & (ss_mem_sel == 4'd3);
    wire ss_we_regs  = mem_we & (ss_mem_sel == 4'd4);
    wire ss_we_vreg  = mem_we & (ss_mem_sel == 4'd5);
    wire ss_we_tmem  = mem_we & (ss_mem_sel == 4'd6);
    wire ss_we_tile  = mem_we & (ss_mem_sel == 4'd7);
    wire ss_we_buf   = mem_we & (ss_mem_sel == 4'd8);
    wire ss_we_tex   = mem_we & (ss_mem_sel == 4'd12);
    wire ss_we_lbuf  = mem_we & (ss_mem_sel == 4'd9);
    wire ss_we_pibuf = mem_we & (ss_mem_sel == 4'd10);
    wire ss_we_pif   = mem_we & (ss_mem_sel == 4'd11);

    // Each core's save vector, and each memory's read-back word. Driven by
    // the instances below (zeroed where a core is left out).
    wire [SS_CPU_W-1:0]   cpu_ss_o;
    wire [SS_RSP_W-1:0]   rsp_ss_o;
    wire [SS_RDP_W-1:0]   rdp_ss_o;
    wire [SS_RDRAM_W-1:0] rdram_ss_o;
    wire [SS_MI_W-1:0]    mi_ss_o;
    wire [SS_PI_W-1:0]    pi_ss_o;
    wire [SS_VI_W-1:0]    vi_ss_o;
    wire [SS_AI_W-1:0]    ai_ss_o;
    wire [SS_SI_W-1:0]    si_ss_o;
    wire [63:0]  gpr_save_dout;
    wire [93:0]  tlb_save_dout;
    wire [31:0]  rsp_imem_rd, rsp_dmem_rd, rsp_regs_dout;
    wire [127:0] rsp_vreg_dout;
    wire [47:0]  rdp_tmem_rd;
    wire [94:0]  rdp_tile_rd;
    wire [116:0] rdp_buf_rd;
    wire [33:0]  rdp_tex_rd;
    wire [23:0]  vi_lbuf_rd;
    wire [15:0]  pi_buf_rd;
    wire [7:0]   si_pif_rd;

    // The load-wins cores reload `ss_i` while restoring, otherwise their
    // own `ss_o` — so holding `ss_we` (a bare freeze) leaves them exactly
    // where they were. The processor needs no loopback: `ce` low holds it.
    wire [SS_RSP_W-1:0]   rsp_ss_i   = ss_restore ? ss_i_g[SS_RSP   +: SS_RSP_W]   : rsp_ss_o;
    wire [SS_RDP_W-1:0]   rdp_ss_i   = ss_restore ? ss_i_g[SS_RDP   +: SS_RDP_W]   : rdp_ss_o;
    wire [SS_RDRAM_W-1:0] rdram_ss_i = ss_restore ? ss_i_g[SS_RDRAM +: SS_RDRAM_W] : rdram_ss_o;
    wire [SS_MI_W-1:0]    mi_ss_i    = ss_restore ? ss_i_g[SS_MI    +: SS_MI_W]    : mi_ss_o;
    wire [SS_PI_W-1:0]    pi_ss_i    = ss_restore ? ss_i_g[SS_PI    +: SS_PI_W]    : pi_ss_o;
    wire [SS_VI_W-1:0]    vi_ss_i    = ss_restore ? ss_i_g[SS_VI    +: SS_VI_W]    : vi_ss_o;
    wire [SS_AI_W-1:0]    ai_ss_i    = ss_restore ? ss_i_g[SS_AI    +: SS_AI_W]    : ai_ss_o;
    wire [SS_SI_W-1:0]    si_ss_i    = ss_restore ? ss_i_g[SS_SI    +: SS_SI_W]    : si_ss_o;

    // The save vector: every core's `ss_o` in order, then the glue flops.
    // Each core already drives its own `ss_o` to zero at SS_ENABLE = 0, so
    // only the glue needs the gate here to fold the port away.
    assign ss_o[SS_CPU   +: SS_CPU_W]   = STREAM ? {SS_CPU_W{1'b0}} : cpu_ss_o;
    assign ss_o[SS_RSP   +: SS_RSP_W]   = rsp_ss_o;
    assign ss_o[SS_RDP   +: SS_RDP_W]   = rdp_ss_o;
    assign ss_o[SS_RDRAM +: SS_RDRAM_W] = rdram_ss_o;
    assign ss_o[SS_MI    +: SS_MI_W]    = mi_ss_o;
    assign ss_o[SS_PI    +: SS_PI_W]    = pi_ss_o;
    assign ss_o[SS_VI    +: SS_VI_W]    = vi_ss_o;
    assign ss_o[SS_AI    +: SS_AI_W]    = ai_ss_o;
    assign ss_o[SS_SI    +: SS_SI_W]    = si_ss_o;

    // The addressed read-back: the selected memory's word, zero-extended.
    wire [127:0] cpu_aux_rd;
    // One bank drives each read. Decode all enables together so the
    // word from the first bank need not cross every later bank's mux.
    assign ss_mem_rd =
          ({128{ss_mem_sel == 4'd0}} & (STREAM ? proc_rd : {64'd0, gpr_save_dout}))
        | ({128{ss_mem_sel == 4'd1}} & (STREAM ? proc_rd : {34'd0, tlb_save_dout}))
        | ({128{ss_mem_sel == 4'd2}} & {96'd0,  rsp_imem_rd})
        | ({128{ss_mem_sel == 4'd3}} & {96'd0,  rsp_dmem_rd})
        | ({128{ss_mem_sel == 4'd4}} & {96'd0,  rsp_regs_dout})
        | ({128{ss_mem_sel == 4'd5}} & rsp_vreg_dout)
        | ({128{ss_mem_sel == 4'd6}} & {80'd0,  rdp_tmem_rd})
        | ({128{ss_mem_sel == 4'd7}} & {33'd0,  rdp_tile_rd})
        | ({128{ss_mem_sel == 4'd8}} & {11'd0,  rdp_buf_rd})
        | ({128{ss_mem_sel == 4'd9}} & {104'd0, vi_lbuf_rd})
        | ({128{ss_mem_sel == 4'd10}} & {112'd0, pi_buf_rd})
        | ({128{ss_mem_sel == 4'd11}} & {120'd0, si_pif_rd})
        | ({128{ss_mem_sel == 4'd12}} & {94'd0,  rdp_tex_rd})
        | ({128{ss_mem_sel >= 4'd13}} & (STREAM ? proc_rd : cpu_aux_rd));
    // ------------------------------------------------------------------
    // Reset and time
    // ------------------------------------------------------------------
    // A warm reset leaves the loader and SDRAM controller running.
    // Even a short hold pulse must keep the old responses away from
    // the restarted clients.
    wire draining;
    reg core_rst_n;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n)            core_rst_n <= 1'b0;
        else if (ss_restore)   core_rst_n <= ss_i_g[SS_CRST];
        else if (!ss_frozen)   core_rst_n <= !hold && !draining;
    end

    localparam DUAL = CPU_ASYNC != 0 && CACHE != 0 && (SS_ENABLE == 0 || STREAM);
    wire proc_clk, proc_rst_n, count_rst_n;

    // The accumulator holds less than COUNT_DEN; the sum may reach
    // COUNT_DEN + COUNT_NUM - 1.
    localparam AW = $clog2(COUNT_DEN);
    localparam CW = $clog2(COUNT_DEN + COUNT_NUM);
    reg  [AW-1:0] count_acc;
    wire [AW-1:0] count_in;
    wire [CW-1:0] count_sum  = {{(CW-AW){1'b0}}, count_acc} + COUNT_NUM[CW-1:0];
    wire          count_tick = (count_sum >= COUNT_DEN[CW-1:0]);
    wire [CW-1:0] count_wrap = count_sum - COUNT_DEN[CW-1:0];
    always @(posedge proc_clk or negedge count_rst_n) begin
        if (!count_rst_n)    count_acc <= {AW{1'b0}};
        else if (proc_shift) count_acc <= count_in;
        else if (cpu_ce) count_acc <= count_tick ? count_wrap[AW-1:0] : count_sum[AW-1:0];
    end

    // The video clock, as an enable: the VI counts quarter pixels by
    // it and the AI sample periods.
    localparam VAW = $clog2(VCLK_DEN);
    localparam VCW = $clog2(VCLK_DEN + VCLK_NUM);
    reg  [VAW-1:0] vclk_acc;
    wire [VCW-1:0] vclk_sum  = {{(VCW-VAW){1'b0}}, vclk_acc} + VCLK_NUM[VCW-1:0];
    wire           vclk_en   = (vclk_sum >= VCLK_DEN[VCW-1:0]);
    wire [VCW-1:0] vclk_wrap = vclk_sum - VCLK_DEN[VCW-1:0];
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n)          vclk_acc <= {VAW{1'b0}};
        else if (ss_restore) vclk_acc <= ss_i_g[SS_VACC +: VAW];
        else if (!ss_frozen) vclk_acc <= vclk_en ? vclk_wrap[VAW-1:0] : vclk_sum[VAW-1:0];
    end

    // The glue flops on the save vector, padded to their fixed-width slots
    // and gated so the port folds to zero at SS_ENABLE = 0.
    assign ss_o[SS_CACC +: 8]  = ss_on && !STREAM ? {{(8-AW){1'b0}},   count_acc} : 8'd0;
    assign ss_o[SS_VACC +: 32] = ss_on ? {{(32-VAW){1'b0}}, vclk_acc}  : 32'd0;
    assign ss_o[SS_CRST]       = ss_on ? core_rst_n  : 1'b0;

    // ------------------------------------------------------------------
    // The processor
    // ------------------------------------------------------------------
    wire [31:0] bus_addr;
    wire        bus_req;
    wire        bus_we;
    wire        bus_fetch;
    wire [3:0]  bus_be;
    wire [31:0] bus_wdata;
    wire        bus_ready;
    wire [31:0] bus_rdata;
    // What an address and byte enables do not say: how many more words
    // of a cache line follow, how wide the access is, and where in the
    // word a byte or a halfword is.
    wire [2:0]  bus_len;
    wire [1:0]  bus_size;
    wire [1:0]  bus_lo;
    wire        cpu_irq;
    wire        dbg_step;
    wire        dbg_trap;
    wire [63:0] dbg_pc;
    wire [4:0]  dbg_reg;
    wire [63:0] dbg_data;

    // The SI's pre-NMI and NMI (driven below), and the processor's five
    // external-interrupt lines: Int0 (IP2) the RCP's, Int2 (IP4) the reset
    // button's pre-NMI, the rest unused. Both SI outputs are zero unless
    // SI_RESET/SI_WATCHDOG build them, so `cpu_irq_in` is `{4'd0, cpu_irq}`
    // and `si_nmi` is `1'b0` at the defaults.
    wire        si_pre_nmi;
    wire        si_nmi;
    wire [4:0]  cpu_irq_in = {2'd0, si_pre_nmi, 1'b0, cpu_irq};

    wire [31:0] proc_addr;
    wire proc_req;
    wire proc_we;
    wire proc_fetch;
    wire [3:0] proc_be;
    wire [31:0] proc_wdata;
    wire proc_ready;
    wire [31:0] proc_rdata;
    wire [2:0] proc_len;
    wire [1:0] proc_size;
    wire [1:0] proc_lo;
    wire [4:0] proc_irq;
    wire       proc_nmi;
    generate
        if (DUAL) begin : g_link
            // Both resets assert together, including on a warm reset.
            // The CPU starts only after two of its own clock edges.
            (* ASYNC_REG = "TRUE" *) reg [1:0] reset_pipe;
            (* ASYNC_REG = "TRUE" *) reg [5:0] irq_meta, irq_sync;
            always @(posedge cpu_clk or negedge core_rst_n) begin
                if (!core_rst_n) begin
                    reset_pipe <= 2'd0;
                    irq_meta <= 6'd0;
                    irq_sync <= 6'd0;
                end else begin
                    reset_pipe <= {reset_pipe[0], 1'b1};
                    irq_meta <= {si_nmi, cpu_irq_in};
                    irq_sync <= irq_meta;
                end
            end
            assign proc_clk = cpu_clk;
            assign proc_rst_n = reset_pipe[1];
            assign count_rst_n = reset_pipe[1];
            assign proc_irq = irq_sync[4:0];
            assign proc_nmi = irq_sync[5];
            n64_cpu_link link (
                .cpu_clk(cpu_clk), .cpu_rst_n(proc_rst_n),
                .clk(clk), .rst_n(core_rst_n),
                .cpu_addr(proc_addr), .bus_addr(bus_addr),
                .cpu_req(proc_req && !cpu_stopped), .bus_req(bus_req),
                .cpu_we(proc_we), .bus_we(bus_we),
                .cpu_fetch(proc_fetch), .bus_fetch(bus_fetch),
                .cpu_be(proc_be), .bus_be(bus_be),
                .cpu_wdata(proc_wdata), .bus_wdata(bus_wdata),
                .cpu_ready(proc_ready), .bus_ready(bus_ready),
                .cpu_rdata(proc_rdata), .bus_rdata(bus_rdata),
                .cpu_len(proc_len), .bus_len(bus_len),
                .cpu_size(proc_size), .bus_size(bus_size),
                .cpu_lo(proc_lo), .bus_lo(bus_lo)
            );
        end else begin : g_direct_cpu
            assign proc_clk = clk;
            assign proc_rst_n = core_rst_n;
            assign count_rst_n = rst_n;
            assign proc_irq = cpu_irq_in;
            assign proc_nmi = si_nmi;
            assign bus_addr = proc_addr;
            assign bus_req = proc_req;
            assign bus_we = proc_we;
            assign bus_fetch = proc_fetch;
            assign bus_be = proc_be;
            assign bus_wdata = proc_wdata;
            assign proc_ready = bus_ready;
            assign proc_rdata = bus_rdata;
            assign bus_len = proc_len;
            assign bus_size = proc_size;
            assign bus_lo = proc_lo;
        end
    endgenerate

    // A single registered stop request bridges prepare and pause. Stop
    // after a final response or between requests. No posted write may
    // be abandoned in the request FIFO. A new request presented by
    // the stopped processor stays local until the clock enable returns.
    // The serial format carries no floating-point operation in flight,
    // and one can start on the clock the processor stops. A stop that
    // lands on one is released for the operation to finish and taken
    // again; only a stop that held is reported and scanned.
    generate if (STREAM) begin : g_cpu_stream
        reg stop_req, stopped, settled;
        (* ASYNC_REG = "TRUE" *) reg [1:0] stop_sync, quiet_sync;
        always @(posedge clk or negedge core_rst_n) begin
            if (!core_rst_n) begin
                stop_req <= 0;
                quiet_sync <= 0;
            end else begin
                stop_req <= ss_prepare || pause;
                quiet_sync <= {quiet_sync[0], settled};
            end
        end
        always @(posedge proc_clk or negedge proc_rst_n) begin
            if (!proc_rst_n) begin
                stop_sync <= 0;
                stopped <= 0;
                settled <= 0;
            end else begin
                stop_sync <= {stop_sync[0], stop_req};
                if (!stop_sync[1] || !cpu_ss_quiet) stopped <= 0;
                else if (!proc_req || (proc_ready && proc_len == 0)) stopped <= 1;
                settled <= stopped && stop_sync[1] && cpu_ss_quiet;
            end
        end
        assign cpu_stopped = stopped;
        assign cpu_quiet = quiet_sync[1];

        // Four-phase bundled-data handshake. Register the whole request
        // before crossing. Sample its fields only after synchronisation.
        // Leave a full CPU cycle for the synchronous cache read. Hold
        // the registered reply until the next transaction.
        reg request, write_q, write_cpu;
        reg [3:0] bank_q, bank_cpu;
        reg [10:0] addr_q, addr_cpu;
        reg [127:0] data_q, data_cpu, reply;
        (* ASYNC_REG = "TRUE" *) reg [1:0] req_sync, ack_sync;
        reg latch, scan, ack;
        always @(posedge clk or negedge core_rst_n) begin
            if (!core_rst_n) begin
                request <= 0;
                ack_sync <= 0;
            end else begin
                request <= ss_mem_req && ss_frozen;
                ack_sync <= {ack_sync[0], ack};
            end
        end
        always @(posedge clk) if (!request && ss_mem_req) begin
            bank_q <= ss_mem_sel;
            addr_q <= ss_mem_addr;
            data_q <= ss_mem_wd;
            write_q <= ss_mem_we;
        end
        always @(posedge proc_clk or negedge proc_rst_n) begin
            if (!proc_rst_n) begin
                req_sync <= 0;
                latch <= 0;
                scan <= 0;
                ack <= 0;
            end else begin
                req_sync <= {req_sync[0], request};
                latch <= req_sync[1];
                scan <= latch;
                ack <= scan;
            end
        end
        always @(posedge proc_clk) if (req_sync[1] && !latch) begin
            bank_cpu <= bank_q;
            addr_cpu <= addr_q;
            data_cpu <= data_q;
            write_cpu <= write_q;
        end
        wire step = settled && scan && !ack;
        wire scalar = bank_cpu == 0 && addr_cpu >= 32;
        always @(posedge proc_clk) if (step)
            reply <= scalar ? {120'd0, cpu_ss_o[7:0]} :
                     bank_cpu == 0 ? {64'd0, gpr_save_dout} :
                     bank_cpu == 1 ? {34'd0, tlb_save_dout} : cpu_aux_rd;
        assign ss_mem_ready = ack_sync[1];
        assign proc_bank = bank_cpu;
        assign proc_addr_ss = addr_cpu;
        assign proc_wd = data_cpu;
        assign proc_rd = reply;
        assign proc_write = step && write_cpu && !scalar;
        assign proc_shift = step && scalar;

        // 1677 CPU bits followed by the Count phase in an 11-bit
        // slot. Reading rotates the whole chain back into place.
        reg [10-AW:0] pad;
        wire [7:0] incoming = write_cpu ? data_cpu[7:0] : cpu_ss_o[7:0];
        wire [1687:0] rotated = {incoming, pad, count_acc, cpu_ss_o[1676:8]};
        always @(posedge proc_clk) begin
            if (!stopped) pad <= 0;
            else if (proc_shift) pad <= rotated[1687:1677+AW];
        end
        assign count_in = rotated[1677 +: AW];
        assign proc_vector = {904'd0, rotated[1676:0]};
    end else begin : g_cpu_parallel
        assign cpu_stopped = 0;
        assign cpu_quiet = 1;
        assign ss_mem_ready = 0;
        assign proc_bank = ss_mem_sel;
        assign proc_addr_ss = ss_mem_addr;
        assign proc_wd = ss_wd_g;
        assign proc_rd = 0;
        assign proc_write = mem_we;
        assign proc_shift = ss_restore;
        assign count_in = ss_i_g[SS_CACC +: AW];
        assign proc_vector = ss_i_g[SS_CPU +: SS_CPU_W];
    end endgenerate

    // PREFETCH = 2 is the pipelined front end: at the console's 62.5 MHz
    // (16 ns) it closes timing on every placement seed, where the plain
    // overlap (1) has a seed over 16 ns — see vr4300's README, "The
    // console's clock". With the caches its fetch pointer, IF/ID register
    // and branch-target buffer ride the save vector (SS_CPU_W), so a
    // restore stays clock-exact.
    vr4300 #(.COUNT_ON_STEP(0), .FPU(FPU), .CACHE(CACHE), .PREFETCH(2),
             .SS_ENABLE(SS_ENABLE), .SS_SERIAL(STREAM)) cpu (
        .clk(proc_clk), .rst_n(proc_rst_n),
        .bus_addr(proc_addr), .bus_req(proc_req), .bus_we(proc_we),
        .bus_fetch(proc_fetch), .bus_be(proc_be), .bus_wdata(proc_wdata),
        .bus_ready(proc_ready), .bus_rdata(proc_rdata),
        .bus_len(proc_len), .bus_size(proc_size), .bus_lo(proc_lo),
        // `irq` is Cause.IP6..IP2 (vr4300's header): bit 0 is IP2 (Int0, the
        // RCP's, `cpu_irq`), bit 1 IP3 (Int1, the cartridge's — nothing
        // drives it here), bit 2 IP4 (Int2, the reset button's pre-NMI). The
        // SI drives `si_pre_nmi` onto Int2 and `si_nmi` onto the NMI line;
        // both fold to zero at SI_RESET = SI_WATCHDOG = 0, so this is then
        // exactly `{4'd0, cpu_irq}` and `.nmi(1'b0)` as before.
        .irq(proc_irq), .nmi(proc_nmi), .count_tick(count_tick),
        .dbg_step(dbg_step), .dbg_trap(dbg_trap), .dbg_pc(dbg_pc),
        .dbg_reg(dbg_reg), .dbg_data(dbg_data),
        // `ce` low is the save-state pause; a restore is done with `ce`
        // low and `ss_we` high. At SS_ENABLE = 0 `ce` is the constant one
        // it used to be tied to and the restore ports are compile-time
        // dead.
        .ce(cpu_ce),
        .ss_o(cpu_ss_o), .ss_i(proc_vector), .ss_we(proc_shift),
        .gpr_save_addr(proc_addr_ss[4:0]), .gpr_save_we(ss_we_gpr),
        .gpr_save_din(proc_wd[63:0]), .gpr_save_dout(gpr_save_dout),
        .tlb_save_addr(proc_addr_ss[4:0]), .tlb_save_we(ss_we_tlb),
        .tlb_save_din(proc_wd[93:0]), .tlb_save_dout(tlb_save_dout),
        .aux_save_bank(!cpu_ce && proc_bank >= 4'd13 ? proc_bank[1:0] : 2'd0),
        .aux_save_addr(proc_addr_ss), .aux_save_we(proc_write),
        .aux_save_din(proc_wd), .aux_save_dout(cpu_aux_rd),
        .ss_quiet(cpu_ss_quiet)
    );

    // ------------------------------------------------------------------
    // The map
    // ------------------------------------------------------------------
    wire sel_ram  = (bus_addr[31:26] == 6'd0) && (bus_addr[25:20] != 6'h3F);
    wire sel_rreg = (bus_addr[31:20] == 12'h03F);
    wire sel_mi   = (bus_addr[31:20] == 12'h043);
    wire sel_vi   = (bus_addr[31:20] == 12'h044);
    wire sel_ai   = (bus_addr[31:20] == 12'h045);
    wire sel_pi   = (bus_addr[31:20] == 12'h046);
    wire sel_ri   = (bus_addr[31:20] == 12'h047);
    wire sel_si   = (bus_addr[31:20] == 12'h048);
    // 1FC0_0000-07BF is the stub and its configuration word, and
    // 07C0-07FF PIF RAM, which is the SI's.
    wire sel_pifa = (bus_addr[31:11] == 21'h03F800);
    wire sel_pif  = sel_pifa && (bus_addr[10:6] == 5'b11111);
    wire sel_boot = sel_pifa && (bus_addr[10:6] != 5'b11111);
    // The RSP's memories and registers (0400_0000-040B_FFFF) and the
    // RDP's two sets (0410_0000, 0420_0000), until they are built.
    // SP memory takes only the first half of a doubleword store
    // (n64-systemtest's "spmem: SD"): the second, which the processor
    // marks with a doubleword's size at an address with bit 2 set, is
    // answered here and goes nowhere. `n64_rsp`'s port has no wire to
    // tell it, so it is not shown the transfer at all.
    wire sp_second = bus_we && (bus_size == 2'd3) && bus_addr[2] &&
                     (bus_addr[31:20] == 12'h040) && (bus_addr[19:18] == 2'b00);
    wire sel_sp   = (RSP != 0) && (bus_addr[31:20] == 12'h040) && !sp_second;
    wire sel_dp   = (RDP != 0) && (bus_addr[31:20] == 12'h041);
    wire sel_stub = (RSP_STUB != 0) &&
                    (((RSP == 0) && (bus_addr[31:20] == 12'h040) &&
                      (bus_addr[19:18] != 2'b11)) ||
                     ((RDP == 0) && (bus_addr[31:20] == 12'h041)) ||
                     (bus_addr[31:20] == 12'h042));
    // SP_STATUS, wherever its mirrors put it.
    wire stub_sp_status = (bus_addr[31:20] == 12'h040) && (bus_addr[19:18] != 2'b00) &&
                          (bus_addr[4:2] == 3'd4);
    wire sel_cart = !bus_addr[31] &&
                    ((bus_addr >= 32'h0500_0000 && bus_addr < 32'h1FC0_0000) ||
                     (bus_addr >= 32'h1FD0_0000));

    wire        ram_ready,  mi_ready,  pi_ready,  ri_ready,  boot_ready, io_ready;
    wire [31:0] ram_rdata,  mi_rdata,  pi_rdata,  ri_rdata,  boot_rdata, io_rdata;
    wire        vi_ready,   ai_ready,  si_ready,  pif_ready,  sp_ready,  dp_ready;
    wire [31:0] vi_rdata,   ai_rdata,  si_rdata,  pif_rdata,  sp_rdata,  dp_rdata;

    // The stub for what is not built: every register reads zero and
    // drops what is written, but SP_STATUS, which reads as halted, so
    // that software waiting for the RSP to stop sees that it has.
    reg stub_ack;
    reg stub_halted;
    always @(posedge clk or negedge core_rst_n) begin
        if (!core_rst_n) begin
            stub_ack    <= 1'b0;
            stub_halted <= 1'b0;
        end else if (ss_restore) begin
            stub_ack    <= ss_i_g[SS_SACK];
            stub_halted <= ss_i_g[SS_SHLT];
        end else if (!ss_frozen) begin
            stub_ack    <= bus_req && sel_stub && !stub_ack;
            stub_halted <= stub_sp_status && !bus_we;
        end
    end
    assign ss_o[SS_SACK] = ss_on ? stub_ack    : 1'b0;
    assign ss_o[SS_SHLT] = ss_on ? stub_halted : 1'b0;

    // RDRAM's own registers: there is no Rambus device to have them.
    // The same acknowledgement drops the second half of a doubleword
    // stored to SP memory.
    reg rreg_ack;
    always @(posedge clk or negedge core_rst_n) begin
        if (!core_rst_n)     rreg_ack <= 1'b0;
        else if (ss_restore) rreg_ack <= ss_i_g[SS_RACK];
        else if (!ss_frozen) rreg_ack <= bus_req && !rreg_ack &&
                                     (sel_rreg || ((RSP != 0) && sp_second));
    end
    assign ss_o[SS_RACK] = ss_on ? rreg_ack : 1'b0;

    // The answer is chosen by who answers, not by the address. Each
    // block's ready is a register that rises only for a request it was
    // selected for, for one cycle, while the processor holds the
    // address; so at most one is high, and the address decode above is
    // on the way into the blocks and not on the way back into the
    // processor, whose own paths from here are long enough.
    assign bus_ready = ram_ready | rreg_ack | mi_ready | pi_ready |
                       ri_ready  | boot_ready | io_ready | vi_ready |
                       ai_ready  | si_ready | pif_ready | stub_ack |
                       sp_ready  | dp_ready;
    assign bus_rdata = ({32{ram_ready}}  & ram_rdata)
                     | ({32{vi_ready}}   & vi_rdata)
                     | ({32{ai_ready}}   & ai_rdata)
                     | ({32{si_ready}}   & si_rdata)
                     | ({32{pif_ready}}  & pif_rdata)
                     | ({32{sp_ready}}   & sp_rdata)
                     | ({32{dp_ready}}   & dp_rdata)
                     | {31'd0, stub_ack && stub_halted}
                     | ({32{mi_ready}}   & mi_rdata)
                     | ({32{pi_ready}}   & pi_rdata)
                     | ({32{ri_ready}}   & ri_rdata)
                     | ({32{boot_ready}} & boot_rdata)
                     | ({32{io_ready}}   & io_rdata);

    // ------------------------------------------------------------------
    // RDRAM and its clients, in docs/n64.md §3.3's order of priority:
    // VI, AI, RDP, RSP, PI, SI, the processor.
    // ------------------------------------------------------------------
    localparam NP = 7;
    localparam P_VI = 0, P_AI = 1, P_DP = 2, P_SP = 3, P_PI = 4, P_SI = 5, P_CPU = 6;

    wire [NP-1:0]    r_cmd_valid, r_cmd_ready, r_cmd_we;
    wire [NP*22-1:0] r_cmd_addr;
    wire [NP*4-1:0]  r_cmd_len;
    wire [NP-1:0]    r_wr_valid, r_wr_ready;
    wire [NP*18-1:0] r_wr_data;
    wire [NP*2-1:0]  r_wr_be;
    wire [NP-1:0]    r_rd_valid, r_rd_last;
    wire [NP*18-1:0] r_rd_data;

    wire        c_cmd_valid, c_cmd_we, c_wr_valid;
    wire [21:0] c_cmd_addr;
    wire [3:0]  c_cmd_len;
    wire [17:0] c_wr_data;
    wire [1:0]  c_wr_be;
    wire        p_cmd_valid, p_cmd_we, p_wr_valid;
    wire [21:0] p_cmd_addr;
    wire [3:0]  p_cmd_len;
    wire [17:0] p_wr_data;
    wire [1:0]  p_wr_be;

    wire        v_cmd_valid, a_cmd_valid, v_cmd_nine;
    wire [21:0] v_cmd_addr,  a_cmd_addr;
    wire [3:0]  v_cmd_len,   a_cmd_len;
    wire        q_cmd_valid, q_cmd_we, q_wr_valid;
    wire [21:0] q_cmd_addr;
    wire [3:0]  q_cmd_len;
    wire [17:0] q_wr_data;
    wire [1:0]  q_wr_be;

    wire        s_cmd_valid_sp, s_cmd_we_sp, s_wr_valid_sp;
    wire [21:0] s_cmd_addr_sp;
    wire [3:0]  s_cmd_len_sp;
    wire [17:0] s_wr_data_sp;
    wire [1:0]  s_wr_be_sp;

    wire        d_cmd_valid, d_cmd_nine, d_cmd_we, d_wr_valid;
    wire [21:0] d_cmd_addr;
    wire [3:0]  d_cmd_len;
    wire [17:0] d_wr_data;
    wire [1:0]  d_wr_be;

    // Port 6 first: the processor, SI, PI, the RSP, the RDP, AI, VI.
    assign r_cmd_valid = {c_cmd_valid, q_cmd_valid, p_cmd_valid, s_cmd_valid_sp,
                          d_cmd_valid, a_cmd_valid, v_cmd_valid};
    assign r_cmd_we    = {c_cmd_we,    q_cmd_we,    p_cmd_we,    s_cmd_we_sp,
                          d_cmd_we,    1'b0,        1'b0};
    assign r_cmd_addr  = {c_cmd_addr,  q_cmd_addr,  p_cmd_addr,  s_cmd_addr_sp,
                          d_cmd_addr,  a_cmd_addr,  v_cmd_addr};
    assign r_cmd_len   = {c_cmd_len,   q_cmd_len,   p_cmd_len,   s_cmd_len_sp,
                          d_cmd_len,   a_cmd_len,   v_cmd_len};
    assign r_wr_valid  = {c_wr_valid,  q_wr_valid,  p_wr_valid,  s_wr_valid_sp,
                          d_wr_valid,  2'd0};
    assign r_wr_data   = {c_wr_data,   q_wr_data,   p_wr_data,   s_wr_data_sp,
                          d_wr_data,   36'd0};
    assign r_wr_be     = {c_wr_be,     q_wr_be,     p_wr_be,     s_wr_be_sp,
                          d_wr_be,     4'd0};

    wire        over_range;
    wire        mi_rep, mi_rep_used;
    wire [6:0]  mi_rep_count;
    wire        m_cmd_valid, m_cmd_ready, m_cmd_we;
    wire [23:0] m_cmd_addr;
    wire [3:0]  m_cmd_len;
    wire        m_wr_valid, m_wr_ready;
    wire [15:0] m_wr_data;
    wire [1:0]  m_wr_be;
    wire        m_rd_valid, m_rd_last;
    wire [15:0] m_rd_data;

    n64_rdram #(
        .NPORTS(NP), .EXPANSION(EXPANSION),
        // The ninth bits are the RDP's to write and read and the VI's
        // to read; nobody else sees them.
        .NINTH_WR(1 << P_DP), .NINTH_RD((1 << P_DP) | (1 << P_VI)),
        .NINTH_BASE(NINTH_AT),
        .CPU_BYPASS(CPU_BYPASS),
        .SS_ENABLE(SS_ENABLE)
    ) rdram (
        .clk(clk), .rst_n(core_rst_n),
        .ss_o(rdram_ss_o), .ss_i(rdram_ss_i), .ss_we(core_we),
        .cmd_valid(r_cmd_valid), .cmd_ready(r_cmd_ready), .cmd_we(r_cmd_we),
        .cmd_addr(r_cmd_addr), .cmd_len(r_cmd_len),
        // Each extra read of the ninth bits costs a second SDRAM burst.
        .cmd_nine({4'b0000, d_cmd_nine, 1'b0, v_cmd_nine}),
        .wr_valid(r_wr_valid), .wr_ready(r_wr_ready),
        .wr_data(r_wr_data), .wr_be(r_wr_be),
        .rd_valid(r_rd_valid), .rd_data(r_rd_data), .rd_last(r_rd_last),
        .m_cmd_valid(m_cmd_valid), .m_cmd_ready(m_cmd_ready), .m_cmd_we(m_cmd_we),
        .m_cmd_addr(m_cmd_addr), .m_cmd_len(m_cmd_len),
        .m_wr_valid(m_wr_valid), .m_wr_ready(m_wr_ready),
        .m_wr_data(m_wr_data), .m_wr_be(m_wr_be),
        .m_rd_valid(m_rd_valid), .m_rd_data(m_rd_data), .m_rd_last(m_rd_last),
        .reg_req(bus_req && sel_ri), .reg_we(bus_we), .reg_addr(bus_addr[19:2]),
        .reg_wdata(bus_wdata), .reg_ready(ri_ready), .reg_rdata(ri_rdata),
        .over_range(over_range)
    );

    wire        u_cmd_valid, u_cmd_ready, u_cmd_we;
    wire [21:0] u_cmd_addr;
    wire [3:0]  u_cmd_len;
    wire        u_rd_valid, u_rd_last;
    wire [17:0] u_rd_data;
    wire        u_rd_pair;
    wire [15:0] u_rd_lo;
    wire        l2_hit, l2_miss;
    localparam FAST_RAM = CACHE != 0;
    wire ram_idle, vi_idle;

    n64_rdram_cpu #(
        .BUFFER_LINES(FAST_RAM ? BUFFER_LINES : 0),
        .PAIR_READS(FAST_RAM && L2 != 0)
    ) ram (
        .clk(clk), .rst_n(core_rst_n),
        .ss_idle(ram_idle), .req(bus_req && sel_ram && !ss_frozen), .we(bus_we), .addr(bus_addr[25:2]),
        .len(bus_len),
        .be(bus_be), .wdata(bus_wdata), .ready(ram_ready), .rdata(ram_rdata),
        .over(over_range),
        // MI's repeat mode is armed in `n64_mi` and done here.
        .dword(bus_size == 2'd3), .rep(mi_rep), .rep_count(mi_rep_count),
        .rep_used(mi_rep_used),
        .cmd_valid(u_cmd_valid), .cmd_ready(u_cmd_ready), .cmd_we(u_cmd_we),
        .cmd_addr(u_cmd_addr), .cmd_len(u_cmd_len),
        .wr_valid(c_wr_valid), .wr_ready(r_wr_ready[P_CPU]),
        .wr_data(c_wr_data), .wr_be(c_wr_be),
        .rd_valid(u_rd_valid), .rd_data(u_rd_data),
        .rd_last(u_rd_last), .rd_pair(u_rd_pair), .rd_lo(u_rd_lo)
    );

    // The grant is one-hot. Invalidate at this ordering point, before
    // any write data is transferred. Include the CPU itself so uncached
    // aliases, explicit writebacks and MI repeats invalidate both banks.
    generate
    if (FAST_RAM && L2 != 0) begin : g_l2
        wire [NP-1:0] writes = r_cmd_valid & r_cmd_ready & r_cmd_we;
        wire [21:0] snoop_addr = ({22{writes[P_CPU]}} & c_cmd_addr)
                               | ({22{writes[P_SI]}}  & q_cmd_addr)
                               | ({22{writes[P_PI]}}  & p_cmd_addr)
                               | ({22{writes[P_SP]}}  & s_cmd_addr_sp)
                               | ({22{writes[P_DP]}}  & d_cmd_addr);
        wire [3:0] snoop_len = ({4{writes[P_CPU]}} & c_cmd_len)
                             | ({4{writes[P_SI]}}  & q_cmd_len)
                             | ({4{writes[P_PI]}}  & p_cmd_len)
                             | ({4{writes[P_SP]}}  & s_cmd_len_sp)
                             | ({4{writes[P_DP]}}  & d_cmd_len);
        // L2 has only clean copies. Discard them on every snapshot
        // before a restored main memory can be read. Register the
        // request so a combinational pause cannot glitch reset.
        reg flush;
        always @(posedge clk) flush <= ss_frozen;
        n64_l2 #(.EXPANSION(EXPANSION)) l2 (
            .clk(clk), .rst_n(core_rst_n && (!ss_on || !flush)),
            .cmd_valid(u_cmd_valid), .cmd_ready(u_cmd_ready), .cmd_we(u_cmd_we),
            .cmd_addr(u_cmd_addr), .cmd_len(u_cmd_len),
            .rd_valid(u_rd_valid), .rd_data(u_rd_data), .rd_last(u_rd_last),
            .rd_pair(u_rd_pair), .rd_lo(u_rd_lo),
            .m_cmd_valid(c_cmd_valid), .m_cmd_ready(r_cmd_ready[P_CPU]), .m_cmd_we(c_cmd_we),
            .m_cmd_addr(c_cmd_addr), .m_cmd_len(c_cmd_len),
            .m_rd_valid(r_rd_valid[P_CPU]), .m_rd_data(r_rd_data[P_CPU * 18 +: 18]),
            .m_rd_last(r_rd_last[P_CPU]),
            .snoop_valid(|writes), .snoop_addr(snoop_addr), .snoop_len(snoop_len),
            .hit(l2_hit), .miss(l2_miss)
        );
    end else begin : g_direct
        assign c_cmd_valid = u_cmd_valid;
        assign c_cmd_we    = u_cmd_we;
        assign c_cmd_addr  = u_cmd_addr;
        assign c_cmd_len   = u_cmd_len;
        assign u_cmd_ready = r_cmd_ready[P_CPU];
        assign u_rd_valid  = r_rd_valid[P_CPU];
        assign u_rd_data   = r_rd_data[P_CPU * 18 +: 18];
        assign u_rd_last   = r_rd_last[P_CPU];
        assign u_rd_pair   = 1'b0;
        assign u_rd_lo     = 16'd0;
        assign l2_hit      = 1'b0;
        assign l2_miss     = 1'b0;
    end
    endgenerate

    // ------------------------------------------------------------------
    // MI
    // ------------------------------------------------------------------
    wire pi_irq, vi_irq, ai_irq, si_irq, sp_irq, dp_irq;
    wire dp_clear;

    n64_mi #(.SS_ENABLE(SS_ENABLE)) mi (
        .clk(clk), .rst_n(core_rst_n),
        .ss_o(mi_ss_o), .ss_i(mi_ss_i), .ss_we(core_we),
        .reg_req(bus_req && sel_mi), .reg_we(bus_we), .reg_addr(bus_addr[19:2]),
        .reg_wdata(bus_wdata), .reg_ready(mi_ready), .reg_rdata(mi_rdata),
        // SP, SI, AI, VI, PI, DP.
        .irq_in({dp_irq, pi_irq, vi_irq, ai_irq, si_irq, sp_irq}),
        .cpu_irq(cpu_irq), .dp_clear(dp_clear),
        .rep(mi_rep), .rep_count(mi_rep_count), .rep_used(mi_rep_used)
    );

    // ------------------------------------------------------------------
    // The RSP and the RDP. The RSP's COP0 8 to 15 are the RDP's command
    // registers, which it reaches through `dp_*`; the RDP has them on a
    // second port beside the processor's.
    // ------------------------------------------------------------------
    wire        rsp_dp_req, rsp_dp_we, rsp_dp_ready;
    wire [2:0]  rsp_dp_addr;
    wire [31:0] rsp_dp_wdata, rsp_dp_rdata;
    // The DP can fetch command words from SP DMEM. Only this address
    // wraps at 4 KiB. DPC_CURRENT and DPC_END retain the high bits.
    wire        xbus_req, xbus_ready;
    wire [11:3] xbus_addr;
    wire [63:0] xbus_data;

    generate
        if (RSP != 0) begin : g_rsp
            n64_rsp #(.SS_SYNC(SS_SYNC), .SS_ENABLE(SS_ENABLE)) rsp (
                .clk(clk), .rst_n(core_rst_n),
                .ss_o(rsp_ss_o), .ss_i(rsp_ss_i), .ss_we(core_we),
                .ss_imem_addr(ss_mem_addr[9:0]), .ss_imem_we(ss_we_imem),
                .ss_imem_wd(ss_wd_g[31:0]), .ss_imem_rd(rsp_imem_rd),
                .ss_dmem_addr(ss_mem_addr[9:0]), .ss_dmem_we(ss_we_dmem),
                .ss_dmem_wd(ss_wd_g[31:0]), .ss_dmem_rd(rsp_dmem_rd),
                .ss_regs_addr(ss_mem_addr[4:0]), .ss_regs_we(ss_we_regs),
                .ss_regs_din(ss_wd_g[31:0]), .ss_regs_dout(rsp_regs_dout),
                .ss_vreg_addr(ss_mem_addr[4:0]), .ss_vreg_we(ss_we_vreg),
                .ss_vreg_din(ss_wd_g[127:0]), .ss_vreg_dout(rsp_vreg_dout),
                .reg_req(bus_req && sel_sp), .reg_we(bus_we),
                .reg_addr(bus_addr[19:2]), .reg_wdata(bus_wdata),
                .reg_ready(sp_ready), .reg_rdata(sp_rdata), .irq(sp_irq),
                .dp_req(rsp_dp_req), .dp_we(rsp_dp_we), .dp_addr(rsp_dp_addr),
                .dp_wdata(rsp_dp_wdata),
                .dp_ready(rsp_dp_ready), .dp_rdata(rsp_dp_rdata),
                .cmd_valid(s_cmd_valid_sp), .cmd_ready(r_cmd_ready[P_SP]),
                .cmd_we(s_cmd_we_sp), .cmd_addr(s_cmd_addr_sp),
                .cmd_len(s_cmd_len_sp),
                .wr_valid(s_wr_valid_sp), .wr_ready(r_wr_ready[P_SP]),
                .wr_data(s_wr_data_sp), .wr_be(s_wr_be_sp),
                .rd_valid(r_rd_valid[P_SP]), .rd_data(r_rd_data[P_SP * 18 +: 18]),
                .rd_last(r_rd_last[P_SP]),
                .xbus_req(xbus_req), .xbus_addr(xbus_addr),
                .xbus_ready(xbus_ready), .xbus_data(xbus_data),
                .dbg_step(), .dbg_pc(), .dbg_reg(), .dbg_data()
            );
        end else begin : g_no_rsp
            // Without an SP there is no DMEM. Answer with a no-op.
            assign xbus_ready     = 1'b1;
            assign xbus_data      = 64'd0;
            assign rsp_ss_o       = {SS_RSP_W{1'b0}};
            assign rsp_imem_rd    = 32'd0;
            assign rsp_dmem_rd    = 32'd0;
            assign rsp_regs_dout  = 32'd0;
            assign rsp_vreg_dout  = 128'd0;
            assign sp_ready       = 1'b0;
            assign sp_rdata       = 32'd0;
            assign sp_irq         = 1'b0;
            assign rsp_dp_req     = 1'b0;
            assign rsp_dp_we      = 1'b0;
            assign rsp_dp_addr    = 3'd0;
            assign rsp_dp_wdata   = 32'd0;
            assign s_cmd_valid_sp = 1'b0;
            assign s_cmd_we_sp    = 1'b0;
            assign s_cmd_addr_sp  = 22'd0;
            assign s_cmd_len_sp   = 4'd0;
            assign s_wr_valid_sp  = 1'b0;
            assign s_wr_data_sp   = 18'd0;
            assign s_wr_be_sp     = 2'd0;
        end

        if (RDP != 0) begin : g_rdp
            n64_rdp #(.SS_SYNC(SS_SYNC), .SS_ENABLE(SS_ENABLE), .PARALLEL_TAPS(PARALLEL_TAPS)) rdp (
                .clk(clk), .rst_n(core_rst_n),
                .ss_o(rdp_ss_o), .ss_i(rdp_ss_i), .ss_we(core_we),
                .ss_tmem_addr(ss_mem_addr[9:0]), .ss_tmem_we(ss_we_tmem),
                .ss_tmem_wd(ss_wd_g[47:0]), .ss_tmem_rd(rdp_tmem_rd),
                .ss_tile_addr(ss_mem_addr[2:0]), .ss_tile_we(ss_we_tile),
                .ss_tile_wd(ss_wd_g[94:0]), .ss_tile_rd(rdp_tile_rd),
                .ss_buf_addr(ss_mem_addr[3:0]), .ss_buf_we(ss_we_buf),
                .ss_buf_wd(ss_wd_g[116:0]), .ss_buf_rd(rdp_buf_rd),
                .ss_tex_addr(ss_mem_addr[5:0]), .ss_tex_we(ss_we_tex),
                .ss_tex_wd(ss_wd_g[33:0]), .ss_tex_rd(rdp_tex_rd),
                .reg_req(bus_req && sel_dp), .reg_we(bus_we),
                .reg_addr(bus_addr[19:2]), .reg_wdata(bus_wdata),
                .reg_ready(dp_ready), .reg_rdata(dp_rdata), .irq(dp_irq),
                .dp_clear(dp_clear),
                .dp_req(rsp_dp_req), .dp_we(rsp_dp_we), .dp_addr(rsp_dp_addr),
                .dp_wdata(rsp_dp_wdata),
                .dp_ready(rsp_dp_ready), .dp_rdata(rsp_dp_rdata),
                .xbus_req(xbus_req), .xbus_addr(xbus_addr),
                .xbus_ready(xbus_ready), .xbus_data(xbus_data),
                .cmd_valid(d_cmd_valid), .cmd_ready(r_cmd_ready[P_DP]),
                .cmd_nine(d_cmd_nine),
                .cmd_we(d_cmd_we), .cmd_addr(d_cmd_addr), .cmd_len(d_cmd_len),
                .wr_valid(d_wr_valid), .wr_ready(r_wr_ready[P_DP]),
                .wr_data(d_wr_data), .wr_be(d_wr_be),
                .rd_valid(r_rd_valid[P_DP]), .rd_data(r_rd_data[P_DP * 18 +: 18]),
                .rd_last(r_rd_last[P_DP]),
                .busy()
            );
        end else begin : g_no_rdp
            assign xbus_req   = 1'b0;
            assign xbus_addr  = 9'd0;
            assign rdp_ss_o   = {SS_RDP_W{1'b0}};
            assign rdp_tmem_rd = 48'd0;
            assign rdp_tile_rd = 95'd0;
            assign rdp_buf_rd  = 117'd0;
            assign rdp_tex_rd  = 34'd0;
            // Nothing behind the RSP's port: zero on a read, a write
            // dropped.
            reg dp_ack;
            always @(posedge clk or negedge core_rst_n) begin
                if (!core_rst_n) dp_ack <= 1'b0;
                else             dp_ack <= rsp_dp_req && !dp_ack;
            end
            assign rsp_dp_ready = dp_ack;
            assign rsp_dp_rdata = 32'd0;
            assign dp_ready     = 1'b0;
            assign dp_rdata     = 32'd0;
            assign dp_irq       = 1'b0;
            assign d_cmd_valid  = 1'b0;
            assign d_cmd_nine   = 1'b0;
            assign d_cmd_we     = 1'b0;
            assign d_cmd_addr   = 22'd0;
            assign d_cmd_len    = 4'd0;
            assign d_wr_valid   = 1'b0;
            assign d_wr_data    = 18'd0;
            assign d_wr_be      = 2'd0;
        end
    endgenerate

    // ------------------------------------------------------------------
    // VI, AI, SI
    // ------------------------------------------------------------------

    n64_vi #(.SS_SYNC(SS_SYNC), .SS_ENABLE(SS_ENABLE), .FILTER(VI_FILTER), .READ_AHEAD(VI_READ_AHEAD)) vi (
        .clk(clk), .rst_n(core_rst_n), .vclk_en(vclk_en),
        .ss_idle(vi_idle), .ss_o(vi_ss_o), .ss_i(vi_ss_i), .ss_we(core_we),
        .ss_lbuf_addr(ss_mem_addr[10:0]), .ss_lbuf_we(ss_we_lbuf),
        .ss_lbuf_wd(ss_wd_g[23:0]), .ss_lbuf_rd(vi_lbuf_rd),
        .reg_req(bus_req && sel_vi), .reg_we(bus_we), .reg_addr(bus_addr[19:2]),
        .reg_wdata(bus_wdata), .reg_ready(vi_ready), .reg_rdata(vi_rdata),
        .irq(vi_irq),
        .cmd_valid(v_cmd_valid), .cmd_ready(r_cmd_ready[P_VI]),
        .cmd_addr(v_cmd_addr), .cmd_len(v_cmd_len), .cmd_nine(v_cmd_nine),
        .rd_valid(r_rd_valid[P_VI]), .rd_data(r_rd_data[P_VI * 18 +: 18]),
        .rd_last(r_rd_last[P_VI]),
        .vid_valid(vid_valid), .vid_r(vid_r), .vid_g(vid_g), .vid_b(vid_b),
        .vid_hsync(vid_hsync), .vid_vsync(vid_vsync), .vid_frame(vid_frame),
        .vid_field(vid_field), .late(vi_late)
    );

    n64_ai #(.SS_ENABLE(SS_ENABLE)) ai (
        .clk(clk), .rst_n(core_rst_n), .vclk_en(vclk_en),
        .ss_o(ai_ss_o), .ss_i(ai_ss_i), .ss_we(core_we),
        .reg_req(bus_req && sel_ai), .reg_we(bus_we), .reg_addr(bus_addr[19:2]),
        .reg_wdata(bus_wdata), .reg_ready(ai_ready), .reg_rdata(ai_rdata),
        .irq(ai_irq),
        .cmd_valid(a_cmd_valid), .cmd_ready(r_cmd_ready[P_AI]),
        .cmd_addr(a_cmd_addr), .cmd_len(a_cmd_len),
        .rd_valid(r_rd_valid[P_AI]), .rd_data(r_rd_data[P_AI * 18 +: 18]),
        .rd_last(r_rd_last[P_AI]),
        .aud_valid(aud_valid), .aud_l(aud_l), .aud_r(aud_r)
    );

    wire rom_lock;

    n64_si #(
        .SS_ENABLE(SS_ENABLE),
        .PAD2(PAD2), .EEPROM(EEPROM), .RTC(RTC), .CPAK(CPAK),
        // The reset button and the boot watchdog, off by default.
        .RESET(SI_RESET), .WATCHDOG(SI_WATCHDOG), .WD_CYCLES(WD_CYCLES)
    ) si (
        .clk(clk), .rst_n(core_rst_n),
        .ss_o(si_ss_o), .ss_i(si_ss_i), .ss_we(core_we),
        .ss_pif_addr(ss_mem_addr[5:0]), .ss_pif_we(ss_we_pif),
        .ss_pif_wd(ss_wd_g[7:0]), .ss_pif_rd(si_pif_rd),
        .reg_req(bus_req && sel_si), .reg_we(bus_we), .reg_addr(bus_addr[19:2]),
        .reg_wdata(bus_wdata), .reg_ready(si_ready), .reg_rdata(si_rdata),
        .irq(si_irq),
        .pif_req(bus_req && sel_pif), .pif_we(bus_we), .pif_addr(bus_addr[5:2]),
        .pif_wdata(bus_wdata), .pif_ready(pif_ready), .pif_rdata(pif_rdata),
        .rom_lock(rom_lock),
        // The reset button and the PIF's pre-NMI (INT2) and NMI from it.
        // Both outputs fold to zero at SI_RESET = SI_WATCHDOG = 0.
        .reset_btn(reset_btn), .pre_nmi(si_pre_nmi), .nmi(si_nmi),
        .cmd_valid(q_cmd_valid), .cmd_ready(r_cmd_ready[P_SI]), .cmd_we(q_cmd_we),
        .cmd_addr(q_cmd_addr), .cmd_len(q_cmd_len),
        .wr_valid(q_wr_valid), .wr_ready(r_wr_ready[P_SI]),
        .wr_data(q_wr_data), .wr_be(q_wr_be),
        .rd_valid(r_rd_valid[P_SI]), .rd_data(r_rd_data[P_SI * 18 +: 18]),
        .rd_last(r_rd_last[P_SI]),
        .pad_present(pad_present), .pad_buttons(pad_buttons),
        .pad_x(pad_x), .pad_y(pad_y),
        // The second controller's wires, carried out to the console's
        // own `pad2_*` ports. `n64_si` reads them only when `PAD2` is
        // set and prunes them otherwise, so at the default they fold
        // away and the console is byte-for-byte the one without them.
        .pad2_present(pad2_present), .pad2_buttons(pad2_buttons),
        .pad2_x(pad2_x), .pad2_y(pad2_y)
    );

    // ------------------------------------------------------------------
    // PI and the cartridge
    // ------------------------------------------------------------------
    wire        cart_req, cart_we, cart_ready, cart_none;
    wire [31:1] cart_addr;
    wire [15:0] cart_wdata, cart_rdata;

    n64_pi #(.SS_ENABLE(SS_ENABLE)) pi (
        .clk(clk), .rst_n(core_rst_n),
        .ss_o(pi_ss_o), .ss_i(pi_ss_i), .ss_we(core_we),
        .ss_buf_addr(ss_mem_addr[5:0]), .ss_buf_we(ss_we_pibuf),
        .ss_buf_wd(ss_wd_g[15:0]), .ss_buf_rd(pi_buf_rd),
        .reg_req(bus_req && sel_pi), .reg_we(bus_we), .reg_addr(bus_addr[19:2]),
        .reg_wdata(bus_wdata), .reg_ready(pi_ready), .reg_rdata(pi_rdata),
        .irq(pi_irq),
        .io_req(bus_req && sel_cart), .io_we(bus_we), .io_addr(bus_addr[31:2]),
        .io_odd(bus_lo[1]),
        .io_wdata(bus_wdata), .io_ready(io_ready), .io_rdata(io_rdata),
        .cmd_valid(p_cmd_valid), .cmd_ready(r_cmd_ready[P_PI]), .cmd_we(p_cmd_we),
        .cmd_addr(p_cmd_addr), .cmd_len(p_cmd_len),
        .wr_valid(p_wr_valid), .wr_ready(r_wr_ready[P_PI]),
        .wr_data(p_wr_data), .wr_be(p_wr_be),
        .rd_valid(r_rd_valid[P_PI]), .rd_data(r_rd_data[P_PI * 18 +: 18]),
        .rd_last(r_rd_last[P_PI]),
        .cart_req(cart_req), .cart_we(cart_we), .cart_addr(cart_addr),
        .cart_wdata(cart_wdata), .cart_ready(cart_ready), .cart_none(cart_none),
        .cart_rdata(cart_rdata)
    );

    wire        k_cmd_valid, k_cmd_ready, k_rd_valid;
    wire        cart_idle;
    wire        k_cmd_we, k_wr_valid, k_wr_ready, k_rd_last;
    wire [23:0] k_cmd_addr;
    wire [3:0]  k_cmd_len;
    wire [15:0] k_wr_data;
    wire [15:0] k_rd_data;

    // The cartridge bus between the block-device mux (if any) and the ROM
    // cartridge. At BLKDEV = 0 it is the PI's `cart_*` bus unchanged.
    wire        cc_req, cc_we, cc_ready, cc_none;
    wire [31:1] cc_addr;
    wire [15:0] cc_wdata, cc_rdata;

    // The optional block device on the cartridge bus. At the default
    // BLKDEV = 0 the PI's bus reaches the ROM cart directly and the `blk_*`
    // port ties off, so the console is byte-for-byte the one without it; at
    // 1 `n64_blkdev` claims the 13FE_0000 window and answers it, and every
    // other address falls through to the ROM cart, which never sees that
    // window and keeps its ROM, IS-Viewer and open-bus behaviour unchanged.
    // `n64_blkdev` is named only in the branch BLKDEV selects, so the
    // default build does not need the file.
    generate
    if (BLKDEV == 0) begin : g_no_blk
        assign cc_req     = cart_req;
        assign cc_we      = cart_we;
        assign cc_addr    = cart_addr;
        assign cc_wdata   = cart_wdata;
        assign cart_ready = cc_ready;
        assign cart_none  = cc_none;
        assign cart_rdata = cc_rdata;

        assign blk_req    = 1'b0;
        assign blk_lba    = 32'd0;
        assign blk_count  = 8'd0;
        assign blk_write  = 1'b0;
        assign blk_wdata  = 8'd0;
        assign blk_wvalid = 1'b0;
        assign blk_rready = 1'b0;
    end else begin : g_blk
        wire        in_blk = (cart_addr[31:16] == 16'h13FE);
        wire        blk_cready;
        wire [15:0] blk_crdata;

        assign cc_req   = cart_req && !in_blk;
        assign cc_we    = cart_we;
        assign cc_addr  = cart_addr;
        assign cc_wdata = cart_wdata;

        n64_blkdev #(.BLOCKS(BLK_BLOCKS)) blkdev (
            .clk(clk), .rst_n(core_rst_n),
            .cart_req(cart_req && in_blk), .cart_we(cart_we),
            .cart_addr(cart_addr), .cart_wdata(cart_wdata),
            .cart_ready(blk_cready), .cart_rdata(blk_crdata),
            .blk_req(blk_req), .blk_lba(blk_lba), .blk_count(blk_count),
            .blk_write(blk_write), .blk_ack(blk_ack),
            .blk_wdata(blk_wdata), .blk_wvalid(blk_wvalid),
            .blk_wready(blk_wready), .blk_rdata(blk_rdata),
            .blk_rvalid(blk_rvalid), .blk_rready(blk_rready),
            .blk_done(blk_done), .blk_err(blk_err)
        );

        assign cart_ready = in_blk ? blk_cready : cc_ready;
        assign cart_none  = in_blk ? 1'b0       : cc_none;
        assign cart_rdata = in_blk ? blk_crdata : cc_rdata;
    end
    endgenerate

    // The cartridge bus between the save-chip mux (if any) and the ROM
    // cartridge. With no save chip it is the block-device mux's `cc_*` bus
    // unchanged.
    wire        cs_req, cs_we, cs_ready, cs_none;
    wire [31:1] cs_addr;
    wire [15:0] cs_wdata, cs_rdata;

    // The domain-2 save chip: the SRAM (`n64_cartsave`), the FlashRAM
    // (`n64_cartflash`), or neither. One selector, because a cartridge
    // carries at most one such chip on domain 2 — the two never coexist. At
    // the default (both sizes 0) the bus reaches the ROM cart directly and
    // the core is byte-for-byte the one without a save chip, exactly as the
    // block-device mux above leaves the ROM cart untouched when off. When a
    // chip is fitted it claims the domain-2 window from 0x0800_0000 (its own
    // size in kibibytes, on the halfword cartridge address — `cart_addr` is
    // the byte address with bit 0 dropped) and answers it, and every other
    // address falls through to the ROM cart, which never sees the window; the
    // chip decodes the same window itself, the way the block-device mux
    // routes its 13FE window. Each device is named only in the branch its
    // size parameter selects, so the default build needs neither file.
    //
    // Fitting both chips at once describes a cartridge that cannot exist; the
    // `g_two_save_chips` branch makes it an elaboration error rather than
    // silently letting one win.
    generate
    if (SAVE_KIB > 0 && FLASH_KIB > 0) begin : g_two_save_chips
        // A domain-2 cartridge has one save chip, not both. A zero-size array
        // stops elaboration here with "dimension size must be positive",
        // pointing at this declaration. (An instance of an undeclared module
        // only warns and becomes a black box in the sim/elaborate path, so it
        // would not catch this; a bad array dimension is a hard error.)
        reg a_domain2_cartridge_has_at_most_one_save_chip [0];
    end else if (SAVE_KIB > 0) begin : g_save
        localparam [31:1] SAVE_LO = 31'h0400_0000;             // 0x0800_0000 >> 1
        localparam [31:1] SAVE_HI = SAVE_LO + SAVE_KIB * 512;  // exclusive, halfwords
        wire        in_save = (cc_addr >= SAVE_LO) && (cc_addr < SAVE_HI);
        wire        sv_ready, sv_none;
        wire [15:0] sv_rdata;

        assign cs_req   = cc_req && !in_save;
        assign cs_we    = cc_we;
        assign cs_addr  = cc_addr;
        assign cs_wdata = cc_wdata;

        n64_cartsave #(.SAVE_KIB(SAVE_KIB)) save (
            .clk(clk), .rst_n(core_rst_n),
            .cart_req(cc_req && in_save), .cart_we(cc_we),
            .cart_addr(cc_addr), .cart_wdata(cc_wdata),
            .cart_ready(sv_ready), .cart_none(sv_none), .cart_rdata(sv_rdata)
        );

        assign cc_ready = in_save ? sv_ready : cs_ready;
        assign cc_none  = in_save ? sv_none  : cs_none;
        assign cc_rdata = in_save ? sv_rdata : cs_rdata;
    end else if (FLASH_KIB > 0) begin : g_flash
        // The FlashRAM window is the same 0x0800_0000 base, FLASH_KIB
        // kibibytes wide; its command register at 0x0801_0000 is inside that
        // window (a 128 KiB part spans 0x0800_0000..0x0802_0000), so routing
        // the whole window to `n64_cartflash` hands it both the array and the
        // register, which it decodes apart itself.
        localparam [31:1] FLASH_LO = 31'h0400_0000;              // 0x0800_0000 >> 1
        localparam [31:1] FLASH_HI = FLASH_LO + FLASH_KIB * 512; // exclusive, halfwords
        wire        in_flash = (cc_addr >= FLASH_LO) && (cc_addr < FLASH_HI);
        wire        fl_ready, fl_none;
        wire [15:0] fl_rdata;

        assign cs_req   = cc_req && !in_flash;
        assign cs_we    = cc_we;
        assign cs_addr  = cc_addr;
        assign cs_wdata = cc_wdata;

        n64_cartflash #(.FLASH_KIB(FLASH_KIB)) flash (
            .clk(clk), .rst_n(core_rst_n),
            .cart_req(cc_req && in_flash), .cart_we(cc_we),
            .cart_addr(cc_addr), .cart_wdata(cc_wdata),
            .cart_ready(fl_ready), .cart_none(fl_none), .cart_rdata(fl_rdata)
        );

        assign cc_ready = in_flash ? fl_ready : cs_ready;
        assign cc_none  = in_flash ? fl_none  : cs_none;
        assign cc_rdata = in_flash ? fl_rdata : cs_rdata;
    end else begin : g_no_save
        assign cs_req   = cc_req;
        assign cs_we    = cc_we;
        assign cs_addr  = cc_addr;
        assign cs_wdata = cc_wdata;
        assign cc_ready = cs_ready;
        assign cc_none  = cs_none;
        assign cc_rdata = cs_rdata;
    end
    endgenerate

    // The ROM cartridge, chosen by ROM_SOURCE. At the default 0 it is
    // `n64_cart` on SDRAM client port 1, exactly as before, and the SD
    // pins are tied off; at 1 it is `n64_cart_sd` with an `sd_host`, the
    // SDRAM ROM port left idle. `n64_cart_sd` and `sd_host` are only named
    // in the branch ROM_SOURCE selects, so the default build needs neither
    // file.
    generate
    if (ROM_SOURCE == 0) begin : g_rom_sdram
        n64_cart cart (
            .ss_idle(cart_idle),
            .clk(clk), .rst_n(core_rst_n),
            .cart_req(cs_req && !ss_frozen), .cart_we(cs_we), .cart_addr(cs_addr),
            .cart_wdata(cs_wdata), .cart_ready(cs_ready),
            .cart_none(cs_none), .cart_rdata(cs_rdata),
            .s_cmd_valid(k_cmd_valid), .s_cmd_ready(k_cmd_ready),
            .s_cmd_addr(k_cmd_addr), .s_rd_valid(k_rd_valid),
            .s_rd_data(k_rd_data),
            .text_valid(text_valid), .text_data(text_data),
            .text_ready(text_ready)
        );
        assign k_cmd_we   = 1'b0;
        assign k_cmd_len  = 4'd0;
        assign k_wr_valid = 1'b0;
        assign k_wr_data  = 16'd0;
        assign sd_clk    = 1'b0;
        assign sd_cmd_o  = 1'b1;
        assign sd_cmd_oe = 1'b0;
    end else begin : g_rom_sd
        // At 1 the SDRAM's ROM client port is unused — `n64_cart_sd` ties
        // it off and its command never fires; at 2 it is the cache's.
        // Between `n64_cart_sd`'s extent reader and `sd_host`.
        wire                hc_valid, hc_ready, hh_ready, hh_valid;
        wire                hh_done, hh_failed;
        wire [31:0]         hc_lba;
        wire [SD_CNT_W-1:0] hc_count;
        wire [7:0]          hh_data;
        wire [3:0]          hh_err;

        n64_cart_sd #(
            .SS_ENABLE(SS_ENABLE),
            .ROM_BYTES(SD_ROM_BYTES), .LIMIT_BLOCKS(SD_LIMIT_BLOCKS),
            .CNT_W(SD_CNT_W),
            .CACHE_BITS(SD_CACHE_BITS),
            .SDRAM_CACHE(ROM_SOURCE == 2),
            .SDRAM_BASE(CACHE_AT), .SDRAM_WORDS(SDRAM_END - CACHE_AT),
            .SDRAM_RUN(SD_RUN), .SDRAM_PREFETCH(SD_PREFETCH)
        ) cart (
            .clk(clk), .rst_n(core_rst_n), .s_rst_n(rst_n),
            .ss_idle(cart_idle), .ss_pause(ss_frozen || (SS_PREPARE != 0 && ss_prepare)),
            .rom_base_lba(rom_base_lba), .rom_blocks(rom_blocks),
            .cart_req(cs_req && !ss_frozen), .cart_we(cs_we), .cart_addr(cs_addr),
            .cart_wdata(cs_wdata), .cart_ready(cs_ready),
            .cart_none(cs_none), .cart_rdata(cs_rdata),
            .h_cmd_valid(hc_valid), .h_cmd_ready(hc_ready),
            .h_cmd_lba(hc_lba), .h_cmd_count(hc_count),
            .h_data(hh_data), .h_valid(hh_valid), .h_ready(hh_ready),
            .h_done(hh_done), .h_err_code(hh_err), .h_failed(hh_failed),
            .s_cmd_valid(k_cmd_valid), .s_cmd_ready(k_cmd_ready),
            .s_cmd_we(k_cmd_we), .s_cmd_addr(k_cmd_addr),
            .s_cmd_len(k_cmd_len),
            .s_wr_valid(k_wr_valid), .s_wr_ready(k_wr_ready),
            .s_wr_data(k_wr_data),
            .s_rd_valid(k_rd_valid), .s_rd_data(k_rd_data),
            .s_rd_last(k_rd_last),
            .text_valid(text_valid), .text_data(text_data),
            .text_ready(text_ready)
        );

        // The card keeps its identification across a `hold` or a core
        // reset, so it is on `rst_n`, not `core_rst_n`.
        sd_host #(
            .CLK_HZ(SD_CLK_HZ), .HIGH_SPEED(SD_HIGH_SPEED), .CNT_W(SD_CNT_W)
        ) sdhost (
            .clk(clk), .rst_n(rst_n), .restart(1'b0),
            .ready(), .failed(hh_failed), .card_hc(), .card_hs(),
            .cmd_valid(hc_valid), .cmd_ready(hc_ready),
            .cmd_lba(hc_lba), .cmd_count(hc_count),
            .rd_data(hh_data), .rd_valid(hh_valid), .rd_last(),
            .rd_ready(hh_ready),
            .done(hh_done), .err_code(hh_err), .err_cmd(), .err_resp(),
            .sd_clk(sd_clk), .sd_cmd_o(sd_cmd_o), .sd_cmd_oe(sd_cmd_oe),
            .sd_cmd_i(sd_cmd_i), .sd_dat_i(sd_dat_i)
        );
    end
    endgenerate

    // ------------------------------------------------------------------
    // The boot stub
    // ------------------------------------------------------------------
    n64_boot #(.BOOT_FILE(BOOT_FILE)) boot (
        .clk(clk), .rst_n(core_rst_n),
        .req(bus_req && sel_boot && !ss_frozen), .we(bus_we), .addr(bus_addr[10:2]),
        .wdata(bus_wdata), .ready(boot_ready), .rdata(boot_rdata),
        .tv_type(tv_type), .cic_seed(cic_seed), .boot_ipl3(boot_ipl3),
        .rom_lock(rom_lock)
    );

    // ------------------------------------------------------------------
    // The loader: one word, one write.
    // ------------------------------------------------------------------
    reg [1:0] ld_state;        // 0 idle, 1 command, 2 data, 3 done
    wire      l_cmd_ready, l_wr_ready;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ld_state <= 2'd0;
        end else if (ss_restore) begin
            ld_state <= ss_i_g[SS_LDST +: 2];
        end else if (!ss_frozen) begin
            case (ld_state)
                2'd0: if (ld_valid)    ld_state <= 2'd1;
                2'd1: if (l_cmd_ready) ld_state <= 2'd2;
                2'd2: if (l_wr_ready)  ld_state <= 2'd3;
                default:               ld_state <= 2'd0;
            endcase
        end
    end
    assign ld_ready = (ld_state == 2'd3);
    assign ss_o[SS_LDST +: 2] = ss_on ? ld_state : 2'd0;

    // ------------------------------------------------------------------
    // The SDRAM's three ports.
    // ------------------------------------------------------------------
    // A serial restore can drive intermediate values through the
    // arbiter. Count only handshakes that reach the external controller.
    assign m_cmd_ready = s_cmd_ready[0] && !ss_frozen;
    assign m_wr_ready  = s_wr_ready[0] && !ss_frozen;
    assign m_rd_valid  = s_rd_valid[0];
    assign m_rd_data   = s_rd_data[15:0];
    assign m_rd_last   = s_rd_last[0];
    assign k_cmd_ready = s_cmd_ready[1];
    assign k_rd_valid  = s_rd_valid[1];
    assign k_rd_data   = s_rd_data[31:16];
    assign k_rd_last   = s_rd_last[1];
    assign k_wr_ready  = s_wr_ready[1];
    assign l_cmd_ready = s_cmd_ready[2];
    assign l_wr_ready  = s_wr_ready[2];

    // RDRAM can have three commands outstanding on port 0. The plain
    // SDRAM cartridge can have one read on port 1. The SD cache already
    // drains its own transfers across hold, and the loader never stops.
    // Track obligations to the controller across a core reset. The
    // controller itself resets on rst_n and then owes no responses.
    reg [4:0] write_left;
    // The arbiter accepts up to three reads, counting each coverage
    // burst separately. Drain them all before restarting the console.
    reg [1:0] reads_pending;
    reg       rom_pending;
    wire      read_start = m_cmd_valid && m_cmd_ready && !m_cmd_we;
    wire      read_end = m_rd_valid && m_rd_last;
    wire      write_pending = (write_left != 5'd0);
    wire      pad_write = !core_rst_n && write_pending;
    assign draining = !core_rst_n && (reads_pending != 0 || rom_pending || write_pending);

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            write_left   <= 5'd0;
            reads_pending <= 2'd0;
            rom_pending  <= 1'b0;
        end else begin
            if (m_cmd_valid && m_cmd_ready && m_cmd_we)
                write_left <= {1'b0, m_cmd_len} + 5'd1;
            else if (m_wr_ready && (m_wr_valid || pad_write))
                write_left <= write_left - 5'd1;

            if (read_start && !read_end)
                reads_pending <= reads_pending + 2'd1;
            else if (read_end && !read_start)
                reads_pending <= reads_pending - 2'd1;

            if (ROM_SOURCE == 0 && k_cmd_valid && k_cmd_ready)
                rom_pending <= 1'b1;
            else if (k_rd_valid && k_rd_last)
                rom_pending <= 1'b0;
        end
    end

    // After reset the original writer cannot supply the rest of its
    // burst. Send masked beats so the controller can collect the next
    // write (including a new cartridge image), preserving all earlier
    // beats and the untouched bytes of the abandoned tail.
    // A host freezes only between transactions. The SDRAM controller
    // continues refreshing the part and can serve the snapshot port.
    // The card cache finishes background work before the boundary and
    // cannot start a prefetch while paused. Its contents are disposable.
    wire quiet_ram = reads_pending == 0 && !write_pending && !rom_pending &&
                     !m_cmd_valid && !m_wr_valid && !k_cmd_valid && !k_wr_valid;
    // A registered pause leaves one running edge before the freeze.
    // No transfer may launch there. The arbiter itself is captured,
    // but the VI pending count lives outside the snapshot.
    assign ss_idle = ss_on && cpu_quiet && core_rst_n && !hold && quiet_ram && cart_idle &&
                     !cart_req && !bus_req && ram_idle && vi_idle &&
                     (SS_PREPARE == 0 || !v_cmd_valid) && ld_state == 0 && !ld_valid;

    localparam [22:0] MAIN_WORDS = EXPANSION != 0 ? 23'h400000 : 23'h200000;
    localparam [22:0] SAVE_WORDS = EXPANSION != 0 ? 23'h600000 : 23'h300000;
    wire [23:0] snap_addr = ss_ram_addr < MAIN_WORDS ? {1'b0, ss_ram_addr}
                          : NINTH_AT + {1'b0, ss_ram_addr - MAIN_WORDS};
    localparam [1:0] M_IDLE = 2'd0, M_READ = 2'd1, M_WRITE = 2'd2, M_ACK = 2'd3;
    reg [1:0] snap_state;
    reg [15:0] snap_data;
    wire snap_req = ss_frozen && ss_ram_req && snap_state == M_IDLE;
    wire snap_cmd = snap_req && ss_ram_addr < SAVE_WORDS;
    assign ss_ram_error = snap_req && ss_ram_addr >= SAVE_WORDS;
    assign ss_ram_ready = ss_ram_error || (ss_frozen && snap_state == M_ACK);
    assign ss_ram_rd = (ss_frozen && snap_state == M_ACK) ? snap_data : 16'd0;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            snap_state <= M_IDLE;
            snap_data <= 16'd0;
        end else if (ss_on) begin
            case (snap_state)
                M_IDLE: if (snap_cmd && l_cmd_ready)
                    snap_state <= ss_ram_we ? M_WRITE : M_READ;
                M_READ: if (s_rd_valid[2]) begin
                    snap_data <= s_rd_data[47:32];
                    snap_state <= M_ACK;
                end
                M_WRITE: if (l_wr_ready) snap_state <= M_ACK;
                default: snap_state <= M_IDLE;
            endcase
        end
    end

    assign s_cmd_valid = {ss_frozen ? snap_cmd : ld_state == 2'd1,
                          k_cmd_valid, m_cmd_valid && !ss_frozen};
    assign s_cmd_we    = {ss_frozen ? ss_ram_we : 1'b1, k_cmd_we, m_cmd_we};
    assign s_cmd_addr  = {ss_frozen ? snap_addr : ld_addr, k_cmd_addr, m_cmd_addr};
    assign s_cmd_len   = {4'd0, k_cmd_len, m_cmd_len};
    assign s_wr_valid  = {ss_frozen ? snap_state == M_WRITE : ld_state == 2'd2,
                          k_wr_valid, (m_wr_valid && !ss_frozen) || pad_write};
    assign s_wr_data   = {ss_frozen ? ss_ram_wd : ld_data, k_wr_data, m_wr_data};
    assign s_wr_be     = {2'b11, 2'b11, pad_write ? 2'b00 : m_wr_be};
endmodule
