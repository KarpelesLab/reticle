// n64_core — a Nintendo 64 compatible console, as far as it is built,
// without its SDRAM controller: the processor with its FPU and caches,
// the RSP, the first stage of the RDP, RDRAM's arbiter, the MI, PI, RI, VI, AI and SI, a cartridge
// whose ROM image lives in the SDRAM, and a boot stub.
//
// What it does
//   `n64_console` is this and `sdram_burst`, wired; a board whose SDRAM
//   controller comes with its pins (`sdram_burst_xc7`) instantiates
//   this and that instead. It has no vendor primitive and one clock.
//   README.md has the map, the clocks and what a board has to supply;
//   docs/n64.md is the plan.
//
//   One clock. Everything here runs on `clk`, 62.5 MHz: the rate of
//   the console's RCP, which is also a rate the multi-cycle `vr4300`
//   closes on the part this is for, and one `sdram_burst` runs the
//   SDRAM at with CAS latency 2. The processor's Count is kept honest
//   whatever `clk` is: `count_tick` is pulsed COUNT_NUM times in every
//   COUNT_DEN cycles, 3 in 4 of 62.5 MHz being the 46.875 MHz the
//   part's Count advances at. The video clock is an enable made the
//   same way.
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
//   the loader working.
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
    // Count advances COUNT_NUM times in COUNT_DEN cycles of `clk`.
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
    parameter CACHE            = 1
) (
    input  wire        clk,
    input  wire        rst_n,
    // High: the processor and the RCP are held in reset, and the SDRAM
    // and the loader go on working. A board holds it while it loads a
    // ROM image.
    input  wire        hold,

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
    input  wire [7:0]  pad_y
);
    // ------------------------------------------------------------------
    // Reset and time
    // ------------------------------------------------------------------
    // The reset of everything but the loader: a register, low while
    // `rst_n` is or `hold` is high.
    reg core_rst_n;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) core_rst_n <= 1'b0;
        else        core_rst_n <= !hold;
    end

    // The accumulator holds less than COUNT_DEN; the sum may reach
    // COUNT_DEN + COUNT_NUM - 1.
    localparam AW = $clog2(COUNT_DEN);
    localparam CW = $clog2(COUNT_DEN + COUNT_NUM);
    reg  [AW-1:0] count_acc;
    wire [CW-1:0] count_sum  = {{(CW-AW){1'b0}}, count_acc} + COUNT_NUM[CW-1:0];
    wire          count_tick = (count_sum >= COUNT_DEN[CW-1:0]);
    wire [CW-1:0] count_wrap = count_sum - COUNT_DEN[CW-1:0];
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) count_acc <= {AW{1'b0}};
        else        count_acc <= count_tick ? count_wrap[AW-1:0] : count_sum[AW-1:0];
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
        if (!rst_n) vclk_acc <= {VAW{1'b0}};
        else        vclk_acc <= vclk_en ? vclk_wrap[VAW-1:0] : vclk_sum[VAW-1:0];
    end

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

    vr4300 #(.COUNT_ON_STEP(0), .FPU(FPU), .CACHE(CACHE)) cpu (
        .clk(clk), .rst_n(core_rst_n),
        .bus_addr(bus_addr), .bus_req(bus_req), .bus_we(bus_we),
        .bus_fetch(bus_fetch), .bus_be(bus_be), .bus_wdata(bus_wdata),
        .bus_ready(bus_ready), .bus_rdata(bus_rdata),
        .bus_len(bus_len), .bus_size(bus_size), .bus_lo(bus_lo),
        // Int0 is the RCP's. Int1 is the cartridge's and Int2 the reset
        // button's warning; nothing drives them here.
        .irq({4'd0, cpu_irq}), .nmi(1'b0), .count_tick(count_tick),
        .dbg_step(dbg_step), .dbg_trap(dbg_trap), .dbg_pc(dbg_pc),
        .dbg_reg(dbg_reg), .dbg_data(dbg_data),
        // Run free (ce high); save-state not brought out of the core yet,
        // so hold the restore paths off. An unconnected input reads as x.
        .ce(1'b1),
        .ss_o(), .ss_i(3560'd0), .ss_we(1'b0),
        .save_addr(5'd0), .save_we(1'b0), .save_din(94'd0), .save_dout()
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
        end else begin
            stub_ack    <= bus_req && sel_stub && !stub_ack;
            stub_halted <= stub_sp_status && !bus_we;
        end
    end

    // RDRAM's own registers: there is no Rambus device to have them.
    // The same acknowledgement drops the second half of a doubleword
    // stored to SP memory.
    reg rreg_ack;
    always @(posedge clk or negedge core_rst_n) begin
        if (!core_rst_n) rreg_ack <= 1'b0;
        else             rreg_ack <= bus_req && !rreg_ack &&
                                     (sel_rreg || ((RSP != 0) && sp_second));
    end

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

    wire        d_cmd_valid, d_cmd_we, d_wr_valid;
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
        .NINTH_WR(1 << P_DP), .NINTH_RD((1 << P_DP) | (1 << P_VI))
    ) rdram (
        .clk(clk), .rst_n(core_rst_n),
        .cmd_valid(r_cmd_valid), .cmd_ready(r_cmd_ready), .cmd_we(r_cmd_we),
        .cmd_addr(r_cmd_addr), .cmd_len(r_cmd_len),
        // The RDP always has the ninth bits; the VI says when.
        .cmd_nine({{(NP-1){1'b1}}, v_cmd_nine}),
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

    n64_rdram_cpu ram (
        .clk(clk), .rst_n(core_rst_n),
        .req(bus_req && sel_ram), .we(bus_we), .addr(bus_addr[25:2]),
        .len(bus_len),
        .be(bus_be), .wdata(bus_wdata), .ready(ram_ready), .rdata(ram_rdata),
        .over(over_range),
        // MI's repeat mode is armed in `n64_mi` and done here.
        .dword(bus_size == 2'd3), .rep(mi_rep), .rep_count(mi_rep_count),
        .rep_used(mi_rep_used),
        .cmd_valid(c_cmd_valid), .cmd_ready(r_cmd_ready[P_CPU]), .cmd_we(c_cmd_we),
        .cmd_addr(c_cmd_addr), .cmd_len(c_cmd_len),
        .wr_valid(c_wr_valid), .wr_ready(r_wr_ready[P_CPU]),
        .wr_data(c_wr_data), .wr_be(c_wr_be),
        .rd_valid(r_rd_valid[P_CPU]), .rd_data(r_rd_data[P_CPU * 18 +: 18]),
        .rd_last(r_rd_last[P_CPU])
    );

    // ------------------------------------------------------------------
    // MI
    // ------------------------------------------------------------------
    wire pi_irq, vi_irq, ai_irq, si_irq, sp_irq, dp_irq;
    wire dp_clear;

    n64_mi mi (
        .clk(clk), .rst_n(core_rst_n),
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

    generate
        if (RSP != 0) begin : g_rsp
            n64_rsp rsp (
                .clk(clk), .rst_n(core_rst_n),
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
                // DMEM for the RDP's XBUS: tied off until `n64_rdp` has
                // the other end. It has none yet: it keeps the XBUS bit
                // and fetches its list from RDRAM whatever the bit says.
                .xbus_req(1'b0), .xbus_addr(9'd0), .xbus_ready(), .xbus_data(),
                .dbg_step(), .dbg_pc(), .dbg_reg(), .dbg_data()
            );
        end else begin : g_no_rsp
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
            n64_rdp rdp (
                .clk(clk), .rst_n(core_rst_n),
                .reg_req(bus_req && sel_dp), .reg_we(bus_we),
                .reg_addr(bus_addr[19:2]), .reg_wdata(bus_wdata),
                .reg_ready(dp_ready), .reg_rdata(dp_rdata), .irq(dp_irq),
                .dp_clear(dp_clear),
                .dp_req(rsp_dp_req), .dp_we(rsp_dp_we), .dp_addr(rsp_dp_addr),
                .dp_wdata(rsp_dp_wdata),
                .dp_ready(rsp_dp_ready), .dp_rdata(rsp_dp_rdata),
                .cmd_valid(d_cmd_valid), .cmd_ready(r_cmd_ready[P_DP]),
                .cmd_we(d_cmd_we), .cmd_addr(d_cmd_addr), .cmd_len(d_cmd_len),
                .wr_valid(d_wr_valid), .wr_ready(r_wr_ready[P_DP]),
                .wr_data(d_wr_data), .wr_be(d_wr_be),
                .rd_valid(r_rd_valid[P_DP]), .rd_data(r_rd_data[P_DP * 18 +: 18]),
                .rd_last(r_rd_last[P_DP]),
                .busy()
            );
        end else begin : g_no_rdp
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
    wire vi_late;

    n64_vi vi (
        .clk(clk), .rst_n(core_rst_n), .vclk_en(vclk_en),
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

    n64_ai ai (
        .clk(clk), .rst_n(core_rst_n), .vclk_en(vclk_en),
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

    n64_si si (
        .clk(clk), .rst_n(core_rst_n),
        .reg_req(bus_req && sel_si), .reg_we(bus_we), .reg_addr(bus_addr[19:2]),
        .reg_wdata(bus_wdata), .reg_ready(si_ready), .reg_rdata(si_rdata),
        .irq(si_irq),
        .pif_req(bus_req && sel_pif), .pif_we(bus_we), .pif_addr(bus_addr[5:2]),
        .pif_wdata(bus_wdata), .pif_ready(pif_ready), .pif_rdata(pif_rdata),
        .rom_lock(rom_lock),
        .cmd_valid(q_cmd_valid), .cmd_ready(r_cmd_ready[P_SI]), .cmd_we(q_cmd_we),
        .cmd_addr(q_cmd_addr), .cmd_len(q_cmd_len),
        .wr_valid(q_wr_valid), .wr_ready(r_wr_ready[P_SI]),
        .wr_data(q_wr_data), .wr_be(q_wr_be),
        .rd_valid(r_rd_valid[P_SI]), .rd_data(r_rd_data[P_SI * 18 +: 18]),
        .rd_last(r_rd_last[P_SI]),
        .pad_present(pad_present), .pad_buttons(pad_buttons),
        .pad_x(pad_x), .pad_y(pad_y)
    );

    // ------------------------------------------------------------------
    // PI and the cartridge
    // ------------------------------------------------------------------
    wire        cart_req, cart_we, cart_ready, cart_none;
    wire [31:1] cart_addr;
    wire [15:0] cart_wdata, cart_rdata;

    n64_pi pi (
        .clk(clk), .rst_n(core_rst_n),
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
    wire [23:0] k_cmd_addr;
    wire [15:0] k_rd_data;

    n64_cart cart (
        .clk(clk), .rst_n(core_rst_n),
        .cart_req(cart_req), .cart_we(cart_we), .cart_addr(cart_addr),
        .cart_wdata(cart_wdata), .cart_ready(cart_ready), .cart_none(cart_none),
        .cart_rdata(cart_rdata),
        .s_cmd_valid(k_cmd_valid), .s_cmd_ready(k_cmd_ready),
        .s_cmd_addr(k_cmd_addr), .s_rd_valid(k_rd_valid), .s_rd_data(k_rd_data),
        .text_valid(text_valid), .text_data(text_data), .text_ready(text_ready)
    );

    // ------------------------------------------------------------------
    // The boot stub
    // ------------------------------------------------------------------
    n64_boot #(.BOOT_FILE(BOOT_FILE)) boot (
        .clk(clk), .rst_n(core_rst_n),
        .req(bus_req && sel_boot), .we(bus_we), .addr(bus_addr[10:2]),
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
        end else begin
            case (ld_state)
                2'd0: if (ld_valid)    ld_state <= 2'd1;
                2'd1: if (l_cmd_ready) ld_state <= 2'd2;
                2'd2: if (l_wr_ready)  ld_state <= 2'd3;
                default:               ld_state <= 2'd0;
            endcase
        end
    end
    assign ld_ready = (ld_state == 2'd3);

    // ------------------------------------------------------------------
    // The SDRAM's three ports.
    // ------------------------------------------------------------------
    assign m_cmd_ready = s_cmd_ready[0];
    assign m_wr_ready  = s_wr_ready[0];
    assign m_rd_valid  = s_rd_valid[0];
    assign m_rd_data   = s_rd_data[15:0];
    assign m_rd_last   = s_rd_last[0];
    assign k_cmd_ready = s_cmd_ready[1];
    assign k_rd_valid  = s_rd_valid[1];
    assign k_rd_data   = s_rd_data[31:16];
    assign l_cmd_ready = s_cmd_ready[2];
    assign l_wr_ready  = s_wr_ready[2];

    assign s_cmd_valid = {ld_state == 2'd1, k_cmd_valid, m_cmd_valid};
    assign s_cmd_we    = {1'b1, 1'b0, m_cmd_we};
    assign s_cmd_addr  = {ld_addr, k_cmd_addr, m_cmd_addr};
    assign s_cmd_len   = {4'd0, 4'd0, m_cmd_len};
    assign s_wr_valid  = {ld_state == 2'd2, 1'b0, m_wr_valid};
    assign s_wr_data   = {ld_data, 16'd0, m_wr_data};
    assign s_wr_be     = {2'b11, 2'b00, m_wr_be};
endmodule
