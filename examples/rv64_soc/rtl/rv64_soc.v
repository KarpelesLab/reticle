// rv64_soc — a Linux-shaped RISC-V system from the IP library.
//
// The processor is `rv64imac` (RV64IMAC, M/S/U, Sv39), the platform
// devices are `riscv_clint`, `riscv_plic` and `uart16550`, the random
// number generator is `trng` (EN_TRNG, on by default), and the 2D GPU
// `gpu2d` owns the display and the video decoders (JPEG and MPEG-2 by
// default, H.264 Baseline as a build option), all from the Reticle IP
// library through `reticle.proj`. The CPU never talks to a decoder: it
// writes commands into the GPU's ring, and the GPU feeds the decoders,
// waits for their pictures and blits them into an RGB565 framebuffer.
// The H.264 decoder `h264_accel`, a device of the core's in the interim
// arrangement that came first, is a build option (EN_H264_ACCEL), off by
// default (README.md, "The H.264 decoder", says why it is kept).
//
// What this file adds is the glue a platform needs around them:
//
//   * a boot ROM in block RAM, loaded from a hex file with `$readmemh`:
//     a five-instruction reset stub and the device tree blob after it
//     (sw/bootrom.S, sw/rv64_soc.dts, sw/bootrom.hex);
//   * an address decoder for the data port and one for the fetch port;
//   * the interrupt wiring: the CLINT's software and timer lines, the
//     PLIC's two contexts, the UART, the GPU and the optional decoder on
//     PLIC sources;
//   * an arbiter that shares the RAM data port between the core's data
//     port and the devices' master ports, the GPU first (below);
//   * two ports out to main memory, one for fetches and one for data,
//     and the GPU's pixel stream.
//
// Modules:
//
//   rv64_soc           the system: rv64_soc_base, the GPU, the TRNG and,
//                      if built, rv64_soc_h264, joined by their register ports,
//                      master ports and interrupt lines. Its parameters'
//                      defaults are the target board's build: the
//                      720 x 1280 panel's raster, decoder frames laid
//                      out for 768 x 1280 (a photo decoded at a reduced
//                      scale, or Main Level MPEG-2), two JPEG slots and
//                      four MPEG-2 ones: README.md, "The board's memory".
//   rv64_soc_sim       rv64_soc as the simulations build it: a 64 x 48
//                      raster, a pixel a clock in the system's clock,
//                      frames laid out for 64 x 64. One clock, because
//                      the compiled simulator runs one.
//   rv64_soc_sim_h264  rv64_soc_sim with h264_accel built too.
//   rv64_soc_base      everything but the devices with master ports:
//                      core, ROM, CLINT, PLIC, UART, decoders, arbiter.
//   rv64_soc_h264      h264_accel at the parameters this system builds
//                      it with, and nothing else.
//   rv64_soc_ram_arbiter, rv64_soc_or_columns   the arbiter.
//
// tests/rv64_soc.rs runs rv64_soc_sim (and rv64_soc_sim_h264) whole on
// the compiled engine where a device takes part, and rv64_soc_base alone,
// its device windows answered from outside, for firmware that touches no
// device but the UART.
//
// Main memory is NOT in this file. It is the two `ram_*` ports, which a
// testbench answers (tests/rv64_soc.rs keeps 64 MiB in a Rust vector) and
// which on a board would go to a memory controller. The fetch port is
// the core's alone; the data port is the core's data port and the
// devices' master ports through the arbiter below. A board whose memory
// has one port needs another arbiter, between the fetch port and the
// data port, which is not here.
//
// Memory map (byte addresses). The map is QEMU `virt`'s where that cost
// nothing, so that a reader who knows that machine knows this one:
//
//   0x0000_1000  boot ROM   4 KiB, ROM_FILE. Fetch and loads; writes are
//                           dropped. QEMU virt's MROM is here too.
//   0x0200_0000  CLINT      64 KiB window: msip, mtimecmp, mtime
//   0x0C00_0000  PLIC       64 MiB window: 31 sources, 2 contexts
//   0x1000_0000  UART       256-byte window, registers a byte apart
//                           (REG_SHIFT 0, as on QEMU virt), the eight
//                           registers repeating in it
//   0x1001_0000  H.264      4 KiB window: h264_accel's registers, when
//                           EN_H264_ACCEL builds it (else reads zero)
//   0x1002_0000  GPU        4 KiB window: gpu2d's registers
//   0x1003_0000  TRNG       4 KiB window: trng's registers, when EN_TRNG
//                           builds it (else reads zero)
//   0x8000_0000  RAM        2^RAM_ABITS bytes, through the ram_* ports
//   anything else           answers at once: reads zero, writes dropped
//
// The decode compares every address bit above the window: an untranslated
// address on this core is the full 64-bit effective address, and an
// address with a stray high bit must not alias a device. The devices'
// master ports are decoded the same way: an access of one outside RAM is
// answered at once (reads zero, writes dropped) and never reaches the RAM
// port, which carries only the offset into RAM.
//
// The fetch port reaches the ROM and RAM; a fetch from anywhere else is
// answered at once with zeros, which decode as an illegal instruction if
// one is ever executed. (A fetch may be for nothing -- the core fetches
// ahead -- so it must be answered, not left waiting.)
//
// Interrupts:
//
//   irq_software    CLINT msip[0]
//   irq_timer       CLINT mtip[0]
//   irq_external    PLIC context 0  (hart 0, M mode)
//   irq_s_external  PLIC context 1  (hart 0, S mode)
//   PLIC source 10  the UART's irq  (QEMU virt's UART0 line is 10 too)
//   PLIC source 11  h264_accel's irq, a level (0 when it is not built)
//   PLIC source 12  the GPU's irq, a level
//   PLIC source 13  the TRNG's irq, a level (0 when it is not built)
//
// `mtime` counts the clocks in which the CLINT's `tick` is high; `tick`
// is high one clock in TICK_DIV. The core's `time` CSR reads the same
// counter.
//
// Timing. The ROM and every device answer with one wait state (their
// read is clocked); the RAM ports answer whenever the testbench or the
// controller behind them says so, zero wait states included.
module rv64_soc #(
    // The boot ROM image: 512 doublewords, one per line, for $readmemh.
    // The path is relative to wherever the tool that reads it runs; the
    // commands in README.md run from examples/rv64_soc.
    parameter ROM_FILE  = "sw/bootrom.hex",
    // log2 of main memory's size in bytes: 26 is 64 MiB.
    parameter RAM_ABITS = 26,
    // The timebase: mtime counts one clock in TICK_DIV.
    parameter TICK_DIV  = 1,
    // The GPU's decoders (gpu2d's EN_JPEG, EN_MPEG2, EN_H264): JPEG and
    // MPEG-2 by default, the build meant to fit the XC7A100T beside the
    // core (gpu2d's README, "With the decoders": ~32 800 LUT6 of 63 400
    // with the core, an estimate from figures mapped apart). All three
    // do not fit that part; H.264 alone would.
    parameter GPU_JPEG  = 1,
    parameter GPU_MPEG2 = 1,
    parameter GPU_H264  = 0,
    // The raster, gpu2d's parameters passed through. The defaults are
    // the target board's 720 x 1280 portrait panel with gpu2d's assumed
    // blanking (800 x 1300 in all, 62.4 MHz for 60 frames a second); the
    // panel's real timing is its DSI client's to state.
    parameter H_ACTIVE  = 720,
    parameter H_FP      = 24,
    parameter H_SYNC    = 16,
    parameter H_BP      = 40,
    parameter V_ACTIVE  = 1280,
    parameter V_FP      = 8,
    parameter V_SYNC    = 4,
    parameter V_BP      = 8,
    // Display lines buffered ahead (gpu2d's LINES): four, which its
    // margin measurement found holds with another master taking a
    // quarter of the memory.
    parameter LINES     = 4,
    // Each decoder's frame layout, frame_addr's luma tiles across and
    // down (gpu2d's JPEG_TW ... H264_TH; README.md, "The board's
    // memory"). JPEG 24 x 40 holds 768 x 1280, a photo at about the
    // panel's size once its reduced decode has chosen the scale: 1 440
    // KiB a slot; 24 across costs what 23 does (six tile quads). MPEG-2
    // 23 x 18 holds Main Level's 720 x 576: 648 KiB a slot. H.264, built
    // only as the option, the same video size as MPEG-2.
    parameter JPEG_TW   = 24,
    parameter JPEG_TH   = 40,
    parameter MPEG2_TW  = 23,
    parameter MPEG2_TH  = 18,
    parameter H264_TW   = 23,
    parameter H264_TH   = 18,
    // Each decoder's slots (gpu2d's JPEG_NSLOT, MPEG2_NSLOT): the fewest
    // each decoder's README allows. JPEG has no references, and the GPU
    // gives a picture back once it is blitted; MPEG-2 needs two
    // references, one to decode into and the one being blitted.
    parameter GPU_JPEG_NSLOT  = 2,
    parameter GPU_MPEG2_NSLOT = 4,
    // The RAM arbiter: transfers the GPU may have in a row while another
    // master waits, before that master gets one (rv64_soc_ram_arbiter's
    // RUN). README.md, "The arbiter", has the measurement behind 16.
    parameter GPU_RUN   = 16,
    // h264_accel as a device of the core at 0x1001_0000, PLIC source 11,
    // arbiter master 1: the interim arrangement. 0 builds nothing of it.
    parameter EN_H264_ACCEL = 0,
    // The random number generator `trng` at 0x1003_0000, PLIC source 13
    // (README.md, "The random number generator"). On by default: without
    // it nothing in the system has any entropy, and it costs no master
    // port and a few per cent of the part. 0 builds nothing of it.
    parameter EN_TRNG       = 1,
    // Its raw-sample divider out of reset (trng's SAMPLE_DIV; DIV can be
    // changed at run time). ip/crypto/trng/README.md has where the
    // default comes from.
    parameter TRNG_DIV      = 64,
    // 1 replaces the ring oscillators with trng's deterministic
    // simulation stand-in: NO ENTROPY. Only the simulation tops below set
    // it; the board build (this module's defaults) never does, and
    // tests/rv64_soc.rs checks that it does not.
    parameter TRNG_STANDIN_NOT_ENTROPY = 0
) (
    input  wire                 clk,
    input  wire                 rst_n,

    // The serial port, 8N1 or whatever the driver sets.
    output wire                 uart_tx,
    input  wire                 uart_rx,

    // Main memory, fetch side: the core's handshake, read only. The
    // address is the byte offset into RAM, doubleword aligned.
    output wire                 ram_i_req,
    output wire [RAM_ABITS-1:0] ram_i_addr,
    input  wire                 ram_i_ready,
    input  wire [63:0]          ram_i_rdata,

    // Main memory, data side: the core's data port or a device's master
    // port, whichever the arbiter granted. `ram_d_be` qualifies reads as
    // well as writes; plain memory may ignore it on a read.
    output wire                 ram_d_req,
    output wire                 ram_d_we,
    output wire [RAM_ABITS-1:0] ram_d_addr,
    output wire [7:0]           ram_d_be,
    output wire [63:0]          ram_d_wdata,
    input  wire                 ram_d_ready,
    input  wire [63:0]          ram_d_rdata,

    // The panel's pixel stream, in its own clock: gpu2d's timed RGB565
    // stream (its README, "The pixel stream"), for a DSI client in video
    // mode. `pix_ce` advances the raster a pixel; tie it high for a pixel
    // a clock.
    input  wire                 pix_clk,
    input  wire                 pix_rst_n,
    input  wire                 pix_ce,
    output wire                 vid_de,
    output wire                 vid_hs,
    output wire                 vid_vs,
    output wire                 vid_sof,
    output wire                 vid_sol,
    output wire [15:0]          vid_pixel
);
    wire        h264_s_req, h264_s_we;
    wire [11:0] h264_s_addr;
    wire [63:0] h264_s_wdata, h264_s_rdata;
    wire [7:0]  h264_s_be;
    wire        h264_s_ready;
    wire        h264_m_req, h264_m_we, h264_m_ready;
    wire [63:0] h264_m_addr, h264_m_wdata, h264_m_rdata;
    wire [7:0]  h264_m_be;
    wire        h264_irq;

    wire        gpu_s_req, gpu_s_we;
    wire [11:0] gpu_s_addr;
    wire [63:0] gpu_s_wdata, gpu_s_rdata;
    wire [7:0]  gpu_s_be;
    wire        gpu_s_ready;
    wire        gpu_m_req, gpu_m_we, gpu_m_ready;
    wire [63:0] gpu_m_addr, gpu_m_wdata, gpu_m_rdata;
    wire [7:0]  gpu_m_be;
    wire        gpu_irq;

    wire        trng_s_req, trng_s_we;
    wire [11:0] trng_s_addr;
    wire [63:0] trng_s_wdata, trng_s_rdata;
    wire [7:0]  trng_s_be;
    wire        trng_s_ready;
    wire        trng_irq;
    wire [31:0] trng_seed;
    wire        trng_seed_rd;

    rv64_soc_base #(
        .ROM_FILE  (ROM_FILE),
        .RAM_ABITS (RAM_ABITS),
        .TICK_DIV  (TICK_DIV),
        .GPU_RUN   (GPU_RUN),
        .EXT_ZKR   (EN_TRNG)
    ) base (
        .clk          (clk),
        .rst_n        (rst_n),
        .uart_tx      (uart_tx),
        .uart_rx      (uart_rx),
        .ram_i_req    (ram_i_req),
        .ram_i_addr   (ram_i_addr),
        .ram_i_ready  (ram_i_ready),
        .ram_i_rdata  (ram_i_rdata),
        .ram_d_req    (ram_d_req),
        .ram_d_we     (ram_d_we),
        .ram_d_addr   (ram_d_addr),
        .ram_d_be     (ram_d_be),
        .ram_d_wdata  (ram_d_wdata),
        .ram_d_ready  (ram_d_ready),
        .ram_d_rdata  (ram_d_rdata),
        .h264_s_req   (h264_s_req),
        .h264_s_we    (h264_s_we),
        .h264_s_addr  (h264_s_addr),
        .h264_s_wdata (h264_s_wdata),
        .h264_s_be    (h264_s_be),
        .h264_s_rdata (h264_s_rdata),
        .h264_s_ready (h264_s_ready),
        .h264_m_req   (h264_m_req),
        .h264_m_we    (h264_m_we),
        .h264_m_addr  (h264_m_addr),
        .h264_m_wdata (h264_m_wdata),
        .h264_m_be    (h264_m_be),
        .h264_m_rdata (h264_m_rdata),
        .h264_m_ready (h264_m_ready),
        .h264_irq     (h264_irq),
        .gpu_s_req    (gpu_s_req),
        .gpu_s_we     (gpu_s_we),
        .gpu_s_addr   (gpu_s_addr),
        .gpu_s_wdata  (gpu_s_wdata),
        .gpu_s_be     (gpu_s_be),
        .gpu_s_rdata  (gpu_s_rdata),
        .gpu_s_ready  (gpu_s_ready),
        .gpu_m_req    (gpu_m_req),
        .gpu_m_we     (gpu_m_we),
        .gpu_m_addr   (gpu_m_addr),
        .gpu_m_wdata  (gpu_m_wdata),
        .gpu_m_be     (gpu_m_be),
        .gpu_m_rdata  (gpu_m_rdata),
        .gpu_m_ready  (gpu_m_ready),
        .gpu_irq      (gpu_irq),
        .trng_s_req   (trng_s_req),
        .trng_s_we    (trng_s_we),
        .trng_s_addr  (trng_s_addr),
        .trng_s_wdata (trng_s_wdata),
        .trng_s_be    (trng_s_be),
        .trng_s_rdata (trng_s_rdata),
        .trng_s_ready (trng_s_ready),
        .trng_irq     (trng_irq),
        .trng_seed    (trng_seed),
        .trng_seed_rd (trng_seed_rd)
    );

    // The GPU: gpu2d with a 64-bit slave port, 32 address bits (RAM is at
    // 0x8000_0000), the decoders, their slots and the raster above, and
    // gpu2d's defaults otherwise (row buffers of 2048 pixels, the display
    // layers, H.264's 6 slots, H.264 Constrained Baseline).
    gpu2d #(
        .DW       (64),
        .AW       (32),
        .H_ACTIVE (H_ACTIVE),
        .H_FP     (H_FP),
        .H_SYNC   (H_SYNC),
        .H_BP     (H_BP),
        .V_ACTIVE (V_ACTIVE),
        .V_FP     (V_FP),
        .V_SYNC   (V_SYNC),
        .V_BP     (V_BP),
        .LINES    (LINES),
        .EN_JPEG  (GPU_JPEG),
        .EN_MPEG2 (GPU_MPEG2),
        .EN_H264  (GPU_H264),
        .JPEG_TW  (JPEG_TW),
        .JPEG_TH  (JPEG_TH),
        .MPEG2_TW (MPEG2_TW),
        .MPEG2_TH (MPEG2_TH),
        .H264_TW  (H264_TW),
        .H264_TH  (H264_TH),
        .JPEG_NSLOT  (GPU_JPEG_NSLOT),
        .MPEG2_NSLOT (GPU_MPEG2_NSLOT)
    ) gpu (
        .clk       (clk),
        .rst_n     (rst_n),
        .s_req     (gpu_s_req),
        .s_we      (gpu_s_we),
        .s_addr    (gpu_s_addr),
        .s_wdata   (gpu_s_wdata),
        .s_be      (gpu_s_be),
        .s_rdata   (gpu_s_rdata),
        .s_ready   (gpu_s_ready),
        .m_req     (gpu_m_req),
        .m_we      (gpu_m_we),
        .m_addr    (gpu_m_addr),
        .m_wdata   (gpu_m_wdata),
        .m_be      (gpu_m_be),
        .m_rdata   (gpu_m_rdata),
        .m_ready   (gpu_m_ready),
        .irq       (gpu_irq),
        .pix_clk   (pix_clk),
        .pix_rst_n (pix_rst_n),
        .pix_ce    (pix_ce),
        .vid_de    (vid_de),
        .vid_hs    (vid_hs),
        .vid_vs    (vid_vs),
        .vid_sof   (vid_sof),
        .vid_sol   (vid_sol),
        .vid_pixel (vid_pixel),
        .vid_r     (),
        .vid_g     (),
        .vid_b     ()
    );

    generate
        if (EN_H264_ACCEL) begin : h264_on
            rv64_soc_h264 h264 (
                .clk     (clk),
                .rst_n   (rst_n),
                .s_req   (h264_s_req),
                .s_we    (h264_s_we),
                .s_addr  (h264_s_addr),
                .s_wdata (h264_s_wdata),
                .s_be    (h264_s_be),
                .s_rdata (h264_s_rdata),
                .s_ready (h264_s_ready),
                .m_req   (h264_m_req),
                .m_we    (h264_m_we),
                .m_addr  (h264_m_addr),
                .m_wdata (h264_m_wdata),
                .m_be    (h264_m_be),
                .m_rdata (h264_m_rdata),
                .m_ready (h264_m_ready),
                .irq     (h264_irq)
            );
        end else begin : h264_off
            // Nothing at 0x1001_0000: an access answered at once, reading
            // zero; no master, no interrupt.
            assign h264_s_rdata = 64'd0;
            assign h264_s_ready = h264_s_req;
            assign h264_m_req   = 1'b0;
            assign h264_m_we    = 1'b0;
            assign h264_m_addr  = 64'd0;
            assign h264_m_wdata = 64'd0;
            assign h264_m_be    = 8'd0;
            assign h264_irq     = 1'b0;
        end
    endgenerate

    // The random number generator, at trng's defaults but the sample
    // divider: SHA-256 over 1 024 raw samples a block, the SP 800-90B
    // cutoffs its README derives. Its Zkr-shaped seed port is the core's
    // `seed` CSR (0x015): the core is built with EXT_ZKR = EN_TRNG.
    //
    // The core registers `seed` and returns the value of the clock before
    // the one its access retires in, and pulses `trng_seed_rd` in that
    // clock; trng consumes on `seed_rd` by what it shows now. The two
    // differ only where trng changed state by itself in between, and the
    // one change that would lose entropy is WAIT becoming ES16: the core
    // returns WAIT and trng would take the 16 bits nobody saw. So the pulse
    // reaches trng only when the value the core returned was not WAIT
    // (`seed_seen` is the OPST the core registered, registered the same
    // way). A WAIT read needs no pulse: it carries nothing to wipe, and
    // releases no BIST latch. The other changes trng makes by itself —
    // ES16 to DEAD or BIST on a health failure, a restart, RAW mode — empty
    // the word, so a pulse then takes nothing, and the core has returned a
    // word the source produced a clock before it failed, as a read a clock
    // earlier would have.
    generate
        if (EN_TRNG) begin : trng_on
            wire [31:0] seed;
            reg  [1:0]  seed_seen;
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) seed_seen <= 2'b00;
                else        seed_seen <= seed[31:30];
            end
            assign trng_seed = seed;
            trng #(
                .SAMPLE_DIV          (TRNG_DIV),
                .STANDIN_NOT_ENTROPY (TRNG_STANDIN_NOT_ENTROPY)
            ) rng (
                .clk       (clk),
                .rst_n     (rst_n),
                .req       (trng_s_req),
                .we        (trng_s_we),
                .addr      (trng_s_addr),
                .wdata     (trng_s_wdata),
                .be        (trng_s_be),
                .rdata     (trng_s_rdata),
                .ready     (trng_s_ready),
                .irq       (trng_irq),
                .seed      (seed),
                .seed_rd   (trng_seed_rd & (seed_seen != 2'b01)),
                .raw       (),
                .raw_valid ()
            );
        end else begin : trng_off
            // Nothing at 0x1003_0000: an access answered at once, reading
            // zero; no interrupt.
            assign trng_s_rdata = 64'd0;
            assign trng_s_ready = trng_s_req;
            assign trng_irq     = 1'b0;
            // No entropy source: the core is built without Zkr.
            assign trng_seed    = 32'd0;
        end
    endgenerate
endmodule

// rv64_soc_sim — rv64_soc as the simulations build it.
//
//   raster      64 x 48 active, 114 x 56 in all (H: 64 + 8 + 8 + 34,
//               V: 48 + 2 + 2 + 4): 6 384 clocks a frame at a pixel a
//               clock. 16 doublewords a line in 114 clocks: at the four
//               clocks a doubleword the board's SDRAM takes, 56 % of the
//               memory's time, the board panel's own share (gpu2d's
//               README: 724 of 1282 clocks), so that the margin
//               measurement of tests/rv64_soc.rs loads the arbiter as the
//               board would.
//   pixel clock the system's clock, a pixel every clock: the compiled
//               simulator runs one clock. gpu2d's crossings then cross
//               nothing, so this build does not exercise them; gpu2d's
//               own tests run two clocks.
//   frames      a layout for each decoder, as the board has, small: JPEG
//               2 x 2 (pictures up to 64 x 64, 16 KiB a slot), MPEG-2 and
//               H.264 5 x 2 (160 x 64, 24 KiB a slot), so that the
//               programs' sizing by each decoder's own rows is exercised;
//               the board's are 1 440 and 648 KiB. The slots are the
//               board's: JPEG 2, MPEG-2 4.
//
//   trng        its simulation stand-in (TRNG_STANDIN_NOT_ENTROPY): no
//               ring can be simulated. NOT ENTROPY; the registers say so.
//               A raw sample every clock (TRNG_DIV 1), so that the
//               start-up test and a block take a few thousand clocks.
//
// Everything else is rv64_soc's default build: JPEG and MPEG-2, LINES 4,
// GPU_RUN 16, no h264_accel.
module rv64_soc_sim (
    input  wire        clk,
    input  wire        rst_n,
    output wire        uart_tx,
    input  wire        uart_rx,
    output wire        ram_i_req,
    output wire [25:0] ram_i_addr,
    input  wire        ram_i_ready,
    input  wire [63:0] ram_i_rdata,
    output wire        ram_d_req,
    output wire        ram_d_we,
    output wire [25:0] ram_d_addr,
    output wire [7:0]  ram_d_be,
    output wire [63:0] ram_d_wdata,
    input  wire        ram_d_ready,
    input  wire [63:0] ram_d_rdata,
    output wire        vid_de,
    output wire        vid_hs,
    output wire        vid_vs,
    output wire        vid_sof,
    output wire        vid_sol,
    output wire [15:0] vid_pixel
);
    rv64_soc #(
        .H_ACTIVE      (64),
        .H_FP          (8),
        .H_SYNC        (8),
        .H_BP          (34),
        .V_ACTIVE      (48),
        .V_FP          (2),
        .V_SYNC        (2),
        .V_BP          (4),
        .JPEG_TW       (2),
        .JPEG_TH       (2),
        .MPEG2_TW      (5),
        .MPEG2_TH      (2),
        .H264_TW       (5),
        .H264_TH       (2),
        .EN_H264_ACCEL (0),
        .TRNG_DIV      (1),
        .TRNG_STANDIN_NOT_ENTROPY (1)
    ) soc (
        .clk         (clk),
        .rst_n       (rst_n),
        .uart_tx     (uart_tx),
        .uart_rx     (uart_rx),
        .ram_i_req   (ram_i_req),
        .ram_i_addr  (ram_i_addr),
        .ram_i_ready (ram_i_ready),
        .ram_i_rdata (ram_i_rdata),
        .ram_d_req   (ram_d_req),
        .ram_d_we    (ram_d_we),
        .ram_d_addr  (ram_d_addr),
        .ram_d_be    (ram_d_be),
        .ram_d_wdata (ram_d_wdata),
        .ram_d_ready (ram_d_ready),
        .ram_d_rdata (ram_d_rdata),
        .pix_clk     (clk),
        .pix_rst_n   (rst_n),
        .pix_ce      (1'b1),
        .vid_de      (vid_de),
        .vid_hs      (vid_hs),
        .vid_vs      (vid_vs),
        .vid_sof     (vid_sof),
        .vid_sol     (vid_sol),
        .vid_pixel   (vid_pixel)
    );
endmodule

// rv64_soc_sim_h264 — rv64_soc_sim with h264_accel built too: what the
// tests of the interim arrangement run. The same parameters otherwise.
module rv64_soc_sim_h264 (
    input  wire        clk,
    input  wire        rst_n,
    output wire        uart_tx,
    input  wire        uart_rx,
    output wire        ram_i_req,
    output wire [25:0] ram_i_addr,
    input  wire        ram_i_ready,
    input  wire [63:0] ram_i_rdata,
    output wire        ram_d_req,
    output wire        ram_d_we,
    output wire [25:0] ram_d_addr,
    output wire [7:0]  ram_d_be,
    output wire [63:0] ram_d_wdata,
    input  wire        ram_d_ready,
    input  wire [63:0] ram_d_rdata,
    output wire        vid_de,
    output wire        vid_hs,
    output wire        vid_vs,
    output wire        vid_sof,
    output wire        vid_sol,
    output wire [15:0] vid_pixel
);
    rv64_soc #(
        .H_ACTIVE      (64),
        .H_FP          (8),
        .H_SYNC        (8),
        .H_BP          (34),
        .V_ACTIVE      (48),
        .V_FP          (2),
        .V_SYNC        (2),
        .V_BP          (4),
        .JPEG_TW       (2),
        .JPEG_TH       (2),
        .MPEG2_TW      (5),
        .MPEG2_TH      (2),
        .H264_TW       (5),
        .H264_TH       (2),
        .EN_H264_ACCEL (1),
        .TRNG_DIV      (1),
        .TRNG_STANDIN_NOT_ENTROPY (1)
    ) soc (
        .clk         (clk),
        .rst_n       (rst_n),
        .uart_tx     (uart_tx),
        .uart_rx     (uart_rx),
        .ram_i_req   (ram_i_req),
        .ram_i_addr  (ram_i_addr),
        .ram_i_ready (ram_i_ready),
        .ram_i_rdata (ram_i_rdata),
        .ram_d_req   (ram_d_req),
        .ram_d_we    (ram_d_we),
        .ram_d_addr  (ram_d_addr),
        .ram_d_be    (ram_d_be),
        .ram_d_wdata (ram_d_wdata),
        .ram_d_ready (ram_d_ready),
        .ram_d_rdata (ram_d_rdata),
        .pix_clk     (clk),
        .pix_rst_n   (rst_n),
        .pix_ce      (1'b1),
        .vid_de      (vid_de),
        .vid_hs      (vid_hs),
        .vid_vs      (vid_vs),
        .vid_sof     (vid_sof),
        .vid_sol     (vid_sol),
        .vid_pixel   (vid_pixel)
    );
endmodule

// rv64_soc_h264 — h264_accel as this system builds it: a picture of up to
// 320x256 (QVGA and a little), six frame slots.
//
//   MAX_W_MBS 20   the widest picture is 20 macroblocks, 320 samples:
//                  what the decoder's line buffers are sized for
//   TW, TH 10, 8   frame_addr's tiles of 32x32 luma samples: 320x256
//   NSLOT 6        a slot for each of up to four reference frames, one
//                  to decode into and one the program holds on screen
//                  (NSLOT >= max_num_ref_frames + 2, h264_accel's README)
//   REORDER 16     "not known": the decoder bumps pictures out as the
//                  slots fill, which is right for any stream
//   AW 32          RAM is at 0x8000_0000, so the master port drives 32
//                  address bits
//
// Frame memory, from frame_addr's layout (h264_accel's LAYOUT and REGION
// registers say the same): 3 tile-quads across x 8 tile rows = 24 luma
// rows, 2 x 4 = 8 rows for each chroma plane, so FRAME_ROWS = 40 rows of
// 4 KiB: 160 KiB a slot, 960 KiB (983 040 bytes) for six. The device
// tree reserves 1 MiB of RAM at 0x83F0_0000 for it. Each slot more is
// another 160 KiB; 1280x720 (TW 40, TH 23) at 16 slots would be 21.9 MiB.
module rv64_soc_h264 #(
    parameter integer MAX_W_MBS = 20,
    parameter integer TW        = 10,
    parameter integer TH        = 8,
    parameter integer NSLOT     = 6,
    parameter integer REORDER   = 16,
    parameter integer EOS_WAIT  = 4096,
    parameter integer AW        = 32
) (
    input  wire        clk,
    input  wire        rst_n,
    input  wire        s_req,
    input  wire        s_we,
    input  wire [11:0] s_addr,
    input  wire [63:0] s_wdata,
    input  wire [7:0]  s_be,
    output wire [63:0] s_rdata,
    output wire        s_ready,
    output wire        m_req,
    output wire        m_we,
    output wire [63:0] m_addr,
    output wire [63:0] m_wdata,
    output wire [7:0]  m_be,
    input  wire [63:0] m_rdata,
    input  wire        m_ready,
    output wire        irq
);
    h264_accel #(
        .MAX_W_MBS (MAX_W_MBS),
        .TW        (TW),
        .TH        (TH),
        .NSLOT     (NSLOT),
        .REORDER   (REORDER),
        .EOS_WAIT  (EOS_WAIT),
        .AW        (AW)
    ) accel (
        .clk     (clk),
        .rst_n   (rst_n),
        .s_req   (s_req),
        .s_we    (s_we),
        .s_addr  (s_addr),
        .s_wdata (s_wdata),
        .s_be    (s_be),
        .s_rdata (s_rdata),
        .s_ready (s_ready),
        .m_req   (m_req),
        .m_we    (m_we),
        .m_addr  (m_addr),
        .m_wdata (m_wdata),
        .m_be    (m_be),
        .m_rdata (m_rdata),
        .m_ready (m_ready),
        .irq     (irq)
    );
endmodule

// rv64_soc_base — the system without the devices that have master ports:
// the core, the boot ROM, the CLINT, the PLIC, the UART, the address
// decoders, and the arbiter in front of the RAM data port. The h264_*
// ports are where rv64_soc joins h264_accel (or its absence), the gpu_*
// ports where it joins the GPU, the trng_* ports the TRNG.
module rv64_soc_base #(
    parameter ROM_FILE  = "sw/bootrom.hex",
    parameter RAM_ABITS = 26,
    parameter TICK_DIV  = 1,
    parameter GPU_RUN   = 16,
    // Zkr in the core: the `seed` CSR reads `trng_seed` and pulses
    // `trng_seed_rd`. rv64_soc sets it to EN_TRNG. It is 1 here because the
    // boot ROM's device tree, which this module holds, says `zkr` (OpenSBI
    // then writes `mseccfg`, which a core without Zkr does not have); a
    // test that runs this module alone drives `trng_seed` with zero, BIST.
    parameter EXT_ZKR   = 1
) (
    input  wire                 clk,
    input  wire                 rst_n,

    output wire                 uart_tx,
    input  wire                 uart_rx,

    output wire                 ram_i_req,
    output wire [RAM_ABITS-1:0] ram_i_addr,
    input  wire                 ram_i_ready,
    input  wire [63:0]          ram_i_rdata,

    output wire                 ram_d_req,
    output wire                 ram_d_we,
    output wire [RAM_ABITS-1:0] ram_d_addr,
    output wire [7:0]           ram_d_be,
    output wire [63:0]          ram_d_wdata,
    input  wire                 ram_d_ready,
    input  wire [63:0]          ram_d_rdata,

    // h264_accel's register port, driven from the core's data port.
    output wire                 h264_s_req,
    output wire                 h264_s_we,
    output wire [11:0]          h264_s_addr,
    output wire [63:0]          h264_s_wdata,
    output wire [7:0]           h264_s_be,
    input  wire [63:0]          h264_s_rdata,
    input  wire                 h264_s_ready,

    // h264_accel's master port, answered through the arbiter.
    input  wire                 h264_m_req,
    input  wire                 h264_m_we,
    input  wire [63:0]          h264_m_addr,
    input  wire [63:0]          h264_m_wdata,
    input  wire [7:0]           h264_m_be,
    output wire [63:0]          h264_m_rdata,
    output wire                 h264_m_ready,

    input  wire                 h264_irq,

    // The GPU's register port, master port and interrupt, the same way.
    output wire                 gpu_s_req,
    output wire                 gpu_s_we,
    output wire [11:0]          gpu_s_addr,
    output wire [63:0]          gpu_s_wdata,
    output wire [7:0]           gpu_s_be,
    input  wire [63:0]          gpu_s_rdata,
    input  wire                 gpu_s_ready,

    input  wire                 gpu_m_req,
    input  wire                 gpu_m_we,
    input  wire [63:0]          gpu_m_addr,
    input  wire [63:0]          gpu_m_wdata,
    input  wire [7:0]           gpu_m_be,
    output wire [63:0]          gpu_m_rdata,
    output wire                 gpu_m_ready,

    input  wire                 gpu_irq,

    // The TRNG's register port and interrupt.
    output wire                 trng_s_req,
    output wire                 trng_s_we,
    output wire [11:0]          trng_s_addr,
    output wire [63:0]          trng_s_wdata,
    output wire [7:0]           trng_s_be,
    input  wire [63:0]          trng_s_rdata,
    input  wire                 trng_s_ready,

    input  wire                 trng_irq,

    // The TRNG's Zkr-shaped seed port, read by the core's `seed` CSR.
    input  wire [31:0]          trng_seed,
    output wire                 trng_seed_rd
);
    // -----------------------------------------------------------------
    // The core
    // -----------------------------------------------------------------
    wire [63:0] imem_addr;
    wire        imem_req;
    wire        imem_ready;
    wire [63:0] imem_rdata;

    wire [63:0] dmem_addr;
    wire        dmem_req;
    wire        dmem_we;
    wire [7:0]  dmem_be;
    wire [63:0] dmem_wdata;
    wire        dmem_ready;
    wire [63:0] dmem_rdata;

    wire        msip;
    wire        mtip;
    wire [1:0]  eip;
    wire [63:0] mtime;

    rv64imac #(
        .RESET_VECTOR (64'h0000_0000_0000_1000),
        .EXT_ZKR      (EXT_ZKR)
    ) cpu (
        .clk            (clk),
        .rst_n          (rst_n),
        .imem_addr      (imem_addr),
        .imem_req       (imem_req),
        .imem_ready     (imem_ready),
        .imem_rdata     (imem_rdata),
        // No bus errors: every address is answered (a fetch or an access
        // to nothing reads zero), so the core's two bus-error inputs are
        // tied low. Left open they read as x in simulation and are a net
        // nothing drives to an FPGA flow, which refuses the design.
        .imem_err       (1'b0),
        .dmem_addr      (dmem_addr),
        .dmem_req       (dmem_req),
        .dmem_we        (dmem_we),
        .dmem_be        (dmem_be),
        .dmem_wdata     (dmem_wdata),
        .dmem_ready     (dmem_ready),
        .dmem_rdata     (dmem_rdata),
        .dmem_err       (1'b0),
        .irq_timer      (mtip),
        .irq_software   (msip),
        .irq_external   (eip[0]),
        .irq_s_external (eip[1]),
        .mtime          (mtime),
        .seed           (trng_seed),
        .seed_rd        (trng_seed_rd),
        .dbg_pc         (),
        .dbg_retire     (),
        .dbg_trap       (),
        .sleep          (),
        .rvfi_valid     (),
        .rvfi_order     (),
        .rvfi_insn      (),
        .rvfi_trap      (),
        .rvfi_halt      (),
        .rvfi_intr      (),
        .rvfi_mode      (),
        .rvfi_ixl       (),
        .rvfi_rs1_addr  (),
        .rvfi_rs2_addr  (),
        .rvfi_rs1_rdata (),
        .rvfi_rs2_rdata (),
        .rvfi_rd_addr   (),
        .rvfi_rd_wdata  (),
        .rvfi_pc_rdata  (),
        .rvfi_pc_wdata  (),
        .rvfi_mem_addr  (),
        .rvfi_mem_paddr (),
        .rvfi_mem_rmask (),
        .rvfi_mem_wmask (),
        .rvfi_mem_rdata (),
        .rvfi_mem_wdata (),
        .rvfi_csr_mstatus_wdata (),
        .rvfi_csr_mepc_wdata    (),
        .rvfi_csr_mcause_wdata  (),
        .rvfi_csr_mtval_wdata   (),
        .rvfi_csr_sepc_wdata    (),
        .rvfi_csr_scause_wdata  (),
        .rvfi_csr_stval_wdata   (),
        .rvfi_csr_satp_wdata    ()
    );

    // -----------------------------------------------------------------
    // Decoders. Each select depends on the address alone, which the core
    // holds for as long as its request waits, so a select never changes
    // under a request. The same holds of the devices' master ports.
    // -----------------------------------------------------------------
    localparam [63:0] RAM_BASE = 64'h0000_0000_8000_0000;

    wire i_rom = imem_addr[63:12] == 52'h1;
    wire i_ram = imem_addr[63:RAM_ABITS] == RAM_BASE[63:RAM_ABITS];

    wire d_rom   = dmem_addr[63:12] == 52'h1;
    wire d_clint = dmem_addr[63:16] == 48'h0200;
    wire d_plic  = dmem_addr[63:26] == 38'h3;
    wire d_uart  = dmem_addr[63:8]  == 56'h10_0000;
    wire d_h264  = dmem_addr[63:12] == 52'h1_0010;
    wire d_gpu   = dmem_addr[63:12] == 52'h1_0020;
    wire d_trng  = dmem_addr[63:12] == 52'h1_0030;
    wire d_ram   = dmem_addr[63:RAM_ABITS] == RAM_BASE[63:RAM_ABITS];

    wire m_ram   = h264_m_addr[63:RAM_ABITS] == RAM_BASE[63:RAM_ABITS];
    wire g_ram   = gpu_m_addr[63:RAM_ABITS] == RAM_BASE[63:RAM_ABITS];

    // -----------------------------------------------------------------
    // Boot ROM: 512 doublewords, one copy, two read ports (fetch and
    // data), each clocked, so it is a true dual-port block RAM. Each
    // port's `ready` rises the clock after its request and falls with the
    // transfer, the one-wait-state handshake of the devices below.
    // -----------------------------------------------------------------
    reg [63:0] rom [0:511];
    initial $readmemh(ROM_FILE, rom);

    reg [63:0] rom_iq;
    reg [63:0] rom_dq;
    always @(posedge clk) begin
        rom_iq <= rom[imem_addr[11:3]];
        rom_dq <= rom[dmem_addr[11:3]];
    end

    reg rom_i_ready;
    reg rom_d_ready;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            rom_i_ready <= 1'b0;
            rom_d_ready <= 1'b0;
        end else begin
            rom_i_ready <= imem_req & i_rom & ~rom_i_ready;
            rom_d_ready <= dmem_req & d_rom & ~rom_d_ready;
        end
    end

    // -----------------------------------------------------------------
    // Main memory, fetch side: the core's alone.
    // -----------------------------------------------------------------
    assign ram_i_req   = imem_req & i_ram;
    assign ram_i_addr  = imem_addr[RAM_ABITS-1:0];

    // -----------------------------------------------------------------
    // Main memory, data side: rv64_soc_ram_arbiter, below, over NMASTER
    // masters. Master 0 is the core's data port; each device with a
    // master port is one more:
    //
    //   master 0   the core's data port
    //   master 1   h264_accel (window 0x1001_0000, PLIC source 11), when
    //              EN_H264_ACCEL builds it; else it never asks
    //   master 2   the GPU (window 0x1002_0000, PLIC source 12): the
    //              display's fetch, the decoders and the drawing engine,
    //              through gpu2d's own arbiter, the display first
    //
    // The GPU is the arbiter's priority master (PRIO), with GPU_RUN
    // transfers in a row while another master waits; the others share
    // what is left round robin, and none starves (the arbiter's comment
    // has the policy and its bounds, README.md the measurement).
    //
    // A master asks only for an address in RAM; a device's access outside
    // RAM is answered here at once (reads zero, writes dropped) and never
    // reaches the RAM port, which carries only the offset into RAM.
    // -----------------------------------------------------------------
    localparam integer NMASTER = 3;

    wire [NMASTER-1:0]           arb_req   = {gpu_m_req & g_ram, h264_m_req & m_ram,
                                              dmem_req & d_ram};
    wire [NMASTER-1:0]           arb_we    = {gpu_m_we, h264_m_we, dmem_we};
    wire [NMASTER*RAM_ABITS-1:0] arb_addr  = {gpu_m_addr[RAM_ABITS-1:0],
                                              h264_m_addr[RAM_ABITS-1:0],
                                              dmem_addr[RAM_ABITS-1:0]};
    wire [NMASTER*8-1:0]         arb_be    = {gpu_m_be, h264_m_be, dmem_be};
    wire [NMASTER*64-1:0]        arb_wdata = {gpu_m_wdata, h264_m_wdata, dmem_wdata};
    wire [NMASTER-1:0]           arb_ready;

    rv64_soc_ram_arbiter #(
        .N     (NMASTER),
        .ABITS (RAM_ABITS),
        .PRIO  (2),
        .RUN   (GPU_RUN)
    ) arb (
        .clk       (clk),
        .rst_n     (rst_n),
        .req       (arb_req),
        .we        (arb_we),
        .addr      (arb_addr),
        .be        (arb_be),
        .wdata     (arb_wdata),
        .ready     (arb_ready),
        .gnt       (),
        .ram_req   (ram_d_req),
        .ram_we    (ram_d_we),
        .ram_addr  (ram_d_addr),
        .ram_be    (ram_d_be),
        .ram_wdata (ram_d_wdata),
        .ram_ready (ram_d_ready)
    );

    assign h264_m_ready = m_ram ? arb_ready[1] : h264_m_req;
    assign h264_m_rdata = m_ram ? ram_d_rdata : 64'd0;
    assign gpu_m_ready  = g_ram ? arb_ready[2] : gpu_m_req;
    assign gpu_m_rdata  = g_ram ? ram_d_rdata : 64'd0;

    // -----------------------------------------------------------------
    // CLINT, PLIC, UART and the devices' registers, each on its own
    // request line of the data port.
    // -----------------------------------------------------------------
    reg [31:0] tick_count;
    wire       tick = TICK_DIV <= 1 ? 1'b1 : tick_count == 32'd0;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n)
            tick_count <= 32'd0;
        else if (TICK_DIV > 1)
            tick_count <= tick_count == TICK_DIV - 1 ? 32'd0 : tick_count + 32'd1;
    end

    wire [63:0] clint_rdata;
    wire        clint_ready;
    riscv_clint #(
        .HARTS (1)
    ) clint (
        .clk     (clk),
        .rst_n   (rst_n),
        .req     (dmem_req & d_clint),
        .we      (dmem_we),
        .addr    (dmem_addr[15:0]),
        .wdata   (dmem_wdata),
        .be      (dmem_be),
        .rdata   (clint_rdata),
        .ready   (clint_ready),
        .tick    (tick),
        .msip    (msip),
        .mtip    (mtip),
        .mtime_o (mtime)
    );

    wire        uart_irq;
    wire [31:1] sources = {17'd0, trng_irq, gpu_irq, h264_irq, uart_irq, 9'd0};

    wire [63:0] plic_rdata;
    wire        plic_ready;
    riscv_plic #(
        .SOURCES   (31),
        .PRIO_BITS (3),
        .CONTEXTS  (2)
    ) plic (
        .clk   (clk),
        .rst_n (rst_n),
        .req   (dmem_req & d_plic),
        .we    (dmem_we),
        .addr  (dmem_addr[25:0]),
        .wdata (dmem_wdata),
        .be    (dmem_be),
        .rdata (plic_rdata),
        .ready (plic_ready),
        .src   (sources),
        .eip   (eip)
    );

    wire [63:0] uart_rdata;
    wire        uart_ready;
    uart16550 #(
        .REG_SHIFT (0),
        .DIV_RESET (1)
    ) uart (
        .clk    (clk),
        .rst_n  (rst_n),
        .req    (dmem_req & d_uart),
        .we     (dmem_we),
        .addr   (dmem_addr[4:0]),
        .wdata  (dmem_wdata),
        .be     (dmem_be),
        .rdata  (uart_rdata),
        .ready  (uart_ready),
        .sin    (uart_rx),
        .sout   (uart_tx),
        .cts_n  (1'b0),
        .dsr_n  (1'b0),
        .ri_n   (1'b1),
        .dcd_n  (1'b0),
        .rts_n  (),
        .dtr_n  (),
        .out1_n (),
        .out2_n (),
        .irq    (uart_irq)
    );

    assign h264_s_req   = dmem_req & d_h264;
    assign h264_s_we    = dmem_we;
    assign h264_s_addr  = dmem_addr[11:0];
    assign h264_s_wdata = dmem_wdata;
    assign h264_s_be    = dmem_be;

    assign gpu_s_req    = dmem_req & d_gpu;
    assign gpu_s_we     = dmem_we;
    assign gpu_s_addr   = dmem_addr[11:0];
    assign gpu_s_wdata  = dmem_wdata;
    assign gpu_s_be     = dmem_be;

    assign trng_s_req   = dmem_req & d_trng;
    assign trng_s_we    = dmem_we;
    assign trng_s_addr  = dmem_addr[11:0];
    assign trng_s_wdata = dmem_wdata;
    assign trng_s_be    = dmem_be;

    // -----------------------------------------------------------------
    // Answers
    // -----------------------------------------------------------------
    assign imem_ready = i_ram ? ram_i_ready :
                        i_rom ? rom_i_ready : 1'b1;
    assign imem_rdata = i_ram ? ram_i_rdata :
                        i_rom ? rom_iq      : 64'd0;

    assign dmem_ready = d_ram   ? arb_ready[0] :
                        d_rom   ? rom_d_ready  :
                        d_clint ? clint_ready  :
                        d_plic  ? plic_ready   :
                        d_uart  ? uart_ready   :
                        d_h264  ? h264_s_ready :
                        d_gpu   ? gpu_s_ready  :
                        d_trng  ? trng_s_ready : 1'b1;
    assign dmem_rdata = d_ram   ? ram_d_rdata  :
                        d_rom   ? rom_dq       :
                        d_clint ? clint_rdata  :
                        d_plic  ? plic_rdata   :
                        d_uart  ? uart_rdata   :
                        d_h264  ? h264_s_rdata :
                        d_gpu   ? gpu_s_rdata  :
                        d_trng  ? trng_s_rdata : 64'd0;
endmodule

// rv64_soc_ram_arbiter — N masters onto one RAM port: one master first,
// within a bound, and the rest round robin.
//
// Every master has the core's data-port handshake: a request is held,
// unchanged, until the edge that sees its `ready`, and is never
// withdrawn; each request is one doubleword transfer. `req[i]` means
// "master i asks for RAM"; the fields of master i are the i-th slice of
// each packed bus. Read data is the RAM's, shared: only the granted
// master's `ready` rises.
//
// The grant policy:
//
//   * A request granted and not answered in its clock stays granted until
//     it is (`held`, `held_gnt`): nothing is taken back from a master in
//     the middle of a request, and the RAM port's request never changes
//     under a `ready` it has not given.
//   * Otherwise, in the same clock: the priority master PRIO, if it asks
//     and has had fewer than RUN transfers since another master's last
//     (`run`), or if nobody else asks.
//   * And in the clock after a transfer of PRIO's, while its run is under
//     RUN, nobody else (`park`): a master in gpu2d's shape lowers its
//     request for a clock after every transfer (gpu2d_arb spends that
//     clock choosing its next client), and without the park another
//     master would take the port in that clock and hold it for a whole
//     access. That clock is idle if PRIO does not ask again.
//   * Otherwise the first asking master other than PRIO after the one of
//     them that had the last transfer, in the cyclic order 0, 1, ...,
//     N-1, 0: round robin among the others, one transfer a turn. After
//     reset the order starts at master 0 (the core).
//
//   PRIO = N (no priority master) is plain round robin over all N, which
//   is what this arbiter was before the GPU came: `run` and `park` then
//   never act.
//
// Why no master starves, as transfers of the others a master waits
// through once it asks:
//
//   * PRIO, at most one: if its run is used up, one other master has a
//     transfer, which starts the run again;
//   * any other master, at most (N - 2) + RUN * (N - 1): each other
//     non-priority master can have one transfer before its turn (round
//     robin), and PRIO at most RUN before each of those and before its
//     own. With N = 3 and RUN = 16, 33 transfers: the core then gets at
//     least one transfer in 17 while the GPU is busy, and every other
//     clock when the RAM answers in the clock (gpu2d asks at most every
//     other clock).
//
// Why the GPU first: its display must have each line fetched before the
// raster reaches it, and on the board's SDRAM a line takes 56 % of the
// memory's time at 100 MHz (gpu2d's README, "The display's margin"). With
// round robin the core takes the port in every clock the GPU leaves, and
// each of its accesses breaks the GPU's sequential run as well: the
// display then falls behind (README.md, "The arbiter", has the
// measurement on this system). The cost is the core's: while the GPU
// blits flat out the core gets one access in RUN + 1.
//
// No buffer: a write is in RAM when its `ready` is seen, so a write by
// any master is visible to every later read by any master, which both
// h264_accel's and gpu2d's ordering arguments ask of the system. The RAM
// behind the port must keep that promise too; the testbench's does.
module rv64_soc_ram_arbiter #(
    parameter integer N     = 2,
    parameter integer ABITS = 26,
    // The priority master's index, or N for none.
    parameter integer PRIO  = N,
    // Its transfers in a row while another master waits, 1 to 255.
    parameter integer RUN   = 16
) (
    input  wire               clk,
    input  wire               rst_n,
    input  wire [N-1:0]       req,
    input  wire [N-1:0]       we,
    input  wire [N*ABITS-1:0] addr,
    input  wire [N*8-1:0]     be,
    input  wire [N*64-1:0]    wdata,
    output wire [N-1:0]       ready,
    // The master the port is given to this clock, one-hot (zero when none
    // asks, or in a parked clock): for a testbench to watch the policy.
    output wire [N-1:0]       gnt,
    output wire               ram_req,
    output wire               ram_we,
    output wire [ABITS-1:0]   ram_addr,
    output wire [7:0]         ram_be,
    output wire [63:0]        ram_wdata,
    input  wire               ram_ready
);
    reg         held;       // a granted request waits for its ready
    reg [N-1:0] held_gnt;   // ... and whose it is
    reg [N-1:0] last;       // the master other than PRIO that had the
                            // last of their transfers, one-hot
    reg [7:0]   run;        // PRIO's transfers since another master's last
    reg         park;       // the clock after a transfer of PRIO's

    // PRIO's bit, zero when there is none.
    wire [N-1:0] pbit;
    genvar i;
    generate
        for (i = 0; i < N; i = i + 1) begin : pb
            assign pbit[i] = i == PRIO;
        end
    endgenerate

    wire         preq  = |(req & pbit);
    wire [N-1:0] oreq  = req & ~pbit;
    wire         under = run < RUN;

    // Among the others: the ones after `last` in index order, then the
    // lowest asking one among them if any, else the lowest asking one.
    wire [N-1:0] after = ~((last << 1) - {{(N-1){1'b0}}, 1'b1});
    wire [N-1:0] hi    = oreq & after;
    wire [N-1:0] rr    = |hi ? hi & (~hi + {{(N-1){1'b0}}, 1'b1})
                             : oreq & (~oreq + {{(N-1){1'b0}}, 1'b1});
    wire [N-1:0] pick  = preq & (under | ~|oreq) ? pbit :
                         park & under            ? {N{1'b0}} : rr;
    assign gnt = held ? held_gnt : pick;

    // The granted master's fields: each master's masked by its grant,
    // then ORed down each bit's column (rv64_soc_or_columns). No running
    // OR through one vector: the compiled simulator takes a vector whose
    // slices depend on one another for a combinational loop.
    wire [N-1:0]       we_m;
    wire [N*ABITS-1:0] addr_m;
    wire [N*8-1:0]     be_m;
    wire [N*64-1:0]    wdata_m;
    generate
        for (i = 0; i < N; i = i + 1) begin : m
            assign we_m[i]                = we[i] & gnt[i];
            assign addr_m[i*ABITS +: ABITS] = addr[i*ABITS +: ABITS] & {ABITS{gnt[i]}};
            assign be_m[i*8 +: 8]         = be[i*8 +: 8] & {8{gnt[i]}};
            assign wdata_m[i*64 +: 64]    = wdata[i*64 +: 64] & {64{gnt[i]}};
        end
    endgenerate

    rv64_soc_or_columns #(.N (N), .W (1))     or_we    (.in (we_m),    .out (ram_we));
    rv64_soc_or_columns #(.N (N), .W (ABITS)) or_addr  (.in (addr_m),  .out (ram_addr));
    rv64_soc_or_columns #(.N (N), .W (8))     or_be    (.in (be_m),    .out (ram_be));
    rv64_soc_or_columns #(.N (N), .W (64))    or_wdata (.in (wdata_m), .out (ram_wdata));

    assign ram_req   = |(req & gnt);
    assign ready     = gnt & {N{ram_ready}};

    wire p_xfer = ram_req & ram_ready & |(gnt & pbit);
    wire o_xfer = ram_req & ram_ready & ~|(gnt & pbit);

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            held     <= 1'b0;
            held_gnt <= {N{1'b0}};
            // As if the last master had the last transfer: master 0 first.
            last     <= {1'b1, {(N-1){1'b0}}};
            run      <= 8'd0;
            park     <= 1'b0;
        end else begin
            if (ram_req) begin
                held     <= ~ram_ready;
                held_gnt <= gnt;
            end
            if (o_xfer) begin
                last <= gnt;
                run  <= 8'd0;
            end else if (p_xfer && under) begin
                run <= run + 8'd1;
            end
            park <= p_xfer;
        end
    end
endmodule

// rv64_soc_or_columns — out[b] is the OR of bit b of each of N W-bit
// slices of `in`, slice k at in[k*W +: W].
module rv64_soc_or_columns #(
    parameter integer N = 2,
    parameter integer W = 1
) (
    input  wire [N*W-1:0] in,
    output wire [W-1:0]   out
);
    genvar b, k;
    generate
        for (b = 0; b < W; b = b + 1) begin : bit_or
            wire [N-1:0] column;
            for (k = 0; k < N; k = k + 1) begin : of
                assign column[k] = in[k*W + b];
            end
            assign out[b] = |column;
        end
    endgenerate
endmodule
