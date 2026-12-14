// n64_console — the Nintendo 64 compatible console of this example,
// board-neutral: `n64_core` and the SDRAM controller it sits on.
//
// What it does
//   Wires `n64_core`'s three SDRAM client ports to `sdram_burst` and
//   passes everything else through. There is no logic here. What the
//   console is, its map and its one clock are `n64_core`'s header and
//   README.md.
//
//   The SDRAM side is the controller's, as it hands it to a PHY: one
//   cycle's command, address, mask and data, the output enable, DQ as
//   sampled on each clock edge, and the input delay's tap. A board
//   wraps these in its own I/O — `sdram_phy_xc7` on a 7-series part —
//   or instantiates `n64_core` beside `sdram_burst_xc7`, which is the
//   controller with those pins already on it.
//
//   The controller's parameters are for `clk` at 62.5 MHz: CLK_PS
//   16000 and CAS latency 2. SDRAM_PHY_RD_LAT is the PHY's (8 for
//   `sdram_phy_xc7`), SDRAM_CAL_EN whether the read capture is
//   calibrated after power-up, as it must be on a board.
//
// What it does not do
//   Have pins. The board top with a display is not in this repository.
module n64_console #(
    parameter BOOT_FILE        = "sw/boot.hex",
    // 1: 8 MiB of RDRAM. 0: 4 MiB.
    parameter EXPANSION        = 1,
    // `clk`'s period, for the SDRAM's timings.
    parameter CLK_PS           = 16000,
    // Count advances COUNT_NUM times in COUNT_DEN cycles of `clk`.
    parameter COUNT_NUM        = 3,
    parameter COUNT_DEN        = 4,
    // The video clock is VCLK_NUM / VCLK_DEN of `clk`: NTSC's by
    // default.
    parameter VCLK_NUM         = 12170453,
    parameter VCLK_DEN         = 15625000,
    // 1: the RSP is `n64_rsp`. 0: it is left out.
    parameter RSP              = 1,
    // 1: a stub answers the RDP's addresses, and the RSP's without one.
    parameter RSP_STUB         = 1,
    // 1: the processor has its floating-point unit, as the console's
    // does. 0: every CP1 instruction is Coprocessor Unusable.
    parameter FPU              = 1,
    // 1: the processor has its two caches, as the console's does. 0: it
    // has neither and every access goes to RDRAM.
    parameter CACHE            = 1,
    // 1: the RDP is `n64_rdp`, as far as that is built. 0: left out.
    parameter RDP              = 1,
    // The SDRAM controller's: see ip/memory/sdram_burst/README.md.
    parameter SDRAM_CAS        = 2,
    parameter SDRAM_INIT_US    = 200,
    parameter SDRAM_CAL_EN     = 1,
    parameter SDRAM_PHY_RD_LAT = 8,
    // 1: build the whole-console save-state port (passed to `n64_core`).
    // At the default 0 it is compiled out and the console is byte-for-byte
    // the one without it; `tests/n64_savestate.rs` sets it to 1.
    parameter SS_ENABLE        = 0,
    // The optional joybus/PIF devices `n64_si` holds, passed straight to
    // `n64_core` so a board can build them. Each defaults OFF, and with all
    // off the console is byte-for-byte the one without them; `n64_core`'s
    // header documents each and proves every bit folds away at the default.
    //   PAD2   a second standard controller, from the `pad2_*` ports below.
    //   EEPROM the cartridge channel's save EEPROM: 0 none, 1 for 4 Kbit,
    //          2 for 16 Kbit.
    //   RTC    a joybus real-time clock on the cartridge channel.
    //   CPAK   a Controller Pak in controller 0's slot.
    parameter PAD2             = 0,
    parameter EEPROM           = 0,
    parameter RTC              = 0,
    parameter CPAK             = 0,
    // The PIF's reset button and boot watchdog, passed straight to
    // `n64_core`. Both default OFF, and with both off the processor's NMI is
    // exactly `1'b0` and its INT2 line zero, so the console is byte-for-byte
    // the one without them. `n64_core`'s header documents each.
    //   SI_RESET    the `reset_btn` input below, and the PIF's pre-NMI (INT2)
    //               and NMI driven from it.
    //   SI_WATCHDOG the five-second boot watchdog that resets the VR4300 if
    //               boot never terminates.
    //   WD_CYCLES   the watchdog's timeout in `clk` cycles (SI_WATCHDOG only).
    parameter SI_RESET         = 0,
    parameter SI_WATCHDOG      = 0,
    parameter WD_CYCLES        = 312_500_000,
    // The cartridge ROM's source, passed to `n64_core`: 0 the SDRAM image
    // (the default), 1 an SD card, 2 an SD card cached in the SDRAM the
    // console does not use. The SD parameters below do nothing at 0, and
    // SDRAM_END, SD_RUN and SD_PREFETCH nothing but at 2.
    parameter ROM_SOURCE       = 0,
    parameter [31:0] SD_ROM_BYTES = 32'h0200_0000,
    // Also bound reads by the file's block count supplied at reset.
    parameter SD_LIMIT_BLOCKS  = 0,
    parameter SD_CACHE_BITS    = 4,
    parameter SD_CNT_W         = 24,
    parameter SD_CLK_HZ        = 62500000,
    parameter SD_HIGH_SPEED    = 0,
    parameter [23:0] SDRAM_END = 24'hFFFE00,
    parameter SD_RUN           = 8,
    parameter SD_PREFETCH      = 1,
    // 1: build the block-device port (`n64_blkdev`) on the cartridge bus,
    // passed to `n64_core`. At the default 0 it is compiled out and the
    // console is byte-for-byte the one without it; the `blk_*` port ties
    // off. BLK_BLOCKS is the device's buffer in 512-byte blocks.
    parameter BLKDEV           = 0,
    parameter BLK_BLOCKS       = 2,
    // The cartridge save chip in cartridge domain 2 at 0x0800_0000, passed
    // to `n64_core`: the save SRAM (`n64_cartsave`, SAVE_KIB kibibytes) or
    // the save FlashRAM (`n64_cartflash`, FLASH_KIB kibibytes), at most one
    // of them. Each is 0 when that chip is absent; at the default — both 0 —
    // no chip is fitted and domain 2 is the PI's open bus, so the console is
    // byte-for-byte the one without a save chip. Both nonzero is an
    // elaboration error in `n64_core`. See `n64_core`.
    parameter SAVE_KIB         = 0,
    parameter FLASH_KIB        = 0,
    // Pass the optional horizontal coverage filter through to the VI.
    parameter VI_FILTER        = 0,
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
    parameter PARALLEL_TAPS = 0
) (
    input  wire        clk,
    input  wire        rst_n,
    // High: the processor and the RCP are held in reset, and the SDRAM
    // and the loader go on working. A board holds it while it loads a
    // ROM image.
    input  wire        hold,
    // Save-state pause: freezes the processor and the RCP on a cycle
    // boundary with no reset (SS_ENABLE only). See `n64_core`.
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

    // The SDRAM, as `sdram_burst` hands it to a PHY.
    output wire        sdram_cke,
    output wire        sdram_cs_n,
    output wire        sdram_ras_n,
    output wire        sdram_cas_n,
    output wire        sdram_we_n,
    output wire [1:0]  sdram_ba,
    output wire [12:0] sdram_a,
    output wire [1:0]  sdram_dqm,
    output wire [15:0] sdram_dq_o,
    output wire        sdram_dq_oe,
    input  wire [15:0] dq_rise,
    input  wire [15:0] dq_fall,
    output wire [4:0]  dly_tap,
    output wire        dly_ld,
    output wire        sdram_ready,
    output wire        sdram_cal_ok,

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

    // A second controller, in port 2, carried through to `n64_core`'s own
    // `pad2_*` ports and read only when `PAD2` is set; the wires are the
    // same shape as the first controller's and are ignored (and optimise
    // away) at the default `PAD2 = 0`, so the console is then byte-for-byte
    // the one without them. A board that leaves `PAD2` off ties them off.
    input  wire        pad2_present,
    input  wire [15:0] pad2_buttons,
    input  wire [7:0]  pad2_x,
    input  wire [7:0]  pad2_y,

    // The console reset button, carried through to `n64_core` and read only
    // when `SI_RESET` is set; a board ties it low otherwise. At the default
    // `SI_RESET = 0` it prunes and the console is byte-for-byte the one
    // without it.
    input  wire        reset_btn,

    // The SD card, when ROM_SOURCE = 1 or 2 (passed straight to `n64_core`);
    // tied off otherwise. `rom_base_lba` is the ROM file's first block on
    // the card, driven by the board. A board wraps `sd_cmd_o`/`sd_cmd_oe`
    // into the CMD pad and `sd_dat_i` from the DAT pads; DAT3 pulled up.
    input  wire [31:0] rom_base_lba,
    // SD_LIMIT_BLOCKS only: number of 512-byte blocks, rounded up.
    // Set alongside rom_base_lba while held and keep stable until reset.
    input  wire [19:0] rom_blocks,
    output wire        sd_clk,
    output wire        sd_cmd_o,
    output wire        sd_cmd_oe,
    input  wire        sd_cmd_i,
    input  wire [3:0]  sd_dat_i,

    // The external block device, when BLKDEV = 1 (passed to `n64_core`;
    // tied off otherwise). A generic 512-byte-block port the board connects
    // storage to — reads from `sd_host`, writes to a writable backing. See
    // `n64_blkdev` and `n64_core`.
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

    // Whole-console save-state, built only when SS_ENABLE = 1. These are
    // `n64_core`'s own save ports passed straight through; its header
    // documents the vector layout and the addressed memory stream. Width
    // is `n64_core`'s `SS_W` — 10103 without the caches, 11172 with them (the
    // processor's pipelined front end adds 1069 to its region) — plus, as
    // `n64_core`'s port does, the SI's optional joybus devices: one bit for a
    // block device (EEPROM or RTC), three for a Controller Pak, and none for
    // the all-off default. At the defaults every term is zero and the width
    // is the one it always was. This is the same expression `n64_core`'s port
    // uses, over the same parameters.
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
    output wire [15:0]   ss_ram_rd
);
    wire [2:0]  s_cmd_valid, s_cmd_ready, s_cmd_we;
    wire [71:0] s_cmd_addr;
    wire [11:0] s_cmd_len;
    wire [2:0]  s_wr_valid, s_wr_ready;
    wire [47:0] s_wr_data;
    wire [5:0]  s_wr_be;
    wire [2:0]  s_rd_valid, s_rd_last;
    wire [47:0] s_rd_data;

    n64_core #(
        .BOOT_FILE(BOOT_FILE), .EXPANSION(EXPANSION),
        .CPU_BYPASS(CPU_BYPASS),
        .L2(L2), .BUFFER_LINES(BUFFER_LINES), .VI_READ_AHEAD(VI_READ_AHEAD), .SS_SYNC(SS_SYNC), .SS_PREPARE(SS_PREPARE),
        .COUNT_NUM(COUNT_NUM), .COUNT_DEN(COUNT_DEN),
        .VCLK_NUM(VCLK_NUM), .VCLK_DEN(VCLK_DEN), .RSP_STUB(RSP_STUB),
        .FPU(FPU), .RSP(RSP), .CACHE(CACHE), .RDP(RDP), .SS_ENABLE(SS_ENABLE),
        .PARALLEL_TAPS(PARALLEL_TAPS),
        .VI_FILTER(VI_FILTER),
        .PAD2(PAD2), .EEPROM(EEPROM), .RTC(RTC), .CPAK(CPAK),
        .SI_RESET(SI_RESET), .SI_WATCHDOG(SI_WATCHDOG), .WD_CYCLES(WD_CYCLES),
        .ROM_SOURCE(ROM_SOURCE), .SD_ROM_BYTES(SD_ROM_BYTES),
        .SD_LIMIT_BLOCKS(SD_LIMIT_BLOCKS),
        .SD_CACHE_BITS(SD_CACHE_BITS), .SD_CNT_W(SD_CNT_W),
        .SD_CLK_HZ(SD_CLK_HZ), .SD_HIGH_SPEED(SD_HIGH_SPEED),
        .SDRAM_END(SDRAM_END), .SD_RUN(SD_RUN), .SD_PREFETCH(SD_PREFETCH),
        .BLKDEV(BLKDEV), .BLK_BLOCKS(BLK_BLOCKS),
        .SAVE_KIB(SAVE_KIB), .FLASH_KIB(FLASH_KIB)
    ) core (
        .clk(clk), .cpu_clk(clk), .rst_n(rst_n), .hold(hold), .pause(pause),
        .rom_base_lba(rom_base_lba), .rom_blocks(rom_blocks),
        .sd_clk(sd_clk), .sd_cmd_o(sd_cmd_o), .sd_cmd_oe(sd_cmd_oe),
        .sd_cmd_i(sd_cmd_i), .sd_dat_i(sd_dat_i),
        .blk_req(blk_req), .blk_lba(blk_lba), .blk_count(blk_count),
        .blk_write(blk_write), .blk_ack(blk_ack),
        .blk_wdata(blk_wdata), .blk_wvalid(blk_wvalid), .blk_wready(blk_wready),
        .blk_rdata(blk_rdata), .blk_rvalid(blk_rvalid), .blk_rready(blk_rready),
        .blk_done(blk_done), .blk_err(blk_err),
        .ss_we(ss_we), .ss_i(ss_i), .ss_o(ss_o),
        .ss_prepare(ss_prepare), .ss_idle(ss_idle), .ss_ram_req(ss_ram_req), .ss_ram_we(ss_ram_we),
        .ss_ram_addr(ss_ram_addr), .ss_ram_wd(ss_ram_wd),
        .ss_ram_ready(ss_ram_ready), .ss_ram_error(ss_ram_error), .ss_ram_rd(ss_ram_rd),
        .ss_mem_sel(ss_mem_sel), .ss_mem_addr(ss_mem_addr),
        .ss_mem_we(ss_mem_we), .ss_mem_wd(ss_mem_wd), .ss_mem_rd(ss_mem_rd), .vi_late(vi_late),
        .tv_type(tv_type), .cic_seed(cic_seed), .boot_ipl3(boot_ipl3),
        .s_cmd_valid(s_cmd_valid), .s_cmd_ready(s_cmd_ready),
        .s_cmd_we(s_cmd_we), .s_cmd_addr(s_cmd_addr), .s_cmd_len(s_cmd_len),
        .s_wr_valid(s_wr_valid), .s_wr_ready(s_wr_ready),
        .s_wr_data(s_wr_data), .s_wr_be(s_wr_be),
        .s_rd_valid(s_rd_valid), .s_rd_data(s_rd_data), .s_rd_last(s_rd_last),
        .ld_valid(ld_valid), .ld_ready(ld_ready),
        .ld_addr(ld_addr), .ld_data(ld_data),
        .text_valid(text_valid), .text_data(text_data), .text_ready(text_ready),
        .vid_valid(vid_valid), .vid_r(vid_r), .vid_g(vid_g), .vid_b(vid_b),
        .vid_hsync(vid_hsync), .vid_vsync(vid_vsync), .vid_frame(vid_frame),
        .vid_field(vid_field),
        .aud_valid(aud_valid), .aud_l(aud_l), .aud_r(aud_r),
        .pad_present(pad_present), .pad_buttons(pad_buttons),
        .pad_x(pad_x), .pad_y(pad_y),
        // The second controller's wires, carried out to the console's own
        // `pad2_*` ports. `n64_core` reads them only when `PAD2` is set and
        // prunes them otherwise.
        .pad2_present(pad2_present), .pad2_buttons(pad2_buttons),
        .pad2_x(pad2_x), .pad2_y(pad2_y),
        // The reset button, read only when SI_RESET is set.
        .reset_btn(reset_btn)
    );

    sdram_burst #(
        .NPORTS(3), .PRIO(32'd0), .CLK_PS(CLK_PS), .CAS_LATENCY(SDRAM_CAS),
        .T_INIT_US(SDRAM_INIT_US), .CAL_EN(SDRAM_CAL_EN),
        .PHY_RD_LAT(SDRAM_PHY_RD_LAT)
    ) sdram (
        .clk(clk), .rst_n(rst_n),
        .cmd_valid(s_cmd_valid), .cmd_ready(s_cmd_ready), .cmd_we(s_cmd_we),
        .cmd_addr(s_cmd_addr), .cmd_len(s_cmd_len),
        .wr_valid(s_wr_valid), .wr_ready(s_wr_ready),
        .wr_data(s_wr_data), .wr_be(s_wr_be),
        .rd_valid(s_rd_valid), .rd_data(s_rd_data), .rd_last(s_rd_last),
        .init_done(sdram_ready), .cal_req(1'b0), .cal_busy(),
        .cal_ok(sdram_cal_ok), .cal_tap(), .cal_edge(), .cal_lat(),
        .sdram_cke(sdram_cke), .sdram_cs_n(sdram_cs_n),
        .sdram_ras_n(sdram_ras_n), .sdram_cas_n(sdram_cas_n),
        .sdram_we_n(sdram_we_n), .sdram_ba(sdram_ba), .sdram_a(sdram_a),
        .sdram_dqm(sdram_dqm), .sdram_dq_o(sdram_dq_o),
        .sdram_dq_oe(sdram_dq_oe),
        .dq_rise(dq_rise), .dq_fall(dq_fall),
        .dly_tap(dly_tap), .dly_ld(dly_ld),
        // Nothing here needs a refresh held off.
        .ref_hold(1'b0)
    );
endmodule
